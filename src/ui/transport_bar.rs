use gpui::{
    canvas, div, prelude::*, px, relative, Animation, AnimationExt, AnyElement, Bounds, ColorExt,
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, SharedString,
    Styled,
};
use std::time::Duration;

use crate::ui::components::LikeButton;
use crate::ui::cover::cover_art;
use crate::ui::icons::{self, icon_scaled, scaled_disc};
use crate::ui::main_window::{MainWindow, SliderDrag};
use crate::ui::session::{self, OrderMode, RepeatMode, TrackId};
use crate::ui::theme;

const TRANSPORT_LABEL_CHARS: usize = 40;

fn attach_bar_drag(
    element: gpui::Stateful<gpui::Div>,
    drag: crate::ui::item_drag::TrackDrag,
    cx: &mut Context<MainWindow>,
) -> gpui::Stateful<gpui::Div> {
    element
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                this.press_at = Some(event.position);
            }),
        )
        .on_drag(drag, crate::ui::item_drag::spawn_track_ghost())
        .external_drag_payload(crate::ui::item_drag::file_drag_payload)
}

fn attach_track_menu(
    element: gpui::Stateful<gpui::Div>,
    cx: &mut Context<MainWindow>,
) -> gpui::Stateful<gpui::Div> {
    element.on_mouse_down(
        MouseButton::Right,
        cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
            cx.stop_propagation();
            let Some(id) = this.session.read(cx).current_track().map(|track| track.id) else {
                return;
            };
            this.open_track_menu(id, event.position, window, cx);
        }),
    )
}

fn limit_label(text: &str) -> String {
    if text.chars().count() <= TRANSPORT_LABEL_CHARS {
        return text.to_string();
    }
    let mut shortened: String = text.chars().take(TRANSPORT_LABEL_CHARS - 1).collect();
    shortened.truncate(shortened.trim_end().len());
    shortened.push('…');
    shortened
}

impl MainWindow {
    pub(crate) fn transport(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            title,
            artist,
            time,
            duration,
            progress,
            playing,
            has_track,
            order,
            repeat,
            volume,
            cover,
            current_like,
            bar_drag,
        ) = {
            let session = self.session.read(cx);
            let title = session
                .current_track()
                .map(|track| limit_label(&track.title))
                .unwrap_or_else(|| "Nothing playing".into());
            let artist = session
                .current_track()
                .map(|track| limit_label(&track.artist))
                .unwrap_or_default();
            let time = if self.show_remaining {
                let length = session
                    .current_track()
                    .map(|track| track.duration)
                    .unwrap_or(0.0);
                session::format_remaining(session.position, length)
            } else {
                session::format_time(session.position)
            };
            let duration = session
                .current_track()
                .map(|track| session::format_time(track.duration))
                .unwrap_or_else(|| "0:00".into());
            (
                title,
                artist,
                time,
                duration,
                session.progress(),
                session.playing,
                session.current.is_some(),
                if session.shuffle {
                    Some(session.order_mode)
                } else {
                    None
                },
                session.repeat,
                session.volume,
                session
                    .current_track()
                    .and_then(|track| track.cover.clone()),
                session.current_track().map(|track| (track.id, track.liked)),
                {
                    let source = session.drag_source();
                    session
                        .current_track()
                        .map(|track| crate::ui::item_drag::TrackDrag {
                            ids: vec![track.id],
                            grabbed: track.id,
                            source,
                            paths: vec![std::path::PathBuf::from(crate::ui::menu::file_on_disk(
                                &track.path,
                            ))],
                            from_bar: true,
                        })
                },
            )
        };

        div()
            .absolute()
            .left(px(8.))
            .right(px(8.))
            .bottom(px(8.))
            .h(px(86.))
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(theme::bg_surface())
            .px(px(8.))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .child(self.now_playing(&title, &artist, cover, current_like, bar_drag, cx))
                    .child(self.transport_controls(playing, has_track, order, repeat, cx))
                    .child(self.volume_control(volume, cx)),
            )
            .child(self.progress_bar(progress, &time, &duration, cx))
            // The transport reads Session's live position directly. Tick it at
            // a modest fixed rate so the progress bar advances without
            // invalidating the entire window (and every visible list row).
            .with_animation(
                "transport-progress-tick",
                Animation::new(Duration::from_millis(200))
                    .repeat()
                    .with_max_fps(10.),
                |bar, _| bar,
            )
    }

    fn now_playing(
        &self,
        title: &str,
        artist: &str,
        cover: Option<std::path::PathBuf>,
        current_like: Option<(TrackId, bool)>,
        bar_drag: Option<crate::ui::item_drag::TrackDrag>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cover_el = div()
            .id("transport-cover")
            .flex_shrink_0()
            .cursor_pointer()
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                    let Some(at) = this.press_at else {
                        return;
                    };
                    let moved = event.position - at;
                    if moved.x.abs() > px(4.) || moved.y.abs() > px(4.) || this.item_drag.is_some()
                    {
                        return;
                    }
                    this.open_fullscreen(window, cx);
                }),
            )
            .child(cover_art(cover.as_deref(), 48.));
        let cover_el = match bar_drag.clone() {
            Some(drag) => attach_bar_drag(cover_el, drag, cx),
            None => cover_el,
        };
        let cover_el = attach_track_menu(cover_el, cx);
        let title_el = div()
            .id("transport-title")
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(theme::text())
            .truncate()
            .child(title.to_string());
        let title_el = match bar_drag {
            Some(drag) => attach_bar_drag(title_el, drag, cx),
            None => title_el,
        };
        let title_el = attach_track_menu(title_el, cx);
        div()
            .flex()
            .flex_1()
            .min_w(px(0.))
            .items_center()
            .gap(px(10.))
            .child(cover_el)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_shrink(1.)
                            .min_w(px(0.))
                            .overflow_hidden()
                            .child(title_el)
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .line_height(px(16.))
                                    .text_color(theme::text_muted())
                                    .truncate()
                                    .child(artist.to_string()),
                            ),
                    )
                    .when_some(current_like, |row, (track_id, liked)| {
                        row.child(
                            LikeButton::new(
                                SharedString::from(format!("transport-like-{}", track_id.0)),
                                liked,
                            )
                            .slot(58.)
                            .icon_size(16.)
                            .idle(theme::text())
                            .track(self, track_id, cx),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn transport_controls(
        &self,
        playing: bool,
        has_track: bool,
        order: Option<OrderMode>,
        repeat: RepeatMode,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mode = theme::text_secondary();
        let shuffle_icon = match order {
            Some(OrderMode::Random) => icons::RANDOM,
            Some(OrderMode::Shuffle) => icons::SHUFFLE,
            None => icons::SHUFFLE_OFF,
        };
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .child(self.mode_button(
                "shuffle",
                shuffle_icon,
                order.is_some(),
                cx,
                |this, _, cx| {
                    this.session.update(cx, |session, cx| {
                        session.toggle_shuffle();
                        cx.notify();
                    });
                },
            ))
            .child(self.glyph_button(
                "prev",
                icons::PREV,
                None,
                34.,
                20.,
                mode,
                cx,
                |this, _, cx| {
                    this.session.update(cx, |session, cx| {
                        session.prev();
                        cx.notify();
                    });
                },
            ))
            .child(self.glyph_button(
                "play",
                icons::PLAY,
                Some((icons::PAUSE, playing)),
                44.,
                30.,
                theme::text(),
                cx,
                move |this, _, cx| {
                    let queue = this
                        .session
                        .read(cx)
                        .visible_tracks("")
                        .into_iter()
                        .map(|track| track.id)
                        .collect();
                    this.session.update(cx, |session, cx| {
                        if has_track {
                            session.toggle_playback(queue);
                        } else {
                            session.toggle_playback(queue);
                        }
                        cx.notify();
                    });
                },
            ))
            .child(self.glyph_button(
                "next",
                icons::NEXT,
                None,
                34.,
                20.,
                mode,
                cx,
                |this, _, cx| {
                    this.session.update(cx, |session, cx| {
                        session.next();
                        cx.notify();
                    });
                },
            ))
            .child(self.mode_button(
                "repeat",
                match repeat {
                    RepeatMode::Off => icons::REPEAT_OFF,
                    RepeatMode::All => icons::REPEAT_ALL,
                    RepeatMode::One => icons::REPEAT_ONE,
                },
                repeat != RepeatMode::Off,
                cx,
                |this, _, cx| {
                    this.session.update(cx, |session, cx| {
                        session.cycle_repeat();
                        cx.notify();
                    });
                },
            ))
    }

    pub(crate) fn glyph_button(
        &self,
        id: &'static str,
        glyph: &'static [u8],
        swap: Option<(&'static [u8], bool)>,
        size: f32,
        icon_size: f32,
        color: gpui::Rgba,
        cx: &mut Context<Self>,
        action: impl Fn(&mut MainWindow, &mut gpui::Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let hovered = self.hovered_ui.as_deref() == Some(id);
        let pressed = self.pressed_ui.as_deref() == Some(id);
        let hover = control_hover(self.fullscreen.is_open());
        let hover_id = SharedString::from(format!("{id}-hover"));
        let on_hover = Self::hover_listener(SharedString::from(id), cx);
        let on_press = cx.listener(
            move |this: &mut MainWindow, _: &gpui::MouseDownEvent, _, cx| {
                // A caption hit would start a window move and swallow the release.
                cx.stop_propagation();
                this.arm(id, true);
                cx.notify();
            },
        );
        let on_release = cx.listener(
            move |this: &mut MainWindow, _: &gpui::MouseUpEvent, window, cx| {
                if this.armed(id) {
                    action(this, window, cx);
                }
            },
        );
        div()
            .id(id)
            .size(px(size))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_hover(on_hover)
            .on_mouse_down(MouseButton::Left, on_press)
            .on_mouse_up(MouseButton::Left, on_release)
            .child(div().with_spring(
                SharedString::from(format!("{id}-press")),
                Self::hover_spring(pressed),
                move |frame, phase| {
                    let scale = Self::press_scale(phase);
                    let mark = match swap {
                        Some((other, show_other)) => {
                            crossfade_icon(id, glyph, other, show_other, color, icon_size, scale)
                        }
                        None => icon_scaled(glyph, color, px(icon_size), scale).into_any_element(),
                    };
                    frame.child(button_face(
                        size,
                        scale,
                        hover_id.clone(),
                        hovered,
                        hover,
                        mark,
                    ))
                },
            ))
            .into_any_element()
    }

    fn mode_button(
        &self,
        id: &'static str,
        glyph: &'static [u8],
        active: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut MainWindow, &mut gpui::Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        self.glyph_button(
            id,
            glyph,
            None,
            32.,
            15.,
            if active {
                theme::accent()
            } else {
                theme::text_secondary()
            },
            cx,
            action,
        )
    }

    pub(crate) fn volume_control(
        &mut self,
        volume: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_1()
            .items_center()
            .justify_end()
            .gap(px(12.))
            .child({
                let id = "mute";
                let hovered = self.hovered_ui.as_deref() == Some(id);
                let pressed = self.pressed_ui.as_deref() == Some(id);
                let hover_id = SharedString::from(format!("{id}-hover"));
                let hover = control_hover(self.fullscreen.is_open());
                let volume = volume;
                div()
                    .id(id)
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .size(px(32.))
                    .cursor_pointer()
                    .on_hover(Self::hover_listener(SharedString::from(id), cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.arm("mute", true);
                            cx.notify();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                            if !this.armed("mute") {
                                return;
                            }
                            this.session.update(cx, |session, cx| {
                                session.toggle_mute();
                                cx.notify();
                            });
                        }),
                    )
                    .child(div().with_spring(
                        SharedString::from("mute-press"),
                        Self::hover_spring(pressed),
                        move |frame, phase| {
                            let scale = Self::press_scale(phase);
                            frame.child(button_face(
                                32.,
                                scale,
                                hover_id.clone(),
                                hovered,
                                hover,
                                volume_icon(volume, scale),
                            ))
                        },
                    ))
            })
            .child(self.slider("volume", volume, SliderDrag::Volume, theme::accent(), cx))
    }

    pub(crate) fn progress_bar(
        &mut self,
        progress: f32,
        time: &str,
        duration: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .pb(px(4.))
            .child(self.time_label("time-elapsed", time, true, cx))
            .child(div().flex_1().min_w(px(0.)).child(self.slider(
                "progress",
                progress,
                SliderDrag::Progress,
                theme::accent(),
                cx,
            )))
            .child(self.time_label("time-total", duration, false, cx))
    }

    fn slider(
        &mut self,
        id: &'static str,
        value: f32,
        kind: SliderDrag,
        fill: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.entity().clone();
        let kind_for_bounds = kind;
        let dragging = self.drag == Some(kind);
        let hover_id = SharedString::from(id);
        let show_thumb = dragging || self.hovered_ui.as_ref() == Some(&hover_id);
        let track = slider_track(self.fullscreen.is_open());
        let show_percent =
            kind == SliderDrag::Volume && (dragging || self.session.read(cx).volume_hud_visible());
        div()
            .id(id)
            .group(id)
            .on_hover(Self::hover_listener(hover_id, cx))
            .relative()
            .w(px(if kind == SliderDrag::Volume { 100. } else { 0. }))
            .when(kind == SliderDrag::Progress, |bar| bar.w_full())
            .h(px(14.))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.drag = Some(kind);
                    this.drag_to(event.position.x, cx);
                }),
            )
            .on_scroll_wheel(
                cx.listener(move |this, event: &gpui::ScrollWheelEvent, _, cx| {
                    let delta_y = match event.delta {
                        gpui::ScrollDelta::Lines(point) => point.y,
                        gpui::ScrollDelta::Pixels(point) => point.y.as_f32(),
                    };
                    if delta_y == 0.0 {
                        return;
                    }
                    cx.stop_propagation();
                    match kind {
                        SliderDrag::Volume => {
                            let step = if delta_y > 0.0 { 0.05 } else { -0.05 };
                            this.session.update(cx, |session, cx| {
                                session.set_volume(session.volume + step);
                                cx.notify();
                            });
                        }
                        SliderDrag::Progress => {
                            let step = if delta_y > 0.0 { 5.0 } else { -5.0 };
                            this.session.update(cx, |session, cx| {
                                session.seek_by(step);
                                cx.notify();
                            });
                        }
                    }
                }),
            )
            .child(
                canvas(
                    move |bounds, _window, app| {
                        this.update(app, |view, _cx| {
                            view.set_slider_bounds(kind_for_bounds, bounds)
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.)),
            )
            .child({
                let (track_h, track_top) = if kind == SliderDrag::Progress {
                    (px(4.), px(4.5))
                } else {
                    (px(4.), px(5.5))
                };
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .top(track_top)
                    .h(track_h)
                    .rounded_full()
                    .bg(track)
                    .child(div().h_full().w(relative(value)).rounded_full().bg(fill))
            })
            .child({
                let thumb_top = if kind == SliderDrag::Progress {
                    px(0.5)
                } else {
                    px(1.5)
                };
                div()
                    .absolute()
                    .top(thumb_top)
                    .left(relative(value))
                    .ml(px(-6.))
                    .size(px(12.))
                    .rounded_full()
                    .bg(gpui::rgb(0xffffff))
                    .with_spring(
                        SharedString::from(format!("{id}-thumb")),
                        Self::hover_spring(show_thumb),
                        |thumb, phase| thumb.opacity(phase.0),
                    )
            })
            .when(kind == SliderDrag::Volume, |slider| {
                slider.child(self.volume_percent(value, show_percent))
            })
            .into_any_element()
    }

    /// Volume percent above the thumb. Enter rises a little and fades in.
    /// Exit continues up from the resting spot and fades out. A newly mounted
    /// slider, such as the fullscreen bar, starts hidden so a finished tip
    /// does not replay that exit.
    fn volume_percent(&self, value: f32, show: bool) -> AnyElement {
        const TRAVEL: f32 = 6.;
        const REST: f32 = 14.;
        div()
            .absolute()
            .left(relative(value))
            .ml(px(-20.))
            .w(px(40.))
            .flex()
            .justify_center()
            .py(px(2.))
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .child(format!("{}%", (value * 100.0).round() as i32))
            .with_spring(
                "volume-percent",
                Self::smooth_spring(show).from(false),
                move |tip, phase| {
                    let t = phase.0.clamp(0.0, 1.0);
                    // Settled-hidden parks below at opacity 0. The exit path
                    // stays upward until the label is clear, then the park
                    // jumps while it cannot be seen.
                    let bottom = if show || t < 0.02 {
                        REST - TRAVEL * (1.0 - t)
                    } else {
                        REST + TRAVEL * (1.0 - t)
                    };
                    tip.bottom(px(bottom)).opacity(t)
                },
            )
            .into_any_element()
    }

    pub(crate) fn set_slider_bounds(&mut self, kind: SliderDrag, bounds: Bounds<Pixels>) {
        match kind {
            SliderDrag::Progress => self.progress_bounds = bounds,
            SliderDrag::Volume => self.volume_bounds = bounds,
        }
    }

    pub(crate) fn drag_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(kind) = self.drag else {
            return;
        };
        let bounds = match kind {
            SliderDrag::Progress => self.progress_bounds,
            SliderDrag::Volume => self.volume_bounds,
        };
        let fraction = fraction_at(bounds, x);
        self.session.update(cx, |session, cx| {
            match kind {
                SliderDrag::Progress => session.seek(fraction),
                SliderDrag::Volume => session.set_volume(fraction),
            }
            cx.notify();
        });
    }

    fn time_label(
        &mut self,
        id: &'static str,
        label: &str,
        align_end: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let arm_id = SharedString::from(id);
        let release_id = arm_id.clone();
        seek_time(label, &time_slot(label), align_end)
            .id(id)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.arm(arm_id.clone(), false);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed(&release_id) {
                        return;
                    }
                    this.show_remaining = !this.show_remaining;
                    session::store_remaining_time(this.show_remaining);
                    cx.notify();
                }),
            )
    }
}

fn time_slot(label: &str) -> String {
    label
        .chars()
        .map(|ch| if ch == ':' || ch == '-' { ch } else { '0' })
        .collect()
}

fn seek_time(label: &str, slot: &str, align_end: bool) -> gpui::Div {
    let features = gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));
    div()
        .relative()
        .flex_shrink_0()
        .child(time_text(slot, features.clone()).invisible())
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .when(align_end, |row| row.justify_end())
                .child(time_text(label, features)),
        )
}

fn time_text(label: &str, features: gpui::FontFeatures) -> gpui::Div {
    div()
        .text_size(px(10.))
        .text_color(theme::text_secondary())
        .font_features(features)
        .child(label.to_string())
}

fn crossfade_icon(
    id: &'static str,
    off: &'static [u8],
    on: &'static [u8],
    show_on: bool,
    color: gpui::Rgba,
    icon_size: f32,
    scale: f32,
) -> AnyElement {
    div()
        .relative()
        .size(px(icon_size))
        .with_spring(
            SharedString::from(format!("{id}-glyph")),
            MainWindow::hover_spring(show_on),
            move |stack, phase| {
                let t = phase.0.clamp(0.0, 1.0);
                stack
                    .child(faded_glyph(off, color, icon_size, scale, 1.0 - t))
                    .child(faded_glyph(on, color, icon_size, scale, t))
            },
        )
        .into_any_element()
}

fn faded_glyph(
    data: &'static [u8],
    color: gpui::Rgba,
    icon_size: f32,
    scale: f32,
    opacity: f32,
) -> AnyElement {
    div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .size(px(icon_size))
        .flex()
        .items_center()
        .justify_center()
        .opacity(opacity)
        .child(icon_scaled(data, color, px(icon_size), scale))
        .into_any_element()
}

fn control_hover(fullscreen: bool) -> gpui::Rgba {
    if fullscreen {
        theme::white().opacity(0.16)
    } else {
        theme::hover()
    }
}

fn slider_track(fullscreen: bool) -> gpui::Rgba {
    if fullscreen {
        theme::white().opacity(0.16)
    } else {
        theme::bg_elevated()
    }
}

fn button_face(
    size: f32,
    scale: f32,
    hover_id: SharedString,
    hovered: bool,
    hover: gpui::Rgba,
    mark: impl IntoElement,
) -> impl IntoElement {
    div()
        .relative()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .with_spring(
                    hover_id,
                    MainWindow::hover_spring(hovered),
                    move |layer, phase| {
                        layer.child(scaled_disc(hover.opacity(phase.0), px(size), scale))
                    },
                ),
        )
        .child(mark)
}

fn volume_icon(volume: f32, scale: f32) -> impl IntoElement {
    let color = theme::text_secondary();
    let size = px(16.);
    let layer = |glyph| {
        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size(size)
            .flex()
            .items_center()
            .justify_center()
            .child(icon_scaled(glyph, color, size, scale))
    };
    div()
        .relative()
        .size(size)
        .child(icon_scaled(icons::VOL_MIN, color, size, scale))
        .when(volume > 0.33, |stack| stack.child(layer(icons::VOL_MED)))
        .when(volume > 0.66, |stack| stack.child(layer(icons::VOL_MAX)))
        .when(volume <= 0.0, |stack| stack.child(layer(icons::MUTE)))
}

fn fraction_at(bounds: Bounds<Pixels>, x: Pixels) -> f32 {
    let width = bounds.size.width;
    if width < px(1.) {
        return 0.0;
    }
    ((x - bounds.left()) / width).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::{limit_label, time_slot};

    #[test]
    fn transport_labels_stop_at_22_chars() {
        assert_eq!(limit_label("короткий"), "короткий");
        assert_eq!(limit_label(&"a".repeat(22)), "a".repeat(22));
        let limited = limit_label("абвгдеёжзийклмнопрстуфхцчшщъыьэюя");
        assert_eq!(limited.chars().count(), 22);
        assert!(limited.ends_with('…'));
        assert_eq!(
            &limited[..limited.len() - "…".len()],
            "абвгдеёжзийклмнопрсту"
        );
    }

    #[test]
    fn elapsed_time_is_not_padded_to_the_duration() {
        assert_eq!(time_slot("0:12"), "0:00");
        assert_eq!(time_slot("1:02:03"), "0:00:00");
        assert_eq!(time_slot("-1:35"), "-0:00");
        assert_eq!(time_slot("-1:02:03"), "-0:00:00");
        assert_ne!(time_slot("0:12").len(), time_slot("1:02:03").len());
    }
}
