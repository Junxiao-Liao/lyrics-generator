use crate::app_view::{AppTab, LyricsGeneratorApp};
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, chip_with_handler, status_badge,
    truncate_middle_for_width, ButtonTone,
};
use crate::workspace::{queue_status_label, song_display_name, WorkspaceStep};
use gpui::{div, prelude::*, px, AnyElement, Context};
use lyrics_core::api_provider::AudioApiProtocol;
use lyrics_core::song_queue::{
    LanguageScriptHint, SongQueueItem, SongQueueStatus, TimestampAlignmentMode,
};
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
                            .h(px(theme.scaled_control_height(30.0)))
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
        let rows =
            self.songs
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
                    if matches!(song.status, SongQueueStatus::Thinking) {
                        status_detail.push_str(&format!(
                            " · {} {}",
                            song.streamed_reasoning.chars().count(),
                            self.text("chars-count")
                        ));
                    }
                    if song.status.is_actively_generating() {
                        if let Some((completed_chunks, total_chunks)) =
                            song.generation_diagnostics
                                .as_ref()
                                .and_then(|diagnostics| {
                                    diagnostics.total_chunks.filter(|total| *total > 1).map(
                                        |total| (diagnostics.completed_chunks.unwrap_or(0), total),
                                    )
                                })
                        {
                            let current_chunk = (completed_chunks + 1).min(total_chunks);
                            status_detail.push_str(&format!(
                                " · {} {current_chunk}/{total_chunks}",
                                self.text("chunk-progress")
                            ));
                        }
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
            .w(px(290.0 * theme.font_scale.clamp(1.0, 1.35)))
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
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(caption_text(theme, self.text("no-song-selected")))
                .into_any_element();
        };
        self.selected_live_stream_panel(theme, cx, song)
    }

    fn selected_live_stream_panel(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: SongQueueItem,
    ) -> AnyElement {
        let active = generation_job_cancellable(&song.status, self.batch_runner.is_active());
        let song_id = song.id;
        let elapsed = self
            .generation_elapsed_label(song_id)
            .map(|seconds| format!("· {seconds}s"))
            .unwrap_or_default();
        let partial_lyrics_available = extract_lrc_payload(&song.streamed_output)
            .and_then(|payload| parse_lrc(&payload).ok())
            .is_some_and(|lyrics| !lyrics.lines.is_empty());
        let failure_message = match &song.status {
            SongQueueStatus::Failed(message) => Some(message.clone()),
            _ => None,
        };
        let output_empty = song.streamed_output.is_empty();
        let thinking_fill_available_space = output_empty
            && song.status == SongQueueStatus::Thinking
            && self.thinking_panel_expanded;
        let waiting_key = if !active {
            "stream-output-empty"
        } else if song.status == SongQueueStatus::Thinking {
            "waiting-after-reasoning"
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
        let output_body = if let Some(message) = failure_message {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .p_6()
                .child(caption_text(theme, self.text("generation-failed")))
                .child(
                    div()
                        .text_size(px(theme.scaled_font_size(12.0)))
                        .text_color(theme.status_error)
                        .child(message),
                )
                .child(button_with_handler(
                    theme,
                    self.text("retry"),
                    ButtonTone::Secondary,
                    !self.batch_runner.is_active(),
                    cx.listener(move |this, _, _, cx| this.generate_song(song_id, cx)),
                ))
                .into_any_element()
        } else if output_empty {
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
            .when_some(
                self.generation_diagnostics_strip(theme, &song),
                |element, diagnostics| element.child(diagnostics),
            )
            .child(self.generation_hints_panel(theme, cx, &song))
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
                    .flex_1()
                    .min_h(px(120.0))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .when(
                        !song.streamed_reasoning.is_empty()
                            || song.status == SongQueueStatus::Thinking,
                        |element| {
                            element.child(self.thinking_stream_panel(
                                theme,
                                cx,
                                &song,
                                thinking_fill_available_space,
                            ))
                        },
                    )
                    .child(
                        div()
                            .id("live-stream-scroll")
                            .when(!thinking_fill_available_space, |element| {
                                element.flex_1().min_h_0()
                            })
                            .overflow_y_scroll()
                            .track_scroll(&self.stream_scroll_handle)
                            .child(output_body),
                    ),
            )
            .into_any_element()
    }

    fn generation_diagnostics_strip(
        &self,
        theme: Theme,
        song: &SongQueueItem,
    ) -> Option<AnyElement> {
        let diagnostics = song.generation_diagnostics.as_ref()?;
        let transport = if diagnostics.passed_through_original {
            self.text("diagnostics-passthrough")
        } else {
            self.text("diagnostics-transcoded")
        };
        let mut parts = vec![format!(
            "{}: {} · {} · {}",
            self.text("diagnostics-audio"),
            format_diagnostics_size(diagnostics.prepared_size_bytes),
            diagnostics.prepared_format.to_uppercase(),
            transport
        )];
        if let Some(sample_rate_hz) = diagnostics.prepared_sample_rate_hz {
            parts.push(format_sample_rate(sample_rate_hz));
        }
        if let Some(total_chunks) = diagnostics.total_chunks.filter(|total| *total > 1) {
            let completed_chunks = diagnostics.completed_chunks.unwrap_or(0);
            let current_chunk = if song.status.is_actively_generating() {
                (completed_chunks + 1).min(total_chunks)
            } else {
                completed_chunks.min(total_chunks)
            };
            parts.push(format!(
                "{} {current_chunk}/{total_chunks}",
                self.text("chunk-progress")
            ));
        }
        if let Some(finish_reason) = &diagnostics.finish_reason {
            parts.push(format!(
                "{}: {finish_reason}",
                self.text("diagnostics-finish")
            ));
        }
        let abnormal_finish = diagnostics
            .finish_reason
            .as_deref()
            .is_some_and(|finish_reason| !finish_reason.eq_ignore_ascii_case("stop"));
        Some(
            div()
                .flex_shrink(0.0)
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(theme.border_subtle)
                .bg(theme.panel)
                .text_size(px(theme.scaled_font_size(11.0)))
                .text_color(if abnormal_finish {
                    theme.status_warning
                } else {
                    theme.text_muted
                })
                .child(parts.join(" · "))
                .into_any_element(),
        )
    }

    fn thinking_stream_panel(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: &SongQueueItem,
        fill_available_space: bool,
    ) -> AnyElement {
        let expanded = self.thinking_panel_expanded;
        let fill_available_space = fill_available_space && expanded;
        let character_count = song.streamed_reasoning.chars().count();
        let toggle_label = if expanded {
            self.text("hide-reasoning")
        } else {
            self.text("show-reasoning")
        };
        div()
            .when(fill_available_space, |element| element.flex_1().min_h_0())
            .when(!fill_available_space, |element| element.flex_shrink(0.0))
            .border_b_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .flex()
            .flex_col()
            .child(
                div()
                    .id("thinking-panel-header")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.thinking_panel_expanded = !this.thinking_panel_expanded;
                        cx.notify();
                    }))
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(body_text(theme, self.text("model-reasoning")))
                            .child(status_badge(
                                theme,
                                queue_status_label(self, &song.status),
                                theme.status_warning,
                            )),
                    )
                    .child(caption_text(
                        theme,
                        format!(
                            "{} {} · {}",
                            character_count,
                            self.text("chars-count"),
                            toggle_label
                        ),
                    )),
            )
            .when(expanded, |element| {
                element.child(
                    div()
                        .id("thinking-stream-scroll")
                        .when(fill_available_space, |element| element.flex_1().min_h_0())
                        .when(!fill_available_space, |element| element.max_h(px(200.0)))
                        .overflow_y_scroll()
                        .track_scroll(&self.reasoning_scroll_handle)
                        .px_3()
                        .pb_3()
                        .child(
                            div()
                                .font_family("monospace")
                                .text_size(px(theme.scaled_font_size(12.0)))
                                .line_height(px(theme.scaled_font_size(17.0)))
                                .text_color(theme.text_muted)
                                .child(if song.streamed_reasoning.is_empty() {
                                    self.text("thinking").to_string()
                                } else {
                                    song.streamed_reasoning.clone()
                                }),
                        ),
                )
            })
            .into_any_element()
    }

    fn generation_hints_panel(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: &SongQueueItem,
    ) -> AnyElement {
        let expanded = self.generation_hints_panel_expanded;
        let editable = !song.status.is_actively_generating();
        let hints_active = song.generation_hints.has_any_hint();
        let selected_language_hint = song.generation_hints.language_hint;
        let selected_language_label = self
            .text(selected_language_hint.localization_key())
            .to_string();
        let language_picker_open = self.language_hint_picker_open;
        let language_control = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(button_with_handler(
                        theme,
                        format!("{selected_language_label} ▾"),
                        if language_picker_open {
                            ButtonTone::Primary
                        } else {
                            ButtonTone::Secondary
                        },
                        editable,
                        cx.listener(|this, _, _, cx| {
                            this.language_hint_picker_open = !this.language_hint_picker_open;
                            cx.notify();
                        }),
                    ))
                    .when(selected_language_hint.is_explicit(), |element| {
                        element.child(button_with_handler(
                            theme,
                            self.text("reset"),
                            ButtonTone::Ghost,
                            editable,
                            cx.listener(|this, _, _, cx| {
                                this.set_selected_language_hint(LanguageScriptHint::AutoDetect, cx)
                            }),
                        ))
                    }),
            )
            .when(language_picker_open && editable, |element| {
                element.child(
                    div()
                        .p_2()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.elevated)
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(LanguageScriptHint::ALL.iter().copied().map(|hint| {
                            chip_with_handler(
                                theme,
                                self.text(hint.localization_key()),
                                hint == selected_language_hint,
                                cx.listener(move |this, _, _, cx| {
                                    this.set_selected_language_hint(hint, cx)
                                }),
                            )
                        })),
                )
            })
            .into_any_element();
        let reference_summary = song
            .generation_hints
            .reference_lyrics
            .as_deref()
            .map(reference_lyrics_summary);
        let track_metadata_preview = track_metadata_preview(song);
        let track_metadata_available = track_metadata_preview.is_some();
        div()
            .flex_shrink(1.0)
            .min_h_0()
            .overflow_hidden()
            .border_b_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .flex()
            .flex_col()
            .child(
                div()
                    .id("generation-hints-header")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.generation_hints_panel_expanded =
                            !this.generation_hints_panel_expanded;
                        cx.notify();
                    }))
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(body_text(theme, self.text("generation-hints")))
                    .when(hints_active, |element| {
                        element.child(status_badge(
                            theme,
                            self.text("hints-active"),
                            theme.accent_primary,
                        ))
                    })
                    .child(div().flex_1())
                    .child(caption_text(
                        theme,
                        if expanded {
                            self.text("hide-reasoning")
                        } else {
                            self.text("show-reasoning")
                        },
                    )),
            )
            .when(expanded, |element| {
                element.child(
                    div()
                        .id("generation-hints-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_3()
                        .pb_3()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex_shrink(0.0)
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(caption_text(theme, self.text("language-hint")))
                                .child(language_control),
                        )
                        .child(
                            div()
                                .flex_shrink(0.0)
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(button_with_handler(
                                    theme,
                                    self.text("include-track-metadata"),
                                    if song.generation_hints.include_track_metadata {
                                        ButtonTone::Primary
                                    } else {
                                        ButtonTone::Secondary
                                    },
                                    editable && track_metadata_available,
                                    cx.listener(|this, _, _, cx| {
                                        this.toggle_selected_track_metadata_hint(cx)
                                    }),
                                ))
                                .child(caption_text(
                                    theme,
                                    track_metadata_preview.unwrap_or_else(|| {
                                        self.text("no-track-metadata").to_string()
                                    }),
                                )),
                        )
                        .child(
                            div()
                                .flex_shrink(0.0)
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(caption_text(theme, self.text("alignment-mode")))
                                .children(
                                    [
                                        (TimestampAlignmentMode::Auto, self.text("alignment-auto")),
                                        (
                                            TimestampAlignmentMode::SinglePass,
                                            self.text("alignment-single-pass"),
                                        ),
                                        (
                                            TimestampAlignmentMode::ChunkedWindows,
                                            self.text("alignment-chunked"),
                                        ),
                                    ]
                                    .into_iter()
                                    .map(|(mode, label)| {
                                        button_with_handler(
                                            theme,
                                            label,
                                            if song.generation_hints.timestamp_alignment_mode
                                                == mode
                                            {
                                                ButtonTone::Primary
                                            } else {
                                                ButtonTone::Secondary
                                            },
                                            editable,
                                            cx.listener(move |this, _, _, cx| {
                                                this.set_selected_timestamp_alignment_mode(mode, cx)
                                            }),
                                        )
                                        .into_any_element()
                                    }),
                                )
                                .child(button_with_handler(
                                    theme,
                                    self.text("snap-to-onsets"),
                                    if song.generation_hints.snap_timestamps_to_onsets {
                                        ButtonTone::Primary
                                    } else {
                                        ButtonTone::Secondary
                                    },
                                    editable,
                                    cx.listener(|this, _, _, cx| {
                                        this.toggle_selected_snap_timestamps_to_onsets(cx)
                                    }),
                                )),
                        )
                        .child(
                            div()
                                .flex_shrink(0.0)
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_2()
                                        .child(caption_text(theme, self.text("reference-lyrics")))
                                        .when_some(
                                            reference_summary,
                                            |element, (lines, characters)| {
                                                element.child(caption_text(
                                                    theme,
                                                    format!(
                                                        "{} {} · {} {}",
                                                        lines,
                                                        self.text("lines-count"),
                                                        characters,
                                                        self.text("chars-count")
                                                    ),
                                                ))
                                            },
                                        )
                                        .child(div().flex_1().min_w(px(20.0)))
                                        .child(button_with_handler(
                                            theme,
                                            self.text("load-reference-lyrics"),
                                            ButtonTone::Secondary,
                                            editable,
                                            cx.listener(|this, _, _, cx| {
                                                this.load_reference_lyrics_file(cx)
                                            }),
                                        ))
                                        .child(button_with_handler(
                                            theme,
                                            self.text("clear-reference-lyrics"),
                                            ButtonTone::Ghost,
                                            editable && reference_summary.is_some(),
                                            cx.listener(|this, _, _, cx| {
                                                this.clear_reference_lyrics(cx)
                                            }),
                                        )),
                                )
                                .child(self.song_reference_lyrics_input.clone()),
                        ),
                )
            })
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
            | SongQueueStatus::Thinking
            | SongQueueStatus::StreamingLyrics
    ) || (batch_active && matches!(status, SongQueueStatus::Queued))
}
fn track_metadata_preview(song: &SongQueueItem) -> Option<String> {
    let artist = song
        .metadata
        .artist
        .as_deref()
        .map(str::trim)
        .filter(|artist| !artist.is_empty());
    let title = song
        .metadata
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty());
    match (artist, title) {
        (Some(artist), Some(title)) => Some(format!("{artist} - {title}")),
        (Some(artist), None) => Some(artist.to_string()),
        (None, Some(title)) => Some(title.to_string()),
        (None, None) => None,
    }
}

fn reference_lyrics_summary(text: &str) -> (usize, usize) {
    (text.lines().count(), text.chars().count())
}

fn format_sample_rate(sample_rate_hz: u32) -> String {
    if sample_rate_hz.is_multiple_of(1000) {
        format!("{} kHz", sample_rate_hz / 1000)
    } else {
        format!("{:.1} kHz", sample_rate_hz as f32 / 1000.0)
    }
}

fn format_diagnostics_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f32 / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KiB", bytes as f32 / 1024.0)
    }
}
