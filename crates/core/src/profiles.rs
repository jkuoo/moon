//! Local model snapshots. Never copy credentials into the profile library.
use crate::config::Config;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};

pub const LLAMA: &str = "llama.cpp";
pub const STRATA: &str = "strata";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub config: Config,
    pub source: PathBuf,
    pub preset: String,
    pub model_dir: PathBuf,
}
impl Profile {
    pub fn key(&self) -> String {
        key(&self.config.server.engine, &self.source)
    }
    pub fn from_current(cfg: &Config) -> Self {
        let mut config = cfg.clone();
        config.provider.api_key.clear();
        Self {
            config,
            source: cfg.server.model_path.clone().into(),
            preset: "Custom".into(),
            ..Self::default()
        }
    }
}
pub fn key(engine: &str, path: &Path) -> String {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let p = canonical.to_string_lossy().replace('\\', "/");
    let p = p.strip_prefix("//?/").unwrap_or(&p).to_owned();
    format!("{engine}:{}", if cfg!(windows) { p.to_lowercase() } else { p })
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub preferred: String,
    pub engines: BTreeMap<String, Profile>,
    pub models: BTreeMap<String, Profile>,
}
impl Library {
    pub fn load() -> Result<Self> {
        let path = crate::home_dir().join("local-profiles.json");
        match std::fs::read(&path) {
            Ok(raw) => Ok(serde_json::from_slice(&raw).context("Cannot read Moon's local profiles")?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn remember(&mut self, mut p: Profile) {
        p.config.provider.api_key.clear();
        if !p.source.as_os_str().is_empty() {
            self.models.insert(p.key(), p.clone());
        }
        self.engines.insert(p.config.server.engine.clone(), p);
    }
    pub fn capture(&mut self, cfg: &Config) {
        if !cfg.provider.is_local() {
            return;
        }
        let mut active = Profile::from_current(cfg);
        if let Some(previous) = self.engines.get(&cfg.server.engine) {
            active.model_dir = previous.model_dir.clone();
            if previous.config.server.model_path == cfg.server.model_path {
                active.source = previous.source.clone();
                active.preset = previous.preset.clone();
            }
        }
        self.remember(active)
    }
    pub fn save(&self) -> Result<()> {
        if self
            .engines
            .values()
            .chain(self.models.values())
            .any(|p| !p.config.provider.api_key.is_empty())
        {
            bail!("Profile contains a provider credential");
        }
        Ok(crate::write_atomic(
            &crate::home_dir().join("local-profiles.json"),
            &serde_json::to_vec_pretty(self)?,
        )?)
    }
}
pub fn directories() -> Vec<PathBuf> {
    Library::load()
        .unwrap_or_default()
        .engines
        .values()
        .map(|p| p.model_dir.clone())
        .filter(|p| p.is_dir())
        .collect()
}
pub fn active_path() -> Option<PathBuf> {
    let cfg = Config::load().ok()?;
    let mut lib = Library::load().ok()?;
    lib.capture(&cfg);
    Some(lib.engines.get(&cfg.server.engine)?.source.clone())
}
/// The OS drops these locks when a client dies. Concurrent chats can hold
/// shared leases, but changing backend while any local turn is running cannot.
fn lock_file() -> Result<File> {
    let dir = crate::home_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("local-inference.lock"))?)
}
pub fn inference() -> Result<File> {
    let file = lock_file()?;
    file.try_lock_shared()
        .context("Moon is switching local models. Retry after loading finishes.")?;
    Ok(file)
}
pub fn switching() -> Result<File> {
    let file = lock_file()?;
    file.try_lock()
        .context("Local inference is active. Finish the task or press Stop and retry.")?;
    Ok(file)
}
/// Commit only the managed keys. Keep comments, unrelated preferences and
/// credentials in config.toml untouched.
pub fn commit(selected: &Config) -> Result<Config> {
    let mut changes = Vec::new();
    for k in [
        "server.engine",
        "server.exe",
        "server.alias",
        "server.model_path",
        "server.mmproj_path",
        "server.autostart",
        "server.host",
        "server.port",
        "server.extra_args",
        "provider.model",
        "provider.base_url",
        "provider.context_window",
        "provider.max_output_tokens",
        "provider.minimal_effort",
        "provider.reasoning_levels",
        "agent.compact_at_percent",
    ] {
        changes.push((k.to_owned(), selected.get(k)?));
    }
    Config::set_many_in_file(&changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_profiles_exclude_credentials() {
        let mut db = Library::default();
        let mut cfg = Config::default();
        cfg.provider.api_key = "test-only-secret".into();
        cfg.server.model_path = "a.gguf".into();
        db.capture(&cfg);
        cfg.server.engine = STRATA.into();
        cfg.server.model_path = "run.json".into();
        cfg.provider.context_window = 262144;
        db.capture(&cfg);
        let s = serde_json::to_string(&db).unwrap();
        assert!(!s.contains("test-only-secret"));
        let restored: Library = serde_json::from_str(&s).unwrap();
        assert_eq!(restored.engines[STRATA].config.provider.context_window, 262144);
        assert_eq!(restored.engines[LLAMA].config.server.model_path, "a.gguf");
        assert_eq!(restored.models.len(), 2);
    }
}
