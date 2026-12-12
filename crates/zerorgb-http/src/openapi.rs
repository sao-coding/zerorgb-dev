//! OpenAPI 3.0 document, generated from the same route table the router is built from, so
//! paths and methods cannot drift. Core payload types are described loosely (`object`) and
//! point to docs/api.md for their full shape.

use serde_json::{json, Map, Value};

use crate::api::{routes, CAPABILITIES};
use crate::config::API_VERSION;

fn schema_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

fn json_content(schema: Value) -> Value {
    json!({ "application/json": { "schema": schema } })
}

fn path_params(path: &str) -> Vec<Value> {
    path.split('/')
        .filter_map(|seg| seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
        .map(|name| {
            json!({ "name": name, "in": "path", "required": true, "schema": { "type": "string" },
                    "description": "Percent-encode characters such as '/' in ids." })
        })
        .collect()
}

pub fn spec() -> Value {
    let mut paths: Map<String, Value> = Map::new();
    for r in routes() {
        let mut op = Map::new();
        op.insert("summary".into(), json!(r.summary));
        op.insert(
            "operationId".into(),
            json!(format!(
                "{}_{}",
                r.method,
                r.path
                    .trim_start_matches("/v1/")
                    .replace(['/', '{', '}', '.'], "_")
            )),
        );
        let params = path_params(r.path);
        if !params.is_empty() {
            op.insert("parameters".into(), Value::Array(params));
        }
        if r.path == "/v1/events" {
            op.insert(
                "parameters".into(),
                json!([{ "name": "telemetry", "in": "query", "required": false,
                         "schema": { "type": "string", "enum": ["0", "1"], "default": "1" },
                         "description": "0 = do not push fan_telemetry events to this client." }]),
            );
        }
        if let Some(req) = r.request {
            op.insert(
                "requestBody".into(),
                json!({ "required": true, "content": json_content(schema_ref(req)) }),
            );
        }
        let ok_schema = match (r.path, r.response) {
            ("/v1/events", _) => None,
            (_, Some(name)) => Some(schema_ref(name)),
            (_, None) => Some(json!({})),
        };
        let mut responses = Map::new();
        if r.path == "/v1/events" {
            responses.insert(
                "101".into(),
                json!({ "description": "Switching Protocols (WebSocket)" }),
            );
        } else {
            responses.insert(
                "200".into(),
                json!({ "description": "OK", "content": json_content(ok_schema.unwrap_or_default()) }),
            );
        }
        for (code, desc) in [
            ("400", "Invalid request"),
            ("404", "Not found"),
            ("422", "Unsupported by the device"),
        ] {
            if r.method != "get" || code == "404" {
                responses.insert(
                    code.into(),
                    json!({ "description": desc, "content": json_content(schema_ref("Error")) }),
                );
            }
        }
        if r.auth {
            op.insert("security".into(), json!([{ "bearerAuth": [] }]));
            responses.insert("401".into(), json!({ "description": "Missing or invalid token", "content": json_content(schema_ref("Error")) }));
        } else {
            op.insert("security".into(), json!([]));
        }
        responses.insert("403".into(), json!({ "description": "Origin not allowed", "content": json_content(schema_ref("Error")) }));
        op.insert("responses".into(), Value::Object(responses));
        paths
            .entry(r.path.to_owned())
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("object")
            .insert(r.method.to_owned(), Value::Object(op));
    }

    let any = |d: &str| json!({ "type": "object", "description": d });
    json!({
        "openapi": "3.0.3",
        "info": {
            "title": "zerorgb native API",
            "version": API_VERSION,
            "description": "Additive changes only within /v1; breaking changes go to /v2. Payload shapes of lighting modes, fan policies and display states are documented in docs/api.md."
        },
        "servers": [{ "url": "http://127.0.0.1:6743" }],
        "paths": paths,
        "components": {
            "securitySchemes": { "bearerAuth": { "type": "http", "scheme": "bearer" } },
            "schemas": {
                "Error": { "type": "object", "required": ["error"], "properties": { "error": {
                    "type": "object", "required": ["code", "message"],
                    "properties": { "code": { "type": "string" }, "message": { "type": "string" } } } } },
                "Empty": { "type": "object" },
                "Info": { "type": "object", "required": ["api_version", "app_version", "node_id", "hostname", "capabilities"],
                    "properties": {
                        "api_version": { "type": "string" }, "app_version": { "type": "string" },
                        "node_id": { "type": "string" }, "hostname": { "type": "string" },
                        "capabilities": { "type": "array", "items": { "type": "string" }, "example": CAPABILITIES } } },
                "DeviceSnapshot": any("Device info, status, lighting per zone, fans, displays, settings, color_correction."),
                "DeviceList": { "type": "array", "items": schema_ref("DeviceSnapshot") },
                "LightingMode": any("{\"mode\":\"off\"|\"static\"|\"effect\"|\"direct\", ...}"),
                "Command": { "type": "object", "required": ["cmd"], "description": "Tagged by `cmd`.",
                    "properties": { "cmd": { "type": "string", "enum": [
                        "set_lighting", "set_fan_policy", "set_display", "set_device_settings",
                        "set_color_correction", "clear_overrides", "rescan", "reload_plugins"] } },
                    "additionalProperties": true },
                "LightingAllBody": { "type": "object", "required": ["mode"], "properties": {
                    "mode": schema_ref("LightingMode"), "ttl_secs": { "type": "integer", "minimum": 0, "nullable": true } } },
                "LightingBody": { "type": "object", "required": ["mode"], "properties": {
                    "mode": schema_ref("LightingMode"), "zone": { "type": "string", "nullable": true },
                    "ttl_secs": { "type": "integer", "minimum": 0, "nullable": true } } },
                "FanBody": { "type": "object", "required": ["policy"], "properties": {
                    "policy": any("{\"mode\":\"fixed\",\"percent\":50} | {\"mode\":\"curve\",\"sensor\":...,\"points\":[...]} | {\"mode\":\"hardware\"}"),
                    "ttl_secs": { "type": "integer", "minimum": 0, "nullable": true } } },
                "DisplayBody": { "type": "object", "required": ["state"], "properties": {
                    "state": any("{\"mode\":{...},\"brightness\":0..100,\"rotation\":0|90|180|270}"),
                    "ttl_secs": { "type": "integer", "minimum": 0, "nullable": true } } },
                "ProfileList": { "type": "object", "required": ["profiles"], "properties": {
                    "active": { "type": "string", "nullable": true },
                    "profiles": { "type": "array", "items": { "type": "object",
                        "required": ["id", "name", "updated_at"],
                        "properties": { "id": { "type": "string" }, "name": { "type": "string" },
                                        "updated_at": { "type": "integer" } } } } } }
            }
        }
    })
}
