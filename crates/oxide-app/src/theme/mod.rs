//! Oxide Titanium theme system, typography preferences, and `gpui-kit` Theme synchronization.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Global, Hsla, Rgba, WindowAppearance, px, rgb};
use serde::{Deserialize, Serialize};

use crate::storage::{UiStorage, keys};

pub mod contrast;
pub mod scale;

pub const DEFAULT_UI_FONT: &str = "Inter";
pub const DEFAULT_MONO_FONT: &str = "JetBrains Mono";
pub const DEFAULT_TERMINAL_FONT_SIZE: u16 = 13;
pub const MIN_FONT_SIZE: u16 = 10;
pub const MAX_FONT_SIZE: u16 = 32;
pub const THEME_OXIDE_DARK: &str = "Oxide Dark";
pub const THEME_OXIDE_LIGHT: &str = "Oxide Light";
/// Follows the operating system: Oxide Dark or Oxide Light, whichever the system is using.
pub const THEME_SYSTEM: &str = "System";

const OUTPUT_SOFTEN: f32 = 0.18;
const SELECTION_OPACITY: f32 = 0.60;
const INACTIVE_SELECTION_OPACITY: f32 = 0.35;
/// `gpui-component` treats `Theme::font_size` as `window.rem_size()`, defaulting to `16px`.
/// Scaling from `DEFAULT_UI_FONT_SIZE` keeps `text_xs` (12px) / `text_sm` (14px) / `Icon` sizes
/// exact and consistent across OSes and resolutions at the default setting.
const BASE_REM_SIZE: f32 = 16.0;
const DEFAULT_UI_FONT_SIZE: f32 = 13.0;

pub fn ui_rem_size(ui_font_size: u16) -> gpui_kit::Pixels {
    px(BASE_REM_SIZE * (f32::from(ui_font_size) / DEFAULT_UI_FONT_SIZE))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FontRole {
    Ui,
    Code,
    Terminal,
    Surfaces,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontTypography {
    pub size: u16,
    pub weight: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppearanceFonts {
    pub ui: String,
    pub code: String,
    pub terminal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surfaces: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppearanceTypography {
    pub ui: FontTypography,
    pub code: FontTypography,
    pub terminal: FontTypography,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surfaces: Option<FontTypography>,
}

/// Persisted appearance settings (theme variant + per-role font family, size, and weight).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Appearance {
    pub theme_name: String,
    pub fonts: AppearanceFonts,
    pub typography: AppearanceTypography,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme_name: THEME_SYSTEM.to_string(),
            fonts: AppearanceFonts {
                ui: DEFAULT_UI_FONT.to_string(),
                code: DEFAULT_MONO_FONT.to_string(),
                terminal: DEFAULT_MONO_FONT.to_string(),
                surfaces: None,
            },
            typography: AppearanceTypography {
                ui: FontTypography {
                    size: 13,
                    weight: 400,
                },
                code: FontTypography {
                    size: 13,
                    weight: 400,
                },
                terminal: FontTypography {
                    size: DEFAULT_TERMINAL_FONT_SIZE,
                    weight: 400,
                },
                surfaces: None,
            },
        }
    }
}

impl Appearance {
    /// Validates font sizes (10..=32), weights (400/500/600/700), families, and theme name.
    pub fn validate(&self) -> Result<(), &'static str> {
        let checks = [
            self.typography.ui,
            self.typography.code,
            self.typography.terminal,
        ];
        for t in checks.into_iter().chain(self.typography.surfaces) {
            if !(MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&t.size)
                || !matches!(t.weight, 400 | 500 | 600 | 700)
            {
                return Err(
                    "Font sizes must be 10–32 px and weights must be Regular, Medium, Semibold or Bold.",
                );
            }
        }
        let families = [
            self.fonts.ui.as_str(),
            self.fonts.code.as_str(),
            self.fonts.terminal.as_str(),
        ];
        for family in families.into_iter().chain(self.fonts.surfaces.as_deref()) {
            let trimmed = family.trim();
            if trimmed.is_empty() || family.len() > 300 {
                return Err("Each font needs a family name (up to 300 characters).");
            }
        }
        if !matches!(
            self.theme_name.as_str(),
            THEME_OXIDE_DARK | THEME_OXIDE_LIGHT | THEME_SYSTEM
        ) {
            return Err("Select System, Oxide Dark or Oxide Light.");
        }
        Ok(())
    }

    /// Whether the theme is dark; `system_dark` decides for the System theme.
    pub fn is_dark(&self, system_dark: bool) -> bool {
        match self.theme_name.as_str() {
            THEME_OXIDE_LIGHT => false,
            THEME_SYSTEM => system_dark,
            _ => true,
        }
    }

    pub fn font_family(&self, role: FontRole) -> &str {
        match role {
            FontRole::Ui => &self.fonts.ui,
            FontRole::Code => &self.fonts.code,
            FontRole::Terminal => &self.fonts.terminal,
            FontRole::Surfaces => self.fonts.surfaces.as_deref().unwrap_or(&self.fonts.ui),
        }
    }

    pub fn font_style(&self, role: FontRole) -> FontTypography {
        match role {
            FontRole::Ui => self.typography.ui,
            FontRole::Code => self.typography.code,
            FontRole::Terminal => self.typography.terminal,
            FontRole::Surfaces => self.typography.surfaces.unwrap_or(self.typography.ui),
        }
    }

    /// Loads persisted appearance from `storage`, falling back to [`Appearance::default`] on error.
    pub fn load(storage: &UiStorage) -> Self {
        let Some(stored) = storage.read::<Self>(keys::APPEARANCE) else {
            return Self::default();
        };
        if stored.validate().is_ok() {
            stored
        } else {
            Self::default()
        }
    }

    pub fn save(&self, storage: &UiStorage) -> Result<(), &'static str> {
        self.validate()?;
        storage.write(keys::APPEARANCE, self);
        Ok(())
    }
}

/// Complete semantic & ANSI color palette for Oxide Titanium.
#[derive(Debug, Clone, Copy)]
pub struct OxidePalette {
    pub is_dark: bool,
    pub background: Hsla,
    pub surface: Hsla,
    pub elevated: Hsla,
    pub element: Hsla,
    pub text: Hsla,
    pub text_bright: Hsla,
    pub text_muted: Hsla,
    pub text_disabled: Hsla,
    pub text_accent: Hsla,
    pub border: Hsla,
    pub border_focused: Hsla,
    pub element_border: Hsla,
    pub element_hover: Hsla,
    pub element_active: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_pressed: Hsla,
    pub accent_foreground: Hsla,
    pub focus_ring: Hsla,
    pub error: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub hint: Hsla,
    pub danger: Hsla,
    pub danger_hover: Hsla,
    pub danger_active: Hsla,
    pub on_danger: Hsla,
    pub caption_close: Hsla,
    pub caption_close_fg: Hsla,
    pub editor_bg: Hsla,
    pub editor_fg: Hsla,
    pub editor_gutter: Hsla,
    pub editor_line_number: Hsla,
    pub editor_active_line_number: Hsla,
    pub editor_active_line_bg: Hsla,
    pub editor_selection_bg: Hsla,
    pub editor_cursor: Hsla,
    pub terminal_bg: Hsla,
    pub terminal_fg: Hsla,
    pub terminal_soft_fg: Hsla,
    pub terminal_cursor: Hsla,
    pub terminal_selection_bg: Hsla,
    pub terminal_selection_inactive_bg: Hsla,
    pub terminal_ansi: [Hsla; 16],
    pub syntax_comment: Hsla,
    pub syntax_keyword: Hsla,
    pub syntax_string: Hsla,
    pub syntax_number: Hsla,
    pub syntax_type: Hsla,
    pub syntax_identifier: Hsla,
    pub syntax_operator: Hsla,
}

impl OxidePalette {
    pub fn dark() -> Self {
        let terminal_bg = hex(0x1C1C1E);
        let terminal_fg = hex(0xE8E6E1);
        let error = hex(0xF27A72);
        let selection_base = hex(0x2A4A78);
        Self {
            is_dark: true,
            background: hex(0x1C1C1E),
            surface: hex(0x242426),
            elevated: hex(0x2C2C2E),
            element: hex(0x3A3A3C),
            text: hex(0xE8E6E1),
            text_bright: hex(0xFFFFFF),
            text_muted: hex(0xB3B1AB),
            text_disabled: hex(0x9A9892),
            text_accent: hex(0x58A6FF),
            border: hex(0x333335),
            border_focused: hex(0x48484A),
            element_border: hex(0x48484A),
            element_hover: hex(0x38383B),
            element_active: hex(0x444448),
            accent: hex(0x1F6AD5),
            accent_hover: hex(0x2472DF),
            accent_pressed: hex(0x1A5DBB),
            accent_foreground: hex(0xFFFFFF),
            focus_ring: hex(0x58A6FF),
            error,
            success: hex(0x5FCB8F),
            warning: hex(0xE8B84F),
            hint: hex(0xB79CF0),
            danger: hex(0xC93B32),
            danger_hover: hex(0xB3322A),
            danger_active: hex(0x9C2B24),
            on_danger: hex(0xFFFFFF),
            caption_close: hex(0xC42B1C),
            caption_close_fg: hex(0xFFFFFF),
            editor_bg: hex(0x1C1C1E),
            editor_fg: hex(0xE8E6E1),
            editor_gutter: hex(0x1C1C1E),
            editor_line_number: hex(0x8E8D88),
            editor_active_line_number: hex(0xB3B1AB),
            editor_active_line_bg: hex(0x242426),
            editor_selection_bg: selection_base,
            editor_cursor: hex(0xE8E6E1),
            terminal_bg,
            terminal_fg,
            terminal_soft_fg: mix_hsla(terminal_fg, terminal_bg, OUTPUT_SOFTEN),
            terminal_cursor: hex(0x58A6FF),
            terminal_selection_bg: with_alpha(selection_base, SELECTION_OPACITY),
            terminal_selection_inactive_bg: with_alpha(selection_base, INACTIVE_SELECTION_OPACITY),
            terminal_ansi: [
                hex(0x2C2C2E),
                hex(0xF27A72),
                hex(0x5FCB8F),
                hex(0xE8B84F),
                hex(0x78A9F0),
                hex(0xC9A8F0),
                hex(0x7DD3D8),
                hex(0xE8E6E1),
                hex(0x8A8883),
                hex(0xFF9A92),
                hex(0x86E0AE),
                hex(0xF5CF7E),
                hex(0x9DC2F7),
                hex(0xDBC2F9),
                hex(0xA1E6EA),
                hex(0xFFFFFF),
            ],
            syntax_comment: hex(0x9A9892),
            syntax_keyword: hex(0xC9A8F0),
            syntax_string: hex(0xA8D5A2),
            syntax_number: hex(0xE6B673),
            syntax_type: hex(0x8FC1E8),
            syntax_identifier: hex(0xE8E6E1),
            syntax_operator: hex(0xB3B1AB),
        }
    }

    pub fn light() -> Self {
        let terminal_bg = hex(0xFBFBFA);
        let terminal_fg = hex(0x2C2C2E);
        let error = hex(0xC4281F);
        let selection_base = hex(0xBCD6F5);
        Self {
            is_dark: false,
            background: hex(0xFBFBFA),
            surface: hex(0xF2F1EE),
            elevated: hex(0xE9E8E4),
            element: hex(0xDEDDD8),
            text: hex(0x2C2C2E),
            text_bright: hex(0x1C1C1E),
            text_muted: hex(0x5F5E5A),
            text_disabled: hex(0x62615C),
            text_accent: hex(0x0860C7),
            border: hex(0xDEDDD8),
            border_focused: hex(0xBDBCB7),
            element_border: hex(0xC7C6C1),
            element_hover: hex(0xE1E0DB),
            element_active: hex(0xD5D4CE),
            accent: hex(0x0969DA),
            accent_hover: hex(0x0860C7),
            accent_pressed: hex(0x0757B5),
            accent_foreground: hex(0xFFFFFF),
            focus_ring: hex(0x0969DA),
            error,
            success: hex(0x15703C),
            warning: hex(0x8A5A00),
            hint: hex(0x7148C0),
            danger: hex(0xC4281F),
            danger_hover: hex(0xA5201A),
            danger_active: hex(0x8E1B16),
            on_danger: hex(0xFFFFFF),
            caption_close: hex(0xC42B1C),
            caption_close_fg: hex(0xFFFFFF),
            editor_bg: hex(0xFBFBFA),
            editor_fg: hex(0x2C2C2E),
            editor_gutter: hex(0xFBFBFA),
            editor_line_number: hex(0x6A6964),
            editor_active_line_number: hex(0x5F5E5A),
            editor_active_line_bg: hex(0xF2F1EE),
            editor_selection_bg: selection_base,
            editor_cursor: hex(0x1C1C1E),
            terminal_bg,
            terminal_fg,
            terminal_soft_fg: mix_hsla(terminal_fg, terminal_bg, OUTPUT_SOFTEN),
            terminal_cursor: hex(0x0969DA),
            terminal_selection_bg: with_alpha(selection_base, SELECTION_OPACITY),
            terminal_selection_inactive_bg: with_alpha(selection_base, INACTIVE_SELECTION_OPACITY),
            terminal_ansi: [
                hex(0x2C2C2E),
                hex(0xC4281F),
                hex(0x15703C),
                hex(0x8A5A00),
                hex(0x0969DA),
                hex(0x7148C0),
                hex(0x0B7285),
                hex(0x62615C),
                hex(0x62615C),
                hex(0xA5201A),
                hex(0x0F5A30),
                hex(0x6E4700),
                hex(0x0757B5),
                hex(0x5B38A0),
                hex(0x095C6B),
                hex(0x1C1C1E),
            ],
            syntax_comment: hex(0x62615C),
            syntax_keyword: hex(0x7148C0),
            syntax_string: hex(0x15703C),
            syntax_number: hex(0x8A5A00),
            syntax_type: hex(0x1F5FA8),
            syntax_identifier: hex(0x2C2C2E),
            syntax_operator: hex(0x5F5E5A),
        }
    }
}

/// Global Oxide theme snapshot synchronized with [`gpui_kit::component::Theme`].
#[derive(Debug, Clone)]
pub struct OxideTheme {
    pub appearance: Appearance,
    pub palette: OxidePalette,
}

impl Global for OxideTheme {}

impl OxideTheme {
    pub fn read(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn from_appearance(appearance: Appearance, system_dark: bool) -> Self {
        let palette = if appearance.is_dark(system_dark) {
            OxidePalette::dark()
        } else {
            OxidePalette::light()
        };
        Self {
            appearance,
            palette,
        }
    }
}

/// Applies `appearance` to both [`OxideTheme`] and `gpui-kit`'s global [`Theme`].
pub fn apply_theme(appearance: Appearance, cx: &mut App) {
    let native_override = match appearance.theme_name.as_str() {
        THEME_OXIDE_LIGHT => Some(WindowAppearance::Light),
        THEME_OXIDE_DARK => Some(WindowAppearance::Dark),
        _ => None,
    };
    cx.set_window_appearance(native_override);

    let system_dark = matches!(
        cx.window_appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    let state = OxideTheme::from_appearance(appearance, system_dark);
    let palette = state.palette;
    let mode = if palette.is_dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };

    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = state
            .appearance
            .font_family(FontRole::Ui)
            .to_string()
            .into();
        theme.font_size = ui_rem_size(state.appearance.font_style(FontRole::Ui).size);
        theme.mono_font_family = state
            .appearance
            .font_family(FontRole::Code)
            .to_string()
            .into();
        theme.mono_font_size = px(f32::from(state.appearance.font_style(FontRole::Code).size));
        theme.radius = px(6.);
        theme.radius_lg = px(8.);
        theme.focus_ring = true;

        let c = &mut theme.colors;
        c.background = palette.background;
        c.foreground = palette.text;
        c.border = palette.border;
        c.ring = palette.focus_ring;
        c.caret = palette.text_bright;
        c.selection = palette.editor_selection_bg;
        c.muted = palette.surface;
        c.muted_foreground = palette.text_muted;
        c.popover = palette.elevated;
        c.popover_foreground = palette.text;
        c.group_box = palette.surface;
        c.group_box_foreground = palette.text;
        c.input = palette.element_border;
        c.overlay = with_alpha(palette.background, 0.72);
        c.window_border = palette.border;

        c.title_bar = palette.surface;
        c.title_bar_border = palette.border;
        c.status_bar = palette.surface;
        c.status_bar_border = palette.border;

        c.sidebar = palette.surface;
        c.sidebar_foreground = palette.text;
        c.sidebar_border = palette.border;
        c.sidebar_accent = palette.element_hover;
        c.sidebar_accent_foreground = palette.text_bright;
        c.sidebar_primary = palette.accent;
        c.sidebar_primary_foreground = palette.accent_foreground;

        c.primary = palette.accent;
        c.primary_hover = palette.accent_hover;
        c.primary_active = palette.accent_pressed;
        c.primary_foreground = palette.accent_foreground;

        c.secondary = palette.elevated;
        c.secondary_hover = palette.element_hover;
        c.secondary_active = palette.element_active;
        c.secondary_foreground = palette.text_bright;

        c.button = palette.elevated;
        c.button_hover = palette.element_hover;
        c.button_active = palette.element_active;
        c.button_foreground = palette.text_bright;

        c.button_primary = palette.accent;
        c.button_primary_hover = palette.accent_hover;
        c.button_primary_active = palette.accent_pressed;
        c.button_primary_foreground = palette.accent_foreground;

        c.button_danger = palette.danger;
        c.button_danger_hover = palette.danger_hover;
        c.button_danger_active = palette.danger_active;
        c.button_danger_foreground = palette.on_danger;

        // gpui-kit paints `danger` as text and icons (danger menu items, alerts, tags, error
        // notifications), so it is the text-safe error tone; filled danger buttons keep
        // `button_danger`.
        c.danger = palette.error;
        c.danger_hover = palette.error;
        c.danger_active = palette.error;
        c.danger_foreground = if palette.is_dark {
            palette.background
        } else {
            palette.on_danger
        };

        c.success = palette.success;
        c.success_foreground = if palette.is_dark {
            palette.background
        } else {
            palette.accent_foreground
        };
        c.warning = palette.warning;
        c.warning_foreground = if palette.is_dark {
            palette.background
        } else {
            palette.accent_foreground
        };
        c.info = palette.text_accent;
        c.info_foreground = if palette.is_dark {
            palette.background
        } else {
            palette.accent_foreground
        };
        c.link = palette.text_accent;
        c.link_hover = palette.accent_hover;
        c.link_active = palette.accent_pressed;

        c.accent = palette.element_hover;
        c.accent_foreground = palette.text_bright;
        c.list = palette.surface;
        c.list_even = palette.surface;
        c.list_head = palette.surface;
        c.list_hover = palette.element_hover;
        c.list_active = palette.element_active;
        c.list_active_border = palette.accent;
        c.list_highlight_foreground = palette.text_bright;

        c.tab_bar = palette.surface;
        c.tab = palette.surface;
        c.tab_active = palette.background;
        c.tab_foreground = palette.text_muted;
        c.tab_active_foreground = palette.text_bright;

        c.scrollbar = palette.surface;
        c.scrollbar_thumb = with_alpha(palette.text_disabled, 0.35);
        c.scrollbar_thumb_hover = with_alpha(palette.text_muted, 0.55);
        c.skeleton = palette.elevated;
        c.progress_bar = palette.accent;
        c.switch = palette.element;
        c.switch_thumb = palette.text_bright;

        let highlight_theme = std::sync::Arc::make_mut(&mut theme.highlight_theme);
        highlight_theme.style.editor_background = Some(palette.editor_bg);
        highlight_theme.style.editor_foreground = Some(palette.editor_fg);
        highlight_theme.style.editor_gutter_background = Some(palette.editor_gutter);
        highlight_theme.style.editor_active_line = Some(palette.editor_active_line_bg);
        highlight_theme.style.editor_line_number = Some(palette.editor_line_number);
        highlight_theme.style.editor_active_line_number = Some(palette.editor_active_line_number);
    });

    cx.set_global(state);
    cx.refresh_windows();
}

/// Adjusts the terminal font size by `delta` (or resets to default when `None`),
/// persisting the change and refreshing the active theme.
pub fn zoom_terminal_font(delta: Option<i16>, cx: &mut App) {
    let mut next = OxideTheme::read(cx).appearance.clone();
    let current = next.typography.terminal.size;
    let target = match delta {
        Some(step) => current
            .saturating_add_signed(step)
            .clamp(MIN_FONT_SIZE, MAX_FONT_SIZE),
        None => DEFAULT_TERMINAL_FONT_SIZE,
    };
    if target == current {
        return;
    }
    next.typography.terminal.size = target;
    let storage = crate::bridge::CoreGlobal::read(cx).storage.clone();
    if next.save(&storage).is_ok() {
        apply_theme(next, cx);
    }
}

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

pub fn with_alpha(color: Hsla, alpha: f32) -> Hsla {
    Hsla { a: alpha, ..color }
}

impl OxidePalette {
    pub fn tint(&self, color: Hsla, share: f32) -> Hsla {
        with_alpha(color, share)
    }

    pub fn green_on_tint(&self) -> Hsla {
        mix_hsla(self.success, self.text_bright, 0.30)
    }

    pub fn red_on_tint(&self) -> Hsla {
        mix_hsla(self.error, self.text_bright, 0.30)
    }

    pub fn purple_on_tint(&self) -> Hsla {
        mix_hsla(self.hint, self.text_bright, 0.30)
    }

    pub fn font_weight_from_u16(weight: u16) -> gpui_kit::FontWeight {
        match weight {
            500 => gpui_kit::FontWeight::MEDIUM,
            600 => gpui_kit::FontWeight::SEMIBOLD,
            700 => gpui_kit::FontWeight::BOLD,
            _ => gpui_kit::FontWeight::NORMAL,
        }
    }
}

pub fn mix_hsla(base: Hsla, other: Hsla, share: f32) -> Hsla {
    let a = base.to_rgb();
    let b = other.to_rgb();
    let t = share.clamp(0.0, 1.0);
    Rgba {
        r: a.r * (1.0 - t) + b.r * t,
        g: a.g * (1.0 - t) + b.g * t,
        b: a.b * (1.0 - t) + b.b * t,
        a: a.a * (1.0 - t) + b.a * t,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_validation_rejects_out_of_range_values() {
        let mut bad = Appearance::default();
        bad.typography.ui.size = 9;
        assert!(bad.validate().is_err());

        let mut bad_weight = Appearance::default();
        bad_weight.typography.code.weight = 300;
        assert!(bad_weight.validate().is_err());

        let bad_theme = Appearance {
            theme_name: "Unknown".into(),
            ..Default::default()
        };
        assert!(bad_theme.validate().is_err());
    }

    #[test]
    fn a_fresh_install_follows_the_system_theme() {
        let fresh = Appearance::load(&UiStorage::in_memory());
        assert_eq!(fresh.theme_name, "System");
    }

    #[test]
    fn appearance_round_trips_through_storage() {
        let storage = UiStorage::in_memory();
        let mut custom = Appearance {
            theme_name: THEME_OXIDE_LIGHT.to_string(),
            ..Default::default()
        };
        custom.typography.terminal.size = 15;
        custom.save(&storage).expect("save");

        let loaded = Appearance::load(&storage);
        assert_eq!(loaded, custom);
    }

    #[test]
    fn titanium_palettes_have_distinct_light_and_dark_surfaces() {
        let dark = OxidePalette::dark();
        let light = OxidePalette::light();
        assert!(dark.is_dark);
        assert!(!light.is_dark);
        assert_ne!(dark.background, light.background);
    }

    #[test]
    fn default_ui_font_maps_to_standard_16px_rem_base() {
        assert_eq!(ui_rem_size(13), px(16.0));
        assert!(f32::from(ui_rem_size(16)) > 16.0);
        assert!(f32::from(ui_rem_size(11)) < 16.0);
    }
}
