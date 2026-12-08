// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
//
// The `bundled-adb` feature: stages the Windows adb redistributable (adb.exe +
// its two DLLs) from third_party/adb/win/ into OUT_DIR, for src/adb.rs to embed
// and extract at run time — so both apps talk to the goggles with nothing else
// installed on the PC. The files are third-party (Apache-2.0, upstream NOTICE
// preserved). Decided by the target, not by this script's own cfg (the host's),
// so cross-builds stage the right files. OPENG3_ADB_DIR overrides the folder.

use std::path::PathBuf;

/// (embedded name, default source relative to the repo root)
const ADB_WIN: &[(&str, &str)] = &[
    ("adb.exe", "third_party/adb/win/adb.exe"),
    ("AdbWinApi.dll", "third_party/adb/win/AdbWinApi.dll"),
    ("AdbWinUsbApi.dll", "third_party/adb/win/AdbWinUsbApi.dll"),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=OPENG3_ADB_DIR");
    let wanted = std::env::var_os("CARGO_FEATURE_BUNDLED_ADB").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if !wanted {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let repo = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("..").join("..");
    let dir = std::env::var_os("OPENG3_ADB_DIR").map(PathBuf::from);
    for (name, rel) in ADB_WIN {
        let src = match &dir {
            Some(d) => d.join(name),
            None => repo.join(rel),
        };
        println!("cargo:rerun-if-changed={}", src.display());
        if !src.is_file() {
            panic!(
                "adb redistributable `{name}` not found at {}.\n\
                 Drop the Windows platform-tools binaries (adb.exe, AdbWinApi.dll, \
                 AdbWinUsbApi.dll, NOTICE.txt) under third_party/adb/win/, or set \
                 OPENG3_ADB_DIR to a folder holding them.",
                src.display()
            );
        }
        std::fs::copy(&src, out.join(name)).unwrap_or_else(|e| panic!("staging {name}: {e} (from {})", src.display()));
    }
}
