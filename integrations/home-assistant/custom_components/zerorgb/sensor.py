"""Fan RPM per channel and system temperature sensors."""

from __future__ import annotations

from typing import Any

from homeassistant.components.sensor import SensorDeviceClass, SensorEntity, SensorStateClass
from homeassistant.const import UnitOfTemperature
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from . import ZeroRgbConfigEntry
from .coordinator import ZeroRgbCoordinator
from .entity import ZeroRgbEntity, setup_dynamic

RPM_UNIT = "RPM"


def _discover(coordinator: ZeroRgbCoordinator):
    node = coordinator.node_id
    for dev_id, dev in coordinator.data.devices.items():
        for ch in dev.get("info", {}).get("fans", []):
            if ch.get("has_rpm"):
                yield (
                    f"{node}_{dev_id}_fan_{ch['id']}_rpm",
                    lambda d=dev_id, c=ch: ZeroRgbFanRpm(coordinator, d, c),
                )
    for key, sensor in coordinator.data.sensors.items():
        if sensor.get("unit") == "celsius":
            yield f"{node}_sensor_{key}", lambda s=sensor: ZeroRgbTemperature(coordinator, s)


async def async_setup_entry(
    hass: HomeAssistant, entry: ZeroRgbConfigEntry, async_add_entities: AddEntitiesCallback
) -> None:
    setup_dynamic(entry, async_add_entities, _discover)


class ZeroRgbFanRpm(ZeroRgbEntity, SensorEntity):
    _attr_translation_key = "fan_rpm"
    _attr_native_unit_of_measurement = RPM_UNIT
    _attr_state_class = SensorStateClass.MEASUREMENT
    _attr_suggested_display_precision = 0

    def __init__(self, coordinator: ZeroRgbCoordinator, device_id: str, channel: dict[str, Any]) -> None:
        super().__init__(coordinator, device_id, f"fan_{channel['id']}_rpm")
        self._channel = channel["id"]
        self._attr_translation_placeholders = {"fan": channel.get("name") or channel["id"]}
        self._object_id = f"{channel['id']}_speed"

    @property
    def native_value(self) -> int | None:
        fans = (self.device_data or {}).get("fans", {})
        return (fans.get(self._channel) or {}).get("rpm")


class ZeroRgbTemperature(ZeroRgbEntity, SensorEntity):
    _attr_device_class = SensorDeviceClass.TEMPERATURE
    _attr_native_unit_of_measurement = UnitOfTemperature.CELSIUS
    _attr_state_class = SensorStateClass.MEASUREMENT
    _attr_suggested_display_precision = 1

    def __init__(self, coordinator: ZeroRgbCoordinator, sensor: dict[str, Any]) -> None:
        super().__init__(coordinator, None, f"sensor_{sensor['key']}")
        self._key = sensor["key"]
        self._attr_name = sensor.get("label") or sensor["key"]
        self._object_id = sensor["key"]
        # HWiNFO exposes hundreds of readings; keep those opt-in.
        self._attr_entity_registry_enabled_default = sensor.get("source") != "hwinfo"

    @property
    def available(self) -> bool:
        return super().available and self._key in self.coordinator.data.sensors

    @property
    def native_value(self) -> float | None:
        sensor = self.coordinator.data.sensors.get(self._key)
        return None if sensor is None else sensor.get("value")
