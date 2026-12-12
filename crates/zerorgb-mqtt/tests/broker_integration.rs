use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rumqttc::{AsyncClient, Event as MqttEvent, Incoming, MqttOptions, QoS};
use rumqttd::{Broker, Config as BrokerConfig, ConnectionSettings, RouterConfig, ServerSettings};
use tokio::sync::broadcast;
use zerorgb_api::{ApiError, Command, ControlPlane, Event, Origin, Query, Response};
use zerorgb_core::device::DeviceId;
use zerorgb_core::driver::{DeviceDriver, LightingFrame};
use zerorgb_core::lighting::LightingMode;
use zerorgb_core::Rgb;
use zerorgb_mqtt::{
    test_connection, BuiltinBrokerConfig, DiscoveredMqttLight, DiscoverySource, DriverHost,
    MqttConfig, MqttLightConfig, MqttLightPreset, MqttManagerHandle, MqttMode, MqttStatus,
};

struct MockControlPlane {
    executed: Mutex<Vec<(Command, Origin)>>,
    tx: broadcast::Sender<Event>,
}

impl MockControlPlane {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(32);
        Self {
            executed: Mutex::new(Vec::new()),
            tx,
        }
    }

    fn take_executed(&self) -> Vec<(Command, Origin)> {
        std::mem::take(&mut *self.executed.lock().unwrap())
    }
}

impl ControlPlane for MockControlPlane {
    fn execute(&self, cmd: Command, origin: Origin) -> Result<(), ApiError> {
        self.executed.lock().unwrap().push((cmd, origin));
        Ok(())
    }

    fn query(&self, q: Query) -> Result<Response, ApiError> {
        match q {
            Query::Devices => Ok(Response::Devices(Vec::new())),
            Query::Effects => Ok(Response::Effects(Vec::new())),
            Query::Plugins => Ok(Response::Plugins(Vec::new())),
            Query::Sensors => Ok(Response::Sensors(Vec::new())),
            Query::Status => Ok(Response::Status(zerorgb_api::StatusInfo {
                version: "0.1.0".into(),
                uptime_secs: 0,
                device_count: 0,
                plugin_count: 0,
                plugin_dirs: Vec::new(),
            })),
        }
    }

    fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }
}

struct MockDriverHost {
    drivers: Mutex<HashMap<DeviceId, Box<dyn DeviceDriver>>>,
}

impl MockDriverHost {
    fn new() -> Self {
        Self {
            drivers: Mutex::new(HashMap::new()),
        }
    }
}

impl DriverHost for MockDriverHost {
    fn register_driver(&self, driver: Box<dyn DeviceDriver>) {
        let id = driver.info().id.clone();
        self.drivers.lock().unwrap().insert(id, driver);
    }

    fn unregister_driver(&self, id: &DeviceId) {
        self.drivers.lock().unwrap().remove(id);
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn start_in_process_broker() -> u16 {
    let port = free_port();
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let mut v4 = HashMap::new();
    v4.insert(
        "v4-1".to_owned(),
        ServerSettings {
            name: "v4-1".to_owned(),
            listen: addr,
            tls: None,
            next_connection_delay_ms: 1,
            connections: ConnectionSettings {
                connection_timeout_ms: 5000,
                max_payload_size: 1024 * 1024,
                max_inflight_count: 100,
                auth: None,
                external_auth: None,
                dynamic_filters: false,
            },
        },
    );
    let config = BrokerConfig {
        id: 0,
        router: RouterConfig {
            max_connections: 100,
            max_outgoing_packet_count: 200,
            max_segment_size: 1024 * 1024,
            max_segment_count: 10,
            ..Default::default()
        },
        v4: Some(v4),
        ..Default::default()
    };
    let mut broker = Broker::new(config);
    std::thread::spawn(move || {
        let _ = broker.start();
    });
    // Give the listener a brief moment to bind.
    std::thread::sleep(Duration::from_millis(100));
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_to_end_broker_lights_rate_limit_readback_and_discovery() {
    let port = start_in_process_broker();

    let base_cfg = MqttConfig {
        enabled: true,
        host: "127.0.0.1".into(),
        port,
        client_id: "zerorgb_test".into(),
        lights: vec![
            MqttLightConfig {
                id: "bulb1".into(),
                name: "Bulb 1".into(),
                enabled: true,
                preset: MqttLightPreset::HaJson,
                command_topic: "z2m/bulb1/set".into(),
                state_topic: Some("z2m/bulb1".into()),
                payload_template: None,
                max_hz: 10,
                effects: Vec::new(),
                brightness_scale: None,
            },
            MqttLightConfig {
                id: "wled1".into(),
                name: "WLED Strip".into(),
                enabled: true,
                preset: MqttLightPreset::Wled,
                command_topic: "wled/strip/api".into(),
                state_topic: None,
                payload_template: None,
                max_hz: 5,
                effects: Vec::new(),
                brightness_scale: None,
            },
        ],
        ..Default::default()
    };

    // 1. Test connection succeeds against running broker and fails against closed port.
    test_connection(base_cfg.clone()).await.unwrap();
    let mut bad_cfg = base_cfg.clone();
    bad_cfg.port = free_port();
    assert!(test_connection(bad_cfg).await.is_err());

    // 2. Connect an observer client to inspect outbound commands and inject discovery/state.
    let mut obs_opts = MqttOptions::new("observer", "127.0.0.1", port);
    obs_opts.set_keep_alive(Duration::from_secs(10));
    let (obs, mut obs_loop) = AsyncClient::new(obs_opts, 64);
    let (obs_tx, mut obs_rx) = tokio::sync::mpsc::unbounded_channel::<(String, Vec<u8>)>();
    tokio::spawn(async move {
        loop {
            match obs_loop.poll().await {
                Ok(MqttEvent::Incoming(Incoming::Publish(p))) => {
                    let _ = obs_tx.send((p.topic, p.payload.to_vec()));
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
    obs.subscribe("z2m/bulb1/set", QoS::AtLeastOnce)
        .await
        .unwrap();
    obs.subscribe("wled/strip/api", QoS::AtLeastOnce)
        .await
        .unwrap();

    // 3. Start manager.
    let cp = Arc::new(MockControlPlane::new());
    let host = Arc::new(MockDriverHost::new());
    let mgr = MqttManagerHandle::start(base_cfg, cp.clone(), host.clone(), None, None);

    // Wait for Connected.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while mgr.status() != MqttStatus::Connected {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for Connected"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Drivers are registered.
    assert_eq!(host.drivers.lock().unwrap().len(), 2);

    // 4. Static mode command on bulb1 publishes to z2m/bulb1/set.
    {
        let mut drivers = host.drivers.lock().unwrap();
        let drv = drivers
            .get_mut(&DeviceId::new("mqtt_light", "bulb1"))
            .unwrap();
        assert!(drv
            .apply_hardware_mode(
                "main",
                &LightingMode::Static {
                    color: Rgb::new(255, 64, 0)
                }
            )
            .unwrap());
    }
    let (topic, payload) = tokio::time::timeout(Duration::from_secs(3), obs_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(topic, "z2m/bulb1/set");
    let v: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(v["state"], "ON");
    assert_eq!(v["color"]["r"], 255);

    // 5. Rapid render frames on wled1 (max_hz = 5 -> >=200ms spacing) are coalesced/rate-limited.
    {
        let mut drivers = host.drivers.lock().unwrap();
        let drv = drivers
            .get_mut(&DeviceId::new("mqtt_light", "wled1"))
            .unwrap();
        for i in 1..=6u8 {
            let mut zones = HashMap::new();
            zones.insert("main".to_owned(), vec![Rgb::new(i * 30, 0, 255)]);
            drv.render(&LightingFrame { zones }).unwrap();
        }
    }
    let mut wled_msgs = Vec::new();
    let collect_until = tokio::time::Instant::now() + Duration::from_millis(350);
    while let Ok(Some((t, p))) = tokio::time::timeout_at(collect_until, obs_rx.recv()).await {
        if t == "wled/strip/api" {
            wled_msgs.push(p);
        }
    }
    assert_eq!(
        wled_msgs.len(),
        2,
        "6 instant frames at 5Hz should coalesce into initial + 1 flushed"
    );
    let last_wled: serde_json::Value = serde_json::from_slice(wled_msgs.last().unwrap()).unwrap();
    assert_eq!(last_wled["seg"][0]["col"][0][0], 180);

    // 6. External state read-back updates ControlPlane with Origin::Mqtt.
    obs.publish(
        "z2m/bulb1",
        QoS::AtLeastOnce,
        false,
        br#"{"state":"ON","brightness":255,"color":{"r":0,"g":128,"b":255}}"#.to_vec(),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let exec = cp.take_executed();
    assert!(exec.iter().any(|(cmd, origin)| {
        *origin == Origin::Mqtt
            && matches!(
                cmd,
                Command::SetLighting {
                    mode: LightingMode::Static { color },
                    ..
                } if *color == Rgb::new(0, 128, 255)
            )
    }));

    // 7. Native discovery on broker populates discovered_lights() without auto-adding drivers.
    obs.publish(
        "zigbee2mqtt/bridge/devices",
        QoS::AtLeastOnce,
        true,
        br#"[{"friendly_name":"Ceiling","type":"Router","supported":true,"definition":{"exposes":[{"type":"light","features":[{"type":"composite","name":"color_xy"}]}]}}]"#.to_vec(),
    )
    .await
    .unwrap();
    obs.publish(
        "tasmota/discovery/AABB1122/config",
        QoS::AtLeastOnce,
        true,
        br#"{"dn":"Bed Strip","t":"tasmota_bed","ft":"%prefix%/%topic%/","tp":["cmnd","stat","tele"],"lt_st":3}"#.to_vec(),
    )
    .await
    .unwrap();
    obs.publish(
        "wled/corner/status",
        QoS::AtLeastOnce,
        true,
        b"online".to_vec(),
    )
    .await
    .unwrap();
    obs.publish(
        "homeassistant/light/esphome_desk/rgb/config",
        QoS::AtLeastOnce,
        true,
        br#"{"name":"ESP Desk","schema":"json","command_topic":"esp/desk/set","supported_color_modes":["rgb"]}"#.to_vec(),
    )
    .await
    .unwrap();

    let wait_disc = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut found: Vec<DiscoveredMqttLight> = Vec::new();
    while tokio::time::Instant::now() < wait_disc {
        found = mgr.discovered_lights();
        if found.len() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(found
        .iter()
        .any(|d| d.source == DiscoverySource::Zigbee2mqtt && d.name == "Ceiling"));
    assert!(found
        .iter()
        .any(|d| d.source == DiscoverySource::Tasmota && d.name == "Bed Strip"));
    assert!(found.iter().any(|d| d.source == DiscoverySource::WledMqtt));
    assert!(found
        .iter()
        .any(|d| d.source == DiscoverySource::MqttDiscovery && d.name == "ESP Desk"));
    // Auto-discovery must NOT auto-add drivers.
    assert_eq!(host.drivers.lock().unwrap().len(), 2);

    mgr.shutdown();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(host.drivers.lock().unwrap().len(), 0);
}

const PCDOCK_CONFIG: &str = r#"{"name":"PC Dock Monitor Stand Light","unique_id":"pcdock_monitor_stand_light","schema":"json","cmd_t":"homeassistant/light/AABBCC/set","stat_t":"homeassistant/light/AABBCC/state","optimistic":false,"brightness":true,"supported_color_modes":["rgb"],"effect":true,"effect_list":["固定色","場景 1","場景 2"],"device":{"identifiers":["AABBCC"],"name":"PC Dock Monitor Stand","model":"L7171","manufacturer":"PCDock"}}"#;

/// Built-in broker: a device publishes a retained 3-level (no node_id) discovery config; zerorgb
/// discovers it and commands it (color + the device's own effect) through the same broker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn builtin_broker_discovers_three_level_device_and_commands_it() {
    zerorgb_mqtt::broker::set_launcher(zerorgb_mqtt::broker::Launcher {
        program: env!("CARGO_BIN_EXE_zerorgb-mqtt-broker").into(),
        args: vec![],
    });
    let port = free_port();
    let cfg = MqttConfig {
        enabled: true,
        mode: MqttMode::BuiltIn,
        builtin: BuiltinBrokerConfig {
            enabled: true,
            port,
            lan: false,
            username: "zerorgb".into(),
            password: None,
        },
        client_id: "zerorgb_builtin_test".into(),
        ..Default::default()
    }
    .normalized_and_validated()
    .unwrap();
    let password = cfg
        .builtin
        .password
        .clone()
        .expect("password generated on first enable");
    assert_eq!(password.len(), 20);

    let cp = Arc::new(MockControlPlane::new());
    let host = Arc::new(MockDriverHost::new());
    let mgr = MqttManagerHandle::start(cfg.clone(), cp.clone(), host.clone(), None, None);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while mgr.status() != MqttStatus::Connected {
        assert!(
            tokio::time::Instant::now() < deadline,
            "zerorgb did not connect to its own broker"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(mgr.broker_status().listening);

    // Wrong credentials are refused.
    let mut bad = MqttOptions::new("intruder", "127.0.0.1", port);
    bad.set_credentials("zerorgb", "wrong");
    let (_c, mut bad_loop) = AsyncClient::new(bad, 8);
    let refused = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match bad_loop.poll().await {
                Ok(MqttEvent::Incoming(Incoming::ConnAck(a))) => {
                    return a.code != rumqttc::ConnectReturnCode::Success
                }
                Ok(_) => {}
                Err(_) => return true,
            }
        }
    })
    .await
    .unwrap();
    assert!(refused, "bad credentials must not be accepted");

    // The "ESP32": connects with the generated credentials, publishes retained discovery.
    let mut dev_opts = MqttOptions::new("pcdock_AABBCC", "127.0.0.1", port);
    dev_opts.set_credentials("zerorgb", &password);
    dev_opts.set_keep_alive(Duration::from_secs(10));
    let (dev, mut dev_loop) = AsyncClient::new(dev_opts, 64);
    let (dev_tx, mut dev_rx) = tokio::sync::mpsc::unbounded_channel::<(String, Vec<u8>)>();
    tokio::spawn(async move {
        loop {
            match dev_loop.poll().await {
                Ok(MqttEvent::Incoming(Incoming::Publish(p))) => {
                    let _ = dev_tx.send((p.topic, p.payload.to_vec()));
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
    dev.subscribe("homeassistant/light/AABBCC/set", QoS::AtLeastOnce)
        .await
        .unwrap();
    dev.publish(
        "homeassistant/light/AABBCC/config",
        QoS::AtLeastOnce,
        true,
        PCDOCK_CONFIG.as_bytes().to_vec(),
    )
    .await
    .unwrap();

    let wait = tokio::time::Instant::now() + Duration::from_secs(5);
    let found = loop {
        if let Some(d) = mgr
            .discovered_lights()
            .into_iter()
            .find(|d| d.source == DiscoverySource::MqttDiscovery)
        {
            break d;
        }
        assert!(
            tokio::time::Instant::now() < wait,
            "3-level discovery topic was not discovered"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(found.name, "PC Dock Monitor Stand Light");
    assert_eq!(found.command_topic, "homeassistant/light/AABBCC/set");
    assert_eq!(found.effects, vec!["固定色", "場景 1", "場景 2"]);

    // Connected clients are reported (the device, not zerorgb itself).
    let st = mgr.broker_status();
    assert_eq!(st.port, Some(port));
    assert!(
        st.clients.iter().any(|c| c.client_id == "pcdock_AABBCC"),
        "{st:?}"
    );
    assert!(st
        .clients
        .iter()
        .all(|c| c.client_id != "zerorgb_builtin_test"));

    // Add it as a light and drive it: color, then the device's own effect.
    let mut with_light = cfg.clone();
    with_light.lights.push(MqttLightConfig {
        id: found.id.clone(),
        name: found.name.clone(),
        enabled: true,
        preset: found.preset,
        command_topic: found.command_topic.clone(),
        state_topic: found.state_topic.clone(),
        payload_template: None,
        max_hz: 10,
        effects: found.effects.clone(),
        brightness_scale: found.brightness_scale,
    });
    mgr.update_config(with_light);
    let id = DeviceId::new("mqtt_light", &found.id);
    let wait = tokio::time::Instant::now() + Duration::from_secs(3);
    while !host.drivers.lock().unwrap().contains_key(&id) {
        assert!(tokio::time::Instant::now() < wait, "driver not registered");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    {
        let drivers = host.drivers.lock().unwrap();
        let zone = &drivers[&id].info().zones[0];
        assert_eq!(zone.hardware_effects.len(), 3);
        assert_eq!(zone.hardware_effects[1].id, "hw:場景 1");
    }
    // Let the subscribe on the device side settle before commanding.
    tokio::time::sleep(Duration::from_millis(200)).await;
    {
        let mut drivers = host.drivers.lock().unwrap();
        let drv = drivers.get_mut(&id).unwrap();
        assert!(drv
            .apply_hardware_mode(
                "main",
                &LightingMode::Static {
                    color: Rgb::new(255, 0, 0)
                }
            )
            .unwrap());
    }
    let (topic, payload) = tokio::time::timeout(Duration::from_secs(3), dev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(topic, "homeassistant/light/AABBCC/set");
    let v: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(v["state"], "ON");
    assert_eq!(v["color"]["r"], 255);
    {
        let mut drivers = host.drivers.lock().unwrap();
        let drv = drivers.get_mut(&id).unwrap();
        let effect = LightingMode::Effect {
            effect: "hw:場景 1".into(),
            params: Default::default(),
        };
        assert!(drv.apply_hardware_mode("main", &effect).unwrap());
        let bogus = LightingMode::Effect {
            effect: "hw:nope".into(),
            params: Default::default(),
        };
        assert!(drv.apply_hardware_mode("main", &bogus).is_err());
    }
    let (_, payload) = tokio::time::timeout(Duration::from_secs(3), dev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(v["effect"], "場景 1");

    // Disconnecting the client keeps the built-in broker running; disabling builtin stops it.
    let mut off = cfg.clone();
    off.enabled = false;
    mgr.update_config(off.clone());
    assert!(mgr.broker_status().listening, "{:?}", mgr.broker_status());
    off.builtin.enabled = false;
    mgr.update_config(off);
    assert!(!mgr.broker_status().listening);
    mgr.shutdown();
}
