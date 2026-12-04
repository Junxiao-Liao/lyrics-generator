use crate::app_shell_helpers::progress_bar;
use crate::app_view::{
    export_artifact_paths, lyric_line_syllable_count, syllable_fit_color, LyricsGeneratorApp,
};
use crate::theme::{with_alpha, Theme};
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, chip_with_handler, icon, label_text,
    monospace_caption, section_title, status_badge, view_title, ButtonTone,
};
use gpui::{div, prelude::*, px, AnyElement, Context, ExternalPaths};
use lyrics_core::lyrics::LyricLanguage;
use lyrics_core::music::SectionKind;
use lyrics_core::pipeline::RhythmDensity;

impl LyricsGeneratorApp {
    pub(crate) fn studio_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        if self.project.is_none() {
            return self.studio_empty_state(theme, cx);
        }
        div()
            .size_full()
            .flex()
            .child(self.song_brief_sidebar(theme, cx))
            .child(self.lyric_editor(theme, cx))
            .when(self.export_drawer_open, |element| {
                element.child(self.export_drawer(theme, cx))
            })
            .into_any_element()
    }

    fn studio_empty_state(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.import_dropped_audio(paths, cx);
            }))
            .child(
                div()
                    .w(px(480.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_4()
                    .p_8()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme.border_default)
                    .bg(theme.panel)
                    .child(icon("icons/file-audio.svg", theme.accent_primary, 40.0))
                    .child(view_title(theme, self.text("studio-empty-title")))
                    .child(body_text(theme, self.text("studio-empty-body")))
                    .child(button_with_handler(
                        theme,
                        self.text("import-audio"),
                        ButtonTone::Primary,
                        true,
                        cx.listener(|this, _, _, cx| this.import_audio(cx)),
                    ))
                    .child(caption_text(theme, self.text("studio-drop-hint"))),
            )
            .into_any_element()
    }

    fn song_brief_sidebar(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let language = self
            .project
            .as_ref()
            .map(|project| project.preferences.language.clone())
            .unwrap_or(LyricLanguage::English);
        let density = self
            .project
            .as_ref()
            .map(|project| project.preferences.density.clone())
            .unwrap_or(RhythmDensity::Balanced);
        let engine_summary = match self.settings.lyric_engine.mode {
            lyrics_project::settings::LyricEngineMode::Cloud => format!(
                "Cloud · {}",
                self.settings.lyric_engine.cloud.model
            ),
            lyrics_project::settings::LyricEngineMode::Local => self
                .app_state
                .active_local_model_path
                .as_ref()
                .and_then(|path| path.file_name().map(|name| name.to_string_lossy().to_string()))
                .map(|name| format!("Local · {}", name))
                .unwrap_or_else(|| self.text("engine-none").to_string()),
        };
        let generating = self.job_running;
        div()
            .w(px(290.0))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .bg(theme.panel)
            .border_r_1()
            .border_color(theme.border_subtle)
            .child(section_title(theme, self.text("song-brief")))
            .child(self.audio_file_summary(theme, cx))
            .child(button_with_handler(
                theme,
                self.text("replace-audio"),
                ButtonTone::Ghost,
                !generating,
                cx.listener(|this, _, _, cx| this.import_audio(cx)),
            ))
            .child(label_text(theme, self.text("creative-direction")))
            .child(label_text(theme, self.text("theme")))
            .child(self.theme_input.clone())
            .child(label_text(theme, self.text("language")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(chip_with_handler(
                        theme,
                        "English",
                        matches!(language, LyricLanguage::English),
                        cx.listener(|this, _, _, cx| this.set_lyric_language(LyricLanguage::English, cx)),
                    ))
                    .child(chip_with_handler(
                        theme,
                        "简体中文",
                        matches!(language, LyricLanguage::SimplifiedChinese),
                        cx.listener(|this, _, _, cx| {
                            this.set_lyric_language(LyricLanguage::SimplifiedChinese, cx)
                        }),
                    )),
            )
            .child(label_text(theme, self.text("density")))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(chip_with_handler(
                        theme,
                        self.text("density-sparse"),
                        matches!(density, RhythmDensity::Sparse),
                        cx.listener(|this, _, _, cx| this.set_density(RhythmDensity::Sparse, cx)),
                    ))
                    .child(chip_with_handler(
                        theme,
                        self.text("density-balanced"),
                        matches!(density, RhythmDensity::Balanced),
                        cx.listener(|this, _, _, cx| this.set_density(RhythmDensity::Balanced, cx)),
                    ))
                    .child(chip_with_handler(
                        theme,
                        self.text("density-dense"),
                        matches!(density, RhythmDensity::Dense),
                        cx.listener(|this, _, _, cx| this.set_density(RhythmDensity::Dense, cx)),
                    )),
            )
            .child(label_text(theme, self.text("lyric-engine")))
            .child(
                div()
                    .p_2()
                    .rounded(px(6.0))
                    .bg(theme.elevated)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("icons/cpu.svg", theme.accent_primary, 14.0))
                    .child(caption_text(theme, engine_summary)),
            )
            .child(
                div()
                    .id("change-in-models")
                    .text_size(px(11.0))
                    .text_color(theme.accent_primary)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_view = crate::app_view::AppView::Models;
                        cx.notify();
                    }))
                    .child(self.text("change-in-models")),
            )
            .child(
                div().flex_1()
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(button_with_handler(
                        theme,
                        if generating { self.text("status-running") } else { self.text("generate") },
                        ButtonTone::Primary,
                        !generating,
                        cx.listener(|this, _, window, cx| {
                            if this.project.is_some() {
                                this.start_generation(window, cx);
                            }
                        }),
                    ))
                    .when(generating, |element| element.child(progress_bar(theme, self.progress))),
            )
            .into_any_element()
    }

    fn lyric_editor(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let generated = self
            .project
            .as_ref()
            .and_then(|project| project.generated.clone());
        let mut container = div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.import_dropped_audio(paths, cx);
            }));
        let mut header = div()
            .h(px(40.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .px_4()
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("icons/music-wave.svg", theme.accent_primary, 15.0))
                    .child(section_title(theme, self.text("lyrics"))),
            );
        header = header.child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .id("undo-button")
                        .p_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .when(self.undo_stack.is_empty(), |element| element.opacity(0.4))
                        .on_click(cx.listener(|this, _, _, cx| this.undo_project_change(cx)))
                        .child(icon("icons/undo.svg", theme.text_secondary, 15.0)),
                )
                .child(
                    div()
                        .id("redo-button")
                        .p_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .when(self.redo_stack.is_empty(), |element| element.opacity(0.4))
                        .on_click(cx.listener(|this, _, _, cx| this.redo_project_change(cx)))
                        .child(icon("icons/redo.svg", theme.text_secondary, 15.0)),
                )
                .child(
                    div()
                        .id("export-drawer-toggle")
                        .h(px(26.0))
                        .px_2()
                        .ml_2()
                        .flex()
                        .items_center()
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(theme.border_default)
                        .text_size(px(11.0))
                        .text_color(theme.text_secondary)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.export_drawer_open = !this.export_drawer_open;
                            cx.notify();
                        }))
                        .child(self.text("export")),
                ),
        );
        container = container.child(header);
        let Some(generated) = generated else {
            return container
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_3()
                                .child(icon("icons/sparkles.svg", theme.creative_beat, 32.0))
                                .child(body_text(theme, self.text("lyrics-empty-hint"))),
                        ),
                )
                .into_any_element();
        };
        let language = generated.lyrics.language.clone();
        let editing_text = self.lyric_edit_input.read(cx).content();
        let selected = self.selected_line;
        let mut list = div()
            .id("lyric-lines-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_1();
        let mut last_section: Option<usize> = None;
        for (index, line) in generated.lyrics.lines.iter().enumerate() {
            if last_section != Some(line.section_index) {
                last_section = Some(line.section_index);
                let section_label = generated
                    .sections
                    .get(line.section_index)
                    .map(|section| {
                        format!(
                            "{}  {} – {}",
                            section_kind_label(&section.kind),
                            format_time(section.start_seconds),
                            format_time(section.end_seconds)
                        )
                    })
                    .unwrap_or_else(|| format!("Section {}", line.section_index + 1));
                list = list.child(
                    div()
                        .mt_2()
                        .mb_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(monospace_caption(theme, section_label.to_uppercase()))
                        .child(div().h(px(1.0)).flex_1().bg(theme.border_subtle)),
                );
            }
            list = list.child(self.lyric_line_row(theme, cx, index, line, &language, selected, &editing_text));
        }
        container.child(list).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn lyric_line_row(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        index: usize,
        line: &lyrics_core::lyrics::LyricLine,
        language: &LyricLanguage,
        selected: Option<usize>,
        editing_text: &str,
    ) -> AnyElement {
        let is_selected = selected == Some(index);
        let target_count = line.syllables.len();
        let display_text = if is_selected { editing_text.to_string() } else { line.text.clone() };
        let count = lyric_line_syllable_count(&display_text, language);
        let fit_color = syllable_fit_color(count, target_count, theme);
        let row_background = if is_selected { theme.selected } else { theme.canvas };
        let mut row = div()
            .id(("lyric-line", index))
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .rounded(px(6.0))
            .bg(row_background)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_line(index, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(monospace_caption(
                        theme,
                        format!("{:02}  {}", index + 1, format_time(line.start_seconds)),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(14.0))
                            .text_color(theme.text_primary)
                            .child(if is_selected {
                                String::new()
                            } else {
                                line.text.clone()
                            }),
                    )
                    .child(
                        div()
                            .px_1()
                            .rounded(px(4.0))
                            .text_size(px(10.0))
                            .text_color(fit_color)
                            .child(format!("{}/{}", count, target_count)),
                    )
                    .when(line.user_edited, |element| {
                        element.child(status_badge(theme, self.text("edited"), theme.creative_beat))
                    }),
            );
        if is_selected {
            row = row
                .child(self.lyric_edit_input.clone())
                .child(beat_ribbon(theme, line))
                .child(monospace_caption(theme, self.text("edit-hint")));
        }
        row.into_any_element()
    }


    fn audio_file_summary(&mut self, theme: Theme, _cx: &mut Context<Self>) -> AnyElement {
        let Some(project) = self.project.as_ref() else {
            return div().into_any_element();
        };
        let name = project
            .audio_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let duration = project
            .generated
            .as_ref()
            .and_then(|generated| generated.sections.iter().map(|section| section.end_seconds).reduce(f64::max))
            .map(format_time);
        div()
            .p_2()
            .rounded(px(6.0))
            .bg(theme.elevated)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("icons/file-audio.svg", theme.accent_primary, 14.0))
                    .child(caption_text(theme, name)),
            )
            .when_some(duration, |element, duration| {
                element.child(monospace_caption(theme, format!("{} {}", self.text("duration"), duration)))
            })
            .into_any_element()
    }

    fn validation_summary(&mut self, theme: Theme) -> AnyElement {
        let Some(generated) = self
            .project
            .as_ref()
            .and_then(|project| project.generated.as_ref())
        else {
            return div().into_any_element();
        };
        let total = generated.lyrics.lines.len();
        let issues = generated.validation_issues.len();
        let (color, label) = if issues == 0 {
            (theme.status_success, format!("{} {}/{} {}", self.text("validation"), total, total, self.text("passing")))
        } else {
            (theme.status_warning, format!("{} {} {}", self.text("validation"), issues, self.text("issues")))
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(icon("icons/check-circle.svg", color, 13.0))
            .child(caption_text(theme, label))
            .into_any_element()
    }

    fn export_drawer(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let stale = self.stale_render();
        let has_output = self.output.is_some();
        let artifacts = self
            .output
            .as_ref()
            .map(|output| export_artifact_paths(output, false))
            .unwrap_or_default();
        let mut artifact_list = div().flex().flex_col().gap_1();
        for path in artifacts {
            let exists = path.exists();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            artifact_list = artifact_list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(
                        if exists { "icons/check-circle.svg" } else { "icons/x-circle.svg" },
                        if exists { theme.status_success } else { theme.text_muted },
                        12.0,
                    ))
                    .child(caption_text(theme, name)),
            );
        }
        let last_export = self
            .app_state
            .last_export_directory
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| self.text("never-exported").to_string());
        div()
            .w(px(280.0))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(theme.panel)
            .border_l_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_title(theme, self.text("export")))
                    .child(
                        div()
                            .id("close-export-drawer")
                            .cursor_pointer()
                            .p_1()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.export_drawer_open = false;
                                cx.notify();
                            }))
                            .child(icon("icons/x.svg", theme.text_muted, 13.0)),
                    ),
            )
            .when(stale, |element| {
                element.child(
                    div()
                        .p_2()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(theme.status_warning)
                        .bg(with_alpha(theme.status_warning, 0.1))
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(icon("icons/alert-triangle.svg", theme.status_warning, 14.0))
                        .child(caption_text(theme, self.text("render-stale"))),
                )
            })
            .child(button_with_handler(
                theme,
                self.text("re-render"),
                ButtonTone::Secondary,
                has_output || self.project.as_ref().and_then(|project| project.generated.as_ref()).is_some(),
                cx.listener(|this, _, window, cx| this.start_rerender(window, cx)),
            ))
            .child(section_title(theme, self.text("artifacts")))
            .child(artifact_list)
            .child(self.validation_summary(theme))
            .child(button_with_handler(
                theme,
                self.text("export-to"),
                ButtonTone::Primary,
                has_output && !stale,
                cx.listener(|this, _, _, cx| this.export_output(false, cx)),
            ))
            .child(button_with_handler(
                theme,
                self.text("export-text-only"),
                ButtonTone::Secondary,
                has_output,
                cx.listener(|this, _, _, cx| this.export_output(true, cx)),
            ))
            .child(caption_text(theme, format!("{}: {}", self.text("last-export"), last_export)))
            .child(button_with_handler(
                theme,
                self.text("open-last-export"),
                ButtonTone::Ghost,
                self.app_state.last_export_directory.is_some(),
                cx.listener(|this, _, _, cx| {
                    if let Some(path) = this.app_state.last_export_directory.clone() {
                        this.open_path(path, cx);
                    }
                }),
            ))
            .child(button_with_handler(
                theme,
                self.text("open-working-render"),
                ButtonTone::Ghost,
                true,
                cx.listener(|this, _, _, cx| {
                    if let Some(project) = this.project.clone() {
                        this.open_path(this.paths.working_render_directory(project.id), cx);
                    }
                }),
            ))
            .into_any_element()
    }
}

fn beat_ribbon(theme: Theme, line: &lyrics_core::lyrics::LyricLine) -> AnyElement {
    let mut ribbon = div().flex().items_end().gap(px(2.0)).h(px(26.0));
    for syllable in &line.syllables {
        let width = (syllable.duration_seconds * 60.0).clamp(18.0, 96.0);
        ribbon = ribbon.child(
            div()
                .w(px(width as f32))
                .h_full()
                .flex()
                .flex_col()
                .justify_end()
                .gap(px(2.0))
                .child(
                    div()
                        .w_full()
                        .h(px(if syllable.strong_beat { 8.0 } else { 4.0 }))
                        .rounded_full()
                        .bg(if syllable.strong_beat { theme.creative_beat } else { theme.accent_primary }),
                )
                .child(
                    div()
                        .text_size(px(9.0))
                        .text_color(theme.text_muted)
                        .child(syllable.text.clone()),
                ),
        );
    }
    ribbon.into_any_element()
}

pub(crate) fn section_kind_label(kind: &SectionKind) -> &'static str {
    match kind {
        SectionKind::Intro => "Intro",
        SectionKind::Verse => "Verse",
        SectionKind::PreChorus => "Pre-Chorus",
        SectionKind::Chorus => "Chorus",
        SectionKind::Bridge => "Bridge",
        SectionKind::Instrumental => "Instrumental",
        SectionKind::Outro => "Outro",
        SectionKind::Unknown => "Section",
    }
}

pub(crate) fn format_time(seconds: f64) -> String {
    let minutes = (seconds / 60.0).floor() as u64;
    let remaining = seconds - minutes as f64 * 60.0;
    format!("{}:{:04.1}", minutes, remaining)
}
