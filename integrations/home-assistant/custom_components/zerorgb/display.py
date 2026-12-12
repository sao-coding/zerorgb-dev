"""Shared helpers for the display entities (select, number, text)."""

from __future__ import annotations

import copy
from typing import Any

from .coordinator import ZeroRgbCoordinator
from .entity import ZeroRgbEntity


def discover_displays(coordinator: ZeroRgbCoordinator, key: str, factory, *, needs_brightness: bool = False):
    """Yield (unique id, factory) for every display of every device."""
    for dev_id, dev in coordinator.data.devices.items():
        for disp in dev.get("info", {}).get("displays", []):
            if needs_brightness and not disp.get("has_brightness"):
                continue
            yield (
                f"{coordinator.node_id}_{dev_id}_{disp['id']}_{key}",
                lambda d=dev_id, x=disp: factory(coordinator, d, x),
            )


class ZeroRgbDisplayEntity(ZeroRgbEntity):
    """One screen of a device; subclasses edit its `DisplayState`."""

    def __init__(self, coordinator: ZeroRgbCoordinator, device_id: str, display: dict[str, Any], key: str) -> None:
        super().__init__(coordinator, device_id, f"{display['id']}_{key}")
        self._display = display["id"]
        self._object_id = f"{display['id']}_{key}"
        self._attr_translation_placeholders = {"display": display.get("name") or display["id"]}

    @property
    def state_dict(self) -> dict[str, Any]:
        disp = ((self.device_data or {}).get("displays") or {}).get(self._display) or {}
        return disp.get("state") or {"mode": {"mode": "off"}, "brightness": 80, "rotation": 0}

    @property
    def memory(self) -> dict[str, Any]:
        return self.coordinator.display_memory.get((self._device_id, self._display), {})

    async def async_write_state(self, **changes: Any) -> None:
        """Send the current state with `changes` applied (mode, brightness, rotation)."""
        state = copy.deepcopy(self.state_dict)
        state.update(changes)
        await self.coordinator.async_call(
            self.coordinator.client.set_display(self._device_id, self._display, state)
        )
