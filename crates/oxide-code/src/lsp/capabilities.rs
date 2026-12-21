//! What a server and this client can do, and the rules that follow from it.

use lsp_types::{
    CodeActionProviderCapability, ColorProviderCapability, CompletionContext,
    CompletionTriggerKind, OneOf, ParameterLabel, Position, SemanticToken, SemanticTokens,
    SemanticTokensFullOptions, SemanticTokensLegend, SemanticTokensServerCapabilities,
    ServerCapabilities, SignatureInformation,
};
use serde_json::{Value, json};

#[derive(Debug, Clone, Default)]
pub struct ServerCapabilitiesInfo {
    pub raw: ServerCapabilities,
    pub completion_trigger_characters: Vec<String>,
    pub completion_resolve_provider: bool,
    pub signature_help_provider: bool,
    pub signature_help_trigger_characters: Vec<String>,
    pub signature_help_retrigger_characters: Vec<String>,
    pub semantic_tokens_legend: Option<SemanticTokensLegend>,
    pub semantic_tokens_full: bool,
    pub semantic_tokens_range: bool,
    pub code_action_provider: bool,
    pub code_action_resolve_provider: bool,
    pub document_color_provider: bool,
    pub document_symbol_provider: bool,
    pub rename_provider: bool,
    pub rename_prepare_provider: bool,
    pub document_formatting_provider: bool,
    pub document_range_formatting_provider: bool,
    pub references_provider: bool,
    pub implementation_provider: bool,
    pub type_definition_provider: bool,
    pub workspace_symbol_provider: bool,
    pub inlay_hint_provider: bool,
    pub document_highlight_provider: bool,
}

impl ServerCapabilitiesInfo {
    pub fn from_initialize_result(result: &Value) -> Self {
        let raw = result
            .get("capabilities")
            .and_then(|caps| serde_json::from_value::<ServerCapabilities>(caps.clone()).ok())
            .unwrap_or_default();

        let completion_trigger_characters = raw
            .completion_provider
            .as_ref()
            .and_then(|c| c.trigger_characters.clone())
            .unwrap_or_default();
        let completion_resolve_provider = raw
            .completion_provider
            .as_ref()
            .and_then(|c| c.resolve_provider)
            .unwrap_or(false);

        let signature_help_provider = raw.signature_help_provider.is_some();
        let signature_help_trigger_characters = raw
            .signature_help_provider
            .as_ref()
            .and_then(|s| s.trigger_characters.clone())
            .unwrap_or_default();
        let signature_help_retrigger_characters = raw
            .signature_help_provider
            .as_ref()
            .and_then(|s| s.retrigger_characters.clone())
            .unwrap_or_default();

        let (semantic_tokens_legend, semantic_tokens_full, semantic_tokens_range) =
            match raw.semantic_tokens_provider.as_ref() {
                Some(SemanticTokensServerCapabilities::SemanticTokensOptions(opts)) => (
                    Some(opts.legend.clone()),
                    matches!(
                        opts.full,
                        Some(SemanticTokensFullOptions::Bool(true))
                            | Some(SemanticTokensFullOptions::Delta { .. })
                    ),
                    opts.range.unwrap_or(false),
                ),
                Some(SemanticTokensServerCapabilities::SemanticTokensRegistrationOptions(opts)) => {
                    let o = &opts.semantic_tokens_options;
                    (
                        Some(o.legend.clone()),
                        matches!(
                            o.full,
                            Some(SemanticTokensFullOptions::Bool(true))
                                | Some(SemanticTokensFullOptions::Delta { .. })
                        ),
                        o.range.unwrap_or(false),
                    )
                }
                None => (None, false, false),
            };

        let (code_action_provider, code_action_resolve_provider) =
            match raw.code_action_provider.as_ref() {
                Some(CodeActionProviderCapability::Simple(enabled)) => (*enabled, false),
                Some(CodeActionProviderCapability::Options(opts)) => {
                    (true, opts.resolve_provider.unwrap_or(false))
                }
                None => (false, false),
            };

        let document_color_provider = match raw.color_provider.as_ref() {
            Some(ColorProviderCapability::Simple(enabled)) => *enabled,
            Some(_) => true,
            None => false,
        };

        let document_symbol_provider = match raw.document_symbol_provider.as_ref() {
            Some(OneOf::Left(enabled)) => *enabled,
            Some(OneOf::Right(_)) => true,
            None => false,
        };

        let (rename_provider, rename_prepare_provider) = match raw.rename_provider.as_ref() {
            Some(OneOf::Left(enabled)) => (*enabled, false),
            Some(OneOf::Right(opts)) => (true, opts.prepare_provider.unwrap_or(false)),
            None => (false, false),
        };

        let document_formatting_provider = match raw.document_formatting_provider.as_ref() {
            Some(OneOf::Left(enabled)) => *enabled,
            Some(OneOf::Right(_)) => true,
            None => false,
        };

        let document_range_formatting_provider =
            match raw.document_range_formatting_provider.as_ref() {
                Some(OneOf::Left(enabled)) => *enabled,
                Some(OneOf::Right(_)) => true,
                None => false,
            };

        let references_provider = match raw.references_provider.as_ref() {
            Some(OneOf::Left(enabled)) => *enabled,
            Some(OneOf::Right(_)) => true,
            None => false,
        };

        let implementation_provider = match raw.implementation_provider.as_ref() {
            Some(lsp_types::ImplementationProviderCapability::Simple(enabled)) => *enabled,
            Some(_) => true,
            None => false,
        };

        let type_definition_provider = match raw.type_definition_provider.as_ref() {
            Some(lsp_types::TypeDefinitionProviderCapability::Simple(enabled)) => *enabled,
            Some(_) => true,
            None => false,
        };

        let workspace_symbol_provider = match raw.workspace_symbol_provider.as_ref() {
            Some(OneOf::Left(enabled)) => *enabled,
            Some(OneOf::Right(_)) => true,
            None => false,
        };

        let inlay_hint_provider = match raw.inlay_hint_provider.as_ref() {
            Some(OneOf::Left(enabled)) => *enabled,
            Some(OneOf::Right(_)) => true,
            None => false,
        };

        let document_highlight_provider = match raw.document_highlight_provider.as_ref() {
            Some(OneOf::Left(enabled)) => *enabled,
            Some(OneOf::Right(_)) => true,
            None => false,
        };

        Self {
            raw,
            completion_trigger_characters,
            completion_resolve_provider,
            signature_help_provider,
            signature_help_trigger_characters,
            signature_help_retrigger_characters,
            semantic_tokens_legend,
            semantic_tokens_full,
            semantic_tokens_range,
            code_action_provider,
            code_action_resolve_provider,
            document_color_provider,
            document_symbol_provider,
            rename_provider,
            rename_prepare_provider,
            document_formatting_provider,
            document_range_formatting_provider,
            references_provider,
            implementation_provider,
            type_definition_provider,
            workspace_symbol_provider,
            inlay_hint_provider,
            document_highlight_provider,
        }
    }
}

pub fn should_trigger_completion(new_text: &str, caps: &ServerCapabilitiesInfo) -> bool {
    if new_text.is_empty() || new_text.chars().all(char::is_whitespace) {
        return false;
    }
    if caps
        .completion_trigger_characters
        .iter()
        .any(|trigger| trigger == new_text || trigger.ends_with(new_text))
    {
        return true;
    }
    !new_text.contains('\n')
        && !new_text.contains('\r')
        && new_text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Normalizes an editor-provided `CompletionContext` so normal identifier typing
/// sends `INVOKED` rather than `TRIGGER_CHARACTER` with the whole typed prefix.
/// `preceding` yields the text before the cursor, nearest character first.
pub fn normalize_completion_context(
    preceding: impl Iterator<Item = char>,
    trigger: &CompletionContext,
    caps: &ServerCapabilitiesInfo,
) -> CompletionContext {
    if trigger.trigger_kind != CompletionTriggerKind::TRIGGER_CHARACTER {
        return trigger.clone();
    }
    let mut tail: Vec<char> = preceding.take(8).collect();
    tail.reverse();
    let tail: String = tail.into_iter().collect();
    let matched = caps
        .completion_trigger_characters
        .iter()
        .filter(|tc| !tc.is_empty() && tail.ends_with(tc.as_str()))
        .max_by_key(|tc| tc.len());
    match matched {
        Some(tc) => CompletionContext {
            trigger_kind: CompletionTriggerKind::TRIGGER_CHARACTER,
            trigger_character: Some(tc.clone()),
        },
        None => CompletionContext {
            trigger_kind: CompletionTriggerKind::INVOKED,
            trigger_character: None,
        },
    }
}

pub fn should_trigger_signature_help(inserted: &str, caps: &ServerCapabilitiesInfo) -> bool {
    if !caps.signature_help_provider || inserted.is_empty() {
        return false;
    }
    if caps.signature_help_trigger_characters.is_empty()
        && caps.signature_help_retrigger_characters.is_empty()
    {
        return matches!(inserted, "(" | ",");
    }
    caps.signature_help_trigger_characters
        .iter()
        .chain(caps.signature_help_retrigger_characters.iter())
        .any(|ch| ch == inserted)
}

fn utf16_offset_to_byte_offset(s: &str, target: u32) -> Option<usize> {
    if target == 0 {
        return Some(0);
    }
    let mut utf16 = 0u32;
    for (byte_idx, ch) in s.char_indices() {
        if utf16 == target {
            return Some(byte_idx);
        }
        utf16 += ch.len_utf16() as u32;
        if utf16 == target {
            return Some(byte_idx + ch.len_utf8());
        }
        if utf16 > target {
            return None;
        }
    }
    None
}

pub fn active_parameter_byte_range(
    sig: &SignatureInformation,
    active_param: Option<u32>,
) -> Option<std::ops::Range<usize>> {
    let idx = active_param? as usize;
    let param = sig.parameters.as_ref()?.get(idx)?;
    match &param.label {
        ParameterLabel::LabelOffsets([start, end]) => {
            let s = utf16_offset_to_byte_offset(&sig.label, *start)?;
            let e = utf16_offset_to_byte_offset(&sig.label, *end)?;
            (s < e && e <= sig.label.len()).then_some(s..e)
        }
        ParameterLabel::Simple(name) if !name.is_empty() => {
            let start = sig.label.find(name.as_str())?;
            Some(start..start + name.len())
        }
        ParameterLabel::Simple(_) => None,
    }
}

pub fn filter_semantic_tokens_to_range(
    tokens: SemanticTokens,
    start_pos: Position,
    end_pos: Position,
) -> SemanticTokens {
    let mut line = 0u32;
    let mut start = 0u32;
    let mut prev_kept_line = 0u32;
    let mut prev_kept_start = 0u32;
    let mut out = Vec::new();

    for tok in tokens.data {
        line += tok.delta_line;
        start = if tok.delta_line == 0 {
            start + tok.delta_start
        } else {
            tok.delta_start
        };
        let after_start = line > start_pos.line
            || (line == start_pos.line && start.saturating_add(tok.length) > start_pos.character);
        let before_end = line < end_pos.line || (line == end_pos.line && start < end_pos.character);
        if after_start && before_end {
            let delta_line = line - prev_kept_line;
            let delta_start = if delta_line == 0 {
                start - prev_kept_start
            } else {
                start
            };
            out.push(SemanticToken {
                delta_line,
                delta_start,
                length: tok.length,
                token_type: tok.token_type,
                token_modifiers_bitset: tok.token_modifiers_bitset,
            });
            prev_kept_line = line;
            prev_kept_start = start;
        }
    }

    SemanticTokens {
        result_id: tokens.result_id,
        data: out,
    }
}

pub fn client_capabilities() -> Value {
    json!({
        "textDocument": {
            "completion": {
                "completionItem": {
                    "snippetSupport": true,
                    "resolveSupport": {
                        "properties": ["documentation", "detail", "additionalTextEdits"]
                    }
                }
            },
            "hover": { "contentFormat": ["markdown", "plaintext"] },
            "definition": { "linkSupport": true },
            "references": { "dynamicRegistration": false },
            "implementation": { "linkSupport": true },
            "typeDefinition": { "linkSupport": true },
            "codeAction": {
                "codeActionLiteralSupport": {
                    "codeActionKind": {
                        "valueSet": ["quickfix", "refactor", "source"]
                    }
                },
                "resolveSupport": {
                    "properties": ["edit"]
                }
            },
            "signatureHelp": {
                "signatureInformation": {
                    "documentationFormat": ["markdown", "plaintext"],
                    "parameterInformation": { "labelOffsetSupport": true }
                }
            },
            "documentSymbol": {
                "hierarchicalDocumentSymbolSupport": true
            },
            "rename": {
                "prepareSupport": true
            },
            "formatting": {
                "dynamicRegistration": false
            },
            "rangeFormatting": {
                "dynamicRegistration": false
            },
            "documentHighlight": {
                "dynamicRegistration": false
            },
            "inlayHint": {
                "dynamicRegistration": false
            },
            "semanticTokens": {
                "requests": {
                    "range": true,
                    "full": { "delta": false }
                },
                "tokenTypes": [
                    "namespace", "type", "class", "enum", "interface", "struct",
                    "typeParameter", "parameter", "variable", "property", "enumMember",
                    "event", "function", "method", "macro", "keyword", "modifier",
                    "comment", "string", "number", "regexp", "operator", "decorator"
                ],
                "tokenModifiers": [
                    "declaration", "definition", "readonly", "static", "deprecated",
                    "abstract", "async", "modification", "documentation", "defaultLibrary"
                ],
                "formats": ["relative"]
            },
            "publishDiagnostics": {
                "relatedInformation": true,
                "tagSupport": { "valueSet": [1, 2] }
            }
        },
        "workspace": {
            "symbol": {
                "dynamicRegistration": false
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_capabilities_from_initialize_result() {
        let init_result = json!({
            "capabilities": {
                "completionProvider": {
                    "triggerCharacters": [".", "::"],
                    "resolveProvider": true
                },
                "signatureHelpProvider": {
                    "triggerCharacters": ["(", ","],
                    "retriggerCharacters": [","]
                },
                "semanticTokensProvider": {
                    "legend": {
                        "tokenTypes": ["function", "variable"],
                        "tokenModifiers": ["declaration"]
                    },
                    "range": true,
                    "full": { "delta": false }
                },
                "codeActionProvider": true,
                "colorProvider": true,
                "documentSymbolProvider": true,
                "renameProvider": { "prepareProvider": true },
                "documentFormattingProvider": true,
                "documentRangeFormattingProvider": true,
                "referencesProvider": true,
                "implementationProvider": { "id": "impl" },
                "typeDefinitionProvider": true,
                "workspaceSymbolProvider": true,
                "inlayHintProvider": { "resolveProvider": false },
                "documentHighlightProvider": true
            }
        });

        let caps = ServerCapabilitiesInfo::from_initialize_result(&init_result);
        assert_eq!(caps.completion_trigger_characters, vec![".", "::"]);
        assert!(caps.completion_resolve_provider);
        assert_eq!(caps.signature_help_trigger_characters, vec!["(", ","]);
        assert_eq!(caps.signature_help_retrigger_characters, vec![","]);
        let legend = caps.semantic_tokens_legend.expect("semantic tokens legend");
        assert_eq!(legend.token_types.len(), 2);
        assert!(caps.semantic_tokens_range);
        assert!(caps.semantic_tokens_full);
        assert!(caps.code_action_provider);
        assert!(caps.document_color_provider);
        assert!(caps.document_symbol_provider);
        assert!(caps.rename_provider);
        assert!(caps.rename_prepare_provider);
        assert!(caps.document_formatting_provider);
        assert!(caps.document_range_formatting_provider);
        assert!(caps.references_provider);
        assert!(caps.implementation_provider);
        assert!(caps.type_definition_provider);
        assert!(caps.workspace_symbol_provider);
        assert!(caps.inlay_hint_provider);
        assert!(caps.document_highlight_provider);
    }

    #[test]
    fn completion_trigger_matches_identifiers_and_server_triggers_not_whitespace() {
        let caps = ServerCapabilitiesInfo {
            completion_trigger_characters: vec![".".to_string(), ":".to_string()],
            ..Default::default()
        };
        assert!(should_trigger_completion("p", &caps));
        assert!(should_trigger_completion("_", &caps));
        assert!(should_trigger_completion("3", &caps));
        assert!(should_trigger_completion(".", &caps));
        assert!(should_trigger_completion(":", &caps));
        assert!(!should_trigger_completion(" ", &caps));
        assert!(!should_trigger_completion("\n", &caps));
        assert!(!should_trigger_completion("\t", &caps));
        assert!(!should_trigger_completion("", &caps));
        assert!(!should_trigger_completion(";", &caps));
    }

    #[test]
    fn normalize_completion_context_distinguishes_identifier_typing_from_triggers() {
        let caps = ServerCapabilitiesInfo {
            completion_trigger_characters: vec![".".to_string(), "::".to_string()],
            ..Default::default()
        };

        let ctx_ident = CompletionContext {
            trigger_kind: CompletionTriggerKind::TRIGGER_CHARACTER,
            trigger_character: Some("us".to_string()),
        };
        let norm_ident = normalize_completion_context("us".chars().rev(), &ctx_ident, &caps);
        assert_eq!(norm_ident.trigger_kind, CompletionTriggerKind::INVOKED);
        assert_eq!(norm_ident.trigger_character, None);

        let norm_dot = normalize_completion_context("foo.".chars().rev(), &ctx_ident, &caps);
        assert_eq!(
            norm_dot.trigger_kind,
            CompletionTriggerKind::TRIGGER_CHARACTER
        );
        assert_eq!(norm_dot.trigger_character.as_deref(), Some("."));

        let norm_colon = normalize_completion_context("std::".chars().rev(), &ctx_ident, &caps);
        assert_eq!(
            norm_colon.trigger_kind,
            CompletionTriggerKind::TRIGGER_CHARACTER
        );
        assert_eq!(norm_colon.trigger_character.as_deref(), Some("::"));

        let ctx_invoked = CompletionContext {
            trigger_kind: CompletionTriggerKind::INVOKED,
            trigger_character: None,
        };
        let norm_invoked = normalize_completion_context("foo.".chars().rev(), &ctx_invoked, &caps);
        assert_eq!(norm_invoked.trigger_kind, CompletionTriggerKind::INVOKED);
        assert_eq!(norm_invoked.trigger_character, None);
    }

    #[test]
    fn signature_help_trigger_respects_capability_and_defaults() {
        let disabled = ServerCapabilitiesInfo::default();
        assert!(!disabled.signature_help_provider);
        assert!(!should_trigger_signature_help("(", &disabled));
        assert!(!should_trigger_signature_help(",", &disabled));

        let default_enabled = ServerCapabilitiesInfo::from_initialize_result(&json!({
            "capabilities": { "signatureHelpProvider": {} }
        }));
        assert!(default_enabled.signature_help_provider);
        assert!(should_trigger_signature_help("(", &default_enabled));
        assert!(should_trigger_signature_help(",", &default_enabled));
        assert!(!should_trigger_signature_help("a", &default_enabled));

        let custom = ServerCapabilitiesInfo::from_initialize_result(&json!({
            "capabilities": {
                "signatureHelpProvider": {
                    "triggerCharacters": ["<"],
                    "retriggerCharacters": [";"]
                }
            }
        }));
        assert!(should_trigger_signature_help("<", &custom));
        assert!(should_trigger_signature_help(";", &custom));
        assert!(!should_trigger_signature_help("(", &custom));
    }

    #[test]
    fn active_parameter_byte_range_handles_offsets_and_simple_labels() {
        let sig_offsets = SignatureInformation {
            label: "fn greet(name: &str, count: usize)".to_string(),
            documentation: None,
            parameters: Some(vec![
                lsp_types::ParameterInformation {
                    label: ParameterLabel::LabelOffsets([9, 19]),
                    documentation: None,
                },
                lsp_types::ParameterInformation {
                    label: ParameterLabel::LabelOffsets([21, 33]),
                    documentation: None,
                },
            ]),
            active_parameter: None,
        };
        let r0 = active_parameter_byte_range(&sig_offsets, Some(0)).unwrap();
        assert_eq!(&sig_offsets.label[r0], "name: &str");
        let r1 = active_parameter_byte_range(&sig_offsets, Some(1)).unwrap();
        assert_eq!(&sig_offsets.label[r1], "count: usize");
        assert!(active_parameter_byte_range(&sig_offsets, Some(2)).is_none());

        let sig_simple = SignatureInformation {
            label: "add(a, b)".to_string(),
            documentation: None,
            parameters: Some(vec![
                lsp_types::ParameterInformation {
                    label: ParameterLabel::Simple("a".to_string()),
                    documentation: None,
                },
                lsp_types::ParameterInformation {
                    label: ParameterLabel::Simple("b".to_string()),
                    documentation: None,
                },
            ]),
            active_parameter: None,
        };
        let r_b = active_parameter_byte_range(&sig_simple, Some(1)).unwrap();
        assert_eq!(&sig_simple.label[r_b], "b");
    }

    #[test]
    fn filter_semantic_tokens_to_range_preserves_delta_encoding() {
        let tokens = SemanticTokens {
            result_id: None,
            data: vec![
                SemanticToken {
                    delta_line: 0,
                    delta_start: 3,
                    length: 1,
                    token_type: 0,
                    token_modifiers_bitset: 0,
                },
                SemanticToken {
                    delta_line: 1,
                    delta_start: 3,
                    length: 1,
                    token_type: 0,
                    token_modifiers_bitset: 0,
                },
                SemanticToken {
                    delta_line: 1,
                    delta_start: 3,
                    length: 1,
                    token_type: 0,
                    token_modifiers_bitset: 0,
                },
            ],
        };
        // Keep only line 1 ("fn b() {}\n", bytes 10..20)
        let filtered =
            filter_semantic_tokens_to_range(tokens, Position::new(1, 0), Position::new(2, 0));
        assert_eq!(filtered.data.len(), 1);
        assert_eq!(filtered.data[0].delta_line, 1);
        assert_eq!(filtered.data[0].delta_start, 3);
        assert_eq!(filtered.data[0].length, 1);
    }
}
