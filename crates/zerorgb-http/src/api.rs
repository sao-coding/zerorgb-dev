//! Router, auth/origin guard and REST handlers.

use axum::extract::{Path, Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put, MethodRouter};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use tokio::sync::watch;
use tower_http::cors::{AllowOrigin, CorsLayer};
use zerorgb_api::{
    Command, ControlPlane, DeviceSnapshot, Origin, Query, Response as ApiResponse, Target,
};
use zerorgb_core::device::DeviceId;
use zerorgb_core::display::DisplayState;
use zerorgb_core::fan::FanPolicy;
use zerorgb_core::lighting::LightingMode;

use crate::config::{ProfileProvider, ServerInfo, SharedToken, API_VERSION};
use crate::error::HttpError;
use crate::validate::check_command;

/// Largest accepted request body.
pub const MAX_BODY: usize = 1024 * 1024;

pub(crate) struct Ctx {
    pub cp: Arc<dyn ControlPlane>,
    pub profiles: Option<Arc<dyn ProfileProvider>>,
    pub token: SharedToken,
    pub info: ServerInfo,
    pub allowed_origins: Vec<String>,
    pub ws_clients: AtomicUsize,
    pub shutdown: watch::Receiver<bool>,
}

type S = Arc<Ctx>;
type R<T> = Result<T, HttpError>;

pub(crate) const CAPABILITIES: [&str; 8] = [
    "devices", "command", "lighting", "fans", "displays", "profiles", "events", "openapi",
];

/// One documented endpoint; the router and `/v1/openapi.json` are both built from these rows.
pub(crate) struct Route {
    pub method: &'static str,
    /// OpenAPI style path (`/v1/devices/{id}`).
    pub path: &'static str,
    pub summary: &'static str,
    pub auth: bool,
    /// Request body schema name under `components.schemas` (if any).
    pub request: Option<&'static str>,
    /// Success response schema name (None = empty object `{}`).
    pub response: Option<&'static str>,
    pub handler: MethodRouter<S>,
}

pub(crate) fn routes() -> Vec<Route> {
    fn r(
        method: &'static str,
        path: &'static str,
        summary: &'static str,
        request: Option<&'static str>,
        response: Option<&'static str>,
        handler: MethodRouter<S>,
    ) -> Route {
        Route {
            method,
            path,
            summary,
            auth: path != "/v1/info",
            request,
            response,
            handler,
        }
    }
    vec![
        r(
            "get",
            "/v1/info",
            "Server identity and capabilities (no auth)",
            None,
            Some("Info"),
            get(info),
        ),
        r(
            "get",
            "/v1/openapi.json",
            "This document",
            None,
            None,
            get(openapi),
        ),
        r(
            "get",
            "/v1/devices",
            "All devices",
            None,
            Some("DeviceList"),
            get(devices),
        ),
        r(
            "get",
            "/v1/devices/{id}",
            "One device",
            None,
            Some("DeviceSnapshot"),
            get(device),
        ),
        r(
            "post",
            "/v1/command",
            "Execute any Command",
            Some("Command"),
            Some("Empty"),
            post(command),
        ),
        r(
            "put",
            "/v1/lighting",
            "Set lighting on every device",
            Some("LightingAllBody"),
            Some("Empty"),
            put(lighting_all),
        ),
        r(
            "put",
            "/v1/devices/{id}/lighting",
            "Set lighting of a device or one zone",
            Some("LightingBody"),
            Some("Empty"),
            put(lighting),
        ),
        r(
            "put",
            "/v1/devices/{id}/fans/{channel}",
            "Set a fan channel policy",
            Some("FanBody"),
            Some("Empty"),
            put(fan),
        ),
        r(
            "put",
            "/v1/devices/{id}/displays/{display}",
            "Set what a screen shows",
            Some("DisplayBody"),
            Some("Empty"),
            put(display),
        ),
        r(
            "get",
            "/v1/effects",
            "Available lighting effects",
            None,
            None,
            get(effects),
        ),
        r(
            "get",
            "/v1/sensors",
            "Current system sensors",
            None,
            None,
            get(sensors),
        ),
        r(
            "get",
            "/v1/profiles",
            "Profiles and the active one",
            None,
            Some("ProfileList"),
            get(profiles),
        ),
        r(
            "post",
            "/v1/profiles/{id}/apply",
            "Apply a profile",
            None,
            Some("Empty"),
            post(profile_apply),
        ),
        r(
            "get",
            "/v1/events",
            "WebSocket: device list, then events",
            None,
            None,
            get(crate::ws::events),
        ),
    ]
}

pub fn build_router(
    cp: Arc<dyn ControlPlane>,
    profiles: Option<Arc<dyn ProfileProvider>>,
    token: SharedToken,
    info: ServerInfo,
    allowed_origins: Vec<String>,
    shutdown: watch::Receiver<bool>,
) -> Router {
    let ctx = Arc::new(Ctx {
        cp,
        profiles,
        token,
        info,
        allowed_origins: allowed_origins.clone(),
        ws_clients: AtomicUsize::new(0),
        shutdown,
    });
    let mut router = Router::new();
    for route in routes() {
        let path = route.path.replace('{', ":").replace('}', "");
        router = router.route(&path, route.handler);
    }
    let mut router = router
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(ctx.clone(), guard))
        .with_state(ctx);
    if !allowed_origins.is_empty() {
        let origins: Vec<_> = allowed_origins
            .iter()
            .filter_map(|o| o.parse().ok())
            .collect();
        router = router.layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::list(origins))
                .allow_methods([Method::GET, Method::POST, Method::PUT])
                .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]),
        );
    }
    router
}

async fn not_found() -> HttpError {
    HttpError::new(StatusCode::NOT_FOUND, "not_found", "no such endpoint")
}
async fn method_not_allowed() -> HttpError {
    HttpError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "method not allowed for this endpoint",
    )
}

/// Origin check (browsers on other sites) and bearer-token auth.
async fn guard(State(ctx): State<S>, req: Request, next: Next) -> Response {
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        let allowed = origin
            .to_str()
            .is_ok_and(|o| ctx.allowed_origins.iter().any(|a| a == o));
        if !allowed {
            return HttpError::new(
                StatusCode::FORBIDDEN,
                "forbidden_origin",
                "origin not allowed",
            )
            .into_response();
        }
    }
    let public = req.method() == Method::GET && req.uri().path() == "/v1/info";
    if !public {
        let supplied = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, t)| t.trim());
        if !supplied.is_some_and(|t| ctx.token.verify(t)) {
            let mut resp = HttpError::new(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "missing or invalid bearer token",
            )
            .into_response();
            resp.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                "Bearer".parse().expect("static header"),
            );
            return resp;
        }
    }
    next.run(req).await
}

async fn json_body<T: DeserializeOwned>(req: Request) -> R<T> {
    let bytes = axum::body::to_bytes(req.into_body(), MAX_BODY)
        .await
        .map_err(|_| {
            HttpError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                format!("body exceeds {MAX_BODY} bytes"),
            )
        })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| HttpError::bad_request(format!("invalid JSON body: {e}")))
}

fn empty() -> Json<Value> {
    Json(json!({}))
}

async fn run(ctx: &Ctx, cmd: Command) -> R<Json<Value>> {
    check_command(&cmd).await?;
    ctx.cp.execute(cmd, Origin::Api)?;
    Ok(empty())
}

fn all_devices(ctx: &Ctx) -> R<Vec<DeviceSnapshot>> {
    match ctx.cp.query(Query::Devices)? {
        ApiResponse::Devices(d) => Ok(d),
        _ => Err(HttpError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "unexpected response",
        )),
    }
}

async fn info(State(ctx): State<S>) -> Json<Value> {
    Json(json!({
        "api_version": API_VERSION,
        "app_version": ctx.info.app_version,
        "node_id": ctx.info.node_id,
        "hostname": ctx.info.hostname,
        "capabilities": CAPABILITIES,
    }))
}

async fn openapi() -> Json<Value> {
    Json(crate::openapi::spec())
}

async fn devices(State(ctx): State<S>) -> R<Json<Vec<DeviceSnapshot>>> {
    Ok(Json(all_devices(&ctx)?))
}

async fn device(State(ctx): State<S>, Path(id): Path<String>) -> R<Json<DeviceSnapshot>> {
    all_devices(&ctx)?
        .into_iter()
        .find(|d| d.info.id.as_str() == id)
        .map(Json)
        .ok_or_else(|| {
            HttpError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("no such device: {id}"),
            )
        })
}

async fn command(State(ctx): State<S>, req: Request) -> R<Json<Value>> {
    let cmd: Command = json_body(req).await?;
    run(&ctx, cmd).await
}

#[derive(Deserialize)]
struct LightingAllBody {
    mode: LightingMode,
    #[serde(default)]
    ttl_secs: Option<u64>,
}

async fn lighting_all(State(ctx): State<S>, req: Request) -> R<Json<Value>> {
    let b: LightingAllBody = json_body(req).await?;
    run(
        &ctx,
        Command::SetLighting {
            target: Target::All,
            mode: b.mode,
            ttl_secs: b.ttl_secs,
        },
    )
    .await
}

#[derive(Deserialize)]
struct LightingBody {
    mode: LightingMode,
    /// Limit to one zone; absent = every zone of the device.
    #[serde(default)]
    zone: Option<String>,
    #[serde(default)]
    ttl_secs: Option<u64>,
}

async fn lighting(State(ctx): State<S>, Path(id): Path<String>, req: Request) -> R<Json<Value>> {
    let b: LightingBody = json_body(req).await?;
    let device = DeviceId(id);
    let target = match b.zone {
        Some(zone) => Target::Zone { device, zone },
        None => Target::Device { device },
    };
    run(
        &ctx,
        Command::SetLighting {
            target,
            mode: b.mode,
            ttl_secs: b.ttl_secs,
        },
    )
    .await
}

#[derive(Deserialize)]
struct FanBody {
    policy: FanPolicy,
    #[serde(default)]
    ttl_secs: Option<u64>,
}

async fn fan(
    State(ctx): State<S>,
    Path((id, channel)): Path<(String, String)>,
    req: Request,
) -> R<Json<Value>> {
    let b: FanBody = json_body(req).await?;
    run(
        &ctx,
        Command::SetFanPolicy {
            device: DeviceId(id),
            channel,
            policy: b.policy,
            ttl_secs: b.ttl_secs,
        },
    )
    .await
}

#[derive(Deserialize)]
struct DisplayBody {
    state: DisplayState,
    #[serde(default)]
    ttl_secs: Option<u64>,
}

async fn display(
    State(ctx): State<S>,
    Path((id, display)): Path<(String, String)>,
    req: Request,
) -> R<Json<Value>> {
    let b: DisplayBody = json_body(req).await?;
    run(
        &ctx,
        Command::SetDisplay {
            device: DeviceId(id),
            display,
            state: b.state,
            ttl_secs: b.ttl_secs,
        },
    )
    .await
}

async fn effects(State(ctx): State<S>) -> R<Json<Value>> {
    match ctx.cp.query(Query::Effects)? {
        ApiResponse::Effects(e) => Ok(Json(json!(e))),
        _ => Err(HttpError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "unexpected response",
        )),
    }
}

async fn sensors(State(ctx): State<S>) -> R<Json<Value>> {
    match ctx.cp.query(Query::Sensors)? {
        ApiResponse::Sensors(s) => Ok(Json(json!(s))),
        _ => Err(HttpError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "unexpected response",
        )),
    }
}

fn no_profiles() -> HttpError {
    HttpError::new(
        StatusCode::NOT_IMPLEMENTED,
        "not_implemented",
        "this host has no profile support",
    )
}

async fn profiles(State(ctx): State<S>) -> R<Json<Value>> {
    let p = ctx.profiles.as_ref().ok_or_else(no_profiles)?;
    Ok(Json(json!({ "active": p.active(), "profiles": p.list() })))
}

async fn profile_apply(State(ctx): State<S>, Path(id): Path<String>) -> R<Json<Value>> {
    let p = ctx.profiles.clone().ok_or_else(no_profiles)?;
    tokio::task::spawn_blocking(move || p.apply(&id))
        .await
        .map_err(|e| {
            HttpError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string())
        })??;
    Ok(empty())
}
