// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! Studio output for OBS / vMix / VLC: the drone's frames, untouched
//! (studio.rs), in an MPEG transport stream served over TCP (OpenG3 listens,
//! the player connects: OBS "Media Source", input `tcp://127.0.0.1:9100`,
//! format `mpegts`).
//!
//! One program: PAT on PID 0, PMT on PID 0x1000, the video (H.264, stream type
//! 0x1B, or H.265, 0x24) on PID 0x100 carrying the PCR. Players connected when
//! the drone's codec changes are let go (a player cannot switch decoders on the
//! way: it connects again). Timestamps come from the goggles' clock (when the
//! tap copied the drone's frame), so the player paces the video as the goggles
//! received it. PAT/PMT are repeated every 200 ms. A player that connects waits
//! until `join` gives it a picture to start on, warms up for a few seconds
//! (`warm`: more pictures of that kind, fed by the decoder thread), then gets
//! the stream with the others. Each player has its own continuity counters. A
//! player that cannot keep up is dropped rather than slowing the others down.

use std::collections::VecDeque;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::h264::Codec;

const PID_PMT: u16 = 0x1000;
const PID_VIDEO: u16 = 0x100;
pub const DEFAULT_PORT: u16 = 9100;
/// frames kept for players that join (the decoder runs a few behind)
const RECENT: usize = 60;

/// MPEG-2 CRC32 (polynomial 0x04C11DB7, no reflection), for PSI sections.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04c1_1db7 } else { crc << 1 };
        }
    }
    crc
}

/// One 188-byte packet holding a PSI section (PAT or PMT).
fn psi_packet(pid: u16, cc: u8, section: &[u8]) -> [u8; 188] {
    let mut p = [0xffu8; 188];
    p[0] = 0x47;
    p[1] = 0x40 | ((pid >> 8) as u8 & 0x1f); // payload unit start
    p[2] = pid as u8;
    p[3] = 0x10 | (cc & 0x0f); // payload only
    p[4] = 0; // pointer field
    p[5..5 + section.len()].copy_from_slice(section);
    p
}

fn section_with_crc(mut s: Vec<u8>) -> Vec<u8> {
    let c = crc32(&s);
    s.extend_from_slice(&c.to_be_bytes());
    s
}

fn pat() -> Vec<u8> {
    // table 0, section length 13, tsid 1, version 0 current, one program 1 -> PMT
    section_with_crc(vec![
        0x00,
        0xb0,
        0x0d,
        0x00,
        0x01,
        0xc1,
        0x00,
        0x00,
        0x00,
        0x01,
        0xe0 | (PID_PMT >> 8) as u8,
        PID_PMT as u8,
    ])
}

/// The PMT stream type of a codec.
fn stream_type(c: Codec) -> u8 {
    match c {
        Codec::H264 => 0x1b,
        Codec::H265 => 0x24,
    }
}

fn pmt(codec: Codec) -> Vec<u8> {
    // table 2, program 1, PCR on the video PID, one video stream
    section_with_crc(vec![
        0x02,
        0xb0,
        0x12,
        0x00,
        0x01,
        0xc1,
        0x00,
        0x00,
        0xe0 | (PID_VIDEO >> 8) as u8,
        PID_VIDEO as u8,
        0xf0,
        0x00,
        stream_type(codec),
        0xe0 | (PID_VIDEO >> 8) as u8,
        PID_VIDEO as u8,
        0xf0,
        0x00,
    ])
}

fn put_ts(out: &mut Vec<u8>, marker: u8, ts: u64) {
    out.push(marker | (((ts >> 30) as u8 & 0x07) << 1) | 1);
    out.push((ts >> 22) as u8);
    out.push((((ts >> 15) as u8) << 1) | 1);
    out.push((ts >> 7) as u8);
    out.push(((ts as u8) << 1) | 1);
}

/// Transport-stream muxer state (continuity counters).
#[derive(Default)]
pub struct Muxer {
    cc_pat: u8,
    cc_pmt: u8,
    cc_video: u8,
}

impl Muxer {
    /// PAT + PMT packets.
    pub fn tables(&mut self, codec: Codec) -> Vec<u8> {
        let mut v = Vec::with_capacity(376);
        v.extend_from_slice(&psi_packet(0, self.cc_pat, &pat()));
        v.extend_from_slice(&psi_packet(PID_PMT, self.cc_pmt, &pmt(codec)));
        self.cc_pat = self.cc_pat.wrapping_add(1);
        self.cc_pmt = self.cc_pmt.wrapping_add(1);
        v
    }

    /// One access unit (Annex-B H.264) as PES packets, PTS = DTS = `pts90`
    /// (90 kHz), PCR 40 ms before it in the first packet.
    pub fn frame(&mut self, au: &[u8], pts90: u64) -> Vec<u8> {
        let pts = pts90 & ((1u64 << 33) - 1);
        let mut pes = Vec::with_capacity(au.len() + 20);
        pes.extend_from_slice(&[0, 0, 1, 0xe0, 0, 0]); // video stream, unbounded length
        pes.extend_from_slice(&[0x80, 0xc0, 10]); // PTS + DTS
        put_ts(&mut pes, 0x30, pts);
        put_ts(&mut pes, 0x10, pts);
        pes.extend_from_slice(au);
        let pcr = pts.saturating_sub(3600); // 40 ms
        let mut out = Vec::with_capacity(pes.len() / 184 * 188 + 376);
        let mut off = 0;
        let mut first = true;
        while off < pes.len() {
            let mut p = [0xffu8; 188];
            p[0] = 0x47;
            p[1] = (if first { 0x40 } else { 0 }) | ((PID_VIDEO >> 8) as u8 & 0x1f);
            p[2] = PID_VIDEO as u8;
            let rest = pes.len() - off;
            let mut hdr = 4;
            if first {
                // adaptation field with the PCR
                p[3] = 0x30 | (self.cc_video & 0x0f);
                let room: usize = 184 - 8;
                let stuff = room.saturating_sub(rest);
                p[4] = (7 + stuff) as u8;
                p[5] = 0x10; // PCR flag
                let base = pcr;
                p[6] = (base >> 25) as u8;
                p[7] = (base >> 17) as u8;
                p[8] = (base >> 9) as u8;
                p[9] = (base >> 1) as u8;
                p[10] = (((base & 1) as u8) << 7) | 0x7e;
                p[11] = 0;
                hdr = 12 + stuff;
            } else if rest < 184 {
                // last packet: stuffing in an adaptation field
                p[3] = 0x30 | (self.cc_video & 0x0f);
                let stuff = 184 - rest;
                p[4] = (stuff - 1) as u8;
                if stuff > 1 {
                    p[5] = 0;
                }
                hdr = 4 + stuff;
            } else {
                p[3] = 0x10 | (self.cc_video & 0x0f);
            }
            let n = (188 - hdr).min(rest);
            p[hdr..hdr + n].copy_from_slice(&pes[off..off + n]);
            off += n;
            self.cc_video = self.cc_video.wrapping_add(1);
            first = false;
            out.extend_from_slice(&p);
        }
        out
    }
}

/// One connected player: its own writer thread and a bounded queue (a slow
/// player never slows the stream down: it is dropped when it lags), and its
/// own continuity counters.
struct Client {
    tx: std::sync::mpsc::SyncSender<Vec<u8>>,
    mux: Muxer,
    codec: Codec,
    last_tables: Option<Instant>,
}

impl Client {
    fn new(mut s: TcpStream, codec: Codec) -> Client {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(90);
        std::thread::spawn(move || {
            for chunk in rx {
                if s.write_all(&chunk).is_err() {
                    break;
                }
            }
            let _ = s.shutdown(std::net::Shutdown::Both);
        });
        Client { tx, mux: Muxer::default(), codec, last_tables: None }
    }

    /// One access unit, with PAT/PMT first and every 200 ms; false: the player
    /// is gone or lags too much (then it is dropped).
    fn frame(&mut self, au: &[u8], pts90: u64) -> bool {
        let mut data = Vec::with_capacity(au.len() + au.len() / 46 + 600);
        if self.last_tables.is_none_or(|t| t.elapsed() >= Duration::from_millis(200)) {
            data.extend_from_slice(&self.mux.tables(self.codec));
            self.last_tables = Some(Instant::now());
        }
        data.extend_from_slice(&self.mux.frame(au, pts90));
        self.tx.try_send(data).is_ok()
    }
}

/// Frames after its start at which a player warming up gets another picture of
/// ours: about 1, 2 and 4 s at 30 img/s.
const WARM_STARTS: [u64; 3] = [30, 60, 120];

/// A player started on a picture of ours and fed frame by frame by the decoder
/// thread (`warm`) for a few seconds, with more of these pictures on the way: a
/// player that drops what it reads while it looks at the stream (OBS with no
/// network buffer: about 24 frames, its start included) still finds one to
/// start on. Then it joins the others.
struct Warming {
    client: Client,
    /// next frame number it needs
    next: u64,
    /// frame numbers at which it gets a picture of ours
    starts: Vec<u64>,
}

/// TCP server: every connected player receives the transport stream.
pub struct Server {
    clients: Vec<Client>,
    warming: Vec<Warming>,
    /// players that just connected, waiting for a picture to start on
    fresh: Arc<Mutex<Vec<TcpStream>>>,
    /// last PTS sent: kept strictly increasing (players reject repeats)
    last_pts: Option<u64>,
    /// the frames just sent: number, PTS, access unit
    recent: VecDeque<(u64, u64, Arc<Vec<u8>>)>,
    count: u64,
    /// the drone's codec, as the PMT says
    codec: Codec,
    /// ends the listening thread (and frees the port) with the server
    closed: Arc<AtomicBool>,
}

impl Server {
    /// Listen on 127.0.0.1:`port` until the server is dropped.
    pub fn start(port: u16) -> Result<Server, String> {
        let addr = format!("127.0.0.1:{port}");
        // the previous server's thread may still hold the port for 100 ms
        let mut tries = 0;
        let l = loop {
            match TcpListener::bind(&addr) {
                Ok(l) => break l,
                Err(_) if tries < 10 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(format!("OBS output {addr}: {e}")),
            }
        };
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        let fresh: Arc<Mutex<Vec<TcpStream>>> = Arc::new(Mutex::new(Vec::new()));
        let closed = Arc::new(AtomicBool::new(false));
        {
            let (fresh, closed) = (fresh.clone(), closed.clone());
            std::thread::spawn(move || {
                while !closed.load(Ordering::Relaxed) {
                    match l.accept() {
                        Ok((c, _)) => {
                            let _ = c.set_nonblocking(false);
                            let _ = c.set_nodelay(true);
                            fresh.lock().unwrap().push(c);
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(100)),
                    }
                }
            });
        }
        Ok(Server::with(fresh, closed))
    }

    fn with(fresh: Arc<Mutex<Vec<TcpStream>>>, closed: Arc<AtomicBool>) -> Server {
        Server {
            clients: Vec::new(),
            warming: Vec::new(),
            fresh,
            last_pts: None,
            recent: VecDeque::new(),
            count: 0,
            codec: Codec::H264,
            closed,
        }
    }

    /// The drone's stream is (now) in `c`: on a change, the players started let
    /// go (they cannot switch decoders) and the frames kept forgotten.
    pub fn set_codec(&mut self, c: Codec) {
        if c != self.codec {
            self.codec = c;
            self.clients.clear();
            self.warming.clear();
            self.recent.clear();
        }
    }

    /// Players receiving the stream.
    pub fn playing(&self) -> usize {
        self.clients.len() + self.warming.len()
    }

    /// Players connected and waiting for a full picture to start on.
    pub fn waiting(&self) -> usize {
        self.fresh.lock().unwrap().len()
    }

    /// A picture of ours is wanted for frame `n`: players waiting, or one
    /// warming up due to get one there.
    pub fn wants_start(&self, n: u64) -> bool {
        self.waiting() > 0 || self.warming.iter().any(|w| w.starts.contains(&n))
    }

    /// Send one access unit to the players started; its number.
    pub fn send(&mut self, au: Arc<Vec<u8>>, pts90: u64) -> u64 {
        // strictly increasing timestamps (two frames can share a goggles
        // microsecond around a pipeline restart)
        let pts = match self.last_pts {
            Some(l) if pts90 <= l => l + 1,
            _ => pts90,
        };
        self.last_pts = Some(pts);
        self.clients.retain_mut(|c| c.frame(&au, pts));
        self.count += 1;
        self.recent.push_back((self.count, pts, au));
        if self.recent.len() > RECENT {
            self.recent.pop_front();
        }
        self.count
    }

    /// Start the waiting players on `start`, a picture standing for frame `n`;
    /// they warm up from there (`warm`). Nothing happens if frame `n` is too
    /// old.
    pub fn join(&mut self, start: &[u8], n: u64) {
        let Some(&(_, pts, _)) = self.recent.iter().find(|f| f.0 == n) else { return };
        for s in std::mem::take(&mut *self.fresh.lock().unwrap()) {
            let mut client = Client::new(s, self.codec);
            if client.frame(start, pts) {
                self.warming.push(Warming { client, next: n + 1, starts: WARM_STARTS.iter().map(|k| n + k).collect() });
            }
        }
    }

    /// The decoder thread has frame `n` and, if it made one, `start`, a picture
    /// standing for it: the players warming up get the frames up to `n`,
    /// `start` instead where one is due; those done join the others with the
    /// frames sent since.
    pub fn warm(&mut self, n: u64, start: Option<&[u8]>) {
        for mut w in std::mem::take(&mut self.warming) {
            let mut ok = true;
            while ok && w.next <= n {
                let Some((k, pts, au)) = self.recent.iter().find(|f| f.0 == w.next) else {
                    ok = false; // fell too far behind
                    break;
                };
                let ours = start.filter(|_| *k == n && w.starts.contains(k));
                ok = w.client.frame(ours.unwrap_or(au), *pts);
                w.starts.retain(|&s| s > *k);
                w.next += 1;
            }
            if !ok {
                continue;
            }
            if !w.starts.is_empty() {
                self.warming.push(w);
            } else if self.recent.iter().filter(|f| f.0 > n).all(|(_, pts, au)| w.client.frame(au, *pts)) {
                self.clients.push(w.client);
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_the_mpeg2_reference() {
        // CRC-32/MPEG-2 check value of "123456789"
        assert_eq!(crc32(b"123456789"), 0x0376_e6e7);
        // a section followed by its CRC gives 0
        let s = pat();
        assert_eq!(crc32(&s), 0);
        assert_eq!(crc32(&pmt(Codec::H264)), 0);
        // the stream type follows the codec
        let h265 = pmt(Codec::H265);
        assert_eq!((crc32(&h265), h265[12], pmt(Codec::H264)[12]), (0, 0x24, 0x1b));
    }

    /// Access units in a transport stream (one PES each, PID 0x100), with the
    /// continuity of every PID checked.
    fn units(ts: &[u8]) -> Vec<Vec<u8>> {
        let (mut out, mut last) = (Vec::<Vec<u8>>::new(), std::collections::HashMap::new());
        for p in ts.chunks(188) {
            let pid = ((p[1] as u16 & 0x1f) << 8) | p[2] as u16;
            if let Some(l) = last.insert(pid, p[3] & 0x0f) {
                assert_eq!(p[3] & 0x0f, (l + 1) & 0x0f, "PID {pid:#x}");
            }
            if pid != PID_VIDEO {
                continue;
            }
            let start = if p[3] & 0x20 != 0 { 5 + p[4] as usize } else { 4 };
            if p[1] & 0x40 != 0 {
                let pes = &p[start..];
                out.push(pes[9 + pes[8] as usize..].to_vec());
            } else {
                out.last_mut().unwrap().extend_from_slice(&p[start..]);
            }
        }
        out
    }

    #[test]
    fn a_player_warms_up_on_pictures_of_ours_then_joins_the_others() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut player = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let fresh = Arc::new(Mutex::new(vec![l.accept().unwrap().0]));
        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            std::io::Read::read_to_end(&mut player, &mut got).unwrap();
            got
        });
        let mut srv = Server::with(fresh, Arc::new(AtomicBool::new(true)));
        let au = |k: u64| Arc::new(format!("frame {k}").into_bytes());
        let ours = |k: u64| format!("ours {k}").into_bytes();
        // the decoder runs one frame behind the stream
        let mut want = Vec::new();
        for k in 1..=140u64 {
            // frames come 33 ms apart: the players' queues never fill
            std::thread::sleep(Duration::from_millis(1));
            srv.send(au(k), k * 3000);
            let n = k - 1;
            if n >= 3 {
                let start = srv.wants_start(n).then(|| ours(n));
                if let Some(s) = &start {
                    srv.join(s, n);
                }
                srv.warm(n, start.as_deref());
            }
            if k == 3 {
                assert_eq!(srv.waiting(), 1);
            }
        }
        assert_eq!((srv.playing(), srv.warming.len()), (1, 0));
        drop(srv);
        let got = reader.join().unwrap();
        for k in 3..=140u64 {
            want.push(if [3, 33, 63, 123].contains(&k) { ours(k) } else { au(k).to_vec() });
        }
        assert!(units(&got) == want, "the player's frames differ");
    }

    #[test]
    fn frames_are_whole_ts_packets_with_pcr_and_pts() {
        let mut m = Muxer::default();
        let au: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
        let ts = m.frame(&au, 90_000);
        assert_eq!(ts.len() % 188, 0);
        for p in ts.chunks(188) {
            assert_eq!(p[0], 0x47);
            assert_eq!(((p[1] as u16 & 0x1f) << 8) | p[2] as u16, PID_VIDEO);
        }
        // first packet: payload start, adaptation field with PCR, then PES
        assert_eq!(ts[1] & 0x40, 0x40);
        assert_eq!(ts[5] & 0x10, 0x10);
        let pes = 4 + 1 + ts[4] as usize;
        assert_eq!(&ts[pes..pes + 4], &[0, 0, 1, 0xe0]);
        // PTS 90000
        let p = &ts[pes + 9..pes + 14];
        let pts = (((p[0] >> 1) & 7) as u64) << 30 | (p[1] as u64) << 22 | ((p[2] >> 1) as u64) << 15 | (p[3] as u64) << 7 | (p[4] >> 1) as u64;
        assert_eq!(pts, 90_000);
        // payload bytes come back in order
        let mut back = Vec::new();
        for (i, pk) in ts.chunks(188).enumerate() {
            let start = if pk[3] & 0x20 != 0 { 5 + pk[4] as usize } else { 4 };
            let start = if i == 0 { start + 19 } else { start };
            back.extend_from_slice(&pk[start..]);
        }
        assert_eq!(back, au);
    }
}
