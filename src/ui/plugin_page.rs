use gpui::{
    div, img, prelude::*, px, rgb_to_hsla, svg, AnyElement, Context, InteractiveElement,
    IntoElement, MouseButton, ObjectFit, ParentElement, SharedString, Styled,
};

use crate::ui::components::{playlist_text, track_title_cell};
use crate::ui::cover::cover_art;
use crate::ui::main_window::MainWindow;
use crate::ui::session::{
    self, PageAlign, PageAxis, PageBlock, PageFill, PageFrame, PageJustify, PageScroll, PluginPage,
};
use crate::ui::theme;
use crate::ui::track_list::like_face;

impl MainWindow {
    pub(crate) fn plugin_page_content(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = {
            let session = self.session.read(cx);
            match &session.view {
                session::LibraryView::PluginPage(id) => session
                    .plugin_pages
                    .iter()
                    .find(|page| &page.id == id)
                    .cloned(),
                _ => None,
            }
        };
        let title = page
            .as_ref()
            .map(|page| page.name.clone())
            .unwrap_or_else(|| "Plugin".to_string());

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .rounded_md()
            .bg(theme::bg_surface())
            .overflow_hidden()
            .child(page_header(title))
            .child(match page {
                Some(page) => self.page_body(&page, cx).into_any_element(),
                None => page_closed().into_any_element(),
            })
    }

    fn page_body(&self, page: &PluginPage, cx: &mut Context<Self>) -> AnyElement {
        let mut slot = 0u32;
        let mut blocks = Vec::with_capacity(page.blocks.len());
        for block in &page.blocks {
            blocks.push(self.page_block(&page.id, block, &mut slot, cx));
        }
        div()
            .flex_1()
            .min_h(px(0.))
            .id(SharedString::from(format!("plugin-page-body-{}", page.id)))
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .children(blocks)
            .into_any_element()
    }

    fn page_block(
        &self,
        page_id: &str,
        block: &PageBlock,
        slot: &mut u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match block {
            PageBlock::Heading(text) => div()
                .text_size(px(16.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(text.clone())
                .into_any_element(),
            PageBlock::Text { text, muted } => div()
                .text_size(px(13.))
                .text_color(if *muted {
                    theme::text_muted()
                } else {
                    theme::text()
                })
                .child(text.clone())
                .into_any_element(),
            PageBlock::Row { label, value } => div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::text())
                        .child(label.clone()),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::text_muted())
                        .child(value.clone()),
                )
                .into_any_element(),
            PageBlock::Button { id, label } => self.page_button(page_id, id, label, cx),
            PageBlock::Toggle { id, label, on } => self.page_toggle(page_id, id, label, *on, cx),
            PageBlock::Div(frame) => self.page_div(page_id, frame, slot, cx),
            PageBlock::Svg { data, size } => page_svg(data, *size),
            PageBlock::Image {
                src,
                width,
                height,
                radius,
            } => page_image(src, *width, *height, *radius),
            PageBlock::Track {
                id,
                title,
                artist,
                album,
                duration,
                cover,
                current,
                liked,
            } => self.page_track(
                page_id,
                id,
                title,
                artist,
                album,
                *duration,
                cover.as_deref(),
                *current,
                *liked,
                cx,
            ),
            PageBlock::Like { id, liked } => self.page_like(page_id, id, *liked, cx),
            PageBlock::Playlist {
                id,
                name,
                count,
                cover,
                active,
            } => self.page_playlist(page_id, id, name, *count, cover.as_deref(), *active, cx),
        }
    }

    /// A library-style heart whose presses come back to the plugin as `toggle`.
    fn page_like(
        &self,
        page_id: &str,
        control_id: &str,
        liked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element_id = SharedString::from(format!("page-like-{page_id}-{control_id}"));
        let page = page_id.to_string();
        let control = control_id.to_string();
        let handlers = self.like_handlers_with(element_id, false, cx, move |this, cx| {
            this.session.update(cx, |session, cx| {
                session.plugin_page_toggle(&page, &control);
                cx.notify();
            });
        });
        like_face(handlers, liked, 22., 14., theme::text_muted(), false)
    }

    /// A library-style track row. A click sends `click`; the heart sends `toggle`.
    #[allow(clippy::too_many_arguments)]
    fn page_track(
        &self,
        page_id: &str,
        control_id: &str,
        title: &str,
        artist: &str,
        album: &str,
        duration: u32,
        cover: Option<&str>,
        current: bool,
        liked: Option<bool>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element_id = SharedString::from(format!("page-track-{page_id}-{control_id}"));
        let hover_id = element_id.clone();
        let arm_id = element_id.clone();
        let release_id = element_id.clone();
        let hovered = self.hovered_ui.as_ref() == Some(&element_id);
        let cover_el = match cover {
            Some(src) => page_image(src, 40, 40, 4),
            None => cover_art(None, 40.),
        };
        let like = liked.map(|liked| {
            let like_id = SharedString::from(format!("page-track-like-{page_id}-{control_id}"));
            let page = page_id.to_string();
            let control = control_id.to_string();
            let handlers = self.like_handlers_with(like_id, true, cx, move |this, cx| {
                this.session.update(cx, |session, cx| {
                    session.plugin_page_toggle(&page, &control);
                    cx.notify();
                });
            });
            like_face(handlers, liked, 22., 14., theme::text_muted(), true)
        });
        let page = page_id.to_string();
        let control = control_id.to_string();
        div()
            .id(element_id)
            .flex()
            .items_center()
            .w_full()
            .h(px(52.))
            .min_h(px(52.))
            .px(px(8.))
            .rounded_md()
            .cursor_pointer()
            .when(current, |row| row.bg(theme::accent_soft()))
            .when(!current && hovered, |row| row.bg(theme::hover()))
            .on_hover(Self::hover_listener(hover_id, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(arm_id.clone(), false);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed(release_id.as_ref()) {
                        return;
                    }
                    this.session.update(cx, |session, cx| {
                        session.plugin_page_activate(&page, &control);
                        cx.notify();
                    });
                }),
            )
            .child(track_title_cell(
                cover_el,
                title.to_string(),
                artist.to_string(),
                current,
            ))
            .when(!album.is_empty(), |row| {
                row.child(
                    div()
                        .w(px(160.))
                        .flex_shrink_0()
                        .mr(px(6.))
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .whitespace_nowrap()
                        .truncate()
                        .child(album.to_string()),
                )
            })
            .when_some(like, |row, like| row.child(like))
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(44.))
                    .text_right()
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child(session::format_time(f64::from(duration))),
            )
            .into_any_element()
    }

    /// A sidebar-style playlist button. A click sends `click`.
    #[allow(clippy::too_many_arguments)]
    fn page_playlist(
        &self,
        page_id: &str,
        control_id: &str,
        name: &str,
        count: u32,
        cover: Option<&str>,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element_id = SharedString::from(format!("page-playlist-{page_id}-{control_id}"));
        let hover_id = element_id.clone();
        let arm_id = element_id.clone();
        let release_id = element_id.clone();
        let hovered = self.hovered_ui.as_ref() == Some(&element_id);
        let cover_el = match cover {
            Some(src) => page_image(src, 38, 38, 4),
            None => cover_art(None, 38.),
        };
        let name_color = if active {
            theme::accent()
        } else {
            theme::text()
        };
        let label = if count == 1 {
            "1 track".to_string()
        } else {
            format!("{count} tracks")
        };
        let page = page_id.to_string();
        let control = control_id.to_string();
        div()
            .id(element_id)
            .flex()
            .items_center()
            .gap(px(10.))
            .w_full()
            .px(px(6.))
            .py(px(6.))
            .rounded_md()
            .cursor_pointer()
            .when(active, |row| row.bg(theme::accent_soft()))
            .when(!active && hovered, |row| row.bg(theme::hover()))
            .on_hover(Self::hover_listener(hover_id, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(arm_id.clone(), false);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed(release_id.as_ref()) {
                        return;
                    }
                    this.session.update(cx, |session, cx| {
                        session.plugin_page_activate(&page, &control);
                        cx.notify();
                    });
                }),
            )
            .child(cover_el)
            .child(playlist_text(
                div()
                    .text_size(px(12.))
                    .line_height(px(14.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(name_color)
                    .truncate()
                    .child(name.to_string())
                    .into_any_element(),
                Some(label),
                false,
            ))
            .into_any_element()
    }

    fn page_div(
        &self,
        page_id: &str,
        frame: &PageFrame,
        slot: &mut u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut node = div().flex().min_w(px(0.));
        node = match frame.axis {
            PageAxis::Column => node.flex_col(),
            PageAxis::Row => node.flex_row(),
        };
        if frame.wrap {
            node = node.flex_wrap();
        }
        if frame.grow {
            node = node.flex_1().min_h(px(0.));
        }
        if frame.gap > 0 {
            node = node.gap(px(f32::from(frame.gap)));
        }
        if frame.pad > 0 {
            node = node.p(px(f32::from(frame.pad)));
        }
        if frame.radius > 0 {
            node = node.rounded(px(f32::from(frame.radius)));
        }
        node = match frame.align {
            PageAlign::Start => node.items_start(),
            PageAlign::Center => node.items_center(),
            PageAlign::End => node.items_end(),
            PageAlign::Stretch => node.items_stretch(),
        };
        node = match frame.justify {
            PageJustify::Start => node.justify_start(),
            PageJustify::Center => node.justify_center(),
            PageJustify::End => node.justify_end(),
            PageJustify::Between => node.justify_between(),
        };
        node = match frame.fill {
            PageFill::None => node,
            PageFill::Elevated => node.bg(theme::bg_elevated()),
            PageFill::Surface => node.bg(theme::bg_surface()),
            PageFill::Accent => node.bg(theme::accent()),
            PageFill::Soft => node.bg(theme::accent_soft()),
        };
        if let Some(width) = frame.width {
            // A set width is the card size. Shrink would squash covers instead of scrolling the shelf.
            node = node.w(px(f32::from(width))).flex_shrink_0();
        }
        if let Some(height) = frame.height {
            node = node.h(px(f32::from(height)));
        }
        let scroll_id = match frame.scroll {
            PageScroll::None => None,
            PageScroll::X | PageScroll::Y => {
                *slot += 1;
                Some(SharedString::from(format!(
                    "plugin-page-{page_id}-scroll-{slot}"
                )))
            }
        };
        let children: Vec<_> = frame
            .children
            .iter()
            .map(|child| self.page_block(page_id, child, slot, cx))
            .collect();
        match (frame.scroll, scroll_id) {
            (PageScroll::X, Some(id)) => node
                .id(id)
                .min_w(px(0.))
                .overflow_x_scroll()
                .children(children)
                .into_any_element(),
            (PageScroll::Y, Some(id)) => node
                .id(id)
                .min_w(px(0.))
                .min_h(px(0.))
                .overflow_y_scroll()
                .children(children)
                .into_any_element(),
            _ => node.children(children).into_any_element(),
        }
    }

    fn page_button(
        &self,
        page_id: &str,
        control_id: &str,
        label: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element_id = SharedString::from(format!("page-btn-{page_id}-{control_id}"));
        let arm_id = element_id.clone();
        let release_id = element_id.clone();
        let page_id = page_id.to_string();
        let control_id = control_id.to_string();
        div()
            .id(element_id)
            .h(px(28.))
            .px(px(10.))
            .flex()
            .items_center()
            .self_start()
            .rounded_md()
            .bg(theme::bg_elevated())
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(theme::text())
            .hover_style(|style| style.bg(theme::hover()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(arm_id.clone(), false);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed(release_id.as_ref()) {
                        return;
                    }
                    this.session.update(cx, |session, cx| {
                        session.plugin_page_activate(&page_id, &control_id);
                        cx.notify();
                    });
                }),
            )
            .child(label.to_string())
            .into_any_element()
    }

    fn page_toggle(
        &self,
        page_id: &str,
        control_id: &str,
        label: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element_id = SharedString::from(format!("page-toggle-{page_id}-{control_id}"));
        let arm_id = element_id.clone();
        let release_id = element_id.clone();
        let page_id = page_id.to_string();
        let control_id = control_id.to_string();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme::text())
                    .child(label.to_string()),
            )
            .child(
                div()
                    .id(element_id)
                    .w(px(36.))
                    .h(px(20.))
                    .rounded_full()
                    .p(px(2.))
                    .cursor_pointer()
                    .bg(if on {
                        theme::accent()
                    } else {
                        theme::bg_elevated()
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                            this.arm(arm_id.clone(), false);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                            if !this.armed(release_id.as_ref()) {
                                return;
                            }
                            this.session.update(cx, |session, cx| {
                                session.plugin_page_toggle(&page_id, &control_id);
                                cx.notify();
                            });
                        }),
                    )
                    .child(
                        div()
                            .size(px(16.))
                            .rounded_full()
                            .bg(theme::white())
                            .when(on, |knob| knob.ml(px(16.))),
                    ),
            )
            .into_any_element()
    }
}

fn page_image(src: &str, width: u16, height: u16, radius: u16) -> AnyElement {
    let w = px(f32::from(width));
    let h = px(f32::from(height));
    let fallback_w = width;
    let fallback_h = height;
    let mut tile = div()
        .w(w)
        .h(h)
        .flex_shrink_0()
        .overflow_hidden()
        .bg(theme::bg_elevated());
    if radius > 0 {
        tile = tile.rounded(px(f32::from(radius)));
    }
    tile.child(
        img(src.to_string())
            .w(w)
            .h(h)
            .flex_shrink_0()
            .object_fit(ObjectFit::Cover)
            .with_fallback(move || {
                div()
                    .w(px(f32::from(fallback_w)))
                    .h(px(f32::from(fallback_h)))
                    .bg(theme::bg_elevated())
                    .into_any_element()
            }),
    )
    .into_any_element()
}

fn page_svg(data: &[u8], size: u16) -> AnyElement {
    let size = px(f32::from(size));
    if data.is_empty() {
        return div().size(size).into_any_element();
    }
    svg()
        .data(data)
        .text_color(rgb_to_hsla(theme::text()))
        .w(size)
        .h(size)
        .flex_shrink_0()
        .into_any_element()
}

fn page_header(title: String) -> AnyElement {
    div()
        .flex()
        .items_center()
        .h(px(48.))
        .px(px(16.))
        .border_b_1()
        .border_color(theme::border())
        .child(
            div()
                .text_size(px(14.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title),
        )
        .into_any_element()
}

fn page_closed() -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(px(13.))
                .text_color(theme::text_muted())
                .child("This page is closed"),
        )
        .into_any_element()
}
