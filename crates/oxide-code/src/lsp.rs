//! The language server protocol client, with no I/O of its own: it writes messages through the
//! sender a [`Connection`] is given, is fed what the server says, and never waits or times out.
//!
//! - [`Client`]: the servers of one Project, their states, capabilities and diagnostics, and
//!   what is asked about a file by path;
//! - [`DocumentSession`]: what the editor asks about one open document;
//! - [`Connection`], [`PendingResponses`] and [`Reply`]: request ids and their answers.
//!
//! Starting and stopping processes (Core), reading their messages, debouncing and timeouts
//! belong to the app.

mod capabilities;
mod client;
mod connection;
mod documents;
mod messages;
mod session;
mod state;
#[cfg(test)]
mod tests;
mod uri;

pub use capabilities::{
    ServerCapabilitiesInfo, active_parameter_byte_range, client_capabilities,
    filter_semantic_tokens_to_range, normalize_completion_context, should_trigger_completion,
    should_trigger_signature_help,
};
pub use client::{Client, FileDiagnostic, FormatOptions, Startup, sort_diagnostics_by_span};
pub use connection::{Connection, PendingResponses, Reply};
pub use session::{DocumentSession, SignatureHelpRequest};
pub use state::{
    LanguageServerState, LanguageServerStatus, classify_server_failure, not_installed_state,
    rust_analyzer_settings, server_binary_display_name, server_language_display_name,
};
pub use uri::{canonical_uri_key, simplify_verbatim_path};
