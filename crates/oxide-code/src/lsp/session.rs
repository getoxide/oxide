//! The requests the editor makes about one open document.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use lsp_types::{
    CodeAction, ColorInformation, Command, CompletionContext, CompletionItem, CompletionResponse,
    Diagnostic, DocumentHighlight, Hover, InlayHint, LocationLink, Position, Range, SemanticTokens,
    SemanticTokensLegend, SignatureHelp, SignatureHelpTriggerKind,
};
use oxide_core::LockExt as _;
use serde_json::{Value, json};

use super::capabilities::{
    ServerCapabilitiesInfo, filter_semantic_tokens_to_range, normalize_completion_context,
    should_trigger_completion,
};
use super::connection::{Connection, Reply};
use super::documents::Documents;
use super::messages;
use super::uri::canonical_uri_key;

#[derive(Debug, Clone)]
pub struct SignatureHelpRequest<'a> {
    pub trigger_kind: SignatureHelpTriggerKind,
    pub trigger_character: Option<&'a str>,
    pub is_retrigger: bool,
    pub active_signature_help: Option<&'a SignatureHelp>,
}

/// One document on one server. Every request about its content first sends the edits the server
/// has not seen, so the answer is about `current_text`.
#[derive(Clone)]
pub struct DocumentSession {
    pub(super) conn: Arc<Connection>,
    pub(super) uri: String,
    pub(super) capabilities: Arc<ServerCapabilitiesInfo>,
    pub(super) documents: Arc<Documents>,
    pub(super) diagnostics: Arc<Mutex<BTreeMap<String, Vec<Diagnostic>>>>,
}

fn ranges_overlap(a: Range, b: Range) -> bool {
    a.start <= b.end && b.start <= a.end
}

impl DocumentSession {
    pub fn capabilities(&self) -> &ServerCapabilitiesInfo {
        &self.capabilities
    }

    pub fn is_completion_trigger(&self, new_text: &str) -> bool {
        should_trigger_completion(new_text, &self.capabilities)
    }

    fn flush(&self, current_text: &str) {
        self.documents
            .flush(&self.uri, &self.conn, Some(current_text));
    }

    fn request<T>(
        &self,
        current_text: &str,
        method: &str,
        params: &Value,
        parse: impl FnOnce(Value) -> Result<T, String> + Send + 'static,
    ) -> Reply<T> {
        self.flush(current_text);
        self.conn.request(method, params, parse)
    }

    fn document(&self) -> Value {
        json!({ "uri": self.uri })
    }

    /// `preceding` yields the text before the cursor, nearest character first.
    pub fn completion(
        &self,
        current_text: &str,
        position: Position,
        preceding: impl Iterator<Item = char>,
        trigger: &CompletionContext,
    ) -> Reply<CompletionResponse> {
        let context = normalize_completion_context(preceding, trigger, &self.capabilities);
        self.request(
            current_text,
            "textDocument/completion",
            &json!({
                "textDocument": self.document(),
                "position": position,
                "context": context,
            }),
            |val| Ok(messages::optional(val)?.unwrap_or_else(|| CompletionResponse::Array(vec![]))),
        )
    }

    /// The documentation and details of a completion item, when the server fills them in later.
    pub fn resolve_completion(&self, item: &CompletionItem) -> Option<Reply<CompletionItem>> {
        if !self.capabilities.completion_resolve_provider {
            return None;
        }
        let params = serde_json::to_value(item).ok()?;
        Some(self.conn.request("completionItem/resolve", &params, |val| {
            serde_json::from_value(val).map_err(|e| e.to_string())
        }))
    }

    pub fn signature_help(
        &self,
        current_text: &str,
        position: Position,
        request: &SignatureHelpRequest<'_>,
    ) -> Option<Reply<Option<SignatureHelp>>> {
        if !self.capabilities.signature_help_provider {
            return None;
        }
        let context = json!({
            "triggerKind": request.trigger_kind,
            "triggerCharacter": request.trigger_character,
            "isRetrigger": request.is_retrigger,
            "activeSignatureHelp": request.active_signature_help,
        });
        Some(self.request(
            current_text,
            "textDocument/signatureHelp",
            &json!({
                "textDocument": self.document(),
                "position": position,
                "context": context,
            }),
            |val| Ok(messages::optional(val).ok().flatten()),
        ))
    }

    pub fn hover(&self, current_text: &str, position: Position) -> Reply<Option<Hover>> {
        self.request(
            current_text,
            "textDocument/hover",
            &json!({ "textDocument": self.document(), "position": position }),
            messages::optional,
        )
    }

    pub fn definition(&self, current_text: &str, position: Position) -> Reply<Vec<LocationLink>> {
        self.request(
            current_text,
            "textDocument/definition",
            &json!({ "textDocument": self.document(), "position": position }),
            |val| Ok(messages::definitions(val)),
        )
    }

    pub fn references(
        &self,
        current_text: &str,
        position: Position,
        include_declaration: bool,
    ) -> Option<Reply<Vec<LocationLink>>> {
        if !self.capabilities.references_provider {
            return None;
        }
        Some(self.request(
            current_text,
            "textDocument/references",
            &json!({
                "textDocument": self.document(),
                "position": position,
                "context": { "includeDeclaration": include_declaration },
            }),
            |val| Ok(messages::definitions(val)),
        ))
    }

    pub fn implementation(
        &self,
        current_text: &str,
        position: Position,
    ) -> Option<Reply<Vec<LocationLink>>> {
        if !self.capabilities.implementation_provider {
            return None;
        }
        Some(self.request(
            current_text,
            "textDocument/implementation",
            &json!({
                "textDocument": self.document(),
                "position": position,
            }),
            |val| Ok(messages::definitions(val)),
        ))
    }

    pub fn type_definition(
        &self,
        current_text: &str,
        position: Position,
    ) -> Option<Reply<Vec<LocationLink>>> {
        if !self.capabilities.type_definition_provider {
            return None;
        }
        Some(self.request(
            current_text,
            "textDocument/typeDefinition",
            &json!({
                "textDocument": self.document(),
                "position": position,
            }),
            |val| Ok(messages::definitions(val)),
        ))
    }

    pub fn code_actions(&self, current_text: &str, range: Range) -> Option<Reply<Vec<CodeAction>>> {
        if !self.capabilities.code_action_provider {
            return None;
        }
        let overlapping: Vec<Diagnostic> = self
            .diagnostics
            .lock_recover()
            .get(&canonical_uri_key(&self.uri))
            .map(|diags| {
                diags
                    .iter()
                    .filter(|d| ranges_overlap(d.range, range))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        Some(self.request(
            current_text,
            "textDocument/codeAction",
            &json!({
                "textDocument": self.document(),
                "range": range,
                "context": { "diagnostics": overlapping },
            }),
            messages::code_actions,
        ))
    }

    /// Asks for the edit of an action that came without one and without a command.
    pub fn resolve_code_action(&self, action: &CodeAction) -> Option<Reply<Option<CodeAction>>> {
        if action.edit.is_some()
            || action.command.is_some()
            || !self.capabilities.code_action_resolve_provider
        {
            return None;
        }
        let params = serde_json::to_value(action).ok()?;
        Some(
            self.conn
                .request("codeAction/resolve", &params, messages::optional),
        )
    }

    pub fn execute_command(&self, command: Command) -> Reply<()> {
        self.conn.request(
            "workspace/executeCommand",
            &json!({
                "command": command.command,
                "arguments": command.arguments.unwrap_or_default(),
            }),
            |_| Ok(()),
        )
    }

    pub fn semantic_tokens_legend(&self) -> SemanticTokensLegend {
        self.capabilities
            .semantic_tokens_legend
            .clone()
            .unwrap_or_default()
    }

    pub fn supports_semantic_tokens(&self) -> bool {
        self.capabilities.semantic_tokens_legend.is_some()
            && (self.capabilities.semantic_tokens_range || self.capabilities.semantic_tokens_full)
    }

    /// Sends the unseen edits before semantic tokens are requested: the two requests below may
    /// run one after the other, later.
    pub fn sync(&self, current_text: &str) {
        self.flush(current_text);
    }

    pub fn semantic_tokens_in_range(
        &self,
        start: Position,
        end: Position,
    ) -> Option<Reply<Option<SemanticTokens>>> {
        if !self.capabilities.semantic_tokens_range {
            return None;
        }
        Some(self.conn.request(
            "textDocument/semanticTokens/range",
            &json!({
                "textDocument": self.document(),
                "range": { "start": start, "end": end },
            }),
            messages::optional,
        ))
    }

    /// The whole document's tokens, cut down to those between `start` and `end`.
    pub fn semantic_tokens_full(
        &self,
        start: Position,
        end: Position,
    ) -> Option<Reply<Option<SemanticTokens>>> {
        if !self.capabilities.semantic_tokens_full {
            return None;
        }
        Some(self.conn.request(
            "textDocument/semanticTokens/full",
            &json!({ "textDocument": self.document() }),
            move |val| {
                Ok(messages::optional(val)?
                    .map(|tokens| filter_semantic_tokens_to_range(tokens, start, end)))
            },
        ))
    }

    pub fn document_colors(&self, current_text: &str) -> Option<Reply<Vec<ColorInformation>>> {
        if !self.capabilities.document_color_provider {
            return None;
        }
        Some(self.request(
            current_text,
            "textDocument/documentColor",
            &json!({ "textDocument": self.document() }),
            |val| Ok(serde_json::from_value(val).unwrap_or_default()),
        ))
    }

    pub fn inlay_hints(&self, current_text: &str, range: Range) -> Option<Reply<Vec<InlayHint>>> {
        if !self.capabilities.inlay_hint_provider {
            return None;
        }
        Some(self.request(
            current_text,
            "textDocument/inlayHint",
            &json!({
                "textDocument": self.document(),
                "range": range,
            }),
            |val| {
                messages::optional(val)
                    .map(Option::unwrap_or_default)
                    .map_err(|e| format!("Invalid inlayHint response: {e}"))
            },
        ))
    }

    pub fn document_highlights(
        &self,
        current_text: &str,
        position: Position,
    ) -> Option<Reply<Vec<DocumentHighlight>>> {
        if !self.capabilities.document_highlight_provider {
            return None;
        }
        Some(self.request(
            current_text,
            "textDocument/documentHighlight",
            &json!({
                "textDocument": self.document(),
                "position": position,
            }),
            |val| {
                messages::optional(val)
                    .map(Option::unwrap_or_default)
                    .map_err(|e| format!("Invalid documentHighlight response: {e}"))
            },
        ))
    }
}
