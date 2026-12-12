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
    pub fn mqtt_config(&self) -> zerorgb_mqtt::MqttConfig {
        let mut cfg = self.lock().mqtt.clone().unwrap_or_default().migrated();
        if cfg.password.is_none() && self.path.is_some() {
            cfg.password = crate::mqtt::load_password();
        }
        if cfg.builtin.password.is_none() && self.path.is_some() {
            cfg.builtin.password = crate::mqtt::load_builtin_password();
        }
        cfg
    }
    pub fn set_mqtt_config(&self, cfg: &zerorgb_mqtt::MqttConfig) -> Result<()> {
        let mut persisted = cfg.clone();
        if self.path.is_some() && crate::mqtt::save_password(persisted.password.as_deref()) {
            persisted.password = None;
        }
        if self.path.is_some()
            && crate::mqtt::save_builtin_password(persisted.builtin.password.as_deref())
        {
            persisted.builtin.password = None;
        }
        let mut c = self.lock();
        c.mqtt = Some(persisted);
        self.persist(&c)
    }
    pub fn http_config(&self) -> zerorgb_http::HttpConfig {
        self.lock().http_api.clone().unwrap_or_default()
    }
    pub fn set_http_config(&self, cfg: &zerorgb_http::HttpConfig) -> Result<()> {
        let mut c = self.lock();
        c.http_api = Some(cfg.clone());
        self.persist(&c)
    }
    /// The API bearer token, if one exists.
    pub fn http_token(&self) -> Option<String> {
        if self.path.is_some() {
            if let Some(t) = crate::http_api::load_token() {
                return Some(t);
            }
        }
        self.lock().http_token.clone().filter(|t| !t.is_empty())
    }
    /// Store a new token (Credential Manager first, `config.json` only as a fallback).
    pub fn set_http_token(&self, token: &str) -> Result<()> {
        let in_keyring = self.path.is_some() && crate::http_api::save_token(Some(token));
        let mut c = self.lock();
        c.http_token = if in_keyring {
            None
        } else {
            Some(token.to_owned())
        };
        self.persist(&c)
    }
    /// The existing token, or a freshly generated one.
    pub fn ensure_http_token(&self) -> Result<String> {
        if let Some(t) = self.http_token() {
            return Ok(t);
        }
        let t = zerorgb_http::generate_token();
        self.set_http_token(&t)?;
        Ok(t)
    }
    pub fn openrgb_config(&self) -> zerorgb_openrgb::OpenRgbConfig {
        self.lock().openrgb.clone().unwrap_or_default()
    }
    pub fn set_openrgb_config(&self, cfg: &zerorgb_openrgb::OpenRgbConfig) -> Result<()> {
        let mut c = self.lock();
        c.openrgb = Some(cfg.clone());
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
        if let Some(mut mqtt) = cfg.mqtt {
            if self.path.is_some() && crate::mqtt::save_password(mqtt.password.as_deref()) {
                mqtt.password = None;
            }
            if self.path.is_some()
                && crate::mqtt::save_builtin_password(mqtt.builtin.password.as_deref())
            {
                mqtt.builtin.password = None;
            }
            c.mqtt = Some(mqtt);
        }
        self.persist(&c)
    }

    pub fn export_config(&self, path: &Path) -> Result<()> {
        let mut cfg = self.lock().clone();
        cfg.http_token = None;
        write_atomic(path, &to_json(&cfg)?)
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

    #[test]
    fn mqtt_config_migrates_legacy_config_json() {
        let dir = std::env::temp_dir().join(format!("zerorgb-mqtt-mig-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        std::fs::write(
            &cfg_path,
            r#"{
                "format": "zerorgb.config",
                "version": 1,
                "mqtt": {
                    "enabled": true,
                    "mode": "built_in",
                    "builtin": { "port": 1885, "lan": false, "username": "legacy_user" },
                    "lights": [
                        { "id": "strip1", "name": "Strip 1", "command_topic": "wled/strip1/api", "max_hz": 15 }
                    ]
                }
            }"#,
        )
        .unwrap();
        let store = ProfileStore::load(Some(cfg_path));
        let mqtt = store.mqtt_config();
        assert_eq!(
            mqtt.version,
            zerorgb_mqtt::config::CURRENT_MQTT_CONFIG_VERSION
        );
        assert!(mqtt.enabled);
        assert!(mqtt.builtin.enabled);
        assert_eq!(mqtt.builtin.port, 1885);
        assert!(!mqtt.builtin.lan);
        assert_eq!(mqtt.builtin.username, "legacy_user");
        assert_eq!(mqtt.lights.len(), 1);
        assert!(mqtt.lights[0].enabled);
        assert_eq!(mqtt.lights[0].max_hz, 15);
        let _ = std::fs::remove_dir_all(dir);
    }
}
