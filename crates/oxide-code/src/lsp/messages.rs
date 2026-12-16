//! Requests' answers, translated into the plain results the editor consumes.

use lsp_types::{CodeAction, CodeActionOrCommand, Location, LocationLink};
use serde::de::DeserializeOwned;
use serde_json::Value;

/// `null` is "nothing to say"; anything else must be a `T`.
pub(super) fn optional<T: DeserializeOwned>(value: Value) -> Result<Option<T>, String> {
    if value.is_null() {
        return Ok(None);
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// The three shapes a definition answer may take, as links.
pub(super) fn definitions(val: Value) -> Vec<LocationLink> {
    let link = |l: Location| LocationLink {
        origin_selection_range: None,
        target_uri: l.uri,
        target_range: l.range,
        target_selection_range: l.range,
    };
    if val.is_null() {
        return vec![];
    }
    if let Ok(links) = serde_json::from_value::<Vec<LocationLink>>(val.clone()) {
        return links;
    }
    if let Ok(locs) = serde_json::from_value::<Vec<Location>>(val.clone()) {
        return locs.into_iter().map(link).collect();
    }
    if let Ok(loc) = serde_json::from_value::<Location>(val) {
        return vec![link(loc)];
    }
    vec![]
}

/// Bare commands become code actions that only run the command.
pub(super) fn code_actions(val: Value) -> Result<Vec<CodeAction>, String> {
    let items: Vec<CodeActionOrCommand> = optional(val)?.unwrap_or_default();
    Ok(items
        .into_iter()
        .map(|item| match item {
            CodeActionOrCommand::CodeAction(ca) => ca,
            CodeActionOrCommand::Command(cmd) => CodeAction {
                title: cmd.title.clone(),
                command: Some(cmd),
                ..Default::default()
            },
        })
        .collect())
}
