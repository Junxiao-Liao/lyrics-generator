use crate::app_view::{format_bytes, LyricsGeneratorApp};
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, chip_with_handler, icon, label_text,
    section_title, status_badge, view_title, ButtonTone,
};
use gpui::{div, prelude::*, px, AnyElement, Context};
use lyrics_project::localization::UiLanguage;
use lyrics_project::paths::{directory_size, StorageMode};
use lyrics_project::settings::effective_models_directory;
use lyrics_project::settings::{BackendPreference, FontScalePreference, ThemePreference};

impl LyricsGeneratorApp {
    pub(crate) fn settings_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_6()
            .flex()
            .flex_col()
            .gap_6()
            .child(view_title(theme, self.text("settings")))
            .child(self.appearance_panel(theme, cx))
            .child(self.runtime_panel(theme, cx))
            .child(self.storage_panel(theme, cx))
            .into_any_element()
    }

    fn appearance_panel(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        panel(theme, self.text("appearance"))
            .child(label_text(theme, self.text("language")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(chip_with_handler(
                        theme,
                        "English",
                        matches!(self.settings.ui.language, UiLanguage::English),
                        cx.listener(|this, _, _, cx| this.set_ui_language(UiLanguage::English, cx)),
                    ))
                    .child(chip_with_handler(
                        theme,
                        "简体中文",
                        matches!(self.settings.ui.language, UiLanguage::SimplifiedChinese),
                        cx.listener(|this, _, _, cx| {
                            this.set_ui_language(UiLanguage::SimplifiedChinese, cx)
                        }),
                    )),
            )
            .child(label_text(theme, self.text("theme")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(chip_with_handler(
                        theme,
                        self.text("theme-system"),
                        matches!(self.settings.ui.theme, ThemePreference::System),
                        cx.listener(|this, _, _, cx| this.set_theme_preference(ThemePreference::System, cx)),
                    ))
                    .child(chip_with_handler(
                        theme,
                        self.text("theme-dark"),
                        matches!(self.settings.ui.theme, ThemePreference::Dark),
                        cx.listener(|this, _, _, cx| this.set_theme_preference(ThemePreference::Dark, cx)),
                    ))
                    .child(chip_with_handler(
                        theme,
                        self.text("theme-light"),
                        matches!(self.settings.ui.theme, ThemePreference::Light),
                        cx.listener(|this, _, _, cx| this.set_theme_preference(ThemePreference::Light, cx)),
                    )),
            )
            .child(label_text(theme, self.text("font-scale")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(chip_with_handler(
                        theme,
                        self.text("font-compact"),
                        matches!(self.settings.ui.font_scale, FontScalePreference::Compact),
                        cx.listener(|this, _, _, cx| this.set_font_scale(FontScalePreference::Compact, cx)),
                    ))
                    .child(chip_with_handler(
                        theme,
                        self.text("font-default"),
                        matches!(self.settings.ui.font_scale, FontScalePreference::Default),
                        cx.listener(|this, _, _, cx| this.set_font_scale(FontScalePreference::Default, cx)),
                    ))
                    .child(chip_with_handler(
                        theme,
                        self.text("font-large"),
                        matches!(self.settings.ui.font_scale, FontScalePreference::Large),
                        cx.listener(|this, _, _, cx| this.set_font_scale(FontScalePreference::Large, cx)),
                    )),
            )
            .into_any_element()
    }

    fn runtime_panel(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let backends = [
            (BackendPreference::Auto, self.text("backend-auto")),
            (BackendPreference::Cpu, "CPU"),
            (BackendPreference::Vulkan, "Vulkan"),
            (BackendPreference::Metal, "Metal"),
            (BackendPreference::DirectX, "DirectX"),
        ];
        let mut chips = div().flex().gap_2().flex_wrap();
        for (backend, label) in backends {
            chips = chips.child(chip_with_handler(
                theme,
                label,
                self.settings.runtime.preferred_backend == backend,
                cx.listener(move |this, _, _, cx| this.set_backend_preference(backend, cx)),
            ));
        }
        panel(theme, self.text("runtime"))
            .child(label_text(theme, self.text("preferred-backend")))
            .child(chips)
            .child(caption_text(theme, self.text("backend-hint")))
            .into_any_element()
    }

    fn storage_panel(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mode_label = match self.paths.storage_mode {
            StorageMode::Installed => self.text("storage-standard"),
            StorageMode::Portable => self.text("storage-portable"),
        };
        let mode_color = match self.paths.storage_mode {
            StorageMode::Installed => theme.accent_primary,
            StorageMode::Portable => theme.creative_beat,
        };
        let rows = [
            (self.text("storage-config"), self.paths.config_dir.clone()),
            (self.text("storage-models"), effective_models_directory(&self.paths, &self.app_state)),
            (self.text("storage-cache"), self.paths.cache_dir.clone()),
            (self.text("storage-logs"), self.paths.logs_dir.clone()),
        ];
        let mut panel_element = panel(theme, self.text("storage-directories")).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(caption_text(theme, self.text("storage-mode")))
                .child(status_badge(theme, mode_label, mode_color)),
        );
        for (label, path) in rows {
            let size = format_bytes(directory_size(&path));
            let open_path = path.clone();
            let copy_path = path.clone();
            panel_element = panel_element.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .child(div().w(px(130.0)).child(label_text(theme, label)))
                    .child(
                        div()
                            .flex_1()
                            .child(caption_text(theme, format!("{} · {}", path.display(), size))),
                    )
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!("open-{}", label)))
                            .p_1()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_path(open_path.clone(), cx)
                            }))
                            .child(icon("icons/folder-open.svg", theme.text_secondary, 14.0)),
                    )
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!("copy-{}", label)))
                            .p_1()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy_path(copy_path.clone(), cx)
                            }))
                            .child(icon("icons/copy.svg", theme.text_secondary, 14.0)),
                    ),
            );
        }
        panel_element = panel_element
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button_with_handler(
                        theme,
                        self.text("choose-models-folder"),
                        ButtonTone::Secondary,
                        true,
                        cx.listener(|this, _, _, cx| this.choose_models_directory(cx)),
                    ))
                    .child(button_with_handler(
                        theme,
                        self.text("reset-models-folder"),
                        ButtonTone::Ghost,
                        self.app_state.models_directory.is_some(),
                        cx.listener(|this, _, _, cx| this.reset_models_directory(cx)),
                    )),
            );
        if let Some(legacy) = self.legacy_models_directory.clone() {
            panel_element = panel_element.child(
                div()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.status_warning)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(body_text(
                        theme,
                        format!("{}: {}", self.text("legacy-models-found"), legacy.display()),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button_with_handler(
                                theme,
                                self.text("move-to-new-location"),
                                ButtonTone::Primary,
                                true,
                                cx.listener(|this, _, _, cx| this.move_legacy_models_directory(cx)),
                            ))
                            .child(button_with_handler(
                                theme,
                                self.text("keep-using-legacy"),
                                ButtonTone::Secondary,
                                true,
                                cx.listener(|this, _, _, cx| this.use_legacy_models_directory(cx)),
                            )),
                    ),
            );
        }
        panel_element
            .child(section_title(theme, self.text("maintenance")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button_with_handler(
                        theme,
                        self.text("clear-working-cache"),
                        ButtonTone::Secondary,
                        true,
                        cx.listener(|this, _, _, cx| this.clear_working_cache(cx)),
                    )),
            )
            .child(
                div()
                    .mt_2()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.status_error)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(body_text(theme, self.text("remove-all-data")))
                    .child(caption_text(theme, self.text("remove-all-data-warning")))
                    .child(button_with_handler(
                        theme,
                        self.text("remove-all-data"),
                        ButtonTone::Danger,
                        true,
                        cx.listener(|this, _, _, cx| this.remove_all_local_data(cx)),
                    )),
            )
            .into_any_element()
    }
}

fn panel(theme: Theme, title: &'static str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(px(10.0))
        .border_1()
        .border_color(theme.border_default)
        .bg(theme.panel)
        .child(section_title(theme, title))
}
