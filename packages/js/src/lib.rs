// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

use maia_wasm::render::RenderEngine;
use maia_wasm::ui::colormap::Colormap;
use maia_wasm::waterfall::{Waterfall, WaterfallShape};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::prelude::*;

mod average;
mod connection;
mod mqtt;
mod resample;
mod spectrum_client;
mod throttle;
mod websocket;
use average::SpectrumAverage;
use connection::ConnectionMonitor;
use resample::resample_spectrum;
use spectrum_client::{ConnectionState, SpectrumClient, SpectrumHandler, StateHandler};
use throttle::{DEFAULT_REANCHOR_FRACTION, Throttle};

fn colormap_from_string(colormap_str: &str) -> Result<Colormap, &str> {
    match colormap_str {
        "turbo" => Ok(Colormap::Turbo),
        "viridis" => Ok(Colormap::Viridis),
        "inferno" => Ok(Colormap::Inferno),
        _ => Err("invalid colormap name"),
    }
}

#[derive(Clone)]
struct WaterfallState {
    colormap: String,
    max_db: f32,
    min_db: f32,
    spectrum_url: Option<String>,
    update_rate_hz: Option<f32>,
}

// Everything that a waterfall consists of, which is shared by all handles to it.
//
// The setters of `WaterfallJsAPI` take `&self` and use the `RefCell`s here, so
// that Rust code that has a handle, such as a spectrum listening client, can use
// exactly the setters that JavaScript uses. A handle is made from a
// `Weak<Inner>` for that (see `set_spectrum_url`).
//
// Do not hold a borrow of any `RefCell` while dispatching an event on the
// canvas. A listener of the event can call back into the waterfall before the
// dispatch returns.
struct Inner {
    waterfall: Rc<RefCell<Waterfall>>,
    render_engine: Rc<RefCell<RenderEngine>>,
    canvas: Rc<web_sys::HtmlCanvasElement>,
    shape: WaterfallShape,
    averaged_spectrum: RefCell<SpectrumAverage>,
    throttle: Throttle,
    // Only one client at a time receives spectra, or none
    spectrum_client: RefCell<Option<SpectrumClient>>,
    // Shared with the client, so changing it takes effect on the next spectrum
    subchannel_idx: Rc<Cell<usize>>,
    state: RefCell<WaterfallState>,
    // Whether the spectrum client is connected
    spectrum_connected: Cell<bool>,
    // Chooses which connection notices to show
    connection: RefCell<ConnectionMonitor>,
}

/// Dispatches an event on the canvas, which is how the waterfall tells the
/// component that contains it that a setting has changed or that the user should
/// be told something.
///
/// Call this without holding a borrow of any of the `RefCell`s, because a
/// listener can call back into the waterfall.
fn dispatch_event(
    canvas: &web_sys::HtmlCanvasElement,
    name: &str,
    detail: impl Into<JsValue>,
) -> Result<(), JsValue> {
    let event_init = web_sys::CustomEventInit::new();
    event_init.set_detail(&detail.into());
    let event = web_sys::CustomEvent::new_with_event_init_dict(name, &event_init)?;
    canvas.dispatch_event(&event)?;
    Ok(())
}

impl Inner {
    fn dispatch_event(&self, name: &str, detail: impl Into<JsValue>) -> Result<(), JsValue> {
        dispatch_event(&self.canvas, name, detail)
    }

    /// Handles a change of the spectrum connection state: updates the state,
    /// dispatches `SpectrumConnected` when it changes, and shows any notice.
    ///
    /// No `RefCell` borrow is held while dispatching.
    fn on_spectrum_state(&self, state: ConnectionState) -> Result<(), JsValue> {
        let connected = match state {
            ConnectionState::Connected => Some(true),
            ConnectionState::Disconnected => Some(false),
            ConnectionState::Connecting => None,
        };
        // The borrow ends at the semicolon
        let notice = self.connection.borrow_mut().on_state(state);
        if let Some(connected) = connected {
            if self.spectrum_connected.replace(connected) != connected {
                self.dispatch_event("SpectrumConnected", connected)?;
            }
        }
        if let Some((kind, message)) = notice {
            notify(&self.canvas, kind, &message)?;
        }
        Ok(())
    }
}

/// Tells the user something about the waterfall, such as a rate that does not
/// match the spectra, or a listener that lost its connection.
///
/// The `Notification` event has a detail of `{ kind, message }`, where `kind` is
/// `"info"`, `"warning"` or `"error"`. `Waterfall.vue` shows it as a pop-up
/// notification.
fn notify(canvas: &web_sys::HtmlCanvasElement, kind: &str, message: &str) -> Result<(), JsValue> {
    let detail = js_sys::Object::new();
    js_sys::Reflect::set(&detail, &"kind".into(), &kind.into())?;
    js_sys::Reflect::set(&detail, &"message".into(), &message.into())?;
    dispatch_event(canvas, "Notification", detail)
}

#[wasm_bindgen]
#[derive(Clone)]
pub struct WaterfallJsAPI {
    inner: Rc<Inner>,
}

#[wasm_bindgen]
impl WaterfallJsAPI {
    #[wasm_bindgen(getter)]
    pub fn averaging_count(&self) -> usize {
        self.inner.averaged_spectrum.borrow().n_time
    }
    #[wasm_bindgen(setter)]
    pub fn set_averaging_count(&self, value: usize) -> Result<(), JsValue> {
        if self.inner.averaged_spectrum.borrow().n_time != value {
            self.inner
                .averaged_spectrum
                .borrow_mut()
                .set_averaging_count(value)?;
            self.inner.dispatch_event("AveragingCount", value)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn center_freq_hz(&self) -> f64 {
        self.inner.waterfall.borrow().get_freq_samprate().0
    }
    #[wasm_bindgen(setter)]
    pub fn set_center_freq_hz(&self, value: f64) -> Result<(), JsValue> {
        let mut waterfall = self.inner.waterfall.borrow_mut();
        let sample_rate_hz = waterfall.get_freq_samprate().1;
        waterfall.set_freq_samprate(
            value,
            sample_rate_hz,
            &mut self.inner.render_engine.borrow_mut(),
        )?;
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn colormap(&self) -> String {
        self.inner.state.borrow().colormap.clone()
    }
    #[wasm_bindgen(setter)]
    pub fn set_colormap(&self, value: &str) -> Result<(), JsValue> {
        let cmap = colormap_from_string(value)?;
        if self.inner.state.borrow().colormap != value {
            self.inner.state.borrow_mut().colormap = value.to_string();
            {
                let mut render_engine = self.inner.render_engine.borrow_mut();
                self.inner
                    .waterfall
                    .borrow()
                    .load_colormap(&mut render_engine, cmap.colormap_as_slice())
                    .unwrap();
            }
            self.inner.dispatch_event("Colormap", value)?;
        }
        Ok(())
    }

    /// Adds a spectrum to the waterfall.
    ///
    /// The spectrum is resampled to the number of frequency samples of the
    /// waterfall and averaged with the previous spectra, and it is then
    /// displayed at the rate `waterfall_update_rate_hz`. Spectra received by
    /// the listener of `spectrum_url` are added in the same way.
    #[wasm_bindgen]
    pub fn put_waterfall_spectrum(
        &self,
        spectrum_linear: &js_sys::Float32Array,
    ) -> Result<(), JsValue> {
        let n_freq = self.inner.averaged_spectrum.borrow().n_freq;
        let resampled_spectrum_linear = resample_spectrum(&spectrum_linear.to_vec(), n_freq)?;
        let averaged_spectrum_linear = self
            .inner
            .averaged_spectrum
            .borrow_mut()
            .add_spectrum(&resampled_spectrum_linear);
        self.inner
            .throttle
            .push(js_sys::Float32Array::new_from_slice(&averaged_spectrum_linear));
        Ok(())
    }

    /// Number of spectra that are waiting to be released to the waterfall.
    ///
    /// Spectra are released at the rate `waterfall_update_rate_hz`. Without
    /// an update rate they are not held.
    #[wasm_bindgen(getter)]
    pub fn queued_spectra(&self) -> usize {
        self.inner.throttle.queued()
    }

    #[wasm_bindgen(getter)]
    pub fn num_freq_samples(&self) -> usize {
        self.inner.shape.freq
    }

    #[wasm_bindgen(getter)]
    pub fn num_time_samples(&self) -> usize {
        self.inner.shape.time
    }

    #[wasm_bindgen]
    pub fn resize_canvas(&self) {
        let mut engine = self.inner.render_engine.borrow_mut();
        engine.resize_canvas().unwrap_or_default();
        self.inner
            .waterfall
            .borrow_mut()
            .resize_canvas(&mut engine)
            .unwrap_or_default();
    }

    #[wasm_bindgen(getter)]
    pub fn sample_rate_hz(&self) -> f64 {
        self.inner.waterfall.borrow().get_freq_samprate().1
    }
    #[wasm_bindgen(setter)]
    pub fn set_sample_rate_hz(&self, value: f64) -> Result<(), JsValue> {
        let mut waterfall = self.inner.waterfall.borrow_mut();
        let center_freq_hz = waterfall.get_freq_samprate().0;
        waterfall.set_freq_samprate(
            center_freq_hz,
            value,
            &mut self.inner.render_engine.borrow_mut(),
        )?;
        Ok(())
    }

    #[wasm_bindgen]
    pub fn set_freq_samprate(
        &self,
        center_freq_hz: f64,
        sample_rate_hz: f64,
    ) -> Result<(), JsValue> {
        let freq_samprate = self.inner.waterfall.borrow().get_freq_samprate();
        self.inner.waterfall.borrow_mut().set_freq_samprate(
            center_freq_hz,
            sample_rate_hz,
            &mut self.inner.render_engine.borrow_mut(),
        )?;
        if center_freq_hz != freq_samprate.0 {
            self.inner.dispatch_event("CenterFreqHz", center_freq_hz)?;
        }
        if sample_rate_hz != freq_samprate.1 {
            self.inner.dispatch_event("SampleRateHz", sample_rate_hz)?;
        }
        Ok(())
    }

    /// Whether the spectrum listener is connected. See `SpectrumConnected`.
    #[wasm_bindgen(getter)]
    pub fn spectrum_connected(&self) -> bool {
        self.inner.spectrum_connected.get()
    }

    #[wasm_bindgen(getter)]
    pub fn spectrum_url(&self) -> Option<String> {
        self.inner.state.borrow().spectrum_url.clone()
    }
    /// Set the URL from which spectra are received.
    ///
    /// The URL selects the kind of client that listens for spectra, and only
    /// one client listens at a time:
    ///
    /// - `ws://host:port/path` or `wss://host:port/path` receives spectra that
    ///   a WebSocket server sends as binary messages of little-endian `f32`
    ///   linear power.
    /// - `mqtt://host:port/topic` or `mqtts://host:port/topic` receives
    ///   spectra from an MQTT 5 broker, in the "f32buffer" or "radiohound"
    ///   message format, which come with the center frequency, sample rate and
    ///   update rate that the waterfall then uses. The topic is the path
    ///   after the first `/` and can have the wildcards `+` and `#`. A browser
    ///   cannot connect to a broker with plain MQTT, so this connects with MQTT
    ///   over WebSocket, to `ws://host:port/mqtt` (or `wss://` for `mqtts://`).
    ///   The port is the one the broker listens on for WebSocket connections.
    ///
    /// Setting `null`, `undefined`, or an empty string stops any existing
    /// client. A URL of any other kind is refused with a warning.
    #[wasm_bindgen(setter)]
    pub fn set_spectrum_url(&self, value: Option<String>) -> Result<(), JsValue> {
        // Transform empty URL to None value
        let value = value.filter(|url| !url.is_empty());

        // Exit if the URL has not changed
        if self.inner.state.borrow().spectrum_url == value {
            return Ok(());
        }

        // Drop (and thus close) the existing client first. stop() detaches its
        // handlers, so this does not report a disconnect.
        self.inner.spectrum_client.borrow_mut().take();

        // Set up spectrum handler function, which uses the waterfall like
        // JavaScript does. It only has a weak reference to the waterfall because
        // the waterfall owns the client that owns the handler.
        let weak_inner = Rc::downgrade(&self.inner);
        let handler: SpectrumHandler = Rc::new(move |spectrum| {
            let Some(inner) = weak_inner.upgrade() else {
                return Ok(());
            };
            let waterfall = WaterfallJsAPI { inner };
            // Settings that come with the spectrum. A problem with one of them
            // does not keep the spectrum from being shown.
            let metadata = &spectrum.metadata;
            if metadata.center_freq_hz.is_some() || metadata.sample_rate_hz.is_some() {
                let center_freq_hz = metadata.center_freq_hz.unwrap_or(waterfall.center_freq_hz());
                let sample_rate_hz = metadata.sample_rate_hz.unwrap_or(waterfall.sample_rate_hz());
                if center_freq_hz != waterfall.center_freq_hz()
                    || sample_rate_hz != waterfall.sample_rate_hz()
                {
                    if let Err(e) = waterfall.set_freq_samprate(center_freq_hz, sample_rate_hz) {
                        web_sys::console::warn_2(&"maia-waterfall: cannot set the frequency and sample rate from the spectrum:".into(), &e);
                    }
                }
            }
            if let Some(update_rate_hz) = metadata.update_rate_hz {
                if let Err(e) = waterfall.set_waterfall_update_rate_hz(Some(update_rate_hz as f32)) {
                    web_sys::console::warn_2(&"maia-waterfall: cannot set the update rate from the spectrum:".into(), &e);
                }
            }
            waterfall.put_waterfall_spectrum(&js_sys::Float32Array::from(&spectrum.samples[..]))
        });

        let weak_state = Rc::downgrade(&self.inner);
        let on_state: StateHandler = Rc::new(move |state| {
            if let Some(inner) = weak_state.upgrade() {
                if let Err(e) = inner.on_spectrum_state(state) {
                    web_sys::console::error_1(&e);
                }
            }
        });

        // Each arm gives the client (if any), the URL now in effect, and the
        // result to return. The state is updated on every path, so it always
        // matches the running client, even when the start fails.
        let (client, url, result) = match value {
            Some(url) if url.starts_with("ws://") || url.starts_with("wss://") => {
                match websocket::start(url.clone(), handler, on_state) {
                    Ok(client) => (Some(client), Some(url), Ok(())),
                    Err(e) => (None, None, Err(e)),
                }
            }
            Some(url) if url.starts_with("mqtt://") || url.starts_with("mqtts://") => {
                match mqtt::start(&url, Rc::clone(&self.inner.subchannel_idx), handler, on_state) {
                    Ok(client) => (Some(client), Some(url), Ok(())),
                    Err(message) => {
                        web_sys::console::warn_1(
                            &format!("maia-waterfall: not starting client for {url}: {message}")
                                .into(),
                        );
                        (None, None, Ok(()))
                    }
                }
            }
            Some(url) => {
                web_sys::console::warn_1(
                    &format!(
                        "spectrum_url must start with ws://, wss://, mqtt://, or mqtts://, not starting client: {url}"
                    )
                    .into(),
                );
                (None, None, Ok(()))
            }
            None => (None, None, Ok(())),
        };
        *self.inner.spectrum_client.borrow_mut() = client;
        self.inner.state.borrow_mut().spectrum_url = url.clone();
        // The URL is new, so the monitor starts over. A `Connecting` from the
        // start above produces no notice, so resetting after the start is safe.
        self.inner
            .connection
            .borrow_mut()
            .set_url(url.as_deref().unwrap_or(""));
        if self.inner.spectrum_connected.replace(false) {
            self.inner.dispatch_event("SpectrumConnected", false)?;
        }
        self.inner.dispatch_event("SpectrumUrl", url)?;
        result
    }

    /// Stops the spectrum listener without changing the URL and without
    /// dispatching events. Call this when the waterfall is removed from the page.
    #[wasm_bindgen]
    pub fn stop_spectrum(&self) {
        self.inner.spectrum_client.borrow_mut().take();
    }

    /// Which subchannel of a spectrum that has several is shown.
    ///
    /// Only spectra that come from an MQTT client can have more than one
    /// subchannel, and the index wraps around to the number of subchannels
    /// that a message has.
    #[wasm_bindgen(getter)]
    pub fn subchannel_idx(&self) -> usize {
        self.inner.subchannel_idx.get()
    }
    #[wasm_bindgen(setter)]
    pub fn set_subchannel_idx(&self, value: usize) {
        self.inner.subchannel_idx.set(value);
    }

    #[wasm_bindgen(getter)]
    pub fn waterfall_max_db(&self) -> f32 {
        self.inner.state.borrow().max_db
    }
    #[wasm_bindgen(setter)]
    pub fn set_waterfall_max_db(&self, value: f32) -> Result<(), JsValue> {
        if self.inner.state.borrow().max_db != value {
            self.inner.state.borrow_mut().max_db = value;
            self.inner.waterfall.borrow_mut().set_waterfall_max(value);
            self.inner.dispatch_event("MaxDb", value)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn waterfall_min_db(&self) -> f32 {
        self.inner.state.borrow().min_db
    }
    #[wasm_bindgen(setter)]
    pub fn set_waterfall_min_db(&self, value: f32) -> Result<(), JsValue> {
        if self.inner.state.borrow().min_db != value {
            self.inner.state.borrow_mut().min_db = value;
            self.inner.waterfall.borrow_mut().set_waterfall_min(value);
            self.inner.dispatch_event("MinDb", value)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn waterfall_update_rate_hz(&self) -> Option<f32> {
        self.inner.state.borrow().update_rate_hz
    }
    #[wasm_bindgen(setter)]
    pub fn set_waterfall_update_rate_hz(&self, value: Option<f32>) -> Result<(), JsValue> {
        if self.inner.state.borrow().update_rate_hz != value {
            self.inner.state.borrow_mut().update_rate_hz = value;
            self.inner
                .waterfall
                .borrow_mut()
                .set_waterfall_update_rate(value.unwrap_or(-1.0));
            self.inner.throttle.set_rate_hz(value);
            self.inner.dispatch_event("UpdateRateHz", value)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn spectrum_visible(&self) -> bool {
        self.inner.waterfall.borrow().is_spectrum_visible()
    }
    #[wasm_bindgen(setter)]
    pub fn set_spectrum_visible(&self, value: bool) -> Result<(), JsValue> {
        if self.inner.waterfall.borrow().is_spectrum_visible() != value {
            self.inner.waterfall.borrow_mut().set_spectrum_visible(value);
            self.inner.dispatch_event("SpectrumVisible", value)?;
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn waterfall_visible(&self) -> bool {
        self.inner.waterfall.borrow().is_waterfall_visible()
    }
    #[wasm_bindgen(setter)]
    pub fn set_waterfall_visible(&self, value: bool) -> Result<(), JsValue> {
        if self.inner.waterfall.borrow().is_waterfall_visible() != value {
            self.inner.waterfall.borrow_mut().set_waterfall_visible(value);
            self.inner.dispatch_event("WaterfallVisible", value)?;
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

    // The queue holds up to one screen of spectra
    let notify_canvas = Rc::clone(&canvas);
    let throttle = Throttle::new(
        Rc::clone(&window),
        Rc::clone(&waterfall),
        Box::new(move |kind, message| {
            if let Err(e) = notify(&notify_canvas, kind, message) {
                web_sys::console::error_1(&e);
            }
        }),
        num_time_samples,
        DEFAULT_REANCHOR_FRACTION,
    )?;

    Ok(WaterfallJsAPI {
        inner: Rc::new(Inner {
            waterfall,
            render_engine,
            canvas,
            shape,
            averaged_spectrum: RefCell::new(SpectrumAverage::new(num_freq_samples, 1)),
            throttle,
            spectrum_client: RefCell::new(None),
            subchannel_idx: Rc::new(Cell::new(0)),
            state: RefCell::new(WaterfallState {
                colormap: "turbo".to_string(),
                max_db: 85.0,
                min_db: 35.0,
                spectrum_url: None,
                update_rate_hz: None,
            }),
            spectrum_connected: Cell::new(false),
            connection: RefCell::new(ConnectionMonitor::default()),
        }),
    })
}
