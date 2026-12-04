use crate::app_shell_helpers::{download_progress, progress_bar};
use crate::app_view::{format_bytes, LyricsGeneratorApp, ModelsSection};
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, chip_with_handler, icon, label_text,
    section_title, status_badge, view_title, ButtonTone,
};
use gpui::{div, prelude::*, px, AnyElement, Context};
use lyrics_core::model::{ModelPackage, ModelRole, RuntimeFamily};
use lyrics_project::settings::CloudProviderPreset;

impl LyricsGeneratorApp {
    pub(crate) fn models_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let content = match self.models_section {
            ModelsSection::LocalModels => self.local_models_view(theme, cx),
            ModelsSection::CloudApi => self.cloud_api_view(theme, cx),
        };
        div()
            .id("models-scroll")
            .size_full()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(self.engine_summary_strip(theme, cx))
            .child(
                div()
                    .px_6()
                    .pt_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(view_title(theme, self.text("models")))
                    .child(div().flex_1())
                    .child(chip_with_handler(
                        theme,
                        self.text("local-models"),
                        matches!(self.models_section, ModelsSection::LocalModels),
                        cx.listener(|this, _, _, cx| {
                            this.models_section = ModelsSection::LocalModels;
                            cx.notify();
                        }),
                    ))
                    .child(chip_with_handler(
                        theme,
                        self.text("cloud-api"),
                        matches!(self.models_section, ModelsSection::CloudApi),
                        cx.listener(|this, _, _, cx| {
                            this.models_section = ModelsSection::CloudApi;
                            cx.notify();
                        }),
                    )),
            )
            .child(div().p_6().child(content))
            .into_any_element()
    }

    fn engine_summary_strip(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let engine_text = match self.settings.lyric_engine.mode {
            lyrics_project::settings::LyricEngineMode::Cloud => format!(
                "{}: {}",
                self.text("active-engine"),
                self.settings.lyric_engine.cloud.model
            ),
            lyrics_project::settings::LyricEngineMode::Local => self
                .app_state
                .active_local_model_path
                .as_ref()
                .and_then(|path| path.file_name().map(|name| name.to_string_lossy().to_string()))
                .map(|name| format!("{}: {}", self.text("active-engine"), name))
                .unwrap_or_else(|| self.text("no-engine-configured").to_string()),
        };
        div()
            .w_full()
            .px_6()
            .py_2()
            .flex()
            .items_center()
            .gap_3()
            .bg(theme.panel)
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(icon("icons/cpu.svg", theme.accent_primary, 14.0))
            .child(caption_text(theme, engine_text))
            .child(div().flex_1())
            .child(button_with_handler(
                theme,
                self.text("open-settings"),
                ButtonTone::Ghost,
                true,
                cx.listener(|this, _, _, cx| {
                    this.active_view = crate::app_view::AppView::Settings;
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    fn local_models_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut panel = div().flex().flex_col().gap_4();
        panel = panel.child(
            div()
                .flex()
                .items_end()
                .gap_2()
                .child(div().flex_1().child(self.model_search_input.clone()))
                .child(button_with_handler(
                    theme,
                    self.text("search"),
                    ButtonTone::Secondary,
                    !self.search_running,
                    cx.listener(|this, _, window, cx| this.start_model_search(window, cx, false)),
                )),
        );
        if let Some(snapshot) = self.download_snapshot.clone() {
            if self.active_download.is_some() {
                panel = panel.child(
                    div()
                        .p_3()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(theme.border_default)
                        .bg(theme.panel)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(body_text(
                            theme,
                            format!(
                                "{} · {} / {}",
                                snapshot.current_file,
                                format_bytes(snapshot.downloaded_bytes),
                                format_bytes(snapshot.total_bytes)
                            ),
                        ))
                        .child(progress_bar(theme, download_progress(&snapshot)))
                        .child(button_with_handler(
                            theme,
                            self.text("cancel"),
                            ButtonTone::Secondary,
                            true,
                            cx.listener(|this, _, _, cx| this.cancel_download(cx)),
                        )),
                );
            }
        }
        panel = panel.child(section_title(theme, self.text("curated-models")));
        for package in self.catalog.clone() {
            panel = panel.child(self.model_row(theme, cx, package, false));
        }
        if !self.local_search_results.is_empty() {
            panel = panel.child(section_title(theme, self.text("search-results")));
            for package in self.local_search_results.clone() {
                panel = panel.child(self.model_row(theme, cx, package, false));
            }
        }
        panel = panel
            .child(section_title(theme, self.text("llama-runtime")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(caption_text(
                                theme,
                                self.app_state
                                    .llama_cli_path
                                    .as_ref()
                                    .map(|path| path.display().to_string())
                                    .unwrap_or_else(|| self.text("llama-auto").to_string()),
                            )),
                    )
                    .child(button_with_handler(
                        theme,
                        self.text("choose"),
                        ButtonTone::Secondary,
                        true,
                        cx.listener(|this, _, _, cx| this.choose_llama_cli(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("clear"),
                        ButtonTone::Ghost,
                        self.app_state.llama_cli_path.is_some(),
                        cx.listener(|this, _, _, cx| this.clear_llama_cli(cx)),
                    )),
            );
        panel.into_any_element()
    }

    fn model_row(&mut self, theme: Theme, cx: &mut Context<Self>, package: ModelPackage, cloud_style: bool) -> AnyElement {
        let compatible = package.contract.role == ModelRole::LyricGenerator
            && package.contract.runtime_families.contains(&RuntimeFamily::LlamaCppGguf);
        let size = format_bytes(package.total_size_bytes());
        let license = package.license.identifier.clone();
        let is_active = self
            .app_state
            .active_local_model_path
            .as_ref()
            .map(|path| path.to_string_lossy().contains(&package.repository.replace('/', "--")))
            .unwrap_or(false);
        let package_for_download = package.clone();
        let package_for_select = package.clone();
        let package_for_cloud = package.clone();
        div()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(if is_active { theme.accent_primary } else { theme.border_default })
            .bg(theme.panel)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("icons/cpu.svg", theme.accent_primary, 15.0))
                    .child(body_text(theme, package.repository.clone()))
                    .when(is_active, |element| {
                        element.child(status_badge(theme, self.text("active"), theme.status_success))
                    })
                    .child(div().flex_1())
                    .child(caption_text(theme, format!("{} · {}", size, license))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(caption_text(
                        theme,
                        package.contract.capabilities.join(", "),
                    ))
                    .child(div().flex_1())
                    .child(button_with_handler(
                        theme,
                        self.text("download"),
                        ButtonTone::Secondary,
                        self.active_download.is_none(),
                        cx.listener(move |this, _, window, cx| {
                            this.start_download(package_for_download.clone(), window, cx)
                        }),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("use-for-lyrics"),
                        ButtonTone::Primary,
                        compatible,
                        cx.listener(move |this, _, _, cx| {
                            this.select_lyric_model(package_for_select.clone(), cx)
                        }),
                    ))
                    .when(cloud_style || package.contract.runtime_families.contains(&RuntimeFamily::OpenAiCompatibleApi), |element| {
                        element.child(button_with_handler(
                            theme,
                            self.text("use-cloud"),
                            ButtonTone::Ghost,
                            true,
                            cx.listener(move |this, _, _, cx| {
                                this.use_hugging_face_cloud_model(package_for_cloud.clone(), cx)
                            }),
                        ))
                    }),
            )
            .into_any_element()
    }

    fn cloud_api_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let cloud_enabled = self.settings.lyric_engine.cloud.enabled;
        let mut panel = div().flex().flex_col().gap_4().max_w(px(720.0));
        panel = panel.child(body_text(theme, self.text("cloud-privacy")));
        let mut presets = div().flex().gap_2().flex_wrap();
        for preset in CloudProviderPreset::ordered().iter().copied() {
            presets = presets.child(chip_with_handler(
                theme,
                preset.label(),
                self.settings.lyric_engine.cloud.provider_preset == preset,
                cx.listener(move |this, _, _, cx| this.set_cloud_provider(preset, cx)),
            ));
        }
        panel = panel
            .child(label_text(theme, self.text("cloud-provider")))
            .child(presets)
            .child(label_text(theme, self.text("cloud-endpoint")))
            .child(self.cloud_endpoint_input.clone())
            .child(label_text(theme, self.text("cloud-model")))
            .child(self.cloud_model_input.clone())
            .child(label_text(theme, self.text("cloud-api-key")))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .child(div().flex_1().child(self.cloud_api_key_input.clone()))
                    .child(
                        div()
                            .id("toggle-key-visibility")
                            .h(px(32.0))
                            .w(px(32.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(theme.border_default)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_api_key_visible(cx)))
                            .child(icon(
                                if self.cloud_api_key_input.read(cx).masked() {
                                    "icons/eye.svg"
                                } else {
                                    "icons/eye-off.svg"
                                },
                                theme.text_secondary,
                                15.0,
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("keychain-toggle")
                            .h(px(18.0))
                            .w(px(18.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(theme.border_default)
                            .bg(if self.settings.lyric_engine.cloud.store_key_in_keychain {
                                theme.accent_primary
                            } else {
                                theme.panel
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_keychain_storage(cx))),
                    )
                    .child(caption_text(theme, self.text("store-key-keychain"))),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button_with_handler(
                        theme,
                        if cloud_enabled { self.text("disable-cloud") } else { self.text("enable-cloud") },
                        if cloud_enabled { ButtonTone::Danger } else { ButtonTone::Primary },
                        true,
                        cx.listener(move |this, _, _, cx| this.save_cloud_settings(!cloud_enabled, cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("test-connection"),
                        ButtonTone::Secondary,
                        !self.cloud_test_running,
                        cx.listener(|this, _, window, cx| this.start_cloud_connection_test(window, cx)),
                    )),
            );
        panel = panel
            .child(section_title(theme, self.text("cloud-model-discovery")))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .child(div().flex_1().child(self.cloud_model_search_input.clone()))
                    .child(button_with_handler(
                        theme,
                        self.text("search"),
                        ButtonTone::Secondary,
                        !self.search_running,
                        cx.listener(|this, _, window, cx| this.start_model_search(window, cx, true)),
                    )),
            );
        for package in self.cloud_search_results.clone() {
            panel = panel.child(self.model_row(theme, cx, package, true));
        }
        panel.into_any_element()
    }
}
