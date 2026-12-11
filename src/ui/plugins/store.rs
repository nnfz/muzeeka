use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use ureq::Agent;

use super::manifest::PluginManifest;
use super::paths;

const REPO: &str = "nnfz/muzeeka-plugins";
const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_TOTAL: u64 = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 8;
const MAX_FILES: usize = 200;

pub(crate) struct Catalog {
    pub plugins: Vec<CatalogPlugin>,
    pub warning: Option<String>,
    /// Commit the listing and file bytes were read from. Downloads use this
    /// same id so the DLL matches the version just shown.
    pub commit: String,
}

#[derive(Debug, Clone)]
pub(crate) struct CatalogPlugin {
    pub folder: String,
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
}

pub(crate) struct Downloaded {
    pub id: String,
    pub name: String,
    pub staging: PathBuf,
    pub dest: PathBuf,
}

#[derive(Debug, Deserialize)]
struct ContentItem {
    name: String,
    path: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    size: u64,
}

struct ListingPlan {
    files: Vec<String>,
    dirs: Vec<String>,
}

pub(crate) fn fetch_catalog() -> Result<Catalog, String> {
    let agent = agent();
    let (commit, root) = fetch_root(&agent)?;
    let mut folders = Vec::new();
    for item in root {
        if item.kind != "dir" || !catalog_folder(&item.name) {
            continue;
        }
        folders.push(item.name);
    }
    folders.sort();

    let mut plugins = Vec::new();
    let mut errors = Vec::new();
    for folder in folders {
        match fetch_one(&agent, &commit, &folder) {
            Ok(Some(plugin)) => plugins.push(plugin),
            Ok(None) => {}
            Err(error) => errors.push(format!("{folder}: {error}")),
        }
    }
    if plugins.is_empty() && !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    plugins.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.folder.cmp(&b.folder))
    });
    let warning = if errors.is_empty() {
        None
    } else {
        Some(errors.join("\n"))
    };
    Ok(Catalog {
        plugins,
        warning,
        commit,
    })
}

pub(crate) fn download(folder: &str, commit: &str) -> Result<Downloaded, String> {
    if !catalog_folder(folder) {
        return Err(format!("Plugin folder '{folder}' is not safe"));
    }
    let folder = folder.to_string();
    let agent = agent();
    let commit = if is_commit(commit) {
        commit.to_string()
    } else {
        fetch_root(&agent)?.0
    };
    let files = collect_files(&agent, &commit, &folder)?;
    if files.is_empty() {
        return Err(format!("{folder} has no plugin files"));
    }

    let root = paths::plugins_dir();
    fs::create_dir_all(&root)
        .map_err(|error| format!("Could not create the plugins folder: {error}"))?;
    let staging = root.join(format!(".download-{folder}"));
    if staging.exists() {
        fs::remove_dir_all(&staging)
            .map_err(|error| format!("Could not clear the previous download: {error}"))?;
    }
    fs::create_dir_all(&staging)
        .map_err(|error| format!("Could not start the download: {error}"))?;

    if let Err(error) = write_files(&agent, &commit, &staging, &files) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    let manifest = match PluginManifest::load(&staging.join("plugin.json")) {
        Ok(manifest) => manifest,
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    if let Err(error) = ensure_main(&agent, &commit, &folder, &staging, &manifest) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    let dest = installed_dir(&root, &manifest.id).unwrap_or_else(|| root.join(&folder));
    if dest.starts_with(&staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err("Refusing to write the plugin into its download folder".into());
    }
    Ok(Downloaded {
        id: manifest.id,
        name: manifest.name,
        staging,
        dest,
    })
}

pub(crate) fn commit(staging: &Path, dest: &Path) -> Result<(), String> {
    let root = paths::plugins_dir();
    ensure_inside(&root, dest)?;
    if staging == dest {
        return Err("Refusing to replace a plugin with itself".into());
    }
    swap_tree(staging, dest)
}

fn fetch_one(agent: &Agent, commit: &str, folder: &str) -> Result<Option<CatalogPlugin>, String> {
    let path = format!("{folder}/plugin.json");
    let Some(bytes) = read_plugin_file(agent, commit, &path)? else {
        return Ok(None);
    };
    let text =
        String::from_utf8(bytes).map_err(|_| format!("{folder}/plugin.json is not UTF-8"))?;
    catalog_plugin(folder, &text)
}

fn catalog_plugin(folder: &str, json: &str) -> Result<Option<CatalogPlugin>, String> {
    let manifest: PluginManifest = serde_json::from_str(json)
        .map_err(|error| format!("Invalid plugin.json in {folder}: {error}"))?;
    if manifest_is_javascript(&manifest) {
        return Ok(None);
    }
    manifest
        .validate()
        .map_err(|error| format!("{folder}: {error}"))?;
    Ok(Some(CatalogPlugin {
        folder: folder.to_string(),
        id: manifest.id,
        name: manifest.name,
        version: manifest.version.trim().to_string(),
        author: manifest.author,
        description: manifest.description,
    }))
}

fn manifest_is_javascript(manifest: &PluginManifest) -> bool {
    if let Some(runtime) = manifest.runtime.as_deref() {
        let name = runtime.trim().to_ascii_lowercase();
        if matches!(name.as_str(), "js" | "javascript") {
            return true;
        }
    }
    std::path::Path::new(&manifest.main)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("js"))
}

fn collect_files(
    agent: &Agent,
    commit: &str,
    folder: &str,
) -> Result<Vec<(String, PathBuf)>, String> {
    let mut files = Vec::new();
    let mut total = 0u64;
    walk(agent, commit, folder, folder, &mut files, &mut total, 0)?;
    Ok(files)
}

fn walk(
    agent: &Agent,
    commit: &str,
    folder: &str,
    repo_path: &str,
    files: &mut Vec<(String, PathBuf)>,
    total: &mut u64,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("Plugin folder is too deep".into());
    }
    let items = list_contents(agent, commit, repo_path)?;
    let plan = plan_items(&items);
    for name in plan.dirs {
        let child = if repo_path.is_empty() {
            name
        } else {
            format!("{repo_path}/{name}")
        };
        walk(agent, commit, folder, &child, files, total, depth + 1)?;
    }
    for name in plan.files {
        let Some(item) = items.iter().find(|item| item.name == name) else {
            continue;
        };
        if item.size > MAX_FILE {
            return Err(format!("{} is too large to download", item.path));
        }
        *total += item.size;
        if *total > MAX_TOTAL {
            return Err("Plugin is too large to download".into());
        }
        if files.len() >= MAX_FILES {
            return Err("Plugin has too many files".into());
        }
        let rel = relative_to_folder(folder, &item.path)?;
        files.push((item.path.clone(), rel));
    }
    Ok(())
}

fn write_files(
    agent: &Agent,
    commit: &str,
    staging: &Path,
    files: &[(String, PathBuf)],
) -> Result<(), String> {
    for (repo_path, rel) in files {
        let dest = staging.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
        }
        let Some(bytes) = read_plugin_file(agent, commit, repo_path)? else {
            return Err(format!("Missing {repo_path} in the plugin store"));
        };
        if bytes.len() as u64 > MAX_FILE {
            return Err(format!("{repo_path} is too large to download"));
        }
        fs::write(&dest, bytes)
            .map_err(|error| format!("Could not write {}: {error}", dest.display()))?;
    }
    Ok(())
}

fn ensure_main(
    agent: &Agent,
    commit: &str,
    folder: &str,
    staging: &Path,
    manifest: &PluginManifest,
) -> Result<(), String> {
    let rel = safe_relative(&manifest.main)?;
    let dest = staging.join(&rel);
    if dest.is_file() {
        return Ok(());
    }
    let repo_path = format!("{folder}/{}", rel.to_string_lossy().replace('\\', "/"));
    let Some(bytes) = read_plugin_file(agent, commit, &repo_path)? else {
        return Err(format!("Plugin is missing {} ({repo_path})", manifest.main));
    };
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(&dest, bytes)
        .map_err(|error| format!("Could not write {}: {error}", dest.display()))?;
    Ok(())
}

fn installed_dir(root: &Path, id: &str) -> Option<PathBuf> {
    if let Some(dir) = super::registry::registry().and_then(|registry| registry.plugin_dir(id)) {
        if dir.starts_with(root) {
            return Some(dir);
        }
    }
    let entries = fs::read_dir(root).ok()?;
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if name.is_empty() || name.starts_with('.') || name == "sdk" {
            continue;
        }
        let Ok(manifest) = PluginManifest::load(&path.join("plugin.json")) else {
            continue;
        };
        if manifest.id == id {
            found.push(path);
        }
    }
    found.sort();
    found.into_iter().next()
}

fn swap_tree(staging: &Path, dest: &Path) -> Result<(), String> {
    let parent = dest.parent().ok_or("Plugin folder has no parent")?;
    let name = dest
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Plugin folder has no name")?;
    if name.starts_with('.') || name == "sdk" {
        return Err(format!("Refusing to install into '{name}'"));
    }
    let backup = parent.join(format!(".{name}.bak"));
    if backup.exists() {
        remove_tree(&backup)?;
    }
    if dest.exists() {
        rename_retry(dest, &backup)?;
        if let Err(error) = rename_retry(staging, dest) {
            let _ = fs::rename(&backup, dest);
            return Err(error);
        }
        let _ = remove_tree(&backup);
        return Ok(());
    }
    rename_retry(staging, dest)
}

fn rename_retry(from: &Path, to: &Path) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..15 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last = error.to_string();
                if attempt + 1 < 15 {
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
    Err(format!(
        "Could not replace the plugin folder ({last}). Turn it off and try again."
    ))
}

fn remove_tree(path: &Path) -> Result<(), String> {
    let mut last = None;
    for attempt in 0..15 {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) => last = Some(error),
        }
        if attempt + 1 < 15 {
            thread::sleep(Duration::from_millis(100));
        }
    }
    Err(format!(
        "Could not remove {}: {}",
        path.display(),
        last.map(|error| error.to_string())
            .unwrap_or_else(|| "unknown error".into())
    ))
}

fn ensure_inside(root: &Path, dest: &Path) -> Result<(), String> {
    let root = normalize_existing(root);
    let parent = dest.parent().unwrap_or(dest);
    let parent = normalize_existing(parent);
    if parent != root && !parent.starts_with(&root) {
        return Err("Refusing to write outside the plugins folder".into());
    }
    Ok(())
}

fn normalize_existing(path: &Path) -> PathBuf {
    let raw = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = raw.to_string_lossy();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text.as_ref()))
}

fn fetch_root(agent: &Agent) -> Result<(String, Vec<ContentItem>), String> {
    let page = read_tree_page(agent, "main", "")?;
    let commit = parse_commit(&page)?;
    let items = parse_tree_items(&page)?;
    Ok((commit, items))
}

fn list_contents(agent: &Agent, commit: &str, path: &str) -> Result<Vec<ContentItem>, String> {
    let page = read_tree_page(agent, commit, path)?;
    parse_tree_items(&page)
}

fn read_tree_page(agent: &Agent, commit: &str, path: &str) -> Result<String, String> {
    let Some(bytes) = get_bytes(agent, &tree_page_url(commit, path))? else {
        return Err("Plugin store not found.".into());
    };
    String::from_utf8(bytes).map_err(|_| "The plugin store sent an unexpected reply.".to_string())
}

/// File bytes for `commit`. Raw at that exact commit is first: jsDelivr's
/// `@main` URL is cached for hours, so a version bump would stay invisible.
fn read_plugin_file(agent: &Agent, commit: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
    match get_bytes(agent, &raw_url(commit, path)) {
        Ok(Some(bytes)) => Ok(Some(bytes)),
        Ok(None) => get_bytes(agent, &cdn_url(commit, path)),
        Err(raw_error) => match get_bytes(agent, &cdn_url(commit, path)) {
            Ok(Some(bytes)) => Ok(Some(bytes)),
            Ok(None) => Err(raw_error),
            Err(_) => Err(raw_error),
        },
    }
}

fn get_bytes(agent: &Agent, url: &str) -> Result<Option<Vec<u8>>, String> {
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| format!("Could not reach the plugin store: {error}"))?;
    let status = response.status().as_u16();
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_FILE)
        .read_to_vec()
        .map_err(|error| format!("Could not read the plugin store: {error}"))?;
    if status == 200 {
        return Ok(Some(bytes));
    }
    if status == 404 {
        return Ok(None);
    }
    let body = String::from_utf8_lossy(&bytes);
    Err(explain_status(status, &body))
}

fn explain_status(status: u16, body: &str) -> String {
    let lower = body.to_ascii_lowercase();
    if status == 429 || lower.contains("rate limit") {
        return "GitHub rate limit. Try again in a minute.".into();
    }
    if status >= 500 {
        return format!("GitHub is unavailable ({status}).");
    }
    format!("GitHub returned {status}.")
}

fn agent() -> Agent {
    let config = Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .user_agent("muzeeka")
        .http_status_as_error(false)
        .build();
    Agent::new_with_config(config)
}

fn tree_page_url(commit: &str, path: &str) -> String {
    let commit = if is_commit(commit) { commit } else { "main" };
    if path.is_empty() {
        format!("https://github.com/{REPO}/tree/{commit}")
    } else {
        format!(
            "https://github.com/{REPO}/tree/{commit}/{}",
            encode_path(path)
        )
    }
}

fn cdn_url(commit: &str, path: &str) -> String {
    format!(
        "https://cdn.jsdelivr.net/gh/{REPO}@{commit}/{}",
        encode_path(path)
    )
}

fn raw_url(commit: &str, path: &str) -> String {
    format!(
        "https://raw.githubusercontent.com/{REPO}/{commit}/{}",
        encode_path(path)
    )
}

/// Commit named on the root tree page, the one sitting next to its file list.
/// A later `currentOid` on the page belongs to another payload and is ignored.
fn parse_commit(page: &str) -> Result<String, String> {
    const TREE: &str = "\"tree\":{\"items\":";
    const OID: &str = "\"currentOid\":\"";
    let tree_at = page
        .find(TREE)
        .ok_or_else(|| "The plugin store sent an unexpected reply.".to_string())?;
    let oid_at = page[..tree_at]
        .rfind(OID)
        .ok_or_else(|| "The plugin store sent an unexpected reply.".to_string())?;
    let rest = &page[oid_at + OID.len()..];
    let end = rest
        .find('"')
        .ok_or_else(|| "The plugin store sent an unexpected reply.".to_string())?;
    let oid = &rest[..end];
    if !is_commit(oid) {
        return Err("The plugin store sent an unexpected reply.".into());
    }
    Ok(oid.to_string())
}

fn is_commit(oid: &str) -> bool {
    oid.len() == 40 && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn versions_differ(installed: &str, available: &str) -> bool {
    let available = available.trim();
    !available.is_empty() && installed.trim() != available
}

fn parse_tree_items(page: &str) -> Result<Vec<ContentItem>, String> {
    const MARKER: &str = "\"tree\":{\"items\":";
    let start = page
        .find(MARKER)
        .ok_or_else(|| "The plugin store sent an unexpected reply.".to_string())?;
    let array = json_array(&page[start + MARKER.len()..])?;
    let listed: Vec<PageItem> = serde_json::from_str(array)
        .map_err(|_| "The plugin store sent an unexpected reply.".to_string())?;
    let mut items = Vec::new();
    for item in listed {
        let kind = match item.content_type.as_str() {
            "directory" | "dir" => "dir",
            "file" => "file",
            _ => continue,
        };
        items.push(ContentItem {
            name: item.name,
            path: item.path,
            kind: kind.to_string(),
            size: 0,
        });
    }
    Ok(items)
}

fn json_array(input: &str) -> Result<&str, String> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    for (index, ch) in input.char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(&input[..=index]);
                }
            }
            _ => {}
        }
    }
    Err("The plugin store sent an unexpected reply.".into())
}

#[derive(Deserialize)]
struct PageItem {
    name: String,
    path: String,
    #[serde(rename = "contentType")]
    content_type: String,
}

fn encode_path(path: &str) -> String {
    path.split('/')
        .map(|segment| urlencoding::encode(segment).into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn catalog_folder(name: &str) -> bool {
    safe_segment(name) && !name.starts_with('.') && !name.eq_ignore_ascii_case("sdk")
}

fn plan_items(items: &[ContentItem]) -> ListingPlan {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for item in items {
        if !safe_segment(&item.name) {
            continue;
        }
        if item.kind == "dir" {
            if !skip_dir(&item.name) {
                dirs.push(item.name.clone());
            }
        } else if item.kind == "file" && !skip_file(&item.name) {
            files.push(item.name.clone());
        }
    }
    files.sort();
    dirs.sort();
    ListingPlan { files, dirs }
}

fn plan_listing(json: &str) -> Result<ListingPlan, String> {
    let items: Vec<ContentItem> = serde_json::from_str(json)
        .map_err(|_| "The plugin store sent an unexpected reply.".to_string())?;
    Ok(plan_items(&items))
}

fn skip_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "src"
                | "target"
                | "tests"
                | "test"
                | "examples"
                | "example"
                | "firmware"
                | "node_modules"
                | ".git"
                | ".github"
        )
}

fn skip_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "cargo.toml" | "cargo.lock" | ".gitignore" | ".gitattributes"
    ) || lower.ends_with(".rs")
        || lower.ends_with(".pdb")
        || lower.ends_with(".exp")
        || lower.ends_with(".lib")
        || lower.ends_with(".md")
        || lower.ends_with(".lock")
}

fn relative_to_folder(folder: &str, repo_path: &str) -> Result<PathBuf, String> {
    let prefix = format!("{folder}/");
    let rest = repo_path
        .strip_prefix(&prefix)
        .ok_or_else(|| format!("Unexpected path {repo_path}"))?;
    safe_relative(rest)
}

fn safe_relative(path: &str) -> Result<PathBuf, String> {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || path.contains(':')
    {
        return Err(format!("Bad plugin path {path}"));
    }
    let mut out = PathBuf::new();
    for segment in path.split('/') {
        if !safe_segment(segment) {
            return Err(format!("Bad plugin path {path}"));
        }
        out.push(segment);
    }
    Ok(out)
}

fn safe_segment(segment: &str) -> bool {
    if segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.ends_with('.')
        || segment.ends_with(' ')
    {
        return false;
    }
    if segment.chars().any(|c| {
        matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
    }) {
        return false;
    }
    let base = segment.split('.').next().unwrap_or(segment);
    !matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_plan_keeps_json_dll_and_ui_and_skips_sources() {
        let listing = r#"[
            {"name":"src","path":"osu-lazer/src","type":"dir","size":0},
            {"name":"target","path":"osu-lazer/target","type":"dir","size":0},
            {"name":"Cargo.toml","path":"osu-lazer/Cargo.toml","type":"file","size":200},
            {"name":"Cargo.lock","path":"osu-lazer/Cargo.lock","type":"file","size":10},
            {"name":".gitignore","path":"osu-lazer/.gitignore","type":"file","size":10},
            {"name":"plugin.json","path":"osu-lazer/plugin.json","type":"file","size":100},
            {"name":"osu_lazer.dll","path":"osu-lazer/osu_lazer.dll","type":"file","size":1000},
            {"name":"ui","path":"osu-lazer/ui","type":"dir","size":0},
            {"name":"README.md","path":"osu-lazer/README.md","type":"file","size":10},
            {"name":"link","path":"osu-lazer/link","type":"symlink","size":0},
            {"name":"../nope","path":"osu-lazer/../nope","type":"file","size":1}
        ]"#;
        let plan = plan_listing(listing).unwrap();
        assert_eq!(plan.dirs, vec!["ui".to_string()]);
        assert_eq!(
            plan.files,
            vec!["osu_lazer.dll".to_string(), "plugin.json".to_string()]
        );
    }

    #[test]
    fn catalog_plugin_reads_the_manifest() {
        let plugin = catalog_plugin(
            "osu-lazer",
            r#"{
                "id": "user.osu-lazer",
                "name": "osu!lazer",
                "version": "0.1.0",
                "author": "muzeeka",
                "description": "plays maps",
                "main": "osu_lazer.dll",
                "runtime": "native",
                "permissions": ["library:write"]
            }"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(plugin.folder, "osu-lazer");
        assert_eq!(plugin.id, "user.osu-lazer");
        assert_eq!(plugin.version, "0.1.0");
        assert!(catalog_plugin("bad", r#"{"id":"nope","name":"X"}"#).is_err());
        assert!(catalog_plugin(
            "remote",
            r#"{"id":"muzeeka.remote","name":"Remote","main":"index.js","runtime":"js"}"#,
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn paths_stay_inside_the_plugin_folder() {
        assert!(catalog_folder("osu-lazer"));
        assert!(catalog_folder("stream-server"));
        assert!(!catalog_folder("sdk"));
        assert!(!catalog_folder(".git"));
        assert!(!catalog_folder("../osu"));
        assert!(!catalog_folder("foo/bar"));
        assert!(relative_to_folder("remote", "remote/ui/index.html").is_ok());
        assert!(relative_to_folder("remote", "remote/../plugin.json").is_err());
        assert!(safe_relative(r"ui\index.html").is_err());
        assert!(safe_relative("/etc/passwd").is_err());
        assert!(safe_relative("index.js").is_ok());
    }

    #[test]
    fn swap_replaces_the_folder_and_drops_the_backup() {
        let root = std::env::temp_dir().join(format!("muzeeka-store-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let staging = root.join(".download-remote");
        let dest = root.join("remote");
        fs::create_dir_all(staging.join("ui")).unwrap();
        fs::write(staging.join("plugin.json"), b"{\"id\":\"muzeeka.remote\"}").unwrap();
        fs::write(staging.join("ui").join("index.html"), b"new").unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("old.txt"), b"old").unwrap();

        swap_tree(&staging, &dest).unwrap();

        assert!(!staging.exists());
        assert!(!root.join(".remote.bak").exists());
        assert_eq!(
            fs::read_to_string(dest.join("plugin.json")).unwrap(),
            "{\"id\":\"muzeeka.remote\"}"
        );
        assert_eq!(
            fs::read_to_string(dest.join("ui").join("index.html")).unwrap(),
            "new"
        );
        assert!(!dest.join("old.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tree_page_lists_plugin_folders() {
        let page = r#"<script type="application/json">{"payload":{"tree":{"items":[{"name":"osu-lazer","path":"osu-lazer","contentType":"directory"},{"name":"README.md","path":"README.md","contentType":"file"},{"name":"link","path":"link","contentType":"symlink"}]}}}</script>"#;
        let items = parse_tree_items(page).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "osu-lazer");
        assert_eq!(items[0].kind, "dir");
        assert_eq!(items[1].kind, "file");
    }

    #[test]
    fn tree_page_pins_the_commit_next_to_the_listing() {
        let sha = "801cfba8c445145b48ddfac2612f9f11f4ba0e02";
        let page = format!(
            r#"{{"currentOid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","payload":{{"currentOid":"{sha}"}},"tree":{{"items":[]}},"later":{{"currentOid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}}}"#
        );
        assert_eq!(parse_commit(&page).unwrap(), sha);
        assert!(parse_commit(r#"{"currentOid":"not-a-sha","tree":{"items":[]}}"#).is_err());
        assert!(parse_commit(r#"{"tree":{"items":[]}}"#).is_err());
    }

    #[test]
    fn file_urls_use_the_pinned_commit() {
        let sha = "801cfba8c445145b48ddfac2612f9f11f4ba0e02";
        assert_eq!(
            raw_url(sha, "remote/plugin.json"),
            format!(
                "https://raw.githubusercontent.com/nnfz/muzeeka-plugins/{sha}/remote/plugin.json"
            )
        );
        assert_eq!(
            cdn_url(sha, "remote/plugin.json"),
            format!("https://cdn.jsdelivr.net/gh/nnfz/muzeeka-plugins@{sha}/remote/plugin.json")
        );
        assert_eq!(
            tree_page_url(sha, "remote"),
            format!("https://github.com/nnfz/muzeeka-plugins/tree/{sha}/remote")
        );
        assert!(!raw_url(sha, "remote/plugin.json").contains("@main"));
        assert!(!raw_url(sha, "remote/plugin.json").contains("/main/"));
    }

    #[test]
    fn version_whitespace_still_counts_as_an_update() {
        assert!(!versions_differ("1.0.0", "1.0.0"));
        assert!(!versions_differ(" 1.0.0 ", "1.0.0"));
        assert!(versions_differ("1.0.0", "1.0.4"));
        assert!(!versions_differ("1.0.0", "  "));
    }

    #[test]
    fn rate_limit_is_a_plain_message() {
        assert_eq!(
            explain_status(403, r#"{"message":"API rate limit exceeded"}"#),
            "GitHub rate limit. Try again in a minute."
        );
        assert_eq!(
            explain_status(502, "bad gateway"),
            "GitHub is unavailable (502)."
        );
    }
}
