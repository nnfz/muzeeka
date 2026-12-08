use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};

use super::control::{ok_value, PlayerControl, SessionControl};
use super::http::HttpHub;
use super::http_server::{sanitize_port, ServeOpts, DEFAULT_HTTP_PORT};
use super::manifest::{
    AUDIO_DEVICES, AUDIO_OUTPUT, HTTP_LISTEN, LIBRARY_READ, LIBRARY_REMOTE, LIBRARY_WRITE,
    PLAYER_CONTROL, PLAYER_READ, UI_PAGE,
};
use super::model::ImportRequest;
use crate::ui::session::{
    PageAlign, PageAxis, PageBlock, PageEvent, PageEventKind, PageFill, PageFrame, PageJustify,
    PageRegistration, PageScroll, PageUpdate,
};

#[derive(Clone)]
pub struct PluginHost {
    pub control: Arc<dyn PlayerControl>,
    pub http: Arc<HttpHub>,
}

impl PluginHost {
    pub fn new() -> Self {
        let control = SessionControl::shared();
        let http = HttpHub::new(Arc::clone(&control));
        Self { control, http }
    }
}

pub struct PluginCall<'a> {
    pub plugin_id: &'a str,
    pub permissions: &'a [String],
    pub dir: &'a Path,
}

impl PluginHost {
    pub fn dispatch(
        &self,
        call: &PluginCall<'_>,
        method: &str,
        payload: &str,
    ) -> Result<Value, String> {
        let args: Value = if payload.is_empty() {
            json!({})
        } else {
            serde_json::from_str(payload).unwrap_or_else(|_| json!({}))
        };
        self.dispatch_value(call, method, &args)
    }

    pub fn dispatch_value(
        &self,
        call: &PluginCall<'_>,
        method: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let perms = call.permissions;
        let dir = call.dir;
        let plugin_id = call.plugin_id;
        let control = &self.control;

        match method {
            "player.state" => {
                require(perms, PLAYER_READ)?;
                Ok(serde_json::to_value(control.get_state()?).unwrap_or(Value::Null))
            }
            "player.play" => {
                require(perms, PLAYER_CONTROL)?;
                let path = string_arg(args, "path")?;
                let playlist_id = args
                    .get("playlistId")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty());
                control.play(&path, playlist_id)?;
                Ok(ok_value())
            }
            "player.pause" => {
                require(perms, PLAYER_CONTROL)?;
                control.pause()?;
                Ok(ok_value())
            }
            "player.resume" => {
                require(perms, PLAYER_CONTROL)?;
                control.resume()?;
                Ok(ok_value())
            }
            "player.toggle" => {
                require(perms, PLAYER_CONTROL)?;
                control.toggle()?;
                Ok(ok_value())
            }
            "player.next" => {
                require(perms, PLAYER_CONTROL)?;
                control.next()?;
                Ok(ok_value())
            }
            "player.prev" => {
                require(perms, PLAYER_CONTROL)?;
                control.prev()?;
                Ok(ok_value())
            }
            "player.seek" => {
                require(perms, PLAYER_CONTROL)?;
                let position = args
                    .get("position")
                    .and_then(Value::as_f64)
                    .ok_or("seek: missing position")?;
                control.seek(position)?;
                Ok(ok_value())
            }
            "player.volume" => {
                require(perms, PLAYER_CONTROL)?;
                let volume = args.get("volume").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                control.set_volume(volume)?;
                Ok(ok_value())
            }
            "library.playlists" => {
                require(perms, LIBRARY_READ)?;
                Ok(serde_json::to_value(control.playlists()?).unwrap_or(Value::Null))
            }
            "library.playlist" => {
                require(perms, LIBRARY_READ)?;
                let id = string_arg(args, "id")?;
                Ok(serde_json::to_value(control.playlist(&id)?).unwrap_or(Value::Null))
            }
            "library.tracks" => {
                require(perms, LIBRARY_READ)?;
                let query = args.get("query").and_then(Value::as_str).unwrap_or("");
                control.tracks(query)
            }
            "library.createPlaylist" => {
                require(perms, LIBRARY_WRITE)?;
                let name = string_arg(args, "name")?;
                Ok(serde_json::to_value(control.create_playlist(&name)?).unwrap_or(Value::Null))
            }
            "library.ensurePlaylist" => {
                require(perms, LIBRARY_WRITE)?;
                let name = string_arg(args, "name")?;
                Ok(serde_json::to_value(control.ensure_playlist(&name)?).unwrap_or(Value::Null))
            }
            "library.renamePlaylist" => {
                require(perms, LIBRARY_WRITE)?;
                let id = playlist_id(args)?;
                let name = string_arg(args, "name")?;
                control.rename_playlist(&id, &name)?;
                Ok(ok_value())
            }
            "library.deletePlaylist" => {
                require(perms, LIBRARY_WRITE)?;
                let id = playlist_id(args)?;
                control.delete_playlist(&id)?;
                Ok(ok_value())
            }
            "library.clearPlaylist" => {
                require(perms, LIBRARY_WRITE)?;
                let id = playlist_id(args)?;
                control.clear_playlist(&id)?;
                Ok(ok_value())
            }
            "library.addTracks" | "library.import" => {
                require(perms, LIBRARY_WRITE)?;
                let request = import_request(args, method == "library.addTracks")?;
                control.import(request)
            }
            "library.removeTracks" => {
                require(perms, LIBRARY_WRITE)?;
                let id = playlist_id(args)?;
                let paths = paths_arg(args)?;
                let removed = control.remove_tracks(&id, paths)?;
                Ok(json!({ "ok": true, "removed": removed }))
            }
            "library.deleteTracks" => {
                require(perms, LIBRARY_WRITE)?;
                let paths = paths_arg(args)?;
                let removed = control.delete_tracks(paths)?;
                Ok(json!({ "ok": true, "removed": removed }))
            }
            "library.setLiked" => {
                require(perms, LIBRARY_WRITE)?;
                let path = string_arg(args, "path")?;
                let liked = args.get("liked").and_then(Value::as_bool).unwrap_or(true);
                control.set_liked(&path, liked)?;
                Ok(ok_value())
            }
            "library.addRemoteTrack" => {
                require(perms, LIBRARY_REMOTE)?;
                control.add_remote_track(args.clone())
            }
            "audio.devices" => {
                require(perms, AUDIO_DEVICES)?;
                Ok(serde_json::to_value(control.devices()?).unwrap_or(Value::Null))
            }
            "audio.addOutput" => {
                require(perms, AUDIO_OUTPUT)?;
                let device_id = args
                    .get("deviceId")
                    .and_then(Value::as_i64)
                    .ok_or("addOutput: missing deviceId")? as i32;
                let volume = args
                    .get("volume")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0) as f32;
                Ok(serde_json::to_value(control.add_output(device_id, volume)?)
                    .unwrap_or(Value::Null))
            }
            "audio.setOutputVolume" => {
                require(perms, AUDIO_OUTPUT)?;
                let id = string_arg(args, "id")?;
                let volume = args
                    .get("volume")
                    .and_then(Value::as_f64)
                    .ok_or("setOutputVolume: missing volume")?
                    .clamp(0.0, 1.0) as f32;
                Ok(
                    serde_json::to_value(control.set_output_volume(&id, volume)?)
                        .unwrap_or(Value::Null),
                )
            }
            "audio.removeOutput" => {
                require(perms, AUDIO_OUTPUT)?;
                let id = string_arg(args, "id")?;
                control.remove_output(&id)?;
                Ok(ok_value())
            }
            "audio.outputs" => {
                require(perms, AUDIO_OUTPUT)?;
                Ok(serde_json::to_value(control.outputs()?).unwrap_or(Value::Null))
            }
            "http.serve" => {
                require(perms, HTTP_LISTEN)?;
                let opts = parse_serve_opts(args, dir)?;
                let status = self.http.serve(plugin_id, opts)?;
                Ok(serde_json::to_value(status).unwrap_or(Value::Null))
            }
            "http.stop" => {
                require(perms, HTTP_LISTEN)?;
                self.http.stop(plugin_id);
                Ok(ok_value())
            }
            "http.status" => {
                require(perms, HTTP_LISTEN)?;
                Ok(serde_json::to_value(self.http.status(plugin_id)).unwrap_or(Value::Null))
            }
            "plugin.getConfig" | "settings.get" => Ok(load_settings(plugin_id)),
            "plugin.openUrl" => {
                let url = string_arg(args, "url")?;
                if !(url.starts_with("https://")
                    || url.starts_with("http://localhost")
                    || url.starts_with("http://127.0.0.1"))
                {
                    return Err("plugin.openUrl only accepts https or local callback URLs".into());
                }
                crate::ui::plugins::open_url(&url)?;
                Ok(ok_value())
            }
            "plugin.setConfig" | "settings.set" => {
                let values = if method == "settings.set" {
                    args.get("values").cloned().unwrap_or_else(|| args.clone())
                } else {
                    args.clone()
                };
                if !values.is_object() {
                    return Err("settings.set expects an object".into());
                }
                merge_settings(plugin_id, values)
            }
            // Custom pages. blocks: heading, text, row, button, toggle, div, svg, image.
            // div is a flex box (dir, align, justify, gap, pad, radius, bg, scroll, children).
            // image.src is an http(s) URL. The player downloads it.
            // ui.registerPage { id, name, icon?, blocks?, open? }
            // ui.updatePage { id, name?, icon?, blocks? }
            // ui.unregisterPage { id }
            // ui.openPage { id }
            // ui.events {} -> { events: [{ pageId, id, kind, on? }] }
            "ui.registerPage" => {
                require(perms, UI_PAGE)?;
                let page = parse_page_registration(args)?;
                control.register_page(plugin_id.to_string(), page)?;
                Ok(ok_value())
            }
            "ui.updatePage" => {
                require(perms, UI_PAGE)?;
                let page = parse_page_update(args)?;
                control.update_page(plugin_id.to_string(), page)?;
                Ok(ok_value())
            }
            "ui.unregisterPage" => {
                require(perms, UI_PAGE)?;
                let id = string_arg(args, "id")?;
                control.unregister_page(plugin_id.to_string(), id)?;
                Ok(ok_value())
            }
            "ui.openPage" => {
                require(perms, UI_PAGE)?;
                let id = string_arg(args, "id")?;
                control.open_page(plugin_id.to_string(), id)?;
                Ok(ok_value())
            }
            "ui.events" => {
                require(perms, UI_PAGE)?;
                let events = control.take_page_events(plugin_id.to_string())?;
                Ok(json!({ "events": events.iter().map(page_event_json).collect::<Vec<_>>() }))
            }
            "log.info" => {
                let message = args.get("message").and_then(Value::as_str).unwrap_or("");
                super::log::push("info", plugin_id, message);
                Ok(ok_value())
            }
            "log.error" => {
                let message = args.get("message").and_then(Value::as_str).unwrap_or("");
                super::log::push("error", plugin_id, message);
                Ok(ok_value())
            }
            other => Err(format!("Unknown plugin API '{other}'")),
        }
    }
}

const MAX_PAGE_NODES: usize = 240;
const MAX_PAGE_DEPTH: usize = 6;
const MAX_PAGE_TEXT: usize = 2_000;
const MAX_PAGE_ICON: usize = 48 * 1024;

fn parse_page_registration(args: &Value) -> Result<PageRegistration, String> {
    let blocks = match args.get("blocks") {
        Some(value) => parse_page_blocks(value)?,
        None => Vec::new(),
    };
    Ok(PageRegistration {
        id: page_id_arg(args)?,
        name: page_name_arg(args, true)?.unwrap_or_default(),
        icon_svg: parse_page_icon(args.get("icon"))?,
        blocks,
        open: args.get("open").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn parse_page_update(args: &Value) -> Result<PageUpdate, String> {
    let blocks = match args.get("blocks") {
        Some(value) => Some(parse_page_blocks(value)?),
        None => None,
    };
    let name = page_name_arg(args, false)?;
    let icon_svg = match args.get("icon") {
        Some(value) => Some(parse_page_icon(Some(value))?),
        None => None,
    };
    Ok(PageUpdate {
        id: page_id_arg(args)?,
        name,
        icon_svg,
        blocks,
    })
}

fn page_name_arg(args: &Value, required: bool) -> Result<Option<String>, String> {
    let Some(value) = args.get("name") else {
        if required {
            return Err("missing 'name'".into());
        }
        return Ok(None);
    };
    let name = value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or("missing 'name'")?;
    if name.chars().count() > 80 {
        return Err("name is too long".into());
    }
    Ok(Some(name.to_string()))
}

fn page_id_arg(args: &Value) -> Result<String, String> {
    let id = string_arg(args, "id")?;
    if !is_page_token(&id) {
        return Err("invalid page id".into());
    }
    Ok(id)
}

fn parse_page_icon(value: Option<&Value>) -> Result<Vec<u8>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let raw = value.as_str().ok_or("icon must be a string")?;
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = if raw.starts_with('<') {
        raw.as_bytes().to_vec()
    } else {
        let compact: String = raw.chars().filter(|ch| !ch.is_whitespace()).collect();
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, compact)
            .map_err(|_| "icon is not svg or base64".to_string())?
    };
    if bytes.len() > MAX_PAGE_ICON {
        return Err("icon is too large".into());
    }
    Ok(bytes)
}

fn parse_page_blocks(value: &Value) -> Result<Vec<PageBlock>, String> {
    let mut count = 0;
    let mut ids = std::collections::HashSet::new();
    parse_block_list(value, "", 1, &mut count, &mut ids)
}

fn parse_block_list(
    value: &Value,
    path: &str,
    depth: usize,
    count: &mut usize,
    ids: &mut std::collections::HashSet<String>,
) -> Result<Vec<PageBlock>, String> {
    let Some(list) = value.as_array() else {
        return Err(if path.is_empty() {
            "blocks must be a list".into()
        } else {
            format!("block {path}: 'children' must be a list")
        });
    };
    let mut blocks = Vec::with_capacity(list.len());
    for (index, item) in list.iter().enumerate() {
        let here = if path.is_empty() {
            index.to_string()
        } else {
            format!("{path}.{index}")
        };
        blocks.push(parse_page_block(&here, item, depth, count, ids)?);
    }
    Ok(blocks)
}

fn parse_page_block(
    path: &str,
    item: &Value,
    depth: usize,
    count: &mut usize,
    ids: &mut std::collections::HashSet<String>,
) -> Result<PageBlock, String> {
    *count += 1;
    if *count > MAX_PAGE_NODES {
        return Err("too many blocks".into());
    }
    let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "heading" => Ok(PageBlock::Heading(block_text(item, path, "text", 200)?)),
        "text" => Ok(PageBlock::Text {
            text: block_text(item, path, "text", MAX_PAGE_TEXT)?,
            muted: item.get("muted").and_then(Value::as_bool).unwrap_or(false),
        }),
        "row" => Ok(PageBlock::Row {
            label: block_text(item, path, "label", 80)?,
            value: optional_block_text(item, path, "value", 500)?,
        }),
        "button" => {
            let id = block_control_id(item, path, ids)?;
            Ok(PageBlock::Button {
                label: block_label(item, path, &id)?,
                id,
            })
        }
        "toggle" => {
            let id = block_control_id(item, path, ids)?;
            Ok(PageBlock::Toggle {
                label: block_label(item, path, &id)?,
                on: item.get("on").and_then(Value::as_bool).unwrap_or(false),
                id,
            })
        }
        "div" => parse_page_div(item, path, depth, count, ids),
        "svg" => parse_page_svg(item, path),
        "image" => parse_page_image(item, path),
        "track" => {
            let id = block_control_id(item, path, ids)?;
            Ok(PageBlock::Track {
                title: block_text(item, path, "title", 200)?,
                artist: optional_block_text(item, path, "artist", 200)?,
                album: optional_block_text(item, path, "album", 200)?,
                duration: u32::from(page_px(item, path, "duration", u16::MAX)?.unwrap_or(0)),
                cover: optional_http_url(item, path, "cover")?,
                current: item
                    .get("current")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                liked: item.get("liked").and_then(Value::as_bool),
                id,
            })
        }
        "like" => {
            let id = block_control_id(item, path, ids)?;
            Ok(PageBlock::Like {
                liked: item.get("liked").and_then(Value::as_bool).unwrap_or(false),
                id,
            })
        }
        "playlist" => {
            let id = block_control_id(item, path, ids)?;
            Ok(PageBlock::Playlist {
                name: block_text(item, path, "name", 120)?,
                count: u32::from(page_px(item, path, "count", u16::MAX)?.unwrap_or(0)),
                cover: optional_http_url(item, path, "cover")?,
                active: item.get("active").and_then(Value::as_bool).unwrap_or(false),
                id,
            })
        }
        "" => Err(format!("block {path}: missing 'type'")),
        other => Err(format!("block {path}: unknown type '{other}'")),
    }
}

fn parse_page_div(
    item: &Value,
    path: &str,
    depth: usize,
    count: &mut usize,
    ids: &mut std::collections::HashSet<String>,
) -> Result<PageBlock, String> {
    if depth > MAX_PAGE_DEPTH {
        return Err(format!("block {path}: nested too deep"));
    }
    let children = match item.get("children") {
        Some(value) => parse_block_list(value, path, depth + 1, count, ids)?,
        None => Vec::new(),
    };
    Ok(PageBlock::Div(PageFrame {
        axis: page_axis(item, path)?,
        align: page_align(item, path)?,
        justify: page_justify(item, path)?,
        fill: page_fill(item, path)?,
        gap: page_px(item, path, "gap", 64)?.unwrap_or(0),
        pad: page_px(item, path, "pad", 48)?.unwrap_or(0),
        radius: page_px(item, path, "radius", 32)?.unwrap_or(0),
        grow: item.get("grow").and_then(Value::as_bool).unwrap_or(false),
        wrap: item.get("wrap").and_then(Value::as_bool).unwrap_or(false),
        scroll: page_scroll(item, path)?,
        width: page_px(item, path, "w", 800)?,
        height: page_px(item, path, "h", 800)?,
        children,
    }))
}

fn parse_page_svg(item: &Value, path: &str) -> Result<PageBlock, String> {
    let raw = item
        .get("svg")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("block {path}: missing 'svg'"))?;
    if !raw.starts_with('<') {
        return Err(format!("block {path}: 'svg' must be svg markup"));
    }
    if raw.len() > MAX_PAGE_ICON {
        return Err(format!("block {path}: 'svg' is too large"));
    }
    let size = page_px(item, path, "size", 64)?.unwrap_or(16);
    if size < 8 {
        return Err(format!("block {path}: 'size' is too small"));
    }
    Ok(PageBlock::Svg {
        data: raw.as_bytes().to_vec(),
        size,
    })
}

fn parse_page_image(item: &Value, path: &str) -> Result<PageBlock, String> {
    let src = item
        .get("src")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("block {path}: missing 'src'"))?;
    if !(src.starts_with("https://") || src.starts_with("http://")) {
        return Err(format!("block {path}: 'src' must be an http url"));
    }
    if src.len() > 2_000 || src.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(format!("block {path}: 'src' is invalid"));
    }
    let width = page_px(item, path, "w", 480)?.unwrap_or(160);
    let height = page_px(item, path, "h", 480)?.unwrap_or(160);
    if width < 8 || height < 8 {
        return Err(format!("block {path}: image is too small"));
    }
    Ok(PageBlock::Image {
        src: src.to_string(),
        width,
        height,
        radius: page_px(item, path, "radius", 32)?.unwrap_or(0),
    })
}

fn optional_http_url(item: &Value, path: &str, key: &str) -> Result<Option<String>, String> {
    let Some(src) = item.get(key).and_then(Value::as_str).map(str::trim) else {
        return Ok(None);
    };
    if src.is_empty() {
        return Ok(None);
    }
    if !(src.starts_with("https://") || src.starts_with("http://"))
        || src.len() > 2_000
        || src.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(format!("block {path}: '{key}' must be an http url"));
    }
    Ok(Some(src.to_string()))
}

fn page_scroll(item: &Value, path: &str) -> Result<PageScroll, String> {
    match item.get("scroll").and_then(Value::as_str) {
        None | Some("none") => Ok(PageScroll::None),
        Some("x") => Ok(PageScroll::X),
        Some("y") => Ok(PageScroll::Y),
        Some(other) => Err(format!("block {path}: unknown scroll '{other}'")),
    }
}

fn page_axis(item: &Value, path: &str) -> Result<PageAxis, String> {
    match item.get("dir").and_then(Value::as_str) {
        None | Some("col" | "column") => Ok(PageAxis::Column),
        Some("row") => Ok(PageAxis::Row),
        Some(other) => Err(format!("block {path}: unknown dir '{other}'")),
    }
}

fn page_align(item: &Value, path: &str) -> Result<PageAlign, String> {
    match item.get("align").and_then(Value::as_str) {
        None | Some("stretch") => Ok(PageAlign::Stretch),
        Some("start") => Ok(PageAlign::Start),
        Some("center") => Ok(PageAlign::Center),
        Some("end") => Ok(PageAlign::End),
        Some(other) => Err(format!("block {path}: unknown align '{other}'")),
    }
}

fn page_justify(item: &Value, path: &str) -> Result<PageJustify, String> {
    match item.get("justify").and_then(Value::as_str) {
        None | Some("start") => Ok(PageJustify::Start),
        Some("center") => Ok(PageJustify::Center),
        Some("end") => Ok(PageJustify::End),
        Some("between") => Ok(PageJustify::Between),
        Some(other) => Err(format!("block {path}: unknown justify '{other}'")),
    }
}

fn page_fill(item: &Value, path: &str) -> Result<PageFill, String> {
    match item.get("bg").and_then(Value::as_str) {
        None | Some("none") => Ok(PageFill::None),
        Some("elevated") => Ok(PageFill::Elevated),
        Some("surface") => Ok(PageFill::Surface),
        Some("accent") => Ok(PageFill::Accent),
        Some("soft") => Ok(PageFill::Soft),
        Some(other) => Err(format!("block {path}: unknown bg '{other}'")),
    }
}

fn page_px(item: &Value, path: &str, key: &str, max: u16) -> Result<Option<u16>, String> {
    let Some(value) = item.get(key) else {
        return Ok(None);
    };
    let n = value
        .as_u64()
        .ok_or_else(|| format!("block {path}: '{key}' must be a number"))?;
    if n > u64::from(max) {
        return Err(format!("block {path}: '{key}' is too large"));
    }
    Ok(Some(n as u16))
}

fn block_text(item: &Value, path: &str, key: &str, max: usize) -> Result<String, String> {
    let text = item
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("block {path}: missing '{key}'"))?;
    if text.chars().count() > max {
        return Err(format!("block {path}: '{key}' is too long"));
    }
    Ok(text.to_string())
}

fn optional_block_text(item: &Value, path: &str, key: &str, max: usize) -> Result<String, String> {
    let Some(text) = item.get(key).and_then(Value::as_str) else {
        return Ok(String::new());
    };
    let text = text.trim();
    if text.chars().count() > max {
        return Err(format!("block {path}: '{key}' is too long"));
    }
    Ok(text.to_string())
}

fn block_label(item: &Value, path: &str, id: &str) -> Result<String, String> {
    match item.get("label").and_then(Value::as_str).map(str::trim) {
        Some(text) if !text.is_empty() => {
            if text.chars().count() > 80 {
                return Err(format!("block {path}: 'label' is too long"));
            }
            Ok(text.to_string())
        }
        _ => Ok(id.to_string()),
    }
}

fn block_control_id(
    item: &Value,
    path: &str,
    ids: &mut std::collections::HashSet<String>,
) -> Result<String, String> {
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| format!("block {path}: missing 'id'"))?;
    if !is_page_token(id) {
        return Err(format!("block {path}: invalid id"));
    }
    if !ids.insert(id.to_string()) {
        return Err(format!("block {path}: duplicate id '{id}'"));
    }
    Ok(id.to_string())
}

fn is_page_token(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

fn page_event_json(event: &PageEvent) -> Value {
    match event.kind {
        PageEventKind::Click => json!({
            "pageId": event.page_id,
            "id": event.control_id,
            "kind": "click",
        }),
        PageEventKind::Toggle(on) => json!({
            "pageId": event.page_id,
            "id": event.control_id,
            "kind": "toggle",
            "on": on,
        }),
    }
}

fn require(perms: &[String], need: &str) -> Result<(), String> {
    if perms.iter().any(|perm| perm == need) {
        Ok(())
    } else {
        Err(format!("Plugin is missing permission '{need}'"))
    }
}

fn string_arg(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("missing '{key}'"))
}

fn playlist_id(args: &Value) -> Result<String, String> {
    args.get("playlistId")
        .and_then(Value::as_str)
        .or_else(|| args.get("id").and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "missing 'id'".to_string())
}

pub fn paths_arg(args: &Value) -> Result<Vec<String>, String> {
    if let Some(path) = args.get("path").and_then(Value::as_str) {
        let path = path.trim();
        if !path.is_empty() {
            return Ok(vec![path.to_string()]);
        }
    }
    let Some(value) = args.get("paths") else {
        return Err("missing 'paths'".into());
    };
    if let Some(path) = value.as_str() {
        let path = path.trim();
        if path.is_empty() {
            return Err("missing 'paths'".into());
        }
        return Ok(vec![path.to_string()]);
    }
    let Some(list) = value.as_array() else {
        return Err("missing 'paths'".into());
    };
    let paths: Vec<String> = list
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect();
    if paths.is_empty() {
        return Err("missing 'paths'".into());
    }
    Ok(paths)
}

fn import_request(args: &Value, require_playlist: bool) -> Result<ImportRequest, String> {
    let paths = paths_arg(args)?;
    let playlist_id = args
        .get("playlistId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let playlist_name = args
        .get("playlist")
        .or_else(|| args.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if require_playlist && playlist_id.is_none() && playlist_name.is_none() {
        return Err("missing playlist id or name".into());
    }
    Ok(ImportRequest {
        playlist_id,
        playlist_name,
        paths,
        labels: labels_arg(args),
        clear: args.get("clear").and_then(Value::as_bool).unwrap_or(false),
        open: args.get("open").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn labels_arg(args: &Value) -> Vec<crate::ui::plugins::model::ImportLabel> {
    let Some(list) = args.get("labels").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            let path = item.get("path").and_then(Value::as_str)?.trim();
            if path.is_empty() {
                return None;
            }
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let artist = item
                .get("artist")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let cover = item
                .get("cover")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() && artist.is_empty() && cover.is_empty() {
                return None;
            }
            Some(crate::ui::plugins::model::ImportLabel {
                path: path.to_string(),
                title,
                artist,
                cover,
            })
        })
        .collect()
}

fn plugin_settings_path(plugin_id: &str) -> Result<PathBuf, String> {
    super::paths::plugin_data_dir(plugin_id).map(|dir| dir.join("settings.json"))
}

pub fn load_settings(plugin_id: &str) -> Value {
    plugin_settings_path(plugin_id)
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_else(|| json!({}))
}

pub fn save_settings(plugin_id: &str, value: &Value) -> Result<(), String> {
    let path = plugin_settings_path(plugin_id)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Failed to create plugin data dir: {error}"))?;
    }
    let raw = serde_json::to_string_pretty(value)
        .map_err(|error| format!("Failed to serialize plugin settings: {error}"))?;
    std::fs::write(&path, raw).map_err(|error| format!("Failed to write plugin settings: {error}"))
}

pub fn merge_settings(plugin_id: &str, patch: Value) -> Result<Value, String> {
    let mut current = load_settings(plugin_id);
    if let (Some(obj), Some(patch_obj)) = (current.as_object_mut(), patch.as_object()) {
        for (key, value) in patch_obj {
            obj.insert(key.clone(), value.clone());
        }
    } else {
        current = patch;
    }
    save_settings(plugin_id, &current)?;
    Ok(current)
}

fn parse_serve_opts(args: &Value, plugin_dir: &Path) -> Result<ServeOpts, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Raw {
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        static_dir: Option<String>,
        #[serde(default)]
        mount: Vec<String>,
    }
    let raw: Raw = serde_json::from_value(args.clone())
        .map_err(|error| format!("http.serve options: {error}"))?;
    let static_dir = raw
        .static_dir
        .filter(|value| !value.trim().is_empty())
        .map(|rel| {
            let path = PathBuf::from(rel);
            if path.is_absolute() {
                path
            } else {
                plugin_dir.join(path)
            }
        });
    Ok(ServeOpts {
        port: sanitize_port(raw.port.unwrap_or(DEFAULT_HTTP_PORT)),
        static_dir,
        mount_player_api: raw.mount.iter().any(|mount| mount == "player-api"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_accept_one_string_or_a_list() {
        let one = json!({ "path": "C:/Games/a.flac" });
        assert_eq!(
            paths_arg(&one).unwrap(),
            vec!["C:/Games/a.flac".to_string()]
        );
        let many = json!({ "paths": ["a.mp3", " ", "b.mp3"] });
        assert_eq!(
            paths_arg(&many).unwrap(),
            vec!["a.mp3".to_string(), "b.mp3".to_string()]
        );
    }

    #[test]
    fn a_cover_only_label_is_kept() {
        let args = json!({
            "labels": [
                { "path": "a", "cover": "bg.jpg" },
                { "path": "b", "title": "", "artist": "" },
                { "path": "" }
            ]
        });
        let labels = labels_arg(&args);
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].path, "a");
        assert_eq!(labels[0].cover, "bg.jpg");
    }

    #[test]
    fn a_page_accepts_svg_and_blocks() {
        let raw = json!({
            "id": "panel",
            "name": "Panel",
            "icon": "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
            "open": true,
            "blocks": [
                { "type": "heading", "text": "Hello" },
                { "type": "text", "text": "Quiet", "muted": true },
                { "type": "row", "label": "Port", "value": "COM5" },
                { "type": "button", "id": "scan", "label": "Scan" },
                { "type": "toggle", "id": "invert", "label": "Invert", "on": true }
            ]
        });
        let page = parse_page_registration(&raw).unwrap();
        assert!(page.open);
        assert!(page.icon_svg.starts_with(b"<svg"));
        assert_eq!(page.blocks.len(), 5);
        assert!(matches!(page.blocks[3], PageBlock::Button { ref id, .. } if id == "scan"));
    }

    #[test]
    fn a_page_icon_may_be_base64() {
        let raw = json!({
            "id": "panel",
            "name": "Panel",
            "icon": "PHN2Zy8+"
        });
        let page = parse_page_registration(&raw).unwrap();
        assert_eq!(page.icon_svg, b"<svg/>");
    }

    #[test]
    fn an_unknown_block_is_rejected() {
        let raw = json!({
            "id": "panel",
            "name": "Panel",
            "blocks": [{ "type": "web" }]
        });
        let error = parse_page_registration(&raw).unwrap_err();
        assert!(error.contains("unknown type"));
    }

    #[test]
    fn a_div_keeps_a_nested_button() {
        let raw = json!({
            "id": "panel",
            "name": "Panel",
            "blocks": [{
                "type": "div",
                "dir": "row",
                "align": "center",
                "gap": 8,
                "bg": "elevated",
                "children": [
                    { "type": "svg", "svg": "<svg xmlns=\"http://www.w3.org/2000/svg\"/>", "size": 16 },
                    { "type": "button", "id": "play", "label": "Play" }
                ]
            }]
        });
        let page = parse_page_registration(&raw).unwrap();
        let PageBlock::Div(frame) = &page.blocks[0] else {
            panic!("expected a div");
        };
        assert_eq!(frame.axis, crate::ui::session::PageAxis::Row);
        assert!(matches!(frame.children[1], PageBlock::Button { ref id, .. } if id == "play"));
    }

    #[test]
    fn an_image_must_be_an_http_url() {
        let ok = json!({
            "id": "panel",
            "name": "Panel",
            "blocks": [{
                "type": "div",
                "dir": "row",
                "scroll": "x",
                "children": [{
                    "type": "image",
                    "src": "https://cdn-images.dzcdn.net/images/cover/abc/500x500-000000-80-0-0.jpg",
                    "w": 164,
                    "h": 164,
                    "radius": 4
                }]
            }]
        });
        let page = parse_page_registration(&ok).unwrap();
        let PageBlock::Div(frame) = &page.blocks[0] else {
            panic!("expected a div");
        };
        assert_eq!(frame.scroll, crate::ui::session::PageScroll::X);
        assert!(
            matches!(frame.children[0], PageBlock::Image { ref src, .. } if src.starts_with("https://"))
        );

        let file = json!({
            "id": "panel",
            "name": "Panel",
            "blocks": [{ "type": "image", "src": "C:/covers/a.jpg" }]
        });
        assert!(parse_page_registration(&file).is_err());
    }

    #[test]
    fn a_nested_duplicate_id_is_rejected() {
        let raw = json!({
            "id": "panel",
            "name": "Panel",
            "blocks": [{
                "type": "div",
                "children": [
                    { "type": "button", "id": "go" },
                    { "type": "div", "children": [{ "type": "toggle", "id": "go" }] }
                ]
            }]
        });
        assert!(parse_page_registration(&raw).is_err());
    }

    #[test]
    fn a_duplicate_control_id_is_rejected() {
        let raw = json!({
            "id": "panel",
            "name": "Panel",
            "blocks": [
                { "type": "button", "id": "go" },
                { "type": "toggle", "id": "go" }
            ]
        });
        assert!(parse_page_registration(&raw).is_err());
    }

    #[test]
    fn library_blocks_are_parsed() {
        let raw = json!({
            "id": "panel",
            "name": "Panel",
            "blocks": [
                {
                    "type": "track", "id": "t1", "title": "Song", "artist": "Band",
                    "album": "LP", "duration": 215, "current": true, "liked": false,
                    "cover": "https://example.com/a.jpg"
                },
                { "type": "like", "id": "l1", "liked": true },
                { "type": "playlist", "id": "p1", "name": "Mix", "count": 3, "active": true }
            ]
        });
        let page = parse_page_registration(&raw).unwrap();
        assert!(matches!(
            page.blocks[0],
            PageBlock::Track { ref id, duration: 215, current: true, liked: Some(false), .. } if id == "t1"
        ));
        assert!(matches!(
            page.blocks[1],
            PageBlock::Like { liked: true, .. }
        ));
        assert!(matches!(
            page.blocks[2],
            PageBlock::Playlist {
                count: 3,
                active: true,
                ..
            }
        ));
    }

    #[test]
    fn a_track_needs_a_title_and_an_http_cover() {
        let no_title = json!({
            "id": "panel", "name": "Panel",
            "blocks": [{ "type": "track", "id": "t1" }]
        });
        assert!(parse_page_registration(&no_title).is_err());
        let file_cover = json!({
            "id": "panel", "name": "Panel",
            "blocks": [{ "type": "track", "id": "t1", "title": "S", "cover": "C:/a.jpg" }]
        });
        assert!(parse_page_registration(&file_cover).is_err());
    }
}
