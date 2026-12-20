pub mod adjust_step;
pub mod export_step;
pub mod generate_step;
pub mod import_step;

use crate::app_view::LyricsGeneratorApp;
use crate::theme::Theme;
use crate::ui_controls::caption_text;
use gpui::{div, prelude::*, px, AnyElement, App, ClickEvent, Context, SharedString, Window};
use lyrics_core::song_queue::SongQueueStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceStep {
    Import,
    Generate,
    Adjust,
    Export,
}

impl LyricsGeneratorApp {
    pub(crate) fn workspace_view(
        &mut self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = match self.workspace_step {
            WorkspaceStep::Import => self.import_step_view(theme, cx),
            WorkspaceStep::Generate => {
                self.generate_step_view(theme, window.viewport_size().width <= px(900.0), cx)
            }
            WorkspaceStep::Adjust => self.adjust_step_view(theme, cx),
            WorkspaceStep::Export => self.export_step_view(theme, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.workspace_stepper(theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex_shrink(1.0)
                    .overflow_hidden()
                    .child(content),
            )
            .into_any_element()
    }

    fn workspace_stepper(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let song_count = self.songs.len();
        let lyrics_count = self
            .songs
            .iter()
            .filter(|song| song.editable_lyrics().is_some())
            .count();
        let active_count = self
            .songs
            .iter()
            .filter(|song| {
                matches!(
                    song.status,
                    SongQueueStatus::PreparingAudio
                        | SongQueueStatus::WaitingForModel
                        | SongQueueStatus::Thinking
                        | SongQueueStatus::StreamingLyrics
                )
            })
            .count();
        let export_selection_count = self
            .songs
            .iter()
            .filter(|song| {
                self.export_selected_song_ids.contains(&song.id) && song.editable_lyrics().is_some()
            })
            .count();
        let steps = [
            (
                WorkspaceStep::Import,
                self.text("step-import"),
                song_count.to_string(),
                true,
            ),
            (
                WorkspaceStep::Generate,
                self.text("step-generate"),
                if song_count == 0 {
                    "0".to_string()
                } else {
                    format!("{active_count}/{song_count}")
                },
                song_count > 0,
            ),
            (
                WorkspaceStep::Adjust,
                self.text("step-adjust"),
                lyrics_count.to_string(),
                lyrics_count > 0,
            ),
            (
                WorkspaceStep::Export,
                self.text("step-export"),
                format!("{export_selection_count}/{lyrics_count}"),
                lyrics_count > 0,
            ),
        ];
        div()
            .h(px(theme.scaled_bar_height(48.0)))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .border_b_1()
            .border_color(theme.border_subtle)
            .bg(theme.panel)
            .children(steps.into_iter().enumerate().map(
                |(index, (step, label, badge, unlocked))| {
                    let selected = self.workspace_step == step;
                    workspace_step_chip(
                        theme,
                        index + 1,
                        label,
                        badge,
                        selected,
                        unlocked,
                        cx.listener(move |this, _, _, cx| {
                            if unlocked {
                                this.workspace_step = step;
                                cx.notify();
                            }
                        }),
                    )
                },
            ))
            .child(div().flex_1())
            .child(caption_text(theme, self.text("workspace-stepper-hint")))
            .into_any_element()
    }

    pub(crate) fn go_to_workspace_step(&mut self, step: WorkspaceStep, cx: &mut Context<Self>) {
        let unlocked = match step {
            WorkspaceStep::Import => true,
            WorkspaceStep::Generate => !self.songs.is_empty(),
            WorkspaceStep::Adjust | WorkspaceStep::Export => self
                .songs
                .iter()
                .any(|song| song.editable_lyrics().is_some()),
        };
        if unlocked {
            self.workspace_step = step;
        }
        cx.notify();
    }
}

fn workspace_step_chip(
    theme: Theme,
    number: usize,
    label: &'static str,
    badge: String,
    selected: bool,
    unlocked: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    div()
        .id(SharedString::from(format!("workspace-step-{number}")))
        .h(px(theme.scaled_control_height(32.0)))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .rounded_full()
        .border_1()
        .border_color(if selected {
            theme.accent_primary
        } else {
            theme.border_default
        })
        .bg(if selected {
            theme.accent_subtle
        } else {
            theme.panel
        })
        .text_color(if unlocked {
            if selected {
                theme.accent_primary
            } else {
                theme.text_primary
            }
        } else {
            theme.text_muted
        })
        .text_size(px(theme.scaled_font_size(12.0)))
        .cursor(if unlocked {
            gpui::CursorStyle::PointingHand
        } else {
            gpui::CursorStyle::Arrow
        })
        .when(unlocked, |element| {
            element
                .hover(|style| style.bg(theme.elevated))
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    handler(event, window, cx);
                })
        })
        .child(
            div()
                .w(px(theme.scaled_control_height(18.0)))
                .h(px(theme.scaled_control_height(18.0)))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if selected {
                    theme.accent_primary
                } else {
                    theme.elevated
                })
                .text_color(if selected {
                    theme.accent_ink
                } else {
                    theme.text_secondary
                })
                .text_size(px(theme.scaled_font_size(10.0)))
                .child(number.to_string()),
        )
        .child(label)
        .child(caption_text(theme, badge))
        .into_any_element()
}

pub(crate) fn song_display_name(song: &lyrics_core::song_queue::SongQueueItem) -> String {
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

pub(crate) fn active_batch_phase_key(
    songs: &[lyrics_core::song_queue::SongQueueItem],
) -> &'static str {
    if songs
        .iter()
        .any(|song| matches!(song.status, SongQueueStatus::Exporting))
    {
        "exporting"
    } else if songs
        .iter()
        .any(|song| matches!(song.status, SongQueueStatus::StreamingLyrics))
    {
        "streaming-lyrics"
    } else if songs
        .iter()
        .any(|song| matches!(song.status, SongQueueStatus::Thinking))
    {
        "thinking"
    } else if songs
        .iter()
        .any(|song| matches!(song.status, SongQueueStatus::WaitingForModel))
    {
        "waiting-for-model"
    } else if songs
        .iter()
        .any(|song| matches!(song.status, SongQueueStatus::PreparingAudio))
    {
        "preparing-audio"
    } else {
        "queued"
    }
}

pub(crate) fn queue_status_label(
    app: &LyricsGeneratorApp,
    status: &SongQueueStatus,
) -> &'static str {
    match status {
        SongQueueStatus::Queued => app.text("queued"),
        SongQueueStatus::PreparingAudio => app.text("preparing-audio"),
        SongQueueStatus::WaitingForModel => app.text("waiting-for-model"),
        SongQueueStatus::Thinking => app.text("thinking"),
        SongQueueStatus::StreamingLyrics => app.text("streaming-lyrics"),
        SongQueueStatus::RefiningLyrics => app.text("refining-lyrics"),
        SongQueueStatus::ReadyForReview => app.text("ready-for-review"),
        SongQueueStatus::Exporting => app.text("exporting"),
        SongQueueStatus::Exported => app.text("exported"),
        SongQueueStatus::Failed(_) => app.text("failed"),
        SongQueueStatus::Cancelled => app.text("stopped"),
    }
}
