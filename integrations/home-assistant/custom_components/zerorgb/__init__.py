"""zerorgb: control RGB lighting, fans and screens through the zerorgb local API."""

from __future__ import annotations

from homeassistant.config_entries import ConfigEntry
from homeassistant.const import CONF_HOST, CONF_PORT, Platform
from homeassistant.core import HomeAssistant
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers.aiohttp_client import async_get_clientsession

from .api import ZeroRgbClient
from .const import CONF_TOKEN, DOMAIN
from .coordinator import ZeroRgbCoordinator

PLATFORMS: list[Platform] = [
    Platform.BUTTON,
    Platform.FAN,
    Platform.LIGHT,
    Platform.NUMBER,
    Platform.SELECT,
    Platform.SENSOR,
    Platform.TEXT,
]

type ZeroRgbConfigEntry = ConfigEntry[ZeroRgbCoordinator]


async def async_setup_entry(hass: HomeAssistant, entry: ZeroRgbConfigEntry) -> bool:
    client = ZeroRgbClient(
        async_get_clientsession(hass), entry.data[CONF_HOST], entry.data[CONF_PORT], entry.data[CONF_TOKEN]
    )
    coordinator = ZeroRgbCoordinator(hass, entry, client)
    # Raises ConfigEntryNotReady / ConfigEntryAuthFailed (401 -> reauth) on failure.
    await coordinator.async_config_entry_first_refresh()
    entry.runtime_data = coordinator

    # Child devices point at the node device (`via_device_id`), so create it first.
    node_device = dr.async_get(hass).async_get_or_create_from_info(
        config_entry_id=entry.entry_id,
        device_info=coordinator.node_device_info,
    )
    coordinator.node_device_id = node_device.id

    entry.async_on_unload(coordinator.async_shutdown)
    coordinator.start_events()
    await coordinator.async_wait_first_frame()

    await hass.config_entries.async_forward_entry_setups(entry, PLATFORMS)
    entry.async_on_unload(entry.add_update_listener(_options_updated))
    return True


async def async_unload_entry(hass: HomeAssistant, entry: ZeroRgbConfigEntry) -> bool:
    return await hass.config_entries.async_unload_platforms(entry, PLATFORMS)


async def _options_updated(hass: HomeAssistant, entry: ZeroRgbConfigEntry) -> None:
    await hass.config_entries.async_reload(entry.entry_id)
