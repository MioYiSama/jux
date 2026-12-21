use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use url::Url;

pub(crate) fn uri(path: &Path) -> String {
    Url::from_file_path(path)
        .expect("absolute path")
        .to_string()
}

pub(crate) struct Lsp {
    child: Child,
    input: ChildStdin,
    messages: mpsc::Receiver<Value>,
    next: u32,
    pending: Vec<Value>,
}
impl Lsp {
    pub(crate) fn start(root: &Path, mut command: Command) -> Self {
        let mut child = command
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
    pub(crate) fn notify(&mut self, method: &str, params: &Value) {
        self.send(&json!({"jsonrpc":"2.0","method":method,"params":params}));
    }
    pub(crate) fn until(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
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
    pub(crate) fn request(&mut self, method: &str, params: &Value) -> Value {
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

pub(crate) fn byte_offset(text: &str, position: &Value) -> usize {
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
