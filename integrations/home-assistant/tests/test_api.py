"""The real client against a tiny aiohttp server that mimics the zerorgb wire format."""

from __future__ import annotations

import json

import aiohttp
from aiohttp import web
from aiohttp.test_utils import TestServer
import pytest

from custom_components.zerorgb.api import (
    ZeroRgbApiError,
    ZeroRgbAuthError,
    ZeroRgbClient,
    ZeroRgbConnectionError,
)

TOKEN = "t0ken"


def _authed(request: web.Request) -> bool:
    return request.headers.get("Authorization") == f"Bearer {TOKEN}"


def _unauthorized() -> web.Response:
    return web.json_response(
        {"error": {"code": "unauthorized", "message": "bad"}}, status=401, headers={"WWW-Authenticate": "Bearer"}
    )


@pytest.fixture
async def server():
    seen: dict = {"put": [], "origin": None}

    async def info(request):
        return web.json_response({"api_version": "1", "node_id": "n", "hostname": "N", "app_version": "1"})

    async def devices(request):
        return web.json_response([{"info": {"id": "p/x"}}]) if _authed(request) else _unauthorized()

    async def lighting(request):
        if not _authed(request):
            return _unauthorized()
        # aiohttp has already decoded %2F; the raw path proves the client encoded it.
        seen["put"].append((request.raw_path, await request.json()))
        return web.json_response({})

    async def missing(request):
        return web.json_response({"error": {"code": "not_found", "message": "no such device"}}, status=404)

    async def events(request):
        seen["origin"] = request.headers.get("Origin")
        seen["query"] = request.query_string
        if not _authed(request):
            return _unauthorized()
        ws = web.WebSocketResponse()
        await ws.prepare(request)
        await ws.send_str(json.dumps({"event": "devices", "data": []}))
        await ws.close()
        return ws

    app = web.Application()
    app.router.add_get("/v1/info", info)
    app.router.add_get("/v1/devices", devices)
    app.router.add_put("/v1/devices/{id}/lighting", lighting)
    app.router.add_get("/v1/effects", missing)
    app.router.add_get("/v1/events", events)
    srv = TestServer(app)
    await srv.start_server()
    async with aiohttp.ClientSession() as session:
        yield srv, session, seen
    await srv.close()


def _client(srv, session, token=TOKEN) -> ZeroRgbClient:
    return ZeroRgbClient(session, "127.0.0.1", srv.port, token)


async def test_info_needs_no_token(server):
    srv, session, _ = server
    assert (await _client(srv, session, "").get_info())["node_id"] == "n"


async def test_bad_token_is_auth_error(server):
    srv, session, _ = server
    with pytest.raises(ZeroRgbAuthError):
        await _client(srv, session, "nope").get_devices()


async def test_device_id_is_percent_encoded(server):
    srv, session, seen = server
    await _client(srv, session).set_lighting("lian_li_tl/0123", {"mode": "off"}, "fan1")
    path, body = seen["put"][0]
    assert path == "/v1/devices/lian_li_tl%2F0123/lighting"
    assert body == {"mode": {"mode": "off"}, "zone": "fan1"}


async def test_api_error_carries_code(server):
    srv, session, _ = server
    with pytest.raises(ZeroRgbApiError) as err:
        await _client(srv, session).get_effects()
    assert err.value.status == 404 and err.value.code == "not_found"


async def test_connection_refused(server):
    srv, session, _ = server
    client = ZeroRgbClient(session, "127.0.0.1", 1, TOKEN)
    with pytest.raises(ZeroRgbConnectionError):
        await client.get_info()


async def test_websocket_sends_token_telemetry_flag_and_no_origin(server):
    srv, session, seen = server
    ws = await _client(srv, session).ws_connect(telemetry=False)
    msg = await ws.receive()
    assert json.loads(msg.data)["event"] == "devices"
    await ws.close()
    assert seen["query"] == "telemetry=0"
    assert seen["origin"] is None


async def test_websocket_401_is_auth_error(server):
    srv, session, _ = server
    with pytest.raises(ZeroRgbAuthError):
        await _client(srv, session, "nope").ws_connect()
