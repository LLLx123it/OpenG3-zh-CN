// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! End-to-end display-latency estimator for the PC→goggles paths (the
//! full-screen simulator and the overlay's PC mirroring).
//!
//! Unlike the goggles→PC paths (LiveView, Studio), which read the goggles'
//! clock directly through `g3stream --clock`, here the picture travels the other
//! way and only the goggles know when they show it. So the goggles echo each
//! picture's sequence number back the moment it is displayed, and echo a small
//! "ping" immediately whenever the PC sends one. Everything is timed on the PC's
//! own clock ([`crate::capture::pc_us`]), so there is no clock to synchronise:
//!
//! * one-way display latency ≈ (echo arrival − when the PC composed the picture)
//!   − ½ of the control round trip (the echo's own trip back).
//!
//! The ½-round-trip term removes the feedback's return travel; the shortest
//! control round trip seen is used, so a one-off delay never inflates it. When no
//! echo has come back yet, [`Rtt::ms`] is `None` and the caller shows the PC-side
//! figure instead.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Ring size for in-flight sequence numbers. At 100 img/s this is ~2.5 s of
/// pictures; echoes come back within ~100 ms, so a slot is never reused in time
/// to collide.
const SLOTS: usize = 256;
/// Control round trips kept; the shortest is used.
const CTRL_KEEP: usize = 32;
/// Latency samples are averaged over this window.
const WINDOW_US: u64 = 1_000_000;

/// Feedback record kinds (goggles → PC), one byte then a `u32` little-endian seq.
pub const FB_DISPLAYED: u8 = 0;
pub const FB_PONG: u8 = 1;
/// A feedback record on the wire: `[u8 kind][u32le seq]`.
pub const FB_LEN: usize = 5;

/// Round-trip end-to-end latency estimator (one per running stream).
#[derive(Default)]
pub struct Rtt {
    /// seq → PC compose time (µs), `None` when the slot is free
    sent: Vec<Option<u64>>,
    /// ping seq → PC send time (µs), `None` when the slot is free
    ping: Vec<Option<u64>>,
    /// recent control round trips (µs)
    ctrl: VecDeque<u64>,
    /// recent (arrival µs, latency ms) samples
    win: VecDeque<(u64, f32)>,
}

impl Rtt {
    pub fn new() -> Self {
        Self { sent: vec![None; SLOTS], ping: vec![None; SLOTS], ctrl: VecDeque::new(), win: VecDeque::new() }
    }

    /// The PC composed picture `seq` at `now_us` and is about to send it.
    pub fn on_send(&mut self, seq: u32, now_us: u64) {
        self.sent[seq as usize % SLOTS] = Some(now_us);
    }

    /// The PC sent control ping `seq` at `now_us`.
    pub fn on_ping(&mut self, seq: u32, now_us: u64) {
        self.ping[seq as usize % SLOTS] = Some(now_us);
    }

    /// Half the shortest control round trip (µs): the feedback's own return leg.
    fn back_us(&self) -> u64 {
        self.ctrl.iter().min().copied().unwrap_or(0) / 2
    }

    /// A pong for ping `seq` arrived at `now_us`.
    pub fn on_pong(&mut self, seq: u32, now_us: u64) {
        let Some(sent) = self.ping[seq as usize % SLOTS] else { return };
        if now_us < sent {
            return;
        }
        self.ctrl.push_back(now_us - sent);
        if self.ctrl.len() > CTRL_KEEP {
            self.ctrl.pop_front();
        }
    }

    /// The goggles displayed picture `seq`, its echo arriving at `now_us`.
    pub fn on_display(&mut self, seq: u32, now_us: u64) {
        let Some(composed) = self.sent[seq as usize % SLOTS] else { return };
        if now_us < composed {
            return;
        }
        // compose → display = (echo arrival − compose) − the echo's return leg
        let e2e_us = (now_us - composed).saturating_sub(self.back_us());
        self.win.push_back((now_us, e2e_us as f32 / 1000.0));
        self.trim(now_us);
    }

    fn trim(&mut self, now_us: u64) {
        while let Some(&(t, _)) = self.win.front() {
            if now_us.saturating_sub(t) > WINDOW_US {
                self.win.pop_front();
            } else {
                break;
            }
        }
    }

    /// Mean end-to-end latency (ms) over the last second, or `None` if no echo
    /// has come back in that time.
    pub fn ms(&mut self, now_us: u64) -> Option<f32> {
        self.trim(now_us);
        if self.win.is_empty() {
            return None;
        }
        Some(self.win.iter().map(|&(_, m)| m).sum::<f32>() / self.win.len() as f32)
    }
}

// ── PC Mirroring's latency up to the goggles' screen, through the LiveView ──

/// Side of the measuring square, in picture pixels, at the picture's top left.
pub const MARK: u32 = 64;
/// The goggles' screen width, which the LiveView's pictures span.
const SCREEN_W: u32 = 1920;
/// How long the square stays one colour.
const FLIP_US: u64 = 200_000;

/// PC Mirroring's latency up to the goggles' screen (full screen, or in the
/// overlay corner), measured through the goggles' own capture of that screen
/// (the LiveView). The echoes ([`Rtt`]) stop where the goggles take a picture
/// in (their decoder, the interface's overlay); what shows it comes after. So
/// while a measurement runs, the pictures sent carry a square in their top-left
/// corner that turns from black to white and back every 200 ms, and the
/// LiveView sees each change where that corner is on the goggles' screen, at
/// the goggles' time of that screen picture (put on the PC's clock through
/// `g3stream --clock`). Latency = that time − when Windows composed the PC
/// picture that first carried the change (when the PC's own screen showed it).
/// The LiveView's capture encodes a screen picture before timing it: those few
/// milliseconds are in the figure, which so errs high, never low.
#[derive(Default)]
pub struct DisplayProbe {
    s: Mutex<ProbeState>,
}

#[derive(Default)]
struct ProbeState {
    /// the measurement's end (probe clock, µs); None: not measuring
    until: Option<u64>,
    /// where the square shows on the goggles' screen (its top-left pixel)
    at: (u32, u32),
    /// the square's colour now and since when, and the changes sent:
    /// (when the picture carrying it was composed, white)
    white: bool,
    flipped: u64,
    sent: VecDeque<(u64, bool)>,
    /// the colour last seen on the goggles' screen
    seen: Option<bool>,
    samples: Vec<f32>,
    /// the last measurement's median (ms)
    result: Option<f32>,
}

impl ProbeState {
    /// The measurement over once its time is up (whoever looks first: the
    /// stream may have stopped meanwhile): its figure, the median change. One
    /// that saw too few changes (the LiveView stopped) keeps the last figure.
    fn finish_if_due(&mut self, now: u64) {
        if self.until.is_some_and(|u| now >= u) {
            self.until = None;
            let mut v = std::mem::take(&mut self.samples);
            v.sort_by(f32::total_cmp);
            if v.len() >= 3 {
                self.result = Some(v[v.len() / 2]);
            }
        }
    }
}

/// The probe's clock (µs).
fn probe_us() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_micros() as u64
}

impl DisplayProbe {
    /// Measure for `secs` seconds, the square showing at `at` on the goggles'
    /// screen; the figure is the median of the changes seen. The last figure
    /// stays until this one replaces it.
    pub fn start(&self, secs: u64, at: (u32, u32)) {
        let mut s = self.s.lock().unwrap();
        *s = ProbeState { until: Some(probe_us() + secs * 1_000_000), at, result: s.result, ..Default::default() };
    }

    /// No measurement, no figure (a new stream: the last one's figure was not
    /// its own).
    pub fn clear(&self) {
        *self.s.lock().unwrap() = ProbeState::default();
    }

    /// The square's middle in a picture of the goggles' screen `w` pixels wide:
    /// the box to look at, (x0, y0, x1, y1).
    pub fn spot(&self, w: usize) -> (usize, usize, usize, usize) {
        let (x, y) = self.s.lock().unwrap().at;
        let k = |v: u32| v as usize * w / SCREEN_W as usize;
        let (m, q) = (MARK, MARK / 4);
        (k(x + q), k(y + q), k(x + m - q), k(y + m - q))
    }

    /// Measuring now?, and the last figure measured (ms; None: none yet, as
    /// long as the LiveView saw too few changes of the square).
    pub fn state(&self) -> (bool, Option<f32>) {
        let mut s = self.s.lock().unwrap();
        s.finish_if_due(probe_us());
        (s.until.is_some(), s.result)
    }

    /// The square for the picture about to be sent (white or not), composed
    /// `ago_us` before now (0: a picture sent again); None while not measuring.
    pub fn mark(&self, ago_us: u64) -> Option<bool> {
        let now = probe_us();
        let mut s = self.s.lock().unwrap();
        s.finish_if_due(now);
        s.until?;
        let composed = now.saturating_sub(ago_us);
        if s.sent.is_empty() {
            // the measurement's first picture: black
            s.flipped = now;
            s.sent.push_back((composed, false));
        } else if now - s.flipped >= FLIP_US {
            s.white = !s.white;
            s.flipped = now;
            let white = s.white;
            s.sent.push_back((composed, white));
            if s.sent.len() > 64 {
                s.sent.pop_front();
            }
        }
        Some(s.white)
    }

    /// A picture of the goggles' screen, shown `ago_us` before now, its corner
    /// square white or not.
    pub fn seen(&self, ago_us: i64, white: bool) {
        let shown = probe_us() as i64 - ago_us;
        let mut s = self.s.lock().unwrap();
        if s.until.is_none() || s.seen == Some(white) {
            return;
        }
        s.seen = Some(white);
        // the latest change to this colour sent before the screen showed it
        let change = s.sent.iter().rev().find(|(c, w)| *w == white && (*c as i64) <= shown).copied();
        if let Some((composed, _)) = change {
            let ms = (shown - composed as i64) as f32 / 1000.0;
            if ms < 1000.0 {
                s.samples.push(ms);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e2e_subtracts_half_the_control_round_trip() {
        let mut r = Rtt::new();
        // control round trip measured at 4 ms → return leg 2 ms
        r.on_ping(1, 0);
        r.on_pong(1, 4000);
        // composed at t=10 ms, echo back at t=50 ms → raw 40 ms, minus 2 ms = 38
        r.on_send(100, 10_000);
        r.on_display(100, 50_000);
        assert_eq!(r.ms(50_000), Some(38.0));
    }

    #[test]
    fn uses_the_shortest_control_round_trip() {
        let mut r = Rtt::new();
        r.on_ping(1, 0);
        r.on_pong(1, 10_000); // 10 ms (a hiccup)
        r.on_ping(2, 0);
        r.on_pong(2, 2_000); // 2 ms (the real one) → return leg 1 ms
        r.on_send(7, 0);
        r.on_display(7, 20_000); // 20 ms − 1 ms
        assert_eq!(r.ms(20_000), Some(19.0));
    }

    #[test]
    fn averages_over_a_window_and_expires() {
        let mut r = Rtt::new();
        r.on_send(1, 0);
        r.on_display(1, 20_000); // 20 ms
        r.on_send(2, 10_000);
        r.on_display(2, 40_000); // 30 ms
        assert_eq!(r.ms(40_000), Some(25.0), "mean of 20 and 30");
        // more than a second later, both samples have expired
        assert_eq!(r.ms(1_100_000), None);
    }

    #[test]
    fn unknown_or_out_of_order_seqs_are_ignored() {
        let mut r = Rtt::new();
        // display echo for a seq we never sent
        r.on_display(42, 10_000);
        assert_eq!(r.ms(10_000), None);
        // pong for a ping we never sent does not panic and sets no round trip
        r.on_pong(9, 5_000);
        r.on_send(1, 0);
        r.on_display(1, 10_000);
        assert_eq!(r.ms(10_000), Some(10.0), "no control sample yet → no subtraction");
    }

    #[test]
    fn the_screen_latency_pairs_each_change_seen_with_the_one_sent() {
        // the probe's clock past its first milliseconds ("5 ms ago" must exist)
        probe_us();
        std::thread::sleep(std::time::Duration::from_millis(10));
        let p = DisplayProbe::default();
        assert_eq!(p.mark(0), None); // not measuring
        p.start(30, (0, 0));
        // the first picture: black, composed 5 ms ago, seen on the goggles' screen now
        assert_eq!(p.mark(5_000), Some(false));
        p.seen(0, false);
        // 200 ms on: white, composed 3 ms ago, shown 1 ms ago
        std::thread::sleep(std::time::Duration::from_millis(210));
        assert_eq!(p.mark(3_000), Some(true));
        p.seen(1_000, true);
        // the same colour again: no new change
        p.seen(0, true);
        let s = p.s.lock().unwrap();
        assert_eq!(s.samples.len(), 2);
        assert!((4.5..8.0).contains(&s.samples[0]), "{:?}", s.samples);
        assert!((1.5..4.5).contains(&s.samples[1]), "{:?}", s.samples);
        drop(s);
        assert_eq!(p.state(), (true, None));
    }

    #[test]
    fn the_square_is_looked_for_where_it_shows() {
        let p = DisplayProbe::default();
        p.start(1, (40, 40));
        // its middle half, on the screen's own pixels and on a half-size picture
        assert_eq!(p.spot(1920), (56, 56, 88, 88));
        assert_eq!(p.spot(960), (28, 28, 44, 44));
        p.clear();
        assert_eq!(p.state(), (false, None));
    }

    #[test]
    fn a_new_measurement_keeps_the_last_figure_until_it_has_its_own() {
        let p = DisplayProbe::default();
        p.s.lock().unwrap().result = Some(40.0);
        // measuring again: the last figure still shows
        p.start(30, (0, 0));
        assert_eq!(p.state(), (true, Some(40.0)));
        // over with too few changes seen (the LiveView stopped): kept
        p.s.lock().unwrap().until = Some(0);
        assert_eq!(p.state(), (false, Some(40.0)));
        // over with enough: replaced by its median
        p.start(30, (0, 0));
        {
            let mut s = p.s.lock().unwrap();
            s.samples = vec![30.0, 10.0, 20.0];
            s.until = Some(0);
        }
        assert_eq!(p.state(), (false, Some(20.0)));
    }
}
