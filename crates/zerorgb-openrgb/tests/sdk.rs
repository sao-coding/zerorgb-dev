//! End-to-end: a minimal SDK client (written from the protocol layout, independent of the
//! server's packet code except for the shared controller parser) against the real server with a
//! mock control plane.

use serde_json::json;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use zerorgb_api::*;
use zerorgb_core::lighting::{EffectDescriptor, EffectParams, LightingMode};
use zerorgb_core::{DeviceId, Rgb};
use zerorgb_openrgb::*;

fn snapshot(id: &str, zones: serde_json::Value) -> DeviceSnapshot {
    serde_json::from_value(json!({
        "info": { "id": id, "name": "Test Strip", "vendor": "ACME", "plugin_id": "p", "zones": zones },
        "status": { "state": "online" }, "lighting": {}, "fans": {}
    }))
    .unwrap()
}

struct Mock {
    commands: Mutex<Vec<(Command, Origin)>>,
    tx: broadcast::Sender<Event>,
    devices: Mutex<Vec<DeviceSnapshot>>,
}

impl Mock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            commands: Mutex::new(vec![]),
            tx: broadcast::channel(16).0,
            devices: Mutex::new(vec![
                snapshot(
                    "p/x",
                    json!([{"id": "a", "name": "Ch A", "led_count": 3}, {"id": "b", "name": "Ring", "led_count": 2}]),
                ),
                snapshot("p/fan", json!([])),
            ]),
        })
    }
    fn commands(&self) -> Vec<Command> {
        self.commands
            .lock()
            .unwrap()
            .iter()
            .map(|(c, o)| {
                assert_eq!(*o, Origin::OpenRgb);
                c.clone()
            })
            .collect()
    }
    async fn wait_commands(&self, n: usize) -> Vec<Command> {
        for _ in 0..200 {
            let c = self.commands();
            if c.len() >= n {
                return c;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("expected {n} commands, got {:?}", self.commands());
    }
}

impl ControlPlane for Mock {
    fn execute(&self, cmd: Command, origin: Origin) -> Result<(), ApiError> {
        self.commands.lock().unwrap().push((cmd, origin));
        Ok(())
    }
    fn query(&self, q: Query) -> Result<Response, ApiError> {
        match q {
            Query::Devices => Ok(Response::Devices(self.devices.lock().unwrap().clone())),
            Query::Effects => Ok(Response::Effects(vec![
                EffectDescriptor {
                    id: "static".into(),
                    name: "Static".into(),
                    color_count: 1,
                    uses_speed: false,
                },
                EffectDescriptor {
                    id: "breathing".into(),
                    name: "Breathing".into(),
                    color_count: 1,
                    uses_speed: true,
                },
            ])),
            _ => Err(ApiError::new(ErrorCode::Unsupported, "x")),
        }
    }
    fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }
}

struct Profiles(Mutex<Vec<String>>);
impl ProfileProvider for Profiles {
    fn list(&self) -> Vec<ProfileEntry> {
        vec![ProfileEntry {
            id: "id-1".into(),
            name: "Night".into(),
        }]
    }
    fn apply(&self, id: &str) -> Result<(), ApiError> {
        self.0.lock().unwrap().push(id.into());
        Ok(())
    }
}

struct Client(TcpStream);

impl Client {
    async fn connect(addr: std::net::SocketAddr) -> Self {
        Client(TcpStream::connect(addr).await.unwrap())
    }
    async fn send(&mut self, dev: u32, id: u32, payload: &[u8]) {
        self.0
            .write_all(&encode_packet(dev, id, payload))
            .await
            .unwrap();
    }
    async fn recv(&mut self) -> (Header, Vec<u8>) {
        let mut h = [0u8; HEADER_LEN];
        tokio::time::timeout(Duration::from_secs(5), self.0.read_exact(&mut h))
            .await
            .expect("reply in time")
            .unwrap();
        let h = parse_header(&h).unwrap();
        let mut p = vec![0u8; h.size as usize];
        self.0.read_exact(&mut p).await.unwrap();
        (h, p)
    }
    async fn version(&mut self, v: u32) -> u32 {
        self.send(0, packet_id::REQUEST_PROTOCOL_VERSION, &v.to_le_bytes())
            .await;
        let (h, p) = self.recv().await;
        assert_eq!(h.pkt_id, packet_id::REQUEST_PROTOCOL_VERSION);
        u32::from_le_bytes(p[..4].try_into().unwrap())
    }
    async fn count(&mut self) -> u32 {
        self.send(0, packet_id::REQUEST_CONTROLLER_COUNT, &[]).await;
        let (h, p) = self.recv().await;
        assert_eq!(h.pkt_id, packet_id::REQUEST_CONTROLLER_COUNT);
        u32::from_le_bytes(p[..4].try_into().unwrap())
    }
    async fn controller(&mut self, idx: u32, v: u32) -> Controller {
        self.send(idx, packet_id::REQUEST_CONTROLLER_DATA, &v.to_le_bytes())
            .await;
        let (h, p) = self.recv().await;
        assert_eq!(
            (h.pkt_id, h.dev_idx),
            (packet_id::REQUEST_CONTROLLER_DATA, idx)
        );
        parse_controller(&p, v).unwrap()
    }
}

struct Fixture {
    mock: Arc<Mock>,
    handle: ServerHandle,
    keep_last: Arc<AtomicBool>,
    profiles: Arc<Profiles>,
    clients: Arc<Mutex<Vec<ClientInfo>>>,
}

async fn start() -> Fixture {
    let mock = Mock::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let keep_last = Arc::new(AtomicBool::new(false));
    let profiles = Arc::new(Profiles(Mutex::new(vec![])));
    let clients = Arc::new(Mutex::new(vec![]));
    let c2 = clients.clone();
    let cb: ClientsCallback = Arc::new(move |l| *c2.lock().unwrap() = l);
    let handle = serve(
        listener,
        mock.clone(),
        Some(profiles.clone()),
        keep_last.clone(),
        Some(cb),
    );
    Fixture {
        mock,
        handle,
        keep_last,
        profiles,
        clients,
    }
}

fn colors_payload(colors: &[u32]) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(4 + 2 + 4 * colors.len() as u32);
    w.u16(colors.len() as u16);
    for c in colors {
        w.u32(*c);
    }
    w.0
}

fn zone_cmd(device: &str, zone: &str) -> Target {
    Target::Zone {
        device: DeviceId(device.into()),
        zone: zone.into(),
    }
}

#[tokio::test]
async fn handshake_count_and_controller_data_for_all_versions() {
    let f = start().await;
    let mut c = Client::connect(f.handle.local_addr).await;
    assert_eq!(
        c.version(6).await,
        4,
        "server answers with its maximum, client takes the minimum"
    );
    c.send(0, packet_id::SET_CLIENT_NAME, b"Artemis\0").await;
    assert_eq!(c.count().await, 1, "devices without LEDs are not exposed");

    for v in 0..=4 {
        let ctrl = c.controller(0, v).await;
        assert_eq!(ctrl.name, "Test Strip");
        assert_eq!(ctrl.vendor, if v >= 1 { "ACME" } else { "" });
        assert_eq!(ctrl.zones.len(), 2);
        assert_eq!(ctrl.leds.len(), 5);
        assert_eq!(ctrl.modes[0].name, "Direct");
        assert_eq!(
            ctrl.modes
                .iter()
                .map(|m| m.name.as_str())
                .collect::<Vec<_>>(),
            ["Direct", "Off", "Static", "Breathing"]
        );
    }
    // client list shows name + negotiated version
    let list = f.clients.lock().unwrap().clone();
    assert_eq!(list.len(), 1);
    assert_eq!(
        (list[0].name.as_str(), list[0].protocol_version),
        ("Artemis", 4)
    );

    // an unknown index has no reply in the protocol: the connection must stay usable
    c.send(7, packet_id::REQUEST_CONTROLLER_DATA, &4u32.to_le_bytes())
        .await;
    assert_eq!(c.count().await, 1);

    // plugin list is empty
    c.send(0, packet_id::PLUGINMANAGER_GET_PLUGIN_LIST, &[])
        .await;
    let (h, p) = c.recv().await;
    assert_eq!(
        (h.pkt_id, p),
        (
            packet_id::PLUGINMANAGER_GET_PLUGIN_LIST,
            vec![6, 0, 0, 0, 0, 0]
        )
    );
    f.handle.stop().await;
}

#[tokio::test]
async fn lighting_packets_become_override_commands_and_release_on_disconnect() {
    let f = start().await;
    let mut c = Client::connect(f.handle.local_addr).await;
    c.version(4).await;
    c.count().await;

    // UPDATELEDS: 5 colors over zones a(3) + b(2)
    let cols = [1u32, 2, 3, 4, 5];
    c.send(
        0,
        packet_id::RGBCONTROLLER_UPDATELEDS,
        &colors_payload(&cols),
    )
    .await;
    let cmds = f.mock.wait_commands(2).await;
    let rgb = |v: u32| Rgb::new(v as u8, 0, 0);
    assert_eq!(
        cmds[0],
        Command::SetLighting {
            target: zone_cmd("p/x", "a"),
            mode: LightingMode::Direct {
                colors: vec![rgb(1), rgb(2), rgb(3)]
            },
            ttl_secs: Some(0),
        }
    );
    assert_eq!(
        cmds[1],
        Command::SetLighting {
            target: zone_cmd("p/x", "b"),
            mode: LightingMode::Direct {
                colors: vec![rgb(4), rgb(5)]
            },
            ttl_secs: Some(0),
        }
    );

    // UPDATEZONELEDS: zone 1, 2 colors
    let mut w = Writer::default();
    w.u32(4 + 4 + 2 + 8);
    w.u32(1);
    w.u16(2);
    w.u32(9);
    w.u32(8);
    c.send(0, packet_id::RGBCONTROLLER_UPDATEZONELEDS, &w.0)
        .await;
    let cmds = f.mock.wait_commands(4).await;
    assert_eq!(
        cmds[3],
        Command::SetLighting {
            target: zone_cmd("p/x", "b"),
            mode: LightingMode::Direct {
                colors: vec![rgb(9), rgb(8)]
            },
            ttl_secs: Some(0),
        }
    );

    // UPDATESINGLELED: LED 0 (first of zone a), buffer keeps the rest
    let mut w = Writer::default();
    w.i32(0);
    w.u32(0x0000_ff00);
    c.send(0, packet_id::RGBCONTROLLER_UPDATESINGLELED, &w.0)
        .await;
    let cmds = f.mock.wait_commands(6).await;
    assert_eq!(
        cmds[4],
        Command::SetLighting {
            target: zone_cmd("p/x", "a"),
            mode: LightingMode::Direct {
                colors: vec![Rgb::new(0, 255, 0), rgb(2), rgb(3)]
            },
            ttl_secs: Some(0),
        }
    );

    // UPDATEMODE: Breathing (index 3) with speed 80, brightness 60, one color
    let ctrl = c.controller(0, 4).await;
    let mut m = ctrl.modes[3].clone();
    m.speed = 80;
    m.brightness = 60;
    m.colors = vec![0x0000_00ff];
    let mut w = Writer::default();
    w.u32(0);
    w.i32(3);
    write_mode_for_test(&mut w, &m);
    let n = w.0.len() as u32;
    w.0[0..4].copy_from_slice(&n.to_le_bytes());
    c.send(0, packet_id::RGBCONTROLLER_UPDATEMODE, &w.0).await;
    let cmds = f.mock.wait_commands(8).await;
    let fx = LightingMode::Effect {
        effect: "breathing".into(),
        params: EffectParams {
            speed: 80,
            brightness: 60,
            colors: vec![Rgb::new(255, 0, 0)],
            reverse: false,
        },
    };
    assert_eq!(
        cmds[6],
        Command::SetLighting {
            target: zone_cmd("p/x", "a"),
            mode: fx.clone(),
            ttl_secs: Some(0)
        }
    );

    // SAVEMODE persists in the user layer and releases the override
    c.send(0, packet_id::RGBCONTROLLER_SAVEMODE, &w.0).await;
    let cmds = f.mock.wait_commands(12).await;
    assert_eq!(
        cmds[8],
        Command::SetLighting {
            target: zone_cmd("p/x", "a"),
            mode: fx,
            ttl_secs: None
        }
    );
    assert_eq!(
        cmds[10],
        Command::ClearOverrides {
            target: zone_cmd("p/x", "a")
        }
    );
    assert_eq!(
        cmds[11],
        Command::ClearOverrides {
            target: zone_cmd("p/x", "b")
        }
    );

    // SETCUSTOMMODE returns to Direct (override)
    c.send(0, packet_id::RGBCONTROLLER_SETCUSTOMMODE, &[]).await;
    let cmds = f.mock.wait_commands(14).await;
    assert!(matches!(
        &cmds[12],
        Command::SetLighting {
            mode: LightingMode::Direct { .. },
            ttl_secs: Some(0),
            ..
        }
    ));

    // ResizeZone is ignored gracefully, and malformed packets do not kill the connection
    let mut w = Writer::default();
    w.i32(0);
    w.i32(10);
    c.send(0, packet_id::RGBCONTROLLER_RESIZEZONE, &w.0).await;
    c.send(0, packet_id::RGBCONTROLLER_UPDATELEDS, &[1, 2])
        .await;
    assert_eq!(c.count().await, 1);
    let before = f.mock.commands().len();

    // disconnect: every touched zone is released, nothing else
    drop(c);
    let cmds = f.mock.wait_commands(before + 2).await;
    let mut cleared: Vec<_> = cmds[before..].to_vec();
    cleared.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(
        cleared,
        vec![
            Command::ClearOverrides {
                target: zone_cmd("p/x", "a")
            },
            Command::ClearOverrides {
                target: zone_cmd("p/x", "b")
            },
        ]
    );
    f.handle.stop().await;
}

fn write_mode_for_test(w: &mut Writer, m: &Mode) {
    // Independent of the server's writer: laid out from `GetModeDescriptionData` (version 4).
    w.u16(m.name.len() as u16 + 1);
    w.0.extend_from_slice(m.name.as_bytes());
    w.0.push(0);
    for v in [
        m.value,
        m.flags,
        m.speed_min,
        m.speed_max,
        m.brightness_min,
        m.brightness_max,
        m.colors_min,
        m.colors_max,
        m.speed,
        m.brightness,
        m.direction,
        m.color_mode,
    ] {
        w.u32(v);
    }
    w.u16(m.colors.len() as u16);
    for c in &m.colors {
        w.u32(*c);
    }
}

#[tokio::test]
async fn keep_last_colors_skips_release_and_clients_share_zones() {
    let f = start().await;
    f.keep_last
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut c = Client::connect(f.handle.local_addr).await;
    c.version(4).await;
    c.send(
        0,
        packet_id::RGBCONTROLLER_UPDATELEDS,
        &colors_payload(&[1, 2, 3, 4, 5]),
    )
    .await;
    f.mock.wait_commands(2).await;
    drop(c);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        f.mock.commands().len(),
        2,
        "colors stay when keep_last_colors is on"
    );
    for _ in 0..100 {
        if f.clients.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(f.clients.lock().unwrap().is_empty());

    // with release on, a zone another client still drives is left alone
    f.keep_last
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let mut a = Client::connect(f.handle.local_addr).await;
    let mut b = Client::connect(f.handle.local_addr).await;
    a.version(4).await;
    b.version(4).await;
    a.send(
        0,
        packet_id::RGBCONTROLLER_UPDATELEDS,
        &colors_payload(&[1, 2, 3, 4, 5]),
    )
    .await;
    b.send(
        0,
        packet_id::RGBCONTROLLER_UPDATELEDS,
        &colors_payload(&[1, 2, 3, 4, 5]),
    )
    .await;
    f.mock.wait_commands(6).await;
    drop(a);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.mock.commands().len(), 6, "b still owns the zones");
    drop(b);
    f.mock.wait_commands(8).await;
    f.handle.stop().await;
}

#[tokio::test]
async fn device_list_updated_is_pushed_and_profiles_work() {
    let f = start().await;
    let mut c = Client::connect(f.handle.local_addr).await;
    assert_eq!(c.version(4).await, 4);
    assert_eq!(c.count().await, 1);

    f.mock
        .tx
        .send(Event::DeviceAdded(snapshot(
            "p/y",
            json!([{"id": "z", "name": "Z", "led_count": 1}]),
        )))
        .unwrap();
    let (h, p) = c.recv().await;
    assert_eq!((h.pkt_id, p.len()), (packet_id::DEVICE_LIST_UPDATED, 0));
    assert_eq!(c.count().await, 2);

    // a state change without a shape change is not announced; removal is
    f.mock
        .tx
        .send(Event::StateChanged(snapshot(
            "p/y",
            json!([{"id": "z", "name": "Z", "led_count": 1}]),
        )))
        .unwrap();
    f.mock
        .tx
        .send(Event::DeviceRemoved {
            id: DeviceId("p/y".into()),
        })
        .unwrap();
    let (h, _) = c.recv().await;
    assert_eq!(h.pkt_id, packet_id::DEVICE_LIST_UPDATED);
    assert_eq!(c.count().await, 1);

    // a zone resize does change the shape
    f.mock
        .tx
        .send(Event::StateChanged(snapshot(
            "p/x",
            json!([{"id": "a", "name": "Ch A", "led_count": 9}]),
        )))
        .unwrap();
    let (h, _) = c.recv().await;
    assert_eq!(h.pkt_id, packet_id::DEVICE_LIST_UPDATED);
    assert_eq!(c.controller(0, 4).await.leds.len(), 9);

    // profiles: list then load by name
    c.send(0, packet_id::PROFILEMANAGER_GET_PROFILE_LIST, &[])
        .await;
    let (h, p) = c.recv().await;
    assert_eq!(h.pkt_id, packet_id::PROFILEMANAGER_GET_PROFILE_LIST);
    let mut r = Reader::new(&p);
    assert_eq!(r.u32().unwrap() as usize, p.len());
    assert_eq!(r.u16().unwrap(), 1);
    assert_eq!(r.string().unwrap(), "Night");
    c.send(0, packet_id::PROFILEMANAGER_LOAD_PROFILE, b"Night\0")
        .await;
    c.send(0, packet_id::PROFILEMANAGER_LOAD_PROFILE, b"Nope\0")
        .await;
    assert_eq!(c.count().await, 1);
    assert_eq!(*f.profiles.0.lock().unwrap(), vec!["id-1".to_string()]);
    f.handle.stop().await;
}

#[tokio::test]
async fn bad_magic_closes_the_connection_and_stop_releases_colors() {
    let f = start().await;
    let mut bad = Client::connect(f.handle.local_addr).await;
    bad.0.write_all(b"XXXX0123456789ab").await.unwrap();
    let mut buf = [0u8; 1];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), bad.0.read(&mut buf))
            .await
            .unwrap()
            .unwrap(),
        0
    );

    let mut c = Client::connect(f.handle.local_addr).await;
    c.send(
        0,
        packet_id::RGBCONTROLLER_UPDATELEDS,
        &colors_payload(&[1, 2, 3, 4, 5]),
    )
    .await;
    f.mock.wait_commands(2).await;
    f.handle.stop().await;
    let cmds = f.mock.commands();
    assert_eq!(
        cmds.len(),
        4,
        "stopping the server releases what clients set: {cmds:?}"
    );
}
