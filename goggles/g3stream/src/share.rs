// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! Keeper of DJI's "Share LiveView" session, while the PC's LiveView is on.
//!
//! DJI's share encoder only runs while a client is connected to its share
//! service (UDP 0.0.0.0:9003, even in ADB mode). OpenG3 takes the encoded
//! pictures straight from the encoder (openg3_tap.so), so this client only
//! keeps the session open: handshake until pictures flow (again if they stop
//! for 1 s, e.g. after OpenG3 switched the share off and on) and ACK the last
//! fragment of each picture. It never forwards the video. When the LiveView
//! is switched off its socket closes: no more ACKs, DJI ends the session and
//! its encoder stops; a new session starts when it is switched on again.
//!
//! The share service lowers its bitrate when its client loses packets: a
//! large receive buffer and a loop that does nothing else.
//!
//! Protocol ported from knpuma/goggle-3-liveview (MIT), LiveProtocol.cs.

use std::net::UdpSocket;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

extern "C" {
    fn setsockopt(fd: i32, level: i32, name: i32, val: *const std::ffi::c_void, len: u32) -> i32;
}

const SOL_SOCKET: i32 = 1;
const SO_RCVBUF: i32 = 8;
const SO_RCVBUFFORCE: i32 = 33;

fn header_xor(b: &[u8]) -> u8 {
    b[..7].iter().fold(0, |a, x| a ^ x)
}

struct Protocol {
    session: u16,
}

impl Protocol {
    fn handshake(&self) -> Vec<u8> {
        let mut b = vec![
            0x30, 0x80, 0, 0, 0, 0, 0, 0, 0xd0, 0xe9, 0x64, 0, 0x64, 0, 0xc0, 0x05, 0x14, 0, 0, 0x0a, 0,
            0x64, 0, 0x64, 0, 0xc0, 0x05, 0x14, 0, 0, 0x64, 0, 0x14, 0, 0x64, 0, 0xc0, 0x05, 0x14, 0, 0,
            0x64, 0, 1, 1, 4, 0x0a, 2,
        ];
        b[2..4].copy_from_slice(&self.session.to_le_bytes());
        b[7] = header_xor(&b);
        b
    }

    fn ack(&self, seq: u16) -> Vec<u8> {
        let mut b = vec![
            0x1e, 0x80, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0xd0, 0xe9, 0xd0, 0xe9, 0, 0, 0xd0, 0xe9, 0xd8,
            0xe9, 0, 0, 0, 0, 0, 0,
        ];
        b[2..4].copy_from_slice(&self.session.to_le_bytes());
        b[8..10].copy_from_slice(&seq.to_le_bytes());
        b[10..12].copy_from_slice(&seq.to_le_bytes());
        b[7] = header_xor(&b);
        b
    }

    /// For a video fragment of our session: Some(ack to send, for the last
    /// fragment of a picture). None for anything else.
    fn video(&self, m: &[u8]) -> Option<Option<Vec<u8>>> {
        if m.len() < 20
            || (u16::from_le_bytes([m[0], m[1]]) & 0x7fff) as usize != m.len()
            || u16::from_le_bytes([m[2], m[3]]) != self.session
            || m[7] != header_xor(m)
            || m[6] != 2
        {
            return None;
        }
        let count = (m[17] & 0x7f) as usize;
        let part = ((m[17] >> 7) as usize) | ((m[18] as usize) << 1) | ((m[19] as usize) << 9);
        if count == 0 || part >= count {
            return None;
        }
        Some((part + 1 == count).then(|| self.ack(u16::from_le_bytes([m[4], m[5]]))))
    }
}

/// Keep a share session open whenever `live` is set, for as long as the
/// process runs.
pub fn keep(live: &AtomicBool) {
    loop {
        if live.load(Ordering::Relaxed) {
            session(live);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// One share session, until `live` is cleared.
fn session(live: &AtomicBool) {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("127.0.0.1:9003").map(|_| s)) else {
        std::thread::sleep(Duration::from_secs(1));
        return;
    };
    let size: i32 = 4 << 20;
    unsafe {
        let p = &size as *const i32 as *const std::ffi::c_void;
        if setsockopt(sock.as_raw_fd(), SOL_SOCKET, SO_RCVBUFFORCE, p, 4) < 0 {
            setsockopt(sock.as_raw_fd(), SOL_SOCKET, SO_RCVBUF, p, 4);
        }
    }
    let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));
    let seed = crate::clock::clock_us() as u32 ^ std::process::id();
    let proto = Protocol { session: (seed & 0xffff) as u16 | 1 };
    let hs = proto.handshake();
    let mut last_hs: Option<Instant> = None;
    let mut last_video: Option<Instant> = None;
    let mut buf = vec![0u8; 65536];
    while live.load(Ordering::Relaxed) {
        if last_video.is_none_or(|t| t.elapsed() > Duration::from_secs(1))
            && last_hs.is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            last_video = None;
            let _ = sock.send(&hs);
            last_hs = Some(Instant::now());
        }
        let n = sock.recv(&mut buf).unwrap_or(0);
        if let Some(ack) = proto.video(&buf[..n]) {
            last_video = Some(Instant::now());
            if let Some(a) = ack {
                let _ = sock.send(&a);
            }
        }
    }
}
