# Provisioning & installation

**OpenG3 (the main app) is a one-click installer.** It puts the mods — with boot **persistence** — on the user's
own Goggles 3, and removes them cleanly. This is what makes OpenG3 usable by people who are not reverse engineers.

## Core rule: extract → patch → push (never ship DJI blobs)

Boot persistence works by adding a small constructor to a device library that loads at boot. That library is
**DJI's property**, so OpenG3 **must not** bundle it. Instead, at install time OpenG3:

1. **Extracts** the user's *own* copy of the library from their goggles (`adb pull`).
2. **Checks** it by SHA-256: only the exact DJI original OpenG3 knows (firmware 01.00.1600) is patched — or OpenG3's
   own patch, left as is. Anything else stops the install before anything is written to the goggles.
3. **Patches** it locally on the PC — the patcher is OpenG3's **original code**; no DJI code is redistributed.
4. **Pushes** back the patched library, the built mods, OpenG3's own loader and its boot launcher, every file
   verified by SHA-256; the original library is backed up on the goggles.
5. **Reboots** into the mods: the boot launcher relaunches the goggles' interface with the enabled mods preloaded,
   guarded by a fail-count **watchdog** and a **stock fallback**.

**Result:** the repository and the released binaries stay free of DJI property. The device-specific library only
ever exists transiently on the user's own PC, derived from their own goggles.

## Before the first install (end user)

- **The cable: USB-A to USB-C.** Out of the box the goggles' USB-C port works the other way round — it sends their
  video *to* a phone — so a USB-C to USB-C cable does not connect them to a PC. Once the mods are in, the
  **USB-C PC mode** row (in the app or the goggles' *Settings › Mods*) switches the port to DJI's PC OTG role: from
  then on a USB-C to USB-C cable carries both data and charging.
- **ADB mode.** The goggles come up in their normal USB mode at every boot. The apps switch them to ADB over DJI's
  own USB interface (interface 4, the DUML bulk interface). On Windows that interface needs the WinUSB driver: the
  app installs it itself the first time, with one Windows (UAC) prompt — no Zadig, nothing to download.
- **Write access.** Writing the persistent files needs SELinux permissive, switched for the session only with a
  public technique (credited in [NOTICE](../NOTICE)); a reboot restores enforcing. **OpenG3 packages existing public
  methods; it does not introduce new ones, and it does not touch the radio's signed firmware.** (See the scope
  boundary in [SAFETY.md](SAFETY.md).)

## Install flow (main app)

1. Detect the goggles and show their status; switch them to ADB.
2. **Install mods + persistence** (or **Reinstall mods**, which re-pushes every file and keeps the user's settings).
3. Run **extract → check → patch → push**, then reboot.
4. The modded interface comes up on its own; if it does not, the watchdog reverts to a clean boot.
5. **Uninstall, clean & reboot** is always available: it removes every OpenG3 file, puts the original library back
   (verified by SHA-256), and reboots the goggles stock.

> **OpenG3 Bridge installs nothing.** On a studio PC it switches the goggles to ADB and starts their capture for the
> Studio (session only), expecting goggles that already carry the mods. Installing is the main app's job.

## Cross-platform note

The switch to ADB speaks DUML through `nusb`, which is cross-platform; only the WinUSB driver step is
Windows-specific. The install logic lives in the main app and `openg3-core` and has no OS-specific code.

## Safety

Every persistence change is reversible and watchdog-guarded — see [SAFETY.md](SAFETY.md). The DJI Assistant reflash
recovery must never be designed out.
