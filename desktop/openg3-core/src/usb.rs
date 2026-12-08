// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! Passive USB detection of the goggles: plugged in? in stock (normal) USB
//! mode, or already switched to ADB? No interface is claimed and nothing is
//! transferred — this only reads what the USB bus already advertises.
//!
//! On Windows, interface 4 (the DUML bulk interface used to switch the goggles
//! to ADB) must be bound to WinUSB. The two helpers at the bottom of this file
//! report whether it is, and install the WinUSB driver in one UAC prompt.
//!
//! The goggles' USB identity (the vendor/product id, the DUML bulk interface in
//! normal mode, the Android ADB interface class once switched) are facts about
//! the device, the same ones any `lsusb` shows.

use nusb::DeviceInfo;

/// DJI Goggles 3 USB identity.
pub const VID: u16 = 0x2CA3;
pub const PID: u16 = 0x0020;
/// The DUML bulk interface present in stock (normal) USB mode.
pub const DUML_IFACE: u8 = 4;

/// The USB state of the goggles.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    /// No goggles on the bus.
    #[default]
    Absent,
    /// Stock USB layout (RNDIS, mass storage, the DUML bulk interface): the
    /// goggles are plugged in but not reachable over ADB yet.
    Normal,
    /// The Android ADB interface is present — reachable over ADB.
    Adb,
    /// Present but not recognised (booting, re-enumerating, another product).
    Other,
}

/// What a [`scan`] saw.
#[derive(Clone, Debug, Default)]
pub struct UsbInfo {
    pub mode: Mode,
    pub serial: Option<String>,
}

fn classify(d: &DeviceInfo) -> UsbInfo {
    let mut adb = false;
    let mut duml = false;
    for i in d.interfaces() {
        // the Android ADB interface: vendor class 0xff / subclass 0x42 / proto 0x01.
        if i.class() == 0xff && i.subclass() == 0x42 && i.protocol() == 0x01 {
            adb = true;
        }
        if i.interface_number() == DUML_IFACE {
            duml = true;
        }
    }
    let mode = if adb {
        Mode::Adb
    } else if duml {
        Mode::Normal
    } else {
        Mode::Other
    };
    UsbInfo { mode, serial: d.serial_number().map(str::to_string) }
}

/// Look for the goggles on the USB bus (no claim, no transfer).
pub fn scan() -> UsbInfo {
    let Ok(list) = nusb::list_devices() else {
        return UsbInfo::default();
    };
    for d in list {
        if d.vendor_id() == VID && d.product_id() == PID {
            return classify(&d);
        }
    }
    UsbInfo::default()
}

// ── Windows: the WinUSB driver on interface 4 ────────────────────────────────
//
// The DUML flip claims interface 4; nusb refuses that claim when interface 4 is
// still bound to its stock driver. The WinUSB driver package below is the one
// libwdi/Zadig produce for this device, already signed by libwdi's own cert;
// installing it is what Windows already accepts. The adb interface auto-binds
// through Windows' built-in WCID path — only interface 4 needs a package.

/// The three files that make up the WinUSB driver package for interface 4:
/// the INF, its catalog signed by libwdi, and libwdi's cert. The filenames
/// must stay exactly as shipped — the INF's `CatalogFile=` line names the
/// `.cat`, and the `.cat` signature hashes the INF byte-for-byte.
#[cfg(windows)]
pub static WINUSB_IFACE4_FILES: &[(&str, &[u8])] = &[
    (
        "bulk_interface_(interface_4).inf",
        include_bytes!("../payload/winusb_iface4/bulk_interface_(interface_4).inf"),
    ),
    (
        "BULK_Interface_(Interface_4).cat",
        include_bytes!("../payload/winusb_iface4/BULK_Interface_(Interface_4).cat"),
    ),
    (
        "libwdi_iface4.cer",
        include_bytes!("../payload/winusb_iface4/libwdi_iface4.cer"),
    ),
];
#[cfg(windows)]
pub const WINUSB_IFACE4_INF: &str = "bulk_interface_(interface_4).inf";
#[cfg(windows)]
pub const WINUSB_IFACE4_CER: &str = "libwdi_iface4.cer";

/// Whether interface 4 is bound to WinUSB (so the DUML flip can claim it).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Zadig {
    /// No goggles present, or the probe could not run.
    Unknown,
    /// Interface 4 is bound to WinUSB and free.
    Ok,
    /// Interface 4 is not bound to WinUSB — the driver step is missing.
    Missing(String),
    /// WinUSB is there but something else holds the interface (e.g. DJI Assistant).
    Busy(String),
}

/// Open the goggles and claim interface 4 for an instant — nusb's refusal
/// carries whether WinUSB is bound. Nothing is transferred.
pub fn check_zadig() -> Zadig {
    let Ok(mut list) = nusb::list_devices() else {
        return Zadig::Unknown;
    };
    let Some(info) = list.find(|d| d.vendor_id() == VID && d.product_id() == PID) else {
        return Zadig::Unknown;
    };
    let dev = match info.open() {
        Ok(d) => d,
        Err(e) => return Zadig::Busy(e.to_string()),
    };
    match dev.claim_interface(DUML_IFACE) {
        Ok(iface) => {
            drop(iface);
            Zadig::Ok
        }
        Err(e) => {
            let m = e.to_string();
            let low = m.to_ascii_lowercase();
            if low.contains("winusb") || low.contains("driver") || low.contains("deviceinterfaceguids") {
                Zadig::Missing(m)
            } else {
                Zadig::Busy(m)
            }
        }
    }
}

/// Install the WinUSB driver for interface 4. Writes the three files to a temp
/// directory, trusts the libwdi cert in the machine Root + TrustedPublisher
/// stores, then installs the INF with `pnputil` — one elevated UAC prompt, no
/// Zadig GUI and no libwdi build. Call when [`check_zadig`] returns
/// [`Zadig::Missing`] AND the goggles are in normal mode (interface 4 present)
/// so Windows binds the driver immediately.
#[cfg(windows)]
pub fn install_winusb_iface4(log: &dyn Fn(String)) -> Result<(), String> {
    use std::path::Path;
    use std::time::Duration;

    let dir = std::env::temp_dir().join("openg3_winusb_iface4");
    std::fs::create_dir_all(&dir).map_err(|e| format!("temp dir: {e}"))?;
    for (name, data) in WINUSB_IFACE4_FILES {
        std::fs::write(dir.join(name), data).map_err(|e| format!("write {name}: {e}"))?;
    }
    // Trust the libwdi cert, then add + install the package. Exit code of the
    // .bat is the pnputil code.
    let bat = dir.join("install.bat");
    let script = format!(
        "@echo off\r\n\
         certutil -addstore -f Root \"{d}\\{cer}\" >nul 2>&1\r\n\
         certutil -addstore -f TrustedPublisher \"{d}\\{cer}\" >nul 2>&1\r\n\
         pnputil /add-driver \"{d}\\{inf}\" /install\r\n\
         exit /b %errorlevel%\r\n",
        d = dir.display(),
        cer = WINUSB_IFACE4_CER,
        inf = WINUSB_IFACE4_INF,
    );
    std::fs::write(&bat, &script).map_err(|e| format!("write .bat: {e}"))?;

    log("Installing the WinUSB driver (interface 4) — approve the Windows (UAC) prompt…".into());
    let mut c = crate::proc::command(Path::new("powershell"));
    c.args([
        "-NonInteractive",
        "-Command",
        &format!(
            "try {{ $p = Start-Process -FilePath '{}' -Verb RunAs -Wait -PassThru -ErrorAction Stop; exit $p.ExitCode }} catch {{ exit 1223 }}",
            bat.display()
        ),
    ]);
    let o = crate::proc::run(c, Duration::from_secs(180))?;
    match o.code {
        // pnputil: 0 = installed, 3010 = installed (reboot advised).
        Some(0) | Some(3010) => {
            log("WinUSB driver installed on interface 4.".into());
            Ok(())
        }
        Some(1223) => Err("installation cancelled (UAC prompt refused).".into()),
        other => Err(format!(
            "WinUSB driver install failed (code {}). Goggles in normal mode, interface 4 free?",
            other.unwrap_or(-1)
        )),
    }
}

/// Non-Windows stub: the WinUSB driver only matters on Windows.
#[cfg(not(windows))]
pub fn install_winusb_iface4(_log: &dyn Fn(String)) -> Result<(), String> {
    Err("WinUSB driver install is Windows-only".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_when_no_goggles() {
        // Default is Absent; scan() on a host without the goggles returns it.
        assert_eq!(UsbInfo::default().mode, Mode::Absent);
    }

    /// Prints what the USB bus shows — run with the goggles plugged in:
    ///   cargo test -p openg3-core usb::tests::probe -- --ignored --nocapture
    #[test]
    #[ignore = "needs the goggles plugged in"]
    fn probe() {
        eprintln!("USB scan: {:?}", scan());
        eprintln!("Zadig: {:?}", check_zadig());
    }
}
