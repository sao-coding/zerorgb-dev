//! Input checks done before a command reaches the control plane.

use std::path::{Component, Path};
use zerorgb_api::{ApiError, Command, ErrorCode};
use zerorgb_core::display::DisplayMode;

/// Same limit and file types as the app's media preview.
const MAX_MEDIA_BYTES: u64 = 32 * 1024 * 1024;
const MEDIA_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "gif"];

fn invalid(msg: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidArgument, msg)
}

/// A media path must be a local absolute path to an existing png/jpg/gif of at most 32 MiB.
/// URLs, UNC paths (`\\host\share`) and `..` components are refused so that a network client
/// cannot make the app touch remote locations.
pub async fn check_media_path(path: &str) -> Result<(), ApiError> {
    if path.trim().is_empty() {
        return Err(invalid("media path is empty"));
    }
    if path.contains('\0')
        || path.contains("://")
        || path.starts_with("\\\\")
        || path.starts_with("//")
    {
        return Err(invalid("media path must be a local file path"));
    }
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err(invalid("media path must be absolute"));
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(invalid("media path must not contain '..'"));
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !MEDIA_EXTENSIONS.contains(&ext.as_str()) {
        return Err(invalid(format!(
            "unsupported media type (allowed: {})",
            MEDIA_EXTENSIONS.join(", ")
        )));
    }
    let meta = tokio::fs::metadata(p).await.map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ApiError::new(ErrorCode::NotFound, "media file not found"),
        _ => invalid(format!("media file not readable: {e}")),
    })?;
    if !meta.is_file() {
        return Err(invalid("media path is not a file"));
    }
    if meta.len() > MAX_MEDIA_BYTES {
        return Err(invalid("media file is larger than 32 MiB"));
    }
    Ok(())
}

/// Validates everything in `cmd` the HTTP layer is responsible for.
pub async fn check_command(cmd: &Command) -> Result<(), ApiError> {
    if let Command::SetDisplay { state, .. } = cmd {
        match &state.mode {
            DisplayMode::Media { path, .. } => check_media_path(path).await?,
            DisplayMode::Gauge {
                background: Some(p),
                ..
            }
            | DisplayMode::Panel {
                background: Some(p),
                ..
            } => check_media_path(p).await?,
            _ => {}
        }
    }
    Ok(())
}
