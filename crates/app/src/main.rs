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
                cx.new(|_| LyricsGeneratorApp::new(theme_input, lyric_edit_input, model_search_input))
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
