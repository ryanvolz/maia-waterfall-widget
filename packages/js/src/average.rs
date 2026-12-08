// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Running average of the most recent spectra.

use itertools::{izip, repeat_n};

/// Running average over a window of the most recent linear power spectra.
///
/// The window is a ring buffer of the last `n_time` spectra, along with their
/// sum, so that adding a spectrum does not need to sum the whole window again.
#[derive(Clone)]
pub struct SpectrumAverage {
    pub n_freq: usize,
    pub n_time: usize,
    history: Vec<f32>,
    current_index: usize,
    current_count: usize,
    current_sum: Vec<f32>,
}

impl SpectrumAverage {
    pub fn new(n_freq: usize, n_time: usize) -> Self {
        Self {
            n_freq: n_freq,
            n_time: n_time,
            history: vec![0.0; n_freq * n_time],
            current_index: (n_time - 1),
            current_count: 0,
            current_sum: vec![0.0; n_freq],
        }
    }

    fn reset(&mut self) {
        self.current_index = self.n_time - 1;
        self.current_count = 0;
        // Store 1 more spectrum in the history that is not included in the sum
        // so
        self.history.resize(self.n_freq * self.n_time, 0.0);
        self.current_sum.clear();
        self.current_sum.resize(self.n_freq, 0.0);
    }

    pub fn set_averaging_count(&mut self, n_time: usize) -> Result<(), &str> {
        if n_time <= 0 {
            return Err("Averaging count must be > 0");
        } else if n_time == self.n_time {
            return Ok(());
        } else if n_time == 1 {
            // Special case where we're not doing any averaging, so we can reset
            self.n_time = n_time;
            self.reset();
        } else if n_time > self.n_time {
            // Reserve the extra space
            let n_added = n_time - self.n_time;
            self.history.reserve(n_added);
            // Insert zeros into history after current_index
            let next_index = (self.current_index + 1) % n_time;
            self.history.splice(
                next_index * self.n_freq..next_index * self.n_freq,
                repeat_n(0.0, n_added * self.n_freq),
            );
            // If we expanded the history before current_index (only when next_index == 0)
            // then shift current_index to account for that
            if next_index == 0 {
                self.current_index += n_added;
            }
            self.n_time = n_time;
        } else {
            let mut n_removed = self.n_time - n_time;
            let mut next_index = (self.current_index + 1) % self.n_time;
            while n_removed > 0 {
                let end_index = std::cmp::min(next_index + n_removed, self.n_time);
                let removed: Vec<_> = self
                    .history
                    .drain(next_index * self.n_freq..end_index * self.n_freq)
                    .collect();
                let just_removed = end_index - next_index;
                n_removed -= just_removed;
                // Subtract removed data from the sum
                for i_rem in 0..just_removed {
                    let current_slice = &removed[i_rem * self.n_freq..(i_rem + 1) * self.n_freq];
                    for (x_sum, x_old) in izip!(self.current_sum.iter_mut(), current_slice.iter()) {
                        *x_sum = *x_sum - *x_old;
                    }
                }
                // If we removed from the beginning of the vector, shift current_index
                // to account for that
                if next_index == 0 {
                    self.current_index -= just_removed;
                }
                // Either we remove from beginning for next loop, or we're done
                next_index = 0;
            }
            self.n_time = n_time;
            self.current_count = std::cmp::min(self.current_count, self.n_time);
        }
        Ok(())
    }

    pub fn add_spectrum(&mut self, spectrum_linear: &[f32]) -> Vec<f32> {
        let n_freq = spectrum_linear.len();
        if n_freq != self.n_freq {
            // Incoming array has incompatible shape with current history, so
            // update the shape and reset the stored history
            self.n_freq = n_freq;
            self.reset();
        }

        // Get slice of history where we will be storing incoming array (and subtracting old values)
        self.current_index = (self.current_index + 1) % self.n_time;
        let current_slice = &mut self.history
            [self.current_index * self.n_freq..(self.current_index + 1) * self.n_freq];

        // Update the current sum: sum = sum + new - old
        // and store the new values into the history
        for (x_sum, x_new, x_old) in izip!(
            self.current_sum.iter_mut(),
            spectrum_linear.iter(),
            current_slice.iter_mut()
        ) {
            if self.current_count == self.n_time {
                *x_sum = *x_sum - *x_old;
            }
            *x_sum = *x_sum + *x_new;
            *x_old = *x_new;
        }

        // Update the count of how many spectra the sum contains
        if self.current_count < self.n_time {
            self.current_count += 1;
        }

        self.get_average()
    }

    fn get_average(&self) -> Vec<f32> {
        self.current_sum
            .iter()
            .map(|x| x / (self.current_count as f32))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::SpectrumAverage;
    use std::collections::VecDeque;

    /// Straightforward model of the average of the last `n_time` spectra
    struct Model {
        n_time: usize,
        window: VecDeque<Vec<f32>>,
    }

    impl Model {
        fn new(n_time: usize) -> Self {
            Self {
                n_time,
                window: VecDeque::new(),
            }
        }

        fn set_averaging_count(&mut self, n_time: usize) {
            if n_time == 1 && self.n_time != 1 {
                // Going to no averaging starts over instead of keeping the last spectrum
                self.window.clear();
            }
            self.n_time = n_time;
            while self.window.len() > n_time {
                self.window.pop_front();
            }
        }

        fn add_spectrum(&mut self, spectrum: &[f32]) -> Vec<f32> {
            self.window.push_back(spectrum.to_vec());
            self.set_averaging_count(self.n_time);
            let n = self.window.len() as f32;
            (0..spectrum.len())
                .map(|i| self.window.iter().map(|s| s[i]).sum::<f32>() / n)
                .collect()
        }
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-4 * y.abs().max(1.0))
    }

    /// Small whole numbers, so the sums are exact and only the division rounds
    fn spectrum(seed: usize, n_freq: usize) -> Vec<f32> {
        (0..n_freq)
            .map(|i| ((seed * 7 + i * 3 + seed * i) % 13) as f32 + 1.0)
            .collect()
    }

    #[test]
    fn averaging_count_of_one_passes_spectra_through() {
        let mut average = SpectrumAverage::new(4, 1);
        for seed in 0..5 {
            let x = spectrum(seed, 4);
            assert_eq!(average.add_spectrum(&x), x);
        }
    }

    #[test]
    fn average_ramps_up_then_slides_over_the_window() {
        let mut average = SpectrumAverage::new(3, 4);
        let mut model = Model::new(4);
        for seed in 0..12 {
            let x = spectrum(seed, 3);
            let got = average.add_spectrum(&x);
            let want = model.add_spectrum(&x);
            assert!(close(&got, &want), "step {seed}: {got:?} != {want:?}");
        }
    }

    #[test]
    fn growing_the_window_keeps_the_history() {
        // Grow at every position of the ring buffer, including when it has wrapped
        for steps_before in 0..14 {
            let mut average = SpectrumAverage::new(3, 4);
            let mut model = Model::new(4);
            for seed in 0..steps_before {
                let x = spectrum(seed, 3);
                average.add_spectrum(&x);
                model.add_spectrum(&x);
            }
            average.set_averaging_count(7).unwrap();
            model.set_averaging_count(7);
            for seed in 100..120 {
                let x = spectrum(seed, 3);
                let got = average.add_spectrum(&x);
                let want = model.add_spectrum(&x);
                assert!(close(&got, &want), "grow after {steps_before}, step {seed}: {got:?} != {want:?}");
            }
        }
    }

    #[test]
    fn shrinking_the_window_drops_the_oldest_spectra() {
        for steps_before in 0..14 {
            for new_count in 2..6 {
                let mut average = SpectrumAverage::new(3, 6);
                let mut model = Model::new(6);
                for seed in 0..steps_before {
                    let x = spectrum(seed, 3);
                    average.add_spectrum(&x);
                    model.add_spectrum(&x);
                }
                average.set_averaging_count(new_count).unwrap();
                model.set_averaging_count(new_count);
                for seed in 100..120 {
                    let x = spectrum(seed, 3);
                    let got = average.add_spectrum(&x);
                    let want = model.add_spectrum(&x);
                    assert!(
                        close(&got, &want),
                        "shrink to {new_count} after {steps_before}, step {seed}: {got:?} != {want:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn shrinking_to_one_starts_over() {
        let mut average = SpectrumAverage::new(3, 5);
        for seed in 0..8 {
            average.add_spectrum(&spectrum(seed, 3));
        }
        average.set_averaging_count(1).unwrap();
        let x = spectrum(50, 3);
        assert_eq!(average.add_spectrum(&x), x);
    }

    #[test]
    fn random_changes_of_the_averaging_count_match_the_model() {
        // A deterministic pseudo-random mix of adding spectra and changing the count
        let mut state = 12345u32;
        let mut next = move |n: u32| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 16) % n
        };
        let mut average = SpectrumAverage::new(5, 3);
        let mut model = Model::new(3);
        for step in 0..2000 {
            if next(8) == 0 {
                let count = 1 + next(9) as usize;
                average.set_averaging_count(count).unwrap();
                model.set_averaging_count(count);
            } else {
                let x = spectrum(step, 5);
                let got = average.add_spectrum(&x);
                let want = model.add_spectrum(&x);
                assert!(close(&got, &want), "step {step}: {got:?} != {want:?}");
            }
        }
    }

    #[test]
    fn setting_the_same_count_changes_nothing_and_zero_is_refused() {
        let mut average = SpectrumAverage::new(3, 4);
        for seed in 0..6 {
            average.add_spectrum(&spectrum(seed, 3));
        }
        assert!(average.set_averaging_count(0).is_err());
        assert_eq!(average.n_time, 4);
        average.set_averaging_count(4).unwrap();
        assert_eq!(average.n_time, 4);
    }

    #[test]
    fn a_new_number_of_frequency_samples_starts_over() {
        let mut average = SpectrumAverage::new(3, 4);
        for seed in 0..6 {
            average.add_spectrum(&spectrum(seed, 3));
        }
        let x = spectrum(9, 5);
        let got = average.add_spectrum(&x);
        assert_eq!(average.n_freq, 5);
        assert_eq!(got, x);
        let y = spectrum(10, 5);
        let got = average.add_spectrum(&y);
        let want: Vec<f32> = x.iter().zip(&y).map(|(a, b)| (a + b) / 2.0).collect();
        assert!(close(&got, &want), "{got:?} != {want:?}");
    }
}
