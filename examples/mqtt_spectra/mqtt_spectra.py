#!/usr/bin/env python3
# SPDX-FileCopyrightText: Copyright (c) 2026 Massachusetts Institute of Technology
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Publish the rows of an image as spectra to an MQTT broker.

Run it with `pixi run -e mqtt-example mqtt-example`, or with `--help` for the
options. See README.md in this directory for how to point the waterfall at it.
"""

import argparse
import base64
import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path

import numpy as np
import paho.mqtt.client as mqtt
from paho.mqtt.packettypes import PacketTypes
from paho.mqtt.properties import Properties
from PIL import Image

HERE = Path(__file__).resolve().parent
DEFAULT_IMAGE = HERE.parent / "waterfall.jpg"
DEFAULT_PORT = 9001
DEFAULT_TOPIC = "maia/spectra"
DEFAULT_RATE_HZ = 10.0
DEFAULT_CENTER_FREQ_HZ = 915e6
DEFAULT_SAMPLE_RATE_HZ = 960e6


def parse_args(argv=None):
    parser = argparse.ArgumentParser(
        description=(
            "Publish the rows of an image as spectra to an MQTT broker, in the "
            "f32buffer or radiohound message format. If no broker is listening on "
            "the port, one is started in a Docker container and stopped on exit."
        ),
        epilog=(
            "Subchannels: each row of the image is split into --subchannels equal "
            "parts, and the image width must be divisible by that number. Each "
            "message carries the whole row, so a listener that is set to subchannel "
            "k shows part k of every row (parts wrap around, so k is taken modulo "
            "the number of subchannels). With the default of 1, the whole row is one "
            "spectrum."
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("--image", type=Path, default=DEFAULT_IMAGE, help="grayscale image; each row is one spectrum (default: %(default)s)")
    parser.add_argument("--rate", type=float, default=DEFAULT_RATE_HZ, help="spectra per second (default: %(default)s)")
    parser.add_argument("--port", type=int, default=DEFAULT_PORT, help="WebSocket port of the broker (default: %(default)s)")
    parser.add_argument("--topic", default=DEFAULT_TOPIC, help="topic to publish to (default: %(default)s)")
    parser.add_argument("--format", choices=["f32buffer", "radiohound"], default="f32buffer", help="message format (default: %(default)s)")
    parser.add_argument("--subchannels", type=int, default=1, help="split each row into this many subchannels (default: %(default)s)")
    parser.add_argument("--center-freq", type=float, default=DEFAULT_CENTER_FREQ_HZ, help="center frequency in Hz (default: %(default)s)")
    parser.add_argument("--sample-rate", type=float, default=DEFAULT_SAMPLE_RATE_HZ, help="sample rate in Hz (default: %(default)s)")
    args = parser.parse_args(argv)
    if args.rate <= 0:
        parser.error("--rate must be positive")
    if args.subchannels < 1:
        parser.error("--subchannels must be at least 1")
    if args.port < 1 or args.port > 65535:
        parser.error("--port must be between 1 and 65535")
    return args


def load_spectra(image_path, num_subchannels):
    """Rows of the image as linear power spectra, shaped (rows, subchannels, samples).

    The image is taken to be in dB, scaled from [0, 255] to [-80, -12.3] dB, which
    is how examples/example.ipynb reproduces it. The conversion is repeated here so
    that the example and the notebook produce the same spectra.
    """
    image = np.asarray(Image.open(image_path), dtype=np.float64)
    if image.ndim != 2:
        raise SystemExit(f"{image_path} must be a grayscale image, but it has shape {image.shape}")
    width = image.shape[1]
    if width % num_subchannels != 0:
        raise SystemExit(
            f"--subchannels {num_subchannels} does not divide the image width of {width} samples"
        )
    linear = (10 ** ((67.7 * (image / 255) - 80) / 10)).astype(np.float32)
    return linear.reshape(linear.shape[0], num_subchannels, width // num_subchannels)


def f32buffer_message(spectra, args):
    """Properties and payload of one f32buffer message: the whole row, little-endian f32."""
    properties = Properties(PacketTypes.PUBLISH)
    properties.ContentType = "<float32"
    properties.UserProperty = [
        ("shape", json.dumps(list(spectra.shape))),
        ("sample_rate_hz", json.dumps(args.sample_rate)),
        ("center_freq_hz", json.dumps(args.center_freq)),
        ("spectrum_rate_hz", json.dumps(args.rate)),
    ]
    payload = np.ascontiguousarray(spectra, dtype="<f4").tobytes()
    return payload, properties


def radiohound_message(spectra, args):
    """JSON message: `nfft` is the samples per subchannel and `data` holds all subchannels."""
    num_samples = spectra.shape[-1]
    body = {
        "type": "float32",
        "data": base64.b64encode(np.ascontiguousarray(spectra, dtype="<f4").tobytes()).decode(),
        "sample_rate": args.sample_rate,
        "center_frequency": args.center_freq,
        "metadata": {"nfft": num_samples, "scan_time": 1.0 / args.rate},
    }
    return json.dumps(body).encode(), None


def port_in_use(port):
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        return sock.connect_ex(("127.0.0.1", port)) == 0


def broker_ready(port):
    """Whether a WebSocket handshake for MQTT succeeds on the port.

    A TCP connection alone is not enough: the port can accept connections before
    the broker is ready to answer them.
    """
    key = base64.b64encode(os.urandom(16)).decode()
    request = (
        f"GET /mqtt HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n"
        f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
        "Sec-WebSocket-Protocol: mqtt\r\n\r\n"
    )
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=2) as sock:
            sock.sendall(request.encode())
            return sock.recv(64).startswith(b"HTTP/1.1 101")
    except OSError:
        return False


DOCKER_IMAGE = "eclipse-mosquitto:2"
DOCKER_SETUP = """\
The example uses a mosquitto broker in a Docker container, because the
mosquitto package from conda-forge is built without WebSocket support. To run it:

  1. Install Docker: https://docs.docker.com/get-started/get-docker/
     On Linux, Docker Engine works; on macOS and Windows, Docker Desktop or
     another Docker-compatible runtime works.
  2. Start the Docker daemon. On Linux, `sudo systemctl start docker` (and
     `sudo usermod -aG docker $USER`, then log in again, so that you do not need
     sudo). On macOS and Windows, open Docker Desktop and wait until it says it is
     running.
  3. Check that `docker info` works, then run this example again.

Alternatively, run any MQTT 5 broker that has a WebSocket listener, and start
this example with --port set to that listener's port. The broker must serve
MQTT at the path /mqtt. Then the example uses that broker and does not start one.
"""


def docker_available():
    """Whether the Docker command exists and the daemon answers."""
    if shutil.which("docker") is None:
        return False
    try:
        result = subprocess.run(
            ["docker", "info", "--format", "{{.ServerVersion}}"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=30,
        )
    except (OSError, subprocess.TimeoutExpired):
        return False
    return result.returncode == 0


class Broker:
    """A mosquitto broker in a Docker container that this script started.

    If something is already listening on the port, that is used instead and this
    object does nothing.
    """

    def __init__(self, port):
        self.port = port
        self.container = None
        self.config_dir = None

    def start(self):
        if port_in_use(self.port):
            print(f"A broker is already listening on port {self.port}; using it.", flush=True)
            return self
        if not docker_available():
            raise SystemExit(
                "No broker is listening on port "
                f"{self.port}, and the Docker daemon is not available.\n\n" + DOCKER_SETUP
            )
        self.config_dir = Path(tempfile.mkdtemp(prefix="mqtt-spectra-"))
        config = self.config_dir / "mosquitto.conf"
        config.write_text(
            "listener 9001\n"
            "protocol websockets\n"
            "allow_anonymous true\n"
            "persistence false\n"
            "log_type error\n"
            "log_type warning\n"
            "log_type notice\n"
        )
        self.container = f"mqtt-spectra-broker-{os.getpid()}"
        # Publish only on the loopback address, so the broker is not reachable from
        # other machines. The container listens on 9001 inside, and the host port
        # is the one the user asked for.
        run = subprocess.run(
            [
                "docker", "run", "--detach", "--rm",
                "--name", self.container,
                "--publish", f"127.0.0.1:{self.port}:9001",
                "--volume", f"{config}:/mosquitto/config/mosquitto.conf:ro",
                DOCKER_IMAGE,
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if run.returncode != 0:
            self.stop()
            raise SystemExit(f"could not start the mosquitto container:\n{run.stderr.strip()}")
        deadline = time.monotonic() + 30
        while not broker_ready(self.port):
            if time.monotonic() > deadline:
                logs = subprocess.run(["docker", "logs", self.container], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True).stdout
                self.stop()
                raise SystemExit(f"the broker did not start on port {self.port}:\n{logs}")
            time.sleep(0.2)
        print(f"Started a mosquitto broker in Docker on port {self.port}; it stops when this script exits.", flush=True)
        return self

    def stop(self):
        if self.container is not None:
            subprocess.run(["docker", "stop", "--time", "5", self.container], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if self.config_dir is not None:
            shutil.rmtree(self.config_dir, ignore_errors=True)
        self.container = None
        self.config_dir = None


def publish_forever(args, spectra):
    client = mqtt.Client(
        mqtt.CallbackAPIVersion.VERSION2,
        transport="websockets",
        protocol=mqtt.MQTTv5,
        client_id=f"mqtt-spectra-example-{os.getpid()}",
    )
    client.ws_set_options(path="/mqtt")
    connected = []
    client.on_connect = lambda c, u, f, rc, p: connected.append(rc)
    # Retry for a few seconds in case the broker is still starting up
    deadline = time.monotonic() + 10
    while True:
        try:
            client.connect("127.0.0.1", args.port, keepalive=60)
            break
        except OSError as error:
            if time.monotonic() > deadline:
                raise SystemExit(
                    f"could not connect to the broker at ws://127.0.0.1:{args.port}/mqtt: {error}"
                ) from error
            time.sleep(0.5)
    client.loop_start()
    deadline = time.monotonic() + 10
    while not connected:
        if time.monotonic() > deadline:
            raise SystemExit(f"the broker did not answer the MQTT connection on port {args.port}")
        time.sleep(0.05)
    if connected[0].is_failure:
        raise SystemExit(f"the broker refused the connection: {connected[0]}")

    build = f32buffer_message if args.format == "f32buffer" else radiohound_message
    period = 1.0 / args.rate
    print(f"Publishing {spectra.shape[0]} rows, {args.subchannels} subchannel(s) of {spectra.shape[-1]} samples, "
          f"to {args.topic!r} at {args.rate:g} Hz, looping. Press Ctrl-C to stop.", flush=True)
    deadline = time.monotonic()
    count = 0
    try:
        while True:
            for row in spectra:
                payload, properties = build(row, args)
                info = client.publish(args.topic, payload, qos=0, properties=properties)
                info.wait_for_publish(timeout=5)
                count += 1
                # Absolute deadlines, so that time spent publishing does not slow the rate
                deadline += period
                delay = deadline - time.monotonic()
                if delay < -period:
                    deadline = time.monotonic()
                elif delay > 0:
                    time.sleep(delay)
    except KeyboardInterrupt:
        print(f"\nPublished {count} spectra.", flush=True)
    finally:
        client.disconnect()
        client.loop_stop()


def main(argv=None):
    args = parse_args(argv)
    spectra = load_spectra(args.image, args.subchannels)
    address = f"mqtt://127.0.0.1:{args.port}/{args.topic}"
    print(f"Loaded {spectra.shape[0]} rows from {args.image}.", flush=True)
    print(f"Address for the waterfall's spectrum_url: {address}", flush=True)
    broker = Broker(args.port).start()
    try:
        publish_forever(args, spectra)
    finally:
        broker.stop()


if __name__ == "__main__":
    main()
