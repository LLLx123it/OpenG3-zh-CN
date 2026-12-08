// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! The remote's buttons, from the PC: kernel input events, the same path the
//! goggles' physical buttons use. Works in ADB mode with or without the mods.
//!
//! Fast path: one persistent `g3stream --keys` on the goggles, fed one line per
//! press through a single `adb shell -T` session (no process spawned per key on
//! either side). Fallback: `sendevent` through a one-shot adb shell.

use std::io::Write;
use std::process::{Child, ChildStdin};
use std::sync::{mpsc, Arc};
use std::thread;

use crate::adb::Adb;
use crate::stream::Streamer;
use crate::ui::Key;

/// (input device name, key code) of a button.
fn spec(k: Key) -> (&'static str, u16) {
    match k {
        // The goggles' joystick is mounted turned around: pushing it up emits
        // KEY_DOWN (108) and pushing it right emits KEY_LEFT (105) — the codes
        // the physical joystick sends.
        Key::Up => ("omc_keys", 108),
        Key::Down => ("omc_keys", 103),
        Key::Left => ("omc_keys", 106),
        Key::Right => ("omc_keys", 105),
        Key::Ok => ("gpio_keys", 28),
        Key::Back => ("gpio_keys", 158),
    }
}

pub struct Keys {
    tx: mpsc::Sender<Key>,
}

struct Injector {
    child: Child,
    stdin: ChildStdin,
}

fn start_injector(adb: &Adb, streamer: &Streamer) -> Option<Injector> {
    streamer(adb).ok()?;
    let mut child = adb.spawn_with_stdin("/data/local/tmp/g3stream --keys").ok()?;
    let stdin = child.stdin.take()?;
    Some(Injector { child, stdin })
}

fn sendevent_fallback(adb: &Adb, k: Key) {
    let (dev, code) = spec(k);
    let script = format!(
        "for e in /sys/class/input/event*; do [ \"$(cat $e/device/name)\" = {dev} ] && N=/dev/input/$(basename $e); done; \
         [ -n \"$N\" ] && {{ sendevent $N 1 {code} 1; sendevent $N 0 0 0; sendevent $N 1 {code} 0; sendevent $N 0 0 0; }}"
    );
    let _ = adb.shell(&script, 10);
}

impl Keys {
    /// The remote, on a thread of its own until dropped.
    pub fn start(adb: Arc<Adb>, streamer: Streamer) -> Self {
        let (tx, rx) = mpsc::channel::<Key>();
        thread::spawn(move || {
            let mut inj = start_injector(&adb, &streamer);
            while let Ok(k) = rx.recv() {
                // the session ended (USB replug, the interface restarted…): a
                // new one before sending, so no press is lost
                if inj.as_mut().is_none_or(|i| !matches!(i.child.try_wait(), Ok(None))) {
                    if let Some(mut old) = inj.take() {
                        let _ = old.child.kill();
                        let _ = old.child.wait();
                    }
                    inj = start_injector(&adb, &streamer);
                }
                // g3stream --keys reads "device code hold_ms": a plain press
                let (dev, code) = spec(k);
                let line = format!("{dev} {code} 0\n");
                let ok = match inj.as_mut() {
                    Some(i) => i.stdin.write_all(line.as_bytes()).and_then(|_| i.stdin.flush()).is_ok(),
                    None => false,
                };
                if !ok {
                    // the session died: retry once, else fall back
                    if let Some(mut old) = inj.take() {
                        let _ = old.child.kill();
                    }
                    inj = start_injector(&adb, &streamer);
                    let sent = inj
                        .as_mut()
                        .map(|i| i.stdin.write_all(line.as_bytes()).and_then(|_| i.stdin.flush()).is_ok())
                        .unwrap_or(false);
                    if !sent {
                        sendevent_fallback(&adb, k);
                    }
                }
            }
            if let Some(mut i) = inj {
                let _ = i.child.kill();
            }
        });
        Self { tx }
    }

    pub fn send(&self, k: Key) {
        let _ = self.tx.send(k);
    }
}
