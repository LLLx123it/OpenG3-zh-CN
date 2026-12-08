// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! A headless run of the LiveView & Studio relay, for measuring the Studio on
//! real goggles without clicking through the window: the same relay, LiveView
//! decoder and Studio output the window runs, the OBS window's decoding
//! included, with their figures printed once a second.
//!
//! Needs goggles in ADB mode with the mods installed (no OpenG3 window open:
//! the capture serves one relay at a time). Set `OPENG3_CAPLOG` to a file for
//! the relay's per-slot figures as well (frames dropped by the tap, frames lost
//! after it).
//!
//! ```sh
//! cargo run --release -p openg3-core --features mirror --example studio_probe -- \
//!     <seconds> <liveview 0|1> [g3stream binary to push] [obs]
//! ```

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use openg3_core::adb::{self, Adb};
use openg3_core::stream::{Streamer, TapStream};
use openg3_core::{capture, provision, studio};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let secs: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(30);
    let live = args.get(1).is_none_or(|s| s != "0");
    let obs = args.iter().any(|a| a == "obs");
    let g3 = args.get(2).filter(|a| *a != "obs").cloned();

    let adb = Arc::new(Adb::new(adb::bundled()));
    if let Err(e) = capture::ensure_running(&adb, &|m: String| eprintln!("{m}")) {
        eprintln!("capture: {e}");
        std::process::exit(1);
    }
    let streamer: Streamer = match g3 {
        Some(p) => {
            let data = std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
            Arc::new(move |a: &Adb| provision::push_verified(a, "g3stream", &data, "/data/local/tmp/g3stream", "755"))
        }
        None => Arc::new(|_: &Adb| Ok(())),
    };

    let ctx = egui::Context::default();
    let tap = TapStream::start(adb.clone(), ctx.clone(), live, streamer);
    tap.set_studio(Some(studio::Settings::load().look()));
    println!("probe: {secs} s, LiveView {}, OBS window {}", if live { "on" } else { "off" }, if obs { "on" } else { "off" });

    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_secs(1));
        if obs {
            // the window, open, taking each picture as it repaints
            let _ = tap.with_studio(|o| {
                o.set_window(Some(&ctx));
                o.take_screen()
            });
        }
        let st = tap.stats();
        let drone = st
            .drone
            .as_ref()
            .map(|d| format!("{:.0} img/s {:.1} Mbit/s {}", d.fps, d.mbps, ms(d.latency_ms)))
            .unwrap_or_else(|| "-".into());
        let out = tap
            .studio()
            .map(|s| format!("{:.0} img/s {:.1} Mbit/s clean {:?} · {}", s.fps, s.mbps, s.clean, s.status))
            .unwrap_or_else(|| "-".into());
        let diag = tap.with_studio(|o| o.diag()).unwrap_or_default();
        println!(
            "{:>3}s  live {:.0} img/s {:.1} Mbit/s {} | drone {drone} | studio {out} | {diag} | {}",
            t0.elapsed().as_secs(),
            st.fps,
            st.mbps,
            ms(st.latency_ms),
            st.status
        );
    }
    drop(tap);
    // the window's own stop clears the Studio's files on a thread: let it finish
    std::thread::sleep(Duration::from_secs(2));
}

fn ms(v: Option<f32>) -> String {
    v.map(|v| format!("{v:.0} ms")).unwrap_or_else(|| "- ms".into())
}
