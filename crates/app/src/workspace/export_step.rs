use crate::app_view::LyricsGeneratorApp;
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, chip_with_handler, label_text, section_title,
    status_badge, truncate_middle_for_width, ButtonTone,
};
use crate::workspace::{queue_status_label, song_display_name};
use gpui::{div, prelude::*, px, AnyElement, Context};
use lyrics_core::output_file_naming::{render_output_file_name, render_output_file_stem};
use lyrics_core::song_queue::{AudioEmbeddingTarget, SongQueueStatus};
use lyrics_core::synced_lyrics::{format_lrc, format_plain_text};

impl LyricsGeneratorApp {
    pub(crate) fn choose_output_directory(&mut self, cx: &mut Context<Self>) {
        let dialog = rfd::AsyncFileDialog::new().pick_folder();
        cx.spawn(async move |this, cx| {
            if let Some(folder) = dialog.await {
                let _ = this.update(cx, |app, cx| {
                    let path = folder.path().to_path_buf();
                    app.settings.export_preferences.output_directory = Some(path.clone());
                    app.output_directory_input_invalid = false;
                    app.output_directory_input.update(cx, |input, _cx| {
                        input.set_content(&path.display().to_string())
                    });
                    app.persist_settings(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn export_step_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .id("export-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(self.export_options_section(theme, cx))
                    .child(self.export_songs_section(theme, cx)),
            )
            .child(self.export_bottom_bar(theme, cx))
            .into_any_element()
    }

    fn export_options_section(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let embed_enabled = self.settings.export_preferences.embed_into_audio;
        let lrc_enabled = self.settings.export_preferences.write_lrc_files;
        let in_place = matches!(
            self.settings.export_preferences.audio_embedding_target,
            AudioEmbeddingTarget::EmbedInPlace
        );
        let copy_to_directory = matches!(
            self.settings.export_preferences.audio_embedding_target,
            AudioEmbeddingTarget::WriteCopyToDirectory
        );
        let show_output_controls =
            (embed_enabled && copy_to_directory) || (!embed_enabled && lrc_enabled);
        let preview = self.export_file_name_preview();
        div()
            .p_4()
            .rounded(px(10.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .flex()
            .flex_col()
            .gap_4()
            .child(section_title(theme, self.text("export-output-options")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(chip_with_handler(
                        theme,
                        self.text("embed-into-audio-files"),
                        embed_enabled,
                        cx.listener(|this, _, _, cx| {
                            this.settings.export_preferences.embed_into_audio =
                                !this.settings.export_preferences.embed_into_audio;
                            this.persist_settings(cx);
                            cx.notify();
                        }),
                    ))
                    .child(chip_with_handler(
                        theme,
                        self.text("save-lrc-files"),
                        lrc_enabled,
                        cx.listener(|this, _, _, cx| {
                            this.settings.export_preferences.write_lrc_files =
                                !this.settings.export_preferences.write_lrc_files;
                            this.persist_settings(cx);
                            cx.notify();
                        }),
                    )),
            )
            .when(!embed_enabled && !lrc_enabled, |element| {
                element.child(
                    div()
                        .p_3()
                        .rounded(px(8.0))
                        .bg(crate::theme::with_alpha(theme.status_warning, 0.1))
                        .child(caption_text(theme, self.text("select-export-target"))),
                )
            })
            .when(embed_enabled, |element| {
                element
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(label_text(theme, self.text("audio-embedding-target")))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(chip_with_handler(
                                        theme,
                                        self.text("embed-in-place"),
                                        in_place,
                                        cx.listener(|this, _, _, cx| {
                                            this.settings
                                                .export_preferences
                                                .audio_embedding_target =
                                                AudioEmbeddingTarget::EmbedInPlace;
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(chip_with_handler(
                                        theme,
                                        self.text("write-copies"),
                                        copy_to_directory,
                                        cx.listener(|this, _, _, cx| {
                                            this.settings
                                                .export_preferences
                                                .audio_embedding_target =
                                                AudioEmbeddingTarget::WriteCopyToDirectory;
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    )
                    .when(in_place, |element| {
                        element.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(chip_with_handler(
                                    theme,
                                    self.text("create-backup"),
                                    self.settings
                                        .export_preferences
                                        .create_backup_before_in_place_edit,
                                    cx.listener(|this, _, _, cx| {
                                        this.settings
                                            .export_preferences
                                            .create_backup_before_in_place_edit = !this
                                            .settings
                                            .export_preferences
                                            .create_backup_before_in_place_edit;
                                        this.persist_settings(cx);
                                        cx.notify();
                                    }),
                                ))
                                .child(caption_text(
                                    theme,
                                    self.text("backup-before-in-place-hint"),
                                )),
                        )
                    })
            })
            .when(!embed_enabled && lrc_enabled, |element| {
                element.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(label_text(theme, self.text("lrc-output-location")))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(chip_with_handler(
                                    theme,
                                    self.text("save-next-to-original"),
                                    self.settings.export_preferences.output_directory.is_none(),
                                    cx.listener(|this, _, _, cx| {
                                        this.settings.export_preferences.output_directory = None;
                                        this.output_directory_input
                                            .update(cx, |input, _cx| input.set_content(""));
                                        this.persist_settings(cx);
                                        cx.notify();
                                    }),
                                ))
                                .child(chip_with_handler(
                                    theme,
                                    self.text("save-to-output-folder"),
                                    self.settings.export_preferences.output_directory.is_some(),
                                    cx.listener(|this, _, _, cx| {
                                        if this
                                            .settings
                                            .export_preferences
                                            .output_directory
                                            .is_none()
                                        {
                                            this.choose_output_directory(cx);
                                        }
                                    }),
                                )),
                        ),
                )
            })
            .when(show_output_controls, |element| {
                element
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(label_text(theme, self.text("output-directory-label")))
                                    .child(self.output_directory_input.clone()),
                            )
                            .child(button_with_handler(
                                theme,
                                self.text("choose-output-folder"),
                                ButtonTone::Secondary,
                                true,
                                cx.listener(|this, _, _, cx| this.choose_output_directory(cx)),
                            )),
                    )
                    .when(self.output_directory_input_invalid, |element| {
                        element.child(caption_text(theme, self.text("output-directory-invalid")))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(label_text(theme, self.text("output-file-name-pattern")))
                            .child(self.output_file_name_pattern_input.clone())
                            .child(caption_text(
                                theme,
                                self.text("output-file-name-pattern-hint"),
                            ))
                            .when(self.output_file_name_pattern_input_invalid, |element| {
                                element.child(caption_text(
                                    theme,
                                    self.text("output-file-name-pattern-invalid"),
                                ))
                            })
                            .when_some(preview, |element, preview| {
                                element.child(caption_text(
                                    theme,
                                    format!("{}: {preview}", self.text("output-preview")),
                                ))
                            }),
                    )
            })
            .when(embed_enabled && lrc_enabled, |element| {
                element.child(caption_text(theme, self.text("lrc-next-to-embedded-hint")))
            })
            .into_any_element()
    }

    fn export_songs_section(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let rows = self
            .songs
            .iter()
            .map(|song| {
                let song_id = song.id;
                let lyrics = song.editable_lyrics();
                let has_lyrics = lyrics.is_some();
                let selected = self.export_selected_song_ids.contains(&song_id) && has_lyrics;
                let status_color = match &song.status {
                    SongQueueStatus::Exported => theme.status_success,
                    SongQueueStatus::Failed(_) => theme.status_error,
                    SongQueueStatus::Exporting => theme.status_warning,
                    _ if has_lyrics => theme.accent_primary,
                    _ => theme.text_muted,
                };
                let output_paths = [
                    song.last_embedded_path.as_ref().map(|path| {
                        format!("{}: {}", self.text("embedded-output-label"), path.display())
                    }),
                    song.last_lrc_path.as_ref().map(|path| {
                        format!("{}: {}", self.text("lrc-output-label"), path.display())
                    }),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                let quick_actions = lyrics.map(|lyrics| {
                    let synced_text = format_lrc(&lyrics, Some(&song.metadata));
                    let plain_text = format_plain_text(&lyrics);
                    let file_stem = song
                        .source_path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or("lyrics")
                        .to_string();
                    (synced_text, plain_text, file_stem)
                });
                div()
                    .id(("export-song-row", song_id.as_u128() as u64))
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
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(button_with_handler(
                                theme,
                                if selected { "✓" } else { " " },
                                ButtonTone::Secondary,
                                has_lyrics,
                                cx.listener(move |this, _, _, cx| {
                                    if this.export_selected_song_ids.contains(&song_id) {
                                        this.export_selected_song_ids.remove(&song_id);
                                    } else {
                                        this.export_selected_song_ids.insert(song_id);
                                    }
                                    cx.notify();
                                }),
                            ))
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
                                        if has_lyrics {
                                            song.source_path.display().to_string()
                                        } else {
                                            self.text("generate-lyrics-first").to_string()
                                        },
                                    )),
                            )
                            .child(status_badge(
                                theme,
                                if has_lyrics {
                                    queue_status_label(self, &song.status)
                                } else {
                                    self.text("no-lyrics")
                                },
                                status_color,
                            )),
                    )
                    .when_some(
                        quick_actions,
                        |element, (synced_text, plain_text, file_stem)| {
                            let synced_copy = synced_text.clone();
                            let synced_save = synced_text.clone();
                            let plain_save = plain_text.clone();
                            let lrc_name = format!("{file_stem}.lrc");
                            let text_name = format!("{file_stem}.txt");
                            let lrc_filter = self.text("lrc-file-filter").to_string();
                            let text_filter = self.text("plain-text-file-filter").to_string();
                            element.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(button_with_handler(
                                        theme,
                                        self.text("copy-lrc"),
                                        ButtonTone::Ghost,
                                        true,
                                        cx.listener(move |this, _, _, cx| {
                                            this.copy_text_to_clipboard(synced_copy.clone(), cx)
                                        }),
                                    ))
                                    .child(button_with_handler(
                                        theme,
                                        self.text("save-lrc"),
                                        ButtonTone::Ghost,
                                        true,
                                        cx.listener(move |this, _, _, cx| {
                                            this.save_text_file(
                                                lrc_name.clone(),
                                                lrc_filter.clone(),
                                                "lrc",
                                                synced_save.clone(),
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
                                                text_name.clone(),
                                                text_filter.clone(),
                                                "txt",
                                                plain_save.clone(),
                                                cx,
                                            )
                                        }),
                                    ))
                                    .child(button_with_handler(
                                        theme,
                                        self.text("open-folder"),
                                        ButtonTone::Ghost,
                                        song.last_embedded_path.is_some()
                                            || song.last_lrc_path.is_some(),
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(path) = this
                                                .songs
                                                .iter()
                                                .find(|song| song.id == song_id)
                                                .and_then(|song| {
                                                    song.last_embedded_path
                                                        .as_ref()
                                                        .or(song.last_lrc_path.as_ref())
                                                        .or(Some(&song.source_path))
                                                })
                                                .and_then(|path| {
                                                    path.parent().map(|path| path.to_path_buf())
                                                })
                                            {
                                                this.open_storage_path(path, cx);
                                            }
                                        }),
                                    )),
                            )
                        },
                    )
                    .when(!output_paths.is_empty(), |element| {
                        element.child(caption_text(theme, output_paths))
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .p_4()
            .rounded(px(10.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(section_title(theme, self.text("songs-to-export")))
                    .child(div().flex_1())
                    .child(button_with_handler(
                        theme,
                        self.text("select-all"),
                        ButtonTone::Ghost,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.export_selected_song_ids = this
                                .songs
                                .iter()
                                .filter(|song| song.editable_lyrics().is_some())
                                .map(|song| song.id)
                                .collect();
                            cx.notify();
                        }),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("deselect-all"),
                        ButtonTone::Ghost,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.export_selected_song_ids.clear();
                            cx.notify();
                        }),
                    )),
            )
            .children(rows)
            .into_any_element()
    }

    fn export_bottom_bar(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected_count = self
            .songs
            .iter()
            .filter(|song| {
                self.export_selected_song_ids.contains(&song.id) && song.editable_lyrics().is_some()
            })
            .count();
        let valid = self.settings.export_preferences.validate().is_ok()
            && !self.output_directory_input_invalid
            && !self.output_file_name_pattern_input_invalid;
        div()
            .flex_shrink(0.0)
            .p_4()
            .border_t_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .flex()
            .items_center()
            .gap_3()
            .child(caption_text(
                theme,
                format!("{selected_count} {}", self.text("selected-count-label")),
            ))
            .child(div().flex_1())
            .child(button_with_handler(
                theme,
                format!("{} ({selected_count})", self.text("export-selected")),
                ButtonTone::Primary,
                selected_count > 0 && valid && !self.batch_runner.is_active(),
                cx.listener(|this, _, _, cx| this.export_selected_songs(cx)),
            ))
            .into_any_element()
    }

    fn export_file_name_preview(&self) -> Option<String> {
        let song = self
            .songs
            .iter()
            .find(|song| self.export_selected_song_ids.contains(&song.id))
            .or_else(|| {
                self.songs
                    .iter()
                    .find(|song| song.editable_lyrics().is_some())
            })?;
        let preferences = &self.settings.export_preferences;
        if preferences.embed_into_audio
            && matches!(
                preferences.audio_embedding_target,
                AudioEmbeddingTarget::WriteCopyToDirectory
            )
        {
            return Some(render_output_file_name(
                &preferences.output_file_name_pattern,
                &song.metadata,
                &song.source_path,
            ));
        }
        if !preferences.embed_into_audio
            && preferences.write_lrc_files
            && preferences.output_directory.is_some()
        {
            return Some(format!(
                "{}.lrc",
                render_output_file_stem(
                    &preferences.output_file_name_pattern,
                    &song.metadata,
                    &song.source_path,
                )
            ));
        }
        None
    }
}
