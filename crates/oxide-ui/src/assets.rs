//! Embedded Oxide assets (agent icons, Material file icons, and bundled Inter / JetBrains Mono fonts).

pub mod file_icons;

use std::borrow::Cow;

use gpui_kit::assets::icon_assets;
use gpui_kit::{App, AssetSource, Result, SharedString};
use oxide_core::diag;

pub use gpui_kit::assets::IconName as LucideIcon;

icon_assets!(
    OxideExtraIcons,
    [
        GitBranch,
        GitPullRequest,
        GitPullRequestDraft,
        GitPullRequestClosed,
        GitMerge,
        GitCommitHorizontal,
        CircleDot,
        CircleSlash,
        CircleCheck,
        CircleX,
        Clock,
        TriangleAlert,
        Ban,
        OctagonMinus,
        CircleDashed,
        BadgeCheck,
        Eye,
        EyeOff,
        Upload,
        User,
        CornerDownRight,
        ArrowRight,
        Bold,
        Italic,
        Heading,
        Quote,
        List,
        ListOrdered,
        ListTodo,
        Maximize2,
        Minimize2,
        Square,
        FaceSlightlySmiling,
        Trash,
        Settings,
        Github,
        MessageSquare,
        Pencil,
        Link,
        House,
        ListChecks,
        Tag,
        Funnel,
        Code,
        FolderGit2,
        BookMarked,
        Palette,
        SquareTerminal,
        RotateCcw,
        Keyboard,
        Download,
        Check,
        MessageSquareWarning,
        Server,
        ExternalLink,
        Copy,
        RadioTower,
        Gauge,
        Circle,
        ArrowLeft,
        Braces,
        SlidersHorizontal,
    ]
);

const FONT_INTER_REGULAR: &[u8] = include_bytes!("../assets/fonts/Inter.ttf");
const FONT_INTER_ITALIC: &[u8] = include_bytes!("../assets/fonts/Inter-Italic.ttf");
const FONT_JETBRAINS_MONO_REGULAR: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono.ttf");
const FONT_JETBRAINS_MONO_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf");

const AGENT_ICONS: &[(&str, &[u8])] = &[
    (
        "agent-icons/aider.png",
        include_bytes!("../assets/agent-icons/aider.png"),
    ),
    (
        "agent-icons/amp.svg",
        include_bytes!("../assets/agent-icons/amp.svg"),
    ),
    (
        "agent-icons/antigravity.svg",
        include_bytes!("../assets/agent-icons/antigravity.svg"),
    ),
    (
        "agent-icons/augment.svg",
        include_bytes!("../assets/agent-icons/augment.svg"),
    ),
    (
        "agent-icons/claude.svg",
        include_bytes!("../assets/agent-icons/claude.svg"),
    ),
    (
        "agent-icons/cline.svg",
        include_bytes!("../assets/agent-icons/cline.svg"),
    ),
    (
        "agent-icons/codex.svg",
        include_bytes!("../assets/agent-icons/codex.svg"),
    ),
    (
        "agent-icons/copilot.svg",
        include_bytes!("../assets/agent-icons/copilot.svg"),
    ),
    (
        "agent-icons/crush.svg",
        include_bytes!("../assets/agent-icons/crush.svg"),
    ),
    (
        "agent-icons/cursor.svg",
        include_bytes!("../assets/agent-icons/cursor.svg"),
    ),
    (
        "agent-icons/droid.svg",
        include_bytes!("../assets/agent-icons/droid.svg"),
    ),
    (
        "agent-icons/gemini.svg",
        include_bytes!("../assets/agent-icons/gemini.svg"),
    ),
    (
        "agent-icons/goose.svg",
        include_bytes!("../assets/agent-icons/goose.svg"),
    ),
    (
        "agent-icons/kilo.svg",
        include_bytes!("../assets/agent-icons/kilo.svg"),
    ),
    (
        "agent-icons/kimi.svg",
        include_bytes!("../assets/agent-icons/kimi.svg"),
    ),
    (
        "agent-icons/kiro.svg",
        include_bytes!("../assets/agent-icons/kiro.svg"),
    ),
    (
        "agent-icons/opencode.svg",
        include_bytes!("../assets/agent-icons/opencode.svg"),
    ),
    (
        "agent-icons/openhands.svg",
        include_bytes!("../assets/agent-icons/openhands.svg"),
    ),
    (
        "agent-icons/pi.svg",
        include_bytes!("../assets/agent-icons/pi.svg"),
    ),
    (
        "agent-icons/qwen.svg",
        include_bytes!("../assets/agent-icons/qwen.svg"),
    ),
    (
        "agent-icons/roo.svg",
        include_bytes!("../assets/agent-icons/roo.svg"),
    ),
    (
        "agent-icons/vibe.svg",
        include_bytes!("../assets/agent-icons/vibe.svg"),
    ),
];

/// The rotating arc of the working spinner of a Terminal's row.
const STATUS_ICONS: &[(&str, &[u8])] = &[
    (
        "status-icons/arc.svg",
        include_bytes!("../assets/status-icons/arc.svg"),
    ),
    (
        "status-icons/issue-backlog.svg",
        include_bytes!("../assets/status-icons/issue-backlog.svg"),
    ),
    (
        "status-icons/issue-todo.svg",
        include_bytes!("../assets/status-icons/issue-todo.svg"),
    ),
    (
        "status-icons/issue-in-progress.svg",
        include_bytes!("../assets/status-icons/issue-in-progress.svg"),
    ),
    (
        "status-icons/issue-in-review.svg",
        include_bytes!("../assets/status-icons/issue-in-review.svg"),
    ),
    (
        "status-icons/oxide-mark.svg",
        include_bytes!("../assets/status-icons/oxide-mark.svg"),
    ),
    (
        "status-icons/oxide-mark-asleep.svg",
        include_bytes!("../assets/status-icons/oxide-mark-asleep.svg"),
    ),
    (
        "status-icons/oxide-mark-alarmed.svg",
        include_bytes!("../assets/status-icons/oxide-mark-alarmed.svg"),
    ),
    (
        "status-icons/oxide-mark-alarm.svg",
        include_bytes!("../assets/status-icons/oxide-mark-alarm.svg"),
    ),
    (
        "status-icons/oxide-wordmark.svg",
        include_bytes!("../assets/status-icons/oxide-wordmark.svg"),
    ),
    (
        "status-icons/oxygen.svg",
        include_bytes!("../assets/status-icons/oxygen.svg"),
    ),
    (
        "status-icons/oxygen-lit.svg",
        include_bytes!("../assets/status-icons/oxygen-lit.svg"),
    ),
];

/// GPUI [`AssetSource`] serving Oxide's embedded icons and delegating standard UI icons to `gpui-kit`.
#[derive(Default, Clone, Copy)]
pub struct OxideAssets;

/// The font GPUI's SVG renderer loads from the application as its sans-serif fallback.
const SVG_SANS_SERIF_FONT: &str = "fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf";

impl AssetSource for OxideAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        // Text in SVGs is drawn with the fonts of the system, which may not include Inter.
        if path == SVG_SANS_SERIF_FONT {
            return Ok(Some(Cow::Borrowed(FONT_INTER_REGULAR)));
        }
        if let Some(bytes) = file_icons::load_svg(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        let mut embedded = AGENT_ICONS.iter().chain(STATUS_ICONS);
        if let Some((_, bytes)) = embedded.find(|(key, _)| *key == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        if let Ok(Some(bytes)) = OxideExtraIcons.load(path) {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = gpui_kit::assets::Assets.list(path)?;
        if let Ok(extra) = OxideExtraIcons.list(path) {
            items.extend(extra);
        }
        if path.is_empty() || path == "file-icons" {
            items.extend(file_icons::asset_paths());
        }
        if path.is_empty() || path == "agent-icons" {
            for (key, _) in AGENT_ICONS {
                items.push((*key).into());
            }
        }
        if path.is_empty() || path == "status-icons" {
            for (key, _) in STATUS_ICONS {
                items.push((*key).into());
            }
        }
        Ok(items)
    }
}

/// Registers the bundled Inter and JetBrains Mono fonts with GPUI's text system.
pub fn register_bundled_fonts(cx: &mut App) {
    let fonts = vec![
        Cow::Borrowed(FONT_INTER_REGULAR),
        Cow::Borrowed(FONT_INTER_ITALIC),
        Cow::Borrowed(FONT_JETBRAINS_MONO_REGULAR),
        Cow::Borrowed(FONT_JETBRAINS_MONO_ITALIC),
    ];
    diag::best_effort("register bundled fonts", cx.text_system().add_fonts(fonts));
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        Font, FontFeatures, FontStyle, FontWeight, HeadlessAppContext, RenderGlyphParams, point, px,
    };

    use super::*;

    /// An icon that is neither in the kit's default bundle nor in `OxideExtraIcons` draws nothing.
    #[test]
    fn maximize_and_restore_icons_are_bundled() {
        for path in ["icons/maximize-2.svg", "icons/minimize-2.svg"] {
            assert!(
                OxideAssets.load(path).is_ok_and(|bytes| bytes.is_some()),
                "{path}"
            );
        }
    }

    /// Without it, the text of an SVG falls back to any installed font where Inter is missing.
    #[test]
    fn svg_text_is_drawn_with_the_bundled_inter() {
        let font = OxideAssets.load("fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");
        assert!(font.is_ok_and(|bytes| bytes.as_deref() == Some(FONT_INTER_REGULAR)));

        // Fails if GPUI stops asking for that path on a machine without Inter.
        let width = gpui_kit::SvgRenderer::new(std::sync::Arc::new(OxideAssets))
            .measure_text_width(
                "Break down tickets",
                &gpui_kit::SvgTextFont {
                    family: "Inter",
                    weight: "400",
                    style: "normal",
                    size: 16.0,
                },
            )
            .unwrap_or_else(|error| panic!("measure: {error}"));
        // 142.35 in the bundled Inter, 143.65 in an installed Inter 4, 134.28 in Arial.
        assert!((width - 142.35).abs() < 2.0, "{width}");
    }

    /// The bundled fonts are variable: a text system that loads only their default instance draws
    /// Markdown `**bold**` and every semibold label as Regular. The test platform fakes its
    /// glyphs, so this draws them with the operating system's text system and compares their ink.
    /// On Linux an installed Inter or JetBrains Mono may be picked over the bundled one.
    #[test]
    fn bundled_fonts_draw_bold_heavier_than_regular() {
        let text_system = gpui_kit::platform::current_text_system();
        let mut cx = HeadlessAppContext::new(text_system.clone());
        cx.update(register_bundled_fonts);
        let ink = |family: &'static str, style, weight| -> u64 {
            let font = Font {
                family: family.into(),
                features: FontFeatures::default(),
                fallbacks: None,
                weight,
                style,
            };
            let font_id = text_system.font_id(&font).expect("font");
            let params = RenderGlyphParams {
                font_id,
                glyph_id: text_system.glyph_for_char(font_id, 'l').expect("glyph"),
                font_size: px(100.),
                subpixel_variant: point(0, 0),
                scale_factor: 1.,
                is_emoji: false,
                subpixel_rendering: false,
                dilation: 0,
            };
            let bounds = text_system.glyph_raster_bounds(&params).expect("bounds");
            let (_, coverage) = text_system
                .rasterize_glyph(&params, bounds)
                .expect("rasterized glyph");
            coverage.into_iter().map(u64::from).sum()
        };

        for family in ["Inter", "JetBrains Mono"] {
            for style in [FontStyle::Normal, FontStyle::Italic] {
                let regular = ink(family, style, FontWeight::NORMAL);
                assert!(regular > 0, "{family} {style:?} draws nothing");
                for weight in [FontWeight::SEMIBOLD, FontWeight::BOLD] {
                    let heavy = ink(family, style, weight);
                    // A tenth more ink, so a rounding difference cannot pass for a heavier weight.
                    assert!(
                        heavy * 10 > regular * 11,
                        "{family} {style:?} at {weight:?} has {heavy} of ink, Regular has {regular}"
                    );
                }
            }
        }
    }
}
