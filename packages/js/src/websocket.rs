// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

//! WebSocket client for receiving spectra.
//!
//! This is modeled on `maia_wasm::websocket::WebSocketClient`: binary messages
//! containing little-endian `f32` linear power spectra are received as
//! `ArrayBuffer`s, and the connection is re-established when it closes.
//! Unlike the maia-wasm client, the URL is chosen by the caller and received
//! spectra are given to a callback rather than directly to a `Waterfall`, so
//! that they can go through resampling and averaging first.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};

/// Delay before trying to reconnect after the connection is closed.
///
/// maia-wasm reconnects immediately, but that relies on the server always
/// being there. Here the server may be unreachable, and an immediate retry
/// would turn into a busy loop.
const RECONNECT_DELAY_MS: i32 = 1000;

/// Callback that receives each linear power spectrum from the WebSocket.
pub type SpectrumHandler = Rc<dyn Fn(&js_sys::Float32Array) -> Result<(), JsValue>>;

/// WebSocket client that passes received spectra to a [`SpectrumHandler`].
///
/// The connection is closed, and no reconnection is attempted, when the client
/// is dropped.
pub struct WebSocketClient {
    inner: Rc<Inner>,
}

struct Inner {
    url: String,
    // These closures are owned here (instead of being leaked with
    // `into_js_value()`) so that they are freed when the client is dropped.
    onmessage: Closure<dyn Fn(MessageEvent)>,
    onclose: Closure<dyn Fn(CloseEvent)>,
    onreconnect: Closure<dyn Fn()>,
    websocket: RefCell<Option<WebSocket>>,
    reconnect_timer: Cell<Option<i32>>,
    stopped: Cell<bool>,
}

impl WebSocketClient {
    /// Starts a WebSocket client that connects to `url`.
    ///
    /// Returns an error if the first connection could not be created, for
    /// example because `url` is not a valid WebSocket URL. After that, failed
    /// or closed connections are retried until the client is dropped.
    pub fn start(url: String, on_spectrum: SpectrumHandler) -> Result<Self, JsValue> {
        let inner = Rc::new_cyclic(|weak: &Weak<Inner>| {
            let weak_onclose = weak.clone();
            let weak_onreconnect = weak.clone();
            Inner {
                url,
                onmessage: onmessage(on_spectrum),
                onclose: Closure::new(move |_: CloseEvent| {
                    if let Some(inner) = weak_onclose.upgrade() {
                        inner.schedule_reconnect();
                    }
                }),
                onreconnect: Closure::new(move || {
                    if let Some(inner) = weak_onreconnect.upgrade() {
                        inner.reconnect_timer.set(None);
                        if let Err(e) = inner.connect() {
                            web_sys::console::error_1(&e);
                        }
                    }
                }),
                websocket: RefCell::new(None),
                reconnect_timer: Cell::new(None),
                stopped: Cell::new(false),
            }
        });
        inner.connect()?;
        Ok(Self { inner })
    }
}

impl Drop for WebSocketClient {
    fn drop(&mut self) {
        self.inner.stop();
    }
}

fn onmessage(on_spectrum: SpectrumHandler) -> Closure<dyn Fn(MessageEvent)> {
    Closure::new(move |event: MessageEvent| {
        let data = match event.data().dyn_into::<js_sys::ArrayBuffer>() {
            Ok(x) => x,
            Err(e) => {
                web_sys::console::error_1(&e);
                return;
            }
        };
        // Creating a Float32Array throws if the length is not a multiple of 4
        if data.byte_length() % 4 != 0 {
            web_sys::console::error_1(&"spectrum message length is not a multiple of 4 bytes".into());
            return;
        }
        if let Err(e) = on_spectrum(&js_sys::Float32Array::new(&data)) {
            web_sys::console::error_1(&e);
        }
    })
}

impl Inner {
    fn connect(&self) -> Result<(), JsValue> {
        let ws = WebSocket::new(&self.url)?;
        ws.set_binary_type(BinaryType::Arraybuffer);
        ws.set_onmessage(Some(self.onmessage.as_ref().unchecked_ref()));
        ws.set_onclose(Some(self.onclose.as_ref().unchecked_ref()));
        *self.websocket.borrow_mut() = Some(ws);
        Ok(())
    }

    fn schedule_reconnect(&self) {
        if self.stopped.get() {
            return;
        }
        // The closed websocket is no longer needed
        self.websocket.borrow_mut().take();
        let Some(window) = web_sys::window() else {
            return;
        };
        match window.set_timeout_with_callback_and_timeout_and_arguments_0(
            self.onreconnect.as_ref().unchecked_ref(),
            RECONNECT_DELAY_MS,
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
        if let Some(ws) = self.websocket.borrow_mut().take() {
            // Detach the handlers so that they are not called after being dropped
            ws.set_onmessage(None);
            ws.set_onclose(None);
            let _ = ws.close();
        }
    }
}
