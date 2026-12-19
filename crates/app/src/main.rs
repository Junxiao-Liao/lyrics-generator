#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_shell_helpers;
mod app_view;
mod embedded_assets;
mod models_view;
mod settings_view;
mod text_input;
mod theme;
mod ui_controls;
mod workspace;

use app_view::{
    AddSongs, ApplicationTextInputs, CancelBatch, GenerateAllLyrics, LyricsGeneratorApp,
    RedoLyricChange, ShowModelsApi, ShowSettings, ShowWorkspace, UndoLyricChange,
};
use embedded_assets::EmbeddedAssets;
use gpui::{px, size, App, AppContext, Bounds, Focusable, TaskExt, WindowBounds, WindowOptions};
use lyrics_storage::app_paths::AppPaths;
use lyrics_storage::application_log::install_panic_log_hook;
use text_input::{bind_text_input_keys, key_binding};

fn main() {
    if let Ok(paths) = AppPaths::resolve() {
        let _ = paths.ensure_directories();
        install_panic_log_hook(paths);
    }
    prefer_x11_when_wsl_wayland_is_incompatible();
    gpui_platform::application()
        .with_assets(EmbeddedAssets)
        .run(|cx: &mut App| {
            bind_text_input_keys(cx);
            cx.bind_keys([
                key_binding("secondary-1", ShowWorkspace, Some("LyricsGeneratorApp"), cx),
                key_binding("secondary-2", ShowModelsApi, Some("LyricsGeneratorApp"), cx),
                key_binding("secondary-3", ShowSettings, Some("LyricsGeneratorApp"), cx),
                key_binding("secondary-i", AddSongs, Some("LyricsGeneratorApp"), cx),
                key_binding(
                    "secondary-g",
                    GenerateAllLyrics,
                    Some("LyricsGeneratorApp"),
                    cx,
                ),
                key_binding(
                    "secondary-shift-c",
                    CancelBatch,
                    Some("LyricsGeneratorApp"),
                    cx,
                ),
                key_binding(
                    "secondary-z",
                    UndoLyricChange,
                    Some("LyricsGeneratorApp"),
                    cx,
                ),
                key_binding(
                    "secondary-shift-z",
                    RedoLyricChange,
                    Some("LyricsGeneratorApp"),
                    cx,
                ),
            ]);
            let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
            let opening_window = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(900.0), px(600.0))),
                    app_id: Some("dev.lyrics-generator.app".to_string()),
                    focus: true,
                    ..Default::default()
                },
                |_window, cx| {
                    let text_inputs = ApplicationTextInputs {
                        api_endpoint_input: cx.new(|cx| text_input::TextInput::new(cx, "", "")),
                        api_key_input: cx.new(|cx| text_input::TextInput::new_masked(cx, "", "")),
                        model_id_input: cx.new(|cx| text_input::TextInput::new(cx, "", "")),
                        model_filter_input: cx.new(|cx| text_input::TextInput::new(cx, "", "")),
                        request_timeout_input: cx.new(|cx| text_input::TextInput::new(cx, "", "")),
                        refinement_input: cx.new(|cx| text_input::TextInput::new(cx, "", "")),
                        song_reference_lyrics_input: cx
                            .new(|cx| text_input::TextInput::new_multiline(cx, "", "")),
                        lyric_edit_input: cx.new(|cx| text_input::TextInput::new(cx, "", "")),
                        lyric_timestamp_input: cx.new(|cx| text_input::TextInput::new(cx, "", "")),
                        custom_offset_input: cx.new(|cx| text_input::TextInput::new(cx, "", "")),
                        output_directory_input: cx.new(|cx| text_input::TextInput::new(cx, "", "")),
                        output_file_name_pattern_input: cx
                            .new(|cx| text_input::TextInput::new(cx, "", "")),
                    };
                    cx.new(|cx| LyricsGeneratorApp::new(cx, text_inputs))
                },
            );
            cx.spawn(async move |cx| {
                let window = opening_window.await?;
                cx.update(|cx| {
                    window.update(cx, |app, window, cx| {
                        cx.observe_window_appearance(window, |app, window, cx| {
                            app.apply_input_theme_for_appearance(window.appearance(), cx);
                        })
                        .detach();
                        window.focus(&app.focus_handle(cx), cx);
                        cx.activate(true);
                    })?;
                    anyhow::Ok(())
                })
            })
            .detach_and_log_err(cx);
        });
}

fn prefer_x11_when_wsl_wayland_is_incompatible() {
    #[cfg(target_os = "linux")]
    {
        let running_under_wsl = std::env::var_os("WSL_DISTRO_NAME").is_some()
            || std::fs::read_to_string("/proc/version")
                .map(|version| version.to_ascii_lowercase().contains("microsoft"))
                .unwrap_or(false);
        let x11_available = std::env::var_os("DISPLAY").is_some_and(|display| !display.is_empty());
        if running_under_wsl && x11_available {
            std::env::remove_var("WAYLAND_DISPLAY");
        }
    }
}
