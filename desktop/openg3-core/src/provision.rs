// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! Install helpers shared by the apps that provision the goggles: a verified
//! push (temporary name + `mv`, SHA-256 checked), the one hard safety rule on
//! where anything may be written, and the session-only SELinux switch.
//!
//! The embedded device artifacts themselves are not here — an app provides the
//! bytes — so the engine carries no binaries and the Bridge, which never
//! installs, links none of this at runtime.

use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::adb::Adb;

/// A status-line sink an install step reports progress to.
pub type Log<'a> = &'a dyn Fn(String);

/// The one DJI vendor library the persistence hook replaces (exact path only).
pub const GPS_DEST: &str = "/vendor/lib64/gps.default.so";

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// SAFETY RULE: OpenG3 may only ever write inside these trees. `/system` is
/// dm-verity protected (restart_on_corruption): one modified byte there and a
/// reboot bricks the goggles with no known recovery. Everything that pushes a
/// file goes through [`push_verified`], which refuses any other destination.
pub fn is_allowed_dest(path: &str) -> bool {
    !path.contains("..")
        && (path.starts_with("/vendor/openg3/")
            || path.starts_with("/vendor/custom/extern_bitmap/")
            || path.starts_with("/data/local/tmp/")
            || path.starts_with("/data/openg3/")
            // persistence: the ONE DJI vendor lib we replace (exact path only —
            // never a /vendor/lib64 prefix).
            || path == GPS_DEST)
}

/// Push `data` to `dest` (temporary name + `mv`, SHA-256 checked) unless it is
/// already there, identical. Serialised: several threads may push at once.
pub fn push_verified(adb: &Adb, name: &str, data: &[u8], dest: &str, mode: &str) -> Result<(), String> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !is_allowed_dest(dest) {
        return Err(format!("forbidden destination: {dest}"));
    }
    let want = sha256_hex(data);
    if adb.shell(&format!("sha256sum {dest} 2>/dev/null"), 15)?.contains(&want) {
        return Ok(());
    }
    let dir = crate::data_dir().join("stage");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let local = dir.join(name);
    std::fs::write(&local, data).map_err(|e| e.to_string())?;
    let tmp = format!("{dest}.openg3_new");
    adb.push(&local, &tmp)?;
    let out = adb.shell(&format!("chmod {mode} {tmp} && mv {tmp} {dest} && sha256sum {dest}"), 15)?;
    if out.contains(&want) {
        Ok(())
    } else {
        Err(format!("{name}: copy not verified"))
    }
}

/// Known `selinux_state` addresses for this firmware's kernel builds, with the
/// enforce byte one into the struct. These are reverse-engineered facts about
/// the device (published by toolya — see NOTICE); the code using them is
/// OpenG3's own.
const SELINUX_STATE_ADDRS: &[u64] = &[0x017b_6648, 0x017e_6888];
const SELINUX_ENFORCE_OFFSET: u64 = 1;

/// Read the SELinux mode, retried a few times (the command loses a race just
/// after a UI restart): `true` permissive, `false` enforcing.
fn read_permissive(adb: &Adb) -> Result<bool, String> {
    let mut seen = String::new();
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(300));
        }
        let out = adb.shell("getenforce 2>/dev/null || cat /sys/fs/selinux/enforce 2>/dev/null", 10)?;
        seen = out.trim().to_string();
        match seen.as_str() {
            s if s.eq_ignore_ascii_case("permissive") || s == "0" => return Ok(true),
            s if s.eq_ignore_ascii_case("enforcing") || s == "1" => return Ok(false),
            _ => {}
        }
    }
    // the query being blocked ("denied"), or silent, means enforcing
    if seen.is_empty() || seen.contains("denied") {
        Ok(false)
    } else {
        Err(format!("SELinux state unreadable ({seen})"))
    }
}

/// Switch SELinux to permissive for this session (reset at reboot). `setenforce`
/// is neverallow-blocked on the Goggles 3, so the enforce byte of `selinux_state`
/// is cleared directly through `busybox devmem`. OpenG3 walks its known addresses
/// here in Rust: at each it reads the 32-bit word and only clears the enforce
/// byte when the word matches the struct signature, so a mismatched kernel is
/// left untouched. (Addresses/technique: toolya's reverse engineering, see
/// NOTICE; this implementation is OpenG3's.)
pub fn ensure_permissive(adb: &Adb, log: Log) -> Result<(), String> {
    if read_permissive(adb)? {
        log("SELinux already permissive".into());
        return Ok(());
    }
    log("SELinux enforcing: switching to permissive (RAM only, undone at reboot)…".into());
    let mut poked = false;
    for &addr in SELINUX_STATE_ADDRS {
        let out = adb.shell(&format!("busybox devmem {addr:#x} 32 2>/dev/null"), 10)?;
        let word = u32::from_str_radix(out.trim().trim_start_matches("0x"), 16).ok();
        // the struct reads back as 0x01000100 (enforcing) or 0x01000000 on this fw
        if word == Some(0x0100_0100) || word == Some(0x0100_0000) {
            adb.shell(&format!("busybox devmem {:#x} 8 0x00", addr + SELINUX_ENFORCE_OFFSET), 10)?;
            poked = true;
            break;
        }
    }
    if !poked {
        return Err("no known selinux_state address matched this kernel; nothing was written".into());
    }
    if read_permissive(adb)? {
        log("SELinux permissive".into());
        Ok(())
    } else {
        Err("the SELinux switch did not take".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_trees_are_writable() {
        for p in [
            "/vendor/openg3/openg3_loader.so",
            "/vendor/openg3/mods/mod_control.so",
            "/vendor/custom/extern_bitmap/background_disconnect.jpg",
            "/data/local/tmp/g3stream",
            "/data/openg3/sel/font",
            GPS_DEST,
        ] {
            assert!(is_allowed_dest(p), "{p}");
        }
    }

    #[test]
    fn system_and_escapes_and_other_vendor_libs_are_refused() {
        for p in [
            "/system/bin/dji_glasses",
            "/vendor/etc/init/x.rc",
            "/vendor/openg3/../etc/x",
            "/vendor/lib64/libc.so",
            "/vendor/lib64/",
            "/vendor/lib/gps.default.so",
            "/vendor/openg3/../lib64/x",
        ] {
            assert!(!is_allowed_dest(p), "{p}");
        }
    }

    #[test]
    fn sha256_is_lowercase_hex() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
}
