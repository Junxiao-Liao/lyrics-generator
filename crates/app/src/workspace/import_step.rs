use crate::app_view::{format_duration_milliseconds, LyricsGeneratorApp};
use crate::theme::Theme;
use crate::ui_controls::{
    body_text, button_with_handler, caption_text, section_title, status_badge,
    truncate_middle_for_width, ButtonTone,
};
use crate::workspace::{song_display_name, WorkspaceStep};
use gpui::{div, prelude::*, px, AnyElement, Context, ExternalPaths};

impl LyricsGeneratorApp {
    pub(crate) fn import_step_view(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let compact = !self.songs.is_empty();
        let rows = self
            .songs
            .iter()
            .map(|song| {
                let song_id = song.id;
                let mut detail = format!(
                    "{} · {}",
                    song.metadata.format.label(),
                    song.metadata
                        .duration_milliseconds
                        .map(format_duration_milliseconds)
                        .unwrap_or_else(|| self.text("unknown").to_string())
                );
                if song.existing_embedded_lyrics.is_some() {
                    detail.push_str(&format!(" · {}", self.text("has-tags")));
                }
                div()
                    .id(format!("import-song-row-{song_id}"))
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
                            .child(body_text(
                                theme,
                                truncate_middle_for_width(&song_display_name(song), 52),
                            ))
                            .child(caption_text(theme, detail)),
                    )
                    .children(song.existing_embedded_lyrics.is_some().then(|| {
                        status_badge(theme, self.text("existing-lyrics"), theme.accent_primary)
                            .into_any_element()
                    }))
                    .child(button_with_handler(
                        theme,
                        self.text("remove"),
                        ButtonTone::Ghost,
                        true,
                        cx.listener(move |this, _, _, cx| this.remove_song(song_id, cx)),
                    ))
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
                    .id("import-content-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("import-dropzone")
                            .m_4()
                            .min_h(px(theme.scaled_control_height(if compact {
                                132.0
                            } else {
                                280.0
                            })))
                            .flex_shrink(0.0)
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(theme.scaled_control_height(12.0)))
                            .px(px(theme.scaled_control_height(18.0)))
                            .py(px(theme.scaled_control_height(16.0)))
                            .rounded(px(12.0))
                            .border_2()
                            .border_color(theme.border_default)
                            .bg(theme.panel)
                            .cursor_pointer()
                            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                                style
                                    .border_color(theme.accent_primary)
                                    .bg(theme.accent_subtle)
                            })
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                                this.add_dropped_paths(paths.paths().to_vec(), cx);
                            }))
                            .on_click(cx.listener(|this, _, _, cx| this.open_file_picker(cx)))
                            .child(section_title(theme, self.text("drop-songs-here")))
                            .child(caption_text(
                                theme,
                                "MP3 · FLAC · WAV · M4A · OGG · OPUS · AAC · AIFF",
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .justify_center()
                                    .gap_2()
                                    .child(button_with_handler(
                                        theme,
                                        self.text("add-songs"),
                                        ButtonTone::Primary,
                                        true,
                                        cx.listener(|this, _, _, cx| this.open_file_picker(cx)),
                                    ))
                                    .child(button_with_handler(
                                        theme,
                                        self.text("add-folder"),
                                        ButtonTone::Secondary,
                                        true,
                                        cx.listener(|this, _, _, cx| this.open_folder_picker(cx)),
                                    ))
                                    .child(button_with_handler(
                                        theme,
                                        self.text("clear-queue"),
                                        ButtonTone::Ghost,
                                        compact,
                                        cx.listener(|this, _, _, cx| this.clear_all_songs(cx)),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .px_4()
                            .pb_4()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .when(rows.is_empty(), |element| {
                                element.child(
                                    div().p_4().rounded(px(8.0)).bg(theme.panel).child(
                                        caption_text(theme, self.text("empty-workspace-body")),
                                    ),
                                )
                            })
                            .children(rows),
                    ),
            )
            .child(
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
                        format!("{} {}", self.songs.len(), self.text("songs-ready-count")),
                    ))
                    .child(div().flex_1())
                    .child(button_with_handler(
                        theme,
                        self.text("next-generate"),
                        ButtonTone::Primary,
                        !self.songs.is_empty(),
                        cx.listener(|this, _, _, cx| {
                            this.go_to_workspace_step(WorkspaceStep::Generate, cx)
                        }),
                    )),
            )
            .into_any_element()
    }
}
