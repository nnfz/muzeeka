use std::sync::Arc;
use std::time::Duration;

use gpui::{
    deferred, div, linear_color_stop, linear_gradient, prelude::*, px, size, svg, uniform_list,
    Animation, AnimationExt, AnyElement, ColorExt, Context, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, Rgba, SharedString, Styled,
};

use crate::ui::components::LikeButton;
use crate::ui::cover::cover_art;
use crate::ui::icons::{self, icon, icon_scaled};
use crate::ui::main_window::MainWindow;
use crate::ui::session::{self, SortColumn, Track, TrackId};
use crate::ui::theme;

const COL_INDEX: f32 = 36.;
pub(crate) const COL_ALBUM: f32 = 180.;
const COL_ARTIST: f32 = 150.;
const COL_GENRE: f32 = 120.;
const COL_YEAR: f32 = 52.;
const COL_NUMBER: f32 = 44.;
const COL_PLAYS: f32 = 56.;
const COL_FORMAT: f32 = 64.;
const COL_FILE: f32 = 160.;
const COL_TIME: f32 = 44.;
const COL_GAP: f32 = 6.;
const INDEX_GAP: f32 = 2.;
const LIKE_SLOT: f32 = 22.;
const ALBUM_MIN: f32 = 80.;
const ALBUM_MAX: f32 = 480.;
const SIDE_PAD: f32 = 6.;
const TRACK_ROW_H: f32 = 52.;
const TRACK_LIST_PAD: f32 = 6.;
const TRACK_END_PAD: f32 = 12.;

/// A track-list column. The bit set below decides which of these are drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListColumn {
    Index,
    Title,
    Artist,
    Album,
    Genre,
    Year,
    Number,
    Plays,
    Format,
    File,
    Like,
    Time,
}

impl ListColumn {
    pub(crate) const ORDER: [Self; 12] = [
        Self::Index,
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::Genre,
        Self::Year,
        Self::Number,
        Self::Plays,
        Self::Format,
        Self::File,
        Self::Like,
        Self::Time,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Index => "index",
            Self::Title => "title",
            Self::Artist => "artist",
            Self::Album => "album",
            Self::Genre => "genre",
            Self::Year => "year",
            Self::Number => "number",
            Self::Plays => "plays",
            Self::Format => "format",
            Self::File => "file",
            Self::Like => "like",
            Self::Time => "time",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Index => "#",
            Self::Title => "Title",
            Self::Artist => "Artist",
            Self::Album => "Album",
            Self::Genre => "Genre",
            Self::Year => "Year",
            Self::Number => "No.",
            Self::Plays => "Plays",
            Self::Format => "Format",
            Self::File => "File",
            Self::Like => "Like",
            Self::Time => "Time",
        }
    }

    fn bit(self) -> u16 {
        match self {
            Self::Index => 1 << 0,
            Self::Title => 1 << 1,
            Self::Artist => 1 << 2,
            Self::Album => 1 << 3,
            Self::Genre => 1 << 4,
            Self::Year => 1 << 5,
            Self::Number => 1 << 6,
            Self::Plays => 1 << 7,
            Self::Format => 1 << 8,
            Self::File => 1 << 9,
            Self::Like => 1 << 11,
            Self::Time => 1 << 10,
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Index => COL_INDEX,
            Self::Title => 0.,
            Self::Artist => COL_ARTIST,
            Self::Album => 0.,
            Self::Genre => COL_GENRE,
            Self::Year => COL_YEAR,
            Self::Number => COL_NUMBER,
            Self::Plays => COL_PLAYS,
            Self::Format => COL_FORMAT,
            Self::File => COL_FILE,
            Self::Like => LIKE_SLOT,
            Self::Time => COL_TIME,
        }
    }

    fn align_end(self) -> bool {
        matches!(self, Self::Year | Self::Number | Self::Plays)
    }
}

/// Which columns the track list draws. Stored in `settings.json` as `track_columns`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrackColumns(u16);

impl TrackColumns {
    pub(crate) fn standard() -> Self {
        Self(
            ListColumn::Index.bit()
                | ListColumn::Title.bit()
                | ListColumn::Album.bit()
                | ListColumn::Like.bit()
                | ListColumn::Time.bit(),
        )
    }

    pub(crate) fn on(self, column: ListColumn) -> bool {
        self.0 & column.bit() != 0
    }

    /// Turns a column on or off. The last visible column stays, so the row is never blank.
    pub(crate) fn toggle(self, column: ListColumn) -> Self {
        let bit = column.bit();
        if self.0 & bit != 0 {
            if self.0.count_ones() <= 1 {
                return self;
            }
            Self(self.0 & !bit)
        } else {
            Self(self.0 | bit)
        }
    }

    pub(crate) fn encode(self) -> String {
        ListColumn::ORDER
            .into_iter()
            .filter(|column| self.on(*column))
            .map(ListColumn::key)
            .collect::<Vec<_>>()
            .join(",")
    }

    pub(crate) fn decode(stored: Option<&str>) -> Self {
        let Some(stored) = stored.map(str::trim).filter(|text| !text.is_empty()) else {
            return Self::standard();
        };
        // Older saves packed the heart into Time and never wrote `like`.
        // A `2:` prefix means the heart was chosen on its own.
        let (stored, legacy) = match stored.strip_prefix("2:") {
            Some(rest) => (rest, false),
            None => (stored, true),
        };
        let mut bits = 0u16;
        for token in stored.split(',') {
            let token = token.trim();
            if let Some(column) = ListColumn::ORDER
                .into_iter()
                .find(|column| column.key() == token)
            {
                bits |= column.bit();
            }
        }
        if bits == 0 {
            return Self::standard();
        }
        if legacy {
            bits |= ListColumn::Like.bit();
        }
        Self(bits)
    }

    pub(crate) fn load() -> Self {
        let path = crate::ui::catalog::app_data_dir().join("settings.json");
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::standard();
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Self::standard();
        };
        Self::decode(value.get("track_columns").and_then(|item| item.as_str()))
    }

    pub(crate) fn store(self) {
        let path = crate::ui::catalog::app_data_dir().join("settings.json");
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
        let saved = format!("2:{}", self.encode());
        let Ok(next) = crate::ui::ytdlp::merge_setting(&raw, "track_columns", Some(&saved)) else {
            return;
        };
        if next != raw {
            let _ = std::fs::write(path, next);
        }
    }
}

#[derive(Clone, Copy)]
struct RowTone {
    current: bool,
    playing: bool,
    hovered: bool,
    lit: bool,
    color: Rgba,
}

pub(crate) struct ListedTracks {
    view: session::LibraryView,
    sort: Option<session::Sort>,
    epoch: u64,
    indexes: Arc<Vec<usize>>,
    pub(crate) queue: Arc<Vec<TrackId>>,
}

impl MainWindow {
    /// Tracks an action on `id` applies to: the whole selection when `id` is
    /// part of it, otherwise just `id`. Kept in list order.
    pub(crate) fn selection_for(&self, id: TrackId) -> Vec<TrackId> {
        if self.selected_tracks.len() < 2 || !self.selected_tracks.contains(&id) {
            return vec![id];
        }
        match &self.listed {
            Some(listed) => listed
                .queue
                .iter()
                .copied()
                .filter(|row| self.selected_tracks.contains(row))
                .collect(),
            None => self.selected_tracks.clone(),
        }
    }

    /// Ctrl/Cmd toggles one track, Shift selects the range from the anchor.
    /// Returns false for a plain click, which the caller treats as "play".
    fn select_track_click(&mut self, id: TrackId, modifiers: gpui::Modifiers) -> bool {
        let toggle = modifiers.control || modifiers.platform;
        if modifiers.shift {
            let range = {
                let Some(listed) = self.listed.as_ref() else {
                    return false;
                };
                let anchor = self
                    .track_anchor
                    .filter(|anchor| listed.queue.contains(anchor))
                    .unwrap_or(id);
                let (Some(from), Some(to)) = (
                    listed.queue.iter().position(|row| *row == anchor),
                    listed.queue.iter().position(|row| *row == id),
                ) else {
                    return false;
                };
                listed.queue[from.min(to)..=from.max(to)].to_vec()
            };
            if toggle {
                for track in range {
                    if !self.selected_tracks.contains(&track) {
                        self.selected_tracks.push(track);
                    }
                }
            } else {
                self.selected_tracks = range;
            }
            self.track_anchor.get_or_insert(id);
            return true;
        }
        if toggle {
            if let Some(at) = self.selected_tracks.iter().position(|row| *row == id) {
                self.selected_tracks.remove(at);
            } else {
                self.selected_tracks.push(id);
            }
            self.track_anchor = Some(id);
            return true;
        }
        false
    }

    pub(crate) fn select_all_tracks(&mut self) {
        if let Some(listed) = &self.listed {
            self.selected_tracks = listed.queue.as_ref().clone();
        }
    }

    /// Drops both the track and the playlist selection; true if anything was selected.
    pub(crate) fn clear_selection(&mut self) -> bool {
        let had = !self.selected_tracks.is_empty() || !self.selected_playlists.is_empty();
        self.selected_tracks.clear();
        self.selected_playlists.clear();
        self.track_anchor = None;
        self.playlist_anchor = None;
        had
    }

    pub(crate) fn track_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, sort, view, epoch, playing, fresh) = {
            let session = self.session.read(cx);
            let view = session.view.clone();
            let sort = session.sort;
            let epoch = session.list_epoch();
            let hit = self.listed.as_ref().is_some_and(|listed| {
                listed.view == view && listed.sort == sort && listed.epoch == epoch
            });
            let fresh = if hit {
                None
            } else {
                let indexes = Arc::new(session.visible_indexes(""));
                let queue = Arc::new(
                    indexes
                        .iter()
                        .filter_map(|index| session.track_by_index(*index).map(|track| track.id))
                        .collect::<Vec<_>>(),
                );
                Some((indexes, queue))
            };
            (
                session.view_label(),
                sort,
                view,
                epoch,
                session.playing,
                fresh,
            )
        };
        if let Some((indexes, queue)) = fresh {
            self.listed = Some(ListedTracks {
                view,
                sort,
                epoch,
                indexes,
                queue,
            });
        }
        let (indexes, queue) = {
            let listed = self.listed.as_ref().expect("rows were just resolved");
            (listed.indexes.clone(), listed.queue.clone())
        };
        let count = indexes.len();
        self.set_drop_track_count(count);
        let gap = self.drop_gap();
        let gap_span = self.gap_span();
        let reorder_gap = self.reorder_gap();
        let list_len = count + usize::from(gap.is_some());

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .rounded_lg()
            .bg(theme::bg_surface())
            .overflow_hidden()
            .child(self.track_drop_canvas(cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_column_menu(event.position, window, cx);
                }),
            )
            .child(self.column_header(sort, cx))
            .child(if list_len == 0 {
                self.empty_tracks(&title).into_any_element()
            } else {
                self.track_rows(
                    indexes,
                    queue,
                    playing,
                    list_len,
                    gap,
                    gap_span,
                    reorder_gap,
                    cx,
                )
                .into_any_element()
            })
    }

    fn column_header(
        &self,
        sort: Option<session::Sort>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .group("track-header")
            .flex()
            .items_center()
            .h(px(36.))
            .pl(px(SIDE_PAD))
            .pr(px(SIDE_PAD + TRACK_END_PAD))
            .rounded_t_lg()
            .bg(theme::bg_elevated())
            .border_b_1()
            .border_color(theme::border())
            .text_size(px(11.))
            .text_color(theme::text_muted())
            .children(self.header_cells(sort, cx))
    }

    fn header_cells(&self, sort: Option<session::Sort>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let visible = self.visible_columns();
        let mut seen = 0usize;
        let mut cells = Vec::new();
        for column in ListColumn::ORDER {
            if column == ListColumn::Title && !self.columns.on(column) {
                cells.push(div().flex_1().min_w(px(0.)).into_any_element());
                continue;
            }
            if !self.columns.on(column) {
                continue;
            }
            seen += 1;
            let last = seen == visible;
            cells.push(self.header_cell(column, sort, last, cx));
        }
        cells
    }

    fn visible_columns(&self) -> usize {
        ListColumn::ORDER
            .into_iter()
            .filter(|column| self.columns.on(*column))
            .count()
    }

    fn header_cell(
        &self,
        column: ListColumn,
        sort: Option<session::Sort>,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let gap = if last { 0. } else { COL_GAP };
        match column {
            ListColumn::Index => div()
                .w(px(COL_INDEX))
                .mr(px(if last { 0. } else { INDEX_GAP }))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .child("#")
                .into_any_element(),
            ListColumn::Title => self.sort_header(
                "sort-title",
                "Title",
                SortColumn::Title,
                sort,
                true,
                gap,
                cx,
            ),
            ListColumn::Album => self.sort_header(
                "sort-album",
                "Album",
                SortColumn::Album,
                sort,
                false,
                gap,
                cx,
            ),
            ListColumn::Like => div()
                .w(px(LIKE_SLOT))
                .when(!last, |cell| cell.mr(px(COL_GAP)))
                .flex_shrink_0()
                .into_any_element(),
            ListColumn::Time => self.sort_header(
                "sort-duration",
                "Time",
                SortColumn::Duration,
                sort,
                false,
                gap,
                cx,
            ),
            _ => self.plain_header(column, gap),
        }
    }

    fn plain_header(&self, column: ListColumn, trailing: f32) -> AnyElement {
        div()
            .flex()
            .items_center()
            .h(px(24.))
            .flex_shrink_0()
            .w(px(column.width()))
            .when(trailing > 0., |cell| cell.mr(px(trailing)))
            .when(column.align_end(), |cell| cell.justify_end().text_right())
            .text_color(theme::text_muted())
            .child(column.label())
            .into_any_element()
    }

    fn sort_header(
        &self,
        id: &'static str,
        label: &'static str,
        column: SortColumn,
        sort: Option<session::Sort>,
        grow: bool,
        trailing: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mark = sort.and_then(|sort| {
            (sort.column == column).then_some(if sort.descending { "↓" } else { "↑" })
        });
        let active = mark.is_some();
        let duration = column == SortColumn::Duration;
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_start()
            .text_left()
            .gap(px(4.))
            .when(duration, |cell| {
                cell.justify_end().text_right().group("sort-duration")
            })
            .h(px(24.))
            .rounded_sm()
            .cursor_pointer()
            .when(trailing > 0., |cell| cell.mr(px(trailing)))
            .when(grow, |cell| cell.flex_1().min_w(px(0.)))
            .when(column == SortColumn::Album, |cell| {
                cell.relative().flex_shrink_0().w(px(self.album_width))
            })
            .when(column == SortColumn::Duration, |cell| {
                cell.flex_shrink_0().w(px(COL_TIME))
            })
            .text_color(if active {
                theme::text()
            } else {
                theme::text_muted()
            })
            .hover_style(|style| style.text_color(theme::text()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(id, false);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed(id) {
                        return;
                    }
                    this.session.update(cx, |session, cx| {
                        session.toggle_sort(column);
                        cx.notify();
                    });
                }),
            )
            .when_some(duration.then_some(mark).flatten(), |cell, mark| {
                cell.child(mark)
            })
            .when(column == SortColumn::Album, |cell| {
                cell.child(self.album_resize_handle(cx))
            })
            .child(if duration {
                svg()
                    .data(icons::TIME)
                    .w(px(14.))
                    .h(px(14.))
                    .flex_shrink_0()
                    .text_color(if active {
                        theme::text()
                    } else {
                        theme::text_muted()
                    })
                    .group_hover_style("sort-duration", |glyph| glyph.text_color(theme::text()))
                    .into_any_element()
            } else {
                label.into_any_element()
            })
            .when_some((!duration).then_some(mark).flatten(), |cell, mark| {
                cell.child(mark)
            })
            .into_any_element()
    }

    fn album_resize_handle(&self, cx: &mut Context<Self>) -> AnyElement {
        let grip = SharedString::from("album-resize");
        let resizing = self.album_resize.is_some();
        div()
            .id("album-resize")
            .group(grip.clone())
            .occlude()
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    this.receive_file_drop(paths, false, window.mouse_position(), cx);
                }),
            )
            .absolute()
            .top(px(-6.))
            .left(px(-16.))
            .w(px(10.))
            .h(px(36.))
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.album_resize = Some((event.position.x, this.album_width));
                }),
            )
            .child(
                div()
                    .absolute()
                    .top(px(10.))
                    .right(px(1.))
                    .w(px(2.))
                    .h(px(16.))
                    .opacity(if resizing { 1. } else { 0. })
                    .group_hover_style("track-header", |line| line.opacity(1.))
                    .child(
                        div()
                            .size_full()
                            .rounded_full()
                            .bg(if resizing {
                                theme::accent()
                            } else {
                                gpui::rgba(0xffffff24)
                            })
                            .group_hover_style(grip, |line| line.bg(theme::accent())),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn resize_album(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some((origin_x, origin_width)) = self.album_resize else {
            return;
        };
        let next = (origin_width - (x - origin_x) / px(1.)).clamp(ALBUM_MIN, ALBUM_MAX);
        if (self.album_width - next).abs() < 0.5 {
            return;
        }
        self.album_width = next;
        cx.notify();
    }

    fn empty_tracks(&self, title: &str) -> impl IntoElement {
        let heading = format!("{title} is empty");
        div()
            .flex()
            .flex_col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(16.))
                    .text_color(theme::text())
                    .child(heading),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child("Drop files or folders here"),
            )
    }

    fn track_rows(
        &mut self,
        indexes: Arc<Vec<usize>>,
        queue: Arc<Vec<TrackId>>,
        playing: bool,
        count: usize,
        gap: Option<(f32, f32)>,
        gap_span: f32,
        reorder_gap: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let this = cx.entity().clone();
        let scroll = self.track_scroll.0.borrow().base_handle.offset().y.as_f32();
        let rows_gap = gap;
        div()
            .flex_1()
            .min_h(px(0.))
            .relative()
            .overflow_hidden()
            .child(
                uniform_list("tracks", count, move |range, _window, app| {
                    let indexes = indexes.clone();
                    let queue = queue.clone();
                    let this = this.clone();
                    this.update(app, |view, cx| {
                        range
                            .filter_map(|row| {
                                if row >= indexes.len() {
                                    return Some(gap_spacer());
                                }
                                let index = *indexes.get(row)?;
                                let track = {
                                    let session = view.session.read(cx);
                                    session.track_by_index(index).cloned()
                                }?;
                                let shift = rows_gap
                                    .map(|(slot, open)| row_shift_by(row, slot, open, gap_span))
                                    .unwrap_or(0.);
                                Some(view.track_row(track, row, queue.clone(), playing, shift, cx))
                            })
                            .collect()
                    })
                })
                .py(px(6.))
                // `uniform_list` re-measures one item on every layout pass.
                // Supply the fixed row size so it never rebuilds a full track
                // row (cover art, buttons, springs, equalizer) just to discard it.
                .with_fixed_item_size(size(px(0.), px(TRACK_ROW_H)))
                .size_full()
                .track_scroll(&self.track_scroll)
                .on_mouse_down(
                    gpui::MouseButton::Middle,
                    cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                        this.begin_autoscroll(
                            crate::ui::main_window::Scroller::Tracks,
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
                .on_scroll_wheel(cx.listener(
                    |this, event: &gpui::ScrollWheelEvent, window, cx| {
                        this.note_scroll(
                            crate::ui::main_window::Scroller::Tracks,
                            event,
                            window,
                            cx,
                        );
                    },
                )),
            )
            .when_some(
                gap.filter(|(_, open)| *open > 0.001),
                |body, (slot, open)| {
                    body.child(drop_strip(slot, open, scroll, gap_span, reorder_gap))
                },
            )
            .child(self.scrollbar(crate::ui::main_window::Scroller::Tracks, cx))
    }

    fn track_row(
        &mut self,
        track: Track,
        index: usize,
        queue: Arc<Vec<TrackId>>,
        playing: bool,
        shift: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = track.id;
        let (current, source) = {
            let session = self.session.read(cx);
            (session.current == Some(id), session.view.clone())
        };
        let lifted = self
            .item_drag
            .as_ref()
            .is_some_and(|drag| drag.lifts_track(id));
        // Lifted rows paint in a deferred layer above everything, so clip that
        // layer to the list body or they would spill over the header and sidebar.
        let body_mask = {
            let panel = self.track_panel_bounds();
            let header = px(crate::ui::item_drag::TRACK_HEADER_H);
            (panel.size.height > header + px(1.)).then(|| gpui::ContentMask {
                bounds: gpui::Bounds::new(
                    gpui::point(panel.origin.x, panel.origin.y + header),
                    size(panel.size.width, panel.size.height - header),
                ),
                ..Default::default()
            })
        };
        let held = lifted.then(|| {
            let scroll = -self.track_scroll.0.borrow().base_handle.offset().y.as_f32();
            self.item_drag
                .as_ref()
                .map(|drag| drag.track_lift_y(index, scroll))
                .unwrap_or(0.)
        });
        let reorder_px = held.unwrap_or_else(|| {
            self.item_drag
                .as_ref()
                .map(|drag| drag.track_row_delta(index) as f32 * TRACK_ROW_H)
                .unwrap_or(0.)
        });
        let export_path = std::path::PathBuf::from(crate::ui::menu::file_on_disk(&track.path));
        let drag_ids = self.selection_for(id);
        let drag_paths = if drag_ids.len() > 1 {
            let session = self.session.read(cx);
            drag_ids
                .iter()
                .filter_map(|track| session.track(*track))
                .map(|track| std::path::PathBuf::from(crate::ui::menu::file_on_disk(&track.path)))
                .collect()
        } else {
            vec![export_path]
        };
        let selected = self.selected_tracks.contains(&id);

        let is_playing = current && playing;
        let group = SharedString::from(format!("row-{}", id.0));
        let row_id = SharedString::from(format!("track-row-{}", id.0));
        let play_id = row_id.clone();
        let like_id = SharedString::from(format!("like-{}", id.0));
        let hovered = self.hovered_track == Some(id);
        let flash = self.found_flash_amount(id, cx.reduce_motion());
        let row_base = if current {
            theme::accent_soft()
        } else if selected {
            theme::selection_bg()
        } else {
            theme::bg_surface()
        };
        let row_color = theme::flash_wash(row_base, flash);
        let lit = current || selected || flash > 0.0;
        let hover_entity = cx.entity().clone();

        let row = div()
            .relative()
            .w_full()
            .h(px(TRACK_ROW_H))
            .min_h(px(TRACK_ROW_H))
            .max_h(px(TRACK_ROW_H))
            .child(div().w_full().h(px(TRACK_ROW_H)))
            .child(slide_box(
                lifted,
                shift,
                reorder_px,
                SharedString::from(format!("track-slide-{}-{}", id.0, self.reorder_epoch)),
                div()
                    .id(row_id)
                    .relative()
                    .w_full()
                    .h_full()
                    .group(group.clone())
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .items_center()
                    .pr(px(TRACK_END_PAD))
                    .rounded_md()
                    .cursor_pointer()
                    .when(lit, |row| row.bg(row_color))
                    .on_hover(move |over, _, app| {
                        hover_entity.update(app, |this, cx| {
                            if !*over && this.press_at.is_some() {
                                return;
                            }
                            if *over {
                                if this.hovered_track != Some(id) {
                                    this.hovered_track = Some(id);
                                    cx.notify();
                                }
                            } else if this.hovered_track == Some(id) {
                                this.hovered_track = None;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener({
                            let play_id = play_id.clone();
                            move |this, event: &gpui::MouseDownEvent, _, _cx| {
                                this.press_at = Some(event.position);
                                this.arm(play_id.clone(), false);
                            }
                        }),
                    )
                    .on_drag(
                        crate::ui::item_drag::TrackDrag {
                            ids: drag_ids,
                            grabbed: id,
                            source,
                            paths: drag_paths,
                            from_bar: false,
                        },
                        crate::ui::item_drag::spawn_track_ghost(),
                    )
                    .external_drag_payload(crate::ui::item_drag::file_drag_payload)
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                            if !this.armed(&play_id) {
                                return;
                            }
                            if this.select_track_click(id, event.modifiers) {
                                cx.notify();
                                return;
                            }
                            this.selected_tracks.clear();
                            this.track_anchor = None;
                            let queue = queue.as_ref().clone();
                            this.session.update(cx, |session, cx| {
                                session.play(id, queue);
                                cx.notify();
                            });
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_track_menu(id, event.position, window, cx);
                        }),
                    )
                    .children(self.track_cells(
                        &track,
                        index,
                        RowTone {
                            current,
                            playing: is_playing,
                            hovered,
                            lit,
                            color: row_color,
                        },
                        &group,
                        &like_id,
                        cx,
                    ))
                    .when(selected, |row| row.child(selection_ring()))
                    .with_spring(
                        SharedString::from(format!("track-hover-{}", id.0)),
                        MainWindow::smooth_spring(hovered && !lit),
                        move |row, phase| {
                            if lit || phase.0 <= 0.0 {
                                row
                            } else {
                                row.bg(theme::hover().opacity(phase.0))
                            }
                        },
                    ),
            ));
        if lifted {
            let layer = deferred(row).priority(1);
            match body_mask {
                Some(mask) => layer.content_mask(mask).into_any_element(),
                None => layer.into_any_element(),
            }
        } else {
            row.into_any_element()
        }
    }

    fn track_cells(
        &self,
        track: &Track,
        index: usize,
        tone: RowTone,
        group: &SharedString,
        like_id: &SharedString,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let visible = self.visible_columns();
        let mut seen = 0usize;
        let mut cells = Vec::new();
        for column in ListColumn::ORDER {
            if column == ListColumn::Title && !self.columns.on(column) {
                cells.push(div().flex_1().min_w(px(0.)).into_any_element());
                continue;
            }
            if !self.columns.on(column) {
                continue;
            }
            seen += 1;
            let last = seen == visible;
            let gap = if last || column == ListColumn::Title {
                0.
            } else if column == ListColumn::Index {
                INDEX_GAP
            } else {
                COL_GAP
            };
            cells.push(match column {
                ListColumn::Index => self.index_cell(
                    index,
                    track.id,
                    &tone,
                    cx.reduce_motion(),
                    group.clone(),
                    gap,
                ),
                ListColumn::Title => self.title_cell(track, tone.current),
                ListColumn::Album => self.album_cell(track, tone, gap),
                ListColumn::Like => self.like_cell(like_id.clone(), track.liked, track.id, gap, cx),
                ListColumn::Time => self.time_cell(track.duration, gap),
                _ => self.meta_cell(column, &column_text(column, track), gap),
            });
        }
        cells
    }

    fn index_cell(
        &self,
        index: usize,
        track_id: TrackId,
        tone: &RowTone,
        reduce_motion: bool,
        group: SharedString,
        trailing: f32,
    ) -> AnyElement {
        div()
            .w(px(COL_INDEX))
            .when(trailing > 0., |cell| cell.mr(px(trailing)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .text_color(if tone.current {
                theme::accent()
            } else {
                theme::text_muted()
            })
            .child(if tone.current {
                now_playing_mark(track_id, tone.playing, reduce_motion)
            } else {
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .group_hover_style(group.clone(), |style| style.invisible())
                            .child(format!("{}", index + 1)),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .invisible()
                            .group_hover_style(group, |style| style.visible())
                            .child(icon(icons::PLAY, theme::text(), px(12.))),
                    )
                    .into_any_element()
            })
            .into_any_element()
    }

    fn title_cell(&self, track: &Track, current: bool) -> AnyElement {
        let _lyric_file = track.lyrics.as_deref();
        crate::ui::components::track_title_cell(
            cover_art(track.cover.as_deref(), 40.),
            track.title.clone(),
            track.artist.clone(),
            current,
        )
    }

    fn album_cell(&self, track: &Track, tone: RowTone, trailing: f32) -> AnyElement {
        let base_color = if tone.lit {
            tone.color
        } else {
            theme::bg_surface()
        };
        let album_fade_id = SharedString::from(format!("track-album-fade-{}", track.id.0));
        let hovered = tone.hovered;
        let lit = tone.lit;
        div()
            .relative()
            .w(px(self.album_width))
            .h(px(17.))
            .when(trailing > 0., |cell| cell.mr(px(trailing)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_left()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(theme::text_muted())
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(track.album.clone()),
            )
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .bottom(px(0.))
                    .right(px(0.))
                    .w(px(24.))
                    // A spring starts at its target, so a row that scrolls
                    // into view is already clear. The old oneshot began at
                    // phase 0, and `1 - phase` painted that as full hover.
                    .with_spring(
                        album_fade_id,
                        MainWindow::smooth_spring(hovered && !lit),
                        move |overlay, phase| {
                            let fade_color = if lit {
                                base_color
                            } else {
                                mix_rgba(theme::bg_surface(), theme::hover(), phase.0)
                            };
                            let fade_color_transparent = Rgba {
                                alpha: 0.0,
                                ..fade_color
                            };
                            overlay.bg(linear_gradient(
                                90.0,
                                linear_color_stop(fade_color_transparent, 0.0),
                                linear_color_stop(fade_color, 1.0),
                            ))
                        },
                    ),
            )
            .into_any_element()
    }

    fn meta_cell(&self, column: ListColumn, text: &str, trailing: f32) -> AnyElement {
        div()
            .w(px(column.width()))
            .h(px(17.))
            .when(trailing > 0., |cell| cell.mr(px(trailing)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .when(column.align_end(), |line| line.text_right())
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(theme::text_muted())
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(text.to_string()),
            )
            .into_any_element()
    }

    fn like_cell(
        &self,
        like_id: SharedString,
        liked: bool,
        id: TrackId,
        trailing: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .w(px(LIKE_SLOT))
            .when(trailing > 0., |cell| cell.mr(px(trailing)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                LikeButton::new(like_id, liked)
                    .slot(LIKE_SLOT)
                    .stop_row_click(true)
                    .track(self, id, cx),
            )
            .into_any_element()
    }

    fn time_cell(&self, duration: f64, trailing: f32) -> AnyElement {
        div()
            .w(px(COL_TIME))
            .when(trailing > 0., |cell| cell.mr(px(trailing)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_end()
            .text_right()
            .text_size(px(12.))
            .text_color(theme::text_muted())
            .child(session::format_time(duration))
            .into_any_element()
    }
}

fn column_text(column: ListColumn, track: &Track) -> String {
    match column {
        ListColumn::Artist => track.artist.clone(),
        ListColumn::Genre => track.genre.clone(),
        ListColumn::Year => track.year.map(|year| year.to_string()).unwrap_or_default(),
        ListColumn::Number => track
            .track_number
            .map(|number| number.to_string())
            .unwrap_or_default(),
        ListColumn::Plays => track.plays.to_string(),
        ListColumn::Format => format_label(&track.path),
        ListColumn::File => file_label(&track.path),
        _ => String::new(),
    }
}

fn file_label(path: &str) -> String {
    if crate::ui::paths::is_stream_url(path) {
        return path.trim().to_string();
    }
    let file = crate::ui::menu::file_on_disk(path);
    std::path::Path::new(file)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(file)
        .to_string()
}

fn format_label(path: &str) -> String {
    if crate::ui::paths::is_stream_url(path) {
        return "URL".into();
    }
    let file = crate::ui::menu::file_on_disk(path);
    std::path::Path::new(file)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_uppercase())
        .unwrap_or_default()
}

fn mix_rgba(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba::new(
        from.color.red + (to.color.red - from.color.red) * t,
        from.color.green + (to.color.green - from.color.green) * t,
        from.color.blue + (to.color.blue - from.color.blue) * t,
        from.alpha + (to.alpha - from.alpha) * t,
    )
}

#[cfg(test)]
fn row_shift(row: usize, slot: f32, open: f32) -> f32 {
    row_shift_by(row, slot, open, TRACK_ROW_H)
}

fn row_shift_by(row: usize, slot: f32, open: f32, span: f32) -> f32 {
    let along = (1.0 - (slot - row as f32)).clamp(0.0, 1.0);
    span * along * open.clamp(0.0, 1.0)
}

fn slide_box(
    held: bool,
    shift: f32,
    reorder_px: f32,
    spring: SharedString,
    row: impl IntoElement,
) -> AnyElement {
    let frame = div()
        .absolute()
        .left(px(SIDE_PAD))
        .right(px(SIDE_PAD))
        .h(px(TRACK_ROW_H))
        .child(row);
    if held {
        frame.top(px(shift + reorder_px)).into_any_element()
    } else {
        frame
            .top(px(shift))
            .with_spring(
                spring,
                MainWindow::smooth_spring_px(reorder_px),
                move |row, extra| {
                    if extra == px(0.) {
                        row
                    } else {
                        row.top(px(shift) + extra)
                    }
                },
            )
            .into_any_element()
    }
}

/// Outline over a Ctrl/Shift-selected row. Inset so neighbours stay separate.
pub(crate) fn selection_ring() -> AnyElement {
    div()
        .absolute()
        .top(px(1.))
        .bottom(px(1.))
        .left(px(0.))
        .right(px(0.))
        .rounded_md()
        .border_1()
        .border_color(theme::selection_border())
        .into_any_element()
}

fn gap_spacer() -> AnyElement {
    div().w_full().h(px(TRACK_ROW_H)).into_any_element()
}

fn drop_strip(slot: f32, open: f32, scroll: f32, span: f32, reorder: bool) -> AnyElement {
    let open = open.clamp(0.0, 1.0);
    let wash = if reorder {
        div()
            .size_full()
            .rounded_md()
            .bg(theme::accent_soft())
            .border_1()
            .border_color({
                let mut color = theme::accent();
                color.alpha = 0.28;
                color
            })
            .opacity(open)
            .into_any_element()
    } else {
        div()
            .size_full()
            .rounded_md()
            .border_1()
            .border_dashed()
            .border_color(theme::accent())
            .bg(theme::accent_soft())
            .opacity(open)
            .into_any_element()
    };
    div()
        .absolute()
        .left(px(0.))
        .right(px(0.))
        .top(px(TRACK_LIST_PAD + slot * TRACK_ROW_H + scroll))
        .h(px(span * open))
        .px(px(SIDE_PAD))
        .py(px(8. * open))
        .child(wash)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{file_label, format_label, pause_mark, row_shift, ListColumn, TrackColumns};

    #[test]
    fn columns_start_as_the_current_list_and_round_trip() {
        let columns = TrackColumns::standard();
        assert!(columns.on(ListColumn::Index));
        assert!(columns.on(ListColumn::Title));
        assert!(columns.on(ListColumn::Album));
        assert!(columns.on(ListColumn::Like));
        assert!(columns.on(ListColumn::Time));
        assert!(!columns.on(ListColumn::Artist));
        assert!(!columns.on(ListColumn::Genre));
        assert!(!columns.on(ListColumn::Year));
        assert!(!columns.on(ListColumn::Plays));
        assert_eq!(columns.encode(), "index,title,album,like,time");
        assert_eq!(
            TrackColumns::decode(Some(&columns.encode())).encode(),
            columns.encode()
        );
        assert_eq!(
            TrackColumns::decode(Some("nope")).encode(),
            columns.encode()
        );
        assert_eq!(TrackColumns::decode(None).encode(), columns.encode());
        let title = columns
            .toggle(ListColumn::Index)
            .toggle(ListColumn::Album)
            .toggle(ListColumn::Like)
            .toggle(ListColumn::Time);
        assert_eq!(title.encode(), "title");
        assert_eq!(title.toggle(ListColumn::Title).encode(), "title");
        let with_genre = columns.toggle(ListColumn::Genre);
        assert_eq!(with_genre.encode(), "index,title,album,genre,like,time");
        assert_eq!(
            TrackColumns::decode(Some("index,title,album,time")).encode(),
            "index,title,album,like,time"
        );
        assert_eq!(
            TrackColumns::decode(Some("2:index,title,album,time")).encode(),
            "index,title,album,time"
        );
        assert_eq!(format_label(r"Z:\Music\a.flac#cue:2"), "FLAC");
        assert_eq!(file_label(r"Z:\Music\a.flac#cue:2"), "a.flac");
        assert_eq!(format_label("https://example.com/a"), "URL");
    }

    fn tone(hz: f32, seconds: f32) -> Vec<f32> {
        let rate = 48_000.0f32;
        let frames = (rate * seconds) as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let sample = (i as f32 * hz * std::f32::consts::TAU / rate).sin();
            samples.push(sample);
            samples.push(sample);
        }
        samples
    }

    #[test]
    fn bass_lifts_the_low_bar_and_treble_lifts_the_high_one() {
        let mut bass = muzeeka::audio::levels::BandMeter::new(48_000.0);
        let low = bass.push_stereo(&tone(60.0, 0.3));
        assert!(low[0] > 0.65, "low {low:?}");
        assert!(low[1] < 0.25 && low[2] < 0.2, "low leak {low:?}");

        let mut hit = muzeeka::audio::levels::BandMeter::new(48_000.0);
        let mid = hit.push_stereo(&tone(2_000.0, 0.3));
        assert!(mid[1] > 0.65, "mid {mid:?}");
        assert!(
            mid[0] < 0.15 && mid[1] > mid[2],
            "hit on the bass bar {mid:?}"
        );

        let mut air = muzeeka::audio::levels::BandMeter::new(48_000.0);
        let high = air.push_stereo(&tone(10_000.0, 0.3));
        assert!(high[2] > 0.65, "high {high:?}");
        assert!(high[0] < 0.15 && high[2] > high[1], "high leak {high:?}");
    }

    #[test]
    fn bars_wait_out_the_output_buffer() {
        let mut meter = muzeeka::audio::levels::BandMeter::new(48_000.0);
        meter.set_hear_delay_secs(0.20);
        let early = meter.push_stereo(&tone(60.0, 0.12));
        assert!(early[0] < 0.05, "early {early:?}");
        let heard = meter.push_stereo(&tone(60.0, 0.25));
        assert!(heard[0] > 0.5, "heard {heard:?}");
    }

    #[test]
    fn row_shift_follows_the_gap() {
        assert_eq!(row_shift(0, 2.0, 1.0), 0.0);
        assert_eq!(row_shift(1, 2.5, 1.0), 0.0);
        assert_eq!(row_shift(2, 2.0, 1.0), 52.0);
        assert_eq!(row_shift(3, 2.0, 1.0), 52.0);
        assert!((row_shift(2, 2.5, 1.0) - 26.0).abs() < 0.01);
        assert!((row_shift(2, 2.0, 0.5) - 26.0).abs() < 0.01);
        assert_eq!(row_shift(4, 2.5, 1.0), 52.0);
    }

    #[test]
    fn pause_mark_drops_the_bars_then_shows_the_icon() {
        let playing = pause_mark(0.0);
        assert!(playing.live);
        assert!((playing.span - 1.0).abs() < 1e-4);
        assert!((playing.bars_opacity - 1.0).abs() < 1e-4);
        assert!(playing.appear < 1e-4);

        let stub = pause_mark(0.55);
        assert!(!stub.live);
        assert!(stub.span < 1e-4, "bars are at the stub");
        assert!(stub.bars_opacity > 0.6, "stubs are still visible");
        assert!(
            (0.3..0.5).contains(&stub.appear),
            "pause icon is partly in, appear {}",
            stub.appear
        );

        let paused = pause_mark(1.0);
        assert!(!paused.live);
        assert!(paused.span < 1e-4);
        assert!(paused.bars_opacity < 1e-3);
        assert!((paused.appear - 1.0).abs() < 1e-3);
    }
}

fn eq_bar(level: f32) -> AnyElement {
    sized_bar(level, 1.0)
}

fn sized_bar(level: f32, span: f32) -> AnyElement {
    let level = level.clamp(0.0, 1.0);
    let height = 2.0 + 12.0 * level * span.clamp(0.0, 1.0);
    div()
        .w(px(3.))
        .h(px(height))
        .flex_shrink_0()
        .rounded(px(1.))
        .bg(theme::accent())
        .into_any_element()
}

fn paint_levels(row: gpui::Div) -> gpui::Div {
    let levels = muzeeka::audio::levels::levels();
    row.children(levels.map(eq_bar))
}

pub(crate) fn eq_bars(id: impl Into<gpui::ElementId>, reduce_motion: bool) -> AnyElement {
    let row = div()
        .flex()
        .items_end()
        .justify_center()
        .gap(px(2.))
        .h(px(14.));
    if reduce_motion {
        return paint_levels(row).into_any_element();
    }
    // Levels come from atomic audio state, so the animation is only a repaint
    // driver. 30 Hz is plenty for three bars and keeps a maximized window from
    // rebuilding every visible row on every display frame.
    row.with_animation(
        id,
        Animation::new(Duration::from_millis(1_000))
            .repeat()
            .with_max_fps(30.),
        |row, _phase| paint_levels(row),
    )
    .into_any_element()
}

/// Phase of the current-row mark. `paused` is 0 while audio plays and 1 while it is paused.
pub(crate) struct PauseMark {
    /// 1 is the live level, 0 is the 2px stub.
    pub(crate) span: f32,
    pub(crate) bars_opacity: f32,
    appear: f32,
    /// Settled playback. The spring is done then, so the bars need their own repaint driver.
    pub(crate) live: bool,
}

pub(crate) fn pause_mark(paused: f32) -> PauseMark {
    let t = paused.clamp(0.0, 1.0);
    PauseMark {
        span: 1.0 - (t / 0.55).min(1.0),
        bars_opacity: 1.0 - ((t - 0.4) / 0.6).clamp(0.0, 1.0),
        appear: ((t - 0.28) / 0.72).clamp(0.0, 1.0),
        live: t < 0.02,
    }
}

fn now_playing_mark(track_id: TrackId, playing: bool, reduce_motion: bool) -> AnyElement {
    let id = SharedString::from(format!("track-mark-{}", track_id.0));
    div()
        .relative()
        .w(px(16.))
        .h(px(16.))
        .with_spring(
            id,
            MainWindow::smooth_spring(!playing),
            move |slot, phase| {
                let mark = pause_mark(phase.0);
                let mut slot = slot;
                if mark.bars_opacity > 0.02 {
                    // The live meter schedules its own frames. During the spring the
                    // slot already redraws, so a second driver would just double that.
                    let bars = if mark.live {
                        eq_bars("track-eq", reduce_motion)
                    } else {
                        collapsing_bars(mark.span)
                    };
                    slot = slot.child(mark_layer(mark.bars_opacity, bars));
                }
                if mark.appear > 0.01 {
                    let scale = 0.88 + 0.12 * mark.appear;
                    slot = slot.child(mark_layer(
                        mark.appear,
                        icon_scaled(icons::PAUSE, theme::accent(), px(14.), scale),
                    ));
                }
                slot
            },
        )
        .into_any_element()
}

pub(crate) fn collapsing_bars(span: f32) -> AnyElement {
    let levels = muzeeka::audio::levels::levels();
    div()
        .flex()
        .items_end()
        .justify_center()
        .gap(px(2.))
        .h(px(14.))
        .children(levels.map(|level| sized_bar(level, span)))
        .into_any_element()
}

fn mark_layer(opacity: f32, child: impl IntoElement) -> gpui::Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .when(opacity < 0.999, |layer| layer.opacity(opacity))
        .child(child)
}
