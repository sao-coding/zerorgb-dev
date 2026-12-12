"""Fixtures: a fake zerorgb client with a scripted event socket."""

from __future__ import annotations

import asyncio
import copy
import json
from collections.abc import Generator
from typing import Any
from unittest.mock import patch

import aiohttp
import pytest
from pytest_homeassistant_custom_component.common import MockConfigEntry

from custom_components.zerorgb.api import ZeroRgbAuthError, ZeroRgbConnectionError
from custom_components.zerorgb.const import CONF_TOKEN, DOMAIN

HOST = "192.168.2.10"
NODE_ID = "my-pc"
TOKEN = "good-token"

INFO = {
    "api_version": "1",
    "app_version": "0.1.0",
    "node_id": NODE_ID,
    "hostname": "My-PC",
    "capabilities": ["devices"],
}

EFFECTS = [
    {"id": "rainbow_wave", "name": "Rainbow wave", "color_count": 0, "uses_speed": True},
    {"id": "breathing", "name": "Breathing", "color_count": 1, "uses_speed": True},
]


def make_device(dev_id: str = "lian_li_tl/0123", zones: int = 2) -> dict[str, Any]:
    return {
        "info": {
            "id": dev_id,
            "name": "TL Fan Hub",
            "vendor": "Lian Li",
            "plugin_id": "lian_li_tl",
            "zones": [
                {"id": f"fan{i}", "name": f"Fan {i}", "led_count": 26, "hardware_effects": []}
                for i in range(1, zones + 1)
            ],
            "fans": [
                {"id": "fan1", "name": "Fan 1", "has_rpm": True, "is_pump": False},
                {"id": "pump", "name": "Pump", "has_rpm": False, "is_pump": True},
            ],
            "sensors": [],
            "displays": [
                {"id": "lcd", "name": "LCD", "width": 400, "height": 400, "has_brightness": True}
            ],
            "settings": [],
        },
        "status": {"state": "online"},
        "lighting": {
            f"fan{i}": {"mode": {"mode": "static", "color": "#ff8000"}, "overridden": False}
            for i in range(1, zones + 1)
        },
        "fans": {
            "fan1": {"policy": {"mode": "fixed", "percent": 40}, "overridden": False, "percent": 40, "rpm": 1200},
            "pump": {"policy": {"mode": "hardware"}, "overridden": False, "percent": 60, "rpm": None},
        },
        "displays": {
            "lcd": {"state": {"mode": {"mode": "off"}, "brightness": 80, "rotation": 0}, "overridden": False}
        },
        "settings": {},
        "color_correction": {},
    }


class FakeWs:
    """Async-iterable socket fed from a queue; `None` ends the stream."""

    def __init__(self, first: list[dict[str, Any]]) -> None:
        self.queue: asyncio.Queue[Any] = asyncio.Queue()
        self.queue.put_nowait(json.dumps({"event": "devices", "data": first}))
        self.closed = False

    def push(self, event: str, data: Any) -> None:
        self.queue.put_nowait(json.dumps({"event": event, "data": data}))

    def disconnect(self) -> None:
        self.queue.put_nowait(None)

    def __aiter__(self):
        return self

    async def __anext__(self):
        item = await self.queue.get()
        if item is None:
            raise StopAsyncIteration
        return aiohttp.WSMessage(aiohttp.WSMsgType.TEXT, item, None)

    async def close(self) -> None:
        self.closed = True


class FakeClient:
    """Stands in for ZeroRgbClient; records writes."""

    instances: list["FakeClient"] = []
    devices: list[dict[str, Any]] = []
    sensors: list[dict[str, Any]] = []
    profiles: dict[str, Any] | None = None
    token_ok = True
    reachable = True

    def __init__(self, session, host, port, token) -> None:
        self.host, self.port, self.token = host, port, token
        self.calls: list[tuple[str, tuple]] = []
        self.ws: FakeWs | None = None
        self.ws_connects = 0
        FakeClient.instances.append(self)

    def _check(self, auth: bool = True) -> None:
        if not FakeClient.reachable:
            raise ZeroRgbConnectionError("down")
        if auth and (not FakeClient.token_ok or self.token != TOKEN):
            raise ZeroRgbAuthError("token rejected")

    async def get_info(self):
        self._check(False)
        return dict(INFO)

    async def get_devices(self):
        self._check()
        return copy.deepcopy(FakeClient.devices)

    async def get_effects(self):
        self._check()
        return copy.deepcopy(EFFECTS)

    async def get_sensors(self):
        self._check()
        return copy.deepcopy(FakeClient.sensors)

    async def get_profiles(self):
        self._check()
        if FakeClient.profiles is None:
            from custom_components.zerorgb.api import ZeroRgbApiError

            raise ZeroRgbApiError(501, "not_implemented", "no profiles")
        return copy.deepcopy(FakeClient.profiles)

    async def ws_connect(self, telemetry=True):
        self._check()
        self.ws_connects += 1
        self.ws = FakeWs(copy.deepcopy(FakeClient.devices))
        return self.ws

    def _rec(self, name: str, *args) -> None:
        self.calls.append((name, args))

    async def apply_profile(self, pid):
        self._rec("apply_profile", pid)

    async def rescan(self):
        self._rec("rescan")

    async def set_lighting_all(self, mode):
        self._rec("set_lighting_all", mode)

    async def set_lighting(self, device_id, mode, zone=None):
        self._rec("set_lighting", device_id, mode, zone)

    async def set_fan_policy(self, device_id, channel, policy):
        self._rec("set_fan_policy", device_id, channel, policy)

    async def set_display(self, device_id, display, state):
        self._rec("set_display", device_id, display, state)


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations):
    return


@pytest.fixture
def fake_api() -> Generator[type[FakeClient]]:
    FakeClient.instances = []
    FakeClient.devices = [make_device()]
    FakeClient.sensors = [
        {"key": "system:cpu.temp", "label": "CPU temperature", "source": "system", "unit": "celsius", "value": 51.0},
        {"key": "system:cpu.load", "label": "CPU load", "source": "system", "unit": "percent", "value": 10.0},
    ]
    FakeClient.profiles = {"active": "p1", "profiles": [{"id": "p1", "name": "Night", "updated_at": 1}, {"id": "p2", "name": "Gaming", "updated_at": 2}]}
    FakeClient.token_ok = True
    FakeClient.reachable = True
    with patch("custom_components.zerorgb.ZeroRgbClient", FakeClient), patch(
        "custom_components.zerorgb.config_flow.ZeroRgbClient", FakeClient
    ):
        yield FakeClient


@pytest.fixture
def entry() -> MockConfigEntry:
    return MockConfigEntry(
        domain=DOMAIN,
        unique_id=NODE_ID,
        title="My-PC",
        data={"host": HOST, "port": 6743, CONF_TOKEN: TOKEN},
    )
