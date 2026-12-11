use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use muzeeka::audio::player::{GaplessTrack, PlaybackState};
use muzeeka::MusicFile;

use gpui::SharedString;
use rusqlite::Connection;

use crate::ui::catalog::{self, LoadedLibrary};
use crate::ui::import::{self, ImportKind};
use crate::ui::playback::{self, AudioRack, Engine};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrackId(pub u32);

#[derive(Clone, Debug)]
pub struct Track {
    pub id: TrackId,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub liked: bool,
    pub path: String,
    pub cover: Option<PathBuf>,
    pub lyrics: Option<PathBuf>,
    pub year: Option<u32>,
    pub genre: String,
    pub track_number: Option<u32>,
    pub plays: u32,
}

#[derive(Clone, Debug)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub track_ids: Vec<TrackId>,
    pub cover: Option<PathBuf>,
    pub cover_path: Option<String>,
    pub mix_mode: bool,
}

#[derive(Clone, Debug)]
pub struct PluginPage {
    pub id: String,
    pub name: String,
    pub icon_svg: Vec<u8>,
    pub plugin_id: String,
    pub blocks: Vec<PageBlock>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageAxis {
    Column,
    Row,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageAlign {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageJustify {
    Start,
    Center,
    End,
    Between,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageFill {
    None,
    Elevated,
    Surface,
    Accent,
    Soft,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageScroll {
    None,
    X,
    Y,
}

/// A flex box the host draws with a GPUI `div`. Plugins send this as JSON
/// because a live GPUI element cannot cross the DLL boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageFrame {
    pub axis: PageAxis,
    pub align: PageAlign,
    pub justify: PageJustify,
    pub fill: PageFill,
    pub gap: u16,
    pub pad: u16,
    pub radius: u16,
    pub grow: bool,
    pub wrap: bool,
    pub scroll: PageScroll,
    pub width: Option<u16>,
    pub height: Option<u16>,
    pub children: Vec<PageBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageBlock {
    Heading(String),
    Text {
        text: String,
        muted: bool,
    },
    Row {
        label: String,
        value: String,
    },
    Button {
        id: String,
        label: String,
    },
    Toggle {
        id: String,
        label: String,
        on: bool,
    },
    Div(PageFrame),
    Svg {
        data: Vec<u8>,
        size: u16,
    },
    Image {
        src: String,
        width: u16,
        height: u16,
        radius: u16,
    },
    /// A full track row, drawn like one in the library list. Clicks arrive as `click`.
    Track {
        id: String,
        title: String,
        artist: String,
        album: String,
        duration: u32,
        cover: Option<String>,
        current: bool,
        liked: Option<bool>,
    },
    /// The library like heart. Presses arrive as `toggle`.
    Like {
        id: String,
        liked: bool,
    },
    /// A sidebar-style playlist button. Clicks arrive as `click`.
    Playlist {
        id: String,
        name: String,
        count: u32,
        cover: Option<String>,
        active: bool,
    },
}

impl PageBlock {
    fn contains_button(&self, control_id: &str) -> bool {
        match self {
            Self::Button { id, .. } | Self::Track { id, .. } | Self::Playlist { id, .. } => {
                id == control_id
            }
            Self::Div(frame) => frame
                .children
                .iter()
                .any(|child| child.contains_button(control_id)),
            _ => false,
        }
    }

    fn flip_toggle(&mut self, control_id: &str) -> Option<bool> {
        match self {
            Self::Toggle { id, on, .. } if id == control_id => {
                *on = !*on;
                Some(*on)
            }
            Self::Like { id, liked } if id == control_id => {
                *liked = !*liked;
                Some(*liked)
            }
            Self::Track {
                id,
                liked: Some(liked),
                ..
            } if id == control_id => {
                *liked = !*liked;
                Some(*liked)
            }
            Self::Div(frame) => {
                for child in &mut frame.children {
                    if let Some(on) = child.flip_toggle(control_id) {
                        return Some(on);
                    }
                }
                None
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageEvent {
    pub plugin_id: String,
    pub page_id: String,
    pub control_id: String,
    pub kind: PageEventKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageEventKind {
    Click,
    Toggle(bool),
}

#[derive(Debug)]
pub(crate) struct PageRegistration {
    pub id: String,
    pub name: String,
    pub icon_svg: Vec<u8>,
    pub blocks: Vec<PageBlock>,
    pub open: bool,
}

pub(crate) struct PageUpdate {
    pub id: String,
    pub name: Option<String>,
    pub icon_svg: Option<Vec<u8>>,
    pub blocks: Option<Vec<PageBlock>>,
}

pub(crate) struct TrackSpot {
    pub track_id: TrackId,
    pub view: LibraryView,
    pub playlist_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryView {
    All,
    Liked,
    Playlist(String),
    PluginPage(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderMode {
    Shuffle,
    Random,
}

impl OrderMode {
    pub fn detail(self) -> &'static str {
        match self {
            Self::Shuffle => "Shuffle the playlist once. Previous and next follow that order",
            Self::Random => "Previous and next each play a random track",
        }
    }

    pub fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("random") => Self::Random,
            _ => Self::Shuffle,
        }
    }

    pub fn as_setting(self) -> &'static str {
        match self {
            Self::Shuffle => "shuffle",
            Self::Random => "random",
        }
    }

    pub fn load() -> Self {
        let path = catalog::app_data_dir().join("settings.json");
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::Shuffle;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Self::Shuffle;
        };
        Self::from_setting(value.get("shuffle_mode").and_then(|item| item.as_str()))
    }

    pub fn store(self) {
        let path = catalog::app_data_dir().join("settings.json");
        let raw = fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
        let Ok(next) =
            crate::ui::ytdlp::merge_setting(&raw, "shuffle_mode", Some(self.as_setting()))
        else {
            return;
        };
        if next != raw {
            let _ = fs::write(path, next);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortColumn {
    Title,
    Album,
    Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub column: SortColumn,
    pub descending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchField {
    Both,
    Title,
    Artist,
}

#[derive(Clone, Debug)]
pub struct Suggestion {
    pub label: SharedString,
    pub detail: SharedString,
    pub insert: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSection {
    General,
    Downloads,
    Plugins,
    Audio,
    Dev,
    About,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaylistDensity {
    Normal,
    Compact,
    Nano,
}

impl PlaylistDensity {
    pub const ALL: [Self; 3] = [Self::Normal, Self::Compact, Self::Nano];

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Compact => "Compact",
            Self::Nano => "Nano",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::Normal => "Cover, name, and track count",
            Self::Compact => "Same size as All tracks and Liked",
            Self::Nano => "Playlist name only",
        }
    }
}

impl SettingsSection {
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Downloads,
        Self::Plugins,
        Self::Audio,
        Self::Dev,
        Self::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Downloads => "Downloads",
            Self::Plugins => "Plugins",
            Self::Audio => "Audio",
            Self::Dev => "Dev",
            Self::About => "About",
        }
    }
}

pub struct Session {
    tracks: Vec<Track>,
    liked_order: Vec<TrackId>,
    pub playlists: Vec<Playlist>,
    pub plugin_pages: Vec<PluginPage>,
    page_events: Vec<PageEvent>,
    pub view: LibraryView,
    pub current: Option<TrackId>,
    pub playing: bool,
    pub position: f64,
    pub volume: f32,
    pub last_volume: f32,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub sort: Option<Sort>,
    pub queue: Vec<TrackId>,
    shuffle_order: Vec<TrackId>,
    rng: u32,
    pub discord_rpc: bool,
    pub auto_video_bg: bool,
    pub order_mode: OrderMode,
    pub playlist_density: PlaylistDensity,
    pub playback_error: Option<String>,
    playback_error_until: Option<Instant>,
    volume_hud_until: Option<Instant>,
    cue_containers: HashSet<TrackId>,
    list_epoch: u64,
    index_by_id: HashMap<TrackId, usize>,
    playlist_of: HashMap<TrackId, String>,
    search_folds: Vec<SearchFold>,
    pub(crate) engine: Option<Engine>,
    rated_path: Option<String>,
    pub rack: AudioRack,
    armed_at: Option<Instant>,
    heard_to: f64,
    hold: bool,
    playing_playlist: Option<String>,
    playback_saved_at: Option<Instant>,
    playback_stamp: Option<PlaybackStamp>,
    view_scrolls: HashMap<String, f32>,
    db: Option<Connection>,
}

#[derive(Clone, PartialEq, Eq)]
struct PlaybackStamp {
    file: Option<String>,
    second: i64,
    playing: bool,
}

struct SearchFold {
    id: TrackId,
    title: String,
    artist: String,
    album: String,
}

impl Session {
    pub fn open() -> Self {
        let mut session = match catalog::load() {
            Ok(library) => Self::from_library(library),
            Err(error) => {
                let mut session = Self::empty();
                session.push_notice(error);
                session
            }
        };
        session.order_mode = OrderMode::load();
        if session.random_jumps() {
            session.shuffle_order.clear();
        }
        session.rack = AudioRack::load();
        if let Some(warning) = session.rack.warning.clone() {
            session.push_notice(warning);
        }
        match Engine::attach(session.volume, &session.rack) {
            Ok(engine) => {
                if let Some(warning) = engine.warning.clone() {
                    session.push_notice(warning);
                }
                session.engine = Some(engine);
                if session.playing {
                    let at = session.position;
                    session.output_play(at);
                }
            }
            Err(error) => {
                session.playing = false;
                session.push_notice(format!("Audio output is unavailable: {error}"));
            }
        }
        session
    }

    pub(crate) fn push_notice(&mut self, line: String) {
        let line = match self.playback_error.take() {
            Some(existing) => format!("{existing} {line}"),
            None => line,
        };
        self.note_playback_error(line);
    }

    pub(crate) fn note_playback_error(&mut self, line: String) {
        self.playback_error = Some(line);
        self.playback_error_until = Some(Instant::now() + PLAYBACK_ERROR_TTL);
    }

    pub(crate) fn clear_playback_error(&mut self) {
        self.playback_error = None;
        self.playback_error_until = None;
    }

    fn expire_playback_error(&mut self) -> bool {
        let expired = self
            .playback_error_until
            .is_some_and(|until| Instant::now() >= until);
        if expired {
            self.clear_playback_error();
        }
        expired
    }

    fn from_library(library: LoadedLibrary) -> Self {
        let volume = library.volume;
        let liked_order = catalog::load_liked_order(&library.db).unwrap_or_default();
        let view_scrolls = catalog::load_view_scrolls(&library.db);
        let mut session = Self {
            tracks: library.tracks,
            liked_order,
            playlists: library.playlists,
            plugin_pages: Vec::new(),
            page_events: Vec::new(),
            view: library.view,
            current: library.current,
            playing: library.was_playing,
            position: library.position,
            volume,
            last_volume: volume,
            shuffle: library.shuffle,
            repeat: library.repeat,
            sort: None,
            queue: Vec::new(),
            shuffle_order: Vec::new(),
            rng: 0x1234_5678,
            discord_rpc: crate::ui::ytdlp::discord_rpc_enabled(),
            auto_video_bg: crate::ui::ytdlp::auto_video_bg_enabled(),
            order_mode: OrderMode::Shuffle,
            playlist_density: PlaylistDensity::Normal,
            playback_error: None,
            playback_error_until: None,
            volume_hud_until: None,
            cue_containers: HashSet::new(),
            list_epoch: 0,
            index_by_id: HashMap::new(),
            playlist_of: HashMap::new(),
            search_folds: Vec::new(),
            engine: None,
            rated_path: None,
            rack: AudioRack::flat(),
            armed_at: None,
            heard_to: library.position,
            hold: false,
            playing_playlist: library.playing_playlist_id,
            playback_saved_at: None,
            playback_stamp: None,
            view_scrolls,
            db: Some(library.db),
        };
        session.rebuild_indexes();
        session.restore_queue();
        session.publish_discord_notes();
        session
    }

    fn empty() -> Self {
        Self {
            tracks: Vec::new(),
            liked_order: Vec::new(),
            playlists: Vec::new(),
            plugin_pages: Vec::new(),
            page_events: Vec::new(),
            view: LibraryView::All,
            current: None,
            playing: false,
            position: 0.0,
            volume: 0.7,
            last_volume: 0.7,
            shuffle: false,
            repeat: RepeatMode::Off,
            sort: None,
            queue: Vec::new(),
            shuffle_order: Vec::new(),
            rng: 0x1234_5678,
            discord_rpc: crate::ui::ytdlp::discord_rpc_enabled(),
            auto_video_bg: false,
            order_mode: OrderMode::Shuffle,
            playlist_density: PlaylistDensity::Normal,
            playback_error: None,
            playback_error_until: None,
            volume_hud_until: None,
            cue_containers: HashSet::new(),
            list_epoch: 0,
            index_by_id: HashMap::new(),
            playlist_of: HashMap::new(),
            search_folds: Vec::new(),
            engine: None,
            rated_path: None,
            rack: AudioRack::flat(),
            armed_at: None,
            heard_to: 0.0,
            hold: false,
            playing_playlist: None,
            playback_saved_at: None,
            playback_stamp: None,
            view_scrolls: HashMap::new(),
            db: None,
        }
    }

    pub fn preview() -> Self {
        let tracks = sample_tracks();
        let playlists = vec![
            Playlist {
                id: "night".into(),
                name: "Night Drive".into(),
                track_ids: (0..7).map(TrackId).collect(),
                cover: None,
                cover_path: None,
                mix_mode: false,
            },
            Playlist {
                id: "focus".into(),
                name: "Focus".into(),
                track_ids: (4..12).map(TrackId).collect(),
                cover: None,
                cover_path: None,
                mix_mode: false,
            },
        ];
        let mut session = Self {
            tracks,
            liked_order: Vec::new(),
            playlists,
            plugin_pages: Vec::new(),
            page_events: Vec::new(),
            view: LibraryView::All,
            current: None,
            playing: false,
            position: 0.0,
            volume: 0.7,
            last_volume: 0.7,
            shuffle: false,
            repeat: RepeatMode::Off,
            sort: None,
            queue: Vec::new(),
            shuffle_order: Vec::new(),
            rng: 0x1234_5678,
            discord_rpc: true,
            auto_video_bg: false,
            order_mode: OrderMode::Shuffle,
            playlist_density: PlaylistDensity::Normal,
            playback_error: None,
            playback_error_until: None,
            volume_hud_until: None,
            cue_containers: HashSet::new(),
            list_epoch: 0,
            index_by_id: HashMap::new(),
            playlist_of: HashMap::new(),
            search_folds: Vec::new(),
            engine: None,
            rated_path: None,
            rack: AudioRack::flat(),
            armed_at: None,
            heard_to: 0.0,
            hold: false,
            playing_playlist: None,
            playback_saved_at: None,
            playback_stamp: None,
            view_scrolls: HashMap::new(),
            db: None,
        };
        session.rebuild_indexes();
        session
    }

    fn rebuild_indexes(&mut self) {
        self.sync_liked_order();
        catalog::inherit_cue_covers(&mut self.tracks);
        self.cue_containers = catalog::cue_container_ids(&self.tracks);
        self.index_by_id = self
            .tracks
            .iter()
            .enumerate()
            .map(|(index, track)| (track.id, index))
            .collect();
        self.playlist_of.clear();
        for playlist in &self.playlists {
            for id in &playlist.track_ids {
                self.playlist_of
                    .entry(*id)
                    .or_insert_with(|| playlist.name.clone());
            }
        }
        let folds_match = self.search_folds.len() == self.tracks.len()
            && self.search_folds.first().map(|fold| fold.id)
                == self.tracks.first().map(|track| track.id);
        if !folds_match {
            self.search_folds = self
                .tracks
                .iter()
                .map(|track| SearchFold {
                    id: track.id,
                    title: track.title.to_lowercase(),
                    artist: track.artist.to_lowercase(),
                    album: track.album.to_lowercase(),
                })
                .collect();
        }
        self.list_epoch = self.list_epoch.wrapping_add(1);
    }

    fn sync_liked_order(&mut self) {
        let liked: HashSet<TrackId> = self
            .tracks
            .iter()
            .filter(|track| track.liked)
            .map(|track| track.id)
            .collect();
        self.liked_order.retain(|id| liked.contains(id));
        let known: HashSet<TrackId> = self.liked_order.iter().copied().collect();
        for track in &self.tracks {
            if track.liked && !known.contains(&track.id) {
                self.liked_order.push(track.id);
            }
        }
    }

    pub fn track_by_index(&self, index: usize) -> Option<&Track> {
        self.tracks.get(index)
    }

    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.index_by_id
            .get(&id)
            .and_then(|index| self.tracks.get(*index))
    }

    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }

    pub fn liked_count(&self) -> usize {
        self.tracks.iter().filter(|track| track.liked).count()
    }

    pub fn list_epoch(&self) -> u64 {
        self.list_epoch
    }

    pub(crate) fn toggle_discord_rpc(&mut self) {
        self.discord_rpc = !self.discord_rpc;
        if let Err(error) = crate::ui::ytdlp::store_discord_rpc(self.discord_rpc) {
            self.push_notice(error);
        }
        if let Some(engine) = &self.engine {
            engine.set_discord_enabled(self.discord_rpc);
        }
    }

    fn publish_discord_notes(&self) {
        let notes: Vec<_> = self
            .tracks
            .iter()
            .map(|track| muzeeka::audio::discord_rpc::LibraryTrackNote {
                path: track.path.clone(),
                title: track.title.clone(),
                artist: track.artist.clone(),
                album: track.album.clone(),
                cover: track.cover.as_ref().map(cover_for_discord),
            })
            .collect();
        muzeeka::audio::discord_rpc::note_library(&notes);
    }

    fn refresh_discord_if_current(&self, id: TrackId) {
        if self.current != Some(id) {
            return;
        }
        if let Some(engine) = &self.engine {
            engine.sync_discord();
        }
    }

    pub(crate) fn toggle_auto_video_bg(&mut self) {
        self.auto_video_bg = !self.auto_video_bg;
        if let Err(error) = crate::ui::ytdlp::store_auto_video_bg(self.auto_video_bg) {
            self.push_notice(error);
        }
    }

    pub(crate) fn apply_saved_tags(
        &mut self,
        id: TrackId,
        title: String,
        artist: String,
        album: String,
        genre: String,
        year: Option<u32>,
        track_number: Option<u32>,
    ) {
        let Some(&index) = self.index_by_id.get(&id) else {
            return;
        };
        let duration = self
            .tracks
            .get(index)
            .map(|track| track.duration)
            .unwrap_or(0.0);
        if let Some(track) = self.tracks.get_mut(index) {
            track.title = title;
            track.artist = artist;
            track.album = album;
            track.genre = genre;
            track.year = year.filter(|year| *year > 0);
            track.track_number = track_number.filter(|number| *number > 0);
            track.lyrics =
                catalog::lyrics_path_for(&track.title, &track.artist, &track.album, duration);
        }
        let Some(track) = self.tracks.get(index) else {
            return;
        };
        let title = track.title.to_lowercase();
        let artist = track.artist.to_lowercase();
        let album = track.album.to_lowercase();
        if let Some(fold) = self.search_folds.iter_mut().find(|fold| fold.id == id) {
            fold.title = title;
            fold.artist = artist;
            fold.album = album;
        } else {
            self.search_folds.push(SearchFold {
                id,
                title,
                artist,
                album,
            });
        }
        self.list_epoch = self.list_epoch.wrapping_add(1);
        self.publish_discord_notes();
        self.refresh_discord_if_current(id);
    }

    pub(crate) fn apply_cover_paths(&mut self, ids: &[TrackId], cover: Option<PathBuf>) {
        for id in ids {
            let Some(&index) = self.index_by_id.get(id) else {
                continue;
            };
            if let Some(track) = self.tracks.get_mut(index) {
                track.cover = cover.clone();
            }
        }
        self.list_epoch = self.list_epoch.wrapping_add(1);
        self.publish_discord_notes();
        if ids.iter().any(|id| self.current == Some(*id)) {
            if let Some(engine) = &self.engine {
                engine.sync_discord();
            }
        }
    }

    pub(crate) fn refresh_lyrics(&mut self, id: TrackId) {
        let Some(&index) = self.index_by_id.get(&id) else {
            return;
        };
        if let Some(track) = self.tracks.get_mut(index) {
            track.lyrics =
                catalog::lyrics_path_for(&track.title, &track.artist, &track.album, track.duration);
        }
    }

    pub(crate) fn ids_for_audio_file(&self, audio_path: &str) -> Vec<TrackId> {
        let want = crate::ui::paths::path_key(crate::ui::menu::file_on_disk(audio_path));
        if want.is_empty() {
            return Vec::new();
        }
        self.tracks
            .iter()
            .filter(|track| {
                crate::ui::paths::path_key(crate::ui::menu::file_on_disk(&track.path)) == want
            })
            .map(|track| track.id)
            .collect()
    }

    pub(crate) fn plays_path(&self, path: &str) -> bool {
        self.current_track().is_some_and(|track| track.path == path)
    }

    pub(crate) fn push_engine_rate(&mut self, rate: f32, immediate: bool) {
        let Some(engine) = &self.engine else {
            return;
        };
        let result = if immediate {
            engine.set_rate_immediate(rate)
        } else {
            engine.set_rate(rate)
        };
        if let Err(error) = result {
            self.push_notice(format!("Playback rate was not applied: {error}"));
        }
    }

    fn rate_for_path(&self, path: &str) -> f32 {
        self.db
            .as_ref()
            .and_then(|db| catalog::track_playback_rate(db, path).ok().flatten())
            .unwrap_or(self.rack.playback_rate)
    }

    fn sync_track_rate(&mut self) {
        let Some(path) = self
            .engine
            .as_ref()
            .and_then(|engine| engine.current_path())
        else {
            return;
        };
        if self.rated_path.as_deref() == Some(path.as_str()) {
            return;
        }
        let rate = self.rate_for_path(&path);
        self.rated_path = Some(path);
        self.push_engine_rate(rate, true);
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.current.and_then(|id| self.track(id))
    }

    pub fn window_title(&self) -> String {
        match self.current_track() {
            Some(track) => format_window_title(&track.artist, &track.title),
            None => "muzeeka".into(),
        }
    }

    pub fn taskbar_flags(&self) -> (bool, bool, bool, bool) {
        let (has_prev, has_next) = self.can_navigate();
        let can_play = self.current.is_some() || !self.queue.is_empty();
        (self.playing, can_play, has_prev, has_next)
    }

    fn can_navigate(&self) -> (bool, bool) {
        let Some(current) = self.current else {
            return (false, false);
        };
        if self.queue.is_empty() {
            return (self.position > 2.0, false);
        }
        if self.random_jumps() {
            let any = !self.queue.is_empty();
            return (any, self.repeat == RepeatMode::One || any);
        }
        let deck = self.shuffled_deck();
        let repeat_all = self.repeat == RepeatMode::All;
        let order = self.play_order();
        let has_next =
            self.repeat == RepeatMode::One || step_forward(order, current, repeat_all).is_some();
        let has_prev =
            self.position > 2.0 || step_back(order, current, !deck && repeat_all).is_some();
        (has_prev, has_next)
    }

    pub fn view_label(&self) -> String {
        match &self.view {
            LibraryView::All => "All tracks".into(),
            LibraryView::Liked => "Liked".into(),
            LibraryView::Playlist(id) => self
                .playlists
                .iter()
                .find(|playlist| &playlist.id == id)
                .map(|playlist| playlist.name.clone())
                .unwrap_or_else(|| "(unknown playlist)".into()),
            LibraryView::PluginPage(id) => self
                .plugin_pages
                .iter()
                .find(|page| &page.id == id)
                .map(|page| page.name.clone())
                .unwrap_or_else(|| "(unknown page)".into()),
        }
    }

    pub fn visible_tracks(&self, query: &str) -> Vec<Track> {
        self.visible_indexes(query)
            .into_iter()
            .filter_map(|index| self.tracks.get(index).cloned())
            .collect()
    }

    pub fn visible_indexes(&self, query: &str) -> Vec<usize> {
        let parsed = parse_query(query);
        let mut indexes: Vec<usize> = match &self.view {
            LibraryView::Liked => self.liked_indexes(&parsed),
            LibraryView::PluginPage(_) => Vec::new(),
            LibraryView::Playlist(id) => self
                .playlists
                .iter()
                .find(|playlist| &playlist.id == id)
                .map(|playlist| {
                    playlist
                        .track_ids
                        .iter()
                        .filter_map(|id| self.index_by_id.get(id).copied())
                        .filter(|index| {
                            self.tracks.get(*index).is_some_and(|track| {
                                self.matches_playlist_filter(track, &parsed)
                                    && matches_query(track, &parsed)
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            _ => self
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, track)| self.in_view(track, &parsed) && matches_query(track, &parsed))
                .map(|(index, _)| index)
                .collect(),
        };
        if let Some(sort) = self.sort {
            indexes.sort_by(|left, right| {
                let (Some(left), Some(right)) = (self.tracks.get(*left), self.tracks.get(*right))
                else {
                    return std::cmp::Ordering::Equal;
                };
                let ordering = match sort.column {
                    SortColumn::Title => left.title.to_lowercase().cmp(&right.title.to_lowercase()),
                    SortColumn::Album => left.album.to_lowercase().cmp(&right.album.to_lowercase()),
                    SortColumn::Duration => left
                        .duration
                        .partial_cmp(&right.duration)
                        .unwrap_or(std::cmp::Ordering::Equal),
                };
                if sort.descending {
                    ordering.reverse()
                } else {
                    ordering
                }
            });
        }
        indexes
    }

    fn liked_indexes(&self, query: &ParsedQuery) -> Vec<usize> {
        self.liked_order
            .iter()
            .filter_map(|id| {
                let index = self.index_by_id.get(id).copied()?;
                let track = self.tracks.get(index)?;
                (track.liked
                    && self.matches_playlist_filter(track, query)
                    && matches_query(track, query))
                .then_some(index)
            })
            .collect()
    }

    pub fn search_ids(&self, query: &str) -> Vec<TrackId> {
        if !has_search_text(query) {
            return Vec::new();
        }
        let parsed = parse_query(query);
        let allowed = self.playlist_filter_ids(parsed.playlist.as_deref());
        self.search_folds
            .iter()
            .filter(|fold| allowed.as_ref().is_none_or(|ids| ids.contains(&fold.id)))
            .filter(|fold| !self.cue_containers.contains(&fold.id))
            .filter(|fold| fold_matches(fold, &parsed))
            .map(|fold| fold.id)
            .collect()
    }

    fn playlist_filter_ids(&self, name: Option<&str>) -> Option<HashSet<TrackId>> {
        let name = name?;
        let needle = name.to_lowercase();
        let mut ids = HashSet::new();
        for playlist in &self.playlists {
            if playlist.name.to_lowercase().contains(&needle) {
                ids.extend(playlist.track_ids.iter().copied());
            }
        }
        Some(ids)
    }

    pub fn playlist_label(&self, id: TrackId) -> Option<String> {
        self.playlist_of.get(&id).cloned()
    }

    pub(crate) fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub(crate) fn playlist_home(
        &self,
        id: TrackId,
        prefer: Option<&str>,
    ) -> Option<(String, String)> {
        if let Some(prefer) = prefer.map(str::trim).filter(|id| !id.is_empty()) {
            if let Some(playlist) = self
                .playlists
                .iter()
                .find(|playlist| playlist.id == prefer && playlist.track_ids.contains(&id))
            {
                return Some((playlist.id.clone(), playlist.name.clone()));
            }
        }
        self.playlists
            .iter()
            .find(|playlist| playlist.track_ids.contains(&id))
            .map(|playlist| (playlist.id.clone(), playlist.name.clone()))
    }

    pub(crate) fn spot_for_path(&self, path: &str) -> Option<TrackSpot> {
        let key = crate::ui::paths::path_key(path);
        let track = self
            .tracks
            .iter()
            .find(|track| crate::ui::paths::path_key(&track.path) == key)?;
        Some(self.spot_in_open_view(track.id))
    }

    pub(crate) fn spot_for_track(&self, id: TrackId) -> Option<TrackSpot> {
        self.track(id)?;
        let spot = self.spot_in_open_view(id);
        if spot.view == LibraryView::All {
            if let Some((playlist_id, playlist_name)) = self.playlist_home(id, None) {
                return Some(TrackSpot {
                    track_id: id,
                    view: LibraryView::Playlist(playlist_id),
                    playlist_name,
                });
            }
        }
        Some(spot)
    }

    pub(crate) fn playlists_to_flash(&self, id: TrackId) -> Vec<String> {
        let ids: Vec<String> = self
            .playlists
            .iter()
            .filter(|playlist| playlist.track_ids.contains(&id))
            .map(|playlist| playlist.id.clone())
            .collect();
        if ids.len() > 1 {
            ids
        } else {
            Vec::new()
        }
    }

    fn spot_in_open_view(&self, id: TrackId) -> TrackSpot {
        if self.open_view_contains(id) {
            return TrackSpot {
                track_id: id,
                view: self.view.clone(),
                playlist_name: self.open_view_name(),
            };
        }
        TrackSpot {
            track_id: id,
            view: LibraryView::All,
            playlist_name: "All tracks".into(),
        }
    }

    fn open_view_name(&self) -> String {
        match &self.view {
            LibraryView::All => "All tracks".into(),
            LibraryView::Liked => "Liked".into(),
            LibraryView::Playlist(id) => self
                .playlists
                .iter()
                .find(|playlist| &playlist.id == id)
                .map(|playlist| playlist.name.clone())
                .unwrap_or_else(|| "Playlist".into()),
            LibraryView::PluginPage(id) => self
                .plugin_pages
                .iter()
                .find(|page| &page.id == id)
                .map(|page| page.name.clone())
                .unwrap_or_else(|| "Plugin Page".into()),
        }
    }

    fn open_view_contains(&self, id: TrackId) -> bool {
        match &self.view {
            LibraryView::All => !self.cue_containers.contains(&id),
            LibraryView::Liked => self.track(id).is_some_and(|track| track.liked),
            LibraryView::PluginPage(_) => false,
            LibraryView::Playlist(playlist_id) => self
                .playlists
                .iter()
                .any(|playlist| &playlist.id == playlist_id && playlist.track_ids.contains(&id)),
        }
    }

    pub(crate) fn play_track(&mut self, id: TrackId, prefer: Option<&str>) {
        if self.track(id).is_none() {
            return;
        }
        let home = self.playlist_home(id, prefer);
        let queue = home
            .as_ref()
            .and_then(|(playlist_id, _)| {
                self.playlists
                    .iter()
                    .find(|playlist| playlist.id == *playlist_id)
                    .map(|playlist| playlist.track_ids.clone())
            })
            .unwrap_or_else(|| vec![id]);
        let playlist_id = home.map(|(playlist_id, _)| playlist_id);
        self.play(id, queue);
        if let Some(playlist_id) = playlist_id {
            self.playing_playlist = Some(playlist_id);
            self.remember_playback(true);
        }
    }

    fn matches_playlist_filter(&self, track: &Track, query: &ParsedQuery) -> bool {
        let Some(name) = &query.playlist else {
            return true;
        };
        let needle = name.to_lowercase();
        self.playlists.iter().any(|playlist| {
            playlist.name.to_lowercase().contains(&needle) && playlist.track_ids.contains(&track.id)
        })
    }

    fn in_view(&self, track: &Track, query: &ParsedQuery) -> bool {
        if !self.matches_playlist_filter(track, query) {
            return false;
        }
        match &self.view {
            LibraryView::All => !self.cue_containers.contains(&track.id),
            LibraryView::Liked => track.liked,
            LibraryView::PluginPage(_) => false,
            LibraryView::Playlist(id) => self
                .playlists
                .iter()
                .find(|playlist| &playlist.id == id)
                .is_some_and(|playlist| playlist.track_ids.contains(&track.id)),
        }
    }

    pub fn suggestions(&self, query: &str) -> Vec<Suggestion> {
        let trimmed = query.trim_end();
        let (prefix, token) = match trimmed.rfind(char::is_whitespace) {
            Some(index) => (&trimmed[..=index], trimmed[index + 1..].trim()),
            None => ("", trimmed),
        };
        let token_lower = token.to_lowercase();
        if !token_lower.starts_with('@') {
            return Vec::new();
        }

        if let Some((modifier, needle)) = playlist_value_prefix(&token_lower) {
            return self
                .playlists
                .iter()
                .filter(|playlist| {
                    needle.is_empty() || playlist.name.to_lowercase().contains(needle)
                })
                .take(6)
                .map(|playlist| Suggestion {
                    label: format!("{modifier}{}", playlist.name).into(),
                    detail: "Playlist".into(),
                    insert: format!("{prefix}{modifier}{} ", playlist.name),
                })
                .collect();
        }

        let modifiers = [
            ("@a", "Search artist", "@a "),
            ("@t", "Search title", "@t "),
            ("@p", "Filter by playlist", "@p="),
            ("@artist", "Search artist", "@artist "),
            ("@title", "Search title", "@title "),
            ("@playlist", "Filter by playlist", "@playlist="),
        ];
        modifiers
            .into_iter()
            .filter(|(label, _, _)| label.starts_with(&token_lower))
            .map(|(label, detail, insert)| Suggestion {
                label: label.into(),
                detail: detail.into(),
                insert: format!("{prefix}{insert}"),
            })
            .collect()
    }

    pub fn toggle_sort(&mut self, column: SortColumn) {
        self.sort = match self.sort {
            Some(sort) if sort.column == column && !sort.descending => Some(Sort {
                column,
                descending: true,
            }),
            Some(sort) if sort.column == column && sort.descending => None,
            _ => Some(Sort {
                column,
                descending: false,
            }),
        };
    }

    pub fn toggle_like(&mut self, id: TrackId) {
        let Some(liked) = self
            .tracks
            .iter()
            .find(|track| track.id == id)
            .map(|track| track.liked)
        else {
            return;
        };
        self.set_liked(id, !liked);
    }

    fn set_liked(&mut self, id: TrackId, liked: bool) {
        let Some(current) = self
            .tracks
            .iter()
            .find(|track| track.id == id)
            .map(|track| track.liked)
        else {
            return;
        };
        if current == liked {
            return;
        }
        if let Err(error) = self.write_like(id, liked) {
            self.push_notice(error);
            return;
        }
        if let Some(track) = self.tracks.iter_mut().find(|track| track.id == id) {
            track.liked = liked;
        }
        if liked {
            if !self.liked_order.contains(&id) {
                self.liked_order.push(id);
            }
        } else {
            self.liked_order.retain(|item| *item != id);
        }
        self.list_epoch = self.list_epoch.wrapping_add(1);
    }

    fn write_like(&self, id: TrackId, liked: bool) -> Result<(), String> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        if liked {
            db.execute(
                "INSERT OR IGNORE INTO liked_tracks(track_id, position)
                 VALUES (?1, (SELECT COALESCE(MAX(position), -1) + 1 FROM liked_tracks))",
                [id.0 as i64],
            )
            .map_err(|error| format!("Could not save like: {error}"))?;
        } else {
            db.execute(
                "DELETE FROM liked_tracks WHERE track_id = ?1",
                [id.0 as i64],
            )
            .map_err(|error| format!("Could not remove like: {error}"))?;
        }
        Ok(())
    }

    pub fn create_playlist(&mut self) {
        let id = fresh_playlist_id(&self.playlists);
        let name = next_playlist_label(&self.playlists);
        if let Err(error) = self.insert_playlist(&id, &name) {
            self.push_notice(error);
            return;
        }
        self.playlists.push(Playlist {
            id: id.clone(),
            name,
            track_ids: Vec::new(),
            cover: None,
            cover_path: None,
            mix_mode: false,
        });
        self.view = LibraryView::Playlist(id);
        self.rebuild_indexes();
        self.remember_playback(true);
    }

    pub fn rename_playlist(&mut self, id: &str, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        if let Err(error) = self.write_playlist_name(id, name) {
            self.push_notice(error);
            return;
        }
        if let Some(playlist) = self.playlists.iter_mut().find(|playlist| playlist.id == id) {
            playlist.name = name.to_string();
        }
    }

    pub fn delete_playlist(&mut self, id: &str) {
        if let Err(error) = self.delete_playlist_row(id) {
            self.push_notice(error);
            return;
        }
        self.playlists.retain(|playlist| playlist.id != id);
        if matches!(&self.view, LibraryView::Playlist(open) if open == id) {
            self.view = LibraryView::All;
            self.remember_playback(true);
        }
        self.rebuild_indexes();
    }

    pub(crate) fn plugin_register_page(
        &mut self,
        plugin_id: &str,
        page: PageRegistration,
    ) -> Result<(), String> {
        let id = page.id.trim().to_string();
        let name = page.name.trim().to_string();
        if id.is_empty() {
            return Err("Page id is empty".into());
        }
        if name.is_empty() {
            return Err("Page name is empty".into());
        }
        if let Some(existing) = self
            .plugin_pages
            .iter_mut()
            .find(|existing| existing.id == id)
        {
            if existing.plugin_id != plugin_id {
                return Err("Page id is already registered".into());
            }
            existing.name = name;
            existing.icon_svg = page.icon_svg;
            existing.blocks = page.blocks;
        } else {
            self.plugin_pages.push(PluginPage {
                id: id.clone(),
                name,
                icon_svg: page.icon_svg,
                plugin_id: plugin_id.to_string(),
                blocks: page.blocks,
            });
        }
        if page.open {
            self.set_view(LibraryView::PluginPage(id));
        }
        Ok(())
    }

    pub(crate) fn plugin_update_page(
        &mut self,
        plugin_id: &str,
        page: PageUpdate,
    ) -> Result<(), String> {
        let Some(existing) = self
            .plugin_pages
            .iter_mut()
            .find(|existing| existing.id == page.id)
        else {
            return Err("Page not found".into());
        };
        if existing.plugin_id != plugin_id {
            return Err("Page not found".into());
        }
        if let Some(name) = page.name {
            let name = name.trim();
            if name.is_empty() {
                return Err("Page name is empty".into());
            }
            existing.name = name.to_string();
        }
        if let Some(icon) = page.icon_svg {
            existing.icon_svg = icon;
        }
        if let Some(blocks) = page.blocks {
            existing.blocks = blocks;
        }
        Ok(())
    }

    pub(crate) fn plugin_unregister_page(
        &mut self,
        plugin_id: &str,
        id: &str,
    ) -> Result<(), String> {
        let Some(index) = self.plugin_pages.iter().position(|page| page.id == id) else {
            return Ok(());
        };
        if self.plugin_pages[index].plugin_id != plugin_id {
            return Err("Page not found".into());
        }
        self.plugin_pages.remove(index);
        self.page_events.retain(|event| event.page_id != id);
        self.leave_plugin_page(id);
        Ok(())
    }

    pub(crate) fn plugin_open_page(&mut self, plugin_id: &str, id: &str) -> Result<(), String> {
        let owned = self
            .plugin_pages
            .iter()
            .any(|page| page.id == id && page.plugin_id == plugin_id);
        if !owned {
            return Err("Page not found".into());
        }
        self.set_view(LibraryView::PluginPage(id.to_string()));
        Ok(())
    }

    pub(crate) fn plugin_page_activate(&mut self, page_id: &str, control_id: &str) {
        let Some(plugin_id) = self.plugin_pages.iter().find_map(|page| {
            let hit = page.id == page_id
                && page
                    .blocks
                    .iter()
                    .any(|block| block.contains_button(control_id));
            hit.then(|| page.plugin_id.clone())
        }) else {
            return;
        };
        self.push_page_event(PageEvent {
            plugin_id,
            page_id: page_id.to_string(),
            control_id: control_id.to_string(),
            kind: PageEventKind::Click,
        });
    }

    pub(crate) fn plugin_page_toggle(&mut self, page_id: &str, control_id: &str) {
        let flipped = {
            let Some(page) = self.plugin_pages.iter_mut().find(|page| page.id == page_id) else {
                return;
            };
            let plugin_id = page.plugin_id.clone();
            let mut on = None;
            for block in &mut page.blocks {
                if let Some(value) = block.flip_toggle(control_id) {
                    on = Some(value);
                    break;
                }
            }
            on.map(|on| (plugin_id, on))
        };
        let Some((plugin_id, on)) = flipped else {
            return;
        };
        self.push_page_event(PageEvent {
            plugin_id,
            page_id: page_id.to_string(),
            control_id: control_id.to_string(),
            kind: PageEventKind::Toggle(on),
        });
    }

    pub(crate) fn plugin_take_page_events(&mut self, plugin_id: &str) -> Vec<PageEvent> {
        let mut mine = Vec::new();
        let mut kept = Vec::new();
        for event in self.page_events.drain(..) {
            if event.plugin_id == plugin_id {
                mine.push(event);
            } else {
                kept.push(event);
            }
        }
        self.page_events = kept;
        mine
    }

    pub(crate) fn plugin_drop_pages(&mut self, plugin_id: &str) {
        let open = matches!(&self.view, LibraryView::PluginPage(id) if self
            .plugin_pages
            .iter()
            .any(|page| &page.id == id && page.plugin_id == plugin_id));
        self.plugin_pages.retain(|page| page.plugin_id != plugin_id);
        self.page_events
            .retain(|event| event.plugin_id != plugin_id);
        if open {
            self.view = LibraryView::All;
            self.remember_playback(true);
        }
    }

    pub(crate) fn leave_unregistered_plugin_page(&mut self) {
        let LibraryView::PluginPage(id) = &self.view else {
            return;
        };
        let id = id.clone();
        if self.plugin_page(&id).is_some() {
            return;
        }
        self.view = LibraryView::All;
        self.remember_playback(true);
    }

    fn leave_plugin_page(&mut self, id: &str) {
        if matches!(&self.view, LibraryView::PluginPage(open) if open == id) {
            self.view = LibraryView::All;
            self.remember_playback(true);
        }
    }

    fn push_page_event(&mut self, event: PageEvent) {
        const MAX_EVENTS: usize = 64;
        if self.page_events.len() >= MAX_EVENTS {
            self.page_events.remove(0);
        }
        self.page_events.push(event);
    }

    pub fn plugin_page(&self, id: &str) -> Option<&PluginPage> {
        self.plugin_pages.iter().find(|page| page.id == id)
    }

    pub fn add_to_playlist(&mut self, playlist_id: &str, track: TrackId) -> bool {
        let Some(playlist) = self
            .playlists
            .iter()
            .find(|playlist| playlist.id == playlist_id)
        else {
            return false;
        };
        if playlist.track_ids.contains(&track) {
            return false;
        }
        if let Err(error) = self.insert_playlist_track(playlist_id, track) {
            self.push_notice(error);
            return false;
        }
        if let Some(playlist) = self
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == playlist_id)
        {
            playlist.track_ids.push(track);
        }
        self.rebuild_indexes();
        true
    }

    pub fn remove_from_playlist(&mut self, playlist_id: &str, track: TrackId) {
        let Some(playlist) = self
            .playlists
            .iter()
            .find(|playlist| playlist.id == playlist_id)
        else {
            return;
        };
        if !playlist.track_ids.contains(&track) {
            return;
        }
        if let Err(error) = self.delete_playlist_track(playlist_id, track) {
            self.push_notice(error);
            return;
        }
        if let Some(playlist) = self
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == playlist_id)
        {
            playlist.track_ids.retain(|id| *id != track);
        }
        self.rebuild_indexes();
    }

    pub(crate) fn reorder_view(&mut self, moving: &[TrackId], insert_at: usize) -> bool {
        let displayed = self.displayed_ids();
        let next = crate::ui::reorder::reorder_at_boundary(&displayed, moving, insert_at);
        if next == displayed {
            return false;
        }
        let view = self.view.clone();
        let playing = self.playing_source(&view);
        let saved = match &view {
            LibraryView::Playlist(id) => self.write_playlist_track_positions(id, &next),
            LibraryView::Liked => self.write_liked_positions(&next),
            LibraryView::PluginPage(_) => Ok(()),
            LibraryView::All => {
                let order = self.spliced_library_order(&next);
                self.write_library_positions(&order)
            }
        };
        if let Err(error) = saved {
            self.push_notice(error);
            return false;
        }
        match &view {
            LibraryView::Playlist(id) => {
                if let Some(playlist) = self
                    .playlists
                    .iter_mut()
                    .find(|playlist| &playlist.id == id)
                {
                    playlist.track_ids = next.clone();
                }
            }
            LibraryView::Liked => self.liked_order = next.clone(),
            LibraryView::PluginPage(_) => {}
            LibraryView::All => {
                let order = self.spliced_library_order(&next);
                self.apply_track_order(&order);
            }
        }
        self.sort = None;
        self.rebuild_indexes();
        if playing {
            self.sync_playing_queue(&view);
        }
        true
    }

    pub(crate) fn copy_tracks(&mut self, ids: &[TrackId], target: &str) -> usize {
        if !self.playlists.iter().any(|playlist| playlist.id == target) {
            return 0;
        }
        self.unique_ids(ids)
            .into_iter()
            .filter(|id| self.add_to_playlist(target, *id))
            .count()
    }

    pub(crate) fn move_tracks(
        &mut self,
        ids: &[TrackId],
        target: &str,
        source: &LibraryView,
    ) -> usize {
        if !self.playlists.iter().any(|playlist| playlist.id == target) {
            return 0;
        }
        if let LibraryView::Playlist(id) = source {
            if id == target {
                return 0;
            }
        }
        let ids = self.unique_ids(ids);
        if ids.is_empty() {
            return 0;
        }
        let count = ids.len();
        let playing_playlist = self.playing_playlist.clone();
        let playing_source = self.playing_source(source);
        for id in &ids {
            let _ = self.add_to_playlist(target, *id);
        }
        match source {
            LibraryView::Playlist(id) => {
                let stop = self.current.is_some_and(|current| ids.contains(&current));
                for track in &ids {
                    self.remove_from_playlist(id, *track);
                }
                if stop {
                    self.stop_playback();
                } else if playing_playlist.as_deref() == Some(id.as_str()) {
                    self.drop_ids_from_queue(&ids);
                }
            }
            LibraryView::Liked => {
                for track in &ids {
                    self.set_liked(*track, false);
                }
                if playing_source {
                    self.sync_playing_queue(&LibraryView::Liked);
                }
            }
            LibraryView::PluginPage(_) | LibraryView::All => {
                let others: Vec<String> = self
                    .playlists
                    .iter()
                    .filter(|playlist| playlist.id != target)
                    .map(|playlist| playlist.id.clone())
                    .collect();
                for playlist in &others {
                    for track in &ids {
                        self.remove_from_playlist(playlist, *track);
                    }
                }
                if let Some(playing) = playing_playlist {
                    if playing != target {
                        self.sync_playing_queue(&view_of_playlist_id(&playing));
                    }
                }
            }
        }
        count
    }

    pub(crate) fn reorder_playlists(&mut self, moving: &[String], insert_at: usize) -> bool {
        let ids: Vec<String> = self
            .playlists
            .iter()
            .map(|playlist| playlist.id.clone())
            .collect();
        let next = crate::ui::reorder::reorder_at_boundary(&ids, moving, insert_at);
        if next == ids {
            return false;
        }
        if let Err(error) = self.write_playlist_positions(&next) {
            self.push_notice(error);
            return false;
        }
        let mut by_id: HashMap<String, Playlist> = self
            .playlists
            .drain(..)
            .map(|playlist| (playlist.id.clone(), playlist))
            .collect();
        self.playlists = next.iter().filter_map(|id| by_id.remove(id)).collect();
        true
    }

    fn displayed_ids(&self) -> Vec<TrackId> {
        self.visible_indexes("")
            .into_iter()
            .filter_map(|index| self.tracks.get(index).map(|track| track.id))
            .collect()
    }

    fn unique_ids(&self, ids: &[TrackId]) -> Vec<TrackId> {
        let mut seen = HashSet::new();
        ids.iter()
            .copied()
            .filter(|id| self.track(*id).is_some() && seen.insert(*id))
            .collect()
    }

    fn spliced_library_order(&self, visible: &[TrackId]) -> Vec<TrackId> {
        let visible_set: HashSet<TrackId> = visible.iter().copied().collect();
        let mut upcoming = visible.iter().copied();
        self.tracks
            .iter()
            .map(|track| {
                if visible_set.contains(&track.id) {
                    upcoming.next().unwrap_or(track.id)
                } else {
                    track.id
                }
            })
            .collect()
    }

    fn apply_track_order(&mut self, order: &[TrackId]) {
        let mut by_id: HashMap<TrackId, Track> = self
            .tracks
            .drain(..)
            .map(|track| (track.id, track))
            .collect();
        self.tracks = order.iter().filter_map(|id| by_id.remove(id)).collect();
        for track in by_id.into_values() {
            self.tracks.push(track);
        }
    }

    pub(crate) fn bars_playlist(&self) -> Option<&str> {
        let id = self.playing.then(|| self.playing_playlist.as_deref())??;
        if crate::ui::plugins::model::is_virtual_playlist(id) {
            None
        } else {
            Some(id)
        }
    }

    pub(crate) fn drag_source(&self) -> LibraryView {
        if let Some(id) = self.playing_playlist.as_deref() {
            return view_of_playlist_id(id);
        }
        if self.queue_matches(&LibraryView::Liked) {
            LibraryView::Liked
        } else {
            LibraryView::All
        }
    }

    pub(crate) fn playing_source(&self, source: &LibraryView) -> bool {
        use crate::ui::plugins::model::{ALL_ID, LIKED_ID};
        match (self.playing_playlist.as_deref(), source) {
            (Some(id), LibraryView::All) => id == ALL_ID,
            (Some(id), LibraryView::Liked) => id == LIKED_ID,
            (Some(id), LibraryView::Playlist(playlist)) => id == playlist,
            (Some(_), LibraryView::PluginPage(_)) => false,
            (None, LibraryView::All | LibraryView::Liked | LibraryView::PluginPage(_)) => {
                self.queue_matches(source)
            }
            (None, LibraryView::Playlist(_)) => false,
        }
    }

    fn queue_matches(&self, view: &LibraryView) -> bool {
        let natural = self.natural_ids(view);
        let queued: HashSet<TrackId> = self.queue.iter().copied().collect();
        let base: HashSet<TrackId> = natural.iter().copied().collect();
        if queued == base {
            return true;
        }
        if let Some(current) = self.current {
            let mut with_current = base;
            with_current.insert(current);
            return queued == with_current;
        }
        false
    }

    fn natural_ids(&self, view: &LibraryView) -> Vec<TrackId> {
        match view {
            LibraryView::Playlist(id) => self
                .playlists
                .iter()
                .find(|playlist| &playlist.id == id)
                .map(|playlist| playlist.track_ids.clone())
                .unwrap_or_default(),
            LibraryView::Liked => self.liked_order.clone(),
            LibraryView::PluginPage(_) => Vec::new(),
            LibraryView::All => self
                .tracks
                .iter()
                .filter(|track| !self.cue_containers.contains(&track.id))
                .map(|track| track.id)
                .collect(),
        }
    }

    fn sync_playing_queue(&mut self, view: &LibraryView) {
        let mut next = self.natural_ids(view);
        if let Some(current) = self.current {
            if !next.contains(&current) {
                next.insert(0, current);
            }
        }
        self.adopt_queue(next);
    }

    fn drop_ids_from_queue(&mut self, ids: &[TrackId]) {
        let gone: HashSet<TrackId> = ids.iter().copied().collect();
        self.queue.retain(|id| !gone.contains(id));
        self.shuffle_order.retain(|id| !gone.contains(id));
        self.refresh_gapless();
    }

    fn adopt_queue(&mut self, next: Vec<TrackId>) {
        if self.queue == next {
            return;
        }
        let previous: HashSet<TrackId> = self.queue.iter().copied().collect();
        let same_set = next.len() == previous.len() && next.iter().all(|id| previous.contains(id));
        self.queue = next;
        if self.shuffle && !same_set {
            self.rebuild_shuffle();
        }
        self.refresh_gapless();
    }

    fn stop_playback(&mut self) {
        self.playing = false;
        self.current = None;
        self.position = 0.0;
        self.queue.clear();
        self.shuffle_order.clear();
        self.playing_playlist = None;
        self.output_pause();
        self.remember_playback(true);
    }

    fn write_playlist_track_positions(&mut self, id: &str, ids: &[TrackId]) -> Result<(), String> {
        let Some(db) = &mut self.db else {
            return Ok(());
        };
        let tx = db
            .transaction()
            .map_err(|error| format!("Could not reorder: {error}"))?;
        for (position, track) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE playlist_tracks SET position = ?3
                  WHERE playlist_id = ?1 AND track_id = ?2",
                rusqlite::params![id, track.0 as i64, position as i64],
            )
            .map_err(|error| format!("Could not reorder: {error}"))?;
        }
        tx.commit()
            .map_err(|error| format!("Could not reorder: {error}"))?;
        Ok(())
    }

    fn write_library_positions(&mut self, ids: &[TrackId]) -> Result<(), String> {
        let Some(db) = &mut self.db else {
            return Ok(());
        };
        let tx = db
            .transaction()
            .map_err(|error| format!("Could not reorder: {error}"))?;
        for (position, track) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE tracks SET library_position = ?2 WHERE id = ?1",
                rusqlite::params![track.0 as i64, position as i64],
            )
            .map_err(|error| format!("Could not reorder: {error}"))?;
        }
        tx.commit()
            .map_err(|error| format!("Could not reorder: {error}"))?;
        Ok(())
    }

    fn write_liked_positions(&mut self, ids: &[TrackId]) -> Result<(), String> {
        let Some(db) = &mut self.db else {
            return Ok(());
        };
        let tx = db
            .transaction()
            .map_err(|error| format!("Could not reorder: {error}"))?;
        for (position, track) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE liked_tracks SET position = ?2 WHERE track_id = ?1",
                rusqlite::params![track.0 as i64, position as i64],
            )
            .map_err(|error| format!("Could not reorder: {error}"))?;
        }
        tx.commit()
            .map_err(|error| format!("Could not reorder: {error}"))?;
        Ok(())
    }

    fn write_playlist_positions(&mut self, ids: &[String]) -> Result<(), String> {
        let Some(db) = &mut self.db else {
            return Ok(());
        };
        let tx = db
            .transaction()
            .map_err(|error| format!("Could not reorder playlists: {error}"))?;
        for (position, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE playlists SET position = ?2 WHERE id = ?1",
                rusqlite::params![id, position as i64],
            )
            .map_err(|error| format!("Could not reorder playlists: {error}"))?;
        }
        tx.commit()
            .map_err(|error| format!("Could not reorder playlists: {error}"))?;
        Ok(())
    }

    pub fn set_mix_mode(&mut self, id: &str, enabled: bool) {
        if let Err(error) = self.write_mix_mode(id, enabled) {
            self.push_notice(error);
            return;
        }
        if let Some(playlist) = self.playlists.iter_mut().find(|playlist| playlist.id == id) {
            playlist.mix_mode = enabled;
        }
    }

    pub fn set_playlist_cover(&mut self, id: &str, source: &std::path::Path) {
        let path = match crate::ui::catalog::store_playlist_cover(id, source) {
            Ok(path) => path,
            Err(error) => {
                self.push_notice(error);
                return;
            }
        };
        let text = path.to_string_lossy().to_string();
        if let Err(error) = self.write_cover_path(id, Some(&text)) {
            self.push_notice(error);
            return;
        }
        if let Some(playlist) = self.playlists.iter_mut().find(|playlist| playlist.id == id) {
            playlist.cover = Some(path);
            playlist.cover_path = Some(text);
        }
    }

    pub fn clear_playlist_cover(&mut self, id: &str) {
        crate::ui::catalog::remove_playlist_cover_files(id);
        if let Err(error) = self.write_cover_path(id, None) {
            self.push_notice(error);
            return;
        }
        let ids = self
            .playlists
            .iter()
            .find(|playlist| playlist.id == id)
            .map(|playlist| playlist.track_ids.clone())
            .unwrap_or_default();
        let fallback = ids
            .iter()
            .find_map(|track| self.track(*track).and_then(|track| track.cover.clone()));
        if let Some(playlist) = self.playlists.iter_mut().find(|playlist| playlist.id == id) {
            playlist.cover_path = None;
            playlist.cover = fallback;
        }
    }

    pub fn import_dropped(
        &mut self,
        files: &[MusicFile],
        kind: &ImportKind,
    ) -> Result<import::ImportReport, String> {
        let (report, tracks, playlists) = {
            let db = self
                .db
                .as_mut()
                .ok_or_else(|| "Library database is not open".to_string())?;
            let report = import::commit(db, files, kind)?;
            let (tracks, playlists) = catalog::read_lists(db)?;
            (report, tracks, playlists)
        };
        if let Some(id) = &report.remember_download_playlist {
            crate::ui::ytdlp::remember_download_playlist(id);
        }
        self.install_lists(tracks, playlists, report.open_id.clone());
        Ok(report)
    }

    pub(crate) fn has_library(&self) -> bool {
        self.db.is_some()
    }

    pub(crate) fn reload_lists(&mut self) -> Result<(), String> {
        let open = match &self.view {
            LibraryView::Playlist(id) => Some(id.clone()),
            LibraryView::All | LibraryView::Liked | LibraryView::PluginPage(_) => None,
        };
        let db = self
            .db
            .as_mut()
            .ok_or_else(|| "Library database is not open".to_string())?;
        let (tracks, playlists) = catalog::read_lists(db)?;
        self.install_lists(tracks, playlists, open);
        Ok(())
    }

    pub(crate) fn stage_dropped_files(
        &mut self,
        paths: &[String],
        playlist_id: Option<&str>,
        mut at: Option<usize>,
    ) {
        if let Some(id) = playlist_id {
            if self.playlists.iter().any(|playlist| playlist.id == id) {
                self.view = LibraryView::Playlist(id.to_string());
            }
        } else if matches!(self.view, LibraryView::Liked) {
            self.view = LibraryView::All;
        }
        for raw in paths {
            let path = raw.trim();
            if path.is_empty() || !import::is_audio_drop(path) {
                continue;
            }
            let key = crate::ui::paths::path_key(path);
            if let Some(existing) = self
                .tracks
                .iter()
                .find(|track| crate::ui::paths::path_key(&track.path) == key)
                .map(|track| track.id)
            {
                if self.link_staged(playlist_id, existing, at) {
                    at = at.map(|index| index + 1);
                }
                continue;
            }
            let id = next_placeholder_id(&self.tracks);
            let title = std::path::Path::new(path)
                .file_stem()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .unwrap_or("Track")
                .to_string();
            self.tracks.push(Track {
                id,
                title,
                artist: String::new(),
                album: String::new(),
                duration: 0.0,
                liked: false,
                path: path.to_string(),
                cover: None,
                lyrics: None,
                year: None,
                genre: String::new(),
                track_number: None,
                plays: 0,
            });
            if self.link_staged(playlist_id, id, at) {
                at = at.map(|index| index + 1);
            }
        }
        self.rebuild_indexes();
        self.publish_discord_notes();
    }

    fn link_staged(&mut self, playlist_id: Option<&str>, id: TrackId, at: Option<usize>) -> bool {
        let Some(playlist_id) = playlist_id else {
            let Some(at) = at else {
                return false;
            };
            let Some(pos) = self.tracks.iter().position(|track| track.id == id) else {
                return false;
            };
            let track = self.tracks.remove(pos);
            let at = at.min(self.tracks.len());
            self.tracks.insert(at, track);
            return true;
        };
        let Some(playlist) = self
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == playlist_id)
        else {
            return false;
        };
        if playlist.track_ids.contains(&id) {
            return false;
        }
        let at = at
            .unwrap_or(playlist.track_ids.len())
            .min(playlist.track_ids.len());
        playlist.track_ids.insert(at, id);
        true
    }

    fn install_lists(
        &mut self,
        tracks: Vec<Track>,
        playlists: Vec<Playlist>,
        open_id: Option<String>,
    ) {
        let live: HashSet<TrackId> = tracks.iter().map(|track| track.id).collect();
        self.tracks = tracks;
        self.playlists = playlists;
        self.queue.retain(|id| live.contains(id));
        self.shuffle_order.retain(|id| live.contains(id));
        if self.current.is_some_and(|id| !live.contains(&id)) {
            self.current = None;
            self.playing = false;
            self.position = 0.0;
            self.output_pause();
        }
        if self.playing_playlist.as_ref().is_some_and(|id| {
            !crate::ui::plugins::model::is_virtual_playlist(id)
                && !self.playlists.iter().any(|playlist| &playlist.id == id)
        }) {
            self.playing_playlist = None;
        }
        if let Some(id) = open_id {
            if self.playlists.iter().any(|playlist| playlist.id == id) {
                self.view = LibraryView::Playlist(id);
            }
        }
        if let Some(db) = &self.db {
            if let Ok(order) = catalog::load_liked_order(db) {
                self.liked_order = order;
            }
        } else {
            self.liked_order.clear();
        }
        self.search_folds.clear();
        self.rebuild_indexes();
        self.publish_discord_notes();
    }

    fn write_playlist_name(&self, id: &str, name: &str) -> Result<(), String> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        db.execute(
            "UPDATE playlists SET name = ?2 WHERE id = ?1",
            rusqlite::params![id, name],
        )
        .map_err(|error| format!("Could not rename playlist: {error}"))?;
        Ok(())
    }

    fn delete_playlist_row(&self, id: &str) -> Result<(), String> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        db.execute("DELETE FROM playlists WHERE id = ?1", [id])
            .map_err(|error| format!("Could not delete playlist: {error}"))?;
        let ids = {
            let mut statement = db
                .prepare("SELECT id FROM playlists ORDER BY position, id")
                .map_err(|error| error.to_string())?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|error| error.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?
        };
        for (position, playlist_id) in ids.iter().enumerate() {
            db.execute(
                "UPDATE playlists SET position = ?2 WHERE id = ?1",
                rusqlite::params![playlist_id, position as i64],
            )
            .map_err(|error| format!("Could not delete playlist: {error}"))?;
        }
        Ok(())
    }

    fn insert_playlist_track(&self, playlist_id: &str, track: TrackId) -> Result<(), String> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        db.execute(
            "INSERT OR IGNORE INTO playlist_tracks(playlist_id, track_id, position)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(position), -1) + 1
                                FROM playlist_tracks WHERE playlist_id = ?1))",
            rusqlite::params![playlist_id, track.0 as i64],
        )
        .map_err(|error| format!("Could not add to playlist: {error}"))?;
        Ok(())
    }

    fn delete_playlist_track(&self, playlist_id: &str, track: TrackId) -> Result<(), String> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        db.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2",
            rusqlite::params![playlist_id, track.0 as i64],
        )
        .map_err(|error| format!("Could not remove the track: {error}"))?;
        let ids = {
            let mut statement = db
                .prepare(
                    "SELECT track_id FROM playlist_tracks
                      WHERE playlist_id = ?1
                      ORDER BY position, track_id",
                )
                .map_err(|error| error.to_string())?;
            let rows = statement
                .query_map([playlist_id], |row| row.get::<_, i64>(0))
                .map_err(|error| error.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?
        };
        for (position, track_id) in ids.iter().enumerate() {
            db.execute(
                "UPDATE playlist_tracks SET position = ?3
                  WHERE playlist_id = ?1 AND track_id = ?2",
                rusqlite::params![playlist_id, track_id, position as i64],
            )
            .map_err(|error| format!("Could not remove the track: {error}"))?;
        }
        Ok(())
    }

    fn write_mix_mode(&self, id: &str, enabled: bool) -> Result<(), String> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        db.execute(
            "UPDATE playlists SET mix_mode = ?2 WHERE id = ?1",
            rusqlite::params![id, enabled as i64],
        )
        .map_err(|error| format!("Could not set mix mode: {error}"))?;
        Ok(())
    }

    fn write_cover_path(&self, id: &str, path: Option<&str>) -> Result<(), String> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        db.execute(
            "UPDATE playlists SET cover_path = ?2 WHERE id = ?1",
            rusqlite::params![id, path],
        )
        .map_err(|error| format!("Could not save the cover: {error}"))?;
        Ok(())
    }

    fn insert_playlist(&self, id: &str, name: &str) -> Result<(), String> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        db.execute(
            "INSERT INTO playlists(id, name, position)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(position), -1) + 1 FROM playlists))",
            rusqlite::params![id, name],
        )
        .map_err(|error| format!("Could not save playlist: {error}"))?;
        Ok(())
    }

    pub fn play(&mut self, id: TrackId, queue: Vec<TrackId>) {
        let queue = if queue.iter().any(|queued| *queued == id) {
            queue
        } else {
            let mut queue = queue;
            queue.insert(0, id);
            queue
        };
        let same_queue = self.queue == queue;
        self.queue = queue;
        self.current = Some(id);
        self.position = 0.0;
        self.playing = true;
        self.playing_playlist = self.active_playlist_id();
        if self.shuffled_deck() && (!same_queue || !self.order_matches()) {
            self.rebuild_shuffle();
        }
        if self.random_jumps() {
            self.shuffle_order.clear();
        }
        let started = self.output_play(0.0);
        self.remember_playback(true);
        if !started {
            let failure = self.playback_error.clone();
            self.skip_from(1, true, failure);
        }
    }

    pub fn play_playlist(&mut self, id: &str) {
        let Some(ids) = self
            .playlists
            .iter()
            .find(|playlist| playlist.id == id)
            .map(|playlist| playlist.track_ids.clone())
        else {
            return;
        };
        self.start_queue(ids, Some(id));
    }

    /// Starts All tracks or Liked the same way a playlist cover does: the full
    /// list, from the top, or from a random track when shuffle is on. The open
    /// view stays put. `__all__` / `__liked__` mark the queue so the playlist
    /// that happens to be open is not treated as what is playing.
    pub fn play_view(&mut self, view: &LibraryView) {
        use crate::ui::plugins::model::{ALL_ID, LIKED_ID};
        match view {
            LibraryView::Playlist(id) => self.play_playlist(id),
            LibraryView::PluginPage(_) => {}
            LibraryView::All => self.start_queue(self.natural_ids(view), Some(ALL_ID)),
            LibraryView::Liked => self.start_queue(self.natural_ids(view), Some(LIKED_ID)),
        }
    }

    fn start_queue(&mut self, ids: Vec<TrackId>, playing_id: Option<&str>) {
        if ids.is_empty() {
            return;
        }
        let start = if self.shuffle {
            ids[(self.rand() as usize) % ids.len()]
        } else {
            ids[0]
        };
        self.play(start, ids);
        if self.playing_playlist.as_deref() != playing_id {
            self.playing_playlist = playing_id.map(str::to_string);
            self.remember_playback(true);
        }
    }

    fn active_playlist_id(&self) -> Option<String> {
        match &self.view {
            LibraryView::Playlist(id) => Some(id.clone()),
            LibraryView::All | LibraryView::Liked | LibraryView::PluginPage(_) => None,
        }
    }

    fn restore_queue(&mut self) {
        let Some(current) = self.current else {
            return;
        };
        let from_playlist = self.playing_playlist.clone().and_then(|id| {
            let view = view_of_playlist_id(&id);
            match &view {
                LibraryView::All | LibraryView::Liked => Some(self.natural_ids(&view)),
                LibraryView::Playlist(playlist_id) => self
                    .playlists
                    .iter()
                    .find(|playlist| &playlist.id == playlist_id)
                    .map(|playlist| playlist.track_ids.clone()),
                LibraryView::PluginPage(_) => None,
            }
        });
        let mut ids = if let Some(ids) = from_playlist {
            ids
        } else {
            match &self.view {
                LibraryView::Liked => self.liked_order.clone(),
                LibraryView::Playlist(id) => self
                    .playlists
                    .iter()
                    .find(|playlist| &playlist.id == id)
                    .map(|playlist| playlist.track_ids.clone())
                    .unwrap_or_default(),
                LibraryView::PluginPage(_) => Vec::new(),
                LibraryView::All => self.tracks.iter().map(|track| track.id).collect(),
            }
        };
        if !ids.iter().any(|id| *id == current) {
            ids.insert(0, current);
        }
        self.queue = ids;
        if self.shuffle {
            self.rebuild_shuffle();
        }
    }

    pub(crate) fn saved_scroll(&self, view: &LibraryView) -> Option<f32> {
        self.view_scrolls.get(&catalog::view_key(view)).copied()
    }

    pub(crate) fn remember_scroll(&mut self, view: &LibraryView, offset: f32) {
        let key = catalog::view_key(view);
        if self.view_scrolls.get(&key) == Some(&offset) {
            return;
        }
        if let Some(db) = self.db.as_ref() {
            if let Err(error) = catalog::save_view_scroll(db, &key, offset) {
                eprintln!("{error}");
            }
        }
        self.view_scrolls.insert(key, offset);
    }

    pub fn set_view(&mut self, view: LibraryView) {
        if self.view == view {
            return;
        }
        self.view = view;
        self.remember_playback(true);
    }

    fn remember_playback(&mut self, force: bool) {
        if self.db.is_none() {
            return;
        }
        let file = self.current_track().map(|track| track.path.clone());
        let position = if file.is_some() {
            self.position.max(0.0)
        } else {
            0.0
        };
        let playing = self.playing && file.is_some();
        let stamp = PlaybackStamp {
            file: file.clone(),
            second: position.floor() as i64,
            playing,
        };
        if !force {
            if self.playback_stamp.as_ref() == Some(&stamp) {
                return;
            }
            if self
                .playback_saved_at
                .is_some_and(|saved| saved.elapsed() < Duration::from_secs(5))
            {
                return;
            }
        }
        let memory = catalog::PlaybackMemory {
            active_playlist_id: Some(catalog::view_to_stored(&self.view)),
            playing_playlist_id: self.playing_playlist.clone(),
            current_file: file,
            volume: self.volume,
            shuffle: self.shuffle,
            repeat: self.repeat,
            position,
            was_playing: playing,
        };
        let saved = catalog::save_playback(self.db.as_ref().expect("db"), &memory);
        match saved {
            Ok(()) => {
                self.playback_stamp = Some(stamp);
                self.playback_saved_at = Some(Instant::now());
            }
            Err(error) => eprintln!("Could not save playback: {error}"),
        }
    }

    pub fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        self.sync_shuffle_order();
        self.refresh_gapless();
        self.remember_playback(true);
    }

    pub fn set_order_mode(&mut self, mode: OrderMode) {
        if self.order_mode == mode {
            return;
        }
        self.order_mode = mode;
        if self.shuffle {
            self.sync_shuffle_order();
            self.refresh_gapless();
        }
    }

    fn shuffled_deck(&self) -> bool {
        self.shuffle && self.order_mode == OrderMode::Shuffle
    }

    fn random_jumps(&self) -> bool {
        self.shuffle && self.order_mode == OrderMode::Random
    }

    fn sync_shuffle_order(&mut self) {
        if self.shuffled_deck() {
            self.rebuild_shuffle();
        } else {
            self.shuffle_order.clear();
        }
    }

    fn play_order(&self) -> &[TrackId] {
        if self.shuffled_deck() {
            &self.shuffle_order
        } else {
            &self.queue
        }
    }

    fn order_matches(&self) -> bool {
        if self.shuffle_order.len() != self.queue.len() {
            return false;
        }
        let mut left: Vec<u32> = self.shuffle_order.iter().map(|id| id.0).collect();
        let mut right: Vec<u32> = self.queue.iter().map(|id| id.0).collect();
        left.sort_unstable();
        right.sort_unstable();
        left == right
    }

    pub fn cycle_repeat(&mut self) {
        self.repeat = self.repeat.next();
        self.refresh_gapless();
        self.remember_playback(true);
    }

    fn rebuild_shuffle(&mut self) {
        let mut order = self.queue.clone();
        for index in (1..order.len()).rev() {
            let swap = (self.rand() as usize) % (index + 1);
            order.swap(index, swap);
        }
        if let Some(current) = self.current {
            if let Some(pos) = order.iter().position(|id| *id == current) {
                order.swap(0, pos);
            }
        }
        self.shuffle_order = order;
    }

    pub fn toggle_playback(&mut self, queue: Vec<TrackId>) {
        if self.current.is_some() {
            self.playing = !self.playing;
            if self.playing {
                if self.output_holds_current() {
                    self.output_resume();
                } else {
                    let at = self.position;
                    self.output_play(at);
                }
            } else {
                self.output_pause();
            }
            self.remember_playback(true);
            return;
        }
        if let Some(first) = queue.first().copied() {
            self.play(first, queue);
        }
    }

    pub fn next(&mut self) {
        self.skip(1);
    }

    pub fn prev(&mut self) {
        if self.position > 2.0 && !self.random_jumps() {
            self.position = 0.0;
            self.playing = true;
            if self.output_holds_current() {
                self.output_seek(0.0);
                self.output_resume();
            } else {
                self.output_play(0.0);
            }
            self.remember_playback(true);
            return;
        }
        self.skip(-1);
    }

    /// Moves to the neighbouring track. A track that fails to start (for example a
    /// missing file) is reported and skipped, so the queue keeps going. The number of
    /// attempts is bounded by the queue length so an all-missing queue ends in a pause.
    fn skip(&mut self, direction: i32) {
        self.skip_from(direction, false, None);
    }

    /// `force` ignores repeat-one, which would otherwise restart the track that just
    /// failed. `failure` is an error that already happened and is shown again if a
    /// later track starts and clears it.
    fn skip_from(&mut self, direction: i32, force: bool, mut failure: Option<String>) {
        let attempts = self.queue.len().max(1);
        for _ in 0..attempts {
            if !self.skip_step(direction, force) {
                break;
            }
            failure = self.playback_error.clone();
        }
        if self.playing {
            if let Some(error) = failure {
                self.note_playback_error(error);
            }
        }
    }

    /// One move of `skip`. Returns true when the chosen track did not start and
    /// the next one should be tried.
    fn skip_step(&mut self, direction: i32, force: bool) -> bool {
        let Some(current) = self.current else {
            if let Some(first) = self.queue.first().copied() {
                self.play(first, self.queue.clone());
            }
            return false;
        };
        if direction > 0 && self.repeat == RepeatMode::One && !force {
            self.position = 0.0;
            self.playing = true;
            self.output_play(0.0);
            self.remember_playback(true);
            return false;
        }
        if self.queue.is_empty() {
            self.playing = false;
            self.output_pause();
            self.remember_playback(true);
            return false;
        }
        if self.random_jumps() {
            let Some(id) = self.pick_random(current) else {
                self.playing = false;
                self.output_pause();
                self.remember_playback(true);
                return false;
            };
            self.current = Some(id);
            self.position = 0.0;
            self.playing = true;
            let started = self.output_play(0.0);
            self.remember_playback(true);
            return !started;
        }
        let deck = self.shuffled_deck();
        if deck && !self.order_matches() {
            self.rebuild_shuffle();
        }
        let repeat_all = self.repeat == RepeatMode::All;
        let wrap = !deck && repeat_all;
        let next = if direction > 0 {
            step_forward(self.play_order(), current, repeat_all)
        } else {
            step_back(self.play_order(), current, wrap)
        };
        let mut retry = false;
        if let Some(id) = next {
            self.current = Some(id);
            self.position = 0.0;
            self.playing = true;
            retry = !self.output_play(0.0);
        } else {
            self.playing = false;
            if let Some(track) = self.track(current) {
                self.position = track.duration;
            }
            self.output_pause();
        }
        self.remember_playback(true);
        retry
    }

    pub fn seek(&mut self, fraction: f32) {
        let Some(id) = self.current else {
            return;
        };
        let duration = self.duration_of(id);
        if duration <= 0.0 {
            return;
        }
        self.position = (fraction as f64).clamp(0.0, 1.0) * duration;
        self.heard_to = self.position;
        self.output_seek(self.position);
        self.remember_playback(true);
    }

    pub fn seek_to(&mut self, seconds: f64) {
        let Some(id) = self.current else {
            return;
        };
        let duration = self.duration_of(id);
        if duration <= 0.0 {
            return;
        }
        self.position = seconds.clamp(0.0, duration);
        self.heard_to = self.position;
        self.output_seek(self.position);
        self.remember_playback(true);
    }

    pub fn seek_by(&mut self, seconds: f64) {
        let Some(id) = self.current else {
            return;
        };
        let duration = self.duration_of(id);
        if duration <= 0.0 {
            return;
        }
        self.position = (self.position + seconds).clamp(0.0, duration);
        self.heard_to = self.position;
        self.output_seek(self.position);
        self.remember_playback(true);
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if self.volume > 0.0 {
            self.last_volume = self.volume;
        }
        self.show_volume_hud();
        self.output_volume();
        self.remember_playback(false);
    }

    pub fn toggle_mute(&mut self) {
        if self.volume > 0.0 {
            self.last_volume = self.volume;
            self.volume = 0.0;
        } else {
            self.volume = if self.last_volume > 0.0 {
                self.last_volume
            } else {
                0.7
            };
        }
        self.show_volume_hud();
        self.output_volume();
        self.remember_playback(true);
    }

    fn show_volume_hud(&mut self) {
        self.volume_hud_until = Some(Instant::now() + VOLUME_HUD_TTL);
    }

    pub fn volume_hud_visible(&self) -> bool {
        self.volume_hud_until
            .is_some_and(|until| Instant::now() < until)
    }

    fn expire_volume_hud(&mut self) -> bool {
        let expired = self
            .volume_hud_until
            .is_some_and(|until| Instant::now() >= until);
        if expired {
            self.volume_hud_until = None;
        }
        expired
    }

    /// Returns true only when something other than the steadily advancing
    /// playback position changed. The position is consumed by a lightweight
    /// transport layer; notifying the whole window on every tick would rebuild
    /// every visible list row ten times a second.
    pub fn tick(&mut self, dt: f64) -> bool {
        // The volume label is repainted while visible so changes made by
        // plugins (which don't notify the window) show up, and once more on
        // expiry to hide it.
        let expired =
            self.expire_playback_error() | self.expire_volume_hud() | self.volume_hud_visible();
        if self.engine.is_some() {
            let old_track = self.current;
            let old_playing = self.playing;
            let changed = self.poll_output();
            self.sync_track_rate();
            if self.playing {
                self.remember_playback(false);
            }
            return changed || expired || self.current != old_track || self.playing != old_playing;
        }
        if !self.playing {
            return expired;
        }
        let Some(duration) = self.current_track().map(|track| track.duration) else {
            self.playing = false;
            return true;
        };
        self.position += dt;
        if self.position >= duration {
            let mode = self.repeat;
            if mode == RepeatMode::One {
                self.position = 0.0;
            } else {
                self.next();
            }
        }
        true
    }

    fn poll_output(&mut self) -> bool {
        if !self.playing && self.armed_at.is_none() {
            return false;
        }
        let snap = {
            let Some(engine) = self.engine.as_ref() else {
                return false;
            };
            engine.snapshot()
        };
        if matches!(
            snap.state,
            PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Stalled
        ) {
            let mut changed = (self.position - snap.position).abs() > 0.01;
            self.position = snap.position;
            if let Some(path) = snap.current_file.as_deref() {
                if let Some(id) = self.track_id_for_path(path) {
                    if self.current != Some(id) {
                        self.current = Some(id);
                        self.heard_to = snap.position;
                        self.refresh_gapless();
                        changed = true;
                        self.remember_playback(true);
                    }
                }
            }
            if snap.position > self.heard_to {
                self.heard_to = snap.position;
            }
            if snap.duration > 0.5 {
                if let Some(id) = self.current {
                    self.remember_duration(id, snap.duration);
                }
            }
            let duration = snap.duration.max(
                self.current_track()
                    .map(|track| track.duration)
                    .unwrap_or(0.0),
            );
            match snap.state {
                PlaybackState::Playing if !self.hold => self.playing = true,
                PlaybackState::Paused if output_settled(self.armed_at, duration) => {
                    self.playing = false;
                }
                _ => {}
            }
            return changed;
        }
        if let Some(path) = snap.current_file.as_deref() {
            if let Some(id) = self.track_id_for_path(path) {
                if self.current != Some(id) {
                    self.current = Some(id);
                    self.heard_to = snap.position;
                    self.position = snap.position;
                    self.remember_playback(true);
                }
            }
        }
        let duration = snap.duration.max(
            self.current_track()
                .map(|track| track.duration)
                .unwrap_or(0.0),
        );
        if self.hold || !self.playing || !output_settled(self.armed_at, duration) {
            return false;
        }
        if playback_reached_end(self.heard_to, snap.position, duration) {
            self.next();
            return true;
        }
        self.position = snap.position;
        false
    }

    /// Returns false when the engine could not start the track.
    fn output_play(&mut self, resume_at: f64) -> bool {
        if self.engine.is_none() {
            return true;
        }
        let Some(id) = self.current else {
            return true;
        };
        let Some(path) = self.track(id).map(|track| track.path.clone()) else {
            return true;
        };
        let queue = self.output_queue(id);
        let volume = self.volume;
        self.armed_at = Some(Instant::now());
        self.heard_to = resume_at;
        self.hold = false;
        let rate = self.rate_for_path(&path);
        self.rated_path = Some(path.clone());
        if let Some(engine) = self.engine.as_ref() {
            let _ = engine.set_rate_immediate(rate);
        }
        let played = self.engine.as_ref().expect("engine").play(&path, queue);
        if let Err(error) = played {
            self.playing = false;
            self.hold = true;
            self.armed_at = None;
            self.note_playback_error(error);
            return false;
        }
        self.clear_playback_error();
        if resume_at > 0.25 {
            if let Some(engine) = self.engine.as_ref() {
                let _ = engine.seek(resume_at);
            }
            self.position = resume_at;
        }
        if let Some(engine) = self.engine.as_ref() {
            let _ = engine.set_volume(volume);
        }
        true
    }

    fn output_pause(&mut self) {
        self.hold = true;
        if let Some(engine) = &self.engine {
            let _ = engine.pause();
        }
    }

    fn output_resume(&mut self) {
        let volume = self.volume;
        self.hold = false;
        self.armed_at = Some(Instant::now());
        if let Some(engine) = &self.engine {
            let _ = engine.resume();
            let _ = engine.set_volume(volume);
        }
    }

    fn output_seek(&mut self, seconds: f64) {
        if let Some(engine) = &self.engine {
            let _ = engine.seek(seconds);
        }
    }

    fn output_volume(&mut self) {
        if let Some(engine) = &self.engine {
            let _ = engine.set_volume(self.volume);
        }
    }

    fn output_holds_current(&self) -> bool {
        let Some(engine) = &self.engine else {
            return false;
        };
        let Some(path) = self.current_track().map(|track| track.path.clone()) else {
            return false;
        };
        engine.holds(&path)
    }

    fn refresh_gapless(&self) {
        if self.engine.is_none() {
            return;
        }
        let Some(id) = self.current else {
            return;
        };
        let Some(path) = self.track(id).map(|track| track.path.clone()) else {
            return;
        };
        let queue = self.output_queue(id);
        if let Some(engine) = &self.engine {
            engine.prepare(&path, queue);
        }
    }

    fn output_queue(&self, id: TrackId) -> Vec<GaplessTrack> {
        let ids = self.upcoming_ids(id);
        let mut queue = Vec::new();
        for queued in ids {
            let Some(path) = self.track(queued).map(|track| track.path.clone()) else {
                continue;
            };
            queue.push(playback::gapless_track(&path));
        }
        if queue.is_empty() {
            if let Some(path) = self.track(id).map(|track| track.path.clone()) {
                queue.push(playback::gapless_track(&path));
            }
        }
        queue
    }

    pub(crate) fn upcoming_ids(&self, id: TrackId) -> Vec<TrackId> {
        if self.repeat == RepeatMode::One || self.queue.is_empty() || self.random_jumps() {
            return vec![id];
        }
        gapless_window(self.play_order(), id, self.repeat == RepeatMode::All)
    }

    fn pick_random(&mut self, current: TrackId) -> Option<TrackId> {
        let len = self.queue.len();
        if len == 0 {
            return None;
        }
        if len == 1 {
            return Some(self.queue[0]);
        }
        let start = (self.rand() as usize) % len;
        for step in 0..len {
            let id = self.queue[(start + step) % len];
            if id != current {
                return Some(id);
            }
        }
        None
    }

    fn track_id_for_path(&self, path: &str) -> Option<TrackId> {
        self.queue
            .iter()
            .copied()
            .find(|id| {
                self.track(*id)
                    .is_some_and(|track| playback::same_audio_path(&track.path, path))
            })
            .or_else(|| {
                self.tracks.iter().find_map(|track| {
                    playback::same_audio_path(&track.path, path).then_some(track.id)
                })
            })
    }

    pub fn progress(&self) -> f32 {
        let Some(track) = self.current_track() else {
            return 0.0;
        };
        if track.duration <= 0.0 {
            return 0.0;
        }
        (self.position / track.duration).clamp(0.0, 1.0) as f32
    }

    fn duration_of(&mut self, id: TrackId) -> f64 {
        let stored = self.track(id).map(|track| track.duration).unwrap_or(0.0);
        if stored > 0.0 {
            return stored;
        }
        let live = self
            .engine
            .as_ref()
            .map(|engine| engine.snapshot().duration)
            .unwrap_or(0.0);
        if live > 0.5 {
            self.remember_duration(id, live);
        }
        live
    }

    fn remember_duration(&mut self, id: TrackId, seconds: f64) {
        if !seconds.is_finite() || seconds < 0.5 {
            return;
        }
        if self.track(id).is_none_or(|track| track.duration > 0.0) {
            return;
        }
        if let Some(track) = self.tracks.iter_mut().find(|track| track.id == id) {
            track.duration = seconds;
        }
        let Some(db) = &self.db else {
            return;
        };
        let _ = db.execute(
            "UPDATE tracks SET duration_secs = ?1
              WHERE id = ?2 AND (duration_secs IS NULL OR duration_secs <= 0)",
            rusqlite::params![seconds, id.0 as i64],
        );
    }

    fn rand(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        if x == 0 {
            x = 0xA5A5_A5A5;
        }
        self.rng = x;
        x
    }
}

struct ParsedQuery {
    field: SearchField,
    playlist: Option<String>,
    text: String,
}

fn playlist_value_prefix(token: &str) -> Option<(&str, &str)> {
    if let Some(name) = token.strip_prefix("@playlist=") {
        Some(("@playlist=", name.trim()))
    } else if let Some(name) = token.strip_prefix("@p=") {
        Some(("@p=", name.trim()))
    } else {
        None
    }
}

fn parse_query(raw: &str) -> ParsedQuery {
    let mut field = SearchField::Both;
    let mut playlist = None;
    let mut text = Vec::new();
    for token in raw.split_whitespace() {
        let lower = token.to_lowercase();
        match lower.as_str() {
            "@artist" | "@a" => field = SearchField::Artist,
            "@title" | "@t" => field = SearchField::Title,
            "@playlist" | "@p" => {}
            _ => match playlist_value_prefix(&lower) {
                Some((modifier, _)) => {
                    playlist = Some(token[modifier.len()..].trim().to_string());
                }
                // `@`, `@art`, `@play` are a filter still being typed, not search text.
                None if lower.starts_with('@') => {}
                None => text.push(token.to_lowercase()),
            },
        }
    }
    ParsedQuery {
        field,
        playlist: playlist.filter(|name| !name.is_empty()),
        text: text.join(" "),
    }
}

fn matches_query(track: &Track, query: &ParsedQuery) -> bool {
    if query.text.is_empty() {
        return true;
    }
    let title = track.title.to_lowercase();
    let artist = track.artist.to_lowercase();
    match query.field {
        SearchField::Title => title.contains(&query.text),
        SearchField::Artist => artist.contains(&query.text),
        SearchField::Both => {
            title.contains(&query.text)
                || artist.contains(&query.text)
                || track.album.to_lowercase().contains(&query.text)
        }
    }
}

fn fold_matches(fold: &SearchFold, query: &ParsedQuery) -> bool {
    if query.text.is_empty() {
        return true;
    }
    match query.field {
        SearchField::Title => fold.title.contains(&query.text),
        SearchField::Artist => fold.artist.contains(&query.text),
        SearchField::Both => {
            fold.title.contains(&query.text)
                || fold.artist.contains(&query.text)
                || fold.album.contains(&query.text)
        }
    }
}

fn step_forward(order: &[TrackId], id: TrackId, repeat_all: bool) -> Option<TrackId> {
    if order.is_empty() {
        return None;
    }
    let pos = order.iter().position(|queued| *queued == id).unwrap_or(0);
    if pos + 1 < order.len() {
        Some(order[pos + 1])
    } else if repeat_all {
        order.first().copied()
    } else {
        None
    }
}

fn step_back(order: &[TrackId], id: TrackId, wrap: bool) -> Option<TrackId> {
    if order.is_empty() {
        return None;
    }
    let pos = order.iter().position(|queued| *queued == id).unwrap_or(0);
    if pos > 0 {
        Some(order[pos - 1])
    } else if wrap {
        order.last().copied()
    } else {
        None
    }
}

fn gapless_window(order: &[TrackId], id: TrackId, repeat_all: bool) -> Vec<TrackId> {
    if order.is_empty() {
        return vec![id];
    }
    let Some(start) = order.iter().position(|queued| *queued == id) else {
        return vec![id];
    };
    let mut out = Vec::new();
    for step in 0..4 {
        let index = start + step;
        let queued = if index < order.len() {
            order[index]
        } else if repeat_all {
            order[index % order.len()]
        } else {
            break;
        };
        if out.last() == Some(&queued) {
            break;
        }
        out.push(queued);
    }
    if out.is_empty() {
        out.push(id);
    }
    out
}

const PLAYBACK_ERROR_TTL: Duration = Duration::from_secs(8);
const VOLUME_HUD_TTL: Duration = Duration::from_millis(1200);

pub fn format_window_title(artist: &str, title: &str) -> String {
    let artist = artist.trim();
    let title = title.trim();
    match (artist.is_empty(), title.is_empty()) {
        (true, true) => "muzeeka".into(),
        (true, false) => format!("{title} | muzeeka"),
        (false, true) => format!("{artist} | muzeeka"),
        (false, false) => format!("{artist} - {title} | muzeeka"),
    }
}

pub(crate) fn volume_wheel_step(delta_y: f32) -> Option<f32> {
    if delta_y > 0.0 {
        Some(0.01)
    } else if delta_y < 0.0 {
        Some(-0.01)
    } else {
        None
    }
}

pub(crate) fn playback_reached_end(heard: f64, position: f64, duration: f64) -> bool {
    if !duration.is_finite() || duration <= 0.0 {
        return false;
    }
    if position + 0.4 >= duration {
        return true;
    }
    heard + 0.75 >= duration && position < 1.5
}

fn output_settled(armed_at: Option<Instant>, duration: f64) -> bool {
    let Some(at) = armed_at else {
        return true;
    };
    let guard_ms = if duration.is_finite() && duration > 0.0 {
        (duration * 1000.0 - 80.0).clamp(120.0, 1500.0)
    } else {
        1500.0
    };
    at.elapsed().as_secs_f64() * 1000.0 >= guard_ms
}

pub fn format_time(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "0:00".into();
    }
    let total = secs.floor() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn format_remaining(position: f64, duration: f64) -> String {
    let left = if position.is_finite() && duration.is_finite() {
        (duration - position).max(0.0)
    } else {
        0.0
    };
    format!("-{}", format_time(left))
}

pub(crate) fn load_remaining_time() -> bool {
    let path = catalog::app_data_dir().join("settings.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    value.get("remaining_time").and_then(|item| item.as_str()) == Some("1")
}

pub(crate) fn store_remaining_time(on: bool) {
    let path = catalog::app_data_dir().join("settings.json");
    let raw = fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
    let flag = if on { "1" } else { "0" };
    let Ok(next) = crate::ui::ytdlp::merge_setting(&raw, "remaining_time", Some(flag)) else {
        return;
    };
    if next != raw {
        let _ = fs::write(path, next);
    }
}

pub fn looks_like_url(query: &str) -> bool {
    let value = query.trim();
    value.starts_with("http://")
        || value.starts_with("https://")
        || value.contains("youtube.com")
        || value.contains("youtu.be")
}

pub fn has_search_text(query: &str) -> bool {
    !looks_like_url(query) && !parse_query(query).text.is_empty()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SearchTab {
    Complete(String),
    Reveal(TrackId),
}

pub(crate) fn search_tab(session: &Session, query: &str, index: usize) -> Option<SearchTab> {
    if looks_like_url(query) {
        return None;
    }
    let suggestions = session.suggestions(query);
    if !suggestions.is_empty() {
        let pick = index.min(suggestions.len() - 1);
        return Some(SearchTab::Complete(suggestions[pick].insert.clone()));
    }
    let ids = session.search_ids(query);
    if ids.is_empty() {
        return None;
    }
    let pick = index.min(ids.len() - 1);
    Some(SearchTab::Reveal(ids[pick]))
}

pub(crate) fn step_pick(len: usize, current: usize, delta: i32) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len as i32 - 1;
    let current = (current as i32).min(last);
    Some((current + delta).clamp(0, last) as usize)
}

pub fn describe_search(query: &str) -> String {
    let parsed = parse_query(query);
    let field = match parsed.field {
        SearchField::Artist => "artist",
        SearchField::Title => "title",
        SearchField::Both => "title or artist",
    };
    match parsed.playlist {
        Some(name) => format!("{field} · in \"{name}\""),
        None => format!("{field} · all playlists"),
    }
}

fn sample_tracks() -> Vec<Track> {
    let rows = [
        (
            "Glass Elevator",
            "Night Library",
            "After Hours",
            214.0,
            true,
        ),
        ("Low Voltage", "Night Library", "After Hours", 186.0, false),
        ("Satellite Bloom", "Ada North", "Soft Cities", 241.0, true),
        ("Paper Boats", "Ada North", "Soft Cities", 198.0, false),
        ("Second Desk", "Room Tone", "Focus", 312.0, false),
        ("Quiet Arithmetic", "Room Tone", "Focus", 276.0, true),
        ("Harbor Loop", "Mira Chen", "Coastline", 205.0, false),
        ("Tin Roof Radio", "Mira Chen", "Coastline", 173.0, false),
        ("Blue Pencil", "The Late Set", "Studio B", 254.0, true),
        ("Window Seat", "The Late Set", "Studio B", 221.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Marble Static", "Kite Museum", "Field Notes", 289.0, false),
        ("Last Tram", "Kite Museum", "Field Notes", 247.0, true),
    ];
    rows.into_iter()
        .enumerate()
        .map(|(index, (title, artist, album, duration, liked))| Track {
            id: TrackId(index as u32),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration,
            liked,
            path: String::new(),
            cover: None,
            lyrics: None,
            year: None,
            genre: String::new(),
            track_number: None,
            plays: 0,
        })
        .collect()
}

impl Session {
    pub(crate) fn plugin_state(&self) -> crate::ui::plugins::model::PlayerView {
        use crate::ui::plugins::model::{PlayerView, ALL_ID, LIKED_ID};

        let snap = self.engine.as_ref().map(|engine| engine.snapshot());
        let (is_playing, is_paused, position, duration, volume) = if let Some(snap) = snap {
            (
                snap.is_playing,
                snap.is_paused,
                snap.position,
                snap.duration,
                snap.volume,
            )
        } else {
            let duration = self
                .current_track()
                .map(|track| track.duration)
                .unwrap_or(0.0);
            (
                self.playing,
                !self.playing && self.current.is_some(),
                self.position,
                duration,
                self.volume,
            )
        };
        let active_playlist_id = self.playing_playlist.clone().or_else(|| {
            if self.current.is_none() {
                return None;
            }
            match &self.view {
                LibraryView::Liked => Some(LIKED_ID.to_string()),
                LibraryView::Playlist(id) => Some(id.clone()),
                LibraryView::PluginPage(_) => None,
                LibraryView::All => Some(ALL_ID.to_string()),
            }
        });
        let active_playlist_name = active_playlist_id
            .as_deref()
            .and_then(|id| self.plugin_playlist_name(id));
        PlayerView {
            is_playing,
            is_paused,
            position,
            duration,
            volume,
            shuffle_enabled: self.shuffle,
            repeat_mode: self.repeat_label().to_string(),
            track: self.current_track().map(plugin_track_info),
            active_playlist_id,
            active_playlist_name,
        }
    }

    pub(crate) fn plugin_play(
        &mut self,
        path: &str,
        playlist_id: Option<&str>,
    ) -> Result<(), String> {
        use crate::ui::plugins::model::{ALL_ID, LIKED_ID};

        let id = self
            .track_by_path(path)
            .ok_or_else(|| "Track is not in the library".to_string())?;
        let queue = match playlist_id {
            Some(ALL_ID) => self.tracks.iter().map(|track| track.id).collect(),
            Some(LIKED_ID) => self.liked_ids(),
            Some(playlist) => self
                .playlists
                .iter()
                .find(|item| item.id == playlist)
                .map(|item| item.track_ids.clone())
                .ok_or_else(|| "Playlist not found".to_string())?,
            None => {
                let playing = self.playing_playlist.clone();
                match playing.as_deref() {
                    Some(ALL_ID) => self.natural_ids(&LibraryView::All),
                    Some(LIKED_ID) => self.natural_ids(&LibraryView::Liked),
                    Some(playlist) => self
                        .playlists
                        .iter()
                        .find(|item| item.id == playlist)
                        .map(|item| {
                            if item.track_ids.contains(&id) {
                                item.track_ids.clone()
                            } else {
                                vec![id]
                            }
                        })
                        .unwrap_or_else(|| vec![id]),
                    None => vec![id],
                }
            }
        };
        let requested = playlist_id.map(str::to_string);
        self.play(id, queue);
        if let Some(playlist) = requested {
            if self.playing_playlist.as_deref() != Some(playlist.as_str()) {
                self.playing_playlist = Some(playlist);
                self.remember_playback(true);
            }
        }
        Ok(())
    }

    pub(crate) fn plugin_playlists(&self) -> Vec<crate::ui::plugins::model::PlaylistSummary> {
        use crate::ui::plugins::model::{PlaylistSummary, ALL_ID, LIKED_ID};

        let mut list = vec![
            PlaylistSummary {
                id: ALL_ID.to_string(),
                name: "All tracks".into(),
                track_count: self.tracks.len(),
            },
            PlaylistSummary {
                id: LIKED_ID.to_string(),
                name: "Liked".into(),
                track_count: self.liked_count(),
            },
        ];
        for playlist in &self.playlists {
            list.push(PlaylistSummary {
                id: playlist.id.clone(),
                name: playlist.name.clone(),
                track_count: playlist.track_ids.len(),
            });
        }
        list
    }

    pub(crate) fn plugin_playlist(
        &self,
        id: &str,
    ) -> Result<crate::ui::plugins::model::PlaylistDetail, String> {
        use crate::ui::plugins::model::{PlaylistDetail, ALL_ID, LIKED_ID};

        let (name, ids) = if id == ALL_ID {
            (
                "All tracks".to_string(),
                self.tracks
                    .iter()
                    .filter(|track| !self.cue_containers.contains(&track.id))
                    .map(|track| track.id)
                    .collect(),
            )
        } else if id == LIKED_ID {
            ("Liked".to_string(), self.liked_ids())
        } else {
            let playlist = self
                .playlists
                .iter()
                .find(|playlist| playlist.id == id)
                .ok_or_else(|| "Playlist not found".to_string())?;
            (playlist.name.clone(), playlist.track_ids.clone())
        };
        let tracks = ids
            .iter()
            .filter_map(|id| self.track(*id).map(plugin_track_info))
            .collect();
        Ok(PlaylistDetail {
            id: id.to_string(),
            name,
            tracks,
        })
    }

    pub(crate) fn plugin_tracks(&self, query: &str) -> Vec<crate::ui::plugins::model::TrackInfo> {
        let query = query.trim().to_lowercase();
        self.tracks
            .iter()
            .filter(|track| !self.cue_containers.contains(&track.id))
            .filter(|track| {
                if query.is_empty() {
                    return true;
                }
                track.title.to_lowercase().contains(&query)
                    || track.artist.to_lowercase().contains(&query)
                    || track.album.to_lowercase().contains(&query)
                    || track.path.to_lowercase().contains(&query)
            })
            .map(plugin_track_info)
            .collect()
    }

    pub(crate) fn plugin_select_playlist(&mut self, id: &str) -> Result<(), String> {
        use crate::ui::plugins::model::{is_virtual_playlist, ALL_ID, LIKED_ID};

        if id == ALL_ID || id == LIKED_ID {
            self.playing_playlist = None;
        } else if is_virtual_playlist(id) {
            return Err("Playlist not found".into());
        } else if !self.playlists.iter().any(|playlist| playlist.id == id) {
            return Err("Playlist not found".into());
        } else {
            self.playing_playlist = Some(id.to_string());
        }
        if self.current.is_some() {
            let ids = if id == ALL_ID {
                self.tracks.iter().map(|track| track.id).collect()
            } else if id == LIKED_ID {
                self.liked_ids()
            } else {
                self.playlists
                    .iter()
                    .find(|playlist| playlist.id == id)
                    .map(|playlist| playlist.track_ids.clone())
                    .unwrap_or_default()
            };
            self.adopt_queue(ids);
        }
        self.remember_playback(true);
        Ok(())
    }

    pub(crate) fn plugin_pause(&mut self) {
        if self.current.is_none() {
            return;
        }
        // The hardware button must pause even when the flag lagged the engine.
        if !self.playing {
            self.playing = true;
        }
        self.toggle_playback(Vec::new());
    }

    pub(crate) fn plugin_resume(&mut self) {
        if self.current.is_some() && !self.playing {
            self.toggle_playback(Vec::new());
        }
    }

    pub(crate) fn plugin_toggle(&mut self) {
        if self.current.is_some() {
            self.toggle_playback(Vec::new());
            return;
        }
        let ids = match self.playing_playlist.as_deref() {
            Some(crate::ui::plugins::model::ALL_ID) => self.natural_ids(&LibraryView::All),
            Some(crate::ui::plugins::model::LIKED_ID) => self.natural_ids(&LibraryView::Liked),
            Some(id) => self
                .playlists
                .iter()
                .find(|playlist| playlist.id == id)
                .map(|playlist| playlist.track_ids.clone())
                .unwrap_or_default(),
            None if matches!(self.view, LibraryView::Liked) => self.liked_ids(),
            None => self.tracks.iter().map(|track| track.id).collect(),
        };
        self.toggle_playback(ids);
    }

    pub(crate) fn plugin_toggle_shuffle(&mut self) -> bool {
        self.toggle_shuffle();
        self.shuffle
    }

    pub(crate) fn plugin_cycle_repeat(&mut self) -> String {
        self.cycle_repeat();
        self.repeat_label().to_string()
    }

    pub(crate) fn plugin_cover_bytes(
        &self,
        path: &str,
    ) -> Result<Option<(Vec<u8>, String)>, String> {
        let path = std::path::Path::new(path);
        if !path.is_file() {
            return Ok(None);
        }
        let bytes =
            std::fs::read(path).map_err(|error| format!("Failed to read cover: {error}"))?;
        Ok(Some((bytes, cover_mime(path))))
    }

    pub(crate) fn plugin_create_playlist(
        &mut self,
        name: &str,
    ) -> Result<crate::ui::plugins::model::PlaylistSummary, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Playlist name is empty".into());
        }
        self.insert_named_playlist(name)
    }

    pub(crate) fn plugin_ensure_playlist(
        &mut self,
        name: &str,
    ) -> Result<crate::ui::plugins::model::PlaylistSummary, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Playlist name is empty".into());
        }
        if let Some(playlist) = self
            .playlists
            .iter()
            .find(|playlist| playlist.name.eq_ignore_ascii_case(name))
        {
            return Ok(crate::ui::plugins::model::PlaylistSummary {
                id: playlist.id.clone(),
                name: playlist.name.clone(),
                track_count: playlist.track_ids.len(),
            });
        }
        self.insert_named_playlist(name)
    }

    pub(crate) fn plugin_rename_playlist(&mut self, id: &str, name: &str) -> Result<(), String> {
        self.reject_virtual(id)?;
        let name = name.trim();
        if name.is_empty() {
            return Err("Playlist name is empty".into());
        }
        if !self.playlists.iter().any(|playlist| playlist.id == id) {
            return Err("Playlist not found".into());
        }
        self.write_playlist_name(id, name)?;
        if let Some(playlist) = self.playlists.iter_mut().find(|playlist| playlist.id == id) {
            playlist.name = name.to_string();
        }
        Ok(())
    }

    pub(crate) fn plugin_delete_playlist(&mut self, id: &str) -> Result<(), String> {
        self.reject_virtual(id)?;
        if !self.playlists.iter().any(|playlist| playlist.id == id) {
            return Err("Playlist not found".into());
        }
        self.delete_playlist_row(id)?;
        self.playlists.retain(|playlist| playlist.id != id);
        if matches!(&self.view, LibraryView::Playlist(open) if open == id) {
            self.view = LibraryView::All;
        }
        if self.playing_playlist.as_deref() == Some(id) {
            self.playing_playlist = None;
            self.remember_playback(true);
        }
        self.rebuild_indexes();
        Ok(())
    }

    pub(crate) fn plugin_clear_playlist(&mut self, id: &str) -> Result<(), String> {
        self.reject_virtual(id)?;
        let Some(playlist) = self.playlists.iter().find(|playlist| playlist.id == id) else {
            return Err("Playlist not found".into());
        };
        let ids = playlist.track_ids.clone();
        if let Some(db) = &self.db {
            db.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [id])
                .map_err(|error| format!("Could not clear playlist: {error}"))?;
        }
        if let Some(playlist) = self.playlists.iter_mut().find(|playlist| playlist.id == id) {
            playlist.track_ids.clear();
        }
        if self.playing_playlist.as_deref() == Some(id) {
            self.drop_ids_from_queue(&ids);
            if self.current.is_some_and(|current| ids.contains(&current)) {
                self.stop_playback();
            }
        }
        self.rebuild_indexes();
        Ok(())
    }

    pub(crate) fn plugin_remove_tracks(
        &mut self,
        id: &str,
        paths: &[String],
    ) -> Result<usize, String> {
        self.reject_virtual(id)?;
        if !self.playlists.iter().any(|playlist| playlist.id == id) {
            return Err("Playlist not found".into());
        }
        let mut removed = 0usize;
        let mut gone = Vec::new();
        for path in paths {
            let Some(track) = self.track_by_path(path) else {
                continue;
            };
            let present = self
                .playlists
                .iter()
                .find(|playlist| playlist.id == id)
                .is_some_and(|playlist| playlist.track_ids.contains(&track));
            if !present {
                continue;
            }
            self.remove_from_playlist(id, track);
            gone.push(track);
            removed += 1;
        }
        if self.playing_playlist.as_deref() == Some(id) {
            self.drop_ids_from_queue(&gone);
            if self.current.is_some_and(|current| gone.contains(&current)) {
                self.stop_playback();
            }
        }
        Ok(removed)
    }

    pub(crate) fn plugin_delete_tracks(&mut self, paths: &[String]) -> Result<usize, String> {
        let ids: Vec<TrackId> = paths
            .iter()
            .filter_map(|path| self.track_by_path(path))
            .collect();
        if ids.is_empty() {
            return Ok(0);
        }
        if let Some(db) = &self.db {
            for id in &ids {
                db.execute(
                    "DELETE FROM playlist_tracks WHERE track_id = ?1",
                    [id.0 as i64],
                )
                .map_err(|error| format!("Could not delete track: {error}"))?;
                db.execute(
                    "DELETE FROM liked_tracks WHERE track_id = ?1",
                    [id.0 as i64],
                )
                .map_err(|error| format!("Could not delete track: {error}"))?;
                db.execute("DELETE FROM tracks WHERE id = ?1", [id.0 as i64])
                    .map_err(|error| format!("Could not delete track: {error}"))?;
            }
        }
        let current_gone = self.current.is_some_and(|current| ids.contains(&current));
        self.tracks.retain(|track| !ids.contains(&track.id));
        self.liked_order.retain(|id| !ids.contains(id));
        for playlist in &mut self.playlists {
            playlist.track_ids.retain(|id| !ids.contains(id));
        }
        self.queue.retain(|id| !ids.contains(id));
        self.shuffle_order.retain(|id| !ids.contains(id));
        if current_gone {
            self.stop_playback();
        }
        self.rebuild_indexes();
        Ok(ids.len())
    }

    pub(crate) fn plugin_set_liked(&mut self, path: &str, liked: bool) -> Result<(), String> {
        let id = self
            .track_by_path(path)
            .ok_or_else(|| "Track is not in the library".to_string())?;
        self.set_liked(id, liked);
        Ok(())
    }

    pub(crate) fn plugin_add_remote_track(
        &mut self,
        track: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let url = track
            .get("url")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
            .ok_or_else(|| "Remote track requires an http(s) URL".to_string())?;
        let title = track
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Untitled")
            .trim()
            .to_string();
        let artist = track
            .get("artist")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Unknown artist")
            .trim()
            .to_string();
        let album = track
            .get("album")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("SoundCloud")
            .trim()
            .to_string();
        let duration = track
            .get("durationSecs")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0);
        let liked = track
            .get("liked")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if let Some(existing) = self.track_by_path(url) {
            self.set_liked(existing, liked);
            return Ok(serde_json::json!({ "path": url, "id": existing.0 }));
        }
        let Some(db) = &self.db else {
            return Err("Library database is not open".into());
        };
        let key = crate::ui::paths::path_key(url);
        let id: i64 = db
            .query_row(
                "INSERT INTO tracks(root_id, rel_path, path_key, file_name, extension, size, title, artist, album, duration_secs, library_position)
                 VALUES (NULL, ?1, ?2, ?3, 'url', 0, ?4, ?5, ?6, ?7,
                         (SELECT COALESCE(MAX(library_position), -1) + 1 FROM tracks))
                 RETURNING id",
                rusqlite::params![url, key, title, title, artist, album, duration],
                |row| row.get(0),
            )
            .map_err(|error| format!("Could not save remote track: {error}"))?;
        let id = TrackId(u32::try_from(id).map_err(|_| "Remote track id is too large")?);
        self.tracks.push(Track {
            id,
            title,
            artist,
            album,
            duration,
            liked: false,
            path: url.to_string(),
            cover: None,
            lyrics: None,
            year: None,
            genre: String::new(),
            track_number: None,
            plays: 0,
        });
        self.rebuild_indexes();
        if liked {
            self.set_liked(id, true);
        }
        self.list_epoch = self.list_epoch.wrapping_add(1);
        Ok(serde_json::json!({ "path": url, "id": id.0 }))
    }

    pub(crate) fn plugin_import(
        &mut self,
        files: &[muzeeka::MusicFile],
        request: &crate::ui::plugins::ImportRequest,
    ) -> Result<serde_json::Value, String> {
        use crate::ui::import::{DropSource, ImportKind};

        if self.db.is_none() {
            return Err("Library database is not open".into());
        }
        if files.is_empty() {
            return Ok(serde_json::json!({
                "ok": true,
                "added": 0,
                "message": "No supported audio files found",
                "tracks": [],
            }));
        }
        let playlist_id = self.resolve_import_playlist(request)?;
        if request.clear {
            if let Some(id) = &playlist_id {
                self.plugin_clear_playlist(id)?;
            }
        }
        let before = playlist_id
            .as_ref()
            .and_then(|id| {
                self.playlists
                    .iter()
                    .find(|playlist| &playlist.id == id)
                    .map(|playlist| playlist.track_ids.len())
            })
            .unwrap_or(0);
        let sources: Vec<DropSource> = request
            .paths
            .iter()
            .map(|path| DropSource {
                path: path.clone(),
                is_dir: std::path::Path::new(path).is_dir(),
            })
            .collect();
        let kind = if let Some(id) = &playlist_id {
            let label = self
                .playlists
                .iter()
                .find(|playlist| &playlist.id == id)
                .map(|playlist| playlist.name.clone())
                .unwrap_or_else(|| "Playlist".into());
            ImportKind::Playlist {
                id: id.clone(),
                label,
                sources,
                at: None,
            }
        } else {
            ImportKind::Library { sources, at: None }
        };
        let report = self.import_dropped(files, &kind)?;
        let open_id = playlist_id.clone().or(report.open_id.clone());
        if request.open {
            if let Some(id) = &open_id {
                if self.playlists.iter().any(|playlist| &playlist.id == id) {
                    self.view = LibraryView::Playlist(id.clone());
                }
            }
        }
        let detail = open_id
            .as_deref()
            .and_then(|id| self.plugin_playlist(id).ok());
        let added = detail
            .as_ref()
            .map(|detail| detail.tracks.len().saturating_sub(before))
            .unwrap_or(0);
        Ok(serde_json::json!({
            "ok": true,
            "added": added,
            "message": report.toast,
            "playlistId": open_id,
            "playlist": detail,
        }))
    }

    fn resolve_import_playlist(
        &mut self,
        request: &crate::ui::plugins::ImportRequest,
    ) -> Result<Option<String>, String> {
        use crate::ui::plugins::model::is_virtual_playlist;

        if let Some(id) = &request.playlist_id {
            if is_virtual_playlist(id) {
                return Err("All tracks and Liked cannot be edited".into());
            }
            if !self.playlists.iter().any(|playlist| &playlist.id == id) {
                return Err("Playlist not found".into());
            }
            return Ok(Some(id.clone()));
        }
        if let Some(name) = &request.playlist_name {
            let summary = self.plugin_ensure_playlist(name)?;
            return Ok(Some(summary.id));
        }
        Ok(None)
    }

    fn insert_named_playlist(
        &mut self,
        name: &str,
    ) -> Result<crate::ui::plugins::model::PlaylistSummary, String> {
        let id = fresh_playlist_id(&self.playlists);
        self.insert_playlist(&id, name)?;
        self.playlists.push(Playlist {
            id: id.clone(),
            name: name.to_string(),
            track_ids: Vec::new(),
            cover: None,
            cover_path: None,
            mix_mode: false,
        });
        self.rebuild_indexes();
        Ok(crate::ui::plugins::model::PlaylistSummary {
            id,
            name: name.to_string(),
            track_count: 0,
        })
    }

    fn reject_virtual(&self, id: &str) -> Result<(), String> {
        if crate::ui::plugins::model::is_virtual_playlist(id) {
            Err("All tracks and Liked cannot be edited".into())
        } else {
            Ok(())
        }
    }

    fn plugin_playlist_name(&self, id: &str) -> Option<String> {
        use crate::ui::plugins::model::{ALL_ID, LIKED_ID};
        if id == ALL_ID {
            Some("All tracks".into())
        } else if id == LIKED_ID {
            Some("Liked".into())
        } else {
            self.playlists
                .iter()
                .find(|playlist| playlist.id == id)
                .map(|playlist| playlist.name.clone())
        }
    }

    fn liked_ids(&self) -> Vec<TrackId> {
        if self.liked_order.is_empty() {
            self.tracks
                .iter()
                .filter(|track| track.liked)
                .map(|track| track.id)
                .collect()
        } else {
            self.liked_order.clone()
        }
    }

    fn repeat_label(&self) -> &'static str {
        match self.repeat {
            RepeatMode::Off => "off",
            RepeatMode::All => "all",
            RepeatMode::One => "one",
        }
    }

    fn track_by_path(&self, path: &str) -> Option<TrackId> {
        let key = crate::ui::paths::path_key(path);
        self.tracks
            .iter()
            .find(|track| crate::ui::paths::path_key(&track.path) == key)
            .map(|track| track.id)
    }
}

fn plugin_track_info(track: &Track) -> crate::ui::plugins::model::TrackInfo {
    crate::ui::plugins::model::TrackInfo {
        path: track.path.clone(),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: if track.album.is_empty() {
            None
        } else {
            Some(track.album.clone())
        },
        duration_secs: if track.duration > 0.0 {
            Some(track.duration)
        } else {
            None
        },
        cover_url: track.cover.as_ref().map(|path| {
            format!(
                "/api/cover?path={}",
                urlencoding::encode(&path.to_string_lossy())
            )
        }),
    }
}

fn cover_mime(path: &std::path::Path) -> String {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        _ => "image/jpeg",
    }
    .to_string()
}

/// `__all__` and `__liked__` are queue markers, not rows in `playlists`.
fn view_of_playlist_id(id: &str) -> LibraryView {
    use crate::ui::plugins::model::{ALL_ID, LIKED_ID};
    if id == ALL_ID {
        LibraryView::All
    } else if id == LIKED_ID {
        LibraryView::Liked
    } else {
        LibraryView::Playlist(id.to_string())
    }
}

fn next_playlist_label(playlists: &[Playlist]) -> String {
    let mut index = playlists.len() + 1;
    loop {
        let name = format!("Playlist {index}");
        if !playlists
            .iter()
            .any(|playlist| playlist.name.eq_ignore_ascii_case(&name))
        {
            return name;
        }
        index += 1;
    }
}

fn fresh_playlist_id(playlists: &[Playlist]) -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    for n in 0..64 {
        let id = format!("pl-{millis:x}-{n:x}");
        if !playlists.iter().any(|playlist| playlist.id == id) {
            return id;
        }
    }
    format!("pl-{millis:x}-x")
}

/// Discord wants the larger file. The library index prefers the thumb.
fn cover_for_discord(path: &PathBuf) -> String {
    let text = path.to_string_lossy();
    let full = text.replacen("-thumb.", "-full.", 1);
    if full != text && PathBuf::from(&full).is_file() {
        return full;
    }
    text.into_owned()
}

impl Drop for Session {
    fn drop(&mut self) {
        self.remember_playback(true);
    }
}

fn next_placeholder_id(tracks: &[Track]) -> TrackId {
    static NEXT: AtomicU32 = AtomicU32::new(0xF000_0000);
    for _ in 0..64 {
        let id = TrackId(NEXT.fetch_add(1, Ordering::Relaxed));
        if tracks.iter().all(|track| track.id != id) {
            return id;
        }
    }
    TrackId(NEXT.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::catalog::{self, LoadedLibrary};
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn a_new_playlist_does_not_reuse_a_deleted_id() {
        let mut session = Session::preview();
        session.playlists = vec![Playlist {
            id: "playlist-2".into(),
            name: "Playlist 2".into(),
            track_ids: Vec::new(),
            cover: None,
            cover_path: None,
            mix_mode: false,
        }];
        session.create_playlist();
        assert_eq!(session.playlists.len(), 2);
        let created = session.playlists.last().unwrap();
        assert_ne!(created.id, "playlist-2");
        assert_ne!(created.name, "Playlist 2");
        assert_eq!(
            session
                .playlists
                .iter()
                .filter(|playlist| playlist.id == created.id)
                .count(),
            1
        );
    }

    #[test]
    fn download_spot_stays_in_the_open_playlist() {
        let mut session = Session::preview();
        session.tracks[5].path = r"D:\muz\downloads\quiet.mp3".into();
        session.view = LibraryView::Playlist("focus".into());
        let spot = session
            .spot_for_path(r"d:/muz/downloads/quiet.mp3")
            .expect("track");
        assert_eq!(spot.track_id, TrackId(5));
        assert_eq!(spot.view, LibraryView::Playlist("focus".into()));
        assert_eq!(spot.playlist_name, "Focus");

        session.view = LibraryView::Playlist("night".into());
        let here = session
            .spot_for_path(r"D:\muz\downloads\quiet.mp3")
            .expect("track");
        assert_eq!(here.view, LibraryView::Playlist("night".into()));

        session.tracks[0].path = r"D:\muz\downloads\glass.mp3".into();
        session.view = LibraryView::Playlist("focus".into());
        let away = session
            .spot_for_path(r"D:\muz\downloads\glass.mp3")
            .expect("track");
        assert_eq!(away.view, LibraryView::All);
        assert_eq!(away.playlist_name, "All tracks");
    }

    #[test]
    fn search_spot_prefers_a_playlist_over_all_tracks_and_play_starts_in_the_playlist() {
        let mut session = Session::preview();
        session.view = LibraryView::All;
        let spot = session.spot_for_track(TrackId(5)).expect("track");
        assert_eq!(spot.view, LibraryView::Playlist("night".into()));
        assert_eq!(spot.playlist_name, "Night Drive");

        session.view = LibraryView::Playlist("night".into());
        let here = session.spot_for_track(TrackId(5)).expect("track");
        assert_eq!(here.view, LibraryView::Playlist("night".into()));
        assert_eq!(here.playlist_name, "Night Drive");

        session.view = LibraryView::Playlist("focus".into());
        let missing = session.spot_for_track(TrackId(0)).expect("track");
        assert_eq!(missing.view, LibraryView::Playlist("night".into()));

        session.view = LibraryView::Liked;
        let liked = session.spot_for_track(TrackId(0)).expect("track");
        assert_eq!(liked.view, LibraryView::Liked);
        let not_liked = session.spot_for_track(TrackId(1)).expect("track");
        assert_eq!(not_liked.view, LibraryView::Playlist("night".into()));

        assert_eq!(
            session.playlists_to_flash(TrackId(5)),
            vec!["night".to_string(), "focus".to_string()]
        );
        assert!(session.playlists_to_flash(TrackId(0)).is_empty());

        session.view = LibraryView::All;
        session.play_track(TrackId(5), Some("focus"));
        assert_eq!(session.current, Some(TrackId(5)));
        assert!(session.playing);
        assert_eq!(session.queue, (4..12).map(TrackId).collect::<Vec<_>>());
        assert_eq!(session.playing_playlist.as_deref(), Some("focus"));
        assert!(matches!(session.view, LibraryView::All));
    }

    #[test]
    fn remaining_time_counts_down_with_a_minus() {
        assert_eq!(format_remaining(10.0, 105.2), "-1:35");
        assert_eq!(format_remaining(0.0, 3_723.0), "-1:02:03");
        assert_eq!(format_remaining(90.0, 30.0), "-0:00");
    }

    #[test]
    fn dropped_file_shows_in_the_list_before_the_scan() {
        let mut session = Session::preview();
        let before = session.tracks.len();
        session.stage_dropped_files(&[r"D:\Music\new song.mp3".into()], None, None);
        assert_eq!(session.tracks.len(), before + 1);
        assert_eq!(session.view, LibraryView::All);
        assert_eq!(session.tracks.last().unwrap().title, "new song");
        assert!(session.visible_indexes("").iter().any(|index| {
            session
                .track_by_index(*index)
                .is_some_and(|track| track.title == "new song")
        }));

        session.stage_dropped_files(&[r"D:\Music\new song.mp3".into()], Some("focus"), Some(0));
        assert_eq!(
            session
                .playlists
                .iter()
                .find(|playlist| playlist.id == "focus")
                .unwrap()
                .track_ids
                .first()
                .copied(),
            session
                .tracks
                .iter()
                .rev()
                .find(|track| track.title == "new song")
                .map(|track| track.id)
        );
        assert_eq!(session.tracks.len(), before + 1);
        assert_eq!(session.view, LibraryView::Playlist("focus".into()));
        let id = session.tracks.last().unwrap().id;
        let focus = session
            .playlists
            .iter()
            .find(|playlist| playlist.id == "focus")
            .unwrap();
        assert!(focus.track_ids.contains(&id));
    }

    #[test]
    fn search_filter_menu_lists_short_and_long_names() {
        let session = Session::preview();
        assert!(session.suggestions("").is_empty());
        assert!(session.suggestions("ada").is_empty());

        let labels: Vec<_> = session
            .suggestions("@")
            .into_iter()
            .map(|suggestion| suggestion.label.to_string())
            .collect();
        assert_eq!(
            labels,
            vec!["@a", "@t", "@p", "@artist", "@title", "@playlist"]
        );

        let partial: Vec<_> = session
            .suggestions("@p")
            .into_iter()
            .map(|suggestion| suggestion.label.to_string())
            .collect();
        assert_eq!(partial, vec!["@p", "@playlist"]);

        let named: Vec<_> = session
            .suggestions("@playlist=fo")
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect();
        assert_eq!(named, vec!["@playlist=Focus "]);

        assert_eq!(
            session
                .suggestions("@ti")
                .first()
                .map(|item| item.insert.as_str()),
            Some("@title ")
        );
        assert_eq!(
            session
                .suggestions("@")
                .first()
                .map(|item| item.insert.as_str()),
            Some("@a ")
        );
        assert_eq!(
            session
                .suggestions("night @playlist=fo")
                .first()
                .map(|item| item.insert.as_str()),
            Some("night @playlist=Focus ")
        );
        assert!(session.suggestions("@title desk").is_empty());
        assert_eq!(
            search_tab(&session, "@ti", 0),
            Some(SearchTab::Complete("@title ".into()))
        );
        assert_eq!(
            search_tab(&session, "@", 1),
            Some(SearchTab::Complete("@t ".into()))
        );
        assert_eq!(
            search_tab(&session, "@", 50),
            Some(SearchTab::Complete(
                session.suggestions("@").last().unwrap().insert.clone()
            ))
        );
        assert_eq!(
            search_tab(&session, "night @playlist=fo", 0),
            Some(SearchTab::Complete("night @playlist=Focus ".into()))
        );
        match search_tab(&session, "desk", 0) {
            Some(SearchTab::Reveal(id)) => {
                assert_eq!(session.track(id).unwrap().title, "Second Desk");
            }
            other => panic!("expected the first track, got {other:?}"),
        }
        let ids = session.search_ids("a");
        assert!(ids.len() > 1, "{}", ids.len());
        assert_eq!(
            search_tab(&session, "a", 1),
            Some(SearchTab::Reveal(ids[1]))
        );
        match search_tab(&session, "@title desk", 0) {
            Some(SearchTab::Reveal(id)) => {
                assert_eq!(session.track(id).unwrap().title, "Second Desk");
            }
            other => panic!("expected the first track, got {other:?}"),
        }
        assert_eq!(search_tab(&session, "", 0), None);
        assert_eq!(search_tab(&session, "https://youtu.be/abc", 0), None);
        assert_eq!(step_pick(0, 0, 1), None);
        assert_eq!(step_pick(4, 0, -1), Some(0));
        assert_eq!(step_pick(4, 0, 1), Some(1));
        assert_eq!(step_pick(4, 3, 1), Some(3));
        assert_eq!(step_pick(3, 9, -1), Some(1));
    }

    #[test]
    fn playlist_long_modifier_limits_tracks() {
        let session = Session::preview();
        let tracks = session.visible_tracks("@playlist=Focus");
        assert!(tracks.iter().any(|track| track.title == "Second Desk"));
        assert!(tracks.iter().all(|track| {
            session
                .playlists
                .iter()
                .find(|playlist| playlist.name == "Focus")
                .unwrap()
                .track_ids
                .contains(&track.id)
        }));
    }

    #[test]
    fn search_filters_by_artist_modifier() {
        let session = Session::preview();
        let tracks = session.visible_tracks("@artist ada");
        assert!(tracks.iter().all(|track| track.artist.contains("Ada")));
        assert_eq!(tracks.len(), 2);
    }

    #[test]
    fn liked_view_only_returns_liked_tracks() {
        let mut session = Session::preview();
        session.view = LibraryView::Liked;
        let tracks = session.visible_tracks("");
        assert!(tracks.iter().all(|track| track.liked));
        assert_eq!(tracks.len(), session.liked_count());
    }

    fn ids_of(session: &Session) -> Vec<u32> {
        session
            .visible_indexes("")
            .into_iter()
            .filter_map(|index| session.track_by_index(index).map(|track| track.id.0))
            .collect()
    }

    #[test]
    fn reordering_a_playlist_moves_the_row_and_clears_sort() {
        let mut session = Session::preview();
        session.view = LibraryView::Playlist("focus".into());
        session.sort = Some(Sort {
            column: SortColumn::Title,
            descending: false,
        });
        let before = ids_of(&session);
        let moved = TrackId(before[0]);
        assert!(session.reorder_view(&[moved], before.len()));
        assert!(session.sort.is_none());
        let after = ids_of(&session);
        assert_eq!(after.last().copied(), Some(moved.0));
        assert_eq!(after.len(), before.len());
        let focus = session
            .playlists
            .iter()
            .find(|playlist| playlist.id == "focus")
            .unwrap();
        assert_eq!(focus.track_ids.last().copied(), Some(moved));
    }

    #[test]
    fn reordering_all_tracks_leaves_a_cue_parent_in_its_slot() {
        let mut session = Session::preview();
        session.tracks[0].path = r"D:\Album\disc.flac".into();
        session.tracks[1].path = r"D:\Album\disc.flac#cue:1".into();
        session.rebuild_indexes();
        session.view = LibraryView::All;
        let parent = session.tracks[0].id;
        assert!(session.cue_containers.contains(&parent));
        let visible = ids_of(&session);
        let moved = TrackId(*visible.last().unwrap());
        assert!(session.reorder_view(&[moved], 0));
        assert_eq!(session.tracks[0].id, parent);
        assert_eq!(ids_of(&session).first().copied(), Some(moved.0));
    }

    #[test]
    fn reordering_liked_tracks_does_not_move_the_library() {
        let mut session = Session::preview();
        let library: Vec<u32> = session.tracks.iter().map(|track| track.id.0).collect();
        session.view = LibraryView::Liked;
        let liked = ids_of(&session);
        let moved = TrackId(liked[0]);
        assert!(session.reorder_view(&[moved], liked.len()));
        assert_eq!(
            session
                .tracks
                .iter()
                .map(|track| track.id.0)
                .collect::<Vec<_>>(),
            library
        );
        assert_eq!(ids_of(&session).last().copied(), Some(moved.0));
    }

    #[test]
    fn play_playlist_starts_at_the_first_track_until_shuffle_is_on() {
        let mut session = Session::preview();
        session.view = LibraryView::All;
        session.play_playlist("missing");
        assert!(session.current.is_none());
        session.play_playlist("focus");
        let focus: Vec<_> = (4..12).map(TrackId).collect();
        assert_eq!(session.queue, focus);
        assert_eq!(session.current, Some(TrackId(4)));
        assert!(session.playing);
        assert_eq!(session.playing_playlist.as_deref(), Some("focus"));
        assert!(matches!(session.view, LibraryView::All));

        session.shuffle = true;
        session.rng = 1;
        session.play_playlist("focus");
        assert_eq!(session.queue, focus);
        assert_eq!(session.current, Some(TrackId(5)));
        assert_eq!(session.playing_playlist.as_deref(), Some("focus"));
    }

    #[test]
    fn play_view_starts_all_tracks_and_liked_like_a_playlist() {
        use crate::ui::plugins::model::{ALL_ID, LIKED_ID};

        let mut session = Session::preview();
        session.view = LibraryView::Playlist("focus".into());
        session.play_view(&LibraryView::All);
        assert!(session.playing);
        assert_eq!(session.current, Some(TrackId(0)));
        assert_eq!(session.queue.len(), session.tracks.len());
        assert_eq!(session.playing_playlist.as_deref(), Some(ALL_ID));
        assert!(session.playing_source(&LibraryView::All));
        assert!(!session.playing_source(&LibraryView::Liked));
        assert!(!session.playing_source(&LibraryView::Playlist("focus".into())));
        assert!(matches!(&session.view, LibraryView::Playlist(id) if id == "focus"));

        session.shuffle = true;
        session.rng = 1;
        session.play_view(&LibraryView::All);
        assert_eq!(session.current, Some(TrackId(1)));
        assert_eq!(session.playing_playlist.as_deref(), Some(ALL_ID));

        session.shuffle = false;
        session.play_view(&LibraryView::Liked);
        assert_eq!(session.queue, session.liked_order);
        assert_eq!(session.current, Some(TrackId(0)));
        assert!(session.track(TrackId(0)).is_some_and(|track| track.liked));
        assert_eq!(session.playing_playlist.as_deref(), Some(LIKED_ID));
        assert!(session.playing_source(&LibraryView::Liked));
        assert!(!session.playing_source(&LibraryView::All));
        assert!(matches!(&session.view, LibraryView::Playlist(id) if id == "focus"));

        session.liked_order.clear();
        for track in &mut session.tracks {
            track.liked = false;
        }
        session.play_view(&LibraryView::Liked);
        assert_eq!(session.playing_playlist.as_deref(), Some(LIKED_ID));
        assert_eq!(session.current, Some(TrackId(0)));
    }

    #[test]
    fn reordering_the_playing_playlist_updates_the_queue_and_keeps_the_deck() {
        let mut session = Session::preview();
        session.view = LibraryView::Playlist("night".into());
        let queue = ids_of(&session)
            .into_iter()
            .map(TrackId)
            .collect::<Vec<_>>();
        session.play(queue[0], queue.clone());
        session.shuffle = true;
        session.rebuild_shuffle();
        let deck = session.shuffle_order.clone();
        let moved = queue[0];
        assert!(session.reorder_view(&[moved], queue.len()));
        assert_eq!(session.queue.first().copied(), Some(queue[1]));
        assert_eq!(session.queue.last().copied(), Some(moved));
        assert_eq!(session.shuffle_order, deck);
    }

    #[test]
    fn copying_tracks_leaves_the_source_playlist() {
        let mut session = Session::preview();
        let id = TrackId(0);
        assert_eq!(session.copy_tracks(&[id], "focus"), 1);
        assert_eq!(session.copy_tracks(&[id], "focus"), 0);
        assert!(session.playlists[0].track_ids.contains(&id));
        assert!(session.playlists[1].track_ids.contains(&id));
    }

    #[test]
    fn moving_tracks_out_of_a_playlist_removes_them_and_stops_the_open_one() {
        let mut session = Session::preview();
        session.view = LibraryView::Playlist("night".into());
        let queue = ids_of(&session)
            .into_iter()
            .map(TrackId)
            .collect::<Vec<_>>();
        session.play(queue[0], queue.clone());
        let moved = queue[0];
        assert_eq!(
            session.move_tracks(&[moved], "focus", &session.view.clone()),
            1
        );
        assert!(!session.playlists[0].track_ids.contains(&moved));
        assert!(session.playlists[1].track_ids.contains(&moved));
        assert!(session.current.is_none());
        assert!(!session.playing);
    }

    #[test]
    fn moving_from_liked_unlikes_and_moving_from_all_leaves_only_the_target() {
        let mut session = Session::preview();
        let id = session.tracks.iter().find(|track| track.liked).unwrap().id;
        session.view = LibraryView::Liked;
        assert_eq!(session.move_tracks(&[id], "focus", &LibraryView::Liked), 1);
        assert!(!session.track(id).unwrap().liked);
        assert!(session.playlists[1].track_ids.contains(&id));

        session.view = LibraryView::All;
        let shared = TrackId(4);
        assert!(session.playlists[0].track_ids.contains(&shared));
        assert!(session.playlists[1].track_ids.contains(&shared));
        assert_eq!(
            session.move_tracks(&[shared], "focus", &LibraryView::All),
            1
        );
        assert!(!session.playlists[0].track_ids.contains(&shared));
        assert!(session.playlists[1].track_ids.contains(&shared));
    }

    #[test]
    fn reordering_playlists_is_a_permutation() {
        let mut session = Session::preview();
        let ids: Vec<String> = session
            .playlists
            .iter()
            .map(|playlist| playlist.id.clone())
            .collect();
        assert!(session.reorder_playlists(&[ids[0].clone()], ids.len()));
        assert_eq!(session.playlists.last().unwrap().id, ids[0]);
        assert_eq!(session.playlists.len(), ids.len());
        assert!(!session.reorder_playlists(&[ids[0].clone()], ids.len()));
    }

    fn search_titles(session: &Session, query: &str) -> Vec<String> {
        session
            .search_ids(query)
            .into_iter()
            .filter_map(|id| session.track(id).map(|track| track.title.clone()))
            .collect()
    }

    #[test]
    fn search_tracks_ignore_the_open_view() {
        let mut session = Session::preview();
        session.view = LibraryView::Liked;
        let titles = search_titles(&session, "harbor");
        assert!(titles.iter().any(|title| title == "Harbor Loop"));
        assert!(session.visible_tracks("").iter().all(|track| track.liked));
    }

    #[test]
    fn search_tracks_need_text() {
        let session = Session::preview();
        assert!(session.search_ids("@artist").is_empty());
        assert!(session.search_ids("@").is_empty());
        assert!(!has_search_text("@"));
        assert!(session.search_ids("@p=Focus").is_empty());
        assert!(session.search_ids("https://youtu.be/abc").is_empty());
        assert!(search_titles(&session, "@title desk")
            .iter()
            .any(|title| title == "Second Desk"));
        assert_eq!(
            search_titles(&session, "@title desk @p=Focus"),
            vec!["Second Desk".to_string()]
        );
    }

    #[test]
    fn describe_search_names_field_and_scope() {
        assert_eq!(describe_search("ada"), "title or artist · all playlists");
        assert_eq!(describe_search("@artist ada"), "artist · all playlists");
        assert_eq!(
            describe_search("@title desk @p=Focus"),
            "title · in \"Focus\""
        );
    }

    #[test]
    fn playlist_filter_limits_tracks() {
        let session = Session::preview();
        let tracks = session.visible_tracks("@p=Focus");
        assert!(tracks.iter().any(|track| track.title == "Second Desk"));
        assert!(tracks.iter().all(|track| {
            session
                .playlists
                .iter()
                .find(|playlist| playlist.name == "Focus")
                .unwrap()
                .track_ids
                .contains(&track.id)
        }));
    }

    #[test]
    fn volume_hud_shows_on_any_change_and_expires() {
        let mut session = Session::preview();
        assert!(!session.volume_hud_visible());
        session.set_volume(0.3);
        assert!(session.volume_hud_visible());
        assert!(session.tick(0.1));
        session.volume_hud_until = Some(Instant::now() - Duration::from_secs(1));
        assert!(!session.volume_hud_visible());
        assert!(session.tick(0.1));
        assert!(!session.tick(0.1));
        session.toggle_mute();
        assert!(session.volume_hud_visible());
    }

    #[test]
    fn alt_wheel_changes_volume_by_one_percent() {
        assert_eq!(volume_wheel_step(3.0), Some(0.01));
        assert_eq!(volume_wheel_step(-0.5), Some(-0.01));
        assert_eq!(volume_wheel_step(0.0), None);
        let mut session = Session::preview();
        session.set_volume(0.5);
        session.set_volume(session.volume + volume_wheel_step(1.0).unwrap());
        assert!((session.volume - 0.51).abs() < 1e-5);
        session.set_volume(1.0);
        session.set_volume(session.volume + 0.01);
        assert!((session.volume - 1.0).abs() < 1e-5);
        session.set_volume(-0.2);
        assert_eq!(session.volume, 0.0);
    }

    #[test]
    fn wheel_seek_steps_five_seconds_and_clamps() {
        let mut session = Session::preview();
        session.play(TrackId(0), vec![TrackId(0)]);
        session.position = 10.0;
        session.seek_by(5.0);
        assert!((session.position - 15.0).abs() < 0.001);
        session.seek_by(-5.0);
        assert!((session.position - 10.0).abs() < 0.001);
        session.seek_by(-100.0);
        assert_eq!(session.position, 0.0);
        session.position = 210.0;
        session.seek_by(5.0);
        assert!((session.position - 214.0).abs() < 0.001);
    }

    #[test]
    fn playback_advances_and_wraps_when_repeat_all() {
        let mut session = Session::preview();
        let queue = vec![TrackId(0), TrackId(1)];
        session.repeat = RepeatMode::All;
        session.play(TrackId(0), queue);
        session.position = 213.5;
        assert!(session.tick(1.0));
        assert_eq!(session.current, Some(TrackId(1)));
        assert!(session.playing);
    }

    #[test]
    fn playlist_menu_edits_the_open_library() {
        let mut session = Session::preview();
        let added = session.add_to_playlist("focus", TrackId(0));
        assert!(added);
        assert!(!session.add_to_playlist("focus", TrackId(0)));
        let focus = session
            .playlists
            .iter()
            .find(|playlist| playlist.id == "focus")
            .unwrap();
        assert!(focus.track_ids.contains(&TrackId(0)));

        session.rename_playlist("night", "  Late  ");
        assert_eq!(
            session
                .playlists
                .iter()
                .find(|playlist| playlist.id == "night")
                .unwrap()
                .name,
            "Late"
        );
        session.rename_playlist("night", "   ");
        assert_eq!(
            session
                .playlists
                .iter()
                .find(|playlist| playlist.id == "night")
                .unwrap()
                .name,
            "Late"
        );

        session.set_mix_mode("night", true);
        assert!(
            session
                .playlists
                .iter()
                .find(|playlist| playlist.id == "night")
                .unwrap()
                .mix_mode
        );

        session.view = LibraryView::Playlist("focus".into());
        session.remove_from_playlist("night", TrackId(0));
        assert!(!session
            .playlists
            .iter()
            .find(|playlist| playlist.id == "night")
            .unwrap()
            .track_ids
            .contains(&TrackId(0)));
        session.delete_playlist("focus");
        assert!(session
            .playlists
            .iter()
            .all(|playlist| playlist.id != "focus"));
        assert_eq!(session.view, LibraryView::All);
    }

    #[test]
    fn stopped_at_zero_counts_as_the_end_only_after_the_song_was_heard() {
        assert!(playback_reached_end(200.0, 0.0, 200.5));
        assert!(playback_reached_end(200.2, 200.3, 200.5));
        assert!(!playback_reached_end(20.0, 0.0, 200.0));
        assert!(!playback_reached_end(0.0, 0.0, 200.0));
        assert!(!playback_reached_end(10.0, 10.0, 0.0));
    }

    #[test]
    fn shuffle_and_repeat_rebuild_the_upcoming_tracks() {
        let mut session = Session::preview();
        let queue: Vec<_> = (0..6).map(TrackId).collect();
        session.play(TrackId(2), queue);
        session.toggle_shuffle();
        assert!(session.shuffle);
        assert_eq!(session.order_mode, OrderMode::Shuffle);
        let upcoming = session.upcoming_ids(TrackId(2));
        assert_eq!(upcoming[0], TrackId(2));
        assert!(upcoming.len() > 1);
        session.next();
        assert_eq!(session.current, Some(upcoming[1]));
        assert!(session.playing);

        session.cycle_repeat();
        assert_eq!(session.repeat, RepeatMode::All);
        session.cycle_repeat();
        assert_eq!(session.repeat, RepeatMode::One);
        assert_eq!(
            session.upcoming_ids(session.current.unwrap()),
            vec![session.current.unwrap()]
        );

        session.cycle_repeat();
        assert_eq!(session.repeat, RepeatMode::Off);
        session.set_order_mode(OrderMode::Random);
        assert!(session.shuffle);
        assert_eq!(session.order_mode, OrderMode::Random);
        session.toggle_shuffle();
        assert!(!session.shuffle);
        assert_eq!(session.order_mode, OrderMode::Random);
        assert_eq!(
            session.upcoming_ids(TrackId(2)),
            vec![TrackId(2), TrackId(3), TrackId(4), TrackId(5)]
        );
    }

    #[test]
    fn closing_the_session_remembers_the_open_track() {
        let path = std::env::temp_dir().join(format!(
            "muzeeka-playback-{}-session.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE app_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                active_playlist_id TEXT,
                current_file TEXT,
                volume REAL,
                shuffle_enabled INTEGER NOT NULL DEFAULT 0,
                repeat_mode TEXT NOT NULL DEFAULT 'off'
            );",
        )
        .unwrap();

        let tracks = vec![
            Track {
                id: TrackId(3),
                title: "Street".into(),
                artist: "Playaz".into(),
                album: "Remix".into(),
                duration: 180.0,
                liked: false,
                path: r"Z:\Music\Street.mp3".into(),
                cover: None,
                lyrics: None,
                year: None,
                genre: String::new(),
                track_number: None,
                plays: 0,
            },
            Track {
                id: TrackId(4),
                title: "Next".into(),
                artist: "Playaz".into(),
                album: "Remix".into(),
                duration: 120.0,
                liked: false,
                path: r"Z:\Music\Next.mp3".into(),
                cover: None,
                lyrics: None,
                year: None,
                genre: String::new(),
                track_number: None,
                plays: 0,
            },
        ];
        let playlists = vec![Playlist {
            id: "mix".into(),
            name: "Mix".into(),
            track_ids: vec![TrackId(3), TrackId(4)],
            cover: None,
            cover_path: None,
            mix_mode: false,
        }];
        let mut session = Session::from_library(LoadedLibrary {
            tracks: tracks.clone(),
            playlists: playlists.clone(),
            view: LibraryView::Playlist("mix".into()),
            current: None,
            position: 0.0,
            volume: 0.5,
            shuffle: false,
            repeat: RepeatMode::Off,
            playing_playlist_id: None,
            was_playing: false,
            db,
        });
        session.play(TrackId(3), vec![TrackId(3), TrackId(4)]);
        session.position = 40.0;
        drop(session);

        let db = Connection::open(&path).unwrap();
        let stored = catalog::load_state(&db).unwrap();
        assert_eq!(stored.current_file.as_deref(), Some(r"Z:\Music\Street.mp3"));
        assert!((stored.position - 40.0).abs() < 1e-6);
        assert!(stored.was_playing);
        assert_eq!(stored.active_playlist_id.as_deref(), Some("mix"));
        assert_eq!(stored.playing_playlist_id.as_deref(), Some("mix"));
        assert!((stored.volume - 0.5).abs() < 1e-3);

        let current = tracks
            .iter()
            .find(|track| stored.current_file.as_deref() == Some(track.path.as_str()))
            .map(|track| track.id);
        let restored = Session::from_library(LoadedLibrary {
            tracks,
            playlists,
            view: LibraryView::Playlist(stored.active_playlist_id.clone().unwrap()),
            current,
            position: stored.position,
            volume: stored.volume,
            shuffle: stored.shuffle,
            repeat: stored.repeat,
            playing_playlist_id: stored.playing_playlist_id.clone(),
            was_playing: stored.was_playing,
            db,
        });
        assert_eq!(restored.current, Some(TrackId(3)));
        assert!((restored.position - 40.0).abs() < 1e-6);
        assert!(restored.playing);
        assert_eq!(restored.queue, vec![TrackId(3), TrackId(4)]);
        drop(restored);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn window_title_uses_artist_and_track() {
        assert_eq!(
            format_window_title("Playaz", "Street"),
            "Playaz - Street | muzeeka"
        );
        assert_eq!(format_window_title("", "Street"), "Street | muzeeka");
        assert_eq!(format_window_title("Playaz", "  "), "Playaz | muzeeka");
        assert_eq!(format_window_title("  ", ""), "muzeeka");
    }

    #[test]
    fn playback_error_replaces_itself_and_expires() {
        let mut session = Session::preview();
        session.note_playback_error("no decoder".into());
        session.note_playback_error("still closed".into());
        assert_eq!(session.playback_error.as_deref(), Some("still closed"));
        assert!(session.playback_error.is_some());
        session.playback_error_until = Some(Instant::now() - Duration::from_secs(1));
        assert!(session.tick(0.1));
        assert!(session.playback_error.is_none());
    }

    #[test]
    fn cue_parent_stays_out_of_search_and_the_split_keeps_its_cover() {
        let cover = std::path::PathBuf::from(r"C:\covers\c-0123456789abcdef-thumb.webp");
        let mut session = Session::empty();
        session.tracks = vec![
            Track {
                id: TrackId(1),
                title: "Full Show".into(),
                artist: "Band".into(),
                album: "Live".into(),
                duration: 3000.0,
                liked: false,
                path: r"Z:\Music\live.flac".into(),
                cover: Some(cover.clone()),
                lyrics: None,
                year: None,
                genre: String::new(),
                track_number: None,
                plays: 0,
            },
            Track {
                id: TrackId(2),
                title: "Intro".into(),
                artist: "Band".into(),
                album: "Live".into(),
                duration: 120.0,
                liked: false,
                path: r"Z:\Music\live.flac#cue:1".into(),
                cover: None,
                lyrics: None,
                year: None,
                genre: String::new(),
                track_number: None,
                plays: 0,
            },
            Track {
                id: TrackId(3),
                title: "Verse".into(),
                artist: "Band".into(),
                album: "Live".into(),
                duration: 180.0,
                liked: false,
                path: r"Z:\Music\live.flac#cue:2".into(),
                cover: None,
                lyrics: None,
                year: None,
                genre: String::new(),
                track_number: None,
                plays: 0,
            },
        ];
        session.playlists = vec![Playlist {
            id: "show".into(),
            name: "Show".into(),
            track_ids: vec![TrackId(1), TrackId(2)],
            cover: None,
            cover_path: None,
            mix_mode: false,
        }];
        session.rebuild_indexes();
        assert_eq!(session.tracks[1].cover, Some(cover.clone()));
        assert_eq!(session.tracks[2].cover, Some(cover));
        let hits = session.search_ids("live");
        assert_eq!(hits, vec![TrackId(2), TrackId(3)]);
        assert!(session
            .visible_indexes("")
            .iter()
            .all(|index| { session.tracks[*index].id != TrackId(1) }));
        session.view = LibraryView::Playlist("show".into());
        let in_playlist = session.visible_indexes("");
        assert!(in_playlist
            .iter()
            .any(|index| session.tracks[*index].id == TrackId(1)));
    }

    #[test]
    fn shuffle_walks_every_track_once_then_stops_and_wraps_on_repeat_all() {
        let mut session = Session::preview();
        let queue: Vec<_> = (0..5).map(TrackId).collect();
        session.play(TrackId(0), queue.clone());
        session.repeat = RepeatMode::Off;
        session.toggle_shuffle();
        let order = session.shuffle_order.clone();
        assert_eq!(order.first().copied(), Some(TrackId(0)));
        assert_eq!(order.len(), 5);
        let mut sorted = order.clone();
        sorted.sort_by_key(|id| id.0);
        assert_eq!(sorted, queue);
        assert_ne!(order, queue);

        session.position = 0.0;
        session.next();
        assert_eq!(session.current, Some(order[1]));
        session.position = 0.0;
        session.prev();
        assert_eq!(session.current, Some(order[0]));
        assert!(session.playing);

        for id in order.iter().skip(1).copied() {
            session.position = 0.0;
            session.next();
            assert_eq!(session.current, Some(id));
            assert!(session.playing);
        }
        session.position = 0.0;
        session.next();
        assert!(!session.playing);
        assert_eq!(session.current, order.last().copied());

        session.repeat = RepeatMode::All;
        session.next();
        assert_eq!(session.current, Some(order[0]));
        assert!(session.playing);
        session.position = 0.0;
        session.prev();
        assert_eq!(session.current, Some(order[0]));
        assert!(!session.playing);

        session.position = 0.0;
        let (has_prev, has_next) = session.can_navigate();
        assert!(!has_prev);
        assert!(has_next);

        session.play(TrackId(2), queue);
        session.repeat = RepeatMode::One;
        session.next();
        assert_eq!(session.current, Some(TrackId(2)));
        assert!(session.playing);
        assert!(session.taskbar_flags().3 || session.repeat == RepeatMode::One);
    }

    #[test]
    fn shuffle_keeps_its_deck_until_the_playlist_changes() {
        let mut session = Session::preview();
        let queue: Vec<_> = (0..5).map(TrackId).collect();
        session.play(TrackId(0), queue.clone());
        session.toggle_shuffle();
        let order = session.shuffle_order.clone();
        assert_eq!(order.first().copied(), Some(TrackId(0)));

        session.play(TrackId(3), queue.clone());
        assert_eq!(session.shuffle_order, order);
        assert_eq!(session.current, Some(TrackId(3)));
        session.repeat = RepeatMode::All;
        session.position = 0.0;
        session.next();
        let after = order.iter().position(|id| *id == TrackId(3)).unwrap() + 1;
        let expected = if after < order.len() {
            order[after]
        } else {
            order[0]
        };
        assert_eq!(session.current, Some(expected));

        session.repeat = RepeatMode::Off;
        let other = vec![TrackId(6), TrackId(7), TrackId(8), TrackId(9)];
        session.play(TrackId(8), other.clone());
        assert_eq!(session.shuffle_order.first().copied(), Some(TrackId(8)));
        assert_eq!(session.shuffle_order.len(), other.len());
        let mut sorted = session.shuffle_order.clone();
        sorted.sort_by_key(|id| id.0);
        assert_eq!(sorted, other);
        assert_ne!(session.shuffle_order, order);
    }

    #[test]
    fn shuffle_random_picks_without_a_deck() {
        let mut session = Session::preview();
        let queue: Vec<_> = (0..4).map(TrackId).collect();
        session.play(TrackId(0), queue.clone());
        session.toggle_shuffle();
        session.set_order_mode(OrderMode::Random);
        assert!(session.shuffle);
        assert_eq!(session.order_mode, OrderMode::Random);
        assert!(session.shuffle_order.is_empty());
        assert_eq!(session.upcoming_ids(TrackId(0)), vec![TrackId(0)]);

        session.position = 30.0;
        session.prev();
        assert_ne!(session.current, Some(TrackId(0)));
        assert_eq!(session.position, 0.0);
        assert!(queue.contains(&session.current.unwrap()));

        let mut seen = std::collections::HashSet::new();
        seen.insert(session.current.unwrap());
        for _ in 0..12 {
            let before = session.current.unwrap();
            session.position = 0.0;
            session.next();
            let now = session.current.unwrap();
            assert_ne!(now, before);
            assert!(queue.contains(&now));
            seen.insert(now);
        }
        assert!(seen.len() > 2, "random keeps visiting the queue");
        assert!(session.shuffle_order.is_empty());

        session.repeat = RepeatMode::One;
        let held = session.current;
        session.next();
        assert_eq!(session.current, held);

        assert_eq!(OrderMode::from_setting(Some("random")), OrderMode::Random);
        assert_eq!(OrderMode::from_setting(Some("smart")), OrderMode::Shuffle);
        assert_eq!(OrderMode::from_setting(Some("shuffle")), OrderMode::Shuffle);
        assert_eq!(OrderMode::from_setting(None), OrderMode::Shuffle);
    }

    #[test]
    fn plugin_can_build_and_edit_a_playlist() {
        let mut session = Session::preview();
        session.tracks[0].path = r"C:\Games\Ost\menu.flac".into();
        session.tracks[1].path = r"C:\Games\Ost\boss.flac".into();
        session.rebuild_indexes();

        let created = session.plugin_ensure_playlist("Celeste").unwrap();
        let again = session.plugin_ensure_playlist("celeste").unwrap();
        assert_eq!(created.id, again.id);

        session.add_to_playlist(&created.id, TrackId(0));
        session.add_to_playlist(&created.id, TrackId(1));
        let view = session.plugin_playlist(&created.id).unwrap();
        assert_eq!(view.tracks.len(), 2);
        assert_eq!(view.tracks[0].path, r"C:\Games\Ost\menu.flac");

        let removed = session
            .plugin_remove_tracks(&created.id, &[r"C:\Games\Ost\boss.flac".into()])
            .unwrap();
        assert_eq!(removed, 1);
        assert_eq!(
            session.plugin_playlist(&created.id).unwrap().tracks.len(),
            1
        );

        session.plugin_clear_playlist(&created.id).unwrap();
        assert!(session
            .plugin_playlist(&created.id)
            .unwrap()
            .tracks
            .is_empty());

        session
            .plugin_rename_playlist(&created.id, "Celeste OST")
            .unwrap();
        assert_eq!(
            session.plugin_playlist(&created.id).unwrap().name,
            "Celeste OST"
        );

        let deleted = session
            .plugin_delete_tracks(&[r"C:\Games\Ost\menu.flac".into()])
            .unwrap();
        assert_eq!(deleted, 1);
        assert!(session.track_by_path(r"C:\Games\Ost\menu.flac").is_none());
        assert!(session.tracks.iter().any(|track| track.id == TrackId(1)));

        session.plugin_delete_playlist(&created.id).unwrap();
        assert!(session.plugin_playlist(&created.id).is_err());
        assert!(session.plugin_clear_playlist("__all__").is_err());
    }

    #[test]
    fn a_plugin_page_keeps_its_blocks_and_events() {
        let mut session = Session::preview();
        session
            .plugin_register_page("user.panel", sample_page(false))
            .unwrap();
        assert!(session
            .plugin_register_page("user.other", sample_page(false))
            .is_err());

        session
            .plugin_update_page(
                "user.panel",
                PageUpdate {
                    id: "panel".into(),
                    name: None,
                    icon_svg: None,
                    blocks: Some(vec![
                        PageBlock::Button {
                            id: "scan".into(),
                            label: "Scan".into(),
                        },
                        PageBlock::Toggle {
                            id: "invert".into(),
                            label: "Invert".into(),
                            on: false,
                        },
                    ]),
                },
            )
            .unwrap();

        assert!(session.plugin_open_page("user.other", "panel").is_err());
        session.plugin_open_page("user.panel", "panel").unwrap();
        assert!(matches!(&session.view, LibraryView::PluginPage(id) if id == "panel"));

        session.plugin_page_activate("panel", "scan");
        session.plugin_page_toggle("panel", "invert");
        let toggle = session
            .plugin_page("panel")
            .unwrap()
            .blocks
            .iter()
            .find_map(|block| match block {
                PageBlock::Toggle { on, .. } => Some(*on),
                _ => None,
            });
        assert_eq!(toggle, Some(true));
        assert!(session.plugin_take_page_events("user.other").is_empty());
        let events = session.plugin_take_page_events("user.panel");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, PageEventKind::Click);
        assert_eq!(events[1].kind, PageEventKind::Toggle(true));

        session.plugin_drop_pages("user.panel");
        assert!(session.plugin_pages.is_empty());
        assert!(matches!(session.view, LibraryView::All));
    }

    #[test]
    fn a_button_inside_a_div_still_sends_a_click() {
        let mut session = Session::preview();
        session
            .plugin_register_page(
                "user.panel",
                PageRegistration {
                    id: "panel".into(),
                    name: "Panel".into(),
                    icon_svg: Vec::new(),
                    open: false,
                    blocks: vec![PageBlock::Div(PageFrame {
                        axis: PageAxis::Row,
                        align: PageAlign::Center,
                        justify: PageJustify::Start,
                        fill: PageFill::None,
                        gap: 8,
                        pad: 0,
                        radius: 0,
                        grow: false,
                        wrap: false,
                        scroll: PageScroll::None,
                        width: None,
                        height: None,
                        children: vec![PageBlock::Button {
                            id: "play".into(),
                            label: "Play".into(),
                        }],
                    })],
                },
            )
            .unwrap();
        session.plugin_page_activate("panel", "play");
        let events = session.plugin_take_page_events("user.panel");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].control_id, "play");
    }

    #[test]
    fn a_restored_page_closes_when_nobody_registered_it() {
        let mut session = Session::preview();
        session.view = LibraryView::PluginPage("missing".into());
        session.leave_unregistered_plugin_page();
        assert!(matches!(session.view, LibraryView::All));
    }

    fn sample_page(open: bool) -> PageRegistration {
        PageRegistration {
            id: "panel".into(),
            name: "Panel".into(),
            icon_svg: b"<svg/>".to_vec(),
            blocks: vec![PageBlock::Heading("Hello".into())],
            open,
        }
    }
}
