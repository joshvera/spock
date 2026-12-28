//! `spock lsp` over a real subprocess: the editor loop, not a stub.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

struct Client {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    stderr: std::process::ChildStderr,
    next: i64,
    /// The latest diagnostics published for a URI, with that document's version.
    pending: std::collections::HashMap<String, (i32, Vec<Value>)>,
}

impl Client {
    fn spawn() -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_spock"))
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|err| panic!("{err}"));
        let stdin = child.stdin.take().unwrap_or_else(|| panic!("stdin"));
        let stdout = BufReader::new(child.stdout.take().unwrap_or_else(|| panic!("stdout")));
        let stderr = child.stderr.take().unwrap_or_else(|| panic!("stderr"));
        Client { child, stdin, stdout, stderr, next: 1, pending: std::collections::HashMap::new() }
    }

    fn send(&mut self, value: Value) {
        let body = serde_json::to_vec(&value).unwrap_or_else(|err| panic!("{err}"));
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len())
            .unwrap_or_else(|err| panic!("{err}"));
        self.stdin.write_all(&body).unwrap_or_else(|err| panic!("{err}"));
        self.stdin.flush().unwrap_or_else(|err| panic!("{err}"));
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.response(id)
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn response(&mut self, id: i64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let message = self.read_frame(deadline);
            if message.get("id").and_then(Value::as_i64) == Some(id) {
                return message;
            }
        }
    }

    fn drop_pending(&mut self, uri: &str) {
        self.pending.remove(uri);
    }

    fn diagnostics_for(&mut self, uri: &str, version: i32) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some((published_version, diagnostics)) = self.pending.get(uri)
                && *published_version >= version
            {
                return diagnostics.clone();
            }
            let message = self.read_frame(deadline);
            if message.get("method").and_then(Value::as_str)
                != Some("textDocument/publishDiagnostics")
            {
                continue;
            }
            let published = message["params"]["uri"].as_str().unwrap_or("").to_owned();
            let published_version = message["params"]["version"].as_i64().unwrap_or(0) as i32;
            let diagnostics =
                message["params"]["diagnostics"].as_array().cloned().unwrap_or_default();
            self.pending.insert(published, (published_version, diagnostics));
        }
    }

    fn read_frame(&mut self, deadline: Instant) -> Value {
        assert!(Instant::now() < deadline, "the server did not answer");
        let mut length = None;
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).unwrap_or_else(|err| panic!("{err}"));
            if read == 0 {
                let mut err = String::new();
                let _ = self.stderr.read_to_string(&mut err);
                panic!(
                    "stdout closed before a frame; status={:?}; stderr={err}",
                    self.child.try_wait()
                );
            }
            assert!(line.ends_with('\n'), "stdout is not a protocol frame: {line:?}");
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            let (name, value) =
                trimmed.split_once(':').unwrap_or_else(|| panic!("not a header: {trimmed:?}"));
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap_or_else(|err| panic!("{err}")));
            }
        }
        let length = length.unwrap_or_else(|| panic!("a frame without Content-Length"));
        let mut body = vec![0; length];
        self.stdout.read_exact(&mut body).unwrap_or_else(|err| panic!("{err}"));
        serde_json::from_slice(&body).unwrap_or_else(|err| panic!("{err}"))
    }
}

fn uri(path: &Path) -> String {
    spock_lsp::file_uri(path)
        .unwrap_or_else(|| panic!("{} is not an absolute file", path.display()))
        .as_str()
        .to_owned()
}

fn open(client: &mut Client, path: &Path, version: i32, text: &str) {
    client.notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": uri(path),
                "languageId": "spock",
                "version": version,
                "text": text
            }
        }),
    );
}

fn change(client: &mut Client, path: &Path, version: i32, text: &str) {
    client.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri(path), "version": version},
            "contentChanges": [{"text": text}]
        }),
    );
}

fn pos(line: u32, character: u32) -> Value {
    json!({"line": line, "character": character})
}

fn utf16_before(line: &str, needle: &str) -> u32 {
    let at = line.find(needle).unwrap_or_else(|| panic!("missing {needle}"));
    line[..at].chars().map(|ch| ch.len_utf16() as u32).sum()
}

#[test]
fn the_editor_loop_reports_the_compiler_and_clears_the_fix() {
    let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("{err}"));
    let spec = dir.path().join("spec");
    std::fs::create_dir_all(spec.join("lib")).unwrap_or_else(|err| panic!("{err}"));
    let main = spec.join("main.spock");
    let lib = spec.join("lib/num.spock");
    std::fs::write(&lib, "const N: Int = 1;\n").unwrap_or_else(|err| panic!("{err}"));
    let good = "fn id(x: Int) -> Int {\r\n    let doubled = x + x;\r\n    doubled\r\n}\r\n";
    std::fs::write(&main, good).unwrap_or_else(|err| panic!("{err}"));

    let mut client = Client::spawn();
    let init = client.request(
        "initialize",
        json!({
            "processId": null,
            "rootUri": uri(dir.path()),
            "capabilities": {"general": {"positionEncodings": ["utf-16"]}}
        }),
    );
    assert!(init.get("error").is_none(), "{init}");
    assert_eq!(init["result"]["capabilities"]["positionEncoding"], "utf-16");
    assert!(init["result"]["capabilities"]["hoverProvider"].as_bool().unwrap_or(false));
    client.notify("initialized", json!({}));

    let main_uri = uri(&main);
    open(&mut client, &main, 1, good);
    let clean = client.diagnostics_for(&main_uri, 1);
    assert!(clean.is_empty(), "correct code has no diagnostics: {clean:?}");

    let hover = client.request(
        "textDocument/hover",
        json!({
            "textDocument": {"uri": main_uri},
            "position": pos(1, utf16_before("    let doubled = x + x;", "doubled"))
        }),
    );
    let hover_text = hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert_eq!(
        hover_text, "**doubled:** `Int`\n\na value of the type Int",
        "hover should name the value and its type: {hover}"
    );

    let inlays = client.request(
        "textDocument/inlayHint",
        json!({
            "textDocument": {"uri": main_uri},
            "range": {"start": pos(0, 0), "end": pos(4, 0)}
        }),
    );
    let hints = inlays["result"].as_array().cloned().unwrap_or_default();
    assert!(
        hints.iter().any(|hint| hint["label"].as_str() == Some(": Int")),
        "an unannotated let should show the computed type: {hints:?}"
    );

    let bad = "fn bad(x: Int) -> Bool {\r\n    /* 🙂 */ x\r\n}\r\n";
    change(&mut client, &main, 2, bad);
    let errors = client.diagnostics_for(&main_uri, 2);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0]["message"].as_str().unwrap_or("").contains("Bool"), "{errors:?}");
    let line = bad.split("\r\n").nth(1).unwrap_or("");
    assert_eq!(errors[0]["range"]["start"]["line"], 1);
    assert_eq!(
        errors[0]["range"]["start"]["character"],
        utf16_before(line, "x"),
        "the column counts 🙂 as two UTF-16 units, not four bytes"
    );

    change(&mut client, &main, 3, good);
    let fixed = client.diagnostics_for(&main_uri, 3);
    assert!(fixed.is_empty(), "the fix clears the diagnostic: {fixed:?}");

    let library = spec.join("lib.spock");
    let library_text = "const Ready: Int = 1;\nfn id(x: Int) -> Int { x }\n";
    open(&mut client, &library, 1, library_text);
    let library_uri = uri(&library);
    let library_diags = client.diagnostics_for(&library_uri, 1);
    assert!(
        library_diags.iter().all(|d| !d["message"].as_str().unwrap_or("").contains("no model")),
        "a library is not a missing model: {library_diags:?}"
    );

    let models = spec.join("models.spock");
    let models_text = "\
const N: Int;
struct State { x: Int }
impl State {
    action init() -> State { State { x: N } }
    action next(self) -> State { self }
}
model a { const N = 1; init = State::init; next = State::next; }
model b { const N = 2; init = State::init; next = State::next; }
";
    open(&mut client, &models, 1, models_text);
    let model_diags = client.diagnostics_for(&uri(&models), 1);
    assert!(
        model_diags.iter().all(|d| !d["message"].as_str().unwrap_or("").contains("several models")),
        "several models are normal while editing: {model_diags:?}"
    );

    let importer = spec.join("use.spock");
    let importer_text = "\
use lib::num;

struct State { x: Int }
impl State {
    action init() -> State { State { x: num::N } }
    action next(self) -> State { self }
}
model m { init = State::init; next = State::next; }
";
    open(&mut client, &lib, 1, "const N: Int = 1;\n");
    let _ = client.diagnostics_for(&uri(&lib), 1);
    open(&mut client, &importer, 1, importer_text);
    let imported = client.diagnostics_for(&uri(&importer), 1);
    assert!(imported.is_empty(), "the disk import typechecks: {imported:?}");
    change(&mut client, &lib, 2, "const N: Bool = true;\n");
    client.drop_pending(&uri(&importer));
    let saw_buffer = client.diagnostics_for(&uri(&importer), 1);
    assert!(
        saw_buffer.iter().any(|d| d["message"].as_str().unwrap_or("").contains("Bool")),
        "an unsaved import overrides disk: {saw_buffer:?}"
    );

    let messy = spec.join("messy.spock");
    open(
        &mut client,
        &messy,
        1,
        "const N:Int=1;const M:Int=2;type Reply=|One|Two|Three;fn pick(x:Bool)->Int{if x{N}else{M}}",
    );
    let _ = client.diagnostics_for(&uri(&messy), 1);
    let formatted = client.request(
        "textDocument/formatting",
        json!({"textDocument": {"uri": uri(&messy)}, "options": {"tabSize": 4, "insertSpaces": true}}),
    );
    assert!(formatted.get("error").is_none(), "{formatted}");
    let new_text = formatted["result"][0]["newText"].as_str().unwrap_or("");
    assert!(new_text.contains("const N: Int = 1;\nconst M: Int = 2;"), "{formatted}");
    assert!(new_text.contains("type Reply =\n    | One\n    | Two\n    | Three;"), "{formatted}");
    assert!(new_text.contains("if x { N } else { M }"), "{formatted}");

    let batch = spec.join("batch.spock");
    let batch_uri = uri(&batch);
    // Unformatted, so a half-applied `2` and the original `1` format differently.
    // Column 12 is `1` in `const N:Int=1;`.
    open(&mut client, &batch, 1, "const N:Int=1;\n");
    let _ = client.diagnostics_for(&batch_uri, 1);
    client.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": batch_uri, "version": 2},
            "contentChanges": [
                {"range": {"start": pos(0, 12), "end": pos(0, 13)}, "text": "2"},
                {"range": {"start": pos(0, 5), "end": pos(0, 0)}, "text": "nope"}
            ]
        }),
    );
    let still = client.request(
        "textDocument/formatting",
        json!({"textDocument": {"uri": batch_uri}, "options": {"tabSize": 4, "insertSpaces": true}}),
    );
    let still_text = still["result"][0]["newText"].as_str().unwrap_or("");
    assert!(
        still_text.contains("const N: Int = 1;") && !still_text.contains("= 2"),
        "a failed later edit must not keep the earlier one: {still}"
    );

    let stale = spec.join("stale.spock");
    let stale_uri = uri(&stale);
    let bad = "fn bad(x: Int) -> Bool { x }\n";
    open(&mut client, &stale, 1, "const N: Int = 1;\n");
    let _ = client.diagnostics_for(&stale_uri, 1);
    change(&mut client, &stale, 2, bad);
    let erred = client.diagnostics_for(&stale_uri, 2);
    assert!(
        erred.iter().any(|d| d["message"].as_str().unwrap_or("").contains("Bool")),
        "{erred:?}"
    );
    change(&mut client, &stale, 2, "const N: Int = 1;\n");
    change(&mut client, &stale, 1, "const N: Int = 1;\n");
    let kept = client.request(
        "textDocument/formatting",
        json!({"textDocument": {"uri": stale_uri}, "options": {"tabSize": 4, "insertSpaces": true}}),
    );
    let kept_text = kept["result"][0]["newText"].as_str().unwrap_or("");
    assert!(
        kept_text.contains("fn bad") && !kept_text.contains("const N"),
        "a non-increasing version must not roll the buffer back: {kept}"
    );
    change(&mut client, &stale, 3, "const N: Int = 1;\n");
    let cleared = client.diagnostics_for(&stale_uri, 3);
    assert!(cleared.is_empty(), "{cleared:?}");
    change(&mut client, &stale, 2, bad);
    let no_rollback = client.request(
        "textDocument/formatting",
        json!({"textDocument": {"uri": stale_uri}, "options": {"tabSize": 4, "insertSpaces": true}}),
    );
    let rolled = no_rollback["result"].as_array().and_then(|edits| edits.first().cloned());
    let rolled_text =
        rolled.as_ref().and_then(|edit| edit["newText"].as_str()).unwrap_or("const N: Int = 1;");
    assert!(
        rolled_text.contains("const N: Int = 1;") && !rolled_text.contains("fn bad"),
        "{no_rollback}"
    );

    // The request is written first, then the cancel. The server answers the request before
    // it can read the cancel, so the result is the hover, and a reused id is not poisoned.
    client.send(json!({"jsonrpc": "2.0", "id": 90, "method": "textDocument/hover", "params": {
        "textDocument": {"uri": main_uri}, "position": pos(0, 0)
    }}));
    client.notify("$/cancelRequest", json!({"id": 90}));
    let answered = client.response(90);
    assert!(answered.get("error").is_none(), "a finished request is not cancelled: {answered}");
    client.send(json!({"jsonrpc": "2.0", "id": 90, "method": "textDocument/hover", "params": {
        "textDocument": {"uri": main_uri}, "position": pos(0, 0)
    }}));
    let reused = client.response(90);
    assert!(reused.get("error").is_none(), "a reused id must not be poisoned: {reused}");

    let values = spec.join("values.spock");
    let values_text = "type TV;\nfn id(tv: TV) -> TV { tv }\n";
    open(&mut client, &values, 1, values_text);
    let values_uri = uri(&values);
    assert!(client.diagnostics_for(&values_uri, 1).is_empty());
    // Both the binding and its use describe the actual compiler type, not how binding works.
    for column in [6, 22] {
        let hover = client.request(
            "textDocument/hover",
            json!({"textDocument": {"uri": values_uri}, "position": pos(1, column)}),
        );
        assert_eq!(hover["result"]["contents"]["value"], "**tv:** `TV`\n\na value of the type TV");
    }

    let unknown = client.request("spock/notAMethod", json!({}));
    assert_eq!(unknown["error"]["code"], -32601, "{unknown}");
    let malformed = client.request("textDocument/hover", json!({"textDocument": "nope"}));
    assert_eq!(malformed["error"]["code"], -32602, "{malformed}");

    let shutdown = client.request("shutdown", json!(null));
    assert!(shutdown.get("error").is_none(), "{shutdown}");
    let after = client.request(
        "textDocument/hover",
        json!({
            "textDocument": {"uri": main_uri}, "position": pos(0, 0)
        }),
    );
    assert_eq!(after["error"]["code"], -32600, "{after}");
    client.notify("exit", json!(null));
    let status = client.child.wait().unwrap_or_else(|err| panic!("{err}"));
    assert!(status.success(), "{status}");

    let mut rest = String::new();
    client.stdout.read_to_string(&mut rest).unwrap_or_else(|err| panic!("{err}"));
    assert!(rest.is_empty(), "stdout after exit is not a frame: {rest:?}");
    let mut err = String::new();
    client.stderr.read_to_string(&mut err).unwrap_or_else(|e| panic!("{e}"));
    assert!(!err.contains("doubled") && !err.contains("🙂"), "stderr leaked source: {err}");
}

#[test]
fn lsp_publishes_static_lint_diagnostics_and_clears_on_fix() {
    let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("{err}"));
    let path = dir.path().join("sym.spock");
    let with_lints = r#"
type Node;
struct State { seen: Set<Node>, picked: Option<Node> }
impl State {
    action init() -> State { State { seen: {}, picked: None } }
    action add(self, n: Node) -> State {
        require !(n in self.seen);
        Self { ..self, seen: self.seen | {n} }
    }
    action pick(self) -> State {
        require self.seen.len() == 2 && self.picked == None;
        Self { ..self, picked: Some(choose n in self.seen { true }) }
    }
    action next(self) -> State {
        any {
            any n: Node { self.add(n) },
            self.pick(),
        }
    }
}
model small {
    type Node = {a, b};
    symmetry = [Node];
    init = State::init;
    next = State::next;
}
"#;
    std::fs::write(&path, with_lints).unwrap_or_else(|err| panic!("{err}"));

    let mut client = Client::spawn();
    let init = client.request(
        "initialize",
        json!({
            "processId": null,
            "rootUri": uri(dir.path()),
            "capabilities": {"general": {"positionEncodings": ["utf-16"]}}
        }),
    );
    assert!(init.get("error").is_none(), "{init}");
    client.notify("initialized", json!({}));

    let file_uri = uri(&path);
    open(&mut client, &path, 1, with_lints);
    let diags = client.diagnostics_for(&file_uri, 1);
    assert!(
        diags.iter().any(|d| d["code"] == "symmetry-choose"
            && d["severity"] == 2
            && d["source"] == "spock-lint"),
        "expected symmetry-choose warning from spock-lint, got: {diags:?}"
    );

    let fixed = r#"
type Node;
struct State { seen: Set<Node>, picked: Option<Node> }
impl State {
    action init() -> State { State { seen: {}, picked: None } }
    action add(self, n: Node) -> State {
        require !(n in self.seen);
        Self { ..self, seen: self.seen | {n} }
    }
    action pick(self, n: Node) -> State {
        require self.seen.len() == 2 && self.picked == None && n in self.seen;
        Self { ..self, picked: Some(n) }
    }
    action next(self) -> State {
        any {
            any n: Node { self.add(n) },
            any n in self.seen { self.pick(n) },
        }
    }
}
model small {
    type Node = {a, b};
    symmetry = [Node];
    init = State::init;
    next = State::next;
}
"#;
    change(&mut client, &path, 2, fixed);
    let clean = client.diagnostics_for(&file_uri, 2);
    assert!(clean.is_empty(), "fixing the symmetry lint should clear diagnostics: {clean:?}");

    let shutdown = client.request("shutdown", json!(null));
    assert!(shutdown.get("error").is_none(), "{shutdown}");
    client.notify("exit", json!(null));
    let status = client.child.wait().unwrap_or_else(|err| panic!("{err}"));
    assert!(status.success(), "{status}");
}
