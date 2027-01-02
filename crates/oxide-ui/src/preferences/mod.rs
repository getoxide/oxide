//! Every UI preference, read and written through typed functions over [`UiStorage`].
//!
//! This module owns what each value means when it is absent or invalid. The keys and the file
//! are [`crate::storage`]'s. It knows no capability: Settings, the Footer, the Code workspace and
//! the shell all meet here. Session state (open Terminals, window placement, command history) is
//! not a preference and stays with its owner.

use std::time::Duration;

use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};

use crate::bridge::CoreGlobal;
use crate::shortcuts::ShortcutOverrides;
use crate::storage::{UiStorage, keys};
use crate::theme::Appearance;

mod code_editor;
mod layout;
#[cfg(test)]
mod tests;

pub use code_editor::{
    AUTO_SAVE_DELAY_OPTIONS, AutoIndentOption, AutoSaveOption, CURSOR_SURROUNDING_LINES_OPTIONS,
    CodeEditorSettings, DEFAULT_AUTO_SAVE_DELAY_MS, DEFAULT_CURSOR_SURROUNDING_LINES,
    LINE_HEIGHT_OPTIONS, LineNumbersOption, MarkdownTablesOption, RenderWhitespaceOption,
    TAB_SIZE_OPTIONS, WordWrapOption,
};
pub use layout::{Half, ProjectLayout, ProjectLayouts};

/// Default duration (in seconds) a newly merged PR remains visible in the list.
pub const DEFAULT_MERGED_PR_LINGER_SECS: u64 = 5;

/// Supported linger durations (in seconds) exposed in Settings -> GitHub.
pub const MERGED_PR_LINGER_OPTIONS: &[u64] = &[0, 3, 5, 10, 15, 30];

/// The smallest and largest share of the sidebar's height the Files view can take. The minimum
/// is low enough that the sheet can be dragged all the way down to its collapsed height.
pub const MIN_FILES_FRACTION: f32 = 0.04;
pub const MAX_FILES_FRACTION: f32 = 0.85;

const SIDEBAR_PANEL: &str = "sidebar";
const TOOLS_PANEL: &str = "tools";
const FILES_PANEL: &str = "sidebar-files";

/// The stored appearance, or the default when there is none or it is invalid.
pub fn appearance(storage: &UiStorage) -> Appearance {
    storage
        .read::<Appearance>(keys::APPEARANCE)
        .filter(|stored| stored.validate().is_ok())
        .unwrap_or_default()
}

/// Stores `appearance`, unless it is invalid.
pub fn set_appearance(storage: &UiStorage, appearance: &Appearance) -> Result<(), &'static str> {
    appearance.validate()?;
    storage.write(keys::APPEARANCE, appearance);
    Ok(())
}

pub fn code_editor(storage: &UiStorage) -> CodeEditorSettings {
    storage
        .read::<CodeEditorSettings>(keys::CODE_EDITOR)
        .map(CodeEditorSettings::normalized)
        .unwrap_or_default()
}

/// Stores `settings` normalized and returns what was stored.
pub fn set_code_editor(storage: &UiStorage, settings: &CodeEditorSettings) -> CodeEditorSettings {
    let next = settings.clone().normalized();
    storage.write(keys::CODE_EDITOR, &next);
    next
}

/// The shortcuts the user changed, as stored.
pub fn shortcut_overrides(storage: &UiStorage) -> ShortcutOverrides {
    storage.read(keys::SHORTCUTS).unwrap_or_default()
}

pub fn set_shortcut_overrides(storage: &UiStorage, overrides: &ShortcutOverrides) {
    storage.write(keys::SHORTCUTS, overrides);
}

/// Whether a new pull request opens in its Terminal's dock on its own; on until turned off.
pub fn auto_open_pull_requests(storage: &UiStorage) -> bool {
    storage.read::<bool>(keys::AUTO_OPEN_PULL_REQUESTS) != Some(false)
}

pub fn set_auto_open_pull_requests(storage: &UiStorage, enabled: bool) {
    storage.write(keys::AUTO_OPEN_PULL_REQUESTS, &enabled);
}

/// How many seconds a newly merged pull request stays in the list.
pub fn merged_pr_linger_secs(storage: &UiStorage) -> u64 {
    storage
        .read::<u64>(keys::MERGED_PR_LINGER_SECS)
        .filter(|secs| MERGED_PR_LINGER_OPTIONS.contains(secs))
        .unwrap_or(DEFAULT_MERGED_PR_LINGER_SECS)
}

pub fn merged_pr_linger_duration(storage: &UiStorage) -> Duration {
    Duration::from_secs(merged_pr_linger_secs(storage))
}

/// Stores `secs` if it is one of [`MERGED_PR_LINGER_OPTIONS`], otherwise the default.
pub fn set_merged_pr_linger_secs(storage: &UiStorage, secs: u64) {
    let valid = if MERGED_PR_LINGER_OPTIONS.contains(&secs) {
        secs
    } else {
        DEFAULT_MERGED_PR_LINGER_SECS
    };
    storage.write(keys::MERGED_PR_LINGER_SECS, &valid);
}

/// Whether Terminals and files are restored at launch; on until turned off.
pub fn restore_session(storage: &UiStorage) -> bool {
    storage.read::<bool>(keys::RESTORE_SESSION) != Some(false)
}

/// Turning session restore off also forgets the saved session.
pub fn set_restore_session(storage: &UiStorage, enabled: bool) {
    storage.write(keys::RESTORE_SESSION, &enabled);
    if !enabled {
        storage.remove(keys::SESSION);
        storage.remove_with_prefix("oxide:terminal-session:");
        storage.remove_with_prefix_except("oxide:terminal-history:", keys::TERMINAL_HISTORY);
        storage.remove_with_prefix("oxide:code-tabs:");
    }
}

/// Independent hover previews shared by all windows.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelHover {
    pub sidebar: bool,
    pub dock: bool,
}

impl Default for PanelHover {
    fn default() -> Self {
        Self {
            sidebar: true,
            dock: true,
        }
    }
}

impl Global for PanelHover {}

impl PanelHover {
    pub fn read(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    pub fn save(self, cx: &mut App) {
        CoreGlobal::read(cx).storage.write(keys::PANEL_HOVER, &self);
        cx.set_global(self);
    }
}

/// The *Show footer* setting, which every window and the Settings page follow.
pub struct FooterShown(bool);

impl Global for FooterShown {}

/// Reads the stored setting at start-up; the Footer is shown unless it was turned off.
fn init_footer_shown(storage: &UiStorage, cx: &mut App) {
    let shown = storage.read::<bool>(keys::SHOW_FOOTER) != Some(false);
    cx.set_global(FooterShown(shown));
}

pub fn footer_shown(cx: &App) -> bool {
    cx.try_global::<FooterShown>().is_none_or(|footer| footer.0)
}

pub fn set_footer_shown(shown: bool, cx: &mut App) {
    CoreGlobal::read(cx)
        .storage
        .write(keys::SHOW_FOOTER, &shown);
    cx.set_global(FooterShown(shown));
}

/// The *Show conda environment* setting, which every Terminal follows.
pub struct CondaEnvShown(bool);

impl Global for CondaEnvShown {}

/// Reads the stored setting at start-up; the conda environment indicator is hidden until turned on.
fn init_conda_env_shown(storage: &UiStorage, cx: &mut App) {
    let shown = storage.read::<bool>(keys::SHOW_CONDA_ENV).unwrap_or(false);
    cx.set_global(CondaEnvShown(shown));
}

pub fn conda_env_shown(cx: &App) -> bool {
    cx.try_global::<CondaEnvShown>()
        .is_some_and(|conda| conda.0)
}

pub fn set_conda_env_shown(shown: bool, cx: &mut App) {
    CoreGlobal::read(cx)
        .storage
        .write(keys::SHOW_CONDA_ENV, &shown);
    cx.set_global(CondaEnvShown(shown));
}

/// How the cursor of a Terminal travels to its next place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorMovement {
    Instant,
    #[default]
    Smooth,
    Elastic,
    Snappy,
}

impl CursorMovement {
    /// In the order Settings lists them.
    pub const ALL: [Self; 4] = [Self::Instant, Self::Smooth, Self::Elastic, Self::Snappy];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Instant => "Instant",
            Self::Smooth => "Smooth",
            Self::Elastic => "Elastic",
            Self::Snappy => "Snappy",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Instant => "Goes straight to the next position.",
            Self::Smooth => "Slides on every move, like VS Code's editor.",
            Self::Elastic => "Stretches towards where it is going.",
            Self::Snappy => "Instant while you type, slides on longer moves.",
        }
    }
}

/// The *Cursor movement* setting, which every open Terminal follows.
pub struct CursorMovementSetting(CursorMovement);

impl Global for CursorMovementSetting {}

/// Reads the stored setting at start-up; an absent or unknown value is *Smooth*.
fn init_cursor_movement(storage: &UiStorage, cx: &mut App) {
    let movement = storage.read(keys::CURSOR_MOVEMENT).unwrap_or_default();
    cx.set_global(CursorMovementSetting(movement));
}

pub fn cursor_movement(cx: &App) -> CursorMovement {
    cx.try_global::<CursorMovementSetting>()
        .map_or_else(CursorMovement::default, |setting| setting.0)
}

pub fn set_cursor_movement(movement: CursorMovement, cx: &mut App) {
    CoreGlobal::read(cx)
        .storage
        .write(keys::CURSOR_MOVEMENT, &movement);
    cx.set_global(CursorMovementSetting(movement));
}

/// When Oxygen keeps the computer awake.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OxygenMode {
    #[default]
    Off,
    Always,
    WhileWorking,
}

impl OxygenMode {
    /// In the order the popover and the command palette list them.
    pub const ALL: [Self; 3] = [Self::Off, Self::Always, Self::WhileWorking];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Always => "Always",
            Self::WhileWorking => "While working",
        }
    }
}

pub(crate) fn oxygen_mode(storage: &UiStorage) -> OxygenMode {
    storage.read(keys::OXYGEN).unwrap_or_default()
}

pub(crate) fn set_oxygen_mode(storage: &UiStorage, mode: OxygenMode) {
    storage.write(keys::OXYGEN, &mode);
}

/// Whether Oxygen also keeps the display from turning off; off until turned on.
pub fn oxygen_keep_display_on(storage: &UiStorage) -> bool {
    storage
        .read::<bool>(keys::OXYGEN_KEEP_DISPLAY_ON)
        .unwrap_or(false)
}

pub fn set_oxygen_keep_display_on(storage: &UiStorage, keep_display_on: bool) {
    storage.write(keys::OXYGEN_KEEP_DISPLAY_ON, &keep_display_on);
}

/// Oxygen's mode, which the Footer, the command palette and Settings all follow.
pub struct Oxygen(OxygenMode);

impl Global for Oxygen {}

/// Whether Oxygen cannot keep this computer awake: it never can, or the system just refused.
pub struct OxygenUnavailable(bool);

impl Global for OxygenUnavailable {}

pub fn oxygen(cx: &App) -> OxygenMode {
    cx.try_global::<Oxygen>()
        .map_or_else(OxygenMode::default, |oxygen| oxygen.0)
}

pub fn set_oxygen(mode: OxygenMode, cx: &mut App) {
    set_oxygen_mode(&CoreGlobal::read(cx).storage, mode);
    cx.set_global(Oxygen(mode));
}

pub fn oxygen_unavailable(cx: &App) -> bool {
    cx.try_global::<OxygenUnavailable>()
        .is_some_and(|unavailable| unavailable.0)
}

/// Says whether Oxygen can keep the computer awake; the Footer, which asks the system, knows.
pub fn set_oxygen_unavailable(unavailable: bool, cx: &mut App) {
    if oxygen_unavailable(cx) != unavailable {
        cx.set_global(OxygenUnavailable(unavailable));
    }
}

/// The *Show servers started outside Oxide* setting, which Local servers and Settings follow.
pub struct ServersOutside(bool);

impl Global for ServersOutside {}

pub fn servers_outside(cx: &App) -> bool {
    cx.try_global::<ServersOutside>()
        .is_some_and(|servers| servers.0)
}

pub fn set_servers_outside(shown: bool, cx: &mut App) {
    set_servers_outside_oxide(&CoreGlobal::read(cx).storage, shown);
    cx.set_global(ServersOutside(shown));
}

/// Reads the stored settings every window follows, at start-up.
pub(crate) fn init_shared(storage: &UiStorage, cx: &mut App) {
    init_footer_shown(storage, cx);
    cx.set_global(
        storage
            .read::<PanelHover>(keys::PANEL_HOVER)
            .unwrap_or_default(),
    );
    init_conda_env_shown(storage, cx);
    cx.set_global(Oxygen(oxygen_mode(storage)));
    cx.set_global(ServersOutside(servers_outside_oxide(storage)));
    init_cursor_movement(storage, cx);
}

/// Whether Local servers lists those started outside Oxide; off until turned on.
pub(crate) fn servers_outside_oxide(storage: &UiStorage) -> bool {
    storage
        .read::<bool>(keys::LOCAL_SERVERS_OTHERS)
        .unwrap_or(false)
}

pub(crate) fn set_servers_outside_oxide(storage: &UiStorage, shown: bool) {
    storage.write(keys::LOCAL_SERVERS_OTHERS, &shown);
}

/// Only explicit sidebar changes persist. Focus mode and window fitting are temporary.
pub fn sidebar_visible(storage: &UiStorage) -> bool {
    storage.read(keys::SIDEBAR_VISIBLE).unwrap_or(true)
}

pub fn set_sidebar_visible(storage: &UiStorage, visible: bool) {
    storage.write(keys::SIDEBAR_VISIBLE, &visible);
}

/// The sidebar's width in pixels; `None` is the default width.
pub fn sidebar_width(storage: &UiStorage) -> Option<f32> {
    storage.read(&keys::panel_size(SIDEBAR_PANEL))
}

pub fn set_sidebar_width(storage: &UiStorage, width: Option<f32>) {
    set_panel_size(storage, SIDEBAR_PANEL, width);
}

/// The right dock's width in pixels; `None` is the default width.
pub fn tools_width(storage: &UiStorage) -> Option<f32> {
    storage.read(&keys::panel_size(TOOLS_PANEL))
}

pub fn set_tools_width(storage: &UiStorage, width: Option<f32>) {
    set_panel_size(storage, TOOLS_PANEL, width);
}

/// The Files view's share of the sidebar's height; `None` is the default share.
pub fn files_fraction(storage: &UiStorage) -> Option<f32> {
    storage
        .read::<f32>(&keys::panel_size(FILES_PANEL))
        .filter(|fraction| fraction.is_finite())
        .map(|fraction| fraction.clamp(MIN_FILES_FRACTION, MAX_FILES_FRACTION))
}

pub fn set_files_fraction(storage: &UiStorage, fraction: Option<f32>) {
    set_panel_size(storage, FILES_PANEL, fraction);
}

/// A default size is not stored.
fn set_panel_size(storage: &UiStorage, panel: &str, size: Option<f32>) {
    match size {
        Some(size) => storage.write(&keys::panel_size(panel), &size),
        None => storage.remove(&keys::panel_size(panel)),
    }
}

pub fn split_layouts(storage: &UiStorage) -> ProjectLayouts {
    storage.read(keys::SPLIT_LAYOUTS).unwrap_or_default()
}

pub fn set_split_layouts(storage: &UiStorage, layouts: &ProjectLayouts) {
    storage.write(keys::SPLIT_LAYOUTS, layouts);
}
