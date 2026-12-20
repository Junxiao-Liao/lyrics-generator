use crate::app_view::{AppTab, LyricsGeneratorApp, ToastKind};
use crate::theme::{with_alpha, Theme};
use crate::ui_controls::{
    body_text, button_with_handler, button_with_id, caption_text, chip_with_handler, section_title,
    truncate_middle_for_width, ButtonTone,
};
use crate::workspace::{active_batch_phase_key, queue_status_label};
use gpui::{div, img, prelude::*, px, AnyElement, Context, MouseButton};
use lyrics_core::song_queue::SongQueueStatus;

impl LyricsGeneratorApp {
    pub(crate) fn top_bar(
        &mut self,
        theme: Theme,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active_profile = self.active_profile();
        let model_configured = active_profile
            .as_ref()
            .map(|profile| profile.is_configured())
            .unwrap_or(false);
        let active_model = if model_configured {
            active_profile
                .filter(|profile| !profile.selected_model_id.is_empty())
                .map(|profile| {
                    format!(
                        "{} · {}",
                        self.provider_preset_label(profile.preset),
                        profile.selected_model_id
                    )
                })
                .unwrap_or_else(|| self.text("no-active-model").to_string())
        } else {
            self.text("configuration-required").to_string()
        };
        let batch_active = self.batch_runner.is_active();
        let active_song_count = self
            .songs
            .iter()
            .filter(|song| {
                matches!(
                    song.status,
                    lyrics_core::song_queue::SongQueueStatus::PreparingAudio
                        | lyrics_core::song_queue::SongQueueStatus::WaitingForModel
                        | lyrics_core::song_queue::SongQueueStatus::Thinking
                        | lyrics_core::song_queue::SongQueueStatus::StreamingLyrics
                        | lyrics_core::song_queue::SongQueueStatus::Exporting
                )
            })
            .count();
        let batch_song_count = self
            .songs
            .iter()
            .filter(|song| {
                matches!(
                    song.status,
                    lyrics_core::song_queue::SongQueueStatus::Queued
                        | lyrics_core::song_queue::SongQueueStatus::PreparingAudio
                        | lyrics_core::song_queue::SongQueueStatus::WaitingForModel
                        | lyrics_core::song_queue::SongQueueStatus::Thinking
                        | lyrics_core::song_queue::SongQueueStatus::StreamingLyrics
                        | lyrics_core::song_queue::SongQueueStatus::Exporting
                )
            })
            .count();
        let batch_phase_key = active_batch_phase_key(&self.songs);
        let active_model_label =
            truncate_middle_for_width(&active_model, if compact { 24 } else { 38 });
        let batch_activity_label = if batch_active {
            format!(
                "{}/{} {}",
                active_song_count,
                batch_song_count,
                self.text(batch_phase_key)
            )
        } else {
            self.text("no-active-batch").to_string()
        };
        div()
            .h(px(theme.scaled_bar_height(46.0)))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .px_4()
            .bg(theme.panel)
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(img("icons/app-icon.png").size(px(24.0)).rounded(px(6.0)))
                    .when(!compact, |element| {
                        element.child(
                            div()
                                .text_size(px(theme.scaled_font_size(14.0)))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(self.text("app-title")),
                        )
                    })
                    .child(self.navigation(theme, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .flex_shrink(1.0)
                    .overflow_hidden()
                    .when_some(self.update_notice.clone(), |element, notice| {
                        element.child(
                            div()
                                .id("update-notice-pill")
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.active_tab = AppTab::Settings;
                                    cx.notify();
                                }))
                                .h(px(theme.scaled_control_height(28.0)))
                                .px_3()
                                .flex()
                                .items_center()
                                .rounded_full()
                                .bg(theme.accent_subtle)
                                .text_color(theme.accent_primary)
                                .text_size(px(theme.scaled_font_size(12.0)))
                                .max_w(px(150.0))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(notice),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("active-model-pill")
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_tab = AppTab::ModelsApi;
                                cx.notify();
                            }))
                            .h(px(theme.scaled_control_height(28.0)))
                            .px_3()
                            .min_w_0()
                            .flex_shrink(1.0)
                            .overflow_hidden()
                            .max_w(px(if compact { 180.0 } else { 280.0 }))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .border_1()
                            .border_color(theme.border_default)
                            .bg(theme.elevated)
                            .text_color(if model_configured {
                                theme.text_secondary
                            } else {
                                theme.status_warning
                            })
                            .text_size(px(theme.scaled_font_size(12.0)))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(active_model_label),
                            ),
                    )
                    .child(
                        div()
                            .id("batch-activity-pill")
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.activity_popover_open = !this.activity_popover_open;
                                cx.notify();
                            }))
                            .h(px(theme.scaled_control_height(28.0)))
                            .px_3()
                            .flex()
                            .items_center()
                            .rounded_full()
                            .border_1()
                            .border_color(if batch_active {
                                theme.accent_primary
                            } else {
                                theme.border_default
                            })
                            .bg(if batch_active {
                                theme.accent_subtle
                            } else {
                                theme.panel
                            })
                            .text_color(if batch_active {
                                theme.accent_primary
                            } else {
                                theme.text_muted
                            })
                            .text_size(px(theme.scaled_font_size(12.0)))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(batch_activity_label),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn navigation(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(chip_with_handler(
                theme,
                self.text("workspace"),
                matches!(self.active_tab, AppTab::Workspace),
                cx.listener(|this, _, _, cx| {
                    this.active_tab = AppTab::Workspace;
                    cx.notify();
                }),
            ))
            .child(chip_with_handler(
                theme,
                self.text("models-api"),
                matches!(self.active_tab, AppTab::ModelsApi),
                cx.listener(|this, _, _, cx| {
                    this.active_tab = AppTab::ModelsApi;
                    cx.notify();
                }),
            ))
            .child(chip_with_handler(
                theme,
                self.text("settings"),
                matches!(self.active_tab, AppTab::Settings),
                cx.listener(|this, _, _, cx| {
                    this.active_tab = AppTab::Settings;
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    pub(crate) fn activity_popover(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.activity_popover_open {
            return None;
        }
        let batch_active = self.batch_runner.is_active();
        let rows =
            self.songs
                .iter()
                .filter(|song| {
                    matches!(
                        song.status,
                        SongQueueStatus::Queued
                            | SongQueueStatus::PreparingAudio
                            | SongQueueStatus::WaitingForModel
                            | SongQueueStatus::Thinking
                            | SongQueueStatus::StreamingLyrics
                    )
                })
                .map(|song| {
                    let song_id = song.id;
                    div()
                        .p_2()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.panel)
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().overflow_hidden().truncate().child(
                            body_text(theme, truncate_middle_for_width(&song.file_name, 32)),
                        ))
                        .child(caption_text(theme, queue_status_label(self, &song.status)))
                        .child(button_with_handler(
                            theme,
                            self.text("cancel"),
                            ButtonTone::Danger,
                            batch_active,
                            cx.listener(move |this, _, _, cx| {
                                this.batch_runner.cancel_song(song_id);
                                cx.notify();
                            }),
                        ))
                        .into_any_element()
                })
                .collect::<Vec<_>>();
        let content: AnyElement = if rows.is_empty() {
            caption_text(theme, self.text("no-active-batch")).into_any_element()
        } else {
            div()
                .id("activity-popover-list")
                .flex()
                .flex_col()
                .gap_2()
                .max_h(px(260.0))
                .overflow_y_scroll()
                .children(rows)
                .into_any_element()
        };
        Some(
            div()
                .absolute()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.activity_popover_open = false;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(theme.scaled_bar_height(46.0) + 6.0))
                        .right(px(12.0))
                        .w(px(380.0))
                        .max_h(px(420.0))
                        .overflow_hidden()
                        .p_3()
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(theme.border_default)
                        .bg(theme.elevated)
                        .flex()
                        .flex_col()
                        .gap_3()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_this, _, _, cx| cx.stop_propagation()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(section_title(theme, self.text("batch-activity")))
                                .child(div().flex_1())
                                .child(button_with_handler(
                                    theme,
                                    self.text("close"),
                                    ButtonTone::Ghost,
                                    true,
                                    cx.listener(|this, _, _, cx| {
                                        this.activity_popover_open = false;
                                        cx.notify();
                                    }),
                                )),
                        )
                        .child(content)
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(button_with_handler(
                                    theme,
                                    self.text("workspace"),
                                    ButtonTone::Secondary,
                                    true,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_tab = AppTab::Workspace;
                                        this.activity_popover_open = false;
                                        cx.notify();
                                    }),
                                ))
                                .child(button_with_handler(
                                    theme,
                                    self.text("cancel-batch"),
                                    ButtonTone::Danger,
                                    batch_active,
                                    cx.listener(|this, _, _, cx| {
                                        this.batch_runner.cancel_batch();
                                        this.activity_popover_open = false;
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn toast_overlay(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.toasts.is_empty() {
            return None;
        }
        let now = std::time::Instant::now();
        self.toasts.retain(|toast| {
            now.duration_since(toast.created_at).as_secs() < toast.kind.auto_dismiss_seconds()
        });
        let elements = self
            .toasts
            .iter()
            .take(4)
            .map(|toast| {
                let toast_id = toast.id;
                let color = match toast.kind {
                    ToastKind::Info => theme.accent_primary,
                    ToastKind::Success => theme.status_success,
                    ToastKind::Warning => theme.status_warning,
                    ToastKind::Error => theme.status_error,
                };
                div()
                    .id(("toast-notification", toast_id))
                    .px_3()
                    .py_2()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(with_alpha(color, 0.45))
                    .bg(theme.elevated)
                    .text_color(theme.text_primary)
                    .text_size(px(theme.scaled_font_size(12.0)))
                    .max_w(px(520.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dismiss_toast(toast_id, cx);
                    }))
                    .child(
                        div()
                            .w(px(4.0))
                            .h(px(theme.scaled_control_height(18.0)))
                            .rounded_full()
                            .bg(color),
                    )
                    .child(div().flex_1().min_w_0().child(toast.message.clone()))
                    .children(toast.copy_text.clone().map(|copy_text| {
                        button_with_id(
                            theme,
                            format!("toast-copy-path-{toast_id}").into(),
                            self.text("copy-path").into(),
                            ButtonTone::Ghost,
                            true,
                            cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    copy_text.clone(),
                                ));
                                this.dismiss_toast(toast_id, cx);
                                this.toast(ToastKind::Success, this.text("path-copied"), cx);
                            }),
                        )
                        .into_any_element()
                    }))
                    .child(
                        div()
                            .id(("toast-dismiss-button", toast_id))
                            .w(px(theme.scaled_control_height(22.0)))
                            .h(px(theme.scaled_control_height(22.0)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .text_color(theme.text_muted)
                            .hover(|style| style.bg(theme.selected).text_color(theme.text_primary))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.dismiss_toast(toast_id, cx);
                            }))
                            .child("×"),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        Some(
            div()
                .absolute()
                .top(px(theme.scaled_bar_height(46.0) + 8.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .children(elements),
                )
                .into_any_element(),
        )
    }
}
