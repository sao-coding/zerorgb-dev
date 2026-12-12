//! zerorgb plugin host.
//!
//! A plugin is a directory with `plugin.toml` (manifest) and a Luau entry script.
//! Each matched endpoint (HID interface or USB device, plus its companions) gets its **own
//! sandboxed Luau VM** and becomes a `zerorgb_core::DeviceDriver`.
//! Plugin API docs: `docs/plugin-api.md`.

mod driver;
pub mod manifest;
mod vm;

pub use vm::{
    crc16_ccitt, crc32, des_cbc_encrypt, fast_budget, ModuleMap, DEFAULT_USB_TIMEOUT_MS,
    FAST_BUDGET, MAX_SLEEP_MS, MAX_USB_TIMEOUT_MS, MEMORY_LIMIT, SLOW_BUDGET,
};

use manifest::Manifest;
use mlua::chunk::Compiler;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zerorgb_api::PluginSummary;
use zerorgb_core::transport::TransportInfo;
use zerorgb_core::{
    ClaimPlan, DeviceDriver, DriverFactory, Error, OpenedEndpoint, PlannedEndpoint, PRIMARY_ROLE,
};

/// Host API version implemented by this crate (manifest `api = "1"`).
pub const HOST_API_VERSION: &str = "1";

/// Largest accepted entry script.
const MAX_SCRIPT_BYTES: u64 = 4 * 1024 * 1024;

/// Result of scanning plugin directories.
pub struct LoadedPlugins {
    pub factories: Vec<Arc<dyn DriverFactory>>,
    /// One entry per plugin directory found, including failed ones (`error` set).
    /// A plugin that is replaced by a same-id plugin from a later directory is dropped
    /// from both lists.
    pub summaries: Vec<PluginSummary>,
}

/// One validated plugin, ready to create drivers.
pub struct PluginFactory {
    manifest: Manifest,
    dir: PathBuf,
    /// Compiled Luau bytecode of the entry script (compiled once, loaded per VM).
    bytecode: Arc<Vec<u8>>,
    /// Compiled bytecode of the manifest's `modules`, served to `require`.
    modules: ModuleMap,
}

impl PluginFactory {
    /// Read, validate and compile the plugin in `dir`.
    pub fn from_dir(dir: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(dir.join("plugin.toml"))
            .map_err(|e| format!("cannot read plugin.toml: {e}"))?;
        let manifest = Manifest::parse(&text)?;
        Self::from_manifest(manifest, dir)
    }

    fn from_manifest(manifest: Manifest, dir: &Path) -> Result<Self, String> {
        manifest.validate()?;
        let bytecode = compile_script(dir, Path::new(&manifest.entry), "entry script")?;
        let mut modules = HashMap::new();
        for name in &manifest.modules {
            let code = compile_script(
                dir,
                &manifest.module_path(name),
                &format!("module {name:?}"),
            )?;
            modules.insert(name.clone(), code);
        }
        Ok(Self {
            manifest,
            dir: dir.to_path_buf(),
            bytecode: Arc::new(bytecode),
            modules: Arc::new(modules),
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Test support, not a stable API: build this plugin's sandboxed VM without any device,
    /// run `source` as a chunk (its `require` serves the plugin's modules) and hand the chunk's
    /// result to `f`. Nothing is timed. Lets tests exercise pure plugin modules directly.
    #[doc(hidden)]
    pub fn with_script_vm<R>(
        &self,
        source: &str,
        f: impl FnOnce(&mlua::Lua, mlua::Value) -> mlua::Result<R>,
    ) -> Result<R, String> {
        let vm =
            vm::Vm::new(&self.manifest.id, &self.modules).map_err(|e| format!("vm setup: {e}"))?;
        let value = vm
            .lua
            .load(source)
            .set_name("=test")
            .eval::<mlua::Value>()
            .map_err(|e| e.to_string())?;
        f(&vm.lua, value).map_err(|e| e.to_string())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn summary(&self, error: Option<String>) -> PluginSummary {
        PluginSummary {
            id: self.manifest.id.clone(),
            name: self.manifest.name.clone(),
            version: self.manifest.version.clone(),
            api: self.manifest.api.clone(),
            permissions: self.manifest.permissions.clone(),
            path: self.dir.display().to_string(),
            error,
        }
    }
}

/// Read and compile one script of the plugin (`rel` is relative to `dir`). Like the entry, every
/// script must be a regular file under 4 MiB that compiles.
fn compile_script(dir: &Path, rel: &Path, what: &str) -> Result<Vec<u8>, String> {
    let path = dir.join(rel);
    let shown = rel.display();
    let meta =
        std::fs::metadata(&path).map_err(|e| format!("{what} {shown:?} not readable: {e}"))?;
    if !meta.is_file() || meta.len() > MAX_SCRIPT_BYTES {
        return Err(format!(
            "{what} {shown:?} is not a regular file under 4 MiB"
        ));
    }
    let source = std::fs::read(&path).map_err(|e| format!("cannot read {what} {shown:?}: {e}"))?;
    Compiler::new()
        .compile(&source)
        .map_err(|e| format!("{what} {shown:?} failed to compile: {e}"))
}

/// Do both endpoints sit below the same parent hub (equal port chains except the last port)?
fn same_parent_hub(a: &TransportInfo, b: &TransportInfo) -> bool {
    match (a, b) {
        (TransportInfo::Usb(a), TransportInfo::Usb(b)) => {
            !a.port_chain.is_empty()
                && a.port_chain.len() == b.port_chain.len()
                && a.port_chain[..a.port_chain.len() - 1] == b.port_chain[..b.port_chain.len() - 1]
        }
        _ => false,
    }
}

impl DriverFactory for PluginFactory {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    fn matches(&self, primary: &TransportInfo) -> bool {
        self.manifest.matches(primary)
    }

    fn plan(&self, primary: &TransportInfo, unclaimed: &[TransportInfo]) -> Option<ClaimPlan> {
        let rule = self.manifest.match_rule(primary)?;
        let mut endpoints = vec![PlannedEndpoint {
            role: PRIMARY_ROLE.to_owned(),
            info: primary.clone(),
            usb_interface: rule.usb_interface(),
            i2c_address: rule.i2c_address(),
        }];
        for role in self.manifest.companion_roles() {
            let entries: Vec<_> = self
                .manifest
                .companions
                .iter()
                .filter(|c| c.role == role)
                .collect();
            // Candidates: (endpoint, interface to claim, shares the primary's hub).
            let mut found: Vec<(&TransportInfo, u8, bool)> = Vec::new();
            for cand in unclaimed {
                if cand.path() == primary.path()
                    || endpoints.iter().any(|e| e.info.path() == cand.path())
                {
                    continue;
                }
                let Some(entry) = entries.iter().find(|e| e.matches(cand)) else {
                    continue;
                };
                let near = same_parent_hub(primary, cand);
                if entry.same_hub && !near {
                    continue;
                }
                found.push((cand, entry.usb_interface(), near));
            }
            // `validate` guarantees all entries of a role agree on `required` and `multiple`.
            let required = entries.first().is_some_and(|e| e.required);
            if found.is_empty() {
                if required {
                    return None;
                }
                continue;
            }
            if self.manifest.role_is_multiple(role) {
                // Every match, ordered by path so the plugin sees a stable order.
                found.sort_by_key(|(info, _, _)| info.path());
            } else {
                // One endpoint: prefer one on the primary's hub, then the first by path.
                found.sort_by_key(|(info, _, near)| (!*near, info.path()));
                found.truncate(1);
            }
            for (info, usb_interface, _) in found {
                endpoints.push(PlannedEndpoint {
                    role: role.to_owned(),
                    info: info.clone(),
                    usb_interface,
                    i2c_address: 0,
                });
            }
        }
        Some(ClaimPlan { endpoints })
    }

    fn device_id(&self, plan: &ClaimPlan) -> zerorgb_core::DeviceId {
        let primary = &plan.endpoints[0].info;
        let key = primary
            .serial_number()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| primary.path());
        zerorgb_core::DeviceId::new(&self.manifest.id, key)
    }

    fn create(
        &self,
        endpoints: Vec<OpenedEndpoint>,
        settings: &zerorgb_core::settings::DeviceSettings,
    ) -> zerorgb_core::Result<Box<dyn DeviceDriver>> {
        match endpoints.first() {
            Some(primary)
                if primary.role == PRIMARY_ROLE && self.manifest.matches(&primary.info) => {}
            _ => {
                return Err(Error::Unsupported(format!(
                    "plugin {} does not match this endpoint",
                    self.manifest.id
                )))
            }
        }
        let multiple_roles: Vec<String> = self
            .manifest
            .companion_roles()
            .into_iter()
            .filter(|r| self.manifest.role_is_multiple(r))
            .map(str::to_owned)
            .collect();
        let drv = driver::PluginDriver::create(
            &self.manifest.id,
            &self.manifest.name,
            driver::PluginCode {
                entry: &self.manifest.entry,
                bytecode: &self.bytecode,
                modules: &self.modules,
                multiple_roles: &multiple_roles,
            },
            self.manifest.call_budget_ms,
            endpoints,
            settings,
        )?;
        Ok(Box::new(drv))
    }
}

fn failed_summary(dir: &Path, manifest: Option<&Manifest>, error: String) -> PluginSummary {
    let dir_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match manifest {
        Some(m) => PluginSummary {
            id: m.id.clone(),
            name: m.name.clone(),
            version: m.version.clone(),
            api: m.api.clone(),
            permissions: m.permissions.clone(),
            path: dir.display().to_string(),
            error: Some(error),
        },
        None => PluginSummary {
            id: dir_name.clone(),
            name: dir_name,
            version: String::new(),
            api: String::new(),
            permissions: Vec::new(),
            path: dir.display().to_string(),
            error: Some(error),
        },
    }
}

/// Scan each dir for immediate subdirectories containing `plugin.toml`.
/// Never fails as a whole: broken plugins are reported in `summaries`.
pub fn load_plugins(dirs: &[PathBuf]) -> LoadedPlugins {
    let mut factories: Vec<Option<Arc<PluginFactory>>> = Vec::new();
    let mut summaries: Vec<Option<PluginSummary>> = Vec::new();
    // plugin id -> index into both vectors (successfully loaded plugins only)
    let mut by_id: HashMap<String, usize> = HashMap::new();

    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else {
            tracing::debug!("plugin dir {} not readable, skipping", dir.display());
            continue;
        };
        let mut subdirs: Vec<PathBuf> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.join("plugin.toml").is_file())
            .collect();
        subdirs.sort();

        for sub in subdirs {
            let text = match std::fs::read_to_string(sub.join("plugin.toml")) {
                Ok(t) => t,
                Err(e) => {
                    summaries.push(Some(failed_summary(
                        &sub,
                        None,
                        format!("cannot read plugin.toml: {e}"),
                    )));
                    factories.push(None);
                    continue;
                }
            };
            let manifest = match Manifest::parse(&text) {
                Ok(m) => m,
                Err(e) => {
                    summaries.push(Some(failed_summary(&sub, None, e)));
                    factories.push(None);
                    continue;
                }
            };
            match PluginFactory::from_manifest(manifest.clone(), &sub) {
                Ok(f) => {
                    let summary = f.summary(None);
                    let id = f.manifest.id.clone();
                    if let Some(&old) = by_id.get(&id) {
                        tracing::info!(plugin = %id, "plugin replaced by {}", sub.display());
                        factories[old] = None;
                        summaries[old] = None;
                    }
                    by_id.insert(id, factories.len());
                    factories.push(Some(Arc::new(f)));
                    summaries.push(Some(summary));
                }
                Err(e) => {
                    tracing::warn!(plugin = %manifest.id, "failed to load plugin: {e}");
                    summaries.push(Some(failed_summary(&sub, Some(&manifest), e)));
                    factories.push(None);
                }
            }
        }
    }

    LoadedPlugins {
        factories: factories
            .into_iter()
            .flatten()
            .map(|f| f as Arc<dyn DriverFactory>)
            .collect(),
        summaries: summaries.into_iter().flatten().collect(),
    }
}
