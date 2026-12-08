// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! `g3stream --keys`: persistent remote-button injector.
//!
//! Reads lines `<device_name> <code> <hold_ms>` on stdin (one per press) and
//! writes the kernel input events straight into /dev/input/eventN, the same
//! path `sendevent` uses, without spawning a process per event.
//! `<device_name>` is the evdev name (gpio_keys, omc_keys).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, Write};
use std::time::Duration;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;

fn find_node(name: &str) -> Option<String> {
    for e in fs::read_dir("/sys/class/input").ok()?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if !n.starts_with("event") {
            continue;
        }
        if let Ok(dev) = fs::read_to_string(format!("/sys/class/input/{n}/device/name")) {
            if dev.trim() == name {
                return Some(format!("/dev/input/{n}"));
            }
        }
    }
    None
}

/// struct input_event on aarch64: timeval (2 x i64), u16 type, u16 code, i32 value.
fn event(f: &mut File, ty: u16, code: u16, value: i32) -> std::io::Result<()> {
    let mut b = [0u8; 24];
    b[16..18].copy_from_slice(&ty.to_le_bytes());
    b[18..20].copy_from_slice(&code.to_le_bytes());
    b[20..24].copy_from_slice(&value.to_le_bytes());
    f.write_all(&b)
}

pub fn run() {
    let mut devs: HashMap<String, File> = HashMap::new();
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let mut it = line.split_whitespace();
        let (Some(name), Some(code), hold) = (it.next(), it.next(), it.next()) else { continue };
        // only the two button devices, only key codes
        if name != "gpio_keys" && name != "omc_keys" {
            continue;
        }
        let Ok(code) = code.parse::<u16>() else { continue };
        let hold: u64 = hold.and_then(|h| h.parse().ok()).unwrap_or(0).min(3000);
        if !devs.contains_key(name) {
            let Some(node) = find_node(name) else { continue };
            let Ok(f) = OpenOptions::new().write(true).open(&node) else { continue };
            devs.insert(name.to_string(), f);
        }
        let f = devs.get_mut(name).unwrap();
        let _ = event(f, EV_KEY, code, 1).and_then(|_| event(f, EV_SYN, 0, 0));
        std::thread::sleep(Duration::from_millis(hold.max(60)));
        let _ = event(f, EV_KEY, code, 0).and_then(|_| event(f, EV_SYN, 0, 0));
    }
}
