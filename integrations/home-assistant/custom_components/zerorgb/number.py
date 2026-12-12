"""Display brightness."""

from __future__ import annotations

from homeassistant.components.number import NumberEntity, NumberMode
from homeassistant.const import PERCENTAGE
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from . import ZeroRgbConfigEntry
from .display import ZeroRgbDisplayEntity, discover_displays
from .entity import setup_dynamic


def _discover(coordinator):
    yield from discover_displays(coordinator, "brightness", ZeroRgbDisplayBrightness, needs_brightness=True)


async def async_setup_entry(
    hass: HomeAssistant, entry: ZeroRgbConfigEntry, async_add_entities: AddEntitiesCallback
) -> None:
    setup_dynamic(entry, async_add_entities, _discover)


class ZeroRgbDisplayBrightness(ZeroRgbDisplayEntity, NumberEntity):
    _attr_translation_key = "display_brightness"
    _attr_native_min_value = 0
    _attr_native_max_value = 100
    _attr_native_step = 1
    _attr_native_unit_of_measurement = PERCENTAGE
    _attr_mode = NumberMode.SLIDER

    def __init__(self, coordinator, device_id, display) -> None:
        super().__init__(coordinator, device_id, display, "brightness")

    @property
    def native_value(self) -> float | None:
        value = self.state_dict.get("brightness")
        return None if value is None else float(value)

    async def async_set_native_value(self, value: float) -> None:
        await self.async_write_state(brightness=int(round(value)))
