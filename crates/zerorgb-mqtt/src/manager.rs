use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rumqttc::{
    AsyncClient, Event as MqttEvent, Incoming, MqttOptions, QoS, SubscribeFilter, Transport,
};
use tokio::sync::{mpsc, watch};
use zerorgb_api::{Command, ControlPlane, Origin, Query, Response, Target};
use zerorgb_core::device::DeviceId;
use zerorgb_core::lighting::LightingMode;

use crate::broker::{self, BrokerStatus};
use crate::config::{DiscoveredMqttLight, MqttConfig, MqttLightConfig, MqttStatus};
use crate::discovery::{
    parse_tasmota_discovery, parse_wled_status, parse_zigbee2mqtt_devices, scan_wled_mdns,
    try_parse_mqtt_discovery_light,
};
use crate::driver::{DriverHost, DriverOutbound, MqttLightDriver, MQTT_LIGHT_PLUGIN_ID};
use crate::presets::{decode_light_report, encode_effect_command, encode_light_command};
use crate::rate_limit::{LightOutput, RateLimitedLight};
use crate::readback::ReadBackTrack;
use crate::tls::build_tls_config;

const BACKOFF_INITIAL: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
const TEST_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MDNS_SCAN_TIMEOUT: Duration = Duration::from_secs(2);

pub type StatusCallback = Arc<dyn Fn(MqttStatus) + Send + Sync>;
pub type DiscoveredCallback = Arc<dyn Fn(Vec<DiscoveredMqttLight>) + Send + Sync>;

struct LightRuntimeState {
    cfg: MqttLightConfig,
    limiter: RateLimitedLight,
    was_off: bool,
    externally_synced: Option<LightOutput>,
    /// Effect applied from a device report (the driver command it causes is not re-published).
    externally_effect: Option<String>,
    track: ReadBackTrack,
}

enum ManagerCmd {
    UpdateConfig(Box<MqttConfig>),
    TriggerMdnsScan,
    /// Re-request retained discovery messages on the live connection (plus mDNS).
    Rescan,
    Shutdown,
}

/// Handle used by the app (Tauri) to manage the MQTT light bridge lifecycle.
#[derive(Clone)]
pub struct MqttManagerHandle {
    cmd_tx: mpsc::UnboundedSender<ManagerCmd>,
    status: Arc<Mutex<MqttStatus>>,
    discovered: Arc<Mutex<Vec<DiscoveredMqttLight>>>,
    own_client_id: Arc<Mutex<String>>,
    /// Topic filters the live connection is subscribed to (for the scan hint in the UI).
    topics: Arc<Mutex<Vec<String>>>,
}

/// Normalize `config`, bring the built-in broker up/down to match, and return the configuration
/// the MQTT client should use. If the built-in broker cannot start (e.g. port taken) the client
/// is kept disabled and the error is available from [`broker::status`].
fn prepare_config(config: MqttConfig) -> MqttConfig {
    let cfg = config
        .migrated()
        .normalized_and_validated()
        .unwrap_or_default();
    let mut client_cfg = cfg.effective();
    if cfg.builtin.enabled {
        if let Err(e) = broker::start(&cfg.builtin) {
            tracing::warn!("built-in MQTT broker: {e}");
            if cfg.is_builtin() {
                client_cfg.enabled = false;
            }
        }
    } else {
        broker::stop();
        if cfg.is_builtin() {
            client_cfg.enabled = false;
        }
    }
    client_cfg
}

impl MqttManagerHandle {
    pub fn start(
        initial_config: MqttConfig,
        control_plane: Arc<dyn ControlPlane>,
        driver_host: Arc<dyn DriverHost>,
        on_status: Option<StatusCallback>,
        on_discovered: Option<DiscoveredCallback>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let initial_config = prepare_config(initial_config);
        let own_client_id = Arc::new(Mutex::new(initial_config.clean_client_id()));
        let status = Arc::new(Mutex::new(MqttStatus::Disconnected));
        let discovered = Arc::new(Mutex::new(Vec::new()));
        let topics = Arc::new(Mutex::new(Vec::new()));

        let status_ref = Arc::clone(&status);
        let disc_ref = Arc::clone(&discovered);
        let topics_ref = Arc::clone(&topics);
        tokio::spawn(run_manager(
            initial_config,
            cmd_rx,
            control_plane,
            driver_host,
            status_ref,
            disc_ref,
            topics_ref,
            on_status,
            on_discovered,
        ));

        Self {
            cmd_tx,
            status,
            discovered,
            own_client_id,
            topics,
        }
    }

    pub fn update_config(&self, config: MqttConfig) {
        let config = prepare_config(config);
        *self.own_client_id.lock().unwrap_or_else(|e| e.into_inner()) = config.clean_client_id();
        let _ = self.cmd_tx.send(ManagerCmd::UpdateConfig(Box::new(config)));
    }

    /// State of the built-in broker (connected devices, bind errors).
    pub fn broker_status(&self) -> BrokerStatus {
        let own = self
            .own_client_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        broker::status(&own)
    }

    /// Call `cb` with a fresh [`BrokerStatus`] whenever the built-in broker's state or client list
    /// changes (live updates for the UI).
    pub fn on_broker_change(&self, cb: Arc<dyn Fn(BrokerStatus) + Send + Sync>) {
        let handle = self.clone();
        broker::set_on_change(Some(Arc::new(move || cb(handle.broker_status()))));
    }

    /// Ask the live connection to re-deliver retained discovery messages (and scan mDNS).
    pub fn rescan(&self) {
        let _ = self.cmd_tx.send(ManagerCmd::Rescan);
    }

    /// Topic filters currently subscribed on the broker connection.
    pub fn subscribed_topics(&self) -> Vec<String> {
        self.topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn scan_mdns(&self) {
        let _ = self.cmd_tx.send(ManagerCmd::TriggerMdnsScan);
    }

    pub fn status(&self) -> MqttStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn discovered_lights(&self) -> Vec<DiscoveredMqttLight> {
        self.discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(ManagerCmd::Shutdown);
    }
}

fn build_mqtt_options(cfg: &MqttConfig, suffix: &str) -> Result<MqttOptions, String> {
    let host = cfg.host.trim();
    if host.is_empty() {
        return Err("MQTT broker host is empty".into());
    }
    let client_id = if suffix.is_empty() {
        cfg.clean_client_id()
    } else {
        format!("{}_{suffix}", cfg.clean_client_id())
    };
    let mut opts = MqttOptions::new(client_id, host, cfg.port);
    opts.set_keep_alive(Duration::from_secs(30));
    opts.set_clean_session(true);
    if let Some(user) = cfg.username.as_deref().filter(|s| !s.is_empty()) {
        opts.set_credentials(user, cfg.password.as_deref().unwrap_or(""));
    }
    if cfg.tls {
        let tls_cfg = build_tls_config(cfg.tls_allow_self_signed)?;
        opts.set_transport(Transport::Tls(tls_cfg));
    }
    Ok(opts)
}

/// Test broker connectivity with a 5-second timeout without affecting the active session.
pub async fn test_connection(config: MqttConfig) -> Result<(), String> {
    let cfg = config.normalized_and_validated()?.effective();
    if cfg.host.is_empty() {
        return Err("MQTT broker host is required".into());
    }
    let opts = build_mqtt_options(&cfg, "test")?;
    let (client, mut eventloop) = AsyncClient::new(opts, 8);
    let res = tokio::time::timeout(TEST_CONNECT_TIMEOUT, async {
        loop {
            match eventloop.poll().await {
                Ok(MqttEvent::Incoming(Incoming::ConnAck(ack))) => {
                    if ack.code == rumqttc::ConnectReturnCode::Success {
                        return Ok(());
                    }
                    return Err(format!("Broker rejected connection: {:?}", ack.code));
                }
                Ok(_) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    })
    .await;
    let _ = client.disconnect().await;
    match res {
        Ok(r) => r,
        Err(_) => Err("Connection timed out after 5s".into()),
    }
}

fn set_status(slot: &Arc<Mutex<MqttStatus>>, cb: &Option<StatusCallback>, next: MqttStatus) {
    {
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        if *guard == next {
            return;
        }
        *guard = next.clone();
    }
    match &next {
        MqttStatus::Error { message } => tracing::info!("MQTT status: error: {message}"),
        other => tracing::info!("MQTT status: {other:?}"),
    }
    if let Some(cb) = cb {
        cb(next);
    }
}

fn publish_discovered(
    slot: &Arc<Mutex<Vec<DiscoveredMqttLight>>>,
    cb: &Option<DiscoveredCallback>,
    map: &BTreeMap<String, DiscoveredMqttLight>,
) {
    let list: Vec<DiscoveredMqttLight> = map.values().cloned().collect();
    {
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = list.clone();
    }
    if let Some(cb) = cb {
        cb(list);
    }
}

fn sync_drivers(
    old_lights: &[MqttLightConfig],
    new_lights: &[MqttLightConfig],
    enabled: bool,
    driver_host: &dyn DriverHost,
    out_tx: &mpsc::UnboundedSender<DriverOutbound>,
    states: &mut HashMap<String, LightRuntimeState>,
) {
    let target_lights: Vec<&MqttLightConfig> = if enabled {
        new_lights.iter().filter(|l| l.enabled).collect()
    } else {
        Vec::new()
    };
    let old_by_id: HashMap<&str, &MqttLightConfig> =
        old_lights.iter().map(|l| (l.id.as_str(), l)).collect();
    let new_by_id: HashMap<&str, &MqttLightConfig> =
        target_lights.iter().map(|l| (l.id.as_str(), *l)).collect();

    for old in old_lights {
        let changed = new_by_id.get(old.id.as_str()).is_none_or(|n| *n != old);
        if changed {
            driver_host.unregister_driver(&DeviceId::new(MQTT_LIGHT_PLUGIN_ID, &old.id));
            states.remove(&old.id);
        }
    }

    for &new in &target_lights {
        let needs_add = old_by_id.get(new.id.as_str()).is_none_or(|o| *o != new)
            || !states.contains_key(&new.id);
        if needs_add {
            states.insert(
                new.id.clone(),
                LightRuntimeState {
                    cfg: new.clone(),
                    limiter: RateLimitedLight::new(new.effective_max_hz()),
                    was_off: false,
                    externally_synced: None,
                    externally_effect: None,
                    track: ReadBackTrack::default(),
                },
            );
            driver_host.register_driver(Box::new(MqttLightDriver::new(new, out_tx.clone())));
        }
    }
}

fn ensure_missing_drivers_registered(
    cfg: &MqttConfig,
    control_plane: &dyn ControlPlane,
    driver_host: &dyn DriverHost,
    out_tx: &mpsc::UnboundedSender<DriverOutbound>,
    states: &mut HashMap<String, LightRuntimeState>,
) {
    if !cfg.enabled {
        return;
    }
    let existing: HashSet<DeviceId> = match control_plane.query(Query::Devices) {
        Ok(Response::Devices(devs)) => devs.into_iter().map(|d| d.info.id).collect(),
        _ => HashSet::new(),
    };
    for light in cfg.lights.iter().filter(|l| l.enabled) {
        let dev_id = DeviceId::new(MQTT_LIGHT_PLUGIN_ID, &light.id);
        if !existing.contains(&dev_id) {
            states
                .entry(light.id.clone())
                .or_insert_with(|| LightRuntimeState {
                    cfg: light.clone(),
                    limiter: RateLimitedLight::new(light.effective_max_hz()),
                    was_off: false,
                    externally_synced: None,
                    externally_effect: None,
                    track: ReadBackTrack::default(),
                });
            driver_host.register_driver(Box::new(MqttLightDriver::new(light, out_tx.clone())));
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_manager(
    initial_config: MqttConfig,
    mut cmd_rx: mpsc::UnboundedReceiver<ManagerCmd>,
    control_plane: Arc<dyn ControlPlane>,
    driver_host: Arc<dyn DriverHost>,
    status_slot: Arc<Mutex<MqttStatus>>,
    disc_slot: Arc<Mutex<Vec<DiscoveredMqttLight>>>,
    topics_slot: Arc<Mutex<Vec<String>>>,
    on_status: Option<StatusCallback>,
    on_discovered: Option<DiscoveredCallback>,
) {
    let mut active_cfg = initial_config
        .normalized_and_validated()
        .unwrap_or_default();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<DriverOutbound>();
    let mut light_states: HashMap<String, LightRuntimeState> = HashMap::new();
    let mut discovered_map: BTreeMap<String, DiscoveredMqttLight> = BTreeMap::new();
    let (mdns_tx, mut mdns_rx) = mpsc::unbounded_channel::<Vec<DiscoveredMqttLight>>();

    if active_cfg.enabled {
        sync_drivers(
            &[],
            &active_cfg.lights,
            true,
            driver_host.as_ref(),
            &out_tx,
            &mut light_states,
        );
    }

    loop {
        if !active_cfg.enabled || active_cfg.host.is_empty() {
            set_status(&status_slot, &on_status, MqttStatus::Disconnected);
            loop {
                tokio::select! {
                    Some(cmd) = cmd_rx.recv() => match cmd {
                        ManagerCmd::Shutdown => {
                            sync_drivers(&active_cfg.lights, &[], false, driver_host.as_ref(), &out_tx, &mut light_states);
                            return;
                        }
                        ManagerCmd::UpdateConfig(next) => {
                            let next = (*next).normalized_and_validated().unwrap_or_default();
                            sync_drivers(&active_cfg.lights, &next.lights, next.enabled, driver_host.as_ref(), &out_tx, &mut light_states);
                            active_cfg = next;
                            if active_cfg.enabled && !active_cfg.host.is_empty() {
                                break;
                            }
                        }
                        ManagerCmd::TriggerMdnsScan | ManagerCmd::Rescan => {
                            spawn_mdns_scan(active_cfg.clean_wled_prefix().to_owned(), mdns_tx.clone());
                        }
                    },
                    Some(found) = mdns_rx.recv() => {
                        for item in found {
                            discovered_map.insert(item.command_topic.clone(), item);
                        }
                        publish_discovered(&disc_slot, &on_discovered, &discovered_map);
                    }
                    Some(_) = out_rx.recv() => {}
                    else => return,
                }
            }
        }

        // Connected/reconnecting session loop for current `active_cfg`.
        let mut backoff = BACKOFF_INITIAL;
        let mut attempt = 1u32;
        let mut last_error: Option<String> = None;

        'session: loop {
            set_status(
                &status_slot,
                &on_status,
                MqttStatus::Connecting {
                    attempt,
                    last_error: last_error.clone(),
                },
            );

            let opts = match build_mqtt_options(&active_cfg, "") {
                Ok(o) => o,
                Err(e) => {
                    set_status(&status_slot, &on_status, MqttStatus::Error { message: e });
                    // Wait for config change or shutdown.
                    loop {
                        match cmd_rx.recv().await {
                            Some(ManagerCmd::Shutdown) | None => {
                                sync_drivers(
                                    &active_cfg.lights,
                                    &[],
                                    false,
                                    driver_host.as_ref(),
                                    &out_tx,
                                    &mut light_states,
                                );
                                return;
                            }
                            Some(ManagerCmd::UpdateConfig(next)) => {
                                let next = (*next).normalized_and_validated().unwrap_or_default();
                                sync_drivers(
                                    &active_cfg.lights,
                                    &next.lights,
                                    next.enabled,
                                    driver_host.as_ref(),
                                    &out_tx,
                                    &mut light_states,
                                );
                                active_cfg = next;
                                break 'session;
                            }
                            Some(ManagerCmd::TriggerMdnsScan | ManagerCmd::Rescan) => {
                                spawn_mdns_scan(
                                    active_cfg.clean_wled_prefix().to_owned(),
                                    mdns_tx.clone(),
                                );
                            }
                        }
                    }
                }
            };

            let (client, mut eventloop) = AsyncClient::new(opts, 128);
            let (conn_stop_tx, mut conn_stop_rx) = watch::channel(false);
            let _ = conn_stop_tx;

            let mut connected = false;

            loop {
                let next_flush = light_states
                    .values()
                    .filter_map(|s| s.limiter.next_flush_at())
                    .min();
                let flush_sleep = async {
                    match next_flush {
                        Some(at) => {
                            tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await
                        }
                        None => std::future::pending::<()>().await,
                    }
                };

                tokio::select! {
                    poll_res = eventloop.poll() => {
                        match poll_res {
                            Ok(MqttEvent::Incoming(Incoming::ConnAck(ack))) => {
                                if ack.code != rumqttc::ConnectReturnCode::Success {
                                    let msg = format!("Broker rejected connection: {:?}", ack.code);
                                    last_error = Some(msg.clone());
                                    set_status(&status_slot, &on_status, MqttStatus::Error { message: msg });
                                    break;
                                }
                                connected = true;
                                backoff = BACKOFF_INITIAL;
                                attempt = 1;
                                last_error = None;
                                set_status(&status_slot, &on_status, MqttStatus::Connected);

                                ensure_missing_drivers_registered(
                                    &active_cfg,
                                    control_plane.as_ref(),
                                    driver_host.as_ref(),
                                    &out_tx,
                                    &mut light_states,
                                );

                                let subs = build_subscriptions(&active_cfg);
                                let topic_list = topics_of(&subs);
                                tracing::info!(
                                    "MQTT connected to {}:{}; subscribing to {}",
                                    active_cfg.host,
                                    active_cfg.port,
                                    topic_list.join(", ")
                                );
                                *topics_slot.lock().unwrap_or_else(|e| e.into_inner()) = topic_list;
                                if !subs.is_empty() {
                                    if let Err(e) = client.subscribe_many(subs).await {
                                        tracing::warn!("MQTT subscribe failed: {e}");
                                    }
                                }
                            }
                            Ok(MqttEvent::Incoming(Incoming::Publish(p))) => {
                                handle_incoming_publish(
                                    &active_cfg,
                                    &p.topic,
                                    &p.payload,
                                    control_plane.as_ref(),
                                    &mut light_states,
                                    &mut discovered_map,
                                    &disc_slot,
                                    &on_discovered,
                                );
                            }
                            Ok(_) => {}
                            Err(e) => {
                                let msg = e.to_string();
                                tracing::warn!("MQTT connection error ({}:{}): {msg}", active_cfg.host, active_cfg.port);
                                last_error = Some(msg.clone());
                                set_status(&status_slot, &on_status, MqttStatus::Error { message: msg });
                                break;
                            }
                        }
                    }
                    Some(msg) = out_rx.recv() => {
                        if let Some(st) = light_states.get_mut(&msg.light_id) {
                            if let Some(effect) = msg.effect.as_deref() {
                                st.externally_synced = None;
                                st.track.effect_sent(effect, Instant::now());
                                let from_device = st.externally_effect.take().as_deref() == Some(effect);
                                if connected && !from_device {
                                    for m in encode_effect_command(&st.cfg, effect) {
                                        if let Err(e) = client.publish(m.topic, QoS::AtLeastOnce, false, m.payload).await {
                                            tracing::debug!("MQTT effect publish failed for {}: {e}", st.cfg.id);
                                        }
                                    }
                                }
                            } else if st.externally_synced == Some(msg.output) {
                                st.externally_synced = None;
                                st.track.color_sent();
                                st.limiter.sync_external(msg.output);
                            } else {
                                st.externally_synced = None;
                                st.track.color_sent();
                                if let Some(out) = st.limiter.push(msg.output, Instant::now()) {
                                    if connected {
                                        publish_light_output(&client, st, out).await;
                                    }
                                }
                            }
                        }
                    }
                    _ = flush_sleep => {
                        let now = Instant::now();
                        for st in light_states.values_mut() {
                            if let Some(out) = st.limiter.flush(now) {
                                if connected {
                                    publish_light_output(&client, st, out).await;
                                }
                            }
                        }
                    }
                    Some(found) = mdns_rx.recv() => {
                        for item in found {
                            discovered_map.insert(item.command_topic.clone(), item);
                        }
                        publish_discovered(&disc_slot, &on_discovered, &discovered_map);
                    }
                    Some(cmd) = cmd_rx.recv() => match cmd {
                        ManagerCmd::Shutdown => {
                            let _ = client.disconnect().await;
                            sync_drivers(&active_cfg.lights, &[], false, driver_host.as_ref(), &out_tx, &mut light_states);
                            return;
                        }
                        ManagerCmd::UpdateConfig(next) => {
                            let next = (*next).normalized_and_validated().unwrap_or_default();
                            let reconnect_needed = broker_changed(&active_cfg, &next);
                            sync_drivers(&active_cfg.lights, &next.lights, next.enabled, driver_host.as_ref(), &out_tx, &mut light_states);
                            let old_subs: HashSet<String> = build_subscriptions(&active_cfg).into_iter().map(|f| f.path).collect();
                            active_cfg = next;
                            if reconnect_needed || !active_cfg.enabled {
                                let _ = client.disconnect().await;
                                break 'session;
                            }
                            *topics_slot.lock().unwrap_or_else(|e| e.into_inner()) = topics_of(&build_subscriptions(&active_cfg));
                            let new_subs: Vec<SubscribeFilter> = build_subscriptions(&active_cfg)
                                .into_iter()
                                .filter(|f| !old_subs.contains(&f.path))
                                .collect();
                            if connected && !new_subs.is_empty() {
                                let _ = client.subscribe_many(new_subs).await;
                            }
                        }
                        ManagerCmd::TriggerMdnsScan => {
                            spawn_mdns_scan(active_cfg.clean_wled_prefix().to_owned(), mdns_tx.clone());
                        }
                        ManagerCmd::Rescan => {
                            // Subscribing again makes the broker re-deliver retained discovery
                            // messages (HA / Tasmota configs, Zigbee2MQTT device list, WLED status).
                            let subs = build_subscriptions(&active_cfg);
                            tracing::info!("MQTT scan: re-subscribing to {}", topics_of(&subs).join(", "));
                            if connected && !subs.is_empty() {
                                if let Err(e) = client.subscribe_many(subs).await {
                                    tracing::warn!("MQTT re-subscribe failed: {e}");
                                }
                            }
                            spawn_mdns_scan(active_cfg.clean_wled_prefix().to_owned(), mdns_tx.clone());
                        }
                    },
                    _ = conn_stop_rx.changed() => break,
                }
            }

            // Exponential backoff before reconnecting, while remaining responsive to config changes / shutdown.
            attempt = attempt.saturating_add(1);
            let sleep = tokio::time::sleep(backoff);
            tokio::pin!(sleep);
            backoff = (backoff * 2).min(BACKOFF_MAX);

            loop {
                tokio::select! {
                    _ = &mut sleep => break,
                    Some(cmd) = cmd_rx.recv() => match cmd {
                        ManagerCmd::Shutdown => {
                            sync_drivers(&active_cfg.lights, &[], false, driver_host.as_ref(), &out_tx, &mut light_states);
                            return;
                        }
                        ManagerCmd::UpdateConfig(next) => {
                            let next = (*next).normalized_and_validated().unwrap_or_default();
                            sync_drivers(&active_cfg.lights, &next.lights, next.enabled, driver_host.as_ref(), &out_tx, &mut light_states);
                            active_cfg = next;
                            break 'session;
                        }
                        ManagerCmd::TriggerMdnsScan | ManagerCmd::Rescan => {
                            spawn_mdns_scan(active_cfg.clean_wled_prefix().to_owned(), mdns_tx.clone());
                        }
                    },
                    Some(found) = mdns_rx.recv() => {
                        for item in found {
                            discovered_map.insert(item.command_topic.clone(), item);
                        }
                        publish_discovered(&disc_slot, &on_discovered, &discovered_map);
                    }
                    Some(_) = out_rx.recv() => {}
                }
            }
        }
    }
}

fn topics_of(subs: &[SubscribeFilter]) -> Vec<String> {
    let mut v: Vec<String> = subs.iter().map(|f| f.path.clone()).collect();
    v.sort();
    v
}

fn broker_changed(a: &MqttConfig, b: &MqttConfig) -> bool {
    a.enabled != b.enabled
        || a.host != b.host
        || a.port != b.port
        || a.username != b.username
        || a.password != b.password
        || a.tls != b.tls
        || a.tls_allow_self_signed != b.tls_allow_self_signed
        || a.client_id != b.client_id
}

fn build_subscriptions(cfg: &MqttConfig) -> Vec<SubscribeFilter> {
    let mut topics = HashSet::new();
    // Native broker discovery topics
    topics.insert(format!("{}/bridge/devices", cfg.clean_z2m_base()));
    topics.insert("tasmota/discovery/+/config".to_owned());
    topics.insert(format!("{}/+/status", cfg.clean_wled_prefix()));
    // HA discovery: node_id is optional, so subscribe to both 3- and 4-level forms.
    topics.insert(format!("{}/light/+/config", cfg.clean_discovery_prefix()));
    topics.insert(format!("{}/light/+/+/config", cfg.clean_discovery_prefix()));
    // Configured light state_topics
    for l in &cfg.lights {
        if let Some(st) = l.state_topic.as_deref().filter(|s| !s.is_empty()) {
            topics.insert(st.to_owned());
        }
    }
    topics
        .into_iter()
        .map(|t| SubscribeFilter::new(t, QoS::AtMostOnce))
        .collect()
}

async fn publish_light_output(client: &AsyncClient, st: &mut LightRuntimeState, out: LightOutput) {
    let msgs = encode_light_command(&st.cfg, out, st.was_off);
    st.was_off = matches!(out, LightOutput::Off);
    for m in msgs {
        if let Err(e) = client
            .publish(m.topic, QoS::AtLeastOnce, false, m.payload)
            .await
        {
            tracing::debug!("MQTT publish failed for {}: {e}", st.cfg.id);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_incoming_publish(
    cfg: &MqttConfig,
    topic: &str,
    payload: &[u8],
    control_plane: &dyn ControlPlane,
    light_states: &mut HashMap<String, LightRuntimeState>,
    discovered_map: &mut BTreeMap<String, DiscoveredMqttLight>,
    disc_slot: &Arc<Mutex<Vec<DiscoveredMqttLight>>>,
    on_discovered: &Option<DiscoveredCallback>,
) {
    // 1. State read-back for configured lights.
    for st in light_states.values_mut() {
        if st.cfg.state_topic.as_deref() == Some(topic) {
            if let Some(report) = decode_light_report(&st.cfg, payload) {
                let Some(mode) = st.track.decide(
                    &st.cfg.effects,
                    st.limiter.last_sent(),
                    st.limiter.last_sent_at().map(|t| t.elapsed()),
                    &report,
                    Instant::now(),
                ) else {
                    continue;
                };
                match &mode {
                    LightingMode::Effect { effect, .. } => {
                        st.externally_effect = effect
                            .strip_prefix(zerorgb_core::device::HARDWARE_EFFECT_PREFIX)
                            .map(str::to_owned);
                    }
                    LightingMode::Off => {
                        st.externally_synced = Some(LightOutput::Off);
                        st.was_off = true;
                    }
                    LightingMode::Static { color } => {
                        st.externally_synced = Some(LightOutput::On(*color));
                        st.was_off = false;
                    }
                    LightingMode::Direct { .. } => {}
                }
                let device = DeviceId::new(MQTT_LIGHT_PLUGIN_ID, &st.cfg.id);
                if let Err(e) = control_plane.execute(
                    Command::SetLighting {
                        target: Target::Device { device },
                        mode,
                        ttl_secs: None,
                    },
                    Origin::Mqtt,
                ) {
                    tracing::debug!("state read-back apply failed for {}: {e}", st.cfg.id);
                }
            }
        }
    }

    // 2. Native broker discovery updates.
    let mut disc_changed = false;
    let z2m_topic = format!("{}/bridge/devices", cfg.clean_z2m_base());
    if topic == z2m_topic {
        discovered_map.retain(|_, v| v.origin != z2m_topic);
        for item in parse_zigbee2mqtt_devices(cfg.clean_z2m_base(), payload) {
            discovered_map.insert(item.command_topic.clone(), item);
        }
        disc_changed = true;
    } else if topic.starts_with("tasmota/discovery/") && topic.ends_with("/config") {
        if payload.is_empty() {
            let before = discovered_map.len();
            discovered_map.retain(|_, v| !v.origin.starts_with(topic));
            disc_changed = discovered_map.len() != before;
        } else if let Some(item) = parse_tasmota_discovery(topic, payload) {
            discovered_map.insert(item.command_topic.clone(), item);
            disc_changed = true;
        }
    } else if topic.ends_with("/config")
        && topic.starts_with(&format!("{}/light/", cfg.clean_discovery_prefix()))
    {
        let before = discovered_map.len();
        discovered_map.retain(|_, v| v.origin != topic);
        disc_changed = discovered_map.len() != before;
        if payload.is_empty() {
            tracing::info!("MQTT discovery {topic}: empty retained payload, device removed");
        } else {
            match try_parse_mqtt_discovery_light(cfg.clean_discovery_prefix(), topic, payload) {
                Ok(item) => {
                    tracing::info!(
                        "MQTT discovery {topic}: accepted \"{}\" (cmd {}, {} effects)",
                        item.name,
                        item.command_topic,
                        item.effects.len()
                    );
                    discovered_map.insert(item.command_topic.clone(), item);
                    disc_changed = true;
                }
                Err(reason) => tracing::info!("MQTT discovery {topic}: rejected: {reason}"),
            }
        }
    } else if let Some(item) = parse_wled_status(cfg.clean_wled_prefix(), topic, payload) {
        discovered_map.insert(item.command_topic.clone(), item);
        disc_changed = true;
    }

    if disc_changed {
        publish_discovered(disc_slot, on_discovered, discovered_map);
    }
}

fn spawn_mdns_scan(wled_prefix: String, tx: mpsc::UnboundedSender<Vec<DiscoveredMqttLight>>) {
    tokio::task::spawn_blocking(
        move || match scan_wled_mdns(&wled_prefix, MDNS_SCAN_TIMEOUT) {
            Ok(found) if !found.is_empty() => {
                let _ = tx.send(found);
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("WLED mDNS scan failed: {e}"),
        },
    );
}
