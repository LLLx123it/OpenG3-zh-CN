# Assets

All of OpenG3's **own** image, icon, theme, wallpaper, and font assets live here and are
**versioned in the repository**. The project ships self-contained — it does not fetch art at
runtime and does not leave assets only on a build machine.

```
assets/
├─ icons/        app + mod icons (OpenG3 original art)
├─ themes/       theme artwork + colour / gradient definitions
├─ wallpapers/   wallpapers
└─ fonts/        fonts (redistributable licenses only, e.g. SIL OFL)
```

## Policy

All theme, icon, wallpaper, and font assets are **committed here** so the project is
self-contained (no art fetched at runtime, none left only on a build machine).

- **OpenG3 original art** — committed freely.
- **Theme art based on logos / marks that already exist publicly elsewhere** — committed, per
  the project owner's assessment that the source is publicly available. Keep a short note of
  the source for each such asset (a `SOURCES.md` here is a good place), and drop anything a
  rights-holder objects to.
- **Fonts** — only those whose license allows redistribution (e.g. SIL OFL).

> Note for contributors: "publicly visible" is not always the same as "licensed for
> redistribution" (logos can be trademarked). Artwork inclusion is the project owner's call.

What is still **never** committed (DJI proprietary, non-art): stock firmware, device images
(`*.img`), extracted libraries (`gps.default.so`), and reverse-engineering dumps — those are
handled by extract → patch → push at install time
([../docs/PROVISIONING.md](../docs/PROVISIONING.md)).
