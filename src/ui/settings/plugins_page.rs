use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    canvas, div, prelude::*, px, relative, AnyElement, Bounds, Context, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, SharedString, Styled,
};
use serde_json::{json, Value};

use super::SettingsWindow;
use crate::ui::plugins::{PluginInfo, PluginSettingSpec, SettingKind};
use crate::ui::session::SettingsSection;
use crate::ui::text_field::TextField;
use crate::ui::theme;

pub(super) struct PluginUi {
    list: Vec<PluginInfo>,
    error: Option<String>,
    fields: HashMap<String, gpui::Entity<TextField>>,
    synced: HashMap<String, String>,
    blurs: HashMap<String, gpui::Subscription>,
    bounds: HashMap<String, Bounds<Pixels>>,
    pub(super) due: bool,
    refreshed: Instant,
    catalog: Vec<crate::ui::plugins::store::CatalogPlugin>,
    catalog_commit: String,
    catalog_started: bool,
    catalog_loading: bool,
    store_error: Option<String>,
    notice: Option<String>,
    busy: Option<String>,
    show_store: bool,
    confirm_delete: Option<String>,
}

impl PluginUi {
    pub(super) fn new() -> Self {
        Self {
            list: Vec::new(),
            error: None,
            fields: HashMap::new(),
            synced: HashMap::new(),
            blurs: HashMap::new(),
            bounds: HashMap::new(),
            due: false,
            refreshed: Instant::now(),
            catalog: Vec::new(),
            catalog_commit: String::new(),
            catalog_started: false,
            catalog_loading: false,
            store_error: None,
            notice: None,
            busy: None,
            show_store: false,
            confirm_delete: None,
        }
    }
}

impl SettingsWindow {
    pub(super) fn refresh_plugins(&mut self, cx: &mut Context<Self>) -> bool {
        if self.section != SettingsSection::Plugins {
            return false;
        }
        if self.plugins.busy.is_some() {
            return false;
        }
        let due = self.plugins.due || self.plugins.refreshed.elapsed() >= Duration::from_secs(1);
        if !due {
            return false;
        }
        self.plugins.due = false;
        self.plugins.refreshed = Instant::now();
        self.reload_plugins(cx);
        true
    }

    fn reload_plugins(&mut self, cx: &mut Context<Self>) {
        let list = crate::ui::plugins::list(cx);
        self.sync_plugin_fields(&list, cx);
        self.plugins.list = list;
        cx.notify();
    }

    fn sync_plugin_fields(&mut self, list: &[PluginInfo], cx: &mut Context<Self>) {
        let mut live = Vec::new();
        for plugin in list {
            for spec in &plugin.settings {
                if !matches!(spec.kind, SettingKind::String | SettingKind::Number) {
                    continue;
                }
                let draft_key = draft_key(&plugin.id, &spec.key);
                live.push(draft_key.clone());
                let desired = setting_text(&plugin.config, spec);
                if let Some(field) = self.plugins.fields.get(&draft_key).cloned() {
                    let current = field.read(cx).content.to_string();
                    let synced = self
                        .plugins
                        .synced
                        .get(&draft_key)
                        .map(String::as_str)
                        .unwrap_or("");
                    if current == synced && current != desired {
                        field.update(cx, |field, cx| field.replace_text(&desired, cx));
                        self.plugins.synced.insert(draft_key, desired);
                    }
                } else {
                    let field = make_plugin_field(&draft_key, &desired, cx);
                    self.plugins.fields.insert(draft_key.clone(), field);
                    self.plugins.synced.insert(draft_key, desired);
                }
            }
        }
        self.plugins
            .fields
            .retain(|key, _| live.iter().any(|live| live == key));
        self.plugins
            .synced
            .retain(|key, _| live.iter().any(|live| live == key));
        self.plugins
            .blurs
            .retain(|key, _| live.iter().any(|live| live == key));
    }

    pub(super) fn wire_plugin_blur(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let pending: Vec<(String, gpui::Entity<TextField>)> = self
            .plugins
            .fields
            .iter()
            .filter(|(key, _)| !self.plugins.blurs.contains_key(*key))
            .map(|(key, field)| (key.clone(), field.clone()))
            .collect();
        for (key, field) in pending {
            let handle = field.read(cx).focus.clone();
            let blur_key = key.clone();
            let subscription = cx.on_blur(&handle, window, move |this, _window, cx| {
                let Some(field) = this.plugins.fields.get(&blur_key).cloned() else {
                    return;
                };
                let text = field.read(cx).content.to_string();
                let blur_key = blur_key.clone();
                let settings = cx.entity();
                cx.defer(move |app| {
                    settings.update(app, |this, cx| {
                        this.commit_plugin_text(&blur_key, &text, true, cx);
                    });
                });
            });
            self.plugins.blurs.insert(key, subscription);
        }
    }

    pub(super) fn plugins_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let dir = crate::ui::plugins::plugins_dir().display().to_string();
        let error = self.plugins.error.clone();
        let notice = self.plugins.notice.clone();
        let list = self.plugins.list.clone();
        let cards: Vec<AnyElement> = list
            .iter()
            .map(|plugin| self.plugin_card(plugin, cx))
            .collect();

        let show_store = self.plugins.show_store;
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.plugins_header(cx))
            .when(!show_store, |page| {
                page.child(
                    super::card().py(px(10.)).child(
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
                                    .gap(px(2.))
                                    .child(div().text_size(px(13.)).child("Folder"))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme::text_muted())
                                            .child(dir),
                                    ),
                            )
                            .child(self.settings_button(
                                "plugins-open-folder",
                                "Open",
                                cx,
                                |this, cx| {
                                    if let Err(error) = crate::ui::plugins::open_plugins_dir() {
                                        this.plugins.error = Some(error);
                                        cx.notify();
                                    }
                                },
                            )),
                    ),
                )
                .when_some(error, |page, error| {
                    page.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::danger())
                            .child(error),
                    )
                })
                .when_some(notice, |page, notice| {
                    page.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(notice),
                    )
                })
                .children(cards)
                .when(list.is_empty(), |page| {
                    page.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child("No plugins found."),
                    )
                })
            })
            .when(show_store, |page| page.child(self.store_block(&list, cx)))
            .into_any_element()
    }

    fn plugins_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let detail = if self.plugins.show_store {
            "github.com/nnfz/muzeeka-plugins"
        } else {
            "Extensions loaded from the plugins folder."
        };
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
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Plugins"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(detail),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .gap(px(4.))
                    .p(px(2.))
                    .rounded_md()
                    .bg(theme::bg_deep())
                    .child(self.plugin_tab(
                        "plugins-tab-installed",
                        "Installed",
                        !self.plugins.show_store,
                        false,
                        cx,
                    ))
                    .child(self.plugin_tab(
                        "plugins-tab-store",
                        "Store",
                        self.plugins.show_store,
                        true,
                        cx,
                    )),
            )
            .into_any_element()
    }

    fn plugin_tab(
        &self,
        id: &'static str,
        label: &'static str,
        active: bool,
        store: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .h(px(28.))
            .px(px(10.))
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
            .when(active, |tab| tab.bg(theme::accent_soft()))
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
                    this.arm(id);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !this.armed(id) {
                        return;
                    }
                    this.plugins.show_store = store;
                    if store && !this.plugins.catalog_started {
                        this.fetch_store(cx);
                    }
                    cx.notify();
                }),
            )
            .child(label)
            .into_any_element()
    }

    fn store_block(&self, installed: &[PluginInfo], cx: &mut Context<Self>) -> AnyElement {
        let catalog = self.plugins.catalog.clone();
        let cards: Vec<AnyElement> = catalog
            .iter()
            .map(|plugin| self.store_card(plugin, installed, cx))
            .collect();
        let loading = self.plugins.catalog_loading;
        let refresh_label = if loading { "Loading…" } else { "Refresh" };

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().flex().justify_end().child(self.settings_button(
                "store-refresh",
                refresh_label,
                cx,
                |this, cx| {
                    this.fetch_store(cx);
                },
            )))
            .when_some(self.plugins.store_error.clone(), |block, error| {
                block.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::danger())
                        .child(error),
                )
            })
            .when_some(self.plugins.notice.clone(), |block, notice| {
                block.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(notice),
                )
            })
            .when(
                cards.is_empty() && self.plugins.store_error.is_none(),
                |block| {
                    let message = if loading || !self.plugins.catalog_started {
                        "Loading the store…"
                    } else {
                        "No plugins in the store."
                    };
                    block.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(message),
                    )
                },
            )
            .children(cards)
            .into_any_element()
    }

    fn store_card(
        &self,
        plugin: &crate::ui::plugins::store::CatalogPlugin,
        installed: &[PluginInfo],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut meta = plugin.id.clone();
        if !plugin.version.is_empty() {
            meta.push_str(" · ");
            meta.push_str(&plugin.version);
        }
        if !plugin.author.is_empty() {
            meta.push_str(" · ");
            meta.push_str(&plugin.author);
        }
        let state = store_state(plugin, installed);
        let busy = self.plugins.busy.as_deref() == Some(plugin.folder.as_str());
        let label = if busy {
            "Downloading…"
        } else {
            match state {
                StoreState::Missing => "Download",
                StoreState::Installed => "Installed",
                StoreState::Update => "Update",
            }
        };
        let folder = plugin.folder.clone();
        let can_press =
            !busy && !matches!(state, StoreState::Installed) && self.plugins.busy.is_none();

        super::card()
            .py(px(8.))
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(div().text_size(px(13.)).child(plugin.name.clone()))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme::text_muted())
                                    .child(meta),
                            )
                            .when(!plugin.description.is_empty(), |col| {
                                let description = plugin.description.clone();
                                col.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme::text_muted())
                                        .child(description),
                                )
                            }),
                    )
                    .child(self.store_button(&folder, label, can_press, cx)),
            )
            .into_any_element()
    }

    fn store_button(
        &self,
        folder: &str,
        label: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("store-get:{folder}"));
        let arm_id = id.clone();
        let release_id = id.clone();
        let folder = folder.to_string();
        div()
            .id(id)
            .h(px(28.))
            .px(px(10.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded_md()
            .bg(theme::bg_elevated())
            .text_size(px(12.))
            .text_color(if enabled {
                theme::text()
            } else {
                theme::text_muted()
            })
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .hover_style(|style| style.bg(theme::hover()))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    if enabled {
                        this.arm(arm_id.clone());
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if !enabled || this.armed.as_ref() != Some(&release_id) {
                        return;
                    }
                    this.install_store_plugin(&folder, cx);
                }),
            )
            .child(label)
            .into_any_element()
    }

    fn fetch_store(&mut self, cx: &mut Context<Self>) {
        if self.plugins.catalog_loading {
            return;
        }
        self.plugins.catalog_started = true;
        self.plugins.catalog_loading = true;
        self.plugins.store_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { crate::ui::plugins::store::fetch_catalog() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.plugins.catalog_loading = false;
                match result {
                    Ok(catalog) => {
                        view.plugins.catalog = catalog.plugins;
                        view.plugins.catalog_commit = catalog.commit;
                        view.plugins.store_error = catalog.warning;
                    }
                    Err(error) => view.plugins.store_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install_store_plugin(&mut self, folder: &str, cx: &mut Context<Self>) {
        if self.plugins.busy.is_some() {
            return;
        }
        self.plugins.busy = Some(folder.to_string());
        self.plugins.notice = None;
        self.plugins.store_error = None;
        let folder = folder.to_string();
        let commit = self.plugins.catalog_commit.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let downloaded = cx
                .background_executor()
                .spawn(async move { crate::ui::plugins::store::download(&folder, &commit) })
                .await;
            let _ = this.update(cx, |view, cx| {
                let outcome = match downloaded {
                    Ok(ready) => {
                        crate::ui::plugins::release(cx, &ready.id);
                        crate::ui::plugins::store::commit(&ready.staging, &ready.dest)
                            .map(|()| ready.name)
                    }
                    Err(error) => Err(error),
                };
                view.plugins.busy = None;
                match outcome {
                    Ok(name) => {
                        view.plugins.notice = Some(format!("Installed {name}"));
                        view.plugins.store_error = None;
                        view.reload_plugins(cx);
                    }
                    Err(error) => {
                        view.plugins.store_error = Some(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn plugin_card(&self, plugin: &PluginInfo, cx: &mut Context<Self>) -> AnyElement {
        let mut meta = plugin.id.clone();
        if !plugin.version.is_empty() {
            meta.push_str(" · ");
            meta.push_str(&plugin.version);
        }
        if !plugin.author.is_empty() {
            meta.push_str(" · ");
            meta.push_str(&plugin.author);
        }
        let update = self.plugins.catalog.iter().find(|item| {
            item.id == plugin.id
                && crate::ui::plugins::store::versions_differ(&plugin.version, &item.version)
        });
        let update_folder = update.map(|item| item.folder.clone());
        if let Some(next) = update {
            meta.push_str(" → ");
            meta.push_str(next.version.trim());
        }

        let settings: Vec<AnyElement> = plugin
            .settings
            .iter()
            .map(|spec| self.plugin_setting(plugin, spec, cx))
            .collect();
        let urls: Vec<AnyElement> = plugin
            .http
            .urls
            .iter()
            .enumerate()
            .map(|(index, url)| self.plugin_url(&plugin.id, index, url, cx))
            .collect();

        super::card()
            .py(px(8.))
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(div().text_size(px(13.)).child(plugin.name.clone()))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme::text_muted())
                                    .child(meta),
                            )
                            .when(!plugin.description.is_empty(), |col| {
                                let description = plugin.description.clone();
                                col.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme::text_muted())
                                        .child(description),
                                )
                            })
                            .when_some(plugin.error.clone(), |col, error| {
                                col.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme::danger())
                                        .child(error),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .flex_shrink_0()
                            .children(http_badge(&plugin.http))
                            .child(self.delete_plugin_button(&plugin.id, cx))
                            .when_some(update_folder, |row, folder| {
                                let busy = self.plugins.busy.as_deref() == Some(folder.as_str());
                                let label = if busy { "Downloading…" } else { "Update" };
                                let can_press = !busy && self.plugins.busy.is_none();
                                row.child(self.store_button(&folder, label, can_press, cx))
                            })
                            .child(self.plugin_switch(&plugin.id, plugin.enabled, cx)),
                    ),
            )
            .children(settings)
            .when(!urls.is_empty(), |card| {
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(div().text_size(px(13.)).child("URL"))
                        .children(urls),
                )
            })
            .when_some(plugin.http.last_error.clone(), |card, error| {
                card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::danger())
                        .child(error),
                )
            })
            .when(!plugin.log.is_empty(), |card| {
                let lines = plugin.log.clone();
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(lines.into_iter().map(|line| {
                            div()
                                .text_size(px(11.))
                                .text_color(theme::text_muted())
                                .child(line)
                                .into_any_element()
                        })),
                )
            })
            .into_any_element()
    }

    fn plugin_setting(
        &self,
        plugin: &PluginInfo,
        spec: &PluginSettingSpec,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if spec.label.is_empty() {
            spec.key.clone()
        } else {
            spec.label.clone()
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .py(px(4.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .gap(px(2.))
                    .child(div().text_size(px(13.)).child(label))
                    .when(!spec.description.is_empty(), |col| {
                        let description = spec.description.clone();
                        col.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::text_muted())
                                .child(description),
                        )
                    }),
            )
            .child(self.plugin_control(plugin, spec, cx))
            .into_any_element()
    }

    fn plugin_control(
        &self,
        plugin: &PluginInfo,
        spec: &PluginSettingSpec,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match spec.kind {
            SettingKind::Boolean => {
                let on = plugin
                    .config
                    .get(&spec.key)
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.plugin_bool_switch(&plugin.id, &spec.key, on, cx)
            }
            SettingKind::Button => self.plugin_button(&plugin.id, spec, cx),
            SettingKind::Slider => self.slider_control(plugin, spec, cx),
            SettingKind::Number => self.number_control(plugin, spec, cx),
            SettingKind::String => self.text_control(plugin, spec, cx),
        }
    }

    fn text_control(
        &self,
        plugin: &PluginInfo,
        spec: &PluginSettingSpec,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = draft_key(&plugin.id, &spec.key);
        let Some(field) = self.plugins.fields.get(&key).cloned() else {
            return div().into_any_element();
        };
        let focus = field.read(cx).focus.clone();
        div()
            .id(SharedString::from(format!("plugin-input-{key}")))
            .w(px(160.))
            .h(px(28.))
            .px(px(8.))
            .flex_shrink_0()
            .rounded_md()
            .bg(theme::bg_elevated())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, event: &gpui::MouseDownEvent, window, cx| {
                    if event.button == MouseButton::Left {
                        cx.stop_propagation();
                        focus.focus(window, cx);
                    }
                }),
            )
            .child(field)
            .into_any_element()
    }

    fn number_control(
        &self,
        plugin: &PluginInfo,
        spec: &PluginSettingSpec,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = draft_key(&plugin.id, &spec.key);
        let Some(field) = self.plugins.fields.get(&key).cloned() else {
            return div().into_any_element();
        };
        let focus = field.read(cx).focus.clone();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .flex_shrink_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, event: &gpui::MouseDownEvent, window, cx| {
                    if event.button == MouseButton::Left {
                        cx.stop_propagation();
                        focus.focus(window, cx);
                    }
                }),
            )
            .child(self.step_button(&plugin.id, spec, -1.0, "−", cx))
            .child(
                div()
                    .w(px(88.))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded_md()
                    .bg(theme::bg_elevated())
                    .child(field),
            )
            .child(self.step_button(&plugin.id, spec, 1.0, "+", cx))
            .into_any_element()
    }

    fn slider_control(
        &self,
        plugin: &PluginInfo,
        spec: &PluginSettingSpec,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let min = spec.min.unwrap_or(0.0);
        let max = spec.max.unwrap_or(100.0);
        let span = (max - min).abs().max(f64::EPSILON);
        let value = plugin
            .config
            .get(&spec.key)
            .and_then(Value::as_f64)
            .unwrap_or(min);
        let frac = ((value - min) / span).clamp(0.0, 1.0) as f32;
        let bounds_id = format!("plugin-slider:{}:{}", plugin.id, spec.key);
        let paint_id = bounds_id.clone();
        let click_id = bounds_id.clone();
        let plugin_id = plugin.id.clone();
        let spec = spec.clone();
        let drag_plugin = plugin_id.clone();
        let drag_key = spec.key.clone();
        let drag_spec = spec.clone();
        let host = cx.entity().clone();
        let shown = number_text(value);

        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .flex_shrink_0()
            .child(self.step_button(&plugin_id, &spec, -1.0, "−", cx))
            .child(
                div()
                    .id(SharedString::from(bounds_id.clone()))
                    .relative()
                    .w(px(160.))
                    .h(px(22.))
                    .cursor_pointer()
                    .child(
                        canvas(
                            move |bounds, _window, app| {
                                let paint_id = paint_id.clone();
                                host.update(app, |view, _cx| {
                                    view.plugins.bounds.insert(paint_id, bounds);
                                });
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .right(px(0.))
                            .top(px(9.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(theme::bg_elevated())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(frac))
                                    .rounded_full()
                                    .bg(theme::accent()),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(6.))
                            .left(relative(frac))
                            .ml(px(-5.))
                            .size(px(10.))
                            .rounded_full()
                            .bg(theme::white()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            let Some(bounds) = this.plugins.bounds.get(&click_id).copied() else {
                                return;
                            };
                            let width = bounds.size.width.as_f32().max(1.0);
                            let frac = ((event.position.x - bounds.origin.x).as_f32() / width)
                                .clamp(0.0, 1.0);
                            let next = min + (max - min) * (frac as f64);
                            let value = drag_spec.sanitize(Some(&json!(next)));
                            this.write_plugin_setting(&drag_plugin, &drag_key, value, cx);
                        }),
                    ),
            )
            .child(self.step_button(&plugin_id, &spec, 1.0, "+", cx))
            .child(
                div()
                    .min_w(px(28.))
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child(shown),
            )
            .into_any_element()
    }

    fn step_button(
        &self,
        plugin_id: &str,
        spec: &PluginSettingSpec,
        delta: f64,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("plugin-step:{plugin_id}:{}:{delta}", spec.key));
        let arm_id = id.clone();
        let release_id = id.clone();
        let plugin_id = plugin_id.to_string();
        let spec = spec.clone();
        div()
            .id(id)
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .bg(theme::bg_elevated())
            .cursor_pointer()
            .text_size(px(14.))
            .hover_style(|style| style.bg(theme::hover()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(arm_id.clone());
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.armed.as_ref() != Some(&release_id) {
                        return;
                    }
                    let current = this
                        .plugins
                        .list
                        .iter()
                        .find(|plugin| plugin.id == plugin_id)
                        .and_then(|plugin| plugin.config.get(&spec.key))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let step = spec.step.filter(|step| *step > 0.0).unwrap_or(1.0);
                    let value = spec.sanitize(Some(&json!(current + delta * step)));
                    this.write_plugin_setting(&plugin_id, &spec.key, value, cx);
                }),
            )
            .child(label)
            .into_any_element()
    }

    fn plugin_button(
        &self,
        plugin_id: &str,
        spec: &PluginSettingSpec,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("plugin-btn:{plugin_id}:{}", spec.key));
        let arm_id = id.clone();
        let release_id = id.clone();
        let plugin_id = plugin_id.to_string();
        let key = spec.key.clone();
        let label = if spec.label.is_empty() {
            spec.key.clone()
        } else {
            spec.label.clone()
        };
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
                    this.arm(arm_id.clone());
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.armed.as_ref() != Some(&release_id) {
                        return;
                    }
                    this.write_plugin_setting(&plugin_id, &key, json!(true), cx);
                }),
            )
            .child(label)
            .into_any_element()
    }

    fn plugin_switch(&self, plugin_id: &str, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = SharedString::from(format!("plugin-on:{plugin_id}"));
        let arm_id = id.clone();
        let release_id = id.clone();
        let plugin_id = plugin_id.to_string();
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
                    this.arm(arm_id.clone());
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.armed.as_ref() != Some(&release_id) {
                        return;
                    }
                    this.set_plugin_enabled(&plugin_id, !on, cx);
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

    fn plugin_bool_switch(
        &self,
        plugin_id: &str,
        key: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("plugin-bool:{plugin_id}:{key}"));
        let arm_id = id.clone();
        let release_id = id.clone();
        let plugin_id = plugin_id.to_string();
        let key = key.to_string();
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
                    this.arm(arm_id.clone());
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.armed.as_ref() != Some(&release_id) {
                        return;
                    }
                    this.write_plugin_setting(&plugin_id, &key, json!(!on), cx);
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

    fn plugin_url(
        &self,
        plugin_id: &str,
        index: usize,
        url: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("plugin-url:{plugin_id}:{index}"));
        let arm_id = id.clone();
        let release_id = id.clone();
        let url = url.to_string();
        let shown = url.clone();
        div()
            .id(id)
            .text_size(px(12.))
            .text_color(theme::accent())
            .cursor_pointer()
            .child(shown)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(arm_id.clone());
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.armed.as_ref() != Some(&release_id) {
                        return;
                    }
                    if let Err(error) = crate::ui::plugins::open_url(&url) {
                        this.plugins.error = Some(error);
                        cx.notify();
                    }
                }),
            )
            .into_any_element()
    }

    fn delete_plugin_button(&self, plugin_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let confirming = self.plugins.confirm_delete.as_deref() == Some(plugin_id);
        let label = if confirming { "Delete?" } else { "Delete" };
        let id = SharedString::from(format!("plugin-delete:{plugin_id}"));
        let arm_id = id.clone();
        let release_id = id.clone();
        let plugin_id = plugin_id.to_string();
        div()
            .id(id)
            .h(px(28.))
            .px(px(10.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded_md()
            .bg(theme::bg_elevated())
            .text_size(px(12.))
            .text_color(theme::danger())
            .cursor_pointer()
            .hover_style(|style| style.bg(theme::hover()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, _cx| {
                    this.arm(arm_id.clone());
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.armed.as_ref() != Some(&release_id) || this.plugins.busy.is_some() {
                        return;
                    }
                    if this.plugins.confirm_delete.as_deref() == Some(plugin_id.as_str()) {
                        this.plugins.confirm_delete = None;
                        this.uninstall_plugin(&plugin_id, cx);
                    } else {
                        this.plugins.confirm_delete = Some(plugin_id.clone());
                        cx.notify();
                    }
                }),
            )
            .child(label)
            .into_any_element()
    }

    fn uninstall_plugin(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.plugins.busy.is_some() {
            return;
        }
        let name = self
            .plugins
            .list
            .iter()
            .find(|plugin| plugin.id == id)
            .map(|plugin| plugin.name.clone())
            .unwrap_or_else(|| id.to_string());
        match crate::ui::plugins::uninstall(cx, id) {
            Ok(()) => {
                self.plugins.error = None;
                self.plugins.notice = Some(format!("Removed {name}"));
                self.reload_plugins(cx);
            }
            Err(error) => {
                self.plugins.error = Some(error);
                cx.notify();
            }
        }
    }

    fn set_plugin_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        match crate::ui::plugins::set_enabled(cx, id, enabled) {
            Ok(_) => {
                self.plugins.error = None;
                self.reload_plugins(cx);
            }
            Err(error) => {
                self.plugins.error = Some(error);
                cx.notify();
            }
        }
    }

    fn write_plugin_setting(
        &mut self,
        plugin_id: &str,
        key: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        let draft = draft_key(plugin_id, key);
        let display = json_display(&value);
        self.plugins.synced.insert(draft.clone(), display.clone());
        if let Some(field) = self.plugins.fields.get(&draft).cloned() {
            cx.defer(move |app| {
                field.update(app, |field, cx| {
                    if field.content.to_string() != display {
                        field.replace_text(display, cx);
                    }
                });
            });
        }
        match crate::ui::plugins::set_config(cx, plugin_id, json!({ key: value })) {
            Ok(_) => {
                self.plugins.error = None;
                self.reload_plugins(cx);
            }
            Err(error) => {
                self.plugins.error = Some(error);
                cx.notify();
            }
        }
    }
}

fn make_plugin_field(
    draft_key: &str,
    initial: &str,
    cx: &mut Context<SettingsWindow>,
) -> gpui::Entity<TextField> {
    let draft_key = draft_key.to_string();
    let initial = initial.to_string();
    let settings = cx.entity().clone();
    cx.new(move |cx| {
        let element_id = SharedString::from(format!("plugin-field:{draft_key}"));
        let submit_key = draft_key.clone();
        let change_key = draft_key.clone();
        let change_settings = settings.clone();
        let mut field = TextField::new(
            cx,
            "",
            move |text, window, app| {
                let text = text.to_string();
                let key = change_key.clone();
                let settings = change_settings.clone();
                window.defer(app, move |_, app| {
                    settings.update(app, |this, cx| {
                        this.commit_plugin_text(&key, &text, false, cx);
                    });
                });
            },
            |_, _| {},
        )
        .element_id(element_id);
        field.set_on_submit(move |text, window, app| {
            let text = text.to_string();
            let submit_key = submit_key.clone();
            let settings = settings.clone();
            window.defer(app, move |_, app| {
                settings.update(app, |this, cx| {
                    this.commit_plugin_text(&submit_key, &text, true, cx);
                });
            });
        });
        field.replace_text(initial, cx);
        field
    })
}

impl SettingsWindow {
    /// `finalize` is false while typing: invalid input is ignored and the field text is left alone.
    fn commit_plugin_text(
        &mut self,
        draft_key: &str,
        text: &str,
        finalize: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((plugin_id, key)) = draft_key.split_once(':') else {
            return;
        };
        let Some(spec) = self
            .plugins
            .list
            .iter()
            .find(|plugin| plugin.id == plugin_id)
            .and_then(|plugin| plugin.settings.iter().find(|spec| spec.key == key))
            .cloned()
        else {
            return;
        };
        let value = match spec.kind {
            SettingKind::Number | SettingKind::Slider => {
                let Ok(parsed) = text.trim().parse::<f64>() else {
                    if finalize {
                        self.plugins.error = Some("Enter a number".into());
                        cx.notify();
                    }
                    return;
                };
                spec.sanitize(Some(&json!(parsed)))
            }
            SettingKind::String => json!(text),
            _ => return,
        };
        let unchanged = self
            .plugins
            .list
            .iter()
            .find(|plugin| plugin.id == plugin_id)
            .and_then(|plugin| plugin.config.get(key))
            == Some(&value);
        if unchanged {
            if finalize {
                let display = json_display(&value);
                self.plugins
                    .synced
                    .insert(draft_key.to_string(), display.clone());
                if let Some(field) = self.plugins.fields.get(draft_key).cloned() {
                    field.update(cx, |field, cx| {
                        if field.content.to_string() != display {
                            field.replace_text(display, cx);
                        }
                    });
                }
            }
            return;
        }
        if finalize {
            self.write_plugin_setting(plugin_id, key, value, cx);
        } else {
            match crate::ui::plugins::set_config(cx, plugin_id, json!({ key: value })) {
                Ok(_) => {
                    self.plugins.error = None;
                    self.reload_plugins(cx);
                }
                Err(error) => {
                    self.plugins.error = Some(error);
                    cx.notify();
                }
            }
        }
    }
}

enum StoreState {
    Missing,
    Installed,
    Update,
}

fn store_state(
    plugin: &crate::ui::plugins::store::CatalogPlugin,
    installed: &[PluginInfo],
) -> StoreState {
    match installed.iter().find(|item| item.id == plugin.id) {
        None => StoreState::Missing,
        Some(item)
            if !crate::ui::plugins::store::versions_differ(&item.version, &plugin.version) =>
        {
            StoreState::Installed
        }
        Some(_) => StoreState::Update,
    }
}

fn draft_key(plugin_id: &str, key: &str) -> String {
    format!("{plugin_id}:{key}")
}

fn setting_text(config: &Value, spec: &PluginSettingSpec) -> String {
    match spec.kind {
        SettingKind::Number | SettingKind::Slider => config
            .get(&spec.key)
            .and_then(Value::as_f64)
            .map(number_text)
            .unwrap_or_else(|| "0".into()),
        _ => config
            .get(&spec.key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
}

fn number_text(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn json_display(value: &Value) -> String {
    match value {
        Value::Number(number) => number
            .as_f64()
            .map(number_text)
            .unwrap_or_else(|| number.to_string()),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn http_badge(status: &crate::ui::plugins::HttpStatus) -> Option<AnyElement> {
    let (text, color) = if status.running {
        ("Running", theme::accent())
    } else if status.last_error.is_some() {
        ("Error", theme::danger())
    } else if status.enabled {
        ("Starting…", theme::text_muted())
    } else {
        return None;
    };
    Some(
        div()
            .px(px(8.))
            .h(px(20.))
            .flex()
            .items_center()
            .rounded_full()
            .bg(theme::bg_elevated())
            .text_size(px(11.))
            .text_color(color)
            .child(text)
            .into_any_element(),
    )
}
