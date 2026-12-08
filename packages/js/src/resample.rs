// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Resampling of spectra to the number of frequency samples of the waterfall.

/// Resamples a linear power spectrum to `num_samples` samples.
///
/// This is Fourier resampling like `scipy.signal.resample` (without windowing),
/// except that it is done on the logarithm of the spectrum so that the values
/// are interpolated in the space in which the spectrum is viewed, and so that
/// the result is always positive.
pub fn resample_spectrum(spectrum_linear: &[f32], num_samples: usize) -> Result<Vec<f32>, String> {
    // Fourier resampling a la scipy.signal.resample (without windowing)
    let n_x = spectrum_linear.len();

    if n_x == num_samples {
        return Ok(spectrum_linear.to_vec());
    }

    let mut planner = realfft::RealFftPlanner::<f32>::new();
    let rfft = planner.plan_fft_forward(n_x);
    let irfft = planner.plan_fft_inverse(num_samples);
    let mut x = spectrum_linear.to_vec();
    // common vec for referencing result of forward FFT and input to inverse FFT
    // using their corresponding complex output/input lengths
    let mut y_vec = if n_x > num_samples {
        rfft.make_output_vec()
    } else {
        // make_input_vec() initializes with zeros, so it will contain forward result
        // zero-padded for use in the inverse real FFT
        irfft.make_input_vec()
    };
    let mut x_r = irfft.make_output_vec();

    // first convert with ln so all reals are valid instead of just positive values
    // (and thus interpolate in the space on which the spectrum will be viewed)
    for el in x.iter_mut() {
        *el = el.ln();
    }

    match rfft.process(&mut x, &mut y_vec[..rfft.complex_len()]) {
        Err(ffterr) => return Err(ffterr.to_string()),
        Ok(val) => val,
    }
    // account for unpaired bin at m / 2
    let m = std::cmp::min(num_samples, n_x);
    if (m % 2) == 0 {
        if num_samples < n_x {
            // sample at bin m / 2 must also have imaginary part == 0 since it must
            // be its own complex conjugate to satisfy symmetry
            y_vec[m / 2] = y_vec[m / 2] + y_vec[m / 2].conj();
        } else {
            y_vec[m / 2] = 0.5 * y_vec[m / 2];
        }
    }
    // apply scaling (rfft/irfft do not apply any scaling)
    for el in y_vec[..irfft.complex_len()].iter_mut() {
        *el = *el / (n_x as f32);
    }
    match irfft.process(&mut y_vec[..irfft.complex_len()], &mut x_r) {
        Err(ffterr) => return Err(ffterr.to_string()),
        Ok(val) => val,
    }

    // convert back from reals to positive values by applying inverse of ln done above
    for el in x_r.iter_mut() {
        *el = el.exp();
    }

    Ok(x_r)
}

#[cfg(test)]
mod tests {
    use super::resample_spectrum;

    fn close(a: &[f32], b: &[f32], tolerance: f32) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tolerance * y.abs().max(1.0))
    }

    /// A smooth, positive spectrum that is periodic over its length
    fn smooth(n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (0.5 + 0.4 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos()).exp())
            .collect()
    }

    #[test]
    fn same_length_is_unchanged() {
        let x = smooth(64);
        assert_eq!(resample_spectrum(&x, 64).unwrap(), x);
    }

    #[test]
    fn output_has_the_requested_length() {
        for (n, m) in [(64, 128), (128, 64), (64, 100), (100, 64), (63, 127), (127, 63), (64, 63), (63, 64), (2, 7), (7, 2)] {
            let y = resample_spectrum(&smooth(n), m).unwrap();
            assert_eq!(y.len(), m, "{n} -> {m}");
            assert!(y.iter().all(|v| v.is_finite() && *v > 0.0), "{n} -> {m}");
        }
    }

    #[test]
    fn constant_spectrum_stays_constant() {
        for (n, m) in [(64, 128), (128, 64), (63, 100), (100, 63)] {
            let y = resample_spectrum(&vec![2.5; n], m).unwrap();
            assert!(close(&y, &vec![2.5; m], 1e-4), "{n} -> {m}: {y:?}");
        }
    }

    #[test]
    fn upsampling_then_downsampling_recovers_a_smooth_spectrum() {
        for n in [64, 63] {
            let x = smooth(n);
            let up = resample_spectrum(&x, 2 * n + 1).unwrap();
            let back = resample_spectrum(&up, n).unwrap();
            assert!(close(&back, &x, 1e-3), "{n}: {back:?}");
        }
    }

    #[test]
    fn upsampling_keeps_the_shape() {
        // Every other output sample of a 2x upsampling lands on an input sample
        let x = smooth(64);
        let y = resample_spectrum(&x, 128).unwrap();
        let every_other: Vec<f32> = y.iter().step_by(2).copied().collect();
        assert!(close(&every_other, &x, 1e-3), "{every_other:?}");
    }

    #[test]
    fn downsampling_a_smooth_spectrum_keeps_the_shape() {
        let y = resample_spectrum(&smooth(128), 64).unwrap();
        assert!(close(&y, &smooth(64), 1e-3), "{y:?}");
    }
}
