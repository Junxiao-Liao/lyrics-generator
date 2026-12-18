use crate::app_view::{BackgroundEvent, LyricsGeneratorApp, ToastKind};
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, chip_with_handler, label_text, section_title,
    view_title, ButtonTone,
};
use gpui::{div, prelude::*, px, AnyElement, Context};
use lyrics_core::song_queue::EmbeddingOutputMode;
use lyrics_runtime::updater::check_for_updates;
use lyrics_storage::app_paths::open_url;
use lyrics_storage::app_settings::{FontScalePreference, ThemePreference};
use lyrics_storage::localization::UiLanguage;

impl LyricsGeneratorApp {
    pub(crate) fn settings_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_5()
            .p_6()
            .child(view_title(theme, self.text("settings")))
            .child(self.appearance_settings(theme, cx))
            .child(self.embedding_settings(theme, cx))
            .child(self.batch_settings(theme, cx))
            .child(self.storage_settings(theme, cx))
            .child(self.update_settings(theme, cx))
            .child(self.maintenance_settings(theme, cx))
            .into_any_element()
    }

    fn appearance_settings(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let language_chips = UiLanguage::ordered()
            .iter()
            .copied()
            .map(|language| {
                chip_with_handler(
                    theme,
                    language.label(),
                    self.settings.ui.language == language,
                    cx.listener(move |this, _, _, cx| {
                        this.settings.ui.language = language;
                        this.apply_input_placeholders(cx);
                        this.persist_settings(cx);
                        cx.notify();
                    }),
                )
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let theme_chips = [
            (ThemePreference::Dark, self.text("theme-dark")),
            (ThemePreference::Light, self.text("theme-light")),
            (ThemePreference::System, self.text("theme-system")),
        ]
        .into_iter()
        .map(|(preference, label)| {
            chip_with_handler(
                theme,
                label,
                self.settings.ui.theme == preference,
                cx.listener(move |this, _, _, cx| {
                    this.settings.ui.theme = preference;
                    this.apply_input_theme(cx);
                    this.persist_settings(cx);
                    cx.notify();
                }),
            )
            .into_any_element()
        })
        .collect::<Vec<_>>();
        let font_chips = [
            (FontScalePreference::Compact, self.text("font-compact")),
            (FontScalePreference::Default, self.text("font-default")),
            (FontScalePreference::Large, self.text("font-large")),
        ]
        .into_iter()
        .map(|(preference, label)| {
            chip_with_handler(
                theme,
                label,
                self.settings.ui.font_scale == preference,
                cx.listener(move |this, _, _, cx| {
                    this.settings.ui.font_scale = preference;
                    this.apply_input_theme(cx);
                    this.persist_settings(cx);
                    cx.notify();
                }),
            )
            .into_any_element()
        })
        .collect::<Vec<_>>();
        settings_panel(theme, self.text("appearance"))
            .child(setting_row(
                theme,
                self.text("language"),
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(language_chips)
                    .into_any_element(),
            ))
            .child(setting_row(
                theme,
                self.text("theme"),
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(theme_chips)
                    .into_any_element(),
            ))
            .child(setting_row(
                theme,
                self.text("font-scale"),
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(font_chips)
                    .into_any_element(),
            ))
            .into_any_element()
    }

    fn embedding_settings(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mode_chips = [
            (
                EmbeddingOutputMode::EmbedInPlace,
                self.text("embed-in-place"),
            ),
            (
                EmbeddingOutputMode::WriteCopyToDirectory,
                self.text("write-copies"),
            ),
        ]
        .into_iter()
        .map(|(mode, label)| {
            chip_with_handler(
                theme,
                label,
                self.settings.embedding.output_mode == mode,
                cx.listener(move |this, _, _, cx| {
                    this.settings.embedding.output_mode = mode;
                    this.persist_settings(cx);
                    cx.notify();
                }),
            )
            .into_any_element()
        })
        .collect::<Vec<_>>();
        let embed_in_place_selected = matches!(
            self.settings.embedding.output_mode,
            EmbeddingOutputMode::EmbedInPlace
        );
        let write_copy_selected = matches!(
            self.settings.embedding.output_mode,
            EmbeddingOutputMode::WriteCopyToDirectory
        );
        settings_panel(theme, self.text("embedding-options"))
            .child(setting_row(
                theme,
                self.text("embedding-options"),
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(mode_chips)
                    .into_any_element(),
            ))
            .when(embed_in_place_selected, |element| {
                element.child(setting_row(
                    theme,
                    self.text("create-backup"),
                    chip_with_handler(
                        theme,
                        if self.settings.embedding.create_backup_before_in_place_edit {
                            self.text("yes")
                        } else {
                            self.text("no")
                        },
                        self.settings.embedding.create_backup_before_in_place_edit,
                        cx.listener(|this, _, _, cx| {
                            this.settings.embedding.create_backup_before_in_place_edit =
                                !this.settings.embedding.create_backup_before_in_place_edit;
                            this.persist_settings(cx);
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                ))
            })
            .child(setting_row(
                theme,
                self.text("also-write-lrc"),
                chip_with_handler(
                    theme,
                    if self.settings.embedding.also_write_lrc_sidecar {
                        self.text("yes")
                    } else {
                        self.text("no")
                    },
                    self.settings.embedding.also_write_lrc_sidecar,
                    cx.listener(|this, _, _, cx| {
                        this.settings.embedding.also_write_lrc_sidecar =
                            !this.settings.embedding.also_write_lrc_sidecar;
                        this.persist_settings(cx);
                        cx.notify();
                    }),
                )
                .into_any_element(),
            ))
            .when(write_copy_selected, |element| {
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
                            )),
                    )
                    .when(self.output_file_name_pattern_input_invalid, |element| {
                        element.child(caption_text(
                            theme,
                            self.text("output-file-name-pattern-invalid"),
                        ))
                    })
            })
            .into_any_element()
    }

    fn batch_settings(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        settings_panel(theme, self.text("batch"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(body_text(theme, self.text("max-concurrent-jobs")))
                    .child(div().flex_1())
                    .child(button_with_handler(
                        theme,
                        "-",
                        ButtonTone::Secondary,
                        self.settings.max_concurrent_jobs > 1,
                        cx.listener(|this, _, _, cx| {
                            this.settings.max_concurrent_jobs =
                                this.settings.max_concurrent_jobs.saturating_sub(1).max(1);
                            this.persist_settings(cx);
                            cx.notify();
                        }),
                    ))
                    .child(body_text(
                        theme,
                        self.settings.max_concurrent_jobs.to_string(),
                    ))
                    .child(button_with_handler(
                        theme,
                        "+",
                        ButtonTone::Secondary,
                        self.settings.max_concurrent_jobs < 4,
                        cx.listener(|this, _, _, cx| {
                            this.settings.max_concurrent_jobs =
                                (this.settings.max_concurrent_jobs + 1).min(4);
                            this.persist_settings(cx);
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }

    fn storage_settings(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let rows = [
            (self.text("config-directory"), self.paths.config_dir.clone()),
            (self.text("cache-directory"), self.paths.cache_dir.clone()),
            (self.text("logs-directory"), self.paths.logs_dir.clone()),
        ]
        .into_iter()
        .map(|(label, path)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(150.0)).child(caption_text(theme, label)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .truncate()
                        .child(caption_text(theme, path.display().to_string())),
                )
                .child(button_with_handler(
                    theme,
                    self.text("open-path"),
                    ButtonTone::Ghost,
                    true,
                    cx.listener(move |this, _, _, cx| this.open_storage_path(path.clone(), cx)),
                ))
                .into_any_element()
        })
        .collect::<Vec<_>>();
        settings_panel(theme, self.text("storage"))
            .child(caption_text(
                theme,
                format!(
                    "{}: {}",
                    self.text("storage-mode"),
                    match self.paths.storage_mode {
                        lyrics_storage::app_paths::StorageMode::Installed => {
                            self.text("storage-standard")
                        }
                        lyrics_storage::app_paths::StorageMode::Portable => {
                            self.text("storage-portable")
                        }
                    }
                ),
            ))
            .children(rows)
            .into_any_element()
    }

    fn update_settings(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        settings_panel(theme, self.text("updates"))
            .child(caption_text(
                theme,
                format!(
                    "{}: {}",
                    self.text("current-version"),
                    env!("CARGO_PKG_VERSION")
                ),
            ))
            .child(setting_row(
                theme,
                self.text("check-on-startup"),
                chip_with_handler(
                    theme,
                    if self.settings.updates.check_updates_on_startup {
                        self.text("yes")
                    } else {
                        self.text("no")
                    },
                    self.settings.updates.check_updates_on_startup,
                    cx.listener(|this, _, _, cx| {
                        this.settings.updates.check_updates_on_startup =
                            !this.settings.updates.check_updates_on_startup;
                        this.persist_settings(cx);
                        cx.notify();
                    }),
                )
                .into_any_element(),
            ))
            .child(setting_row(
                theme,
                self.text("include-prereleases"),
                chip_with_handler(
                    theme,
                    if self.settings.updates.include_prereleases {
                        self.text("yes")
                    } else {
                        self.text("no")
                    },
                    self.settings.updates.include_prereleases,
                    cx.listener(|this, _, _, cx| {
                        this.settings.updates.include_prereleases =
                            !this.settings.updates.include_prereleases;
                        this.persist_settings(cx);
                        cx.notify();
                    }),
                )
                .into_any_element(),
            ))
            .when_some(self.available_update.clone(), |element, update| {
                element.child(
                    div()
                        .p_3()
                        .rounded(px(8.0))
                        .bg(crate::theme::with_alpha(theme.accent_primary, 0.1))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(body_text(
                            theme,
                            format!(
                                "{} {}{}",
                                self.text("update-available"),
                                update.version,
                                if update.prerelease {
                                    format!(" · {}", self.text("prerelease"))
                                } else {
                                    String::new()
                                }
                            ),
                        ))
                        .when_some(update.notes.clone(), |element, notes| {
                            element
                                .child(caption_text(theme, self.text("release-notes")))
                                .child(caption_text(
                                    theme,
                                    notes.chars().take(500).collect::<String>(),
                                ))
                        })
                        .when(update.asset.is_none(), |element| {
                            element.child(caption_text(theme, self.text("manual-update-required")))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(button_with_handler(
                                    theme,
                                    if self.update_download_running {
                                        self.text("download-progress")
                                    } else {
                                        self.text("download-install")
                                    },
                                    ButtonTone::Primary,
                                    update.asset.is_some() && !self.update_download_running,
                                    cx.listener(|this, _, _, cx| {
                                        this.download_available_update(cx)
                                    }),
                                ))
                                .child(button_with_handler(
                                    theme,
                                    self.text("skip-version"),
                                    ButtonTone::Ghost,
                                    true,
                                    cx.listener(|this, _, _, cx| this.skip_available_version(cx)),
                                ))
                                .child(button_with_handler(
                                    theme,
                                    self.text("later"),
                                    ButtonTone::Ghost,
                                    true,
                                    cx.listener(|this, _, _, cx| {
                                        this.available_update = None;
                                        this.update_notice = None;
                                        cx.notify();
                                    }),
                                ))
                                .child(button_with_handler(
                                    theme,
                                    self.text("open-release-page"),
                                    ButtonTone::Ghost,
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        if let Err(error) = open_url(&update.release_url) {
                                            this.toast(ToastKind::Error, error.to_string(), cx);
                                        }
                                    }),
                                )),
                        ),
                )
            })
            .when_some(
                self.update_download_progress,
                |element, (downloaded, total)| {
                    element.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(caption_text(
                                theme,
                                format!(
                                    "{} {:.1}%",
                                    if total > 0 && downloaded >= total {
                                        self.text("verifying-update")
                                    } else {
                                        self.text("download-progress")
                                    },
                                    if total > 0 {
                                        downloaded as f32 * 100.0 / total as f32
                                    } else {
                                        0.0
                                    }
                                ),
                            ))
                            .child(button_with_handler(
                                theme,
                                self.text("cancel"),
                                ButtonTone::Ghost,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(cancellation) = &this.update_download_cancelled {
                                        cancellation
                                            .store(true, std::sync::atomic::Ordering::Relaxed);
                                    }
                                    cx.notify();
                                }),
                            )),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button_with_handler(
                        theme,
                        if self.update_check_running {
                            self.text("checking-updates")
                        } else {
                            self.text("check-updates")
                        },
                        ButtonTone::Secondary,
                        !self.update_check_running,
                        cx.listener(|this, _, _, cx| this.start_update_check(cx, true)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("open-download-folder"),
                        ButtonTone::Ghost,
                        true,
                        cx.listener(|this, _, _, cx| this.open_update_download_folder(cx)),
                    )),
            )
            .into_any_element()
    }

    fn maintenance_settings(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        settings_panel(theme, self.text("maintenance"))
            .child(caption_text(theme, self.text("remove-local-data-warning")))
            .child(button_with_handler(
                theme,
                self.text("clear-cache"),
                ButtonTone::Danger,
                true,
                cx.listener(|this, _, _, cx| this.clear_cache(cx)),
            ))
            .into_any_element()
    }

    pub(crate) fn start_update_check(&mut self, cx: &mut Context<Self>, manual: bool) {
        if self.update_check_running {
            return;
        }
        self.update_check_running = true;
        let include_prereleases = self.settings.updates.include_prereleases;
        let skipped_version = self.settings.updates.skipped_version.clone();
        let sender = self.background_event_sender.clone();
        std::thread::spawn(move || {
            if !manual {
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            let result = check_for_updates(
                env!("CARGO_PKG_VERSION"),
                include_prereleases,
                skipped_version.as_deref(),
                lyrics_runtime::updater::detect_current_distribution(matches!(
                    lyrics_storage::app_paths::AppPaths::resolve().map(|paths| paths.storage_mode),
                    Ok(lyrics_storage::app_paths::StorageMode::Portable)
                )),
            )
            .map_err(|error| format!("{error:#}"));
            let _ = sender.send_blocking(BackgroundEvent::UpdateCheckFinished { result, manual });
        });
        cx.notify();
    }

    pub(crate) fn download_available_update(&mut self, cx: &mut Context<Self>) {
        let Some(update) = self.available_update.clone() else {
            return;
        };
        if self.update_download_running {
            return;
        }
        let Some(asset) = update.asset.clone() else {
            self.toast(ToastKind::Info, self.text("manual-update-required"), cx);
            return;
        };
        self.update_download_running = true;
        self.update_download_progress = Some((0, asset.size_bytes));
        let cancellation = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.update_download_cancelled = Some(cancellation.clone());
        let updates_dir = self.paths.updates_dir.clone();
        let sender = self.background_event_sender.clone();
        std::thread::spawn(move || {
            let progress_sender = sender.clone();
            let mut last_reported_bytes = u64::MAX;
            let result = lyrics_runtime::updater::download_and_verify_update_cancellable(
                &update,
                &updates_dir,
                move |downloaded, total| {
                    let should_report = last_reported_bytes == u64::MAX
                        || downloaded == total
                        || downloaded.saturating_sub(last_reported_bytes) >= 512 * 1024;
                    if should_report {
                        last_reported_bytes = downloaded;
                        let _ = progress_sender.send_blocking(
                            BackgroundEvent::UpdateDownloadProgress {
                                downloaded_bytes: downloaded,
                                total_bytes: total,
                            },
                        );
                    }
                },
                &cancellation,
            )
            .map_err(|error| format!("{error:#}"));
            let _ = sender.send_blocking(BackgroundEvent::UpdateDownloadFinished { result });
        });
        cx.notify();
    }

    pub(crate) fn skip_available_version(&mut self, cx: &mut Context<Self>) {
        if let Some(update) = &self.available_update {
            self.settings.updates.skipped_version = Some(update.version.to_string());
        }
        self.available_update = None;
        self.update_notice = None;
        self.persist_settings(cx);
        self.toast(ToastKind::Info, self.text("skip-version-done"), cx);
        cx.notify();
    }

    pub(crate) fn choose_output_directory(&mut self, cx: &mut Context<Self>) {
        let dialog = rfd::AsyncFileDialog::new().pick_folder();
        cx.spawn(async move |this, cx| {
            if let Some(folder) = dialog.await {
                let _ = this.update(cx, |app, cx| {
                    let path = folder.path().to_path_buf();
                    app.settings.embedding.output_directory = Some(path.clone());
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

    pub(crate) fn apply_input_placeholders(&mut self, cx: &mut Context<Self>) {
        let placeholders = [
            (&self.api_endpoint_input, self.text("endpoint-placeholder")),
            (&self.api_key_input, self.text("api-key-placeholder")),
            (&self.model_id_input, self.text("model-id-placeholder")),
            (&self.model_filter_input, self.text("search-models")),
            (
                &self.request_timeout_input,
                self.text("request-timeout-placeholder"),
            ),
            (&self.refinement_input, self.text("follow-up-placeholder")),
            (&self.lyric_edit_input, self.text("lyric-edit-placeholder")),
            (
                &self.lyric_timestamp_input,
                self.text("timestamp-placeholder"),
            ),
            (
                &self.output_directory_input,
                self.text("choose-output-folder"),
            ),
            (
                &self.output_file_name_pattern_input,
                self.text("output-file-name-pattern-placeholder"),
            ),
        ];
        for (input, placeholder) in placeholders {
            input.update(cx, |input, _cx| input.set_placeholder(placeholder));
        }
    }

    pub(crate) fn apply_input_theme(&mut self, cx: &mut Context<Self>) {
        self.apply_input_theme_for_appearance(cx.window_appearance(), cx);
    }

    pub(crate) fn apply_input_theme_for_appearance(
        &mut self,
        appearance: gpui::WindowAppearance,
        cx: &mut Context<Self>,
    ) {
        let theme = Theme::resolve(self.settings.ui.theme, appearance);
        let font_scale = self.settings.ui.font_scale.multiplier();
        for input in [
            &self.api_endpoint_input,
            &self.api_key_input,
            &self.model_id_input,
            &self.model_filter_input,
            &self.request_timeout_input,
            &self.refinement_input,
            &self.lyric_edit_input,
            &self.lyric_timestamp_input,
            &self.output_directory_input,
            &self.output_file_name_pattern_input,
        ] {
            input.update(cx, |input, _cx| {
                input.set_theme(theme);
                input.set_font_scale(font_scale);
            });
        }
    }
}

fn settings_panel(theme: Theme, title: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(px(10.0))
        .border_1()
        .border_color(theme.border_subtle)
        .bg(theme.panel)
        .child(section_title(theme, title))
}

fn setting_row(
    theme: Theme,
    label: impl Into<gpui::SharedString>,
    control: AnyElement,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(div().w(px(220.0)).child(caption_text(theme, label)))
        .child(control)
}
