//! Embedded MQTT broker (`MqttMode::BuiltIn`).
//!
//! # Design
//!
//! `rumqttd` (0.20) has no shutdown API and no connect/disconnect events, so it is not run inside
//! the app process. Instead the broker runs in a **child process of the same executable**
//! (`zerorgb-app.exe --mqtt-broker`, see [`CHILD_ARG`] and [`run_child`]):
//!
//! * **Lifecycle** – stopping or reconfiguring the broker kills the child; the OS closes its
//!   listening socket immediately, so enabling/disabling and changing port / LAN apply live,
//!   without restarting zerorgb.
//! * **Exact client list** – inside the child a thin TCP front end owns the public port. It reads
//!   each client's MQTT CONNECT (client id), forwards the stream to `rumqttd` on a private
//!   loopback port, sniffs the broker's CONNACK, and reports exact `connected` / `disconnected`
//!   events (client id, remote address, time) to the parent as JSON lines on stdout.
//!   Authentication is still done by `rumqttd`.
//! * **Robustness** – the child is hidden (`CREATE_NO_WINDOW`), assigned to a job object with
//!   `KILL_ON_JOB_CLOSE` (it dies with the parent even on a crash), exits on stdin EOF, and is
//!   restarted with back-off if it crashes.
//!
//! The parent side is a process-wide singleton: [`start`], [`stop`], [`status`].

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::BuiltinBrokerConfig;

/// Command-line flag that makes the app executable behave as the broker child process.
pub const CHILD_ARG: &str = "--mqtt-broker";

const STARTUP_TIMEOUT: Duration = Duration::from_secs(8);
const RESTART_BACKOFF_MAX: Duration = Duration::from_secs(15);

/// A client currently connected to (and authenticated by) the built-in broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerClient {
    pub client_id: String,
    /// Remote socket address as seen by the broker.
    pub remote_addr: String,
    /// Unix time (seconds) at which the broker accepted the connection.
    pub connected_at: u64,
}

/// Snapshot of the built-in broker for the UI.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BrokerStatus {
    /// The broker process is up and accepting connections.
    pub listening: bool,
    pub port: Option<u16>,
    pub lan: bool,
    /// Authenticated clients other than zerorgb's own.
    pub clients: Vec<BrokerClient>,
    /// Last start / crash error (e.g. port already in use).
    pub error: Option<String>,
}

// ------------------------------------------------------------------------------------------
// Child ⇄ parent protocol
// ------------------------------------------------------------------------------------------

/// First stdin line (JSON) sent by the parent to the child.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ChildConfig {
    ip: IpAddr,
    port: u16,
    username: String,
    password: String,
}

/// stdout lines (JSON) sent by the child to the parent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum ChildEvent {
    Ready,
    Error {
        message: String,
    },
    Connected {
        conn: u64,
        client_id: String,
        remote: String,
        since: u64,
    },
    Disconnected {
        conn: u64,
    },
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn bind_ip(lan: bool) -> IpAddr {
    if lan {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }
}

fn describe_bind_error(addr: SocketAddr, e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::AddrInUse => format!(
            "Port {} is already in use by another program (another MQTT broker such as Mosquitto?). Pick a different port or stop that program.",
            addr.port()
        ),
        std::io::ErrorKind::PermissionDenied => format!(
            "Not allowed to listen on port {} ({e}). Try a port above 1024.",
            addr.port()
        ),
        _ => format!("Cannot listen on {addr}: {e}"),
    }
}

// ------------------------------------------------------------------------------------------
// Child process (runs `rumqttd` behind an event-reporting TCP front end)
// ------------------------------------------------------------------------------------------

fn emit(ev: &ChildEvent) {
    let Ok(line) = serde_json::to_string(ev) else {
        return;
    };
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
        // The parent is gone.
        std::process::exit(0);
    }
}

/// Entry point of the broker child process. Returns the process exit code.
///
/// Reads one JSON line (the [`ChildConfig`]) from stdin, then serves until stdin reaches EOF
/// (parent died or closed the pipe) or the process is killed.
pub fn run_child() -> i32 {
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
        return 2;
    }
    let cfg: ChildConfig = match serde_json::from_str(line.trim()) {
        Ok(c) => c,
        Err(_) => return 2,
    };
    // Watchdog: when the parent's end of the stdin pipe closes, exit.
    std::thread::spawn(|| {
        let mut sink = String::new();
        let mut stdin = std::io::stdin().lock();
        while stdin.read_line(&mut sink).map(|n| n > 0).unwrap_or(false) {
            sink.clear();
        }
        std::process::exit(0);
    });
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            emit(&ChildEvent::Error {
                message: format!("cannot start runtime: {e}"),
            });
            return 3;
        }
    };
    rt.block_on(child_main(cfg))
}

fn rumqttd_config(internal: SocketAddr, username: String, password: String) -> rumqttd::Config {
    use rumqttd::{ConnectionSettings, RouterConfig, ServerSettings};
    let mut conn = ConnectionSettings {
        connection_timeout_ms: 5000,
        max_payload_size: 256 * 1024,
        max_inflight_count: 100,
        auth: None,
        external_auth: None,
        dynamic_filters: false,
    };
    conn.set_auth_handler(move |_client_id: String, user: String, pass: String| {
        let ok = user == username && pass == password;
        async move { ok }
    });
    let mut v4 = HashMap::new();
    v4.insert(
        "zerorgb".to_owned(),
        ServerSettings {
            name: "zerorgb".to_owned(),
            listen: internal,
            tls: None,
            next_connection_delay_ms: 1,
            connections: conn,
        },
    );
    rumqttd::Config {
        id: 0,
        router: RouterConfig {
            max_connections: 256,
            max_outgoing_packet_count: 200,
            max_segment_size: 1024 * 1024,
            max_segment_count: 10,
            ..Default::default()
        },
        v4: Some(v4),
        ..Default::default()
    }
}

async fn child_main(cfg: ChildConfig) -> i32 {
    use tokio::net::TcpListener as TokioListener;

    let public = SocketAddr::new(cfg.ip, cfg.port);
    let listener = match TokioListener::bind(public).await {
        Ok(l) => l,
        Err(e) => {
            emit(&ChildEvent::Error {
                message: describe_bind_error(public, &e),
            });
            return 3;
        }
    };
    // Private loopback port for rumqttd.
    let internal_port =
        match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| l.local_addr()) {
            Ok(a) => a.port(),
            Err(e) => {
                emit(&ChildEvent::Error {
                    message: format!("no free loopback port: {e}"),
                });
                return 3;
            }
        };
    let internal = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), internal_port);

    let mut broker = rumqttd::Broker::new(rumqttd_config(internal, cfg.username, cfg.password));
    if std::thread::Builder::new()
        .name("zerorgb-rumqttd".into())
        .spawn(move || {
            if let Err(e) = broker.start() {
                emit(&ChildEvent::Error {
                    message: format!("broker stopped: {e}"),
                });
                std::process::exit(4);
            }
        })
        .is_err()
    {
        emit(&ChildEvent::Error {
            message: "cannot start broker thread".into(),
        });
        return 3;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    loop {
        if TcpStream::connect_timeout(&internal, Duration::from_millis(200)).is_ok() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            emit(&ChildEvent::Error {
                message: "built-in broker core did not start".into(),
            });
            return 3;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    emit(&ChildEvent::Ready);

    let mut next_conn = 0u64;
    loop {
        match listener.accept().await {
            Ok((stream, remote)) => {
                next_conn += 1;
                tokio::spawn(proxy_connection(next_conn, stream, remote, internal));
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Read one variable-length-encoded integer (MQTT "remaining length").
async fn read_varint<R: tokio::io::AsyncRead + Unpin>(
    r: &mut R,
    raw: &mut Vec<u8>,
) -> std::io::Result<usize> {
    use tokio::io::AsyncReadExt;
    let mut value = 0usize;
    for shift in 0..4 {
        let b = r.read_u8().await?;
        raw.push(b);
        value |= usize::from(b & 0x7f) << (7 * shift);
        if b & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "bad varint",
    ))
}

/// Read the client's CONNECT packet; returns the raw bytes and the client id.
async fn read_connect<R: tokio::io::AsyncRead + Unpin>(
    r: &mut R,
) -> std::io::Result<(Vec<u8>, String)> {
    use tokio::io::AsyncReadExt;
    let bad = |m: &'static str| std::io::Error::new(std::io::ErrorKind::InvalidData, m);
    let mut raw = Vec::with_capacity(64);
    let first = r.read_u8().await?;
    raw.push(first);
    if first >> 4 != 1 {
        return Err(bad("first packet is not CONNECT"));
    }
    let len = read_varint(r, &mut raw).await?;
    if len > 64 * 1024 {
        return Err(bad("CONNECT too large"));
    }
    let start = raw.len();
    raw.resize(start + len, 0);
    r.read_exact(&mut raw[start..]).await?;
    let body = &raw[start..];

    let u16_at = |p: usize| {
        body.get(p..p + 2)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
    };
    let name_len = u16_at(0).ok_or_else(|| bad("short CONNECT"))?;
    let mut p = 2 + name_len;
    let level = *body.get(p).ok_or_else(|| bad("short CONNECT"))?;
    p += 1 + 1 + 2; // level, flags, keep-alive
    if level == 5 {
        // v5 properties: varint length + bytes.
        let mut n = 0usize;
        for shift in 0..4 {
            let b = *body.get(p).ok_or_else(|| bad("short CONNECT"))?;
            p += 1;
            n |= usize::from(b & 0x7f) << (7 * shift);
            if b & 0x80 == 0 {
                break;
            }
        }
        p += n;
    }
    let id_len = u16_at(p).ok_or_else(|| bad("short CONNECT"))?;
    p += 2;
    let id = body
        .get(p..p + id_len)
        .ok_or_else(|| bad("short CONNECT"))?;
    Ok((raw.clone(), String::from_utf8_lossy(id).into_owned()))
}

async fn proxy_connection(
    conn: u64,
    mut client: tokio::net::TcpStream,
    remote: SocketAddr,
    internal: SocketAddr,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::timeout;

    let _ = client.set_nodelay(true);
    let Ok(Ok((connect, client_id))) =
        timeout(Duration::from_secs(5), read_connect(&mut client)).await
    else {
        return;
    };
    let Ok(mut upstream) = tokio::net::TcpStream::connect(internal).await else {
        return;
    };
    let _ = upstream.set_nodelay(true);
    if upstream.write_all(&connect).await.is_err() {
        return;
    }
    // CONNACK: 0x20, remaining length, flags, return/reason code.
    let mut ack = [0u8; 4];
    if !matches!(
        timeout(Duration::from_secs(5), upstream.read_exact(&mut ack)).await,
        Ok(Ok(_))
    ) {
        return;
    }
    if client.write_all(&ack).await.is_err() {
        return;
    }
    let accepted = ack[0] == 0x20 && ack[3] == 0;
    if accepted {
        emit(&ChildEvent::Connected {
            conn,
            client_id,
            remote: remote.to_string(),
            since: unix_now(),
        });
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    if accepted {
        emit(&ChildEvent::Disconnected { conn });
    }
}

// ------------------------------------------------------------------------------------------
// Parent side: process management
// ------------------------------------------------------------------------------------------

/// Program and arguments used to start the broker child process.
#[derive(Debug, Clone)]
pub struct Launcher {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl Launcher {
    fn default_self() -> Option<Self> {
        Some(Self {
            program: std::env::current_exe().ok()?,
            args: vec![OsString::from(CHILD_ARG)],
        })
    }
}

fn launcher_slot() -> &'static Mutex<Option<Launcher>> {
    static L: OnceLock<Mutex<Option<Launcher>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(None))
}

/// Override how the child process is started (the default is this executable with
/// [`CHILD_ARG`]). Used by tests, which run the `zerorgb-mqtt-broker` helper binary.
pub fn set_launcher(launcher: Launcher) {
    *launcher_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(launcher);
}

#[cfg(windows)]
mod job {
    //! A job object with `KILL_ON_JOB_CLOSE`: children die with the parent, even on a crash.
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    fn job() -> Option<usize> {
        static JOB: OnceLock<Option<usize>> = OnceLock::new();
        *JOB.get_or_init(|| unsafe {
            let h: HANDLE = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of!(info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            (ok != 0).then_some(h as usize)
        })
    }

    pub fn assign(child: &Child) -> bool {
        let Some(h) = job() else {
            return false;
        };
        unsafe { AssignProcessToJobObject(h as HANDLE, child.as_raw_handle() as HANDLE) != 0 }
    }
}

#[cfg(not(windows))]
mod job {
    pub fn assign(_child: &std::process::Child) -> bool {
        false
    }
}

struct Shared {
    clients: Mutex<HashMap<u64, BrokerClient>>,
}

struct Running {
    gen: u64,
    cfg: ChildConfig,
    child: Child,
    _stdin: ChildStdin,
    shared: Arc<Shared>,
}

struct Global {
    running: Option<Running>,
    last_error: Option<String>,
    /// Bumped by every [`start`] / [`stop`]; supersedes pending crash restarts.
    epoch: u64,
    next_gen: u64,
}

fn global() -> &'static Mutex<Global> {
    static G: OnceLock<Mutex<Global>> = OnceLock::new();
    G.get_or_init(|| {
        Mutex::new(Global {
            running: None,
            last_error: None,
            epoch: 0,
            next_gen: 0,
        })
    })
}

type ChangeCallback = Arc<dyn Fn() + Send + Sync>;

fn change_slot() -> &'static Mutex<Option<ChangeCallback>> {
    static C: OnceLock<Mutex<Option<ChangeCallback>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// Register a callback invoked (from a background thread) whenever the broker's state or client
/// list changes. Do not call broker functions that take the global lock re-entrantly from
/// inside it other than [`status`].
pub fn set_on_change(cb: Option<ChangeCallback>) {
    *change_slot().lock().unwrap_or_else(|e| e.into_inner()) = cb;
}

fn notify_change() {
    let cb = change_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(cb) = cb {
        cb();
    }
}

enum Handshake {
    Ready,
    Failed(String),
}

fn launch_locked(g: &mut Global, cfg: ChildConfig) -> Result<(), String> {
    let launcher = launcher_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .or_else(Launcher::default_self)
        .ok_or("cannot locate the zerorgb executable")?;

    let mut cmd = Command::new(&launcher.program);
    cmd.args(&launcher.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start the built-in broker process: {e}"))?;
    if !job::assign(&child) {
        tracing::debug!("built-in MQTT broker: job object unavailable, relying on stdin watchdog");
    }
    let mut stdin = child.stdin.take().ok_or("broker process has no stdin")?;
    let stdout = child.stdout.take().ok_or("broker process has no stdout")?;
    let line = serde_json::to_string(&cfg).map_err(|e| e.to_string())?;
    if let Err(e) = writeln!(stdin, "{line}").and_then(|()| stdin.flush()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("cannot configure the built-in broker process: {e}"));
    }

    g.next_gen += 1;
    let gen = g.next_gen;
    let shared = Arc::new(Shared {
        clients: Mutex::new(HashMap::new()),
    });
    let (tx, rx) = mpsc::channel::<Handshake>();
    {
        let shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("zerorgb-broker-events".into())
            .spawn(move || read_child_events(gen, stdout, shared, tx))
            .map_err(|e| format!("cannot start broker reader thread: {e}"))?;
    }
    match rx.recv_timeout(STARTUP_TIMEOUT) {
        Ok(Handshake::Ready) => {
            g.running = Some(Running {
                gen,
                cfg,
                child,
                _stdin: stdin,
                shared,
            });
            Ok(())
        }
        Ok(Handshake::Failed(m)) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(m)
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            Err("built-in broker did not start in time".into())
        }
    }
}

fn read_child_events(
    gen: u64,
    stdout: std::process::ChildStdout,
    shared: Arc<Shared>,
    tx: mpsc::Sender<Handshake>,
) {
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let Ok(ev) = serde_json::from_str::<ChildEvent>(&line) else {
            continue;
        };
        match ev {
            ChildEvent::Ready => {
                let _ = tx.send(Handshake::Ready);
            }
            ChildEvent::Error { message } => {
                let _ = tx.send(Handshake::Failed(message));
            }
            ChildEvent::Connected {
                conn,
                client_id,
                remote,
                since,
            } => {
                tracing::info!("built-in MQTT broker: \"{client_id}\" connected from {remote}");
                shared
                    .clients
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        conn,
                        BrokerClient {
                            client_id,
                            remote_addr: remote,
                            connected_at: since,
                        },
                    );
                notify_change();
            }
            ChildEvent::Disconnected { conn } => {
                let removed = shared
                    .clients
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&conn);
                if let Some(c) = removed {
                    tracing::info!("built-in MQTT broker: \"{}\" disconnected", c.client_id);
                }
                notify_change();
            }
        }
    }
    // EOF: the child exited. Unblock a pending start, then handle a crash of a live broker.
    let _ = tx.send(Handshake::Failed("built-in broker process exited".into()));
    shared
        .clients
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let crashed_cfg = {
        let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
        if g.running.as_ref().is_some_and(|r| r.gen == gen) {
            let mut r = g.running.take().expect("checked above");
            let _ = r.child.wait();
            g.last_error = Some("The built-in broker stopped unexpectedly; restarting.".into());
            Some((r.cfg, g.epoch))
        } else {
            None
        }
    };
    if let Some((cfg, epoch)) = crashed_cfg {
        tracing::warn!("built-in MQTT broker process exited unexpectedly; restarting");
        notify_change();
        std::thread::spawn(move || restart_loop(cfg, epoch));
    }
}

fn restart_loop(cfg: ChildConfig, epoch: u64) {
    let mut delay = Duration::from_secs(1);
    loop {
        std::thread::sleep(delay);
        {
            let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
            if g.epoch != epoch {
                return; // superseded by start()/stop()
            }
            match launch_locked(&mut g, cfg.clone()) {
                Ok(()) => {
                    g.last_error = None;
                    drop(g);
                    tracing::info!("built-in MQTT broker restarted");
                    notify_change();
                    return;
                }
                Err(e) => g.last_error = Some(e),
            }
        }
        notify_change();
        delay = (delay * 2).min(RESTART_BACKOFF_MAX);
    }
}

fn stop_locked(g: &mut Global) {
    if let Some(mut r) = g.running.take() {
        let _ = r.child.kill();
        let _ = r.child.wait();
    }
}

/// Start the broker (or restart it if the settings changed). Applies immediately: the previous
/// child process, if any, is terminated first so its port is released. Errors are also kept for
/// [`status`].
pub fn start(cfg: &BuiltinBrokerConfig) -> Result<(), String> {
    let password = cfg
        .password
        .clone()
        .filter(|p| !p.is_empty())
        .ok_or("built-in broker needs a password")?;
    let child_cfg = ChildConfig {
        ip: bind_ip(cfg.lan),
        port: cfg.port,
        username: cfg.username.clone(),
        password,
    };
    let result = {
        let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
        g.epoch += 1;
        if g.running.as_ref().is_some_and(|r| r.cfg == child_cfg) {
            g.last_error = None;
            Ok(())
        } else {
            stop_locked(&mut g);
            match launch_locked(&mut g, child_cfg) {
                Ok(()) => {
                    g.last_error = None;
                    Ok(())
                }
                Err(e) => {
                    g.last_error = Some(e.clone());
                    Err(e)
                }
            }
        }
    };
    if result.is_ok() {
        tracing::info!(
            "built-in MQTT broker listening on port {} (lan: {})",
            cfg.port,
            cfg.lan
        );
    } else if let Err(e) = &result {
        tracing::warn!("built-in MQTT broker failed to start: {e}");
    }
    notify_change();
    result
}

/// Stop the broker and release its port immediately.
pub fn stop() {
    {
        let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
        g.epoch += 1;
        g.last_error = None;
        stop_locked(&mut g);
    }
    notify_change();
}

/// Process id of the running broker child, if any (diagnostics and tests).
pub fn child_pid() -> Option<u32> {
    global()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .running
        .as_ref()
        .map(|r| r.child.id())
}

/// Current broker state. `own_client_id` (zerorgb's own client) is excluded from the list.
pub fn status(own_client_id: &str) -> BrokerStatus {
    let g = global().lock().unwrap_or_else(|e| e.into_inner());
    let mut st = BrokerStatus {
        error: g.last_error.clone(),
        ..Default::default()
    };
    let Some(r) = &g.running else {
        return st;
    };
    st.listening = true;
    st.port = Some(r.cfg.port);
    st.lan = r.cfg.ip.is_unspecified();
    let mut list: Vec<BrokerClient> = r
        .shared
        .clients
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter(|c| c.client_id != own_client_id)
        .cloned()
        .collect();
    list.sort_by(|a, b| (a.connected_at, &a.client_id).cmp(&(b.connected_at, &b.client_id)));
    st.clients = list;
    st
}
