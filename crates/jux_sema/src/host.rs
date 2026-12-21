//! Single-writer ownership and read-only worker snapshots.

use jux_base::FileId;
use jux_db::{
    CompilationView, CompilationViewInput, DatabaseSnapshot, QueryEventKind, RootDatabase,
    SourceFile, WorkspaceGraphInput,
};
use jux_stub::StubStore;
use jux_vfs::{Vfs, VfsPath};
use rustc_hash::FxHashMap;
use salsa::Setter as _;
use std::{
    io,
    ops::Index,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};

use crate::AnalysisSession;
use crate::usage::MethodUses;

/// File-id partition size for copy-on-write source snapshotting.
#[cfg(not(test))]
const SOURCE_CHUNK_SIZE: usize = 1024;
/// Reduced chunk size keeps the unit test below cheap; production uses 1024.
#[cfg(test)]
const SOURCE_CHUNK_SIZE: usize = 64;

/// Chunked copy-on-write file map shared between the writer and snapshots.
///
/// Moving to a new revision clones only the outer chunk pointer vector, and a
/// write inside one chunk copies only that chunk's map when a snapshot holds it.
#[derive(Clone, Default)]
pub(crate) struct SourceRegistry {
    chunks: Vec<Arc<FxHashMap<FileId, SourceFile>>>,
}

impl SourceRegistry {
    fn chunk_index(id: FileId) -> usize {
        id.as_u32() as usize / SOURCE_CHUNK_SIZE
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "registry lookups mirror FxHashMap's borrowed-key API"
    )]
    pub(crate) fn get(&self, id: &FileId) -> Option<&SourceFile> {
        self.chunks
            .get(Self::chunk_index(*id))
            .and_then(|chunk| chunk.get(id))
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "registry lookups mirror FxHashMap's borrowed-key API"
    )]
    pub(crate) fn contains_key(&self, id: &FileId) -> bool {
        self.get(id).is_some()
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &FileId> + '_ {
        self.chunks.iter().flat_map(|chunk| chunk.keys())
    }

    fn chunk_mut(&mut self, id: FileId) -> &mut FxHashMap<FileId, SourceFile> {
        let index = Self::chunk_index(id);
        if self.chunks.len() <= index {
            self.chunks
                .resize_with(index + 1, || Arc::new(FxHashMap::default()));
        }
        Arc::make_mut(&mut self.chunks[index])
    }

    pub(crate) fn insert(&mut self, id: FileId, file: SourceFile) -> Option<SourceFile> {
        self.chunk_mut(id).insert(id, file)
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "registry lookups mirror FxHashMap's borrowed-key API"
    )]
    pub(crate) fn remove(&mut self, id: &FileId) -> Option<SourceFile> {
        let index = Self::chunk_index(*id);
        // Removing an absent chunk must not allocate one.
        self.chunks
            .get_mut(index)
            .and_then(|chunk| Arc::make_mut(chunk).remove(id))
    }
}

impl Index<&FileId> for SourceRegistry {
    type Output = SourceFile;

    fn index(&self, id: &FileId) -> &Self::Output {
        self.get(id)
            .unwrap_or_else(|| panic!("source file {id} is not in this snapshot"))
    }
}

/// A single writer. A batch of new sources becomes visible atomically at the
/// next snapshot, avoiding a copy of a module's source list per inserted file.
pub struct AnalysisHost {
    state: Mutex<State>,
    vfs: Vfs,
    sources: Arc<SourceRegistry>,
    configs: FxHashMap<PathBuf, String>,
}

struct State {
    db: RootDatabase,
    graph: WorkspaceGraphInput,
    modules: Vec<CompilationViewInput>,
    pending: FxHashMap<CompilationViewInput, Vec<SourceFile>>,
}

impl State {
    fn publish(&mut self) {
        if self.graph.modules(&self.db) != &self.modules {
            self.graph
                .set_modules(&mut self.db)
                .to(self.modules.clone());
            let by_name: FxHashMap<_, _> = self
                .modules
                .iter()
                .map(|&m| (m.config(&self.db).module_id.clone(), m))
                .collect();
            for &module in &self.modules {
                let dependencies: Vec<_> = module
                    .config(&self.db)
                    .dependencies
                    .iter()
                    .filter_map(|name| by_name.get(name).copied())
                    .collect();
                if module.dependencies(&self.db) != &dependencies {
                    module.set_dependencies(&mut self.db).to(dependencies);
                }
            }
        }
        for (module, mut files) in self.pending.drain() {
            let current = module.files(&self.db);
            if !current.is_empty() {
                let mut all = current.clone();
                all.append(&mut files);
                files = all;
            }
            module.set_files(&mut self.db).to(files);
            self.db.prepare_stubs(module);
        }
    }
}

impl Default for AnalysisHost {
    fn default() -> Self {
        Self::new(None)
    }
}

impl AnalysisHost {
    /// Creates an isolated analysis database. A cache directory enables persistent stubs.
    pub fn new(cache: Option<PathBuf>) -> Self {
        let db = RootDatabase::new(cache.map(StubStore::new));
        let graph = WorkspaceGraphInput::new(&db, Vec::new());
        Self {
            state: Mutex::new(State {
                db,
                graph,
                modules: Vec::new(),
                pending: FxHashMap::default(),
            }),
            vfs: Vfs::default(),
            sources: Arc::default(),
            configs: FxHashMap::default(),
        }
    }

    /// Registers a view; dependency names are linked when the graph is published.
    pub fn add_module(&mut self, config: CompilationView) -> CompilationViewInput {
        let state = self.writer();
        let view = CompilationViewInput::new(&state.db, config, Vec::new(), Vec::new());
        state.modules.push(view);
        view
    }

    fn writer(&mut self) -> &mut State {
        self.state.get_mut().expect("analysis writer lock poisoned")
    }

    /// Registers an editor buffer with default configuration if config discovery fails.
    pub fn add_file(
        &mut self,
        module: CompilationViewInput,
        path: PathBuf,
        text: Arc<str>,
    ) -> FileId {
        let config = self.config_for(&path).unwrap_or_default();
        self.register(module, path, text, config)
    }

    /// Registers a source, checking for hierarchical Lombok configuration.
    ///
    /// # Errors
    /// Returns an I/O error when a configuration file cannot be read.
    pub fn try_add_file(
        &mut self,
        module: CompilationViewInput,
        path: PathBuf,
        text: Arc<str>,
    ) -> io::Result<FileId> {
        let config = self.config_for(&path)?;
        Ok(self.register(module, path, text, config))
    }

    fn config_for(&mut self, path: &std::path::Path) -> io::Result<String> {
        let Some(parent) = path.parent() else {
            return Ok(String::new());
        };
        if let Some(config) = self.configs.get(parent) {
            return Ok(config.clone());
        }
        let config = jux_augment::load_config(path)?;
        self.configs.insert(parent.to_owned(), config.clone());
        Ok(config)
    }

    fn register(
        &mut self,
        module: CompilationViewInput,
        path: PathBuf,
        text: Arc<str>,
        config: String,
    ) -> FileId {
        let key = VfsPath::Real(path.clone());
        if let Some(id) = self.vfs.file_id(&key)
            && self.sources.contains_key(&id)
        {
            self.update_file(id, text);
            return id;
        }
        let (id, _) = self.vfs.set_overlay(key, Arc::clone(&text));
        let digest = self.vfs.digest(id).expect("overlay just installed");
        let state = self.writer();
        let file = SourceFile::new(&state.db, id, module, path, text, digest, config);
        state.pending.entry(module).or_default().push(file);
        Arc::make_mut(&mut self.sources).insert(id, file);
        id
    }

    /// Updates the VFS and database only if the visible bytes have changed.
    /// All snapshots on the calling thread must have been dropped before writing.
    ///
    /// # Panics
    /// `id` must have been registered on this host.
    pub fn update_file(&mut self, id: FileId, text: Arc<str>) {
        let file = self.sources[&id];
        let path = self.vfs.file_path(id).clone();
        self.vfs.set_overlay(path, Arc::clone(&text));
        let digest = self.vfs.digest(id).expect("overlay just installed");
        let db = &mut self.writer().db;
        if digest != file.content_digest(db) {
            file.set_text(db).to(text);
            file.set_content_digest(db).to(digest);
        }
    }

    /// Detaches a file from its compilation view and future snapshots.
    pub fn remove_file(&mut self, id: FileId) {
        self.vfs.remove(id);
        let Some(file) = Arc::make_mut(&mut self.sources).remove(&id) else {
            return;
        };
        let state = self.writer();
        let module = file.view(&state.db);
        if let Some(pending) = state.pending.get_mut(&module) {
            pending.retain(|candidate| *candidate != file);
        }
        let mut files = module.files(&state.db).clone();
        files.retain(|candidate| *candidate != file);
        module.set_files(&mut state.db).to(files);
        state.db.prepare_stubs(module);
    }

    /// Restores the current disk contents after closing an overlay, or removes a deleted file.
    ///
    /// Unknown or already-removed identities are a safe no-op, including any
    /// stale VFS state for that identity.
    ///
    /// # Errors
    /// Returns an error when the disk snapshot cannot be read.
    pub fn set_disk_or_overlay(&mut self, id: FileId) -> Result<(), jux_vfs::VfsError> {
        if !self.sources.contains_key(&id) {
            self.vfs.remove(id);
            return Ok(());
        }
        self.vfs.clear_overlay(id)?;
        if let (Some(text), Some(digest)) = (self.vfs.text(id).cloned(), self.vfs.digest(id)) {
            let Some(&file) = self.sources.get(&id) else {
                return Ok(());
            };
            let db = &mut self.writer().db;
            if digest != file.content_digest(db) {
                file.set_text(db).to(text);
                file.set_content_digest(db).to(digest);
            }
        } else {
            self.remove_file(id);
        }
        Ok(())
    }

    /// Captures one revision. Salsa cancels workers on a concurrent edit and
    /// waits for their snapshots to be dropped before publishing new inputs.
    ///
    /// # Panics
    /// Panics if publishing a previous batch poisoned the writer lock.
    pub fn snapshot(&self) -> AnalysisSnapshot {
        let mut state = self.state.lock().expect("analysis writer lock poisoned");
        state.publish();
        AnalysisSnapshot {
            storage: state.db.snapshot(),
            sources: Arc::clone(&self.sources),
            method_uses: Arc::new(OnceLock::new()),
        }
    }
}

/// Cheap to clone; use one independent session per worker thread.
#[derive(Clone)]
pub struct AnalysisSnapshot {
    storage: DatabaseSnapshot,
    sources: Arc<SourceRegistry>,
    method_uses: Arc<OnceLock<MethodUses>>,
}

impl AnalysisSnapshot {
    /// Starts an immutable query session scoped to this revision.
    pub fn session(&self) -> AnalysisSession<'_> {
        AnalysisSession {
            db: self.storage.worker(),
            sources: &self.sources,
            method_uses: &self.method_uses,
        }
    }

    /// Runs one request with cooperative cancellation at the worker boundary.
    ///
    /// # Errors
    /// A concurrent edit invalidated the revision before the request finished.
    pub fn try_analyze<T>(
        &self,
        f: impl FnOnce(&AnalysisSession<'_>) -> T + std::panic::UnwindSafe,
    ) -> Result<T, salsa::Cancelled> {
        salsa::Cancelled::catch(std::panic::AssertUnwindSafe(|| f(&self.session())))
    }
}

impl AnalysisSession<'_> {
    /// Number of actual query executions, shared across worker sessions.
    pub fn executions(&self, event: QueryEventKind) -> usize {
        self.db.executions(event)
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AnalysisHost>();
    assert_send_sync::<AnalysisSnapshot>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use jux_db::CompilationView;

    #[test]
    fn live_snapshot_shares_unmodified_source_chunks() {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let mut chunk_ids: [Vec<FileId>; 3] = Default::default();
        for index in 0..3 * SOURCE_CHUNK_SIZE {
            let text: Arc<str> = Arc::from(format!("class C{index} {{}}"));
            let id = host.add_file(module, format!("File{index}.java").into(), text);
            chunk_ids[SourceRegistry::chunk_index(id)].push(id);
        }

        let snapshot = host.snapshot();
        let original_files: Vec<_> = snapshot.session().files().collect();

        let writer = Arc::make_mut(&mut host.sources);
        let first = chunk_ids[1][0];
        let second = chunk_ids[2][0];
        let first_text = format!("class C{} {{}}", first.as_u32());
        let second_text = format!("class C{} {{}}", second.as_u32());

        let first_file = writer.remove(&first).expect("entry in chunk 1");
        assert!(
            writer.get(&first).is_none(),
            "removed chunk 1 key must be absent from the writer"
        );
        assert!(
            snapshot.session().files().any(|id| id == first),
            "live snapshot must retain the removed chunk 1 key"
        );
        assert_eq!(
            snapshot.session().text(first),
            first_text,
            "live snapshot must retain the removed chunk 1 text"
        );

        let moved = writer.remove(&second).expect("entry in chunk 2");
        assert!(
            writer.get(&second).is_none(),
            "removed chunk 2 key must be absent from the writer"
        );
        assert!(
            snapshot.session().files().any(|id| id == second),
            "live snapshot must retain the removed chunk 2 key"
        );
        assert_eq!(
            snapshot.session().text(second),
            second_text,
            "live snapshot must retain the removed chunk 2 text"
        );
        assert!(
            writer.insert(second, moved).is_none(),
            "reinserted chunk 2 entry replaces nothing"
        );

        let added = FileId::new(
            u32::try_from(3 * SOURCE_CHUNK_SIZE).expect("fresh chunk boundary fits FileId"),
        );
        assert!(
            writer.insert(added, first_file).is_none(),
            "fresh chunk 3 key must be empty"
        );
        assert!(
            writer.get(&first).is_none(),
            "chunk 1 key must stay absent from the writer"
        );
        assert!(
            writer.get(&added).is_some(),
            "writer must observe the newly inserted key"
        );
        assert!(
            !snapshot.session().files().any(|id| id == added),
            "live snapshot must not observe the newly inserted key"
        );
        assert_eq!(
            snapshot.session().files().collect::<Vec<_>>(),
            original_files,
            "live snapshot must keep its original file set"
        );
        assert_eq!(
            snapshot.session().text(first),
            first_text,
            "live snapshot must keep the original chunk 1 text"
        );
        assert_eq!(
            snapshot.session().text(second),
            second_text,
            "live snapshot must keep the original chunk 2 text"
        );

        assert!(
            Arc::ptr_eq(&writer.chunks[0], &snapshot.sources.chunks[0]),
            "editing other chunks must not clone chunk 0"
        );
        assert!(
            !Arc::ptr_eq(&writer.chunks[1], &snapshot.sources.chunks[1]),
            "editing chunk 1 must copy only that chunk"
        );
        assert!(
            !Arc::ptr_eq(&writer.chunks[2], &snapshot.sources.chunks[2]),
            "editing chunk 2 must copy only that chunk"
        );
        assert_eq!(writer.chunks.len(), 4, "writer gains only chunk 3");
        assert_eq!(
            snapshot.sources.chunks.len(),
            3,
            "live snapshot must not gain a chunk"
        );
    }
}
