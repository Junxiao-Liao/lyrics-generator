use crate::app_view::{stage_name, AppView, LyricsGeneratorApp, ToastKind};
use crate::theme::Theme;
use crate::ui_controls::{body_text, button_with_handler, caption_text, icon, ButtonTone};
use gpui::{div, prelude::*, px, AnyElement, Context, SharedString};

impl LyricsGeneratorApp {
    pub(crate) fn top_bar(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let project_name = self
            .project_path
            .as_ref()
            .and_then(|path| path.file_name().map(|name| name.to_string_lossy().to_string()))
            .or_else(|| self.project.as_ref().map(|project| format!("{}.lyricproj", project.name)))
            .unwrap_or_else(|| self.text("no-project-title").to_string());
        let dirty = if self.project_dirty { " •" } else { "" };
        let activity_text = if self.job_running {
            format!(
                "{} {:.0}%",
                self.job_stage.as_ref().map(stage_name).unwrap_or(self.text("status-running")),
                self.progress * 100.0
            )
        } else if let Some(snapshot) = &self.download_snapshot {
            if self.active_download.is_some() {
                format!("download {:.0}%", download_progress(snapshot) * 100.0)
            } else {
                self.text("status-idle").to_string()
            }
        } else {
            self.text("status-idle").to_string()
        };
        div()
            .h(px(44.0))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .px_4()
            .bg(theme.panel)
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(icon("icons/app-icon.svg", theme.text_primary, 22.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.text("app-title")),
                    )
                    .child(self.navigation(theme, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("project-menu-button")
                            .h(px(28.0))
                            .px_3()
                            .flex()
                            .items_center()
                            .rounded_full()
                            .border_1()
                            .border_color(theme.border_default)
                            .bg(theme.elevated)
                            .text_color(theme.text_secondary)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.project_menu_open = !this.project_menu_open;
                                cx.notify();
                            }))
                            .child(format!("{}{}", project_name, dirty)),
                    )
                    .child(
                        div()
                            .id("activity-button")
                            .h(px(28.0))
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded_full()
                            .border_1()
                            .border_color(theme.border_default)
                            .bg(if self.job_running || self.active_download.is_some() { theme.accent_subtle } else { theme.panel })
                            .text_color(theme.text_secondary)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.activity_popover_open = !this.activity_popover_open;
                                cx.notify();
                            }))
                            .child(icon("icons/activity.svg", if self.job_running { theme.accent_primary } else { theme.status_success }, 14.0))
                            .child(activity_text),
                    ),
            )
            .into_any_element()
    }

    fn navigation(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(px(8.0))
            .bg(theme.canvas)
            .child(self.navigation_item(theme, AppView::Studio, self.text("studio"), "icons/music-wave.svg", cx))
            .child(self.navigation_item(theme, AppView::Models, self.text("models"), "icons/cpu.svg", cx))
            .child(self.navigation_item(theme, AppView::Settings, self.text("settings"), "icons/sliders.svg", cx))
            .into_any_element()
    }

    fn navigation_item(
        &mut self,
        theme: Theme,
        view: AppView,
        label: &'static str,
        icon_path: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.active_view == view;
        div()
            .id(gpui::SharedString::from(format!("nav-{}", label)))
            .h(px(28.0))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(6.0))
            .bg(if selected { theme.accent_subtle } else { theme.canvas })
            .text_color(if selected { theme.text_primary } else { theme.text_secondary })
            .text_size(px(12.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.active_view = view;
                cx.notify();
            }))
            .child(icon(icon_path, if selected { theme.accent_primary } else { theme.text_muted }, 14.0))
            .child(label)
            .into_any_element()
    }

    pub(crate) fn overlay_elements(&mut self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut elements = Vec::new();
        if self.project_menu_open {
            elements.push(self.project_menu(theme, cx));
        }
        if self.activity_popover_open {
            elements.push(self.activity_popover(theme, cx));
        }
        let now = std::time::Instant::now();
        self.toasts.retain(|toast| now.duration_since(toast.created_at).as_secs() < 4);
        if !self.toasts.is_empty() {
            let mut list = div()
                .absolute()
                .right(px(16.0))
                .bottom(px(16.0))
                .w(px(360.0))
                .flex()
                .flex_col()
                .gap_2();
            for toast in &self.toasts {
                let color = match toast.kind {
                    ToastKind::Info => theme.accent_primary,
                    ToastKind::Success => theme.status_success,
                    ToastKind::Warning => theme.status_warning,
                    ToastKind::Error => theme.status_error,
                };
                list = list.child(
                    div()
                        .p_3()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(color)
                        .bg(theme.panel)
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(icon(match toast.kind {
                            ToastKind::Info => "icons/activity.svg",
                            ToastKind::Success => "icons/check-circle.svg",
                            ToastKind::Warning => "icons/alert-triangle.svg",
                            ToastKind::Error => "icons/x-circle.svg",
                        }, color, 15.0))
                        .child(body_text(theme, toast.message.clone())),
                );
            }
            elements.push(list.into_any_element());
        }
        elements
    }

    fn project_menu(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut menu = div()
            .absolute()
            .right(px(120.0))
            .top(px(48.0))
            .w(px(280.0))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border_default)
            .bg(theme.panel);
        menu = menu
            .child(menu_action(theme, self.text("import-audio"), cx.listener(|this, _, _, cx| {
                this.project_menu_open = false;
                this.import_audio(cx);
            })))
            .child(menu_action(theme, self.text("open-project"), cx.listener(|this, _, _, cx| {
                this.project_menu_open = false;
                this.open_project_dialog(cx);
            })))
            .child(menu_action(theme, self.text("save-project"), cx.listener(|this, _, _, cx| {
                this.project_menu_open = false;
                this.save_current_project(cx);
            })))
            .child(menu_action(theme, self.text("save-project-as"), cx.listener(|this, _, _, cx| {
                this.project_menu_open = false;
                this.save_project_as(cx);
            })));
        for path in self.app_state.recent_projects.clone().into_iter().take(5) {
            let label = path.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string());
            menu = menu.child(menu_action(theme, format!("{}: {}", self.text("recent"), label), cx.listener(move |this, _, _, cx| {
                this.project_menu_open = false;
                if this.confirm_discarding_unsaved_changes() {
                    this.open_project_path(path.clone(), cx);
                }
            })));
        }
        menu.into_any_element()
    }

    fn activity_popover(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut panel = div()
            .absolute()
            .right(px(16.0))
            .top(px(48.0))
            .w(px(360.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border_default)
            .bg(theme.panel);
        if self.job_running {
            panel = panel
                .child(body_text(theme, format!("{} {:.0}%", self.job_stage.as_ref().map(stage_name).unwrap_or(self.text("status-running")), self.progress * 100.0)))
                .child(progress_bar(theme, self.progress));
        } else {
            panel = panel.child(caption_text(theme, self.text("no-active-pipeline")));
        }
        if let Some(snapshot) = self.download_snapshot.clone() {
            panel = panel
                .child(body_text(theme, format!("{} / {} · {}", format_bytes(snapshot.downloaded_bytes), format_bytes(snapshot.total_bytes), snapshot.current_file)))
                .child(progress_bar(theme, download_progress(&snapshot)));
            if self.active_download.is_some() {
                panel = panel.child(button_with_handler(theme, self.text("cancel"), ButtonTone::Secondary, true, cx.listener(|this, _, _, cx| this.cancel_download(cx))));
            }
        }
        panel.into_any_element()
    }
}

fn menu_action(
    theme: Theme,
    label: impl Into<SharedString>,
    handler: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl gpui::IntoElement {
    let label: SharedString = label.into();
    div()
        .id(gpui::SharedString::from(format!("menu-{}", label)))
        .h(px(30.0))
        .px_2()
        .flex()
        .items_center()
        .rounded(px(6.0))
        .text_color(theme.text_secondary)
        .text_size(px(12.0))
        .cursor_pointer()
        .hover(|style| style.bg(theme.elevated).text_color(theme.text_primary))
        .on_click(handler)
        .child(label)
}

pub(crate) fn progress_bar(theme: Theme, progress: f32) -> impl gpui::IntoElement {
    div()
        .h(px(6.0))
        .w_full()
        .rounded_full()
        .bg(theme.elevated)
        .child(
            div()
                .h_full()
                .w(gpui::relative(progress.clamp(0.0, 1.0)))
                .rounded_full()
                .bg(theme.accent_primary),
        )
}

pub(crate) fn download_progress(snapshot: &lyrics_model_hub::download::DownloadSnapshot) -> f32 {
    if snapshot.total_bytes == 0 {
        0.0
    } else {
        snapshot.downloaded_bytes as f32 / snapshot.total_bytes as f32
    }
}

pub(crate) use crate::app_view::format_bytes;
