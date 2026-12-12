"""Constants for the zerorgb integration."""

from __future__ import annotations

DOMAIN = "zerorgb"

CONF_TOKEN = "token"
CONF_TELEMETRY = "telemetry"

DEFAULT_PORT = 6743
DEFAULT_TELEMETRY = True

# The wire API major version this integration speaks (`GET /v1/info` -> `api_version`).
API_VERSION = "1"

# REST fallback poll (sensors, profiles, effects, full device list). Device state is pushed.
POLL_INTERVAL_SECONDS = 30

WS_BACKOFF_MIN = 1.0
WS_BACKOFF_MAX = 60.0
WS_FIRST_FRAME_TIMEOUT = 5.0

# Fan presets besides a fixed percentage.
PRESET_CURVE = "curve"
PRESET_HARDWARE = "hardware"

# Used when switching a fan to `curve` and no curve is known yet.
DEFAULT_CURVE_SENSOR = "system:cpu.temp"
DEFAULT_CURVE_POINTS = [
    {"temp_c": 30, "percent": 30},
    {"temp_c": 50, "percent": 45},
    {"temp_c": 70, "percent": 70},
    {"temp_c": 85, "percent": 100},
]

DISPLAY_MODES = ["off", "color", "media"]
DISPLAY_ROTATIONS = ["0", "90", "180", "270"]
