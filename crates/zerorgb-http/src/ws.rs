//! `GET /v1/events` WebSocket.

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use zerorgb_api::{Command, Event, Origin, Query as ApiQuery, Response as ApiResponse};

use crate::api::{Ctx, MAX_BODY};
use crate::error::{code_str, HttpError};

const MAX_WS_CLIENTS: usize = 64;
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) async fn events(
    State(ctx): State<Arc<Ctx>>,
    Query(q): Query<HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> Response {
    let telemetry = !matches!(
        q.get("telemetry").map(String::as_str),
        Some("0" | "false" | "off")
    );
    if ctx.ws_clients.fetch_add(1, Ordering::SeqCst) >= MAX_WS_CLIENTS {
        ctx.ws_clients.fetch_sub(1, Ordering::SeqCst);
        return HttpError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "too_many_clients",
            "too many WebSocket clients",
        )
        .into_response();
    }
    ws.max_message_size(MAX_BODY)
        .on_upgrade(move |sock| async move {
            run(&ctx, sock, telemetry).await;
            ctx.ws_clients.fetch_sub(1, Ordering::SeqCst);
        })
}

async fn send(sock: &mut WebSocket, v: Value) -> bool {
    matches!(
        tokio::time::timeout(SEND_TIMEOUT, sock.send(Message::Text(v.to_string()))).await,
        Ok(Ok(()))
    )
}

async fn send_devices(ctx: &Ctx, sock: &mut WebSocket) -> bool {
    match ctx.cp.query(ApiQuery::Devices) {
        Ok(ApiResponse::Devices(list)) => {
            send(sock, json!({ "event": "devices", "data": list })).await
        }
        Ok(_) => true,
        Err(e) => send(
            sock,
            json!({ "event": "error", "data": { "code": code_str(e.code), "message": e.message } }),
        )
        .await,
    }
}

#[derive(Deserialize)]
struct Frame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    command: Option<Command>,
}

async fn handle_frame(ctx: &Ctx, text: &str) -> Value {
    let frame: Frame = match serde_json::from_str(text) {
        Ok(f) => f,
        Err(e) => {
            return json!({ "event": "command_result", "data": { "id": null, "ok": false,
                "error": { "code": "invalid_argument", "message": e.to_string() } } })
        }
    };
    let result = match (frame.kind.as_str(), frame.command) {
        ("command", Some(cmd)) => match crate::validate::check_command(&cmd).await {
            Ok(()) => ctx.cp.execute(cmd, Origin::Api),
            Err(e) => Err(e),
        },
        ("command", None) => Err(zerorgb_api::ApiError::new(
            zerorgb_api::ErrorCode::InvalidArgument,
            "missing \"command\"",
        )),
        (other, _) => Err(zerorgb_api::ApiError::new(
            zerorgb_api::ErrorCode::InvalidArgument,
            format!("unknown frame type {other:?}"),
        )),
    };
    match result {
        Ok(()) => json!({ "event": "command_result", "data": { "id": frame.id, "ok": true } }),
        Err(e) => json!({ "event": "command_result", "data": { "id": frame.id, "ok": false,
            "error": { "code": code_str(e.code), "message": e.message } } }),
    }
}

async fn run(ctx: &Ctx, mut sock: WebSocket, telemetry: bool) {
    // Subscribe first so nothing between the snapshot and the first event is lost.
    let mut rx = ctx.cp.subscribe();
    let mut shutdown = ctx.shutdown.clone();
    if !send_devices(ctx, &mut sock).await {
        return;
    }
    loop {
        tokio::select! {
            _ = async { let _ = shutdown.wait_for(|v| *v).await; } => break,
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    if !telemetry && matches!(ev, Event::FanTelemetry { .. }) {
                        continue;
                    }
                    let Ok(v) = serde_json::to_value(&ev) else { continue };
                    if !send(&mut sock, v).await {
                        break;
                    }
                }
                // Missed events: tell the client and resend the full state.
                Err(RecvError::Lagged(n)) => {
                    if !send(&mut sock, json!({ "event": "resync", "data": { "missed": n } })).await
                        || !send_devices(ctx, &mut sock).await
                    {
                        break;
                    }
                }
                Err(RecvError::Closed) => break,
            },
            msg = sock.recv() => match msg {
                Some(Ok(Message::Text(t))) => {
                    let reply = handle_frame(ctx, &t).await;
                    if !send(&mut sock, reply).await {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
}
