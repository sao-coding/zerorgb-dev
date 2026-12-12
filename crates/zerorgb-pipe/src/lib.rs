//! Named-pipe transport for `zerorgb_api::wire` (newline-delimited JSON).
//! Server ACL: current user only (default named-pipe security is acceptable for v0.1).
//!
//! The protocol logic is generic over any `AsyncRead + AsyncWrite` stream; only creating /
//! opening the pipe is Windows-specific. On other platforms `serve` and `PipeClient::connect`
//! return `ErrorKind::Unsupported`.

use std::io;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::sync::broadcast;
use zerorgb_api::wire::{ClientBody, ClientMessage, ServerMessage, WIRE_VERSION};
use zerorgb_api::{ApiError, Command, ControlPlane, ErrorCode, Event, Origin, Query, Response};

/// Client name the CLI sends in `Hello`; such connections get `Origin::Cli`.
pub const CLI_CLIENT_NAME: &str = "zerorgb-cli";

/// Serve forever on `pipe_name` (e.g. `zerorgb_api::wire::PIPE_NAME`). Abort the task to stop.
///
/// Fails immediately if another server already owns `pipe_name` (first-instance check).
pub async fn serve(cp: Arc<dyn ControlPlane>, pipe_name: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        windows::serve(cp, pipe_name).await
    }
    #[cfg(not(windows))]
    {
        let _ = (cp, pipe_name);
        Err(unsupported())
    }
}

#[cfg(not(windows))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "named pipes are only supported on Windows",
    )
}

#[cfg(windows)]
mod windows {
    use super::*;
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};

    const ERROR_PIPE_BUSY: i32 = 231;

    pub(super) async fn serve(cp: Arc<dyn ControlPlane>, pipe_name: &str) -> io::Result<()> {
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(pipe_name)?;
        tracing::info!("listening on {pipe_name}");
        loop {
            if let Err(e) = server.connect().await {
                // A client that vanished between create and connect; start over with a fresh instance.
                tracing::debug!("pipe connect failed: {e}");
                server = ServerOptions::new().create(pipe_name)?;
                continue;
            }
            // Create the next instance before handling this client so new clients never see
            // "pipe not found" while we are busy.
            let next: NamedPipeServer = ServerOptions::new().create(pipe_name)?;
            let client = std::mem::replace(&mut server, next);
            let cp = Arc::clone(&cp);
            tokio::spawn(async move {
                if let Err(e) = handle_connection(cp, client).await {
                    tracing::debug!("pipe connection ended: {e}");
                }
            });
        }
    }

    pub(super) async fn open(
        pipe_name: &str,
    ) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
        // All instances busy: retry briefly (the server creates a new instance per client).
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match ClientOptions::new().open(pipe_name) {
                Ok(c) => return Ok(c),
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY)
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

async fn write_msg<W: AsyncWrite + Unpin>(w: &mut W, msg: &ServerMessage) -> io::Result<()> {
    let mut line = serde_json::to_string(msg).map_err(io::Error::other)?;
    line.push('\n');
    w.write_all(line.as_bytes()).await?;
    w.flush().await
}

/// Serve one client connection: request/response until `Subscribe`, then event streaming.
pub async fn handle_connection<S>(cp: Arc<dyn ControlPlane>, stream: S) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (r, mut w) = tokio::io::split(stream);
    let mut lines = BufReader::new(r).lines();
    let mut origin = Origin::Api;
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let msg: ClientMessage = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(e) => {
                // Echo the id if the line at least carries one.
                let id = serde_json::from_str::<serde_json::Value>(&line)
                    .ok()
                    .and_then(|v| v.get("id").and_then(serde_json::Value::as_u64))
                    .unwrap_or(0);
                let error = ApiError::new(
                    ErrorCode::InvalidArgument,
                    format!("malformed message: {e}"),
                );
                write_msg(&mut w, &ServerMessage::Error { id, error }).await?;
                continue;
            }
        };
        let id = msg.id;
        let reply = match msg.body {
            ClientBody::Hello {
                wire_version,
                client,
            } => {
                if client == CLI_CLIENT_NAME {
                    origin = Origin::Cli;
                }
                if wire_version == WIRE_VERSION {
                    ServerMessage::Hello {
                        wire_version: WIRE_VERSION,
                        server_version: env!("CARGO_PKG_VERSION").to_owned(),
                    }
                } else {
                    let msg = format!(
                        "wire version {wire_version} not supported (server speaks {WIRE_VERSION})"
                    );
                    ServerMessage::Error {
                        id,
                        error: ApiError::new(ErrorCode::Unsupported, msg),
                    }
                }
            }
            ClientBody::Execute(cmd) => match cp.execute(cmd, origin) {
                Ok(()) => ServerMessage::Ok { id },
                Err(error) => ServerMessage::Error { id, error },
            },
            ClientBody::Query(q) => match cp.query(q) {
                Ok(response) => ServerMessage::Response { id, response },
                Err(error) => ServerMessage::Error { id, error },
            },
            ClientBody::Subscribe => {
                // Subscribe before acknowledging so no event in between is lost.
                let rx = cp.subscribe();
                write_msg(&mut w, &ServerMessage::Ok { id }).await?;
                return stream_events(rx, lines, w).await;
            }
        };
        write_msg(&mut w, &reply).await?;
    }
    Ok(())
}

async fn stream_events<R, W>(
    mut rx: broadcast::Receiver<Event>,
    mut lines: Lines<R>,
    mut w: W,
) -> io::Result<()>
where
    R: tokio::io::AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => write_msg(&mut w, &ServerMessage::Event(ev)).await?,
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!("pipe subscriber lagged, dropped {n} event(s)");
                }
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
            },
            // Only used to notice the client going away; further input is ignored.
            line = lines.next_line() => match line {
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return Ok(()),
            },
        }
    }
}

type BoxRead = Box<dyn AsyncRead + Unpin + Send>;
type BoxWrite = Box<dyn AsyncWrite + Unpin + Send>;

pub struct PipeClient {
    reader: Lines<BufReader<BoxRead>>,
    writer: BoxWrite,
    next_id: u64,
    server_version: String,
}

fn invalid_data(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

impl PipeClient {
    /// Connect and perform the `Hello` handshake. A missing pipe (server not running) yields
    /// `ErrorKind::NotFound`.
    pub async fn connect(pipe_name: &str, client_name: &str) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let stream = windows::open(pipe_name).await?;
            Self::from_stream(stream, client_name).await
        }
        #[cfg(not(windows))]
        {
            let _ = (pipe_name, client_name);
            Err(unsupported())
        }
    }

    /// Run the client protocol over any duplex stream (used by tests and other transports).
    pub async fn from_stream<S>(stream: S, client_name: &str) -> io::Result<Self>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (r, w) = tokio::io::split(stream);
        let mut client = Self {
            reader: BufReader::new(Box::new(r) as BoxRead).lines(),
            writer: Box::new(w),
            next_id: 1,
            server_version: String::new(),
        };
        client
            .send(ClientMessage {
                id: 0,
                body: ClientBody::Hello {
                    wire_version: WIRE_VERSION,
                    client: client_name.to_owned(),
                },
            })
            .await?;
        loop {
            match client.read_msg().await? {
                Some(ServerMessage::Hello { server_version, .. }) => {
                    client.server_version = server_version;
                    return Ok(client);
                }
                Some(ServerMessage::Error { error, .. }) => {
                    return Err(io::Error::new(io::ErrorKind::Unsupported, error.message));
                }
                Some(_) => continue,
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
    }

    /// Server version reported in the handshake.
    pub fn server_version(&self) -> &str {
        &self.server_version
    }

    pub async fn execute(&mut self, cmd: Command) -> io::Result<Result<(), ApiError>> {
        match self.request(ClientBody::Execute(cmd)).await? {
            ServerMessage::Ok { .. } => Ok(Ok(())),
            ServerMessage::Error { error, .. } => Ok(Err(error)),
            other => Err(invalid_data(format!("unexpected reply: {other:?}"))),
        }
    }

    pub async fn query(&mut self, q: Query) -> io::Result<Result<Response, ApiError>> {
        match self.request(ClientBody::Query(q)).await? {
            ServerMessage::Response { response, .. } => Ok(Ok(response)),
            ServerMessage::Error { error, .. } => Ok(Err(error)),
            other => Err(invalid_data(format!("unexpected reply: {other:?}"))),
        }
    }

    /// Switch this connection to event streaming. Then call `next_event` repeatedly.
    pub async fn subscribe(&mut self) -> io::Result<()> {
        match self.request(ClientBody::Subscribe).await? {
            ServerMessage::Ok { .. } => Ok(()),
            ServerMessage::Error { error, .. } => Err(io::Error::other(error.message)),
            other => Err(invalid_data(format!("unexpected reply: {other:?}"))),
        }
    }

    /// Next streamed event; `None` when the server closed the connection.
    pub async fn next_event(&mut self) -> io::Result<Option<Event>> {
        loop {
            match self.read_msg().await? {
                Some(ServerMessage::Event(ev)) => return Ok(Some(ev)),
                Some(_) => continue,
                None => return Ok(None),
            }
        }
    }

    async fn request(&mut self, body: ClientBody) -> io::Result<ServerMessage> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(ClientMessage { id, body }).await?;
        loop {
            let msg = self.read_msg().await?.ok_or(io::ErrorKind::UnexpectedEof)?;
            let reply_id = match &msg {
                ServerMessage::Ok { id }
                | ServerMessage::Response { id, .. }
                | ServerMessage::Error { id, .. } => *id,
                // Events / stray hellos are not replies.
                _ => continue,
            };
            if reply_id == id {
                return Ok(msg);
            }
        }
    }

    async fn send(&mut self, msg: ClientMessage) -> io::Result<()> {
        let mut line = serde_json::to_string(&msg).map_err(io::Error::other)?;
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await
    }

    async fn read_msg(&mut self) -> io::Result<Option<ServerMessage>> {
        loop {
            let Some(line) = self.reader.next_line().await? else {
                return Ok(None);
            };
            if line.trim().is_empty() {
                continue;
            }
            return serde_json::from_str(&line)
                .map(Some)
                .map_err(|e| invalid_data(format!("bad server message: {e}")));
        }
    }
}
