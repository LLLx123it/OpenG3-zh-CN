// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! The relay stream from the goggles' `g3stream --capture` process (read through
//! an `adb forward` tunnel, [`CaptureLink`]): the drone's frames for the studio
//! output, their size when a
//! frame is not relayed, the picked OSD zones of the interface, and the relay's
//! status. One message per item, little-endian, each tagged by a four-byte
//! magic; the studio's larger messages come in pieces (`G3F1`) with the
//! LiveView's frames in between, and are put back together by [`Relay`].
//!
//! On the goggles, `g3stream` reads the mods' abstract sockets (`@openg3_studio`,
//! `@openg3_osd`) and re-frames them into this `G3*` protocol for the PC; the
//! wire format here is the PC's half only. Deploying `g3stream` and switching
//! the capture on and off is the installer's job, not this module's.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, ChildStdin, ChildStdout};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::adb::Adb;

/// The studio script on the device (restarts the media server with the tap).
const SCRIPT_DEST: &str = "/data/local/tmp/openg3_studio.sh";
/// While these exist, the tap also relays the drone's stream and mod_theme
/// copies the picked OSD zones: the studio output.
const STUDIO_NATIVE: &str = "/data/local/tmp/openg3_studio_native";
const STUDIO_ZONES: &str = "/data/local/tmp/openg3_osd_zones";
/// The LiveView switch: while it exists, the capture keeps DJI's share session
/// open and relays its pictures (the LiveView mirror; the studio does not need
/// it).
const LIVE_FLAG: &str = "/data/local/tmp/openg3_live";
/// The goggles' Mods menu reads this to show "Studio output" on/off (present =
/// off). The LiveView & Studio window clears it when it starts the capture and
/// sets it when it stops, so the menu — and the OpenG3 app — mirror the state.
const NO_STUDIO: &str = "/data/openg3/no_studio";

/// Show the Studio capture as on (menu "Studio output" = On) or off, by the
/// `no_studio` flag the goggles' Mods menu reads. Pairs with [`script_start`] /
/// [`script_stop`]: the flag is only what the menu displays.
pub fn set_studio_on(adb: &Adb, on: bool) -> Result<(), String> {
    let cmd = if on {
        format!("rm -f {NO_STUDIO} && echo OK")
    } else {
        format!("mkdir -p /data/openg3 && touch {NO_STUDIO} && echo OK")
    };
    adb.shell(&cmd, 10).map(|_| ())
}

/// The capture's media server.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum State {
    /// our media server instance runs with the tap (its pid)
    Running(u32),
    /// DJI's own media server
    Stock,
}

fn parse_state(out: &str) -> Option<State> {
    for l in out.lines() {
        let l = l.trim();
        if let Some(p) = l.strip_prefix("RUNNING ") {
            return p.trim().parse().ok().map(State::Running);
        }
        if l == "STOCK" {
            return Some(State::Stock);
        }
    }
    None
}

/// Whether the capture (tapped media server) is running on the goggles.
pub fn status(adb: &Adb) -> Result<State, String> {
    let out = adb.shell(&format!("[ -f {SCRIPT_DEST} ] && sh {SCRIPT_DEST} status || echo STOCK"), 15)?;
    parse_state(&out).ok_or_else(|| format!("capture state unreadable: {}", out.trim()))
}

/// Run the already-deployed studio script (`start` or `stop`) and read back the
/// media server's state. Deploying the script and its tap is the installer's
/// job; this only drives the script.
fn script(adb: &Adb, cmd: &str) -> Result<State, String> {
    let out = adb.shell(&format!("[ -f {SCRIPT_DEST} ] && sh {SCRIPT_DEST} {cmd} || echo NOSCRIPT"), 40)?;
    parse_state(&out).ok_or_else(|| format!("capture {cmd}: {}", out.trim()))
}

/// Start the capture: restart the media server with the tap. The goggles' video
/// stops for a few seconds (on the ground only).
pub fn script_start(adb: &Adb) -> Result<State, String> {
    script(adb, "start")
}

/// Stop the capture: DJI's own media server comes back.
pub fn script_stop(adb: &Adb) -> Result<State, String> {
    script(adb, "stop")
}

/// Make sure the tapped media server is up for a studio-only client (the
/// Bridge), which never installs the mods and assumes OpenG3's device files are
/// already there (the persistent mods, or a prior install by the main app):
/// SELinux permissive, then start the capture when DJI's own server is running.
/// Pushes nothing — deploying the files is the installer's job, not a studio
/// client's. Starting restarts the goggles' video server (a few seconds, on the
/// ground only).
pub fn ensure_running(adb: &Adb, log: crate::provision::Log) -> Result<(), String> {
    crate::provision::ensure_permissive(adb, log)?;
    match status(adb)? {
        State::Running(_) => Ok(()),
        State::Stock => match script_start(adb)? {
            State::Running(_) => Ok(()),
            State::Stock => Err("the tapped media server did not come up — are the mods installed?".into()),
        },
    }
}

/// Switch the capture's studio extras on (with these OSD zones, interface pixels
/// x, y, w, h) or off (`None`): the drone-stream relay and the OSD-zone copy.
pub fn studio_files(adb: &Adb, zones: Option<&[[u16; 4]]>) -> Result<(), String> {
    let cmd = match zones {
        Some(z) => {
            let lines: String = z.iter().map(|[x, y, w, h]| format!("{x} {y} {w} {h}\\n")).collect();
            format!("printf '{lines}' > {STUDIO_ZONES}.new && mv {STUDIO_ZONES}.new {STUDIO_ZONES} && touch {STUDIO_NATIVE} && echo OK")
        }
        None => format!("rm -f {STUDIO_NATIVE} {STUDIO_ZONES} && echo OK"),
    };
    if adb.shell(&cmd, 10)?.contains("OK") {
        Ok(())
    } else {
        Err("studio settings not written to the goggles".into())
    }
}

/// Switch the LiveView on or off on the goggles (the relay reads it every
/// 250 ms; off, DJI's share session ends and its encoder stops).
pub fn live_flag(adb: &Adb, on: bool) -> Result<(), String> {
    let cmd = if on { format!("touch {LIVE_FLAG} && echo OK") } else { format!("rm -f {LIVE_FLAG} && echo OK") };
    if adb.shell(&cmd, 10)?.contains("OK") {
        Ok(())
    } else {
        Err("LiveView switch not written to the goggles".into())
    }
}

// ── The LiveView's share session and encoder ────────────────────────────────

/// The LiveView's ceilings, Mbit/s as they arrive on the PC (0: DJI's own,
/// about 22 Mbit/s); lower leaves more of the USB link to the Studio. The pick
/// is kept in the data dir as `liveview.txt` ("max_mbps N").
pub const LIVE_MBPS: [u32; 5] = [0, 20, 16, 12, 8];
const LIVE_MBPS_DEFAULT: u32 = 16;

fn live_file() -> std::path::PathBuf {
    crate::data_dir().join("liveview.txt")
}

/// The LiveView's ceiling picked last (Mbit/s, see [`LIVE_MBPS`]).
pub fn live_mbps() -> u32 {
    std::fs::read_to_string(live_file())
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.trim().strip_prefix("max_mbps ")?.trim().parse().ok()))
        .filter(|v| LIVE_MBPS.contains(v))
        .unwrap_or(LIVE_MBPS_DEFAULT)
}

pub fn set_live_mbps(v: u32) -> Result<(), String> {
    std::fs::create_dir_all(crate::data_dir()).map_err(|e| e.to_string())?;
    std::fs::write(live_file(), format!("max_mbps {v}\n")).map_err(|e| e.to_string())
}

/// The share encoder's bps_max for a ceiling. The encoder budgets each picture
/// as if it made 30 a second, while the capture keeps all 60: half the ceiling
/// keeps what arrives under it (measured, drone's video at 60 img/s: bps_max
/// 6, 9, 12 M -> 11, 15, 20 Mbit/s). DJI's 18 M is lowered further by its own
/// link estimate (about 22 Mbit/s).
fn encoder_bps(ceiling: u32) -> u64 {
    if ceiling == 0 {
        18_000_000
    } else {
        u64::from(ceiling) * 500_000
    }
}

/// DJI's share encoder settings, and the SHA-256 of the analysed copy
/// (firmware 01.00.1600).
const ENCODER_STOCK: &str = "/etc/ZV902_lv_venc_period_gdr.json";
const ENCODER_STOCK_SHA: &str = "c6bbf3e0f0c22d31a8e2f5be7009d5af0fc65f7d96f001bbb568eabcc352492b";
/// OpenG3's settings, read by the share encoder instead while the tap is
/// loaded (openg3_tap.so redirects its fopen).
const ENCODER_DEST: &str = "/data/local/tmp/openg3_venc.json";

/// Shell that writes OpenG3's encoder settings, made on the goggles from DJI's
/// own file (none of DJI's is shipped): a full picture on request instead of
/// gradual refresh (ONDEMANDI_LIVEVIEW: the tap lets one through every 2 s, so
/// the picture is always clean and a decoder can join), the whole bitrate the
/// share is given (bps_discount 1 instead of 0.8), and bps_max for the
/// ceiling. Only from the analysed copy; the result is checked before it is
/// put in place, else DJI's settings stay in use.
fn encoder_script(bps: u64) -> String {
    let tmp = format!("{ENCODER_DEST}.new");
    format!(
        "if sha256sum {ENCODER_STOCK} 2>/dev/null | grep -q {ENCODER_STOCK_SHA}; then \
           sed -e 's/\\(\"codec_enc_mode\"[[:space:]]*:[[:space:]]*\\)\"[^\"]*\"/\\1\"DUSS_WL_VENC_MODE_ONDEMANDI_LIVEVIEW\"/' \
               -e 's/\\(\"bps_discount\"[[:space:]]*:[[:space:]]*\\)[0-9.]*/\\11/' \
               -e 's/\\(\"bps_max\"[[:space:]]*:[[:space:]]*\\)[0-9]*/\\1{bps}/' {ENCODER_STOCK} > {tmp} && \
           grep -q '\"codec_enc_mode\"[[:space:]]*:[[:space:]]*\"DUSS_WL_VENC_MODE_ONDEMANDI_LIVEVIEW\"' {tmp} && \
           grep -q '\"bps_discount\"[[:space:]]*:[[:space:]]*1,' {tmp} && \
           grep -q '\"bps_max\"[[:space:]]*:[[:space:]]*{bps},' {tmp} && \
           chmod 644 {tmp} && mv {tmp} {ENCODER_DEST} && echo OK || {{ rm -f {tmp} {ENCODER_DEST}; echo FAILED; }}; \
         else rm -f {ENCODER_DEST}; echo STOCK; fi"
    )
}

/// OpenG3's encoder settings on the goggles, with the LiveView's ceiling, when
/// DJI's are the analysed ones (else DJI's stay in use). The encoder reads
/// them when a share session starts.
pub fn ensure_encoder(adb: &Adb) -> Result<(), String> {
    let out = adb.shell(&encoder_script(encoder_bps(live_mbps())), 15)?;
    if out.contains("OK") || out.contains("STOCK") {
        Ok(())
    } else {
        Err("LiveView encoder settings not written (DJI's stay in use)".into())
    }
}

/// A new share session, in one adb call (about 2.5 s): the share takes the
/// goggles' screen (DJI's `stream_source_type` 1, its default), is switched off
/// and on (the encoder reads its settings again and forgets its clients), then
/// both are read back. `end_relays` first ends the `g3stream --capture` relays
/// left by an earlier window (their share client with them).
pub fn fresh_share(adb: &Adb, end_relays: bool) -> Result<(), String> {
    let kill = if end_relays { "pkill -f 'g3stream --[c]apture'; " } else { "" };
    let out = adb.shell(
        &format!(
            "{kill}( printf '8\\nstream_source_type 0 1\\n8\\nliveview_wifi_share_enable_state 1 0\\n'; sleep 1; \
             printf '8\\nliveview_wifi_share_enable_state 1 1\\n'; sleep 0.5; \
             printf '9\\nstream_source_type 0\\n9\\nliveview_wifi_share_enable_state 1\\n'; sleep 0.5; \
             printf 'x\\n' ) | test_binder 2>&1"
        ),
        20,
    )?;
    let gets: Vec<&str> = out.lines().filter(|l| l.contains("get param succeed")).collect();
    match gets[..] {
        [src, share] if src.contains("valInt 1 ") && share.contains("valBool 1") => Ok(()),
        _ => Err("LiveView share not confirmed".into()),
    }
}

/// DJI's share service restarted by init: dji_sw_uav serves the share and is
/// fed by the media server. Seen stuck on-device: its log looping "wait empty
/// buffer available", the share encoder down to 2 pictures a second; a restart
/// brings the full rate back at once. Needs SELinux permissive (as the capture
/// does).
pub fn restart_share_service(adb: &Adb) -> Result<(), String> {
    adb.shell("setprop ctl.restart dji_sw_uav; echo OK", 10).map(|_| ())
}

/// End the `g3stream --capture` relays left by an earlier window (with their
/// share client), when the share itself is not to be renewed.
pub fn end_relays(adb: &Adb) -> Result<(), String> {
    adb.shell("pkill -f 'g3stream --[c]apture'; echo OK", 10).map(|_| ())
}

/// Restart the goggles' video pipeline (DJI's media work mode IDLE then
/// LIVEVIEW, through test_binder): the drone's stream starts again from a full
/// picture, so a studio player can join on it. The goggles' video freezes about
/// half a second: on the ground only.
pub fn resync(adb: &Adb) -> Result<(), String> {
    let out = adb.shell("( printf 'm\\n0\\n'; sleep 1; printf 'm\\n1\\n'; sleep 2; printf 'x\\n' ) | test_binder 2>&1", 30)?;
    if out.matches("cmd excute succeed").count() >= 2 {
        Ok(())
    } else {
        Err(format!("start picture not confirmed: {}", out.lines().last().unwrap_or("").trim()))
    }
}

// ── The relay's transport ────────────────────────────────────────────────────

/// TCP port of the relay tunnel: `adb forward` on the PC, a `toybox nc` bridge
/// on the goggles. Distinct from the simulator's (8099) and the overlay
/// corner's (8098).
const CAP_PORT: u16 = 8097;

/// The relay's transport: an `adb forward` tunnel to a `toybox nc` bridge
/// that runs a fresh `g3stream --capture` per connection, its stdout the
/// socket. Measured on the goggles' USB link (64 MB, goggles to PC): 215 Mbit/s
/// through the tunnel, 47 through `adb exec-out` — too little for the armed
/// drone's 60 Mbit/s with the LiveView beside it (the Studio stayed near 20).
///
/// [`open`](CaptureLink::open) sets the bridge up once; [`connect_relay`] then
/// makes a relay connection, reconnectable as the stream (re)starts; closing the
/// socket ends that `g3stream`. Dropping the link removes the forward and the
/// bridge. The tapped media server is the caller's job; the `nc` bind needs
/// SELinux permissive, which `open` ensures.
pub struct CaptureLink {
    adb: Arc<Adb>,
}

impl CaptureLink {
    pub fn open(adb: Arc<Adb>) -> Result<CaptureLink, String> {
        crate::provision::ensure_permissive(&adb, &|_| {})?;
        adb.forward(CAP_PORT, CAP_PORT)?;
        // a stale bridge is killed in a command of its own: `pkill -f 'nc -L
        // -p P'` in the launching shell would match that shell too
        let _ = adb.shell(&format!("pkill -f 'nc -L -p {CAP_PORT}' 2>/dev/null; true"), 8);
        if let Err(e) = adb.shell(
            &format!(
                "trap '' HUP; setsid toybox nc -L -p {CAP_PORT} \
                 sh -c '/data/local/tmp/g3stream --capture' </dev/null >/dev/null 2>&1 &"
            ),
            10,
        ) {
            adb.forward_remove(CAP_PORT);
            return Err(e);
        }
        // let nc bind before the first connection
        std::thread::sleep(Duration::from_millis(400));
        Ok(CaptureLink { adb })
    }
}

impl Drop for CaptureLink {
    fn drop(&mut self) {
        let _ = self.adb.shell(&format!("pkill -f 'nc -L -p {CAP_PORT}' 2>/dev/null; true"), 8);
        self.adb.forward_remove(CAP_PORT);
    }
}

/// One relay connection through the [`CaptureLink`] (a fresh `g3stream
/// --capture`), retried briefly while the bridge binds.
pub fn connect_relay() -> Result<TcpStream, String> {
    let mut last = String::new();
    for _ in 0..30 {
        match TcpStream::connect(("127.0.0.1", CAP_PORT)) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => {
                last = e.to_string();
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    Err(format!("capture tunnel: {last}"))
}

// ── Diagnostic: per-second relay figures (off unless OPENG3_CAPLOG is set) ────

/// Writes, once a second, the capture relay's per-slot figures to the file named
/// by the `OPENG3_CAPLOG` environment variable: pictures a second, Mbit/s, the
/// frames the tap dropped (`drop`: the relay read it too slowly) and all the
/// frames missing on the way (`miss`, from the tap's frame numbers: `miss` above
/// `drop` = frames lost after the tap, in the relay's queue). Slots 0-3 are the
/// drone's streams (the Studio), 4-7 the share encoder (the LiveView). Does
/// nothing, at no cost, when the variable is unset.
pub struct CapLog {
    path: Option<std::path::PathBuf>,
    since: std::time::Instant,
    frames: [u32; 8],
    bytes: [u64; 8],
    seen: [bool; 8],
    /// the tap's latest running drop count per slot, and the value last flushed
    drop_now: [u32; 8],
    drop_prev: [u32; 8],
    /// the tap's number of the slot's last frame, and frames missing since
    last_seq: [Option<u32>; 8],
    miss: [u32; 8],
}

impl Default for CapLog {
    fn default() -> Self {
        Self::new()
    }
}

impl CapLog {
    pub fn new() -> Self {
        CapLog {
            path: std::env::var_os("OPENG3_CAPLOG").map(std::path::PathBuf::from),
            since: std::time::Instant::now(),
            frames: [0; 8],
            bytes: [0; 8],
            seen: [false; 8],
            drop_now: [0; 8],
            drop_prev: [0; 8],
            last_seq: [None; 8],
            miss: [0; 8],
        }
    }

    /// Whether logging is on: callers skip their own bookkeeping when it is not.
    pub fn on(&self) -> bool {
        self.path.is_some()
    }

    /// Count one picture frame on a slot: its bytes, the tap's running drop count
    /// for that slot and the tap's number of the frame.
    pub fn add(&mut self, slot: usize, bytes: usize, dropped: u32, seq: u32) {
        if self.path.is_none() || slot >= 8 {
            return;
        }
        self.frames[slot] += 1;
        self.bytes[slot] += bytes as u64;
        self.drop_now[slot] = dropped;
        if let Some(l) = self.last_seq[slot] {
            // a smaller number: a new stream on the slot, nothing missing
            if seq > l {
                self.miss[slot] += seq - l - 1;
            }
        }
        self.last_seq[slot] = Some(seq);
        self.seen[slot] = true;
    }

    /// Flush a line once a second (a cheap no-op within the second, or when off).
    /// `live`/`studio` record which outputs were running; `note` anything else
    /// worth a look (e.g. what the OBS window got).
    pub fn tick(&mut self, live: bool, studio: bool, note: &str) {
        let Some(path) = self.path.clone() else { return };
        let dt = self.since.elapsed().as_secs_f32();
        if dt < 1.0 {
            return;
        }
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let mut line = format!("{ms} live={} studio={}", live as u8, studio as u8);
        for slot in 0..8 {
            if self.seen[slot] {
                let fps = self.frames[slot] as f32 / dt;
                let mbps = self.bytes[slot] as f32 * 8.0 / dt / 1e6;
                let d = self.drop_now[slot].saturating_sub(self.drop_prev[slot]);
                line += &format!(
                    " | s{slot}={fps:.0}f/{mbps:.1}M drop+{d} miss+{}",
                    self.miss[slot]
                );
                self.drop_prev[slot] = self.drop_now[slot];
            }
        }
        if !note.is_empty() {
            line += " | ";
            line += note;
        }
        line.push('\n');
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let _ = f.write_all(line.as_bytes());
        }
        self.since = std::time::Instant::now();
        self.frames = [0; 8];
        self.bytes = [0; 8];
        self.seen = [false; 8];
        self.miss = [0; 8];
    }
}

/// One frame from `g3stream --capture`.
pub struct Frame {
    /// goggles' monotonic clock (us) when the tap copied it
    pub t_us: u64,
    /// the tap's number of the frame on its slot (gaps: frames missing)
    pub seq: u32,
    /// frames the tap dropped on this slot (reader too slow)
    pub dropped: u32,
    /// 0-3 the drone's streams, 4-7 the share encoder's
    pub slot: u8,
    /// 1 = the tap's cached parameter sets (SPS/PPS), sent first
    pub flags: u8,
    pub data: Vec<u8>,
}

/// One OSD zone of the goggles' interface, premultiplied B, G, R, A.
#[derive(Clone, PartialEq)]
pub struct OsdPatch {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub px: Vec<u8>,
}

pub enum Msg {
    Frame(Frame),
    /// a frame of the drone's stream that is not relayed: its slot, size and,
    /// from a current relay, when the tap saw it (goggles' clock, us)
    Notice { slot: u8, size: u32, t_us: Option<u64> },
    /// relay status; `capture` false when the tap is not running
    Status { text: String, capture: bool },
    Osd(OsdPatch),
}

fn read_exact(r: &mut dyn Read, n: usize) -> Result<Vec<u8>, String> {
    let mut b = vec![0u8; n];
    r.read_exact(&mut b).map_err(|_| "relay stream closed".to_string())?;
    Ok(b)
}

/// The relay stream, message by message: the studio's messages come in pieces
/// (`G3F1`) with the LiveView's in between; they are put back together here.
pub struct Relay<'a> {
    r: &'a mut dyn Read,
    /// the message whose pieces are coming
    part: Vec<u8>,
}

impl<'a> Relay<'a> {
    pub fn new(r: &'a mut dyn Read) -> Self {
        Self { r, part: Vec::new() }
    }

    /// Next whole message.
    pub fn next_msg(&mut self) -> Result<Msg, String> {
        loop {
            let magic = read_exact(self.r, 4)?;
            if &magic[..] != b"G3F1" {
                return parse(&magic, self.r);
            }
            let h = read_exact(self.r, 5)?;
            let n = u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
            if n == 0 || self.part.len() + n > (8 << 20) + 64 {
                return Err("invalid chunk".into());
            }
            self.part.extend_from_slice(&read_exact(self.r, n)?);
            if h[4] == 0 {
                let whole = std::mem::take(&mut self.part);
                let mut r = &whole[..];
                let magic = read_exact(&mut r, 4)?;
                return parse(&magic, &mut r);
            }
        }
    }
}

// ------------------------------------------------------------------- clock

/// Microseconds on the PC's monotonic clock (origin: first call): what the
/// latencies are measured on.
pub fn pc_us() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// The goggles' clock against the PC's, through a `g3stream --clock` session:
/// each ping gets their monotonic clock (the one the tap stamps the drone's
/// frames with) and dji_glasses' pid. The offset is the one of the fastest of
/// the last 20 round trips.
pub(crate) struct Clock {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// (round trip, goggles' clock − PC's), µs
    samples: VecDeque<(u64, i64)>,
}

impl Clock {
    /// Starts the session; its process goes in `proc`, where ending it
    /// ([`kill`]) unblocks a ping from another thread.
    pub(crate) fn open(adb: &Adb, proc: &Mutex<Option<Child>>) -> Option<Self> {
        let mut child = adb.spawn_duplex("/data/local/tmp/g3stream --clock").ok()?;
        let stdin = child.stdin.take()?;
        let stdout = BufReader::new(child.stdout.take()?);
        *proc.lock().unwrap() = Some(child);
        Some(Self { stdin, stdout, samples: VecDeque::new() })
    }

    /// One round trip: dji_glasses' pid (0 while it restarts), or None when
    /// the session is gone.
    pub(crate) fn ping(&mut self) -> Option<u32> {
        let t0 = pc_us();
        self.stdin.write_all(b"\n").and_then(|_| self.stdin.flush()).ok()?;
        let mut line = String::new();
        if self.stdout.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let (dev, pid) = parse_reply(&line)?;
        let t1 = pc_us();
        self.samples.push_back((t1 - t0, dev as i64 - ((t0 + t1) / 2) as i64));
        if self.samples.len() > 20 {
            self.samples.pop_front();
        }
        Some(pid)
    }

    /// The goggles' clock minus the PC's, µs (None before the first ping).
    pub(crate) fn offset(&self) -> Option<i64> {
        best_offset(&self.samples)
    }
}

/// Ends the process in `proc`, if any.
pub(crate) fn kill(proc: &Mutex<Option<Child>>) {
    if let Some(mut c) = proc.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// A `--clock` reply: the goggles' clock (µs) and dji_glasses' pid.
fn parse_reply(line: &str) -> Option<(u64, u32)> {
    let mut it = line.split_whitespace();
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

/// The offset (goggles − PC, µs) of the sample with the shortest round trip.
fn best_offset(samples: &VecDeque<(u64, i64)>) -> Option<i64> {
    samples.iter().min_by_key(|(rtt, _)| *rtt).map(|(_, off)| *off)
}

/// Next message of the relay stream, given in one piece.
#[cfg(test)]
pub fn read_msg(r: &mut dyn Read) -> Result<Msg, String> {
    let magic = read_exact(r, 4)?;
    parse(&magic, r)
}

/// The message after its magic.
fn parse(magic: &[u8], r: &mut dyn Read) -> Result<Msg, String> {
    match magic {
        b"G3R1" => {
            let h = read_exact(r, 24)?;
            let len = u32::from_le_bytes(h[0..4].try_into().unwrap()) as usize;
            if len == 0 || len > 8 << 20 {
                return Err("invalid frame".into());
            }
            Ok(Msg::Frame(Frame {
                t_us: u64::from_le_bytes(h[4..12].try_into().unwrap()),
                seq: u32::from_le_bytes(h[12..16].try_into().unwrap()),
                dropped: u32::from_le_bytes(h[16..20].try_into().unwrap()),
                slot: h[20],
                flags: h[21],
                data: read_exact(r, len)?,
            }))
        }
        // a relay older than the app (no time): the PC pushes its own g3stream
        // when a window opens, so this only lasts until then
        b"G3N1" => {
            let b = read_exact(r, 5)?;
            Ok(Msg::Notice { slot: b[4], size: u32::from_le_bytes([b[0], b[1], b[2], b[3]]), t_us: None })
        }
        b"G3N2" => {
            let b = read_exact(r, 13)?;
            Ok(Msg::Notice {
                slot: b[4],
                size: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                t_us: Some(u64::from_le_bytes(b[5..13].try_into().unwrap())),
            })
        }
        b"G3E0" | b"G3E1" => {
            let l = read_exact(r, 2)?;
            let n = u16::from_le_bytes([l[0], l[1]]) as usize;
            let text = String::from_utf8_lossy(&read_exact(r, n)?).into_owned();
            Ok(Msg::Status { text, capture: magic == b"G3E1" })
        }
        b"G3O1" => {
            let l = read_exact(r, 4)?;
            let len = u32::from_le_bytes([l[0], l[1], l[2], l[3]]) as usize;
            if !(8..=8 + (4 << 20)).contains(&len) {
                return Err("invalid OSD zone".into());
            }
            let b = read_exact(r, len)?;
            let v = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
            let (x, y, w, h) = (v(0), v(2), v(4), v(6));
            if 8 + w as usize * h as usize * 4 != len {
                return Err("invalid OSD zone".into());
            }
            Ok(Msg::Osd(OsdPatch { x, y, w, h, px: b[8..].to_vec() }))
        }
        _ => Err("relay stream out of sync".into()),
    }
}

/// H.264 NAL unit types at each Annex-B start code.
pub fn nal_types(b: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    let mut i = 0;
    while i + 3 < b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            v.push(b[i + 3] & 0x1f);
            i += 3;
        } else {
            i += 1;
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_clock_replies() {
        assert_eq!(parse_reply("2798061481 11860\n"), Some((2798061481, 11860)));
        assert_eq!(parse_reply("12 0"), Some((12, 0)));
        assert_eq!(parse_reply("garbage"), None);
        assert_eq!(parse_reply(""), None);
    }

    #[test]
    fn keeps_the_offset_of_the_fastest_round_trip() {
        let s: VecDeque<(u64, i64)> = [(9000, 500), (1200, 120), (4000, -80)].into_iter().collect();
        assert_eq!(best_offset(&s), Some(120));
        assert_eq!(best_offset(&VecDeque::new()), None);
    }

    #[test]
    fn the_encoder_settings_follow_the_ceiling_and_only_touch_three_fields() {
        assert_eq!((encoder_bps(0), encoder_bps(16)), (18_000_000, 8_000_000));
        assert!(LIVE_MBPS.contains(&LIVE_MBPS_DEFAULT));
        let s = encoder_script(8_000_000);
        assert!(s.contains(ENCODER_STOCK_SHA) && s.contains("ONDEMANDI_LIVEVIEW") && s.contains("\\18000000/"));
        assert!(s.contains(&format!("mv {ENCODER_DEST}.new {ENCODER_DEST}")));
        assert_eq!(s.matches(" -e ").count(), 3);
        assert!(!s.contains("> /etc") && !s.contains("> /system"));
    }

    #[test]
    fn parses_script_states() {
        assert_eq!(parse_state("RUNNING 1234\n"), Some(State::Running(1234)));
        assert_eq!(parse_state("noise\nSTOCK\n"), Some(State::Stock));
        assert_eq!(parse_state("FAILED"), None);
    }

    #[test]
    fn reads_relay_messages() {
        let mut s = Vec::new();
        s.extend_from_slice(b"G3E0");
        s.extend_from_slice(&2u16.to_le_bytes());
        s.extend_from_slice(b"no");
        s.extend_from_slice(b"G3R1");
        s.extend_from_slice(&5u32.to_le_bytes());
        s.extend_from_slice(&77u64.to_le_bytes());
        s.extend_from_slice(&3u32.to_le_bytes()); // seq
        s.extend_from_slice(&1u32.to_le_bytes());
        s.push(4);
        s.extend_from_slice(&[0, 0, 0]); // flags 0 + padding
        s.extend_from_slice(&[0, 0, 1, 0x65, 0x88]);
        s.extend_from_slice(b"G3O1");
        s.extend_from_slice(&16u32.to_le_bytes());
        for v in [7u16, 9, 2, 1] {
            s.extend_from_slice(&v.to_le_bytes());
        }
        s.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        // a drone frame not relayed: from an older relay (no time), then a current one
        s.extend_from_slice(b"G3N1");
        s.extend_from_slice(&900u32.to_le_bytes());
        s.push(1);
        s.extend_from_slice(b"G3N2");
        s.extend_from_slice(&800u32.to_le_bytes());
        s.push(2);
        s.extend_from_slice(&123_456u64.to_le_bytes());
        let mut r = &s[..];
        assert!(matches!(read_msg(&mut r), Ok(Msg::Status { ref text, capture: false }) if text == "no"));
        match read_msg(&mut r) {
            Ok(Msg::Frame(f)) => {
                assert_eq!((f.t_us, f.seq, f.dropped, f.slot, f.flags), (77, 3, 1, 4, 0));
                assert_eq!(nal_types(&f.data), vec![5]); // IDR slice
            }
            _ => panic!("frame"),
        }
        match read_msg(&mut r) {
            Ok(Msg::Osd(p)) => assert_eq!((p.x, p.y, p.w, p.h, p.px.len()), (7, 9, 2, 1, 8)),
            _ => panic!("osd"),
        }
        assert!(matches!(read_msg(&mut r), Ok(Msg::Notice { slot: 1, size: 900, t_us: None })));
        assert!(matches!(read_msg(&mut r), Ok(Msg::Notice { slot: 2, size: 800, t_us: Some(123_456) })));
        assert!(read_msg(&mut r).is_err());
    }

    #[test]
    fn puts_the_studios_pieces_back_together() {
        // a frame of the drone's in three pieces (as g3stream cuts them), with a
        // LiveView status between the first two
        let data: Vec<u8> = (0..70_000u32).map(|i| (i * 7) as u8).collect();
        let mut msg = b"G3R1".to_vec();
        msg.extend_from_slice(&(data.len() as u32).to_le_bytes());
        msg.extend_from_slice(&5u64.to_le_bytes());
        msg.extend_from_slice(&[0; 8]);
        msg.extend_from_slice(&[1, 0, 0, 0]); // slot 1
        msg.extend_from_slice(&data);
        let piece = |part: &[u8], more: bool| {
            let mut v = b"G3F1".to_vec();
            v.extend_from_slice(&(part.len() as u32).to_le_bytes());
            v.push(more as u8);
            v.extend_from_slice(part);
            v
        };
        let mut wire = piece(&msg[..32 << 10], true);
        wire.extend_from_slice(b"G3E1");
        wire.extend_from_slice(&2u16.to_le_bytes());
        wire.extend_from_slice(b"ok");
        wire.extend(piece(&msg[32 << 10..64 << 10], true));
        wire.extend(piece(&msg[64 << 10..], false));
        let mut r = &wire[..];
        let mut relay = Relay::new(&mut r);
        assert!(matches!(relay.next_msg(), Ok(Msg::Status { ref text, capture: true }) if text == "ok"));
        match relay.next_msg() {
            Ok(Msg::Frame(f)) => assert_eq!((f.slot, f.t_us, f.data == data), (1, 5, true)),
            _ => panic!("frame"),
        }
        assert!(relay.next_msg().is_err());
    }
}
