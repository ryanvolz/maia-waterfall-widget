# MQTT spectrum example

This example publishes the rows of an image as spectra to an MQTT broker. The
maia-waterfall spectrum listener subscribes to that broker and shows the image
as a waterfall. Use it to test the MQTT listener, or as a model for your own
publisher.

## Requirements

The example needs [Docker](https://docs.docker.com/get-started/get-docker/) with
its daemon running, or a broker of your own (see below). The broker is the
`eclipse-mosquitto:2` image, which has WebSocket support. The conda-forge
mosquitto package does not, so it is not used.

## Running it

```sh
pixi run -e mqtt-example mqtt-example
```

If nothing is listening on the port, the script starts a mosquitto container and
stops it when you press Ctrl-C. If a broker is already running there, the script
uses it and does not stop it. The script prints the address to give to the
waterfall:

```
Address for the waterfall's spectrum_url: mqtt://127.0.0.1:9001/maia/spectra
```

If Docker is not available, the script says so and prints the steps to make it
available. You can also run a broker of your own and point the example at it with
`--port`.

To see the image, set the `spectrum_url` of a waterfall component to that address.
The NiceGUI demo app (`pixi run nicegui-app`) passes its own WebSocket address to
the waterfall, so to test with this example, set `spectrum_url` on a waterfall
from your own code. Any MQTT 5 broker with a WebSocket listener works the same
way, as long as it serves MQTT at `/mqtt`.

### Using your own broker

The example only uses the broker to forward messages, so any MQTT 5 broker works
if it meets these conditions:

- It has a WebSocket listener, on the port you pass with `--port`.
- It serves MQTT at the path `/mqtt` and accepts the WebSocket subprotocol `mqtt`.
- It accepts MQTT 5 connections without credentials.

If something is listening on the port, the example uses it and does not start a
container. Brokers that only speak MQTT 3.1.1 will not work, because the spectrum
listener uses MQTT 5 properties for the `f32buffer` format.

### Options

Run `pixi run -e mqtt-example mqtt-example --help` for the full list. The
defaults are:

| Option | Default | Meaning |
|---|---|---|
| `--image` | `examples/waterfall.jpg` | Grayscale image. Each row is one spectrum. The image loops. |
| `--rate` | `10` | Spectra per second. |
| `--port` | `9001` | WebSocket port of the broker. |
| `--topic` | `maia/spectra` | Topic to publish to. |
| `--format` | `f32buffer` | Message format: `f32buffer` or `radiohound`. |
| `--subchannels` | `1` | Number of subchannels each row is split into. |
| `--center-freq` | `915e6` | Center frequency in Hz, sent with each message. |
| `--sample-rate` | `960e6` | Sample rate in Hz, sent with each message. |

The arguments can be passed after the task name, for example
`pixi run -e mqtt-example mqtt-example --rate 5 --format radiohound`.

### How an image becomes spectra

The image is read as grayscale and each pixel is converted to linear power with the following formula:

    power = 10 ** ((67.7 * pixel / 255 - 80) / 10)

So a pixel value of 0 is -80 dB and 255 is -12.3 dB. Each row of the image is one
spectrum, and the number of samples in a spectrum is the image width. The image
must be grayscale (one channel). A color image is refused.

### Subchannels

With `--subchannels 1` (the normal case) the whole row is one spectrum. With
`--subchannels N`, each row is split into N equal parts, and each part is one
subchannel. The image width must be divisible by N, or the script exits.

Every message carries the whole row, so all N subchannels arrive together. A
listener chooses which subchannel to show with its `subchannel_idx` setting, and
the index wraps around, so index `k` shows part `k mod N`. For example, with
`--subchannels 3` on a 300-pixel-wide image, each part is 100 samples. Index 0 is
pixels 0 to 99, index 1 is pixels 100 to 199, index 2 is pixels 200 to 299, and
index 3 is pixels 0 to 99 again.

## For developers: publishing spectra yourself

This section has everything needed to write a publisher for the spectrum
listener, in any language with an MQTT 5 client that can use WebSockets.

### Connection

- The listener connects to the broker over **WebSocket** at the path `/mqtt`,
  requesting the WebSocket subprotocol `mqtt`. The broker's WebSocket listener
  must be enabled, and it usually has its own port, for example 9001.
- The waterfall's URL is `mqtt://host:port/<topic>` (or `mqtts://` for TLS, which
  maps to `wss://`). The host and port are the broker's WebSocket listener, and
  the **topic filter** is everything after the first `/` following the port.
  Wildcards `+` and `#` are written as they are. A topic of `a/+/data` subscribes
  to every topic that matches it.
- The listener subscribes with **QoS 0**. Publish with QoS 0. Retained messages
  are not needed. The listener uses the most recent message it receives.
- The listener uses MQTT **version 5**. Anything in the user properties and content
  type below is an MQTT 5 feature, so the publisher must also use version 5.

### Format `f32buffer`

Use this format when you have spectra as an array of numbers.

- **Content type** (MQTT property `Content Type`): `<float32`
- **Payload**: the spectra as little-endian 32-bit floats, in row-major order,
  with the subchannels of a spectrum next to each other. A message of shape
  `[S, N]` has `4 * S * N` bytes.
- **User properties** (MQTT property `User Property`, each a key/value pair of
  strings), all JSON-encoded:
  - `shape`: `[S, N]`, the number of subchannels and samples per subchannel, for
    example `[1, 4096]`. A one-element `[N]` is also accepted.
  - `sample_rate_hz`: the sample rate in Hz, for example `"960000000.0"`.
  - `center_freq_hz`: the center frequency in Hz, for example `"915000000.0"`.
  - `spectrum_rate_hz`: the spectra per second, for example `"10.0"`.

The waterfall sets its frequency, sample rate and update rate from these values
when they change.

### Format `radiohound`

Use this format for the RadioHound client's messages. The payload is JSON.

- **Content type**: not used. It can be absent.
- **Payload**: a UTF-8 JSON object:

```json
{
  "type": "float32",
  "data": "<base64 of the little-endian float32 samples>",
  "sample_rate": 960000000.0,
  "center_frequency": 915000000.0,
  "metadata": {
    "nfft": 4096,
    "scan_time": 0.1
  }
}
```

- `type` must be `"float32"`; other values are ignored.
- `data` is the base64 of the whole message: all subchannels, in order, each
  `nfft` samples long. Its length must be a multiple of 4 bytes.
- `nfft` is the number of samples in each subchannel.
- `scan_time` is the time between spectra in seconds, so the spectra per second
  is `1 / scan_time`. A value that is zero or negative leaves the update rate
  unchanged.

### Choosing the frequency and rate

The center frequency, sample rate and update rate are sent with every message.
Send the values that are true for your data. If they change, the waterfall
follows them with the next message.

### Checking your publisher

1. Start the example, or your own broker, and note the address.
2. Set the waterfall's `spectrum_url` to `mqtt://<host>:<port>/<topic>`.
3. The waterfall should show your data within a second or two. The example
   prints how many rows it has published. The browser console shows a warning
   for a message the waterfall cannot read: a message in an unknown format is
   reported once per connection, and an invalid message is reported once until
   a valid one arrives.

### What the listener does with each message

- A message whose content type is `<float32` is read as `f32buffer`. Anything
  else is parsed as JSON and read as `radiohound` if it has `type` set to
  `float32`. Other messages are ignored, so the topic may carry other traffic.
- The spectrum is resampled to the waterfall's number of frequency samples,
  averaged with the previous spectra if the averaging count is above 1, and
  shown at the waterfall update rate. Spectra that arrive faster than the update
  rate are queued and shown in order.
- Only one spectrum listener is active at a time. Setting `spectrum_url` to
  another address stops the previous listener.
