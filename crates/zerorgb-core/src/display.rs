//! Device screens (e.g. LCD fans, AIO pump screens).
//!
//! Division of work: the **runtime** decodes user media (images, animated GIFs), applies fit and
//! rotation, resizes to the panel and encodes it in the panel's format. **Drivers** only receive
//! ready-to-send [`EncodedImage`]s. This keeps image codecs out of plugins.

use crate::Rgb;
use serde::{Deserialize, Serialize};

/// One screen exposed by a device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// Unique within the device, e.g. "lcd".
    pub id: String,
    pub name: String,
    /// Panel resolution in pixels, in the panel's native orientation.
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub shape: DisplayShape,
    /// Encoding the device accepts.
    #[serde(default)]
    pub format: ImageFormat,
    /// Max useful frame rate for animations. The runtime never sends faster than this.
    #[serde(default = "default_display_fps")]
    pub max_fps: u32,
    /// Largest encoded frame the device accepts, if limited. The runtime lowers encoder quality
    /// until a frame fits.
    #[serde(default)]
    pub max_bytes: Option<u32>,
    /// Whether [`crate::DeviceDriver::set_display_brightness`] is implemented.
    #[serde(default)]
    pub has_brightness: bool,
    /// Some panels fall back to their built-in content when no frame arrives for a while. When
    /// set, the runtime re-sends the current frame at least this often (milliseconds), even for
    /// static images. `None` = send once.
    #[serde(default)]
    pub keepalive_ms: Option<u32>,
    /// Clockwise rotation (0, 90, 180, 270) the runtime applies after the user's own rotation, to
    /// compensate a panel that is mounted turned. The user sees the image upright at rotation 0.
    #[serde(default)]
    pub rotation_offset: u16,
}

fn default_display_fps() -> u32 {
    20
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayShape {
    #[default]
    Rect,
    /// Round panel; pixels outside the inscribed circle are invisible.
    Circle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    /// Baseline JPEG, 8-bit YCbCr.
    #[default]
    Jpeg,
    /// Raw RGB888, row-major, no padding.
    Rgb888,
    /// Raw RGB565 little-endian, row-major.
    Rgb565Le,
}

/// What a screen should show (user-facing state, persisted like lighting modes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DisplayMode {
    /// Black frame (and brightness 0 when supported).
    Off,
    /// Solid color.
    Color { color: Rgb },
    /// Image or animated GIF from a local file. Animated media loops at its own frame timing,
    /// capped at the display's `max_fps`.
    Media {
        path: String,
        #[serde(default)]
        fit: FitMode,
    },
    /// Live sensor gauge drawn by the runtime (refreshed about once per second).
    Gauge {
        /// Built-in gauge style id: `"ring"` (default) or `"minimal"`.
        #[serde(default = "default_gauge_style")]
        style: String,
        /// Sensor key from the sensor hub, e.g. `"gpu0:temp"`, `"system:cpu.temp"`, `"system:cpu.load"`.
        sensor: String,
        /// Optional short label (defaults to a name derived from the sensor key, e.g. `GPU`, `CPU`).
        #[serde(default)]
        label: Option<String>,
        /// Gauge scale minimum.
        #[serde(default)]
        min: f32,
        /// Gauge scale maximum.
        #[serde(default = "default_gauge_max")]
        max: f32,
        /// Primary accent color (arc / highlight).
        #[serde(default = "default_gauge_accent")]
        accent: Rgb,
        /// Background color (used when `background` is `None`).
        #[serde(default)]
        background_color: Rgb,
        /// Optional static image or animated GIF used as background (dimmed for legibility).
        #[serde(default)]
        background: Option<String>,
    },
    /// Widget panel for wide screens (e.g. 8.8" 1920x480): system clock plus several sensors.
    Panel {
        /// Built-in panel layout id: `"dashboard"` (default) or `"minimal_bar"`.
        #[serde(default = "default_panel_layout")]
        layout: String,
        /// Optional ordered sensor keys bound to the layout's slots (defaults to
        /// [`default_panel_sensors`]; at most [`PANEL_MAX_SLOTS`] are shown).
        #[serde(default)]
        sensors: Vec<String>,
        /// Primary accent color.
        #[serde(default = "default_gauge_accent")]
        accent: Rgb,
        /// Background color (used when `background` is `None`).
        #[serde(default)]
        background_color: Rgb,
        /// Optional static image or animated GIF used as background (dimmed for legibility).
        #[serde(default)]
        background: Option<String>,
    },
}

/// Panel layouts the renderer knows.
pub const PANEL_LAYOUTS: [&str; 2] = ["dashboard", "minimal_bar"];
/// Most sensor slots a panel layout shows.
pub const PANEL_MAX_SLOTS: usize = 4;

pub fn default_panel_layout() -> String {
    "dashboard".into()
}

/// Sensors a panel shows when none are configured.
pub fn default_panel_sensors() -> Vec<String> {
    ["gpu0:temp", "gpu0:load", "system:cpu.load", "system:ram.load"].map(String::from).to_vec()
}

/// Gauge styles the renderer knows.
pub const GAUGE_STYLES: [&str; 2] = ["ring", "minimal"];

pub fn default_gauge_style() -> String {
    "ring".into()
}

fn default_gauge_max() -> f32 {
    100.0
}

fn default_gauge_accent() -> Rgb {
    Rgb::new(0x00, 0xe5, 0xff)
}

impl Default for DisplayMode {
    /// Untouched screens keep whatever the device shows; the runtime only sends something
    /// once the user picks a mode. This default is used for brand-new state entries.
    fn default() -> Self {
        DisplayMode::Off
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    /// Fill the panel, cropping the overflow (center crop).
    #[default]
    Cover,
    /// Fit inside the panel, letterboxed with black.
    Contain,
    Stretch,
}

/// Full per-screen user state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayState {
    #[serde(default)]
    pub mode: DisplayMode,
    /// 0..=100. Applied with `set_display_brightness` when supported.
    #[serde(default = "d80")]
    pub brightness: u8,
    /// Clockwise rotation applied by the runtime before encoding: 0, 90, 180 or 270.
    #[serde(default)]
    pub rotation: u16,
}

fn d80() -> u8 {
    80
}

impl Default for DisplayState {
    fn default() -> Self {
        Self { mode: DisplayMode::default(), brightness: 80, rotation: 0 }
    }
}

/// One encoded frame, ready for the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedImage {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}
