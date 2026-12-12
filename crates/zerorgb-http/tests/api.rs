use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, watch};
use tower::ServiceExt;
use zerorgb_api::*;
use zerorgb_http::{
    build_router, HttpConfig, HttpServerHandle, HttpStatus, ProfileMeta, ProfileProvider,
    ServerInfo, SharedToken,
};

const TOKEN: &str = "test-token";

fn snapshot(id: &str) -> DeviceSnapshot {
    serde_json::from_value(json!({
        "info": { "id": id, "name": "n", "vendor": "v", "plugin_id": "p" },
        "status": { "state": "online" }, "lighting": {}, "fans": {}
    }))
    .unwrap()
}

struct Mock {
    commands: Mutex<Vec<(Command, Origin)>>,
    tx: broadcast::Sender<Event>,
    devices: Vec<DeviceSnapshot>,
}

impl Mock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            commands: Mutex::new(vec![]),
            tx: broadcast::channel(16).0,
            devices: vec![snapshot("p/x"), snapshot("p/y")],
        })
    }
    fn last(&self) -> (Command, Origin) {
        self.commands
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("a command")
    }
}

impl ControlPlane for Mock {
    fn execute(&self, cmd: Command, origin: Origin) -> Result<(), ApiError> {
        if let Command::SetFanPolicy { channel, .. } = &cmd {
            if channel == "nope" {
                return Err(ApiError::new(ErrorCode::NotFound, "no such channel"));
            }
            if channel == "bad" {
                return Err(ApiError::new(ErrorCode::Unsupported, "no fans"));
            }
        }
        self.commands.lock().unwrap().push((cmd, origin));
        Ok(())
    }
    fn query(&self, q: Query) -> Result<Response, ApiError> {
        match q {
            Query::Devices => Ok(Response::Devices(self.devices.clone())),
            Query::Effects => Ok(Response::Effects(vec![])),
            Query::Sensors => Ok(Response::Sensors(vec![])),
            _ => Err(ApiError::new(ErrorCode::Unsupported, "x")),
        }
    }
    fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }
}

struct Profiles(Mutex<Vec<String>>);
impl ProfileProvider for Profiles {
    fn list(&self) -> Vec<ProfileMeta> {
        vec![ProfileMeta {
            id: "a".into(),
            name: "Night".into(),
            updated_at: 1,
        }]
    }
    fn active(&self) -> Option<String> {
        Some("a".into())
    }
    fn apply(&self, id: &str) -> Result<(), ApiError> {
        if id != "a" {
            return Err(ApiError::new(ErrorCode::NotFound, "no such profile"));
        }
        self.0.lock().unwrap().push(id.into());
        Ok(())
    }
}

fn info() -> ServerInfo {
    ServerInfo {
        app_version: "9.9.9".into(),
        node_id: "box".into(),
        hostname: "Box".into(),
    }
}

fn app_with(mock: Arc<Mock>, origins: Vec<String>) -> (Router, watch::Sender<bool>) {
    let (tx, rx) = watch::channel(false);
    let profiles: Arc<dyn ProfileProvider> = Arc::new(Profiles(Mutex::new(vec![])));
    (
        build_router(
            mock,
            Some(profiles),
            SharedToken::new(TOKEN),
            info(),
            origins,
            rx,
        ),
        tx,
    )
}

fn app(mock: Arc<Mock>) -> Router {
    app_with(mock, vec![]).0
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    auth: bool,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if auth {
        b = b.header(header::AUTHORIZATION, format!("Bearer {TOKEN}"));
    }
    let req = b
        .body(
            body.map(|v| Body::from(v.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn info_is_public_everything_else_needs_the_token() {
    let app = app(Mock::new());
    let (s, v) = call(&app, "GET", "/v1/info", false, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["api_version"], "1");
    assert_eq!(v["app_version"], "9.9.9");
    assert_eq!(v["node_id"], "box");
    assert!(v["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("events")));

    for (m, p) in [
        ("GET", "/v1/devices"),
        ("GET", "/v1/devices/p%2Fx"),
        ("POST", "/v1/command"),
        ("GET", "/v1/profiles"),
        ("GET", "/v1/openapi.json"),
        ("GET", "/v1/events"),
        ("GET", "/v1/nonexistent"),
    ] {
        let (s, v) = call(&app, m, p, false, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{m} {p}");
        assert_eq!(v["error"]["code"], "unauthorized");
    }
    // wrong token, wrong scheme
    for h in ["Bearer nope", "Basic test-token", "test-token", "Bearer "] {
        let req = Request::builder()
            .uri("/v1/devices")
            .header(header::AUTHORIZATION, h)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(req).await.unwrap().status(),
            StatusCode::UNAUTHORIZED,
            "{h}"
        );
    }
    // lowercase scheme is fine
    let req = Request::builder()
        .uri("/v1/devices")
        .header(header::AUTHORIZATION, format!("bearer {TOKEN}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(req).await.unwrap().status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn regenerated_token_takes_effect_immediately() {
    let (_tx, rx) = watch::channel(false);
    let token = SharedToken::new(TOKEN);
    let app = build_router(Mock::new(), None, token.clone(), info(), vec![], rx);
    assert_eq!(
        call(&app, "GET", "/v1/devices", true, None).await.0,
        StatusCode::OK
    );
    token.set("fresh");
    assert_eq!(
        call(&app, "GET", "/v1/devices", true, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (s, _) = call(&app, "GET", "/v1/profiles", true, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn devices_and_device_by_encoded_id() {
    let app = app(Mock::new());
    let (s, v) = call(&app, "GET", "/v1/devices", true, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v.as_array().unwrap().len(), 2);
    let (s, v) = call(&app, "GET", "/v1/devices/p%2Fx", true, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["info"]["id"], "p/x");
    let (s, v) = call(&app, "GET", "/v1/devices/p%2Fzzz", true, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["error"]["code"], "not_found");
    assert_eq!(
        call(&app, "GET", "/v1/effects", true, None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/v1/sensors", true, None).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn command_endpoint() {
    let mock = Mock::new();
    let app = app(mock.clone());
    let (s, v) = call(
        &app,
        "POST",
        "/v1/command",
        true,
        Some(json!({"cmd":"rescan"})),
    )
    .await;
    assert_eq!((s, v), (StatusCode::OK, json!({})));
    assert_eq!(mock.last(), (Command::Rescan, Origin::Api));

    let (s, v) = call(
        &app,
        "POST",
        "/v1/command",
        true,
        Some(json!({"cmd":"explode"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"]["code"], "invalid_argument");
    let (s, _) = call(&app, "POST", "/v1/command", true, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn convenience_endpoints_map_to_commands() {
    let mock = Mock::new();
    let app = app(mock.clone());

    let (s, _) = call(
        &app,
        "PUT",
        "/v1/lighting",
        true,
        Some(json!({"mode":{"mode":"static","color":"#ff0000"},"ttl_secs":5})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(matches!(
        mock.last().0,
        Command::SetLighting {
            target: Target::All,
            ttl_secs: Some(5),
            ..
        }
    ));

    call(
        &app,
        "PUT",
        "/v1/devices/p%2Fx/lighting",
        true,
        Some(json!({"mode":{"mode":"off"}})),
    )
    .await;
    match mock.last().0 {
        Command::SetLighting {
            target: Target::Device { device },
            mode,
            ttl_secs: None,
        } => {
            assert_eq!(device.as_str(), "p/x");
            assert_eq!(mode, zerorgb_core::lighting::LightingMode::Off);
        }
        other => panic!("{other:?}"),
    }
    call(
        &app,
        "PUT",
        "/v1/devices/p%2Fx/lighting",
        true,
        Some(json!({"mode":{"mode":"off"},"zone":"ring"})),
    )
    .await;
    assert!(
        matches!(mock.last().0, Command::SetLighting { target: Target::Zone { zone, .. }, .. } if zone == "ring")
    );

    call(
        &app,
        "PUT",
        "/v1/devices/p%2Fx/fans/f1",
        true,
        Some(json!({"policy":{"mode":"fixed","percent":40}})),
    )
    .await;
    assert!(matches!(mock.last().0, Command::SetFanPolicy { channel, .. } if channel == "f1"));

    call(
        &app,
        "PUT",
        "/v1/devices/p%2Fx/displays/lcd",
        true,
        Some(json!({"state":{"mode":{"mode":"color","color":"#00ff00"}}})),
    )
    .await;
    assert!(matches!(mock.last().0, Command::SetDisplay { display, .. } if display == "lcd"));

    // errors from the control plane keep their meaning
    let (s, v) = call(
        &app,
        "PUT",
        "/v1/devices/p%2Fx/fans/nope",
        true,
        Some(json!({"policy":{"mode":"hardware"}})),
    )
    .await;
    assert_eq!(
        (s, v["error"]["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("not_found"))
    );
    let (s, v) = call(
        &app,
        "PUT",
        "/v1/devices/p%2Fx/fans/bad",
        true,
        Some(json!({"policy":{"mode":"hardware"}})),
    )
    .await;
    assert_eq!(
        (s, v["error"]["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("unsupported"))
    );
    // malformed body
    let (s, _) = call(&app, "PUT", "/v1/lighting", true, Some(json!({"nope":1}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // wrong method
    let (s, v) = call(&app, "DELETE", "/v1/devices", true, None).await;
    assert_eq!(
        (s, v["error"]["code"].as_str()),
        (StatusCode::METHOD_NOT_ALLOWED, Some("method_not_allowed"))
    );
}

#[tokio::test]
async fn display_media_paths_are_validated() {
    let mock = Mock::new();
    let app = app(mock.clone());
    let dir = std::env::temp_dir().join("zerorgb-http-test");
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("a.png");
    std::fs::write(&good, b"x").unwrap();
    let txt = dir.join("a.txt");
    std::fs::write(&txt, b"x").unwrap();

    let media = |p: &str| json!({"state":{"mode":{"mode":"media","path":p}}});
    let before = mock.commands.lock().unwrap().len();
    for bad in [
        "",
        "relative.png",
        "\\\\host\\share\\a.png",
        "http://x/a.png",
        "//host/a.png",
        &format!("{}/../a.png", dir.display()),
        &txt.display().to_string(),
        &dir.join("missing.png").display().to_string(),
        &dir.display().to_string(),
    ] {
        let (s, _) = call(
            &app,
            "PUT",
            "/v1/devices/p%2Fx/displays/lcd",
            true,
            Some(media(bad)),
        )
        .await;
        assert!(
            s == StatusCode::BAD_REQUEST || s == StatusCode::NOT_FOUND,
            "{bad:?} -> {s}"
        );
    }
    assert_eq!(
        mock.commands.lock().unwrap().len(),
        before,
        "rejected paths must not reach the control plane"
    );
    // also through /v1/command
    let (s, _) = call(
        &app,
        "POST",
        "/v1/command",
        true,
        Some(json!({"cmd":"set_display","device":"p/x","display":"lcd",
        "state":{"mode":{"mode":"media","path":"nope.png"}}})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // gauge background too
    let (s, _) = call(
        &app,
        "PUT",
        "/v1/devices/p%2Fx/displays/lcd",
        true,
        Some(json!({"state":{"mode":
        {"mode":"gauge","sensor":"system:cpu.load","background":"http://evil/x.gif"}}})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, _) = call(
        &app,
        "PUT",
        "/v1/devices/p%2Fx/displays/lcd",
        true,
        Some(media(&good.display().to_string())),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn body_size_is_limited() {
    let app = app(Mock::new());
    let big = "x".repeat(zerorgb_http::MAX_BODY + 10);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/command")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::from(big))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn profiles_endpoints() {
    let app = app(Mock::new());
    let (s, v) = call(&app, "GET", "/v1/profiles", true, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["active"], "a");
    assert_eq!(v["profiles"][0]["name"], "Night");
    assert_eq!(
        call(&app, "POST", "/v1/profiles/a/apply", true, None).await,
        (StatusCode::OK, json!({}))
    );
    assert_eq!(
        call(&app, "POST", "/v1/profiles/zzz/apply", true, None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    // host without profile support
    let (_tx, rx) = watch::channel(false);
    let bare = build_router(
        Mock::new(),
        None,
        SharedToken::new(TOKEN),
        info(),
        vec![],
        rx,
    );
    assert_eq!(
        call(&bare, "GET", "/v1/profiles", true, None).await.0,
        StatusCode::NOT_IMPLEMENTED
    );
}

#[tokio::test]
async fn origin_header_is_rejected_unless_allowed() {
    let app = app(Mock::new());
    for uri in ["/v1/info", "/v1/devices"] {
        let req = Request::builder()
            .uri(uri)
            .header(header::ORIGIN, "https://evil.example")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{uri}");
        assert!(resp
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none());
    }
    // preflight is rejected as well
    let req = Request::builder()
        .method("OPTIONS")
        .uri("/v1/command")
        .header(header::ORIGIN, "https://evil.example")
        .header("access-control-request-method", "POST")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.oneshot(req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    // an explicitly allowed origin works (and gets CORS headers); others still do not
    let (app, _tx) = app_with(Mock::new(), vec!["https://ha.example".into()]);
    let req = Request::builder()
        .uri("/v1/devices")
        .header(header::ORIGIN, "https://ha.example")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "https://ha.example"
    );
    let req = Request::builder()
        .uri("/v1/devices")
        .header(header::ORIGIN, "https://evil.example")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.oneshot(req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

/// The spec is generated from the router's route table; make sure it stays complete and
/// every documented operation really exists.
#[tokio::test]
async fn openapi_is_in_sync_with_the_router() {
    let app = app(Mock::new());
    let (s, spec) = call(&app, "GET", "/v1/openapi.json", true, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(spec, zerorgb_http::openapi_spec());
    assert!(spec["openapi"].as_str().unwrap().starts_with("3."));

    let mut documented = vec![];
    for (path, item) in spec["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            documented.push(format!("{} {}", method.to_uppercase(), path));
            // every operation exists on the router: authenticated, it is neither 404 nor 405
            let uri = path
                .replace("{id}", "p%2Fx")
                .replace("{channel}", "f1")
                .replace("{display}", "lcd");
            let (s, _) = call(&app, &method.to_uppercase(), &uri, true, Some(json!({}))).await;
            assert!(
                s != StatusCode::METHOD_NOT_ALLOWED
                    && !(s == StatusCode::NOT_FOUND && !path.contains("{id}")),
                "{method} {path} -> {s}"
            );
            // security matches the real behaviour
            let secured = !op["security"].as_array().unwrap().is_empty();
            let (s, _) = call(&app, &method.to_uppercase(), &uri, false, Some(json!({}))).await;
            assert_eq!(secured, s == StatusCode::UNAUTHORIZED, "{method} {path}");
            // referenced schemas exist
            let text = op.to_string();
            for part in text.split("#/components/schemas/").skip(1) {
                let name = part.split('"').next().unwrap();
                assert!(
                    spec["components"]["schemas"].get(name).is_some(),
                    "schema {name}"
                );
            }
        }
    }
    documented.sort();
    let expected = [
        "GET /v1/devices",
        "GET /v1/devices/{id}",
        "GET /v1/effects",
        "GET /v1/events",
        "GET /v1/info",
        "GET /v1/openapi.json",
        "GET /v1/profiles",
        "GET /v1/sensors",
        "POST /v1/command",
        "POST /v1/profiles/{id}/apply",
        "PUT /v1/devices/{id}/displays/{display}",
        "PUT /v1/devices/{id}/fans/{channel}",
        "PUT /v1/devices/{id}/lighting",
        "PUT /v1/lighting",
    ];
    let mut expected: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
    expected.sort();
    assert_eq!(documented, expected);
}

// ---- WebSocket against a real listener ----

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

async fn serve(mock: Arc<Mock>) -> (std::net::SocketAddr, watch::Sender<bool>) {
    let (router, tx) = app_with(mock, vec![]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (addr, tx)
}

fn ws_req(
    addr: std::net::SocketAddr,
    query: &str,
    token: Option<&str>,
    origin: Option<&str>,
) -> Request<()> {
    let mut r = format!("ws://{addr}/v1/events{query}")
        .into_client_request()
        .unwrap();
    if let Some(t) = token {
        r.headers_mut()
            .insert("authorization", format!("Bearer {t}").parse().unwrap());
    }
    if let Some(o) = origin {
        r.headers_mut().insert("origin", o.parse().unwrap());
    }
    r
}

async fn next_json<S>(ws: &mut S) -> Value
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let m = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
            .await
            .expect("timeout")
            .expect("closed")
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

#[tokio::test]
async fn websocket_sends_device_list_then_events_and_accepts_commands() {
    let mock = Mock::new();
    let (addr, _tx) = serve(mock.clone()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req(addr, "", Some(TOKEN), None))
        .await
        .unwrap();

    let first = next_json(&mut ws).await;
    assert_eq!(first["event"], "devices");
    assert_eq!(first["data"].as_array().unwrap().len(), 2);

    mock.tx.send(Event::DeviceAdded(snapshot("p/z"))).unwrap();
    let ev = next_json(&mut ws).await;
    assert_eq!(ev["event"], "device_added");
    assert_eq!(ev["data"]["info"]["id"], "p/z");

    mock.tx
        .send(Event::FanTelemetry {
            device: zerorgb_core::device::DeviceId("p/x".into()),
            channels: Default::default(),
        })
        .unwrap();
    assert_eq!(next_json(&mut ws).await["event"], "fan_telemetry");

    ws.send(Message::Text(
        json!({"type":"command","id":7,"command":{"cmd":"rescan"}}).to_string(),
    ))
    .await
    .unwrap();
    let r = next_json(&mut ws).await;
    assert_eq!(r["event"], "command_result");
    assert_eq!(
        (r["data"]["id"].clone(), r["data"]["ok"].clone()),
        (json!(7), json!(true))
    );
    assert_eq!(mock.last(), (Command::Rescan, Origin::Api));

    ws.send(Message::Text(json!({"type":"command","id":8,"command":{"cmd":"set_fan_policy","device":"p/x","channel":"nope","policy":{"mode":"hardware"}}}).to_string())).await.unwrap();
    let r = next_json(&mut ws).await;
    assert_eq!(r["data"]["ok"], false);
    assert_eq!(r["data"]["error"]["code"], "not_found");

    ws.send(Message::Text("garbage".into())).await.unwrap();
    assert_eq!(
        next_json(&mut ws).await["data"]["error"]["code"],
        "invalid_argument"
    );
}

#[tokio::test]
async fn websocket_telemetry_can_be_turned_off() {
    let mock = Mock::new();
    let (addr, _tx) = serve(mock.clone()).await;
    let (mut ws, _) =
        tokio_tungstenite::connect_async(ws_req(addr, "?telemetry=0", Some(TOKEN), None))
            .await
            .unwrap();
    assert_eq!(next_json(&mut ws).await["event"], "devices");
    mock.tx
        .send(Event::FanTelemetry {
            device: zerorgb_core::device::DeviceId("p/x".into()),
            channels: Default::default(),
        })
        .unwrap();
    mock.tx
        .send(Event::Alert {
            level: AlertLevel::Info,
            message: "hi".into(),
        })
        .unwrap();
    // the telemetry frame is skipped; the next frame is the alert
    assert_eq!(next_json(&mut ws).await["event"], "alert");
}

#[tokio::test]
async fn websocket_requires_token_and_good_origin() {
    let (addr, _tx) = serve(Mock::new()).await;
    for (tok, origin) in [
        (None, None),
        (Some("wrong"), None),
        (Some(TOKEN), Some("https://evil.example")),
    ] {
        let err = tokio_tungstenite::connect_async(ws_req(addr, "", tok, origin))
            .await
            .unwrap_err();
        match err {
            tokio_tungstenite::tungstenite::Error::Http(r) => {
                assert!(
                    r.status() == StatusCode::UNAUTHORIZED || r.status() == StatusCode::FORBIDDEN
                );
            }
            e => panic!("{e:?}"),
        }
    }
}

#[tokio::test]
async fn websocket_closes_on_server_shutdown() {
    let (addr, tx) = serve(Mock::new()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req(addr, "", Some(TOKEN), None))
        .await
        .unwrap();
    assert_eq!(next_json(&mut ws).await["event"], "devices");
    tx.send(true).unwrap();
    let end = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => {}
            }
        }
    })
    .await;
    assert!(end.is_ok());
}

// ---- lifecycle ----

async fn wait_status(h: &HttpServerHandle, pred: impl Fn(&HttpStatus) -> bool) -> HttpStatus {
    for _ in 0..100 {
        let s = h.status();
        if pred(&s) {
            return s;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("status never matched: {:?}", h.status());
}

#[tokio::test]
async fn manager_binds_reports_port_conflicts_and_restarts() {
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let cfg = HttpConfig {
        enabled: true,
        port,
        ..Default::default()
    };
    let h = HttpServerHandle::start(cfg.clone(), TOKEN.into(), Mock::new(), None, info(), None);
    let st = wait_status(&h, |s| matches!(s, HttpStatus::Error { .. })).await;
    assert!(matches!(st, HttpStatus::Error { message } if message.contains("in use")));

    drop(busy);
    h.update_config(cfg.clone()); // retry
    let st = wait_status(&h, |s| matches!(s, HttpStatus::Listening { .. })).await;
    let HttpStatus::Listening { addr } = st else {
        unreachable!()
    };
    assert_eq!(addr, format!("127.0.0.1:{port}"));

    // real HTTP
    let mut sock = tokio::net::TcpStream::connect(&addr).await.unwrap();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    sock.write_all(b"GET /v1/info HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    sock.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");

    h.update_config(HttpConfig {
        enabled: false,
        ..cfg
    });
    wait_status(&h, |s| *s == HttpStatus::Disabled).await;
    assert!(tokio::net::TcpStream::connect(&addr).await.is_err());
    h.shutdown();
}

#[test]
fn token_generation_and_config_validation() {
    let a = zerorgb_http::generate_token();
    let b = zerorgb_http::generate_token();
    assert_eq!(a.len(), 43);
    assert_ne!(a, b);
    assert!(a
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    assert!(!SharedToken::new("").verify(""));

    let d = HttpConfig::default();
    assert!(!d.enabled && !d.allow_lan && d.port == 6743 && d.bind_ip().is_loopback());
    assert!(HttpConfig {
        allow_lan: true,
        ..d.clone()
    }
    .bind_ip()
    .is_unspecified());
    assert!(HttpConfig {
        port: 0,
        ..d.clone()
    }
    .normalized_and_validated()
    .is_err());
    assert!(HttpConfig {
        allowed_origins: vec!["ftp://x".into()],
        ..d.clone()
    }
    .normalized_and_validated()
    .is_err());
    let n = HttpConfig {
        allowed_origins: vec![" https://a.example/ ".into(), "https://a.example".into()],
        ..d
    }
    .normalized_and_validated()
    .unwrap();
    assert_eq!(n.allowed_origins, vec!["https://a.example"]);
}

#[allow(dead_code)]
fn _assert_status_serde() {
    let _ = serde_json::to_string(&HttpStatus::Disabled);
}
