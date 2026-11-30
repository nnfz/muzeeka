use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Once};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::{Condvar, Mutex};
use serde_json::{json, Map, Value};

use super::discord_pipe::DiscordPipe;

use crate::audio::cue;
use crate::audio::metadata::{self, TrackMetadata};
use crate::audio::player::{PlaybackState, PlayerStateSnapshot};
use crate::library::MusicFile;

pub const DISCORD_CLIENT_ID: &str = "1525094033666473995";

const META_CACHE_CAP: usize = 4;

static META_CACHE: Mutex<Vec<(String, TrackMetadata)>> = Mutex::new(Vec::new());

/// Library rows win over file tags. The file reader in this player is a stub,
/// and the names on screen already live in the library.
static LIBRARY_NOTES: LazyLock<Mutex<HashMap<String, LibraryNote>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ACTIVE: Mutex<Option<DiscordPresence>> = Mutex::new(None);
static DIRTY: Mutex<bool> = Mutex::new(false);
static DIRTY_CV: Condvar = Condvar::new();
static WORKER: Once = Once::new();
static NONCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
struct LibraryNote {
    title: String,
    artist: String,
    album: String,
    cover: Option<String>,
}

/// One library row published for Rich Presence.
#[derive(Clone)]
pub struct LibraryTrackNote {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: Option<String>,
}

/// Replace the path → title/artist/album/cover table used by the next presence update.
pub fn note_library(tracks: &[LibraryTrackNote]) {
    let mut notes = HashMap::with_capacity(tracks.len());
    for track in tracks {
        if track.path.is_empty() {
            continue;
        }
        notes.insert(
            path_key(&track.path),
            LibraryNote {
                title: track.title.clone(),
                artist: track.artist.clone(),
                album: track.album.clone(),
                cover: track.cover.clone(),
            },
        );
    }
    *LIBRARY_NOTES.lock() = notes;
}

/// Open the cover-url cache and keep a process-wide handle so quit can clear presence.
pub fn start(app_data_dir: PathBuf, enabled: bool) -> DiscordPresence {
    super::imgbb::load_saved_key(&app_data_dir.join("settings.json"));
    super::cover_url_cache::init(app_data_dir);
    super::imgbb::load_env();
    let presence = DiscordPresence::new();
    presence.configure(enabled);
    *ACTIVE.lock() = Some(presence.clone());
    let inner = presence.inner.clone();
    WORKER.call_once(|| {
        thread::Builder::new()
            .name("muzeeka-discord".into())
            .spawn(move || worker(inner))
            .ok();
    });
    poke();
    presence
}

fn poke() {
    *DIRTY.lock() = true;
    DIRTY_CV.notify_one();
}

/// Settings key for local-cover uploads. Blank falls back to `IMGBB_API_KEY`.
pub fn set_cover_upload_key(key: Option<&str>) {
    super::imgbb::set_saved_key(key);
}

/// Forget failed imgBB uploads so the current track can try the key again.
pub fn forget_failed_cover_uploads() {
    super::imgbb::drop_failed_uploads();
}

/// Clear the activity and drop the IPC client. Later playback updates stay quiet.
pub fn shutdown_active() {
    if let Some(presence) = ACTIVE.lock().take() {
        presence.shutdown();
    }
}

#[derive(Clone)]
pub struct DiscordPresence {
    inner: Arc<Mutex<PresenceInner>>,
    lookup_generation: Arc<AtomicU64>,
}

struct PresenceInner {
    enabled: bool,
    pending_snapshot: Option<PlayerStateSnapshot>,
    drop_client: bool,
    retry_now: bool,
    last_track_path: Option<String>,
    last_cover_url: Option<String>,
    last_sync_key: Option<String>,
}

#[derive(Clone)]
struct ActivityPayload {
    title: String,
    artist: String,
    album: Option<String>,
    cover_url: Option<String>,
    position: f64,
    duration: f64,
    paused: bool,
}

impl DiscordPresence {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(PresenceInner {
                enabled: true,
                pending_snapshot: None,
                drop_client: false,
                retry_now: false,
                last_track_path: None,
                last_cover_url: None,
                last_sync_key: None,
            })),
            lookup_generation: Arc::new(AtomicU64::new(0)),
        }
    }

    fn bump_lookup_generation(&self) -> u64 {
        self.lookup_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn lookup_is_current(generation: u64, gen: &AtomicU64) -> bool {
        generation == gen.load(Ordering::SeqCst)
    }

    pub fn configure(&self, enabled: bool) {
        {
            let mut inner = self.inner.lock();
            let changed = inner.enabled != enabled;
            inner.enabled = enabled;
            if !enabled {
                self.bump_lookup_generation();
                inner.drop_client = true;
                inner.pending_snapshot = None;
                inner.retry_now = false;
            } else if changed {
                inner.retry_now = true;
                inner.last_track_path = None;
                inner.last_cover_url = None;
                inner.last_sync_key = None;
            }
        }
        poke();
    }

    pub fn update_from_player(&self, snapshot: &PlayerStateSnapshot) {
        let spawn = {
            let mut inner = self.inner.lock();
            if !inner.enabled {
                return;
            }
            let mut spawn = None;
            if clears_presence(snapshot) {
                self.bump_lookup_generation();
                inner.last_track_path = None;
                inner.last_cover_url = None;
                inner.last_sync_key = None;
            } else if let Some(track_path) = snapshot.current_file.clone() {
                if inner.last_track_path.as_deref() != Some(track_path.as_str()) {
                    inner.last_track_path = Some(track_path.clone());
                    inner.last_cover_url = None;
                    inner.last_sync_key = None;
                    spawn = Some(track_path);
                }
            }
            inner.pending_snapshot = Some(snapshot.clone());
            spawn
        };
        poke();
        if let Some(track_path) = spawn {
            let track_meta = metadata_for_path(&track_path);
            let title = track_meta
                .title
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| filename_title(&track_path));
            let artist = track_meta
                .artist
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "Unknown Artist".to_string());
            let album = track_meta.album.filter(|value| !value.is_empty());
            self.spawn_cover_lookup(track_path, artist, title, album);
        }
    }

    pub fn shutdown(&self) {
        self.bump_lookup_generation();
        {
            let mut inner = self.inner.lock();
            // Quit must not wait on the pipe. Closing it drops the activity,
            // and a blocked read used to freeze the window on the UI thread.
            inner.enabled = false;
            inner.drop_client = true;
            inner.pending_snapshot = None;
            inner.last_sync_key = None;
        }
        poke();
    }

    /// Push the current snapshot even when the last activity used the same path.
    /// Used after a title or cover edit, and when presence is turned back on.
    pub fn force_update(&self, snapshot: &PlayerStateSnapshot) {
        {
            let mut inner = self.inner.lock();
            inner.last_sync_key = None;
            inner.last_track_path = None;
            inner.last_cover_url = None;
        }
        self.update_from_player(snapshot);
    }

    fn spawn_cover_lookup(
        &self,
        track_path: String,
        artist: String,
        title: String,
        album: Option<String>,
    ) {
        let generation = self.bump_lookup_generation();
        let gen = Arc::clone(&self.lookup_generation);
        let inner = self.inner.clone();
        thread::spawn(move || {
            if !Self::lookup_is_current(generation, &gen) {
                return;
            }

            let cover_url = resolve_cover_url(&track_path, &artist, &title, album.as_deref());

            if !Self::lookup_is_current(generation, &gen) {
                return;
            }

            let Some(cover_url) = cover_url else {
                return;
            };

            {
                let mut guard = inner.lock();
                if !Self::lookup_is_current(generation, &gen) {
                    return;
                }
                if !guard.enabled {
                    return;
                }
                if guard.last_track_path.as_deref() != Some(track_path.as_str()) {
                    return;
                }
                guard.last_cover_url = Some(cover_url);
                guard.last_sync_key = None;
            }
            poke();
        });
    }

    fn sync_key(track_path: &str, payload: &ActivityPayload) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            track_path,
            payload.title,
            payload.artist,
            payload.album.as_deref().unwrap_or(""),
            payload.cover_url.as_deref().unwrap_or(""),
            payload.paused,
            payload.position.round() as i64,
            payload.duration.round() as i64,
        )
    }
}

fn worker(inner: Arc<Mutex<PresenceInner>>) {
    let mut pipe: Option<DiscordPipe> = None;
    let mut backoff = Duration::from_secs(1);
    let mut last_attempt = None;
    let mut retry_at: Option<Instant> = None;
    loop {
        {
            let mut dirty = DIRTY.lock();
            loop {
                if *dirty {
                    break;
                }
                match retry_at {
                    Some(at) if Instant::now() >= at => break,
                    Some(at) => {
                        if DIRTY_CV.wait_until(&mut dirty, at).timed_out() {
                            break;
                        }
                    }
                    None => DIRTY_CV.wait(&mut dirty),
                }
            }
            *dirty = false;
        }
        retry_at = None;
        match plan(&inner, pipe.is_some()) {
            Plan::Wait => {}
            Plan::DropPipe => {
                close_pipe(pipe.take());
                inner.lock().last_sync_key = None;
                // Off and on can share one wake. Close first, then publish if
                // presence is still wanted. A second DropPipe means stay closed.
                if let Plan::Publish { body, key, retry } = plan(&inner, false) {
                    retry_at = publish(
                        &inner,
                        &mut pipe,
                        &mut backoff,
                        &mut last_attempt,
                        body,
                        key,
                        retry,
                    );
                }
            }
            Plan::Publish { body, key, retry } => {
                retry_at = publish(
                    &inner,
                    &mut pipe,
                    &mut backoff,
                    &mut last_attempt,
                    body,
                    key,
                    retry,
                );
            }
        }
    }
}

/// Returns when to try the pipe again. `None` means wait until the next poke.
fn publish(
    inner: &Mutex<PresenceInner>,
    pipe: &mut Option<DiscordPipe>,
    backoff: &mut Duration,
    last_attempt: &mut Option<Instant>,
    body: String,
    key: String,
    retry: bool,
) -> Option<Instant> {
    if pipe.is_none() {
        if let Some(at) = *last_attempt {
            if at.elapsed() < *backoff && !retry {
                return Some(at + *backoff);
            }
        }
        match DiscordPipe::connect(DISCORD_CLIENT_ID) {
            Ok(connected) => {
                *pipe = Some(connected);
                *backoff = Duration::from_secs(1);
            }
            Err(error) => {
                eprintln!("Discord RPC connect failed: {error}");
                if !inner.lock().enabled {
                    return None;
                }
                return Some(note_failure(backoff, last_attempt));
            }
        }
    }
    if !inner.lock().enabled {
        close_pipe(pipe.take());
        return None;
    }
    let result = pipe.as_ref().map(|client| client.exchange(1, &body));
    match result {
        Some(Ok(reply)) if reply_ok(&reply) => {
            let mut guard = inner.lock();
            if guard.enabled {
                guard.last_sync_key = Some(key);
            } else {
                drop(guard);
                close_pipe(pipe.take());
            }
            None
        }
        Some(Ok(reply)) => {
            eprintln!("Discord RPC update failed: {}", clip_reply(&reply));
            close_pipe(pipe.take());
            inner.lock().last_sync_key = None;
            Some(note_failure(backoff, last_attempt))
        }
        Some(Err(error)) => {
            eprintln!("Discord RPC update failed: {error}");
            close_pipe(pipe.take());
            inner.lock().last_sync_key = None;
            Some(note_failure(backoff, last_attempt))
        }
        None => None,
    }
}

fn note_failure(backoff: &mut Duration, last_attempt: &mut Option<Instant>) -> Instant {
    let now = Instant::now();
    *last_attempt = Some(now);
    *backoff = (*backoff * 2).min(Duration::from_secs(30));
    now + *backoff
}

enum Plan {
    Wait,
    DropPipe,
    Publish {
        body: String,
        key: String,
        retry: bool,
    },
}

fn matching_cover(guard: &PresenceInner, snapshot: Option<&PlayerStateSnapshot>) -> Option<String> {
    let path = snapshot?.current_file.as_deref()?;
    if guard.last_track_path.as_deref() == Some(path) {
        guard.last_cover_url.clone()
    } else {
        None
    }
}

fn plan(inner: &Mutex<PresenceInner>, pipe_open: bool) -> Plan {
    let (enabled, drop_client, retry, snapshot, cover, previous_key) = {
        let mut guard = inner.lock();
        let drop_client = guard.drop_client;
        guard.drop_client = false;
        let snapshot = guard.pending_snapshot.clone();
        let cover = matching_cover(&guard, snapshot.as_ref());
        (
            guard.enabled,
            drop_client,
            guard.retry_now,
            snapshot,
            cover,
            guard.last_sync_key.clone(),
        )
    };
    if drop_client {
        return Plan::DropPipe;
    }
    if !enabled {
        return Plan::Wait;
    }
    let Some(snapshot) = snapshot else {
        return Plan::Wait;
    };
    if clears_presence(&snapshot) {
        return Plan::DropPipe;
    }
    let Some(track_path) = snapshot.current_file.clone() else {
        return Plan::DropPipe;
    };
    let payload = payload_for(&track_path, &snapshot, cover);
    let key = DiscordPresence::sync_key(&track_path, &payload);
    if pipe_open && previous_key.as_deref() == Some(key.as_str()) {
        inner.lock().retry_now = false;
        return Plan::Wait;
    }
    inner.lock().retry_now = false;
    Plan::Publish {
        body: activity_message(&payload),
        key,
        retry,
    }
}

fn clears_presence(snapshot: &PlayerStateSnapshot) -> bool {
    snapshot.current_file.is_none()
        || (snapshot.state == PlaybackState::Stopped && !snapshot.is_playing && !snapshot.is_paused)
}

fn payload_for(
    track_path: &str,
    snapshot: &PlayerStateSnapshot,
    cover_url: Option<String>,
) -> ActivityPayload {
    let track_meta = metadata_for_path(track_path);
    let title = track_meta
        .title
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| filename_title(track_path));
    let artist = track_meta
        .artist
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Unknown Artist".to_string());
    let album = track_meta.album.filter(|value| !value.is_empty());
    let duration = if snapshot.duration > 0.0 {
        snapshot.duration
    } else {
        track_meta.duration_secs.unwrap_or(0.0)
    };
    ActivityPayload {
        title,
        artist,
        album,
        cover_url,
        position: snapshot.position,
        duration,
        paused: snapshot.is_paused || snapshot.state == PlaybackState::Paused,
    }
}

fn activity_message(payload: &ActivityPayload) -> String {
    let mut activity = Map::new();
    activity.insert("details".into(), json!(truncate(&payload.title, 128)));
    activity.insert("state".into(), json!(truncate(&payload.artist, 128)));
    activity.insert("type".into(), json!(2));
    activity.insert("status_display_type".into(), json!(2));
    if !payload.paused {
        if let Some((start, end)) = timeline(payload.position, payload.duration) {
            activity.insert("timestamps".into(), json!({ "start": start, "end": end }));
        }
    }
    if let Some(url) = payload.cover_url.as_deref().filter(|url| {
        let lower = url.as_bytes();
        lower.starts_with(b"https://") || lower.starts_with(b"http://")
    }) {
        let mut assets = Map::new();
        assets.insert("large_image".into(), json!(url));
        if let Some(album) = payload.album.as_deref().filter(|album| !album.is_empty()) {
            assets.insert("large_text".into(), json!(truncate(album, 128)));
        }
        activity.insert("assets".into(), Value::Object(assets));
    }
    json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": std::process::id(),
            "activity": Value::Object(activity),
        },
        "nonce": format!("mz{}", NONCE.fetch_add(1, Ordering::Relaxed)),
    })
    .to_string()
}

fn timeline(position: f64, duration: f64) -> Option<(i64, i64)> {
    if !position.is_finite()
        || !duration.is_finite()
        || duration <= 0.0
        || duration > 86_400.0 * 24.0
    {
        return None;
    }
    let position = position.clamp(0.0, duration);
    let now = unix_now();
    let start = now - position.round() as i64;
    let end = start + duration.round() as i64;
    Some((start, end))
}

fn reply_ok(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    match value.get("evt") {
        Some(evt) if evt.is_null() => true,
        Some(evt) => evt.as_str() == Some("READY"),
        None => false,
    }
}

fn close_pipe(pipe: Option<DiscordPipe>) {
    let Some(pipe) = pipe else {
        return;
    };
    let body = json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": std::process::id(),
            "activity": Value::Null,
        },
        "nonce": format!("mz{}", NONCE.fetch_add(1, Ordering::Relaxed)),
    })
    .to_string();
    let _ = pipe.exchange(1, &body);
}

fn clip_reply(body: &str) -> String {
    body.chars().take(180).collect()
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    value
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>()
        + "…"
}

fn resolve_cover_url(
    track_path: &str,
    artist: &str,
    title: &str,
    album: Option<&str>,
) -> Option<String> {
    if artist_is_lookupable(artist) && !title.trim().is_empty() {
        if let Some(url) = super::cover_search::lookup_itunes(artist, title, album) {
            return Some(url);
        }
        if let Some(url) = super::cover_search::lookup_deezer(artist, title, album) {
            return Some(url);
        }
        if let Some(url) = super::musicbrainz::lookup_cover_url(artist, title, album) {
            return Some(url);
        }
    }

    local_cover_path(track_path).and_then(|path| super::imgbb::upload_image(&path))
}

fn artist_is_lookupable(artist: &str) -> bool {
    let artist = artist.trim();
    !artist.is_empty() && !artist.eq_ignore_ascii_case("unknown artist")
}

fn local_cover_path(track_path: &str) -> Option<PathBuf> {
    let cover_path = metadata_for_path(track_path).cover_path?;
    let path = PathBuf::from(cover_path);
    path.is_file().then_some(path)
}

fn local_cover_from_audio(track_path: &str, track: &MusicFile) -> Option<String> {
    if let Some(audio_path) = track.audio_path.as_deref() {
        let audio = Path::new(audio_path);
        if audio.is_file() {
            return metadata::read_metadata(audio_path, "").cover_path;
        }
    }

    let path = Path::new(track_path);
    if path.is_file() {
        return metadata::read_metadata(track_path, &track.file_name).cover_path;
    }

    None
}

fn filename_title(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(metadata::strip_ytdlp_id_suffix)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Unknown Track".to_string())
}

fn metadata_for_path(track_path: &str) -> TrackMetadata {
    if let Some(meta) = metadata_from_library(track_path) {
        return meta;
    }
    {
        let mut cache = META_CACHE.lock();
        if let Some(pos) = cache.iter().position(|(path, _)| path == track_path) {
            let entry = cache.remove(pos);
            let meta = entry.1.clone();
            cache.push(entry);
            return meta;
        }
    }

    let meta = metadata_for_path_uncached(track_path);
    {
        let mut cache = META_CACHE.lock();
        cache.retain(|(path, _)| path != track_path);
        if cache.len() >= META_CACHE_CAP {
            cache.remove(0);
        }
        cache.push((track_path.to_string(), meta.clone()));
    }
    meta
}

fn metadata_from_library(track_path: &str) -> Option<TrackMetadata> {
    let note = LIBRARY_NOTES.lock().get(&path_key(track_path))?.clone();
    Some(TrackMetadata {
        title: nonempty(note.title),
        artist: nonempty(note.artist),
        album: nonempty(note.album),
        cover_path: note.cover,
        ..TrackMetadata::default()
    })
}

fn nonempty(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else if trimmed.len() == value.len() {
        Some(value)
    } else {
        Some(trimmed.to_string())
    }
}

/// Same folding as playback path compares: case, slashes, and the `\\?\` prefix.
fn path_key(path: &str) -> String {
    let trimmed = path.trim();
    let without = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
        .unwrap_or(trimmed);
    without.replace('/', "\\").to_lowercase()
}

fn metadata_for_path_uncached(track_path: &str) -> TrackMetadata {
    let path = Path::new(track_path);
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_string();
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut track = MusicFile {
        path: track_path.to_string(),
        file_name,
        extension,
        size: 0,
        title: None,
        artist: None,
        album: None,
        duration: 0.0,
        duration_secs: None,
        year: None,
        track_number: None,
        genre: None,
        cover_path: None,
        cover_path_full: None,
        audio_path: None,
        cue_start_secs: None,
        cue_end_secs: None,
    };
    cue::repair_track(&mut track);

    if track.title.is_some() || track.artist.is_some() || track.album.is_some() {
        let mut cover_path = track.cover_path.clone();
        if cover_path.is_none() {
            cover_path = local_cover_from_audio(track_path, &track);
        }
        return TrackMetadata {
            file_name: track.file_name.clone(),
            extension: track.extension.clone(),
            size: track.size,
            title: track.title,
            artist: track.artist,
            album: track.album,
            duration_secs: track.duration_secs,
            year: track.year,
            track_number: track.track_number,
            genre: track.genre,
            cover_path,
            cover_path_full: track.cover_path_full.clone(),
        };
    }

    if path.is_file() {
        return metadata::read_metadata(track_path, &track.file_name);
    }

    if let Some(audio_path) = track.audio_path.as_deref() {
        let audio = Path::new(audio_path);
        if audio.is_file() {
            let mut meta = metadata::read_metadata(audio_path, "");
            if meta.title.is_none() {
                meta.title = track.title;
            }
            if meta.artist.is_none() {
                meta.artist = track.artist;
            }
            if meta.album.is_none() {
                meta.album = track.album;
            }
            if meta.duration_secs.is_none() {
                meta.duration_secs = track.duration_secs;
            }
            return meta;
        }
    }

    TrackMetadata {
        title: track.title,
        artist: track.artist,
        album: track.album,
        duration_secs: track.duration_secs,
        ..TrackMetadata::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{metadata_for_path, note_library, LibraryTrackNote};

    #[test]
    fn library_note_supplies_title_artist_and_ignores_path_case() {
        note_library(&[LibraryTrackNote {
            path: r"Z:\Music\Night\Song.mp3".into(),
            title: "  Night Drive  ".into(),
            artist: "Muzeeka".into(),
            album: "Hours".into(),
            cover: Some(r"Z:\covers\c-0123456789abcdef-full.jpg".into()),
        }]);

        let meta = metadata_for_path(r"\\?\z:/music/night/song.mp3");
        assert_eq!(meta.title.as_deref(), Some("Night Drive"));
        assert_eq!(meta.artist.as_deref(), Some("Muzeeka"));
        assert_eq!(meta.album.as_deref(), Some("Hours"));
        assert_eq!(
            meta.cover_path.as_deref(),
            Some(r"Z:\covers\c-0123456789abcdef-full.jpg")
        );

        note_library(&[]);
        let cleared = metadata_for_path(r"Z:\Music\Night\Song.mp3");
        assert!(cleared.title.is_none());
    }
}
