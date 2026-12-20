use crate::app_view::{format_duration_milliseconds, LyricsGeneratorApp};
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, chip_with_handler, label_text, monospace_caption,
    section_title, status_badge, truncate_middle_for_width, ButtonTone,
};
use crate::workspace::{queue_status_label, song_display_name, WorkspaceStep};
use gpui::{
    canvas, div, fill, prelude::*, px, AnyElement, Bounds, Context, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point,
};
use lyrics_core::song_queue::SongQueueStatus;
use lyrics_core::synced_lyrics::{format_lrc_timestamp, validate_synced_lyrics, SyncedLyricLine};

struct AdjustSongViewState {
    id: uuid::Uuid,
    file_name: String,
    duration_milliseconds: Option<u64>,
    undo_available: bool,
    redo_available: bool,
}

fn adjust_song_view_state(song: &lyrics_core::song_queue::SongQueueItem) -> AdjustSongViewState {
    AdjustSongViewState {
        id: song.id,
        file_name: song.file_name.clone(),
        duration_milliseconds: song.metadata.duration_milliseconds,
        undo_available: !song.undo_history.is_empty(),
        redo_available: !song.redo_history.is_empty(),
    }
}

impl LyricsGeneratorApp {
    pub(crate) fn adjust_step_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let songs_with_lyrics = self
            .songs
            .iter()
            .filter(|song| song.editable_lyrics().is_some())
            .map(|song| (song.id, song_display_name(song)))
            .collect::<Vec<_>>();
        if songs_with_lyrics.is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(caption_text(theme, self.text("lyrics-empty-hint")))
                .into_any_element();
        }
        if self
            .selected_song()
            .is_none_or(|song| song.editable_lyrics().is_none())
        {
            if let Some((song_id, _)) = songs_with_lyrics.first() {
                self.select_song(*song_id, cx);
            }
        }
        let current_position = self
            .selected_song()
            .and_then(|selected| {
                songs_with_lyrics
                    .iter()
                    .position(|(song_id, _)| *song_id == selected.id)
                    .map(|position| position + 1)
            })
            .unwrap_or(1);
        let pills = songs_with_lyrics
            .iter()
            .map(|(song_id, display_name)| {
                let song_id = *song_id;
                chip_with_handler(
                    theme,
                    truncate_middle_for_width(display_name, 26),
                    self.selected_song_id == Some(song_id),
                    cx.listener(move |this, _, _, cx| this.select_song(song_id, cx)),
                )
                .into_any_element()
            })
            .collect::<Vec<_>>();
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
                    .children(pills)
                    .child(caption_text(
                        theme,
                        format!(
                            "{} {current_position} / {}",
                            self.text("track-label"),
                            songs_with_lyrics.len()
                        ),
                    ))
                    .child(div().flex_1())
                    .child(button_with_handler(
                        theme,
                        self.text("next-export"),
                        ButtonTone::Primary,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.go_to_workspace_step(WorkspaceStep::Export, cx)
                        }),
                    )),
            )
            .child(self.playback_bar(theme, cx))
            .child(self.adjust_song_header(theme, cx))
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
            )
            .into_any_element()
    }

    fn adjust_song_header(&mut self, theme: Theme, _cx: &mut Context<Self>) -> AnyElement {
        let Some(song) = self.selected_song() else {
            return div().h(px(0.0)).into_any_element();
        };
        let status_color = match &song.status {
            SongQueueStatus::Exported => theme.status_success,
            SongQueueStatus::Failed(_) => theme.status_error,
            SongQueueStatus::Cancelled => theme.text_muted,
            SongQueueStatus::ReadyForReview => theme.accent_primary,
            _ => theme.status_warning,
        };
        div()
            .flex_shrink(0.0)
            .px_4()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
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
                        truncate_middle_for_width(&song_display_name(song), 54),
                    ))
                    .child(caption_text(
                        theme,
                        format!(
                            "{} · {}",
                            song.metadata.format.label(),
                            song.metadata
                                .duration_milliseconds
                                .map(format_duration_milliseconds)
                                .unwrap_or_else(|| self.text("unknown").to_string())
                        ),
                    )),
            )
            .child(crate::ui_controls::status_badge(
                theme,
                queue_status_label(self, &song.status),
                status_color,
            ))
            .into_any_element()
    }

    fn playback_bar(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let song = self.selected_song();
        let duration = song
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
                        "-1s",
                        ButtonTone::Ghost,
                        editable_lyrics_available,
                        cx.listener(|this, _, _, cx| this.shift_all_lines(-1000, cx)),
                    ))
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
                    ))
                    .child(button_with_handler(
                        theme,
                        "+1s",
                        ButtonTone::Ghost,
                        editable_lyrics_available,
                        cx.listener(|this, _, _, cx| this.shift_all_lines(1000, cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(112.0 * theme.font_scale.clamp(0.85, 1.25)))
                            .child(self.custom_offset_input.clone()),
                    )
                    .child(button_with_handler(
                        theme,
                        self.text("shift-all"),
                        ButtonTone::Secondary,
                        editable_lyrics_available,
                        cx.listener(|this, _, _, cx| this.apply_custom_offset_to_all_lines(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("shift-from-selected"),
                        ButtonTone::Secondary,
                        editable_lyrics_available && self.selected_line_index.is_some(),
                        cx.listener(|this, _, _, cx| {
                            this.apply_custom_offset_from_selected_line(cx)
                        }),
                    ))
                    .when(self.tap_to_sync_active, |element| {
                        element.child(caption_text(theme, self.text("tap-to-sync-hint")))
                    }),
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
        let Some((song, lyrics)) = self
            .selected_song()
            .map(|song| (adjust_song_view_state(song), song.editable_lyrics()))
        else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(caption_text(theme, self.text("no-song-selected")))
                .into_any_element();
        };
        let Some(lyrics) = lyrics else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(caption_text(theme, self.text("lyrics-empty-hint")))
                .into_any_element();
        };
        let validation = validate_synced_lyrics(&lyrics, song.duration_milliseconds);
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
        song: &AdjustSongViewState,
        lyrics: &lyrics_core::synced_lyrics::SyncedLyrics,
    ) -> AnyElement {
        div()
            .p_3()
            .flex_shrink(0.0)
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
                    self.text("lines-count"),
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
                self.text("tap-to-sync"),
                if self.tap_to_sync_active {
                    ButtonTone::Primary
                } else {
                    ButtonTone::Secondary
                },
                !lyrics.lines.is_empty(),
                cx.listener(|this, _, _, cx| this.toggle_tap_to_sync(cx)),
            ))
            .when(self.tap_to_sync_active, |element| {
                element
                    .child(button_with_handler(
                        theme,
                        self.text("stamp-and-next"),
                        ButtonTone::Primary,
                        self.selected_line_index.is_some(),
                        cx.listener(|this, _, _, cx| this.stamp_tap_to_sync_line(cx)),
                    ))
                    .child(caption_text(theme, self.text("tap-to-sync-hint")))
            })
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
                song.undo_available,
                cx.listener(|this, _, _, cx| this.undo_lyric_change(cx)),
            ))
            .child(button_with_handler(
                theme,
                self.text("redo"),
                ButtonTone::Ghost,
                song.redo_available,
                cx.listener(|this, _, _, cx| this.redo_lyric_change(cx)),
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
                            self.text("from-here-minus-500ms"),
                            ButtonTone::Ghost,
                            true,
                            cx.listener(|this, _, _, cx| this.shift_lines_from_selected(-500, cx)),
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("from-here-minus-100ms"),
                            ButtonTone::Ghost,
                            true,
                            cx.listener(|this, _, _, cx| this.shift_lines_from_selected(-100, cx)),
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("from-here-plus-100ms"),
                            ButtonTone::Ghost,
                            true,
                            cx.listener(|this, _, _, cx| this.shift_lines_from_selected(100, cx)),
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("from-here-plus-500ms"),
                            ButtonTone::Ghost,
                            true,
                            cx.listener(|this, _, _, cx| this.shift_lines_from_selected(500, cx)),
                        )),
                )
                .into_any_element(),
        )
    }

    fn lyric_line_row(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        song: &AdjustSongViewState,
        lyrics: &lyrics_core::synced_lyrics::SyncedLyrics,
        line_index: usize,
        line: &SyncedLyricLine,
    ) -> AnyElement {
        let selected = self.selected_line_index == Some(line_index);
        let armed_for_stamp = self.tap_to_sync_active && selected;
        let end = line
            .end_milliseconds
            .or_else(|| {
                lyrics
                    .lines
                    .get(line_index + 1)
                    .map(|next| next.start_milliseconds)
            })
            .or(song.duration_milliseconds);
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
            .when(armed_for_stamp, |element| {
                element.child(status_badge(
                    theme,
                    self.text("armed-for-stamp"),
                    theme.status_warning,
                ))
            })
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
        let streamed_refinement = self
            .selected_song()
            .map(|song| song.refinement_streamed_output.clone())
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
            .when(
                self.refinement_running && !streamed_refinement.is_empty(),
                |element| {
                    element.child(
                        div()
                            .id("refinement-stream-scroll")
                            .max_h(px(150.0))
                            .flex_shrink(0.0)
                            .overflow_y_scroll()
                            .p_3()
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .font_family("monospace")
                                    .text_size(px(theme.scaled_font_size(11.0)))
                                    .line_height(px(theme.scaled_font_size(16.0)))
                                    .text_color(theme.text_secondary)
                                    .child(streamed_refinement),
                            ),
                    )
                },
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
                                self.text("stop"),
                                ButtonTone::Danger,
                                self.refinement_running,
                                cx.listener(|this, _, _, cx| this.cancel_refinement(cx)),
                            )),
                    ),
            )
            .into_any_element()
    }
}
