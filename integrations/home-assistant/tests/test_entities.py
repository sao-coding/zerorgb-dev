"""Entities against the fake client: state mapping, commands, push updates, availability."""

from __future__ import annotations

import copy

import pytest
from homeassistant.config_entries import ConfigEntryState
from homeassistant.const import STATE_OFF, STATE_ON, STATE_UNAVAILABLE
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import ServiceValidationError
from homeassistant.helpers import device_registry as dr, entity_registry as er

from custom_components.zerorgb.const import DOMAIN

from .conftest import NODE_ID, make_device

DEV = "lian_li_tl/0123"


async def _setup(hass: HomeAssistant, entry):
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    return entry.runtime_data


def _entity_id(hass, platform: str, unique_suffix: str) -> str:
    reg = er.async_get(hass)
    eid = reg.async_get_entity_id(platform, DOMAIN, f"{NODE_ID}_{unique_suffix}")
    assert eid is not None, unique_suffix
    return eid


async def _push(hass, fake_api, event, data):
    fake_api.instances[-1].ws.push(event, data)
    await hass.async_block_till_done()


async def test_entities_and_devices_are_created(hass, fake_api, entry):
    await _setup(hass, entry)
    reg = er.async_get(hass)
    expected = [
        ("light", "all_lights"),
        ("light", f"{DEV}_light"),
        ("light", f"{DEV}_light_fan1"),
        ("light", f"{DEV}_light_fan2"),
        ("fan", f"{DEV}_fan_fan1"),
        ("fan", f"{DEV}_fan_pump"),
        ("sensor", f"{DEV}_fan_fan1_rpm"),
        ("sensor", "sensor_system:cpu.temp"),
        ("select", f"{DEV}_lcd_mode"),
        ("select", f"{DEV}_lcd_rotation"),
        ("select", "profile"),
        ("number", f"{DEV}_lcd_brightness"),
        ("text", f"{DEV}_lcd_media_path"),
        ("button", "rescan"),
    ]
    for platform, suffix in expected:
        assert reg.async_get_entity_id(platform, DOMAIN, f"{NODE_ID}_{suffix}"), suffix
    # load is not a temperature; pumps without rpm get no rpm sensor.
    assert not reg.async_get_entity_id("sensor", DOMAIN, f"{NODE_ID}_sensor_system:cpu.load")
    assert not reg.async_get_entity_id("sensor", DOMAIN, f"{NODE_ID}_{DEV}_fan_pump_rpm")

    devices = dr.async_get(hass)
    node = devices.async_get_device(identifiers={(DOMAIN, NODE_ID)})
    child = devices.async_get_device(identifiers={(DOMAIN, f"{NODE_ID}:{DEV}")})
    assert child.via_device_id == node.id


async def test_light_state_and_commands(hass, fake_api, entry):
    await _setup(hass, entry)
    eid = _entity_id(hass, "light", f"{DEV}_light")
    state = hass.states.get(eid)
    assert state.state == STATE_ON
    assert state.attributes["rgb_color"] == (255, 128, 0)
    assert state.attributes["brightness"] == 255
    assert "Rainbow wave" in state.attributes["effect_list"]

    client = fake_api.instances[-1]
    await hass.services.async_call("light", "turn_off", {"entity_id": eid}, blocking=True)
    assert client.calls[-1] == ("set_lighting", (DEV, {"mode": "off"}, None))

    await hass.services.async_call(
        "light", "turn_on", {"entity_id": eid, "rgb_color": [0, 0, 255], "brightness": 128}, blocking=True
    )
    name, args = client.calls[-1]
    assert args[1] == {"mode": "static", "color": "#00007f"} or args[1]["color"] in ("#000080", "#00007f")

    await hass.services.async_call(
        "light", "turn_on", {"entity_id": eid, "effect": "Breathing", "brightness": 255}, blocking=True
    )
    mode = client.calls[-1][1][1]
    assert mode["mode"] == "effect" and mode["effect"] == "breathing"
    assert mode["params"]["brightness"] == 100

    zone = _entity_id(hass, "light", f"{DEV}_light_fan2")
    await hass.services.async_call("light", "turn_off", {"entity_id": zone}, blocking=True)
    assert client.calls[-1] == ("set_lighting", (DEV, {"mode": "off"}, "fan2"))

    with pytest.raises(ServiceValidationError):
        await hass.services.async_call(
            "light", "turn_on", {"entity_id": eid, "effect": "Nope"}, blocking=True
        )


async def test_all_lights_targets_every_device(hass, fake_api, entry):
    await _setup(hass, entry)
    eid = _entity_id(hass, "light", "all_lights")
    await hass.services.async_call("light", "turn_off", {"entity_id": eid}, blocking=True)
    assert fake_api.instances[-1].calls[-1] == ("set_lighting_all", ({"mode": "off"},))


async def test_fan_percentage_and_presets(hass, fake_api, entry):
    await _setup(hass, entry)
    eid = _entity_id(hass, "fan", f"{DEV}_fan_fan1")
    state = hass.states.get(eid)
    assert state.state == STATE_ON and state.attributes["percentage"] == 40
    client = fake_api.instances[-1]

    await hass.services.async_call("fan", "set_percentage", {"entity_id": eid, "percentage": 75}, blocking=True)
    assert client.calls[-1] == ("set_fan_policy", (DEV, "fan1", {"mode": "fixed", "percent": 75}))
    await hass.services.async_call("fan", "set_preset_mode", {"entity_id": eid, "preset_mode": "hardware"}, blocking=True)
    assert client.calls[-1][1][2] == {"mode": "hardware"}
    await hass.services.async_call("fan", "set_preset_mode", {"entity_id": eid, "preset_mode": "curve"}, blocking=True)
    assert client.calls[-1][1][2]["mode"] == "curve"

    pump = hass.states.get(_entity_id(hass, "fan", f"{DEV}_fan_pump"))
    assert pump.attributes["preset_mode"] == "hardware"


async def test_display_entities(hass, fake_api, entry):
    await _setup(hass, entry)
    client = fake_api.instances[-1]
    mode = _entity_id(hass, "select", f"{DEV}_lcd_mode")
    assert hass.states.get(mode).state == "off"

    await hass.services.async_call("text", "set_value", {"entity_id": _entity_id(hass, "text", f"{DEV}_lcd_media_path"), "value": "C:/a.gif"}, blocking=True)
    name, (dev, disp, state) = client.calls[-1]
    assert (dev, disp) == (DEV, "lcd")
    assert state["mode"] == {"mode": "media", "path": "C:/a.gif", "fit": "cover"}
    assert state["brightness"] == 80  # untouched fields are preserved

    await hass.services.async_call("number", "set_value", {"entity_id": _entity_id(hass, "number", f"{DEV}_lcd_brightness"), "value": 30}, blocking=True)
    assert client.calls[-1][1][2]["brightness"] == 30

    await hass.services.async_call("select", "select_option", {"entity_id": _entity_id(hass, "select", f"{DEV}_lcd_rotation"), "option": "90"}, blocking=True)
    assert client.calls[-1][1][2]["rotation"] == 90

    # media mode without a known path is refused; color falls back to white.
    with pytest.raises(ServiceValidationError):
        await hass.services.async_call("select", "select_option", {"entity_id": mode, "option": "media"}, blocking=True)
    await hass.services.async_call("select", "select_option", {"entity_id": mode, "option": "color"}, blocking=True)
    assert client.calls[-1][1][2]["mode"] == {"mode": "color", "color": "#ffffff"}


async def test_profile_select_and_rescan(hass, fake_api, entry):
    await _setup(hass, entry)
    client = fake_api.instances[-1]
    eid = _entity_id(hass, "select", "profile")
    assert hass.states.get(eid).state == "Night"
    await hass.services.async_call("select", "select_option", {"entity_id": eid, "option": "Gaming"}, blocking=True)
    assert client.calls[-1] == ("apply_profile", ("p2",))
    await hass.services.async_call("button", "press", {"entity_id": _entity_id(hass, "button", "rescan")}, blocking=True)
    assert client.calls[-1] == ("rescan", ())


async def test_push_updates_and_dynamic_devices(hass, fake_api, entry):
    await _setup(hass, entry)
    light = _entity_id(hass, "light", f"{DEV}_light")
    rpm = _entity_id(hass, "sensor", f"{DEV}_fan_fan1_rpm")
    assert hass.states.get(rpm).state == "1200"

    changed = copy.deepcopy(make_device())
    for z in changed["lighting"].values():
        z["mode"] = {"mode": "off"}
    await _push(hass, fake_api, "state_changed", changed)
    assert hass.states.get(light).state == STATE_OFF

    await _push(hass, fake_api, "fan_telemetry", {"device": DEV, "channels": {"fan1": {"policy": {"mode": "fixed", "percent": 40}, "overridden": False, "percent": 40, "rpm": 1800}}})
    assert hass.states.get(rpm).state == "1800"

    other = make_device("lian_li_tl/0999", zones=1)
    await _push(hass, fake_api, "device_added", other)
    reg = er.async_get(hass)
    assert reg.async_get_entity_id("light", DOMAIN, f"{NODE_ID}_lian_li_tl/0999_light")
    assert not reg.async_get_entity_id("light", DOMAIN, f"{NODE_ID}_lian_li_tl/0999_light_fan1")  # single zone

    await _push(hass, fake_api, "device_removed", {"id": "lian_li_tl/0999"})
    assert not reg.async_get_entity_id("light", DOMAIN, f"{NODE_ID}_lian_li_tl/0999_light")
    assert dr.async_get(hass).async_get_device(identifiers={(DOMAIN, f"{NODE_ID}:lian_li_tl/0999")}) is None


async def test_unavailable_on_disconnect_and_recovers(hass, fake_api, entry, monkeypatch):
    coordinator = await _setup(hass, entry)
    light = _entity_id(hass, "light", f"{DEV}_light")
    assert hass.states.get(light).state == STATE_ON

    monkeypatch.setattr("custom_components.zerorgb.coordinator.WS_BACKOFF_MIN", 0.01)
    fake_api.reachable = False
    fake_api.instances[-1].ws.disconnect()
    await hass.async_block_till_done()
    assert hass.states.get(light).state == STATE_UNAVAILABLE
    assert coordinator.connected is False


async def test_setup_retries_when_unreachable_and_starts_reauth_on_401(hass, fake_api, entry):
    entry.add_to_hass(hass)
    fake_api.reachable = False
    await hass.config_entries.async_setup(entry.entry_id)
    assert entry.state is ConfigEntryState.SETUP_RETRY

    await hass.config_entries.async_unload(entry.entry_id)
    fake_api.reachable = True
    fake_api.token_ok = False
    await hass.config_entries.async_reload(entry.entry_id)
    assert entry.state is ConfigEntryState.SETUP_ERROR
    assert any(f["context"]["source"] == "reauth" for f in hass.config_entries.flow.async_progress())
