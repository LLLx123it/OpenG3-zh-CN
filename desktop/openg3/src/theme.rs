// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! The built-in menu and OSD themes and fonts, embedded in the installer; the
//! themes are converted to what the goggles' theme mod reads.
//!
//! On the goggles (all under `/data`, kept across reboots):
//!   /data/openg3/themes/menu/<id>/   menu themes
//!   /data/openg3/themes/osd/<id>/    OSD themes
//!   /data/openg3/fonts/lib/<file>    fonts, for the menus and the OSD
//!   /data/openg3/sel/<kind>          current choice (absent = DJI)
//!
//! A theme folder in `assets/themes/` holds: `theme.txt` (`<EW resource>
//! <frames>` lines), `<resource>.png` (that bitmap's frames stacked top to
//! bottom), an optional `colors.txt` (DJI→theme colour map `RRGGBB RRGGBB`, plus
//! an optional `panel` gradient line), and `name` (shown in the menu). The
//! installer converts each PNG into `<resource>.ogi`: "OGI1", width, height,
//! frames (u32 LE), then BGRA premultiplied pixels — the DJI UI bitmap format.
//! The mod ignores a bitmap whose size or frame count differs from the stock.
//!
//! The OSD themes are after the custom OSD of EVilm1/WIKI-HACK-DJI-OSD
//! (GPL-3.0), redrawn at the Goggles 3 sizes. See NOTICE.

use image::GenericImageView;

use openg3_core::provision::is_allowed_dest;

pub const MENU_LIB: &str = "/data/openg3/themes/menu";
pub const OSD_LIB: &str = "/data/openg3/themes/osd";

/// A built-in theme: its id and the raw files of its `assets/themes/` folder.
pub struct Builtin {
    pub id: &'static str,
    pub files: &'static [(&'static str, &'static [u8])],
}

macro_rules! theme_files {
    ($dir:expr; $($f:literal),* $(,)?) => {
        &[$(($f, include_bytes!(concat!("../../../assets/themes/", $dir, "/", $f)) as &[u8])),*]
    };
}

macro_rules! menu_theme {
    ($id:literal) => {
        Builtin {
            id: $id,
            files: theme_files!(concat!("menu/", $id);
                "theme.txt", "colors.txt", "name",
                "DuImageStatusIcon.png", "DuImageAlbumIcon.png", "DuImageTransmissionIcon.png",
                "DuImageSettingsIcon.png", "DuImageMoreIcon.png", "DuImageFocusBorder.png",
                "DuImageUpDownSelectBitmap.png", "DuImageMenuSwitch.png", "DuImageEnterBitmap.png",
                "DuThemedControlsCommonBackground.png", "DuThemedControlsToastBackground.png",
                "DuThemedControlsCapsuleBackground.png"),
        }
    };
}

pub static MENU_THEMES: &[Builtin] = &[
    menu_theme!("fpv"),
    menu_theme!("theme1"),
    menu_theme!("theme2"),
    menu_theme!("theme3"),
    menu_theme!("theme4"),
];

macro_rules! osd_theme {
    ($id:literal) => {
        Builtin {
            id: $id,
            files: theme_files!(concat!("osd/", $id);
                "theme.txt", "name",
                "DuImageOsdSignalSmall.png", "DuImageBatteryNormalBitmap.png", "DuImageSatelite.png",
                "DuImageGlassBattery.png", "DuImageRCTextBitmap.png", "DuImageHDTextBitmap.png",
                "DuImageRCSDCardBitmap.png", "DuImageUavSDCardRecBitmap.png", "DuImageGear.png",
                "DuImageOSDMbpsBitmap.png", "DuImageGlassBatteryCharge.png", "DuImageOSDCenterBitmap.png",
                "DuThemedControlsCapsuleStateStrip.png"),
        }
    };
}

pub static OSD_THEMES: &[Builtin] =
    &[osd_theme!("theme1"), osd_theme!("theme2"), osd_theme!("theme3"), osd_theme!("theme4")];

/// The built-in fonts (SIL Open Font License, see assets/fonts/OFL_*.txt),
/// offered for the menus and the OSD.
pub static FONTS: &[(&str, &[u8])] = &[
    ("Audiowide.ttf", include_bytes!("../../../assets/fonts/Audiowide.ttf")),
    ("Michroma.ttf", include_bytes!("../../../assets/fonts/Michroma.ttf")),
    ("Orbitron.ttf", include_bytes!("../../../assets/fonts/Orbitron.ttf")),
    ("Rajdhani.ttf", include_bytes!("../../../assets/fonts/Rajdhani.ttf")),
    ("RussoOne.ttf", include_bytes!("../../../assets/fonts/RussoOne.ttf")),
];

/// A glyph supplement, pushed to the goggles but not offered as a menu font: it
/// holds only the characters DJI's own font has no glyph for (the Chinese menu
/// needs 壁/纸 for "壁纸" and a few more), so mod_theme fills those gaps and
/// leaves every other glyph to DJI's font. Never selectable, never a whole font.
pub static GLYPH_FILL: &[(&str, &[u8])] =
    &[("OpenG3CJK.ttf", include_bytes!("../../../assets/fonts/OpenG3CJK.ttf"))];

/// Name shown for a theme (its `name` file).
pub fn display_name(t: &Builtin) -> String {
    t.files
        .iter()
        .find(|(f, _)| *f == "name")
        .map(|(_, d)| String::from_utf8_lossy(d).into_owned())
        .unwrap_or_else(|| t.id.to_string())
}

fn valid_resource(name: &str) -> bool {
    !name.is_empty() && name.len() < 48 && name.chars().all(|c| c.is_ascii_alphanumeric())
}

/// One converted file of a theme folder on the goggles.
pub struct Item {
    pub name: String,
    pub data: Vec<u8>,
}

/// PNG strip -> OGI1 (BGRA premultiplied), `frames` stacked top to bottom.
pub fn png_to_ogi(png: &[u8], frames: u32) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(png).map_err(|e| format!("unreadable image: {e}"))?;
    let (w, h) = img.dimensions();
    if frames == 0 || h % frames != 0 {
        return Err(format!("height {h} not divisible into {frames} frames"));
    }
    let fh = h / frames;
    let rgba = img.to_rgba8();
    let mut out = Vec::with_capacity(16 + (w * h * 4) as usize);
    out.extend_from_slice(b"OGI1");
    for v in [w, fh, frames] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for p in rgba.pixels() {
        let [r, g, b, a] = p.0;
        let pm = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
        out.extend_from_slice(&[pm(b), pm(g), pm(r), a]);
    }
    Ok(out)
}

/// Convert a theme (file name, bytes pairs) into the files of its goggles folder.
pub fn build(files: &[(&str, &[u8])]) -> Result<Vec<Item>, String> {
    let get = |n: &str| files.iter().find(|(f, _)| *f == n).map(|(_, d)| *d);
    let manifest = std::str::from_utf8(get("theme.txt").ok_or("theme.txt missing")?)
        .map_err(|_| "theme.txt is not text".to_string())?;
    let mut items = Vec::new();
    for line in manifest.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut it = line.split_whitespace();
        let (Some(name), Some(n)) = (it.next(), it.next()) else { continue };
        if !valid_resource(name) {
            return Err(format!("invalid resource name: {name}"));
        }
        let frames: u32 = n.parse().map_err(|_| format!("invalid frame count for {name}"))?;
        let png = get(&format!("{name}.png")).ok_or(format!("{name}.png missing from the theme"))?;
        let data = png_to_ogi(png, frames).map_err(|e| format!("{name}: {e}"))?;
        items.push(Item { name: format!("{name}.ogi"), data });
    }
    for raw in ["colors.txt", "name"] {
        if let Some(d) = get(raw) {
            items.push(Item { name: raw.into(), data: d.to_vec() });
        }
    }
    if items.is_empty() {
        return Err("empty theme".into());
    }
    Ok(items)
}

/// Every library file the installer pushes, themes and fonts: (goggles path,
/// content).
pub fn library() -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut out = Vec::new();
    for (name, data) in FONTS.iter().chain(GLYPH_FILL.iter()) {
        out.push((format!("{}/{name}", openg3_core::mods::FONT_LIB), data.to_vec()));
    }
    for (lib, themes) in [(MENU_LIB, MENU_THEMES), (OSD_LIB, OSD_THEMES)] {
        for t in themes {
            for it in build(t.files).map_err(|e| format!("theme {}: {e}", t.id))? {
                let path = format!("{lib}/{}/{}", t.id, it.name);
                debug_assert!(is_allowed_dest(&path), "{path}");
                out.push((path, it.data));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_themes_convert_to_ogi() {
        for t in MENU_THEMES {
            let items = build(t.files).unwrap();
            assert_eq!(items.len(), 14, "{}", t.id);
            let status = items.iter().find(|i| i.name == "DuImageStatusIcon.ogi").unwrap();
            assert_eq!(&status.data[..4], b"OGI1");
            assert_eq!(u32::from_le_bytes(status.data[4..8].try_into().unwrap()), 64);
            assert_eq!(u32::from_le_bytes(status.data[12..16].try_into().unwrap()), 3);
            assert_eq!(status.data.len(), 16 + 64 * 64 * 3 * 4);
        }
        for t in OSD_THEMES {
            assert_eq!(build(t.files).unwrap().len(), 14, "{}", t.id);
        }
        let names: Vec<String> = MENU_THEMES.iter().chain(OSD_THEMES).map(display_name).collect();
        assert_eq!(
            names,
            ["Night", "Theme 1", "Theme 2", "Theme 3", "Theme 4", "Theme 1", "Theme 2", "Theme 3", "Theme 4"]
        );
    }

    #[test]
    fn builtin_fonts_are_offered_by_the_settings() {
        let listing: String = FONTS.iter().map(|(name, _)| format!("font={name}\n")).collect();
        let names: Vec<String> = openg3_core::mods::Settings::parse(&listing).fonts.into_iter().map(|f| f.1).collect();
        assert_eq!(names, ["Audiowide", "Michroma", "Orbitron", "Rajdhani", "RussoOne"]);
    }

    #[test]
    fn library_paths_are_allowed() {
        for (p, _) in library().unwrap() {
            assert!(is_allowed_dest(&p), "{p}");
        }
    }

    #[test]
    fn premultiplies_into_bgra() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 204, 0, 128]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let ogi = png_to_ogi(&png, 1).unwrap();
        assert_eq!(&ogi[16..], &[0, 102, 128, 128]);
    }
}
