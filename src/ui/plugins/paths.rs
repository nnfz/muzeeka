use std::path::PathBuf;

use crate::ui::catalog;

pub fn plugins_dir() -> PathBuf {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|parent| parent.join("plugins")))
        .unwrap_or_else(|| PathBuf::from("plugins"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn plugin_data_dir(plugin_id: &str) -> Result<PathBuf, String> {
    let dir = catalog::app_data_dir().join("plugin-data").join(plugin_id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create plugin data dir: {e}"))?;
    Ok(dir)
}

pub fn registry_state_path() -> Result<PathBuf, String> {
    let dir = catalog::app_data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create app data dir: {e}"))?;
    Ok(dir.join("plugins.json"))
}
