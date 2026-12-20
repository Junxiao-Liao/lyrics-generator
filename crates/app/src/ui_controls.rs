use crate::theme::{with_alpha, Theme};
use gpui::{div, prelude::*, px, App, ClickEvent, CursorStyle, SharedString, Window};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonTone {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

pub fn button_with_handler(
    theme: Theme,
    label_text: impl Into<SharedString>,
    tone: ButtonTone,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = label_text.into();
    button_with_id(theme, label.clone(), label, tone, enabled, handler)
}

pub fn button_with_id(
    theme: Theme,
    id: SharedString,
    label: SharedString,
    tone: ButtonTone,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (background, hover_background, border, text) = match tone {
        ButtonTone::Primary => (
            theme.accent_primary,
            theme.accent_hover,
            theme.accent_primary,
            theme.accent_ink,
        ),
        ButtonTone::Secondary => (
            theme.elevated,
            theme.selected,
            theme.border_default,
            theme.text_primary,
        ),
        ButtonTone::Ghost => (
            theme.panel,
            theme.elevated,
            theme.panel,
            theme.text_secondary,
        ),
        ButtonTone::Danger => (
            with_alpha(theme.status_error, 0.12),
            with_alpha(theme.status_error, 0.2),
            with_alpha(theme.status_error, 0.45),
            theme.status_error,
        ),
    };
    div()
        .id(id)
        .h(px(theme.scaled_control_height(32.0)))
        .px_3()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(if enabled { border } else { theme.border_subtle })
        .bg(if enabled {
            background
        } else {
            with_alpha(theme.elevated, 0.45)
        })
        .text_color(if enabled { text } else { theme.text_muted })
        .text_size(px(theme.scaled_font_size(13.0)))
        .line_height(px(theme.scaled_font_size(18.0)))
        .cursor(if enabled {
            CursorStyle::PointingHand
        } else {
            CursorStyle::Arrow
        })
        .when(enabled, |element| {
            element.hover(move |style| style.bg(hover_background))
        })
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            if enabled {
                handler(event, window, cx);
            }
        })
        .child(label)
}

pub fn chip_with_handler(
    theme: Theme,
    label: impl Into<SharedString>,
    selected: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label: SharedString = label.into();
    chip_with_id(
        theme,
        SharedString::from(format!("chip-{}", label)),
        label,
        selected,
        handler,
    )
}

pub fn chip_with_id(
    theme: Theme,
    id: SharedString,
    label: SharedString,
    selected: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(theme.scaled_control_height(28.0)))
        .px_3()
        .flex()
        .items_center()
        .justify_center()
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
        .text_color(if selected {
            theme.text_primary
        } else {
            theme.text_secondary
        })
        .text_size(px(theme.scaled_font_size(12.0)))
        .cursor_pointer()
        .hover(|style| {
            style.bg(if selected {
                theme.accent_subtle
            } else {
                theme.elevated
            })
        })
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            handler(event, window, cx);
        })
        .child(label)
}

pub fn truncate_middle_for_width(text: &str, max_chars: usize) -> String {
    let characters = text.chars().collect::<Vec<_>>();
    if characters.len() <= max_chars {
        return text.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let kept_characters = max_chars - 1;
    let prefix_length = kept_characters.div_ceil(2);
    let suffix_length = kept_characters / 2;
    let prefix = characters[..prefix_length].iter().collect::<String>();
    let suffix = characters[characters.len() - suffix_length..]
        .iter()
        .collect::<String>();
    format!("{prefix}…{suffix}")
}

pub fn section_title(theme: Theme, text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(theme.scaled_font_size(14.0)))
        .line_height(px(theme.scaled_font_size(20.0)))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(theme.text_primary)
        .child(text.into())
}

pub fn view_title(theme: Theme, text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(theme.scaled_font_size(17.0)))
        .line_height(px(theme.scaled_font_size(24.0)))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(theme.text_primary)
        .child(text.into())
}

pub fn body_text(theme: Theme, text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(theme.scaled_font_size(13.0)))
        .line_height(px(theme.scaled_font_size(19.0)))
        .text_color(theme.text_primary)
        .child(text.into())
}

pub fn label_text(theme: Theme, text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(theme.scaled_font_size(12.0)))
        .line_height(px(theme.scaled_font_size(16.0)))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.text_secondary)
        .child(text.into())
}

pub fn caption_text(theme: Theme, text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(theme.scaled_font_size(11.0)))
        .line_height(px(theme.scaled_font_size(15.0)))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.text_muted)
        .child(text.into())
}

pub fn monospace_caption(theme: Theme, text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(theme.scaled_font_size(11.0)))
        .line_height(px(theme.scaled_font_size(15.0)))
        .font_family("monospace")
        .text_color(theme.text_muted)
        .child(text.into())
}

pub fn status_badge(
    theme: Theme,
    text: impl Into<SharedString>,
    color: gpui::Rgba,
) -> impl IntoElement {
    div()
        .h(px(theme.scaled_control_height(20.0)))
        .px_2()
        .flex()
        .items_center()
        .rounded(px(4.0))
        .bg(with_alpha(color, 0.14))
        .text_color(color)
        .text_size(px(theme.scaled_font_size(11.0)))
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(text.into())
}
