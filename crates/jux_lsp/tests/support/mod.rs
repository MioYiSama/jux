#![allow(dead_code)]

use jux_lsp::{Module, ServerConfig, TransportMode, WorkspaceLayout, WorkspaceLoader};
use jux_sema::CompilationView;
use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use url::Url;

pub(crate) fn uri(path: &Path) -> String {
    Url::from_file_path(path)
        .expect("absolute file URI")
        .to_string()
}

pub(crate) struct Fixture {
    pub dir: TempDir,
    root: PathBuf,
    pub files: Vec<PathBuf>,
}
impl Fixture {
    pub(crate) fn new(sources: &[(&str, &str)]) -> Self {
        let dir = TempDir::new().expect("temporary workspace");
        // Match the server's URI normalization before comparing module path prefixes on Windows.
        let root = dunce::canonicalize(dir.path()).expect("canonical workspace");
        let files = sources
            .iter()
            .map(|(name, source)| {
                let path = root.join(name);
                fs::create_dir_all(path.parent().expect("source parent"))
                    .expect("create source directory");
                fs::write(&path, source).expect("write source");
                path
            })
            .collect();
        Self { dir, root, files }
    }
}

struct Loader {
    files: Vec<PathBuf>,
    gaps: Vec<String>,
}
impl WorkspaceLoader for Loader {
    fn discover(&self, root: &Path) -> Result<WorkspaceLayout, String> {
        let jar = root.join("library.jar");
        let mut view = CompilationView {
            complete: self.gaps.is_empty(),
            ..CompilationView::default()
        };
        if jar.exists() {
            view.classpath.push(jar);
        }
        let modules = if root.join("app").is_dir() && root.join("lib").is_dir() {
            ["app", "lib"]
                .into_iter()
                .map(|name| {
                    let mut module_view = view.clone();
                    name.clone_into(&mut module_view.module_id);
                    if name == "app" {
                        module_view.dependencies.push("lib".to_owned());
                    }
                    let source_root = root.join(name);
                    let files = self
                        .files
                        .iter()
                        .filter(|path| path.starts_with(&source_root))
                        .cloned()
                        .collect();
                    Module {
                        view: module_view,
                        roots: vec![source_root],
                        files,
                    }
                })
                .collect()
        } else {
            vec![Module {
                view,
                roots: vec![root.to_path_buf()],
                files: self.files.clone(),
            }]
        };
        Ok(WorkspaceLayout {
            modules,
            archives: HashMap::new(),
            gaps: self.gaps.clone(),
        })
    }
}

pub(crate) struct Client {
    conn: Connection,
    thread: Option<JoinHandle<()>>,
    next: i32,
    pub notifications: Vec<Notification>,
    responses: Vec<Response>,
    pub started: Instant,
}
impl Client {
    pub(crate) fn start(
        fixture: &Fixture,
        gaps: Vec<String>,
        annotations: bool,
        cache: &Path,
    ) -> Self {
        let (server, client) = Connection::memory();
        let config = ServerConfig {
            root: fixture.root.clone(),
            cache: cache.to_path_buf(),
            auto_sync: false,
            transport: TransportMode::Stdio,
        };
        let loader = Arc::new(Loader {
            files: fixture.files.clone(),
            gaps,
        });
        let thread = thread::spawn(move || {
            jux_lsp::serve(server, config, loader).expect("server exits cleanly");
        });
        let mut this = Self {
            conn: client,
            thread: Some(thread),
            next: 1,
            notifications: Vec::new(),
            responses: Vec::new(),
            started: Instant::now(),
        };
        let response = this.request("initialize", json!({"processId":null,"rootUri":uri(&fixture.root),"capabilities":{"workspace":{"workspaceEdit":{"documentChanges":true,"changeAnnotationSupport": if annotations { json!({"groupsOnLabel":true}) } else { Value::Null }}}}}));
        assert!(response.error.is_none(), "initialize: {response:?}");
        this.notify("initialized", json!({}));
        this
    }
    pub(crate) fn send(&mut self, method: &str, params: Value) -> RequestId {
        let id = RequestId::from(self.next);
        self.next += 1;
        self.conn
            .sender
            .send(Message::Request(Request {
                id: id.clone(),
                method: method.into(),
                params,
            }))
            .expect("send request");
        id
    }
    pub(crate) fn response(&mut self, id: &RequestId) -> Response {
        if let Some(index) = self
            .responses
            .iter()
            .position(|response| &response.id == id)
        {
            return self.responses.remove(index);
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let msg = self
                .conn
                .receiver
                .recv_timeout(remaining)
                .expect("server response before deadline");
            match msg {
                Message::Response(response) if &response.id == id => return response,
                Message::Notification(notification) => self.notifications.push(notification),
                Message::Request(request) => {
                    self.conn
                        .sender
                        .send(Message::Response(Response::new_ok(request.id, Value::Null)))
                        .expect("reply to server request");
                }
                Message::Response(other) => self.responses.push(other),
            }
        }
    }
    pub(crate) fn request(&mut self, method: &str, params: Value) -> Response {
        let id = self.send(method, params);
        self.response(&id)
    }
    pub(crate) fn ok(&mut self, method: &str, params: Value) -> Value {
        let response = self.request(method, params);
        assert!(response.error.is_none(), "{method}: {:?}", response.error);
        response.result.expect("successful response result")
    }
    pub(crate) fn notify(&self, method: &str, params: Value) {
        self.conn
            .sender
            .send(Message::Notification(Notification {
                method: method.into(),
                params,
            }))
            .expect("send notification");
    }
    pub(crate) fn wait_notification(
        &mut self,
        predicate: impl Fn(&Notification) -> bool,
    ) -> Notification {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(index) = self.notifications.iter().position(&predicate) {
                return self.notifications.remove(index);
            }
            let msg = self
                .conn
                .receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("notification before deadline");
            match msg {
                Message::Notification(note) => self.notifications.push(note),
                Message::Request(request) => {
                    self.conn
                        .sender
                        .send(Message::Response(Response::new_ok(request.id, Value::Null)))
                        .expect("reply to server request");
                }
                Message::Response(response) => panic!("unexpected response: {response:?}"),
            }
        }
    }
    pub(crate) fn ready(&mut self) {
        self.wait_notification(|n| {
            n.method == "jux/status" && n.params["stage"] == "GlobalIndexReady"
        });
    }
    pub(crate) fn open(&self, path: &Path, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument":{"uri":uri(path),"languageId":"java","version":1,"text":text}}),
        );
    }
    pub(crate) fn change(&self, path: &Path, version: i32, text: &str) {
        self.notify("textDocument/didChange", json!({"textDocument":{"uri":uri(path),"version":version},"contentChanges":[{"text":text}]}));
    }
    pub(crate) fn position(path: &Path, line: u32, character: u32) -> Value {
        json!({"textDocument":{"uri":uri(path)},"position":{"line":line,"character":character}})
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let _ = self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("server thread");
        }
    }
}
