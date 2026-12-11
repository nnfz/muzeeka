//! The like heart used by the track list, the transport bar, fullscreen, and
//! plugin pages.
//!
//! The glyph is `heart.json`. A like plays it forward and rests on
//! the last frame. An unlike plays it backward and rests on the first. A heart
//! that is already liked opens on the last frame. Library hearts of one track
//! share that playback, so the row and the transport bar move together.

use gpui::{
    div, prelude::*, px, rgb, AnimationExt, AnyElement, Context, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseUpEvent, ParentElement, Rgba, SharedString, Styled,
};

use crate::ui::icons::HEART_LOTTIE;
use crate::ui::lottie::{Lottie, Rest};
use crate::ui::main_window::MainWindow;
use crate::ui::session::TrackId;
use crate::ui::theme;

/// Heart button. Chain the size and color, then [`Self::track`] or [`Self::show`].
///
/// The slot is 22px and the glyph 14px unless changed. At rest the heart uses
/// `idle` (muted text). Hover eases the tint to `#e25555` and back in about a
/// tenth of a second. A click that started on the heart runs the toggle: forward
/// when it becomes liked, backward when it does not.
#[must_use = "call .track() or .show() to draw the heart"]
pub(crate) struct LikeButton {
    id: SharedString,
    /// Playback key. Library hearts of one track share it.
    anim: SharedString,
    liked: bool,
    slot: f32,
    icon_size: f32,
    idle: Rgba,
    stop_row_click: bool,
}

impl LikeButton {
    pub(crate) fn new(id: impl Into<SharedString>, liked: bool) -> Self {
        let id = id.into();
        Self {
            anim: id.clone(),
            id,
            liked,
            slot: 22.,
            icon_size: 14.,
            idle: theme::text_muted(),
            stop_row_click: false,
        }
    }

    /// Hit target, in pixels. The glyph stays [`Self::icon_size`].
    pub(crate) fn slot(mut self, slot: f32) -> Self {
        self.slot = slot;
        self
    }

    /// Glyph box, in pixels.
    pub(crate) fn icon_size(mut self, icon_size: f32) -> Self {
        self.icon_size = icon_size;
        self
    }

    /// Color while the pointer is elsewhere.
    pub(crate) fn idle(mut self, idle: Rgba) -> Self {
        self.idle = idle;
        self
    }

    /// Swallow the press so a parent row does not also activate.
    ///
    /// The heart then stays full size. Without this, a press scales it down.
    pub(crate) fn stop_row_click(mut self, stop: bool) -> Self {
        self.stop_row_click = stop;
        self
    }

    /// Heart for a library track. A completed click toggles its like.
    pub(crate) fn track(
        mut self,
        window: &MainWindow,
        track_id: TrackId,
        cx: &mut Context<MainWindow>,
    ) -> AnyElement {
        self.anim = SharedString::from(format!("like-track-{}", track_id.0));
        self.show(window, cx, move |this, cx| {
            this.session.update(cx, |session, cx| {
                session.toggle_like(track_id);
                cx.notify();
            });
        })
    }

    /// Heart with a custom toggle. Plugin pages use this for their own controls.
    pub(crate) fn show(
        self,
        window: &MainWindow,
        cx: &mut Context<MainWindow>,
        toggle: impl Fn(&mut MainWindow, &mut Context<MainWindow>) + 'static,
    ) -> AnyElement {
        let LikeButton {
            id,
            anim,
            liked,
            slot,
            icon_size,
            idle,
            stop_row_click,
        } = self;
        let hovered = window.hovered_ui.as_ref() == Some(&id);
        let button_id = id.clone();
        let down_id = id.clone();
        let release_id = id.clone();
        let play_id = anim.clone();
        let stage = window.lottie.clone();
        let on_down = cx.listener(move |this, _: &MouseDownEvent, _, cx| {
            if stop_row_click {
                cx.stop_propagation();
            }
            let shrink = !stop_row_click;
            this.arm(down_id.clone(), shrink);
            if shrink {
                cx.notify();
            }
        });
        let on_up = cx.listener(move |this, _: &MouseUpEvent, _, cx| {
            if !this.armed(&release_id) {
                return;
            }
            // `liked` is the state before this click. The run has to be in place
            // before the toggle, so the next paint already matches the new heart.
            this.lottie.update(cx, |stage, _| {
                stage.play(play_id.clone(), HEART_LOTTIE, !liked);
            });
            toggle(this, cx);
        });
        let on_hover = MainWindow::hover_listener(id, cx);
        let press_id = SharedString::from(format!("{button_id}-press"));
        let tint_id = SharedString::from(format!("{button_id}-tint"));
        let heart_id = anim;
        let hover = rgb(0xe25555);
        let glyphs = move |scale: f32| {
            let stage = stage.clone();
            let heart_id = heart_id.clone();
            div().with_spring(
                tint_id.clone(),
                MainWindow::tint_spring(hovered),
                move |frame, phase| {
                    frame.child(
                        Lottie::new(heart_id, HEART_LOTTIE)
                            .size(icon_size)
                            .scale(scale)
                            .tint(mix_rgba(idle, hover, phase.0))
                            .rest(if liked { Rest::Last } else { Rest::First })
                            .glyph(stage),
                    )
                },
            )
        };
        let button = div()
            .id(button_id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(slot))
            .cursor_pointer()
            .on_hover(on_hover)
            .on_mouse_down(MouseButton::Left, on_down)
            .on_mouse_up(MouseButton::Left, on_up);
        if stop_row_click {
            button.rounded_sm().child(glyphs(1.0)).into_any_element()
        } else {
            button
                .child(
                    div()
                        .size(px(slot))
                        .flex()
                        .items_center()
                        .justify_center()
                        .with_animation(press_id, MainWindow::row_fade(), move |frame, phase| {
                            frame
                                .child(glyphs(MainWindow::press_scale(gpui::AnimationPhase(phase))))
                        }),
                )
                .into_any_element()
        }
    }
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
