//! The client against a recorded wire: no process, no GPUI.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use lsp_types::{CompletionContext, CompletionResponse, CompletionTriggerKind, Position, Range};
use oxide_core::LockExt as _;
use serde_json::{Value, json};

use super::*;

/// The other end of a connection: what was sent to it and the responses it still owes.
struct Server {
    sent: Arc<Mutex<Vec<Value>>>,
    pending: PendingResponses,
}

impl Server {
    fn connection(server_id: u32) -> (Self, Connection) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let pending = PendingResponses::default();
        let wire = Arc::clone(&sent);
        let connection = Connection::new(
            server_id,
            pending.clone(),
            move |message| {
                wire.lock_recover()
                    .push(serde_json::from_str(message).unwrap());
                Ok(())
            },
            (),
        );
        (Self { sent, pending }, connection)
    }

    fn take(&self) -> Vec<Value> {
        std::mem::take(&mut *self.sent.lock_recover())
    }

    fn methods(&self) -> Vec<String> {
        self.take()
            .iter()
            .map(|m| m["method"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    fn send(&self, client: &mut Client, generation: u64, message: &Value) -> bool {
        client.handle_server_message(
            "rust",
            generation,
            &self.pending,
            &message.to_string(),
            |uri| format!("located {uri}"),
        )
    }
}

fn poll<F: Future + Unpin>(future: &mut F) -> Option<F::Output> {
    match Pin::new(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

fn root() -> &'static str {
    if cfg!(windows) { "C:\\repo" } else { "/repo" }
}

/// A client whose Rust server answered `initialize` with `capabilities`.
fn ready(capabilities: &Value) -> (Client, Server, u64) {
    let mut client = Client::new(root().to_string());
    let generation = client.begin_start("rust");
    let (server, connection) = Server::connection(7);
    let mut reply = client.connect("rust", connection, &json!({}), 42);
    server.send(
        &mut client,
        generation,
        &json!({"id": 1, "result": {"capabilities": capabilities}}),
    );
    let result = poll(&mut reply).expect("initialize answered");
    assert_eq!(
        client.finish_start("rust", generation, result),
        Startup::Ready
    );
    server.take();
    (client, server, generation)
}

#[test]
fn starting_a_server_initializes_it_and_then_opens_the_queued_documents() {
    let mut client = Client::new(root().to_string());
    assert!(client.did_open("src/main.rs", "rust", "rust", "fn main() {}".into()));
    let generation = client.begin_start("rust");
    assert_eq!(
        client.state_for("rust").status,
        LanguageServerStatus::Connecting
    );
    assert!(!client.did_open("src/view.tsx", "tsx", "rust", String::new()));

    let (server, connection) = Server::connection(7);
    let mut reply = client.connect("rust", connection, &json!({"a": 1}), 42);
    let initialize = server.take().remove(0);
    assert_eq!(initialize["id"], 1);
    assert_eq!(initialize["method"], "initialize");
    assert_eq!(initialize["params"]["processId"], 42);
    assert_eq!(
        initialize["params"]["initializationOptions"],
        json!({"a": 1})
    );
    assert_eq!(initialize["params"]["capabilities"], client_capabilities());
    assert!(
        initialize["params"]["rootUri"]
            .as_str()
            .unwrap()
            .starts_with("file:///")
    );
    assert!(poll(&mut reply).is_none());

    server.send(
        &mut client,
        generation,
        &json!({"id": 1, "result": {"capabilities": {"renameProvider": true}}}),
    );
    let result = poll(&mut reply).expect("initialize answered");
    assert_eq!(
        client.finish_start("rust", generation, result),
        Startup::Ready
    );

    assert_eq!(client.state_for("rust").status, LanguageServerStatus::Ready);
    assert_eq!(client.rename_support("rust"), Some((true, false)));
    let sent = server.take();
    assert_eq!(sent[0]["method"], "initialized");
    assert_eq!(sent[1]["method"], "textDocument/didOpen");
    assert_eq!(sent[1]["params"]["textDocument"]["languageId"], "rust");
    assert_eq!(sent[1]["params"]["textDocument"]["version"], 1);
    assert_eq!(
        sent[2]["params"]["textDocument"]["languageId"],
        "typescriptreact"
    );
}

#[test]
fn a_failed_initialize_drops_the_server_and_says_why() {
    let mut client = Client::new(root().to_string());
    let generation = client.begin_start("rust");
    let (server, connection) = Server::connection(7);
    let mut reply = client.connect("rust", connection, &json!({}), 42);
    server.send(
        &mut client,
        generation,
        &json!({"id": 1, "error": {"message": "permission denied"}}),
    );
    let result = poll(&mut reply).unwrap();
    assert_eq!(result, Err("permission denied".to_string()));

    assert_eq!(
        client.finish_start("rust", generation, result),
        Startup::Failed { stop: Some(7) }
    );
    assert_eq!(
        client.state_for("rust"),
        classify_server_failure("rust", Some("permission denied"))
    );
    assert!(client.session("rust", "src/main.rs").is_none());
}

#[test]
fn answers_of_a_replaced_start_are_ignored() {
    let mut client = Client::new(root().to_string());
    let first = client.begin_start("rust");
    let second = client.begin_start("rust");
    assert!(!client.is_current("rust", first));
    assert!(client.is_current("rust", second));
    assert_eq!(
        client.finish_start("rust", first, Ok(json!({}))),
        Startup::Stale
    );
    assert!(!client.start_failed("rust", first, "boom"));
    assert!(!client.not_installed("rust", first));
    assert!(client.not_installed("rust", second));
    assert_eq!(client.state_for("rust"), not_installed_state("rust"));
}

#[test]
fn an_exited_server_fails_the_requests_it_still_owes() {
    let (mut client, server, generation) = ready(&json!({}));
    let session = client.session("rust", "src/main.rs").unwrap();
    let mut hover = session.hover("", Position::new(0, 0));

    let changed = server.send(
        &mut client,
        generation,
        &json!({"method": "$/oxide/serverExited", "params": {"message": "segfault"}}),
    );

    assert!(changed);
    assert_eq!(
        poll(&mut hover),
        Some(Err("Language server exited".to_string()))
    );
    assert_eq!(
        client.state_for("rust"),
        classify_server_failure("rust", Some("segfault"))
    );
    assert!(client.session("rust", "src/main.rs").is_none());
    assert!(!client.is_current("rust", generation));
}

#[test]
fn a_request_first_sends_the_edits_the_server_has_not_seen() {
    let (mut client, server, _) = ready(&json!({}));
    assert!(!client.did_open("a.rs", "rust", "rust", "one".into()));
    server.take();
    let session = client.session("rust", "a.rs").unwrap();

    drop(session.hover("one", Position::new(0, 0)));
    assert_eq!(server.methods(), ["textDocument/hover"]);

    drop(session.hover("two", Position::new(0, 1)));
    let sent = server.take();
    assert_eq!(sent[0]["method"], "textDocument/didChange");
    assert_eq!(sent[0]["params"]["textDocument"]["version"], 2);
    assert_eq!(
        sent[0]["params"]["contentChanges"],
        json!([{"text": "two"}])
    );
    assert_eq!(sent[1]["method"], "textDocument/hover");
    assert_eq!(
        sent[1]["params"]["position"],
        json!({"line": 0, "character": 1})
    );

    assert!(client.queue_change("a.rs", "three".into()));
    client.flush_change("rust", &client.file_uri("a.rs"));
    let sent = server.take();
    assert_eq!(sent[0]["params"]["textDocument"]["version"], 3);
    assert!(!client.queue_change("a.rs", "three".into()));

    client.did_save("a.rs", "rust", "four");
    assert_eq!(
        server.methods(),
        ["textDocument/didChange", "textDocument/didSave"]
    );
    client.did_close("a.rs", Some("rust"));
    assert_eq!(server.methods(), ["textDocument/didClose"]);
}

#[test]
fn published_diagnostics_are_kept_per_file_until_it_closes() {
    let (mut client, server, generation) = ready(&json!({"codeActionProvider": true}));
    let uri = client.file_uri("a.rs");
    let diagnostic = json!({
        "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 3}},
        "message": "unused"
    });

    assert!(server.send(
        &mut client,
        generation,
        &json!({
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": [diagnostic]}
        }),
    ));

    assert_eq!(client.diagnostics_for_uri(&uri)[0].message, "unused");
    let all = client.all_diagnostics();
    assert_eq!(all[0].path, format!("located {uri}"));

    let session = client.session("rust", "a.rs").unwrap();
    let range = |line| Range::new(Position::new(line, 0), Position::new(line, 1));
    drop(session.code_actions("", range(1)));
    let sent = server.take().pop().unwrap();
    assert_eq!(
        sent["params"]["context"]["diagnostics"][0]["message"],
        "unused"
    );
    drop(session.code_actions("", range(5)));
    let sent = server.take().pop().unwrap();
    assert_eq!(sent["params"]["context"]["diagnostics"], json!([]));

    client.did_close("a.rs", Some("rust"));
    assert!(client.diagnostics_for_uri(&uri).is_empty());
    assert!(client.all_diagnostics().is_empty());
}

#[test]
fn responses_become_plain_results() {
    let (mut client, server, generation) = ready(&json!({"codeActionProvider": true}));
    let session = client.session("rust", "a.rs").unwrap();
    let range = json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}});
    let mut respond = |id: i64, result: Value| {
        server.send(
            &mut client,
            generation,
            &json!({"id": id, "result": result}),
        );
    };

    let mut definition = session.definition("", Position::new(0, 0));
    respond(2, json!({"uri": "file:///a.rs", "range": range}));
    let links = poll(&mut definition).unwrap().unwrap();
    assert_eq!(links[0].target_uri.as_str(), "file:///a.rs");
    assert_eq!(links[0].target_selection_range, links[0].target_range);

    let mut actions = session.code_actions("", Range::default()).unwrap();
    respond(3, json!([{"title": "Run", "command": "run"}]));
    let actions = poll(&mut actions).unwrap().unwrap();
    assert_eq!(actions[0].command.as_ref().unwrap().command, "run");

    let context = CompletionContext {
        trigger_kind: CompletionTriggerKind::INVOKED,
        trigger_character: None,
    };
    let mut completion = session.completion("", Position::new(0, 0), "".chars(), &context);
    respond(4, Value::Null);
    assert!(matches!(
        poll(&mut completion),
        Some(Ok(CompletionResponse::Array(items))) if items.is_empty()
    ));

    let mut hover = session.hover("", Position::new(0, 0));
    respond(5, Value::Null);
    assert_eq!(poll(&mut hover), Some(Ok(None)));
}

#[test]
fn requests_a_server_does_not_offer_are_not_sent() {
    let (client, server, _) = ready(&json!({}));
    let session = client.session("rust", "a.rs").unwrap();
    assert!(session.code_actions("", Range::default()).is_none());
    assert!(session.document_colors("").is_none());
    assert!(!session.supports_semantic_tokens());
    assert!(
        client
            .format_document(
                "rust",
                "a.rs",
                "",
                FormatOptions {
                    tab_size: 4,
                    insert_spaces: true
                }
            )
            .is_none()
    );
    assert!(
        client
            .rename("rust", "a.rs", "", Position::new(0, 0), "x")
            .is_none()
    );
    assert_eq!(
        client.document_symbols("rust", "a.rs", None).err(),
        Some("Active language server does not support document symbols.".to_string())
    );
    assert_eq!(
        client.document_symbols("python", "a.py", None).err(),
        Some("No active language server for this file.".to_string())
    );
    assert!(server.take().is_empty());
}

#[test]
fn resetting_forgets_every_server_and_returns_them_to_be_stopped() {
    let (mut client, _server, generation) = ready(&json!({}));
    assert_eq!(client.reset(), [7]);
    assert!(client.states().is_empty());
    assert!(client.capabilities_for("rust").is_none());
    assert!(!client.is_current("rust", generation));
}

#[test]
fn publish_diagnostics_sorts_out_of_order_and_overlapping_spans() {
    let (mut client, server, generation) = ready(&json!({}));
    let uri = client.file_uri("src/main.rs");

    server.send(
        &mut client,
        generation,
        &json!({
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": uri,
                "diagnostics": [
                    {
                        "range": {"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 5}},
                        "severity": 1,
                        "message": "later"
                    },
                    {
                        "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 10}},
                        "severity": 2,
                        "message": "overlap-wide-warn"
                    },
                    {
                        "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 6}},
                        "severity": 2,
                        "message": "overlap-narrow-warn"
                    },
                    {
                        "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 6}},
                        "severity": 1,
                        "message": "overlap-narrow-error"
                    },
                    {
                        "range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 8}},
                        "severity": 3,
                        "message": "earliest"
                    }
                ]
            }
        }),
    );

    let msgs: Vec<String> = client
        .diagnostics_for_uri(&uri)
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert_eq!(
        msgs,
        vec![
            "earliest",
            "overlap-narrow-error",
            "overlap-narrow-warn",
            "overlap-wide-warn",
            "later",
        ]
    );
}

#[test]
fn clear_diagnostics_for_uri_removes_only_target_uri() {
    let (mut client, server, generation) = ready(&json!({}));
    let uri_a = client.file_uri("src/a.rs");
    let uri_b = client.file_uri("src/b.rs");

    for (uri, msg) in [(&uri_a, "err-a"), (&uri_b, "err-b")] {
        server.send(
            &mut client,
            generation,
            &json!({
                "method": "textDocument/publishDiagnostics",
                "params": {
                    "uri": uri,
                    "diagnostics": [
                        {
                            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}},
                            "severity": 1,
                            "message": msg
                        }
                    ]
                }
            }),
        );
    }

    client.clear_diagnostics_for_uri(&uri_a);
    assert!(client.diagnostics_for_uri(&uri_a).is_empty());
    assert_eq!(client.diagnostics_for_uri(&uri_b).len(), 1);
}

#[test]
fn references_implementation_type_definition_and_workspace_symbols_respect_capabilities() {
    let (client, server, _) = ready(&json!({}));
    let session = client.session("rust", "a.rs").unwrap();
    assert!(session.references("", Position::new(0, 0), true).is_none());
    assert!(session.implementation("", Position::new(0, 0)).is_none());
    assert!(session.type_definition("", Position::new(0, 0)).is_none());
    assert!(client.workspace_symbols("rust", "foo").is_err());
    assert!(server.take().is_empty());

    let (mut client, server, generation) = ready(&json!({
        "referencesProvider": true,
        "implementationProvider": true,
        "typeDefinitionProvider": true,
        "workspaceSymbolProvider": true
    }));
    let session = client.session("rust", "a.rs").unwrap();
    let range = json!({"start": {"line": 2, "character": 4}, "end": {"line": 2, "character": 9}});
    let mut respond = |id: i64, result: Value| {
        server.send(
            &mut client,
            generation,
            &json!({"id": id, "result": result}),
        );
    };

    let mut refs = session.references("", Position::new(0, 0), true).unwrap();
    let sent = server.take();
    assert_eq!(sent[0]["method"], "textDocument/references");
    assert_eq!(sent[0]["params"]["context"]["includeDeclaration"], true);
    respond(
        2,
        json!([
            {"uri": "file:///a.rs", "range": range},
            {"uri": "file:///b.rs", "range": range}
        ]),
    );
    let ref_locs = poll(&mut refs).unwrap().unwrap();
    assert_eq!(ref_locs.len(), 2);
    assert_eq!(ref_locs[0].target_uri.as_str(), "file:///a.rs");
    assert_eq!(ref_locs[1].target_uri.as_str(), "file:///b.rs");

    let mut impls = session.implementation("", Position::new(0, 0)).unwrap();
    let sent = server.take();
    assert_eq!(sent[0]["method"], "textDocument/implementation");
    respond(3, json!({"uri": "file:///impl.rs", "range": range}));
    let impl_locs = poll(&mut impls).unwrap().unwrap();
    assert_eq!(impl_locs.len(), 1);
    assert_eq!(impl_locs[0].target_uri.as_str(), "file:///impl.rs");

    let mut typedefs = session.type_definition("", Position::new(0, 0)).unwrap();
    let sent = server.take();
    assert_eq!(sent[0]["method"], "textDocument/typeDefinition");
    respond(
        4,
        json!([{
            "targetUri": "file:///type.rs",
            "targetRange": range,
            "targetSelectionRange": range
        }]),
    );
    let typedef_locs = poll(&mut typedefs).unwrap().unwrap();
    assert_eq!(typedef_locs.len(), 1);
    assert_eq!(typedef_locs[0].target_uri.as_str(), "file:///type.rs");

    let mut ws = client.workspace_symbols("rust", "alpha").unwrap();
    let sent = server.take();
    assert_eq!(sent[0]["method"], "workspace/symbol");
    assert_eq!(sent[0]["params"]["query"], "alpha");
    server.send(
        &mut client,
        generation,
        &json!({
            "id": 5,
            "result": [{
                "name": "alpha",
                "kind": 12,
                "location": {"uri": "file:///a.rs", "range": range},
                "containerName": "crate"
            }]
        }),
    );
    let ws_resp = poll(&mut ws).unwrap().unwrap().expect("some response");
    match ws_resp {
        lsp_types::WorkspaceSymbolResponse::Flat(items) => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].name, "alpha");
        }
        lsp_types::WorkspaceSymbolResponse::Nested(_) => panic!("expected flat response"),
    }
}
