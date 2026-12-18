use crate::app_view::{AppTab, LyricsGeneratorApp};
use crate::theme::{with_alpha, Theme};
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, section_title, status_badge,
    truncate_middle_for_width, ButtonTone,
};
use crate::workspace::{queue_status_label, song_display_name, WorkspaceStep};
use gpui::{div, prelude::*, px, AnyElement, Context};
use lyrics_core::api_provider::AudioApiProtocol;
use lyrics_core::song_queue::SongQueueStatus;
use lyrics_core::synced_lyrics::{extract_lrc_payload, parse_lrc};

impl LyricsGeneratorApp {
    pub(crate) fn generate_step_view(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let batch_active = self.batch_runner.is_active();
        let generation_available = self.songs.iter().any(|song| {
            matches!(
                song.status,
                SongQueueStatus::Queued | SongQueueStatus::Cancelled | SongQueueStatus::Failed(_)
            )
        });
        let adjust_available = self
            .songs
            .iter()
            .any(|song| song.editable_lyrics().is_some());
        let model_summary = self
            .active_profile()
            .map(|profile| {
                format!(
                    "{} · {}",
                    self.provider_preset_label(profile.preset),
                    if profile.selected_model_id.is_empty() {
                        self.text("no-active-model").to_string()
                    } else {
                        profile.selected_model_id
                    }
                )
            })
            .unwrap_or_else(|| self.text("no-active-model").to_string());
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink(0.0)
                    .p_3()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.panel)
                    .child(
                        div()
                            .id("generate-model-summary")
                            .h(px(30.0))
                            .px_3()
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(theme.elevated)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_tab = AppTab::ModelsApi;
                                cx.notify();
                            }))
                            .child(caption_text(theme, model_summary)),
                    )
                    .child(button_with_handler(
                        theme,
                        self.text("generate-all"),
                        ButtonTone::Primary,
                        !batch_active && generation_available,
                        cx.listener(|this, _, _, cx| this.start_batch_generation(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("stop-all"),
                        ButtonTone::Danger,
                        batch_active,
                        cx.listener(|this, _, _, cx| {
                            this.batch_runner.cancel_batch();
                            cx.notify();
                        }),
                    ))
                    .child(div().flex_1())
                    .child(button_with_handler(
                        theme,
                        self.text("next-adjust"),
                        ButtonTone::Secondary,
                        adjust_available,
                        cx.listener(|this, _, _, cx| {
                            this.go_to_workspace_step(WorkspaceStep::Adjust, cx)
                        }),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .overflow_hidden()
                    .child(self.generation_song_list(theme, cx))
                    .child(self.live_stream_panel(theme, cx)),
            )
            .into_any_element()
    }

    fn generation_song_list(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let batch_active = self.batch_runner.is_active();
        let rows = self
            .songs
            .iter()
            .map(|song| {
                let song_id = song.id;
                let selected = self.selected_song_id == Some(song_id);
                let status_color = match &song.status {
                    SongQueueStatus::Exported => theme.status_success,
                    SongQueueStatus::Failed(_) => theme.status_error,
                    SongQueueStatus::Cancelled => theme.text_muted,
                    SongQueueStatus::ReadyForReview => theme.status_success,
                    _ => theme.status_warning,
                };
                let elapsed = self.generation_elapsed_label(song_id);
                let streamed_lines = song
                    .streamed_output
                    .lines()
                    .filter(|line| line.trim_start().starts_with('['))
                    .count();
                let mut status_detail = queue_status_label(self, &song.status).to_string();
                if let Some(elapsed) = elapsed {
                    status_detail.push_str(&format!(" · {elapsed}s"));
                }
                if matches!(song.status, SongQueueStatus::StreamingLyrics) {
                    status_detail.push_str(&format!(
                        " · {} {}",
                        streamed_lines,
                        self.text("lines-count")
                    ));
                }
                div()
                    .id(("generate-song-row", song_id.as_u128() as u64))
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if selected {
                        theme.accent_primary
                    } else {
                        theme.border_subtle
                    })
                    .bg(if selected {
                        theme.accent_subtle
                    } else {
                        theme.panel
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.select_song(song_id, cx)))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().overflow_hidden().truncate().child(
                                body_text(
                                    theme,
                                    truncate_middle_for_width(&song_display_name(song), 28),
                                ),
                            ))
                            .child(status_badge(theme, status_detail, status_color)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .when(
                                generation_job_cancellable(&song.status, batch_active),
                                |element| {
                                    element.child(button_with_handler(
                                        theme,
                                        self.text("stop"),
                                        ButtonTone::Danger,
                                        true,
                                        cx.listener(move |this, _, _, cx| {
                                            this.batch_runner.cancel_song(song_id);
                                            cx.notify();
                                        }),
                                    ))
                                },
                            )
                            .when(
                                matches!(song.status, SongQueueStatus::Queued) && !batch_active,
                                |element| {
                                    element.child(button_with_handler(
                                        theme,
                                        self.text("generate"),
                                        ButtonTone::Secondary,
                                        true,
                                        cx.listener(move |this, _, _, cx| {
                                            this.generate_song(song_id, cx)
                                        }),
                                    ))
                                },
                            )
                            .when(
                                matches!(
                                    song.status,
                                    SongQueueStatus::Failed(_)
                                        | SongQueueStatus::Cancelled
                                        | SongQueueStatus::ReadyForReview
                                ) && !batch_active,
                                |element| {
                                    element.child(button_with_handler(
                                        theme,
                                        self.text("retry"),
                                        ButtonTone::Secondary,
                                        true,
                                        cx.listener(move |this, _, _, cx| {
                                            this.generate_song(song_id, cx)
                                        }),
                                    ))
                                },
                            ),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .w(px(290.0))
            .flex_shrink(0.0)
            .h_full()
            .border_r_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .child(
                div()
                    .id("generation-song-list-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(rows),
            )
            .into_any_element()
    }

    fn live_stream_panel(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(song) = self.selected_song().cloned() else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(caption_text(theme, self.text("select-song-to-monitor")))
                .into_any_element();
        };
        let song_id = song.id;
        let active = generation_job_cancellable(&song.status, self.batch_runner.is_active());
        let elapsed = self
            .generation_elapsed_label(song_id)
            .map(|seconds| format!("{seconds}s"))
            .unwrap_or_default();
        let partial_lyrics_available = extract_lrc_payload(&song.streamed_output)
            .and_then(|payload| parse_lrc(&payload).ok())
            .is_some_and(|lyrics| !lyrics.lines.is_empty());
        let output_body: AnyElement = if let SongQueueStatus::Failed(error) = &song.status {
            div()
                .m_3()
                .p_4()
                .rounded(px(8.0))
                .border_1()
                .border_color(theme.status_error)
                .bg(with_alpha(theme.status_error, 0.08))
                .flex()
                .flex_col()
                .gap_3()
                .child(section_title(theme, self.text("generation-failed")))
                .child(body_text(theme, error.clone()))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button_with_handler(
                            theme,
                            self.text("retry"),
                            ButtonTone::Primary,
                            !self.batch_runner.is_active(),
                            cx.listener(move |this, _, _, cx| this.generate_song(song_id, cx)),
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("open-config"),
                            ButtonTone::Secondary,
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.active_tab = AppTab::ModelsApi;
                                cx.notify();
                            }),
                        )),
                )
                .into_any_element()
        } else if song.streamed_output.is_empty() {
            let waiting_key = if !active {
                "stream-output-empty"
            } else if self.active_profile().is_some_and(|profile| {
                matches!(
                    profile.protocol,
                    AudioApiProtocol::OpenAiCompatibleTranscription
                )
            }) {
                "waiting-for-transcription"
            } else {
                "waiting-for-stream"
            };
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .child(caption_text(theme, self.text(waiting_key)))
                .into_any_element()
        } else {
            div()
                .p_3()
                .child(
                    div()
                        .font_family("monospace")
                        .text_size(px(theme.scaled_font_size(12.0)))
                        .line_height(px(theme.scaled_font_size(18.0)))
                        .text_color(theme.text_primary)
                        .child(song.streamed_output.clone()),
                )
                .into_any_element()
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink(0.0)
                    .p_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .overflow_hidden()
                            .child(body_text(
                                theme,
                                truncate_middle_for_width(&song_display_name(&song), 64),
                            ))
                            .child(caption_text(
                                theme,
                                format!("{} {}", queue_status_label(self, &song.status), elapsed),
                            )),
                    )
                    .child(status_badge(
                        theme,
                        queue_status_label(self, &song.status),
                        if matches!(song.status, SongQueueStatus::Failed(_)) {
                            theme.status_error
                        } else if active {
                            theme.status_warning
                        } else {
                            theme.status_success
                        },
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("stop"),
                        ButtonTone::Danger,
                        active,
                        cx.listener(move |this, _, _, cx| {
                            this.batch_runner.cancel_song(song_id);
                            cx.notify();
                        }),
                    )),
            )
            .when(
                matches!(song.status, SongQueueStatus::Cancelled),
                |element| {
                    element.child(
                        div()
                            .flex_shrink(0.0)
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .bg(theme.panel)
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(status_badge(
                                theme,
                                self.text("stopped-by-user"),
                                theme.status_warning,
                            ))
                            .child(button_with_handler(
                                theme,
                                self.text("use-partial-lyrics"),
                                ButtonTone::Secondary,
                                partial_lyrics_available,
                                cx.listener(move |this, _, _, cx| {
                                    this.use_partial_streamed_lyrics(song_id, cx)
                                }),
                            ))
                            .child(button_with_handler(
                                theme,
                                self.text("retry"),
                                ButtonTone::Ghost,
                                !self.batch_runner.is_active(),
                                cx.listener(move |this, _, _, cx| this.generate_song(song_id, cx)),
                            )),
                    )
                },
            )
            .child(
                div()
                    .id("live-stream-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.stream_scroll_handle)
                    .child(output_body),
            )
            .into_any_element()
    }

    fn generation_elapsed_label(&self, song_id: uuid::Uuid) -> Option<String> {
        self.generation_started_at
            .get(&song_id)
            .map(|started| started.elapsed().as_secs().to_string())
    }
}

fn generation_job_cancellable(status: &SongQueueStatus, batch_active: bool) -> bool {
    matches!(
        status,
        SongQueueStatus::PreparingAudio
            | SongQueueStatus::WaitingForModel
            | SongQueueStatus::StreamingLyrics
    ) || (batch_active && matches!(status, SongQueueStatus::Queued))
}
