//! Named-pipe round trip against a fake control plane.
#![cfg(windows)]

use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::sync::broadcast;
use zerorgb_api::wire::ServerMessage;
use zerorgb_api::{
    AlertLevel, ApiError, Command, ControlPlane, ErrorCode, Event, Origin, Query, Response,
    StatusInfo, Target,
};
use zerorgb_pipe::{serve, PipeClient};

struct FakeCp {
    events: broadcast::Sender<Event>,
    executed: Mutex<Vec<(Command, Origin)>>,
}

impl ControlPlane for FakeCp {
    fn execute(&self, cmd: Command, origin: Origin) -> Result<(), ApiError> {
        if matches!(
            cmd,
            Command::ClearOverrides {
                target: Target::Device { .. }
            }
        ) {
            return Err(ApiError::new(ErrorCode::NotFound, "no such device"));
        }
        self.executed.lock().push((cmd, origin));
        Ok(())
    }
    fn query(&self, q: Query) -> Result<Response, ApiError> {
        match q {
            Query::Status => Ok(Response::Status(StatusInfo {
                version: "test".into(),
                uptime_secs: 7,
                device_count: 0,
                plugin_count: 0,
                plugin_dirs: vec![],
            })),
            _ => Err(ApiError::new(ErrorCode::Unsupported, "nope")),
        }
    }
    fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}

fn unique_pipe() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(r"\\.\pipe\zerorgb-test-{}-{nanos}", std::process::id())
}

async fn connect(name: &str, client: &str) -> PipeClient {
    for _ in 0..100 {
        if let Ok(c) = PipeClient::connect(name, client).await {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("could not connect");
}

#[tokio::test(flavor = "multi_thread")]
async fn round_trip_and_events() {
    let (events, _) = broadcast::channel(16);
    let cp = Arc::new(FakeCp {
        events: events.clone(),
        executed: Mutex::new(vec![]),
    });
    let name = unique_pipe();
    let server = tokio::spawn({
        let cp: Arc<dyn ControlPlane> = cp.clone();
        let name = name.clone();
        async move { serve(cp, &name).await }
    });

    let mut client = connect(&name, zerorgb_pipe::CLI_CLIENT_NAME).await;
    assert!(!client.server_version().is_empty());

    // A second server on the same name must fail (single instance).
    let dup = serve(cp.clone(), &name).await;
    assert!(dup.is_err());

    match client.query(Query::Status).await.unwrap() {
        Ok(Response::Status(s)) => assert_eq!(s.uptime_secs, 7),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        client
            .query(Query::Plugins)
            .await
            .unwrap()
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    client.execute(Command::Rescan).await.unwrap().unwrap();
    assert_eq!(cp.executed.lock()[0], (Command::Rescan, Origin::Cli));
    let err = client
        .execute(Command::ClearOverrides {
            target: Target::Device {
                device: zerorgb_core::DeviceId("x/y".into()),
            },
        })
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);

    // Two clients at once, second one streams events.
    let mut watcher = connect(&name, "test-watcher").await;
    watcher.subscribe().await.unwrap();
    let ev = Event::Alert {
        level: AlertLevel::Info,
        message: "hi".into(),
    };
    events.send(ev.clone()).unwrap();
    let got = tokio::time::timeout(Duration::from_secs(5), watcher.next_event())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, Some(ev));

    // The first client still works while the other streams; origin is Api for non-CLI clients.
    let mut other = connect(&name, "script").await;
    other
        .execute(Command::ReloadPlugins)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cp.executed.lock()[1], (Command::ReloadPlugins, Origin::Api));
    client.execute(Command::Rescan).await.unwrap().unwrap();

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_lines_keep_connection() {
    let (events, _) = broadcast::channel(16);
    let cp: Arc<dyn ControlPlane> = Arc::new(FakeCp {
        events,
        executed: Mutex::new(vec![]),
    });
    let name = unique_pipe();
    let server = tokio::spawn({
        let name = name.clone();
        async move { serve(cp, &name).await }
    });
    let pipe = loop {
        match ClientOptions::new().open(&name) {
            Ok(p) => break p,
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    };
    let (r, mut w) = tokio::io::split(pipe);
    let mut lines = BufReader::new(r).lines();

    w.write_all(b"this is not json\n{\"id\":42,\"body\":{\"type\":\"bogus\"}}\n")
        .await
        .unwrap();
    let first: ServerMessage =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert!(
        matches!(first, ServerMessage::Error { id: 0, ref error } if error.code == ErrorCode::InvalidArgument)
    );
    let second: ServerMessage =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert!(matches!(second, ServerMessage::Error { id: 42, .. }));

    w.write_all(b"{\"id\":5,\"body\":{\"type\":\"query\",\"payload\":{\"query\":\"status\"}}}\n")
        .await
        .unwrap();
    let third: ServerMessage =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert!(matches!(third, ServerMessage::Response { id: 5, .. }));
    server.abort();
}
