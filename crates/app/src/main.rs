mod app_shell_helpers;
mod app_view;
mod embedded_assets;
mod models_view;
mod settings_view;
mod studio_view;
mod text_input;
mod theme;
mod ui_controls;

use app_view::{
    GenerateSong, ImportAudio, LyricsGeneratorApp, MoveFocusNext, MoveFocusPrevious, OpenProject,
    RedoProjectChange, SaveProject, ShowModels, ShowSettings, ShowStudio, UndoProjectChange,
};
use embedded_assets::EmbeddedAssets;
use gpui::{px, size, App, AppContext, Application, Bounds, KeyBinding, WindowBounds, WindowOptions};
use text_input::bind_text_input_keys;

fn main() {
    Application::new().with_assets(EmbeddedAssets).run(|cx: &mut App| {
        bind_text_input_keys(cx);
        cx.bind_keys([
            KeyBinding::new("secondary-1", ShowStudio, Some("LyricsGeneratorApp")),
            KeyBinding::new("secondary-2", ShowModels, Some("LyricsGeneratorApp")),
            KeyBinding::new("secondary-3", ShowSettings, Some("LyricsGeneratorApp")),
            KeyBinding::new("secondary-o", OpenProject, Some("LyricsGeneratorApp")),
            KeyBinding::new("secondary-i", ImportAudio, Some("LyricsGeneratorApp")),
            KeyBinding::new("secondary-s", SaveProject, Some("LyricsGeneratorApp")),
            KeyBinding::new("secondary-g", GenerateSong, Some("LyricsGeneratorApp")),
            KeyBinding::new("secondary-z", UndoProjectChange, Some("LyricsGeneratorApp")),
            KeyBinding::new("secondary-shift-z", RedoProjectChange, Some("LyricsGeneratorApp")),
            KeyBinding::new("tab", MoveFocusNext, Some("LyricsGeneratorApp")),
            KeyBinding::new("shift-tab", MoveFocusPrevious, Some("LyricsGeneratorApp")),
        ]);
        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                let theme_input = cx.new(|cx| {
                    text_input::TextInput::new(cx, "", "Theme, mood, or story for the song")
                });
                let lyric_edit_input =
                    cx.new(|cx| text_input::TextInput::new(cx, "", "Select a lyric line"));
                let model_search_input = cx.new(|cx| {
                    text_input::TextInput::new(cx, "", "Search Hugging Face models")
                });
                let cloud_endpoint_input = cx.new(|cx| {
                    text_input::TextInput::new(cx, "", "OpenAI-compatible API base URL")
                });
                let cloud_model_input = cx.new(|cx| {
                    text_input::TextInput::new(cx, "", "organization/model or provider model")
                });
                let cloud_api_key_input = cx.new(|cx| {
                    text_input::TextInput::new_masked(cx, "", "API key or provider environment variable")
                });
                let cloud_model_search_input = cx.new(|cx| {
                    text_input::TextInput::new(cx, "", "Search cloud-capable models")
                });
                let app = cx.new(|cx| {
                    LyricsGeneratorApp::new(
                        cx,
                        theme_input,
                        lyric_edit_input,
                        model_search_input,
                        cloud_endpoint_input,
                        cloud_model_input,
                        cloud_api_key_input,
                        cloud_model_search_input,
                    )
                });
                let weak_app = app.downgrade();
                window.on_window_should_close(cx, move |_window, cx| {
                    weak_app
                        .update(cx, |app, _cx| app.confirm_close())
                        .unwrap_or(true)
                });
                app
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
