//! Wire format for out-of-process clients (named pipe now; reused by WebSocket later).
//! Newline-delimited JSON: one [`ClientMessage`] or [`ServerMessage`] per line.

use crate::{ApiError, Command, Event, Query, Response};
use serde::{Deserialize, Serialize};

/// Windows named pipe path used by the runtime and the CLI.
pub const PIPE_NAME: &str = r"\\.\pipe\zerorgb";

/// Bumped on breaking wire changes.
pub const WIRE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientMessage {
    /// Client-chosen correlation id, echoed in the reply.
    pub id: u64,
    pub body: ClientBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum ClientBody {
    Hello {
        wire_version: u32,
        client: String,
    },
    Execute(Command),
    Query(Query),
    /// After this, the server streams `ServerMessage::Event` lines on this connection.
    Subscribe,
}

// Short-lived per-line messages; boxing `Event` would only complicate adapters.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum ServerMessage {
    Hello {
        wire_version: u32,
        server_version: String,
    },
    Ok {
        id: u64,
    },
    Response {
        id: u64,
        response: Response,
    },
    Error {
        id: u64,
        error: ApiError,
    },
    Event(Event),
}
