// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Shared plumbing for clients that receive spectra over a WebSocket.
//!
//! A [`SpectrumClient`] keeps a WebSocket connected to a server, reconnecting
//! when the connection closes, and hands what the server sends to a
//! [`SpectrumProtocol`] that knows what the messages mean. The protocols are
//! the raw binary spectra of `websocket.rs` and MQTT in `mqtt/`. They give the
//! spectra they find to a [`SpectrumHandler`].

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{BinaryType, CloseEvent, Event, MessageEvent, WebSocket};

/// Delay before the first reconnect attempt after a connection closes or a
/// reconnect attempt fails to start.
///
/// maia-wasm reconnects immediately, but that relies on the server always
/// being there. Here the server may be unreachable, so each failure doubles
/// the delay, up to `RECONNECT_MAX_DELAY_MS`, to avoid a busy loop.
const RECONNECT_INITIAL_DELAY_MS: i32 = 250;

/// Longest delay between reconnect attempts.
const RECONNECT_MAX_DELAY_MS: i32 = 10000;

/// Settings of the waterfall that a spectrum can come with.
///
/// Values that are `None` are not known, and leave the setting as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpectrumMetadata {
    pub center_freq_hz: Option<f64>,
    pub sample_rate_hz: Option<f64>,
    pub update_rate_hz: Option<f64>,
}

/// A linear power spectrum, and what is known about it besides its samples.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spectrum {
    pub samples: Vec<f32>,
    pub metadata: SpectrumMetadata,
}

impl Spectrum {
    /// Creates a spectrum that comes with no metadata.
    pub fn new(samples: Vec<f32>) -> Self {
        Self {
            samples,
            metadata: SpectrumMetadata::default(),
        }
    }
}

/// Callback that receives each spectrum that a client finds.
pub type SpectrumHandler = Rc<dyn Fn(Spectrum) -> Result<(), JsValue>>;

/// Whether a client is connected to its server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    Disconnected,
}

/// Callback that receives each change of the connection state of a client.
pub type StateHandler = Rc<dyn Fn(ConnectionState)>;

/// What the messages on a connection mean.
///
/// The methods are called by a [`SpectrumClient`] on its connection, in this
/// order: `on_open` when a connection opens, then `on_message` for each message
/// received, and `on_close` when the connection closes. `on_stop` is called
/// before the client closes a connection that is still open because the client
/// is dropped.
pub trait SpectrumProtocol {
    /// WebSocket subprotocol to ask the server for, if any.
    fn subprotocol(&self) -> Option<&str> {
        None
    }

    /// Called when a connection is open, including after each reconnection.
    fn on_open(&self, _ws: &WebSocket) {}

    /// Called with each binary message.
    fn on_message(&self, ws: &WebSocket, data: &js_sys::ArrayBuffer);

    /// Called when a connection has closed, which is when state that belongs to
    /// the connection should be reset.
    fn on_close(&self) {}

    /// Called when the client is dropped and `ws` is about to be closed.
    ///
    /// The connection may not be open, so check `ws.ready_state()` before
    /// sending.
    fn on_stop(&self, _ws: &WebSocket) {}

    /// Whether a connection that opens is ready to receive spectra.
    ///
    /// If `false`, the client does not report `Connected` when the WebSocket
    /// opens, and the protocol reports it once it is ready (MQTT does this
    /// after the subscription is granted).
    fn is_ready(&self) -> bool {
        true
    }
}

/// WebSocket client that passes what it receives to a [`SpectrumProtocol`].
///
/// The connection is closed, and no reconnection is attempted, when the client
/// is dropped.
pub struct SpectrumClient {
    inner: Rc<Inner>,
}

struct Inner {
    url: String,
    protocol: Box<dyn SpectrumProtocol>,
    // These closures are owned here (instead of being leaked with
    // `into_js_value()`) so that they are freed when the client is dropped.
    onopen: Closure<dyn Fn(Event)>,
    onmessage: Closure<dyn Fn(MessageEvent)>,
    onclose: Closure<dyn Fn(CloseEvent)>,
    onreconnect: Closure<dyn Fn()>,
    websocket: RefCell<Option<WebSocket>>,
    reconnect_timer: Cell<Option<i32>>,
    // Delay to use for the next reconnect attempt. Doubles on each attempt, and
    // is reset when a connection opens.
    reconnect_delay_ms: Cell<i32>,
    stopped: Cell<bool>,
    on_state: StateHandler,
}

impl SpectrumClient {
    /// Starts a client that connects to the WebSocket server at `url`.
    ///
    /// Returns an error if the first connection could not be created, for
    /// example because `url` is not a valid WebSocket URL. After that, failed
    /// or closed connections are retried until the client is dropped.
    pub fn start(
        url: String,
        protocol: impl SpectrumProtocol + 'static,
        on_state: StateHandler,
    ) -> Result<Self, JsValue> {
        let inner = Rc::new_cyclic(|weak: &Weak<Inner>| {
            let weak_onopen = weak.clone();
            let weak_onmessage = weak.clone();
            let weak_onclose = weak.clone();
            let weak_onreconnect = weak.clone();
            Inner {
                url,
                protocol: Box::new(protocol),
                onopen: Closure::new(move |_: Event| {
                    if let Some(inner) = weak_onopen.upgrade() {
                        // The connection is open, so the next outage starts over
                        inner.reconnect_delay_ms.set(RECONNECT_INITIAL_DELAY_MS);
                        // Do not hold the borrow while the protocol runs
                        let ws = inner.websocket.borrow().clone();
                        if let Some(ws) = ws {
                            inner.protocol.on_open(&ws);
                            if inner.protocol.is_ready() {
                                (inner.on_state)(ConnectionState::Connected);
                            }
                        }
                    }
                }),
                onmessage: Closure::new(move |event: MessageEvent| {
                    let Some(inner) = weak_onmessage.upgrade() else {
                        return;
                    };
                    let data = match event.data().dyn_into::<js_sys::ArrayBuffer>() {
                        Ok(data) => data,
                        Err(e) => {
                            web_sys::console::error_1(&e);
                            return;
                        }
                    };
                    let ws = inner.websocket.borrow().clone();
                    if let Some(ws) = ws {
                        inner.protocol.on_message(&ws, &data);
                    }
                }),
                onclose: Closure::new(move |_: CloseEvent| {
                    if let Some(inner) = weak_onclose.upgrade() {
                        inner.protocol.on_close();
                        if !inner.stopped.get() {
                            (inner.on_state)(ConnectionState::Disconnected);
                        }
                        inner.schedule_reconnect();
                    }
                }),
                onreconnect: Closure::new(move || {
                    if let Some(inner) = weak_onreconnect.upgrade() {
                        inner.reconnect_timer.set(None);
                        if let Err(e) = inner.connect() {
                            web_sys::console::error_1(&e);
                            // No close event follows a failed WebSocket::new,
                            // so schedule the next attempt here
                            inner.schedule_timer(inner.next_reconnect_delay());
                        }
                    }
                }),
                websocket: RefCell::new(None),
                reconnect_timer: Cell::new(None),
                reconnect_delay_ms: Cell::new(RECONNECT_INITIAL_DELAY_MS),
                stopped: Cell::new(false),
                on_state,
            }
        });
        inner.connect()?;
        Ok(Self { inner })
    }
}

impl Drop for SpectrumClient {
    fn drop(&mut self) {
        self.inner.stop();
    }
}

impl Inner {
    fn connect(&self) -> Result<(), JsValue> {
        let ws = match self.protocol.subprotocol() {
            Some(subprotocol) => WebSocket::new_with_str(&self.url, subprotocol)?,
            None => WebSocket::new(&self.url)?,
        };
        ws.set_binary_type(BinaryType::Arraybuffer);
        ws.set_onopen(Some(self.onopen.as_ref().unchecked_ref()));
        ws.set_onmessage(Some(self.onmessage.as_ref().unchecked_ref()));
        ws.set_onclose(Some(self.onclose.as_ref().unchecked_ref()));
        *self.websocket.borrow_mut() = Some(ws);
        (self.on_state)(ConnectionState::Connecting);
        Ok(())
    }

    fn schedule_reconnect(&self) {
        // The closed websocket is no longer needed
        self.websocket.borrow_mut().take();
        self.schedule_timer(self.next_reconnect_delay());
    }

    /// Returns the delay for the next reconnect attempt and doubles it for the
    /// attempt after, up to `RECONNECT_MAX_DELAY_MS`.
    fn next_reconnect_delay(&self) -> i32 {
        let delay = self.reconnect_delay_ms.get();
        self.reconnect_delay_ms
            .set(delay.saturating_mul(2).min(RECONNECT_MAX_DELAY_MS));
        delay
    }

    /// Schedules `onreconnect` after `delay_ms`, unless the client has stopped.
    fn schedule_timer(&self, delay_ms: i32) {
        if self.stopped.get() {
            return;
        }
        let Some(window) = web_sys::window() else {
            return;
        };
        match window.set_timeout_with_callback_and_timeout_and_arguments_0(
            self.onreconnect.as_ref().unchecked_ref(),
            delay_ms,
        ) {
            Ok(id) => self.reconnect_timer.set(Some(id)),
            Err(e) => web_sys::console::error_1(&e),
        }
    }

    fn stop(&self) {
        self.stopped.set(true);
        if let Some(id) = self.reconnect_timer.take() {
            if let Some(window) = web_sys::window() {
                window.clear_timeout_with_handle(id);
            }
        }
        let ws = self.websocket.borrow_mut().take();
        if let Some(ws) = ws {
            self.protocol.on_stop(&ws);
            // Detach the handlers so that they are not called after being dropped
            ws.set_onopen(None);
            ws.set_onmessage(None);
            ws.set_onclose(None);
            let _ = ws.close();
            self.protocol.on_close();
        }
    }
}
