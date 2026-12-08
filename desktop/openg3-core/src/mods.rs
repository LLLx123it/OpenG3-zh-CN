// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! The installed mods' settings, read from and written to the goggles over ADB,
//! with the choices, order and grouping of the goggles' own Settings > Mods
//! page (mod_control):
//!
//!   Appearance   the wallpaper, then two groups:
//!     Menu         theme, font, font colour
//!     OSD          curved OSD, theme, font, font colour, crosshair colour
//!   Features     camera overlay, USB-C PC mode
//!
//! Each choice is a `/data/openg3/sel/<x>` file holding its value (absent = the
//! goggles' own look), or a flag file (present = on). A look change applies
//! live: the mods reload it on a command written to `/tmp/openg3_vst_cmd`.

use crate::adb::Adb;

/// One option of a setting: (value stored on the goggles, label shown). The
/// value "" is the goggles' own look ("DJI") or "Off".
pub type Opt = (&'static str, &'static str);

pub const WALLPAPER: &[Opt] = &[("", "DJI"), ("custom", "Custom")];
/// The built-in menu themes (the installer's library, `assets/themes/menu`).
pub const MENU_THEMES: &[Opt] = &[
    ("", "DJI"),
    ("fpv", "Night"),
    ("theme1", "Theme 1"),
    ("theme2", "Theme 2"),
    ("theme3", "Theme 3"),
    ("theme4", "Theme 4"),
];
/// The built-in OSD themes (`assets/themes/osd`).
pub const OSD_THEMES: &[Opt] =
    &[("", "DJI"), ("theme1", "Theme 1"), ("theme2", "Theme 2"), ("theme3", "Theme 3"), ("theme4", "Theme 4")];
pub const CURVE: &[Opt] = &[("", "Off"), ("1", "Light"), ("2", "Strong")];
/// Font colours, as the RRGGBB the mods recolour DJI's white text to.
pub const COLOURS: &[Opt] = &[
    ("", "DJI"),
    ("FFD400", "Yellow"),
    ("FF9500", "Orange"),
    ("FF3B30", "Red"),
    ("FF5FD2", "Pink"),
    ("AA55FF", "Purple"),
    ("3D9BFF", "Blue"),
    ("00E5FF", "Cyan"),
    ("2BE38F", "Green"),
    ("B6FF00", "Lime"),
];
pub const OVERLAY: &[Opt] = &[("", "Off"), ("camera", "Camera"), ("pc", "PC mirroring")];
pub const OTG: &[Opt] = &[("", "Off"), ("on", "On")];

/// The goggles' font library (filled by the installer): a font choice is the
/// name of a file in it.
pub const FONT_LIB: &str = "/data/openg3/fonts/lib";

/// Where mod_control takes commands from the PC: 'f' reloads the look, 'w' the
/// wallpaper.
const VST_CMD: &str = "/tmp/openg3_vst_cmd";

/// One setting.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    Wallpaper,
    MenuTheme,
    MenuFont,
    MenuColour,
    Curved,
    OsdTheme,
    OsdFont,
    OsdColour,
    OsdMire,
    Overlay,
    Otg,
}

impl Which {
    /// Every setting, in display order (its index is its slot in [`Settings`]).
    pub const ALL: [Which; 11] = [
        Which::Wallpaper,
        Which::MenuTheme,
        Which::MenuFont,
        Which::MenuColour,
        Which::Curved,
        Which::OsdTheme,
        Which::OsdFont,
        Which::OsdColour,
        Which::OsdMire,
        Which::Overlay,
        Which::Otg,
    ];

    /// The file holding the choice on the goggles.
    fn path(self) -> &'static str {
        match self {
            Which::Wallpaper => "/data/local/tmp/openg3_background",
            Which::MenuTheme => "/data/openg3/sel/menu",
            Which::MenuFont => "/data/openg3/sel/font",
            Which::MenuColour => "/data/openg3/sel/fontcolor",
            Which::Curved => "/data/openg3/sel/osdcurve",
            Which::OsdTheme => "/data/openg3/sel/osd",
            Which::OsdFont => "/data/openg3/sel/osdfont",
            Which::OsdColour => "/data/openg3/sel/osdcolor",
            Which::OsdMire => "/data/openg3/sel/osdmirecolor",
            Which::Overlay => "/data/openg3/sel/overlay",
            Which::Otg => "/data/openg3/otg_pc",
        }
    }

    /// For a flag file (present = on): the value of its "on" option.
    fn flag_on(self) -> Option<&'static str> {
        match self {
            Which::Wallpaper => Some(WALLPAPER[1].0),
            Which::Otg => Some(OTG[1].0),
            _ => None,
        }
    }

    /// The command that makes the running mods apply a change now. The overlay
    /// flag is polled by the mods; USB-C PC mode is applied at their next start.
    fn reload(self) -> Option<char> {
        match self {
            Which::Wallpaper => Some('w'),
            Which::Overlay | Which::Otg => None,
            _ => Some('f'),
        }
    }
}

/// A value safe to write in a shell command and to match on the goggles: empty
/// (the goggles' own), or a short file-name-like id.
fn valid_value(v: &str) -> bool {
    v.is_empty()
        || (v.len() < 48 && !v.starts_with('.') && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
}

/// A font file the goggles list: .ttf / .otf / .ttc, with a safe name.
fn is_font_file(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    !name.is_empty() && valid_value(name) && matches!(ext.as_deref(), Some("ttf" | "otf" | "ttc"))
}

/// The current choice of every setting, and the fonts the goggles offer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    values: [String; Which::ALL.len()],
    /// The goggles' font library, sorted by name: (file name, name shown). The
    /// goggles' own font ("DJI") is not listed — it is the empty value.
    pub fonts: Vec<(String, String)>,
}

impl Settings {
    /// The current value of a setting ("" = the goggles' own / off).
    pub fn get(&self, w: Which) -> &str {
        &self.values[w as usize]
    }

    pub fn set(&mut self, w: Which, value: &str) {
        self.values[w as usize] = value.to_owned();
    }

    /// Read every choice and the font library in one shell round-trip.
    pub fn read(adb: &Adb) -> Result<Self, String> {
        let mut script = String::new();
        for (i, w) in Which::ALL.iter().enumerate() {
            let p = w.path();
            script += &match w.flag_on() {
                Some(_) => format!("[ -e {p} ] && echo {i}=1; "),
                None => format!("echo \"{i}=$(cat {p} 2>/dev/null)\"; "),
            };
        }
        script += &format!("for f in {FONT_LIB}/*; do echo \"font=${{f##*/}}\"; done");
        adb.shell(&script, 15).map(|out| Self::parse(&out))
    }

    /// Parse what [`Settings::read`]'s script prints: `<index>=<value>` lines
    /// (flags print `=1` when on) and one `font=<file>` line per library file.
    pub fn parse(out: &str) -> Self {
        let mut s = Self::default();
        for (k, v) in out.lines().filter_map(|l| l.trim().split_once('=')) {
            if k == "font" {
                if is_font_file(v) {
                    s.fonts.push((v.to_owned(), v[..v.len() - 4].to_owned()));
                }
            } else if let Some(&w) = k.parse::<usize>().ok().and_then(|i| Which::ALL.get(i)) {
                let value = match w.flag_on() {
                    Some(on) if v == "1" => on,
                    Some(_) => "",
                    None => v,
                };
                if valid_value(value) {
                    s.set(w, value);
                }
            }
        }
        s.fonts.sort_by(|a, b| a.1.cmp(&b.1));
        s
    }
}

/// Write one setting's new value to the goggles and have the running mods
/// apply it.
pub fn apply(adb: &Adb, w: Which, value: &str) -> Result<(), String> {
    if !valid_value(value) {
        return Err(format!("invalid value: {value}"));
    }
    let p = w.path();
    let dir = p.rsplit_once('/').map_or("/", |(d, _)| d);
    let set = match w.flag_on() {
        _ if value.is_empty() => format!("rm -f {p}"),
        Some(_) => format!("mkdir -p {dir} && touch {p}"),
        None => format!("mkdir -p {dir} && printf '%s' '{value}' > {p}"),
    };
    let reload = w.reload().map(|c| format!("; printf {c} > {VST_CMD}")).unwrap_or_default();
    // the reload command goes into /tmp, which is dji_services' and refused to
    // the adb shell while SELinux enforces (the state after every boot)
    crate::provision::ensure_permissive(adb, &|_| {})?;
    let out = adb.shell(&format!("{set}{reload}"), 15)?;
    if out.contains("can't create") || out.contains("Permission denied") {
        return Err(format!("the goggles refused the change: {}", out.trim()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_choices_flags_and_fonts() {
        let out = "0=1\n1=theme3\n2=Orbitron.ttf\n3=FF9500\n4=2\n5=\n6=\n7=\n9=pc\n\
                   font=RussoOne.ttf\nfont=Audiowide.ttf\nfont=notes.txt\nfont=*\nfont=bad'name.ttf\n";
        let s = Settings::parse(out);
        assert_eq!(s.get(Which::Wallpaper), "custom");
        assert_eq!(s.get(Which::MenuTheme), "theme3");
        assert_eq!(s.get(Which::MenuFont), "Orbitron.ttf");
        assert_eq!(s.get(Which::MenuColour), "FF9500");
        assert_eq!(s.get(Which::Curved), "2");
        assert_eq!(s.get(Which::OsdTheme), "");
        assert_eq!(s.get(Which::Overlay), "pc", "overlay is a choice, not a flag");
        assert_eq!(s.get(Which::Otg), "", "absent flag = off");
        assert_eq!(
            s.fonts,
            [("Audiowide.ttf".to_string(), "Audiowide".to_string()), ("RussoOne.ttf".into(), "RussoOne".into())],
            "fonts only, sorted by name"
        );
    }

    #[test]
    fn rejects_unsafe_values() {
        let s = Settings::parse("1=theme1; reboot\n3=../x\n");
        assert_eq!(s.get(Which::MenuTheme), "");
        assert_eq!(s.get(Which::MenuColour), "");
        assert!(valid_value("") && valid_value("Rajdhani.ttf") && !valid_value("a b") && !valid_value(".hidden"));
    }

    #[test]
    fn settings_follow_the_goggles_page_order() {
        assert_eq!(Which::ALL.first(), Some(&Which::Wallpaper), "the wallpaper comes first");
        for (i, w) in Which::ALL.iter().enumerate() {
            assert_eq!(*w as usize, i);
        }
    }
}
