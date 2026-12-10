// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Raw spectra received over a WebSocket.
//!
//! This is modeled on `maia_wasm::websocket::WebSocketClient`: binary messages
//! containing little-endian `f32` linear power spectra are received as
//! `ArrayBuffer`s. Unlike the maia-wasm client, the URL is chosen by the caller
//! and received spectra are given to a callback rather than directly to a
//! `Waterfall`, so that they can go through resampling and averaging first. The
//! connection and its reconnection are handled by [`SpectrumClient`].

use crate::spectrum_client::{
    Spectrum, SpectrumClient, SpectrumHandler, SpectrumProtocol, StateHandler,
};
use wasm_bindgen::prelude::*;
use web_sys::WebSocket;

struct RawSpectra {
    on_spectrum: SpectrumHandler,
}

impl SpectrumProtocol for RawSpectra {
    fn on_message(&self, _ws: &WebSocket, data: &js_sys::ArrayBuffer) {
        // Creating a Float32Array throws if the length is not a multiple of 4
        if data.byte_length() % 4 != 0 {
            web_sys::console::error_1(
                &"spectrum message length is not a multiple of 4 bytes".into(),
            );
            return;
        }
        let samples = js_sys::Float32Array::new(data).to_vec();
        if let Err(e) = (self.on_spectrum)(Spectrum::new(samples)) {
            web_sys::console::error_1(&e);
        }
    }
}

/// Starts a client that receives raw spectra from the WebSocket server at `url`.
///
/// `on_state` is told when the connection opens, closes, and is retried.
pub fn start(
    url: String,
    on_spectrum: SpectrumHandler,
    on_state: StateHandler,
) -> Result<SpectrumClient, JsValue> {
    SpectrumClient::start(url, RawSpectra { on_spectrum }, on_state)
}
