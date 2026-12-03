use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::bridge;
use super::host::{load_settings, save_settings, PluginHost};
use super::http_server::HttpStatus;
use super::manifest::PluginManifest;
use super::native::NativeEngine;
use super::paths;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub enabled: bool,
    pub permissions: Vec<String>,
    pub settings: Vec<super::manifest::PluginSettingSpec>,
    pub config: serde_json::Value,
    pub error: Option<String>,
    pub http: HttpStatus,
    pub log: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RegistryState {
    #[serde(default)]
    enabled: HashMap<String, bool>,
}

struct LoadedPlugin {
    manifest: PluginManifest,
    dir: PathBuf,
    enabled: bool,
    error: Option<String>,
}

struct Inner {
    plugins: HashMap<String, LoadedPlugin>,
    state: RegistryState,
    started: HashSet<String>,
}

pub struct PluginRegistry {
    host: PluginHost,
    native: Arc<NativeEngine>,
    inner: Mutex<Inner>,
}

static REGISTRY: Mutex<Option<Arc<PluginRegistry>>> = Mutex::new(None);

impl PluginRegistry {
    pub fn boot() -> Arc<Self> {
        if let Some(existing) = REGISTRY.lock().clone() {
            return existing;
        }
        let host = PluginHost::new();
        let native = Arc::new(NativeEngine::new());
        let state = load_state().unwrap_or_default();
        let registry = Arc::new(Self {
            host,
            native,
            inner: Mutex::new(Inner {
                plugins: HashMap::new(),
                state,
                started: HashSet::new(),
            }),
        });
        registry.rescan();
        registry.sync_running();
        *REGISTRY.lock() = Some(Arc::clone(&registry));
        registry
    }

    pub fn rescan(&self) {
        let root = paths::plugins_dir();
        let mut found: HashMap<String, LoadedPlugin> = HashMap::new();
        scan_dir(&root, &mut found);

        let mut inner = self.inner.lock();
        let previous_errors: HashMap<String, String> = inner
            .plugins
            .iter()
            .filter_map(|(id, plugin)| plugin.error.clone().map(|err| (id.clone(), err)))
            .collect();
        for (id, plugin) in found.iter_mut() {
            plugin.enabled = inner
                .state
                .enabled
                .get(id)
                .copied()
                .unwrap_or(plugin.manifest.enabled_by_default);
            plugin.error = previous_errors.get(id).cloned();
        }
        inner.plugins = found;
    }

    fn sync_running(&self) {
        let (to_start, to_stop) = {
            let inner = self.inner.lock();
            let present: HashSet<String> = inner.plugins.keys().cloned().collect();
            let to_stop: Vec<String> = inner
                .started
                .iter()
                .filter(|id| !present.contains(*id))
                .cloned()
                .collect();
            let to_start: Vec<String> = inner
                .plugins
                .iter()
                .filter(|(id, plugin)| plugin.enabled && !inner.started.contains(*id))
                .map(|(id, _)| id.clone())
                .collect();
            (to_start, to_stop)
        };
        for id in to_stop {
            self.stop_plugin(&id);
            self.inner.lock().started.remove(&id);
        }
        for id in to_start {
            match self.start_plugin(&id) {
                Ok(()) => {
                    let mut inner = self.inner.lock();
                    inner.started.insert(id.clone());
                    if let Some(plugin) = inner.plugins.get_mut(&id) {
                        plugin.error = None;
                    }
                }
                Err(err) => {
                    eprintln!("[plugins] failed to start {id}: {err}");
                    if let Some(plugin) = self.inner.lock().plugins.get_mut(&id) {
                        plugin.error = Some(err);
                    }
                }
            }
        }
    }

    fn start_plugin(&self, id: &str) -> Result<(), String> {
        if let Ok(resolved) = self.resolved_config(id) {
            let _ = save_settings(id, &resolved);
        }
        let (main, permissions, dir) = {
            let inner = self.inner.lock();
            let plugin = inner
                .plugins
                .get(id)
                .ok_or_else(|| format!("Unknown plugin {id}"))?;
            (
                plugin.dir.join(&plugin.manifest.main),
                plugin.manifest.permissions.clone(),
                plugin.dir.clone(),
            )
        };
        let native = Arc::clone(&self.native);
        let host = self.host.clone();
        let id = id.to_string();
        let page_owner = id.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name(format!("plugin-start-{id}"))
            .spawn(move || {
                let result = native.start(&id, &main, permissions, dir, host);
                let _ = tx.send(result);
            })
            .map_err(|error| format!("Failed to start plugin thread: {error}"))?;
        let started = bridge::wait_on_ui(&rx, Duration::from_secs(30));
        let failed = !matches!(&started, Ok(Ok(())));
        if failed {
            self.drop_plugin_pages(&page_owner);
        }
        started?
    }

    fn drop_plugin_pages(&self, id: &str) {
        let id = id.to_string();
        if let Err(err) = bridge::with_session(move |session| {
            session.plugin_drop_pages(&id);
            Ok(())
        }) {
            eprintln!("[plugins] drop pages: {err}");
        }
    }

    fn stop_plugin(&self, id: &str) {
        let native = Arc::clone(&self.native);
        let id_owned = id.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        if std::thread::Builder::new()
            .name(format!("plugin-stop-{id}"))
            .spawn(move || {
                let result = native.stop(&id_owned);
                let _ = tx.send(result);
            })
            .is_err()
        {
            if let Err(err) = self.native.stop(id) {
                eprintln!("[plugins] stop native {id}: {err}");
            }
        } else if let Err(err) = bridge::wait_on_ui(&rx, Duration::from_secs(8)) {
            eprintln!("[plugins] stop native {id}: {err}");
        }
        self.host.http.stop(id);
        self.drop_plugin_pages(id);
    }

    pub fn list(&self) -> Vec<PluginInfo> {
        self.rescan();
        self.sync_running();
        let inner = self.inner.lock();
        let mut list: Vec<PluginInfo> = inner
            .plugins
            .values()
            .map(|plugin| {
                let stored = load_settings(&plugin.manifest.id);
                PluginInfo {
                    id: plugin.manifest.id.clone(),
                    name: plugin.manifest.name.clone(),
                    version: plugin.manifest.version.clone(),
                    author: plugin.manifest.author.clone(),
                    description: plugin.manifest.description.clone(),
                    enabled: plugin.enabled,
                    permissions: plugin.manifest.permissions.clone(),
                    settings: plugin.manifest.settings.clone(),
                    config: plugin.manifest.resolved_config(&stored),
                    error: plugin.error.clone(),
                    http: self.host.http.status(&plugin.manifest.id),
                    log: super::log::recent(&plugin.manifest.id),
                }
            })
            .collect();
        list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        list
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<PluginInfo, String> {
        {
            let mut inner = self.inner.lock();
            let plugin = inner
                .plugins
                .get_mut(id)
                .ok_or_else(|| format!("Unknown plugin {id}"))?;
            plugin.enabled = enabled;
            plugin.error = None;
            inner.state.enabled.insert(id.to_string(), enabled);
        }
        self.persist_state();
        if enabled {
            if let Err(err) = self.start_plugin(id) {
                if let Some(plugin) = self.inner.lock().plugins.get_mut(id) {
                    plugin.error = Some(err.clone());
                }
                return Err(err);
            }
            self.inner.lock().started.insert(id.to_string());
        } else {
            self.stop_plugin(id);
            self.inner.lock().started.remove(id);
        }
        self.list()
            .into_iter()
            .find(|plugin| plugin.id == id)
            .ok_or_else(|| format!("Unknown plugin {id}"))
    }

    pub fn set_plugin_settings(&self, id: &str, value: Value) -> Result<Value, String> {
        let manifest = self.manifest_of(id)?;
        let mut current = load_settings(id);
        if let (Some(obj), Some(patch)) = (current.as_object_mut(), value.as_object()) {
            for (key, item) in patch {
                obj.insert(key.clone(), item.clone());
            }
        } else if value.is_object() {
            current = value;
        } else {
            return Err("settings must be an object".into());
        }
        let resolved = manifest.resolved_config(&current);
        save_settings(id, &resolved)?;
        self.restart_if_enabled(id)?;
        Ok(resolved)
    }

    fn manifest_of(&self, id: &str) -> Result<PluginManifest, String> {
        self.inner
            .lock()
            .plugins
            .get(id)
            .map(|plugin| plugin.manifest.clone())
            .ok_or_else(|| format!("Unknown plugin {id}"))
    }

    fn resolved_config(&self, id: &str) -> Result<Value, String> {
        let manifest = self.manifest_of(id)?;
        Ok(manifest.resolved_config(&load_settings(id)))
    }

    fn restart_if_enabled(&self, id: &str) -> Result<(), String> {
        let enabled = self
            .inner
            .lock()
            .plugins
            .get(id)
            .map(|plugin| plugin.enabled)
            .unwrap_or(false);
        if enabled {
            self.stop_plugin(id);
            self.start_plugin(id)?;
            self.inner.lock().started.insert(id.to_string());
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        let ids: Vec<String> = self.inner.lock().started.iter().cloned().collect();
        for id in ids {
            self.stop_plugin(&id);
        }
        self.inner.lock().started.clear();
        self.host.http.stop_all();
    }

    pub fn plugin_dir(&self, id: &str) -> Option<PathBuf> {
        self.inner
            .lock()
            .plugins
            .get(id)
            .map(|plugin| plugin.dir.clone())
    }

    /// Unload a running plugin so its folder can be replaced. The enabled flag stays.
    pub fn release_for_update(&self, id: &str) {
        let running = self.inner.lock().started.contains(id);
        if !running {
            return;
        }
        self.stop_plugin(id);
        self.inner.lock().started.remove(id);
    }

    /// Unload the plugin and delete its folder. Settings in app data stay.
    pub fn uninstall(&self, id: &str) -> Result<(), String> {
        let dir = {
            let inner = self.inner.lock();
            inner
                .plugins
                .get(id)
                .map(|plugin| plugin.dir.clone())
                .ok_or_else(|| format!("Unknown plugin {id}"))?
        };
        let root = paths::plugins_dir();
        ensure_deletable(&root, &dir)?;
        self.stop_plugin(id);
        // Leave `started` set until the folder is gone. Clearing it early lets
        // the next rescan load the DLL again and lock the files we are deleting.
        remove_plugin_dir(&dir)?;
        {
            let mut inner = self.inner.lock();
            inner.state.enabled.remove(id);
            inner.plugins.remove(id);
            inner.started.remove(id);
        }
        self.persist_state();
        Ok(())
    }

    fn persist_state(&self) {
        let state = self.inner.lock().state.clone();
        if let Ok(path) = paths::registry_state_path() {
            if let Ok(raw) = serde_json::to_string_pretty(&state) {
                let _ = fs::write(path, raw);
            }
        }
    }
}

pub fn registry() -> Option<Arc<PluginRegistry>> {
    REGISTRY.lock().clone()
}

pub fn boot() -> Arc<PluginRegistry> {
    PluginRegistry::boot()
}

fn load_state() -> Result<RegistryState, String> {
    let path = paths::registry_state_path()?;
    if !path.is_file() {
        return Ok(RegistryState::default());
    }
    let raw = fs::read_to_string(path).map_err(|error| error.to_string())?;
    serde_json::from_str(&raw).map_err(|error| error.to_string())
}

fn include_plugin_dir(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && name != "sdk"
}

fn ensure_deletable(root: &Path, dir: &Path) -> Result<(), String> {
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if !include_plugin_dir(name) {
        return Err(format!("Refusing to delete '{name}'"));
    }
    if !dir.is_dir() {
        return Err("Plugin folder is already gone".into());
    }
    let root = normalize_existing(root);
    let parent = normalize_existing(dir.parent().unwrap_or(dir));
    if parent != root {
        return Err("Refusing to delete outside the plugins folder".into());
    }
    Ok(())
}

fn normalize_existing(path: &Path) -> PathBuf {
    let raw = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = raw.to_string_lossy();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text.as_ref()))
}

fn remove_plugin_dir(path: &Path) -> Result<(), String> {
    let mut last = None;
    for attempt in 0..15 {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) => last = Some(error),
        }
        if attempt + 1 < 15 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Err(format!(
        "Could not delete {}: {}",
        path.display(),
        last.map(|error| error.to_string())
            .unwrap_or_else(|| "unknown error".into())
    ))
}

fn scan_dir(root: &Path, out: &mut HashMap<String, LoadedPlugin>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if !include_plugin_dir(name) {
            continue;
        }
        let manifest_path = path.join("plugin.json");
        match PluginManifest::load(&manifest_path) {
            Ok(manifest) => {
                out.insert(
                    manifest.id.clone(),
                    LoadedPlugin {
                        manifest,
                        dir: path,
                        enabled: false,
                        error: None,
                    },
                );
            }
            Err(err) => {
                eprintln!("[plugins] skip {}: {err}", path.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ensure_deletable, fs, include_plugin_dir, remove_plugin_dir};

    #[test]
    fn store_staging_and_sdk_are_not_scanned() {
        assert!(include_plugin_dir("osu-lazer"));
        assert!(include_plugin_dir("stream-server"));
        assert!(!include_plugin_dir("sdk"));
        assert!(!include_plugin_dir(".download-osu-lazer"));
        assert!(!include_plugin_dir(".osu-lazer.bak"));
        assert!(!include_plugin_dir(""));
    }

    #[test]
    fn uninstall_only_deletes_a_plugin_folder_inside_the_plugins_root() {
        let root = std::env::temp_dir().join(format!(
            "muzeeka-uninstall-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("remote")).unwrap();
        fs::create_dir_all(root.join("sdk")).unwrap();
        fs::create_dir_all(root.join(".download-remote")).unwrap();
        fs::create_dir_all(root.join("remote").join("ui")).unwrap();

        assert!(ensure_deletable(&root, &root.join("remote")).is_ok());
        assert!(ensure_deletable(&root, &root.join("sdk")).is_err());
        assert!(ensure_deletable(&root, &root.join(".download-remote")).is_err());
        assert!(ensure_deletable(&root, &root.join("remote").join("ui")).is_err());

        remove_plugin_dir(&root.join("remote")).unwrap();
        assert!(!root.join("remote").exists());
        assert!(root.join("sdk").is_dir());
        let _ = fs::remove_dir_all(&root);
    }
}
