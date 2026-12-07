# zerorgb demo USB pair

Demonstrates the USB transport, companion endpoints, hardware effects and `apply_mode` of the
plugin API with an **invented** protocol (no real hardware): a "TX" dongle (`1209:0002`) takes
LED data and hardware-mode commands on bulk OUT `0x01`; an "RX" dongle (`1209:0003`) takes fan
duty and answers tachometer queries (bulk OUT `0x01`, bulk IN `0x81`).

| Packet (OUT) | Meaning |
|---|---|
| RX `A0 01` | handshake, answered with `A0 01` |
| RX `D0 pp` | fan duty `pp` percent |
| RX `E0` | tach query, answered `E0 hi lo` (rpm) |
| TX `B0 n rgb...` | `n` LEDs of software frame |
| TX `C0 00` / `C0 01 r g b` | hardware off / static |
| TX `C0 02 speed` / `C0 03 speed r g b` | hardware rainbow / breathing |

Try it without hardware (from the repository root):

```
cargo run -p zerorgb-plugin-host --example plugin_run -- examples/plugins/zerorgb-demo-usb \
    --fixture examples/plugins/zerorgb-demo-usb/fixture.json \
    --do static:ring:#ff0000 --do effect:ring:hw:rainbow:70 --do render:ring:#00ff00 --do fan:fan1:60 --do rpm
```
