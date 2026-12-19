use gpui::{rgb, rgba, Rgba, WindowAppearance};
use lyrics_storage::app_settings::ThemePreference;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub canvas: Rgba,
    pub panel: Rgba,
    pub elevated: Rgba,
    pub selected: Rgba,
    pub border_subtle: Rgba,
    pub border_default: Rgba,
    pub border_focus: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub accent_primary: Rgba,
    pub accent_hover: Rgba,
    pub accent_subtle: Rgba,
    pub text_selection: Rgba,
    pub text_selection_unfocused: Rgba,
    pub accent_ink: Rgba,
    pub status_success: Rgba,
    pub status_warning: Rgba,
    pub status_error: Rgba,
    pub font_scale: f32,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            canvas: rgb(0x111318),
            panel: rgb(0x171A21),
            elevated: rgb(0x1E222B),
            selected: rgb(0x243047),
            border_subtle: rgb(0x252A36),
            border_default: rgb(0x313847),
            border_focus: rgb(0x4B8BF5),
            text_primary: rgb(0xECEFF4),
            text_secondary: rgb(0x9AA5B8),
            text_muted: rgb(0x667085),
            accent_primary: rgb(0x4B8BF5),
            accent_hover: rgb(0x5E99F8),
            accent_subtle: rgba(0x4B8BF526),
            text_selection: rgba(0x4B8BF566),
            text_selection_unfocused: rgba(0x4B8BF529),
            accent_ink: rgb(0xFFFFFF),
            status_success: rgb(0x36B37E),
            status_warning: rgb(0xE6A23C),
            status_error: rgb(0xE5534B),
            font_scale: 1.0,
        }
    }

    pub fn light() -> Self {
        Self {
            canvas: rgb(0xF6F7F9),
            panel: rgb(0xFFFFFF),
            elevated: rgb(0xF0F2F6),
            selected: rgb(0xE6F0FE),
            border_subtle: rgb(0xE3E7EE),
            border_default: rgb(0xCBD2DF),
            border_focus: rgb(0x2563EB),
            text_primary: rgb(0x141821),
            text_secondary: rgb(0x525C70),
            text_muted: rgb(0x848E9F),
            accent_primary: rgb(0x2563EB),
            accent_hover: rgb(0x1D4ED8),
            accent_subtle: rgba(0x2563EB1A),
            text_selection: rgba(0x2563EB47),
            text_selection_unfocused: rgba(0x2563EB29),
            accent_ink: rgb(0xFFFFFF),
            status_success: rgb(0x1E8E5A),
            status_warning: rgb(0xB87212),
            status_error: rgb(0xD1342F),
            font_scale: 1.0,
        }
    }

    pub fn scaled_font_size(&self, size: f32) -> f32 {
        size * self.font_scale
    }

    pub fn scaled_control_height(&self, size: f32) -> f32 {
        size * self.font_scale.max(0.85)
    }

    pub fn scaled_bar_height(&self, size: f32) -> f32 {
        (size * self.font_scale.clamp(0.85, 1.8)).round()
    }

    pub fn resolve(preference: ThemePreference, appearance: WindowAppearance) -> Self {
        match preference {
            ThemePreference::Dark => Self::dark(),
            ThemePreference::Light => Self::light(),
            ThemePreference::System => match appearance {
                WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            },
        }
    }
}

pub fn with_alpha(mut color: Rgba, alpha: f32) -> Rgba {
    color.a = alpha;
    color
}
