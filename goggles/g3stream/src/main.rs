// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! g3stream: OpenG3's on-device helper for the DJI Goggles 3 (root, started by
//! the PC through adb, output on stdout).
//!
//! * `--capture`: relays the pictures openg3_tap.so copies inside the media
//!   server to the PC: the share encoder's (LiveView, while the PC's LiveView
//!   switch is on: then it also keeps DJI's share session open, its encoder
//!   only runs while a client is connected) and the drone's (Studio).
//! * `--clock`: answers clock pings (display latency, UI restarts).
//! * `--keys`: injects the remote buttons as kernel input events.

mod capture;
mod clock;
mod keys;
mod share;

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--capture") => capture::run(),
        Some("--clock") => clock::run(),
        Some("--keys") => keys::run(),
        _ => {
            eprintln!("usage: g3stream --capture | --clock | --keys");
            std::process::exit(1);
        }
    }
}
