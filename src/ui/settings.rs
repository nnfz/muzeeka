mod audio;
mod dev_page;
mod plugins_page;

use std::time::Duration;

use gpui::{
    div, prelude::*, px, size, AnyElement, App, Bounds, Context, FocusHandle, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, Styled, Task, TitlebarOptions, Window,
    WindowBounds, WindowControlArea, WindowHandle, WindowOptions,
};

use crate::ui::icons::{self, icon};
use crate::ui::main_window::alt_wheel_layer;
use crate::ui::menu::pick_folder;
use crate::ui::session::{PlaylistDensity, Session, SettingsSection};
use crate::ui::text_field::TextField;
use crate::ui::theme;
use crate::ui::ytdlp;

pub struct SettingsWindow {
    session: gpui::Entity<Session>,
    focus: FocusHandle,
    section: SettingsSection,
    use_ui_font: bool,
    armed: Option<gpui::SharedString>,
    audio: audio::AudioUi,
    preset_name: gpui::Entity<TextField>,
    imgbb_key: gpui::Entity<TextField>,
    imgbb_blur: Option<gpui::Subscription>,
    imgbb_applied: String,
    imgbb_error: Option<String>,
    download_menu: bool,
    download_error: Option<String>,
    plugins: plugins_page::PluginUi,
    dev: dev_page::DevUi,
    _meter: Task<()>,
}

impl SettingsWindow {
    pub fn new(session: gpui::Entity<Session>, use_ui_font: bool, cx: &mut Context<Self>) -> Self {
        let saved_imgbb = ytdlp::imgbb_api_key().unwrap_or_default();
        Self {
            session,
            focus: cx.focus_handle(),
            section: SettingsSection::General,
            use_ui_font,
            armed: None,
            audio: audio::AudioUi::new(),
            preset_name: cx.new(|cx| {
                TextField::new(
                    cx,
                    "Preset name",
                    |_text, _window, _app| {},
                    |_window, _app| {},
                )
            }),
            imgbb_key: make_imgbb_field(&saved_imgbb, cx),
            imgbb_blur: None,
            imgbb_applied: saved_imgbb,
            imgbb_error: None,
            download_menu: false,
            download_error: None,
            plugins: plugins_page::PluginUi::new(),
            dev: dev_page::DevUi::new(),
            _meter: cx.spawn(async move |this, cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this
                    .update(cx, |view, cx| {
                        let meters = view.poll_meters(cx);
                        let plugins = view.refresh_plugins(cx);
                        let dev = view.dev.running();
                        if meters || plugins || dev {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }),
        }
    }

    fn arm(&mut self, id: impl Into<gpui::SharedString>) {
        self.armed = Some(id.into());
    }

    fn armed(&self, id: &str) -> bool {
        self.armed.as_deref() == Some(id)
    }

    pub fn open(
        session: gpui::Entity<Session>,
        use_ui_font: bool,
        existing: Option<WindowHandle<Self>>,
        cx: &mut App,
    ) -> Option<WindowHandle<Self>> {
        if let Some(handle) = existing {
            if handle.update(cx, |_, window, _| window.activate()).is_ok() {
                return Some(handle);
            }
        }
        let bounds = Bounds::centered(None, size(px(960.), px(620.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("muzeeka settings".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                window_min_size: Some(size(px(870.), px(480.))),
                is_minimizable: false,
                inactive_frame_interval: None,
                ..Default::default()
            },
            move |_window, cx| cx.new(|cx| Self::new(session, use_ui_font, cx)),
        )
        .ok()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.wire_imgbb_blur(window, cx);
        self.wire_plugin_blur(window, cx);
        let section = self.section;
        let session = self.session.clone();
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::bg_deep())
            .text_color(theme::text())
            .when(self.use_ui_font, |root| {
                root.font_family(theme::FONT_FAMILY)
            })
            .child(alt_wheel_layer(session))
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus.focus(window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                if event.dragging() {
                    this.audio_drag_move(event.position, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.end_audio_drag(cx);
                    this.armed = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                    this.end_audio_drag(cx);
                    let size = window.viewport_size();
                    let inside = event.position.x >= px(0.)
                        && event.position.y >= px(0.)
                        && event.position.x < size.width
                        && event.position.y < size.height;
                    if !inside {
                        this.armed = None;
                    }
                }),
            )
            .child(self.settings_header(window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .gap(px(8.))
                    .px(px(8.))
                    .pb(px(8.))
                    .child(self.section_list(cx))
                    .child(self.section_body(section, cx)),
            )
            .child(self.preset_popup(cx))
    }
}

impl SettingsWindow {
    fn settings_header(&self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .h(px(50.))
            .px(px(12.))
            .window_control_area(WindowControlArea::Drag)
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Settings"),
            )
            .child(
                div()
                    .id("settings-close")
                    .occlude()
                    .window_control_area(WindowControlArea::Close)
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(32.))
                    .rounded_md()
                    .cursor_pointer()
                    .child(icon(icons::CLOSE, theme::text_secondary(), px(10.)))
                    .hover_style(|style| style.bg(theme::danger())),
            )
    }

    fn section_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(200.))
            .h_full()
            .rounded_md()
            .bg(theme::bg_surface())
            .py(px(8.))
            .children(SettingsSection::ALL.map(|section| {
                let active = self.section == section;
                let section_id = gpui::SharedString::from(format!("settings-{}", section.label()));
                let arm_id = section_id.clone();
                let release_id = section_id.clone();
                div()
                    .id(section_id)
                    .mx(px(6.))
                    .h(px(34.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(if active {
                        theme::text()
                    } else {
                        theme::text_secondary()
                    })
                    .when(active, |row| row.bg(theme::accent_soft()))
                    .hover_style(|style| {
                        style.bg(if active {
                            theme::accent_soft()
                        } else {
                            theme::hover()
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                            this.arm(arm_id.clone());
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                            if !this.armed(&release_id) {
                                return;
                            }
                            this.section = section;
                            this.download_menu = false;
                            if section == SettingsSection::Plugins {
                                this.plugins.due = true;
                                this.refresh_plugins(cx);
                            }
                            cx.notify();
                        }),
                    )
                    .child(section.label())
            }))
    }

    fn section_body(&self, section: SettingsSection, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .rounded_md()
            .bg(theme::bg_surface())
            .id("settings-body")
            .overflow_y_scroll()
            .p(px(16.))
            .child(match section {
                SettingsSection::General => self.general(cx).into_any_element(),
                SettingsSection::Downloads => self.downloads(cx).into_any_element(),
                SettingsSection::Plugins => self.plugins_section(cx),
                SettingsSection::Audio => self.audio_section(cx),
                SettingsSection::Dev => self.dev_section(cx),
                SettingsSection::About => {
                    static_section("About", "Muzeeka native", "Version", "0.1.0").into_any_element()
                }
            })
    }

    fn general(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (discord, video, order, density) = {
            let session = self.session.read(cx);
            (
                session.discord_rpc,
                session.auto_video_bg,
                session.order_mode,
                session.playlist_density,
            )
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(section_heading("General", "App behavior and integrations."))
            .child(
                card()
                    .child(self.toggle_row(
                        "discord-rpc",
                        "Discord Rich Presence",
                        "Show the current track in Discord",
                        discord,
                        cx,
                        |session| session.toggle_discord_rpc(),
                    ))
                    .child(self.imgbb_key_row(cx))
                    .child(self.toggle_row(
                        "auto-video",
                        "Auto video backgrounds",
                        "Automatically download 15-second YouTube clips for track backgrounds",
                        video,
                        cx,
                        |session| session.toggle_auto_video_bg(),
                    ))
                    .child(self.density_row(density, cx))
                    .child(self.shuffle_row(order, cx)),
            )
    }

    fn wire_imgbb_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.imgbb_blur.is_some() {
            return;
        }
        let handle = self.imgbb_key.read(cx).focus.clone();
        self.imgbb_blur = Some(cx.on_blur(&handle, window, |this, _window, cx| {
            let text = this.imgbb_key.read(cx).content.to_string();
            this.store_imgbb_key(&text, true, cx);
        }));
    }

    fn store_imgbb_key(&mut self, raw: &str, retry: bool, cx: &mut Context<Self>) {
        let trimmed = raw.trim();
        match ytdlp::store_imgbb_key(trimmed) {
            Ok(()) => {
                muzeeka::audio::discord_rpc::set_cover_upload_key(if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                });
                let clear_error = self.imgbb_error.take().is_some();
                if retry && trimmed != self.imgbb_applied {
                    self.imgbb_applied = trimmed.to_string();
                    muzeeka::audio::discord_rpc::forget_failed_cover_uploads();
                    if let Some(engine) = self.session.read(cx).engine.as_ref() {
                        engine.sync_discord();
                    }
                }
                if clear_error {
                    cx.notify();
                }
            }
            Err(error) => {
                if self.imgbb_error.as_deref() != Some(error.as_str()) {
                    self.imgbb_error = Some(error);
                    cx.notify();
                }
            }
        }
    }

    fn imgbb_key_row(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_size(px(13.)).child("imgBB API key"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(
                            "Uploads a local cover when search has no image. Free keys: imgbb.com",
                        ),
                    ),
            )
            .child(
                div()
                    .id("imgbb-key-field")
                    .h(px(28.))
                    .px(px(8.))
                    .rounded_md()
                    .bg(theme::bg_elevated())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let handle = this.imgbb_key.read(cx).focus.clone();
                            handle.focus(window, cx);
                        }),
                    )
                    .child(self.imgbb_key.clone()),
            )
            .when_some(self.imgbb_error.clone(), |row, error| {
                row.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::danger())
                        .child(error),
                )
            })
            .into_any_element()
    }

    fn density_row(&self, density: PlaylistDensity, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(div().text_size(px(13.)).child("Playlist layout"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(density.detail()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .rounded_md()
                    .bg(theme::bg_deep())
                    .p(px(2.))
                    .children(PlaylistDensity::ALL.map(|mode| {
                        self.density_chip(
                            match mode {
                                PlaylistDensity::Normal => "density-normal",
                                PlaylistDensity::Compact => "density-compact",
                                PlaylistDensity::Nano => "density-nano",
                            },
                            mode,
                            density == mode,
                            cx,
                        )
                    })),
            )
            .into_any_element()
    }

    fn density_chip(
        &self,
        id: &'static str,
        mode: PlaylistDensity,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .px(px(10.))
            .h(px(26.))
            .flex()
            .items_center()
            .rounded_sm()
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(if active {
                theme::text()
            } else {
                theme::text_muted()
            })
            .when(active, |chip| chip.bg(theme::bg_elevated()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(id);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed(id) {
                        return;
                    }
                    this.session.update(cx, |session, cx| {
                        session.playlist_density = mode;
                        cx.notify();
                    });
                }),
            )
            .child(mode.label())
            .into_any_element()
    }

    fn toggle_row(
        &self,
        id: &'static str,
        label: &'static str,
        detail: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        toggle: impl Fn(&mut Session) + 'static,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(div().text_size(px(13.)).child(label))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(detail),
                    ),
            )
            .child(switch(id, on, cx, toggle))
            .into_any_element()
    }

    fn shuffle_row(
        &self,
        order: crate::ui::session::OrderMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(13.)).child("Play order"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(order.detail()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .rounded_md()
                    .bg(theme::bg_deep())
                    .p(px(2.))
                    .child(self.mode_chip(
                        "order-shuffle",
                        "Shuffle",
                        order == crate::ui::session::OrderMode::Shuffle,
                        crate::ui::session::OrderMode::Shuffle,
                        cx,
                    ))
                    .child(self.mode_chip(
                        "order-random",
                        "Random",
                        order == crate::ui::session::OrderMode::Random,
                        crate::ui::session::OrderMode::Random,
                        cx,
                    )),
            )
            .into_any_element()
    }

    fn mode_chip(
        &self,
        id: &'static str,
        label: &'static str,
        active: bool,
        mode: crate::ui::session::OrderMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .px(px(10.))
            .h(px(26.))
            .flex()
            .items_center()
            .rounded_sm()
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(if active {
                theme::text()
            } else {
                theme::text_muted()
            })
            .when(active, |chip| chip.bg(theme::bg_elevated()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(id);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed(id) {
                        return;
                    }
                    this.session.update(cx, |session, cx| {
                        session.set_order_mode(mode);
                        cx.notify();
                    });
                    crate::ui::session::OrderMode::store(this.session.read(cx).order_mode);
                }),
            )
            .child(label)
            .into_any_element()
    }

    fn downloads(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (custom_folder, playlist_id) = ytdlp::read_download_settings();
        let folder = custom_folder
            .clone()
            .unwrap_or_else(ytdlp::effective_download_folder);
        let playlists: Vec<(String, String)> = self
            .session
            .read(cx)
            .playlists
            .iter()
            .map(|playlist| (playlist.id.clone(), playlist.name.clone()))
            .collect();
        let playlist_label = playlist_id
            .as_ref()
            .and_then(|id| {
                playlists
                    .iter()
                    .find(|(playlist, _)| playlist == id)
                    .map(|(_, name)| name.clone())
            })
            .unwrap_or_else(|| "Downloads (auto-create)".into());
        let menu_open = self.download_menu;
        let error = self.download_error.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(section_heading(
                "Downloads",
                "Where downloaded tracks are saved and which playlist receives them.",
            ))
            .child(
                card()
                    .child(self.folder_row(folder, custom_folder.is_some(), cx))
                    .child(self.playlist_row(
                        playlist_label,
                        playlist_id,
                        playlists,
                        menu_open,
                        cx,
                    )),
            )
            .when_some(error, |body, error| {
                body.child(
                    div()
                        .text_size(px(12.))
                        .text_color(gpui::rgb(0xf87171))
                        .child(error),
                )
            })
    }

    fn folder_row(&self, folder: String, custom: bool, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(16.))
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .flex_1()
                    .gap(px(2.))
                    .child(div().text_size(px(13.)).child("Download folder"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .truncate()
                            .child(folder),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .gap(px(6.))
                    .child(self.settings_button(
                        "download-folder-choose",
                        "Choose…",
                        cx,
                        |this, cx| {
                            this.choose_download_folder(cx);
                        },
                    ))
                    .when(custom, |row| {
                        row.child(self.settings_button(
                            "download-folder-reset",
                            "Reset",
                            cx,
                            |this, cx| {
                                this.download_error = ytdlp::set_download_folder(None).err();
                                cx.notify();
                            },
                        ))
                    }),
            )
            .into_any_element()
    }

    fn choose_download_folder(&mut self, cx: &mut Context<Self>) {
        self.download_error = None;
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async { pick_folder() })
                .await;
            let _ = this.update(cx, |view, cx| {
                match picked {
                    Ok(Some(path)) => {
                        view.download_error =
                            ytdlp::set_download_folder(Some(&path.to_string_lossy())).err();
                    }
                    Ok(None) => {}
                    Err(error) => view.download_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn playlist_row(
        &self,
        label: String,
        selected: Option<String>,
        playlists: Vec<(String, String)>,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .py(px(10.))
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(div().text_size(px(13.)).child("Download playlist"))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme::text_muted())
                                    .child("Tracks are added here after download"),
                            ),
                    )
                    .child(self.playlist_trigger(label, open, cx)),
            )
            .when(open, |row| {
                row.child(self.playlist_menu(selected, playlists, cx))
            })
            .into_any_element()
    }

    fn playlist_trigger(&self, label: String, open: bool, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("download-playlist-toggle")
            .h(px(32.))
            .min_w(px(180.))
            .max_w(px(240.))
            .px(px(10.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .flex_shrink_0()
            .rounded_md()
            .bg(theme::bg_elevated())
            .cursor_pointer()
            .hover_style(|style| style.bg(theme::hover()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.arm("download-playlist-toggle");
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed("download-playlist-toggle") {
                        return;
                    }
                    this.download_menu = !this.download_menu;
                    cx.notify();
                }),
            )
            .child(div().text_size(px(12.)).truncate().child(label))
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(theme::text_muted())
                    .child(if open { "▴" } else { "▾" }),
            )
            .into_any_element()
    }

    fn playlist_menu(
        &self,
        selected: Option<String>,
        playlists: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let auto_on = selected.is_none()
            || selected
                .as_ref()
                .is_some_and(|id| playlists.iter().all(|(playlist, _)| playlist != id));
        div()
            .id("download-playlist-menu")
            .flex()
            .flex_col()
            .max_h(px(220.))
            .rounded_md()
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::border())
            .overflow_y_scroll()
            .py(px(4.))
            .child(self.playlist_choice(
                "download-playlist-auto",
                "Downloads (auto-create)",
                auto_on,
                cx,
                None,
            ))
            .children(playlists.into_iter().map(|(id, name)| {
                let active = selected.as_deref() == Some(id.as_str());
                let element_id = gpui::SharedString::from(format!("download-pl-{id}"));
                let pick = Some(id);
                self.playlist_choice(element_id, name, active, cx, pick)
            }))
            .into_any_element()
    }

    fn playlist_choice(
        &self,
        id: impl Into<gpui::SharedString>,
        label: impl Into<String>,
        active: bool,
        cx: &mut Context<Self>,
        pick: Option<String>,
    ) -> AnyElement {
        let id = id.into();
        let arm_id = id.clone();
        let release_id = id.clone();
        let label = label.into();
        div()
            .id(id)
            .h(px(30.))
            .px(px(10.))
            .mx(px(4.))
            .flex()
            .items_center()
            .rounded_sm()
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(if active {
                theme::text()
            } else {
                theme::text_secondary()
            })
            .when(active, |row| row.bg(theme::accent_soft()))
            .hover_style(|style| {
                style.bg(if active {
                    theme::accent_soft()
                } else {
                    theme::hover()
                })
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.arm(arm_id.clone());
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.armed.as_ref() != Some(&release_id) {
                        return;
                    }
                    this.download_error = ytdlp::set_download_playlist(pick.as_deref()).err();
                    this.download_menu = false;
                    cx.notify();
                }),
            )
            .child(label)
            .into_any_element()
    }

    fn settings_button(
        &self,
        id: &'static str,
        label: &'static str,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .h(px(28.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded_md()
            .bg(theme::bg_elevated())
            .cursor_pointer()
            .text_size(px(12.))
            .hover_style(|style| style.bg(theme::hover()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(id);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed(id) {
                        return;
                    }
                    act(this, cx);
                }),
            )
            .child(label)
            .into_any_element()
    }
}

fn switch(
    id: &'static str,
    on: bool,
    cx: &mut Context<SettingsWindow>,
    toggle: impl Fn(&mut Session) + 'static,
) -> AnyElement {
    div()
        .id(id)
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
                this.arm(id);
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                if !this.armed(id) {
                    return;
                }
                this.session.update(cx, |session, cx| {
                    toggle(session);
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
        )
        .into_any_element()
}

fn make_imgbb_field(initial: &str, cx: &mut Context<SettingsWindow>) -> gpui::Entity<TextField> {
    let initial = initial.to_string();
    let settings = cx.entity().clone();
    cx.new(move |cx| {
        let change_host = settings.clone();
        let submit_host = settings.clone();
        let mut field = TextField::new(
            cx,
            "Paste key",
            move |text, _window, app| {
                let text = text.to_string();
                let _ = change_host.update(app, |this, cx| {
                    this.store_imgbb_key(&text, false, cx);
                });
            },
            |_window, _app| {},
        )
        .element_id("imgbb-key");
        field.set_on_submit(move |text, _window, app| {
            let text = text.to_string();
            let _ = submit_host.update(app, |this, cx| {
                this.store_imgbb_key(&text, true, cx);
            });
        });
        field.replace_text(initial, cx);
        field
    })
}

fn section_heading(title: &'static str, detail: &'static str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::text_muted())
                .child(detail),
        )
        .into_any_element()
}

fn card() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .rounded_md()
        .bg(theme::bg_deep())
        .px(px(12.))
}

fn static_section(
    title: &'static str,
    detail: &'static str,
    label: &'static str,
    value: &'static str,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(section_heading(title, detail))
        .child(
            card()
                .py(px(12.))
                .child(div().text_size(px(13.)).child(label))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(value),
                ),
        )
}
