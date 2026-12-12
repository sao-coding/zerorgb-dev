"""Push coordinator: REST for the first state and a slow fallback poll, WebSocket for everything else."""

from __future__ import annotations

import asyncio
from dataclasses import dataclass, field
import json
import logging
import random
from typing import Any

import aiohttp

from homeassistant.config_entries import ConfigEntry
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import ConfigEntryAuthFailed, HomeAssistantError
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers.update_coordinator import DataUpdateCoordinator, UpdateFailed
from homeassistant.helpers.device_registry import DeviceInfo
from datetime import timedelta

from .api import (
    ZeroRgbApiError,
    ZeroRgbAuthError,
    ZeroRgbClient,
    ZeroRgbConnectionError,
    ZeroRgbError,
)
from .const import (
    CONF_TELEMETRY,
    DEFAULT_TELEMETRY,
    DOMAIN,
    POLL_INTERVAL_SECONDS,
    WS_BACKOFF_MAX,
    WS_BACKOFF_MIN,
    WS_FIRST_FRAME_TIMEOUT,
)

_LOGGER = logging.getLogger(__name__)


def device_identifier(node_id: str, device_id: str) -> tuple[str, str]:
    return (DOMAIN, f"{node_id}:{device_id}")


@dataclass
class ZeroRgbData:
    """Everything the entities read."""

    devices: dict[str, dict[str, Any]] = field(default_factory=dict)
    effects: list[dict[str, Any]] = field(default_factory=list)
    sensors: dict[str, dict[str, Any]] = field(default_factory=dict)
    #: None when the host has no profile support.
    profiles: list[dict[str, Any]] | None = None
    active_profile: str | None = None


class ZeroRgbCoordinator(DataUpdateCoordinator[ZeroRgbData]):
    """Owns the client, the cached state and the event socket."""

    config_entry: ConfigEntry

    def __init__(self, hass: HomeAssistant, entry: ConfigEntry, client: ZeroRgbClient) -> None:
        super().__init__(
            hass,
            _LOGGER,
            config_entry=entry,
            name=DOMAIN,
            update_interval=timedelta(seconds=POLL_INTERVAL_SECONDS),
        )
        self.client = client
        self.node_id: str = entry.unique_id or f"{client.host}:{client.port}"
        self.hostname: str = client.host
        self.app_version: str | None = None
        self.telemetry: bool = entry.options.get(CONF_TELEMETRY, DEFAULT_TELEMETRY)
        self.connected = False
        self.data = ZeroRgbData()
        #: Last known color / media path per (device, display); used to switch modes back.
        self.display_memory: dict[tuple[str, str], dict[str, Any]] = {}
        #: Device registry id of the node device (parent of the per-device entries).
        self.node_device_id: str | None = None
        self._ws_task: asyncio.Task | None = None
        self._first_frame = asyncio.Event()
        self._reauth_started = False

    # --- identity ----------------------------------------------------------------------

    @property
    def node_device_info(self) -> DeviceInfo:
        return DeviceInfo(
            identifiers={(DOMAIN, self.node_id)},
            name=f"zerorgb ({self.hostname})",
            manufacturer="zerorgb",
            model="Control node",
            sw_version=self.app_version,
        )

    # --- REST --------------------------------------------------------------------------

    async def _async_update_data(self) -> ZeroRgbData:
        client = self.client
        data = self.data
        try:
            info = await client.get_info()
            self.hostname = info.get("hostname") or self.hostname
            self.app_version = info.get("app_version")
            devices = await client.get_devices()
            effects = await client.get_effects()
            sensors = await client.get_sensors()
            try:
                profiles = await client.get_profiles()
            except ZeroRgbApiError as err:
                if err.code != "not_implemented":
                    raise
                profiles = None
        except ZeroRgbAuthError as err:
            raise ConfigEntryAuthFailed(str(err)) from err
        except ZeroRgbError as err:
            raise UpdateFailed(f"zerorgb unreachable: {err}") from err

        new = ZeroRgbData(
            devices={d["info"]["id"]: d for d in devices},
            effects=effects,
            sensors={s["key"]: s for s in sensors},
            profiles=profiles.get("profiles", []) if profiles else None,
            active_profile=profiles.get("active") if profiles else None,
        )
        self._remember(new)
        # The poll must not rewind fresher pushed state, but a full list is authoritative.
        removed = set(data.devices) - set(new.devices)
        for dev_id in removed:
            self._remove_device(dev_id)
        return new

    # --- event socket ------------------------------------------------------------------

    def start_events(self) -> None:
        """Start the reconnecting socket task (tied to the config entry)."""
        if self._ws_task is None or self._ws_task.done():
            self._ws_task = self.config_entry.async_create_background_task(
                self.hass, self._ws_loop(), f"zerorgb events {self.node_id}"
            )

    async def async_wait_first_frame(self) -> None:
        try:
            await asyncio.wait_for(self._first_frame.wait(), WS_FIRST_FRAME_TIMEOUT)
        except TimeoutError:
            _LOGGER.debug("no first event frame within %ss", WS_FIRST_FRAME_TIMEOUT)

    async def async_shutdown(self) -> None:
        if self._ws_task is not None:
            self._ws_task.cancel()
            self._ws_task = None
        await super().async_shutdown()

    def _set_connected(self, value: bool) -> None:
        if self.connected != value:
            self.connected = value
            self.async_update_listeners()

    async def _ws_loop(self) -> None:
        backoff = WS_BACKOFF_MIN
        while True:
            try:
                ws = await self.client.ws_connect(self.telemetry)
                try:
                    backoff = WS_BACKOFF_MIN
                    async for msg in ws:
                        if msg.type == aiohttp.WSMsgType.TEXT:
                            self._handle_text(msg.data)
                        elif msg.type in (
                            aiohttp.WSMsgType.CLOSE,
                            aiohttp.WSMsgType.CLOSING,
                            aiohttp.WSMsgType.CLOSED,
                            aiohttp.WSMsgType.ERROR,
                        ):
                            break
                finally:
                    await ws.close()
            except ZeroRgbAuthError:
                self._set_connected(False)
                if not self._reauth_started:
                    self._reauth_started = True
                    self.config_entry.async_start_reauth(self.hass)
                return
            except (ZeroRgbConnectionError, aiohttp.ClientError, TimeoutError, OSError) as err:
                _LOGGER.debug("event socket error: %s", err)
            self._set_connected(False)
            await asyncio.sleep(backoff * (0.8 + 0.4 * random.random()))
            backoff = min(backoff * 2, WS_BACKOFF_MAX)

    def _handle_text(self, text: str) -> None:
        try:
            frame = json.loads(text)
            event = frame["event"]
            payload = frame.get("data")
        except (ValueError, KeyError, TypeError):
            _LOGGER.debug("ignoring malformed frame")
            return
        if self.handle_event(event, payload):
            self._first_frame.set()
            self._set_connected(True)
            self.async_update_listeners()

    def handle_event(self, event: str, payload: Any) -> bool:
        """Apply one frame to the cached state. True when something may have changed."""
        data = self.data
        if event == "devices":
            new = {d["info"]["id"]: d for d in payload}
            for dev_id in set(data.devices) - set(new):
                self._remove_device(dev_id)
            data.devices = new
        elif event in ("state_changed", "device_added"):
            data.devices[payload["info"]["id"]] = payload
        elif event == "device_removed":
            if data.devices.pop(payload["id"], None) is not None:
                self._remove_device(payload["id"])
        elif event == "fan_telemetry":
            dev = data.devices.get(payload.get("device"))
            if dev is None:
                return False
            dev.setdefault("fans", {}).update(payload.get("channels", {}))
        else:
            return False  # alert, resync, command_result, unknown: nothing to cache
        self._remember(data)
        return True

    # --- helpers -----------------------------------------------------------------------

    def _remember(self, data: ZeroRgbData) -> None:
        for dev_id, dev in data.devices.items():
            for disp_id, disp in (dev.get("displays") or {}).items():
                mode = disp.get("state", {}).get("mode", {})
                mem = self.display_memory.setdefault((dev_id, disp_id), {})
                if mode.get("mode") == "color":
                    mem["color"] = mode.get("color")
                elif mode.get("mode") == "media":
                    mem["path"] = mode.get("path")
                    mem["fit"] = mode.get("fit", "cover")

    def _remove_device(self, dev_id: str) -> None:
        registry = dr.async_get(self.hass)
        device = registry.async_get_device(identifiers={device_identifier(self.node_id, dev_id)})
        if device is not None:
            registry.async_update_device(device.id, remove_config_entry_id=self.config_entry.entry_id)

    async def async_call(self, coro) -> None:
        """Run a write call, turning client errors into HA errors."""
        try:
            await coro
        except ZeroRgbAuthError as err:
            raise HomeAssistantError("zerorgb rejected the token") from err
        except ZeroRgbError as err:
            raise HomeAssistantError(f"zerorgb: {err}") from err
