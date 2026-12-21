//! Single writer for editor revisions and whole-environment replacements.
use crate::{
    RequestContext, Result, ServerConfig, WorkspaceLoader, allocator, failed, invalid, path,
    position::Encoding,
    protocol::{capabilities, error, is_under_external_root, normalize},
    scheduler::{Finished, Flag, Output, Pool, Stamp},
    uri,
    watcher::{Loaded, Project, Reload, WatchEvent, build_file},
};
use crossbeam_channel::select;
use jux_base::{FileId, LineIndex};
use jux_ide::{BinaryIndex, Context, Index, ReadinessStage};
use jux_sema::{AnalysisSession, QueryEventKind};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering},
};

struct Document {
    file: FileId,
    uri: String,
    generation: u64,
    version: i32,
    text: Arc<str>,
    lines: Arc<LineIndex>,
    lint: Arc<jux_lint::LintEngine>,
    format: Arc<jux_fmt::FormatOptions>,
}
struct MainLoop {
    connection: Connection,
    loader: Arc<dyn WorkspaceLoader>,
    cache: Arc<PathBuf>,
    project: Project,
    reload: Reload,
    pool: Pool,
    stamp: Stamp,
    encoding: Encoding,
    annotations: bool,
    stage: ReadinessStage,
    documents: HashMap<PathBuf, Document>,
    versions: Arc<HashMap<PathBuf, i32>>,
    index: Option<Arc<Index>>,
    binary: Arc<Mutex<Option<Arc<BinaryIndex>>>>,
    pending: HashMap<RequestId, Flag>,
    dirty: HashSet<PathBuf>,
    sync_requests: Vec<RequestId>,
    loading: bool,
}

pub(crate) fn run(
    connection: Connection,
    mut config: ServerConfig,
    loader: Arc<dyn WorkspaceLoader>,
) -> io::Result<()> {
    let (id, init) = connection.initialize_start().map_err(io::Error::other)?;
    let encoding = Encoding::negotiate(&init);
    if let Some(root) = init["rootUri"].as_str().or_else(|| {
        init.pointer("/workspaceFolders/0/uri")
            .and_then(Value::as_str)
    }) {
        config.root =
            path(root).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.message))?;
    }
    config.auto_sync |= init["initializationOptions"]["autoSyncBuildTool"] == true;
    let annotations = init
        .pointer("/capabilities/workspace/workspaceEdit/changeAnnotationSupport")
        .is_some_and(Value::is_object);
    connection
        .initialize_finish(id, capabilities(encoding))
        .map_err(io::Error::other)?;
    let reload = Reload::new(&config, loader.clone());
    let cache = Arc::new(config.cache);
    let project = Project::empty(&cache);
    let mut state = MainLoop {
        connection,
        loader,
        cache,
        project,
        reload,
        pool: Pool::new(),
        stamp: Stamp {
            revision: 0,
            environment: 0,
        },
        encoding,
        annotations,
        stage: ReadinessStage::SyntaxReady,
        documents: HashMap::new(),
        versions: Arc::default(),
        index: None,
        binary: Arc::default(),
        pending: HashMap::new(),
        dirty: HashSet::new(),
        sync_requests: Vec::new(),
        loading: true,
    };
    state.status();
    state.watch_warning();
    state.reload.request(false);
    let mut last_rss_trace = std::time::Instant::now();
    loop {
        select! {
            recv(state.connection.receiver)->msg=>match msg.map_err(io::Error::other)? {
                Message::Request(req)=>{
                    if state.connection.handle_shutdown(&req).map_err(io::Error::other)? {return Ok(());}
                    if let Err(e)=state.request(&req){state.reply(req.id,Err(e));}
                }
                Message::Notification(note)=>{
                    if note.method=="exit" {return Ok(());}
                    if let Err(e)=state.notification(&note){state.warn(&e.message);}
                }
                Message::Response(_)=>{}
            },
            recv(state.pool.finished)->msg=>state.finish(msg.map_err(io::Error::other)?),
            recv(state.reload.loaded)->event=>state.loaded(event.map_err(io::Error::other)?),
            recv(state.reload.changes)->event=>{
                let event=event.map_err(io::Error::other)?;
                let mut java=Vec::new();
                let mut build=false;
                for next in std::iter::once(event).chain(state.reload.changes.try_iter()) {
                    match next {
                        WatchEvent::BuildFile=>build=true,
                        WatchEvent::JavaFiles(paths)=>java.extend(paths),
                    }
                }
                if build {
                    state.reload(false);
                } else if !java.is_empty() {
                    state.apply_disk_paths(java);
                }
            },
        }
        if last_rss_trace.elapsed() >= std::time::Duration::from_secs(1) {
            last_rss_trace = std::time::Instant::now();
            if jux_base::trace::enabled() {
                if let Some(memory) = memory_stats::memory_stats() {
                    jux_base::trace::counter(
                        "memory",
                        "rss_bytes",
                        u64::try_from(memory.physical_mem).unwrap_or(u64::MAX),
                    );
                }
                jux_base::trace::counter(
                    "workload",
                    "pending_requests",
                    u64::try_from(state.pending.len()).unwrap_or(u64::MAX),
                );
            }
        }
    }
}

fn document_uri(params: &Value) -> Result<&str> {
    params["textDocument"]["uri"]
        .as_str()
        .ok_or_else(|| invalid("missing textDocument.uri"))
}
fn version(params: &Value) -> Result<i32> {
    params["textDocument"]["version"]
        .as_i64()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| invalid("missing document version"))
}

impl MainLoop {
    fn notify(&self, method: &str, params: Value) {
        let _ = self
            .connection
            .sender
            .send(Message::Notification(Notification::new(
                method.into(),
                params,
            )));
    }
    fn reply(&self, id: RequestId, result: Result<Value>) {
        let response = match result {
            Ok(value) => Response::new_ok(id, value),
            Err(error) => Response {
                id,
                result: None,
                error: Some(error),
            },
        };
        let _ = self.connection.sender.send(Message::Response(response));
    }
    fn warn(&self, message: &str) {
        self.notify("window/showMessage", json!({"type":2,"message":message}));
    }
    fn watch_warning(&self) {
        if let Some(error) = self.reload.watch_error() {
            self.warn(&format!(
                "jux: file watching unavailable: {error}; use jux.syncProject to reload"
            ));
        }
    }
    fn status(&self) {
        self.notify("jux/status",json!({"stage":format!("{:?}",self.stage),"gaps":*self.project.gaps,"environmentEpoch":self.stamp.environment,"loading":self.loading}));
    }
    fn invalidate(&mut self) {
        self.pool.invalidate();
        self.stamp.revision += 1;
    }
    fn reload(&mut self, sync: bool) {
        self.loading = true;
        self.invalidate();
        self.reload.request(sync);
        self.status();
    }
    fn loaded(&mut self, event: Loaded) {
        if event.sequence != self.reload.sequence {
            return;
        }
        self.invalidate();
        self.loading = false;
        let result = match event.project {
            Ok(mut project) => {
                for (path, doc) in &mut self.documents {
                    doc.file = project.overlay(path, doc.text.clone());
                    doc.lint = Arc::new(self.loader.lint(path));
                    doc.format = Arc::new(self.loader.format(path));
                }
                let warnings = std::mem::take(&mut project.warnings);
                self.project = project;
                self.stamp.environment += 1;
                self.index = None;
                allocator::release();
                if !warnings.is_empty() {
                    self.warn(&format!(
                        "jux: skipped unreadable sources: {}",
                        warnings.join("; ")
                    ));
                }
                Ok(Value::Null)
            }
            Err(reason) => {
                let message = format!(
                    "Project model stale/partial: {reason}. Fix the build configuration and run jux.syncProject."
                );
                self.warn(&message);
                self.project.gaps = Arc::new(vec![message.clone()]);
                Err(failed(message))
            }
        };
        for id in std::mem::take(&mut self.sync_requests) {
            self.reply(id, result.clone());
        }
        self.stage = ReadinessStage::LocalSemanticReady;
        self.status();
        self.refresh(None);
    }
    fn notification(&mut self, note: &Notification) -> Result<()> {
        let p = &note.params;
        match note.method.as_str() {
            "$/cancelRequest" => {
                if let Ok(id) = serde_json::from_value::<RequestId>(p["id"].clone())
                    && let Some(flag) = self.pending.get(&id)
                {
                    flag.store(true, Ordering::Release);
                }
            }
            "workspace/didChangeWatchedFiles" => {
                let mut paths = Vec::new();
                let mut build = false;
                if let Some(items) = p["changes"].as_array() {
                    for item in items {
                        let Some(file) = item["uri"].as_str().and_then(|u| path(u).ok()) else {
                            continue;
                        };
                        if build_file(&file) {
                            build = true;
                            break;
                        }
                        paths.push(file);
                    }
                }
                if build {
                    self.reload(false);
                } else if !paths.is_empty() {
                    self.apply_disk_paths(paths);
                }
            }
            "textDocument/didOpen" | "textDocument/didChange" => {
                self.edit(p, note.method.ends_with("didOpen"))?;
            }
            "textDocument/didClose" => {
                let name = document_uri(p)?;
                let file = path(name)?;
                if let Some(doc) = self.documents.remove(&file) {
                    let old_shape = self.index.as_ref().map(|_| {
                        self.project
                            .host
                            .snapshot()
                            .session()
                            .decl_shape(doc.file)
                            .clone()
                    });
                    self.invalidate();
                    Arc::make_mut(&mut self.versions).remove(&file);
                    self.dirty.remove(&file);
                    self.notify(
                        "textDocument/publishDiagnostics",
                        json!({"uri":name,"diagnostics":[]}),
                    );
                    if let Err(e) = self.project.host.set_disk_or_overlay(doc.file) {
                        self.project.host.remove_file(doc.file);
                        self.project.files.remove(&file);
                        Arc::make_mut(&mut self.project.gaps).push(e.to_string());
                    } else if !file.is_file() {
                        self.project.files.remove(&file);
                    }
                    if self.index.is_some() {
                        let new_id = self.project.files.get(&file).copied();
                        let snapshot = self.project.host.snapshot();
                        let session = snapshot.session();
                        if let Some(index) = self.index.as_mut() {
                            let index = Arc::make_mut(index);
                            match new_id {
                                Some(new_id) => {
                                    let shape = session.decl_shape(new_id);
                                    let filter =
                                        jux_stub::IdentifierFilter::new(session.text(new_id));
                                    let unchanged = new_id == doc.file
                                        && old_shape.as_ref().is_some_and(|old| old == shape);
                                    if new_id != doc.file {
                                        index.remove_source(doc.file);
                                    }
                                    if unchanged {
                                        index.update_filter(new_id, filter);
                                    } else {
                                        index.update_source(
                                            new_id,
                                            shape,
                                            filter,
                                            session.path(new_id),
                                        );
                                    }
                                }
                                None => index.remove_source(doc.file),
                            }
                        }
                        self.stage = ReadinessStage::LocalSemanticReady;
                    }
                    self.refresh(None);
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn edit(&mut self, p: &Value, open: bool) -> Result<()> {
        let name = document_uri(p)?;
        let file = path(name)?;
        let version = version(p)?;
        let text: Arc<str> = if open {
            p["textDocument"]["text"]
                .as_str()
                .ok_or_else(|| invalid("missing opened text"))?
                .into()
        } else {
            let doc = self
                .documents
                .get(&file)
                .ok_or_else(|| invalid("change for closed document"))?;
            if version <= doc.version {
                return Err(invalid("out-of-order document version"));
            }
            self.encoding.patch(&doc.text, &p["contentChanges"])?.into()
        };
        let lines = Arc::new(LineIndex::try_new(&text).map_err(|e| invalid(e.to_string()))?);
        let previous = self.project.files.get(&file).copied();
        let old_shape = previous.filter(|_| self.index.is_some()).map(|id| {
            self.project
                .host
                .snapshot()
                .session()
                .decl_shape(id)
                .clone()
        });
        self.invalidate();
        let id = self.project.overlay(&file, text.clone());
        let unchanged = if self.index.is_some() {
            let snapshot = self.project.host.snapshot();
            let session = snapshot.session();
            let new_shape = session.decl_shape(id);
            let unchanged = previous == Some(id) && old_shape.as_ref() == Some(new_shape);
            let filter = jux_stub::IdentifierFilter::new(&text);
            if let Some(index) = self.index.as_mut() {
                let index = Arc::make_mut(index);
                if let Some(old) = previous
                    && old != id
                {
                    index.remove_source(old);
                }
                if unchanged {
                    index.update_filter(id, filter);
                } else {
                    index.update_source(id, new_shape, filter, session.path(id));
                }
            }
            unchanged
        } else {
            false
        };
        if !unchanged && self.index.is_some() {
            self.stage = ReadinessStage::LocalSemanticReady;
        }
        Arc::make_mut(&mut self.versions).insert(file.clone(), version);
        if open {
            self.documents.insert(
                file.clone(),
                Document {
                    file: id,
                    uri: name.to_owned(),
                    generation: self.stamp.revision,
                    version,
                    text,
                    lines,
                    lint: Arc::new(self.loader.lint(&file)),
                    format: Arc::new(self.loader.format(&file)),
                },
            );
        } else if let Some(doc) = self.documents.get_mut(&file) {
            doc.text = text;
            doc.lines = lines;
            doc.version = version;
        }
        self.refresh(unchanged.then_some(&file));
        Ok(())
    }
    fn apply_disk_paths(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        let open: HashSet<PathBuf> = self.documents.keys().cloned().collect();
        let mut changed = false;
        let mut index_changed = false;
        for raw_path in paths {
            let path = normalize(&raw_path);
            let mut tracked: Vec<(PathBuf, FileId, Option<jux_stub::FileDeclShape>)> = Vec::new();
            if self.index.is_some() {
                if let Some(&id) = self.project.files.get(&path) {
                    let shape = {
                        let snapshot = self.project.host.snapshot();
                        snapshot.session().decl_shape(id).clone()
                    };
                    tracked.push((path.clone(), id, Some(shape)));
                } else if !path.is_file() {
                    let snapshot = self.project.host.snapshot();
                    let session = snapshot.session();
                    for (existing, &id) in &self.project.files {
                        if existing.starts_with(&path)
                            && !open.contains(existing)
                            && !existing.is_file()
                        {
                            tracked.push((
                                existing.clone(),
                                id,
                                Some(session.decl_shape(id).clone()),
                            ));
                        }
                    }
                }
            }
            if !self.project.sync_disk_java(&raw_path, &open) {
                continue;
            }
            changed = true;
            if self.index.is_none() {
                continue;
            }
            let snapshot = self.project.host.snapshot();
            let session = snapshot.session();
            let mut handled = HashSet::new();
            let Some(index) = self.index.as_mut() else {
                continue;
            };
            let index = Arc::make_mut(index);
            for (old_path, old_id, old_shape) in tracked {
                let new_id = self.project.files.get(&old_path).copied();
                match new_id {
                    None => {
                        index.remove_source(old_id);
                        index_changed = true;
                    }
                    Some(new_id) => {
                        let shape = session.decl_shape(new_id);
                        let filter = jux_stub::IdentifierFilter::new(session.text(new_id));
                        let unchanged =
                            new_id == old_id && old_shape.as_ref().is_some_and(|old| old == shape);
                        if new_id != old_id {
                            index.remove_source(old_id);
                            index_changed = true;
                        }
                        if unchanged {
                            index.update_filter(new_id, filter);
                        } else {
                            index.update_source(new_id, shape, filter, session.path(new_id));
                            index_changed = true;
                        }
                        handled.insert(new_id);
                    }
                }
            }
            if let Some(new_id) = self.project.files.get(&path).copied()
                && !handled.contains(&new_id)
            {
                let shape = session.decl_shape(new_id);
                let filter = jux_stub::IdentifierFilter::new(session.text(new_id));
                index.update_source(new_id, shape, filter, session.path(new_id));
                index_changed = true;
            }
        }
        if changed {
            if index_changed {
                self.stage = ReadinessStage::LocalSemanticReady;
            }
            self.invalidate();
            self.refresh(None);
        }
    }
    fn refresh(&mut self, only: Option<&Path>) {
        if let Some(path) = only {
            self.dirty.insert(path.to_owned());
        } else {
            self.dirty.extend(self.documents.keys().cloned());
        }
        if self.index.is_none() && self.stage != ReadinessStage::SyntaxReady {
            self.stage = ReadinessStage::LocalSemanticReady;
            let binary = self.binary.clone();
            self.pool.submit(
                self.project.host.snapshot(),
                self.stamp,
                None,
                false,
                move |session| {
                    let _span = jux_base::trace::span("lsp", "index_warmup");
                    // Cancellation unwinds through queries; keep the lock outside that scope.
                    let cached = binary
                        .lock()
                        .expect("binary index cache lock poisoned")
                        .clone();
                    let (index, rebuilt) = Index::build_with_binary(session, cached.as_deref());
                    if let Some(rebuilt) = rebuilt {
                        *binary.lock().expect("binary index cache lock poisoned") =
                            Some(Arc::new(rebuilt));
                    }
                    Output::Warm(index)
                },
            );
        }
        for path in &self.dirty {
            let doc = &self.documents[path];
            let (file, uri, version, generation) =
                (doc.file, doc.uri.clone(), doc.version, doc.generation);
            let (engine, lines, stage, encoding) = (
                doc.lint.clone(),
                doc.lines.clone(),
                self.stage,
                self.encoding,
            );
            let (archives, cache) = (self.project.archives.clone(), self.cache.clone());
            self.pool.submit(
                self.project.host.snapshot(),
                self.stamp,
                None,
                false,
                move |session| {
                    let ide = Context {
                        session,
                        file,
                        index: None,
                        archives: &archives,
                        cache: &cache,
                    };
                    let items = {
                        let _span = jux_base::trace::span("lsp", "publish_diagnostics");
                        crate::protocol::diagnostics(&ide, stage, &engine, encoding, &lines)
                    };
                    Output::Diagnostics {
                        uri,
                        version,
                        generation,
                        items,
                    }
                },
            );
        }
        self.ready();
    }
    fn ready(&mut self) {
        if self.index.is_some()
            && self.dirty.is_empty()
            && self.stage == ReadinessStage::LocalSemanticReady
            && !self.loading
        {
            self.stage = ReadinessStage::GlobalIndexReady;
            self.status();
            allocator::release();
        }
    }
    fn finish(&mut self, done: Finished) {
        if let Some(id) = done.id {
            let Some(flag) = self.pending.remove(&id) else {
                return;
            };
            let result = if flag.load(Ordering::Acquire) {
                Err(error(ErrorCode::RequestCanceled, "request cancelled"))
            } else if done.stamp != self.stamp {
                Err(error(
                    ErrorCode::ContentModified,
                    "document or project changed",
                ))
            } else if let Some(Output::Reply(result)) = done.output {
                result
            } else {
                Err(error(ErrorCode::RequestCanceled, "analysis cancelled"))
            };
            self.reply(id, result);
        } else if done.stamp == self.stamp {
            match done.output {
                Some(Output::Warm(index)) => self.index = Some(Arc::new(index)),
                Some(Output::Diagnostics {
                    uri,
                    version,
                    generation,
                    items,
                }) => {
                    if let Ok(file) = path(&uri)
                        && self
                            .documents
                            .get(&file)
                            .is_some_and(|d| d.version == version && d.generation == generation)
                    {
                        self.dirty.remove(&file);
                        self.notify(
                            "textDocument/publishDiagnostics",
                            json!({"uri":uri,"version":version,"diagnostics":items}),
                        );
                    }
                }
                _ => {}
            }
            self.ready();
        }
    }
}

impl MainLoop {
    fn request(&mut self, request: &Request) -> Result<()> {
        let _span = jux_base::trace::span_with_arg("lsp", "lsp_request", || {
            format!("method={}", request.method)
        });
        let params = &request.params;
        match request.method.as_str() {
            "jux/workload" => {
                let snapshot = self.project.host.snapshot();
                let result = workload(&snapshot.session(), self.pool.cancelled_micros());
                self.reply(request.id.clone(), result);
                return Ok(());
            }
            "workspace/executeCommand" => {
                match params["command"].as_str() {
                    Some("jux.syncProject") => {
                        self.sync_requests.push(request.id.clone());
                        self.reload(true);
                    }
                    Some("jux.verifyUnopenedDigests" | "jux.verifyAndApplyRename") => {
                        self.verify(&params["arguments"][0])?;
                        self.reply(request.id.clone(), Ok(Value::Bool(true)));
                    }
                    _ => return Err(invalid("unknown command")),
                }
                return Ok(());
            }
            "textDocument/rename" | "textDocument/prepareRename" | "textDocument/references"
                if self.loading || self.stage != ReadinessStage::GlobalIndexReady =>
            {
                return Err(failed("global index warming up or project reloading"));
            }
            "workspace/symbol"
                if !self.project.files.is_empty()
                    && (self.loading || self.stage != ReadinessStage::GlobalIndexReady) =>
            {
                return Err(failed("global index warming up or project reloading"));
            }
            "textDocument/rename" | "textDocument/prepareRename"
                if !self.project.gaps.is_empty() =>
            {
                return Err(failed(format!(
                    "partial project model: {}",
                    self.project.gaps.join("; ")
                )));
            }
            _ => {}
        }
        let path = if request.method == "workspace/symbol" {
            let Some(file) = self.project.files.keys().next() else {
                self.reply(request.id.clone(), Ok(json!([])));
                return Ok(());
            };
            file.clone()
        } else {
            path(document_uri(params)?)?
        };
        let file = *self
            .project
            .files
            .get(&path)
            .ok_or_else(|| invalid("document is not loaded"))?;
        if matches!(
            request.method.as_str(),
            "textDocument/rename"
                | "textDocument/prepareRename"
                | "textDocument/formatting"
                | "textDocument/rangeFormatting"
                | "textDocument/codeAction"
        ) && is_under_external_root(&path, &self.cache)
        {
            return Err(failed("external source is read-only"));
        }
        self.schedule(request, &path, file)
    }
    fn schedule(&mut self, request: &Request, path: &Path, file: FileId) -> Result<()> {
        let params = &request.params;
        let (engine, options, lines) = if let Some(doc) = self.documents.get(path) {
            if let Some(v) = params["textDocument"]["version"].as_i64()
                && v != i64::from(doc.version)
            {
                return Err(error(
                    ErrorCode::ContentModified,
                    "document version mismatch",
                ));
            }
            (
                doc.lint.clone(),
                doc.format.clone(),
                Some(doc.lines.clone()),
            )
        } else {
            (
                Arc::new(self.loader.lint(path)),
                Arc::new(self.loader.format(path)),
                None,
            )
        };
        let (method, params) = (request.method.clone(), params.clone());
        let (index, archives, cache) = (
            self.index.clone(),
            self.project.archives.clone(),
            self.cache.clone(),
        );
        let (stage, encoding, annotations) = (self.stage, self.encoding, self.annotations);
        let (versions, gaps) = (self.versions.clone(), self.project.gaps.clone());
        let urgent = !matches!(
            method.as_str(),
            "textDocument/references"
                | "textDocument/semanticTokens/full"
                | "textDocument/semanticTokens/range"
                | "textDocument/inlayHint"
                | "workspace/symbol"
        );
        let flag = self.pool.submit(
            self.project.host.snapshot(),
            self.stamp,
            Some(request.id.clone()),
            urgent,
            move |session| {
                let ide = Context {
                    session,
                    file,
                    index: index.as_deref(),
                    archives: &archives,
                    cache: &cache,
                };
                let lines = match lines {
                    Some(lines) => lines,
                    None => match LineIndex::try_new(session.text(file)) {
                        Ok(lines) => Arc::new(lines),
                        Err(_) => {
                            return Output::Reply(Err(failed(
                                "source text exceeds maximum indexed size",
                            )));
                        }
                    },
                };
                let req = RequestContext {
                    ide,
                    method: &method,
                    params: &params,
                    stage,
                    engine: &engine,
                    options: &options,
                    versions: &versions,
                    gaps: &gaps,
                    annotations,
                    encoding,
                    lines: &lines,
                };
                Output::Reply(req.dispatch())
            },
        );
        self.pending.insert(request.id.clone(), flag);
        Ok(())
    }
    fn verify(&self, value: &Value) -> Result<()> {
        let digests = value
            .as_object()
            .ok_or_else(|| invalid("expected URI to SHA-256 map"))?;
        for (name, expected) in digests {
            let file = path(name)?;
            if is_under_external_root(&file, &self.cache) {
                return Err(failed("external source is read-only"));
            }
            if !self.project.files.contains_key(&file) || self.documents.contains_key(&file) {
                return Err(failed(format!("file ownership changed: {name}")));
            }
            let data = fs::read(&file).map_err(|e| failed(format!("{name}: {e}")))?;
            if expected.as_str() != Some(&jux_base::Sha256Digest::hash(&data).to_hex()) {
                return Err(failed(format!("file changed on disk: {name}")));
            }
        }
        Ok(())
    }
}
fn workload(session: &AnalysisSession<'_>, cancelled: u64) -> Result<Value> {
    let stats = session.workload_stats();
    let mut files = serde_json::Map::new();
    for id in session.files() {
        files.insert(
            uri(session.path(id))?,
            Value::from(session.inferred_bodies(id)),
        );
    }
    Ok(
        json!({"sources":files.len(),"inferByUri":files,"inferBody":session.executions(QueryEventKind::InferBody),"parseSkeleton":session.executions(QueryEventKind::ParseSkeleton),"classEntriesLoaded":stats.class_entries_loaded,"classBytesLoaded":stats.class_bytes_loaded,"cancelledMicros":cancelled,"rssBytes":memory_stats::memory_stats().map(|m|m.physical_mem)}),
    )
}
