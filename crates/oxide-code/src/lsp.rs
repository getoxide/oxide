//! The language server protocol client, with no I/O of its own.

mod capabilities;
mod state;
mod uri;

pub use capabilities::{
    ServerCapabilitiesInfo, active_parameter_byte_range, client_capabilities,
    filter_semantic_tokens_to_range, normalize_completion_context, should_trigger_completion,
    should_trigger_signature_help,
};
pub use state::{
    LanguageServerState, LanguageServerStatus, classify_server_failure, not_installed_state,
    server_binary_display_name, server_language_display_name,
};
pub use uri::{canonical_uri_key, simplify_verbatim_path};
