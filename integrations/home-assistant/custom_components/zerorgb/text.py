"""Media path of a screen (a local image or GIF on the PC that runs zerorgb)."""

from __future__ import annotations

from homeassistant.components.text import TextEntity, TextMode
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from . import ZeroRgbConfigEntry
from .display import ZeroRgbDisplayEntity, discover_displays
from .entity import setup_dynamic


def _discover(coordinator):
    yield from discover_displays(coordinator, "media_path", ZeroRgbDisplayMediaPath)


async def async_setup_entry(
    hass: HomeAssistant, entry: ZeroRgbConfigEntry, async_add_entities: AddEntitiesCallback
) -> None:
    setup_dynamic(entry, async_add_entities, _discover)


class ZeroRgbDisplayMediaPath(ZeroRgbDisplayEntity, TextEntity):
    _attr_translation_key = "display_media_path"
    _attr_mode = TextMode.TEXT
    _attr_native_min = 0
    _attr_native_max = 1024

    def __init__(self, coordinator, device_id, display) -> None:
        super().__init__(coordinator, device_id, display, "media_path")

    @property
    def native_value(self) -> str | None:
        mode = self.state_dict.get("mode", {})
        if mode.get("mode") == "media":
            return mode.get("path")
        return self.memory.get("path") or ""

    async def async_set_value(self, value: str) -> None:
        value = value.strip()
        if not value:
            return
        fit = self.memory.get("fit", "cover")
        await self.async_write_state(mode={"mode": "media", "path": value, "fit": fit})
