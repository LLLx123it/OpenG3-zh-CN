# OpenG3 Core

The engine shared by `openg3` and `openg3-bridge`.

## Responsibilities

- **Device engine** — the ADB transport (`adb`; the `bundled-adb` feature embeds the Windows adb), USB detection
  and the switch to ADB mode (`usb`, `duml`: DUML over interface 4, the WinUSB driver), device status, provisioning
  helpers (`provision`, `gpshook`), the app's data folder (`data_dir`).
- **Studio** — the capture (`capture`), the OBS video (`:9100`) and OSD (`:9101`) servers, and the `g3stream` relay
  reader (`studio`).
- **Shared interface** (`ui` feature) — the theme, the status pills, the cards, the mod settings, the Studio output
  card and its OSD items, the switch to ADB mode: the same widgets in both apps.
- **Updates** (`update` feature) — the daily GitHub Releases check, and the self-update the user starts: download, check, swap, restart.
- **Windows media backends** — `mirror`: the LiveView & Studio window and the OBS window (`obs`), decoded with Media
  Foundation + Direct3D 11; `sim`: PC Mirroring (Windows.Graphics.Capture and the graphics card's H.264 encoder — Windows' software one
  where no card's encoder opens);
  `overlay_stream`: a PC window in the overlay corner (scaled to 480×270 on the graphics card, sent raw).
  Other OSes build without them until they get their own.
- **Latency** — `latency`: the clock echo of the two PC→goggles streams, and the measurement to the goggles' screen
  (a square the stream blinks, seen back through LiveView). Plain arithmetic, tested on every OS.

`tests/snapshot.rs` renders the shared interface to PNG for design review (`snapshot` feature, see the file).
