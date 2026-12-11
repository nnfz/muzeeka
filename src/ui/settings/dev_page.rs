use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use gpui::{div, prelude::*, px, AnyElement, Context, ParentElement, Styled};

use super::{card, section_heading, SettingsWindow};
use crate::ui::catalog;
use crate::ui::import::{self, RebuildMode};
use crate::ui::theme;

pub(super) struct DevUi {
    busy: Option<RebuildMode>,
    done: Arc<AtomicUsize>,
    total: Arc<AtomicUsize>,
    status: Option<String>,
}

impl DevUi {
    pub(super) fn new() -> Self {
        Self {
            busy: None,
            done: Arc::new(AtomicUsize::new(0)),
            total: Arc::new(AtomicUsize::new(0)),
            status: None,
        }
    }

    pub(super) fn running(&self) -> bool {
        self.busy.is_some()
    }
}

impl SettingsWindow {
    pub(super) fn dev_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.dev.busy;
        let progress = format!(
            "{} / {}",
            self.dev.done.load(Ordering::Relaxed),
            self.dev.total.load(Ordering::Relaxed)
        );
        let status = match busy {
            Some(RebuildMode::Covers) => Some(format!("Rebuilding covers… {progress}")),
            Some(RebuildMode::Library) => Some(format!("Rescanning library… {progress}")),
            None => self.dev.status.clone(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(section_heading(
                "Dev",
                "Maintenance tools for the library and its cache.",
            ))
            .child(
                card()
                    .child(self.dev_row(
                        "Rebuild covers",
                        "Regenerate every cached cover from the audio files and remove unused ones",
                        self.dev_button(
                            "dev-covers",
                            "Rebuild",
                            busy.is_some(),
                            RebuildMode::Covers,
                            cx,
                        ),
                    ))
                    .child(self.dev_row(
                        "Rescan library",
                        "Re-read tags, duration and covers of every track. Manual tag edits are overwritten",
                        self.dev_button(
                            "dev-library",
                            "Rescan",
                            busy.is_some(),
                            RebuildMode::Library,
                            cx,
                        ),
                    )),
            )
            .when_some(status, |column, text| {
                column.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(text),
                )
            })
            .into_any_element()
    }

    fn dev_row(&self, title: &'static str, detail: &'static str, button: AnyElement) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .py(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_size(px(13.)).child(title))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(detail),
                    ),
            )
            .child(button)
            .into_any_element()
    }

    fn dev_button(
        &self,
        id: &'static str,
        label: &'static str,
        disabled: bool,
        mode: RebuildMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if disabled {
            return div()
                .h(px(28.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded_md()
                .bg(theme::bg_elevated())
                .opacity(0.5)
                .text_size(px(12.))
                .child(label)
                .into_any_element();
        }
        self.settings_button(id, label, cx, move |this, cx| this.start_dev_job(mode, cx))
    }

    fn start_dev_job(&mut self, mode: RebuildMode, cx: &mut Context<Self>) {
        if self.dev.busy.is_some() {
            return;
        }
        self.dev.busy = Some(mode);
        self.dev.status = None;
        self.dev.done.store(0, Ordering::Relaxed);
        self.dev.total.store(0, Ordering::Relaxed);
        let done = self.dev.done.clone();
        let total = self.dev.total.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let db = catalog::open_library()?;
                    import::rebuild_library(&db, mode, &done, &total)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let reload = view.session.update(cx, |session, cx| {
                    let reload = session.reload_lists();
                    cx.notify();
                    reload
                });
                view.dev.busy = None;
                view.dev.status = Some(match (result, reload) {
                    (Ok(message), Ok(())) => message,
                    (Ok(message), Err(error)) => format!("{message}; reload failed: {error}"),
                    (Err(error), _) => format!("Failed: {error}"),
                });
                cx.notify();
            });
        })
        .detach();
    }
}
