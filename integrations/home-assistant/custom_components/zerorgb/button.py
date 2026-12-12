"""Node buttons."""

from __future__ import annotations

from homeassistant.components.button import ButtonEntity
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from . import ZeroRgbConfigEntry
from .entity import ZeroRgbEntity


async def async_setup_entry(
    hass: HomeAssistant, entry: ZeroRgbConfigEntry, async_add_entities: AddEntitiesCallback
) -> None:
    async_add_entities([ZeroRgbRescanButton(entry.runtime_data)])


class ZeroRgbRescanButton(ZeroRgbEntity, ButtonEntity):
    _attr_translation_key = "rescan"

    def __init__(self, coordinator) -> None:
        super().__init__(coordinator, None, "rescan")

    async def async_press(self) -> None:
        await self.coordinator.async_call(self.coordinator.client.rescan())
