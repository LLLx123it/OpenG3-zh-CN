// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! `g3stream --capture`: relays the pictures openg3_tap.so copies inside
//! dji_media_server to the PC.
//!
//! The tap: abstract unix socket @openg3_studio, SOCK_SEQPACKET, one message =
//! 32-byte tap header + one frame (slots 0-3: the drone's streams, 4-7: the
//! share encoder's output, i.e. the LiveView).
//!
//! The LiveView runs only while /data/local/tmp/openg3_live exists (the PC's
//! LiveView switch): then this relay keeps DJI's share session open
//! (share.rs, its encoder only runs while a client is connected) and sends
//! the share encoder's pictures; without it they stay here, and the share
//! session ends.
//!
//! Both kinds share the USB link, so the LiveView goes first: its messages
//! are written as soon as they come, the drone's frames and the OSD zones
//! (the Studio's) in pieces of 32 kB (G3F1) between them, and, while the
//! LiveView runs, only as the link empties, so a LiveView picture never waits
//! behind more than a few of these pieces.
//!
//! stdout wire format, integers little-endian:
//!   b"G3R1" u32 len, u64 t_us (CLOCK_MONOTONIC when tapped), u32 seq,
//!           u32 dropped (frames the tap dropped on this slot), u8 slot,
//!           u8 flags (1 = cached parameter sets, sent first to a new reader),
//!           2 zero bytes, then len bytes of frame
//!   b"G3N2" u32 size, u8 slot, u64 t_us: a frame of the drone's stream that
//!           is not relayed (the Studio is off), for the PC's figures — its
//!           size, and when it was tapped (the PC's latency figure)
//!   b"G3E1" u16 len + utf-8 status, every second while no frame flows (so a
//!           relay whose PC side is gone ends within a second)
//!   b"G3E0" the same while the capture is not running (no tap)
//!   b"G3O1" u32 len, then len bytes: u16 x, y, w, h + w*h*4 bytes, one OSD
//!           zone of the interface (mod_theme, abstract socket @openg3_osd),
//!           for the Studio output
//!   b"G3F1" u32 len, u8 more, then len bytes: a piece of one of the
//!           messages above (more = 1: further pieces follow); the pieces of
//!           one message come in order, other messages may come between them

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::os::fd::FromRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

extern "C" {
    fn socket(domain: i32, ty: i32, proto: i32) -> i32;
    fn connect(fd: i32, addr: *const u8, len: u32) -> i32;
    fn recv(fd: i32, buf: *mut u8, len: usize, flags: i32) -> isize;
    fn setsockopt(fd: i32, level: i32, name: i32, val: *const std::ffi::c_void, len: u32) -> i32;
    fn close(fd: i32) -> i32;
    fn ioctl(fd: i32, req: i32, ...) -> i32;
}

const AF_UNIX: i32 = 1;
const SOCK_SEQPACKET: i32 = 5;
const SOCK_CLOEXEC: i32 = 0o2000000;
const SOL_SOCKET: i32 = 1;
const SO_RCVBUF: i32 = 8;
const SO_RCVTIMEO: i32 = 20;
/// bytes written to a socket that its reader (adbd) has not read yet
const SIOCOUTQ: i32 = 0x5411;
const NAME: &[u8] = b"openg3_studio";
const OSD_NAME: &[u8] = b"openg3_osd";
const HDR: usize = 32;
const MAX_FRAME: usize = 8 << 20;
/// the PC's LiveView switch
const LIVE_FLAG: &str = "/data/local/tmp/openg3_live";

/// LiveView wanted (LIVE_FLAG seen, checked every 250 ms).
pub static LIVE: AtomicBool = AtomicBool::new(false);

/// Pieces of the Studio's messages, and how many of their bytes may wait
/// unread by adbd while the LiveView runs before the next piece goes. Enough
/// to keep the link busy over adb's round trips (with only a piece or two in
/// flight, the Studio was held to a fraction of the link), still few enough
/// that a LiveView picture waits at most a few milliseconds behind them.
const PIECE: usize = 32 << 10;
const LINK_LOW: i32 = 128 << 10;
/// LiveView and status messages waiting (when more come, they are dropped:
/// the PC fell behind), and the bytes of the Studio's: about a second at
/// 60 Mbit/s. A relay that falls further behind than that is too slow for
/// good, and waiting longer would only grow the Studio's delay (32 MB here
/// once meant over ten seconds of it); the PC carries on past a lost frame.
const FIRST_MAX: usize = 120;
const LATER_MAX_BYTES: usize = 8 << 20;

fn status_msg(magic: &[u8; 4], msg: &str) -> Vec<u8> {
    let b = msg.as_bytes();
    let mut v = magic.to_vec();
    v.extend_from_slice(&(b.len() as u16).to_le_bytes());
    v.extend_from_slice(b);
    v
}

#[derive(Default)]
struct Queues {
    /// LiveView pictures, status, notices: written as they come
    first: VecDeque<Vec<u8>>,
    /// the Studio's: the drone's frames and the OSD zones, in pieces
    later: VecDeque<Vec<u8>>,
    later_bytes: usize,
    /// the PC side went away
    gone: bool,
}

/// The messages for stdout, written by one thread (`write_loop`); never
/// blocks the readers.
#[derive(Default)]
struct Out {
    q: Mutex<Queues>,
    cv: Condvar,
}

impl Out {
    /// Queue a message (`later`: one of the Studio's). False once the PC side
    /// is gone; a message that does not fit is dropped.
    fn push(&self, msg: Vec<u8>, later: bool) -> bool {
        let mut q = self.q.lock().unwrap();
        if q.gone {
            return false;
        }
        if later {
            if q.later_bytes + msg.len() <= LATER_MAX_BYTES {
                q.later_bytes += msg.len();
                q.later.push_back(msg);
            }
        } else if q.first.len() < FIRST_MAX {
            q.first.push_back(msg);
        }
        drop(q);
        self.cv.notify_one();
        true
    }
}

/// Bytes written to `fd` not yet read on the other side (None: not a socket).
fn unread(fd: i32) -> Option<i32> {
    let mut n: i32 = 0;
    (unsafe { ioctl(fd, SIOCOUTQ, &mut n as *mut i32) } == 0).then_some(n)
}

/// The next piece of a Studio message from `off` on: whole when it fits in
/// one, else as G3F1. Returns the bytes to write and the new offset.
fn piece(msg: &[u8], off: usize) -> (Vec<u8>, usize) {
    if off == 0 && msg.len() <= PIECE {
        return (msg.to_vec(), msg.len());
    }
    let n = (msg.len() - off).min(PIECE);
    let mut v = Vec::with_capacity(9 + n);
    v.extend_from_slice(b"G3F1");
    v.extend_from_slice(&(n as u32).to_le_bytes());
    v.push((off + n < msg.len()) as u8);
    v.extend_from_slice(&msg[off..off + n]);
    (v, off + n)
}

/// Writes the queued messages to stdout (fd 1): the first queue as soon as
/// possible, the Studio's pieces in between. Exits the process when the PC
/// side is gone.
fn write_loop(out: &Out) {
    let fd = 1;
    let mut f = unsafe { File::from_raw_fd(fd) };
    // the Studio message being written, and how much of it went
    let mut cur: Option<(Vec<u8>, usize)> = None;
    loop {
        let next = {
            let mut q = out.q.lock().unwrap();
            loop {
                if let Some(m) = q.first.pop_front() {
                    break Some(m);
                }
                if cur.is_none() {
                    if let Some(m) = q.later.pop_front() {
                        q.later_bytes -= m.len();
                        cur = Some((m, 0));
                    }
                }
                if cur.is_some() {
                    // while the LiveView runs, its next picture must not find
                    // the link full of the Studio's: a piece goes once adbd has
                    // read nearly all that was written
                    let full = LIVE.load(Ordering::Relaxed) && unread(fd).is_some_and(|n| n >= LINK_LOW);
                    if !full {
                        break None;
                    }
                    q = out.cv.wait_timeout(q, Duration::from_millis(1)).unwrap().0;
                    continue;
                }
                q = out.cv.wait(q).unwrap();
            }
        };
        let ok = match next {
            Some(m) => f.write_all(&m).is_ok(),
            None => {
                let (m, off) = cur.take().unwrap();
                let (bytes, off) = piece(&m, off);
                if off < m.len() {
                    cur = Some((m, off));
                }
                f.write_all(&bytes).is_ok()
            }
        };
        if !ok {
            out.q.lock().unwrap().gone = true;
            std::process::exit(0); // PC side went away
        }
    }
}

/// Connect to an abstract SOCK_SEQPACKET socket, with a 250 ms receive
/// timeout (LiveView switch checks, heartbeat while idle).
fn open_abstract(name: &[u8]) -> Option<i32> {
    unsafe {
        let fd = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
        if fd < 0 {
            return None;
        }
        // struct sockaddr_un with an abstract name: family, '\0', name
        let mut addr = vec![0u8; 2 + 1 + name.len()];
        addr[..2].copy_from_slice(&(AF_UNIX as u16).to_le_bytes());
        addr[3..].copy_from_slice(name);
        if connect(fd, addr.as_ptr(), addr.len() as u32) < 0 {
            close(fd);
            return None;
        }
        let rcv: i32 = 8 << 20;
        setsockopt(fd, SOL_SOCKET, SO_RCVBUF, &rcv as *const i32 as *const _, 4);
        let tv: [i64; 2] = [0, 250_000];
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, tv.as_ptr() as *const _, 16);
        Some(fd)
    }
}

/// OSD zones from mod_theme (inside dji_glasses), relayed as G3O1. The
/// interface restarts now and then: reconnect every second.
fn osd(out: Arc<Out>) {
    let mut buf = vec![0u8; 12 + 640 * 400 * 4];
    loop {
        if let Some(fd) = open_abstract(OSD_NAME) {
            loop {
                let n = unsafe { recv(fd, buf.as_mut_ptr(), buf.len(), 0) };
                if n == 0 {
                    break; // interface restarted
                }
                if n < 0 {
                    let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    if e == 11 || e == 4 {
                        continue; // nothing changed lately
                    }
                    break;
                }
                let n = n as usize;
                if n < 12 || &buf[..4] != b"OGO1" {
                    continue;
                }
                let mut msg = Vec::with_capacity(4 + n);
                msg.extend_from_slice(b"G3O1");
                msg.extend_from_slice(&((n - 4) as u32).to_le_bytes());
                msg.extend_from_slice(&buf[4..n]);
                if !out.push(msg, true) {
                    unsafe { close(fd) };
                    return;
                }
            }
            unsafe { close(fd) };
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The LiveView switch, read again every 250 ms.
fn check_live(checked: &mut Instant) {
    if checked.elapsed() >= Duration::from_millis(250) {
        *checked = Instant::now();
        LIVE.store(std::path::Path::new(LIVE_FLAG).exists(), Ordering::Relaxed);
    }
}

pub fn run() {
    let out = Arc::new(Out::default());
    {
        let out = out.clone();
        std::thread::spawn(move || write_loop(&out));
    }
    {
        let out = out.clone();
        std::thread::spawn(move || osd(out));
    }
    let mut buf = vec![0u8; HDR + MAX_FRAME];
    let mut last_beat = Instant::now() - Duration::from_secs(2);
    let mut checked = Instant::now() - Duration::from_secs(1);
    let mut keeper = false;
    loop {
        check_live(&mut checked);
        let Some(fd) = open_abstract(NAME) else {
            if last_beat.elapsed() >= Duration::from_secs(1) {
                if !out.push(status_msg(b"G3E0", "capture inactive: stock video server"), false) {
                    return;
                }
                last_beat = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(250));
            continue;
        };
        // the share session is only worth keeping while the tap copies it
        if !keeper {
            keeper = true;
            std::thread::spawn(|| crate::share::keep(&LIVE));
        }
        if !out.push(status_msg(b"G3E1", "capture connected, waiting for frames…"), false) {
            return;
        }
        last_beat = Instant::now();
        loop {
            check_live(&mut checked);
            let n = unsafe { recv(fd, buf.as_mut_ptr(), buf.len(), 0) };
            if n == 0 {
                break; // tap closed (media server restarted)
            }
            if n < 0 {
                // timeout: no frame for 250 ms
                let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if e != 11 && e != 4 {
                    break;
                }
                if last_beat.elapsed() >= Duration::from_secs(1) {
                    let what = if LIVE.load(Ordering::Relaxed) {
                        "no frame from the share encoder"
                    } else {
                        "LiveView off, no drone video"
                    };
                    if !out.push(status_msg(b"G3E1", what), false) {
                        unsafe { close(fd) };
                        return;
                    }
                    last_beat = Instant::now();
                }
                continue;
            }
            let n = n as usize;
            if n < HDR || &buf[..4] != b"OGT1" {
                continue;
            }
            let slot = buf[24];
            // the share encoder's pictures only for a LiveView that is on
            if slot >= 4 && !LIVE.load(Ordering::Relaxed) {
                continue;
            }
            if buf[25] & 2 != 0 {
                let mut msg = b"G3N2".to_vec();
                msg.extend_from_slice(&buf[28..32]); // size
                msg.push(slot);
                msg.extend_from_slice(&buf[8..16]); // t_us
                if !out.push(msg, false) {
                    unsafe { close(fd) };
                    return;
                }
                continue;
            }
            let len = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
            if len == 0 || HDR + len != n {
                continue;
            }
            let mut msg = Vec::with_capacity(28 + len);
            msg.extend_from_slice(b"G3R1");
            msg.extend_from_slice(&(len as u32).to_le_bytes());
            msg.extend_from_slice(&buf[8..16]); // t_us
            msg.extend_from_slice(&buf[16..20]); // seq
            msg.extend_from_slice(&buf[20..24]); // dropped
            msg.push(slot);
            msg.push(buf[25]); // flags: 1 = parameter sets sent at connection
            msg.extend_from_slice(&[0, 0]);
            msg.extend_from_slice(&buf[HDR..n]);
            // the drone's frames (the Studio's) after the LiveView's
            if !out.push(msg, slot < 4) {
                unsafe { close(fd) };
                return;
            }
        }
        unsafe { close(fd) };
        if !out.push(status_msg(b"G3E1", "capture interrupted, reconnecting…"), false) {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}
