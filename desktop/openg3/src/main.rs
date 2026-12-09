// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! OpenG3 — the main control app.
//!
//! Live device status, the switch from normal USB mode to ADB, the persistent
//! install of the interface mods and its one-button removal (wipe + reboot to
//! a clean stock device), the mods' settings, and the LiveView & Studio window
//! (the goggles' screen with their remote, and the Studio output to OBS). Everything the goggles need is embedded in this exe.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod install;
mod theme;
mod wallpaper;

use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(feature = "media")]
use std::time::Instant;

use eframe::egui;
use openg3_core::adb::{self, Adb};
use openg3_core::ui::{self, Poller};
#[cfg(feature = "media")]
use openg3_core::mirror::{self, Hooks, MirrorWindow};
#[cfg(feature = "media")]
use openg3_core::{capture, overlay_stream, sim};
use openg3_core::{duml, mods, studio, usb};

const RED: egui::Color32 = egui::Color32::from_rgb(0xFF, 0x5A, 0x4D);
const GREEN: egui::Color32 = egui::Color32::from_rgb(0x3F, 0xC7, 0x6A);
/// What a PC→goggles stream's figures are, on hover (full screen and overlay).
#[cfg(feature = "media")]
const FIGURES_TIP: &str = "每秒发送的画面数、码流速率，以及延迟：从 Windows 画出窗口，到眼镜屏幕把它显示出来。其中到屏幕的延迟是借助 LiveView 测的，因为 LiveView 能看到眼镜屏幕：它打开时每 30 秒在该画面左上角让一个小方块黑白翻转一次并持续 4 秒，由 LiveView 记录每次变化的时间（LiveView 自己的采集要先编码画面，所以这个数值可能偏高几毫秒，绝不会偏低）。在完成测量之前，显示的延迟只到眼镜接收画面的那一步（眼镜的解码器，叠加画面则是界面）。";
/// How often the latency to the goggles' screen is measured again while the
/// LiveView shows that screen.
#[cfg(feature = "media")]
const REMEASURE: Duration = Duration::from_secs(30);

fn main() -> eframe::Result<()> {
    // Headless install commands (no window): `openg3 install-mods` / `install-studio`.
    let argv: Vec<String> = std::env::args().collect();
    if argv.len() > 1 {
        std::process::exit(run_cli(&argv[1], &argv[2..]));
    }
    let mut viewport = egui::ViewportBuilder::default()
        // wide enough for the Menu and OSD settings side by side
        .with_inner_size([860.0, 860.0])
        .with_min_inner_size([520.0, 560.0]);
    if let Some(icon) = ui::app_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        // a picture is shown as soon as it is drawn, without waiting for the
        // screen's next refresh (up to one refresh less latency in the
        // LiveView; the app only repaints when something changes)
        vsync: false,
        ..Default::default()
    };
    eframe::run_native("OpenG3", options, Box::new(|cc| Ok(Box::new(MainApp::new(cc)))))
}

/// Run a headless command and return its process exit code.
fn run_cli(cmd: &str, rest: &[String]) -> i32 {
    let adb = Arc::new(Adb::new(adb::bundled()));
    adb.start_server();
    let log = |m: String| println!("{m}");
    match cmd {
        // Any picture -> a 1920x1080 cover-cropped JPEG written to the goggles'
        // SD card, so the "壁纸" row can pick it (DJI stretches whatever it gets
        // into the background box, so the ratio has to be right beforehand).
        "sd-wallpaper" => {
            if rest.is_empty() {
                eprintln!("usage: openg3 sd-wallpaper <图片> [更多图片…]");
                return 2;
            }
            let mut bad = 0;
            for p in rest {
                let src = std::path::Path::new(p);
                let stem = src
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "wallpaper".to_string());
                let name = format!("{stem}.jpg");
                match wallpaper::convert(src).and_then(|jpeg| install::push_sd_wallpaper(&adb, &jpeg, &name).map(|d| (d, jpeg.len()))) {
                    Ok((dest, n)) => println!("已写入 {dest}（1920×1080，{n} 字节）"),
                    Err(e) => {
                        eprintln!("error: {p}: {e}");
                        bad = 1;
                    }
                }
            }
            bad
        }
        "sd-sync" => match install::sync_sd_wallpapers(&adb, &log) {
            Ok(n) => {
                println!("SD 卡壁纸已裁剪 {n} 张");
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        "install-mods" => match install::install_mods(&adb, &log) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        "start-mods" => match install::launch_mods(&adb, &log) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        "stop-mods" => {
            install::stop_mods(&adb, &log);
            0
        }
        "install-persist" => match install::install_persist(&adb, &log, true, &|_| {}) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        // re-push the persistent mods over an existing install, keeping the
        // user's settings, with no reboot (the UI reloads them on its next
        // restart). Used to swap in freshly-built mods during development.
        "reinstall-persist" => match install::reinstall_persist(&adb, &log) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        "remove-persist" => {
            install::remove_persist(&adb, &log);
            0
        }
        "reboot" => match install::reboot(&adb, &log) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        "install-studio" => {
            let zones = studio::Settings::load().look().zones;
            match install::enable_studio(&adb, &zones, &log) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "switch-adb" => match duml::switch_to_adb(&log) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        "install-winusb" => match usb::install_winusb_iface4(&log) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        other => {
            eprintln!("unknown command: {other}");
            eprintln!("usage: openg3 [install-mods|start-mods|stop-mods|install-persist|reinstall-persist|remove-persist|reboot|install-studio|switch-adb|install-winusb|sd-wallpaper <图片…>]");
            2
        }
    }
}

/// A background device action (ADB is slow), reporting status into the UI. Only
/// one runs at a time.
struct Job {
    status: Arc<Mutex<String>>,
    /// for a job that reports how far it is (an install): its title and
    /// progress (0.0 to 1.0), shown instead of its log
    progress: Option<(&'static str, Arc<Mutex<f32>>)>,
    result: Arc<Mutex<Option<Result<(), String>>>>,
}

impl Job {
    fn spawn(
        ctx: egui::Context,
        work: impl FnOnce(&dyn Fn(String)) -> Result<(), String> + Send + 'static,
    ) -> Self {
        Self::start(ctx, None, move |log, _| work(log))
    }

    /// A job shown as `title` and a percentage only, however much it logs.
    fn spawn_progress(
        ctx: egui::Context,
        title: &'static str,
        work: impl FnOnce(&dyn Fn(String), &dyn Fn(f32)) -> Result<(), String> + Send + 'static,
    ) -> Self {
        Self::start(ctx, Some(title), work)
    }

    fn start(
        ctx: egui::Context,
        title: Option<&'static str>,
        work: impl FnOnce(&dyn Fn(String), &dyn Fn(f32)) -> Result<(), String> + Send + 'static,
    ) -> Self {
        let status = Arc::new(Mutex::new("处理中…".to_string()));
        let progress = Arc::new(Mutex::new(0.0f32));
        let result = Arc::new(Mutex::new(None));
        let (s, p, r, c) = (status.clone(), progress.clone(), result.clone(), ctx);
        std::thread::spawn(move || {
            let log = |m: String| {
                *s.lock().unwrap() = m;
                c.request_repaint();
            };
            let report = |v: f32| {
                *p.lock().unwrap() = v.clamp(0.0, 1.0);
                c.request_repaint();
            };
            let res = work(&log, &report);
            *r.lock().unwrap() = Some(res);
            c.request_repaint();
        });
        Self { status, progress: title.map(|t| (t, progress)), result }
    }

    /// The live status line while running ("Installing… 42%" for a job with
    /// progress), or `None` once finished.
    fn running_status(&self) -> Option<String> {
        if self.result.lock().unwrap().is_some() {
            return None;
        }
        Some(match &self.progress {
            Some((title, p)) => format!("{title}… {:.0}%", *p.lock().unwrap() * 100.0),
            None => self.status.lock().unwrap().clone(),
        })
    }
}

/// What the settings thread brings back: the mods' settings, the previews of
/// DJI's wallpaper and the custom one, every picture of the SD card (name and
/// preview), and the card picture in use.
type SettingsRead = (
    mods::Settings,
    Option<egui::ColorImage>,
    Option<egui::ColorImage>,
    Vec<(String, Option<egui::ColorImage>)>,
    String,
);

/// A card picture the app is asking about: a new name for it, or permission to
/// delete it.
enum SdDialog {
    Rename { path: String, name: String },
    Delete { path: String },
}

/// The goggles action waiting for the user's confirmation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {    Install,
    /// a clean re-push of every mod over already-installed mods (keeps settings)
    Reinstall,
    Uninstall,
}

struct MainApp {
    poller: Poller,
    updater: ui::Updater,
    adb: Arc<Adb>,
    /// the LiveView & Studio window, while it is open (Windows media backend)
    #[cfg(feature = "media")]
    mirror: Option<MirrorWindow>,
    /// the app closes once the LiveView & Studio window's capture is stopped
    /// (at the latest then)
    #[cfg(feature = "media")]
    close_at: Option<Instant>,
    job: Option<Job>,
    note: Option<(bool, String)>,
    mod_settings: mods::Settings,
    settings_loaded: bool,
    settings_rx: Option<std::sync::mpsc::Receiver<SettingsRead>>,
    /// a card picture waiting for a new name or a delete confirmation
    sd_dialog: Option<SdDialog>,
    /// the two wallpapers' previews, read from the goggles with the settings
    wallpapers: ui::WallpaperThumbs,
    /// the running job is a wallpaper import (its status shows by the
    /// wallpapers), and how the last import went
    importing: bool,
    import_note: Option<(bool, String)>,
    /// a setting the goggles refused (written by the thread that applies it)
    apply_error: Arc<Mutex<Option<String>>>,
    /// the automatic switch to ADB (goggles seen in normal mode with the
    /// WinUSB driver ready), tried again a few times if it fails
    auto_switch: ui::AutoSwitch,
    /// the running job is a switch to ADB, and how the last one failed (shown
    /// while the goggles stay in normal mode)
    switching: bool,
    switch_error: Option<String>,
    /// the install / uninstall confirmation dialog, while it is open
    confirm: Option<Confirm>,
    /// the Overlay row's PC-mirroring picker (windows, pick, status). The data
    /// is portable; only the streaming behind it is the Windows media backend.
    overlay_pick: ui::OverlayPick,

    // The Windows media backend: PC-window simulator and overlay PC mirroring.
    // These fields, and the methods that use them, are absent without the
    // `media` feature (e.g. a macOS build, until a per-OS backend lands).
    /// the running PC-window simulator, while it streams
    #[cfg(feature = "media")]
    sim: Option<sim::Streamer>,
    /// the windows offered to stream, and the one picked (by HWND)
    #[cfg(feature = "media")]
    sim_windows: Vec<sim::SimWindow>,
    #[cfg(feature = "media")]
    sim_pick: Option<isize>,
    /// a simulator start in flight (Streamer::start blocks on the goggles + card)
    #[cfg(feature = "media")]
    sim_rx: Option<std::sync::mpsc::Receiver<Result<sim::Streamer, String>>>,
    #[cfg(feature = "media")]
    sim_note: Option<(bool, String)>,
    /// the window list's drop-down was open last frame (it is read again
    /// each time it opens)
    #[cfg(feature = "media")]
    sim_list_open: bool,
    /// the running overlay PC-mirroring streamer, while it streams
    #[cfg(feature = "media")]
    overlay: Option<overlay_stream::Streamer>,
    /// an overlay stream start in flight
    #[cfg(feature = "media")]
    overlay_rx: Option<std::sync::mpsc::Receiver<Result<overlay_stream::Streamer, String>>>,
    /// the HWND the overlay stream runs for (to notice the user picks another)
    #[cfg(feature = "media")]
    overlay_hwnd: Option<isize>,
    /// a failed overlay start, shown under the Mod settings card
    #[cfg(feature = "media")]
    overlay_note: Option<String>,
    /// a PC→goggles stream (PC Mirroring or the overlay's) stopping off the UI
    /// thread; the next one starts once it is done (see `stop_stream`)
    #[cfg(feature = "media")]
    stream_stopping: Option<std::thread::JoinHandle<()>>,
    /// PC Mirroring's latency to the goggles' screen (full screen or the
    /// overlay's), measured through the LiveView (shared by the streams and the
    /// LiveView & Studio window)
    #[cfg(feature = "media")]
    display_probe: Arc<openg3_core::latency::DisplayProbe>,
    /// when the running stream's last latency measurement started (None: none
    /// yet), see `auto_measure`
    #[cfg(feature = "media")]
    measured_at: Option<Instant>,
}

impl MainApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        ui::apply_theme(&ctx);
        // the font picker draws each built-in font's name in that font.
        ui::add_preview_fonts(&ctx, theme::FONTS);
        let adb = Arc::new(Adb::new(adb::bundled()));
        adb.start_server();
        // 后台把眼镜 SD 卡上的图片按 1920×1080 裁好（存到卡的 .openG3 隐藏目录），
        // 这样「壁纸」列表里可以直接用卡上照片的原名，不会被 DJI 拉伸变形。
        {
            let adb = adb.clone();
            std::thread::spawn(move || loop {
                if adb
                    .shell("ls /mnt/media_rw/sdcard0/OpenG3 >/dev/null 2>&1 && echo ok", 8)
                    .map(|o| o.contains("ok"))
                    .unwrap_or(false)
                {
                    let _ = install::sync_sd_wallpapers(&adb, &|_| {});
                }
                std::thread::sleep(Duration::from_secs(6));
            });
        }
        Self {
            updater: ui::Updater::start(&ctx, openg3_core::update::App::Main, env!("CARGO_PKG_VERSION")),
            poller: Poller::start(ctx),
            #[cfg(feature = "media")]
            mirror: None,
            #[cfg(feature = "media")]
            close_at: None,
            adb,
            job: None,
            note: None,
            mod_settings: mods::Settings::default(),
            settings_loaded: false,
            settings_rx: None,
            sd_dialog: None,
            wallpapers: ui::WallpaperThumbs::default(),
            importing: false,
            import_note: None,
            apply_error: Arc::new(Mutex::new(None)),
            auto_switch: ui::AutoSwitch::default(),
            switching: false,
            switch_error: None,
            confirm: None,
            overlay_pick: ui::OverlayPick::default(),
            #[cfg(feature = "media")]
            sim: None,
            #[cfg(feature = "media")]
            sim_windows: Vec::new(),
            #[cfg(feature = "media")]
            sim_pick: None,
            #[cfg(feature = "media")]
            sim_rx: None,
            #[cfg(feature = "media")]
            sim_note: None,
            #[cfg(feature = "media")]
            sim_list_open: false,
            #[cfg(feature = "media")]
            overlay: None,
            #[cfg(feature = "media")]
            overlay_rx: None,
            #[cfg(feature = "media")]
            overlay_hwnd: None,
            #[cfg(feature = "media")]
            overlay_note: None,
            #[cfg(feature = "media")]
            stream_stopping: None,
            #[cfg(feature = "media")]
            display_probe: Arc::new(Default::default()),
            #[cfg(feature = "media")]
            measured_at: None,
        }
    }

    /// Finish a completed background job (called each frame, UI thread).
    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        let Some(res) = job.result.lock().unwrap().take() else { return };
        self.job = None;
        if std::mem::take(&mut self.switching) {
            self.switch_error = res.err().map(|e| {
                if self.auto_switch.failed() { format!("{e} —— 几秒后重试…") } else { e }
            });
            return;
        }
        if res.is_ok() {
            // an install or a new wallpaper: read the settings and previews again
            self.settings_loaded = false;
        }
        if std::mem::take(&mut self.importing) {
            self.import_note = Some(match res {
                Ok(()) => (true, "壁纸已更新。".into()),
                Err(e) => (false, format!("壁纸：{e}")),
            });
        } else {
            self.note = Some(match res {
                Ok(()) => (true, "完成。".into()),
                Err(e) => (false, e),
            });
        }
    }

    /// Launch the DUML flip (and, on Windows, install WinUSB first if missing)
    /// in a background job so the UI stays responsive. Used both by the manual
    /// button and by the auto-flip when the WinUSB driver is ready.
    fn spawn_switch_to_adb(&mut self, ctx: &egui::Context) {
        self.note = None;
        self.switching = true;
        self.job = Some(Job::spawn(ctx.clone(), move |log| duml::switch_to_adb(log)));
    }

    /// Normal-mode controls: the switch to ADB ([`ui::adb_switch_ui`]). We cannot
    /// read the mods over ADB until we are in ADB, so the automatic switch is the
    /// only way the top pills can show "Mods: installed" after a plug-in.
    fn normal_mode_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if ui::adb_switch_ui(ui, self.job.is_some(), &mut self.auto_switch) {
            self.spawn_switch_to_adb(ctx);
        }
    }

    /// The two primary actions: install the mods with boot persistence (left),
    /// or uninstall everything and restore the stock device (right). Exactly one
    /// is clickable, decided by whether the goggles already carry the mods.
    fn manage_section(&mut self, ui: &mut egui::Ui, snap: &ui::Snapshot, ctx: &egui::Context) {
        let idle = self.job.is_none();
        let adb = snap.adb_ready();
        let persistent = snap.persistent();

        // In normal USB mode we show a different control (the flip to ADB) —
        // nothing of the ADB-only install/remove UI is relevant.
        if !adb && snap.usb == usb::Mode::Normal {
            self.normal_mode_section(ui, ctx);
            ui.add_space(8.0);
            if let Some(s) = self.job.as_ref().filter(|_| !self.importing).and_then(Job::running_status) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(s);
                });
            } else if let Some(e) = &self.switch_error {
                ui.colored_label(RED, format!("ADB 模式：{e}"));
            } else if let Some((ok, msg)) = &self.note {
                ui.colored_label(if *ok { GREEN } else { RED }, msg);
            }
            return;
        }

        // In ADB mode, or unplugged: the next time in normal mode switches
        // afresh (and the last switch's error is over).
        if adb || snap.usb == usb::Mode::Absent {
            self.auto_switch.reset();
            self.switch_error = None;
        }

        // anything of OpenG3 on the goggles (persistent or not) can be wiped.
        let traces = snap.status.as_ref().is_some_and(|s| s.traces);
        // when the mods are already there, the left button reinstalls them cleanly
        let can_install = adb && idle;
        let can_remove = adb && (persistent || traces) && idle;
        let (install_label, install_action) = if persistent {
            ("重新安装 mod", Confirm::Reinstall)
        } else {
            ("安装 mod 并启用开机持久化", Confirm::Install)
        };
        ui.columns(2, |cols| {
            // both ask first: each one changes the goggles and reboots them
            if ui::primary_button(&mut cols[0], install_label, can_install) {
                self.confirm = Some(install_action);
            }
            if ui::danger_button(&mut cols[1], "卸载、清理并重启", can_remove) {
                self.confirm = Some(Confirm::Uninstall);
            }
        });
        ui.add_space(8.0);
        if let Some(s) = self.job.as_ref().filter(|_| !self.importing).and_then(Job::running_status) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(s);
            });
        } else if let Some((ok, msg)) = &self.note {
            ui.colored_label(if *ok { GREEN } else { RED }, msg);
        } else if snap.usb == usb::Mode::Absent {
            ui::note(ui, ui::CABLE_NOTE);
        } else if !adb {
            ui::note(ui, "请以 ADB 模式连接眼镜，以安装或移除 mod。");
        } else if persistent || traces {
            ui::note(ui, "卸载会删除眼镜上所有 OpenG3 文件，然后干净重启，不再带 mod。");
        } else {
            ui::note(ui, "安装带开机持久化的界面 mod，然后重启眼镜使其生效（可撤销）。");
        }
    }

    /// Stop a PC→goggles stream (PC Mirroring's or the overlay's, dropped here)
    /// off the UI thread: a stop waits for the stream's worker and for adb —
    /// seconds when the goggles lag, during which the window stopped
    /// responding and Windows closed the app. The next stream starts once this
    /// is done ([`Self::stream_stopping`]): the stop kills its tunnel's bridge.
    #[cfg(feature = "media")]
    fn stop_stream(&mut self, stream: impl Send + 'static) {
        let before = self.stream_stopping.take();
        self.stream_stopping = Some(std::thread::spawn(move || {
            if let Some(h) = before {
                let _ = h.join();
            }
            drop(stream);
        }));
    }

    /// A stream stop still running ([`Self::stop_stream`]).
    #[cfg(feature = "media")]
    fn stream_stopping(&mut self) -> bool {
        if self.stream_stopping.as_ref().is_some_and(|h| h.is_finished()) {
            self.stream_stopping = None;
        }
        self.stream_stopping.is_some()
    }

    #[cfg(feature = "media")]
    fn open_mirror(&mut self, ctx: &egui::Context) {
        let hooks = Hooks {
            streamer: Arc::new(install::ensure_streamer),
            start_capture: Arc::new(|adb: &Adb, log: &dyn Fn(String)| install::start_capture(adb, log)),
            display_probe: Some(self.display_probe.clone()),
        };
        self.mirror = Some(MirrorWindow::open(self.adb.clone(), ctx, hooks));
    }

    /// The latency to the goggles' screen, measured on its own while a
    /// PC→goggles stream runs and the LiveView shows that screen: at once, then
    /// every [`REMEASURE`]. The square shows in the picture's top-left corner:
    /// the screen's for the full screen, the overlay corner's for the overlay.
    #[cfg(feature = "media")]
    fn auto_measure(&mut self) {
        let at = if self.sim.is_some() {
            (0, 0)
        } else if self.overlay.is_some() {
            overlay_stream::SCREEN_AT
        } else {
            return;
        };
        let sees = self.mirror.as_ref().is_some_and(|m| m.sees_screen());
        if !sees || self.display_probe.state().0 || self.measured_at.is_some_and(|t| t.elapsed() < REMEASURE) {
            return;
        }
        self.display_probe.start(4, at);
        self.measured_at = Some(Instant::now());
    }

    /// A stream's figures: pictures a second, rate, then the latency — to the
    /// goggles' screen once measured, else (none measured yet) `echo` (ms), up
    /// to where the goggles take the picture in (`to`).
    #[cfg(feature = "media")]
    fn figures(&self, st: &sim::SimStats, to: &str) -> String {
        let latency = match (self.display_probe.state(), st.e2e_ms) {
            ((_, Some(ms)), _) => format!(" · {ms:.0} ms 到屏幕"),
            ((true, None), _) => " · 正在测量延迟…".into(),
            (_, Some(ms)) => format!(" · {ms:.0} ms 到{to}"),
            _ => String::new(),
        };
        format!("投屏 · {:.0} 帧/秒 · {:.1} Mbit/s{latency}", st.fps, st.mbps)
    }

    /// No figure to the goggles' screen yet, and no LiveView to measure one.
    #[cfg(feature = "media")]
    fn no_screen_latency(&self) -> bool {
        self.display_probe.state() == (false, None) && !self.mirror.as_ref().is_some_and(|m| m.sees_screen())
    }

    /// Start/stop the overlay's PC-mirroring stream to match the Overlay mode
    /// and the picked window. Called every frame (so it also stops on a
    /// disconnect, when the settings card does not draw). The overlay and the
    /// full-screen PC Mirroring never stream together.
    #[cfg(feature = "media")]
    fn manage_overlay_stream(&mut self, snap: &ui::Snapshot, ctx: &egui::Context) {
        // collect a start that finished
        if let Some(rx) = &self.overlay_rx {
            if let Ok(res) = rx.try_recv() {
                self.overlay_rx = None;
                match res {
                    Ok(s) => self.overlay = Some(s),
                    Err(e) => {
                        self.overlay = None;
                        self.overlay_hwnd = None;
                        self.overlay_note = Some(e);
                    }
                }
            }
        }
        // a running stream that broke
        if let Some(e) = self.overlay.as_ref().and_then(|s| s.stats().error) {
            if let Some(s) = self.overlay.take() {
                self.stop_stream(s);
            }
            self.overlay_hwnd = None;
            self.overlay_note = Some(e);
        }

        let connected = snap.adb_ready() && snap.persistent();
        let sim_busy = self.sim.is_some() || self.sim_rx.is_some();
        let want = self.mod_settings.get(mods::Which::Overlay) == "pc" && connected && !sim_busy;
        let pick = self.overlay_pick.pick;

        // stop when we should no longer stream, or the picked window changed
        if self.overlay.is_some() && (!want || pick != self.overlay_hwnd) {
            if let Some(s) = self.overlay.take() {
                self.stop_stream(s);
            }
            self.overlay_hwnd = None;
        }
        // (re)start when wanted, a window is picked, nothing runs/starts yet,
        // and the last stream's stop is done
        let stopping = self.stream_stopping();
        if let Some(hwnd) = pick.filter(|_| want && self.overlay.is_none() && self.overlay_rx.is_none() && !stopping) {
            let (adb, probe) = (self.adb.clone(), self.display_probe.clone());
            // the figure shown is the new stream's own
            probe.clear();
            self.measured_at = None;
            let (tx, rx) = std::sync::mpsc::channel();
            let c = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(overlay_stream::Streamer::start(adb, hwnd, probe));
                c.request_repaint();
            });
            self.overlay_rx = Some(rx);
            self.overlay_hwnd = pick;
            self.overlay_note = None;
        }
        if self.overlay.is_some() || self.overlay_rx.is_some() || stopping {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    /// The rename / delete dialog for a card picture.
    fn sd_dialog_window(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.sd_dialog.take() else { return };
        let (mut cancelled, mut confirmed) = (false, false);
        match &mut dlg {
            SdDialog::Rename { path, name } => {
                let file = path.rsplit('/').next().unwrap_or("").to_string();
                egui::Window::new("重命名壁纸")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                    .show(ctx, |ui| {
                        ui.label(format!("卡上的图片：{file}"));
                        ui.add_space(6.0);
                        let r = ui.add(egui::TextEdit::singleline(name).desired_width(280.0));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if ui.button("确定").clicked() || enter {
                                confirmed = true;
                            }
                            if ui.button("取消").clicked() {
                                cancelled = true;
                            }
                        });
                    });
            }
            SdDialog::Delete { path } => {
                let file = path.rsplit('/').next().unwrap_or("").to_string();
                egui::Window::new("删除壁纸")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                    .show(ctx, |ui| {
                        ui.label(format!("从 SD 卡删除「{file}」？"));
                        ui::note(ui, "原图和裁好的副本都会删掉，不能撤销。");
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui::danger_button(ui, "删除", true) {
                                confirmed = true;
                            }
                            if ui.button("取消").clicked() {
                                cancelled = true;
                            }
                        });
                    });
            }
        }
        if cancelled || !confirmed {
            if !cancelled {
                self.sd_dialog = Some(dlg);
            }
            return;
        }
        let (path, new_name) = match dlg {
            SdDialog::Rename { path, name } => (path, Some(name)),
            SdDialog::Delete { path } => (path, None),
        };
        if self.job.is_some() {
            // an install is running: ask again next click
            return;
        }
        let adb = self.adb.clone();
        self.import_note = None;
        self.importing = true;
        self.job = Some(Job::spawn(ctx.clone(), move |log| match &new_name {
            Some(n) => install::rename_sd_wallpaper(&adb, &path, n, log),
            None => install::delete_sd_wallpaper(&adb, &path, log),
        }));
        self.settings_loaded = false;
    }

    /// The installed mods' settings, read from the device (once, in the
    /// background), in the order and groups of the goggles' own Mods page. A
    /// change is written back and applied live.
    fn settings_section(&mut self, ui: &mut egui::Ui, snap: &ui::Snapshot) {
        if !snap.adb_ready() || !snap.persistent() {
            // read again after the next reconnection or install
            self.settings_loaded = false;
            ui::note(ui, if snap.adb_ready() {
                "请先安装 mod——它们的设置会显示在这里。"
            } else {
                "请以 ADB 模式连接眼镜以配置 mod。"
            });
            return;
        }
        if let Some(rx) = &self.settings_rx {
            if let Ok((s, dji, custom, sd, sd_sel)) = rx.try_recv() {
                self.mod_settings = s;
                let tex = |name: &str, img: Option<egui::ColorImage>| {
                    img.map(|i| ui.ctx().load_texture(name, i, egui::TextureOptions::LINEAR))
                };
                self.wallpapers = ui::WallpaperThumbs {
                    dji: tex("wallpaper_dji", dji),
                    custom: tex("wallpaper_custom", custom),
                    sd: sd
                        .into_iter()
                        .map(|(name, img)| ui::SdWallpaper {
                            tex: tex(&format!("sd_wallpaper_{name}"), img),
                            name,
                        })
                        .collect(),
                    sd_selected: sd_sel,
                    sd_pending: false,
                };
                self.settings_loaded = true;
                self.settings_rx = None;
            }
        }
        if !self.settings_loaded && self.settings_rx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let adb = self.adb.clone();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let s = mods::Settings::read(&adb).unwrap_or_default();
                let (dji, custom) = install::read_wallpapers(&adb);
                let preview = |j: Option<Vec<u8>>| j.as_deref().and_then(wallpaper::preview);
                // the card's pictures: a preview each, from the cropped copies
                let sd = install::read_sd_wallpapers(&adb)
                    .into_iter()
                    .map(|(name, jpeg)| (name, preview(jpeg)))
                    .collect();
                let sd_sel = install::read_sd_selection(&adb);
                let _ = tx.send((s, preview(dji), preview(custom), sd, sd_sel));
                ctx.request_repaint();
            });
            self.settings_rx = Some(rx);
        }
        if !self.settings_loaded {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("正在读取设置…");
            });
            ui.ctx().request_repaint_after(Duration::from_millis(200));
            return;
        }

        // the live status under the Overlay row (shown only when its PC
        // mirroring mode is on). Without the media backend there is no PC
        // mirroring, so no status.
        #[cfg(feature = "media")]
        {
            self.overlay_pick.status = if self.sim.is_some() || self.sim_rx.is_some() {
                Some("请先停止全屏电脑投屏——两者不能同时运行。".into())
            } else if self.overlay_rx.is_some() {
                Some("正在启动投屏…".into())
            } else if let Some(s) = &self.overlay {
                Some(self.figures(&s.stats(), "界面"))
            } else if self.overlay_pick.pick.is_none() && self.mod_settings.get(mods::Which::Overlay) == "pc" {
                Some("选择一个要投到角落的电脑窗口。".into())
            } else {
                None
            };
        }

        // what the figures are, and how to get the latency to the screen (the
        // overlay echoes each picture as the interface takes it in: what shows
        // it comes after)
        #[cfg(feature = "media")]
        {
            let on = self.overlay.is_some();
            self.overlay_pick.tip = on.then(|| FIGURES_TIP.to_string());
            self.overlay_pick.note = (on && self.no_screen_latency())
                .then(|| "打开 LiveView 与 Studio 就能看到到眼镜屏幕的延迟：它会自行测量。".into());
        }

        let action = ui::mod_settings_ui(ui, &mut self.mod_settings, &self.wallpapers, &mut self.overlay_pick);
        // the overlay's window list is read again each time its drop-down opens
        #[cfg(feature = "media")]
        if self.overlay_pick.just_opened {
            self.overlay_pick.windows = sim::list_windows().into_iter().map(|w| (w.hwnd, w.title)).collect();
            ui.ctx().request_repaint();
        }
        // a picked window that has since closed (only judge against a real list)
        if !self.overlay_pick.windows.is_empty()
            && self.overlay_pick.pick.is_some_and(|h| !self.overlay_pick.windows.iter().any(|(hw, _)| *hw == h))
        {
            self.overlay_pick.pick = None;
        }
        #[cfg(feature = "media")]
        if let Some(e) = &self.overlay_note {
            ui.add_space(4.0);
            ui.colored_label(RED, format!("叠加画面：{e}"));
        }
        match action {
            Some(ui::ModAction::Set(which, value)) => {
                let (adb, slot, ctx) = (self.adb.clone(), self.apply_error.clone(), ui.ctx().clone());
                self.import_note = None;
                std::thread::spawn(move || {
                    if let Err(e) = mods::apply(&adb, which, &value) {
                        *slot.lock().unwrap() = Some(e);
                        ctx.request_repaint();
                    }
                });
            }
            Some(ui::ModAction::ImportWallpaper) if self.job.is_none() => {
                let picked = rfd::FileDialog::new()
                    .set_title("用于眼镜的自定义壁纸")
                    .add_filter("图片", &["jpg", "jpeg", "png", "bmp", "webp"])
                    .pick_file();
                if let Some(path) = picked {
                    let adb = self.adb.clone();
                    self.import_note = None;
                    self.importing = true;
                    self.job = Some(Job::spawn(ui.ctx().clone(), move |log| {
                        log("正在处理壁纸（1920×1080）…".into());
                        let jpeg = wallpaper::convert(&path)?;
                        install::set_wallpaper(&adb, &jpeg, log)
                    }));
                }
            }
            Some(ui::ModAction::SetSdWallpaper(path)) if self.job.is_none() => {
                let adb = self.adb.clone();
                self.import_note = None;
                self.importing = true;
                self.job = Some(Job::spawn(ui.ctx().clone(), move |log| {
                    log("正在切换壁纸…".into());
                    install::set_sd_wallpaper(&adb, &path, log)
                }));
                // the mods reload the background; read the selection back
                self.settings_loaded = false;
            }
            Some(ui::ModAction::RenameSdWallpaper(path)) => {
                let name = path.rsplit('/').next().unwrap_or("").to_string();
                self.sd_dialog = Some(SdDialog::Rename { path, name });
            }
            Some(ui::ModAction::DeleteSdWallpaper(path)) => {
                self.sd_dialog = Some(SdDialog::Delete { path });
            }
            Some(ui::ModAction::ImportSdWallpaper) if self.job.is_none() => {
                let picked = rfd::FileDialog::new()
                    .set_title("存到眼镜 SD 卡的壁纸（1920×1080）")
                    .add_filter("图片", &["jpg", "jpeg", "png", "bmp", "webp"])
                    .pick_files();
                if let Some(paths) = picked {
                    let adb = self.adb.clone();
                    self.import_note = None;
                    self.importing = true;
                    self.job = Some(Job::spawn(ui.ctx().clone(), move |log| {
                        let mut done = Vec::new();
                        for path in &paths {
                            let stem = path
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "wallpaper".to_string());
                            log(format!("正在处理 {stem}（1920×1080）…"));
                            let name = format!("{stem}.jpg");
                            let jpeg = wallpaper::convert(path)?;
                            done.push(install::push_sd_wallpaper(&adb, &jpeg, &name)?);
                        }
                        log(format!("已存到 SD 卡 {} 张：在眼镜的「壁纸」里选", done.len()));
                        Ok(())
                    }));
                }
            }
            _ => {}
        }
        // an import in progress or done: its status under the settings
        if let Some(s) = self.job.as_ref().filter(|_| self.importing).and_then(Job::running_status) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(s);
            });
        } else if let Some(e) = self.apply_error.lock().unwrap().take() {
            self.import_note = Some((false, format!("设置未生效：{e}")));
            ui.ctx().request_repaint();
        } else if let Some((ok, msg)) = &self.import_note {
            ui.colored_label(if *ok { GREEN } else { RED }, msg);
        }
    }

    /// The button that opens (or closes) the LiveView & Studio window.
    #[cfg(feature = "media")]
    fn live_section(&mut self, ui: &mut egui::Ui, connected: bool, studio_on: bool, ctx: &egui::Context) {
        ui::note(
            ui,
            "眼镜的画面和它的遥控按键，可以在电脑上飞行；还有给 OBS 的 Studio 输出：无人机原始视频（不重新编码），叠上你挑选的 OSD 元素。",
        );
        ui.add_space(4.0);
        ui::note(
            ui,
            "无人机未解锁或未飞行时，图传码率是被压制的：只有解锁后才会跑满（超过 60 Mbit/s）。",
        );
        ui.add_space(8.0);
        let window_open = self.mirror.is_some();
        if window_open {
            if ui::secondary_button(ui, "关闭 LiveView 与 Studio", true) {
                self.mirror = None;
            }
        } else if ui::primary_button(ui, "打开 LiveView 与 Studio", connected) {
            self.open_mirror(ctx);
        }
        if !connected && !window_open {
            ui.add_space(4.0);
            ui::note(ui, "请以 ADB 模式连接眼镜后再打开。");
        }

        // the Studio capture on the goggles (the tapped media server). It turns
        // on with the window and off when it closes; this switches it by hand.
        ui.add_space(8.0);
        let mut on = studio_on || window_open;
        let resp = ui.add_enabled(connected && !window_open, egui::Checkbox::new(&mut on, "眼镜上正在运行 Studio 采集"));
        if resp.changed() {
            let adb = self.adb.clone();
            std::thread::spawn(move || {
                let _ = if on { capture::script_start(&adb) } else { capture::script_stop(&adb) };
                let _ = capture::set_studio_on(&adb, on);
            });
        }
        ui::note(
            ui,
            "为 LiveView 和给 OBS 的 Studio 输出提供画面。上面的窗口打开时它会自动开启，关闭窗口时自动停止，以释放眼镜资源——如果你想让 OBS 在没有窗口时也能用，就在这里手动打开。它每次启动或停止时，眼镜视频会中断几秒（需在地面）。",
        );
    }

    /// PC mirroring: pick a window, encode it on the graphics card and play it
    /// full screen in the goggles through their own hardware decoder.
    #[cfg(feature = "media")]
    fn sim_section(&mut self, ui: &mut egui::Ui, connected: bool, studio_on: bool, ctx: &egui::Context) {
        ui::note(
            ui,
            "把一个电脑窗口投到眼镜里，全屏最高 100 帧/秒（即眼镜的刷新率）——例如用来玩飞行模拟器。画面在你的显卡上编码，显卡没有编码器时用处理器。眼镜屏幕会跟随电脑屏幕：电脑为 90 Hz 及以上时用 100 Hz，否则 60 Hz。",
        );
        ui.add_space(4.0);
        ui::note(
            ui,
            "想要效果最好，请让模拟器以窗口模式运行、分辨率 1920×1080，并把帧率限制在眼镜的刷新率（100 或 60 fps，投屏开始后会显示出来）：这样每一帧都正好显示一次，不做缩放，也不会白画。",
        );
        ui.add_space(8.0);

        // collect a start that finished (Streamer::start runs on its own thread)
        if let Some(rx) = &self.sim_rx {
            if let Ok(res) = rx.try_recv() {
                self.sim_rx = None;
                match res {
                    Ok(s) => self.sim = Some(s),
                    Err(e) => self.sim_note = Some((false, e)),
                }
            }
        }

        if self.sim.is_some() {
            let st = self.sim.as_ref().unwrap().stats();
            if let Some(e) = st.error.clone() {
                if let Some(s) = self.sim.take() {
                    self.stop_stream(s);
                }
                self.sim_note = Some((false, e));
            } else {
                // the latency that matters is to the goggles' screen, measured
                // through the LiveView (their decoder's echo stops where it
                // takes a picture in)
                ui::figures(ui, self.figures(&st, "其解码器"), FIGURES_TIP);
                let mut setup = format!("{} · 眼镜 {} Hz", st.encoder, st.goggles_hz);
                if !st.skipped.is_empty() {
                    setup += &format!(" · 跳过：{}", st.skipped);
                }
                ui::note(ui, setup);
                // the LiveView's capture, if not running yet, restarts the
                // goggles' video server, which this stream goes through
                if self.no_screen_latency() {
                    ui::note(
                        ui,
                        if studio_on {
                            "打开 LiveView 与 Studio 就能看到到眼镜屏幕的延迟：它会自行测量。"
                        } else {
                            "要想看到到眼镜屏幕的延迟，请在开始投屏之前先打开 LiveView 与 Studio（这样它会自行测量）：它的采集会重启眼镜的视频，而这会打断投屏。"
                        },
                    );
                }
                ui.add_space(6.0);
                if ui::secondary_button(ui, "停止投屏", true) {
                    if let Some(s) = self.sim.take() {
                        self.stop_stream(s);
                    }
                    self.sim_note = None;
                }
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        } else if self.sim_rx.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("正在启动投屏…");
            });
            ctx.request_repaint_after(Duration::from_millis(200));
        } else {
            if self.sim_windows.is_empty() {
                self.sim_windows = sim::list_windows();
            }
            let windows = self.sim_windows.clone();
            let mut pick = self.sim_pick;
            let current = pick.and_then(|h| windows.iter().find(|w| w.hwnd == h)).map(|w| w.title.clone());
            let mut open = false;
            egui::ComboBox::from_id_salt("sim_window")
                .selected_text(current.unwrap_or_else(|| "选择窗口…".into()))
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    open = true;
                    for w in &windows {
                        let label: String = w.title.chars().take(70).collect();
                        ui.selectable_value(&mut pick, Some(w.hwnd), label);
                    }
                });
            // the list is read again each time it opens (shown from the next frame)
            if open && !self.sim_list_open {
                self.sim_windows = sim::list_windows();
                ctx.request_repaint();
            }
            self.sim_list_open = open;
            // a picked window that has since closed
            if pick.is_some_and(|h| !self.sim_windows.iter().any(|w| w.hwnd == h)) {
                pick = None;
            }
            self.sim_pick = pick;
            ui.add_space(6.0);
            // after the last stream's stop is done (it kills its tunnel's bridge)
            let stopping = self.stream_stopping();
            if stopping {
                ctx.request_repaint_after(Duration::from_millis(300));
            }
            let can = connected && self.sim_pick.is_some() && !stopping;
            if ui::primary_button(ui, "开始投屏", can) {
                if let Some(hwnd) = self.sim_pick {
                    // the overlay and the full screen never stream together (the
                    // overlay's tunnel is its own: no need to wait for its stop)
                    if let Some(s) = self.overlay.take() {
                        self.stop_stream(s);
                    }
                    self.overlay_hwnd = None;
                    let (adb, probe) = (self.adb.clone(), self.display_probe.clone());
                    // the figure shown is the new stream's own
                    probe.clear();
                    self.measured_at = None;
                    let (tx, rx) = std::sync::mpsc::channel();
                    let c = ctx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(sim::Streamer::start(adb, hwnd, probe));
                        c.request_repaint();
                    });
                    self.sim_rx = Some(rx);
                    self.sim_note = None;
                }
            }
            if !connected {
                ui.add_space(4.0);
                ui::note(ui, "请以 ADB 模式连接已安装 mod 的眼镜，以便投屏一个窗口。");
            }
        }

        if let Some((ok, msg)) = &self.sim_note {
            ui.add_space(4.0);
            ui.colored_label(if *ok { GREEN } else { RED }, msg);
        }
    }
}

impl eframe::App for MainApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let snap = self.poller.snapshot();
        let rctx = ctx.clone();
        self.poll_job();
        #[cfg(feature = "media")]
        {
            self.manage_overlay_stream(&snap, ctx);
            self.auto_measure();
        }
        // The version/update bar, pinned to the window's bottom (added before
        // the central panel, which then fills the space above it); an update
        // waits for a goggles job to end (it restarts the app).
        self.updater.show(ctx, self.job.is_some());

        // No panel margin, so the banner sits flush against the window edges;
        // the content below gets its own horizontal padding.
        let panel = egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::ZERO);
        egui::CentralPanel::default().frame(panel).show(ctx, |ui| {
            ui::header(ui, "");
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Frame::default().inner_margin(egui::Margin::symmetric(12, 0)).show(ui, |ui| {
                    ui::status_ui(ui, &snap);
                    ui.add_space(12.0);

                    // the two primary actions, right under the status.
                    self.manage_section(ui, &snap, &rctx);
                    ui.add_space(12.0);

                    // the on-screen video features (Windows media backend);
                    // absent on a build without it (e.g. macOS for now)
                    #[cfg(feature = "media")]
                    {
                        let connected = snap.state.as_deref() == Some("device");
                        let studio_on = snap.studio();
                        ui::card(ui, "LiveView 与 Studio", |ui| self.live_section(ui, connected, studio_on, &rctx));
                        ui.add_space(10.0);
                        ui::card(ui, "电脑投屏", |ui| self.sim_section(ui, connected, studio_on, &rctx));
                        ui.add_space(10.0);
                    }

                    ui::card(ui, "Mod 设置", |ui| self.settings_section(ui, &snap));
                    ui.add_space(6.0);
                });
            });
        });

        // the LiveView & Studio window, in a viewport of its own
        #[cfg(feature = "media")]
        if let Some(m) = &mut self.mirror {
            if !m.show(ctx) {
                self.mirror = None;
            }
        }

        self.sd_dialog_window(ctx);
        // Closing the app with that window open stops the capture it started
        // first, as closing the window does (the goggles would keep it running
        // otherwise), then closes — at the latest after 15 s, should the
        // goggles not answer.
        #[cfg(feature = "media")]
        {
            let closing = ctx.input(|i| i.viewport().close_requested());
            if closing && self.close_at.is_none() && (self.mirror.is_some() || mirror::stopping()) {
                self.mirror = None;
                self.close_at = Some(Instant::now() + Duration::from_secs(15));
            }
            if let Some(at) = self.close_at {
                if mirror::stopping() && Instant::now() < at {
                    if closing {
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    }
                    egui::Window::new("closing")
                        .title_bar(false)
                        .resizable(false)
                        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                        .show(ctx, |ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("正在停止眼镜上的采集…");
                            });
                        });
                    ctx.request_repaint_after(Duration::from_millis(200));
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        // confirm before changing the goggles (both actions reboot them)
        if let Some(what) = self.confirm {
            let (title, body, action) = match what {
                Confirm::Install => (
                    "安装 mod？",
                    "这会在眼镜上安装 OpenG3 的界面 mod 并启用开机持久化，然后重启眼镜让 mod 生效。重启后眼镜回到普通模式，应用会自动把它切到 ADB。你随时可以卸载。",
                    "安装并重启",
                ),
                Confirm::Reinstall => (
                    "重新安装 mod？",
                    "这会把每一个 OpenG3 mod 文件干净地重新推送到眼镜上（在出现问题或应用更新之后很有用），然后重启。你的设置和壁纸会保留。",
                    "重新安装并重启",
                ),
                Confirm::Uninstall => (
                    "卸载 mod？",
                    "这会删除眼镜上所有 OpenG3 文件，恢复原厂 GPS 库，然后重启到干净、未被修改的设备状态。眼镜重启后会回到普通模式。",
                    "卸载、清理并重启",
                ),
            };
            let (mut go, mut cancel) = (false, false);
            let resp = egui::Modal::new(egui::Id::new("confirm_action")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading(title);
                ui.add_space(8.0);
                ui::note(ui, body);
                ui.add_space(14.0);
                ui.columns(2, |cols| {
                    cancel = ui::secondary_button(&mut cols[0], "取消", true);
                    go = match what {
                        Confirm::Install | Confirm::Reinstall => ui::primary_button(&mut cols[1], action, true),
                        Confirm::Uninstall => ui::danger_button(&mut cols[1], action, true),
                    };
                });
            });
            if go {
                self.confirm = None;
                let adb = self.adb.clone();
                self.note = None;
                self.job = Some(match what {
                    Confirm::Install => Job::spawn_progress(rctx.clone(), "正在安装", move |log, progress| {
                        install::install_and_reboot(&adb, log, true, progress)
                    }),
                    Confirm::Reinstall => Job::spawn_progress(rctx.clone(), "正在安装", move |log, progress| {
                        install::install_and_reboot(&adb, log, false, progress)
                    }),
                    Confirm::Uninstall => Job::spawn(rctx.clone(), move |log| install::wipe_and_reboot(&adb, log)),
                });
            } else if cancel || resp.should_close() {
                self.confirm = None;
            }
        }

        if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}
