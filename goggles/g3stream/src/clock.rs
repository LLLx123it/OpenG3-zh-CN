// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! `g3stream --clock`: one reply line `<monotonic us> <dji_glasses pid>` per
//! line read on stdin. The PC times the round trip to map the tap's
//! timestamps onto its own clock (display latency), and watches the pid to
//! notice UI restarts (they switch the share off).

use std::io::{BufRead, Write};

extern "C" {
    fn clock_gettime(clk: i32, ts: *mut [i64; 2]) -> i32;
}

const CLOCK_MONOTONIC: i32 = 1;

/// CLOCK_MONOTONIC in microseconds (the tap stamps pictures with it).
pub fn clock_us() -> u64 {
    let mut ts = [0i64; 2];
    unsafe {
        clock_gettime(CLOCK_MONOTONIC, &mut ts);
    }
    ts[0] as u64 * 1_000_000 + ts[1] as u64 / 1000
}

/// pid of the running dji_glasses (the goggles UI), 0 when none.
fn glasses_pid() -> u32 {
    let Ok(dir) = std::fs::read_dir("/proc") else { return 0 };
    for e in dir.flatten() {
        let name = e.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if let Ok(c) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
            if c.trim_end() == "dji_glasses" {
                return pid;
            }
        }
    }
    0
}

pub fn run() {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        if line.is_err() {
            break;
        }
        if writeln!(out, "{} {}", clock_us(), glasses_pid()).and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}
