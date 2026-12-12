"""Config, reauth, zeroconf and options flows."""

from __future__ import annotations

import logging
from typing import Any

import voluptuous as vol

from homeassistant.config_entries import (
    ConfigEntry,
    ConfigFlow,
    ConfigFlowResult,
    OptionsFlow,
)
from homeassistant.const import CONF_HOST, CONF_PORT
from homeassistant.core import HomeAssistant, callback
from homeassistant.helpers.aiohttp_client import async_get_clientsession
from homeassistant.helpers.service_info.zeroconf import ZeroconfServiceInfo

from .api import ZeroRgbAuthError, ZeroRgbClient, ZeroRgbError
from .const import API_VERSION, CONF_TELEMETRY, CONF_TOKEN, DEFAULT_PORT, DEFAULT_TELEMETRY, DOMAIN

_LOGGER = logging.getLogger(__name__)


class UnsupportedVersion(ZeroRgbError):
    """The server speaks another API major version."""


def _clean_host(host: str) -> str:
    host = host.strip()
    for prefix in ("http://", "https://"):
        if host.startswith(prefix):
            host = host[len(prefix) :]
    return host.rstrip("/")


async def validate(hass: HomeAssistant, host: str, port: int, token: str) -> dict[str, Any]:
    """`GET /v1/info` (reachability, identity), then an authenticated `GET /v1/devices`."""
    client = ZeroRgbClient(async_get_clientsession(hass), host, port, token)
    info = await client.get_info()
    if str(info.get("api_version")) != API_VERSION or not info.get("node_id"):
        raise UnsupportedVersion(f"api_version {info.get('api_version')!r}")
    await client.get_devices()
    return info


def _error_key(err: Exception) -> str:
    if isinstance(err, ZeroRgbAuthError):
        return "invalid_auth"
    if isinstance(err, UnsupportedVersion):
        return "unsupported_version"
    return "cannot_connect"


class ZeroRgbConfigFlow(ConfigFlow, domain=DOMAIN):
    VERSION = 1

    def __init__(self) -> None:
        self._host: str | None = None
        self._port: int = DEFAULT_PORT
        self._node_id: str | None = None
        self._hostname: str | None = None

    async def async_step_user(self, user_input: dict[str, Any] | None = None) -> ConfigFlowResult:
        errors: dict[str, str] = {}
        if user_input is not None:
            host = _clean_host(user_input[CONF_HOST])
            port = user_input[CONF_PORT]
            try:
                info = await validate(self.hass, host, port, user_input[CONF_TOKEN])
            except ZeroRgbError as err:
                errors["base"] = _error_key(err)
            except Exception:  # noqa: BLE001
                _LOGGER.exception("unexpected error validating zerorgb")
                errors["base"] = "unknown"
            else:
                await self.async_set_unique_id(info["node_id"])
                self._abort_if_unique_id_configured(
                    updates={CONF_HOST: host, CONF_PORT: port, CONF_TOKEN: user_input[CONF_TOKEN]}
                )
                return self.async_create_entry(
                    title=info.get("hostname") or info["node_id"],
                    data={CONF_HOST: host, CONF_PORT: port, CONF_TOKEN: user_input[CONF_TOKEN]},
                )
        defaults = user_input or {}
        return self.async_show_form(
            step_id="user",
            data_schema=vol.Schema(
                {
                    vol.Required(CONF_HOST, default=defaults.get(CONF_HOST, "")): str,
                    vol.Required(CONF_PORT, default=defaults.get(CONF_PORT, DEFAULT_PORT)): vol.All(
                        vol.Coerce(int), vol.Range(min=1, max=65535)
                    ),
                    vol.Required(CONF_TOKEN): str,
                }
            ),
            errors=errors,
        )

    # --- zeroconf ----------------------------------------------------------------------

    async def async_step_zeroconf(self, discovery_info: ZeroconfServiceInfo) -> ConfigFlowResult:
        host = discovery_info.host
        port = discovery_info.port or DEFAULT_PORT
        node_id = discovery_info.properties.get("node_id")
        if not node_id:
            return self.async_abort(reason="cannot_connect")
        await self.async_set_unique_id(node_id)
        self._abort_if_unique_id_configured(updates={CONF_HOST: host, CONF_PORT: port})
        self._host, self._port, self._node_id = host, port, node_id
        self._hostname = discovery_info.hostname.rstrip(".").removesuffix(".local") or node_id
        self.context["title_placeholders"] = {"name": self._hostname}
        return await self.async_step_discovery_confirm()

    async def async_step_discovery_confirm(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        errors: dict[str, str] = {}
        assert self._host is not None
        if user_input is not None:
            try:
                info = await validate(self.hass, self._host, self._port, user_input[CONF_TOKEN])
            except ZeroRgbError as err:
                errors["base"] = _error_key(err)
            except Exception:  # noqa: BLE001
                _LOGGER.exception("unexpected error validating zerorgb")
                errors["base"] = "unknown"
            else:
                if info["node_id"] != self._node_id:
                    return self.async_abort(reason="wrong_device")
                return self.async_create_entry(
                    title=info.get("hostname") or info["node_id"],
                    data={CONF_HOST: self._host, CONF_PORT: self._port, CONF_TOKEN: user_input[CONF_TOKEN]},
                )
        return self.async_show_form(
            step_id="discovery_confirm",
            data_schema=vol.Schema({vol.Required(CONF_TOKEN): str}),
            description_placeholders={"name": self._hostname or "", "host": self._host},
            errors=errors,
        )

    # --- reauth ------------------------------------------------------------------------

    async def async_step_reauth(self, entry_data: dict[str, Any]) -> ConfigFlowResult:
        return await self.async_step_reauth_confirm()

    async def async_step_reauth_confirm(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        errors: dict[str, str] = {}
        entry = self._get_reauth_entry()
        if user_input is not None:
            try:
                info = await validate(
                    self.hass, entry.data[CONF_HOST], entry.data[CONF_PORT], user_input[CONF_TOKEN]
                )
            except ZeroRgbError as err:
                errors["base"] = _error_key(err)
            except Exception:  # noqa: BLE001
                _LOGGER.exception("unexpected error validating zerorgb")
                errors["base"] = "unknown"
            else:
                if info["node_id"] != entry.unique_id:
                    return self.async_abort(reason="wrong_device")
                return self.async_update_reload_and_abort(
                    entry, data_updates={CONF_TOKEN: user_input[CONF_TOKEN]}
                )
        return self.async_show_form(
            step_id="reauth_confirm",
            data_schema=vol.Schema({vol.Required(CONF_TOKEN): str}),
            description_placeholders={"host": entry.data[CONF_HOST]},
            errors=errors,
        )

    # --- options -----------------------------------------------------------------------

    @staticmethod
    @callback
    def async_get_options_flow(config_entry: ConfigEntry) -> OptionsFlow:
        return ZeroRgbOptionsFlow()


class ZeroRgbOptionsFlow(OptionsFlow):
    async def async_step_init(self, user_input: dict[str, Any] | None = None) -> ConfigFlowResult:
        if user_input is not None:
            return self.async_create_entry(data=user_input)
        return self.async_show_form(
            step_id="init",
            data_schema=vol.Schema(
                {
                    vol.Required(
                        CONF_TELEMETRY,
                        default=self.config_entry.options.get(CONF_TELEMETRY, DEFAULT_TELEMETRY),
                    ): bool
                }
            ),
        )
