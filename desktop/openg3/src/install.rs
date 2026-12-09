// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! The one-click studio installer: push our goggles-side artifacts to the device
//! and start the capture. Everything is embedded in the exe (see `build.rs`), so
//! the operator needs nothing else on the PC or the goggles.
//!
//! All our own code — no DJI blobs. The studio video path needs just the tap, the
//! helper, and the script; the OSD layer additionally needs the interface mods,
//! installed by a later phase.

use openg3_core::adb::Adb;
use openg3_core::capture;
use openg3_core::gpshook::{self, BOOT_SH_DEST};
use openg3_core::provision::{self, Log};
use openg3_core::{device, marker};

use crate::theme;

/// One embedded goggles-side file.
struct DevFile {
    name: &'static str,
    data: &'static [u8],
    dest: &'static str,
    mode: &'static str,
}

/// What the studio capture needs on the device (all built from `goggles/`).
static DEV_FILES: &[DevFile] = &[
    DevFile {
        name: "openg3_tap.so",
        data: include_bytes!(concat!(env!("OUT_DIR"), "/openg3_tap.so")),
        dest: "/data/local/tmp/openg3_tap.so",
        mode: "644",
    },
    DevFile {
        name: "g3stream",
        data: include_bytes!(concat!(env!("OUT_DIR"), "/g3stream")),
        dest: "/data/local/tmp/g3stream",
        mode: "755",
    },
    DevFile {
        name: "openg3_studio.sh",
        data: include_bytes!(concat!(env!("OUT_DIR"), "/openg3_studio.sh")),
        dest: "/data/local/tmp/openg3_studio.sh",
        mode: "755",
    },
];

/// The interface mods: OpenG3's loader + the two mods it drives. Deployed to
/// /data/local/tmp for the session test; the persistent install (later) places
/// them under /vendor/openg3.
static MOD_FILES: &[DevFile] = &[
    DevFile {
        name: "openg3_loader.so",
        data: include_bytes!(concat!(env!("OUT_DIR"), "/openg3_loader.so")),
        dest: "/data/local/tmp/openg3_loader.so",
        mode: "755",
    },
    DevFile {
        name: "mod_control.so",
        data: include_bytes!(concat!(env!("OUT_DIR"), "/mod_control.so")),
        dest: "/data/local/tmp/mod_control.so",
        mode: "644",
    },
    DevFile {
        name: "mod_theme.so",
        data: include_bytes!(concat!(env!("OUT_DIR"), "/mod_theme.so")),
        dest: "/data/local/tmp/mod_theme.so",
        mode: "644",
    },
    DevFile {
        name: "openg3_bitmap.so",
        data: include_bytes!(concat!(env!("OUT_DIR"), "/openg3_bitmap.so")),
        dest: "/data/local/tmp/openg3_bitmap.so",
        mode: "644",
    },
    DevFile {
        name: "openg3_inject.sh",
        data: include_bytes!(concat!(env!("OUT_DIR"), "/openg3_inject.sh")),
        dest: "/data/local/tmp/openg3_inject.sh",
        mode: "755",
    },
];

/// The LD_PRELOAD the launcher builds (loader first, then the mods). The bitmap
/// hook has no init/register handshake — the loader skips it — but must be in
/// the preload to interpose the UI's `open`/`openat` for the custom wallpaper.
pub const MOD_PRELOAD: &str = "/data/local/tmp/openg3_loader.so:/data/local/tmp/mod_control.so:\
     /data/local/tmp/mod_theme.so:/data/local/tmp/openg3_bitmap.so";

/// The custom home-screen wallpaper and where the bitmap hook serves it from.
/// DJI reads the background through /etc/extern_bitmap/; openg3_bitmap.so
/// redirects that to /vendor/custom (writable, and already on the UI's search
/// path) while the flag is set. A DJI Assistant reflash restores the stock
/// vendor image, so this is reversible.
static WALLPAPER: &[u8] = include_bytes!("../../../assets/wallpapers/openg3_wallpaper.jpg");
const WALLPAPER_DEST: &str = "/vendor/custom/extern_bitmap/background_disconnect.jpg";
const WALLPAPER_FLAG: &str = "/data/local/tmp/openg3_background";

/// The mod launcher (openg3_inject.sh) and the file it reads the preload from;
/// the kill-switch that tells it (and, later, the boot hook) to stay stock.
const INJECT: &str = "/data/local/tmp/openg3_inject.sh";
const PRELOAD_FILE: &str = "/data/local/tmp/openg3_preload";
const DISABLE_FLAG: &str = "/data/.openg3_disabled";
const RESTART_FLAG: &str = "/data/local/tmp/openg3_restart";

/// Push a set of embedded files to the goggles (verified, skipped if identical).
fn deploy_files(adb: &Adb, files: &[DevFile], log: Log) -> Result<(), String> {
    for f in files {
        log(format!("正在安装 {}…", f.name));
        provision::push_verified(adb, f.name, f.data, f.dest, f.mode)?;
    }
    Ok(())
}

/// How far an install is, from 0.0 to 1.0 (the app shows it as a percentage
/// instead of the install's log).
pub type Progress<'a> = &'a dyn Fn(f32);

/// An install's steps, counted against their total as they finish.
struct Steps<'a> {
    total: usize,
    done: std::cell::Cell<usize>,
    report: Progress<'a>,
}

impl Steps<'_> {
    fn step(&self) {
        self.done.set(self.done.get() + 1);
        (self.report)((self.done.get() as f32 / self.total.max(1) as f32).min(1.0));
    }
}

/// Deploy the built-in themes and fonts to /data/openg3/themes and
/// /data/openg3/fonts/lib.
fn deploy_themes(adb: &Adb, log: Log) -> Result<(), String> {
    deploy_theme_files(adb, &theme::library()?, log, &|| {})
}

/// Push the theme library `lib` ([`theme::library`]), `step` after each file.
fn deploy_theme_files(adb: &Adb, lib: &[(String, Vec<u8>)], log: Log, step: &dyn Fn()) -> Result<(), String> {
    // make the per-theme folders first
    let mut dirs: Vec<String> = lib.iter().filter_map(|(p, _)| p.rsplit_once('/').map(|(d, _)| d.to_string())).collect();
    dirs.sort();
    dirs.dedup();
    adb.shell(&format!("mkdir -p {}", dirs.join(" ")), 15)?;
    let names: Vec<String> = theme::MENU_THEMES.iter().chain(theme::OSD_THEMES).map(theme::display_name).collect();
    log(format!(
        "正在安装 {} 个主题与字体文件（主题：{}；字体 {} 个）…",
        lib.len(),
        names.join(", "),
        theme::FONTS.len()
    ));
    for (path, data) in lib {
        let name = path.rsplit('/').next().unwrap_or("f");
        provision::push_verified(adb, name, data, path, "644")?;
        step();
    }
    Ok(())
}

/// DJI's own wallpaper on the goggles (read for its preview, never written;
/// /etc is a link to /system/etc).
const WALLPAPER_STOCK: [&str; 2] =
    ["/system/etc/extern_bitmap/background_disconnect.jpg", "/etc/extern_bitmap/background_disconnect.jpg"];

/// Put a wallpaper JPEG into /vendor/custom (remount /vendor writable for the
/// copy, then back to read-only; the hook only ever reads it).
fn push_wallpaper(adb: &Adb, jpeg: &[u8], log: Log) -> Result<(), String> {
    log("正在安装自定义壁纸…".into());
    adb.shell("mount -o rw,remount /vendor && mkdir -p /vendor/custom/extern_bitmap", 15)?;
    let r = provision::push_verified(adb, "background_disconnect.jpg", jpeg, WALLPAPER_DEST, "644");
    let _ = adb.shell("mount -o ro,remount /vendor", 15);
    r
}

/// Install OpenG3's own wallpaper as the custom one (first install).
fn deploy_wallpaper(adb: &Adb, log: Log) -> Result<(), String> {
    push_wallpaper(adb, WALLPAPER, log)
}

/// Make `jpeg` (a 1920x1080 picture, see `wallpaper::convert`) the custom
/// wallpaper and switch the goggles to it, live.
pub fn set_wallpaper(adb: &Adb, jpeg: &[u8], log: Log) -> Result<(), String> {
    // writing /vendor is refused while SELinux enforces
    provision::ensure_permissive(adb, log)?;
    push_wallpaper(adb, jpeg, log)?;
    openg3_core::mods::apply(adb, openg3_core::mods::Which::Wallpaper, "custom")
}

/// Write `jpeg` (1920x1080, see `wallpaper::convert`) to the goggles' SD card as
/// `name`, where the Mods "壁纸" row lists it. DJI stretches whatever it is given
/// into the background box, so a picture off the card is only right at 1920x1080.
/// Returns the path written on the card.
pub fn push_sd_wallpaper(adb: &Adb, jpeg: &[u8], name: &str) -> Result<String, String> {
    let dir = "/mnt/media_rw/sdcard0/OpenG3";
    adb.shell(&format!("mkdir -p {dir}"), 20)?;
    let stage = openg3_core::data_dir().join("stage");
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let tmp = stage.join(format!("sd_{name}"));
    std::fs::write(&tmp, jpeg).map_err(|e| e.to_string())?;
    let dest = format!("{dir}/{name}");
    let r = adb.push(&tmp, &dest);
    let _ = std::fs::remove_file(&tmp);
    r.map(|()| dest)
}

/// Crop every picture on the goggles' SD card to 1920x1080 and keep it in the
/// card's hidden `.openG3` folder under the picture's own name. The goggles
/// stretch whatever they decode into their background box, so `openg3_bitmap.so`
/// serves that cropped copy instead — the "壁纸" row can then list the card's own
/// files, names untouched. Returns how many pictures were cropped.
pub fn sync_sd_wallpapers(adb: &Adb, log: Log) -> Result<usize, String> {
    const DIR: &str = "/mnt/media_rw/sdcard0/OpenG3";
    const CACHE: &str = ".openG3";
    let list = |remote: &str| -> Vec<String> {
        adb.shell(&format!("ls -1 {remote} 2>/dev/null"), 20)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|n| {
                let l = n.to_ascii_lowercase();
                !n.is_empty() && !n.starts_with('.') && (l.ends_with(".jpg") || l.ends_with(".jpeg"))
            })
            .collect()
    };
    let names = list(DIR);
    if names.is_empty() {
        return Ok(0);
    }
    let done = list(&format!("{DIR}/{CACHE}"));
    let todo: Vec<String> = names.into_iter().filter(|n| !done.contains(n)).collect();
    if todo.is_empty() {
        return Ok(0);
    }
    // one directory pull (per-file pulls choke on non-ASCII names), then each
    // picture is converted on this PC and pushed back as the cropped copy
    let work = openg3_core::data_dir().join("sdcard_sync");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    adb.pull(DIR, &work)?;
    let pulled = work.join("OpenG3");
    adb.shell(&format!("mkdir -p {DIR}/{CACHE}"), 20)?;
    let active = adb
        .shell("cat /data/openg3/wallpaper 2>/dev/null", 10)
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut made = 0;
    let mut active_cropped = false;
    for name in &todo {
        let src = pulled.join(name);
        let jpeg = match crate::wallpaper::convert(&src) {
            Ok(j) => j,
            Err(e) => {
                log(format!("跳过 {name}：{e}"));
                continue;
            }
        };
        let tmp = work.join(format!("out_{name}"));
        std::fs::write(&tmp, &jpeg).map_err(|e| e.to_string())?;
        let dest = format!("{DIR}/{CACHE}/{name}");
        let r = adb.push(&tmp, &dest);
        let _ = std::fs::remove_file(&tmp);
        match r {
            Ok(()) => {
                made += 1;
                log(format!("已裁剪 {name}（1920×1080）"));
                if active == format!("{DIR}/{name}") {
                    active_cropped = true;
                }
            }
            Err(e) => log(format!("{name}：{e}")),
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    // the picture in use has just been cropped: have the goggles draw it now,
    // instead of waiting for the next time the wallpaper is loaded
    if active_cropped {
        let _ = adb.shell("printf w > /tmp/openg3_vst_cmd", 10);
    }
    Ok(made)
}

/// The pictures in the goggles' SD-card folder ("壁纸" list): their file names, in
/// name order, with the JPEG of the cropped copy the sync keeps for each (None
/// while one has not been cropped yet).
pub fn read_sd_wallpapers(adb: &Adb) -> Vec<(String, Option<Vec<u8>>)> {
    const DIR: &str = "/mnt/media_rw/sdcard0/OpenG3";
    let Ok(list) = adb.shell(&format!("ls -1 {DIR} 2>/dev/null"), 20) else {
        return Vec::new();
    };
    let names: Vec<String> = list
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|n| {
            let l = n.to_ascii_lowercase();
            n.len() < 120 && !n.starts_with('.') && (l.ends_with(".jpg") || l.ends_with(".jpeg"))
        })
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    let work = openg3_core::data_dir().join("sdcard_thumbs");
    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::create_dir_all(&work);
    // one directory pull of the cropped copies: per-file pulls of non-ASCII
    // names are unreliable
    let _ = adb.pull(&format!("{DIR}/.openG3"), &work);
    let find = |name: &str| -> Option<Vec<u8>> {
        [work.join(name), work.join(".openG3").join(name)]
            .into_iter()
            .find_map(|p| std::fs::read(p).ok())
            .filter(|b| b.starts_with(&[0xFF, 0xD8]))
    };
    let out: Vec<(String, Option<Vec<u8>>)> = names.into_iter().map(|n| {
        let jpeg = find(&n);
        (n, jpeg)
    }).collect();
    let _ = std::fs::remove_dir_all(&work);
    out
}

/// The SD-card picture the goggles are showing (its file name), empty if none.
pub fn read_sd_selection(adb: &Adb) -> String {
    let out = adb.shell("cat /data/openg3/wallpaper 2>/dev/null", 10).unwrap_or_default();
    out.trim().rsplit('/').next().unwrap_or("").trim().to_string()
}

/// Show `path` (a picture on the goggles' SD card) as the wallpaper: the path
/// the mods read, the flag that turns the custom background on, and the live
/// reload the same way the goggles' own "壁纸" row does it.
pub fn set_sd_wallpaper(adb: &Adb, path: &str, log: Log) -> Result<(), String> {
    const DIR: &str = "/mnt/media_rw/sdcard0/OpenG3/";
    if !path.starts_with(DIR) || path.contains('\'') || path.contains('\n') {
        return Err(format!("不是卡上的图片：{path}"));
    }
    provision::ensure_permissive(adb, log)?;
    adb.shell(&format!("mkdir -p /data/openg3"), 15)?;
    let script = format!(
        "printf '%s' '{path}' > /data/openg3/wallpaper; touch /data/local/tmp/openg3_background; printf w > /tmp/openg3_vst_cmd"
    );
    let out = adb.shell(&script, 15)?;
    if out.contains("Permission denied") || out.contains("can't create") {
        return Err(format!("眼镜拒绝了这次修改：{}", out.trim()));
    }
    Ok(())
}

/// Rename a card picture to `new_name` (same folder), its cropped copy along
/// with it; if it is the wallpaper in use, the new path is written and the
/// goggles are told to reload, so the background does not go dark.
pub fn rename_sd_wallpaper(adb: &Adb, path: &str, new_name: &str, log: Log) -> Result<(), String> {
    const DIR: &str = "/mnt/media_rw/sdcard0/OpenG3/";
    const CACHE: &str = "/mnt/media_rw/sdcard0/OpenG3/.openG3/";
    if !path.starts_with(DIR) {
        return Err(format!("不是卡上的图片：{path}"));
    }
    let name = new_name.trim();
    let bad = name.is_empty()
        || name.starts_with('.')
        || name.chars().count() > 80
        || name.contains(|c: char| "/\\'\"\n\r\t".contains(c));
    if bad {
        return Err("文件名里不能有 / \\ ' \" 这些字符，也不能为空或以 . 开头".into());
    }
    let old = path.rsplit('/').next().unwrap_or_default().to_string();
    // keep the picture's own extension when the user leaves it out
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    let final_name = match ext.as_deref() {
        Some("jpg" | "jpeg") => name.to_string(),
        _ => format!("{name}.jpg"),
    };
    if final_name == old {
        return Ok(());
    }
    log(format!("{old} → {final_name}"));
    provision::ensure_permissive(adb, log)?;
    let script = format!(
        "test -e '{DIR}{new}' && echo EXISTS; \
         mv '{DIR}{old}' '{DIR}{new}'; \
         [ -e '{CACHE}{old}' ] && mv '{CACHE}{old}' '{CACHE}{new}'; \
         if [ \"$(cat /data/openg3/wallpaper 2>/dev/null)\" = '{DIR}{old}' ]; then \
             printf '%s' '{DIR}{new}' > /data/openg3/wallpaper; printf w > /tmp/openg3_vst_cmd; \
         fi; echo done",
        new = final_name,
        old = old,
    );
    let out = adb.shell(&script, 20)?;
    if out.contains("EXISTS") {
        return Err(format!("卡上已经有叫 {final_name} 的文件了"));
    }
    if out.contains("Permission denied") {
        return Err(format!("眼镜拒绝了这次改名：{}", out.trim()));
    }
    Ok(())
}

/// Delete a card picture and its cropped copy; if it is the wallpaper in use the
/// background goes back to DJI's own, live.
pub fn delete_sd_wallpaper(adb: &Adb, path: &str, log: Log) -> Result<(), String> {
    const DIR: &str = "/mnt/media_rw/sdcard0/OpenG3/";
    const CACHE: &str = "/mnt/media_rw/sdcard0/OpenG3/.openG3/";
    if !path.starts_with(DIR) {
        return Err(format!("不是卡上的图片：{path}"));
    }
    let name = path.rsplit('/').next().unwrap_or_default().to_string();
    if name.is_empty() || name.contains('\'') {
        return Err("文件名不合法".into());
    }
    log(format!("删除 {name}"));
    provision::ensure_permissive(adb, log)?;
    let script = format!(
        "if [ \"$(cat /data/openg3/wallpaper 2>/dev/null)\" = '{DIR}{name}' ]; then \
             rm -f /data/openg3/wallpaper /data/local/tmp/openg3_background; printf w > /tmp/openg3_vst_cmd; \
         fi; \
         rm -f '{DIR}{name}' '{CACHE}{name}'; echo done",
    );
    let out = adb.shell(&script, 20)?;
    if out.contains("Permission denied") {
        return Err(format!("眼镜拒绝了这次删除：{}", out.trim()));
    }
    Ok(())
}

/// Both wallpapers' JPEGs read from the goggles (DJI's own, the custom one),
/// for their previews; None for one that is not there. DJI's never changes: a
/// copy is kept on this PC and used when it cannot be read.
pub fn read_wallpapers(adb: &Adb) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let stage = openg3_core::data_dir().join("stage");
    let _ = std::fs::create_dir_all(&stage);
    let tmp = stage.join("wallpaper_pull.jpg");
    let pull = |remote: &str| {
        let _ = std::fs::remove_file(&tmp);
        adb.pull(remote, &tmp).ok()?;
        std::fs::read(&tmp).ok().filter(|b| b.starts_with(&[0xFF, 0xD8]))
    };
    let kept = stage.join("wallpaper_dji.jpg");
    let dji = match WALLPAPER_STOCK.iter().find_map(|p| pull(p)) {
        Some(b) => {
            let _ = std::fs::write(&kept, &b);
            Some(b)
        }
        None => std::fs::read(&kept).ok(),
    };
    let custom = pull(WALLPAPER_DEST);
    let _ = std::fs::remove_file(&tmp);
    (dji, custom)
}

/// Write the first-install defaults the maintainer specified: menu + OSD on
/// Theme 3, the OSD curved strong, the custom wallpaper on, and LiveView/Studio
/// off. Overlay, USB-C PC mode, fonts and text colours stay at DJI's default
/// (no flag). The wallpaper flag only takes effect once its image is in place
/// (see [`deploy_wallpaper`]); the UI's own Wallpaper row shows "Custom" when
/// both are present.
pub fn first_install_defaults(adb: &Adb, log: Log) -> Result<(), String> {
    let script = format!(
        "mkdir -p /data/openg3/sel && \
         printf theme3 > /data/openg3/sel/menu && \
         printf theme3 > /data/openg3/sel/osd && \
         printf 2 > /data/openg3/sel/osdcurve && \
         touch /data/openg3/no_studio && \
         touch {WALLPAPER_FLAG} && echo OK"
    );
    if adb.shell(&script, 15)?.contains("OK") {
        log("已设置默认值：菜单与 OSD 使用主题 3，曲面 OSD 强烈，自定义壁纸开启，Studio 关闭。".into());
        Ok(())
    } else {
        Err("无法写入首次安装的默认设置".into())
    }
}

/// Install the interface mods for a session test: SELinux permissive, push the
/// loader + mods (the bitmap hook among them), the theme library, the custom
/// wallpaper, and the first-install defaults. Does NOT (re)start the UI — the
/// launcher does that separately.
pub fn install_mods(adb: &Adb, log: Log) -> Result<(), String> {
    provision::ensure_permissive(adb, log)?;
    deploy_files(adb, MOD_FILES, log)?;
    deploy_themes(adb, log)?;
    deploy_wallpaper(adb, log)?;
    first_install_defaults(adb, log)?;
    // the launcher reads this; Rust stays the one source of the preload.
    adb.shell(&format!("printf '%s' '{MOD_PRELOAD}' > {PRELOAD_FILE}"), 15)?;
    log("界面 mod 已安装。用启动器启动它们（预加载：".into());
    log(format!("{MOD_PRELOAD})."));
    Ok(())
}

/// Start the modded interface through the launcher (openg3_inject.sh), detached
/// so it outlives this call, then wait for dji_glasses to come back up with the
/// OpenG3 loader. The launcher stops the stock UI, relaunches ours, and on
/// repeated crashes hands the display back to stock — the goggles are never
/// left dark. Clears the kill-switch and any stale restart flag first.
pub fn launch_mods(adb: &Adb, log: Log) -> Result<(), String> {
    provision::ensure_permissive(adb, log)?;
    adb.shell(&format!("rm -f {DISABLE_FLAG} {RESTART_FLAG}"), 15)?;
    log("正在启动 mod 界面（重启过程中屏幕会闪一下）…".into());
    adb.shell(&format!("sh {INJECT}"), 20)?;
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if mods_up(adb) {
            log("mod 界面已启动。".into());
            return Ok(());
        }
    }
    Err("mod 界面没有启动（启动器可能已回退到原厂）".into())
}

/// True when a dji_glasses is running with the OpenG3 loader preloaded.
fn mods_up(adb: &Adb) -> bool {
    adb.shell(
        "P=$(pidof dji_glasses); [ -n \"$P\" ] && \
         tr '\\0' '\\n' < /proc/$P/environ 2>/dev/null | grep -q openg3_loader && echo UP",
        10,
    )
    .map(|o| o.contains("UP"))
    .unwrap_or(false)
}

/// Hand the display back to the stock interface: set the kill-switch so the
/// launcher stops supervising, stop our dji_glasses, and start the stock
/// service. Never fails the caller.
pub fn stop_mods(adb: &Adb, log: Log) {
    let _ = adb.shell(&format!("touch {DISABLE_FLAG}"), 15);
    log("正在停止 mod 界面…".into());
    let _ = adb.shell("kill $(pidof dji_glasses) 2>/dev/null; sleep 2; start dji_glasses 2>/dev/null", 20);
    log("已恢复原厂界面。".into());
}

// ── Boot persistence (the GPS-HAL DT_INIT hook) ──────────────────────────────

/// SHA-256 of the pristine DJI `gps.default.so` (fw 01.00.1600) — the only state
/// OpenG3 will patch — and of our patched result (the only thing written back).
const GPS_PRISTINE_SHA: &str = "57a7043d91e83775ac792c641e122f5cfc61703ce01225d068bc6d34dda79cfe";
const GPS_PATCHED_SHA: &str = "f6513ed0ed9dd43dbf78fae25e6ca4d8e12563e7ea4d56c63f4b064ce4687fb9";
const GPS_BACKUP: &str = "/data/openg3/gps.default.original";
const GPS_TMP: &str = "/data/local/tmp/openg3_gps_patched";
const BOOTCOUNT: &str = "/data/.openg3_bootcount";
const VENDOR_DIR: &str = "/vendor/openg3";
/// The persistent preload: the mods live under /vendor/openg3 so `dji_services`
/// may map them under enforcing (unlike /data/local/tmp).
const PERSIST_PRELOAD: &str = "/vendor/openg3/openg3_loader.so:/vendor/openg3/mod_control.so:\
     /vendor/openg3/mod_theme.so:/vendor/openg3/openg3_bitmap.so";
/// The interface libraries copied into /vendor/openg3 for the boot launcher.
const PERSIST_LIBS: &[&str] = &["openg3_loader.so", "mod_control.so", "mod_theme.so", "openg3_bitmap.so"];

/// The boot launcher (openg3_boot.sh), embedded. The GPS-HAL constructor execs
/// it at every boot (its path is baked into the stub, see [`BOOT_SH_DEST`]).
static BOOT_SH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/openg3_boot.sh"));

/// The PC-window simulator receiver, embedded. mod_control launches it (from
/// the dji_services domain) on the 's' command to play the PC's H.264 stream
/// through the goggles' hardware decoder.
static SIM_RECEIVER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sim_receiver"));
/// Where mod_control looks for it (see goggles/mods/control/mod.c sim_cmd).
const SIM_RECEIVER_DEST: &str = "/vendor/openg3/apps/stream/sim_receiver";

/// Install boot persistence: start the mods at every boot, no PC attached.
///
/// Extracts the user's own `gps.default.so`, refuses anything but the pristine
/// DJI original, patches a copy in memory (a `DT_INIT` that execs the boot
/// launcher), lays down the launcher + mods under /vendor/openg3, backs the
/// original up, and writes the patched library in place (preserving its SELinux
/// label). Idempotent, and safe to run on a device already persistent. A reboot
/// then brings the mods up on their own.
///
/// `fresh` is a first install: the look is set to the defaults and the bundled
/// wallpaper is pushed. A reinstall (`fresh == false`) re-pushes every mod file
/// cleanly but keeps the user's settings and their custom wallpaper. `progress`
/// follows the steps (each file pushed is one).
pub fn install_persist(adb: &Adb, log: Log, fresh: bool, progress: Progress) -> Result<(), String> {
    let lib = theme::library()?;
    let mods: Vec<&DevFile> = MOD_FILES.iter().filter(|f| PERSIST_LIBS.contains(&f.name)).collect();
    // SELinux and the GPS library read, the themes, the defaults and wallpaper
    // (a first install), the mods, the launcher, its preload and the simulator
    // receiver, the GPS library's backup and patch, the version stamp, and arming
    let steps = Steps {
        total: 2 + lib.len() + if fresh { 2 } else { 0 } + mods.len() + 3 + 2 + 1 + 1,
        done: std::cell::Cell::new(0),
        report: progress,
    };
    progress(0.0);
    provision::ensure_permissive(adb, log)?;
    steps.step();

    // 1. extract and classify the on-device GPS library.
    let stage = openg3_core::data_dir().join("stage");
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let local = stage.join("gps.default.so");
    log("正在读取设备上的 GPS 库…".into());
    adb.pull(provision::GPS_DEST, &local)?;
    steps.step();
    let orig = std::fs::read(&local).map_err(|e| e.to_string())?;
    let sha = provision::sha256_hex(&orig);
    let already = sha == GPS_PATCHED_SHA;
    if !already && sha != GPS_PRISTINE_SHA {
        return Err(format!(
            "the GPS library at {} is neither the pristine DJI original nor OpenG3's patch (sha {}…). \
             Restore the stock library first (a DJI Assistant reflash, or your previous tool's restore) \
             before installing OpenG3 persistence.",
            provision::GPS_DEST,
            &sha[..16]
        ));
    }

    // 2. the mods, launcher, themes, wallpaper and defaults (same as a session
    //    install, but the mods go under /vendor/openg3 for enforcing). A
    //    reinstall keeps the user's settings and wallpaper.
    deploy_theme_files(adb, &lib, log, &|| steps.step())?;
    if fresh {
        first_install_defaults(adb, log)?;
        steps.step();
        deploy_wallpaper(adb, log)?;
        steps.step();
    }
    adb.shell(&format!("mount -o rw,remount /vendor && mkdir -p {VENDOR_DIR}"), 15)?;
    for f in mods {
        log(format!("正在安装 {}（持久化）…", f.name));
        provision::push_verified(adb, f.name, f.data, &format!("{VENDOR_DIR}/{}", f.name), f.mode)?;
        steps.step();
    }
    provision::push_verified(adb, "openg3_boot.sh", BOOT_SH, BOOT_SH_DEST, "755")?;
    steps.step();
    adb.shell(&format!("printf '%s' '{PERSIST_PRELOAD}' > {VENDOR_DIR}/preload"), 15)?;
    steps.step();
    // the PC-window simulator receiver, where mod_control launches it from
    log("正在安装模拟器接收端…".into());
    adb.shell(&format!("mkdir -p {VENDOR_DIR}/apps/stream"), 15)?;
    provision::push_verified(adb, "sim_receiver", SIM_RECEIVER, SIM_RECEIVER_DEST, "755")?;
    steps.step();

    // 3. patch + install the GPS library (unless it is already ours).
    if already {
        log("GPS 库已被 OpenG3 打过补丁；保持原样。".into());
        steps.step();
        steps.step();
    } else {
        log("正在给 GPS 库打补丁（DT_INIT 开机钩子）…".into());
        let patched = gpshook::patch(&orig)?;
        if provision::sha256_hex(&patched) != GPS_PATCHED_SHA {
            let _ = adb.shell("mount -o ro,remount /vendor", 15);
            return Err("打过补丁的 GPS 哈希不符合预期；未向设备写入任何内容".into());
        }
        // back up the pristine original before replacing it.
        provision::push_verified(adb, "gps.default.original", &orig, GPS_BACKUP, "600")?;
        steps.step();
        push_gps(adb, &patched, log)?;
        steps.step();
    }

    // 4. the mods' version, stamped last: an install that stops before here
    //    keeps the previous stamp, so the app still asks for a reinstall
    let stamp = device::VERSION_STAMP;
    adb.shell(&format!("rm -f {stamp}* && touch {stamp}{}", openg3_core::VERSION), 15)?;
    steps.step();
    let _ = adb.shell("mount -o ro,remount /vendor", 15);
    // 5. arm: clear the kill-switch and the cross-boot counter.
    adb.shell(&format!("rm -f {DISABLE_FLAG} {BOOTCOUNT}"), 15)?;
    steps.step();
    log("持久化已安装。重启后 mod 会在开机时启动。".into());
    Ok(())
}

/// Write the patched GPS library in place (overwrite, keeping the file's inode
/// and SELinux label), verify its SHA at the destination, and restore the
/// backup if the write did not land. Caller holds /vendor read-write.
fn push_gps(adb: &Adb, patched: &[u8], log: Log) -> Result<(), String> {
    provision::push_verified(adb, "openg3_gps_patched", patched, GPS_TMP, "600")?;
    log("正在原地写入打过补丁的 GPS 库…".into());
    let out = adb.shell(
        &format!("cat {GPS_TMP} > {} && sync && sha256sum {}", provision::GPS_DEST, provision::GPS_DEST),
        30,
    )?;
    let _ = adb.shell(&format!("rm -f {GPS_TMP}"), 10);
    if out.contains(GPS_PATCHED_SHA) {
        Ok(())
    } else {
        let _ = adb.shell(&format!("cat {GPS_BACKUP} > {} && sync", provision::GPS_DEST), 30);
        Err("打过补丁的 GPS 库未能在设备上通过校验；已恢复原始文件".into())
    }
}

/// Put the pristine DJI GPS library back. Nothing to do when it already is
/// (never made persistent, or restored before); otherwise copy our on-device
/// backup over it and verify the result.
fn restore_gps(adb: &Adb, log: Log) -> Result<(), String> {
    let cur = adb.shell(&format!("sha256sum {} 2>/dev/null", provision::GPS_DEST), 15)?;
    if cur.contains(GPS_PRISTINE_SHA) {
        return Ok(());
    }
    let _ = adb.shell("mount -o rw,remount /vendor", 15);
    let out = adb.shell(
        &format!(
            "if [ -f {GPS_BACKUP} ]; then cat {GPS_BACKUP} > {d} && sync && sha256sum {d}; else echo NOBACKUP; fi",
            d = provision::GPS_DEST
        ),
        30,
    );
    let _ = adb.shell("mount -o ro,remount /vendor", 15);
    let out = out?;
    if out.contains(GPS_PRISTINE_SHA) {
        log("已恢复原厂 GPS 库。".into());
        Ok(())
    } else if out.contains("NOBACKUP") {
        Err("设备上没有 OpenG3 备份的 GPS 库——请用 DJI Assistant 重刷固件来恢复".into())
    } else {
        Err("GPS 库恢复未通过校验——请用 DJI Assistant 重刷原厂固件".into())
    }
}

/// Remove boot persistence: restore the pristine GPS library from our backup,
/// take the hook dir away, and set the kill-switch so a leftover hook stays
/// stock. Never fails the caller; reports what it could and could not do.
pub fn remove_persist(adb: &Adb, log: Log) {
    let _ = provision::ensure_permissive(adb, log);
    if let Err(e) = restore_gps(adb, log) {
        log(format!("GPS：{e}"));
    }
    let _ = adb.shell(
        &format!(
            "mount -o rw,remount /vendor; rm -rf {VENDOR_DIR}; mount -o ro,remount /vendor; \
             touch {DISABLE_FLAG}; rm -f {BOOTCOUNT}"
        ),
        15,
    );
    log("持久化已移除（已设置 kill-switch；重启即回到原厂）。".into());
}

/// Reboot the goggles. `sys.powerctl` is refused from the shell domain, so it is
/// set from `dji_services` via `runcon` (permissive first, so the transition is
/// allowed — the reboot resets SELinux anyway). ADB drops on reboot and only
/// returns after the manual DUML/ADB re-enable.
pub fn reboot(adb: &Adb, log: Log) -> Result<(), String> {
    let _ = provision::ensure_permissive(adb, log);
    log("正在重启眼镜（重启后 ADB 会断开，直到你重新启用）…".into());
    // the connection dies mid-command; background it and do not fail on the drop.
    let _ = adb.shell("runcon u:r:dji_services:s0 setprop sys.powerctl reboot </dev/null >/dev/null 2>&1 &", 10);
    Ok(())
}

/// Back to a clean stock device in one go: hand the display back to the stock
/// interface, restore the pristine GPS library, delete every OpenG3 file,
/// verify nothing is left, and reboot. The GPS library is restored BEFORE
/// anything is deleted, so a failed restore never leaves a half-wiped device.
pub fn wipe_and_reboot(adb: &Adb, log: Log) -> Result<(), String> {
    provision::ensure_permissive(adb, log)?;
    stop_mods(adb, log);
    restore_gps(adb, log)?;
    log("正在删除眼镜上所有 OpenG3 文件…".into());
    device::wipe_traces(adb)?;
    // the goggles are stock now: no auto-flip to ADB when they come back.
    marker::set_persistent(false);
    log("眼镜上已不残留任何 OpenG3 文件。".into());
    reboot(adb, log)
}

/// Re-push every persistent mod file over the mods already on the goggles
/// (same as a reinstall: keeps the user's settings and wallpaper) WITHOUT
/// rebooting. The new libraries only take effect once the modded UI reloads
/// them — do that with a reboot, or a hot restart (touch the launcher's restart
/// flag and stop `dji_glasses`, which the running supervisor respawns). Handy
/// after an app update, or to swap in freshly-built mods during development,
/// with no reboot and no re-flip to ADB.
pub fn reinstall_persist(adb: &Adb, log: Log) -> Result<(), String> {
    install_persist(adb, log, false, &|_| {})
}

/// Install the mods with boot persistence, then reboot so they come up — the
/// install counterpart of [`wipe_and_reboot`]. `fresh` is a first install (sets
/// the defaults); `false` is a clean reinstall that keeps the user's settings.
/// ADB drops on the reboot; the app flips back to ADB on its own once the
/// goggles re-enumerate. `progress` follows the install, then the reboot.
pub fn install_and_reboot(adb: &Adb, log: Log, fresh: bool, progress: Progress) -> Result<(), String> {
    install_persist(adb, log, fresh, &|p| progress(p * 0.98))?;
    // record that the mods are on, so a reconnect flips straight back to ADB.
    marker::set_persistent(true);
    reboot(adb, log)?;
    progress(1.0);
    Ok(())
}

/// Put the embedded `g3stream` on the goggles (verified, skipped if identical):
/// the LiveView & Studio window's relay, clock and remote. Media backend only
/// (the window that uses it is Windows-gated).
#[cfg(feature = "media")]
pub fn ensure_streamer(adb: &Adb) -> Result<(), String> {
    let f = DEV_FILES.iter().find(|f| f.name == "g3stream").ok_or("未内嵌 g3stream")?;
    provision::push_verified(adb, f.name, f.data, f.dest, f.mode)
}

/// Start the capture for the LiveView & Studio window: SELinux permissive, the
/// tap, g3stream and the studio script, then the media server restarted with
/// the tap (a no-op when it already runs; else the goggles' video stops for a
/// few seconds — on the ground only). Media backend only (the window that uses
/// it is Windows-gated); the Bridge has its own [`openg3_core::capture::ensure_running`].
#[cfg(feature = "media")]
pub fn start_capture(adb: &Adb, log: Log) -> Result<(), String> {
    provision::ensure_permissive(adb, log)?;
    deploy_files(adb, DEV_FILES, log)?;
    match capture::status(adb)? {
        capture::State::Running(_) => Ok(()),
        capture::State::Stock => match capture::script_start(adb)? {
            capture::State::Running(_) => Ok(()),
            capture::State::Stock => Err("被注入的媒体服务没有起来".into()),
        },
    }
}

/// One click: SELinux permissive, push the files, set the picked OSD zones, and
/// start the capture (the goggles' video pauses a moment — on the ground only).
pub fn enable_studio(adb: &Adb, zones: &[[u16; 4]], log: Log) -> Result<(), String> {
    provision::ensure_permissive(adb, log)?;
    deploy_files(adb, DEV_FILES, log)?;
    capture::studio_files(adb, Some(zones))?;
    log("正在启动 Studio 采集…".into());
    match capture::script_start(adb)? {
        capture::State::Running(p) => {
            log(format!("Studio 采集正在运行（媒体服务 {p}）。"));
            Ok(())
        }
        capture::State::Stock => Err("被注入的媒体服务没有起来".into()),
    }
}
