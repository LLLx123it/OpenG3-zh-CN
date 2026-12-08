// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
//
// Render the shared UI to a PNG for design review. Ignored by default (needs a
// GPU adapter via wgpu and writes a file). Run with:
//   OPENG3_SNAP_OUT=C:/path/out.png cargo test -p openg3-core --features snapshot \
//       --test snapshot screen -- --ignored --nocapture
// OPENG3_SNAP_SCALE=2 renders at twice the pixel density (crisp captures).
#![cfg(feature = "snapshot")]

use eframe::egui;
use egui_kittest::Harness;
use openg3_core::ui;

/// The goggles' answer to `mods::Settings::read` right after a first install
/// (themes 3, curved OSD strong, custom wallpaper; DJI fonts and colours).
const FIRST_INSTALL: &str = "0=1\n1=theme3\n2=\n3=\n4=2\n5=theme3\n6=\n7=\n\
    font=Audiowide.ttf\nfont=Michroma.ttf\nfont=Orbitron.ttf\nfont=Rajdhani.ttf\nfont=RussoOne.ttf\n";

/// The app's built-in fonts, for the font picker's previews.
const FONTS: &[(&str, &[u8])] = &[
    ("Audiowide.ttf", include_bytes!("../../../assets/fonts/Audiowide.ttf")),
    ("Michroma.ttf", include_bytes!("../../../assets/fonts/Michroma.ttf")),
    ("Orbitron.ttf", include_bytes!("../../../assets/fonts/Orbitron.ttf")),
    ("Rajdhani.ttf", include_bytes!("../../../assets/fonts/Rajdhani.ttf")),
    ("RussoOne.ttf", include_bytes!("../../../assets/fonts/RussoOne.ttf")),
];

/// The wallpaper previews for the renders: OpenG3's own as the custom one; DJI's
/// (read from the goggles in the app) from OPENG3_SNAP_DJI_WALLPAPER if given.
fn sample_thumbs(ctx: &egui::Context) -> ui::WallpaperThumbs {
    let tex = |name: &str, bytes: &[u8]| {
        let img = image::load_from_memory(bytes).ok()?.thumbnail_exact(384, 216).to_rgba8();
        let c = egui::ColorImage::from_rgba_unmultiplied([384, 216], img.as_raw());
        Some(ctx.load_texture(name, c, egui::TextureOptions::LINEAR))
    };
    let dji = std::env::var("OPENG3_SNAP_DJI_WALLPAPER").ok().and_then(|p| std::fs::read(p).ok());
    ui::WallpaperThumbs {
        dji: dji.as_deref().and_then(|b| tex("dji", b)),
        custom: tex("custom", include_bytes!("../../../assets/wallpapers/openg3_wallpaper.jpg")),
    }
}

/// A harness `w`×`h` points large, rendered at OPENG3_SNAP_SCALE pixels per
/// point (1 by default).
fn builder(w: f32, h: f32) -> egui_kittest::HarnessBuilder {
    let scale = std::env::var("OPENG3_SNAP_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    Harness::builder().with_size(egui::vec2(w, h)).with_pixels_per_point(scale)
}

fn save(image: image::RgbaImage) {
    let out = std::env::var("OPENG3_SNAP_OUT").unwrap_or_else(|_| "screen.png".into());
    image.save(&out).expect("save png");
    eprintln!("wrote {out} ({}x{})", image.width(), image.height());
}

/// A representative main-app screen to review the look (no device needed).
#[test]
#[ignore = "renders a PNG via wgpu"]
fn screen() {
    let mut themed = false;
    let mut mods = openg3_core::mods::Settings::parse(FIRST_INSTALL);
    let mut thumbs: Option<ui::WallpaperThumbs> = None;
    let mut harness = builder(900.0, 1500.0).build(move |ctx| {
        if !themed {
            ui::apply_theme(ctx);
            ui::add_preview_fonts(ctx, FONTS);
            themed = true;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
          egui::ScrollArea::vertical().show(ui, |ui| {
            ui.set_max_width(828.0); // simulate the ~860px app window (kittest leaves it unconstrained)
            ui::header(ui, "");
            // call the real status_ui so its centring is exercised: a fake
            // Snapshot with the goggles connected in ADB and the mods installed.
            let snap = ui::Snapshot {
                state: Some("device".into()),
                usb: openg3_core::usb::Mode::Adb,
                status: Some(openg3_core::device::DevStatus {
                    persistent: true,
                    mods_version: Some(openg3_core::VERSION.into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            ui::status_ui(ui, &snap);
            ui.add_space(12.0);
            // the two mutually-exclusive actions (here persistent: install greyed, uninstall active)
            ui.columns(2, |cols| {
                ui::primary_button(&mut cols[0], "Reinstall mods", true);
                ui::danger_button(&mut cols[1], "Uninstall, clean & reboot", true);
            });
            ui.add_space(8.0);
            ui::note(ui, "Uninstall removes every OpenG3 file and reboots the goggles clean, without the mods.");
            ui.add_space(12.0);
            ui::card(ui, "LiveView & Studio", |ui| {
                ui::note(ui, "The goggles' screen with their remote, to fly from the PC, and the Studio output to OBS: the drone's video, not re-encoded, with the OSD items you pick.");
                ui.add_space(4.0);
                ui::note(ui, "The drone's transmission bitrate is throttled until it is armed or in flight: the full rate (over 60 Mbit/s) only kicks in once the drone is armed.");
                ui.add_space(8.0);
                ui::primary_button(ui, "Open LiveView & Studio", true);
            });
            ui.add_space(10.0);
            ui::card(ui, "PC Mirroring", |ui| {
                ui::note(ui, "Mirror a PC window into the goggles, full screen and encoded on your graphics card.");
            });
            ui.add_space(10.0);
            ui::card(ui, "Mod settings", |ui| {
                ui::mod_settings_ui(ui, &mut mods, thumbs.get_or_insert_with(|| sample_thumbs(ui.ctx())), &mut ui::OverlayPick::default());
            });
          });
        });
    });
    // run twice so the status pills measure (first) then centre (second)
    harness.run();
    harness.run();
    save(harness.render().expect("wgpu render"));
}

/// The mods' settings card alone, a font picked for the menu and the OSD font
/// picker open, to review the font previews.
#[test]
#[ignore = "renders a PNG via wgpu"]
fn font_picker() {
    use egui_kittest::kittest::Queryable;
    let mut themed = false;
    let mut mods = openg3_core::mods::Settings::parse(&format!("{FIRST_INSTALL}2=Orbitron.ttf\n"));
    let mut harness = builder(520.0, 1000.0).build(move |ctx| {
        if !themed {
            ui::apply_theme(ctx);
            ui::add_preview_fonts(ctx, FONTS);
            themed = true;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.set_max_width(468.0);
            ui::card(ui, "Mod settings", |ui| {
                ui::mod_settings_ui(ui, &mut mods, &ui::WallpaperThumbs::default(), &mut ui::OverlayPick::default());
            });
        });
    });
    harness.run();
    harness.get_all_by_role(egui::accesskit::Role::ComboBox).nth(1).expect("the OSD font picker").click_accesskit();
    harness.run();
    save(harness.render().expect("wgpu render"));
}

/// The goggles' sample picture for the LiveView renders: OPENG3_SNAP_PICTURE
/// (a 1920x1080 PNG of the goggles' screen), else a dark gradient.
#[cfg(all(feature = "mirror", windows))]
fn sample_picture() -> egui::ColorImage {
    if let Some(img) = std::env::var("OPENG3_SNAP_PICTURE").ok().and_then(|p| image::open(p).ok()) {
        let rgba = img.to_rgba8();
        return egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw());
    }
    let (w, h) = (1920usize, 1080usize);
    let px: Vec<u8> = (0..w * h).flat_map(|i| [20, 30 + (i / w * 60 / h) as u8, 40, 255]).collect();
    egui::ColorImage::from_rgba_unmultiplied([w, h], &px)
}

/// The LiveView & Studio window with the LiveView and the Studio on; with
/// OPENG3_SNAP_MENU = "live" or "studio", that switch's settings menu open.
#[cfg(all(feature = "mirror", windows))]
#[test]
#[ignore = "renders a PNG via wgpu"]
fn mirror() {
    use egui_kittest::kittest::Queryable;
    let mut themed = false;
    let mut texture: Option<egui::TextureHandle> = None;
    let mut harness = builder(1000.0, 640.0).build(move |ctx| {
        if !themed {
            ui::apply_theme(ctx);
            themed = true;
        }
        let t = texture.get_or_insert_with(|| ctx.load_texture("sample", sample_picture(), egui::TextureOptions::LINEAR));
        openg3_core::mirror::preview(ctx, Some(t), true);
    });
    harness.run();
    match std::env::var("OPENG3_SNAP_MENU").as_deref() {
        Ok("live") => harness.get_by_label("LiveView settings").click_accesskit(),
        Ok("studio") => harness.get_by_label("Studio settings").click_accesskit(),
        _ => {}
    }
    harness.run();
    save(harness.render().expect("wgpu render"));
}

/// The window offering an update, over the main app's footer; with
/// OPENG3_SNAP_APP=bridge, the Bridge's (in its narrower window).
#[cfg(feature = "update")]
#[test]
#[ignore = "renders a PNG via wgpu"]
fn update_window() {
    use openg3_core::update::{App, Asset, Update};
    let bridge = std::env::var("OPENG3_SNAP_APP").as_deref() == Ok("bridge");
    let (app, size) = if bridge { (App::Bridge, (460.0, 680.0)) } else { (App::Main, (860.0, 860.0)) };
    let update = Update {
        version: "v0.2.0".into(),
        notes: "## What's new\n- **Studio**: the OBS window keeps up with an armed drone\n- PC Mirroring: \
                the latency measured up to the goggles' screen\n- The update installs itself"
            .into(),
        page: "https://example.com".into(),
        asset: Some(Asset { url: String::new(), size: 0, digest: None }),
    };
    let updater = ui::Updater::preview(app, "0.1.0", update);
    let mut themed = false;
    let mut harness = builder(size.0, size.1).build(move |ctx| {
        if !themed {
            ui::apply_theme(ctx);
            themed = true;
        }
        updater.show(ctx, false);
        egui::CentralPanel::default().show(ctx, |ui| ui::header(ui, ""));
    });
    harness.run();
    harness.run();
    save(harness.render().expect("wgpu render"));
}

/// The bottom version/update bar, both states, for design review.
#[test]
#[ignore = "renders a PNG via wgpu"]
fn footer_bar() {
    let mut themed = false;
    let mut harness = builder(520.0, 180.0).build(move |ctx| {
        if !themed {
            ui::apply_theme(ctx);
            themed = true;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(10.0);
            ui.label("up to date:");
            let _ = ui::footer(ui, "0.1.0", None, Some(("Up to date", egui::Color32::from_rgb(0x3F, 0xC7, 0x6A))), true);
            ui.add_space(24.0);
            ui.label("update available:");
            let _ = ui::footer(ui, "0.1.0", Some("v0.2.0"), None, true);
        });
    });
    harness.run();
    harness.run();
    save(harness.render().expect("wgpu render"));
}

/// The Bridge's window as the app lays it out: the goggles connected, the studio
/// output running with a damaged picture and a player waiting (so the state dot,
/// the amber, the OBS window and "Start picture" buttons all show), and the speed
/// alone picked (the README's Studio figure).
#[test]
#[ignore = "renders a PNG via wgpu"]
fn studio_card() {
    use openg3_core::studio;
    let mut themed = false;
    let st = studio::Stats {
        fps: 59.9,
        mbps: 38.4,
        size: Some((1920, 1080)),
        players: 2,
        waiting: 1,
        clean: Some(false),
        latency_ms: Some(38.0),
        status: "live".into(),
        ..Default::default()
    };
    let picked = ["Speed"];
    let mut settings = studio::Settings {
        items: studio::ITEMS.iter().map(|i| picked.contains(&i.name)).collect(),
        stats: true,
        color: None,
    };
    let mut harness = builder(460.0, 1000.0).build(move |ctx| {
        if !themed {
            ui::apply_theme(ctx);
            themed = true;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(2.0);
            ui::header(ui, "Studio PC — status, OSD items & output");
            let snap = ui::Snapshot {
                state: Some("device".into()),
                usb: openg3_core::usb::Mode::Adb,
                status: Some(openg3_core::device::DevStatus {
                    persistent: true,
                    mods_version: Some(openg3_core::VERSION.into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            ui::status_ui(ui, &snap);
            ui.add_space(12.0);
            ui::card(ui, "Studio output", |ui| {
                let _ = ui::studio_output_ui(ui, Some(&st), true, Some(false));
            });
            ui.add_space(10.0);
            ui::card(ui, "OSD items", |ui| {
                ui::note(ui, "Picked zones of the goggles OSD that go to the :9101 layer.");
                ui.add_space(6.0);
                let _ = ui::studio_settings_ui(ui, &mut settings);
            });
        });
    });
    // run twice so the status pills measure (first) then centre (second)
    harness.run();
    harness.run();
    save(harness.render().expect("wgpu render"));
}
