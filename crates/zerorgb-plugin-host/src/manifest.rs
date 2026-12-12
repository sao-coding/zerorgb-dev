//! `plugin.toml` parsing and validation.

use crate::HOST_API_VERSION;
use serde::Deserialize;
use std::path::{Component, Path};
use zerorgb_core::transport::TransportInfo;

/// Permissions understood by this host version.
pub const KNOWN_PERMISSIONS: &[&str] = &["hid", "usb", "i2c"];

/// Allowed range of the manifest key `call_budget_ms`.
pub const CALL_BUDGET_RANGE_MS: std::ops::RangeInclusive<u32> = 100..=2000;

/// Most entries the manifest key `modules` may list.
pub const MAX_MODULES: usize = 16;

/// Is `name` a valid module name (`^[a-z][a-z0-9_]{0,31}$`)?
pub fn valid_module_name(name: &str) -> bool {
    let b = name.as_bytes();
    (1..=32).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// Transport a match / companion rule applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportKind {
    #[default]
    Hid,
    Usb,
    I2c,
}

impl TransportKind {
    /// The permission that must be granted to use this transport.
    pub fn permission(self) -> &'static str {
        match self {
            TransportKind::Hid => "hid",
            TransportKind::Usb => "usb",
            TransportKind::I2c => "i2c",
        }
    }

    pub fn of(info: &TransportInfo) -> Self {
        match info {
            TransportInfo::Hid(_) => TransportKind::Hid,
            TransportInfo::Usb(_) => TransportKind::Usb,
            TransportInfo::I2c(_) => TransportKind::I2c,
        }
    }
}

/// `plugin.toml`
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    /// Host API version, must equal `HOST_API_VERSION`.
    pub api: String,
    #[serde(default)]
    pub license: Option<String>,
    /// e.g. "own-capture", "permissive:<repo>@<commit>", "cleanroom-spec:<doc>"
    #[serde(default)]
    pub protocol_provenance: Option<String>,
    /// Luau entry script relative to the plugin dir. Default "main.luau".
    #[serde(default = "default_entry")]
    pub entry: String,
    /// Extra Luau modules of the plugin, loadable with `require(name)`. Each name maps to the
    /// file `<name>.luau` beside the entry script.
    #[serde(default)]
    pub modules: Vec<String>,
    /// `"hid"`, `"usb"` and/or `"i2c"` (at least one). ("smbus" reserved; DRAM handled by zerorgb-ram.)
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Raises the per-call time budget of `render` / `set_fan` / `read_*` for slow (for example
    /// radio) devices. Range 100..=2000 ms; the effective budget is never below the
    /// `max_fps`-derived default.
    #[serde(default)]
    pub call_budget_ms: Option<u32>,
    #[serde(rename = "match", default)]
    pub matches: Vec<MatchRule>,
    #[serde(rename = "companion", default)]
    pub companions: Vec<CompanionRule>,
}

fn default_entry() -> String {
    "main.luau".into()
}

/// Constraints shared by match and companion rules.
#[derive(Debug, Clone, Copy)]
struct Selector {
    transport: TransportKind,
    vid: u16,
    pid: u16,
    usage_page: Option<u16>,
    interface: Option<i32>,
    i2c: I2cSelector,
}

/// I2C-only constraints of a rule.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct I2cSelector {
    /// PCI subsystem vendor / device id of the bus owner. Required for I2C rules: a GPU's I2C
    /// bus also carries voltage regulators, so a plugin must name the exact board.
    #[serde(default)]
    pub subsys_vid: Option<u16>,
    #[serde(default)]
    pub subsys_pid: Option<u16>,
    /// Bus port; when given it must equal the enumerated bus's port.
    #[serde(default)]
    pub port: Option<u8>,
    /// The one 7-bit slave address the driver may talk to. Required for I2C rules.
    #[serde(default)]
    pub address: Option<u8>,
}

impl I2cSelector {
    fn is_empty(&self) -> bool {
        self.subsys_vid.is_none()
            && self.subsys_pid.is_none()
            && self.port.is_none()
            && self.address.is_none()
    }
}

impl Selector {
    /// HID: vid/pid equal; `usage_page` / `interface` (HID interface number) only constrain when
    /// present. USB: vid/pid equal; `interface` is the interface to claim, so it only has to
    /// exist when the device reports its interfaces.
    fn matches(&self, info: &TransportInfo) -> bool {
        if TransportKind::of(info) != self.transport
            || info.vendor_id() != self.vid
            || info.product_id() != self.pid
        {
            return false;
        }
        match info {
            TransportInfo::Hid(h) => {
                self.usage_page.is_none_or(|u| u == h.usage_page)
                    && self.interface.is_none_or(|i| i == h.interface_number)
            }
            TransportInfo::Usb(u) => {
                let wanted = self.claim_interface();
                u.interfaces.is_empty() || u.interfaces.iter().any(|i| i.number == wanted)
            }
            TransportInfo::I2c(b) => {
                self.i2c.subsys_vid == Some(b.subsystem_vendor_id)
                    && self.i2c.subsys_pid == Some(b.subsystem_product_id)
                    && self.i2c.port.is_none_or(|p| p == b.port)
                    && self.i2c.address.is_some()
            }
        }
    }

    /// USB interface to claim (0 when unspecified).
    fn claim_interface(&self) -> u8 {
        self.interface
            .and_then(|i| u8::try_from(i).ok())
            .unwrap_or(0)
    }

    fn validate(&self, what: &str) -> Result<(), String> {
        if self.transport == TransportKind::I2c {
            if self.usage_page.is_some() || self.interface.is_some() {
                return Err(format!(
                    "{what}: `usage_page` / `interface` are not valid for transport \"i2c\""
                ));
            }
            if self.i2c.subsys_vid.is_none() || self.i2c.subsys_pid.is_none() {
                return Err(format!(
                    "{what}: transport \"i2c\" requires `subsys_vid` and `subsys_pid`"
                ));
            }
            match self.i2c.address {
                None => return Err(format!("{what}: transport \"i2c\" requires `address`")),
                Some(a) if !(0x08..=0x77).contains(&a) => {
                    return Err(format!(
                        "{what}: I2C `address` must be a 7-bit address in 0x08..=0x77"
                    ))
                }
                Some(_) => {}
            }
        } else if !self.i2c.is_empty() {
            return Err(format!(
                "{what}: `subsys_vid`, `subsys_pid`, `port` and `address` are only valid for transport \"i2c\""
            ));
        }
        if self.transport == TransportKind::Usb {
            if self.usage_page.is_some() {
                return Err(format!(
                    "{what}: `usage_page` is only valid for transport \"hid\""
                ));
            }
            if let Some(i) = self.interface {
                if !(0..=255).contains(&i) {
                    return Err(format!("{what}: USB `interface` must be 0..=255"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct MatchRule {
    pub vid: u16,
    pub pid: u16,
    #[serde(default)]
    pub transport: TransportKind,
    /// HID only.
    #[serde(default)]
    pub usage_page: Option<u16>,
    /// HID: interface number constraint. USB: the interface to claim (default 0).
    #[serde(default)]
    pub interface: Option<i32>,
    /// I2C only (see [`I2cSelector`]).
    #[serde(flatten)]
    pub i2c: I2cSelector,
}

impl MatchRule {
    fn selector(&self) -> Selector {
        Selector {
            transport: self.transport,
            vid: self.vid,
            pid: self.pid,
            usage_page: self.usage_page,
            interface: self.interface,
            i2c: self.i2c,
        }
    }

    /// Slave address to bind when this rule matched an I2C bus (0 otherwise).
    pub fn i2c_address(&self) -> u8 {
        self.i2c.address.unwrap_or(0)
    }

    /// Does this rule accept `info`?
    pub fn matches(&self, info: &TransportInfo) -> bool {
        self.selector().matches(info)
    }

    /// USB interface to claim when this rule matched a USB endpoint.
    pub fn usb_interface(&self) -> u8 {
        self.selector().claim_interface()
    }
}

/// An additional endpoint the plugin needs besides the primary one (for example the RX dongle
/// of a TX/RX pair). Several entries with the same `role` are alternatives.
#[derive(Debug, Clone, Deserialize)]
pub struct CompanionRule {
    pub role: String,
    pub vid: u16,
    pub pid: u16,
    #[serde(default)]
    pub transport: TransportKind,
    #[serde(default)]
    pub usage_page: Option<u16>,
    #[serde(default)]
    pub interface: Option<i32>,
    /// When `false` the driver is created without this role if no endpoint is available.
    #[serde(default = "default_true")]
    pub required: bool,
    /// Take **every** unclaimed matching endpoint (ordered by path) instead of one. The plugin
    /// sees `companions.<role>` as an array. `required` then means "at least one".
    #[serde(default)]
    pub multiple: bool,
    /// Only consider endpoints on the same parent hub as the primary (USB only).
    #[serde(default)]
    pub same_hub: bool,
}

fn default_true() -> bool {
    true
}

impl CompanionRule {
    fn selector(&self) -> Selector {
        Selector {
            transport: self.transport,
            vid: self.vid,
            pid: self.pid,
            usage_page: self.usage_page,
            interface: self.interface,
            i2c: I2cSelector::default(),
        }
    }

    pub fn matches(&self, info: &TransportInfo) -> bool {
        self.selector().matches(info)
    }

    pub fn usb_interface(&self) -> u8 {
        self.selector().claim_interface()
    }
}

fn valid_role(role: &str) -> bool {
    !role.is_empty()
        && role
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl Manifest {
    /// Parse a manifest from TOML text (no semantic validation).
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| format!("invalid plugin.toml: {e}"))
    }

    /// Semantic validation (everything except the entry file itself).
    pub fn validate(&self) -> Result<(), String> {
        if self.api != HOST_API_VERSION {
            return Err(format!(
                "unsupported plugin API version {:?} (this host implements {:?})",
                self.api, HOST_API_VERSION
            ));
        }
        if self.id.is_empty()
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(format!(
                "invalid plugin id {:?}: use only ASCII letters, digits, '.', '_' and '-'",
                self.id
            ));
        }
        for p in &self.permissions {
            if !KNOWN_PERMISSIONS.contains(&p.as_str()) {
                return Err(format!(
                    "unknown permission {p:?} (supported: {KNOWN_PERMISSIONS:?})"
                ));
            }
        }
        if self.permissions.is_empty() {
            return Err("`permissions` must list at least one of \"hid\", \"usb\", \"i2c\"".into());
        }
        if let Some(ms) = self.call_budget_ms {
            if !CALL_BUDGET_RANGE_MS.contains(&ms) {
                return Err(format!(
                    "call_budget_ms {ms} out of range {}..={}",
                    CALL_BUDGET_RANGE_MS.start(),
                    CALL_BUDGET_RANGE_MS.end()
                ));
            }
        }
        if self.matches.is_empty() {
            return Err("at least one [[match]] rule is required".into());
        }
        let granted = |t: TransportKind| self.permissions.iter().any(|p| p == t.permission());
        for (i, m) in self.matches.iter().enumerate() {
            let what = format!("[[match]] #{}", i + 1);
            m.selector().validate(&what)?;
            if !granted(m.transport) {
                return Err(format!(
                    "{what} uses transport {:?} but permission {:?} is not granted",
                    m.transport.permission(),
                    m.transport.permission()
                ));
            }
        }
        for (i, c) in self.companions.iter().enumerate() {
            let what = format!("[[companion]] #{} (role {:?})", i + 1, c.role);
            if !valid_role(&c.role) {
                return Err(format!("{what}: role must match [a-z0-9_]+"));
            }
            if c.role == zerorgb_core::PRIMARY_ROLE {
                return Err(format!(
                    "{what}: role {:?} is reserved for the primary endpoint",
                    c.role
                ));
            }
            if c.transport == TransportKind::I2c {
                return Err(format!(
                    "{what}: transport \"i2c\" cannot be used for companions"
                ));
            }
            c.selector().validate(&what)?;
            if !granted(c.transport) {
                return Err(format!(
                    "{what} uses transport {:?} but permission {:?} is not granted",
                    c.transport.permission(),
                    c.transport.permission()
                ));
            }
            if let Some(other) = self
                .companions
                .iter()
                .find(|o| o.role == c.role && o.required != c.required)
            {
                return Err(format!(
                    "{what}: entries of role {:?} must agree on `required` (found {} and {})",
                    other.role, c.required, other.required
                ));
            }
            if c.same_hub && c.transport != TransportKind::Usb {
                return Err(format!(
                    "{what}: `same_hub` is only valid for transport \"usb\""
                ));
            }
            if let Some(other) = self
                .companions
                .iter()
                .find(|o| o.role == c.role && o.multiple != c.multiple)
            {
                return Err(format!(
                    "{what}: entries of role {:?} must agree on `multiple` (found {} and {})",
                    other.role, c.multiple, other.multiple
                ));
            }
        }
        let entry = Path::new(&self.entry);
        let safe = !self.entry.is_empty()
            && entry.is_relative()
            && entry
                .components()
                .all(|c| matches!(c, Component::Normal(_)));
        if !safe {
            return Err(format!(
                "invalid entry path {:?}: must be a relative path inside the plugin directory",
                self.entry
            ));
        }
        if self.modules.len() > MAX_MODULES {
            return Err(format!(
                "`modules` lists {} modules, at most {MAX_MODULES} are allowed",
                self.modules.len()
            ));
        }
        for (i, name) in self.modules.iter().enumerate() {
            if !valid_module_name(name) {
                return Err(format!(
                    "invalid module name {name:?}: must match [a-z][a-z0-9_]{{0,31}}"
                ));
            }
            if self.modules[..i].contains(name) {
                return Err(format!("module {name:?} is listed twice in `modules`"));
            }
            if Path::new(&self.entry) == self.module_path(name) {
                return Err(format!("module {name:?} is the entry script itself"));
            }
        }
        Ok(())
    }

    /// Path of a module relative to the plugin directory: `<name>.luau` in the entry's directory.
    pub fn module_path(&self, name: &str) -> std::path::PathBuf {
        Path::new(&self.entry).with_file_name(format!("{name}.luau"))
    }

    /// The first match rule that accepts this endpoint.
    pub fn match_rule(&self, info: &TransportInfo) -> Option<&MatchRule> {
        self.matches.iter().find(|m| m.matches(info))
    }

    /// Does any match rule accept this endpoint?
    pub fn matches(&self, info: &TransportInfo) -> bool {
        self.match_rule(info).is_some()
    }

    /// Does this role take every matching endpoint (`multiple = true`)? Entries of a role agree.
    pub fn role_is_multiple(&self, role: &str) -> bool {
        self.companions.iter().any(|c| c.role == role && c.multiple)
    }

    /// May a driver run without this role (`required = false`)? Unknown roles are not optional.
    pub fn role_is_optional(&self, role: &str) -> bool {
        self.companions
            .iter()
            .any(|c| c.role == role && !c.required)
    }

    /// Companion roles in manifest order (each role once).
    pub fn companion_roles(&self) -> Vec<&str> {
        let mut roles: Vec<&str> = Vec::new();
        for c in &self.companions {
            if !roles.contains(&c.role.as_str()) {
                roles.push(&c.role);
            }
        }
        roles
    }
}
