// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! Goggles status: a single ADB query that reports SELinux mode, whether the
//! mods are installed and running (and the version they were installed by),
//! the kill switch, the PC streamer, boot persistence, and whether any mod
//! traces are left on the device.
//!
//! On-device paths below must match what the mods, the loader and the installer
//! write. Everything lives under `/vendor/openg3` and `/data/openg3`; the mods
//! run under OpenG3's own loader (no third-party framework).

use crate::adb::Adb;

/// The OpenG3 mod loader, LD_PRELOAD'd into the goggles UI.
const LOADER: &str = "/vendor/openg3/openg3_loader.so";
/// Its basename, as it appears in a process's LD_PRELOAD.
const LOADER_SO: &str = "openg3_loader.so";
/// The loader's health line, if it writes one.
const STATUS_FILE: &str = "/data/.openg3_status";
/// Kill switch: present = the launcher leaves the stock UI alone.
const DISABLED: &str = "/data/.openg3_disabled";
/// Boot-persistence launcher, started at boot by the GPS-HAL hook — the exact
/// path the installer writes and the hook execs, so the two can never drift.
const BOOT_SH: &str = crate::gpshook::BOOT_SH_DEST;
/// PC-mirror streamer process name on the device.
const STREAMER_PROC: &str = "g3stream";
/// The mods' version stamp: an empty file named after the OpenG3 version that
/// installed them (`/vendor/openg3/version-0.2.0`), written last by the
/// installer. Its name carries the version: checking that a file exists asks
/// the least of the goggles' SELinux policy.
pub const VERSION_STAMP: &str = "/vendor/openg3/version-";

/// Everything OpenG3 leaves on the goggles — its files, settings and logs.
/// Nothing of DJI's own: the one DJI file the boot hook replaces
/// (gps.default.so) is restored to its pristine original on uninstall, never
/// listed here for deletion.
const TRACES: &[&str] = &[
    "/vendor/openg3",
    "/vendor/custom",
    "/data/openg3",
    "/data/.openg3_bootcount",
    "/data/.openg3_status",
    "/data/.openg3_disabled",
];
/// The same, in `/data/local/tmp` (shell glob patterns).
const TRACES_TMP: &str = "openg3* g3stream open_log.txt screencap.*";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Sel {
    #[default]
    Unknown,
    Enforcing,
    Permissive,
}

#[derive(Clone, Debug, Default)]
pub struct DevStatus {
    pub selinux: Sel,
    pub glasses_pids: Vec<u32>,
    pub loader_loaded: bool,
    pub loader_status: String,
    pub installed: bool,
    pub kill_switch: bool,
    pub streaming: bool,
    /// The Studio capture runs: the media server was restarted with OpenG3's tap
    /// (its pidfile is present). LiveView & Studio and the OBS output need it.
    pub studio: bool,
    /// Something of the mods is present on the goggles (traces).
    pub traces: bool,
    /// The boot launcher is in place, so the mods come up at every boot on
    /// their own, with no PC.
    pub persistent: bool,
    /// The version of the mods on the goggles, from their stamp; None for mods
    /// installed before the stamp existed (or a stamp that cannot be listed).
    pub mods_version: Option<String>,
}

impl DevStatus {
    /// Mods running: the loader is loaded into a single `dji_glasses` process
    /// (two means a stock + modded UI are fighting).
    pub fn mods_active(&self) -> bool {
        self.loader_loaded && self.glasses_pids.len() == 1
    }

    /// The mods on the goggles are older than this app: reinstalling them
    /// updates them. Mods without a stamp predate it, so they are older too.
    pub fn mods_outdated(&self) -> bool {
        self.persistent && self.mods_version.as_deref().is_none_or(|v| crate::newer_version(crate::VERSION, v))
    }
}

/// Shell that prints `key=value` lines describing the current device state.
fn status_script() -> String {
    format!(
        "P=$(pidof dji_glasses); echo \"pids=$P\"; \
         echo \"sel=$(getenforce 2>&1)\"; \
         echo \"status=$(cat {status} 2>/dev/null)\"; \
         echo \"preload=$(for p in $P; do tr '\\0' '\\n' < /proc/$p/environ 2>/dev/null | grep LD_PRELOAD; done | tr '\\n' ' ')\"; \
         echo \"installed=$([ -f {loader} ] && echo 1)\"; \
         echo \"kill=$([ -f {disabled} ] && echo 1)\"; \
         echo \"stream=$(pidof {streamer})\"; \
         echo \"studio=$([ -f /data/local/tmp/openg3_studio.pid ] && echo 1)\"; \
         echo \"boot=$([ -f {boot} ] && echo 1)\"; \
         echo \"modcur=$([ -f {stamp}{version} ] && echo 1)\"; \
         for f in {stamp}*; do [ -f \"$f\" ] && echo \"modver=${{f##*/version-}}\"; done; ",
        stamp = VERSION_STAMP,
        version = crate::VERSION,
        status = STATUS_FILE,
        loader = LOADER,
        disabled = DISABLED,
        streamer = STREAMER_PROC,
        boot = BOOT_SH,
    )
}

/// Shell appended to the status script: prints `traces=1` when anything listed
/// in [`TRACES`] (or matching [`TRACES_TMP`]) is present.
fn traces_check() -> String {
    format!(
        "T=; for p in {}; do [ -e $p ] && T=1; done; \
         (cd /data/local/tmp && for f in {TRACES_TMP}; do {{ [ -e \"$f\" ] || [ -L \"$f\" ]; }} && exit 1; done; exit 0) || T=1; \
         echo \"traces=$T\"",
        TRACES.join(" ")
    )
}

/// Query the full device status over ADB.
pub fn query(adb: &Adb) -> Result<DevStatus, String> {
    let out = adb.shell(&format!("{}{}", status_script(), traces_check()), 12)?;
    Ok(parse_status(&out))
}

/// Shell that deletes everything in [`TRACES`] and [`TRACES_TMP`] (with
/// /vendor read-write for the delete, read-only after), then re-runs the
/// traces check.
fn wipe_script() -> String {
    format!(
        "mount -o rw,remount /vendor || {{ echo REMOUNT_FAIL; exit 1; }}; \
         rm -rf {}; (cd /data/local/tmp && rm -rf {TRACES_TMP}); \
         sync; mount -o ro,remount /vendor; {}",
        TRACES.join(" "),
        traces_check()
    )
}

/// Delete every OpenG3 file from the goggles and verify none is left. The
/// caller restores the pristine GPS library first (it is DJI's, never in
/// [`TRACES`]).
pub fn wipe_traces(adb: &Adb) -> Result<(), String> {
    let out = adb.shell(&wipe_script(), 60)?;
    if out.contains("REMOUNT_FAIL") {
        return Err("could not remount /vendor read-write: nothing was deleted".into());
    }
    if parse_status(&out).traces {
        return Err(format!("OpenG3 files remain on the goggles: {}", out.trim()));
    }
    Ok(())
}

fn parse_status(out: &str) -> DevStatus {
    let mut s = DevStatus::default();
    let (mut boot_present, mut current) = (false, false);
    for line in out.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k {
            "boot" => boot_present = v == "1",
            "pids" => s.glasses_pids = v.split_whitespace().filter_map(|x| x.parse().ok()).collect(),
            "sel" => {
                s.selinux = if v.contains("Permissive") {
                    Sel::Permissive
                } else if v.contains("Enforcing") || v.contains("denied") {
                    Sel::Enforcing
                } else {
                    Sel::Unknown
                }
            }
            "status" => s.loader_status = v.to_string(),
            "preload" => s.loader_loaded = v.contains(LOADER_SO),
            "installed" => s.installed = v == "1",
            "kill" => s.kill_switch = v == "1",
            "stream" => s.streaming = !v.is_empty(),
            "studio" => s.studio = v == "1",
            "traces" => s.traces = v == "1",
            "modcur" => current = v == "1",
            "modver" if !v.is_empty() => s.mods_version = Some(v.to_string()),
            _ => {}
        }
    }
    s.persistent = boot_present;
    // this app's own stamp is told by its name alone (no listing needed)
    if current {
        s.mods_version = Some(crate::VERSION.to_string());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_with_loader_running() {
        let out = "pids=6206\nsel=Permissive\nstatus=healthy\n\
                   preload=LD_PRELOAD=/vendor/openg3/openg3_loader.so:/vendor/openg3/mods/mod_theme.so \n\
                   installed=1\nkill=\nstream=\ntraces=1\n";
        let s = parse_status(out);
        assert_eq!(s.selinux, Sel::Permissive);
        assert_eq!(s.glasses_pids, vec![6206]);
        assert!(s.loader_loaded && s.installed && !s.kill_switch && s.mods_active() && s.traces);
    }

    #[test]
    fn status_stock_enforcing() {
        let out = "pids=\nsel=getenforce: Couldn't get enforcing status: Permission denied\nstatus=healthy\n\
                   preload=\ninstalled=1\nkill=1\nstream=\ntraces=\n";
        let s = parse_status(out);
        assert_eq!(s.selinux, Sel::Enforcing);
        assert!(!s.mods_active() && s.installed && s.kill_switch && !s.traces);
    }

    #[test]
    fn boot_launcher_means_persistent() {
        let s = parse_status("pids=6206\nboot=1\npreload=openg3_loader.so\n");
        assert!(s.persistent);
        assert!(!parse_status("pids=6206\nboot=\n").persistent);
    }

    #[test]
    fn status_checks_the_real_boot_launcher() {
        // the persistence probe must look for the exact file the installer
        // writes and the GPS hook execs — not a drifted name. (A mismatch here
        // made a fully-installed device report "mods not installed".)
        let s = status_script();
        assert_eq!(BOOT_SH, crate::gpshook::BOOT_SH_DEST);
        assert!(s.contains("/vendor/openg3/openg3_boot.sh"));
    }

    #[test]
    fn traces_cover_only_the_mods_folders() {
        let c = traces_check();
        for t in TRACES {
            let ours = ["/vendor/openg3", "/vendor/custom", "/data/openg3", "/data/.openg3_"];
            assert!(ours.iter().any(|o| t.starts_with(o)), "{t}");
            assert!(c.contains(t));
        }
        assert!(!c.contains("/system") && c.contains("traces="));
    }

    #[test]
    fn wipe_deletes_only_the_traces() {
        let w = wipe_script();
        assert!(!w.contains("/system") && w.contains("rm -rf /vendor/openg3") && w.contains("traces="));
        assert!(w.contains("mount -o ro,remount /vendor"));
    }

    #[test]
    fn the_mods_version_comes_from_their_stamp() {
        let script = status_script();
        assert!(script.contains(&format!("[ -f /vendor/openg3/version-{} ]", crate::VERSION)));
        let s = parse_status(&format!("boot=1\nmodcur=1\nmodver={}\n", crate::VERSION));
        assert_eq!(s.mods_version.as_deref(), Some(crate::VERSION));
        assert!(!s.mods_outdated());
        // the stamp's name read by the listing, or only this app's stamp seen
        assert!(parse_status("boot=1\nmodcur=\nmodver=0.0.1\n").mods_outdated());
        assert_eq!(parse_status("boot=1\nmodcur=1\n").mods_version.as_deref(), Some(crate::VERSION));
        // no stamp: mods from before it, older; newer mods are not "outdated"
        assert!(parse_status("boot=1\nmodcur=\n").mods_outdated());
        assert!(!parse_status("boot=1\nmodver=999.0.0\n").mods_outdated());
        // not installed: nothing to update
        assert!(!parse_status("boot=\nmodver=0.0.1\n").mods_outdated());
    }

    #[test]
    fn duplicate_glasses_is_not_active() {
        let s = parse_status("pids=4453 4465\npreload=openg3_loader.so openg3_loader.so\n");
        assert!(!s.mods_active());
    }
}
