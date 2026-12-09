// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Release of spectra to the waterfall at a regular cadence.
//!
//! Spectra that arrive in bursts or with jitter are put in a FIFO queue and
//! given to the waterfall on a free-running time grid with a spacing of one
//! waterfall update period. A spectrum that is ready before its slot on the
//! grid is held until the slot. A spectrum that is ready after its slot is
//! released immediately, but it is timestamped with the time of its slot so
//! that the waterfall's smooth scrolling treats it as if it had been on time.
//! If it is too late for that, which is more than a set fraction of a period
//! after its slot, the grid is anchored again at its release time. There is no
//! pre-filling and no added delay for spectra that are on time or late.

use maia_wasm::waterfall::Waterfall;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// Default for how late a spectrum can be, as a fraction of the update period,
/// before the grid is anchored again at the time of its release.
pub const DEFAULT_REANCHOR_FRACTION: f64 = 0.25;

/// Free-running time grid that decides when to release spectra.
///
/// All times are in milliseconds on the same time base.
#[derive(Debug, Clone)]
pub struct Cadence {
    /// Time of the next slot on the grid
    due: f64,
    /// Lateness, in periods, beyond which the grid is anchored again
    reanchor_fraction: f64,
}

impl Cadence {
    /// Creates a cadence that will anchor its grid to the first release.
    ///
    /// A spectrum that is ready later than `reanchor_fraction` of a period
    /// after its slot is released at its own time instead of being treated as
    /// late for its slot. The grid then continues from there. A producer whose
    /// rate is slightly different from the update rate falls further behind
    /// the grid with every spectrum, so a smaller fraction keeps the error in
    /// the timestamps smaller, at the cost of the grid following the arrivals
    /// more closely. A fraction of 0 timestamps late spectra with their
    /// release time, and a fraction of 1 allows a full period of lateness.
    /// Negative and non-finite values are taken as 0.
    pub fn new(reanchor_fraction: f64) -> Self {
        Self {
            due: f64::NEG_INFINITY,
            reanchor_fraction: if reanchor_fraction.is_finite() {
                reanchor_fraction.max(0.0)
            } else {
                0.0
            },
        }
    }

    /// Forgets the grid so that it is anchored again at the next release.
    pub fn reset(&mut self) {
        self.due = f64::NEG_INFINITY;
    }

    /// Asks whether a spectrum that is ready may be released at time `now`.
    ///
    /// `period` is the spacing of the grid. Returns the timestamp to give the
    /// released spectrum, or `None` if it has to wait for its slot. A release
    /// moves the grid on by exactly one period.
    ///
    /// The timestamp is the time of the slot, which is not after `now`, except
    /// when `now` is more than the re-anchor fraction of a period after the
    /// slot (such as when the first spectrum arrives, after a stall, after the
    /// period was changed, or when the producer rate does not match). Then the
    /// grid is anchored again at `now` instead of trying to catch up.
    pub fn poll(&mut self, now: f64, period: f64) -> Option<f64> {
        if now < self.due {
            return None;
        }
        if now - self.due > self.reanchor_fraction * period {
            self.due = now;
        }
        let timestamp = self.due;
        self.due += period;
        Some(timestamp)
    }
}

/// Length of a window over which the arrival rate of spectra is measured, in ms.
const RATE_WINDOW_MS: f64 = 10_000.0;
/// A gap between spectra longer than this, in ms, such as a pause, starts the
/// measurement over so that it only covers spectra that were being produced.
const RATE_GAP_MS: f64 = 3_000.0;
/// How far the measured rate may be from the update rate, as a fraction of it,
/// before it is reported as a mismatch.
const RATE_TOLERANCE: f64 = 0.02;

/// Measures the rate at which spectra are produced, by counting the spectra that
/// arrive in windows of [`RATE_WINDOW_MS`].
///
/// Counting over a window is correct when spectra come in bursts, since a burst
/// falls within whichever window contains it, and the average over the window is
/// the rate. Spectra that are dropped make a window read low, so they are
/// reflected in the measured rate.
///
/// The first window after the measurement starts, or after a pause, is
/// discarded, because it may begin partway through the producer's output and so
/// would count too few spectra.
#[derive(Debug, Clone, Default)]
pub struct RateMonitor {
    /// Arrival time of the most recent spectrum, if there was one
    last_arrival: Option<f64>,
    /// Start of the current window, in ms, if one is open
    window_start: Option<f64>,
    /// Spectra counted in the current window
    count: usize,
    /// Whether the current window is the first after starting, and so is discarded
    discard: bool,
}

impl RateMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts the measurement over.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Records the arrival of a spectrum at time `now` (ms).
    ///
    /// Returns the measured rate in Hz at the end of each window that is not
    /// discarded. `period` is the expected spacing of spectra in ms, which
    /// only sets how long a gap means a pause.
    pub fn record(&mut self, now: f64, period: f64) -> Option<f64> {
        let gap = self.last_arrival.map(|last| now - last);
        self.last_arrival = Some(now);
        if gap.is_some_and(|gap| gap > RATE_GAP_MS.max(5.0 * period)) {
            // A pause: the spectra before and after it are not one measurement
            self.reset();
            self.last_arrival = Some(now);
        }
        let Some(start) = self.window_start else {
            self.window_start = Some(now);
            self.count = 1;
            self.discard = true;
            return None;
        };
        if now - start >= RATE_WINDOW_MS {
            // Close the window at its end, so that its length is exact
            let rate_hz = if self.discard {
                None
            } else {
                Some(self.count as f64 * 1000.0 / RATE_WINDOW_MS)
            };
            self.window_start = Some(now);
            self.count = 1;
            self.discard = false;
            return rate_hz;
        }
        self.count += 1;
        None
    }
}

/// Returns whether a measured rate differs from the update rate by more than the
/// tolerance. Both rates are in Hz.
pub fn rate_mismatch(measured_hz: f64, update_rate_hz: f64) -> bool {
    (measured_hz / update_rate_hz - 1.0).abs() > RATE_TOLERANCE
}

/// Queue that gives spectra to the waterfall at the waterfall update rate.
///
/// If there is no update rate, spectra are given to the waterfall as soon as
/// they are added. The animation frame callback that releases held spectra is
/// only scheduled while there are spectra in the queue, and it is cancelled
/// when the last `Throttle` is dropped.
#[derive(Clone)]
pub struct Throttle {
    inner: Rc<Inner>,
}

/// Receives a notice for the user, as a kind (`"info"`, `"warning"` or `"error"`)
/// and a message.
pub type Notifier = Box<dyn Fn(&str, &str)>;

struct Inner {
    waterfall: Rc<RefCell<Waterfall>>,
    notify: Notifier,
    window: Rc<web_sys::Window>,
    performance: web_sys::Performance,
    queue: RefCell<VecDeque<js_sys::Float32Array>>,
    /// Number of spectra that the queue holds before dropping the oldest
    capacity: usize,
    /// Spacing of the grid, or `None` for no throttling
    period_ms: Cell<Option<f64>>,
    cadence: RefCell<Cadence>,
    /// Measures the rate that spectra arrive at, to warn when it is not the
    /// update rate
    monitor: RefCell<RateMonitor>,
    /// Whether a rate mismatch has been reported and not yet cleared
    rate_warned: Cell<bool>,
    /// Pending animation frame request, if any
    frame_id: Cell<Option<i32>>,
    // This holds only a weak reference to `Inner`, so no reference cycle is
    // made and the closure is freed along with `Inner`.
    onframe: Closure<dyn Fn(f64)>,
}

impl Throttle {
    /// Creates a throttle for `waterfall` that has no update rate.
    ///
    /// The queue holds at most `capacity` spectra (at least 1). When it is
    /// full, adding a spectrum drops the oldest one. A spectrum that is ready
    /// more than `reanchor_fraction` of an update period after its slot on the
    /// grid is released at its own time instead (see
    /// [`DEFAULT_REANCHOR_FRACTION`] and [`Cadence::new`]).
    pub fn new(
        window: Rc<web_sys::Window>,
        waterfall: Rc<RefCell<Waterfall>>,
        notify: Notifier,
        capacity: usize,
        reanchor_fraction: f64,
    ) -> Result<Self, JsValue> {
        let performance = window.performance().ok_or("unable to get performance")?;
        let inner = Rc::new_cyclic(|weak: &Weak<Inner>| {
            let weak = weak.clone();
            Inner {
                waterfall,
                notify,
                window,
                performance,
                queue: RefCell::new(VecDeque::new()),
                capacity: capacity.max(1),
                period_ms: Cell::new(None),
                cadence: RefCell::new(Cadence::new(reanchor_fraction)),
                monitor: RefCell::new(RateMonitor::new()),
                rate_warned: Cell::new(false),
                frame_id: Cell::new(None),
                onframe: Closure::new(move |_: f64| {
                    if let Some(inner) = weak.upgrade() {
                        inner.frame_id.set(None);
                        inner.pump();
                    }
                }),
            }
        });
        Ok(Self { inner })
    }

    /// Adds a spectrum to the queue, releasing it right away if it is due.
    pub fn push(&self, spectrum_linear: js_sys::Float32Array) {
        self.inner.check_arrival_rate();
        {
            let mut queue = self.inner.queue.borrow_mut();
            if queue.len() >= self.inner.capacity {
                queue.pop_front();
            }
            queue.push_back(spectrum_linear);
        }
        self.inner.pump();
    }

    /// Sets the rate in Hz at which spectra are released.
    ///
    /// `None`, or a rate that is not positive and finite, stops the throttling
    /// and releases everything in the queue. Otherwise the grid is anchored
    /// again at the next release.
    pub fn set_rate_hz(&self, rate_hz: Option<f32>) {
        let period_ms = rate_hz
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .map(|rate| 1000.0 / f64::from(rate));
        self.inner.period_ms.set(period_ms);
        self.inner.cadence.borrow_mut().reset();
        self.inner.monitor.borrow_mut().reset();
        self.inner.rate_warned.set(false);
        self.inner.pump();
    }

    /// Returns the number of spectra waiting in the queue.
    pub fn queued(&self) -> usize {
        self.inner.queue.borrow().len()
    }
}

impl Inner {
    /// Records a spectrum arriving and warns if spectra are not arriving at the
    /// update rate, since the display will not scroll smoothly then.
    ///
    /// The warning is given once when a mismatch is found, and again only after
    /// the rates have matched in between.
    fn check_arrival_rate(&self) {
        let Some(period) = self.period_ms.get() else {
            return;
        };
        let Some(measured_hz) = self
            .monitor
            .borrow_mut()
            .record(self.performance.now(), period)
        else {
            return;
        };
        let update_rate_hz = 1000.0 / period;
        if !rate_mismatch(measured_hz, update_rate_hz) {
            self.rate_warned.set(false);
        } else if !self.rate_warned.replace(true) {
            // Not called while a borrow is held, so the notice can be handled by
            // code that uses the waterfall
            let message = format!(
                "Spectra are arriving at an average of {measured_hz:.2} Hz, but the \
                 waterfall update rate is {update_rate_hz:.2} Hz. The display may not \
                 scroll smoothly. Set the update rate to the rate that spectra are \
                 really produced at, or correct the timing of the producer."
            );
            (self.notify)("warning", &message);
        }
    }

    /// Releases every spectrum that is due and schedules a frame for the rest.
    fn pump(&self) {
        let Some(period) = self.period_ms.get() else {
            self.flush();
            return;
        };
        let now = self.performance.now();
        loop {
            if self.queue.borrow().is_empty() {
                break;
            }
            let Some(timestamp) = self.cadence.borrow_mut().poll(now, period) else {
                break;
            };
            // The borrow of the queue has to end before putting to the
            // waterfall, which is not expected to use it, but keeps this
            // safe against changes.
            let spectrum = self.queue.borrow_mut().pop_front();
            if let Some(spectrum) = spectrum {
                self.waterfall
                    .borrow_mut()
                    .put_waterfall_spectrum_at(&spectrum, timestamp);
            }
        }
        if !self.queue.borrow().is_empty() && self.frame_id.get().is_none() {
            match self
                .window
                .request_animation_frame(self.onframe.as_ref().unchecked_ref())
            {
                Ok(id) => self.frame_id.set(Some(id)),
                Err(e) => web_sys::console::error_1(&e),
            }
        }
    }

    /// Releases everything in the queue, in order, as of now.
    fn flush(&self) {
        if let Some(id) = self.frame_id.take() {
            let _ = self.window.cancel_animation_frame(id);
        }
        let now = self.performance.now();
        loop {
            let spectrum = self.queue.borrow_mut().pop_front();
            let Some(spectrum) = spectrum else {
                break;
            };
            self.waterfall
                .borrow_mut()
                .put_waterfall_spectrum_at(&spectrum, now);
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(id) = self.frame_id.take() {
            let _ = self.window.cancel_animation_frame(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Cadence, DEFAULT_REANCHOR_FRACTION, RateMonitor, rate_mismatch};

    const PERIOD: f64 = 100.0;

    /// Offers spectra that arrive at the given times (ms, ascending) once per
    /// millisecond until all are released. Returns (release time, timestamp)
    /// for each spectrum.
    fn simulate(arrivals: &[f64], period: f64, reanchor_fraction: f64) -> Vec<(f64, f64)> {
        let mut cadence = Cadence::new(reanchor_fraction);
        let mut next_arrival = 0;
        let mut queued = 0;
        let mut released = Vec::new();
        let mut now = arrivals[0];
        while released.len() < arrivals.len() {
            while next_arrival < arrivals.len() && arrivals[next_arrival] <= now {
                next_arrival += 1;
                queued += 1;
            }
            while queued > 0 {
                match cadence.poll(now, period) {
                    Some(timestamp) => {
                        queued -= 1;
                        released.push((now, timestamp));
                    }
                    None => break,
                }
            }
            now += 1.0;
            assert!(now < 1e6, "spectra were never released");
        }
        released
    }

    fn release_times(released: &[(f64, f64)]) -> Vec<f64> {
        released.iter().map(|r| r.0).collect()
    }

    fn timestamps(released: &[(f64, f64)]) -> Vec<f64> {
        released.iter().map(|r| r.1).collect()
    }

    #[test]
    fn on_time_spectra_pass_through() {
        let released = simulate(&[0.0, 100.0, 200.0, 300.0], PERIOD, DEFAULT_REANCHOR_FRACTION);
        assert_eq!(release_times(&released), [0.0, 100.0, 200.0, 300.0]);
        assert_eq!(timestamps(&released), [0.0, 100.0, 200.0, 300.0]);
    }

    #[test]
    fn early_spectra_wait_and_slightly_late_ones_do_not() {
        // Spectrum 2 is early, 3 is 20 ms late (within the 25 ms allowed),
        // 4 is early for its slot, and 5 is on time
        let released = simulate(
            &[0.0, 80.0, 220.0, 225.0, 400.0],
            PERIOD,
            DEFAULT_REANCHOR_FRACTION,
        );
        assert_eq!(release_times(&released), [0.0, 100.0, 220.0, 300.0, 400.0]);
        // The late spectrum gets the time of its slot instead of when it arrived
        assert_eq!(timestamps(&released), [0.0, 100.0, 200.0, 300.0, 400.0]);
    }

    #[test]
    fn burst_is_spread_over_the_grid() {
        let released = simulate(&[0.0; 5], PERIOD, DEFAULT_REANCHOR_FRACTION);
        assert_eq!(release_times(&released), [0.0, 100.0, 200.0, 300.0, 400.0]);
        assert_eq!(timestamps(&released), [0.0, 100.0, 200.0, 300.0, 400.0]);
    }

    #[test]
    fn lateness_beyond_the_fraction_anchors_the_grid_again() {
        // Spectrum 2 is 40 ms after its slot, which is more than 25 ms, so it
        // keeps its own time and the grid continues from there
        let released = simulate(&[0.0, 140.0, 150.0], PERIOD, DEFAULT_REANCHOR_FRACTION);
        assert_eq!(release_times(&released), [0.0, 140.0, 240.0]);
        assert_eq!(timestamps(&released), [0.0, 140.0, 240.0]);
    }

    #[test]
    fn lateness_exactly_at_the_fraction_is_still_on_the_grid() {
        let released = simulate(&[0.0, 125.0], PERIOD, DEFAULT_REANCHOR_FRACTION);
        assert_eq!(timestamps(&released), [0.0, 100.0]);
    }

    #[test]
    fn backlog_after_a_stall_is_not_released_as_a_burst() {
        let mut arrivals = vec![0.0];
        arrivals.extend([1000.0; 4]);
        let released = simulate(&arrivals, PERIOD, DEFAULT_REANCHOR_FRACTION);
        assert_eq!(
            release_times(&released),
            [0.0, 1000.0, 1100.0, 1200.0, 1300.0]
        );
        assert_eq!(timestamps(&released), release_times(&released));
    }

    #[test]
    fn spacing_has_no_drift() {
        // A period that is not a whole number of milliseconds
        let period = 1000.0 / 30.0;
        let arrivals = vec![0.0; 301];
        let released = simulate(&arrivals, period, DEFAULT_REANCHOR_FRACTION);
        let last = released.last().unwrap().1;
        assert!((last - 300.0 * period).abs() < 1e-6, "{last}");
        for pair in released.windows(2) {
            assert!((pair[1].1 - pair[0].1 - period).abs() < 1e-6);
        }
    }

    #[test]
    fn timestamps_are_never_in_the_future() {
        let arrivals: Vec<f64> = (0..200).map(|n| f64::from(n) * 87.0 % 5000.0).collect();
        let mut sorted = arrivals.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for fraction in [0.0, DEFAULT_REANCHOR_FRACTION, 1.0] {
            for (release, timestamp) in simulate(&sorted, PERIOD, fraction) {
                assert!(timestamp <= release);
            }
        }
    }

    #[test]
    fn timestamp_error_stays_within_the_fraction() {
        // A producer that is 3.7% slower than the update rate falls behind the
        // grid with every spectrum
        let arrivals: Vec<f64> = (0..600).map(|n| f64::from(n) * 103.7).collect();
        for fraction in [0.0, 0.1, DEFAULT_REANCHOR_FRACTION, 1.0] {
            for (release, timestamp) in simulate(&arrivals, PERIOD, fraction) {
                assert!(
                    release - timestamp <= fraction * PERIOD + 1e-9,
                    "fraction {fraction}: {release} {timestamp}"
                );
            }
        }
    }

    #[test]
    fn fraction_of_zero_timestamps_late_spectra_when_released() {
        let released = simulate(&[0.0, 130.0], PERIOD, 0.0);
        assert_eq!(timestamps(&released), [0.0, 130.0]);
        // Early spectra still wait for the grid
        let released = simulate(&[0.0, 60.0], PERIOD, 0.0);
        assert_eq!(release_times(&released), [0.0, 100.0]);
    }

    #[test]
    fn fraction_of_one_allows_a_full_period_of_lateness() {
        let released = simulate(&[0.0, 190.0], PERIOD, 1.0);
        assert_eq!(timestamps(&released), [0.0, 100.0]);
        let released = simulate(&[0.0, 210.0], PERIOD, 1.0);
        assert_eq!(timestamps(&released), [0.0, 210.0]);
    }

    #[test]
    fn invalid_fractions_are_taken_as_zero() {
        for fraction in [-1.0, f64::NAN, f64::NEG_INFINITY, f64::INFINITY] {
            let released = simulate(&[0.0, 130.0], PERIOD, fraction);
            assert_eq!(timestamps(&released), [0.0, 130.0], "{fraction}");
        }
    }

    #[test]
    fn reset_anchors_the_grid_again() {
        let mut cadence = Cadence::new(DEFAULT_REANCHOR_FRACTION);
        assert_eq!(cadence.poll(0.0, 100.0), Some(0.0));
        assert_eq!(cadence.poll(10.0, 100.0), None);
        cadence.reset();
        assert_eq!(cadence.poll(10.0, 50.0), Some(10.0));
        assert_eq!(cadence.poll(20.0, 50.0), None);
        assert_eq!(cadence.poll(60.0, 50.0), Some(60.0));
    }

    /// Feeds arrival times to a monitor and returns every rate that it measures.
    fn measure(arrivals: &[f64], period: f64) -> Vec<f64> {
        let mut monitor = RateMonitor::new();
        arrivals
            .iter()
            .filter_map(|&t| monitor.record(t, period))
            .collect()
    }

    fn steady(rate: f64, seconds: f64) -> Vec<f64> {
        (0..(seconds * rate) as usize).map(|n| n as f64 * 1000.0 / rate).collect()
    }

    #[test]
    fn monitor_measures_the_rate_of_steady_spectra() {
        for rate in [10.0, 9.64, 10.25, 2.0] {
            let rates = measure(&steady(rate, 60.0), 1000.0 / rate);
            assert!(rates.len() >= 4, "{rate}: {rates:?}");
            for r in rates {
                assert!((r - rate).abs() < 0.02 * rate, "{rate}: {r}");
            }
        }
    }

    #[test]
    fn monitor_measures_bursts_by_their_average_rate() {
        // Ten spectra at once, once a second, for a 10 Hz average
        let arrivals: Vec<f64> = (0..600)
            .map(|n| f64::from(n / 10) * 1000.0 + f64::from(n % 10) * 0.5)
            .collect();
        let rates = measure(&arrivals, 100.0);
        assert!(rates.len() >= 4);
        for r in rates {
            assert!((r - 10.0).abs() < 1e-9, "{r}");
        }
    }

    #[test]
    fn monitor_measures_bursts_of_any_length_that_fill_the_period() {
        // Bursts of 5 every half second, and of 20 every two seconds, both 10 Hz
        for (burst, spacing_ms) in [(5usize, 500.0), (20usize, 2000.0)] {
            let arrivals: Vec<f64> = (0..(60_000.0 / spacing_ms) as usize)
                .flat_map(|b| (0..burst).map(move |k| b as f64 * spacing_ms + k as f64 * 0.2))
                .collect();
            let rates = measure(&arrivals, 100.0);
            assert!(rates.len() >= 4, "{burst}: {rates:?}");
            for r in rates {
                assert!((r - 10.0).abs() < 1e-9, "{burst}: {r}");
            }
        }
    }

    #[test]
    fn monitor_is_not_fooled_by_jitter() {
        // Jitter of +-20 ms around 10 Hz
        let jittered: Vec<f64> = (0..1000)
            .map(|n| f64::from(n) * 100.0 + if n % 2 == 0 { 20.0 } else { -20.0 })
            .collect();
        for r in measure(&jittered, 100.0) {
            assert!((r - 10.0).abs() < 0.1, "{r}");
        }
    }

    #[test]
    fn monitor_discards_the_first_window_after_starting() {
        // Starting partway through the producer's spectra makes the first window count too few,
        // so it is not reported. The next window is steady and is reported.
        let mut arrivals = steady(10.0, 30.0);
        for t in arrivals.iter_mut() {
            *t += 5_000.0; // producer was already running, first arrival at 5 s
        }
        let rates = measure(&arrivals, 100.0);
        assert!(!rates.is_empty());
        for r in rates {
            assert!((r - 10.0).abs() < 0.1, "{r}");
        }
    }

    #[test]
    fn monitor_reports_dropped_spectra_as_a_lower_rate() {
        // One spectrum in ten is dropped, which the window count sees as 9 Hz
        let arrivals: Vec<f64> = (0..1200).filter(|n| n % 10 != 9).map(|n| f64::from(n) * 100.0).collect();
        let rates = measure(&arrivals, 100.0);
        assert!(!rates.is_empty());
        for r in rates {
            assert!((r - 9.0).abs() < 0.1, "{r}");
        }
    }

    #[test]
    fn monitor_starts_over_after_a_pause() {
        // 5 s at 10 Hz, a 20 s pause, then 30 s at 10 Hz. The pause is not measured as
        // slow production, and the part after it is measured from its own start.
        let mut arrivals: Vec<f64> = steady(10.0, 5.0);
        arrivals.extend(steady(10.0, 30.0).into_iter().map(|t| 25_000.0 + t));
        let rates = measure(&arrivals, 100.0);
        assert!(!rates.is_empty());
        for r in rates {
            assert!((r - 10.0).abs() < 0.1, "{r}");
        }
    }

    #[test]
    fn monitor_reset_discards_the_window() {
        let mut monitor = RateMonitor::new();
        for n in 0..90 {
            assert_eq!(monitor.record(f64::from(n) * 100.0, 100.0), None);
        }
        monitor.reset();
        for n in 0..90 {
            assert_eq!(monitor.record(10_000.0 + f64::from(n) * 100.0, 100.0), None);
        }
    }

    #[test]
    fn mismatch_is_judged_against_the_tolerance() {
        assert!(!rate_mismatch(10.0, 10.0));
        assert!(!rate_mismatch(9.85, 10.0));
        assert!(!rate_mismatch(10.15, 10.0));
        assert!(rate_mismatch(9.75, 10.0));
        assert!(rate_mismatch(10.25, 10.0));
        // The 9.64 Hz demo producer that was told 10 Hz, which caused stuttering
        assert!(rate_mismatch(9.641, 10.0));
    }
}
