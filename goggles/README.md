# OpenG3 — goggles side

Everything that runs **on the DJI Goggles 3**: the mods loaded by the OpenG3
loader through `LD_PRELOAD` interposition into the goggles UI process, plus a
small helper binary driven from the PC.

## Layout

- `mods/` — the mods (C, built with the Android NDK):
  - `control/` — on-device control agent: the Settings › Mods page, the warning
    filter, video-state commands, the USB-C PC (OTG) role, the Studio toggle,
    and it starts the PC Mirroring player.
  - `theme/` — interface fonts, menu/OSD themes, text recolour, wallpaper, the
    overlay corner (the goggles' camera or a PC window), the curved OSD and the
    crosshair colour (one translation unit: `theme/mod.c` `#include`s the others).
  - `studio/` — `openg3_tap.so`, preloaded into the media server: taps the
    LiveView/studio video and tunes the share encoder.
  - `sim/` — `sim_receiver`, the PC Mirroring player: a PC window full screen
    through DJI's hardware decoder and display plane, the panel set to 60 or
    100 Hz to match the PC screen.
  - `include/` — vendored headers (`openg3_common.h`, `stb_truetype.h`).
- `g3stream/` — a small aarch64 Rust helper (std only): relays the tapped video
  to the PC through an `adb forward` tunnel, answers clock pings, injects remote buttons.
- `scripts/` — device shell scripts (source; e.g. `openg3_studio.sh`).

## Build

**Mods** (C, Android NDK r27c or newer):

```sh
cd goggles
NDK=/path/to/android-ndk-r27c sh build.sh      # -> goggles/build/*.so, build/sim/sim_receiver
```

**g3stream** (Rust, static aarch64 musl binary):

```sh
rustup target add aarch64-unknown-linux-musl
cd goggles/g3stream
cargo build --release                          # -> target/aarch64-unknown-linux-musl/release/g3stream
```

Both outputs are git-ignored; the OpenG3 installer pushes them to the device.

## Rules

- **No DJI blobs** here (firmware, original/patched libraries). The
  user extracts those from their own device at install time. See
  [../docs/SAFETY.md](../docs/SAFETY.md).
- Persistence always ships with a watchdog + reversible restore-to-stock.
