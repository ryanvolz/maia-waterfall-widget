// SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
// SPDX-License-Identifier: MIT OR Apache-2.0

//! The parts of the MQTT listener that do not need a browser: the URL, the
//! reassembly of packets from the bytes of a stream, and the formats of the
//! messages that have spectra.

use crate::spectrum_client::{Spectrum, SpectrumMetadata};
use base64::Engine;
use mqtt5_protocol::packet::publish::PublishPacket;
use mqtt5_protocol::protocol::v5::properties::{PropertyId, PropertyValue};
use serde_json::Value;

/// Where an MQTT listener connects and what it subscribes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MqttUrl {
    /// URL of the WebSocket that carries the MQTT connection
    pub websocket_url: String,
    /// Topic filter to subscribe to
    pub topic: String,
}

/// Path of the WebSocket endpoint that brokers serve MQTT on.
pub const WEBSOCKET_PATH: &str = "/mqtt";

/// Parses `mqtt://host:port/topic` or `mqtts://host:port/topic`.
///
/// A browser cannot make a plain MQTT connection, so the connection is MQTT
/// over WebSocket to `ws://host:port/mqtt` (`wss://` for `mqtts://`). The
/// topic is everything after the first `/` after the host, and is not decoded,
/// so that the wildcards `+` and `#` can be written as they are (a URL parser
/// would take a `#` for the start of a fragment).
pub fn parse_url(url: &str) -> Result<MqttUrl, String> {
    let (websocket_scheme, rest) = if let Some(rest) = url.strip_prefix("mqtt://") {
        ("ws", rest)
    } else if let Some(rest) = url.strip_prefix("mqtts://") {
        ("wss", rest)
    } else {
        return Err("the URL does not start with mqtt:// or mqtts://".to_string());
    };
    let Some((authority, topic)) = rest.split_once('/') else {
        return Err("the URL has no topic, which is what comes after the host and port, as in mqtt://host:9001/some/topic".to_string());
    };
    if authority.is_empty() {
        return Err("the URL has no host".to_string());
    }
    if authority.contains('@') {
        return Err("credentials in the URL are not supported".to_string());
    }
    if topic.is_empty() {
        return Err("the URL has no topic, which is what comes after the host and port, as in mqtt://host:9001/some/topic".to_string());
    }
    if !mqtt5_protocol::validation::is_valid_topic_filter(topic) {
        return Err(format!("{topic:?} is not a valid MQTT topic filter"));
    }
    Ok(MqttUrl {
        websocket_url: format!("{websocket_scheme}://{authority}{WEBSOCKET_PATH}"),
        topic: topic.to_string(),
    })
}

/// Largest packet that is accepted. A spectrum of a million samples is about
/// 4 MB, so this is a limit to protect against a broken stream, not a restriction.
pub const MAX_PACKET_BYTES: usize = 64 * 1024 * 1024;

/// A complete packet found in a stream: its type, flags and the bytes after the
/// fixed header.
#[derive(Debug, PartialEq, Eq)]
pub struct RawPacket {
    pub packet_type: u8,
    pub flags: u8,
    pub body: Vec<u8>,
}

/// Collects the bytes of a stream and splits them into MQTT packets.
///
/// MQTT over WebSocket does not have to put each packet in its own message, so
/// a packet can be split over several messages and a message can have several
/// packets.
#[derive(Debug, Default)]
pub struct PacketReader {
    buffer: Vec<u8>,
}

impl PacketReader {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets what has been received, such as when the connection is lost.
    pub fn clear(&mut self) {
        self.buffer.clear();
    }

    /// Adds received bytes to the stream.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Takes the next complete packet out of the stream, if there is one.
    ///
    /// An error means that the stream is not MQTT, or is broken, and it cannot
    /// be read any further. The reader is cleared when that happens.
    pub fn next_packet(&mut self) -> Result<Option<RawPacket>, String> {
        if self.buffer.is_empty() {
            return Ok(None);
        }
        // Variable byte integer of the remaining length, 1 to 4 bytes after the first
        let mut remaining_length = 0usize;
        let mut multiplier = 1usize;
        let mut index = 1;
        loop {
            let Some(&byte) = self.buffer.get(index) else {
                return Ok(None); // the length is not complete yet
            };
            remaining_length += usize::from(byte & 0x7f) * multiplier;
            index += 1;
            if byte & 0x80 == 0 {
                break;
            }
            multiplier *= 128;
            if index > 4 {
                self.clear();
                return Err("a packet has an invalid length".to_string());
            }
        }
        if remaining_length > MAX_PACKET_BYTES {
            self.clear();
            return Err(format!(
                "a packet of {remaining_length} bytes is larger than the limit of {MAX_PACKET_BYTES}"
            ));
        }
        if self.buffer.len() < index + remaining_length {
            return Ok(None); // the body is not complete yet
        }
        let first = self.buffer[0];
        let body = self.buffer[index..index + remaining_length].to_vec();
        self.buffer.drain(..index + remaining_length);
        Ok(Some(RawPacket {
            packet_type: first >> 4,
            flags: first & 0x0f,
            body,
        }))
    }
}

/// Why a PUBLISH message does not give a spectrum.
#[derive(Debug, PartialEq)]
pub enum MessageError {
    /// The message is not in a format that is known. It is not an error to
    /// see these, because a topic can carry other kinds of messages.
    UnknownFormat,
    /// The message is in a known format but is wrong.
    Invalid(String),
}

/// Gets a spectrum from a message in the "f32buffer" or "radiohound" format.
///
/// `subchannel_idx` selects which of several spectra in a message is used, and
/// wraps around to the number of them that the message has.
pub fn decode_message(publish: &PublishPacket, subchannel_idx: usize) -> Result<Spectrum, MessageError> {
    if publish.properties.get_content_type().as_deref() == Some("<float32") {
        decode_f32buffer(publish, subchannel_idx)
    } else {
        decode_radiohound(&publish.payload, subchannel_idx)
    }
}

/// The value of a user property of a message, if it has one.
fn user_property<'a>(publish: &'a PublishPacket, name: &str) -> Option<&'a str> {
    publish
        .properties
        .get_all(PropertyId::UserProperty)?
        .iter()
        .find_map(|value| match value {
            PropertyValue::Utf8StringPair(key, value) if key == name => Some(value.as_str()),
            _ => None,
        })
}

fn json_user_property(publish: &PublishPacket, name: &str) -> Result<Value, MessageError> {
    let text = user_property(publish, name)
        .ok_or_else(|| MessageError::Invalid(format!("the message has no {name} property")))?;
    serde_json::from_str(text)
        .map_err(|e| MessageError::Invalid(format!("the {name} property is not valid JSON: {e}")))
}

fn number_user_property(publish: &PublishPacket, name: &str) -> Result<f64, MessageError> {
    json_user_property(publish, name)?
        .as_f64()
        .ok_or_else(|| MessageError::Invalid(format!("the {name} property is not a number")))
}

/// Format with the spectra as a buffer of little-endian `f32` in the payload,
/// and everything else in the properties of the message. The content type is
/// `<float32` and the user properties are JSON: `shape` (`[subchannels,
/// samples]`), `sample_rate_hz`, `center_freq_hz` and `spectrum_rate_hz`.
fn decode_f32buffer(publish: &PublishPacket, subchannel_idx: usize) -> Result<Spectrum, MessageError> {
    let shape = json_user_property(publish, "shape")?;
    let dimensions: Vec<usize> = shape
        .as_array()
        .and_then(|array| array.iter().map(|n| n.as_u64().map(|n| n as usize)).collect())
        .ok_or_else(|| MessageError::Invalid("the shape property is not a list of whole numbers".to_string()))?;
    let (num_subchannels, num_samples) = match dimensions[..] {
        [num_subchannels, num_samples] => (num_subchannels, num_samples),
        [num_samples] => (1, num_samples),
        _ => {
            return Err(MessageError::Invalid(format!(
                "the shape {dimensions:?} does not have one or two dimensions"
            )));
        }
    };
    if num_subchannels == 0 || num_samples == 0 {
        return Err(MessageError::Invalid(format!("the shape {dimensions:?} is empty")));
    }
    let expected_bytes = num_subchannels
        .checked_mul(num_samples)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| MessageError::Invalid("the shape is too large".to_string()))?;
    if publish.payload.len() != expected_bytes {
        return Err(MessageError::Invalid(format!(
            "the payload has {} bytes but the shape {dimensions:?} needs {expected_bytes}",
            publish.payload.len()
        )));
    }
    let metadata = SpectrumMetadata {
        center_freq_hz: Some(number_user_property(publish, "center_freq_hz")?),
        sample_rate_hz: Some(number_user_property(publish, "sample_rate_hz")?),
        update_rate_hz: Some(number_user_property(publish, "spectrum_rate_hz")?),
    };
    let subchannel = subchannel_idx % num_subchannels;
    let samples = publish.payload[subchannel * num_samples * 4..(subchannel + 1) * num_samples * 4]
        .chunks_exact(4)
        .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        .collect();
    Ok(Spectrum { samples, metadata })
}

/// Format with a JSON payload: `type` is `float32`, `data` is the base64 of
/// little-endian `f32`, `sample_rate`, `center_frequency` and
/// `metadata.{scan_time, nfft}`, where `1 / scan_time` is the update rate and
/// `nfft` is the number of samples of each of the subchannels in `data`.
fn decode_radiohound(payload: &[u8], subchannel_idx: usize) -> Result<Spectrum, MessageError> {
    let message: Value = serde_json::from_slice(payload).map_err(|_| MessageError::UnknownFormat)?;
    if message.get("type").and_then(Value::as_str) != Some("float32") {
        return Err(MessageError::UnknownFormat);
    }
    let Some(data) = message.get("data").and_then(Value::as_str) else {
        return Err(MessageError::UnknownFormat);
    };
    let number = |value: Option<&Value>, name: &str| -> Result<f64, MessageError> {
        value
            .and_then(Value::as_f64)
            .ok_or_else(|| MessageError::Invalid(format!("{name} is missing or not a number")))
    };
    let metadata = message.get("metadata");
    let nfft = number(metadata.and_then(|m| m.get("nfft")), "metadata.nfft")?;
    if nfft < 1.0 || nfft.fract() != 0.0 {
        return Err(MessageError::Invalid(format!("metadata.nfft is {nfft}, not a positive whole number")));
    }
    let nfft = nfft as usize;
    let scan_time = number(metadata.and_then(|m| m.get("scan_time")), "metadata.scan_time")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| MessageError::Invalid(format!("data is not valid base64: {e}")))?;
    if bytes.len() % 4 != 0 {
        return Err(MessageError::Invalid(format!("data has {} bytes, which is not a multiple of 4", bytes.len())));
    }
    let num_samples = bytes.len() / 4;
    let num_subchannels = num_samples / nfft;
    if num_subchannels == 0 {
        return Err(MessageError::Invalid(format!(
            "data has {num_samples} samples, fewer than the {nfft} of metadata.nfft"
        )));
    }
    let update_rate_hz = (scan_time > 0.0).then(|| 1.0 / scan_time);
    let metadata = SpectrumMetadata {
        center_freq_hz: Some(number(message.get("center_frequency"), "center_frequency")?),
        sample_rate_hz: Some(number(message.get("sample_rate"), "sample_rate")?),
        update_rate_hz,
    };
    let subchannel = subchannel_idx % num_subchannels;
    let samples = bytes[subchannel * nfft * 4..(subchannel + 1) * nfft * 4]
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    Ok(Spectrum { samples, metadata })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mqtt5_protocol::QoS;
    use mqtt5_protocol::packet::MqttPacket;

    fn f32_bytes(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn f32buffer(shape: &str, values: &[f32]) -> PublishPacket {
        PublishPacket::new("a/b", f32_bytes(values), QoS::AtMostOnce)
            .with_content_type("<float32".to_string())
            .with_user_property("shape".to_string(), shape.to_string())
            .with_user_property("sample_rate_hz".to_string(), "10000000.0".to_string())
            .with_user_property("center_freq_hz".to_string(), "915e6".to_string())
            .with_user_property("spectrum_rate_hz".to_string(), "2.5".to_string())
    }

    fn radiohound(values: &[f32], nfft: usize) -> PublishPacket {
        let data = base64::engine::general_purpose::STANDARD.encode(f32_bytes(values));
        let json = format!(
            r#"{{"type": "float32", "data": "{data}", "sample_rate": 2.4e6, "center_frequency": 100.5e6, "metadata": {{"nfft": {nfft}, "scan_time": 0.5}}}}"#
        );
        PublishPacket::new("radiohound/clients/data/x", json.into_bytes(), QoS::AtMostOnce)
    }

    #[test]
    fn urls_are_converted_to_websocket_urls_and_topics() {
        assert_eq!(
            parse_url("mqtt://broker:9001/dt/vsword/spectrogram-survey/+/data").unwrap(),
            MqttUrl {
                websocket_url: "ws://broker:9001/mqtt".to_string(),
                topic: "dt/vsword/spectrogram-survey/+/data".to_string(),
            }
        );
        assert_eq!(
            parse_url("mqtts://10.0.0.1:443/radiohound/clients/data/#").unwrap(),
            MqttUrl {
                websocket_url: "wss://10.0.0.1:443/mqtt".to_string(),
                topic: "radiohound/clients/data/#".to_string(),
            }
        );
        assert_eq!(parse_url("mqtt://[::1]:9001/t").unwrap().websocket_url, "ws://[::1]:9001/mqtt");
        assert_eq!(parse_url("mqtt://host/t").unwrap().websocket_url, "ws://host/mqtt");
    }

    #[test]
    fn bad_urls_are_refused() {
        for url in [
            "ws://host:9001/t",
            "mqtt://",
            "mqtt://host",
            "mqtt://host/",
            "mqtt:///topic",
            "mqtt://user:pass@host:9001/topic",
            "mqtt://host/a/#/b",
            "mqtt://host/a+/b",
            "mqtt://host/a\0b",
        ] {
            assert!(parse_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn packets_are_found_in_a_stream_however_it_is_split() {
        let mut stream = Vec::new();
        let publish = PublishPacket::new("t", vec![7u8; 300], QoS::AtMostOnce);
        publish.encode(&mut stream).unwrap();
        let first_len = stream.len();
        mqtt5_protocol::packet::pingresp::PingRespPacket::default().encode(&mut stream).unwrap();
        for chunk_size in [1, 2, 3, 7, 100, first_len, first_len + 1, stream.len()] {
            let mut reader = PacketReader::new();
            let mut found = Vec::new();
            for chunk in stream.chunks(chunk_size) {
                reader.push(chunk);
                while let Some(packet) = reader.next_packet().unwrap() {
                    found.push((packet.packet_type, packet.body.len()));
                }
            }
            // 300 bytes of payload and a 1 byte topic with its 2 byte length and a 0 byte of properties
            assert_eq!(found, [(3, 304), (13, 0)], "chunks of {chunk_size}");
        }
    }

    #[test]
    fn a_broken_stream_is_an_error_and_is_cleared() {
        let mut reader = PacketReader::new();
        reader.push(&[0x30, 0xff, 0xff, 0xff, 0xff, 0x01]);
        assert!(reader.next_packet().is_err());
        assert_eq!(reader.next_packet(), Ok(None));
        reader.push(&[0x30, 0xff, 0xff, 0xff, 0x7f]);
        assert!(reader.next_packet().is_err());
    }

    #[test]
    fn f32buffer_gives_the_spectrum_and_the_metadata() {
        let publish = f32buffer("[1, 4]", &[1.0, 2.0, 3.0, 4.0]);
        let spectrum = decode_message(&publish, 0).unwrap();
        assert_eq!(spectrum.samples, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(
            spectrum.metadata,
            SpectrumMetadata {
                center_freq_hz: Some(915e6),
                sample_rate_hz: Some(10e6),
                update_rate_hz: Some(2.5),
            }
        );
    }

    #[test]
    fn f32buffer_selects_the_subchannel_with_wrap_around() {
        let publish = f32buffer("[3, 2]", &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        for (idx, want) in [(0, [1.0, 2.0]), (1, [3.0, 4.0]), (2, [5.0, 6.0]), (3, [1.0, 2.0]), (7, [3.0, 4.0])] {
            assert_eq!(decode_message(&publish, idx).unwrap().samples, want, "{idx}");
        }
    }

    #[test]
    fn f32buffer_with_a_one_dimensional_shape() {
        let publish = f32buffer("[3]", &[1.0, 2.0, 3.0]);
        assert_eq!(decode_message(&publish, 5).unwrap().samples, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn f32buffer_with_a_wrong_payload_or_properties_is_invalid() {
        for publish in [
            f32buffer("[1, 4]", &[1.0, 2.0, 3.0]),
            f32buffer("[2, 4]", &[1.0, 2.0, 3.0, 4.0]),
            f32buffer("[0, 4]", &[]),
            f32buffer("[1, 2, 3]", &[1.0; 6]),
            f32buffer("\"four\"", &[1.0; 4]),
            f32buffer("[1, -4]", &[1.0; 4]),
            f32buffer("[18446744073709551615, 18446744073709551615]", &[1.0]),
            PublishPacket::new("a/b", f32_bytes(&[1.0]), QoS::AtMostOnce).with_content_type("<float32".to_string()),
        ] {
            assert!(matches!(decode_message(&publish, 0), Err(MessageError::Invalid(_))), "{publish:?}");
        }
        let mut publish = f32buffer("[1, 2]", &[1.0, 2.0]);
        publish.properties = {
            // Not a number
            let publish = PublishPacket::new("a/b", f32_bytes(&[1.0, 2.0]), QoS::AtMostOnce)
                .with_content_type("<float32".to_string())
                .with_user_property("shape".to_string(), "[1, 2]".to_string())
                .with_user_property("sample_rate_hz".to_string(), "\"fast\"".to_string())
                .with_user_property("center_freq_hz".to_string(), "1".to_string())
                .with_user_property("spectrum_rate_hz".to_string(), "1".to_string());
            publish.properties
        };
        assert!(matches!(decode_message(&publish, 0), Err(MessageError::Invalid(_))));
    }

    #[test]
    fn radiohound_gives_the_spectrum_and_the_metadata() {
        let publish = radiohound(&[1.0, 2.0, 3.0, 4.0], 4);
        let spectrum = decode_message(&publish, 0).unwrap();
        assert_eq!(spectrum.samples, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(
            spectrum.metadata,
            SpectrumMetadata {
                center_freq_hz: Some(100.5e6),
                sample_rate_hz: Some(2.4e6),
                update_rate_hz: Some(2.0),
            }
        );
    }

    #[test]
    fn radiohound_selects_the_subchannel_with_wrap_around() {
        let publish = radiohound(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 2);
        for (idx, want) in [(0, [1.0, 2.0]), (1, [3.0, 4.0]), (2, [5.0, 6.0]), (3, [1.0, 2.0])] {
            assert_eq!(decode_message(&publish, idx).unwrap().samples, want, "{idx}");
        }
        // Samples left over after the last whole subchannel are ignored
        let publish = radiohound(&[1.0, 2.0, 3.0, 4.0, 5.0], 2);
        assert_eq!(decode_message(&publish, 2).unwrap().samples, [1.0, 2.0]);
    }

    #[test]
    fn radiohound_without_a_scan_time_has_no_update_rate() {
        for scan_time in ["0", "-1"] {
            let data = base64::engine::general_purpose::STANDARD.encode(f32_bytes(&[1.0, 2.0]));
            let json = format!(
                r#"{{"type": "float32", "data": "{data}", "sample_rate": 1e6, "center_frequency": 1e6, "metadata": {{"nfft": 2, "scan_time": {scan_time}}}}}"#
            );
            let publish = PublishPacket::new("t", json.into_bytes(), QoS::AtMostOnce);
            assert_eq!(decode_message(&publish, 0).unwrap().metadata.update_rate_hz, None, "{scan_time}");
        }
    }

    #[test]
    fn radiohound_that_is_wrong_is_invalid_and_other_messages_are_unknown() {
        let data = base64::engine::general_purpose::STANDARD.encode(f32_bytes(&[1.0, 2.0]));
        let good = format!(
            r#"{{"type": "float32", "data": "{data}", "sample_rate": 1e6, "center_frequency": 1e6, "metadata": {{"nfft": 2, "scan_time": 1}}}}"#
        );
        let publish = |json: String| PublishPacket::new("t", json.into_bytes(), QoS::AtMostOnce);
        assert!(decode_message(&publish(good.clone()), 0).is_ok());
        for broken in [
            good.replace("\"nfft\": 2", "\"nfft\": 3"),
            good.replace("\"nfft\": 2", "\"nfft\": 0"),
            good.replace("\"nfft\": 2", "\"nfft\": 1.5"),
            good.replace("\"nfft\": 2, ", ""),
            good.replace("\"scan_time\": 1", "\"scan_time\": \"x\""),
            good.replace("\"sample_rate\": 1e6, ", ""),
            good.replace(&data, "not base64!"),
            good.replace(&data, "AAAA/w=="), // 5 bytes
        ] {
            assert!(matches!(decode_message(&publish(broken.clone()), 0), Err(MessageError::Invalid(_))), "{broken}");
        }
        for other in [
            "not json".to_string(),
            "[1, 2]".to_string(),
            r#"{"type": "int16", "data": "AAA="}"#.to_string(),
            r#"{"temperature": 21.5}"#.to_string(),
            r#"{"type": "float32"}"#.to_string(),
        ] {
            assert_eq!(decode_message(&publish(other.clone()), 0), Err(MessageError::UnknownFormat), "{other}");
        }
        let binary = PublishPacket::new("t", vec![0xff, 0xfe, 0x00], QoS::AtMostOnce);
        assert_eq!(decode_message(&binary, 0), Err(MessageError::UnknownFormat));
    }

    #[test]
    fn a_publish_survives_the_wire() {
        // The properties that the formats depend on are read back from what a broker would send
        let publish = f32buffer("[1, 2]", &[1.5, 2.5]);
        let mut wire = Vec::new();
        publish.encode(&mut wire).unwrap();
        let mut reader = PacketReader::new();
        reader.push(&wire);
        let raw = reader.next_packet().unwrap().unwrap();
        let header = mqtt5_protocol::packet::FixedHeader::new(
            mqtt5_protocol::packet::PacketType::Publish,
            raw.flags,
            raw.body.len() as u32,
        );
        let decoded = PublishPacket::decode_body_with_version(&mut raw.body.as_slice(), &header, 5).unwrap();
        let spectrum = decode_message(&decoded, 0).unwrap();
        assert_eq!(spectrum.samples, [1.5, 2.5]);
        assert_eq!(spectrum.metadata.update_rate_hz, Some(2.5));
    }
}
