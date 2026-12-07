//! Persistence (`config.json`, atomic writes), import and export.
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use super::types::*;
use crate::error::{internal, invalid, not_found, Result};

/// Payload of the `zerorgb://profiles` event.
#[derive(Debug, Clone, Serialize)]
pub struct ProfilesChanged {
    pub active: Option<String>,
    pub profiles: Vec<ProfileMeta>,
}

pub struct ProfileStore {
    path: Option<PathBuf>,
    cfg: Mutex<ConfigFile>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn new_id(taken: &dyn Fn(&str) -> bool) -> String {
    let mut n = now_ms();
    loop {
        let id = format!("p{n:x}");
        if !taken(&id) {
            return id;
        }
        n += 1;
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| internal(format!("create {}: {e}", dir.display())))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes).map_err(|e| internal(format!("write {}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path).map_err(|e| internal(format!("rename to {}: {e}", path.display())))
}

fn to_json<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    serde_json::to_vec_pretty(v).map_err(|e| internal(e.to_string()))
}

fn read_cfg(p: &Path) -> Option<ConfigFile> {
    let bytes = std::fs::read(p).ok()?;
    match serde_json::from_slice::<ConfigFile>(&bytes)
        .map_err(|e| e.to_string())
        .and_then(|c| c.validate().map(|_| c))
    {
        Ok(c) => Some(c),
        Err(e) => {
            tracing::error!("invalid {}: {e}", p.display());
            let _ = std::fs::copy(p, p.with_extension("json.bad"));
            None
        }
    }
}

impl ProfileStore {
    /// Load `config.json`; a missing or broken file yields an empty config (broken files are
    /// kept aside as `config.json.bad`).
    pub fn load(path: Option<PathBuf>) -> Self {
        let cfg = path.as_deref().and_then(read_cfg).unwrap_or_default();
        Self {
            path,
            cfg: Mutex::new(cfg),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ConfigFile> {
        self.cfg.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn persist(&self, cfg: &ConfigFile) -> Result<()> {
        match &self.path {
            Some(p) => write_atomic(p, &to_json(cfg)?),
            None => Ok(()),
        }
    }

    pub fn list(&self) -> Vec<ProfileMeta> {
        self.lock().profiles.iter().map(Profile::meta).collect()
    }
    pub fn active(&self) -> Option<String> {
        self.lock().active_profile.clone()
    }
    pub fn locale(&self) -> Option<String> {
        self.lock().locale.clone()
    }
    pub fn set_locale(&self, locale: Option<String>) -> Result<()> {
        let mut c = self.lock();
        c.locale = locale;
        self.persist(&c)
    }
    pub fn changed_payload(&self) -> ProfilesChanged {
        let c = self.lock();
        ProfilesChanged {
            active: c.active_profile.clone(),
            profiles: c.profiles.iter().map(Profile::meta).collect(),
        }
    }
    pub fn get(&self, id: &str) -> Result<Profile> {
        self.lock()
            .profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| not_found(format!("no such profile: {id}")))
    }

    pub fn save(
        &self,
        name: String,
        id: Option<String>,
        devices: Vec<DeviceProfile>,
    ) -> Result<ProfileMeta> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(invalid("profile name is empty"));
        }
        let mut c = self.lock();
        let meta = match id {
            Some(id) => {
                let p = c
                    .profiles
                    .iter_mut()
                    .find(|p| p.id == id)
                    .ok_or_else(|| not_found(format!("no such profile: {id}")))?;
                p.name = name;
                p.devices = devices;
                p.updated_at = now_ms();
                p.meta()
            }
            None => {
                let id = new_id(&|i| c.profiles.iter().any(|p| p.id == i));
                let p = Profile {
                    format: PROFILE_FORMAT.into(),
                    version: VERSION,
                    id,
                    name,
                    updated_at: now_ms(),
                    devices,
                };
                let m = p.meta();
                c.profiles.push(p);
                m
            }
        };
        self.persist(&c)?;
        Ok(meta)
    }

    pub fn set_active(&self, id: Option<String>) -> Result<()> {
        let mut c = self.lock();
        c.active_profile = id;
        self.persist(&c)
    }

    pub fn rename(&self, id: &str, name: String) -> Result<ProfileMeta> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(invalid("profile name is empty"));
        }
        let mut c = self.lock();
        let p = c
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| not_found(format!("no such profile: {id}")))?;
        p.name = name;
        p.updated_at = now_ms();
        let m = p.meta();
        self.persist(&c)?;
        Ok(m)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let mut c = self.lock();
        let before = c.profiles.len();
        c.profiles.retain(|p| p.id != id);
        if c.profiles.len() == before {
            return Err(not_found(format!("no such profile: {id}")));
        }
        if c.active_profile.as_deref() == Some(id) {
            c.active_profile = None;
        }
        self.persist(&c)
    }

    /// Add a profile, assigning a fresh id on collision.
    fn insert(c: &mut ConfigFile, mut p: Profile) -> ProfileMeta {
        if p.id.is_empty() || c.profiles.iter().any(|x| x.id == p.id) {
            p.id = new_id(&|i| c.profiles.iter().any(|x| x.id == i));
        }
        let m = p.meta();
        c.profiles.push(p);
        m
    }

    pub fn import_profile(&self, path: &Path) -> Result<ProfileMeta> {
        let bytes =
            std::fs::read(path).map_err(|e| invalid(format!("read {}: {e}", path.display())))?;
        let p = parse_profile(&bytes)?;
        let mut c = self.lock();
        let m = Self::insert(&mut c, p);
        self.persist(&c)?;
        Ok(m)
    }

    pub fn export_profile(&self, id: &str, path: &Path) -> Result<()> {
        write_atomic(path, &to_json(&self.get(id)?)?)
    }

    /// Merge profiles from another config file; the current active profile is kept.
    pub fn import_config(&self, path: &Path) -> Result<()> {
        let bytes =
            std::fs::read(path).map_err(|e| invalid(format!("read {}: {e}", path.display())))?;
        let cfg: ConfigFile =
            serde_json::from_slice(&bytes).map_err(|e| invalid(format!("invalid config: {e}")))?;
        cfg.validate().map_err(invalid)?;
        let mut c = self.lock();
        for p in cfg.profiles {
            Self::insert(&mut c, p);
        }
        if cfg.locale.is_some() {
            c.locale = cfg.locale;
        }
        self.persist(&c)
    }

    pub fn export_config(&self, path: &Path) -> Result<()> {
        write_atomic(path, &to_json(&*self.lock())?)
    }
}

pub fn parse_profile(bytes: &[u8]) -> Result<Profile> {
    let p: Profile =
        serde_json::from_slice(bytes).map_err(|e| invalid(format!("invalid profile: {e}")))?;
    p.validate().map_err(invalid)?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Profile {
        Profile {
            format: PROFILE_FORMAT.into(),
            version: VERSION,
            id: "a".into(),
            name: "Night".into(),
            updated_at: 1796353564765,
            devices: vec![DeviceProfile {
                device: zerorgb_core::device::DeviceId("p/x".into()),
                lighting: Default::default(),
                fans: Default::default(),
                displays: Default::default(),
                settings: Default::default(),
            }],
        }
    }

    #[test]
    fn config_locale_is_optional_and_persisted() {
        let old = r#"{"format":"zerorgb.config","version":1}"#;
        let cfg: ConfigFile = serde_json::from_str(old).unwrap();
        assert_eq!(cfg.locale, None);
        assert!(!String::from_utf8(to_json(&cfg).unwrap())
            .unwrap()
            .contains("locale"));
        let with: ConfigFile =
            serde_json::from_str(r#"{"format":"zerorgb.config","version":1,"locale":"ja"}"#)
                .unwrap();
        assert_eq!(with.locale.as_deref(), Some("ja"));

        let dir = std::env::temp_dir().join(format!("zerorgb-locale-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = ProfileStore::load(Some(dir.join("config.json")));
        assert_eq!(store.locale(), None);
        store.set_locale(Some("zh-TW".into())).unwrap();
        assert_eq!(
            ProfileStore::load(Some(dir.join("config.json")))
                .locale()
                .as_deref(),
            Some("zh-TW")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn round_trip() {
        let p = sample();
        let back = parse_profile(&to_json(&p).unwrap()).unwrap();
        assert_eq!(p, back);
    }

    #[test]
    fn import_validates_and_remaps_ids() {
        let mut bad = sample();
        bad.format = "other".into();
        assert!(parse_profile(&to_json(&bad).unwrap()).is_err());
        bad = sample();
        bad.version = 9;
        assert!(parse_profile(&to_json(&bad).unwrap()).is_err());

        let dir = std::env::temp_dir().join(format!("zerorgb-test-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p.json");
        std::fs::write(&file, to_json(&sample()).unwrap()).unwrap();
        let store = ProfileStore::load(Some(dir.join("config.json")));
        let a = store.import_profile(&file).unwrap();
        let b = store.import_profile(&file).unwrap();
        assert_eq!(a.id, "a");
        assert_ne!(b.id, "a");
        let reloaded = ProfileStore::load(Some(dir.join("config.json")));
        assert_eq!(reloaded.list().len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }
}
