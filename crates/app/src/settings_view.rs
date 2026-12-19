use crate::app_view::{BackgroundEvent, LyricsGeneratorApp, ToastKind};
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, chip_with_handler, section_title, view_title,
    ButtonTone,
};
use gpui::{
    canvas, div, fill, prelude::*, px, AnyElement, Bounds, Context, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point,
};
use lyrics_runtime::updater::check_for_updates;
use lyrics_storage::app_paths::open_url;
use lyrics_storage::app_settings::{
    font_scale_multiplier, ThemePreference, DEFAULT_FONT_SCALE_PERCENT, MAX_FONT_SCALE_PERCENT,
    MIN_FONT_SCALE_PERCENT,
};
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
                self.font_scale_control(theme, cx),
            ))
            .into_any_element()
    }

    fn font_scale_control(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let percent = self.settings.ui.font_scale_percent;
        let fraction = (percent - MIN_FONT_SCALE_PERCENT) as f32
            / (MAX_FONT_SCALE_PERCENT - MIN_FONT_SCALE_PERCENT) as f32;
        let entity = cx.entity();
        let slider = canvas(
            move |_, _, _| (),
            move |bounds, _, window, _cx| {
                let rail_height = px(6.0);
                let thumb_size = px(theme.scaled_control_height(14.0));
                let rail_y = bounds.top()
                    + px(((f32::from(bounds.size.height) - f32::from(rail_height)) / 2.0).max(0.0));
                let rail_bounds = Bounds::new(
                    gpui::point(bounds.left(), rail_y),
                    gpui::size(bounds.size.width, rail_height),
                );
                window
                    .paint_quad(fill(rail_bounds, theme.elevated).corner_radii(rail_height / 2.0));
                let width = f32::from(rail_bounds.size.width);
                if width > 0.0 && fraction > 0.0 {
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                rail_bounds.origin,
                                gpui::size(px(width * fraction), rail_height),
                            ),
                            theme.accent_primary,
                        )
                        .corner_radii(rail_height / 2.0),
                    );
                }
                let notch_fraction = (DEFAULT_FONT_SCALE_PERCENT - MIN_FONT_SCALE_PERCENT) as f32
                    / (MAX_FONT_SCALE_PERCENT - MIN_FONT_SCALE_PERCENT) as f32;
                let notch_width = px(2.0);
                let notch_height = rail_height + px(4.0);
                let notch_x = rail_bounds.left() + px(width * notch_fraction) - notch_width / 2.0;
                let notch_y = rail_bounds.top() - px(2.0);
                window.paint_quad(fill(
                    Bounds::new(
                        gpui::point(notch_x, notch_y),
                        gpui::size(notch_width, notch_height),
                    ),
                    theme.border_default,
                ));
                let thumb_travel = (width - f32::from(thumb_size)).max(0.0);
                let thumb_left = rail_bounds.left() + px(thumb_travel * fraction);
                let thumb_y = bounds.top()
                    + px(((f32::from(bounds.size.height) - f32::from(thumb_size)) / 2.0).max(0.0));
                let thumb_bounds = Bounds::new(
                    gpui::point(thumb_left, thumb_y),
                    gpui::size(thumb_size, thumb_size),
                );
                window.paint_quad(
                    fill(thumb_bounds, theme.accent_primary).corner_radii(thumb_size / 2.0),
                );
                let fraction_at = |position: Point<Pixels>, bounds: &Bounds<Pixels>| {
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
                        let percent = LyricsGeneratorApp::font_scale_percent_from_fraction(
                            fraction_at(event.position, &bounds),
                        );
                        entity.update(cx, |app, cx| {
                            app.font_scale_dragging = true;
                            app.font_scale_drag_start_x = f32::from(event.position.x);
                            app.font_scale_drag_start_percent = percent;
                            app.font_scale_drag_width = f32::from(bounds.size.width).max(1.0);
                            app.set_font_scale_percent(percent, false, cx);
                        });
                    }
                });
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseMoveEvent, _, _, cx| {
                        if !event.dragging() || !entity.read(cx).font_scale_dragging {
                            return;
                        }
                        entity.update(cx, |app, cx| {
                            let percent_range =
                                (MAX_FONT_SCALE_PERCENT - MIN_FONT_SCALE_PERCENT) as f32;
                            let offset_fraction = (f32::from(event.position.x)
                                - app.font_scale_drag_start_x)
                                / app.font_scale_drag_width.max(1.0);
                            let percent = (app.font_scale_drag_start_percent as f32
                                + offset_fraction * percent_range)
                                .clamp(MIN_FONT_SCALE_PERCENT as f32, MAX_FONT_SCALE_PERCENT as f32)
                                .round() as u16;
                            app.set_font_scale_percent(percent, false, cx);
                        });
                    }
                });
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |_: &MouseUpEvent, _, _, cx| {
                        if entity.read(cx).font_scale_dragging {
                            entity.update(cx, |app, cx| app.finish_font_scale_drag(cx));
                        }
                    }
                });
            },
        )
        .h(px(theme.scaled_control_height(24.0)))
        .w(px(240.0 * theme.font_scale.clamp(0.85, 1.3)))
        .flex_shrink(1.0)
        .min_w_0()
        .cursor(gpui::CursorStyle::PointingHand);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(caption_text(theme, format!("{MIN_FONT_SCALE_PERCENT}%")))
            .child(slider)
            .child(caption_text(theme, format!("{MAX_FONT_SCALE_PERCENT}%")))
            .child(body_text(theme, format!("{percent}%")))
            .child(button_with_handler(
                theme,
                self.text("reset"),
                ButtonTone::Ghost,
                percent != DEFAULT_FONT_SCALE_PERCENT,
                cx.listener(|this, _, _, cx| this.reset_font_scale_percent(cx)),
            ))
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
                .child(
                    div()
                        .w(px(150.0 * theme.font_scale.clamp(0.9, 1.4)))
                        .flex_shrink(0.0)
                        .child(caption_text(theme, label)),
                )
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
            (
                &self.song_reference_lyrics_input,
                self.text("reference-lyrics-placeholder"),
            ),
            (&self.lyric_edit_input, self.text("lyric-edit-placeholder")),
            (
                &self.lyric_timestamp_input,
                self.text("timestamp-placeholder"),
            ),
            (
                &self.custom_offset_input,
                self.text("custom-offset-placeholder"),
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
        let font_scale = font_scale_multiplier(self.settings.ui.font_scale_percent);
        for input in [
            &self.api_endpoint_input,
            &self.api_key_input,
            &self.model_id_input,
            &self.model_filter_input,
            &self.request_timeout_input,
            &self.refinement_input,
            &self.song_reference_lyrics_input,
            &self.lyric_edit_input,
            &self.lyric_timestamp_input,
            &self.custom_offset_input,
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
        .gap(px(theme.scaled_control_height(12.0)))
        .p(px(theme.scaled_control_height(16.0)))
        .rounded(px(theme.scaled_control_height(10.0)))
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
        .flex_wrap()
        .gap(px(theme.scaled_control_height(12.0)))
        .child(
            div()
                .w(px(180.0 * theme.font_scale.clamp(0.9, 1.4)))
                .flex_shrink(0.0)
                .child(caption_text(theme, label)),
        )
        .child(div().flex_1().min_w_0().child(control))
}
