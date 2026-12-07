//! Split-centre (Terminal | Code) geometry and per-Project layout state (ADR-0020).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::panel_layout::PanelBounds;

pub const HALF_MIN: f32 = 360.0;
pub const NARROW_CENTRE: f32 = 2.0 * HALF_MIN;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SplitMode {
    Terminal,
    Split,
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Half {
    Terminal,
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct ProjectLayout {
    pub divider: Option<f32>,
    pub maximized: Option<Half>,
}

/// Identifies which Code workspace a split layout or view belongs to: either a registered
/// Project or a Terminal's folder outside every Project (e.g. `$HOME`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CodeTarget {
    Project(u32),
    Folder(String),
}

pub type ProjectLayouts = BTreeMap<u32, ProjectLayout>;

pub fn split_mode(terminals_open: bool, code_open: bool) -> SplitMode {
    if !code_open {
        return SplitMode::Terminal;
    }
    if terminals_open {
        SplitMode::Split
    } else {
        SplitMode::Code
    }
}

pub fn centre_split(width: f32, preferred: Option<f32>) -> PanelBounds {
    let max = (width - HALF_MIN).floor().max(HALF_MIN);
    let value = preferred
        .unwrap_or(width / 2.0)
        .max(HALF_MIN)
        .min(max)
        .round();
    PanelBounds {
        value,
        min: HALF_MIN,
        max,
    }
}

pub fn visible_mode(mode: SplitMode, maximized: Option<Half>) -> SplitMode {
    if mode == SplitMode::Split {
        match maximized {
            Some(Half::Terminal) => SplitMode::Terminal,
            Some(Half::Code) => SplitMode::Code,
            None => SplitMode::Split,
        }
    } else {
        mode
    }
}

pub fn shown_half(width: f32, maximized: Option<Half>, last: Half) -> Option<Half> {
    maximized.or_else(|| (width < NARROW_CENTRE).then_some(last))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_centre_forces_last_chosen_half() {
        assert_eq!(shown_half(640.0, None, Half::Code), Some(Half::Code));
        assert_eq!(shown_half(900.0, None, Half::Code), None);
        assert_eq!(
            visible_mode(SplitMode::Split, Some(Half::Terminal)),
            SplitMode::Terminal
        );
    }
}
