// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! The LiveView & Studio window: the goggles' screen with their remote, and
//! the Studio output for OBS, each behind a switch with its settings menu.
//!
//! Layout: the two switches on top (LiveView on the left, Studio on the right
//! with its figures), each with a gear that opens its menu; the remote and the
//! figures at the bottom; the goggles' screen in between. While the Studio
//! runs, a second window can be opened for OBS ("Window Capture"): the drone's
//! video decoded here, with the picked OSD items over it.
//!
//! [`MirrorWindow`] owns the stream ([`TapStream`]) and the remote; the app
//! opens it, calls [`MirrorWindow::show`] every frame, and drops it once that
//! returns false.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32, FontId, RichText};

use crate::adb::Adb;
use crate::keys::Keys;
use crate::stream::{Stats, Streamer, TapStream, LIVE};
use crate::ui::{self, Key, ACCENT, AMBER, CARD, GREEN, GREY, RED, STROKE, TEXT};
use crate::{capture, obs, studio};

/// Starts the capture on the goggles (the tap in the media server): the app's
/// installer, which holds the goggles-side files.
pub type CaptureHook = Arc<dyn Fn(&Adb, &dyn Fn(String)) -> Result<(), String> + Send + Sync>;

/// What the window needs from the app.
#[derive(Clone)]
pub struct Hooks {
    pub streamer: Streamer,
    pub start_capture: CaptureHook,
    /// PC Mirroring's latency measurement to the goggles' screen, which the
    /// LiveView watches for while it runs
    pub display_probe: Option<Arc<crate::latency::DisplayProbe>>,
}

/// The LiveView & Studio window and everything it runs.
pub struct MirrorWindow {
    source: TapStream,
    adb: Arc<Adb>,
    hooks: Hooks,
    /// the remote, from the first time the LiveView is switched on
    keys: Option<Keys>,
    texture: Option<egui::TextureHandle>,
    /// what the Studio gets (OSD items, figures, their colour)
    studio: studio::Settings,
    /// the LiveView's ceiling, Mbit/s
    live_mbps: u32,
    obs: Option<obs::ObsWindow>,
    /// a capture start in progress, and how the last one went
    capture: Option<mpsc::Receiver<Result<(), String>>>,
    capture_note: Option<(bool, String)>,
}

impl MirrorWindow {
    /// The LiveView on from the start, with the remote (the user may turn it
    /// off); the Studio off until switched on. The capture is started too (a
    /// no-op when it runs; else the goggles' video server restarts with it, a
    /// few seconds).
    pub fn open(adb: Arc<Adb>, ctx: &egui::Context, hooks: Hooks) -> Self {
        let mut w = Self {
            source: TapStream::start(adb.clone(), ctx.clone(), true, hooks.streamer.clone()),
            keys: Some(Keys::start(adb.clone(), hooks.streamer.clone())),
            adb,
            hooks,
            texture: None,
            studio: studio::Settings::load(),
            live_mbps: capture::live_mbps(),
            obs: None,
            capture: None,
            capture_note: None,
        };
        w.source.set_display_probe(w.hooks.display_probe.clone());
        w.start_capture(ctx);
        w
    }

    /// The LiveView shows the goggles' screen, on the PC's clock (a latency
    /// measurement to that screen can run).
    pub fn sees_screen(&self) -> bool {
        self.source.sees_screen()
    }

    fn start_capture(&mut self, ctx: &egui::Context) {
        if self.capture.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let (adb, hook, ctx) = (self.adb.clone(), self.hooks.start_capture.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = hook(&adb, &|_| {});
            // the goggles' Mods menu (and the app) show the Studio capture as on
            if r.is_ok() {
                let _ = capture::set_studio_on(&adb, true);
            }
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.capture = Some(rx);
        self.capture_note = None;
    }

    /// The LiveView on (with the remote) or off.
    pub fn set_live(&mut self, on: bool) {
        self.source.set_live(on);
        if on {
            self.keys.get_or_insert_with(|| Keys::start(self.adb.clone(), self.hooks.streamer.clone()));
        } else {
            self.texture = None;
        }
    }

    /// Draw the window (and the OBS window while it is open) and run what the
    /// user did there. False once the user closed it: drop it then.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        if let Some(rx) = &self.capture {
            if let Ok(r) = rx.try_recv() {
                self.capture = None;
                self.capture_note = r.err().map(|e| (false, format!("Capture: {e}")));
            }
        }
        let mut builder = egui::ViewportBuilder::default()
            .with_title("OpenG3 · LiveView & Studio")
            .with_inner_size([1000.0, 640.0])
            .with_min_inner_size([560.0, 340.0]);
        if let Some(icon) = ui::app_icon() {
            builder = builder.with_icon(icon);
        }
        let (did, close) = ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("openg3_mirror"), builder, |ctx, _| {
            // (the last pictures decoded after the LiveView went off are not shown)
            if let Some(img) = self.source.take_frame().filter(|_| self.source.is_live()) {
                match &mut self.texture {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => self.texture = Some(ctx.load_texture("mirror", img, egui::TextureOptions::LINEAR)),
                }
            }
            let (stats, studio, studio_error) = (self.source.stats(), self.source.studio(), self.source.studio_error());
            let view = View {
                live: self.source.is_live(),
                stats: &stats,
                picture: self.texture.as_ref(),
                studio: studio.as_ref(),
                studio_error: studio_error.as_deref(),
                obs: self.obs.is_some(),
                live_mbps: self.live_mbps,
                capturing: self.capture.is_some(),
                capture_note: self.capture_note.as_ref(),
            };
            let did = draw(ctx, &view, &mut self.studio);
            if self.capture.is_some() || studio.is_some() {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            (did, ctx.input(|i| i.viewport().close_requested()))
        });
        if let Some(on) = did.live {
            self.set_live(on);
        }
        if let Some(on) = did.studio {
            self.source.set_studio(on.then(|| self.studio.look()));
        }
        for k in &did.keys {
            if let Some(keys) = &self.keys {
                keys.send(*k);
            }
        }
        if let Some(v) = did.live_mbps {
            self.live_mbps = v;
            self.source.set_live_mbps(v);
        }
        if did.studio_look {
            self.studio.save();
            if self.source.studio().is_some() {
                self.source.set_studio(Some(self.studio.look()));
            }
        }
        if did.obs {
            self.obs = if self.obs.is_some() { None } else { Some(obs::ObsWindow::default()) };
        }
        if did.resync {
            self.source.studio_resync();
        }
        if did.start_capture {
            self.start_capture(ctx);
        }
        obs::show(ctx, &mut self.obs, &self.source);
        !close
    }

}

/// Capture stops still running on their threads after a window closed (see
/// its `Drop`): the app waits for them before it closes, or the goggles would
/// keep the capture running.
static STOPPING: AtomicUsize = AtomicUsize::new(0);

/// Whether a closed window is still stopping the capture on the goggles.
pub fn stopping() -> bool {
    STOPPING.load(Ordering::Relaxed) > 0
}

impl Drop for MirrorWindow {
    fn drop(&mut self) {
        // Closing the window stops the Studio capture so the goggles are not left
        // working for nothing: the tapped media server stops (DJI's own comes
        // back), the Mods menu shows "Studio output" off again, and the Studio's
        // OSD zones are cleared. Done on a detached thread (script_stop restarts
        // the media server, several seconds) so the UI does not freeze.
        let adb = self.adb.clone();
        let had_studio = self.source.studio().is_some();
        STOPPING.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            if had_studio {
                let _ = capture::studio_files(&adb, None);
            }
            let _ = capture::script_stop(&adb);
            let _ = capture::set_studio_on(&adb, false);
            STOPPING.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

// ------------------------------------------------------------------ drawing

/// What the window shows.
struct View<'a> {
    /// the LiveView is on
    live: bool,
    /// the LiveView's figures, and the drone's
    stats: &'a Stats,
    /// the goggles' screen (None: no picture yet)
    picture: Option<&'a egui::TextureHandle>,
    /// the Studio's figures while it runs, or why it could not start
    studio: Option<&'a studio::Stats>,
    studio_error: Option<&'a str>,
    /// the OBS window is open
    obs: bool,
    /// the LiveView's ceiling, Mbit/s
    live_mbps: u32,
    /// a capture start is in progress, and how the last one went
    capturing: bool,
    capture_note: Option<&'a (bool, String)>,
}

/// What the user did in the window.
#[derive(Default)]
struct Did {
    /// the LiveView, the Studio switched on or off
    live: Option<bool>,
    studio: Option<bool>,
    /// keys of the remote, from its buttons or the keyboard
    keys: Vec<Key>,
    /// start the capture on the goggles: asked, or needed by a switch
    start_capture: bool,
    /// a new LiveView ceiling
    live_mbps: Option<u32>,
    /// the Studio's items or colour changed (in the settings given)
    studio_look: bool,
    /// open or close the OBS window
    obs: bool,
    /// "Start picture"
    resync: bool,
}

/// The window, drawn in `ctx` (its viewport): the switches and their menus on
/// top, the remote and the figures below, the goggles' screen in between.
fn draw(ctx: &egui::Context, v: &View, settings: &mut studio::Settings) -> Did {
    let mut did = Did::default();
    // the keyboard drives the remote only while no menu is open (Escape then
    // closes the menu instead of going back on the goggles)
    if v.live && !egui::Popup::is_any_open(ctx) {
        keyboard(ctx, &mut did);
    }
    top_bar(ctx, v, settings, &mut did);
    bottom_bar(ctx, v, &mut did);
    screen(ctx, v);
    did
}

/// Arrows = joystick, Enter / Space = OK, Backspace / Escape = Back.
fn keyboard(ctx: &egui::Context, did: &mut Did) {
    use egui::Key as K;
    ctx.input(|i| {
        for (pressed, k) in [
            (i.key_pressed(K::ArrowUp), Key::Up),
            (i.key_pressed(K::ArrowDown), Key::Down),
            (i.key_pressed(K::ArrowLeft), Key::Left),
            (i.key_pressed(K::ArrowRight), Key::Right),
            (i.key_pressed(K::Enter) || i.key_pressed(K::Space), Key::Ok),
            (i.key_pressed(K::Backspace) || i.key_pressed(K::Escape), Key::Back),
        ] {
            if pressed {
                did.keys.push(k);
            }
        }
    });
}

/// The bars' frame, the same on top and below: the app's card surface.
fn bar_frame() -> egui::Frame {
    egui::Frame::new().fill(CARD).stroke(egui::Stroke::new(1.0, STROKE)).inner_margin(egui::Margin::symmetric(12, 8))
}

// ------------------------------------------------------------------ top bar

const LIVE_TIP: &str = "The goggles' screen here, with the whole OSD and the remote: to fly from the PC. \
    Off, nothing is made or sent for it: the cable and the PC are left to the Studio. \
    No effect on the goggles' own video.";
const STUDIO_TIP: &str = "The drone's video, not re-encoded, and the items picked in its settings, for OBS. \
    At start the goggles' video freezes half a second to begin on a clean picture: switch it on with the \
    drone on the ground.";
const STUDIO_LATENCY_TIP: &str = "Latency: from the goggles receiving the drone's video to its arrival on the \
    PC. The drone-to-goggles part cannot be measured (DJI quotes 24 to 40 ms).";

/// The two switches, each with its menu: the LiveView on the left, the Studio
/// on the right with its figures.
fn top_bar(ctx: &egui::Context, v: &View, settings: &mut studio::Settings, did: &mut Did) {
    egui::TopBottomPanel::top("mirror_menus").frame(bar_frame()).show(ctx, |ui| {
        // one row, everything centred on its height
        let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y + 4.0);
        ui.allocate_ui_with_layout(row, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            if ui::switch(ui, v.live, "LiveView").on_hover_text(LIVE_TIP).clicked() {
                did.live = Some(!v.live);
                // the LiveView needs the capture on the goggles
                did.start_capture |= !v.live && v.stats.capture_off;
            }
            let g = gear(ui, "LiveView settings");
            menu(&g, egui::RectAlign::BOTTOM_START, |ui| live_menu(ui, v, did));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let g = gear(ui, "Studio settings");
                menu(&g, egui::RectAlign::BOTTOM_END, |ui| studio_menu(ui, v, settings, did));
                let on = v.studio.is_some();
                if ui::switch(ui, on, "Studio").on_hover_text(STUDIO_TIP).clicked() {
                    did.studio = Some(!on);
                    did.start_capture |= !on && v.stats.capture_off;
                }
                ui.add_space(12.0);
                studio_figures(ui, v);
            });
        });
    });
}

/// The Studio's latency, when measured: from the goggles' reception of the
/// drone's video to the PC (the stream measures it while the Studio runs).
fn studio_latency(v: &View) -> String {
    latency_text(v.stats.drone.and_then(|d| d.latency_ms))
}

/// By the Studio's switch: a dot for its picture, then what OBS gets (codec,
/// pictures per second, bitrate, latency) and its players; or why it could not
/// start.
fn studio_figures(ui: &mut egui::Ui, v: &View) {
    if let Some(st) = v.studio {
        let (c, state, about) = ui::studio_state(st);
        let codec = st.codec.map(|c| format!("{} · ", c.name())).unwrap_or_default();
        let figs = format!("{codec}{}{} · {}", rate(st.fps, st.mbps), studio_latency(v), ui::count(st.players, "player"));
        let text = RichText::new(figs).monospace().size(12.0).color(TEXT);
        ui.add(egui::Label::new(text).truncate()).on_hover_text(format!("{state}: {about}\n\n{STUDIO_LATENCY_TIP}"));
        ui::status_dot(ui, c);
    } else if let Some(e) = v.studio_error {
        ui.add(egui::Label::new(RichText::new(e).color(RED)).truncate()).on_hover_text(e);
    }
}

// ------------------------------------------------------------------ widgets

/// A small gear button; `tip` says which settings it opens.
fn gear(ui: &mut egui::Ui, tip: &str) -> egui::Response {
    let s = ui.spacing().interact_size.y + 2.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(s, s), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), tip));
    if ui.is_rect_visible(rect) {
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
        let w = if open { ui.visuals().widgets.open } else { *ui.style().interact(&resp) };
        if open || resp.hovered() {
            ui.painter().rect(rect, w.corner_radius, w.weak_bg_fill, w.bg_stroke, egui::StrokeKind::Inside);
        }
        // a ring and eight teeth, in the accent while its menu is open
        let color = if open { ACCENT } else { w.fg_stroke.color };
        let (c, r) = (rect.center(), s * 0.32);
        let (ring, width) = (r * 0.6, r * 0.32);
        ui.painter().circle_stroke(c, ring, egui::Stroke::new(width, color));
        for k in 0..8 {
            let a = k as f32 * std::f32::consts::TAU / 8.0;
            let (dir, side) = (egui::vec2(a.cos(), a.sin()), egui::vec2(-a.sin(), a.cos()));
            let (base, tip, half) = (c + dir * ring, c + dir * r, r * 0.23);
            let tooth = vec![base - side * half, tip - side * half * 0.75, tip + side * half * 0.75, base + side * half];
            ui.painter().add(egui::Shape::convex_polygon(tooth, color, egui::Stroke::NONE));
        }
    }
    resp.on_hover_text(tip)
}

// ------------------------------------------------------------------ menus

/// Opens `content` under `button` when it is clicked: a menu of normal widgets
/// that stays open while it is used (a click elsewhere closes it).
fn menu(button: &egui::Response, align: egui::RectAlign, content: impl FnOnce(&mut egui::Ui)) {
    use egui::containers::menu::MenuConfig;
    let config = MenuConfig::new()
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .style(|_: &mut egui::Style| {});
    egui::Popup::menu(button)
        .close_behavior(config.close_behavior)
        .style(config.style.clone())
        .frame(egui::Frame::popup(&button.ctx.style()).inner_margin(egui::Margin::same(16)))
        .layout(egui::Layout::top_down(egui::Align::Min))
        .align(align)
        .info(egui::UiStackInfo::new(egui::UiKind::Menu).with_tag_value(MenuConfig::MENU_CONFIG_TAG, config))
        .show(content);
}

/// A menu's title (with the accent bar under it) and what it is about.
fn heading(ui: &mut egui::Ui, title: &str, about: &str) {
    ui::subheading(ui, title);
    ui.add_space(6.0);
    ui.add(egui::Label::new(RichText::new(about).color(TEXT)).wrap());
}

/// An inset box around what belongs together.
fn inset(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(egui::Stroke::new(1.0, STROKE))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            add(ui);
        });
}

/// The LiveView's menu: its ceiling.
fn live_menu(ui: &mut egui::Ui, v: &View, did: &mut Did) {
    ui.set_width(330.0);
    heading(
        ui,
        "LiveView max bitrate",
        "Lower leaves more room for the Studio on the cable, at the cost of a less sharp picture in motion.",
    );
    ui.add_space(12.0);
    let labels: Vec<String> =
        capture::LIVE_MBPS.iter().map(|&m| if m == 0 { "Max".to_owned() } else { m.to_string() }).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let picked = capture::LIVE_MBPS.iter().position(|&m| m == v.live_mbps).unwrap_or(usize::MAX);
    ui.horizontal(|ui| {
        if let Some(i) = ui::segmented(ui, "live_mbps", &labels, picked) {
            did.live_mbps = Some(capture::LIVE_MBPS[i]);
        }
        ui.label("Mbit/s");
    });
    ui.add_space(6.0);
    ui::small_note(ui, "Max: about 22 Mbit/s, DJI's ceiling.");
    ui.add_space(4.0);
    ui::small_note(ui, "A change freezes the LiveView about a second, without touching the goggles' video or the Studio.");
}

/// The Studio's menu: its state, the items it sends and their colour, how to
/// connect OBS.
fn studio_menu(ui: &mut egui::Ui, v: &View, settings: &mut studio::Settings, did: &mut Did) {
    ui.set_width(460.0);
    // a popup starts at egui's default area size (400 high) and its scroll area
    // would shrink into it: give the menu the window's height instead,
    // scrolling (with a visible bar) only beyond it
    let room = (ui.ctx().content_rect().height() - 90.0).max(200.0);
    ui.set_max_height(room);
    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
    egui::ScrollArea::vertical().max_height(room).show(ui, |ui| {
        heading(
            ui,
            "Studio output",
            "The drone's video as the goggles receive it, not re-encoded (over 60 Mbit/s armed), and as a \
             layer only the items picked below. For OBS.",
        );
        ui.add_space(12.0);
        inset(ui, |ui| studio_card(ui, v, did));
        ui::section(ui, "ITEMS SENT");
        did.studio_look |= ui::studio_settings_ui(ui, settings);
        ui.add_space(14.0);
        ui::studio_obs_help(ui, true);
    });
}

/// The Studio's state: its picture, its figures and players, the OBS window
/// and the start picture.
fn studio_card(ui: &mut egui::Ui, v: &View, did: &mut Did) {
    let Some(st) = v.studio else {
        ui.horizontal(|ui| {
            ui::status_dot(ui, if v.studio_error.is_some() { RED } else { GREY });
            ui.add(egui::Label::new(RichText::new(v.studio_error.unwrap_or("Stopped")).strong()).wrap());
        });
        if v.studio_error.is_none() {
            ui.label("Switch on “Studio” at the top right, drone on the ground.");
        }
        return;
    };
    let (c, state, about) = ui::studio_state(st);
    ui.horizontal(|ui| {
        ui::status_dot(ui, c);
        ui.label(RichText::new(state).strong()).on_hover_text(about);
        if st.clean.is_some() && !st.status.is_empty() && st.status != "live" {
            ui.label(RichText::new(&st.status).color(GREY));
        }
    });
    let codec = st.codec.map(|c| format!("{} · ", c.name())).unwrap_or_default();
    let figs = format!("{codec}{}{}{}", size_text(st.size), rate(st.fps, st.mbps), studio_latency(v));
    ui.label(RichText::new(figs).monospace()).on_hover_text(STUDIO_LATENCY_TIP);
    ui.horizontal(|ui| {
        ui.label(ui::count(st.players, "player"));
        if st.waiting > 0 {
            ui.label(RichText::new(format!("· {} waiting for a start picture", st.waiting)).color(AMBER))
                .on_hover_text(ui::WAITING_TIP);
        }
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let b = |text| egui::Button::new(text).min_size(egui::vec2(0.0, 28.0));
        let obs = if v.obs { "Close the OBS window" } else { "Open the OBS window" };
        if ui.add(b(obs)).on_hover_text(ui::OBS_TIP).clicked() {
            did.obs = true;
        }
        if (st.clean == Some(false) || st.waiting > 0) && ui.add(b("Start picture")).on_hover_text(ui::RESYNC_TIP).clicked() {
            did.resync = true;
        }
    });
}

// ------------------------------------------------------------------ bottom bar

/// The remote's d-pad ([`ui::dpad`]: 24x20 keys, 2 apart) and OK over Back on
/// its right. With the LiveView on, the bottom bar is as tall as the d-pad;
/// off, as a button.
const DPAD_H: f32 = 3.0 * 20.0 + 2.0 * 2.0;
const OK_KEY: egui::Vec2 = egui::vec2(64.0, 28.0);
const OK_GAP: f32 = 8.0;
const BAR_H: f32 = 30.0;

const LIVE_HELP: &str = "LiveView: the goggles' screen as you see it here. Display latency: from the \
    goggles' encoder handing the picture out to its display here (USB, decoding, window). Encoding, \
    before that, cannot be measured and is not counted.";
const DRONE_HELP: &str = "Drone: the video the drone actually sends, counted as it arrives in the goggles \
    (what the Studio receives): its codec (per the encoding format set on the drone), resolution, \
    pictures per second, bitrate. Latency, while the Studio runs: from the goggles receiving it to its \
    arrival on the PC. The drone-to-goggles part cannot be measured (DJI quotes 24 to 40 ms).";
const REMOTE_TIP: &str = "The goggles' remote. Keyboard: arrows, Enter = OK, Backspace or Escape = Back.";

/// The remote (with the LiveView on), "Start the capture" when needed, and the
/// figures on the right.
fn bottom_bar(ctx: &egui::Context, v: &View, did: &mut Did) {
    egui::TopBottomPanel::bottom("mirror_bar").frame(bar_frame()).show(ctx, |ui| {
        ui.horizontal(|ui| {
            if v.live {
                // the d-pad, OK on its right and Back under OK
                if let Some(k) = ui::dpad(ui) {
                    did.keys.push(k);
                }
                ui.add_space(8.0);
                // OK over Back, centred on the d-pad's height
                ui.allocate_ui_with_layout(egui::vec2(OK_KEY.x, DPAD_H), egui::Layout::top_down(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.y = OK_GAP;
                    ui.add_space((DPAD_H - 2.0 * OK_KEY.y - OK_GAP) / 2.0);
                    if ui.add(egui::Button::new(RichText::new("OK").strong()).min_size(OK_KEY)).on_hover_text(REMOTE_TIP).clicked() {
                        did.keys.push(Key::Ok);
                    }
                    if ui.add(egui::Button::new("Back").min_size(OK_KEY)).on_hover_text(REMOTE_TIP).clicked() {
                        did.keys.push(Key::Back);
                    }
                });
                ui.add_space(12.0);
            }
            let h = if v.live { DPAD_H } else { BAR_H };
            if v.capturing {
                ui.allocate_ui_with_layout(egui::vec2(220.0, h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spinner();
                    ui.label(RichText::new("Starting the capture…").color(AMBER));
                });
            } else if v.stats.capture_off {
                ui.allocate_ui_with_layout(egui::vec2(250.0, h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let b = egui::Button::new(RichText::new("Start the capture (on the ground)").color(Color32::from_rgb(0x20, 0x14, 0x06)).strong())
                        .fill(ACCENT)
                        .min_size(egui::vec2(0.0, BAR_H));
                    if ui
                        .add(b)
                        .on_hover_text(
                            "Restarts the goggles' video server with OpenG3's capture. The goggles' video stops \
                             for a few seconds: drone on the ground only.",
                        )
                        .clicked()
                    {
                        did.start_capture = true;
                    }
                });
            }
            if let Some((ok, msg)) = v.capture_note {
                let c = if *ok { GREEN } else { RED };
                ui.allocate_ui_with_layout(egui::vec2(260.0, h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(msg).color(c)).truncate()).on_hover_text(msg);
                });
            }
            // the figures, right-aligned and centred on the bar's height
            let job = figures(v);
            let help = if v.live { format!("{LIVE_HELP}\n\n{DRONE_HELP}") } else { DRONE_HELP.to_owned() };
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), h), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !job.text.is_empty() {
                    ui.label(job).on_hover_text(help);
                }
            });
        });
    });
}

/// "1832×1032 · " (or nothing).
fn size_text(s: Option<(usize, usize)>) -> String {
    s.map(|(w, h)| format!("{w}×{h} · ")).unwrap_or_default()
}

/// " 60 img/s · 15.8 Mbit/s": figures padded to a fixed width (the text is
/// monospace), so a line keeps its width when a value gains a digit.
fn rate(fps: f32, mbps: f32) -> String {
    format!("{fps:>3.0} img/s · {mbps:>4.1} Mbit/s")
}

/// " ·  38 ms" (or nothing), padded like `rate`.
fn latency_text(ms: Option<f32>) -> String {
    ms.map(|l| format!(" · {l:>3.0} ms")).unwrap_or_default()
}

/// One line of the figures: its name dim, then the figures in fixed-width
/// digits, so the line holds still while they change.
fn figures_line(job: &mut egui::text::LayoutJob, name: &str, figs: &str, size: f32, color: Color32) {
    use egui::TextFormat;
    if !job.text.is_empty() {
        job.append("\n", 0.0, TextFormat::simple(FontId::proportional(size), color));
    }
    job.append(name, 0.0, TextFormat::simple(FontId::proportional(size), GREY));
    job.append(figs, 8.0, TextFormat::simple(FontId::monospace(size), color));
}

/// The figures as one block: once the LiveView shows a picture, its own on top
/// (its normal "live" left out, any other state of the share in amber), then
/// the drone's video while it is connected.
fn figures(v: &View) -> egui::text::LayoutJob {
    let s = v.stats;
    let mut job = egui::text::LayoutJob::default();
    if let Some(t) = v.picture.filter(|_| v.live) {
        let size = size_text(Some((t.size()[0], t.size()[1])));
        let figs = format!("{size}{}{}", rate(s.fps, s.mbps), latency_text(s.latency_ms));
        figures_line(&mut job, "LiveView", &figs, 13.0, Color32::WHITE);
        if !s.status.is_empty() && s.status != LIVE {
            job.append(&s.status, 10.0, egui::TextFormat::simple(FontId::proportional(13.0), AMBER));
        }
    }
    if let Some(d) = s.drone {
        let codec = d.codec.map(|c| format!("{} · ", c.name())).unwrap_or_default();
        let figs = format!("{codec}{}{}{}", size_text(d.size), rate(d.fps, d.mbps), latency_text(d.latency_ms));
        figures_line(&mut job, "Drone", &figs, 11.5, TEXT);
    }
    job
}

// ------------------------------------------------------------------ screen

/// The goggles' screen, fitted to the window; or what keeps it from showing.
fn screen(ctx: &egui::Context, v: &View) {
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show(ctx, |ui| {
        let rect = ui.max_rect();
        match (v.live, v.picture) {
            (true, Some(t)) => {
                let ts = t.size_vec2();
                let fit = egui::Rect::from_center_size(rect.center(), ts * (rect.width() / ts.x).min(rect.height() / ts.y));
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter().image(t.id(), fit, uv, Color32::WHITE);
            }
            (true, None) => {
                let status = if v.stats.status == LIVE { "" } else { v.stats.status.as_str() };
                empty(ui, rect, false, "Waiting for the picture", status, v.stats.hint.as_deref());
            }
            (false, _) => empty(
                ui,
                rect,
                true,
                "LiveView off",
                "Switch on “LiveView” at the top left to see the goggles' screen here and fly from the PC. \
                 Off, the whole cable is left to the Studio.",
                v.stats.hint.as_deref(),
            ),
        }
    });
}

/// A centred message on the black screen: a symbol (`off`: a screen struck
/// through, else a spinner), a title, a line, and a warning if any.
fn empty(ui: &egui::Ui, rect: egui::Rect, off: bool, title: &str, text: &str, warning: Option<&str>) {
    let p = ui.painter();
    let wrap = (rect.width() - 48.0).clamp(120.0, 440.0);
    let block = |t: &str, size: f32, color: Color32| {
        let mut job = egui::text::LayoutJob::simple(t.to_owned(), FontId::proportional(size), color, wrap);
        job.halign = egui::Align::Center;
        p.layout_job(job)
    };
    let mut parts = vec![block(title, 17.0, Color32::from_gray(215))];
    if !text.is_empty() {
        parts.push(block(text, 13.0, Color32::from_gray(150)));
    }
    if let Some(w) = warning {
        parts.push(block(w, 12.5, AMBER));
    }
    let (symbol, gap) = (36.0, 10.0);
    let height = symbol + parts.iter().map(|g| gap + g.size().y).sum::<f32>();
    let mut y = rect.center().y - height / 2.0;
    let c = egui::pos2(rect.center().x, y + symbol / 2.0);
    let ink = Color32::from_gray(110);
    if off {
        let stroke = egui::Stroke::new(2.0, ink);
        let screen = egui::Rect::from_center_size(c - egui::vec2(0.0, 3.0), egui::vec2(42.0, 28.0));
        p.rect_stroke(screen, 4.0, stroke, egui::StrokeKind::Inside);
        p.line_segment([egui::pos2(c.x - 9.0, screen.bottom() + 5.0), egui::pos2(c.x + 9.0, screen.bottom() + 5.0)], stroke);
        p.line_segment([screen.left_bottom() + egui::vec2(7.0, -6.0), screen.right_top() + egui::vec2(-7.0, 6.0)], stroke);
    } else {
        egui::Spinner::new().size(26.0).color(ACCENT).paint_at(ui, egui::Rect::from_center_size(c, egui::vec2(26.0, 26.0)));
    }
    y += symbol;
    for g in parts {
        y += gap;
        let h = g.size().y;
        p.galley(egui::pos2(rect.center().x, y), g, Color32::PLACEHOLDER);
        y += h;
    }
}

/// The window drawn with sample figures (an armed drone's, the Studio on when
/// `studio_on`), for design review.
#[cfg(feature = "snapshot")]
pub fn preview(ctx: &egui::Context, picture: Option<&egui::TextureHandle>, studio_on: bool) {
    use crate::h264::Codec;
    // figures measured with an armed drone sending H.265
    let drone = crate::stream::DroneStats {
        fps: 102.0,
        mbps: 66.4,
        latency_ms: studio_on.then_some(12.0),
        size: Some((1920, 1080)),
        codec: Some(Codec::H265),
    };
    let stats = Stats {
        fps: 101.0,
        mbps: 7.8,
        ups: 101.0,
        latency_ms: Some(14.0),
        status: LIVE.into(),
        drone: Some(drone),
        ..Default::default()
    };
    let st = studio::Stats {
        fps: 102.0,
        mbps: 66.7,
        size: Some((1920, 1080)),
        codec: Some(Codec::H265),
        players: 0,
        waiting: 0,
        clean: Some(true),
        latency_ms: Some(12.0),
        status: LIVE.into(),
    };
    let view = View {
        live: true,
        stats: &stats,
        picture,
        studio: studio_on.then_some(&st),
        studio_error: None,
        obs: false,
        live_mbps: 16,
        capturing: false,
        capture_note: None,
    };
    // speed and radio signal picked, whatever this PC's own pick
    let picked = ["Speed", "Radio signal"];
    let mut settings = studio::Settings {
        items: studio::ITEMS.iter().map(|i| picked.contains(&i.name)).collect(),
        stats: false,
        color: None,
    };
    draw(ctx, &view, &mut settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_keep_their_width() {
        assert_eq!(rate(60.0, 15.8), " 60 img/s · 15.8 Mbit/s");
        assert_eq!(rate(9.0, 8.04), "  9 img/s ·  8.0 Mbit/s");
        assert_eq!(latency_text(Some(38.2)), " ·  38 ms");
        assert_eq!(latency_text(None), "");
        assert_eq!((ui::count(0, "player"), ui::count(1, "player"), ui::count(2, "player")), ("0 players".into(), "1 player".into(), "2 players".into()));
        assert_eq!(size_text(Some((1832, 1032))), "1832×1032 · ");
    }
}
