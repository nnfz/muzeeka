use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use futures_util::stream;
use if_addrs::IfAddr;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};

use super::control::PlayerControl;

pub const DEFAULT_HTTP_PORT: u16 = 8765;
const DEFAULT_STREAM_INTERVAL_MS: u64 = 250;
const MIN_STREAM_INTERVAL_MS: u64 = 50;
const MAX_STREAM_INTERVAL_MS: u64 = 2000;

#[derive(Debug, Clone, Default)]
pub struct ServeOpts {
    pub port: u16,
    pub static_dir: Option<PathBuf>,
    pub mount_player_api: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HttpStatus {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    /// Best-guess LAN address on the same network.
    pub local_ip: Option<String>,
    /// Other usable IPv4 addresses (VPN/virtual/etc), ranked after `local_ip`.
    pub local_ips: Vec<String>,
    pub urls: Vec<String>,
    pub last_error: Option<String>,
}

struct Inner {
    enabled: bool,
    port: u16,
    running: bool,
    last_error: Option<String>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    static_dir: Option<PathBuf>,
    mount_player_api: bool,
    /// Bumped on stop and on each spawn. A finished listener ignores itself
    /// when this no longer matches, so it cannot clear the next server.
    generation: u64,
}

/// Controllable HTTP server used by plugins.
pub struct HttpServer {
    controller: Arc<dyn PlayerControl>,
    inner: Mutex<Inner>,
}

impl HttpStatus {
    pub fn stopped() -> Self {
        Self {
            enabled: false,
            running: false,
            port: DEFAULT_HTTP_PORT,
            local_ip: None,
            local_ips: Vec::new(),
            urls: Vec::new(),
            last_error: None,
        }
    }
}

impl HttpServer {
    pub fn new(controller: Arc<dyn PlayerControl>) -> Arc<Self> {
        Arc::new(Self {
            controller,
            inner: Mutex::new(Inner {
                enabled: false,
                port: DEFAULT_HTTP_PORT,
                running: false,
                last_error: None,
                shutdown_tx: None,
                static_dir: None,
                mount_player_api: true,
                generation: 0,
            }),
        })
    }

    pub fn status(&self) -> HttpStatus {
        let g = self.inner.lock();
        build_status(&g)
    }

    pub fn apply(self: &Arc<Self>, opts: ServeOpts) -> HttpStatus {
        let port = sanitize_port(opts.port);
        let enabled = true;
        let static_dir = opts.static_dir.clone();
        let mount_player_api = opts.mount_player_api;

        let (stop_first, should_start) = {
            let mut g = self.inner.lock();
            let same = g.enabled == enabled
                && g.port == port
                && g.static_dir == static_dir
                && g.mount_player_api == mount_player_api;
            let starting = g.shutdown_tx.is_some() && !g.running;
            // A stopped listener is not "already applied". Skipping the bind
            // left enabled set, running clear, and the badge stuck on Starting.
            if keep_current_listener(same, g.running, starting) {
                return build_status(&g);
            }

            let stop_first = g.running || g.shutdown_tx.is_some();
            g.enabled = enabled;
            g.port = port;
            g.static_dir = static_dir.clone();
            g.mount_player_api = mount_player_api;
            g.last_error = None;
            (stop_first, enabled)
        };

        if stop_first {
            self.signal_shutdown();
            // Give the OS a moment to release the socket on Windows.
            std::thread::sleep(Duration::from_millis(80));
        }

        if should_start {
            self.spawn(port, static_dir, mount_player_api);
            // Wait briefly for bind result so UI shows accurate running/error state.
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(25));
                let g = self.inner.lock();
                if g.running || g.last_error.is_some() {
                    break;
                }
            }
        }

        self.status()
    }

    pub fn stop(&self) {
        let tx = {
            let mut g = self.inner.lock();
            g.enabled = false;
            g.running = false;
            g.last_error = None;
            g.generation = g.generation.wrapping_add(1);
            g.shutdown_tx.take()
        };
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
    }

    fn signal_shutdown(&self) {
        let tx = {
            let mut g = self.inner.lock();
            g.running = false;
            g.generation = g.generation.wrapping_add(1);
            g.shutdown_tx.take()
        };
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
    }

    fn spawn(self: &Arc<Self>, port: u16, static_dir: Option<PathBuf>, mount_player_api: bool) {
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let generation = {
            let mut g = self.inner.lock();
            g.generation = g.generation.wrapping_add(1);
            g.port = port;
            g.static_dir = static_dir.clone();
            g.mount_player_api = mount_player_api;
            g.shutdown_tx = Some(shutdown_tx);
            g.running = false;
            g.last_error = None;
            g.generation
        };

        let server = Arc::clone(self);
        let controller = Arc::clone(&self.controller);

        std::thread::Builder::new()
            .name("muzeeka-http".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        finish_listener(
                            &server,
                            generation,
                            Some(format!("Failed to start HTTP runtime: {e}")),
                        );
                        return;
                    }
                };

                rt.block_on(async {
                    match run_server(
                        controller,
                        port,
                        static_dir,
                        mount_player_api,
                        shutdown_rx,
                        &server,
                        generation,
                    )
                    .await
                    {
                        Ok(()) => finish_listener(&server, generation, None),
                        Err(error) => finish_listener(&server, generation, Some(error)),
                    }
                });
            })
            .expect("spawn plugin HTTP thread");
    }
}

fn keep_current_listener(same: bool, running: bool, starting: bool) -> bool {
    same && (running || starting)
}

fn finish_listener(server: &HttpServer, generation: u64, error: Option<String>) {
    let mut g = server.inner.lock();
    if g.generation != generation {
        return;
    }
    g.running = false;
    g.shutdown_tx = None;
    if g.enabled {
        g.last_error = error;
    }
}

fn build_status(g: &Inner) -> HttpStatus {
    let port = g.port;
    let ips = lan_ipv4_candidates();
    let local_ip = ips.first().cloned();
    let local_ips = if ips.len() > 1 {
        ips[1..].to_vec()
    } else {
        Vec::new()
    };
    let urls = if g.running {
        public_urls(port, &ips)
    } else {
        Vec::new()
    };
    HttpStatus {
        enabled: g.enabled,
        running: g.running,
        port,
        local_ip,
        local_ips,
        urls,
        last_error: g.last_error.clone(),
    }
}

async fn run_server(
    controller: Arc<dyn PlayerControl>,
    port: u16,
    static_dir: Option<PathBuf>,
    mount_player_api: bool,
    shutdown_rx: oneshot::Receiver<()>,
    server: &HttpServer,
    generation: u64,
) -> Result<(), String> {
    let state = AppState { controller, port };

    // LAN apps / other origins: allow browser and native clients to call the API.
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let mut app = Router::new();
    if mount_player_api {
        app = app
            .route("/api", get(api_info))
            .route("/api/info", get(api_info))
            .route("/api/state", get(api_state))
            .route("/api/stream", get(api_stream))
            .route("/api/events", get(api_stream))
            .route("/api/playlists", get(api_playlists))
            .route("/api/playlist", get(api_playlist))
            .route("/api/play", post(api_play))
            .route("/api/toggle", post(api_toggle))
            .route("/api/pause", post(api_pause))
            .route("/api/resume", post(api_resume))
            .route("/api/next", post(api_next))
            .route("/api/prev", post(api_prev))
            .route("/api/seek", post(api_seek))
            .route("/api/volume", post(api_volume))
            .route("/api/playlist/select", post(api_select_playlist))
            .route("/api/shuffle/toggle", post(api_toggle_shuffle))
            .route("/api/repeat/toggle", post(api_toggle_repeat))
            .route("/api/cover", get(api_cover))
            .route("/api/playlist/create", post(api_playlist_create))
            .route("/api/playlist/rename", post(api_playlist_rename))
            .route("/api/playlist/delete", post(api_playlist_delete))
            .route("/api/playlist/clear", post(api_playlist_clear))
            .route("/api/playlist/tracks", post(api_playlist_tracks))
            .route("/api/tracks/delete", post(api_tracks_delete))
            .route("/api/library/import", post(api_library_import))
            .route("/api/library/remote", post(api_library_remote));
    }

    let app = if let Some(dir) = static_dir {
        let index = dir.join("index.html");
        let files = ServeDir::new(&dir)
            .append_index_html_on_directories(true)
            .fallback(ServeFile::new(index));
        app.fallback_service(files)
    } else {
        app.route("/", get(index_missing))
    };

    let app = app.layer(cors).with_state(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("Failed to bind HTTP server on port {port}: {e}"))?;

    {
        let mut g = server.inner.lock();
        if g.generation == generation && g.enabled {
            g.running = true;
            g.last_error = None;
        }
    }

    eprintln!(
        "Plugin HTTP: http://localhost:{port}  |  API stream: http://localhost:{port}/api/stream"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = shutdown_rx.await;
        })
        .await
        .map_err(|e| format!("HTTP server error: {e}"))
}

#[derive(Clone)]
struct AppState {
    controller: Arc<dyn PlayerControl>,
    port: u16,
}

#[derive(Debug, Deserialize)]
struct PlayBody {
    path: String,
    #[serde(default, alias = "playlistId")]
    playlist_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SeekBody {
    position: f64,
}

#[derive(Debug, Deserialize)]
struct VolumeBody {
    volume: f32,
}

#[derive(Debug, Deserialize)]
struct PlaylistBody {
    id: String,
}

#[derive(Debug, Deserialize)]
struct CoverQuery {
    path: String,
}

#[derive(Debug, Deserialize)]
struct StreamQuery {
    /// Snapshot interval in milliseconds (clamped 50..=2000). Default 250.
    #[serde(default = "default_stream_interval_ms")]
    interval: u64,
    /// `sse` (default) or `ndjson` for a plain newline-delimited JSON body stream.
    #[serde(default)]
    format: Option<String>,
}

fn default_stream_interval_ms() -> u64 {
    DEFAULT_STREAM_INTERVAL_MS
}

fn clamp_stream_interval_ms(ms: u64) -> u64 {
    ms.clamp(MIN_STREAM_INTERVAL_MS, MAX_STREAM_INTERVAL_MS)
}

#[derive(Debug, Serialize)]
struct EndpointDoc {
    method: &'static str,
    path: &'static str,
    description: &'static str,
}

#[derive(Debug, Serialize)]
struct StreamDoc {
    sse: &'static str,
    ndjson: &'static str,
    event: &'static str,
    default_interval_ms: u64,
    description: &'static str,
}

#[derive(Debug, Serialize)]
struct InfoResponse {
    name: &'static str,
    version: &'static str,
    port: u16,
    urls: Vec<String>,
    stream: StreamDoc,
    endpoints: Vec<EndpointDoc>,
}

#[derive(Debug, Serialize)]
struct OkResponse {
    ok: bool,
}

#[derive(Debug, Serialize)]
struct ToggleShuffleResponse {
    shuffle_enabled: bool,
}

#[derive(Debug, Serialize)]
struct ToggleRepeatResponse {
    repeat_mode: String,
}

async fn index_missing() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        "Plugin did not provide a static UI directory",
    )
}

async fn api_info(State(state): State<AppState>) -> Json<InfoResponse> {
    Json(InfoResponse {
        name: "muzeeka",
        version: env!("CARGO_PKG_VERSION"),
        port: state.port,
        urls: public_urls(state.port, &lan_ipv4_candidates()),
        stream: StreamDoc {
            sse: "/api/stream",
            ndjson: "/api/stream?format=ndjson",
            event: "state",
            default_interval_ms: DEFAULT_STREAM_INTERVAL_MS,
            description: "Long-lived stream of player state (position, track, volume, shuffle/repeat). Prefer SSE for browsers (EventSource); use NDJSON for simple scripts.",
        },
        endpoints: vec![
            EndpointDoc {
                method: "GET",
                path: "/api/info",
                description: "API discovery (this document)",
            },
            EndpointDoc {
                method: "GET",
                path: "/api/state",
                description: "One-shot player state snapshot",
            },
            EndpointDoc {
                method: "GET",
                path: "/api/stream",
                description: "Live state stream (SSE by default, ?format=ndjson, ?interval=250)",
            },
            EndpointDoc {
                method: "GET",
                path: "/api/events",
                description: "Alias of /api/stream",
            },
            EndpointDoc {
                method: "GET",
                path: "/api/playlists",
                description: "Playlist list",
            },
            EndpointDoc {
                method: "GET",
                path: "/api/playlist?id=...",
                description: "Playlist tracks",
            },
            EndpointDoc {
                method: "GET",
                path: "/api/cover?path=...",
                description: "Track cover image bytes",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/play",
                description: "Play track { path, playlistId? }",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/toggle",
                description: "Play/pause toggle",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/pause",
                description: "Pause",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/resume",
                description: "Resume",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/next",
                description: "Next track",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/prev",
                description: "Previous track",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/seek",
                description: "Seek { position } seconds",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/volume",
                description: "Volume { volume } 0.0–1.0",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/playlist/select",
                description: "Select playlist { id }",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/shuffle/toggle",
                description: "Toggle shuffle",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/repeat/toggle",
                description: "Cycle repeat mode",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/playlist/create",
                description: "Create a playlist { name }",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/playlist/rename",
                description: "Rename { id, name }",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/playlist/delete",
                description: "Delete a playlist { id }. Tracks stay in the library",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/playlist/clear",
                description: "Remove every track from a playlist { id }",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/playlist/tracks",
                description: "Import files into a playlist { id, paths, clear? }",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/tracks/delete",
                description: "Remove tracks from the library { paths }. Files stay on disk",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/library/import",
                description: "Import files { paths, playlist? | playlistId?, clear?, open? }",
            },
            EndpointDoc {
                method: "POST",
                path: "/api/library/remote",
                description: "Add browser-provided remote tracks { tracks: [{ url, title, artist, album?, durationSecs?, liked? }] }",
            },
        ],
    })
}

fn json_value<T: Serialize>(value: T) -> Result<Json<serde_json::Value>, AppError> {
    serde_json::to_value(value)
        .map(Json)
        .map_err(|error| AppError(format!("Failed to serialize response: {error}")))
}

fn snapshot_state_json(controller: &dyn PlayerControl) -> Result<String, String> {
    let state = controller.get_state()?;
    serde_json::to_string(&state).map_err(|e| format!("Failed to serialize state: {e}"))
}

/// Live player-state feed for external apps.
///
/// - Default: **SSE** (`text/event-stream`), event name `state`, JSON payload.
/// - `?format=ndjson`: continuous `application/x-ndjson` body (one JSON object per line).
/// - `?interval=250`: snapshot interval in ms (50–2000).
async fn api_stream(
    State(state): State<AppState>,
    Query(query): Query<StreamQuery>,
    headers: HeaderMap,
) -> Response {
    let interval_ms = clamp_stream_interval_ms(query.interval);
    let want_ndjson = match query.format.as_deref() {
        Some(f) if f.eq_ignore_ascii_case("ndjson") || f.eq_ignore_ascii_case("jsonl") => true,
        Some(f) if f.eq_ignore_ascii_case("sse") || f.eq_ignore_ascii_case("event-stream") => false,
        _ => headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|a| a.contains("ndjson") || a.contains("x-ndjson")),
    };

    if want_ndjson {
        ndjson_stream_response(state.controller, interval_ms).into_response()
    } else {
        sse_stream_response(state.controller, interval_ms).into_response()
    }
}

enum StreamPhase {
    Active {
        controller: Arc<dyn PlayerControl>,
        first: bool,
    },
    Done,
}

fn sse_stream_response(
    controller: Arc<dyn PlayerControl>,
    interval_ms: u64,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>> + Send + 'static> {
    let stream = stream::unfold(
        StreamPhase::Active {
            controller,
            first: true,
        },
        move |phase| async move {
            let StreamPhase::Active { controller, first } = phase else {
                return None;
            };
            if !first {
                tokio::time::sleep(Duration::from_millis(interval_ms)).await;
            }
            match snapshot_state_json(controller.as_ref()) {
                Ok(json) => {
                    let event = Event::default().event("state").data(json);
                    Some((
                        Ok::<_, Infallible>(event),
                        StreamPhase::Active {
                            controller,
                            first: false,
                        },
                    ))
                }
                Err(err) => {
                    let event = Event::default().event("error").data(err);
                    Some((Ok(event), StreamPhase::Done))
                }
            }
        },
    );

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

fn ndjson_stream_response(controller: Arc<dyn PlayerControl>, interval_ms: u64) -> Response {
    let stream = stream::unfold(
        StreamPhase::Active {
            controller,
            first: true,
        },
        move |phase| async move {
            let StreamPhase::Active { controller, first } = phase else {
                return None;
            };
            if !first {
                tokio::time::sleep(Duration::from_millis(interval_ms)).await;
            }
            match snapshot_state_json(controller.as_ref()) {
                Ok(json) => {
                    let line = format!("{json}\n");
                    Some((
                        Ok::<_, Infallible>(axum::body::Bytes::from(line)),
                        StreamPhase::Active {
                            controller,
                            first: false,
                        },
                    ))
                }
                Err(_) => None,
            }
        },
    );

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::CONNECTION, "keep-alive")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[derive(Debug, Deserialize)]
struct RemoteTracksBody {
    #[serde(default)]
    tracks: Vec<serde_json::Value>,
}

async fn api_library_remote(
    State(state): State<AppState>,
    Json(body): Json<RemoteTracksBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    let mut added = Vec::with_capacity(body.tracks.len());
    for track in body.tracks {
        added.push(state.controller.add_remote_track(track)?);
    }
    Ok(Json(serde_json::json!({ "ok": true, "tracks": added })))
}

async fn api_state(State(state): State<AppState>) -> Result<Json<serde_json::Value>, AppError> {
    json_value(state.controller.get_state()?)
}

async fn api_playlists(State(state): State<AppState>) -> Result<Json<serde_json::Value>, AppError> {
    json_value(state.controller.playlists()?)
}

#[derive(Debug, Deserialize)]
struct PlaylistQuery {
    id: String,
}

async fn api_playlist(
    State(state): State<AppState>,
    Query(query): Query<PlaylistQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    json_value(state.controller.playlist(&query.id)?)
}

async fn api_play(
    State(state): State<AppState>,
    Json(body): Json<PlayBody>,
) -> Result<Json<OkResponse>, AppError> {
    state
        .controller
        .play(&body.path, body.playlist_id.as_deref())?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_toggle(State(state): State<AppState>) -> Result<Json<OkResponse>, AppError> {
    state.controller.toggle()?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_pause(State(state): State<AppState>) -> Result<Json<OkResponse>, AppError> {
    state.controller.pause()?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_resume(State(state): State<AppState>) -> Result<Json<OkResponse>, AppError> {
    state.controller.resume()?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_next(State(state): State<AppState>) -> Result<Json<OkResponse>, AppError> {
    state.controller.next()?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_prev(State(state): State<AppState>) -> Result<Json<OkResponse>, AppError> {
    state.controller.prev()?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_seek(
    State(state): State<AppState>,
    Json(body): Json<SeekBody>,
) -> Result<Json<OkResponse>, AppError> {
    state.controller.seek(body.position)?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_volume(
    State(state): State<AppState>,
    Json(body): Json<VolumeBody>,
) -> Result<Json<OkResponse>, AppError> {
    state.controller.set_volume(body.volume)?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_select_playlist(
    State(state): State<AppState>,
    Json(body): Json<PlaylistBody>,
) -> Result<Json<OkResponse>, AppError> {
    state.controller.select_playlist(&body.id)?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_toggle_shuffle(
    State(state): State<AppState>,
) -> Result<Json<ToggleShuffleResponse>, AppError> {
    let enabled = state.controller.toggle_shuffle()?;
    Ok(Json(ToggleShuffleResponse {
        shuffle_enabled: enabled,
    }))
}

async fn api_toggle_repeat(
    State(state): State<AppState>,
) -> Result<Json<ToggleRepeatResponse>, AppError> {
    let mode = state.controller.toggle_repeat()?;
    Ok(Json(ToggleRepeatResponse { repeat_mode: mode }))
}

#[derive(Debug, Deserialize)]
struct NameBody {
    name: String,
}

#[derive(Debug, Deserialize)]
struct RenameBody {
    id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct TracksBody {
    #[serde(default, alias = "playlistId")]
    id: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    clear: bool,
}

#[derive(Debug, Deserialize)]
struct PathsBody {
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportBody {
    #[serde(default)]
    playlist_id: Option<String>,
    #[serde(default)]
    playlist: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    open: bool,
}

fn collect_paths(paths: Vec<String>, path: Option<String>) -> Result<Vec<String>, String> {
    let mut out = paths
        .into_iter()
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect::<Vec<_>>();
    if let Some(path) = path
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
    {
        out.push(path);
    }
    if out.is_empty() {
        return Err("missing paths".into());
    }
    Ok(out)
}

async fn api_playlist_create(
    State(state): State<AppState>,
    Json(body): Json<NameBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    json_value(state.controller.create_playlist(&body.name)?)
}

async fn api_playlist_rename(
    State(state): State<AppState>,
    Json(body): Json<RenameBody>,
) -> Result<Json<OkResponse>, AppError> {
    state.controller.rename_playlist(&body.id, &body.name)?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_playlist_delete(
    State(state): State<AppState>,
    Json(body): Json<PlaylistBody>,
) -> Result<Json<OkResponse>, AppError> {
    state.controller.delete_playlist(&body.id)?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_playlist_clear(
    State(state): State<AppState>,
    Json(body): Json<PlaylistBody>,
) -> Result<Json<OkResponse>, AppError> {
    state.controller.clear_playlist(&body.id)?;
    Ok(Json(OkResponse { ok: true }))
}

async fn api_playlist_tracks(
    State(state): State<AppState>,
    Json(body): Json<TracksBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    let paths = collect_paths(body.paths, None)?;
    if body.clear {
        state.controller.clear_playlist(&body.id)?;
    }
    let request = super::model::ImportRequest {
        playlist_id: Some(body.id),
        playlist_name: None,
        paths,
        labels: Vec::new(),
        clear: false,
        open: false,
    };
    json_value(state.controller.import(request)?)
}

async fn api_tracks_delete(
    State(state): State<AppState>,
    Json(body): Json<PathsBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    let paths = collect_paths(body.paths, body.path)?;
    let removed = state.controller.delete_tracks(paths)?;
    json_value(serde_json::json!({ "ok": true, "removed": removed }))
}

async fn api_library_import(
    State(state): State<AppState>,
    Json(body): Json<ImportBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    let paths = collect_paths(body.paths, body.path)?;
    let request = super::model::ImportRequest {
        playlist_id: body.playlist_id.filter(|id| !id.trim().is_empty()),
        playlist_name: body.playlist.filter(|name| !name.trim().is_empty()),
        paths,
        labels: Vec::new(),
        clear: body.clear,
        open: body.open,
    };
    json_value(state.controller.import(request)?)
}

async fn api_cover(
    State(state): State<AppState>,
    Query(query): Query<CoverQuery>,
) -> Result<Response, AppError> {
    match state.controller.cover_bytes(&query.path)? {
        Some((bytes, mime)) => {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(&mime).unwrap_or(HeaderValue::from_static("image/jpeg")),
            );
            headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=3600"),
            );
            Ok((StatusCode::OK, headers, bytes).into_response())
        }
        None => Ok(StatusCode::NOT_FOUND.into_response()),
    }
}

pub fn sanitize_port(port: u16) -> u16 {
    if port < 1024 {
        DEFAULT_HTTP_PORT
    } else {
        port
    }
}

fn lan_ipv4_candidates() -> Vec<String> {
    let mut scored: Vec<(i32, String)> = Vec::new();

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            let IfAddr::V4(v4) = iface.addr else {
                continue;
            };
            let ip = v4.ip;
            if !is_usable_lan_v4(ip) {
                continue;
            }
            let score = score_lan_v4(ip, &iface.name);
            if score <= -100 {
                continue;
            }
            let s = ip.to_string();
            if scored.iter().any(|(_, existing)| existing == &s) {
                continue;
            }
            scored.push((score, s));
        }
    }

    if let Some(ip) = udp_outbound_v4() {
        if is_usable_lan_v4(ip) {
            let s = ip.to_string();
            if let Some((score, _)) = scored.iter_mut().find(|(_, existing)| existing == &s) {
                *score += 15;
            } else {
                let score = score_lan_v4(ip, "") + 10;
                if score > -100 {
                    scored.push((score, s));
                }
            }
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, ip)| ip).collect()
}

fn is_usable_lan_v4(ip: Ipv4Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
        return false;
    }
    // 169.254.0.0/16 link-local — not useful on a LAN.
    if ip.is_link_local() {
        return false;
    }
    true
}

fn score_lan_v4(ip: Ipv4Addr, iface_name: &str) -> i32 {
    let o = ip.octets();
    let mut score: i32 = 0;
    let name = iface_name.to_ascii_lowercase();

    // Clash/Mihomo fake-IP / benchmark range — never prefer.
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return -250;
    }

    // RFC1918 private networks (what phones use on home Wi‑Fi).
    if o[0] == 10 {
        score += 120;
    } else if o[0] == 172 && (16..=31).contains(&o[1]) {
        score += 110;
    } else if o[0] == 192 && o[1] == 168 {
        score += 130;
    } else if o[0] == 100 && (64..=127).contains(&o[1]) {
        // CGNAT / Tailscale-ish — ok as fallback.
        score += 40;
    } else {
        // Public or exotic — rarely what you want for "open on phone".
        score -= 40;
    }

    // Radmin-style 26.x and other odd tunnels.
    if o[0] == 26 {
        score -= 60;
    }

    // Adapter name heuristics (Windows + common virtuals).
    const PENALIZE: &[&str] = &[
        "vmware",
        "vbox",
        "virtualbox",
        "hyper-v",
        "vethernet",
        "wsl",
        "docker",
        "radmin",
        "hamachi",
        "zerotier",
        "outline",
        "tap-windows",
        "tap0",
        "tun",
        "mihomo",
        "clash",
        "meta",
        "loopback",
        "bluetooth",
        "isatap",
        "teredo",
    ];
    for p in PENALIZE {
        if name.contains(p) {
            score -= 90;
            break;
        }
    }

    const PREFER: &[&str] = &[
        "ethernet",
        "wi-fi",
        "wifi",
        "wlan",
        "local area connection",
        "беспровод", // Wireless (RU Windows)
        "ethernet",
        "eth",
        "en0",
        "en1",
    ];
    for p in PREFER {
        if name.contains(p) {
            score += 35;
            break;
        }
    }

    // Host-only adapters often claim *.1 without being the PC's LAN address.
    if o[3] == 1 && (name.contains("vmware") || name.contains("virtual") || name.contains("vbox")) {
        score -= 40;
    }

    score
}

fn udp_outbound_v4() -> Option<Ipv4Addr> {
    // Does not send packets; OS selects the interface for that route.
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) => Some(v4),
        _ => None,
    }
}

fn public_urls(port: u16, ips: &[String]) -> Vec<String> {
    let mut urls = vec![format!("http://localhost:{port}")];
    for ip in ips {
        urls.push(format!("http://{ip}:{port}"));
    }
    urls
}

struct AppError(String);

impl From<String> for AppError {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (StatusCode::BAD_REQUEST, self.0).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::keep_current_listener;

    #[test]
    fn a_stopped_listener_is_not_treated_as_already_running() {
        assert!(keep_current_listener(true, true, false));
        assert!(keep_current_listener(true, false, true));
        assert!(!keep_current_listener(true, false, false));
        assert!(!keep_current_listener(false, true, false));
    }
}
