// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

use itertools::{izip, repeat_n};
use maia_wasm::render::RenderEngine;
use maia_wasm::ui::colormap::Colormap;
use maia_wasm::waterfall::{Waterfall, WaterfallShape};
use std::{cell::RefCell, rc::Rc};
use wasm_bindgen::prelude::*;

mod websocket;
use websocket::{SpectrumHandler, WebSocketClient};

fn colormap_from_string(colormap_str: &str) -> Result<Colormap, &str> {
    match colormap_str {
        "turbo" => Ok(Colormap::Turbo),
        "viridis" => Ok(Colormap::Viridis),
        "inferno" => Ok(Colormap::Inferno),
        _ => Err("invalid colormap name"),
    }
}

fn resample_spectrum(
    spectrum_linear: &js_sys::Float32Array,
    num_samples: usize,
) -> Result<js_sys::Float32Array, String> {
    // Fourier resampling a la scipy.signal.resample (without windowing)
    let n_x = spectrum_linear.length() as usize;

    if n_x == num_samples {
        return Ok(spectrum_linear.clone());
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

    Ok(js_sys::Float32Array::new_from_slice(&x_r))
}

#[derive(Clone)]
struct SpectrumAverage {
    n_freq: usize,
    n_time: usize,
    history: Vec<f32>,
    current_index: usize,
    current_count: usize,
    current_sum: Vec<f32>,
}

impl SpectrumAverage {
    fn new(n_freq: usize, n_time: usize) -> Self {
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
        for x in self.current_sum.iter_mut() {
            *x = 0.0;
        }
    }

    fn set_averaging_count(&mut self, n_time: usize) -> Result<(), &str> {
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

    fn add_spectrum(&mut self, spectrum_linear: &js_sys::Float32Array) -> js_sys::Float32Array {
        let n_freq = spectrum_linear.length() as usize;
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
        let incoming_vec = spectrum_linear.to_vec();
        for (x_sum, x_new, x_old) in izip!(
            self.current_sum.iter_mut(),
            incoming_vec.iter(),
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

    fn get_average(&self) -> js_sys::Float32Array {
        let mut avg = Vec::with_capacity(self.n_freq);

        for x in self.current_sum.iter() {
            avg.push(x / (self.current_count as f32));
        }
        js_sys::Float32Array::new_from_slice(avg.as_slice())
    }
}

// Resample and average an incoming spectrum, then add it to the waterfall.
// This is shared by WaterfallJsAPI::put_waterfall_spectrum and spectrum
// listening clients so that spectra take the same path no matter how they arrive.
fn put_spectrum(
    waterfall: &RefCell<Waterfall>,
    averaged_spectrum: &RefCell<SpectrumAverage>,
    spectrum_linear: &js_sys::Float32Array,
) -> Result<(), JsValue> {
    let resampled_spectrum_linear =
        resample_spectrum(spectrum_linear, averaged_spectrum.borrow().n_freq)?;
    let averaged_spectrum_linear = averaged_spectrum
        .borrow_mut()
        .add_spectrum(&resampled_spectrum_linear);
    waterfall
        .borrow_mut()
        .put_waterfall_spectrum(&averaged_spectrum_linear);
    Ok(())
}

#[derive(Clone)]
struct WaterfallState {
    colormap: String,
    last_spectrum_timestamp: f64,
    max_db: f32,
    min_db: f32,
    spectrum_url: Option<String>,
    update_rate_hz: Option<f32>,
}

#[wasm_bindgen]
#[derive(Clone)]
pub struct WaterfallJsAPI {
    waterfall: Rc<RefCell<Waterfall>>,
    render_engine: Rc<RefCell<RenderEngine>>,
    canvas: Rc<web_sys::HtmlCanvasElement>,
    shape: WaterfallShape,
    averaged_spectrum: Rc<RefCell<SpectrumAverage>>,
    spectrum_client: Rc<RefCell<Option<WebSocketClient>>>,
    state: WaterfallState,
}

#[wasm_bindgen]
impl WaterfallJsAPI {
    #[wasm_bindgen(getter)]
    pub fn averaging_count(&self) -> usize {
        self.averaged_spectrum.borrow().n_time
    }
    #[wasm_bindgen(setter)]
    pub fn set_averaging_count(&mut self, value: usize) -> Result<(), JsValue> {
        if self.averaged_spectrum.borrow().n_time != value {
            self.averaged_spectrum
                .borrow_mut()
                .set_averaging_count(value)?;
            let event_init = web_sys::CustomEventInit::new();
            event_init.set_detail(JsValue::from(value).as_ref());
            let event =
                web_sys::CustomEvent::new_with_event_init_dict("AveragingCount", &event_init)?;
            self.canvas.dispatch_event(&event)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn center_freq_hz(&self) -> f64 {
        self.waterfall.borrow().get_freq_samprate().0
    }
    #[wasm_bindgen(setter)]
    pub fn set_center_freq_hz(&self, value: f64) -> Result<(), JsValue> {
        let mut waterfall = self.waterfall.borrow_mut();
        let sample_rate_hz = waterfall.get_freq_samprate().1;
        waterfall.set_freq_samprate(value, sample_rate_hz, &mut self.render_engine.borrow_mut())?;
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn colormap(&self) -> String {
        self.state.colormap.clone()
    }
    #[wasm_bindgen(setter)]
    pub fn set_colormap(&mut self, value: &str) -> Result<(), JsValue> {
        let cmap = colormap_from_string(value)?;
        if self.state.colormap != value.to_string() {
            self.state.colormap = value.to_string();
            let mut render_engine = self.render_engine.borrow_mut();
            self.waterfall
                .borrow()
                .load_colormap(&mut render_engine, cmap.colormap_as_slice())
                .unwrap();
            let event_init = web_sys::CustomEventInit::new();
            event_init.set_detail(JsValue::from(self.state.colormap.clone()).as_ref());
            let event = web_sys::CustomEvent::new_with_event_init_dict("Colormap", &event_init)?;
            self.canvas.dispatch_event(&event)?;
        }
        Ok(())
    }

    #[wasm_bindgen]
    pub fn put_waterfall_spectrum(
        &mut self,
        spectrum_linear: &js_sys::Float32Array,
    ) -> Result<(), JsValue> {
        put_spectrum(&self.waterfall, &self.averaged_spectrum, spectrum_linear)
    }

    // #[wasm_bindgen]
    // pub fn put_waterfall_spectrum_throttled(
    //     &mut self,
    //     spectrum_linear: &js_sys::Float32Array,
    // ) -> Result<(), JsValue> {
    //     let update_interval_ms = self
    //         .state
    //         .update_rate_hz
    //         .map_or(0.0, |r| 1000.0 / (r as f64));
    //     let target_ts = self.state.last_spectrum_timestamp + update_interval_ms;
    //     let window = web_sys::window().expect("should have a window in this context");
    //     let performance = window
    //         .performance()
    //         .expect("performance should be available");
    //     let now = performance.now();
    //     let wait_ms = (target_ts - now) as i32;
    //     web_sys::console::log_4(&"wait_ms:".into(), &js_sys::Number::from(wait_ms), &js_sys::Number::from(now), &js_sys::Number::from(update_interval_ms));
    //     if wait_ms > 0 {
    //         // we still have to wait, set a timeout
    //         // let mut put_spectrum_cb = || {
    //         //     self.put_waterfall_spectrum(spectrum_linear)
    //         //         .expect("Failed to put spectrum")
    //         // };
    //         let put_spectrum_cb = Closure::once_into_js(move || {
    //             self.put_waterfall_spectrum(spectrum_linear)
    //                 .expect("Failed to put spectrum")
    //         });
    //         window.set_timeout_with_callback_and_timeout_and_arguments_0(
    //             // js_sys::Function::closure_ref(&ScopedClosure::borrow_mut(&mut put_spectrum_cb)),
    //             put_spectrum_cb,
    //             wait_ms,
    //         )?;
    //         self.state.last_spectrum_timestamp = target_ts;
    //     } else {
    //         // we're behind / don't have to wait, immediately put the spectrum
    //         self.put_waterfall_spectrum(spectrum_linear)?;
    //         self.state.last_spectrum_timestamp = now;
    //     }
    //     Ok(())
    // }

    #[wasm_bindgen(getter)]
    pub fn num_freq_samples(&self) -> usize {
        self.shape.freq
    }

    #[wasm_bindgen(getter)]
    pub fn num_time_samples(&self) -> usize {
        self.shape.time
    }

    #[wasm_bindgen]
    pub fn resize_canvas(&mut self) {
        let mut engine = self.render_engine.borrow_mut();
        engine.resize_canvas().unwrap_or_default();
        self.waterfall
            .borrow_mut()
            .resize_canvas(&mut engine)
            .unwrap_or_default();
    }

    #[wasm_bindgen(getter)]
    pub fn sample_rate_hz(&self) -> f64 {
        self.waterfall.borrow().get_freq_samprate().1
    }
    #[wasm_bindgen(setter)]
    pub fn set_sample_rate_hz(&self, value: f64) -> Result<(), JsValue> {
        let mut waterfall = self.waterfall.borrow_mut();
        let center_freq_hz = waterfall.get_freq_samprate().0;
        waterfall.set_freq_samprate(center_freq_hz, value, &mut self.render_engine.borrow_mut())?;
        Ok(())
    }

    #[wasm_bindgen]
    pub fn set_freq_samprate(
        &self,
        center_freq_hz: f64,
        sample_rate_hz: f64,
    ) -> Result<(), JsValue> {
        let freq_samprate = self.waterfall.borrow().get_freq_samprate();
        self.waterfall.borrow_mut().set_freq_samprate(
            center_freq_hz,
            sample_rate_hz,
            &mut self.render_engine.borrow_mut(),
        )?;
        if center_freq_hz != freq_samprate.0 {
            let event_init = web_sys::CustomEventInit::new();
            event_init.set_detail(JsValue::from(center_freq_hz).as_ref());
            let event =
                web_sys::CustomEvent::new_with_event_init_dict("CenterFreqHz", &event_init)?;
            self.canvas.dispatch_event(&event)?;
        }
        if sample_rate_hz != freq_samprate.1 {
            let event_init = web_sys::CustomEventInit::new();
            event_init.set_detail(JsValue::from(sample_rate_hz).as_ref());
            let event =
                web_sys::CustomEvent::new_with_event_init_dict("SampleRateHz", &event_init)?;
            self.canvas.dispatch_event(&event)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn spectrum_url(&self) -> Option<String> {
        self.state.spectrum_url.clone()
    }
    /// Set the WebSocket URL from which spectra are received.
    ///
    /// A `ws://` or `wss://` URL starts a WebSocket client that sends the
    /// spectra it receives through `put_waterfall_spectrum`. Setting `null`,
    /// `undefined`, or an empty string stops any existing client.
    #[wasm_bindgen(setter)]
    pub fn set_spectrum_url(&mut self, value: Option<String>) -> Result<(), JsValue> {
        // Transform empty URL to None value
        let value = value.filter(|url| !url.is_empty());

        // Exit if the URL has not changed
        if self.state.spectrum_url == value {
            return Ok(());
        }

        // Drop (and thus close) any existing client before starting a new one
        self.spectrum_client.borrow_mut().take();

        // Set up spectrum handler function
        let waterfall = Rc::clone(&self.waterfall);
        let averaged_spectrum = Rc::clone(&self.averaged_spectrum);
        let handler: SpectrumHandler = Rc::new(move |spectrum_linear| {
            put_spectrum(&waterfall, &averaged_spectrum, spectrum_linear)
        });

        let (client, url) = match value {
            Some(url) if url.starts_with("ws://") || url.starts_with("wss://") => {
                (Some(WebSocketClient::start(url.clone(), handler)?), Some(url))
            },
            Some(url) => {
                web_sys::console::warn_1(
                    &format!(
                        "spectrum_url must start with ws:// or wss://, not starting client: {url}"
                    )
                    .into(),
                );
                (None, None)
            },
            None => (None, None),
        };
        *self.spectrum_client.borrow_mut() = client;
        self.state.spectrum_url = url;
        let event_init = web_sys::CustomEventInit::new();
        event_init.set_detail(JsValue::from(self.state.spectrum_url.clone()).as_ref());
        let event =
            web_sys::CustomEvent::new_with_event_init_dict("SpectrumUrl", &event_init)?;
        self.canvas.dispatch_event(&event)?;
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn waterfall_max_db(&self) -> f32 {
        self.state.max_db
    }
    #[wasm_bindgen(setter)]
    pub fn set_waterfall_max_db(&mut self, value: f32) -> Result<(), JsValue> {
        if self.state.max_db != value {
            self.state.max_db = value;
            self.waterfall.borrow_mut().set_waterfall_max(value);
            let event_init = web_sys::CustomEventInit::new();
            event_init.set_detail(JsValue::from(self.state.max_db).as_ref());
            let event = web_sys::CustomEvent::new_with_event_init_dict("MaxDb", &event_init)?;
            self.canvas.dispatch_event(&event)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn waterfall_min_db(&self) -> f32 {
        self.state.min_db
    }
    #[wasm_bindgen(setter)]
    pub fn set_waterfall_min_db(&mut self, value: f32) -> Result<(), JsValue> {
        if self.state.min_db != value {
            self.state.min_db = value;
            self.waterfall.borrow_mut().set_waterfall_min(value);
            let event_init = web_sys::CustomEventInit::new();
            event_init.set_detail(JsValue::from(self.state.min_db).as_ref());
            let event = web_sys::CustomEvent::new_with_event_init_dict("MinDb", &event_init)?;
            self.canvas.dispatch_event(&event)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn waterfall_update_rate_hz(&self) -> Option<f32> {
        self.state.update_rate_hz
    }
    #[wasm_bindgen(setter)]
    pub fn set_waterfall_update_rate_hz(&mut self, value: Option<f32>) -> Result<(), JsValue> {
        if self.state.update_rate_hz != value {
            self.state.update_rate_hz = value;
            self.waterfall
                .borrow_mut()
                .set_waterfall_update_rate(value.unwrap_or(-1.0));
            let event_init = web_sys::CustomEventInit::new();
            event_init.set_detail(JsValue::from(self.state.update_rate_hz).as_ref());
            let event =
                web_sys::CustomEvent::new_with_event_init_dict("UpdateRateHz", &event_init)?;
            self.canvas.dispatch_event(&event)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn spectrum_visible(&self) -> bool {
        self.waterfall.borrow().is_spectrum_visible()
    }
    #[wasm_bindgen(setter)]
    pub fn set_spectrum_visible(&self, value: bool) -> Result<(), JsValue> {
        if self.waterfall.borrow().is_spectrum_visible() != value {
            self.waterfall.borrow_mut().set_spectrum_visible(value);
            let event_init = web_sys::CustomEventInit::new();
            event_init.set_detail(JsValue::from(value).as_ref());
            let event =
                web_sys::CustomEvent::new_with_event_init_dict("SpectrumVisible", &event_init)?;
            self.canvas.dispatch_event(&event)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn waterfall_visible(&self) -> bool {
        self.waterfall.borrow().is_waterfall_visible()
    }
    #[wasm_bindgen(setter)]
    pub fn set_waterfall_visible(&self, value: bool) -> Result<(), JsValue> {
        if self.waterfall.borrow().is_waterfall_visible() != value {
            self.waterfall.borrow_mut().set_waterfall_visible(value);
            let event_init = web_sys::CustomEventInit::new();
            event_init.set_detail(JsValue::from(value).as_ref());
            let event =
                web_sys::CustomEvent::new_with_event_init_dict("WaterfallVisible", &event_init)?;
            self.canvas.dispatch_event(&event)?;
        }
        Ok(())
    }
}

#[wasm_bindgen]
pub fn make_waterfall(
    canvas_id: &str,
    num_freq_samples: usize,
    num_time_samples: usize,
) -> Result<WaterfallJsAPI, JsValue> {
    let (window, document) = maia_wasm::get_window_and_document()?;
    let canvas = Rc::new(
        document
            .get_element_by_id(canvas_id)
            .ok_or(&format!("unable to get {canvas_id} canvas element"))?
            .dyn_into::<web_sys::HtmlCanvasElement>()?,
    );
    // WaterfallShape specifies the texture size, which requires twice
    // the number of visible time samples to enable animated scrolling
    let shape = WaterfallShape {
        freq: num_freq_samples,
        time: 2 * num_time_samples,
    };
    let (render_engine, waterfall, _) =
        maia_wasm::new_waterfall(&window, &document, &canvas, shape)?;

    maia_wasm::setup_render_loop(render_engine.clone(), waterfall.clone());

    Ok(WaterfallJsAPI {
        waterfall: waterfall,
        render_engine: render_engine,
        canvas: canvas,
        shape: shape,
        averaged_spectrum: Rc::new(RefCell::new(SpectrumAverage::new(num_freq_samples, 1))),
        spectrum_client: Rc::new(RefCell::new(None)),
        state: WaterfallState {
            colormap: "turbo".to_string(),
            last_spectrum_timestamp: 0.0,
            max_db: 85.0,
            min_db: 35.0,
            spectrum_url: None,
            update_rate_hz: None,
        },
    })
}
