use serde::{Deserialize, Serialize};

pub const PLAYER_READ: &str = "player:read";
pub const PLAYER_CONTROL: &str = "player:control";
pub const LIBRARY_READ: &str = "library:read";
pub const LIBRARY_WRITE: &str = "library:write";
pub const LIBRARY_REMOTE: &str = "library:remote";
pub const AUDIO_DEVICES: &str = "audio:devices";
pub const AUDIO_OUTPUT: &str = "audio:output";
pub const HTTP_LISTEN: &str = "http:listen";
pub const FS_PLUGIN_DIR: &str = "fs:plugin-dir";
pub const UI_PAGE: &str = "ui:page";

pub const ALL_PERMISSIONS: &[&str] = &[
    PLAYER_READ,
    PLAYER_CONTROL,
    LIBRARY_READ,
    LIBRARY_WRITE,
    LIBRARY_REMOTE,
    AUDIO_DEVICES,
    AUDIO_OUTPUT,
    HTTP_LISTEN,
    FS_PLUGIN_DIR,
    UI_PAGE,
];

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub main: String,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub settings: Vec<PluginSettingSpec>,
    #[serde(default)]
    pub enabled_by_default: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingKind {
    Number,
    Boolean,
    String,
    Slider,
    Button,
}

impl Default for SettingKind {
    fn default() -> Self {
        Self::String
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginSettingSpec {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: SettingKind,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub step: Option<f64>,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
}

impl PluginSettingSpec {
    pub fn sanitize(&self, value: Option<&serde_json::Value>) -> serde_json::Value {
        match self.kind {
            SettingKind::Number | SettingKind::Slider => {
                let mut n = value
                    .and_then(serde_json::Value::as_f64)
                    .or_else(|| self.default.as_ref().and_then(serde_json::Value::as_f64))
                    .unwrap_or(0.0);
                if let Some(min) = self.min {
                    n = n.max(min);
                }
                if let Some(max) = self.max {
                    n = n.min(max);
                }
                if let Some(step) = self.step.filter(|step| *step > 0.0) {
                    let origin = self.min.unwrap_or(0.0);
                    n = origin + ((n - origin) / step).round() * step;
                    if let Some(min) = self.min {
                        n = n.max(min);
                    }
                    if let Some(max) = self.max {
                        n = n.min(max);
                    }
                }
                if n.is_finite() && n.fract() == 0.0 {
                    serde_json::json!(n as i64)
                } else {
                    serde_json::json!(n)
                }
            }
            SettingKind::Boolean | SettingKind::Button => serde_json::json!(value
                .and_then(serde_json::Value::as_bool)
                .or_else(|| self.default.as_ref().and_then(serde_json::Value::as_bool))
                .unwrap_or(false)),
            SettingKind::String => serde_json::json!(value
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .or_else(|| self
                    .default
                    .as_ref()
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string))
                .unwrap_or_default()),
        }
    }
}

impl PluginManifest {
    pub fn resolved_config(&self, stored: &serde_json::Value) -> serde_json::Value {
        let mut out = match stored.as_object() {
            Some(obj) => obj.clone(),
            None => serde_json::Map::new(),
        };
        for spec in &self.settings {
            let current = out.get(&spec.key).cloned();
            out.insert(spec.key.clone(), spec.sanitize(current.as_ref()));
        }
        serde_json::Value::Object(out)
    }
}

fn main_is_dll(main: &str) -> bool {
    std::path::Path::new(main)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
}

impl PluginManifest {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
        let manifest: Self = serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid plugin.json ({}): {e}", path.display()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !is_valid_plugin_id(&self.id) {
            return Err(format!(
                "Invalid plugin id '{}'. Use something like 'user.mixpamp'.",
                self.id
            ));
        }
        if self.name.trim().is_empty() {
            return Err("Plugin name is empty".into());
        }
        self.require_native_dll()?;
        for perm in &self.permissions {
            if !ALL_PERMISSIONS.contains(&perm.as_str()) {
                return Err(format!("Unknown permission '{perm}' in {}", self.id));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for spec in &self.settings {
            if spec.key.trim().is_empty() {
                return Err(format!("Empty settings key in {}", self.id));
            }
            if !seen.insert(spec.key.clone()) {
                return Err(format!(
                    "Duplicate settings key '{}' in {}",
                    spec.key, self.id
                ));
            }
        }
        Ok(())
    }

    fn require_native_dll(&self) -> Result<(), String> {
        if let Some(runtime) = &self.runtime {
            let runtime_name = runtime.trim().to_ascii_lowercase();
            if matches!(runtime_name.as_str(), "js" | "javascript") {
                return Err(format!(
                    "JavaScript plugins are not supported ({}).",
                    self.id
                ));
            }
            if !matches!(runtime_name.as_str(), "native" | "dll") {
                return Err(format!(
                    "Unknown runtime '{runtime}' in {}. Use \"native\".",
                    self.id
                ));
            }
        }
        if !main_is_dll(&self.main) {
            return Err(format!(
                "Plugin {} must be a native DLL (main is '{}').",
                self.id, self.main
            ));
        }
        Ok(())
    }
}

pub fn is_valid_plugin_id(id: &str) -> bool {
    let mut parts = id.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    let Some(second) = parts.next() else {
        return false;
    };
    if first.is_empty() || second.is_empty() {
        return false;
    }
    id.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-')
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_write_is_a_known_permission() {
        let raw = r#"{
            "id": "user.game-ost",
            "name": "Game OST",
            "main": "game.dll",
            "runtime": "native",
            "permissions": ["library:read", "library:write"],
            "settings": [{ "key": "gain", "type": "slider", "min": 0, "max": 10, "step": 2, "default": 3 }]
        }"#;
        let manifest: PluginManifest = serde_json::from_str(raw).unwrap();
        manifest.validate().unwrap();
        let config = manifest.resolved_config(&serde_json::json!({}));
        assert_eq!(config["gain"], 4);
    }

    #[test]
    fn unknown_permission_is_rejected() {
        let manifest = PluginManifest {
            id: "user.bad".into(),
            name: "Bad".into(),
            main: "bad.dll".into(),
            runtime: Some("native".into()),
            permissions: vec!["library:destroy".into()],
            ..PluginManifest::default()
        };
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn javascript_plugins_are_rejected() {
        let script = PluginManifest {
            id: "user.remote".into(),
            name: "Remote".into(),
            main: "index.js".into(),
            runtime: Some("js".into()),
            ..PluginManifest::default()
        };
        let error = script.validate().unwrap_err();
        assert!(error.contains("JavaScript plugins are not supported"));

        let implied = PluginManifest {
            id: "user.remote".into(),
            name: "Remote".into(),
            main: "index.js".into(),
            ..PluginManifest::default()
        };
        assert!(implied.validate().is_err());
    }
}
