//! Embedded Oxide assets (app icons, agent icons, Material file icons, and bundled Inter / JetBrains Mono fonts).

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
        ZoomIn,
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
        Users,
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
    ]
);

const DEV_DOCK_ICON_PNG: &[u8] = include_bytes!("../icons-dev/128x128@2x.png");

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

impl OxideAssets {
    /// Returns the PNG bytes used for the macOS Dock icon in debug builds.
    pub fn dev_dock_icon_png() -> &'static [u8] {
        DEV_DOCK_ICON_PNG
    }
}

impl AssetSource for OxideAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = crate::editor::file_icons::load_svg(path) {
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
            items.extend(crate::editor::file_icons::asset_paths());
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
