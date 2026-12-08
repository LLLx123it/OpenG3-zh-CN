# Analog FPV video — notes for contributors

A long-running idea for OpenG3 is to **show an analog 5.8 GHz FPV feed inside the Goggles 3**, next to the digital
link. This page records what the groundwork found and, above all, **which direction is open for a pull request** —
so nobody has to start from scratch, and nobody spends weeks on a path OpenG3 cannot accept.

## Status — paused until early January 2027

The analog mode is the feature the author meant to finish before publishing OpenG3. There was not enough time left
before the end of 2026, so the project went public without it; work on it may resume in **early January 2027**.

Until then, this page *is* the research, written up for whoever wants to take it on. If you get an analog picture
into the goggles first, open a pull request — see [If you pick this up](#if-you-pick-this-up) below.

> [!IMPORTANT]
> OpenG3 is a **display / overlay / streaming** project. Everything below stays on the **display** side: getting an
> already-demodulated analog picture onto the goggles' screen. Touching the goggles' **radio** — its signed firmware,
> its trust chain, the RF bands it transmits on — is **out of scope** (see [SAFETY.md](SAFETY.md)) and will not be
> merged. The open path does not need any of that.

## The supported path: capture on the PC, play it in the goggles

The whole display half of this feature **already exists** in OpenG3. PC Mirroring takes a PC window, encodes it on
the graphics card and plays it full screen in the goggles through their own hardware video chain, at up to 100 img/s
with the latency of their native video (`openg3-core/src/sim.rs` on the PC, `goggles/mods/sim` on the device).

So an analog mode is mostly **a video source**, not new device work:

1. **Receive and digitize on the PC.** An analog 5.8 GHz receiver with a USB capture device (any grabber the OS sees
   as a camera/capture source) turns the analog feed into frames on the PC — no goggles involvement, no RF code.
2. **Feed it into the existing pipe.** Route those frames into the simulator/mirror path instead of a captured
   window. The goggles already know how to display that pipe.
3. **Polish.** A dedicated *Analog* entry in the UI, a capture-source picker, and latency tuning for the grabber.

This is a clean, self-contained PR: it reuses `sim`/`sim_receiver` and the overlay/mirror code, needs nothing on the
radio, and is fully reversible (it is just another thing shown on the display plane). It is what the
[Help wanted](../README.md#help-wanted) list means by the analog video mode: display only, no RF.

**Where to start:** add an analog capture source alongside the window capture in `sim.rs`, gated behind a UI toggle;
everything downstream (encode → `adb forward` → `sim_receiver` → the goggles' decoder) is unchanged.

## What the research established (architecture level)

Background reconnaissance looked at how the goggles handle video, to see whether analog could be demodulated on the
device itself. The useful, descriptive findings:

- **The display chain is the easy half, and it is solved.** Turning finished frames into a picture on the goggles'
  screen is exactly what OpenG3's video pipe already does. Any analog effort should lean on that.
- **Reception is a separate subsystem.** The goggles' radio is handled by its own internal SDR subsystem, distinct
  from the SoC that runs the interface and the video pipe. The digital link and an analog link are different
  reception paths; the display side does not care which one produced the frames.
- **The native-demod route is gated by the radio's firmware.** Making the goggles' own radio subsystem demodulate
  analog would mean working inside its **signed and encrypted** firmware and its trust chain. That is the part
  **SAFETY.md puts out of scope** — OpenG3 does not defeat signed firmware or modify the radio. This is *why* the
  capture-on-PC path above is the supported one, and not a detour.

A longer descriptive write-up of the subsystem exists in the author's private research notes. It is **not** in this
repository on purpose: it concerns device internals, and the repo never carries DJI firmware, extracted libraries or
reverse-engineering dumps (see [SAFETY.md](SAFETY.md) and [CONTRIBUTING.md](../CONTRIBUTING.md)). If you want to take
the analog feature on, the PC-capture path needs none of it.

## If you pick this up

- Start with the **capture-on-PC** path — it is the one that can land.
- Keep it **display only**: a video source feeding the existing pipe, nothing on the radio.
- No DJI property in the repo, ever — your capture code and UI only.
- Open an issue to say you are working on it, then send a pull request ([CONTRIBUTING.md](../CONTRIBUTING.md)).
