"""Display mode / rotation per screen, and the profile selector on the node."""

from __future__ import annotations

from homeassistant.components.select import SelectEntity
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import ServiceValidationError
from homeassistant.helpers.entity_platform import AddEntitiesCallback

from . import ZeroRgbConfigEntry
from .const import DISPLAY_MODES, DISPLAY_ROTATIONS, DOMAIN
from .coordinator import ZeroRgbCoordinator
from .display import ZeroRgbDisplayEntity, discover_displays
from .entity import ZeroRgbEntity, setup_dynamic


def _discover(coordinator: ZeroRgbCoordinator):
    yield from discover_displays(coordinator, "mode", ZeroRgbDisplayModeSelect)
    yield from discover_displays(coordinator, "rotation", ZeroRgbDisplayRotationSelect)
    if coordinator.data.profiles is not None:
        yield f"{coordinator.node_id}_profile", lambda: ZeroRgbProfileSelect(coordinator)


async def async_setup_entry(
    hass: HomeAssistant, entry: ZeroRgbConfigEntry, async_add_entities: AddEntitiesCallback
) -> None:
    setup_dynamic(entry, async_add_entities, _discover)


class ZeroRgbDisplayModeSelect(ZeroRgbDisplayEntity, SelectEntity):
    _attr_translation_key = "display_mode"
    _attr_options = DISPLAY_MODES

    def __init__(self, coordinator, device_id, display) -> None:
        super().__init__(coordinator, device_id, display, "mode")

    @property
    def current_option(self) -> str | None:
        mode = self.state_dict.get("mode", {}).get("mode")
        # gauge / panel are managed in the zerorgb app; they are not selectable here.
        return mode if mode in DISPLAY_MODES else None

    async def async_select_option(self, option: str) -> None:
        if option == "off":
            mode = {"mode": "off"}
        elif option == "color":
            mode = {"mode": "color", "color": self.memory.get("color") or "#ffffff"}
        else:
            path = self.memory.get("path")
            if not path:
                raise ServiceValidationError(translation_domain=DOMAIN, translation_key="no_media_path")
            mode = {"mode": "media", "path": path, "fit": self.memory.get("fit", "cover")}
        await self.async_write_state(mode=mode)


class ZeroRgbDisplayRotationSelect(ZeroRgbDisplayEntity, SelectEntity):
    _attr_translation_key = "display_rotation"
    _attr_options = DISPLAY_ROTATIONS

    def __init__(self, coordinator, device_id, display) -> None:
        super().__init__(coordinator, device_id, display, "rotation")

    @property
    def current_option(self) -> str | None:
        value = str(self.state_dict.get("rotation", 0))
        return value if value in DISPLAY_ROTATIONS else None

    async def async_select_option(self, option: str) -> None:
        await self.async_write_state(rotation=int(option))


class ZeroRgbProfileSelect(ZeroRgbEntity, SelectEntity):
    _attr_translation_key = "profile"

    def __init__(self, coordinator) -> None:
        super().__init__(coordinator, None, "profile")

    def _names(self) -> dict[str, str]:
        """option label -> profile id (labels made unique when names repeat)."""
        profiles = self.coordinator.data.profiles or []
        counts: dict[str, int] = {}
        for p in profiles:
            counts[p["name"]] = counts.get(p["name"], 0) + 1
        return {
            (p["name"] if counts[p["name"]] == 1 else f"{p['name']} ({p['id']})"): p["id"]
            for p in profiles
        }

    @property
    def options(self) -> list[str]:
        return list(self._names())

    @property
    def current_option(self) -> str | None:
        active = self.coordinator.data.active_profile
        for label, pid in self._names().items():
            if pid == active:
                return label
        return None

    async def async_select_option(self, option: str) -> None:
        pid = self._names().get(option)
        if pid is None:
            raise ServiceValidationError(translation_domain=DOMAIN, translation_key="unknown_profile")
        await self.coordinator.async_call(self.coordinator.client.apply_profile(pid))
        await self.coordinator.async_request_refresh()
