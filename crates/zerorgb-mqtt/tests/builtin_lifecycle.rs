//! Built-in broker lifecycle: start, exact client list, stop frees the port, restart on a new
//! port, crash recovery. One test function because the broker is a process-wide singleton.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use rumqttc::{AsyncClient, Event, Incoming, MqttOptions};
use zerorgb_mqtt::broker::{self, Launcher};
use zerorgb_mqtt::BuiltinBrokerConfig;

const USER: &str = "zerorgb";
const PASS: &str = "secret";

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn cfg(port: u16) -> BuiltinBrokerConfig {
    BuiltinBrokerConfig {
        enabled: true,
        port,
        lan: false,
        username: USER.into(),
        password: Some(PASS.into()),
    }
}

/// Connect a client and keep its event loop running; returns the client handle.
async fn connect(port: u16, id: &str, pass: &str) -> Result<AsyncClient, String> {
    let mut opts = MqttOptions::new(id, "127.0.0.1", port);
    opts.set_credentials(USER, pass);
    opts.set_keep_alive(Duration::from_secs(30));
    let (client, mut ev) = AsyncClient::new(opts, 8);
    let first = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ev.poll().await {
                Ok(Event::Incoming(Incoming::ConnAck(a)))
                    if a.code == rumqttc::ConnectReturnCode::Success =>
                {
                    return Ok(());
                }
                Ok(Event::Incoming(Incoming::ConnAck(a))) => return Err(format!("{:?}", a.code)),
                Ok(_) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    })
    .await
    .map_err(|_| "timeout".to_owned())?;
    first?;
    tokio::spawn(async move { while ev.poll().await.is_ok() {} });
    Ok(client)
}

async fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn ids() -> Vec<String> {
    broker::status("own")
        .clients
        .into_iter()
        .map(|c| c.client_id)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle() {
    broker::set_launcher(Launcher {
        program: env!("CARGO_BIN_EXE_zerorgb-mqtt-broker").into(),
        args: vec![],
    });

    // Start.
    let port_a = free_port();
    broker::start(&cfg(port_a)).unwrap();
    let st = broker::status("own");
    assert!(st.listening && st.port == Some(port_a) && !st.lan, "{st:?}");

    // Exact client list: wrong password is never listed; right ones appear with address/time.
    assert!(connect(port_a, "evil", "wrong").await.is_err());
    let dev1 = connect(port_a, "dev1", PASS).await.unwrap();
    let dev2 = connect(port_a, "dev2", PASS).await.unwrap();
    let own = connect(port_a, "own", PASS).await.unwrap();
    wait_until("dev1+dev2 listed", || ids() == ["dev1", "dev2"]).await;
    let list = broker::status("own").clients;
    assert!(
        list.iter().all(|c| c.remote_addr.starts_with("127.0.0.1:")),
        "{list:?}"
    );
    assert!(
        list.iter().all(|c| c.connected_at > 1_700_000_000),
        "{list:?}"
    );
    // The own client is excluded; asking as someone else includes it.
    assert_eq!(broker::status("dev1").clients.len(), 2);

    dev1.disconnect().await.unwrap();
    wait_until("dev1 gone", || ids() == ["dev2"]).await;
    drop((dev2, own));

    // Stop frees the port at once.
    broker::stop();
    assert!(!broker::status("own").listening);
    assert!(broker::status("own").clients.is_empty());
    TcpListener::bind(("127.0.0.1", port_a)).expect("port must be free right after stop");

    // Restart on a different port without restarting this process.
    let port_b = free_port();
    broker::start(&cfg(port_b)).unwrap();
    assert_eq!(broker::status("own").port, Some(port_b));
    let c = connect(port_b, "dev3", PASS).await.unwrap();
    wait_until("dev3 listed", || ids() == ["dev3"]).await;
    // Same settings again is a no-op that keeps the connection.
    let pid = broker::child_pid().unwrap();
    broker::start(&cfg(port_b)).unwrap();
    assert_eq!(broker::child_pid(), Some(pid));
    assert_eq!(ids(), ["dev3"]);
    // Changing the port moves it (old port freed).
    let port_c = free_port();
    broker::start(&cfg(port_c)).unwrap();
    assert_ne!(broker::child_pid(), Some(pid));
    TcpListener::bind(("127.0.0.1", port_b)).expect("old port freed after port change");
    assert!(ids().is_empty());
    drop(c);

    // Crash recovery: kill the child; it comes back on the same port.
    let pid = broker::child_pid().unwrap();
    let killed = std::process::Command::new(if cfg!(windows) { "taskkill" } else { "kill" })
        .args(if cfg!(windows) {
            vec!["/F".to_owned(), "/PID".into(), pid.to_string()]
        } else {
            vec!["-9".to_owned(), pid.to_string()]
        })
        .output()
        .unwrap();
    assert!(killed.status.success());
    wait_until("broker restarted", || {
        broker::child_pid().is_some_and(|p| p != pid)
            && TcpStream::connect_timeout(
                &SocketAddr::from(([127, 0, 0, 1], port_c)),
                Duration::from_millis(200),
            )
            .is_ok()
    })
    .await;
    assert!(broker::status("own").error.is_none());
    let again = connect(port_c, "dev4", PASS).await.unwrap();
    wait_until("dev4 listed after restart", || ids() == ["dev4"]).await;
    drop(again);

    broker::stop();
    TcpListener::bind(("127.0.0.1", port_c)).expect("port free at the end");
}
