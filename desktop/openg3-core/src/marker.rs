// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! A small PC-side marker file: the last time ADB said the goggles had
//! persistence installed. It lets the UI, when the goggles are plugged in in
//! normal USB mode (no ADB reachable yet), know whether a DUML flip is worth
//! trying — because the mods are there and will run once ADB is back.
//!
//! Written by the status poller as long as ADB reports `persistent == true`,
//! cleared when ADB reports it as false. The file is purely informational: if
//! it does not exist, the UI falls back to a manual "Switch to ADB mode"
//! button, never a surprise action.

use std::path::PathBuf;

fn path() -> PathBuf {
    crate::data_dir().join("last_persistent")
}

/// Record whether persistence is installed on the goggles. No-op on I/O error.
pub fn set_persistent(flag: bool) {
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if flag {
        let _ = std::fs::write(&p, b"1");
    } else {
        let _ = std::fs::remove_file(&p);
    }
}

/// Does the marker say the mods were installed the last time we saw ADB?
pub fn last_persistent() -> bool {
    path().is_file()
}
