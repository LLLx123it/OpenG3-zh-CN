// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! The LiveView & Studio window's stream: both come from the capture
//! (openg3_tap.so inside dji_media_server), relayed by one `g3stream
//! --capture` over adb. Nothing is lost on the way, unlike DJI's own UDP share
//! service. Each has its own switch:
//!
//! * LiveView: the share encoder's output (slots 4-7), the goggles' screen with
//!   the whole OSD, decoded for the window (to fly from the PC). Off, nothing of
//!   it is made or sent: no share session on the goggles, the USB link and the
//!   PC are left to the Studio;
//! * Studio output ([`crate::studio::Output`]), while it is on: the drone's own
//!   stream (slots 0-3) and the OSD zones picked in the Studio menu (G3O1).
//!   With both on, the relay sends the LiveView's pictures first.
//!
//! Each LiveView start is a fresh share session ([`capture::fresh_share`]): the
//! encoder reads OpenG3's settings again and no client of an earlier window is
//! left (one that stopped answering made the encoder lower its bitrate).
//! Renewals switch the share off and on without touching the relay, so the
//! drone's stream to the Studio never breaks.
//!
//! A watchdog pings `g3stream --clock` every second:
//! * clock sync: the tap stamps each picture with the goggles' monotonic clock;
//!   the ping with the shortest round trip maps that clock onto the PC's, which
//!   gives the display latency shown in the window;
//! * UI restarts: the reply carries dji_glasses' pid. A restart (a change in
//!   Settings > Mods, a theme, the wallpaper...) switches the share off: a new
//!   session once the UI is up, and one more when it shows its screen (a
//!   session started on the restarting, black screen keeps a low bitrate).

use std::net::TcpStream;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage};

use crate::adb::Adb;
use crate::capture::{self, pc_us, Msg, Relay};
use crate::studio;

/// Puts the app's `g3stream` on the goggles (a verified push; the binary is
/// embedded in the app, not in the engine).
pub type Streamer = Arc<dyn Fn(&Adb) -> Result<(), String> + Send + Sync>;

/// The LiveView's status while pictures flow.
pub const LIVE: &str = "live";

const HINT_INACTIVE: &str = "The capture is not running: the goggles' video server is DJI's own. \
    “Start the capture”, below, starts it (the goggles' video stops for a few seconds: on the ground only).";

/// The drone's own video, as the goggles receive it.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct DroneStats {
    pub fps: f32,
    pub mbps: f32,
    /// while the Studio relays it: mean delay from the goggles' reception to
    /// the PC's
    pub latency_ms: Option<f32>,
    /// picture size and codec, from the stream's parameter sets
    pub size: Option<(usize, usize)>,
    pub codec: Option<crate::h264::Codec>,
}

/// What the window shows of the LiveView and the drone.
#[derive(Default, Clone)]
pub struct Stats {
    pub fps: f32,
    pub mbps: f32,
    /// H.264 units received per second (before decoding).
    pub ups: f32,
    /// Mean delay over the last second between the goggles' encoder handing a
    /// picture out and the PC window taking it for display.
    pub latency_ms: Option<f32>,
    pub status: String,
    pub hint: Option<String>,
    /// the capture does not run on the goggles (no picture until it starts)
    pub capture_off: bool,
    /// None: no video from the drone over the last second
    pub drone: Option<DroneStats>,
}

/// Display latency of the pictures taken over about one second.
#[derive(Default)]
struct LatAcc {
    sum_us: u64,
    n: u32,
    since: Option<Instant>,
}

/// The drone's own video over about one second, from the frames relayed for
/// the Studio or the tap's notices of the others: frames and bytes per slot,
/// the stream being the busiest (RealView's PiP inset is the small one), and
/// the delay of the relayed ones.
#[derive(Default)]
struct DroneAcc {
    frames: [u32; 4],
    bytes: [u64; 4],
    lat_sum_us: u64,
    lat_n: u32,
    since: Option<Instant>,
    /// picture size and codec of each slot's stream, kept over the seconds
    sizes: [Option<(usize, usize)>; 4],
    codecs: [Option<crate::h264::Codec>; 4],
}

impl DroneAcc {
    /// What a frame's parameter sets say about its slot's stream.
    fn params(&mut self, slot: usize, data: &[u8]) {
        if let Some(c) = crate::h264::codec_of(data) {
            self.codecs[slot] = Some(c);
        }
        if let Some(s) = crate::h264::sps_size(data) {
            self.sizes[slot] = Some(s);
        }
    }

    fn add(&mut self, slot: usize, bytes: usize, latency_us: Option<i64>) {
        self.frames[slot] += 1;
        self.bytes[slot] += bytes as u64;
        // the goggles' clock is known to a few milliseconds: a slightly negative
        // figure is a latency of about nothing, not a bad sample (dropping those
        // made a latency of a few milliseconds come and go)
        if let Some(l) = latency_us.filter(|l| (-20_000..5_000_000).contains(l)) {
            self.lat_sum_us += l.max(0) as u64;
            self.lat_n += 1;
        }
    }

    /// Once a second, the figures (None inside: no video from the drone).
    fn tick(&mut self) -> Option<Option<DroneStats>> {
        let dt = self.since.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
        if dt < 1.0 {
            return None;
        }
        let k = (0..4).max_by_key(|&k| self.bytes[k]).unwrap_or(0);
        let out = (self.frames[k] > 0).then(|| DroneStats {
            fps: self.frames[k] as f32 / dt,
            mbps: self.bytes[k] as f32 * 8.0 / dt / 1e6,
            latency_ms: (self.lat_n > 0).then(|| self.lat_sum_us as f32 / self.lat_n as f32 / 1000.0),
            size: self.sizes[k],
            codec: self.codecs[k],
        });
        *self = DroneAcc { since: Some(Instant::now()), sizes: self.sizes, codecs: self.codecs, ..Default::default() };
        Some(out)
    }
}

/// What the window's threads share.
#[derive(Clone)]
struct Shared {
    latest: Arc<Mutex<Option<ColorImage>>>,
    /// goggles clock (us) of the picture in `latest`, 0 = unknown; written and
    /// read with the `latest` lock held so both always match
    stamp: Arc<AtomicU64>,
    /// goggles clock minus PC clock (`pc_us`), us, once measured
    clock_off: Arc<Mutex<Option<i64>>>,
    /// `pc_us` when the last LiveView picture arrived (0 = none yet)
    last_unit: Arc<AtomicU64>,
    stats: Arc<Mutex<Stats>>,
    stop: Arc<AtomicBool>,
    /// the LiveView switch
    live: Arc<AtomicBool>,
    /// the switch as last written on the goggles (the lock orders the writes)
    live_applied: Arc<Mutex<Option<bool>>>,
    /// the session is set up on the goggles (relay, settings)
    ready: Arc<AtomicBool>,
    /// a new share session is wanted (capture started, new LiveView ceiling...)
    renew: Arc<AtomicBool>,
    /// the live relay connection (through capture::CaptureLink), shut to
    /// unblock its reader on stop
    relay: Arc<Mutex<Option<TcpStream>>>,
    clock: Arc<Mutex<Option<Child>>>,
    lat: Arc<Mutex<LatAcc>>,
    /// the Studio output, while it is on
    studio: Arc<Mutex<Option<studio::Output>>>,
    /// why the Studio output could not start
    studio_err: Arc<Mutex<Option<String>>>,
    /// a PC Mirroring latency measurement to watch for in the goggles' screen
    display_probe: Arc<Mutex<Option<Arc<crate::latency::DisplayProbe>>>>,
    streamer: Streamer,
}

/// Close the live relay connection, which unblocks its reader.
fn shut(slot: &Mutex<Option<TcpStream>>) {
    if let Some(s) = slot.lock().unwrap().take() {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

impl Shared {
    fn new(live: bool, streamer: Streamer) -> Self {
        Shared {
            latest: Arc::new(Mutex::new(None)),
            stamp: Arc::new(AtomicU64::new(0)),
            clock_off: Arc::new(Mutex::new(None)),
            // a LiveView that starts on waits for its first picture from now,
            // as one switched on does: the watchdog's checks for a share that
            // sends nothing count from here (from 0 they never started, and a
            // share session lost to the media server restarting with the tap,
            // at the window's opening, stayed lost until the LiveView was
            // switched off and on). pc_us() is 0 at its first call.
            last_unit: Arc::new(AtomicU64::new(if live { pc_us().max(1) } else { 0 })),
            stats: Arc::new(Mutex::new(Stats { status: "connecting…".into(), ..Default::default() })),
            stop: Arc::new(AtomicBool::new(false)),
            live: Arc::new(AtomicBool::new(live)),
            live_applied: Arc::new(Mutex::new(None)),
            ready: Arc::new(AtomicBool::new(false)),
            renew: Arc::new(AtomicBool::new(false)),
            relay: Arc::new(Mutex::new(None)),
            clock: Arc::new(Mutex::new(None)),
            lat: Arc::new(Mutex::new(LatAcc::default())),
            studio: Arc::new(Mutex::new(None)),
            studio_err: Arc::new(Mutex::new(None)),
            display_probe: Arc::new(Mutex::new(None)),
            streamer,
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn live(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }

    fn set_status(&self, ctx: &egui::Context, msg: &str) {
        self.stats.lock().unwrap().status = msg.into();
        ctx.request_repaint();
    }

    fn studio_status(&self, msg: &str) {
        if let Some(o) = self.studio.lock().unwrap().as_ref() {
            o.set_status(msg);
        }
    }

    /// Newest picture not yet shown; accounts its display latency.
    fn take(&self) -> Option<ColorImage> {
        let (img, stamp) = {
            let mut l = self.latest.lock().unwrap();
            (l.take()?, self.stamp.load(Ordering::Relaxed))
        };
        let off = *self.clock_off.lock().unwrap();
        let mut acc = self.lat.lock().unwrap();
        if let (Some(off), true) = (off, stamp > 0) {
            // the goggles' timestamp expressed on the PC clock
            let lat = pc_us() as i64 - (stamp as i64 - off);
            if (0..5_000_000).contains(&lat) {
                acc.sum_us += lat as u64;
                acc.n += 1;
            }
        }
        let since = *acc.since.get_or_insert_with(Instant::now);
        if since.elapsed() >= Duration::from_secs(1) {
            let mean = (acc.n > 0).then(|| acc.sum_us as f32 / acc.n as f32 / 1000.0);
            self.stats.lock().unwrap().latency_ms = mean;
            *acc = LatAcc { since: Some(Instant::now()), ..Default::default() };
        }
        Some(img)
    }
}

/// The window's stream: the LiveView, and the Studio output.
pub struct TapStream {
    s: Shared,
    adb: Arc<Adb>,
    ctx: egui::Context,
}

impl TapStream {
    /// The window's stream, with the LiveView on or off (`live`).
    pub fn start(adb: Arc<Adb>, ctx: egui::Context, live: bool, streamer: Streamer) -> Self {
        let s = Shared::new(live, streamer);
        {
            let (adb, s, ctx) = (adb.clone(), s.clone(), ctx.clone());
            thread::spawn(move || run(adb, s, ctx));
        }
        {
            let (adb, s, ctx) = (adb.clone(), s.clone(), ctx.clone());
            thread::spawn(move || watch(adb, s, ctx));
        }
        Self { s, adb, ctx }
    }

    fn halt(&mut self) {
        if self.s.stop.swap(true, Ordering::Relaxed) {
            return;
        }
        shut(&self.s.relay); // unblocks the relay's reader
        capture::kill(&self.s.clock); // unblocks the watchdog's pending read
        if self.s.studio.lock().unwrap().take().is_some() {
            let adb = self.adb.clone();
            thread::spawn(move || capture::studio_files(&adb, None));
        }
    }

    /// Switch the Studio output on with these OSD items and colour (or change
    /// them), or off (`None`). Switching on asks the goggles for the drone's
    /// stream and the OSD zones, then, once the drone's video arrives, restarts
    /// the goggles' video pipeline for a clean start (frozen about half a
    /// second: on the ground only).
    pub fn set_studio(&self, look: Option<studio::Look>) {
        let (adb, s) = (self.adb.clone(), self.s.clone());
        let Some(look) = look else {
            if s.studio.lock().unwrap().take().is_some() {
                thread::spawn(move || capture::studio_files(&adb, None));
            }
            return;
        };
        let z = look.zones.clone();
        if let Some(o) = s.studio.lock().unwrap().as_ref() {
            o.set_look(look);
            thread::spawn(move || capture::studio_files(&adb, Some(&z)));
            return;
        }
        *s.studio_err.lock().unwrap() = None;
        match studio::Output::start(look) {
            Ok(o) => *s.studio.lock().unwrap() = Some(o),
            Err(e) => {
                *s.studio_err.lock().unwrap() = Some(e);
                return;
            }
        }
        thread::spawn(move || {
            // after the window's own set-up (it clears the Studio's files)
            let t = Instant::now();
            while !s.ready.load(Ordering::Relaxed) && t.elapsed() < Duration::from_secs(15) && !s.stopped() {
                thread::sleep(Duration::from_millis(100));
            }
            if let Err(e) = capture::studio_files(&adb, Some(&z)) {
                s.studio_status(&e);
                return;
            }
            // the drone's stream (the capture checks its switch every second)
            let got = |s: &Shared| s.studio.lock().unwrap().as_ref().map(|o| o.frames.load(Ordering::Relaxed) > 0);
            let t = Instant::now();
            while got(&s) == Some(false) && t.elapsed() < Duration::from_secs(5) {
                thread::sleep(Duration::from_millis(100));
            }
            match got(&s) {
                // switched off meanwhile
                None => {}
                Some(false) => s.studio_status(
                    "no video from the drone: switch it on. It will start clean as soon as the goggles receive it.",
                ),
                Some(true) => resync(&adb, &s),
            }
        });
    }

    /// A new clean start of the drone's stream (goggles' video frozen about
    /// half a second: on the ground only).
    pub fn studio_resync(&self) {
        let (adb, s) = (self.adb.clone(), self.s.clone());
        thread::spawn(move || resync(&adb, &s));
    }

    /// Something done with the Studio output while it runs.
    pub fn with_studio<R>(&self, f: impl FnOnce(&studio::Output) -> R) -> Option<R> {
        self.s.studio.lock().unwrap().as_ref().map(f)
    }

    /// A PC Mirroring latency measurement for the LiveView to watch for on the
    /// goggles' screen (see `crate::latency::DisplayProbe`).
    pub fn set_display_probe(&self, probe: Option<Arc<crate::latency::DisplayProbe>>) {
        *self.s.display_probe.lock().unwrap() = probe;
    }

    /// The Studio output's figures, None when it is off.
    pub fn studio(&self) -> Option<studio::Stats> {
        self.s.studio.lock().unwrap().as_ref().map(|o| o.stats())
    }

    pub fn studio_error(&self) -> Option<String> {
        self.s.studio_err.lock().unwrap().clone()
    }

    /// Newest LiveView picture not yet shown, if any.
    pub fn take_frame(&self) -> Option<ColorImage> {
        self.s.take()
    }

    pub fn stats(&self) -> Stats {
        self.s.stats.lock().unwrap().clone()
    }

    pub fn is_live(&self) -> bool {
        self.s.live()
    }

    /// The LiveView shows the goggles' screen now, its pictures on the PC's
    /// clock: what a latency measurement to that screen needs.
    pub fn sees_screen(&self) -> bool {
        self.s.live() && self.stats().fps > 0.0 && self.s.clock_off.lock().unwrap().is_some()
    }

    /// Switch the LiveView on (a fresh share session, its pictures in the
    /// window within a few seconds) or off (no more share session: nothing of
    /// it on the goggles, the cable or the PC). The goggles' own video and the
    /// Studio go on either way.
    pub fn set_live(&self, on: bool) {
        if self.s.live.swap(on, Ordering::SeqCst) == on {
            return;
        }
        // nothing of the earlier pictures is left to show or count
        *self.s.latest.lock().unwrap() = None;
        self.s.last_unit.store(if on { pc_us() } else { 0 }, Ordering::Relaxed);
        {
            let mut st = self.s.stats.lock().unwrap();
            (st.fps, st.mbps, st.ups, st.latency_ms) = (0.0, 0.0, 0.0, None);
            st.status = if on { "new share session…" } else { "LiveView off" }.into();
        }
        self.ctx.request_repaint();
        let (adb, s, ctx) = (self.adb.clone(), self.s.clone(), self.ctx.clone());
        thread::spawn(move || {
            // the window's own set-up writes the switch first
            let t = Instant::now();
            while !s.ready.load(Ordering::Relaxed) && t.elapsed() < Duration::from_secs(15) && !s.stopped() {
                thread::sleep(Duration::from_millis(100));
            }
            if s.ready.load(Ordering::Relaxed) && !s.stopped() {
                apply_live(&adb, &s, &ctx);
            }
        });
    }

    /// A new ceiling for the LiveView (Mbit/s), kept for the next windows:
    /// OpenG3's encoder settings with it, then, with the LiveView on, a share
    /// session that reads them (the LiveView pauses about a second; the
    /// goggles' video and the Studio go on).
    pub fn set_live_mbps(&self, v: u32) {
        if let Err(e) = capture::set_live_mbps(v) {
            self.s.set_status(&self.ctx, &e);
            return;
        }
        let (adb, s, ctx) = (self.adb.clone(), self.s.clone(), self.ctx.clone());
        thread::spawn(move || match capture::ensure_encoder(&adb) {
            Ok(()) => s.renew.store(true, Ordering::Relaxed),
            Err(e) => s.set_status(&ctx, &e),
        });
    }
}

fn resync(adb: &Adb, s: &Shared) {
    s.studio_status("start picture: goggles' video frozen half a second…");
    if let Err(e) = capture::resync(adb) {
        s.studio_status(&e);
    }
}

impl Drop for TapStream {
    fn drop(&mut self) {
        self.halt();
    }
}

/// The LiveView switch onto the goggles, if it changed since last written; on:
/// a fresh share session.
fn apply_live(adb: &Adb, s: &Shared, ctx: &egui::Context) {
    let mut applied = s.live_applied.lock().unwrap();
    let want = s.live();
    if *applied == Some(want) {
        return;
    }
    if let Err(e) = capture::live_flag(adb, want) {
        s.set_status(ctx, &e);
        return;
    }
    *applied = Some(want);
    if want {
        renew(adb, s, ctx);
    }
}

// ---------------------------------------------------------------- relay

/// The window's set-up on the goggles: g3stream, OpenG3's encoder settings, no
/// Studio left on and no relay left by an earlier window, the LiveView switch
/// (on: a fresh share session).
fn prepare(adb: &Adb, s: &Shared) -> Result<(), String> {
    (s.streamer)(adb)?;
    capture::ensure_encoder(adb)?;
    capture::studio_files(adb, None)?;
    let mut applied = s.live_applied.lock().unwrap();
    let live = s.live();
    capture::live_flag(adb, live)?;
    *applied = Some(live);
    if live {
        capture::fresh_share(adb, true)?;
    } else {
        capture::end_relays(adb)?;
    }
    Ok(())
}

/// The relay loop: one LiveView decoder for the whole window, relays
/// (re)started until the window closes.
fn run(adb: Arc<Adb>, s: Shared, ctx: egui::Context) {
    let (tx, rx) = mpsc::sync_channel::<(Vec<u8>, u64)>(240);
    {
        let (latest, stamp, stats, ctx) = (s.latest.clone(), s.stamp.clone(), s.stats.clone(), ctx.clone());
        let (probe, clock_off) = (s.display_probe.clone(), s.clock_off.clone());
        thread::spawn(move || crate::video::decode_loop(rx, latest, stamp, stats, ctx, probe, clock_off));
    }
    // the relay goes through capture::CaptureLink's tunnel (215 Mbit/s, where
    // adb exec-out gave 47): opened once, reconnected as the stream (re)starts,
    // rebuilt when a connection fails (e.g. after a reboot)
    let mut link: Option<capture::CaptureLink> = None;
    // connections in a row the bridge ended at once
    let mut dropped = 0;
    while !s.stopped() {
        if !s.ready.load(Ordering::Relaxed) {
            s.set_status(&ctx, if s.live() { "new share session…" } else { "connecting…" });
            // retried: it can fail while things restart on the goggles
            if let Err(e) = prepare(&adb, &s) {
                s.set_status(&ctx, &format!("{e} (retrying)"));
                pause(&s, 2);
                continue;
            }
            s.ready.store(true, Ordering::Relaxed);
            if s.stopped() {
                break;
            }
        }
        if link.is_none() {
            match capture::CaptureLink::open(adb.clone()) {
                Ok(l) => link = Some(l),
                Err(e) => {
                    s.set_status(&ctx, &format!("capture tunnel: {e} (retrying)"));
                    pause(&s, 2);
                    continue;
                }
            }
        }
        match capture::connect_relay() {
            Ok(mut sock) => {
                if let Ok(c) = sock.try_clone() {
                    *s.relay.lock().unwrap() = Some(c);
                }
                let t = Instant::now();
                if let Err(e) = read(&mut Relay::new(&mut sock), &s, &ctx, &tx) {
                    if !s.stopped() {
                        s.set_status(&ctx, &format!("reconnecting ({e})"));
                    }
                }
                shut(&s.relay);
                // the forward accepts a connection even with the bridge gone
                // (killed, the goggles restarted while plugged in), which then
                // ends at once: a few of those in a row, the bridge is set up again
                dropped = if t.elapsed() < Duration::from_secs(1) { dropped + 1 } else { 0 };
                if dropped >= 3 {
                    (link, dropped) = (None, 0);
                }
            }
            Err(e) => {
                s.set_status(&ctx, &e);
                link = None;
            }
        }
        pause(&s, 1);
    }
    drop(link);
}

/// Feeds the LiveView decoder without ever blocking the reader: when the decoder
/// is behind, the picture (or parameter set) is dropped — LiveView recovers at
/// the encoder's next full picture (every 2 s) — so the drone's frames for the
/// Studio are never held up behind it on the shared relay. Only a gone decoder
/// is an error.
fn feed_decoder(tx: &mpsc::SyncSender<(Vec<u8>, u64)>, unit: (Vec<u8>, u64)) -> Result<(), String> {
    match tx.try_send(unit) {
        Ok(()) | Err(mpsc::TrySendError::Full(_)) => Ok(()),
        Err(mpsc::TrySendError::Disconnected(_)) => Err("decoder stopped".into()),
    }
}

/// Reads one relay connection: while the LiveView is on, the share encoder's
/// stream (the first share slot that sends a picture, then any new encoder: DJI
/// makes one when the goggles' video restarts, e.g. at the Studio's start
/// picture) for the window; while the Studio output is on, the drone's stream
/// (its largest picture: RealView's PiP inset is 640x360) and the OSD zones for
/// it.
fn read(r: &mut Relay, s: &Shared, ctx: &egui::Context, tx: &mpsc::SyncSender<(Vec<u8>, u64)>) -> Result<(), String> {
    let mut params: [Vec<u8>; 8] = Default::default();
    let mut main: Option<usize> = None;
    // the drone's stream: picture area per slot, the slot sent to the Studio,
    // frames possibly missing before the next one, tap drops per slot
    let mut area = [0usize; 4];
    let mut native: Option<usize> = None;
    let mut gap = true;
    let mut dropped: [Option<u32>; 4] = [None; 4];
    let mut drone = DroneAcc::default();
    let mut caplog = capture::CapLog::new();
    while !s.stopped() {
        if let Some(d) = drone.tick() {
            // the Studio's figures for OBS show the latency measured here: kept
            // through a second without a measure, gone with the drone's video
            if let Some(o) = s.studio.lock().unwrap().as_ref() {
                match d.as_ref().map(|d| d.latency_ms) {
                    None => o.set_latency(None),
                    Some(Some(ms)) => o.set_latency(Some(ms)),
                    Some(None) => {}
                }
            }
            s.stats.lock().unwrap().drone = d;
        }
        if caplog.on() {
            let note = s.studio.lock().unwrap().as_ref().map(|o| o.diag()).unwrap_or_default();
            caplog.tick(s.live(), !note.is_empty(), &note);
        }
        match r.next_msg()? {
            Msg::Status { text, capture } => {
                let mut st = s.stats.lock().unwrap();
                if capture && st.capture_off {
                    // the capture has just started: a new media server, so a
                    // new share to set up
                    st.hint = None;
                    s.renew.store(true, Ordering::Relaxed);
                }
                st.capture_off = !capture;
                if !capture {
                    st.hint = Some(HINT_INACTIVE.into());
                }
                st.status = text;
                drop(st);
                ctx.request_repaint();
            }
            Msg::Osd(p) => {
                if let Some(o) = s.studio.lock().unwrap().as_ref() {
                    o.osd(p);
                }
            }
            // the drone's frames while the Studio is off: their size and, from
            // when the tap saw them, the latency of the drone's video to here
            Msg::Notice { slot, size, t_us } => {
                if slot < 4 {
                    let off = *s.clock_off.lock().unwrap();
                    let lat = t_us.zip(off).map(|(t, o)| pc_us() as i64 - (t as i64 - o));
                    drone.add(slot as usize, size as usize, lat);
                }
            }
            Msg::Frame(f) if f.slot < 4 => {
                let slot = f.slot as usize;
                if f.flags & 1 == 0 {
                    caplog.add(slot, f.data.len(), f.dropped, f.seq);
                    let off = *s.clock_off.lock().unwrap();
                    drone.add(slot, f.data.len(), off.map(|o| pc_us() as i64 - (f.t_us as i64 - o)));
                }
                drone.params(slot, &f.data);
                let sps = crate::h264::sps_size(&f.data);
                let studio = s.studio.lock().unwrap();
                let Some(o) = studio.as_ref() else { continue };
                let size = sps.map(|(w, h)| w * h);
                if f.flags & 1 != 0 {
                    area[slot] = size.unwrap_or(area[slot]);
                    params[slot] = f.data;
                    if native == Some(slot) {
                        o.params(&params[slot]);
                    }
                    continue;
                }
                // a stream that (re)starts with a picture at least as large as
                // the current one takes over (a restarted pipeline)
                let take = match native {
                    None => true,
                    Some(m) => m != slot && (size.is_some_and(|a| a >= area[m]) || area[slot] > area[m]),
                };
                if let Some(a) = size {
                    area[slot] = a;
                }
                if take {
                    native = Some(slot);
                    gap = true;
                    if !params[slot].is_empty() {
                        o.params(&params[slot]);
                    }
                }
                if native != Some(slot) {
                    continue;
                }
                let lost = dropped[slot].is_some_and(|d| f.dropped > d);
                dropped[slot] = Some(f.dropped);
                o.video(f.data, f.t_us, gap || lost);
                gap = false;
            }
            Msg::Frame(f) => {
                let slot = f.slot as usize;
                if f.flags & 1 == 0 {
                    caplog.add(slot, f.data.len(), f.dropped, f.seq);
                }
                // the LiveView switched off: its last pictures on the way
                if slot >= 8 || !s.live() {
                    continue;
                }
                if f.flags & 1 != 0 {
                    params[slot] = f.data;
                    if main == Some(slot) {
                        feed_decoder(tx, (params[slot].clone(), 0))?;
                    }
                    continue;
                }
                // a new encoder starts its session with its parameter sets
                let new_session = main.is_some_and(|m| m != slot) && crate::h264::sps_size(&f.data).is_some();
                let m = match main {
                    Some(m) if !new_session => m,
                    _ => {
                        // the tap's cached parameter sets, then the pictures
                        if !params[slot].is_empty() {
                            feed_decoder(tx, (params[slot].clone(), 0))?;
                        }
                        *main.insert(slot)
                    }
                };
                if slot != m {
                    continue;
                }
                s.last_unit.store(pc_us(), Ordering::Relaxed);
                feed_decoder(tx, (f.data, f.t_us))?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- watchdog

fn open_clock(adb: &Adb, s: &Shared) -> Option<capture::Clock> {
    // the app's g3stream (with --clock) must be the one on the goggles
    (s.streamer)(adb).ok()?;
    capture::Clock::open(adb, &s.clock)
}

fn pause(s: &Shared, secs: u64) {
    let t = Instant::now();
    while !s.stopped() && t.elapsed() < Duration::from_secs(secs) {
        thread::sleep(Duration::from_millis(100));
    }
}

/// A new share session, the relay untouched: its share client subscribes again
/// by itself within a second or two.
fn renew(adb: &Adb, s: &Shared, ctx: &egui::Context) {
    s.set_status(ctx, "new share session…");
    if let Err(e) = capture::fresh_share(adb, false) {
        s.set_status(ctx, &e);
    }
}

fn watch(adb: Arc<Adb>, s: Shared, ctx: egui::Context) {
    let mut session: Option<capture::Clock> = None;
    // last dji_glasses pid seen (0: not known yet)
    let mut glasses = 0u32;
    // new share sessions due after a UI restart
    let mut due: Vec<Instant> = Vec::new();
    let mut share_checked: Option<Instant> = None;
    // checks in a row with the share sending (almost) nothing while the
    // LiveView is on (a healthy share sends 60 to 100 pictures a second, even
    // of a still screen), and the last restart of DJI's share service
    let mut slow = 0u32;
    let mut service_restarted: Option<Instant> = None;
    while !s.stopped() {
        pause(&s, 1);
        if s.stopped() {
            break;
        }
        if session.is_none() {
            session = open_clock(&adb, &s);
            if session.is_none() {
                pause(&s, 2);
                continue;
            }
        }
        let Some(pid) = session.as_mut().unwrap().ping() else {
            session = None;
            capture::kill(&s.clock);
            pause(&s, 2);
            continue;
        };
        *s.clock_off.lock().unwrap() = session.as_ref().unwrap().offset();
        // the window's own set-up comes first
        if !s.ready.load(Ordering::Relaxed) {
            continue;
        }

        // UI restart: pid 0 while it restarts, then a new pid
        if pid == 0 {
            if glasses != 0 {
                s.set_status(&ctx, "goggles interface restarting…");
            }
            continue;
        }
        if glasses != 0 && pid != glasses {
            let now = Instant::now();
            due = vec![now + Duration::from_secs(5), now + Duration::from_secs(20)];
        }
        glasses = pid;
        let due_now = due.first().is_some_and(|t| Instant::now() >= *t);
        if due_now {
            due.remove(0);
        }
        // only a LiveView that is on has a share session to renew
        if (due_now | s.renew.swap(false, Ordering::Relaxed)) && s.live() {
            renew(&adb, &s, &ctx);
            continue;
        }

        let last = s.last_unit.load(Ordering::Relaxed);
        let idle = s.live() && last != 0 && pc_us().saturating_sub(last) > 6_000_000;
        // no picture for 6 s while the capture runs: a new share session (at
        // most every 10 s), as switching the LiveView off and on does — the
        // share switched off on the goggles, or a session lost when the media
        // server restarted with the tap at the window's opening. Should that
        // not bring pictures, the restart of DJI's share service below follows.
        if idle
            && !s.stats.lock().unwrap().capture_off
            && share_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(10))
        {
            share_checked = Some(Instant::now());
            slow = 0;
            renew(&adb, &s, &ctx);
            continue;
        }

        // DJI's share service stuck: fewer than 5 pictures a second for 6 s,
        // while the capture runs; at most one restart every 30 s
        let (ups, capture_off) = {
            let st = s.stats.lock().unwrap();
            (st.ups, st.capture_off)
        };
        slow = if s.live() && last != 0 && !capture_off && ups < 5.0 { slow + 1 } else { 0 };
        if slow >= 6 && service_restarted.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
            slow = 0;
            service_restarted = Some(Instant::now());
            s.set_status(&ctx, "DJI's share service stuck: restarted…");
            if let Err(e) = capture::restart_share_service(&adb) {
                s.set_status(&ctx, &e);
            }
            continue;
        }

        // no picture for a while: the decoder's per-second figures are stale
        if s.live() && last != 0 && pc_us().saturating_sub(last) > 1_500_000 {
            let mut st = s.stats.lock().unwrap();
            if st.fps > 0.0 || st.latency_ms.is_some() || st.drone.is_some() {
                st.fps = 0.0;
                st.mbps = 0.0;
                st.ups = 0.0;
                st.latency_ms = None;
                st.drone = None;
                if st.status == LIVE {
                    st.status = "waiting for a picture…".into();
                }
                drop(st);
                ctx.request_repaint();
            }
        }
    }
    capture::kill(&s.clock);
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    fn no_streamer() -> Streamer {
        Arc::new(|_: &Adb| Ok(()))
    }

    fn status(magic: &[u8; 4], text: &str) -> Vec<u8> {
        let mut v = magic.to_vec();
        v.extend_from_slice(&(text.len() as u16).to_le_bytes());
        v.extend_from_slice(text.as_bytes());
        v
    }

    fn frame(slot: u8, flags: u8, t_us: u64, data: &[u8]) -> Vec<u8> {
        let mut v = b"G3R1".to_vec();
        v.extend_from_slice(&(data.len() as u32).to_le_bytes());
        v.extend_from_slice(&t_us.to_le_bytes());
        v.extend_from_slice(&[0; 8]); // seq, dropped
        v.extend_from_slice(&[slot, flags, 0, 0]);
        v.extend_from_slice(data);
        v
    }

    /// One relay connection carrying `wire` (it ends with the data: Err).
    fn feed(wire: &[u8], s: &Shared, ctx: &egui::Context, tx: &mpsc::SyncSender<(Vec<u8>, u64)>) -> Result<(), String> {
        let mut w = wire;
        read(&mut Relay::new(&mut w), s, ctx, tx)
    }

    #[test]
    fn decodes_the_share_slot_with_its_parameter_sets() {
        // pc_us() counts from its first call: not 0 when the picture arrives
        pc_us();
        thread::sleep(Duration::from_millis(2));
        let s = Shared::new(true, no_streamer());
        let ctx = egui::Context::default();
        let (tx, rx) = mpsc::sync_channel(16);
        let mut wire = Vec::new();
        wire.extend(frame(0, 1, 0, &[0, 0, 1, 0x67, 1])); // the drone's: Studio off
        wire.extend(frame(4, 1, 0, &[0, 0, 1, 0x67, 2]));
        wire.extend(frame(0, 0, 10, &[0, 0, 1, 0x41, 3]));
        wire.extend(frame(4, 0, 20, &[0, 0, 1, 0x65, 4]));
        assert!(feed(&wire, &s, &ctx, &tx).is_err());
        let got: Vec<(Vec<u8>, u64)> = rx.try_iter().collect();
        assert_eq!(got, vec![(vec![0, 0, 1, 0x67, 2], 0), (vec![0, 0, 1, 0x65, 4], 20)]);
        assert!(s.last_unit.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn a_liveview_switched_off_shows_nothing() {
        let s = Shared::new(false, no_streamer());
        let ctx = egui::Context::default();
        let (tx, rx) = mpsc::sync_channel(16);
        let mut wire = frame(4, 1, 0, &[0, 0, 1, 0x67, 2]);
        wire.extend(frame(4, 0, 20, &[0, 0, 1, 0x65, 4]));
        assert!(feed(&wire, &s, &ctx, &tx).is_err());
        assert_eq!(rx.try_iter().count(), 0);
        assert_eq!(s.last_unit.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn follows_a_new_share_encoder() {
        let s = Shared::new(true, no_streamer());
        let ctx = egui::Context::default();
        let (tx, rx) = mpsc::sync_channel(16);
        let mut wire = Vec::new();
        wire.extend(frame(4, 0, 10, &[0, 0, 1, 0x65, 1]));
        // the goggles' video restarts: a new encoder on slot 5, SPS first
        let sps = [0, 0, 0, 1, 0x67, 0x64, 0, 0x34, 0xac, 0x4d, 0, 0xf0, 0x04, 0x4f, 0xcb, 0x35, 0x01, 0x01, 0x01, 0x40];
        wire.extend(frame(5, 0, 20, &sps));
        wire.extend(frame(4, 0, 30, &[0, 0, 1, 0x41, 2])); // the old one, late
        wire.extend(frame(5, 0, 40, &[0, 0, 1, 0x65, 3]));
        assert!(feed(&wire, &s, &ctx, &tx).is_err());
        let got: Vec<u64> = rx.try_iter().map(|(_, t)| t).collect();
        assert_eq!(got, vec![10, 20, 40]);
    }

    #[test]
    fn counts_the_drones_video_from_frames_and_notices() {
        let mut d = DroneAcc::default();
        assert_eq!(d.tick(), None);
        d.since = Some(Instant::now() - Duration::from_secs(1));
        // slot 0: the drone's stream (30 notices of 90 kB); slot 1: the PiP inset
        for _ in 0..30 {
            d.add(0, 90_000, None);
        }
        d.add(1, 5_000, Some(20_000));
        // the drone's SPS
        let sps = [0, 0, 0, 1, 0x67, 0x64, 0, 0x34, 0xac, 0x4d, 0, 0xe6, 0x04, 0x1f, 0x2c, 0xb3, 0x50, 0x10, 0x10, 0x14, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0xf0, 0x3c, 0x70, 0xca, 0x80];
        d.params(0, &sps);
        let got = d.tick().unwrap().unwrap();
        assert_eq!((got.size, got.codec), (Some((1832, 1032)), Some(crate::h264::Codec::H264)));
        assert!((29.0..30.5).contains(&got.fps), "{got:?}");
        assert!((21.0..21.7).contains(&got.mbps), "{got:?}");
        assert_eq!(got.latency_ms.map(|l| l.round()), Some(20.0));
        // nothing for a second: no video from the drone
        d.since = Some(Instant::now() - Duration::from_secs(1));
        assert_eq!(d.tick(), Some(None));
        // a latency of about nothing measured a little below zero (the clock is
        // known to a few milliseconds): still a latency, not a missing one
        d.add(0, 90_000, Some(-3_000));
        d.since = Some(Instant::now() - Duration::from_secs(1));
        assert_eq!(d.tick().unwrap().unwrap().latency_ms, Some(0.0));
    }

    #[test]
    fn a_capture_that_starts_gets_a_fresh_share_session() {
        let s = Shared::new(true, no_streamer());
        let ctx = egui::Context::default();
        let (tx, _rx) = mpsc::sync_channel(16);
        let mut wire = status(b"G3E0", "inactive");
        assert!(feed(&wire, &s, &ctx, &tx).is_err());
        assert!(s.stats.lock().unwrap().capture_off);
        wire = status(b"G3E1", "connected");
        assert!(feed(&wire, &s, &ctx, &tx).is_err());
        assert!(s.renew.load(Ordering::Relaxed));
        let st = s.stats.lock().unwrap();
        assert!(!st.capture_off && st.hint.is_none());
    }

    #[test]
    fn measures_the_display_latency() {
        let s = Shared::new(true, no_streamer());
        // goggles clock = PC clock + 1 s; pictures stamped 30 ms ago
        *s.clock_off.lock().unwrap() = Some(1_000_000);
        let shot = || {
            *s.latest.lock().unwrap() = Some(ColorImage::filled([2, 2], Color32::BLACK));
            s.stamp.store(pc_us() + 1_000_000 - 30_000, Ordering::Relaxed);
            assert!(s.take().is_some());
        };
        shot();
        thread::sleep(Duration::from_millis(1050));
        shot();
        let lat = s.stats.lock().unwrap().latency_ms.expect("latency");
        assert!((29.0..60.0).contains(&lat), "{lat}");
    }
}
