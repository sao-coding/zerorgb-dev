"""Fan channels: fixed percentage, `curve` or `hardware` preset."""

from __future__ import annotations

import copy
from typing import Any

from homeassistant.components.fan import FanEntity, FanEntityFeature
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from . import ZeroRgbConfigEntry
from .const import DEFAULT_CURVE_POINTS, DEFAULT_CURVE_SENSOR, PRESET_CURVE, PRESET_HARDWARE
from .coordinator import ZeroRgbCoordinator
from .entity import ZeroRgbEntity, setup_dynamic


def _discover(coordinator: ZeroRgbCoordinator):
    for dev_id, dev in coordinator.data.devices.items():
        for ch in dev.get("info", {}).get("fans", []):
            ch_id = ch["id"]
            yield (
                f"{coordinator.node_id}_{dev_id}_fan_{ch_id}",
                lambda d=dev_id, c=ch: ZeroRgbFan(coordinator, d, c),
            )


async def async_setup_entry(
    hass: HomeAssistant, entry: ZeroRgbConfigEntry, async_add_entities: AddEntitiesCallback
) -> None:
    setup_dynamic(entry, async_add_entities, _discover)


class ZeroRgbFan(ZeroRgbEntity, FanEntity):
    _attr_speed_count = 100
    _attr_preset_modes = [PRESET_CURVE, PRESET_HARDWARE]

    def __init__(self, coordinator: ZeroRgbCoordinator, device_id: str, channel: dict[str, Any]) -> None:
        super().__init__(coordinator, device_id, f"fan_{channel['id']}")
        self._channel = channel["id"]
        self._attr_name = channel.get("name") or channel["id"]
        self._object_id = channel["id"]
        features = FanEntityFeature.SET_SPEED | FanEntityFeature.PRESET_MODE | FanEntityFeature.TURN_ON
        if not channel.get("is_pump"):
            features |= FanEntityFeature.TURN_OFF  # never offer "off" for a pump
        self._attr_supported_features = features
        self._last_curve: dict[str, Any] | None = None

    @property
    def _state(self) -> dict[str, Any] | None:
        dev = self.device_data
        return (dev or {}).get("fans", {}).get(self._channel)

    @property
    def _policy(self) -> dict[str, Any]:
        return (self._state or {}).get("policy") or {}

    @property
    def percentage(self) -> int | None:
        state = self._state or {}
        percent = state.get("percent")
        if percent is None and self._policy.get("mode") == "fixed":
            percent = self._policy.get("percent")
        return percent

    @property
    def is_on(self) -> bool | None:
        percent = self.percentage
        return None if percent is None else percent > 0

    @property
    def preset_mode(self) -> str | None:
        mode = self._policy.get("mode")
        return mode if mode in self._attr_preset_modes else None

    def _handle_coordinator_update(self) -> None:
        if self._policy.get("mode") == "curve":
            self._last_curve = copy.deepcopy(self._policy)
        super()._handle_coordinator_update()

    async def _set_policy(self, policy: dict[str, Any]) -> None:
        await self.coordinator.async_call(
            self.coordinator.client.set_fan_policy(self._device_id, self._channel, policy)
        )

    async def async_set_percentage(self, percentage: int) -> None:
        await self._set_policy({"mode": "fixed", "percent": max(0, min(100, int(percentage)))})

    async def async_set_preset_mode(self, preset_mode: str) -> None:
        if preset_mode == PRESET_HARDWARE:
            await self._set_policy({"mode": "hardware"})
        else:
            await self._set_policy(
                self._last_curve
                or {"mode": "curve", "sensor": DEFAULT_CURVE_SENSOR, "points": copy.deepcopy(DEFAULT_CURVE_POINTS)}
            )

    async def async_turn_on(
        self, percentage: int | None = None, preset_mode: str | None = None, **kwargs: Any
    ) -> None:
        if preset_mode is not None:
            await self.async_set_preset_mode(preset_mode)
        elif percentage is not None:
            await self.async_set_percentage(percentage)
        else:
            await self.async_set_percentage(self.percentage or 50)

    async def async_turn_off(self, **kwargs: Any) -> None:
        await self.async_set_percentage(0)
