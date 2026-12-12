"""Config, reauth, zeroconf and options flows."""

from __future__ import annotations

from homeassistant import config_entries
from homeassistant.core import HomeAssistant
from homeassistant.data_entry_flow import FlowResultType
from homeassistant.helpers.service_info.zeroconf import ZeroconfServiceInfo

from custom_components.zerorgb.const import CONF_TELEMETRY, CONF_TOKEN, DOMAIN

from .conftest import HOST, NODE_ID, TOKEN


async def _start(hass: HomeAssistant):
    return await hass.config_entries.flow.async_init(DOMAIN, context={"source": config_entries.SOURCE_USER})


async def test_user_flow_creates_entry_with_node_id_as_unique_id(hass, fake_api):
    result = await _start(hass)
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], {"host": HOST, "port": 6743, CONF_TOKEN: TOKEN}
    )
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["title"] == "My-PC"
    assert result["result"].unique_id == NODE_ID
    assert result["data"] == {"host": HOST, "port": 6743, CONF_TOKEN: TOKEN}


async def test_user_flow_errors(hass, fake_api):
    fake_api.reachable = False
    result = await _start(hass)
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], {"host": HOST, "port": 6743, CONF_TOKEN: TOKEN}
    )
    assert result["errors"] == {"base": "cannot_connect"}

    fake_api.reachable = True
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], {"host": HOST, "port": 6743, CONF_TOKEN: "wrong"}
    )
    assert result["errors"] == {"base": "invalid_auth"}


async def test_duplicate_node_aborts(hass, fake_api, entry):
    entry.add_to_hass(hass)
    result = await _start(hass)
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], {"host": HOST, "port": 6743, CONF_TOKEN: TOKEN}
    )
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "already_configured"


async def test_reauth_updates_token(hass, fake_api, entry):
    entry.add_to_hass(hass)
    result = await entry.start_reauth_flow(hass)
    assert result["step_id"] == "reauth_confirm"
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {CONF_TOKEN: "bad"})
    assert result["errors"] == {"base": "invalid_auth"}
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {CONF_TOKEN: TOKEN})
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "reauth_successful"


async def test_zeroconf_asks_only_for_the_token(hass, fake_api):
    info = ZeroconfServiceInfo(
        ip_address=__import__("ipaddress").ip_address(HOST),
        ip_addresses=[__import__("ipaddress").ip_address(HOST)],
        port=6743,
        hostname="My-PC.local.",
        type="_zerorgb._tcp.local.",
        name="my-pc._zerorgb._tcp.local.",
        properties={"node_id": NODE_ID, "api_version": "1"},
    )
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": config_entries.SOURCE_ZEROCONF}, data=info
    )
    assert result["step_id"] == "discovery_confirm"
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {CONF_TOKEN: TOKEN})
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["data"]["host"] == HOST


async def test_options_flow_sets_telemetry(hass, fake_api, entry):
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    result = await hass.config_entries.options.async_init(entry.entry_id)
    result = await hass.config_entries.options.async_configure(result["flow_id"], {CONF_TELEMETRY: False})
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert entry.options[CONF_TELEMETRY] is False
