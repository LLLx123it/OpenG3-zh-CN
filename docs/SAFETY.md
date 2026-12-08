# Safety, anti-brick, and legal

## Your own device only

OpenG3 is for hardware **you own**. Modifying goggles can disrupt them and may affect
warranty and regulatory compliance in your region. You are responsible for your use.

## No DJI property, ever

This repository must never contain DJI's proprietary material:

- stock firmware or device images (`*.img`),
- extracted libraries (e.g. `gps.default.so`) — original **or** patched,
- DJI's own fonts and proprietary UI blobs (theme-art inclusion is covered separately in
  [../assets/README.md](../assets/README.md)),
- reverse-engineering dumps (`recon/`).

Each user extracts what the tools need **from their own device** at install time. The
`.gitignore` blocks the common cases, but review every commit.

## Anti-brick rules (carried over from the prototype)

1. **A reversible path to stock must always exist.** Reflashing via DJI Assistant restores
   `/vendor`; this is the ultimate recovery and must never be designed out.
2. **Restore-to-stock / "wipe all traces"** removes the mod hook and puts back the device's
   own original files. This feature is mandatory and must be tested on every change that
   touches persistence.
3. **Respect SELinux `enforcing`.** The persistent mods run under enforcing. A feature driven from the PC may
   switch SELinux to permissive **for the current session only** (it ends at the next reboot); never persist that
   switch, and never weaken the device's security in any other way to make a feature work.
4. **Boot persistence needs a watchdog + stock fallback:** a fail-counter that reverts to a
   clean boot if the modded UI does not come up, so a bad mod can never lock the user out.
5. **Test persistence changes carefully**, with the recovery path confirmed *before*
   relying on the mod across reboots.

## Scope boundaries

OpenG3 is a UI/overlay/streaming modding suite. It does **not** include, and will not
accept, code that defeats the goggles' signed firmware (secure boot), modifies the radio
subsystem firmware, or changes RF behavior. Those are out of scope.
