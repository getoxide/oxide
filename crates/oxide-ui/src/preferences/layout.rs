//! The layout sizes of the split centre that each Project keeps (`oxide:split-layouts:v1`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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

pub type ProjectLayouts = BTreeMap<u32, ProjectLayout>;
