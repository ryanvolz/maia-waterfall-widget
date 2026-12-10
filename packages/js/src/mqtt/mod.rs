// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

//! MQTT listener for spectra.
//!
//! The listener subscribes to a topic on an MQTT 5 broker and gives the spectra
//! in the messages it receives to a [`SpectrumHandler`], along with the center
//! frequency, sample rate, and update rate that come with them. The messages
//! can be in the "f32buffer" or the "radiohound" format (see [`format`]).
//!
//! A browser cannot make a plain MQTT connection, so this is MQTT over a
//! WebSocket, which brokers serve on a port of their own. The connection and
//! its reconnection is handled by [`SpectrumClient`], and this module is the
//! [`SpectrumProtocol`] that speaks MQTT on it. It only subscribes with QoS 0,
//! so there are no acknowledgements of messages to send.

mod format;

use crate::spectrum_client::{
    ConnectionState, SpectrumClient, SpectrumHandler, SpectrumProtocol, StateHandler,
};
use format::{MessageError, PacketReader, decode_message, parse_url};
use mqtt5_protocol::QoS;
use mqtt5_protocol::packet::connack::ConnAckPacket;
use mqtt5_protocol::packet::connect::ConnectPacket;
use mqtt5_protocol::packet::disconnect::DisconnectPacket;
use mqtt5_protocol::packet::pingreq::PingReqPacket;
use mqtt5_protocol::packet::publish::PublishPacket;
use mqtt5_protocol::packet::suback::SubAckPacket;
use mqtt5_protocol::packet::subscribe::SubscribePacket;
use mqtt5_protocol::packet::{FixedHeader, MqttPacket, PacketType};
use mqtt5_protocol::time::Duration;
use mqtt5_protocol::types::ConnectOptions;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::WebSocket;

/// How long the broker waits for a packet before it disconnects the client.
const KEEP_ALIVE_SECONDS: u16 = 60;

/// Packet identifier of the only SUBSCRIBE that is sent.
const SUBSCRIBE_PACKET_ID: u16 = 1;

/// The value of `WebSocket.readyState` for an open connection.
const WEBSOCKET_OPEN: u16 = 1;

/// Starts a client that subscribes to the topic of the `mqtt://` or
/// `mqtts://` URL and gives the spectra that it receives to `on_spectrum`.
///
/// `subchannel_idx` is read for each message to choose which subchannel is used
/// when a message has several. Returns a message that says what is wrong with
/// the URL when it cannot be used.
pub fn start(
    url: &str,
    subchannel_idx: Rc<Cell<usize>>,
    on_spectrum: SpectrumHandler,
    on_state: StateHandler,
) -> Result<SpectrumClient, String> {
    let url = parse_url(url)?;
    let protocol = MqttSpectra::new(url.topic, subchannel_idx, on_spectrum, Rc::clone(&on_state));
    SpectrumClient::start(url.websocket_url, protocol, on_state)
        .map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))
}

struct MqttSpectra {
    shared: Rc<Shared>,
}

struct Shared {
    topic: String,
    subchannel_idx: Rc<Cell<usize>>,
    on_spectrum: SpectrumHandler,
    on_state: StateHandler,
    reader: RefCell<PacketReader>,
    // The connection that the ping timer sends on, while there is one
    websocket: RefCell<Option<WebSocket>>,
    ping_timer: Cell<Option<i32>>,
    // Owned here instead of being leaked, so that it is freed with the listener
    onping: Closure<dyn Fn()>,
    // Warn about these once for each connection instead of for each message
    warned_unknown_format: Cell<bool>,
    warned_invalid: Cell<bool>,
}

impl MqttSpectra {
    fn new(
        topic: String,
        subchannel_idx: Rc<Cell<usize>>,
        on_spectrum: SpectrumHandler,
        on_state: StateHandler,
    ) -> Self {
        let shared = Rc::new_cyclic(|weak: &Weak<Shared>| {
            let weak = weak.clone();
            Shared {
                topic,
                subchannel_idx,
                on_spectrum,
                on_state,
                reader: RefCell::new(PacketReader::new()),
                websocket: RefCell::new(None),
                ping_timer: Cell::new(None),
                onping: Closure::new(move || {
                    if let Some(shared) = weak.upgrade() {
                        shared.send_ping();
                    }
                }),
                warned_unknown_format: Cell::new(false),
                warned_invalid: Cell::new(false),
            }
        });
        Self { shared }
    }
}

impl SpectrumProtocol for MqttSpectra {
    fn subprotocol(&self) -> Option<&str> {
        // The name of the WebSocket subprotocol that brokers ask for
        Some("mqtt")
    }

    fn is_ready(&self) -> bool {
        // Connected is reported once the subscription is granted, not on open
        false
    }

    fn on_open(&self, ws: &WebSocket) {
        self.shared.reader.borrow_mut().clear();
        *self.shared.websocket.borrow_mut() = Some(ws.clone());
        let client_id = format!("maia-waterfall-{:08x}", (js_sys::Math::random() * f64::from(u32::MAX)) as u32);
        let options = ConnectOptions::new(client_id)
            .with_keep_alive(Duration::from_secs(u64::from(KEEP_ALIVE_SECONDS)))
            .with_clean_start(true);
        self.shared.send_packet(ws, &ConnectPacket::new(options));
        self.shared.start_ping_timer();
    }

    fn on_message(&self, ws: &WebSocket, data: &js_sys::ArrayBuffer) {
        self.shared
            .reader
            .borrow_mut()
            .push(&js_sys::Uint8Array::new(data).to_vec());
        loop {
            // Do not hold the borrow while handling the packet
            let packet = self.shared.reader.borrow_mut().next_packet();
            match packet {
                Ok(Some(packet)) => self.shared.handle_packet(ws, packet),
                Ok(None) => break,
                Err(message) => {
                    web_sys::console::error_1(
                        &format!("maia-waterfall: MQTT stream is broken, reconnecting: {message}").into(),
                    );
                    let _ = ws.close();
                    break;
                }
            }
        }
    }

    fn on_close(&self) {
        self.shared.reader.borrow_mut().clear();
        self.shared.stop_ping_timer();
        self.shared.websocket.borrow_mut().take();
        self.shared.warned_unknown_format.set(false);
        self.shared.warned_invalid.set(false);
    }

    fn on_stop(&self, ws: &WebSocket) {
        self.shared.send_packet(ws, &DisconnectPacket::normal());
    }
}

impl Shared {
    fn send_bytes(&self, ws: &WebSocket, bytes: &[u8]) {
        if ws.ready_state() != WEBSOCKET_OPEN {
            return;
        }
        if let Err(e) = ws.send_with_u8_array(bytes) {
            web_sys::console::error_1(&e);
        }
    }

    fn send_packet(&self, ws: &WebSocket, packet: &impl MqttPacket) {
        let mut bytes = Vec::new();
        match packet.encode(&mut bytes) {
            Ok(()) => self.send_bytes(ws, &bytes),
            Err(e) => web_sys::console::error_1(
                &format!("maia-waterfall: cannot encode an MQTT packet: {e}").into(),
            ),
        }
    }

    /// Reports a refused connection or subscription, then closes the socket so
    /// that the client reconnects. The close reports `Disconnected` again, and
    /// the monitor ignores it.
    fn refuse(&self, ws: &WebSocket) {
        (self.on_state)(ConnectionState::Disconnected);
        let _ = ws.close();
    }

    fn send_ping(&self) {
        let ws = self.websocket.borrow().clone();
        if let Some(ws) = ws {
            self.send_bytes(&ws, &PingReqPacket::default().encode_complete());
        }
    }

    fn start_ping_timer(&self) {
        self.stop_ping_timer();
        let Some(window) = web_sys::window() else {
            return;
        };
        // Ping at half the keep alive time, so that one that is late does not
        // get the connection closed by the broker
        let interval_ms = i32::from(KEEP_ALIVE_SECONDS) * 500;
        match window.set_interval_with_callback_and_timeout_and_arguments_0(
            self.onping.as_ref().unchecked_ref(),
            interval_ms,
        ) {
            Ok(id) => self.ping_timer.set(Some(id)),
            Err(e) => web_sys::console::error_1(&e),
        }
    }

    fn stop_ping_timer(&self) {
        if let Some(id) = self.ping_timer.take() {
            if let Some(window) = web_sys::window() {
                window.clear_interval_with_handle(id);
            }
        }
    }

    fn handle_packet(&self, ws: &WebSocket, raw: format::RawPacket) {
        let Some(packet_type) = PacketType::from_u8(raw.packet_type) else {
            web_sys::console::warn_1(
                &format!("maia-waterfall: ignoring an MQTT packet of unknown type {}", raw.packet_type).into(),
            );
            return;
        };
        let header = FixedHeader::new(packet_type, raw.flags, raw.body.len().try_into().unwrap_or(u32::MAX));
        let mut body: &[u8] = &raw.body;
        match packet_type {
            PacketType::ConnAck => match ConnAckPacket::decode_body(&mut body, &header) {
                Ok(connack) if connack.reason_code.is_success() => {
                    let subscribe = SubscribePacket::new(SUBSCRIBE_PACKET_ID)
                        .add_filter(self.topic.clone(), QoS::AtMostOnce);
                    self.send_packet(ws, &subscribe);
                }
                Ok(connack) => {
                    web_sys::console::error_1(
                        &format!(
                            "maia-waterfall: the MQTT broker refused the connection: {:?}",
                            connack.reason_code
                        )
                        .into(),
                    );
                    self.refuse(ws);
                }
                Err(e) => {
                    web_sys::console::error_1(
                        &format!("maia-waterfall: cannot read the MQTT CONNACK: {e}").into(),
                    );
                    self.refuse(ws);
                }
            },
            PacketType::SubAck => match SubAckPacket::decode_body_with_version(&mut body, &header, 5) {
                Ok(suback) => {
                    let mut granted = !suback.reason_codes.is_empty();
                    for code in &suback.reason_codes {
                        if !code.is_success() {
                            granted = false;
                            web_sys::console::error_1(
                                &format!(
                                    "maia-waterfall: the MQTT broker refused the subscription to {:?}: {code:?}",
                                    self.topic
                                )
                                .into(),
                            );
                        }
                    }
                    if granted {
                        (self.on_state)(ConnectionState::Connected);
                    } else {
                        self.refuse(ws);
                    }
                }
                Err(e) => {
                    web_sys::console::error_1(
                        &format!("maia-waterfall: cannot read the MQTT SUBACK: {e}").into(),
                    );
                    self.refuse(ws);
                }
            },
            PacketType::Publish => {
                match PublishPacket::decode_body_with_version(&mut body, &header, 5) {
                    Ok(publish) => self.handle_publish(&publish),
                    Err(e) => web_sys::console::warn_1(
                        &format!("maia-waterfall: cannot read an MQTT message: {e}").into(),
                    ),
                }
            }
            PacketType::Disconnect => web_sys::console::warn_1(
                &"maia-waterfall: the MQTT broker disconnected, reconnecting".into(),
            ),
            // Nothing to do for PINGRESP, and nothing else is expected
            _ => {}
        }
    }

    fn handle_publish(&self, publish: &PublishPacket) {
        match decode_message(publish, self.subchannel_idx.get()) {
            Ok(spectrum) => {
                self.warned_invalid.set(false);
                if let Err(e) = (self.on_spectrum)(spectrum) {
                    web_sys::console::error_1(&e);
                }
            }
            Err(MessageError::UnknownFormat) => {
                if !self.warned_unknown_format.replace(true) {
                    web_sys::console::warn_1(
                        &format!(
                            "maia-waterfall: ignoring MQTT messages on {:?} that are not in the f32buffer or radiohound format",
                            publish.topic_name
                        )
                        .into(),
                    );
                }
            }
            Err(MessageError::Invalid(message)) => {
                if !self.warned_invalid.replace(true) {
                    web_sys::console::warn_1(
                        &format!(
                            "maia-waterfall: ignoring an invalid MQTT message on {:?}: {message}",
                            publish.topic_name
                        )
                        .into(),
                    );
                }
            }
        }
    }
}
