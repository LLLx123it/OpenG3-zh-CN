// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! Wallpapers: any picture turned into a goggles wallpaper (1920x1080 baseline
//! JPEG, like DJI's own `background_disconnect.jpg`), and the small previews the
//! settings show.

use std::path::Path;

use eframe::egui;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;

pub const W: u32 = 1920;
pub const H: u32 = 1080;

/// Load, scale to cover 1920x1080 (centre crop, no stretching), encode JPEG.
pub fn convert(path: &Path) -> Result<Vec<u8>, String> {
    let img = image::open(path).map_err(|e| format!("unreadable picture: {e}"))?;
    let filled = img.resize_to_fill(W, H, FilterType::Lanczos3).to_rgb8();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 92)
        .encode_image(&filled)
        .map_err(|e| format!("JPEG encoding: {e}"))?;
    Ok(out)
}

/// A small preview (384x216) of a wallpaper's JPEG, for the settings.
pub fn preview(jpeg: &[u8]) -> Option<egui::ColorImage> {
    let img = image::load_from_memory(jpeg).ok()?;
    let small = img.resize_to_fill(384, 216, FilterType::Triangle).to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], small.as_raw()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn converts_any_size_to_1920x1080_jpeg_with_a_preview() {
        let dir = std::env::temp_dir().join("openg3_wallpaper_test");
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.png");
        image::RgbImage::from_fn(800, 800, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 90]))
            .save(&src)
            .unwrap();
        let jpeg = super::convert(&src).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let back = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (1920, 1080));
        assert_eq!(super::preview(&jpeg).unwrap().size, [384, 216]);
    }
}
