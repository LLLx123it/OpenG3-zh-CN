# Media

The images of the root [README](../../README.md) and of [ARCHITECTURE.md](../ARCHITECTURE.md):

| File | Shows |
|------|-------|
| `hero.webp` | The banner: the OpenG3 wordmark and the LiveView window. |
| `suite.webp` | The two desktop apps side by side. |
| `studio.webp` | How OBS is fed: OpenG3 (beside LiveView) and OpenG3 Bridge both open the same “OpenG3 Studio” window. |
| `architecture.webp` | How OpenG3 works: the goggles, the PC, OBS. |
| `mods-menu.webp` | A capture of the goggles' own screen: the Mods menu OpenG3 adds to their settings (animated WebP, looping). |
| `icons/*.svg` | The feature icons. |

The app windows in them are rendered from the real interface by `desktop/openg3-core/tests/snapshot.rs`
(`OPENG3_SNAP_SCALE=2` for crisp captures) or captured from the running app (the Bridge), then framed. Captures of the goggles' own screen — the themed menus and
OSD, PC Mirroring, the overlay — are welcome additions.

Keep files light (WebP, ~2000 px wide; an animated WebP for a capture, which loops on its own), with no DJI firmware
or libraries and nothing that identifies you personally (see [../SAFETY.md](../SAFETY.md) and
[CONTRIBUTING.md](../../CONTRIBUTING.md)).
