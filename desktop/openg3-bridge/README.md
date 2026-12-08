# OpenG3 Bridge

The companion app for the **studio (control-room) PC**: plug in goggles that carry the OpenG3 mods and go live in
OBS.

## What it does

- Shows the **goggles' status**: connected, in which USB mode, mods installed and their version (orange when older
  than the app: reinstall them with the main app).
- **Switches the goggles to ADB** when they come up in their normal USB mode (at every boot) — on its own once the
  WinUSB driver is set up; the first time on a PC, one click and one Windows prompt.
- Runs the **Studio output**: it starts the goggles' capture itself (SELinux permissive for the session, then the
  tapped media server), serves the drone's own stream on `tcp://127.0.0.1:9100` and the OSD items you pick on
  `http://127.0.0.1:9101`, and shows the picture's state, the stream's figures (latency included) and the OBS
  players. Stopping the output — or closing the app — stops the capture again, so the goggles do not keep it running
  for nothing.
- Opens the **OBS window** (Windows): the video and the items already decoded on the graphics card, for OBS's
  *Window Capture* — a few tens of milliseconds behind the goggles instead of about a second.

Its OSD item picker and its OBS help are the same widgets as the main app's Studio menu (`openg3-core::ui`).

## What it deliberately does not do

- No install: it expects goggles that already carry the mods (installed by the main app; they persist across boots).
- No LiveView, no remote, no reboots.

## Packaging

One self-contained executable with its own adb inside: no installer, nothing else to set up. Settings live in the
user's data folder (`%LOCALAPPDATA%\OpenG3` on Windows). Like OpenG3, it updates itself: a newer release on GitHub
(checked at most once a day) opens a window, and **Update now** downloads it, checks it, swaps it in and restarts —
nothing is installed without that click.

## Cross-platform

Everything but the OBS window is cross-platform; on other OSes OBS uses the Media Source and Browser sources until
they get a decoder of their own. The Bridge is compile-checked for macOS by `scripts/check.sh`.
