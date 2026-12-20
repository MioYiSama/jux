//! Batch diagnostics and editor diagnostics/fixes must agree on the same workspace.

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use tempfile::TempDir;
use url::Url;

const JUX: &str = env!("CARGO_BIN_EXE_jux");
fn uri(path: &Path) -> String {
    Url::from_file_path(path)
        .expect("absolute path")
        .to_string()
}

struct Lsp {
    child: Child,
    input: ChildStdin,
    messages: mpsc::Receiver<Value>,
    next: u32,
    pending: Vec<Value>,
}
impl Lsp {
    fn new(root: &Path) -> Self {
        let mut child = Command::new(JUX)
            .arg("lsp")
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start jux lsp");
        let input = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (send, messages) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut length = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).expect("read LSP header") == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length: ") {
                        length = Some(value.trim().parse::<usize>().expect("content length"));
                    }
                }
                let mut bytes = vec![0; length.expect("content length header")];
                reader.read_exact(&mut bytes).expect("LSP payload");
                if send
                    .send(serde_json::from_slice(&bytes).expect("LSP JSON"))
                    .is_err()
                {
                    return;
                }
            }
        });
        let mut lsp = Self {
            child,
            input,
            messages,
            next: 1,
            pending: Vec::new(),
        };
        lsp.request("initialize", &json!({"processId":null,"rootUri":uri(root),"capabilities":{"general":{"positionEncodings":["utf-16"]},"workspace":{"workspaceEdit":{"documentChanges":true}},"textDocument":{"publishDiagnostics":{"versionSupport":true},"codeAction":{"codeActionLiteralSupport":{"codeActionKind":{"valueSet":["quickfix","source.organizeImports"]}}}}}}));
        lsp.notify("initialized", &json!({}));
        lsp
    }
    fn send(&mut self, value: &Value) {
        let bytes = serde_json::to_vec(value).expect("encode LSP");
        write!(self.input, "Content-Length: {}\r\n\r\n", bytes.len()).expect("write header");
        self.input.write_all(&bytes).expect("write message");
        self.input.flush().expect("flush message");
    }
    fn notify(&mut self, method: &str, params: &Value) {
        self.send(&json!({"jsonrpc":"2.0","method":method,"params":params}));
    }
    fn until(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
        loop {
            if let Some(index) = self.pending.iter().position(&predicate) {
                return self.pending.remove(index);
            }
            let message = self
                .messages
                .recv_timeout(Duration::from_secs(30))
                .expect("LSP message before deadline");
            if predicate(&message) {
                return message;
            }
            if message.get("method").is_some() && message.get("id").is_some() {
                self.send(&json!({"jsonrpc":"2.0","id":message["id"],"result":null}));
            } else {
                self.pending.push(message);
            }
        }
    }
    fn request(&mut self, method: &str, params: &Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        let response = self.until(|message| message["id"] == id && message.get("method").is_none());
        assert!(response.get("error").is_none(), "{method}: {response}");
        response["result"].clone()
    }
}
impl Drop for Lsp {
    fn drop(&mut self) {
        if thread::panicking() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            return;
        }
        self.request("shutdown", &Value::Null);
        self.notify("exit", &Value::Null);
        self.child.wait().expect("wait for LSP");
    }
}

fn byte_offset(text: &str, position: &Value) -> usize {
    let line = usize::try_from(position["line"].as_u64().expect("line")).expect("line fits");
    let col =
        usize::try_from(position["character"].as_u64().expect("character")).expect("column fits");
    let start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
    let mut units = 0;
    for (index, ch) in text[start..].char_indices() {
        if units == col {
            return start + index;
        }
        units += ch.len_utf16();
        assert!(
            units <= col && ch != '\n',
            "invalid UTF-16 position {position}"
        );
    }
    assert_eq!(units, col, "position outside document");
    text.len()
}
fn apply(text: &str, edits: &[Value]) -> String {
    let mut ranges: Vec<_> = edits
        .iter()
        .map(|edit| {
            (
                byte_offset(text, &edit["range"]["start"]),
                byte_offset(text, &edit["range"]["end"]),
                edit["newText"].as_str().expect("edit text"),
            )
        })
        .collect();
    ranges.sort_unstable_by_key(|range| std::cmp::Reverse(range.0));
    let mut result = text.to_owned();
    let mut previous = text.len();
    for (start, end, replacement) in ranges {
        assert!(end <= previous, "overlapping fixes");
        result.replace_range(start..end, replacement);
        previous = start;
    }
    result
}
fn run_check(root: &Path, args: &[&str]) -> Value {
    let output = Command::new(JUX)
        .current_dir(root)
        .args(["check", "--format", "json"])
        .args(args)
        .output()
        .expect("run jux check");
    assert_ne!(
        output.status.code(),
        Some(2),
        "check failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("check JSON")
}
fn cli_key(diagnostic: &Value) -> (String, u64, u64, u64, u64, u64) {
    let span = &diagnostic["primary_span"];
    let severity = match diagnostic["severity"].as_str().expect("severity") {
        "error" => 1,
        "warning" => 2,
        "note" | "help" => 3,
        other => panic!("unknown severity {other}"),
    };
    (
        diagnostic["code"].as_str().expect("code").to_owned(),
        severity,
        span["start"]["line"].as_u64().expect("start line") - 1,
        span["start"]["utf16_column"]
            .as_u64()
            .expect("start column")
            - 1,
        span["end"]["line"].as_u64().expect("end line") - 1,
        span["end"]["utf16_column"].as_u64().expect("end column") - 1,
    )
}
fn lsp_key(diagnostic: &Value) -> (String, u64, u64, u64, u64, u64) {
    let range = &diagnostic["range"];
    (
        diagnostic["code"].as_str().expect("LSP code").to_owned(),
        diagnostic["severity"].as_u64().expect("LSP severity"),
        range["start"]["line"].as_u64().expect("line"),
        range["start"]["character"].as_u64().expect("character"),
        range["end"]["line"].as_u64().expect("line"),
        range["end"]["character"].as_u64().expect("character"),
    )
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "compares two end-to-end diagnostic and fix pipelines on the same fixture"
)]
fn check_and_editor_have_identical_diagnostics_and_safe_fixes() {
    let temp = TempDir::new().expect("workspace");
    let root_path = fs::canonicalize(temp.path()).expect("canonical workspace");
    let root = root_path.as_path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'parity'\n").expect("manifest");
    let dir = root.join("src/main/java");
    fs::create_dir_all(&dir).expect("source directory");
    fs::write(dir.join("lombok.config"), "config.stopBubbling = true\n").expect("enable Lombok");
    let files: Vec<(PathBuf, &str)> = vec![
        (
            dir.join("lib/Support.java"),
            "package lib; public class Support {}\n",
        ),
        (
            dir.join("Lint.java"),
            "import lib.Support;\nclass Lint { /* 中文 🚀 */ long n = 7l; }\n",
        ),
        (
            dir.join("Types.java"),
            "class Types { int value() { /* 中文 🚀 */ return true; } }\n",
        ),
        (dir.join("Broken.java"), "class Broken { void f( { }\n"),
        (
            dir.join("Generated.java"),
            "import lombok.Data; import lombok.Builder; @Data @Builder class Generated { int x; int read() { return getX(); } }\n",
        ),
    ];
    fs::create_dir_all(dir.join("lib")).expect("package directory");
    for (path, source) in &files {
        fs::write(path, source).expect("write source");
    }
    let check = run_check(root, &[]);
    let diagnostics = check["diagnostics"].as_array().expect("diagnostics");
    for prefix in [
        "JUX0001",
        "type/",
        "suspicious/lowercase-long-suffix",
        "style/unused-import",
    ] {
        assert!(
            diagnostics.iter().any(|diagnostic| diagnostic["code"]
                .as_str()
                .is_some_and(|code| code.starts_with(prefix))),
            "fixture must exercise {prefix}: {diagnostics:?}"
        );
    }
    let mut lsp = Lsp::new(root);
    lsp.until(|message| {
        message["method"] == "jux/status" && message["params"]["stage"] == "GlobalIndexReady"
    });
    let mut fixed = BTreeMap::new();
    for (path, source) in &files {
        let document_uri = uri(path);
        lsp.notify("textDocument/didOpen", &json!({"textDocument":{"uri":document_uri,"languageId":"java","version":1,"text":source}}));
        let published = lsp.until(|message| {
            message["method"] == "textDocument/publishDiagnostics"
                && message["params"]["uri"] == document_uri
                && message["params"]["version"] == 1
        });
        if path.ends_with("Generated.java") {
            let hover = lsp.request("textDocument/hover", &json!({"textDocument":{"uri":document_uri},"position":{"line":0,"character":source.find("getX").expect("getter")}}));
            assert!(
                hover.to_string().contains("getX"),
                "Lombok getter must resolve: {hover}"
            );
        }
        let items = published["params"]["diagnostics"]
            .as_array()
            .expect("LSP diagnostics");
        let mut actual: Vec<_> = items.iter().map(lsp_key).collect();
        let mut expected: Vec<_> = diagnostics
            .iter()
            .filter(|item| {
                item["primary_span"]["path"].as_str().is_some_and(|p| {
                    Path::new(p).ends_with(path.strip_prefix(root).expect("relative path"))
                })
            })
            .map(cli_key)
            .collect();
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected, "diagnostics for {}", path.display());
        for item in items {
            let start = byte_offset(source, &item["range"]["start"]);
            let end = byte_offset(source, &item["range"]["end"]);
            let matching = diagnostics
                .iter()
                .find(|diagnostic| {
                    diagnostic["primary_span"]["path"]
                        .as_str()
                        .is_some_and(|p| {
                            Path::new(p).ends_with(path.strip_prefix(root).expect("relative path"))
                        })
                        && cli_key(diagnostic) == lsp_key(item)
                })
                .expect("matching CLI diagnostic");
            assert_eq!(
                u64::try_from(start).expect("offset fits"),
                matching["primary_span"]["utf8_range"]["start"]
                    .as_u64()
                    .expect("CLI start byte"),
                "UTF-8 start offset"
            );
            assert_eq!(
                u64::try_from(end).expect("offset fits"),
                matching["primary_span"]["utf8_range"]["end"]
                    .as_u64()
                    .expect("CLI end byte"),
                "UTF-8 end offset"
            );
        }
        let end_line = source.bytes().filter(|byte| *byte == b'\n').count();
        let end_character = source
            .rsplit('\n')
            .next()
            .expect("last line")
            .encode_utf16()
            .count();
        let actions = lsp.request("textDocument/codeAction", &json!({"textDocument":{"uri":document_uri},"range":{"start":{"line":0,"character":0},"end":{"line":end_line,"character":end_character}},"context":{"diagnostics":items}}));
        let mut edits = Vec::new();
        for action in actions.as_array().expect("code actions") {
            if action["isPreferred"] != true {
                continue;
            }
            if let Some(changes) = action["edit"]["changes"][&document_uri].as_array() {
                edits.extend(changes.iter().cloned());
            }
            if let Some(changes) = action["edit"]["documentChanges"].as_array() {
                for change in changes {
                    if change["textDocument"]["uri"] == document_uri {
                        edits.extend(change["edits"].as_array().expect("edits").iter().cloned());
                    }
                }
            }
        }
        fixed.insert(path.clone(), apply(source, &edits));
    }
    drop(lsp);
    let _ = run_check(root, &["--fix"]);
    for (path, expected) in fixed {
        assert_eq!(
            fs::read_to_string(&path).expect("fixed source"),
            expected,
            "fixed output for {}",
            path.display()
        );
    }
}
