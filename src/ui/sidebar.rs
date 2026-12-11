use std::ops::Range;
use std::rc::Rc;

use gpui::{
    div, prelude::*, px, rgb_to_hsla, size, svg, uniform_list, AnimationExt, AnyElement, ColorExt,
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled,
};

use crate::ui::cover::cover_art;
use crate::ui::icons::{self, icon, icon_scaled};
use crate::ui::main_window::MainWindow;
use crate::ui::session::{LibraryView, Playlist, PlaylistDensity};
use crate::ui::theme;

impl MainWindow {
    pub(crate) fn sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let view = session.view.clone();
        let all_count = session.track_count();
        let liked_count = session.liked_count();
        let playlists = session.playlists.clone();
        let plugin_pages = session.plugin_pages.clone();
        let density = session.playlist_density;
        let bars_id = session.bars_playlist().map(str::to_owned);
        let audio_on = session.playing;
        let all_source = session.playing_source(&LibraryView::All);
        let liked_source = session.playing_source(&LibraryView::Liked);

        let mut sidebar = div()
            .relative()
            .flex()
            .flex_col()
            .w(px(220.))
            .h_full()
            .mr(px(8.))
            .rounded_lg()
            .bg(theme::bg_surface())
            .child(self.sidebar_drop_canvas(cx))
            .child(div().absolute().inset_0().rounded_md().with_spring(
                "sidebar-file-tint",
                Self::smooth_spring(self.sidebar_drop_lit()),
                |layer, phase| layer.bg(theme::accent_soft().opacity(phase.0)),
            ))
            .child(self.sidebar_header(cx))
            .child(self.virtual_row(
                "view-all",
                icons::ALL,
                "All tracks",
                &count_label(all_count),
                matches!(view, LibraryView::All),
                all_source,
                audio_on && all_source,
                all_count > 0,
                LibraryView::All,
                cx,
            ))
            .child(self.virtual_row(
                "view-liked",
                icons::HEART_FILLED,
                "Liked",
                &count_label(liked_count),
                matches!(view, LibraryView::Liked),
                liked_source,
                audio_on && liked_source,
                liked_count > 0,
                LibraryView::Liked,
                cx,
            ));

        for page in plugin_pages {
            let active = matches!(&view, LibraryView::PluginPage(id) if id == &page.id);
            sidebar = sidebar.child(self.plugin_page_row(&page, active, cx));
        }

        sidebar
            .child(div().mt(px(6.)).mx(px(8.)).h(px(1.)).bg(theme::border()))
            .child(self.playlist_list(playlists, view, density, bars_id, cx))
    }

    fn sidebar_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .pt(px(8.))
            .pb(px(2.))
            .px(px(6.))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .line_height(px(0.))
                    .text_color(theme::text_secondary())
                    .pl(px(6.))
                    .child("Library"),
            )
            .child(
                div()
                    .id("new-playlist")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(28.))
                    .rounded_md()
                    .cursor_pointer()
                    .child(icon(icons::PLUS, theme::text_secondary(), px(10.)))
                    .on_hover(Self::hover_listener(SharedString::from("new-playlist"), cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &gpui::MouseDownEvent, _, _cx| {
                            this.arm("new-playlist", false);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                            if !this.armed("new-playlist") {
                                return;
                            }
                            this.session.update(cx, |session, cx| {
                                session.create_playlist();
                                cx.notify();
                            });
                        }),
                    )
                    .with_spring(
                        "new-playlist-hover",
                        Self::smooth_spring(self.hovered_ui.as_deref() == Some("new-playlist")),
                        |button, phase| button.bg(theme::hover().opacity(phase.0)),
                    ),
            )
    }

    fn virtual_row(
        &self,
        id: &'static str,
        glyph: &'static [u8],
        name: &'static str,
        count: &str,
        active: bool,
        source_playing: bool,
        show_bars: bool,
        can_play: bool,
        source: LibraryView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name_color = if source_playing {
            theme::accent()
        } else {
            theme::text()
        };
        let hover_id = SharedString::from(id);
        let hovered = self.hovered_ui.as_ref() == Some(&hover_id);
        let open = source.clone();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(10.))
            .mx(px(6.))
            .mt(px(4.))
            .px(px(6.))
            .h(px(40.))
            .rounded_md()
            .cursor_pointer()
            .when(active, |row| row.bg(theme::accent_soft()))
            .on_hover(Self::hover_listener(hover_id.clone(), cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(id, false);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, window, cx| {
                    if this.armed(id) {
                        this.select_view(open.clone(), window, cx);
                    }
                }),
            )
            .child(self.virtual_mark(
                id,
                glyph,
                source_playing,
                show_bars,
                can_play,
                28.,
                source,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(14.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(name_color)
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .line_height(px(12.))
                            .text_color(theme::text_muted())
                            .child(count.to_string()),
                    ),
            )
            .with_animation(
                SharedString::from(format!("{id}-hover")),
                MainWindow::sidebar_fade(),
                move |row, phase| {
                    if active {
                        row
                    } else {
                        row.bg(theme::hover().opacity(if hovered { phase } else { 1.0 - phase }))
                    }
                },
            )
            .into_any_element()
    }

    fn plugin_page_row(
        &self,
        page: &crate::ui::session::PluginPage,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page_id = page.id.clone();
        let hover_id = SharedString::from(format!("plugin-page-{}", page.id));
        let press_id = hover_id.clone();
        let release_id = hover_id.clone();
        let hovered = self.hovered_ui.as_ref() == Some(&hover_id);
        let icon_data = page.icon_svg.clone();

        div()
            .id(hover_id.clone())
            .flex()
            .items_center()
            .gap(px(10.))
            .mx(px(6.))
            .mt(px(4.))
            .px(px(6.))
            .h(px(40.))
            .rounded_md()
            .cursor_pointer()
            .when(active, |row| row.bg(theme::accent_soft()))
            .on_hover(Self::hover_listener(hover_id.clone(), cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(&press_id, false);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, window, cx| {
                    if this.armed(&release_id) {
                        this.select_view(
                            crate::ui::session::LibraryView::PluginPage(page_id.clone()),
                            window,
                            cx,
                        );
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(28.))
                    .rounded_md()
                    .bg(theme::bg_elevated())
                    .child(page_icon(&icon_data)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(14.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(page.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .line_height(px(12.))
                            .text_color(theme::text_muted())
                            .child("Plugin"),
                    ),
            )
            .with_animation(
                SharedString::from(format!("{}-hover", hover_id)),
                MainWindow::sidebar_fade(),
                move |row, phase| {
                    if active {
                        row
                    } else {
                        row.bg(theme::hover().opacity(if hovered { phase } else { 1.0 - phase }))
                    }
                },
            )
            .into_any_element()
    }

    fn icon_mark(&self, glyph: &'static [u8], playing: bool, size: f32) -> AnyElement {
        div()
            .size(px(size))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .bg(theme::bg_elevated())
            .child(icon(
                glyph,
                if playing {
                    theme::accent()
                } else {
                    theme::text_secondary()
                },
                px(size * 0.55),
            ))
            .into_any_element()
    }

    /// Level bars shared by playlist covers and nano rows. `paused` matches
    /// [`crate::ui::track_list::pause_mark`]: 0 is live, 1 is hidden. A settled
    /// hidden meter returns nothing, so it does not keep the 30 Hz repaint running.
    fn meter_face(key: &str, paused: f32, reduce_motion: bool) -> Option<AnyElement> {
        let mark = crate::ui::track_list::pause_mark(paused);
        if mark.bars_opacity <= 0.02 {
            return None;
        }
        let bars = if mark.live {
            crate::ui::track_list::eq_bars(
                SharedString::from(format!("playlist-eq-{key}")),
                reduce_motion,
            )
        } else {
            crate::ui::track_list::collapsing_bars(mark.span)
        };
        Some(
            div()
                .when(mark.bars_opacity < 0.999, |face| {
                    face.opacity(mark.bars_opacity)
                })
                .child(bars)
                .into_any_element(),
        )
    }

    /// Bars on a playlist cover. The layer stays mounted so the spring can grow
    /// them in, the same way a track row does, and the black wash fades with it.
    fn cover_meter(&self, key: SharedString, show: bool, cx: &mut Context<Self>) -> AnyElement {
        let reduce_motion = cx.reduce_motion();
        let spring_id = SharedString::from(format!("playlist-bars-{key}"));
        div()
            .absolute()
            .inset_0()
            .rounded(px(4.))
            .with_spring(
                spring_id,
                Self::smooth_spring(!show),
                move |layer, phase| {
                    let t = phase.0.clamp(0.0, 1.0);
                    let dim = (1.0 - t).clamp(0.0, 1.0);
                    let bars = Self::meter_face(&key, t, reduce_motion);
                    if dim <= 0.02 && bars.is_none() {
                        return layer;
                    }
                    layer
                        .when(dim > 0.02, |layer| {
                            layer.bg(gpui::rgba(0x00000088).opacity(dim))
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when_some(bars, |layer, bars| layer.child(bars))
                },
            )
            .into_any_element()
    }

    /// Trailing bars on a nano playlist row. Width eases so the name does not jump.
    fn edge_meter(&self, key: SharedString, show: bool, cx: &mut Context<Self>) -> AnyElement {
        let reduce_motion = cx.reduce_motion();
        let spring_id = SharedString::from(format!("playlist-edge-bars-{key}"));
        div()
            .flex_shrink_0()
            .overflow_hidden()
            .with_spring(spring_id, Self::smooth_spring(!show), move |slot, phase| {
                let t = phase.0.clamp(0.0, 1.0);
                let open = (1.0 - t).clamp(0.0, 1.0);
                // 13px is three 3px bars and two 2px gaps; 8px is the old inset.
                slot.w(px(13. * open))
                    .ml(px(8. * open))
                    .h(px(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when_some(Self::meter_face(&key, t, reduce_motion), |slot, bars| {
                        slot.child(bars)
                    })
            })
            .into_any_element()
    }

    /// Icon tile for All tracks and Liked. Hover shows the same play button as a
    /// playlist cover; while that queue is audible the equalizer sits on the tile.
    fn virtual_mark(
        &self,
        id: &'static str,
        glyph: &'static [u8],
        source_playing: bool,
        bars: bool,
        can_play: bool,
        size: f32,
        source: LibraryView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover_id = SharedString::from(format!("playlist-cover-{id}"));
        let hovered = can_play
            && self.item_drag.is_none()
            && !self.sidebar_drop_lit()
            && self.hovered_cover.as_ref() == Some(&hover_id);
        let play_id = SharedString::from(format!("playlist-play-{id}"));
        let play_size = size * 0.42;
        let fade_id = SharedString::from(format!("playlist-cover-fade-{id}"));
        div()
            .id(hover_id.clone())
            .relative()
            .size(px(size))
            .flex_shrink_0()
            .on_hover(Self::hover_cover_listener(hover_id, cx))
            .child(self.icon_mark(glyph, source_playing, size))
            .child(self.cover_meter(SharedString::from(id), bars && !hovered, cx))
            .child({
                let play_id = play_id.clone();
                div()
                    .id(play_id.clone())
                    .absolute()
                    .inset_0()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(hovered, |overlay| {
                        let play_id = play_id.clone();
                        overlay
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener({
                                    let play_id = play_id.clone();
                                    move |this, _: &gpui::MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.arm(play_id.clone(), false);
                                    }
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                                    cx.stop_propagation();
                                    if !this.armed(&play_id) {
                                        return;
                                    }
                                    this.session.update(cx, |session, cx| {
                                        session.play_view(&source);
                                        cx.notify();
                                    });
                                }),
                            )
                    })
                    .with_spring(
                        fade_id,
                        Self::smooth_spring(hovered),
                        move |overlay, phase| {
                            let t = phase.0.clamp(0.0, 1.0);
                            overlay.bg(gpui::rgba(0x000000b0).opacity(t)).child(
                                div()
                                    .size(px(play_size))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon_scaled(
                                        icons::PLAY,
                                        theme::white().opacity(t),
                                        px(play_size),
                                        0.92 + 0.08 * t,
                                    )),
                            )
                        },
                    )
            })
            .into_any_element()
    }

    fn playlist_mark(
        &self,
        id: String,
        cover: Option<std::path::PathBuf>,
        can_play: bool,
        size: f32,
        bars: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover_id = SharedString::from(format!("playlist-cover-{id}"));
        let hovered = can_play
            && self.item_drag.is_none()
            && !self.sidebar_drop_lit()
            && self.hovered_cover.as_ref() == Some(&hover_id);
        let play_id = SharedString::from(format!("playlist-play-{id}"));
        let play_size = size * 0.42;
        let fade_id = SharedString::from(format!("playlist-cover-fade-{id}"));
        div()
            .id(hover_id.clone())
            .relative()
            .size(px(size))
            .flex_shrink_0()
            .on_hover(Self::hover_cover_listener(hover_id, cx))
            .child(cover_art(cover.as_deref(), size))
            .child(self.cover_meter(SharedString::from(id.as_str()), bars && !hovered, cx))
            .child({
                let play_id = play_id.clone();
                let playlist_id = id.clone();
                div()
                    .id(play_id.clone())
                    .absolute()
                    .inset_0()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(hovered, |overlay| {
                        let play_id = play_id.clone();
                        let playlist_id = playlist_id.clone();
                        overlay
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener({
                                    let play_id = play_id.clone();
                                    move |this, _: &gpui::MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.arm(play_id.clone(), false);
                                    }
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                                    cx.stop_propagation();
                                    if !this.armed(&play_id) {
                                        return;
                                    }
                                    this.session.update(cx, |session, cx| {
                                        session.play_playlist(&playlist_id);
                                        cx.notify();
                                    });
                                }),
                            )
                    })
                    .with_spring(
                        fade_id,
                        Self::smooth_spring(hovered),
                        move |overlay, phase| {
                            let t = phase.0.clamp(0.0, 1.0);
                            overlay.bg(gpui::rgba(0x000000b0).opacity(t)).child(
                                div()
                                    .size(px(play_size))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon_scaled(
                                        icons::PLAY,
                                        theme::white().opacity(t),
                                        px(play_size),
                                        0.92 + 0.08 * t,
                                    )),
                            )
                        },
                    )
            })
            .into_any_element()
    }

    pub(crate) fn cover_with_play(
        &self,
        key: &str,
        size: f32,
        cover: Option<&std::path::Path>,
        cx: &mut Context<Self>,
        on_play: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        self.cover_with_play_marked(key, size, cover, None, cx, on_play)
    }

    /// `mark` is `Some(playing)` for the current track: the cover stays dimmed
    /// and shows the equalizer (or pause) until hover swaps it for the play icon.
    pub(crate) fn cover_with_play_marked(
        &self,
        key: &str,
        size: f32,
        cover: Option<&std::path::Path>,
        mark: Option<bool>,
        cx: &mut Context<Self>,
        on_play: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let reduce_motion = cx.reduce_motion();
        let hover_id = SharedString::from(format!("track-cover-{key}"));
        let hovered = self.item_drag.is_none() && self.hovered_cover.as_ref() == Some(&hover_id);
        let play_id = SharedString::from(format!("track-cover-play-{key}"));
        let play_size = (size * 0.5).max(12.);
        let fade_id = SharedString::from(format!("track-cover-fade-{key}"));
        div()
            .id(hover_id.clone())
            .relative()
            .size(px(size))
            .flex_shrink_0()
            .on_hover(Self::hover_cover_listener(hover_id, cx))
            .child(cover_art(cover, size))
            .child({
                let play_id = play_id.clone();
                div()
                    .id(play_id.clone())
                    .absolute()
                    .inset_0()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(hovered, |overlay| {
                        let play_id = play_id.clone();
                        overlay
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener({
                                    let play_id = play_id.clone();
                                    move |this, _: &gpui::MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.arm(play_id.clone(), false);
                                    }
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                                    cx.stop_propagation();
                                    if !this.armed(&play_id) {
                                        return;
                                    }
                                    on_play(this, cx);
                                }),
                            )
                    })
                    .with_spring(
                        fade_id,
                        Self::smooth_spring(hovered),
                        move |overlay, phase| {
                            let t = phase.0.clamp(0.0, 1.0);
                            let dim = if mark.is_some() { 1.0 } else { t };
                            overlay
                                .bg(gpui::rgba(0x000000b0).opacity(dim))
                                .when_some(mark, |overlay, playing| {
                                    overlay.child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .opacity(1.0 - t)
                                            .child(if playing {
                                                crate::ui::track_list::eq_bars(
                                                    "search-eq",
                                                    reduce_motion,
                                                )
                                            } else {
                                                icon(icons::PAUSE, theme::accent(), px(12.))
                                                    .into_any_element()
                                            }),
                                    )
                                })
                                .child(
                                    div()
                                        .size(px(play_size))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon_scaled(
                                            icons::PLAY,
                                            theme::white().opacity(t),
                                            px(play_size),
                                            0.92 + 0.08 * t,
                                        )),
                                )
                        },
                    )
            })
            .into_any_element()
    }

    pub(crate) fn go_to_track_button(
        &self,
        key: &str,
        cx: &mut Context<Self>,
        on_go: impl Fn(&mut Self, &mut gpui::Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let arm_id = SharedString::from(format!("go-track-{key}"));
        let release_id = arm_id.clone();
        div()
            .id(arm_id.clone())
            .flex_shrink_0()
            .h(px(22.))
            .px(px(8.))
            .rounded_sm()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0xffffff0f))
            .text_size(px(10.))
            .text_color(theme::text_secondary())
            .whitespace_nowrap()
            .cursor_pointer()
            .hover_style(|style| style.bg(theme::hover()).text_color(theme::text()))
            .child("Go to track")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.arm(arm_id.clone(), false);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, window, cx| {
                    cx.stop_propagation();
                    if !this.armed(&release_id) {
                        return;
                    }
                    on_go(this, window, cx);
                }),
            )
            .into_any_element()
    }

    fn playlist_list(
        &self,
        playlists: Vec<Playlist>,
        view: LibraryView,
        density: PlaylistDensity,
        bars_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if playlists.is_empty() {
            return div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .flex_1()
                .px(px(16.))
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::text())
                        .child("No playlists yet"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .text_center()
                        .child("Create a playlist or drop a folder"),
                )
                .into_any_element();
        }

        let playlists = Rc::new(playlists);
        let overlay =
            self.lifted_playlist_overlay(&playlists, &view, density, bars_id.as_deref(), cx);
        let this = cx.entity().clone();
        let rows = Rc::clone(&playlists);
        let row_view = view;
        let row_bars = bars_id;
        let count = playlists.len();
        let slot_h = playlist_slot_h(density);
        div()
            .flex_1()
            .min_h(px(0.))
            .relative()
            .overflow_hidden()
            .child(self.playlist_list_canvas(cx))
            .child(
                uniform_list("playlist-list", count, move |range, _window, app| {
                    let playlists = Rc::clone(&rows);
                    let view = row_view.clone();
                    let bars_id = row_bars.clone();
                    let this = this.clone();
                    this.update(app, |window, cx| {
                        window.playlist_slots(
                            &playlists,
                            &view,
                            density,
                            bars_id.as_deref(),
                            range,
                            cx,
                        )
                    })
                })
                .pt(px(PLAYLIST_LIST_PAD_TOP))
                .pb(px(PLAYLIST_LIST_PAD_BOTTOM))
                .with_fixed_item_size(size(px(0.), px(slot_h)))
                .size_full()
                .track_scroll(&self.sidebar_scroll)
                .on_mouse_down(
                    gpui::MouseButton::Middle,
                    cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                        this.begin_autoscroll(
                            crate::ui::main_window::Scroller::Sidebar,
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
                .on_scroll_wheel(cx.listener(
                    |this, event: &gpui::ScrollWheelEvent, window, cx| {
                        this.note_scroll(
                            crate::ui::main_window::Scroller::Sidebar,
                            event,
                            window,
                            cx,
                        );
                    },
                )),
            )
            .when_some(overlay, |list, overlay| list.child(overlay))
            .child(self.scrollbar(crate::ui::main_window::Scroller::Sidebar, cx))
            .into_any_element()
    }

    fn playlist_slots(
        &self,
        playlists: &[Playlist],
        view: &LibraryView,
        density: PlaylistDensity,
        bars_id: Option<&str>,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let can_reorder = playlists.len() > 1;
        let renaming = self.renaming_id().map(str::to_owned);
        let sliding = self
            .item_drag
            .as_ref()
            .is_some_and(|drag| drag.playlist_ids().is_some());
        let slide_count = playlists.len();
        let current = self.session.read(cx).current;
        range
            .filter_map(|index| {
                let playlist = playlists.get(index)?.clone();
                let playing = current.is_some_and(|id| playlist.track_ids.contains(&id));
                let lifted = self
                    .item_drag
                    .as_ref()
                    .is_some_and(|drag| drag.lifts_playlist(&playlist.id));
                Some(self.playlist_slot(
                    index,
                    playlist,
                    view,
                    density,
                    playing,
                    bars_id,
                    can_reorder,
                    renaming.as_deref(),
                    sliding,
                    slide_count,
                    !lifted,
                    cx,
                ))
            })
            .collect()
    }

    fn lifted_playlist_overlay(
        &self,
        playlists: &[Playlist],
        view: &LibraryView,
        density: PlaylistDensity,
        bars_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (indexes, offset_y) = {
            let drag = self.item_drag.as_ref()?;
            let ids = drag.playlist_ids()?;
            if !drag.lifts_playlist(ids.first()?) {
                return None;
            }
            let indexes: Vec<usize> = playlists
                .iter()
                .enumerate()
                .filter(|(_, playlist)| ids.contains(&playlist.id))
                .map(|(index, _)| index)
                .collect();
            let offset_y = self
                .sidebar_scroll
                .0
                .borrow()
                .base_handle
                .offset()
                .y
                .as_f32();
            (indexes, offset_y)
        };
        if indexes.is_empty() {
            return None;
        }
        let can_reorder = playlists.len() > 1;
        let renaming = self.renaming_id().map(str::to_owned);
        let slot_h = playlist_slot_h(density);
        let mut layer = div().absolute().left(px(0.)).right(px(0.)).top(px(0.));
        for index in indexes {
            let Some(playlist) = playlists.get(index).cloned() else {
                continue;
            };
            let playing = self
                .session
                .read(cx)
                .current
                .is_some_and(|id| playlist.track_ids.contains(&id));
            let top = PLAYLIST_LIST_PAD_TOP + index as f32 * slot_h + offset_y;
            let slot = self.playlist_slot(
                index,
                playlist,
                view,
                density,
                playing,
                bars_id,
                can_reorder,
                renaming.as_deref(),
                true,
                playlists.len(),
                true,
                cx,
            );
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .top(px(top))
                    .child(slot),
            );
        }
        Some(layer.into_any_element())
    }

    fn playlist_slot(
        &self,
        index: usize,
        playlist: Playlist,
        view: &LibraryView,
        density: PlaylistDensity,
        playing: bool,
        bars_id: Option<&str>,
        can_reorder: bool,
        renaming: Option<&str>,
        sliding: bool,
        slide_count: usize,
        show_face: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = matches!(view, LibraryView::Playlist(id) if id == &playlist.id);
        let count = playlist.track_ids.len();
        let id = playlist.id.clone();
        let rename_id = id.clone();
        let drop_id = id.clone();
        let drop_name = playlist.name.clone();
        let element_id = SharedString::from(format!("playlist-{}", playlist.id));
        let hovered = self.hovered_ui.as_ref() == Some(&element_id);
        let drop_here = self.drop_row_lit(&playlist.id);
        let can_drag = can_reorder && renaming != Some(playlist.id.as_str());
        let editing = renaming == Some(playlist.id.as_str());
        let show_bars = bars_id == Some(playlist.id.as_str());
        let lifted = self
            .item_drag
            .as_ref()
            .is_some_and(|drag| drag.lifts_playlist(&playlist.id));
        let scroll = self
            .sidebar_scroll
            .0
            .borrow()
            .base_handle
            .offset()
            .y
            .as_f32();
        let held = lifted.then(|| {
            self.item_drag
                .as_ref()
                .map(|drag| drag.playlist_lift_y(index, playlist_slot_h(density), -scroll))
                .unwrap_or(0.)
        });
        let delta = held.unwrap_or_else(|| {
            sliding
                .then(|| {
                    self.item_drag
                        .as_ref()
                        .map(|drag| drag.playlist_slide(index, slide_count))
                })
                .flatten()
                .unwrap_or(0.)
        });
        let slot_h = playlist_slot_h(density);
        let name_color = if playing {
            theme::accent()
        } else {
            theme::text()
        };
        let flash = self.found_playlist_flash_amount(&playlist.id, cx.reduce_motion());
        let selected = self.selected_playlists.contains(&playlist.id);
        let row_base = if active {
            theme::accent_soft()
        } else if selected {
            theme::selection_bg()
        } else {
            theme::bg_surface()
        };
        let row_color = theme::flash_wash(row_base, flash);
        let row = div()
            .id(element_id.clone())
            .relative()
            .child(div().absolute().inset_0().rounded_md().with_spring(
                SharedString::from(format!("playlist-drop-{}", playlist.id)),
                Self::smooth_spring(drop_here),
                |layer, phase| layer.bg(theme::accent_soft().opacity(phase.0)),
            ))
            .flex()
            .flex_shrink(0.)
            .items_center()
            .mx(px(6.))
            .px(px(6.))
            .rounded_md()
            .cursor_pointer()
            .when(density == PlaylistDensity::Normal, |row| {
                row.gap(px(10.)).py(px(6.))
            })
            .when(density == PlaylistDensity::Compact, |row| {
                row.gap(px(10.))
                    .h(px(40.))
                    .min_h(px(40.))
                    .max_h(px(40.))
                    .overflow_hidden()
            })
            .when(density == PlaylistDensity::Nano, |row| {
                row.h(px(28.))
                    .min_h(px(28.))
                    .max_h(px(28.))
                    .overflow_hidden()
                    .px(px(8.))
            })
            .when(active || selected || flash > 0.0, |row| row.bg(row_color))
            .on_hover(Self::hover_listener(element_id.clone(), cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let element_id = element_id.clone();
                    move |this, event: &gpui::MouseDownEvent, _, _cx| {
                        if can_drag {
                            this.press_at = Some(event.position);
                        }
                        this.arm(element_id.clone(), false);
                    }
                }),
            )
            .when(can_drag, {
                let drag_id = id.clone();
                let drag_ids = self.playlist_group(&id, cx);
                move |row| {
                    row.on_drag(
                        crate::ui::item_drag::PlaylistDrag {
                            ids: drag_ids,
                            grabbed: drag_id,
                        },
                        crate::ui::item_drag::spawn_playlist_ghost(),
                    )
                }
            })
            .on_mouse_up(
                MouseButton::Left,
                cx.listener({
                    let element_id = element_id.clone();
                    move |this, event: &gpui::MouseUpEvent, window, cx| {
                        if !this.armed(&element_id) {
                            return;
                        }
                        if this.select_playlist_click(&id, event.modifiers, cx) {
                            cx.notify();
                            return;
                        }
                        this.select_view(LibraryView::Playlist(id.clone()), window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let id = playlist.id.clone();
                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_playlist_menu(id.clone(), event.position, window, cx);
                    }
                }),
            )
            .when(density == PlaylistDensity::Normal, |row| {
                row.child(self.playlist_mark(
                    playlist.id.clone(),
                    playlist.cover.clone(),
                    count > 0,
                    38.,
                    show_bars && !editing,
                    cx,
                ))
            })
            .when(density == PlaylistDensity::Compact, |row| {
                row.child(self.playlist_mark(
                    playlist.id.clone(),
                    playlist.cover.clone(),
                    count > 0,
                    28.,
                    show_bars && !editing,
                    cx,
                ))
            })
            .child(crate::ui::components::playlist_text(
                if editing {
                    div()
                        .flex()
                        .w_full()
                        .h(px(20.))
                        .px(px(4.))
                        .rounded(px(3.))
                        .bg(theme::bg_elevated())
                        .border_1()
                        .border_color(theme::accent())
                        .on_mouse_down(MouseButton::Left, |_: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_up(MouseButton::Left, |_: &gpui::MouseUpEvent, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(self.rename_field.clone())
                        .into_any_element()
                } else {
                    div()
                        .id(SharedString::from(format!("playlist-name-{}", playlist.id)))
                        .text_size(px(12.))
                        .when(density != PlaylistDensity::Nano, |name| {
                            name.line_height(px(14.))
                        })
                        .font_weight(if density == PlaylistDensity::Normal {
                            gpui::FontWeight::MEDIUM
                        } else {
                            gpui::FontWeight::SEMIBOLD
                        })
                        .text_color(name_color)
                        .truncate()
                        .child(playlist.name)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                                if event.click_count < 2 {
                                    return;
                                }
                                cx.stop_propagation();
                                this.armed_ui = None;
                                this.press_at = None;
                                this.begin_rename(rename_id.clone(), window, cx);
                            }),
                        )
                        .into_any_element()
                },
                (density != PlaylistDensity::Nano).then(|| count_label(count)),
                density == PlaylistDensity::Compact,
            ))
            .when(density == PlaylistDensity::Nano && !editing, |row| {
                row.child(self.edge_meter(SharedString::from(playlist.id.as_str()), show_bars, cx))
            })
            .when(selected, |row| {
                row.child(crate::ui::track_list::selection_ring())
            })
            .with_spring(
                SharedString::from(format!("{element_id}-hover")),
                Self::smooth_spring(hovered && !drop_here),
                move |row, phase| {
                    if active || selected || flash > 0.0 {
                        row
                    } else {
                        row.bg(theme::hover().opacity(phase.0))
                    }
                },
            );
        let slide_id = SharedString::from(format!("{element_id}-slide-{}", self.reorder_epoch));
        div()
            .relative()
            .w_full()
            .h(px(slot_h))
            .min_h(px(slot_h))
            .max_h(px(slot_h))
            .flex_shrink_0()
            .when(!lifted || !show_face, move |slot| {
                slot.child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .bottom(px(0.))
                        .left(px(6.))
                        .right(px(6.))
                        .child(self.playlist_drop_canvas(drop_id, drop_name, cx)),
                )
            })
            .when(show_face, move |slot| {
                slot.child(if held.is_some() {
                    div()
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .top(px(delta))
                        .flex()
                        .flex_col()
                        .child(row)
                        .into_any_element()
                } else {
                    div()
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .flex()
                        .flex_col()
                        .with_spring(slide_id, Self::smooth_spring_px(delta), |row, top| {
                            row.top(top)
                        })
                        .child(row)
                        .into_any_element()
                })
            })
            .into_any_element()
    }

    pub(crate) fn select_view(
        &mut self,
        view: LibraryView,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.session.read(cx).view.clone();
        self.swap_view_scroll(&previous, &view, cx);
        self.clear_selection();
        self.session.update(cx, |session, cx| {
            session.set_view(view.clone());
            cx.notify();
        });
        self.open_view = view;
        self.focus.focus(window, cx);
    }

    /// Playlists an action on `id` applies to: the selection when `id` is part
    /// of it, otherwise just `id`. Kept in sidebar order.
    pub(crate) fn playlist_group(&self, id: &str, cx: &gpui::App) -> Vec<String> {
        if self.selected_playlists.len() < 2 || !self.selected_playlists.iter().any(|p| p == id) {
            return vec![id.to_string()];
        }
        self.session
            .read(cx)
            .playlists
            .iter()
            .filter(|playlist| self.selected_playlists.contains(&playlist.id))
            .map(|playlist| playlist.id.clone())
            .collect()
    }

    /// Ctrl/Cmd toggles one playlist, Shift selects the range from the anchor.
    /// Returns false for a plain click, which opens the playlist.
    fn select_playlist_click(
        &mut self,
        id: &str,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let toggle = modifiers.control || modifiers.platform;
        if modifiers.shift {
            let range = {
                let session = self.session.read(cx);
                let at = |key: &str| session.playlists.iter().position(|p| p.id == key);
                let anchor = self
                    .playlist_anchor
                    .clone()
                    .filter(|anchor| at(anchor).is_some())
                    .unwrap_or_else(|| id.to_string());
                let (Some(from), Some(to)) = (at(&anchor), at(id)) else {
                    return false;
                };
                session.playlists[from.min(to)..=from.max(to)]
                    .iter()
                    .map(|playlist| playlist.id.clone())
                    .collect::<Vec<_>>()
            };
            if toggle {
                for playlist in range {
                    if !self.selected_playlists.contains(&playlist) {
                        self.selected_playlists.push(playlist);
                    }
                }
            } else {
                self.selected_playlists = range;
            }
            if self.playlist_anchor.is_none() {
                self.playlist_anchor = Some(id.to_string());
            }
            return true;
        }
        if toggle {
            if let Some(at) = self.selected_playlists.iter().position(|p| p == id) {
                self.selected_playlists.remove(at);
            } else {
                self.selected_playlists.push(id.to_string());
            }
            self.playlist_anchor = Some(id.to_string());
            return true;
        }
        false
    }
}

pub(crate) const PLAYLIST_LIST_PAD_TOP: f32 = 6.;
const PLAYLIST_LIST_PAD_BOTTOM: f32 = 6.;

pub(crate) fn playlist_slot_h(density: PlaylistDensity) -> f32 {
    match density {
        // py 6 + cover 38.
        PlaylistDensity::Normal => 50.,
        PlaylistDensity::Compact => 40.,
        PlaylistDensity::Nano => 28.,
    }
}

fn count_label(count: usize) -> String {
    if count == 1 {
        "1 track".into()
    } else {
        format!("{count} tracks")
    }
}

fn page_icon(data: &[u8]) -> AnyElement {
    if data.is_empty() {
        return div().size(px(16.)).into_any_element();
    }
    svg()
        .data(data)
        .text_color(rgb_to_hsla(theme::text()))
        .w(px(16.))
        .h(px(16.))
        .flex_shrink_0()
        .into_any_element()
}
