# third_party/adb

The Android Debug Bridge (`adb`) and its companion libraries, from the Android Open Source
Project's **platform-tools**.

- **License:** Apache License 2.0 (not part of OpenG3's AGPL code; redistributed unmodified).
- **Why here:** OpenG3 talks to the goggles over USB/ADB.

## What goes here

Drop the per-OS binaries you redistribute:

- Windows: `adb.exe`, `AdbWinApi.dll`, `AdbWinUsbApi.dll`, `NOTICE.txt`
- macOS / Linux: `adb` (+ the upstream `NOTICE`)

Keep the upstream `NOTICE.txt`/license alongside the binaries. If you prefer not to
redistribute them, OpenG3 can instead locate a system-installed `adb` at runtime — decide
per release.
