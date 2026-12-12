//! `zerorgb` command line client. Talks to the running app over the named pipe.
//!
//! Exit codes: 0 ok, 1 API / usage error, 2 not running (cannot connect) or connection lost.

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use comfy_table::{presets, Table};
use std::path::PathBuf;
use std::process::ExitCode;
use zerorgb_api::wire::PIPE_NAME;
use zerorgb_api::{ApiError, Command, DeviceSnapshot, ErrorCode, Event, Query, Response, Target};
use zerorgb_core::display::{DisplayInfo, DisplayMode, DisplayState, FitMode};
use zerorgb_core::fan::FanPolicy;
use zerorgb_core::lighting::{EffectDescriptor, EffectParams, LightingMode};
use zerorgb_core::settings::{DeviceSettings, SettingDescriptor, SettingKind, SettingValue};
use zerorgb_core::{DeviceId, Rgb};
use zerorgb_pipe::{PipeClient, CLI_CLIENT_NAME};

#[derive(Parser)]
#[command(
    name = "zerorgb",
    version,
    about = "Control a running zerorgb instance"
)]
struct Cli {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,
    /// Named pipe to connect to.
    #[arg(long, global = true, default_value = PIPE_NAME)]
    pipe: String,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Runtime status.
    Status,
    /// List devices with their zones and fans.
    Devices,
    /// List built-in effects and the hardware effects (`hw:...`) each device zone offers.
    Effects,
    /// List plugins.
    Plugins,
    /// List system sensors and their current values (keys usable in fan curves).
    Sensors,
    /// Lighting control.
    #[command(subcommand)]
    Light(LightCmd),
    /// Fan / pump control.
    #[command(subcommand)]
    Fan(FanCmd),
    /// Per-device settings: list them, or change them (the device is re-initialized).
    Settings {
        /// Device id (or a unique prefix).
        device: String,
        #[command(subcommand)]
        action: Option<SettingsCmd>,
    },
    /// Control a device screen. TARGET: <device-id>#<display> (the `#<display>` part may be left
    /// out when the device has a single screen).
    Display(DisplayArgs),
    /// Clear overrides (lighting, fans and screens) under a target (default: all).
    Clear { target: Option<String> },
    /// Re-enumerate HID devices.
    Rescan,
    /// Reload plugins from disk, then rescan.
    Reload,
    /// Stream events until interrupted.
    Watch,
}

#[derive(Subcommand)]
enum LightCmd {
    /// Set a static color or an effect. TARGET: all | <device-id> | <device-id>#<zone>.
    Set(LightSet),
    /// Turn lighting off.
    Off {
        target: String,
        /// Temporary override for N seconds (0 = until cleared) instead of changing your settings.
        #[arg(long)]
        ttl: Option<u64>,
    },
}

#[derive(Args)]
#[command(group(ArgGroup::new("what").required(true).args(["color", "effect"])))]
struct LightSet {
    target: String,
    /// Static color, e.g. ff0080 or #ff0080.
    #[arg(long, value_parser = parse_color)]
    color: Option<Rgb>,
    /// Effect id (see `zerorgb effects`); `hw:<name>` runs a hardware effect on the device itself.
    #[arg(long)]
    effect: Option<String>,
    /// Effect speed 0-100.
    #[arg(long, conflicts_with = "color", value_parser = clap::value_parser!(u8).range(0..=100))]
    speed: Option<u8>,
    /// Effect brightness 0-100.
    #[arg(long, conflicts_with = "color", value_parser = clap::value_parser!(u8).range(0..=100))]
    brightness: Option<u8>,
    /// Effect palette, comma-separated hex colors.
    #[arg(long, conflicts_with = "color", value_delimiter = ',', value_parser = parse_color)]
    colors: Vec<Rgb>,
    /// Reverse effect direction.
    #[arg(long, conflicts_with = "color")]
    reverse: bool,
    /// Temporary override for N seconds (0 = until cleared) instead of changing your settings.
    #[arg(long)]
    ttl: Option<u64>,
}

#[derive(Subcommand)]
enum SettingsCmd {
    /// Change settings: `KEY=VALUE ...` (bool: true/false, int: a number, choice: an option value)
    /// and/or `--reset KEY` to go back to the default. The device is re-initialized.
    Set {
        /// `key=value` pairs.
        assignments: Vec<String>,
        /// Reset this setting to its default (repeatable).
        #[arg(long = "reset", value_name = "KEY")]
        reset: Vec<String>,
    },
}

#[derive(Args)]
struct DisplayArgs {
    /// `<device-id>#<display>`.
    target: String,
    /// Backlight 0-100 (default: keep the current value).
    #[arg(long, global = true, value_parser = clap::value_parser!(u8).range(0..=100))]
    brightness: Option<u8>,
    /// Clockwise rotation applied to the media (default: keep the current value).
    #[arg(long, global = true, value_parser = parse_rotation)]
    rotate: Option<u16>,
    /// Temporary override for N seconds (0 = until cleared) instead of changing your settings.
    #[arg(long, global = true)]
    ttl: Option<u64>,
    #[command(subcommand)]
    action: DisplayAction,
}

#[derive(Subcommand)]
enum DisplayAction {
    /// Show an image or animated GIF (JPEG, PNG, GIF).
    Image {
        path: PathBuf,
        #[arg(long, value_enum, default_value = "cover")]
        fit: FitArg,
    },
    /// Fill the screen with one color, e.g. ff0080 (quote `#ff0080` in shells that treat # as a comment).
    Color {
        #[arg(value_parser = parse_color)]
        color: Rgb,
    },
    /// Live sensor gauge (see `zerorgb sensors` for keys), e.g. `gauge --sensor gpu0:temp --label GPU`.
    Gauge {
        /// Sensor key, e.g. gpu0:temp, system:cpu.temp, system:cpu.load.
        #[arg(long)]
        sensor: String,
        /// Gauge style: ring (default) or minimal.
        #[arg(long, default_value = "ring")]
        style: String,
        /// Short label under the value (default: derived from the sensor).
        #[arg(long)]
        label: Option<String>,
        /// Scale minimum.
        #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
        min: f32,
        /// Scale maximum.
        #[arg(long, default_value_t = 100.0, allow_negative_numbers = true)]
        max: f32,
        /// Accent color, rrggbb.
        #[arg(long, value_parser = parse_color, default_value = "00e5ff")]
        accent: Rgb,
        /// Background color, rrggbb.
        #[arg(long = "bg", value_parser = parse_color, default_value = "0b0d12")]
        bg: Rgb,
        /// Background image (JPEG, PNG) or animated GIF, dimmed for legibility.
        #[arg(long)]
        background: Option<PathBuf>,
    },
    /// Widget panel for wide screens (clock + sensors), e.g.
    /// `panel --layout dashboard --sensors gpu0:temp,gpu0:load,system:cpu.load,system:ram.load --accent 00e5ff`.
    Panel {
        /// Layout: dashboard (default, four ring cards) or minimal_bar (four progress bars).
        #[arg(long, default_value = "dashboard")]
        layout: String,
        /// Comma separated sensor keys for the slots, in order (default: gpu0:temp,gpu0:load,system:cpu.load,system:ram.load).
        #[arg(long, value_delimiter = ',')]
        sensors: Vec<String>,
        /// Accent color, rrggbb.
        #[arg(long, value_parser = parse_color, default_value = "00e5ff")]
        accent: Rgb,
        /// Background color, rrggbb.
        #[arg(long = "bg", value_parser = parse_color, default_value = "0b0d12")]
        bg: Rgb,
        /// Background image or animated GIF, dimmed for legibility.
        #[arg(long)]
        background: Option<PathBuf>,
    },
    /// Black screen (and backlight off where supported).
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum FitArg {
    /// Fill the screen, cropping the overflow.
    Cover,
    /// Fit inside the screen, black bars around.
    Contain,
    /// Stretch to the screen size.
    Stretch,
}

impl From<FitArg> for FitMode {
    fn from(f: FitArg) -> Self {
        match f {
            FitArg::Cover => FitMode::Cover,
            FitArg::Contain => FitMode::Contain,
            FitArg::Stretch => FitMode::Stretch,
        }
    }
}

fn parse_rotation(s: &str) -> Result<u16, String> {
    match s.parse::<u16>() {
        Ok(r @ (0 | 90 | 180 | 270)) => Ok(r),
        _ => Err(format!(
            "invalid rotation {s:?} (expected 0, 90, 180 or 270)"
        )),
    }
}

#[derive(Subcommand)]
enum FanCmd {
    /// Set a fixed duty or hand control back to the hardware.
    #[command(group(ArgGroup::new("policy").required(true).args(["percent", "hardware"])))]
    Set {
        device: String,
        channel: String,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100))]
        percent: Option<u8>,
        #[arg(long)]
        hardware: bool,
        /// Temporary override for N seconds (0 = until cleared).
        #[arg(long)]
        ttl: Option<u64>,
    },
}

fn parse_color(s: &str) -> Result<Rgb, String> {
    Rgb::from_hex(s.trim()).ok_or_else(|| format!("invalid color {s:?} (expected rrggbb)"))
}

enum CliError {
    /// Could not connect to the pipe.
    NotRunning,
    /// Connection broke mid-way.
    Io(std::io::Error),
    Api(ApiError),
}

impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        CliError::Io(e)
    }
}

impl From<ApiError> for CliError {
    fn from(e: ApiError) -> Self {
        CliError::Api(e)
    }
}

type CliResult<T> = Result<T, CliError>;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let (code, kind, message) = match e {
                CliError::NotRunning => (
                    2,
                    "not_running".to_owned(),
                    "zerorgb is not running".to_owned(),
                ),
                CliError::Io(e) => (2, "io".to_owned(), format!("connection error: {e}")),
                CliError::Api(e) => (1, error_code_name(e.code), e.message),
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "error": { "code": kind, "message": message } })
                );
            } else {
                eprintln!("error: {message}");
            }
            ExitCode::from(code)
        }
    }
}

fn error_code_name(code: ErrorCode) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "internal".into())
}

async fn run(cli: Cli) -> CliResult<()> {
    let mut client = PipeClient::connect(&cli.pipe, CLI_CLIENT_NAME)
        .await
        .map_err(|_| CliError::NotRunning)?;
    let json = cli.json;
    match cli.cmd {
        Cmd::Status => {
            let r = query(&mut client, Query::Status).await?;
            let Response::Status(s) = &r else {
                return unexpected(&r);
            };
            if json {
                return print_json(&s);
            }
            println!("version   {}", s.version);
            println!("uptime    {}s", s.uptime_secs);
            println!("devices   {}", s.device_count);
            println!("plugins   {}", s.plugin_count);
            for d in &s.plugin_dirs {
                println!("plugin dir {d}");
            }
            Ok(())
        }
        Cmd::Devices => {
            let devs = devices(&mut client).await?;
            if json {
                return print_json(&devs);
            }
            print_devices(&devs);
            Ok(())
        }
        Cmd::Effects => {
            let r = query(&mut client, Query::Effects).await?;
            let Response::Effects(list) = &r else {
                return unexpected(&r);
            };
            let devs = devices(&mut client).await?;
            let hardware = hardware_effects(&devs);
            if json {
                return print_json(&effects_json(list, &hardware));
            }
            let mut t = table(&["ID", "NAME", "COLORS", "SPEED"]);
            for e in list {
                t.add_row(vec![
                    e.id.clone(),
                    e.name.clone(),
                    e.color_count.to_string(),
                    yes_no(e.uses_speed),
                ]);
            }
            println!("{t}");
            if !hardware.is_empty() {
                let mut hw = table(&["TARGET", "ID", "NAME", "COLORS", "SPEED"]);
                for (target, e) in &hardware {
                    hw.add_row(vec![
                        target.clone(),
                        e.id.clone(),
                        e.name.clone(),
                        e.color_count.to_string(),
                        yes_no(e.uses_speed),
                    ]);
                }
                println!(
                    "
Hardware effects (run by the device itself):
{hw}"
                );
            }
            Ok(())
        }
        Cmd::Plugins => {
            let r = query(&mut client, Query::Plugins).await?;
            let Response::Plugins(list) = &r else {
                return unexpected(&r);
            };
            if json {
                return print_json(list);
            }
            let mut t = table(&["ID", "NAME", "VERSION", "STATUS", "PATH"]);
            for p in list {
                let status = p
                    .error
                    .as_deref()
                    .map_or("ok".to_owned(), |e| format!("error: {e}"));
                t.add_row(vec![
                    p.id.clone(),
                    p.name.clone(),
                    p.version.clone(),
                    status,
                    p.path.clone(),
                ]);
            }
            println!("{t}");
            Ok(())
        }
        Cmd::Sensors => {
            let r = query(&mut client, Query::Sensors).await?;
            let Response::Sensors(list) = &r else {
                return unexpected(&r);
            };
            if json {
                return print_json(list);
            }
            let mut t = table(&["KEY", "LABEL", "VALUE", "SOURCE"]);
            for s in list {
                use zerorgb_core::sensor::SensorUnit as U;
                let unit = match s.unit {
                    U::Celsius => " °C",
                    U::Rpm => " RPM",
                    U::Percent => " %",
                    U::Watts => " W",
                    U::Mhz => " MHz",
                    U::Megabytes => " MB",
                    U::Other => "",
                };
                t.add_row(vec![
                    s.key.clone(),
                    s.label.clone(),
                    format!("{:.1}{unit}", s.value),
                    s.source.clone(),
                ]);
            }
            println!("{t}");
            Ok(())
        }
        Cmd::Light(LightCmd::Set(a)) => {
            let target = resolve_target(&mut client, &a.target).await?;
            let mode = match (a.color, a.effect) {
                (Some(color), _) => LightingMode::Static { color },
                (None, Some(effect)) => {
                    let d = EffectParams::default();
                    LightingMode::Effect {
                        effect,
                        params: EffectParams {
                            speed: a.speed.unwrap_or(d.speed),
                            brightness: a.brightness.unwrap_or(d.brightness),
                            colors: a.colors,
                            reverse: a.reverse,
                        },
                    }
                }
                (None, None) => unreachable!("clap requires --color or --effect"),
            };
            exec(
                &mut client,
                Command::SetLighting {
                    target,
                    mode,
                    ttl_secs: a.ttl,
                },
                json,
            )
            .await
        }
        Cmd::Light(LightCmd::Off { target, ttl }) => {
            let target = resolve_target(&mut client, &target).await?;
            exec(
                &mut client,
                Command::SetLighting {
                    target,
                    mode: LightingMode::Off,
                    ttl_secs: ttl,
                },
                json,
            )
            .await
        }
        Cmd::Fan(FanCmd::Set {
            device,
            channel,
            percent,
            hardware,
            ttl,
        }) => {
            let devs = devices(&mut client).await?;
            let device = resolve_device(&devs, &device)?;
            let policy = match (percent, hardware) {
                (Some(p), _) => FanPolicy::Fixed { percent: p },
                _ => FanPolicy::Hardware,
            };
            exec(
                &mut client,
                Command::SetFanPolicy {
                    device,
                    channel,
                    policy,
                    ttl_secs: ttl,
                },
                json,
            )
            .await
        }
        Cmd::Settings { device, action } => {
            let devs = devices(&mut client).await?;
            let id = resolve_device(&devs, &device)?;
            let snap = devs
                .iter()
                .find(|d| d.info.id == id)
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "device vanished"))?;
            match action {
                None => {
                    if json {
                        return print_json(&settings_json(snap));
                    }
                    print_settings(snap);
                    Ok(())
                }
                Some(SettingsCmd::Set { assignments, reset }) => {
                    if assignments.is_empty() && reset.is_empty() {
                        return Err(ApiError::new(
                            ErrorCode::InvalidArgument,
                            "nothing to do: give KEY=VALUE pairs and/or --reset KEY",
                        )
                        .into());
                    }
                    let values = parse_assignments(&snap.info.settings, &assignments)?;
                    let cmd = Command::SetDeviceSettings {
                        device: id,
                        values,
                        reset,
                    };
                    if !json {
                        eprintln!("note: the device is re-initialized to apply the settings");
                    }
                    exec(&mut client, cmd, json).await
                }
            }
        }
        Cmd::Display(a) => {
            let devs = devices(&mut client).await?;
            let (device, display) = parse_display_target(&devs, &a.target)?;
            let current = devs
                .iter()
                .find(|d| d.info.id == device)
                .and_then(|d| d.displays.get(&display))
                .map(|s| s.state.clone())
                .unwrap_or_default();
            let mode = match a.action {
                DisplayAction::Image { path, fit } => {
                    let path = std::path::absolute(&path).map_err(|e| {
                        ApiError::new(
                            ErrorCode::InvalidArgument,
                            format!("{}: {e}", path.display()),
                        )
                    })?;
                    if !path.is_file() {
                        return Err(ApiError::new(
                            ErrorCode::NotFound,
                            format!("no such file: {}", path.display()),
                        )
                        .into());
                    }
                    DisplayMode::Media {
                        path: path.display().to_string(),
                        fit: fit.into(),
                    }
                }
                DisplayAction::Color { color } => DisplayMode::Color { color },
                DisplayAction::Gauge {
                    sensor,
                    style,
                    label,
                    min,
                    max,
                    accent,
                    bg,
                    background,
                } => {
                    let background = match background {
                        Some(p) => {
                            let p = std::path::absolute(&p).map_err(|e| {
                                ApiError::new(
                                    ErrorCode::InvalidArgument,
                                    format!("{}: {e}", p.display()),
                                )
                            })?;
                            if !p.is_file() {
                                return Err(ApiError::new(
                                    ErrorCode::NotFound,
                                    format!("no such file: {}", p.display()),
                                )
                                .into());
                            }
                            Some(p.display().to_string())
                        }
                        None => None,
                    };
                    DisplayMode::Gauge {
                        style,
                        sensor,
                        label,
                        min,
                        max,
                        accent,
                        background_color: bg,
                        background,
                        accent_end: None,
                        text_color: Rgb::WHITE,
                        sublabel: None,
                    }
                }
                DisplayAction::Panel {
                    layout,
                    sensors,
                    accent,
                    bg,
                    background,
                } => {
                    let background = match background {
                        Some(p) => {
                            let p = std::path::absolute(&p).map_err(|e| {
                                ApiError::new(
                                    ErrorCode::InvalidArgument,
                                    format!("{}: {e}", p.display()),
                                )
                            })?;
                            if !p.is_file() {
                                return Err(ApiError::new(
                                    ErrorCode::NotFound,
                                    format!("no such file: {}", p.display()),
                                )
                                .into());
                            }
                            Some(p.display().to_string())
                        }
                        None => None,
                    };
                    DisplayMode::Panel {
                        layout,
                        sensors,
                        accent,
                        background_color: bg,
                        background,
                        widgets: Vec::new(),
                    }
                }
                DisplayAction::Off => DisplayMode::Off,
            };
            let state = DisplayState {
                mode,
                brightness: a.brightness.unwrap_or(current.brightness),
                rotation: a.rotate.unwrap_or(current.rotation),
            };
            exec(
                &mut client,
                Command::SetDisplay {
                    device,
                    display,
                    state,
                    ttl_secs: a.ttl,
                },
                json,
            )
            .await
        }
        Cmd::Clear { target } => {
            let target = match target {
                Some(t) => resolve_target(&mut client, &t).await?,
                None => Target::All,
            };
            exec(&mut client, Command::ClearOverrides { target }, json).await
        }
        Cmd::Rescan => exec(&mut client, Command::Rescan, json).await,
        Cmd::Reload => exec(&mut client, Command::ReloadPlugins, json).await,
        Cmd::Watch => {
            client.subscribe().await?;
            while let Some(ev) = client.next_event().await? {
                if json {
                    println!("{}", serde_json::to_string(&ev).unwrap_or_default());
                } else {
                    println!("{}", describe_event(&ev));
                }
            }
            Ok(())
        }
    }
}

async fn query(client: &mut PipeClient, q: Query) -> CliResult<Response> {
    Ok(client.query(q).await??)
}

async fn exec(client: &mut PipeClient, cmd: Command, json: bool) -> CliResult<()> {
    client.execute(cmd).await??;
    if json {
        println!("{}", serde_json::json!({ "ok": true }));
    } else {
        println!("ok");
    }
    Ok(())
}

async fn devices(client: &mut PipeClient) -> CliResult<Vec<DeviceSnapshot>> {
    match query(client, Query::Devices).await? {
        Response::Devices(d) => Ok(d),
        other => unexpected(&other),
    }
}

fn unexpected<T>(r: &Response) -> CliResult<T> {
    Err(ApiError::new(ErrorCode::Internal, format!("unexpected response: {r:?}")).into())
}

fn print_json<T: serde::Serialize + ?Sized>(v: &T) -> CliResult<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(v)
            .map_err(|e| ApiError::new(ErrorCode::Internal, e.to_string()))?
    );
    Ok(())
}

/// Exact id, else a unique prefix.
fn resolve_device(devs: &[DeviceSnapshot], s: &str) -> CliResult<DeviceId> {
    if let Some(d) = devs.iter().find(|d| d.info.id.as_str() == s) {
        return Ok(d.info.id.clone());
    }
    let matches: Vec<&DeviceSnapshot> = devs
        .iter()
        .filter(|d| d.info.id.as_str().starts_with(s))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one.info.id.clone()),
        [] => Err(ApiError::new(ErrorCode::NotFound, format!("no device matches {s:?}")).into()),
        many => {
            let ids: Vec<&str> = many.iter().map(|d| d.info.id.as_str()).collect();
            Err(ApiError::new(
                ErrorCode::InvalidArgument,
                format!("{s:?} is ambiguous: {}", ids.join(", ")),
            )
            .into())
        }
    }
}

/// `all` | `<device>` | `<device>#<zone>`. Device ids may themselves contain `#` (HID paths),
/// so the whole string is tried as a device first.
fn parse_target(devs: &[DeviceSnapshot], s: &str) -> CliResult<Target> {
    if s.eq_ignore_ascii_case("all") {
        return Ok(Target::All);
    }
    let whole = resolve_device(devs, s);
    if let Ok(device) = whole {
        return Ok(Target::Device { device });
    }
    if let Some((dev, zone)) = s.rsplit_once('#') {
        if let Ok(device) = resolve_device(devs, dev) {
            return Ok(Target::Zone {
                device,
                zone: zone.to_owned(),
            });
        }
    }
    whole.map(|device| Target::Device { device })
}

async fn resolve_target(client: &mut PipeClient, s: &str) -> CliResult<Target> {
    if s.eq_ignore_ascii_case("all") {
        return Ok(Target::All);
    }
    let devs = devices(client).await?;
    parse_target(&devs, s)
}

/// `<device>#<display>`; device ids may contain `#` themselves, so try the longest device first.
/// Without `#<display>` the device must have exactly one screen.
fn parse_display_target(devs: &[DeviceSnapshot], s: &str) -> CliResult<(DeviceId, String)> {
    let has = |d: &DeviceSnapshot, display: &str| d.info.displays.iter().any(|x| x.id == display);
    if let Some((dev, display)) = s.rsplit_once('#') {
        if let Ok(id) = resolve_device(devs, dev) {
            let snap = devs.iter().find(|d| d.info.id == id);
            if snap.is_some_and(|d| has(d, display)) {
                return Ok((id, display.to_owned()));
            }
            if devs.iter().all(|d| !d.info.id.as_str().starts_with(s)) {
                let known: Vec<&str> = snap
                    .map(|d| d.info.displays.iter().map(|x| x.id.as_str()).collect())
                    .unwrap_or_default();
                return Err(ApiError::new(
                    ErrorCode::NotFound,
                    format!(
                        "{id} has no display {display:?} (it has: {})",
                        known.join(", ")
                    ),
                )
                .into());
            }
        }
    }
    let id = resolve_device(devs, s)?;
    let snap = devs.iter().find(|d| d.info.id == id);
    match snap.map(|d| d.info.displays.as_slice()) {
        Some([only]) => Ok((id, only.id.clone())),
        Some([]) | None => {
            Err(ApiError::new(ErrorCode::NotFound, format!("{id} has no displays")).into())
        }
        Some(many) => {
            let ids: Vec<&str> = many.iter().map(|d| d.id.as_str()).collect();
            Err(ApiError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "{id} has several displays, use <device>#<display> ({})",
                    ids.join(", ")
                ),
            )
            .into())
        }
    }
}

/// Parse `key=value` pairs against the device's descriptors.
fn parse_assignments(
    descriptors: &[SettingDescriptor],
    assignments: &[String],
) -> CliResult<DeviceSettings> {
    let invalid = |m: String| CliError::Api(ApiError::new(ErrorCode::InvalidArgument, m));
    let mut out = DeviceSettings::new();
    for a in assignments {
        let (key, raw) = a
            .split_once('=')
            .ok_or_else(|| invalid(format!("{a:?}: expected KEY=VALUE")))?;
        let d = descriptors.iter().find(|d| d.key == key).ok_or_else(|| {
            let keys: Vec<&str> = descriptors.iter().map(|d| d.key.as_str()).collect();
            invalid(format!(
                "unknown setting {key:?} (available: {})",
                keys.join(", ")
            ))
        })?;
        let value =
            match &d.kind {
                SettingKind::Bool => match raw.to_ascii_lowercase().as_str() {
                    "true" | "on" | "yes" | "1" => SettingValue::Bool(true),
                    "false" | "off" | "no" | "0" => SettingValue::Bool(false),
                    _ => {
                        return Err(invalid(format!(
                            "{key}: expected true or false, got {raw:?}"
                        )))
                    }
                },
                SettingKind::Int { .. } => SettingValue::Int(raw.trim().parse().map_err(|_| {
                    invalid(format!("{key}: expected a whole number, got {raw:?}"))
                })?),
                SettingKind::Choice { options } => {
                    let hit = options
                        .iter()
                        .find(|o| o.value == raw)
                        .or_else(|| options.iter().find(|o| o.name.eq_ignore_ascii_case(raw)));
                    match hit {
                        Some(o) => SettingValue::Text(o.value.clone()),
                        None => {
                            let all: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
                            return Err(invalid(format!(
                                "{key}: expected one of {}, got {raw:?}",
                                all.join(", ")
                            )));
                        }
                    }
                }
            };
        d.validate(&value).map_err(invalid)?;
        out.insert(key.to_owned(), value);
    }
    Ok(out)
}

fn describe_setting_value(v: &SettingValue) -> String {
    match v {
        SettingValue::Bool(b) => b.to_string(),
        SettingValue::Int(i) => i.to_string(),
        SettingValue::Text(t) => t.clone(),
    }
}

fn describe_setting_kind(k: &SettingKind) -> String {
    match k {
        SettingKind::Bool => "bool".into(),
        SettingKind::Int { min, max } => format!("int {min}..={max}"),
        SettingKind::Choice { options } => format!(
            "one of {}",
            options
                .iter()
                .map(|o| o.value.as_str())
                .collect::<Vec<_>>()
                .join("|")
        ),
    }
}

fn settings_json(d: &DeviceSnapshot) -> serde_json::Value {
    let list: Vec<serde_json::Value> = d
        .info
        .settings
        .iter()
        .map(|s| {
            let mut v = serde_json::to_value(s).unwrap_or_default();
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "value".into(),
                    serde_json::to_value(d.settings.get(&s.key).unwrap_or(&s.default))
                        .unwrap_or_default(),
                );
                obj.insert(
                    "is_default".into(),
                    (!d.settings.contains_key(&s.key)).into(),
                );
            }
            v
        })
        .collect();
    serde_json::json!({ "device": d.info.id, "settings": list })
}

fn print_settings(d: &DeviceSnapshot) {
    if d.info.settings.is_empty() {
        println!("{} has no settings", d.info.id);
        return;
    }
    let mut t = table(&["KEY", "NAME", "TYPE", "VALUE", "DEFAULT"]);
    for s in &d.info.settings {
        let (value, is_default) = match d.settings.get(&s.key) {
            Some(v) => (describe_setting_value(v), false),
            None => (describe_setting_value(&s.default), true),
        };
        t.add_row(vec![
            s.key.clone(),
            s.name.clone(),
            describe_setting_kind(&s.kind),
            if is_default {
                format!("{value} (default)")
            } else {
                value
            },
            describe_setting_value(&s.default),
        ]);
    }
    println!("{t}");
    for s in d.info.settings.iter().filter(|s| s.description.is_some()) {
        println!(
            "{}: {}",
            s.key,
            s.description.as_deref().unwrap_or_default()
        );
    }
}

fn describe_display_mode(m: &DisplayMode) -> String {
    match m {
        DisplayMode::Off => "off".into(),
        DisplayMode::Color { color } => format!("color {}", color.to_hex()),
        DisplayMode::Media { path, fit } => {
            format!("media {path} ({})", format!("{fit:?}").to_lowercase())
        }
        DisplayMode::Gauge { style, sensor, .. } => format!("gauge {style} {sensor}"),
        DisplayMode::Panel {
            layout, sensors, ..
        } => format!("panel {layout} {}", sensors.join(",")),
    }
}

fn describe_display(d: &DisplayInfo) -> String {
    format!("{}x{} {:?}", d.width, d.height, d.format).to_lowercase()
}

fn table(header: &[&str]) -> Table {
    let mut t = Table::new();
    t.load_preset(presets::NOTHING);
    t.set_header(header.to_vec());
    t
}

fn yes_no(b: bool) -> String {
    if b { "yes" } else { "no" }.to_owned()
}

/// Hardware effects of every zone as `(device#zone, effect)`.
fn hardware_effects(devs: &[DeviceSnapshot]) -> Vec<(String, EffectDescriptor)> {
    devs.iter()
        .flat_map(|d| {
            d.info.zones.iter().flat_map(move |z| {
                z.hardware_effects
                    .iter()
                    .map(move |e| (format!("{}#{}", d.info.id, z.id), e.clone()))
            })
        })
        .collect()
}

/// `--json` output: the built-in effect descriptors, followed by hardware effects which carry an
/// extra `target` field (`<device>#<zone>`).
fn effects_json(
    builtin: &[EffectDescriptor],
    hardware: &[(String, EffectDescriptor)],
) -> Vec<serde_json::Value> {
    let mut out: Vec<serde_json::Value> = builtin
        .iter()
        .filter_map(|e| serde_json::to_value(e).ok())
        .collect();
    for (target, e) in hardware {
        if let Ok(mut v) = serde_json::to_value(e) {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("target".into(), target.clone().into());
            }
            out.push(v);
        }
    }
    out
}

fn describe_mode(m: &LightingMode) -> String {
    match m {
        LightingMode::Off => "off".into(),
        LightingMode::Static { color } => format!("static {}", color.to_hex()),
        LightingMode::Effect { effect, params } => {
            let mut s = format!("{effect} speed={} bri={}", params.speed, params.brightness);
            if !params.colors.is_empty() {
                let c: Vec<String> = params.colors.iter().map(|c| c.to_hex()).collect();
                s.push_str(&format!(" colors={}", c.join(",")));
            }
            if params.reverse {
                s.push_str(" reverse");
            }
            s
        }
        LightingMode::Direct { colors } => format!("direct ({} leds)", colors.len()),
    }
}

fn describe_policy(p: &FanPolicy) -> String {
    match p {
        FanPolicy::Fixed { percent } => format!("fixed {percent}%"),
        FanPolicy::Curve(c) => format!("curve on {}", c.sensor),
        FanPolicy::Hardware => "hardware".into(),
    }
}

fn status_text(s: &zerorgb_api::DeviceStatus) -> String {
    match s {
        zerorgb_api::DeviceStatus::Online => "online".into(),
        zerorgb_api::DeviceStatus::Error(e) => format!("error: {e}"),
    }
}

fn print_devices(devs: &[DeviceSnapshot]) {
    if devs.is_empty() {
        println!("no devices");
        return;
    }
    let mut t = table(&["ID", "NAME", "VENDOR", "PLUGIN", "STATUS"]);
    for d in devs {
        t.add_row(vec![
            d.info.id.to_string(),
            d.info.name.clone(),
            d.info.vendor.clone(),
            d.info.plugin_id.clone(),
            status_text(&d.status),
        ]);
    }
    println!("{t}");

    let mut zones = table(&["TARGET", "LEDS", "MODE", "OVERRIDE"]);
    let mut any_zone = false;
    for d in devs {
        for z in &d.info.zones {
            any_zone = true;
            let st = d.lighting.get(&z.id);
            zones.add_row(vec![
                format!("{}#{}", d.info.id, z.id),
                z.led_count.to_string(),
                st.map_or("-".into(), |s| describe_mode(&s.mode)),
                yes_no(st.is_some_and(|s| s.overridden)),
            ]);
        }
    }
    if any_zone {
        println!("\n{zones}");
    }

    let mut screens = table(&[
        "TARGET",
        "PANEL",
        "MODE",
        "BRIGHTNESS",
        "ROTATION",
        "OVERRIDE",
    ]);
    let mut any_screen = false;
    for d in devs {
        for s in &d.info.displays {
            any_screen = true;
            let st = d.displays.get(&s.id);
            screens.add_row(vec![
                format!("{}#{}", d.info.id, s.id),
                describe_display(s),
                st.map_or("-".into(), |x| describe_display_mode(&x.state.mode)),
                if s.has_brightness {
                    st.map_or("-".into(), |x| format!("{}%", x.state.brightness))
                } else {
                    "-".into()
                },
                st.map_or("-".into(), |x| format!("{}", x.state.rotation)),
                yes_no(st.is_some_and(|x| x.overridden)),
            ]);
        }
    }
    if any_screen {
        println!("\n{screens}");
    }

    let mut fans = table(&[
        "DEVICE", "CHANNEL", "POLICY", "DUTY", "RPM", "OVERRIDE", "REASON",
    ]);
    let mut any_fan = false;
    for d in devs {
        for c in &d.info.fans {
            any_fan = true;
            let st = d.fans.get(&c.id);
            fans.add_row(vec![
                d.info.id.to_string(),
                c.id.clone(),
                st.map_or("-".into(), |s| describe_policy(&s.policy)),
                st.and_then(|s| s.percent)
                    .map_or("-".into(), |p| format!("{p}%")),
                st.and_then(|s| s.rpm).map_or("-".into(), |r| r.to_string()),
                yes_no(st.is_some_and(|s| s.overridden)),
                st.and_then(|s| s.reason.clone()).unwrap_or_default(),
            ]);
        }
    }
    if any_fan {
        println!("\n{fans}");
    }
}

fn describe_event(ev: &Event) -> String {
    match ev {
        Event::DeviceAdded(s) => format!("device added    {} ({})", s.info.id, s.info.name),
        Event::DeviceRemoved { id } => format!("device removed  {id}"),
        Event::StateChanged(s) => {
            let mut zones: Vec<String> = s
                .lighting
                .iter()
                .map(|(z, st)| {
                    format!(
                        "{z}={}{}",
                        describe_mode(&st.mode),
                        if st.overridden { " (override)" } else { "" }
                    )
                })
                .collect();
            zones.sort();
            format!(
                "state changed   {} [{}] {}",
                s.info.id,
                status_text(&s.status),
                zones.join("; ")
            )
        }
        Event::FanTelemetry { device, channels } => {
            let mut parts: Vec<String> = channels
                .iter()
                .map(|(c, f)| {
                    format!(
                        "{c}: {} rpm={}",
                        f.percent.map_or("-".into(), |p| format!("{p}%")),
                        f.rpm.map_or("-".into(), |r| r.to_string())
                    )
                })
                .collect();
            parts.sort();
            format!("fans            {device} {}", parts.join(", "))
        }
        Event::Alert { level, message } => format!("alert {level:?}     {message}").to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use zerorgb_api::DeviceStatus;
    use zerorgb_core::DeviceInfo;

    fn dev(id: &str) -> DeviceSnapshot {
        DeviceSnapshot {
            info: DeviceInfo {
                id: DeviceId(id.into()),
                name: "n".into(),
                vendor: "v".into(),
                plugin_id: "p".into(),
                zones: vec![],
                fans: vec![],
                sensors: vec![],
                displays: vec![],
                settings: vec![],
                max_fps: 30,
            },
            status: DeviceStatus::Online,
            lighting: HashMap::new(),
            fans: HashMap::new(),
            displays: HashMap::new(),
            settings: DeviceSettings::new(),
            color_correction: Default::default(),
        }
    }

    #[test]
    fn targets_resolve_with_prefixes_and_zones() {
        let devs = vec![
            dev("lianli/ABC"),
            dev("lianli/ABD"),
            dev(r"asus/\\?\hid#vid_0b05#1"),
        ];
        assert_eq!(parse_target(&devs, "all").ok(), Some(Target::All));
        assert_eq!(
            parse_target(&devs, "lianli/ABC").ok(),
            Some(Target::Device {
                device: DeviceId("lianli/ABC".into())
            })
        );
        assert_eq!(
            parse_target(&devs, "lianli/ABC#port1").ok(),
            Some(Target::Zone {
                device: DeviceId("lianli/ABC".into()),
                zone: "port1".into()
            })
        );
        // Prefix containing '#' that belongs to the id itself.
        assert_eq!(
            parse_target(&devs, r"asus/\\?\hid#vid").ok(),
            Some(Target::Device {
                device: DeviceId(r"asus/\\?\hid#vid_0b05#1".into())
            })
        );
        assert_eq!(
            parse_target(&devs, "asus#z").ok(),
            Some(Target::Zone {
                device: DeviceId(r"asus/\\?\hid#vid_0b05#1".into()),
                zone: "z".into()
            })
        );
        assert!(
            matches!(parse_target(&devs, "lianli/AB"), Err(CliError::Api(e)) if e.code == ErrorCode::InvalidArgument)
        );
        assert!(
            matches!(parse_target(&devs, "nope"), Err(CliError::Api(e)) if e.code == ErrorCode::NotFound)
        );
    }

    #[test]
    fn hardware_effects_are_listed_per_zone() {
        use zerorgb_core::ZoneInfo;
        let mut d = dev("p/one");
        let fx = EffectDescriptor {
            id: "hw:rainbow".into(),
            name: "Rainbow".into(),
            color_count: 0,
            uses_speed: true,
        };
        d.info.zones = vec![
            ZoneInfo {
                id: "ring".into(),
                name: "Ring".into(),
                led_count: 4,
                kind: Default::default(),
                hardware_effects: vec![fx.clone()],
                animation_upload: None,
            },
            ZoneInfo {
                id: "plain".into(),
                name: "Plain".into(),
                led_count: 1,
                kind: Default::default(),
                hardware_effects: vec![],
                animation_upload: None,
            },
        ];
        let hw = hardware_effects(&[d]);
        assert_eq!(hw.len(), 1);
        assert_eq!(hw[0].0, "p/one#ring");
        let builtin = vec![EffectDescriptor {
            id: "static".into(),
            name: "Static".into(),
            color_count: 1,
            uses_speed: false,
        }];
        let json = effects_json(&builtin, &hw);
        assert_eq!(json.len(), 2);
        assert!(json[0].get("target").is_none());
        assert_eq!(json[1]["target"], "p/one#ring");
        assert_eq!(json[1]["id"], "hw:rainbow");
    }

    fn screen_dev(id: &str, displays: &[&str]) -> DeviceSnapshot {
        let mut d = dev(id);
        d.info.displays = displays
            .iter()
            .map(|n| DisplayInfo {
                id: (*n).into(),
                name: (*n).into(),
                width: 8,
                height: 8,
                shape: Default::default(),
                format: Default::default(),
                max_fps: 20,
                max_bytes: None,
                has_brightness: false,
                keepalive_ms: None,
                rotation_offset: 0,
            })
            .collect();
        d
    }

    #[test]
    fn display_targets_resolve() {
        let devs = vec![
            screen_dev("p/one", &["lcd", "side"]),
            screen_dev("p/two", &["lcd"]),
            screen_dev(r"q/hid#1", &["a"]),
            dev("p/none"),
        ];
        let ok = |s: &str| parse_display_target(&devs, s).ok().map(|(d, n)| (d.0, n));
        assert_eq!(ok("p/one#lcd"), Some(("p/one".into(), "lcd".into())));
        assert_eq!(ok("p/one#side"), Some(("p/one".into(), "side".into())));
        assert_eq!(
            ok("p/two"),
            Some(("p/two".into(), "lcd".into())),
            "single screen needs no #display"
        );
        assert_eq!(
            ok(r"q/hid#1"),
            Some((r"q/hid#1".into(), "a".into())),
            "ids may contain #"
        );
        assert_eq!(ok(r"q/hid#1#a"), Some((r"q/hid#1".into(), "a".into())));
        assert!(
            matches!(parse_display_target(&devs, "p/one"), Err(CliError::Api(e)) if e.code == ErrorCode::InvalidArgument)
        );
        assert!(
            matches!(parse_display_target(&devs, "p/one#nope"), Err(CliError::Api(e)) if e.code == ErrorCode::NotFound)
        );
        assert!(
            matches!(parse_display_target(&devs, "p/none"), Err(CliError::Api(e)) if e.code == ErrorCode::NotFound)
        );
    }

    #[test]
    fn setting_assignments_follow_descriptors() {
        use zerorgb_core::settings::SettingOption;
        let desc = vec![
            SettingDescriptor {
                key: "leds".into(),
                name: "LEDs".into(),
                description: None,
                kind: SettingKind::Int { min: 1, max: 500 },
                default: SettingValue::Int(60),
            },
            SettingDescriptor {
                key: "on".into(),
                name: "On".into(),
                description: None,
                kind: SettingKind::Bool,
                default: SettingValue::Bool(true),
            },
            SettingDescriptor {
                key: "side".into(),
                name: "Side".into(),
                description: None,
                kind: SettingKind::Choice {
                    options: vec![
                        SettingOption {
                            value: "l".into(),
                            name: "Left".into(),
                        },
                        SettingOption {
                            value: "r".into(),
                            name: "Right".into(),
                        },
                    ],
                },
                default: SettingValue::Text("l".into()),
            },
        ];
        let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let got = parse_assignments(&desc, &args(&["leds=120", "on=off", "side=Right"]))
            .ok()
            .unwrap();
        assert_eq!(got["leds"], SettingValue::Int(120));
        assert_eq!(got["on"], SettingValue::Bool(false));
        assert_eq!(
            got["side"],
            SettingValue::Text("r".into()),
            "option names work too"
        );
        for bad in [
            &["leds=0"][..],
            &["leds=x"],
            &["on=maybe"],
            &["side=up"],
            &["nope=1"],
            &["leds"],
        ] {
            assert!(
                matches!(parse_assignments(&desc, &args(bad)), Err(CliError::Api(e)) if e.code == ErrorCode::InvalidArgument),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn cli_parses() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        assert!(Cli::try_parse_from(["zerorgb", "light", "set", "all"]).is_err());
        assert!(Cli::try_parse_from([
            "zerorgb", "light", "set", "all", "--color", "ff0000", "--speed", "3"
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "zerorgb",
            "--json",
            "light",
            "set",
            "all",
            "--effect",
            "breathing",
            "--colors",
            "ff0000,00ff00",
            "--ttl",
            "10"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "zerorgb",
            "fan",
            "set",
            "d",
            "c",
            "--percent",
            "40",
            "--hardware"
        ])
        .is_err());
        assert!(Cli::try_parse_from(["zerorgb", "fan", "set", "d", "c", "--hardware"]).is_ok());
        assert!(Cli::try_parse_from([
            "zerorgb",
            "light",
            "set",
            "d#z",
            "--effect",
            "hw:rainbow",
            "--speed",
            "40"
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["zerorgb", "settings", "dev"]).is_ok());
        assert!(Cli::try_parse_from([
            "zerorgb", "settings", "dev", "set", "a=1", "b=2", "--reset", "c", "--reset", "d"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "zerorgb",
            "display",
            "d#lcd",
            "image",
            "a.png",
            "--fit",
            "contain",
            "--rotate",
            "90",
            "--brightness",
            "70"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "zerorgb",
            "display",
            "d#lcd",
            "--brightness",
            "70",
            "color",
            "ff0000"
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["zerorgb", "display", "d#lcd", "off", "--ttl", "5"]).is_ok());
        assert!(Cli::try_parse_from([
            "zerorgb", "display", "d#lcd", "image", "a.png", "--rotate", "45"
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "zerorgb", "display", "d#lcd", "image", "a.png", "--fit", "zoom"
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "zerorgb",
            "display",
            "d#lcd",
            "image",
            "a.png",
            "--brightness",
            "101"
        ])
        .is_err());
    }
}
