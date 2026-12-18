use crate::app_view::{format_duration_milliseconds, LyricsGeneratorApp};
use crate::theme::Theme;
use crate::ui_controls::{
    button_with_handler, caption_text, chip_with_handler, label_text, monospace_caption,
    section_title, status_badge, truncate_middle_for_width, ButtonTone,
};
use gpui::{
    canvas, div, fill, prelude::*, px, AnyElement, Bounds, Context, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point,
};
use lyrics_core::song_queue::{EmbeddingOutputMode, SongQueueStatus};
use lyrics_core::synced_lyrics::{
    format_lrc, format_lrc_timestamp, format_plain_text, validate_synced_lyrics, SyncedLyricLine,
};

impl LyricsGeneratorApp {
    pub(crate) fn workspace_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .overflow_hidden()
            .child(self.queue_panel(theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex_shrink(1.0)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .border_l_1()
                    .border_color(theme.border_subtle)
                    .child(self.playback_bar(theme, cx))
                    .child(self.song_header_bar(theme, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex_shrink(1.0)
                            .flex()
                            .overflow_hidden()
                            .child(self.lyrics_editor_panel(theme, cx))
                            .children(if self.refinement_drawer_open {
                                Some(self.refinement_panel(theme, cx))
                            } else {
                                None
                            }),
                    ),
            )
            .into_any_element()
    }

    fn queue_panel(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let batch_active = self.batch_runner.is_active();
        let rows = if self.songs.is_empty() {
            vec![div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(section_title(theme, self.text("empty-workspace-title")))
                .child(caption_text(theme, self.text("empty-workspace-body")))
                .child(caption_text(theme, self.text("drop-songs-here")))
                .when(
                    !self
                        .active_profile()
                        .is_some_and(|profile| profile.is_configured()),
                    |element| {
                        element
                            .child(caption_text(theme, self.text("configure-model-first")))
                            .child(button_with_handler(
                                theme,
                                self.text("configure-api-model"),
                                ButtonTone::Primary,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.onboarding_visible = true;
                                    cx.notify();
                                }),
                            ))
                    },
                )
                .into_any_element()]
        } else {
            self.songs
                .iter()
                .map(|song| {
                    let song_id = song.id;
                    let selected = self.selected_song_id == Some(song_id);
                    let status_color = match &song.status {
                        SongQueueStatus::Embedded => theme.status_success,
                        SongQueueStatus::Failed(_) => theme.status_error,
                        SongQueueStatus::Cancelled => theme.text_muted,
                        SongQueueStatus::ReadyForReview => theme.accent_primary,
                        _ => theme.status_warning,
                    };
                    let mut detail_text = format!(
                        "{} · {}",
                        song.metadata.format.label(),
                        song.metadata
                            .duration_milliseconds
                            .map(format_duration_milliseconds)
                            .unwrap_or_else(|| self.text("unknown").to_string())
                    );
                    if song.existing_embedded_lyrics.is_some() {
                        detail_text.push_str(&format!(" · {}", self.text("has-tags")));
                    }
                    div()
                        .id(("song-row", song_id.as_u128() as u64))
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
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .truncate()
                                        .text_size(px(theme.scaled_font_size(13.0)))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(truncate_middle_for_width(
                                            &song_display_name(song),
                                            32,
                                        )),
                                )
                                .child(status_badge(
                                    theme,
                                    queue_status_label(self, &song.status),
                                    status_color,
                                )),
                        )
                        .child(caption_text(theme, detail_text))
                        .child(progress_bar(theme, song.progress_fraction))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(button_with_handler(
                                    theme,
                                    self.text("remove"),
                                    ButtonTone::Ghost,
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.remove_song(song_id, cx)
                                    }),
                                ))
                                .when(
                                    batch_active
                                        && matches!(
                                            song.status,
                                            SongQueueStatus::Queued
                                                | SongQueueStatus::PreparingAudio
                                                | SongQueueStatus::GeneratingLyrics
                                        ),
                                    |element| {
                                        element.child(button_with_handler(
                                            theme,
                                            self.text("cancel"),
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
                                    matches!(
                                        song.status,
                                        SongQueueStatus::Failed(_) | SongQueueStatus::Cancelled
                                    ),
                                    |element| {
                                        element.child(button_with_handler(
                                            theme,
                                            self.text("retry"),
                                            ButtonTone::Secondary,
                                            !batch_active,
                                            cx.listener(move |this, _, _, cx| {
                                                this.generate_song(song_id, cx)
                                            }),
                                        ))
                                    },
                                )
                                .when(
                                    matches!(song.status, SongQueueStatus::Embedded),
                                    |element| {
                                        element.child(button_with_handler(
                                            theme,
                                            self.text("open-folder"),
                                            ButtonTone::Ghost,
                                            true,
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(song) = this
                                                    .songs
                                                    .iter()
                                                    .find(|song| song.id == song_id)
                                                {
                                                    if let Some(path) = song
                                                        .last_embedded_path
                                                        .as_ref()
                                                        .or(Some(&song.source_path))
                                                        .and_then(|path| {
                                                            path.parent()
                                                                .map(|path| path.to_path_buf())
                                                        })
                                                    {
                                                        this.open_storage_path(path, cx);
                                                    }
                                                }
                                            }),
                                        ))
                                    },
                                ),
                        )
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        };
        let total_count = self.songs.len();
        let ready_count = self
            .songs
            .iter()
            .filter(|song| matches!(song.status, SongQueueStatus::ReadyForReview))
            .count();
        let embedded_count = self
            .songs
            .iter()
            .filter(|song| matches!(song.status, SongQueueStatus::Embedded))
            .count();
        let generation_available = self.songs.iter().any(|song| {
            matches!(
                song.status,
                SongQueueStatus::Queued | SongQueueStatus::Cancelled | SongQueueStatus::Failed(_)
            )
        });
        let embedding_available = self.songs.iter().any(|song| {
            matches!(song.status, SongQueueStatus::ReadyForReview)
                && song.generated_lyrics.is_some()
        });
        let done_songs_available = self.songs.iter().any(|song| {
            matches!(
                song.status,
                SongQueueStatus::Embedded | SongQueueStatus::Cancelled | SongQueueStatus::Failed(_)
            )
        });
        div()
            .w(px(280.0))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme.panel)
            .child(
                div()
                    .p_3()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(button_with_handler(
                        theme,
                        self.text("add-songs"),
                        ButtonTone::Secondary,
                        true,
                        cx.listener(|this, _, _, cx| this.open_file_picker(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("add-folder"),
                        ButtonTone::Secondary,
                        true,
                        cx.listener(|this, _, _, cx| this.open_folder_picker(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("generate-all"),
                        ButtonTone::Primary,
                        !batch_active && generation_available,
                        cx.listener(|this, _, _, cx| this.start_batch_generation(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("cancel-batch"),
                        ButtonTone::Danger,
                        batch_active,
                        cx.listener(|this, _, _, cx| {
                            this.batch_runner.cancel_batch();
                            cx.notify();
                        }),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("embed-all-ready"),
                        ButtonTone::Secondary,
                        !self.embedding_running && embedding_available,
                        cx.listener(|this, _, _, cx| this.embed_all_ready(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("clear-done"),
                        ButtonTone::Ghost,
                        done_songs_available,
                        cx.listener(|this, _, _, cx| this.clear_done_songs(cx)),
                    )),
            )
            .child(
                div()
                    .id("song-queue-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(rows),
            )
            .child(
                div()
                    .p_3()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(caption_text(
                        theme,
                        format!(
                            "{} {} · {} {} · {} {}",
                            total_count,
                            self.text("songs-count"),
                            ready_count,
                            self.text("ready-count"),
                            embedded_count,
                            self.text("embedded")
                        ),
                    )),
            )
            .into_any_element()
    }

    fn playback_bar(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let song = self.selected_song().cloned();
        let duration = song
            .as_ref()
            .and_then(|song| song.metadata.duration_milliseconds)
            .unwrap_or_else(|| {
                self.playback
                    .duration_milliseconds
                    .load(std::sync::atomic::Ordering::Relaxed)
            });
        let playing = self
            .playback
            .is_playing
            .load(std::sync::atomic::Ordering::Relaxed);
        let fraction = if duration > 0 {
            self.playback_position_milliseconds as f32 / duration as f32
        } else {
            0.0
        };
        let song_selected = song.is_some();
        let editable_lyrics_available = song
            .as_ref()
            .map(|song| song.generated_lyrics.is_some() || song.existing_embedded_lyrics.is_some())
            .unwrap_or(false);
        div()
            .flex_shrink_0()
            .px_4()
            .py_2()
            .flex()
            .flex_col()
            .gap_2()
            .border_b_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(button_with_handler(
                        theme,
                        if playing {
                            self.text("pause")
                        } else {
                            self.text("play")
                        },
                        ButtonTone::Secondary,
                        song_selected,
                        cx.listener(|this, _, _, cx| this.toggle_playback(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("stop"),
                        ButtonTone::Ghost,
                        song_selected,
                        cx.listener(|this, _, _, cx| {
                            this.playback.stop();
                            cx.notify();
                        }),
                    ))
                    .child(monospace_caption(
                        theme,
                        format!(
                            "{} / {}",
                            format_duration_milliseconds(self.playback_position_milliseconds),
                            format_duration_milliseconds(duration)
                        ),
                    ))
                    .child(div().flex_1())
                    .child(caption_text(theme, self.text("timing-nudge")))
                    .child(button_with_handler(
                        theme,
                        "-0.5s",
                        ButtonTone::Ghost,
                        editable_lyrics_available,
                        cx.listener(|this, _, _, cx| this.shift_all_lines(-500, cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        "-0.1s",
                        ButtonTone::Ghost,
                        editable_lyrics_available,
                        cx.listener(|this, _, _, cx| this.shift_all_lines(-100, cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        "+0.1s",
                        ButtonTone::Ghost,
                        editable_lyrics_available,
                        cx.listener(|this, _, _, cx| this.shift_all_lines(100, cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        "+0.5s",
                        ButtonTone::Ghost,
                        editable_lyrics_available,
                        cx.listener(|this, _, _, cx| this.shift_all_lines(500, cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .child(self.playback_seek_bar(theme, cx, duration, fraction)),
                    )
                    .child(button_with_handler(
                        theme,
                        if self.playback_volume > 0.0 {
                            self.text("mute")
                        } else {
                            self.text("unmute")
                        },
                        ButtonTone::Ghost,
                        song_selected,
                        cx.listener(|this, _, _, cx| this.toggle_playback_mute(cx)),
                    ))
                    .child(
                        div()
                            .w(px(96.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .child(self.playback_volume_bar(theme, cx)),
                    )
                    .child(monospace_caption(
                        theme,
                        format!("{:.0}%", self.playback_volume * 100.0),
                    )),
            )
            .into_any_element()
    }

    fn song_header_bar(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(song) = self.selected_song().cloned() else {
            return div().h(px(0.0)).into_any_element();
        };
        let song_id = song.id;
        let generated = song.generated_lyrics.is_some();
        let status_color = match &song.status {
            SongQueueStatus::Embedded => theme.status_success,
            SongQueueStatus::Failed(_) => theme.status_error,
            SongQueueStatus::Cancelled => theme.text_muted,
            SongQueueStatus::ReadyForReview => theme.accent_primary,
            _ => theme.status_warning,
        };
        let song_for_embed = song.clone();
        let folder_path = song
            .last_embedded_path
            .as_ref()
            .unwrap_or(&song.source_path)
            .parent()
            .map(|path| path.to_path_buf());
        let in_place_selected = matches!(
            self.settings.embedding.output_mode,
            EmbeddingOutputMode::EmbedInPlace
        );
        let backup_selected = self.settings.embedding.create_backup_before_in_place_edit;
        let sidecar_selected = self.settings.embedding.also_write_lrc_sidecar;
        let metadata_detail_text = format!(
            "{}: {} · {}: {}{}",
            self.text("format"),
            song.metadata.format.label(),
            self.text("duration"),
            song.metadata
                .duration_milliseconds
                .map(format_duration_milliseconds)
                .unwrap_or_else(|| "?".to_string()),
            if song.existing_embedded_lyrics.is_some() {
                format!(" · {}", self.text("existing-lyrics"))
            } else {
                String::new()
            }
        );
        div()
            .flex_shrink_0()
            .px_4()
            .py_2()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .child(
                div()
                    .max_w(px(300.0))
                    .min_w_0()
                    .flex_shrink(1.0)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(theme.scaled_font_size(13.0)))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(truncate_middle_for_width(&song_display_name(&song), 42)),
                    )
                    .child(div().overflow_hidden().truncate().child(caption_text(
                        theme,
                        truncate_middle_for_width(&song.source_path.display().to_string(), 48),
                    )))
                    .child(
                        div()
                            .overflow_hidden()
                            .truncate()
                            .child(caption_text(theme, metadata_detail_text)),
                    ),
            )
            .child(status_badge(
                theme,
                queue_status_label(self, &song.status),
                status_color,
            ))
            .child(button_with_handler(
                theme,
                if generated {
                    self.text("regenerate")
                } else {
                    self.text("generate")
                },
                ButtonTone::Primary,
                !self.batch_runner.is_active(),
                cx.listener(move |this, _, _, cx| this.generate_song(song_id, cx)),
            ))
            .child(button_with_handler(
                theme,
                self.text("embed"),
                ButtonTone::Secondary,
                generated && !self.embedding_running,
                cx.listener(move |this, _, _, cx| this.embed_song(song_for_embed.clone(), cx)),
            ))
            .child(button_with_handler(
                theme,
                self.text("open-folder"),
                ButtonTone::Ghost,
                folder_path.is_some(),
                cx.listener(move |this, _, _, cx| {
                    if let Some(path) = folder_path.clone() {
                        this.open_storage_path(path, cx);
                    }
                }),
            ))
            .child(chip_with_handler(
                theme,
                self.text("embed-in-place"),
                in_place_selected,
                cx.listener(|this, _, _, cx| {
                    this.settings.embedding.output_mode = EmbeddingOutputMode::EmbedInPlace;
                    this.persist_settings(cx);
                }),
            ))
            .child(chip_with_handler(
                theme,
                self.text("write-copies"),
                !in_place_selected,
                cx.listener(|this, _, _, cx| {
                    this.settings.embedding.output_mode = EmbeddingOutputMode::WriteCopyToDirectory;
                    this.persist_settings(cx);
                }),
            ))
            .when(!in_place_selected, |element| {
                element.child(button_with_handler(
                    theme,
                    self.text("choose-output-folder"),
                    ButtonTone::Ghost,
                    true,
                    cx.listener(|this, _, _, cx| this.choose_output_directory(cx)),
                ))
            })
            .when(in_place_selected, |element| {
                element.child(chip_with_handler(
                    theme,
                    self.text("backup"),
                    backup_selected,
                    cx.listener(|this, _, _, cx| {
                        this.settings.embedding.create_backup_before_in_place_edit =
                            !this.settings.embedding.create_backup_before_in_place_edit;
                        this.persist_settings(cx);
                    }),
                ))
            })
            .child(chip_with_handler(
                theme,
                self.text("also-write-lrc"),
                sidecar_selected,
                cx.listener(|this, _, _, cx| {
                    this.settings.embedding.also_write_lrc_sidecar =
                        !this.settings.embedding.also_write_lrc_sidecar;
                    this.persist_settings(cx);
                }),
            ))
            .into_any_element()
    }

    fn playback_seek_bar(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        duration_milliseconds: u64,
        fraction: f32,
    ) -> AnyElement {
        let entity = cx.entity();
        canvas(
            move |_, _, _| (),
            move |bounds, _, window, _cx| {
                let radius = px(3.0);
                window.paint_quad(fill(bounds, theme.elevated).corner_radii(radius));
                let progress_width = px(f32::from(bounds.size.width) * fraction.clamp(0.0, 1.0));
                if progress_width > px(0.0) {
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                bounds.origin,
                                gpui::size(progress_width, bounds.size.height),
                            ),
                            theme.accent_primary,
                        )
                        .corner_radii(radius),
                    );
                }
                let seek_fraction = |position: Point<Pixels>, bounds: &Bounds<Pixels>| {
                    let width = f32::from(bounds.size.width);
                    if width <= 0.0 {
                        return 0.0;
                    }
                    (f32::from(position.x - bounds.left()) / width).clamp(0.0, 1.0)
                };
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseDownEvent, _, _, cx| {
                        if event.button != MouseButton::Left || !bounds.contains(&event.position) {
                            return;
                        }
                        let fraction = seek_fraction(event.position, &bounds);
                        entity.update(cx, |app, cx| {
                            app.set_playback_seek_dragging(true);
                            app.seek_playback_to_fraction(duration_milliseconds, fraction, cx);
                        });
                    }
                });
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseMoveEvent, _, _, cx| {
                        if !event.dragging() || !entity.read(cx).playback_seek_dragging {
                            return;
                        }
                        let fraction = seek_fraction(event.position, &bounds);
                        entity.update(cx, |app, cx| {
                            app.seek_playback_to_fraction(duration_milliseconds, fraction, cx);
                        });
                    }
                });
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |_: &MouseUpEvent, _, _, cx| {
                        if entity.read(cx).playback_seek_dragging {
                            entity.update(cx, |app, _| app.set_playback_seek_dragging(false));
                        }
                    }
                });
            },
        )
        .h(px(10.0))
        .w_full()
        .cursor(gpui::CursorStyle::PointingHand)
        .into_any_element()
    }

    fn playback_volume_bar(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        canvas(
            move |_, _, _| (),
            move |bounds, _, window, cx| {
                let radius = px(3.0);
                window.paint_quad(fill(bounds, theme.elevated).corner_radii(radius));
                let fraction = |position: Point<Pixels>, bounds: &Bounds<Pixels>| {
                    let width = f32::from(bounds.size.width);
                    if width <= 0.0 {
                        return 0.0;
                    }
                    (f32::from(position.x - bounds.left()) / width).clamp(0.0, 1.0) * 1.5
                };
                let volume_fraction = entity.read(cx).playback_volume / 1.5;
                if volume_fraction > 0.0 {
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                bounds.origin,
                                gpui::size(
                                    px(f32::from(bounds.size.width)
                                        * volume_fraction.clamp(0.0, 1.0)),
                                    bounds.size.height,
                                ),
                            ),
                            theme.accent_primary,
                        )
                        .corner_radii(radius),
                    );
                }
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseDownEvent, _, _, cx| {
                        if event.button != MouseButton::Left || !bounds.contains(&event.position) {
                            return;
                        }
                        let volume = fraction(event.position, &bounds);
                        entity.update(cx, |app, cx| {
                            app.set_playback_volume_dragging(true);
                            app.set_playback_volume_level(volume, cx);
                        });
                    }
                });
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseMoveEvent, _, _, cx| {
                        if !event.dragging() || !entity.read(cx).playback_volume_dragging {
                            return;
                        }
                        let volume = fraction(event.position, &bounds);
                        entity.update(cx, |app, cx| {
                            app.set_playback_volume_level(volume, cx);
                        });
                    }
                });
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |_: &MouseUpEvent, _, _, cx| {
                        if entity.read(cx).playback_volume_dragging {
                            entity.update(cx, |app, cx| app.finish_playback_volume_drag(cx));
                        }
                    }
                });
            },
        )
        .h(px(8.0))
        .w_full()
        .cursor(gpui::CursorStyle::PointingHand)
        .into_any_element()
    }

    fn lyrics_editor_panel(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(song) = self.selected_song().cloned() else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(caption_text(theme, self.text("no-song-selected")))
                .into_any_element();
        };
        let lyrics = song.generated_lyrics.clone().or_else(|| {
            song.existing_embedded_lyrics
                .as_deref()
                .and_then(|text| lyrics_core::synced_lyrics::parse_lrc(text).ok())
        });
        let Some(lyrics) = lyrics else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(caption_text(theme, self.text("lyrics-empty-hint")))
                .into_any_element();
        };
        let validation = validate_synced_lyrics(&lyrics, song.metadata.duration_milliseconds);
        let line_rows = lyrics
            .lines
            .iter()
            .enumerate()
            .map(|(line_index, line)| {
                self.lyric_line_row(theme, cx, &song, &lyrics, line_index, line)
            })
            .collect::<Vec<_>>();
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex_shrink(1.0)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.lyrics_toolbar(theme, cx, &song, &lyrics))
            .children(self.line_edit_panel(theme, cx))
            .child(
                div()
                    .id("lyrics-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.lyrics_scroll_handle)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(line_rows),
            )
            .when(!validation.is_empty(), |element| {
                element.child(
                    div()
                        .id("lyrics-validation-scroll")
                        .max_h(px(120.0))
                        .overflow_y_scroll()
                        .p_3()
                        .border_t_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(label_text(theme, self.text("validation-issues")))
                        .children(
                            validation
                                .into_iter()
                                .map(|issue| {
                                    caption_text(
                                        theme,
                                        format!(
                                            "{}: {}",
                                            match issue.severity {
                                                lyrics_core::synced_lyrics::LyricValidationSeverity::Error => self.text("error"),
                                                lyrics_core::synced_lyrics::LyricValidationSeverity::Warning => self.text("warning"),
                                            },
                                            self.text(&format!("validation-{}", issue.code))
                                        ),
                                    )
                                    .into_any_element()
                                })
                                .collect::<Vec<_>>(),
                        ),
                )
            })
            .into_any_element()
    }

    fn lyrics_toolbar(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: &lyrics_core::song_queue::SongQueueItem,
        lyrics: &lyrics_core::synced_lyrics::SyncedLyrics,
    ) -> AnyElement {
        let song_id = song.id;
        let lines_label = self.text("lines-count");
        let export_file_stem = song
            .source_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.trim().is_empty())
            .unwrap_or("lyrics")
            .to_string();
        let synced_export_text = format_lrc(lyrics, Some(&song.metadata));
        let plain_export_text = format_plain_text(lyrics);
        let synced_copy_text = synced_export_text.clone();
        let plain_copy_text = plain_export_text.clone();
        let synced_save_text = synced_export_text.clone();
        let plain_save_text = plain_export_text.clone();
        let lrc_file_name = format!("{export_file_stem}.lrc");
        let plain_file_name = format!("{export_file_stem}.txt");
        let lrc_filter_label = self.text("lrc-file-filter").to_string();
        let plain_filter_label = self.text("plain-text-file-filter").to_string();
        div()
            .p_3()
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(caption_text(
                theme,
                format!(
                    "{} · {} {}{}",
                    song.file_name,
                    lyrics.lines.len(),
                    lines_label,
                    lyrics
                        .detected_language
                        .as_ref()
                        .map(|language| {
                            format!(" · {}: {}", self.text("detected-language"), language)
                        })
                        .unwrap_or_default()
                ),
            ))
            .child(div().flex_1())
            .child(button_with_handler(
                theme,
                self.text("embed-lyrics"),
                ButtonTone::Primary,
                !self.embedding_running && song.generated_lyrics.is_some(),
                cx.listener(move |this, _, _, cx| {
                    if let Some(song) = this.songs.iter().find(|song| song.id == song_id).cloned() {
                        this.embed_song(song, cx);
                    }
                }),
            ))
            .child(button_with_handler(
                theme,
                self.text("follow-up-title"),
                ButtonTone::Secondary,
                true,
                cx.listener(|this, _, _, cx| {
                    this.refinement_drawer_open = !this.refinement_drawer_open;
                    cx.notify();
                }),
            ))
            .child(button_with_handler(
                theme,
                self.text("copy-lrc"),
                ButtonTone::Ghost,
                true,
                cx.listener(move |this, _, _, cx| {
                    this.copy_text_to_clipboard(synced_copy_text.clone(), cx)
                }),
            ))
            .child(button_with_handler(
                theme,
                self.text("copy-plain-text"),
                ButtonTone::Ghost,
                true,
                cx.listener(move |this, _, _, cx| {
                    this.copy_text_to_clipboard(plain_copy_text.clone(), cx)
                }),
            ))
            .child(button_with_handler(
                theme,
                self.text("save-lrc"),
                ButtonTone::Ghost,
                true,
                cx.listener(move |this, _, _, cx| {
                    this.save_text_file(
                        lrc_file_name.clone(),
                        lrc_filter_label.clone(),
                        "lrc",
                        synced_save_text.clone(),
                        cx,
                    )
                }),
            ))
            .child(button_with_handler(
                theme,
                self.text("save-plain-text"),
                ButtonTone::Ghost,
                true,
                cx.listener(move |this, _, _, cx| {
                    this.save_text_file(
                        plain_file_name.clone(),
                        plain_filter_label.clone(),
                        "txt",
                        plain_save_text.clone(),
                        cx,
                    )
                }),
            ))
            .child(button_with_handler(
                theme,
                self.text("auto-scroll"),
                if self.auto_scroll_lyrics {
                    ButtonTone::Secondary
                } else {
                    ButtonTone::Ghost
                },
                true,
                cx.listener(|this, _, _, cx| {
                    this.auto_scroll_lyrics = !this.auto_scroll_lyrics;
                    cx.notify();
                }),
            ))
            .child(button_with_handler(
                theme,
                self.text("undo"),
                ButtonTone::Ghost,
                !song.undo_history.is_empty(),
                cx.listener(|this, _, _, cx| this.undo_lyric_change(cx)),
            ))
            .child(button_with_handler(
                theme,
                self.text("redo"),
                ButtonTone::Ghost,
                !song.redo_history.is_empty(),
                cx.listener(|this, _, _, cx| this.redo_lyric_change(cx)),
            ))
            .into_any_element()
    }

    fn line_edit_panel(&mut self, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.selected_line_index?;
        Some(
            div()
                .p_3()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap_2()
                .border_b_1()
                .border_color(theme.border_subtle)
                .bg(theme.panel)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(div().w(px(116.0)).child(self.lyric_timestamp_input.clone()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.lyric_edit_input.clone()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(button_with_handler(
                            theme,
                            self.text("save"),
                            ButtonTone::Primary,
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.commit_line_edit(cx);
                            }),
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("set-current-time"),
                            ButtonTone::Secondary,
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.set_selected_line_to_playback_time(cx)
                            }),
                        ))
                        .child(button_with_handler(
                            theme,
                            "-100ms",
                            ButtonTone::Ghost,
                            true,
                            cx.listener(|this, _, _, cx| this.shift_selected_line(-100, cx)),
                        ))
                        .child(button_with_handler(
                            theme,
                            "+100ms",
                            ButtonTone::Ghost,
                            true,
                            cx.listener(|this, _, _, cx| this.shift_selected_line(100, cx)),
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("insert-line-below"),
                            ButtonTone::Ghost,
                            true,
                            cx.listener(|this, _, _, cx| this.insert_line_below_selection(cx)),
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("delete-line"),
                            ButtonTone::Danger,
                            true,
                            cx.listener(|this, _, _, cx| this.delete_selected_line(cx)),
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("all-minus-500ms"),
                            ButtonTone::Ghost,
                            true,
                            cx.listener(|this, _, _, cx| this.shift_all_lines(-500, cx)),
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("all-plus-500ms"),
                            ButtonTone::Ghost,
                            true,
                            cx.listener(|this, _, _, cx| this.shift_all_lines(500, cx)),
                        )),
                )
                .into_any_element(),
        )
    }

    fn lyric_line_row(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: &lyrics_core::song_queue::SongQueueItem,
        lyrics: &lyrics_core::synced_lyrics::SyncedLyrics,
        line_index: usize,
        line: &SyncedLyricLine,
    ) -> AnyElement {
        let selected = self.selected_line_index == Some(line_index);
        let end = line
            .end_milliseconds
            .or_else(|| {
                lyrics
                    .lines
                    .get(line_index + 1)
                    .map(|next| next.start_milliseconds)
            })
            .or(song.metadata.duration_milliseconds);
        let line_start_milliseconds = line.start_milliseconds;
        let active = self.playback_song_id == Some(song.id)
            && self.playback_position_milliseconds >= line.start_milliseconds
            && end
                .map(|end| self.playback_position_milliseconds < end)
                .unwrap_or(true);
        div()
            .id(("lyric-line", line_index))
            .px_3()
            .py_2()
            .rounded(px(6.0))
            .cursor_pointer()
            .bg(if active {
                theme.accent_subtle
            } else if selected {
                theme.elevated
            } else {
                theme.panel
            })
            .border_1()
            .border_color(if selected {
                theme.accent_primary
            } else {
                theme.border_subtle
            })
            .on_click(cx.listener(move |this, _, _, cx| this.select_lyric_line(line_index, cx)))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded(px(5.0))
                    .bg(theme.elevated)
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.select_lyric_line(line_index, cx);
                            this.seek_playback_to_milliseconds(line_start_milliseconds, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(monospace_caption(
                        theme,
                        format_lrc_timestamp(line.start_milliseconds),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme.scaled_font_size(13.0)))
                    .text_color(if active {
                        theme.accent_primary
                    } else {
                        theme.text_primary
                    })
                    .child(if line.text.is_empty() {
                        "…".to_string()
                    } else {
                        line.text.clone()
                    }),
            )
            .into_any_element()
    }

    fn refinement_panel(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let supports_follow_up = self
            .active_profile()
            .map(|profile| profile.preset.supports_follow_up_refinement())
            .unwrap_or(false);
        let history = self
            .selected_song()
            .map(|song| song.refinement_history.clone())
            .unwrap_or_default();
        div()
            .w(px(300.0))
            .flex_shrink_0()
            .h_full()
            .border_l_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .flex()
            .flex_col()
            .child(
                div()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .items_center()
                    .child(section_title(theme, self.text("follow-up-title")))
                    .child(div().flex_1())
                    .child(button_with_handler(
                        theme,
                        self.text("close"),
                        ButtonTone::Ghost,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.refinement_drawer_open = false;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .id("refinement-history-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(
                        history
                            .into_iter()
                            .map(|turn| {
                                let is_user = matches!(
                                    turn.role,
                                    lyrics_core::refinement::RefinementRole::User
                                );
                                div()
                                    .p_2()
                                    .rounded(px(6.0))
                                    .bg(if is_user {
                                        theme.accent_subtle
                                    } else {
                                        theme.elevated
                                    })
                                    .child(caption_text(theme, turn.message))
                                    .into_any_element()
                            })
                            .collect::<Vec<_>>(),
                    ),
            )
            .child(
                div()
                    .p_3()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(!supports_follow_up, |element| {
                        element.child(caption_text(theme, self.text("follow-up-unsupported")))
                    })
                    .child(self.refinement_input.clone())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button_with_handler(
                                theme,
                                if self.refinement_running {
                                    self.text("follow-up-running")
                                } else {
                                    self.text("send-follow-up")
                                },
                                ButtonTone::Primary,
                                !self.refinement_running && supports_follow_up,
                                cx.listener(|this, _, _, cx| this.start_refinement(cx)),
                            ))
                            .child(button_with_handler(
                                theme,
                                self.text("cancel"),
                                ButtonTone::Danger,
                                self.refinement_running,
                                cx.listener(|this, _, _, cx| this.cancel_refinement(cx)),
                            )),
                    ),
            )
            .into_any_element()
    }
}

fn progress_bar(theme: Theme, fraction: f32) -> AnyElement {
    div()
        .h(px(5.0))
        .w_full()
        .rounded_full()
        .bg(theme.elevated)
        .child(
            div()
                .h_full()
                .w(gpui::relative(fraction.clamp(0.0, 1.0)))
                .rounded_full()
                .bg(theme.accent_primary),
        )
        .into_any_element()
}

fn song_display_name(song: &lyrics_core::song_queue::SongQueueItem) -> String {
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
        (Some(artist), Some(title)) => format!("{artist} - {title}"),
        _ => song.file_name.clone(),
    }
}

pub(crate) fn queue_status_label(
    app: &LyricsGeneratorApp,
    status: &SongQueueStatus,
) -> &'static str {
    match status {
        SongQueueStatus::Queued => app.text("queued"),
        SongQueueStatus::PreparingAudio => app.text("preparing-audio"),
        SongQueueStatus::GeneratingLyrics => app.text("generating-lyrics"),
        SongQueueStatus::RefiningLyrics => app.text("refining-lyrics"),
        SongQueueStatus::ReadyForReview => app.text("ready-for-review"),
        SongQueueStatus::Embedding => app.text("embedding"),
        SongQueueStatus::Embedded => app.text("embedded"),
        SongQueueStatus::Failed(_) => app.text("failed"),
        SongQueueStatus::Cancelled => app.text("cancelled"),
    }
}
