use crate::app_view::{BackgroundEvent, LyricsGeneratorApp, ToastKind};
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, chip_with_handler, label_text, section_title,
    status_badge, view_title, ButtonTone,
};
use gpui::{div, prelude::*, px, AnyElement, Context};
use lyrics_core::api_provider::ApiKeyPersistenceMode;
use lyrics_core::api_provider::ApiProviderPreset;
use lyrics_runtime::model_catalog::discover_audio_models;
use lyrics_runtime::model_testing::test_audio_model_connection;
use lyrics_storage::secret_store::{
    delete_profile_api_key, inspect_saved_api_key, store_profile_api_key, SecretStorageBackend,
};

impl LyricsGeneratorApp {
    pub(crate) fn models_api_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("models-api-scroll")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_5()
            .p_6()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(view_title(theme, self.text("models-api")))
                    .child(div().flex_1())
                    .child(button_with_handler(
                        theme,
                        if self.connection_test_running {
                            self.text("connection-running")
                        } else {
                            self.text("test-connection")
                        },
                        ButtonTone::Secondary,
                        !self.connection_test_running,
                        cx.listener(|this, _, _, cx| this.save_profile_and_test(cx)),
                    )),
            )
            .when(
                !self
                    .active_profile()
                    .is_some_and(|profile| self.profile_ready_for_generation(&profile, cx)),
                |element| {
                    element.child(
                        div()
                            .p_3()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(theme.accent_primary)
                            .bg(theme.accent_subtle)
                            .child(body_text(theme, self.text("config-needed-banner"))),
                    )
                },
            )
            .when_some(self.settings_warning.clone(), |element, warning| {
                element.child(
                    div()
                        .p_3()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(theme.status_warning)
                        .bg(crate::theme::with_alpha(theme.status_warning, 0.1))
                        .child(body_text(
                            theme,
                            format!("{} {}", self.text("settings-load-warning"), warning.message),
                        )),
                )
            })
            .child(self.profile_list(theme, cx))
            .child(self.provider_editor(theme, cx))
            .child(self.model_discovery_panel(theme, cx))
            .into_any_element()
    }

    fn profile_list(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let rows = self
            .settings
            .api_profiles
            .iter()
            .map(|profile| {
                let id = profile.id;
                let selected = self.settings.active_api_profile_id == Some(id);
                div()
                    .id(("profile-row", id.as_u128() as u64))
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
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.active_api_profile_id = Some(id);
                        if let Some(profile) = this
                            .settings
                            .api_profiles
                            .iter()
                            .find(|profile| profile.id == id)
                            .cloned()
                        {
                            this.load_profile_into_editor(profile, cx);
                            this.persist_settings(cx);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .overflow_hidden()
                            .child(body_text(theme, profile.display_name.clone()))
                            .child(caption_text(
                                theme,
                                format!(
                                    "{} · {}",
                                    self.provider_preset_label(profile.preset),
                                    profile.selected_model_id
                                ),
                            )),
                    )
                    .child(button_with_handler(
                        theme,
                        self.text("delete-profile"),
                        ButtonTone::Danger,
                        true,
                        cx.listener(move |this, _, _, cx| this.delete_profile(id, cx)),
                    ))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.text("api-profiles")))
            .children(rows)
            .into_any_element()
    }

    pub(crate) fn provider_editor(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let preset_chips = ApiProviderPreset::ordered()
            .iter()
            .copied()
            .map(|preset| {
                chip_with_handler(
                    theme,
                    self.provider_preset_label(preset),
                    self.active_preset == preset,
                    cx.listener(move |this, _, _, cx| {
                        this.select_preset(preset, cx);
                    }),
                )
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let endpoint = self.api_endpoint_input.read(cx).content();
        let normalized_endpoint = lyrics_runtime::http::normalize_base_url(&endpoint).ok();
        let insecure = normalized_endpoint
            .as_ref()
            .map(|url| url.scheme() == "http" && !lyrics_runtime::http::is_loopback_url(url))
            .unwrap_or(false);
        let loopback_endpoint = normalized_endpoint
            .as_ref()
            .map(lyrics_runtime::http::is_loopback_url)
            .unwrap_or(false);
        let custom_endpoint = matches!(
            self.active_preset,
            ApiProviderPreset::CustomOpenAiChatAudio
                | ApiProviderPreset::CustomOpenAiTranscription
                | ApiProviderPreset::CustomGemini
        );
        div()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .rounded(px(10.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .child(section_title(theme, self.text("configure-api-model")))
            .child(label_text(theme, self.text("choose-provider")))
            .child(div().flex().flex_wrap().gap_2().children(preset_chips))
            .when(custom_endpoint, |element| {
                element.child(caption_text(theme, self.text("custom-endpoint-warning")))
            })
            .child(caption_text(
                theme,
                self.provider_preset_description(self.active_preset),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label_text(theme, self.text("base-url")))
                    .child(self.api_endpoint_input.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label_text(theme, self.text("api-key")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(self.api_key_input.clone()))
                            .child(button_with_handler(
                                theme,
                                if self.api_key_input.read(cx).is_masked() {
                                    self.text("show-api-key")
                                } else {
                                    self.text("hide-api-key")
                                },
                                ButtonTone::Ghost,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    let masked = this.api_key_input.read(cx).is_masked();
                                    this.api_key_input
                                        .update(cx, |input, _cx| input.set_mask_display(!masked));
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(chip_with_handler(
                                theme,
                                self.text("save-encrypted"),
                                self.save_api_key_encrypted,
                                cx.listener(|this, _, _, cx| {
                                    this.save_api_key_encrypted = true;
                                    cx.notify();
                                }),
                            ))
                            .child(chip_with_handler(
                                theme,
                                self.text("session-only"),
                                !self.save_api_key_encrypted,
                                cx.listener(|this, _, _, cx| {
                                    this.save_api_key_encrypted = false;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(self.api_key_status_row(theme, cx))
                    .child(caption_text(theme, self.text("api-key-env-hint")))
                    .child(caption_text(
                        theme,
                        format!(
                            "{}: {}",
                            self.text("api-key-environment-variables"),
                            lyrics_runtime::api_keys::environment_variable_names(
                                self.active_preset
                            )
                            .join(", ")
                        ),
                    ))
                    .when(insecure, |element| {
                        element.child(caption_text(theme, self.text("insecure-endpoint")))
                    })
                    .when(loopback_endpoint, |element| {
                        element.child(caption_text(theme, self.text("loopback-key-optional")))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label_text(theme, self.text("model")))
                    .child(self.model_id_input.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label_text(theme, self.text("request-timeout-seconds")))
                    .child(self.request_timeout_input.clone()),
            )
            .when(self.request_timeout_input_value(cx).is_none(), |element| {
                element.child(caption_text(theme, self.text("invalid-request-timeout")))
            })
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
                        cx.listener(|this, _, _, cx| this.save_profile(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        if self.model_discovery_running {
                            self.text("model-fetch-running")
                        } else {
                            self.text("fetch-audio-models")
                        },
                        ButtonTone::Secondary,
                        !self.model_discovery_running,
                        cx.listener(|this, _, _, cx| this.start_model_discovery(cx)),
                    )),
            )
            .when_some(self.connection_test_message.clone(), |element, message| {
                element.child(caption_text(theme, message))
            })
            .into_any_element()
    }

    pub(crate) fn model_discovery_panel(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let filter_text = self
            .model_filter_input
            .read(cx)
            .content()
            .trim()
            .to_ascii_lowercase();
        let visible_models = self
            .discovered_models
            .iter()
            .filter(|model| {
                filter_text.is_empty()
                    || model.model_id.to_ascii_lowercase().contains(&filter_text)
                    || model
                        .display_name
                        .to_ascii_lowercase()
                        .contains(&filter_text)
            })
            .collect::<Vec<_>>();
        let rows = if visible_models.is_empty() {
            let empty_key = if self.discovered_models.is_empty() {
                "model-list-empty"
            } else {
                "no-matching-models"
            };
            vec![caption_text(theme, self.text(empty_key)).into_any_element()]
        } else {
            visible_models
                .into_iter()
                .enumerate()
                .map(|(model_index, model)| {
                    let model_id = model.model_id.clone();
                    div()
                        .id(("model-row", model_index))
                        .p_3()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.panel)
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .overflow_hidden()
                                .child(body_text(theme, model.display_name.clone()))
                                .child(caption_text(
                                    theme,
                                    format!(
                                        "{}{}{}",
                                        model.model_id,
                                        model
                                            .context_length
                                            .map(|length| {
                                                format!(
                                                    " · {} {}",
                                                    length,
                                                    self.text("tokens-count")
                                                )
                                            })
                                            .unwrap_or_default(),
                                        model
                                            .pricing_summary
                                            .as_ref()
                                            .map(|pricing| format!(" · {pricing}"))
                                            .unwrap_or_default()
                                    ),
                                )),
                        )
                        .child(status_badge(
                            theme,
                            if model.verified_audio_input {
                                self.text("audio-input-verified")
                            } else {
                                self.text("audio-input-unverified")
                            },
                            if model.verified_audio_input {
                                theme.status_success
                            } else {
                                theme.status_warning
                            },
                        ))
                        .child(status_badge(
                            theme,
                            if model.supports_follow_up_refinement {
                                self.text("multi-turn-model")
                            } else {
                                self.text("single-shot-model")
                            },
                            if model.supports_follow_up_refinement {
                                theme.accent_primary
                            } else {
                                theme.text_muted
                            },
                        ))
                        .child(button_with_handler(
                            theme,
                            self.text("use-model"),
                            ButtonTone::Secondary,
                            true,
                            cx.listener(move |this, _, _, cx| {
                                let model_id = model_id.clone();
                                this.model_id_input
                                    .update(cx, |input, _cx| input.set_content(&model_id));
                                this.save_profile(cx);
                            }),
                        ))
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.text("select-audio-model")))
            .child(self.model_filter_input.clone())
            .when_some(self.model_discovery_message.clone(), |element, message| {
                element.child(caption_text(theme, message))
            })
            .children(rows)
            .into_any_element()
    }

    pub(crate) fn select_preset(&mut self, preset: ApiProviderPreset, cx: &mut Context<Self>) {
        self.stash_editor_key_in_session(cx);
        self.active_preset = preset;
        if let Some(profile) = self
            .settings
            .api_profiles
            .iter()
            .find(|profile| profile.preset == preset)
            .cloned()
        {
            self.settings.active_api_profile_id = Some(profile.id);
            self.load_profile_into_editor(profile, cx);
            self.persist_settings(cx);
        } else {
            self.editing_profile_id = *self
                .unsaved_profile_ids
                .entry(preset)
                .or_insert_with(uuid::Uuid::new_v4);
            self.save_api_key_encrypted = true;
            self.api_endpoint_input.update(cx, |input, _cx| {
                input.set_content(preset.default_base_url())
            });
            self.model_id_input
                .update(cx, |input, _cx| input.set_content(""));
            self.request_timeout_input
                .update(cx, |input, _cx| input.set_content("180"));
            self.api_key_input
                .update(cx, |input, _cx| input.set_content(""));
            self.refresh_api_key_placeholder(cx);
        }
        cx.notify();
    }

    pub(crate) fn load_profile_into_editor(
        &mut self,
        profile: lyrics_core::api_provider::ApiProviderProfile,
        cx: &mut Context<Self>,
    ) {
        self.active_preset = profile.preset;
        self.editing_profile_id = profile.id;
        self.save_api_key_encrypted = profile.persists_api_keys();
        self.api_endpoint_input
            .update(cx, |input, _cx| input.set_content(&profile.base_url));
        self.model_id_input.update(cx, |input, _cx| {
            input.set_content(&profile.selected_model_id)
        });
        self.request_timeout_input.update(cx, |input, _cx| {
            input.set_content(&profile.request_timeout_seconds.to_string())
        });
        self.api_key_input
            .update(cx, |input, _cx| input.set_content(""));
        self.refresh_api_key_placeholder(cx);
    }

    fn stash_editor_key_in_session(&mut self, cx: &mut Context<Self>) {
        let key = self.api_key_input.read(cx).content().trim().to_string();
        if !key.is_empty() {
            self.session_api_keys.insert(self.editing_profile_id, key);
        }
    }

    pub(crate) fn refresh_api_key_placeholder(&mut self, cx: &mut Context<Self>) {
        let placeholder = if inspect_saved_api_key(&self.paths, self.editing_profile_id).is_some() {
            self.text("replace-saved-api-key")
        } else {
            self.text("api-key-placeholder")
        };
        self.api_key_input
            .update(cx, |input, _cx| input.set_placeholder(placeholder));
    }

    fn api_key_status_row(&mut self, theme: Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        use crate::ui_controls::status_badge;
        let profile_id = self.editing_profile_id;
        if let Some(saved) = inspect_saved_api_key(&self.paths, profile_id) {
            let backend_label = match saved.backend {
                SecretStorageBackend::OsKeychain => self.text("key-backend-keychain"),
                SecretStorageBackend::EncryptedLocalVault => self.text("key-backend-vault"),
            };
            return div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(status_badge(
                    theme,
                    format!(
                        "{} {} · {}",
                        self.text("saved-key-badge"),
                        saved.masked_fingerprint,
                        backend_label
                    ),
                    theme.status_success,
                ))
                .child(button_with_handler(
                    theme,
                    self.text("clear-saved-key"),
                    ButtonTone::Ghost,
                    true,
                    cx.listener(move |this, _, _, cx| this.clear_saved_api_key(profile_id, cx)),
                ))
                .into_any_element();
        }
        if self.session_api_keys.contains_key(&profile_id)
            || !self.api_key_input.read(cx).content().trim().is_empty()
        {
            return status_badge(
                theme,
                self.text("session-only-active"),
                theme.status_warning,
            )
            .into_any_element();
        }
        if let Some(variable) =
            lyrics_runtime::api_keys::environment_variable_names(self.active_preset)
                .iter()
                .find(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
        {
            return status_badge(
                theme,
                format!("{}: {variable}", self.text("environment-key-active")),
                theme.accent_primary,
            )
            .into_any_element();
        }
        status_badge(theme, self.text("no-api-key-saved"), theme.text_muted).into_any_element()
    }

    pub(crate) fn clear_saved_api_key(&mut self, profile_id: uuid::Uuid, cx: &mut Context<Self>) {
        match delete_profile_api_key(&self.paths, profile_id) {
            Ok(()) => {
                self.session_api_keys.remove(&profile_id);
                self.refresh_api_key_placeholder(cx);
                self.toast(ToastKind::Success, self.text("saved-key-cleared"), cx);
            }
            Err(error) => {
                self.log_runtime_error(format!("failed to delete saved API key: {error:#}"), cx);
                self.toast(ToastKind::Error, format!("{error:#}"), cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn save_profile(&mut self, cx: &mut Context<Self>) {
        self.save_profile_inner(cx);
    }

    fn save_profile_inner(&mut self, cx: &mut Context<Self>) -> bool {
        let profile = self.editing_profile(cx);
        if self.request_timeout_input_value(cx).is_none() {
            self.toast(ToastKind::Warning, self.text("invalid-request-timeout"), cx);
            return false;
        }
        if profile.base_url.trim().is_empty() {
            self.toast(ToastKind::Warning, self.text("enter-base-url-first"), cx);
            return false;
        }
        if lyrics_runtime::http::normalize_base_url(&profile.base_url).is_err() {
            self.toast(ToastKind::Warning, self.text("invalid-base-url"), cx);
            return false;
        }
        let key = self.api_key_input.read(cx).content().trim().to_string();
        let mut saved_key_message = None;
        if !key.is_empty() {
            if matches!(
                profile.api_key_persistence,
                ApiKeyPersistenceMode::Encrypted
            ) {
                match store_profile_api_key(&self.paths, profile.id, &key) {
                    Ok(saved) => {
                        self.session_api_keys.remove(&profile.id);
                        saved_key_message = Some(match saved.backend {
                            SecretStorageBackend::OsKeychain => {
                                self.text("api-key-saved-keychain").to_string()
                            }
                            SecretStorageBackend::EncryptedLocalVault => {
                                self.text("api-key-saved-vault").to_string()
                            }
                        });
                    }
                    Err(error) => {
                        self.log_runtime_error(
                            format!("failed to save encrypted API key: {error:#}"),
                            cx,
                        );
                        self.toast(
                            ToastKind::Error,
                            format!("{}: {error:#}", self.text("error")),
                            cx,
                        );
                        return false;
                    }
                }
            } else {
                if let Err(error) = delete_profile_api_key(&self.paths, profile.id) {
                    self.log_runtime_error(
                        format!("failed to remove persisted API key: {error:#}"),
                        cx,
                    );
                }
                self.session_api_keys.insert(profile.id, key.clone());
                saved_key_message = Some(self.text("session-only-active").to_string());
            }
            self.api_key_input
                .update(cx, |input, _cx| input.set_content(""));
        } else if matches!(
            profile.api_key_persistence,
            ApiKeyPersistenceMode::SessionOnly
        ) {
            if let Err(error) = delete_profile_api_key(&self.paths, profile.id) {
                self.log_runtime_error(
                    format!("failed to remove persisted API key: {error:#}"),
                    cx,
                );
            }
        }
        let profile_id = profile.id;
        self.editing_profile_id = profile_id;
        self.unsaved_profile_ids.remove(&profile.preset);
        self.settings.upsert_api_profile(profile);
        self.settings.active_api_profile_id = Some(profile_id);
        self.persist_settings(cx);
        self.refresh_api_key_placeholder(cx);
        if let Some(message) = saved_key_message {
            self.toast(ToastKind::Success, message, cx);
        } else {
            self.toast(ToastKind::Success, self.text("profile-saved"), cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn delete_profile(&mut self, profile_id: uuid::Uuid, cx: &mut Context<Self>) {
        if let Err(error) = delete_profile_api_key(&self.paths, profile_id) {
            self.log_runtime_error(
                format!("failed to delete profile keychain secret: {error:#}"),
                cx,
            );
            self.toast(
                ToastKind::Warning,
                format!("{}: {error:#}", self.text("error")),
                cx,
            );
        }
        self.session_api_keys.remove(&profile_id);
        self.settings
            .api_profiles
            .retain(|profile| profile.id != profile_id);
        if self.settings.active_api_profile_id == Some(profile_id) {
            self.settings.active_api_profile_id =
                self.settings.api_profiles.first().map(|profile| profile.id);
        }
        self.persist_settings(cx);
        self.toast(ToastKind::Success, self.text("profile-deleted"), cx);
        cx.notify();
    }

    pub(crate) fn start_model_discovery(&mut self, cx: &mut Context<Self>) {
        let profile = self.editing_profile(cx);
        if profile.base_url.trim().is_empty() {
            self.toast(ToastKind::Warning, self.text("enter-base-url-first"), cx);
            return;
        }
        self.model_discovery_running = true;
        self.model_discovery_message = None;
        let api_key = self.resolved_api_key(&profile, cx);
        let sender = self.background_event_sender.clone();
        std::thread::spawn(move || {
            let result = discover_audio_models(&profile, api_key.as_ref())
                .map_err(|error| format!("{error:#}"));
            let _ = sender.send_blocking(BackgroundEvent::ModelDiscoveryFinished { result });
        });
        cx.notify();
    }

    pub(crate) fn save_profile_and_test(&mut self, cx: &mut Context<Self>) {
        if !self.save_profile_inner(cx) {
            return;
        }
        let Some(profile) = self.active_profile() else {
            return;
        };
        if profile.selected_model_id.trim().is_empty() {
            let message = self.text("choose-model-before-testing").to_string();
            self.connection_test_message = Some(message.clone());
            self.toast(ToastKind::Warning, message, cx);
            return;
        }
        if self.resolved_api_key(&profile, cx).is_none()
            && !lyrics_runtime::http::normalize_base_url(&profile.base_url)
                .map(|url| lyrics_runtime::http::is_loopback_url(&url))
                .unwrap_or(false)
        {
            let message = self.text("enter-key-before-testing").to_string();
            self.connection_test_message = Some(message.clone());
            self.toast(ToastKind::Warning, message, cx);
            return;
        }
        self.connection_test_running = true;
        self.connection_test_message = None;
        let api_key = self.resolved_api_key(&profile, cx);
        let sender = self.background_event_sender.clone();
        std::thread::spawn(move || {
            let result = test_audio_model_connection(&profile, api_key.as_ref())
                .map_err(|error| format!("{error:#}"));
            let _ = sender.send_blocking(BackgroundEvent::ConnectionTestFinished { result });
        });
        cx.notify();
    }
}
