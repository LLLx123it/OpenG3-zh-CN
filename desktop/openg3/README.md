# OpenG3 (main app)

The main desktop app and one-click installer.

## Scope

- **Install mods + persistence**, **Reinstall mods** (keeps the settings), and **Uninstall, clean & reboot** (every
  OpenG3 file removed, the original library back) — see [../../docs/PROVISIONING.md](../../docs/PROVISIONING.md).
- **Status**: the goggles, their USB mode, the mods and the version they were installed with (orange when older
  than the app); the switch to ADB mode (automatic once the WinUSB driver is set up).
- **Mod settings**, in the order and groups of the goggles' own *Settings › Mods* page: Appearance (the wallpaper,
  then **Menu**: theme, font, font colour, and **OSD**: theme, font, font colour, curved OSD, crosshair colour), then
  Features (the overlay — the goggles' camera or a PC window, up to 60 img/s — and USB-C PC mode). Changes apply live. The installer puts a small free-font library (SIL OFL)
  on the goggles.
- **LiveView & Studio**: the goggles' screen with their remote, and the Studio output to OBS with its OBS window.
- **PC Mirroring**: a PC window full screen in the goggles at the PC screen's rate (60 or 100 img/s), encoded on the
  graphics card — or on the processor, by Windows' software encoder, where no card's encoder opens.
- **Latency figures**: every stream shows img/s, Mbit/s and its delay in ms; while LiveView is open, PC Mirroring
  and the overlay are measured all the way to the goggles' screen (again every 30 s).
- **Updates**: a newer release opens a window; **Update now** downloads it, checks it, swaps it in and restarts
  the app (see [../../docs/ARCHITECTURE.md](../../docs/ARCHITECTURE.md) → Updates).

It embeds everything the goggles need (the mods, the loader, the boot launcher, `g3stream`) and adb, so the exe is
all a user downloads. A headless mode serves development: `openg3 install-persist`, `reinstall-persist`,
`remove-persist`, `switch-adb`, `reboot`…

## Platform

Windows today. The video features rely on `openg3-core`'s Windows media backend (the default `media` feature); a
macOS/Linux build uses `--no-default-features` — device management, the mods and their settings all work, the
video cards are hidden — until per-OS backends land. See
[../../docs/ARCHITECTURE.md](../../docs/ARCHITECTURE.md) → Portability.
