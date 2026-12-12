"""Base entity and the dynamic-discovery helper shared by the platforms."""

from __future__ import annotations

from collections.abc import Callable, Iterable
from typing import Any

from homeassistant.config_entries import ConfigEntry
from homeassistant.core import callback
from homeassistant.helpers.device_registry import DeviceInfo
from homeassistant.helpers.entity import Entity
from homeassistant.helpers.entity_platform import AddEntitiesCallback
from homeassistant.helpers.update_coordinator import CoordinatorEntity
from homeassistant.util import slugify

from .coordinator import ZeroRgbCoordinator, device_identifier

Discovered = Iterable[tuple[str, Callable[[], Entity]]]


class ZeroRgbEntity(CoordinatorEntity[ZeroRgbCoordinator]):
    """An entity of the node (`device_id` None) or of one zerorgb device."""

    _attr_has_entity_name = True

    def __init__(self, coordinator: ZeroRgbCoordinator, device_id: str | None, key: str) -> None:
        super().__init__(coordinator)
        self._device_id = device_id
        #: ASCII base for the entity_id (friendly names may be non-Latin); None = from name.
        self._object_id: str | None = None
        node = coordinator.node_id
        if device_id is None:
            self._attr_unique_id = f"{node}_{key}"
            self._attr_device_info = coordinator.node_device_info
        else:
            self._attr_unique_id = f"{node}_{device_id}_{key}"
            info = (coordinator.data.devices.get(device_id) or {}).get("info", {})
            self._attr_device_info = DeviceInfo(
                identifiers={device_identifier(node, device_id)},
                name=info.get("name", device_id),
                manufacturer=info.get("vendor"),
                via_device_id=coordinator.node_device_id,
            )

    @property
    def suggested_object_id(self) -> str | None:
        """Entity id base: stable ASCII id instead of the (possibly non-Latin) name."""
        return slugify(self._object_id) if self._object_id else super().suggested_object_id

    @property
    def device_data(self) -> dict[str, Any] | None:
        if self._device_id is None:
            return None
        return self.coordinator.data.devices.get(self._device_id)

    @property
    def available(self) -> bool:
        if not (super().available and self.coordinator.connected):
            return False
        if self._device_id is None:
            return True
        dev = self.device_data
        return dev is not None and dev.get("status", {}).get("state") == "online"


def setup_dynamic(
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
    discover: Callable[[ZeroRgbCoordinator], Discovered],
) -> None:
    """Add entities now and whenever the coordinator reports new devices/sensors/profiles."""
    coordinator: ZeroRgbCoordinator = entry.runtime_data
    known: set[str] = set()

    @callback
    def _check() -> None:
        found = list(discover(coordinator))
        # Forget entities whose device vanished so they come back when it returns.
        known.intersection_update(uid for uid, _ in found)
        new = []
        for uid, factory in found:
            if uid not in known:
                known.add(uid)
                new.append(factory())
        if new:
            async_add_entities(new)

    _check()
    entry.async_on_unload(coordinator.async_add_listener(_check))
