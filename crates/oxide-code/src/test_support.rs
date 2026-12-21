//! Fixture language servers for the tests of the crates above: Python scripts, written into a
//! temporary home, that answer the requests a test exercises (enabled by the `test-support` feature).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "test support: a failed unwrap or panic is a test failure; fixtures start their own processes"
)]

pub fn find_python_executable() -> std::path::PathBuf {
    let names: &[&str] = if cfg!(windows) {
        &["python3.exe", "python.exe"]
    } else {
        &["python3", "python"]
    };
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    panic!("python3 or python must be on PATH for LSP integration tests");
}

pub fn write_sync_fixture_lsp(home_dir: &std::path::Path, marker_path: Option<&std::path::Path>) {
    let script_path = home_dir.join("fixture_lsp.py");
    let marker_line = match marker_path {
        Some(p) => format!(
            "open({:?}, 'w').write('spawned')\n",
            p.to_string_lossy().to_string()
        ),
        None => String::new(),
    };
    let script = format!(
        r#"import json
import sys

{marker_line}
docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "completionProvider": {{
                        "triggerCharacters": ["."],
                        "resolveProvider": True
                    }},
                    "signatureHelpProvider": {{
                        "triggerCharacters": ["(", ","]
                    }},
                    "hoverProvider": True,
                    "definitionProvider": True,
                    "codeActionProvider": True,
                    "documentSymbolProvider": True,
                    "renameProvider": {{"prepareProvider": True}},
                    "documentFormattingProvider": True
                }}
            }}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/completion":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        text = docs.get(uri, "")
        lines = text.splitlines()
        line_text = lines[pos["line"]] if pos["line"] < len(lines) else ""
        prefix = line_text[:pos["character"]]
        items = []
        if prefix.endswith("pr"):
            items = [
                {{"label": "print_greeting", "kind": 3, "detail": "fn(name)", "data": {{"id": 1}}}},
                {{"label": "process_data", "kind": 3, "detail": "fn(items)", "data": {{"id": 2}}}}
            ]
        elif prefix.endswith("obj."):
            items = [
                {{"label": "method_alpha", "kind": 2, "detail": "() -> str", "data": {{"id": 3}}}}
            ]
        elif prefix.endswith("snip"):
            items = [
                {{
                    "label": "println!(...)",
                    "filterText": "snip",
                    "kind": 15,
                    "insertText": "println!($1)$0",
                    "insertTextFormat": 2,
                    "detail": "snippet",
                    "data": {{"id": 5}}
                }}
            ]
        elif prefix.endswith("fn_"):
            items = [
                {{
                    "label": "fn_template",
                    "kind": 15,
                    "insertText": "fn ${{1:name}}(${{2:arg}})$0",
                    "insertTextFormat": 2,
                    "detail": "snippet",
                    "data": {{"id": 6}}
                }}
            ]
        elif prefix == "" or prefix.endswith(" "):
            items = [
                {{"label": "manual_item", "kind": 6, "detail": "manual", "data": {{"id": 4}}}}
            ]
        send({{"jsonrpc": "2.0", "id": request["id"], "result": items}})
    elif method == "completionItem/resolve":
        item = dict(request["params"])
        item["documentation"] = {{"kind": "markdown", "value": f"Resolved documentation for {{item['label']}}"}}
        send({{"jsonrpc": "2.0", "id": request["id"], "result": item}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

pub fn write_code_action_fixture_lsp(home_dir: &std::path::Path, outside_uri: &str) {
    let script_path = home_dir.join("code_action_lsp.py");
    let script = format!(
        r#"import json
import sys

OUTSIDE_URI = {outside_uri:?}
docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

def publish_diags(uri, text):
    diags = []
    if "broken" in text:
        diags.append({{
            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
            "severity": 1,
            "code": "E001",
            "source": "fixture",
            "message": "broken identifier",
        }})
    send({{
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {{"uri": uri, "diagnostics": diags}},
    }})

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "codeActionProvider": {{"resolveProvider": True}},
                }}
            }},
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
        publish_diags(td["uri"], td["text"])
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        text = request["params"]["contentChanges"][0]["text"]
        docs[uri] = text
        publish_diags(uri, text)
    elif method == "textDocument/codeAction":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        diags = params.get("context", {{}}).get("diagnostics", [])
        has_e001 = any(d.get("code") == "E001" for d in diags)
        helper_uri = uri.rsplit("/", 1)[0] + "/helper.py"
        actions = []
        if has_e001:
            actions.append({{
                "title": "Fix broken (direct)",
                "kind": "quickfix",
                "edit": {{
                    "changes": {{
                        uri: [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                            "newText": "fixed",
                        }}]
                    }}
                }},
            }})
            actions.append({{
                "title": "Fix broken (resolved)",
                "kind": "quickfix",
                "data": {{"uri": uri, "kind": "resolve-fix"}},
            }})
        actions.append({{
            "title": "Multi-file refactor",
            "kind": "refactor",
            "edit": {{
                "documentChanges": [
                    {{
                        "textDocument": {{"uri": uri, "version": None}},
                        "edits": [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                            "newText": "clean",
                        }}],
                    }},
                    {{
                        "textDocument": {{"uri": helper_uri, "version": None}},
                        "edits": [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 3}}}},
                            "newText": "def",
                        }}],
                    }},
                ]
            }},
        }})
        actions.append({{
            "title": "Escape project",
            "kind": "quickfix",
            "edit": {{
                "changes": {{
                    uri: [{{
                        "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                        "newText": "tampered",
                    }}],
                    OUTSIDE_URI: [{{
                        "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                        "newText": "pwned",
                    }}],
                }}
            }},
        }})
        send({{"jsonrpc": "2.0", "id": request["id"], "result": actions}})
    elif method == "codeAction/resolve":
        action = request["params"]
        uri = action.get("data", {{}}).get("uri", "")
        action["edit"] = {{
            "changes": {{
                uri: [{{
                    "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                    "newText": "resolved_fix",
                }}]
            }}
        }}
        send({{"jsonrpc": "2.0", "id": request["id"], "result": action}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#,
    );
    std::fs::write(&script_path, script).expect("write code_action_lsp.py");
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "python": {
                "command": "python",
                "args": [script_path],
            }
        }))
        .expect("serialize language-servers.json"),
    )
    .expect("write language-servers.json");
}

pub fn write_nav_fixture_lsp(home_dir: &std::path::Path, repo_dir: &std::path::Path) {
    let script_path = home_dir.join("nav_fixture_lsp.py");
    let canonical_repo = std::fs::canonicalize(repo_dir).unwrap_or_else(|_| repo_dir.to_path_buf());
    let lib_uri = url::Url::from_file_path(canonical_repo.join("lib.py"))
        .expect("lib.py uri")
        .to_string();
    let main_uri = url::Url::from_file_path(canonical_repo.join("main.py"))
        .expect("main.py uri")
        .to_string();
    let outside_uri = "file:///etc/passwd";
    let script = format!(
        r#"import json
import sys

docs = {{}}
LIB_URI = {lib_uri:?}
MAIN_URI = {main_uri:?}
OUTSIDE_URI = {outside_uri:?}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "hoverProvider": True,
                    "definitionProvider": True
                }}
            }}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/definition":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        line = pos["line"]
        if uri == MAIN_URI and line == 1:
            result = [{{
                "uri": LIB_URI,
                "range": {{"start": {{"line": 2, "character": 8}}, "end": {{"line": 2, "character": 14}}}}
            }}]
        elif uri == MAIN_URI and line == 2:
            result = [{{
                "uri": OUTSIDE_URI,
                "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 1}}}}
            }}]
        elif uri == MAIN_URI and line == 3:
            result = [{{
                "uri": MAIN_URI,
                "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 4}}}}
            }}]
        else:
            result = []
        send({{"jsonrpc": "2.0", "id": request["id"], "result": result}})
    elif method == "textDocument/hover":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        text = docs.get(uri, "")
        lines = text.splitlines()
        line_text = lines[pos["line"]] if pos["line"] < len(lines) else ""
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "contents": {{"kind": "markdown", "value": f"Hover: {{line_text.strip()}}"}}
            }}
        }})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write nav_fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

pub fn write_intelligence_fixture_lsp(home_dir: &std::path::Path, advertise_capabilities: bool) {
    let script_path = home_dir.join("intel_fixture_lsp.py");
    let caps_json = if advertise_capabilities {
        r#"{
            "textDocumentSync": 1,
            "signatureHelpProvider": {
                "triggerCharacters": ["(", ","],
                "retriggerCharacters": [","]
            },
            "semanticTokensProvider": {
                "legend": {
                    "tokenTypes": ["function", "parameter", "variable"],
                    "tokenModifiers": ["declaration"]
                },
                "range": True,
                "full": {"delta": False}
            },
            "colorProvider": True
        }"#
    } else {
        r#"{
            "textDocumentSync": 1
        }"#
    };

    let script = format!(
        r#"import json
import sys

docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{"capabilities": {caps_json}}}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/signatureHelp":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        text = docs.get(uri, "")
        lines = text.splitlines()
        line_text = lines[pos["line"]] if pos["line"] < len(lines) else ""
        before = line_text[:pos["character"]]
        active_param = before.count(",")
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "signatures": [
                    {{
                        "label": "greet(name: str, count: int)",
                        "documentation": "Greets a user.",
                        "parameters": [
                            {{"label": "name: str", "documentation": "User name"}},
                            {{"label": "count: int", "documentation": "Repeat count"}}
                        ]
                    }},
                    {{
                        "label": "greet(name: str)",
                        "documentation": "Single-arg overload.",
                        "parameters": [
                            {{"label": "name: str"}}
                        ]
                    }}
                ],
                "activeSignature": 0,
                "activeParameter": min(active_param, 1)
            }}
        }})
    elif method == "textDocument/semanticTokens/range":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "data": [0, 4, 5, 0, 0]
            }}
        }})
    elif method == "textDocument/documentColor":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": [
                {{
                    "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 4}}}},
                    "color": {{"red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0}}
                }}
            ]
        }})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write intel_fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

pub fn write_diagnostics_fixture_lsp(home: &std::path::Path) {
    let script_path = home.join("diag_fixture_lsp.py");
    let script = r#"import json
import sys

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {
                "capabilities": {
                    "textDocumentSync": 1,
                    "completionProvider": {}
                }
            },
        })
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        params = request["params"]
        uri = params["textDocument"]["uri"]
        text = params.get("textDocument", {}).get("text", "")
        if method.endswith("didChange"):
            text = params["contentChanges"][0]["text"]
        diags = []
        if uri.endswith("main.py") and "broken_err" in text:
            diags = [
                {
                    "range": {"start": {"line": 6, "character": 0}, "end": {"line": 6, "character": 6}},
                    "severity": 2,
                    "source": "ruff",
                    "code": "W002",
                    "message": "unused warning",
                },
                {
                    "range": {"start": {"line": 2, "character": 4}, "end": {"line": 2, "character": 14}},
                    "severity": 1,
                    "source": "pyright",
                    "code": "E001",
                    "message": "type error",
                },
            ]
        elif uri.endswith("other.py"):
            diags = [
                {
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}},
                    "severity": 1,
                    "source": "pyright",
                    "code": "E002",
                    "message": "other error",
                }
            ]
        send({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": diags},
        })
    elif "id" in request:
        send({"jsonrpc": "2.0", "id": request["id"], "result": None})
"#;
    std::fs::write(&script_path, script).expect("write diag_fixture_lsp.py");
    let config = serde_json::json!({
        "python": {
            "command": "python",
            "args": [script_path.to_string_lossy()],
            "interpreter": null
        }
    });
    std::fs::write(
        home.join("language-servers.json"),
        serde_json::to_string_pretty(&config).expect("serialize lsp config"),
    )
    .expect("write language-servers.json");
}

pub fn write_rename_format_fixture_lsp(
    home_dir: &std::path::Path,
    outside_uri: &str,
    formatting_supported: bool,
    log_path: &std::path::Path,
) {
    let script_path = home_dir.join("rename_format_lsp.py");
    let script = format!(
        r##"import json
import os
import sys
import urllib.parse
import urllib.request

OUTSIDE_URI = {outside_uri:?}
FORMATTING_SUPPORTED = {formatting_supported}
LOG_PATH = {log_path:?}
docs = {{}}

def log(entry):
    with open(LOG_PATH, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

def uri_to_path(uri):
    parsed = urllib.parse.urlparse(uri)
    return urllib.request.url2pathname(parsed.path)

def find_occurrences(text, needle):
    edits = []
    for line_idx, line in enumerate(text.splitlines()):
        start = 0
        while True:
            col = line.find(needle, start)
            if col == -1:
                break
            edits.append((line_idx, col, col + len(needle)))
            start = col + len(needle)
    return edits

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "renameProvider": {{"prepareProvider": True}},
                    "documentFormattingProvider": FORMATTING_SUPPORTED,
                }}
            }},
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        text = request["params"]["contentChanges"][0]["text"]
        docs[uri] = text
        log({{"method": method, "uri": uri, "text": text}})
    elif method == "textDocument/prepareRename":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        pos = params["position"]
        text = docs.get(uri, "")
        log({{"method": method, "uri": uri, "text": text, "position": pos}})
        lines = text.splitlines()
        line = lines[pos["line"]] if pos["line"] < len(lines) else ""
        if "cant_rename" in line:
            send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
        else:
            col = line.find("old_sym")
            if col != -1:
                send({{
                    "jsonrpc": "2.0",
                    "id": request["id"],
                    "result": {{
                        "range": {{
                            "start": {{"line": pos["line"], "character": col}},
                            "end": {{"line": pos["line"], "character": col + len("old_sym")}},
                        }},
                        "placeholder": "old_sym",
                    }},
                }})
            else:
                send({{
                    "jsonrpc": "2.0",
                    "id": request["id"],
                    "result": {{"defaultBehavior": True}},
                }})
    elif method == "textDocument/rename":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        new_name = params["newName"]
        text = docs.get(uri, "")
        log({{"method": method, "uri": uri, "newName": new_name, "text": text}})
        if "OUTSIDE_TEST" in text:
            send({{
                "jsonrpc": "2.0",
                "id": request["id"],
                "result": {{
                    "changes": {{
                        uri: [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 0}}}},
                            "newText": "# touched\n",
                        }}],
                        OUTSIDE_URI: [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 0}}}},
                            "newText": "pwned\n",
                        }}],
                    }}
                }},
            }})
        else:
            changes = {{}}
            main_edits = [
                {{
                    "range": {{"start": {{"line": l, "character": s}}, "end": {{"line": l, "character": e}}}},
                    "newText": new_name,
                }}
                for (l, s, e) in find_occurrences(text, "old_sym")
            ]
            if main_edits:
                changes[uri] = main_edits
            helper_uri = uri.rsplit("/", 1)[0] + "/helper.py"
            helper_path = uri_to_path(helper_uri)
            if os.path.exists(helper_path):
                with open(helper_path, "r", encoding="utf-8") as hf:
                    helper_text = hf.read()
                helper_edits = [
                    {{
                        "range": {{"start": {{"line": l, "character": s}}, "end": {{"line": l, "character": e}}}},
                        "newText": new_name,
                    }}
                    for (l, s, e) in find_occurrences(helper_text, "old_sym")
                ]
                if helper_edits:
                    changes[helper_uri] = helper_edits
            send({{"jsonrpc": "2.0", "id": request["id"], "result": {{"changes": changes}}}})
    elif method == "textDocument/formatting":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        options = params.get("options", {{}})
        text = docs.get(uri, "")
        log({{"method": method, "uri": uri, "options": options, "text": text}})
        edits = []
        for l_idx, line in enumerate(text.splitlines()):
            if "x=1" in line:
                col = line.find("x=1")
                edits.append({{
                    "range": {{"start": {{"line": l_idx, "character": col}}, "end": {{"line": l_idx, "character": col + 3}}}},
                    "newText": "x = 1",
                }})
            if "y=2" in line:
                col = line.find("y=2")
                edits.append({{
                    "range": {{"start": {{"line": l_idx, "character": col}}, "end": {{"line": l_idx, "character": col + 3}}}},
                    "newText": "y = 2",
                }})
        send({{"jsonrpc": "2.0", "id": request["id"], "result": edits}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"##,
        outside_uri = outside_uri,
        formatting_supported = if formatting_supported {
            "True"
        } else {
            "False"
        },
        log_path = log_path.to_str().expect("utf8 log path"),
    );
    std::fs::write(&script_path, script).expect("write rename_format_lsp.py");
    let config = serde_json::json!({
        "python": {
            "command": "python",
            "args": [script_path.to_string_lossy()]
        }
    });
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::to_string_pretty(&config).expect("serialize lsp config"),
    )
    .expect("write language-servers.json");
}

pub fn write_cross_file_nav_fixture_lsp(home_dir: &std::path::Path, outside_uri: &str) {
    let script_path = home_dir.join("cross_file_nav_lsp.py");
    let script = format!(
        r##"import json
import sys

docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

def sibling_uri(uri, name):
    return uri.rsplit("/", 1)[0] + "/" + name

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "referencesProvider": True,
                    "implementationProvider": True,
                    "typeDefinitionProvider": True,
                    "workspaceSymbolProvider": True
                }}
            }}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/references":
        uri = request["params"]["textDocument"]["uri"]
        helper_uri = sibling_uri(uri, "helper.py")
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": [
                {{"uri": uri, "range": {{"start": {{"line": 0, "character": 4}}, "end": {{"line": 0, "character": 9}}}}}},
                {{"uri": helper_uri, "range": {{"start": {{"line": 1, "character": 4}}, "end": {{"line": 1, "character": 9}}}}}},
                {{"uri": "{outside_uri}", "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 4}}}}}}
            ]
        }})
    elif method == "textDocument/implementation":
        uri = request["params"]["textDocument"]["uri"]
        impl_uri = sibling_uri(uri, "impls.py")
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "uri": impl_uri,
                "range": {{"start": {{"line": 2, "character": 4}}, "end": {{"line": 2, "character": 12}}}}
            }}
        }})
    elif method == "textDocument/typeDefinition":
        uri = request["params"]["textDocument"]["uri"]
        type_uri = sibling_uri(uri, "types.py")
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": [{{
                "targetUri": type_uri,
                "targetRange": {{"start": {{"line": 0, "character": 6}}, "end": {{"line": 0, "character": 13}}}},
                "targetSelectionRange": {{"start": {{"line": 0, "character": 6}}, "end": {{"line": 0, "character": 13}}}}
            }}]
        }})
    elif method == "workspace/symbol":
        query = request.get("params", {{}}).get("query", "").lower()
        root_uri = next(iter(docs.keys()), "file:///main.py")
        symbols = [
            {{
                "name": "AlphaService",
                "kind": 5,
                "containerName": "impls",
                "location": {{
                    "uri": sibling_uri(root_uri, "impls.py"),
                    "range": {{"start": {{"line": 0, "character": 6}}, "end": {{"line": 0, "character": 18}}}}
                }}
            }},
            {{
                "name": "alpha_helper",
                "kind": 12,
                "containerName": "helper",
                "location": {{
                    "uri": sibling_uri(root_uri, "helper.py"),
                    "range": {{"start": {{"line": 1, "character": 4}}, "end": {{"line": 1, "character": 16}}}}
                }}
            }},
            {{
                "name": "alpha_outside_secret",
                "kind": 12,
                "containerName": "outside",
                "location": {{
                    "uri": "{outside_uri}",
                    "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 12}}}}
                }}
            }}
        ]
        matched = [s for s in symbols if not query or query in s["name"].lower()]
        send({{"jsonrpc": "2.0", "id": request["id"], "result": matched}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"##,
        outside_uri = outside_uri,
    );
    std::fs::write(&script_path, script).expect("write cross_file_nav_lsp.py");
    let config = serde_json::json!({
        "python": {
            "command": "python",
            "args": [script_path.to_string_lossy()]
        }
    });
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::to_string_pretty(&config).expect("serialize lsp config"),
    )
    .expect("write language-servers.json");
}

pub fn write_inline_intelligence_fixture_lsp(home_dir: &std::path::Path) {
    let script_path = home_dir.join("inline_intelligence_lsp.py");
    let script = r#"import json
import sys

docs = {}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {
                "capabilities": {
                    "textDocumentSync": 1,
                    "inlayHintProvider": True,
                    "documentHighlightProvider": True,
                    "documentFormattingProvider": True,
                    "documentRangeFormattingProvider": True,
                    "definitionProvider": True,
                    "typeDefinitionProvider": True,
                    "implementationProvider": True,
                    "referencesProvider": True,
                    "renameProvider": True,
                    "codeActionProvider": True
                }
            }
        })
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        changes = request["params"]["contentChanges"]
        if changes:
            docs[uri] = changes[-1]["text"]
    elif method == "textDocument/inlayHint":
        send({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": [
                {
                    "position": {"line": 0, "character": 7},
                    "label": ": int",
                    "kind": 1
                }
            ]
        })
    elif method == "textDocument/documentHighlight":
        send({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": [
                {
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 5}},
                    "kind": 3
                },
                {
                    "range": {"start": {"line": 1, "character": 4}, "end": {"line": 1, "character": 9}},
                    "kind": 2
                }
            ]
        })
    elif method == "textDocument/rangeFormatting":
        uri = request["params"]["textDocument"]["uri"]
        rng = request["params"]["range"]
        text = docs.get(uri, "")
        lines = text.splitlines(True)
        sl, sc = rng["start"]["line"], rng["start"]["character"]
        el, ec = rng["end"]["line"], rng["end"]["character"]
        if sl == el and sl < len(lines):
            seg = lines[sl][sc:ec]
            formatted = seg.replace("+", " + ").replace("  ", " ")
            send({
                "jsonrpc": "2.0",
                "id": request["id"],
                "result": [{"range": rng, "newText": formatted}]
            })
        else:
            send({"jsonrpc": "2.0", "id": request["id"], "result": []})
    elif "id" in request:
        send({"jsonrpc": "2.0", "id": request["id"], "result": None})
"#;
    std::fs::write(&script_path, script).expect("write inline_intelligence_lsp.py");
    let config = serde_json::json!({
        "python": {
            "command": "python",
            "args": [script_path.to_string_lossy()]
        }
    });
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::to_string_pretty(&config).expect("serialize lsp config"),
    )
    .expect("write language-servers.json");
}
