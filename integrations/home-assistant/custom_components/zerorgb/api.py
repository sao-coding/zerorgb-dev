"""Async client for the zerorgb native HTTP + WebSocket API (v1)."""

from __future__ import annotations

from typing import Any
from urllib.parse import quote

import aiohttp

REQUEST_TIMEOUT = aiohttp.ClientTimeout(total=10)


class ZeroRgbError(Exception):
    """Base error."""


class ZeroRgbConnectionError(ZeroRgbError):
    """The server cannot be reached (or answered garbage)."""


class ZeroRgbAuthError(ZeroRgbError):
    """The bearer token was rejected (HTTP 401)."""


class ZeroRgbApiError(ZeroRgbError):
    """The server answered with an error."""

    def __init__(self, status: int, code: str, message: str) -> None:
        super().__init__(f"{code}: {message}")
        self.status = status
        self.code = code
        self.message = message


def _enc(value: str) -> str:
    """Percent-encode a path segment (device ids contain `/`)."""
    return quote(value, safe="")


def format_host(host: str) -> str:
    host = host.strip()
    if ":" in host and not host.startswith("["):
        return f"[{host}]"  # IPv6 literal
    return host


class ZeroRgbClient:
    """Thin wrapper over the REST endpoints and the event socket."""

    def __init__(self, session: aiohttp.ClientSession, host: str, port: int, token: str) -> None:
        self._session = session
        self.host = host
        self.port = port
        self._token = token
        self.base_url = f"http://{format_host(host)}:{port}"

    @property
    def _headers(self) -> dict[str, str]:
        return {"Authorization": f"Bearer {self._token}"}

    async def _request(
        self, method: str, path: str, *, auth: bool = True, json: Any = None
    ) -> Any:
        try:
            async with self._session.request(
                method,
                f"{self.base_url}{path}",
                headers=self._headers if auth else None,
                json=json,
                timeout=REQUEST_TIMEOUT,
            ) as resp:
                if resp.status == 401:
                    raise ZeroRgbAuthError("token rejected")
                try:
                    body = await resp.json(content_type=None)
                except (aiohttp.ContentTypeError, ValueError) as err:
                    if resp.status >= 400:
                        raise ZeroRgbApiError(resp.status, "http_error", resp.reason or "") from err
                    raise ZeroRgbConnectionError("invalid JSON from server") from err
                if resp.status >= 400:
                    err_obj = body.get("error", {}) if isinstance(body, dict) else {}
                    raise ZeroRgbApiError(
                        resp.status,
                        str(err_obj.get("code", "http_error")),
                        str(err_obj.get("message", resp.reason or "")),
                    )
                return body
        except ZeroRgbError:
            raise
        except (aiohttp.ClientError, TimeoutError) as err:
            raise ZeroRgbConnectionError(str(err) or type(err).__name__) from err

    # --- reads -------------------------------------------------------------------------

    async def get_info(self) -> dict[str, Any]:
        """Server identity; needs no token."""
        return await self._request("GET", "/v1/info", auth=False)

    async def get_devices(self) -> list[dict[str, Any]]:
        return await self._request("GET", "/v1/devices")

    async def get_effects(self) -> list[dict[str, Any]]:
        return await self._request("GET", "/v1/effects")

    async def get_sensors(self) -> list[dict[str, Any]]:
        return await self._request("GET", "/v1/sensors")

    async def get_profiles(self) -> dict[str, Any]:
        return await self._request("GET", "/v1/profiles")

    # --- writes ------------------------------------------------------------------------

    async def apply_profile(self, profile_id: str) -> None:
        await self._request("POST", f"/v1/profiles/{_enc(profile_id)}/apply")

    async def send_command(self, command: dict[str, Any]) -> None:
        await self._request("POST", "/v1/command", json=command)

    async def set_lighting_all(self, mode: dict[str, Any]) -> None:
        await self._request("PUT", "/v1/lighting", json={"mode": mode})

    async def set_lighting(
        self, device_id: str, mode: dict[str, Any], zone: str | None = None
    ) -> None:
        body: dict[str, Any] = {"mode": mode}
        if zone is not None:
            body["zone"] = zone
        await self._request("PUT", f"/v1/devices/{_enc(device_id)}/lighting", json=body)

    async def set_fan_policy(self, device_id: str, channel: str, policy: dict[str, Any]) -> None:
        await self._request(
            "PUT", f"/v1/devices/{_enc(device_id)}/fans/{_enc(channel)}", json={"policy": policy}
        )

    async def set_display(self, device_id: str, display: str, state: dict[str, Any]) -> None:
        await self._request(
            "PUT", f"/v1/devices/{_enc(device_id)}/displays/{_enc(display)}", json={"state": state}
        )

    async def rescan(self) -> None:
        await self.send_command({"cmd": "rescan"})

    # --- events ------------------------------------------------------------------------

    async def ws_connect(self, telemetry: bool = True) -> aiohttp.ClientWebSocketResponse:
        """Open the event socket. The caller reads frames and closes it."""
        try:
            return await self._session.ws_connect(
                f"{self.base_url}/v1/events",
                params={"telemetry": "1" if telemetry else "0"},
                headers=self._headers,
                heartbeat=30,
            )
        except aiohttp.WSServerHandshakeError as err:
            if err.status == 401:
                raise ZeroRgbAuthError("token rejected") from err
            raise ZeroRgbConnectionError(f"websocket handshake failed: {err.status}") from err
        except (aiohttp.ClientError, TimeoutError) as err:
            raise ZeroRgbConnectionError(str(err) or type(err).__name__) from err
