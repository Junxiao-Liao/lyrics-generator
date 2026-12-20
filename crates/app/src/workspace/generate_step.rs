use crate::app_view::{
    AppTab, GenerationReaderTab, LyricsGeneratorApp, ReaderScrollbarDragGesture,
    ReaderScrollbarDragTarget,
};
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, button_with_id, caption_text, chip_with_handler, status_badge,
    truncate_middle_for_width, ButtonTone,
};
use crate::workspace::{queue_status_label, song_display_name, WorkspaceStep};
use gpui::{
    canvas, div, fill, list, point, prelude::*, px, AnyElement, Bounds, Context, Entity, ListState,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollEvent, ScrollHandle,
};
use lyrics_core::api_provider::AudioApiProtocol;
use lyrics_core::song_queue::{
    GenerationDiagnostics, GenerationTranscriptBlock, GenerationTranscriptBlockKind,
    LanguageScriptHint, SongQueueItem, SongQueueStatus, TimestampAlignmentMode,
};
use lyrics_core::synced_lyrics::{extract_lrc_payload, parse_lrc};

impl LyricsGeneratorApp {
    pub(crate) fn generate_step_view(
        &mut self,
        theme: Theme,
        narrow_queue: bool,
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
        let song_navigation = if narrow_queue {
            self.compact_generation_song_selector(theme, cx)
        } else {
            self.generation_song_list(theme, cx)
        };
        let content_layout = if narrow_queue {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(song_navigation)
                .child(self.live_stream_panel(theme, cx))
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .overflow_hidden()
                .child(song_navigation)
                .child(self.live_stream_panel(theme, cx))
                .into_any_element()
        };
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
                    .child(div().flex_1().min_w(px(12.0)))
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
            .child(content_layout)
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
                    let mut status_detail = queue_status_label(self, &song.status).to_string();
                    if let Some(elapsed) = elapsed {
                        status_detail.push_str(&format!(" · {elapsed}s"));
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
                        .id(format!("generate-song-row-{song_id}"))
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

    fn compact_generation_song_selector(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let buttons = self
            .songs
            .iter()
            .map(|song| {
                let song_id = song.id;
                let selected = self.selected_song_id == Some(song_id);
                div()
                    .id(format!("generation-song-selector-{song_id}"))
                    .h(px(theme.scaled_control_height(32.0)))
                    .px_3()
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_full()
                    .border_1()
                    .border_color(if selected {
                        theme.accent_primary
                    } else {
                        theme.border_default
                    })
                    .bg(if selected {
                        theme.accent_subtle
                    } else {
                        theme.elevated
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.select_song(song_id, cx)))
                    .child(caption_text(
                        theme,
                        truncate_middle_for_width(&song_display_name(song), 24),
                    ))
                    .child(status_badge(
                        theme,
                        queue_status_label(self, &song.status),
                        match &song.status {
                            SongQueueStatus::Failed(_) => theme.status_error,
                            SongQueueStatus::Cancelled => theme.text_muted,
                            SongQueueStatus::ReadyForReview | SongQueueStatus::Exported => {
                                theme.status_success
                            }
                            _ => theme.status_warning,
                        },
                    ))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .flex_shrink(0.0)
            .border_b_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .px_3()
            .py_2()
            .child(
                div()
                    .id("compact-generation-song-selector-scroll")
                    .w_full()
                    .overflow_x_scroll()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(buttons),
            )
            .into_any_element()
    }

    fn live_stream_panel(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(selected_song) = self.selected_song() else {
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
        let transcript_empty = self
            .generation_transcripts
            .get(&selected_song.id)
            .is_none_or(|transcript| transcript.is_empty());
        let song = generation_song_view_state(selected_song, transcript_empty);
        self.selected_live_stream_panel(theme, cx, song)
    }

    fn selected_live_stream_panel(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: GenerationSongViewState,
    ) -> AnyElement {
        let active = generation_job_cancellable(&song.status, self.batch_runner.is_active());
        let batch_active = self.batch_runner.is_active();
        let song_id = song.id;
        let elapsed = self
            .generation_elapsed_label(song_id)
            .map(|seconds| format!("· {seconds}s"))
            .unwrap_or_default();
        let selected_tab = self
            .generation_reader_tabs
            .get(&song_id)
            .copied()
            .unwrap_or(GenerationReaderTab::Hints);
        let hints_active = song.hints_active;
        let terminal_problem = song.terminal_problem;
        let partial_lyrics_available = song.partial_lyrics_available;
        let failure_message = song.failure_message.clone();
        let tab_bar = div()
            .flex_shrink(0.0)
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .relative()
                    .child(button_with_id(
                        theme,
                        format!("generation-hints-tab-{song_id}").into(),
                        self.text("generation-hints").into(),
                        if selected_tab == GenerationReaderTab::Hints {
                            ButtonTone::Primary
                        } else {
                            ButtonTone::Secondary
                        },
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.generation_reader_tabs
                                .insert(song_id, GenerationReaderTab::Hints);
                            cx.notify();
                        }),
                    ))
                    .when(hints_active, |element| {
                        element.child(
                            div()
                                .absolute()
                                .top(px(-5.0))
                                .right(px(-5.0))
                                .h(px(theme.scaled_control_height(16.0)))
                                .px_1()
                                .flex()
                                .items_center()
                                .rounded_full()
                                .bg(theme.accent_primary)
                                .text_color(theme.accent_ink)
                                .text_size(px(theme.scaled_font_size(9.0)))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(self.text("hints-active")),
                        )
                    }),
            )
            .child(button_with_id(
                theme,
                format!("generation-model-output-tab-{song_id}").into(),
                self.text("model-output").into(),
                if selected_tab == GenerationReaderTab::ModelOutput {
                    ButtonTone::Primary
                } else {
                    ButtonTone::Secondary
                },
                true,
                cx.listener(move |this, _, _, cx| {
                    this.generation_reader_tabs
                        .insert(song_id, GenerationReaderTab::ModelOutput);
                    cx.notify();
                }),
            ));
        let reader_body = match selected_tab {
            GenerationReaderTab::Hints => self.generation_hints_reader(theme, cx, &song),
            GenerationReaderTab::ModelOutput => self.model_output_reader(theme, cx, &song),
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
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(160.0))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .overflow_hidden()
                            .child(body_text(
                                theme,
                                truncate_middle_for_width(&song.display_name, 64),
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
                    .when(active, |element| {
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
                    })
                    .when(!active && !batch_active, |element| {
                        element.child(button_with_handler(
                            theme,
                            if matches!(song.status, SongQueueStatus::Queued) {
                                self.text("generate")
                            } else {
                                self.text("retry")
                            },
                            ButtonTone::Secondary,
                            true,
                            cx.listener(move |this, _, _, cx| this.generate_song(song_id, cx)),
                        ))
                    }),
            )
            .when_some(
                self.generation_diagnostics_strip(theme, &song),
                |element, diagnostics| element.child(diagnostics),
            )
            .child(tab_bar)
            .when(terminal_problem, |element| {
                element.child(
                    div()
                        .flex_shrink(0.0)
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.panel)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .when(
                            matches!(song.status, SongQueueStatus::Cancelled),
                            |element| {
                                element.child(status_badge(
                                    theme,
                                    self.text("stopped-by-user"),
                                    theme.status_warning,
                                ))
                            },
                        )
                        .when_some(failure_message.clone(), |element, message| {
                            element
                                .child(status_badge(
                                    theme,
                                    self.text("generation-failed"),
                                    theme.status_error,
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(180.0))
                                        .text_size(px(theme.scaled_font_size(12.0)))
                                        .line_height(px(theme.scaled_font_size(17.0)))
                                        .text_color(theme.status_error)
                                        .child(message),
                                )
                        })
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
            })
            .child(reader_body)
            .into_any_element()
    }

    fn generation_hints_reader(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: &GenerationSongViewState,
    ) -> AnyElement {
        let scroll_handle = self.generation_hints_scroll_handle(song.id);
        let content = self.generation_hints_body(theme, cx, song);
        self.scroll_handle_reader(theme, "generation-hints-reader", scroll_handle, content, cx)
    }

    fn scroll_handle_reader(
        &mut self,
        theme: Theme,
        id: &'static str,
        scroll_handle: ScrollHandle,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scrollbar = self.scroll_handle_scrollbar(theme, id, scroll_handle.clone(), cx.entity());
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .overflow_hidden()
            .child(
                div()
                    .id(id)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll_handle)
                    .p_3()
                    .child(content),
            )
            .child(scrollbar)
            .into_any_element()
    }

    fn scroll_handle_scrollbar(
        &mut self,
        theme: Theme,
        id: &'static str,
        scroll_handle: ScrollHandle,
        entity: Entity<Self>,
    ) -> AnyElement {
        reader_scrollbar(
            theme,
            id,
            ReaderScrollbarDragTarget::ScrollHandle(scroll_handle),
            entity,
        )
    }

    fn model_output_reader(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: &GenerationSongViewState,
    ) -> AnyElement {
        let song_id = song.id;
        let list_state = self.generation_output_list_state(song_id);
        let weak_entity = cx.entity().downgrade();
        list_state.set_scroll_handler(move |_, _, cx| {
            let _ = weak_entity.update(cx, |_, cx| cx.notify());
        });
        if song.transcript_empty {
            let waiting_key = if !song.status.is_actively_generating() {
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
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .child(caption_text(theme, self.text(waiting_key)))
                .into_any_element();
        }
        let render_item = cx.processor(move |this, index, _window, cx| {
            this.render_transcript_list_item(theme, song_id, index, cx)
        });
        let scrollbar = reader_scrollbar(
            theme,
            "model-output-reader",
            ReaderScrollbarDragTarget::List(list_state.clone()),
            cx.entity(),
        );
        let follow_tail = list_state.is_following_tail();
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .flex()
            .overflow_hidden()
            .child(
                list(list_state.clone(), render_item)
                    .flex_1()
                    .min_w_0()
                    .h_full(),
            )
            .child(scrollbar)
            .when(!follow_tail, |element| {
                element.child(div().absolute().right(px(24.0)).bottom(px(16.0)).child(
                    button_with_id(
                        theme,
                        format!("jump-to-latest-{song_id}").into(),
                        self.text("jump-to-latest").into(),
                        ButtonTone::Primary,
                        true,
                        cx.listener(move |this, _, _, cx| {
                            let state = this.generation_output_list_state(song_id);
                            state.set_follow_mode(gpui::FollowMode::Tail);
                            state.scroll_to_end();
                            cx.notify();
                        }),
                    ),
                ))
            })
            .into_any_element()
    }

    fn render_transcript_list_item(
        &mut self,
        theme: Theme,
        song_id: uuid::Uuid,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(transcript) = self.generation_transcripts.get(&song_id) else {
            return div().into_any();
        };
        let Some(block) = transcript.get(index).cloned() else {
            return div().into_any();
        };
        let first_in_clip = index == 0
            || transcript
                .get(index - 1)
                .is_some_and(|previous| previous.clip_index != block.clip_index);
        let clip_heading = block.clip_index.and_then(|clip_index| {
            first_in_clip.then(|| format!("{} {}", self.text("transcript-clip"), clip_index + 1))
        });
        let (label, color, reasoning) = transcript_block_label(self, theme, &block);
        let thinking_expanded = self.thinking_panel_expanded;
        let show_text = !reasoning || thinking_expanded;
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pb_3()
            .when(index == 0, |element| element.pt_3())
            .when_some(clip_heading, |element, heading| {
                element.child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(theme.border_subtle)
                        .child(caption_text(theme, heading)),
                )
            })
            .child(
                div()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.panel)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(status_badge(theme, label, color))
                            .child(caption_text(
                                theme,
                                format!(
                                    "{} {}",
                                    block.text.chars().count(),
                                    self.text("chars-count")
                                ),
                            ))
                            .child(div().flex_1().min_w(px(12.0)))
                            .when(reasoning, |element| {
                                element.child(button_with_id(
                                    theme,
                                    format!("thinking-toggle-{song_id}-{index}").into(),
                                    if thinking_expanded {
                                        self.text("hide-reasoning")
                                    } else {
                                        self.text("show-reasoning")
                                    }
                                    .into(),
                                    ButtonTone::Ghost,
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.thinking_panel_expanded =
                                            !this.thinking_panel_expanded;
                                        for list_state in
                                            this.generation_output_list_states.values()
                                        {
                                            list_state.remeasure();
                                        }
                                        cx.notify();
                                    }),
                                ))
                            }),
                    )
                    .when(show_text, |element| {
                        element.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(theme.scaled_font_size(13.0)))
                                .line_height(px(theme.scaled_font_size(20.0)))
                                .text_color(if reasoning {
                                    theme.text_secondary
                                } else {
                                    theme.text_primary
                                })
                                .child(block.text),
                        )
                    }),
            )
            .into_any()
    }

    fn generation_diagnostics_strip(
        &self,
        theme: Theme,
        song: &GenerationSongViewState,
    ) -> Option<AnyElement> {
        let diagnostics = song.diagnostics.as_ref()?;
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

    fn generation_hints_body(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: &GenerationSongViewState,
    ) -> AnyElement {
        let editable = !song.status.is_actively_generating();
        let selected_language_hint = song.language_hint;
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
        let reference_summary = song.reference_lyrics_summary;
        let track_metadata_preview = song.metadata_preview.clone();
        let track_metadata_available = track_metadata_preview.is_some();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(caption_text(theme, self.text("language-hint")))
                    .child(language_control),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(button_with_handler(
                        theme,
                        self.text("include-track-metadata"),
                        if song.include_track_metadata {
                            ButtonTone::Primary
                        } else {
                            ButtonTone::Secondary
                        },
                        editable && track_metadata_available,
                        cx.listener(|this, _, _, cx| this.toggle_selected_track_metadata_hint(cx)),
                    ))
                    .child(caption_text(
                        theme,
                        track_metadata_preview
                            .unwrap_or_else(|| self.text("no-track-metadata").to_string()),
                    )),
            )
            .child(
                div()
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
                                if song.timestamp_alignment_mode == mode {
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
                        if song.snap_timestamps_to_onsets {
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
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(caption_text(theme, self.text("reference-lyrics")))
                            .when_some(reference_summary, |element, (lines, characters)| {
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
                            })
                            .child(div().flex_1().min_w(px(20.0)))
                            .child(button_with_handler(
                                theme,
                                self.text("load-reference-lyrics"),
                                ButtonTone::Secondary,
                                editable,
                                cx.listener(|this, _, _, cx| this.load_reference_lyrics_file(cx)),
                            ))
                            .child(button_with_handler(
                                theme,
                                self.text("clear-reference-lyrics"),
                                ButtonTone::Ghost,
                                editable && reference_summary.is_some(),
                                cx.listener(|this, _, _, cx| this.clear_reference_lyrics(cx)),
                            )),
                    )
                    .child(self.song_reference_lyrics_input.clone()),
            )
            .into_any_element()
    }

    fn generation_elapsed_label(&self, song_id: uuid::Uuid) -> Option<String> {
        self.generation_started_at
            .get(&song_id)
            .map(|started| started.elapsed().as_secs().to_string())
    }
}

#[derive(Clone)]
struct GenerationSongViewState {
    id: uuid::Uuid,
    display_name: String,
    status: SongQueueStatus,
    hints_active: bool,
    language_hint: LanguageScriptHint,
    include_track_metadata: bool,
    reference_lyrics_summary: Option<(usize, usize)>,
    timestamp_alignment_mode: TimestampAlignmentMode,
    snap_timestamps_to_onsets: bool,
    metadata_preview: Option<String>,
    diagnostics: Option<GenerationDiagnostics>,
    transcript_empty: bool,
    terminal_problem: bool,
    partial_lyrics_available: bool,
    failure_message: Option<String>,
}

fn generation_song_view_state(
    song: &SongQueueItem,
    transcript_empty: bool,
) -> GenerationSongViewState {
    let terminal_problem = matches!(
        song.status,
        SongQueueStatus::Cancelled | SongQueueStatus::Failed(_)
    );
    GenerationSongViewState {
        id: song.id,
        display_name: song_display_name(song),
        status: song.status.clone(),
        hints_active: song.generation_hints.has_any_hint(),
        language_hint: song.generation_hints.language_hint,
        include_track_metadata: song.generation_hints.include_track_metadata,
        reference_lyrics_summary: song
            .generation_hints
            .reference_lyrics
            .as_deref()
            .map(reference_lyrics_summary),
        timestamp_alignment_mode: song.generation_hints.timestamp_alignment_mode,
        snap_timestamps_to_onsets: song.generation_hints.snap_timestamps_to_onsets,
        metadata_preview: track_metadata_preview(song),
        diagnostics: song.generation_diagnostics.clone(),
        transcript_empty,
        terminal_problem,
        partial_lyrics_available: if terminal_problem {
            extract_lrc_payload(&song.partial_streamed_lyrics)
                .and_then(|payload| parse_lrc(&payload).ok())
                .is_some_and(|lyrics| !lyrics.lines.is_empty())
        } else {
            false
        },
        failure_message: match &song.status {
            SongQueueStatus::Failed(message) => Some(message.clone()),
            _ => None,
        },
    }
}

#[derive(Clone, Copy)]
struct ScrollMetrics {
    viewport_height: f32,
    max_scroll_offset: f32,
    current_scroll_offset: f32,
}

impl ScrollMetrics {
    fn from_scroll_handle(scroll_handle: &ScrollHandle) -> Self {
        let max_scroll_offset = f32::from(scroll_handle.max_offset().y).max(0.0);
        Self {
            viewport_height: f32::from(scroll_handle.bounds().size.height).max(0.0),
            max_scroll_offset,
            current_scroll_offset: (-f32::from(scroll_handle.offset().y))
                .clamp(0.0, max_scroll_offset),
        }
    }

    fn from_list_state(list_state: &ListState) -> Self {
        let max_scroll_offset = f32::from(list_state.max_offset_for_scrollbar().y).max(0.0);
        Self {
            viewport_height: f32::from(list_state.viewport_bounds().size.height).max(0.0),
            max_scroll_offset,
            current_scroll_offset: (-f32::from(list_state.scroll_px_offset_for_scrollbar().y))
                .clamp(0.0, max_scroll_offset),
        }
    }
}

fn reader_scrollbar(
    theme: Theme,
    id: &'static str,
    target: ReaderScrollbarDragTarget,
    entity: Entity<LyricsGeneratorApp>,
) -> AnyElement {
    div()
        .w(px(16.0))
        .flex_shrink(0.0)
        .h_full()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    let metrics = scroll_metrics_for_target(&target);
                    let drag_active = entity
                        .read(cx)
                        .reader_scrollbar_drag
                        .as_ref()
                        .is_some_and(|drag| drag.scrollbar_id == id);
                    let overflow_visible = metrics.max_scroll_offset > 0.5 || drag_active;
                    let track_height = f32::from(bounds.size.height);
                    let geometry = overflow_visible
                        .then(|| reader_scrollbar_geometry(bounds, metrics))
                        .flatten();
                    if overflow_visible {
                        let track_width = px(4.0);
                        let track_x = bounds.left() + (bounds.size.width - track_width) / 2.0;
                        window.paint_quad(
                            fill(
                                Bounds::new(
                                    point(track_x, bounds.top()),
                                    gpui::size(track_width, bounds.size.height),
                                ),
                                theme.elevated,
                            )
                            .corner_radii(track_width / 2.0),
                        );
                    }
                    if let Some((thumb_top, thumb_height)) = geometry {
                        let thumb_x = bounds.left() + px(3.0);
                        let thumb_width = px(10.0);
                        window.paint_quad(
                            fill(
                                Bounds::new(
                                    point(thumb_x, px(thumb_top)),
                                    gpui::size(thumb_width, px(thumb_height)),
                                ),
                                theme.text_muted,
                            )
                            .corner_radii(px(5.0)),
                        );
                    }
                    window.on_mouse_event({
                        let entity = entity.clone();
                        let target = target.clone();
                        move |event: &MouseDownEvent, phase, _, cx| {
                            if phase != gpui::DispatchPhase::Bubble
                                || event.button != MouseButton::Left
                                || !bounds.contains(&event.position)
                            {
                                return;
                            }
                            let metrics = scroll_metrics_for_target(&target);
                            let Some((thumb_top, thumb_height)) =
                                reader_scrollbar_geometry(bounds, metrics)
                            else {
                                return;
                            };
                            let pointer_y = f32::from(event.position.y);
                            let inside_thumb =
                                pointer_y >= thumb_top && pointer_y <= thumb_top + thumb_height;
                            if inside_thumb {
                                if let ReaderScrollbarDragTarget::List(state) = &target {
                                    state.scrollbar_drag_started();
                                }
                                entity.update(cx, |app, _cx| {
                                    app.reader_scrollbar_drag = Some(ReaderScrollbarDragGesture {
                                        scrollbar_id: id.to_string(),
                                        target: target.clone(),
                                        track_top_y: f32::from(bounds.top()),
                                        track_height,
                                        thumb_height,
                                        grab_offset_y: pointer_y - thumb_top,
                                    });
                                });
                            } else {
                                let page = (metrics.viewport_height * 0.85).max(1.0);
                                let next_offset = if pointer_y < thumb_top {
                                    metrics.current_scroll_offset - page
                                } else {
                                    metrics.current_scroll_offset + page
                                }
                                .clamp(0.0, metrics.max_scroll_offset);
                                apply_reader_scroll_position(&target, next_offset);
                                cx.notify(entity.entity_id());
                            }
                            cx.stop_propagation();
                        }
                    });
                    window.on_mouse_event({
                        let entity = entity.clone();
                        let target = target.clone();
                        move |event: &ScrollEvent, phase, window, cx| {
                            if phase != gpui::DispatchPhase::Bubble
                                || !bounds.contains(&event.position)
                            {
                                return;
                            }
                            let metrics = scroll_metrics_for_target(&target);
                            if metrics.max_scroll_offset <= 0.0 {
                                return;
                            }
                            let delta = event.delta.pixel_delta(window.line_height());
                            let next_offset = (metrics.current_scroll_offset - f32::from(delta.y))
                                .clamp(0.0, metrics.max_scroll_offset);
                            apply_reader_scroll_position(&target, next_offset);
                            cx.notify(entity.entity_id());
                            cx.stop_propagation();
                        }
                    });
                    window.on_mouse_event({
                        let entity = entity.clone();
                        move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase != gpui::DispatchPhase::Bubble || !event.dragging() {
                                return;
                            }
                            let matches_drag = entity
                                .read(cx)
                                .reader_scrollbar_drag
                                .as_ref()
                                .is_some_and(|drag| drag.scrollbar_id == id);
                            if matches_drag {
                                entity.update(cx, |app, _cx| {
                                    update_reader_scrollbar_drag(app, f32::from(event.position.y));
                                });
                                cx.notify(entity.entity_id());
                            }
                        }
                    });
                    window.on_mouse_event({
                        let entity = entity.clone();
                        move |event: &MouseUpEvent, phase, _, cx| {
                            if phase != gpui::DispatchPhase::Bubble
                                || event.button != MouseButton::Left
                            {
                                return;
                            }
                            let matches_drag = entity
                                .read(cx)
                                .reader_scrollbar_drag
                                .as_ref()
                                .is_some_and(|drag| drag.scrollbar_id == id);
                            if matches_drag {
                                entity.update(cx, |app, _cx| finish_reader_scrollbar_drag(app));
                                cx.notify(entity.entity_id());
                            }
                        }
                    });
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn scroll_metrics_for_target(target: &ReaderScrollbarDragTarget) -> ScrollMetrics {
    match target {
        ReaderScrollbarDragTarget::ScrollHandle(handle) => {
            ScrollMetrics::from_scroll_handle(handle)
        }
        ReaderScrollbarDragTarget::List(state) => ScrollMetrics::from_list_state(state),
    }
}

fn reader_scrollbar_geometry(
    bounds: Bounds<gpui::Pixels>,
    metrics: ScrollMetrics,
) -> Option<(f32, f32)> {
    let track_height = f32::from(bounds.size.height);
    if track_height <= 0.0 || metrics.viewport_height <= 0.0 || metrics.max_scroll_offset <= 0.0 {
        return None;
    }
    let total_height = metrics.viewport_height + metrics.max_scroll_offset;
    let visible_fraction = (metrics.viewport_height / total_height).clamp(0.0, 1.0);
    let minimum_thumb_height = 24.0_f32.min(track_height);
    let thumb_height = (track_height * visible_fraction).clamp(minimum_thumb_height, track_height);
    let thumb_travel = (track_height - thumb_height).max(0.0);
    let scroll_fraction =
        (metrics.current_scroll_offset / metrics.max_scroll_offset).clamp(0.0, 1.0);
    Some((
        f32::from(bounds.top()) + thumb_travel * scroll_fraction,
        thumb_height,
    ))
}

fn update_reader_scrollbar_drag(app: &mut LyricsGeneratorApp, pointer_y: f32) {
    let Some(gesture) = app.reader_scrollbar_drag.clone() else {
        return;
    };
    let max_scroll_offset = scroll_metrics_for_target(&gesture.target).max_scroll_offset;
    let thumb_travel = (gesture.track_height - gesture.thumb_height).max(0.0);
    if thumb_travel <= 0.0 || max_scroll_offset <= 0.0 {
        return;
    }
    let desired_thumb_top = pointer_y - gesture.grab_offset_y;
    let fraction = ((desired_thumb_top - gesture.track_top_y) / thumb_travel).clamp(0.0, 1.0);
    apply_reader_scroll_position(&gesture.target, fraction * max_scroll_offset);
}

fn finish_reader_scrollbar_drag(app: &mut LyricsGeneratorApp) {
    if let Some(gesture) = app.reader_scrollbar_drag.take() {
        if let ReaderScrollbarDragTarget::List(state) = gesture.target {
            state.scrollbar_drag_ended();
        }
    }
}

fn apply_reader_scroll_position(target: &ReaderScrollbarDragTarget, scroll_top: f32) {
    match target {
        ReaderScrollbarDragTarget::ScrollHandle(handle) => {
            handle.set_offset(point(handle.offset().x, px(-scroll_top)));
        }
        ReaderScrollbarDragTarget::List(state) => {
            state.set_offset_from_scrollbar(point(px(0.0), px(-scroll_top)));
        }
    }
}

fn transcript_block_label(
    app: &LyricsGeneratorApp,
    theme: Theme,
    block: &GenerationTranscriptBlock,
) -> (String, gpui::Rgba, bool) {
    match block.kind {
        GenerationTranscriptBlockKind::ProviderReasoning => (
            if block.reasoning_summary {
                app.text("reasoning-summary").to_string()
            } else {
                app.text("thinking").to_string()
            },
            theme.status_warning,
            true,
        ),
        GenerationTranscriptBlockKind::ProviderAnswer => {
            (app.text("answer").to_string(), theme.status_success, false)
        }
        GenerationTranscriptBlockKind::FormattedTranscriptionFallback => (
            app.text("formatted-transcription").to_string(),
            theme.accent_primary,
            false,
        ),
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
