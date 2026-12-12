"""Lights: one per lighting device, one per zone when a device has several, and "All lights"."""

from __future__ import annotations

import copy
from typing import Any

from homeassistant.components.light import (
    ATTR_BRIGHTNESS,
    ATTR_EFFECT,
    ATTR_RGB_COLOR,
    ColorMode,
    LightEntity,
    LightEntityFeature,
)
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import ServiceValidationError
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from . import ZeroRgbConfigEntry
from .const import DOMAIN
from .coordinator import ZeroRgbCoordinator
from .entity import ZeroRgbEntity, setup_dynamic

DEFAULT_PARAMS = {"speed": 50, "brightness": 100, "colors": []}


def hex_to_rgb(value: str) -> tuple[int, int, int]:
    value = value.lstrip("#")
    return int(value[0:2], 16), int(value[2:4], 16), int(value[4:6], 16)


def rgb_to_hex(rgb: tuple[int, int, int]) -> str:
    return "#{:02x}{:02x}{:02x}".format(*(max(0, min(255, int(c))) for c in rgb))


def _discover(coordinator: ZeroRgbCoordinator):
    node = coordinator.node_id
    yield f"{node}_all_lights", lambda: ZeroRgbAllLights(coordinator)
    for dev_id, dev in coordinator.data.devices.items():
        zones = dev.get("info", {}).get("zones", [])
        if not zones:
            continue
        yield f"{node}_{dev_id}_light", lambda d=dev_id: ZeroRgbDeviceLight(coordinator, d, None)
        if len(zones) > 1:
            for zone in zones:
                yield (
                    f"{node}_{dev_id}_light_{zone['id']}",
                    lambda d=dev_id, z=zone: ZeroRgbDeviceLight(coordinator, d, z),
                )


async def async_setup_entry(
    hass: HomeAssistant, entry: ZeroRgbConfigEntry, async_add_entities: AddEntitiesCallback
) -> None:
    setup_dynamic(entry, async_add_entities, _discover)


class _BaseLight(ZeroRgbEntity, LightEntity):
    _attr_color_mode = ColorMode.RGB
    _attr_supported_color_modes = {ColorMode.RGB}
    _attr_supported_features = LightEntityFeature.EFFECT

    _zone: dict[str, Any] | None = None

    def __init__(self, coordinator, device_id, key) -> None:
        super().__init__(coordinator, device_id, key)
        self._last_on_mode: dict[str, Any] | None = None
        self._last_rgb: tuple[int, int, int] | None = None
        self._last_brightness: int | None = None

    # --- to be provided -----------------------------------------------------------------

    def _modes(self) -> list[dict[str, Any]]:
        raise NotImplementedError

    async def _send(self, mode: dict[str, Any]) -> None:
        raise NotImplementedError

    # --- state --------------------------------------------------------------------------

    @property
    def _mode(self) -> dict[str, Any] | None:
        """The mode to report: the first zone that is on, else the first zone."""
        modes = self._modes()
        for mode in modes:
            if not _is_off(mode):
                return mode
        return modes[0] if modes else None

    @property
    def is_on(self) -> bool | None:
        mode = self._mode
        return None if mode is None else not _is_off(mode)

    @property
    def brightness(self) -> int | None:
        mode = self._mode
        if mode is None:
            return None
        if mode["mode"] == "static":
            return max(hex_to_rgb(mode["color"]))
        if mode["mode"] == "effect":
            return round(mode.get("params", {}).get("brightness", 100) * 255 / 100)
        return None

    @property
    def rgb_color(self) -> tuple[int, int, int] | None:
        mode = self._mode
        if mode is None:
            return None
        if mode["mode"] == "static":
            return _normalize(hex_to_rgb(mode["color"]))
        if mode["mode"] == "effect":
            colors = mode.get("params", {}).get("colors") or []
            return _normalize(hex_to_rgb(colors[0])) if colors else None
        return None

    @property
    def effect(self) -> str | None:
        mode = self._mode
        if mode is None or mode["mode"] != "effect":
            return None
        by_id = {v: k for k, v in self._effect_map().items()}
        return by_id.get(mode["effect"], mode["effect"])

    @property
    def effect_list(self) -> list[str]:
        return list(self._effect_map())

    def _effect_map(self) -> dict[str, str]:
        """display name -> effect id (software effects plus this zone's hardware effects)."""
        effects = list(self.coordinator.data.effects)
        if self._zone is not None:
            effects += self._zone.get("hardware_effects", [])
        return {e.get("name") or e["id"]: e["id"] for e in effects}

    def _handle_coordinator_update(self) -> None:
        mode = self._mode
        if mode is not None and not _is_off(mode):
            self._last_on_mode = copy.deepcopy(mode)
            if mode["mode"] == "static":
                rgb = hex_to_rgb(mode["color"])
                self._last_rgb = _normalize(rgb)
                self._last_brightness = max(rgb)
        super()._handle_coordinator_update()

    # --- commands -----------------------------------------------------------------------

    async def async_turn_on(self, **kwargs: Any) -> None:
        await self._send(self._build_mode(kwargs))

    async def async_turn_off(self, **kwargs: Any) -> None:
        await self._send({"mode": "off"})

    def _build_mode(self, kwargs: dict[str, Any]) -> dict[str, Any]:
        rgb = kwargs.get(ATTR_RGB_COLOR)
        bri = kwargs.get(ATTR_BRIGHTNESS)
        effect_name = kwargs.get(ATTR_EFFECT)
        current = self._mode if self.is_on else None
        base = current or self._last_on_mode

        if effect_name is not None:
            effects = self._effect_map()
            if effect_name not in effects:
                raise ServiceValidationError(
                    translation_domain=DOMAIN,
                    translation_key="unknown_effect",
                    translation_placeholders={"effect": effect_name},
                )
            params = (
                copy.deepcopy(base.get("params", {}))
                if base and base["mode"] == "effect"
                else copy.deepcopy(DEFAULT_PARAMS)
            )
            return _effect(effects[effect_name], params, bri, rgb)

        if base and base["mode"] == "effect" and rgb is None:
            # Brightness change (or plain turn on / restore) keeps the running effect.
            return _effect(base["effect"], copy.deepcopy(base.get("params", {})), bri, None)

        if rgb is None and base and base["mode"] == "direct":
            return copy.deepcopy(base)

        color = rgb or self._last_rgb or (255, 255, 255)
        level = bri if bri is not None else (self._last_brightness or 255)
        scale = max(1, min(255, level)) / 255
        return {"mode": "static", "color": rgb_to_hex(tuple(c * scale for c in _normalize(color)))}


def _is_off(mode: dict[str, Any]) -> bool:
    if mode["mode"] == "off":
        return True
    return mode["mode"] == "static" and max(hex_to_rgb(mode["color"])) == 0


def _normalize(rgb: tuple[int, int, int]) -> tuple[int, int, int]:
    """Scale a color so its brightest channel is 255 (HA keeps brightness separately)."""
    peak = max(rgb)
    if peak == 0:
        return (255, 255, 255)
    return tuple(round(c * 255 / peak) for c in rgb)  # type: ignore[return-value]


def _effect(effect_id: str, params: dict[str, Any], bri: int | None, rgb) -> dict[str, Any]:
    params = {**DEFAULT_PARAMS, **params}
    if bri is not None:
        params["brightness"] = max(1, round(bri * 100 / 255))
    if rgb is not None:
        params["colors"] = [rgb_to_hex(rgb)]
    return {"mode": "effect", "effect": effect_id, "params": params}


class ZeroRgbDeviceLight(_BaseLight):
    """A whole lighting device (`zone` None) or one of its zones."""

    def __init__(self, coordinator, device_id: str, zone: dict[str, Any] | None) -> None:
        super().__init__(coordinator, device_id, "light" if zone is None else f"light_{zone['id']}")
        self._zone = zone
        self._zone_id = None if zone is None else zone["id"]
        if zone is not None:
            self._attr_name = zone.get("name") or zone["id"]
            self._object_id = zone["id"]
        else:
            self._attr_name = None  # the device's main entity

    def _modes(self) -> list[dict[str, Any]]:
        lighting = (self.device_data or {}).get("lighting", {})
        if self._zone_id is not None:
            zone = lighting.get(self._zone_id)
            return [zone["mode"]] if zone else []
        return [z["mode"] for z in lighting.values()]

    async def _send(self, mode: dict[str, Any]) -> None:
        await self.coordinator.async_call(
            self.coordinator.client.set_lighting(self._device_id, mode, self._zone_id)
        )


class ZeroRgbAllLights(_BaseLight):
    """Every lighting device at once (node device)."""

    _attr_translation_key = "all_lights"

    def __init__(self, coordinator) -> None:
        super().__init__(coordinator, None, "all_lights")

    def _modes(self) -> list[dict[str, Any]]:
        return [
            z["mode"]
            for dev in self.coordinator.data.devices.values()
            for z in dev.get("lighting", {}).values()
        ]

    async def _send(self, mode: dict[str, Any]) -> None:
        await self.coordinator.async_call(self.coordinator.client.set_lighting_all(mode))
