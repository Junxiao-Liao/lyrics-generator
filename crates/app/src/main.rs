mod app_view;
mod text_input;

use app_view::LyricsGeneratorApp;
use gpui::{px, size, App, AppContext, Application, Bounds, WindowBounds, WindowOptions};
use text_input::bind_text_input_keys;

fn main() {
    Application::new().run(|cx: &mut App| {
        bind_text_input_keys(cx);
        let bounds = Bounds::centered(None, size(px(1180.0), px(780.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| {
                let theme_input = cx.new(|cx| text_input::TextInput::new(cx, "night light", "Theme"));
                let lyric_edit_input = cx.new(|cx| text_input::TextInput::new(cx, "", "Select a lyric line"));
                let model_search_input = cx.new(|cx| text_input::TextInput::new(cx, "", "Search Hugging Face models"));
                let cloud_endpoint_input = cx.new(|cx| text_input::TextInput::new(cx, "https://router.huggingface.co/v1", "OpenAI-compatible API base URL"));
                let cloud_model_input = cx.new(|cx| text_input::TextInput::new(cx, "", "organization/model or provider model"));
                let cloud_api_key_input = cx.new(|cx| text_input::TextInput::new_masked(cx, "", "API key or use provider environment variable"));
                cx.new(|_| LyricsGeneratorApp::new(
                    theme_input,
                    lyric_edit_input,
                    model_search_input,
                    cloud_endpoint_input,
                    cloud_model_input,
                    cloud_api_key_input,
                ))
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
