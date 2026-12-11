//! Shared building blocks of the library UI.
//!
//! The main window and plugin pages both draw tracks, likes and playlists.
//! [`LikeButton`] is the heart. The functions here take plain values, so they
//! work the same wherever they are used.

mod like_button;

pub(crate) use like_button::LikeButton;

use gpui::{div, prelude::*, px, AnyElement, FontWeight, IntoElement, ParentElement, Styled};

use crate::ui::theme;

/// Cover, title and artist of a track row (the left, flexible cell).
pub(crate) fn track_title_cell(
    cover: AnyElement,
    title: String,
    artist: String,
    current: bool,
) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .min_w(px(0.))
        .mr(px(6.))
        .items_center()
        .gap(px(10.))
        .child(cover)
        .child(
            div()
                .flex()
                .flex_col()
                .justify_center()
                .top(px(1.))
                .gap(px(2.))
                .min_w(px(0.))
                .overflow_hidden()
                .child(
                    div()
                        // The paint layer is the line box. 13px Google Sans
                        // needs ~16.3px and a Segoe UI fallback ~17.3px, so
                        // 15px shaved the bottoms of letters.
                        .h(px(18.))
                        .flex_shrink_0()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if current {
                            theme::accent()
                        } else {
                            theme::text()
                        })
                        .whitespace_nowrap()
                        .truncate()
                        .child(title),
                )
                .child(
                    div()
                        // 18 + 17 line boxes sit 3px further apart than the
                        // old 15 + 14 ones. This cancels that, so the
                        // baselines stay put while descenders still fit.
                        .mt(px(-3.))
                        .h(px(17.))
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(theme::text_muted())
                        .whitespace_nowrap()
                        .truncate()
                        .child(artist),
                ),
        )
        .into_any_element()
}

/// Name and optional track count of a playlist row (the text column).
pub(crate) fn playlist_text(name: AnyElement, count: Option<String>, tight: bool) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .overflow_hidden()
        .gap(px(if tight { 0. } else { 2. }))
        .child(name)
        .when_some(count, |col, count| {
            col.child(
                div()
                    .text_size(px(10.))
                    .line_height(px(12.))
                    .text_color(theme::text_muted())
                    .child(count),
            )
        })
        .into_any_element()
}
