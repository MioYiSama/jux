//! The incremental Java database. The only inputs are local values, not project adapters.

mod archive;
#[allow(missing_docs)] // Salsa generates builder and setter items for every input.
mod input;
mod queries;

use jux_stub::{FileDeclShape, StubPack, StubStore};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

pub use archive::PhysicalArchiveCache;
pub use input::{
    CompilationView, CompilationViewInput, PhysicalArchiveInput, PhysicalArchiveKind, SourceFile,
    SourceVisibility, WorkspaceGraphInput,
};
pub use queries::{body_green, file_body_greens, file_decl_shape, file_source_map, parse_skeleton};

/// Execution counters count real computations, not memoized calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryEventKind {
    /// Chameleon parse.
    ParseSkeleton,
    /// Position-free signature projection.
    DeclShape,
    /// Presentation-only query.
    SourceMap,
    /// Inflation and lowering of one executable body.
    LowerBody,
    /// Type and flow analysis of one executable body.
    InferBody,
}

#[derive(Default)]
struct Resources {
    archives: PhysicalArchiveCache,
    class_entries: AtomicUsize,
    class_bytes: AtomicU64,
    inferred: papaya::HashMap<jux_base::FileId, AtomicUsize>,
    store: Option<StubStore>,
    counts: [AtomicUsize; QueryEventKind::InferBody as usize + 1],
}

/// Query interface shared by semantic crates without a project or runtime dependency.
#[salsa::db]
pub trait SourceDatabase: salsa::Database {
    /// Physical archives shared across different logical views.
    fn archive_cache(&self) -> &PhysicalArchiveCache;
    /// Validated immutable module pack from the initial compilation view.
    fn stub_pack(&self, view: CompilationViewInput) -> Option<&StubPack>;
    /// Optional disposable on-disk declaration cache.
    fn stub_store(&self) -> Option<&StubStore>;
    /// Records an execution inside a tracked function.
    fn record_query_event(&self, kind: QueryEventKind);
    /// Counts physical class reads, not hits on the semantic memo table.
    fn record_class_load(&self, bytes: usize);
    /// Attributes an inference execution to the source that owns the body.
    fn record_inference(&self, file: jux_base::FileId);
}

/// Salsa storage with a thread-local query stack.
#[salsa::db]
#[derive(Clone, Default)]
pub struct RootDatabase {
    storage: salsa::Storage<Self>,
    resources: Arc<Resources>,
    packs: Arc<HashMap<CompilationViewInput, Arc<StubPack>>>,
}

#[salsa::db]
impl salsa::Database for RootDatabase {}

#[salsa::db]
impl SourceDatabase for RootDatabase {
    fn archive_cache(&self) -> &PhysicalArchiveCache {
        &self.resources.archives
    }
    fn stub_pack(&self, view: CompilationViewInput) -> Option<&StubPack> {
        self.packs.get(&view).map(Arc::as_ref)
    }
    fn stub_store(&self) -> Option<&StubStore> {
        self.resources.store.as_ref()
    }
    fn record_class_load(&self, bytes: usize) {
        self.resources.class_entries.fetch_add(1, Ordering::Relaxed);
        self.resources
            .class_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }
    fn record_inference(&self, file: jux_base::FileId) {
        self.resources
            .inferred
            .pin()
            .get_or_insert_with(file, AtomicUsize::default)
            .fetch_add(1, Ordering::Relaxed);
    }
    fn record_query_event(&self, kind: QueryEventKind) {
        let count = self.resources.counts[kind as usize].fetch_add(1, Ordering::Relaxed) + 1;
        if jux_base::trace::enabled() {
            let name = match kind {
                QueryEventKind::ParseSkeleton => "parse_skeleton",
                QueryEventKind::DeclShape => "decl_shape",
                QueryEventKind::SourceMap => "source_map",
                QueryEventKind::LowerBody => "lower_body",
                QueryEventKind::InferBody => "infer_body",
            };
            jux_base::trace::counter("workload", name, u64::try_from(count).unwrap_or(u64::MAX));
        }
    }
}

impl RootDatabase {
    /// Starts an independent database with an optional shared disk cache.
    pub fn new(store: Option<StubStore>) -> Self {
        Self {
            storage: salsa::Storage::default(),
            resources: Arc::new(Resources {
                store,
                ..Resources::default()
            }),
            packs: Arc::default(),
        }
    }

    /// Opens the immutable pack for a batch of sources or publishes it once.
    /// Edits continue using content keys; they never rebuild an entire pack.
    pub fn prepare_stubs(&mut self, view: CompilationViewInput) {
        let Some(store) = self.stub_store() else {
            return;
        };
        let files = view.files(self);
        let channel = view.config(self).spec_channel.clone();
        let contents: Vec<_> = files.iter().map(|f| f.content_digest(self)).collect();
        if let Some(pack) = store.load_pack(jux_stub::pack_key(&contents), &channel) {
            Arc::make_mut(&mut self.packs).insert(view, Arc::new(pack));
            return;
        }
        let mut shapes: Vec<Option<FileDeclShape>> = Vec::with_capacity(files.len());
        for &content in &contents {
            shapes.push(
                store
                    .contains(content, &channel)
                    .then(|| store.load(content, &channel))
                    .flatten(),
            );
        }
        let missing: Vec<_> = files
            .iter()
            .enumerate()
            .filter(|&(index, _)| shapes[index].is_none())
            .map(|(index, &file)| (index, Arc::clone(file.text(self))))
            .collect();
        parse_missing_shapes(&missing, &mut shapes);
        let mut entries = Vec::with_capacity(contents.len());
        for (content, shape) in contents.iter().zip(&shapes) {
            let Some(shape) = shape.as_ref() else {
                return;
            };
            entries.push((*content, shape));
        }
        let pack = match store.save_pack_if_large(&channel, &entries) {
            Ok(Some(key)) => store.load_pack(key, &channel).map(Arc::new),
            Ok(None) => {
                for &(index, _) in &missing {
                    if let Some(shape) = &shapes[index] {
                        let _ = store.save(contents[index], &channel, shape);
                    }
                }
                None
            }
            Err(_) => None,
        };
        if let Some(pack) = pack {
            Arc::make_mut(&mut self.packs).insert(view, pack);
        }
    }

    /// Returns a thread-safe handle to the current revision.
    pub fn snapshot(&self) -> DatabaseSnapshot {
        DatabaseSnapshot {
            handle: self.storage.clone().into_zalsa_handle(),
            resources: Arc::clone(&self.resources),
            packs: Arc::clone(&self.packs),
        }
    }

    /// Total executions across all snapshots of this database.
    pub fn executions(&self, event: QueryEventKind) -> usize {
        self.resources.counts[event as usize].load(Ordering::Relaxed)
    }
}

fn extract_shape(text: &str) -> FileDeclShape {
    let parse = jux_syntax::parse(text, jux_syntax::ParseMode::Chameleon);
    let syntax = parse.syntax();
    jux_stub::extract(&syntax, text).0
}

fn parse_missing_shapes(missing: &[(usize, Arc<str>)], shapes: &mut [Option<FileDeclShape>]) {
    if missing.is_empty() {
        return;
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(missing.len());
    if workers <= 1 {
        for (index, text) in missing {
            shapes[*index] = Some(extract_shape(text));
        }
        return;
    }
    let chunk_len = missing.len().div_ceil(workers);
    let mut parsed: Vec<Option<FileDeclShape>> = (0..missing.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        for (chunk, output) in missing.chunks(chunk_len).zip(parsed.chunks_mut(chunk_len)) {
            scope.spawn(move || {
                for (slot, (_, text)) in output.iter_mut().zip(chunk) {
                    *slot = Some(extract_shape(text));
                }
            });
        }
    });
    for ((index, _), shape) in missing.iter().zip(parsed) {
        shapes[*index] = shape;
    }
}

/// Shareable Salsa handle without any worker-local state. Drop before writing.
#[derive(Clone)]
pub struct DatabaseSnapshot {
    handle: salsa::StorageHandle<RootDatabase>,
    resources: Arc<Resources>,
    packs: Arc<HashMap<CompilationViewInput, Arc<StubPack>>>,
}

impl DatabaseSnapshot {
    /// Starts a worker with a fresh Salsa query stack and shared memo tables.
    pub fn worker(&self) -> RootDatabase {
        RootDatabase {
            storage: self.handle.clone().into_storage(),
            resources: Arc::clone(&self.resources),
            packs: Arc::clone(&self.packs),
        }
    }
}

/// Physical classfile work for one database lifetime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkloadStats {
    /// Number of classfiles read, including repeated reads.
    pub class_entries_loaded: usize,
    /// Uncompressed payload bytes.
    pub class_bytes_loaded: u64,
}

impl RootDatabase {
    /// Samples cumulative counters across all workers.
    pub fn workload_stats(&self) -> WorkloadStats {
        WorkloadStats {
            class_entries_loaded: self.resources.class_entries.load(Ordering::Relaxed),
            class_bytes_loaded: self.resources.class_bytes.load(Ordering::Relaxed),
        }
    }

    /// Number of body inference cache misses attributed to one source.
    pub fn inferred_bodies(&self, file: jux_base::FileId) -> usize {
        self.resources
            .inferred
            .pin()
            .get(&file)
            .map_or(0, |count| count.load(Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jux_base::{Digest, FileId};
    use jux_stub::pack_key;
    use jux_syntax::GreenNode;
    use salsa::Setter as _;
    use std::path::{Path, PathBuf};

    static BODY_GREEN_RUNS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

    #[salsa::tracked(returns(clone))]
    fn tracked_body(db: &dyn SourceDatabase, file: SourceFile, index: u32) -> Option<GreenNode> {
        let slot = usize::try_from(index).expect("body index fits usize");
        BODY_GREEN_RUNS
            .get(slot)
            .expect("test tracks two body slots")
            .fetch_add(1, Ordering::Relaxed);
        body_green(db, file, index).clone()
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "jux_db_{tag}_{}_{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn register_sources(
        db: &RootDatabase,
        sources: &[(String, String)],
    ) -> (CompilationViewInput, Vec<SourceFile>) {
        let view =
            CompilationViewInput::new(db, CompilationView::default(), Vec::new(), Vec::new());
        let files: Vec<SourceFile> = sources
            .iter()
            .enumerate()
            .map(|(index, (name, source))| {
                let text: Arc<str> = Arc::from(source.as_str());
                let digest = Digest::hash(text.as_bytes());
                SourceFile::new(
                    db,
                    FileId::new(u32::try_from(index).expect("file index fits")),
                    view,
                    PathBuf::from(name),
                    text,
                    digest,
                    String::new(),
                )
            })
            .collect();
        (view, files)
    }

    fn open_view(
        cache: &Path,
        sources: &[(String, String)],
    ) -> (RootDatabase, CompilationViewInput, Vec<SourceFile>) {
        let mut db = RootDatabase::new(Some(StubStore::new(cache.to_path_buf())));
        let (view, files) = register_sources(&db, sources);
        view.set_files(&mut db).to(files.clone());
        db.prepare_stubs(view);
        (db, view, files)
    }

    fn open_memory_view(
        sources: &[(String, String)],
    ) -> (RootDatabase, CompilationViewInput, Vec<SourceFile>) {
        let mut db = RootDatabase::new(None);
        let (view, files) = register_sources(&db, sources);
        view.set_files(&mut db).to(files.clone());
        (db, view, files)
    }

    fn cache_file_counts(root: &Path) -> (usize, usize) {
        let mut packs = 0;
        let mut entries = 0;
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for item in read {
                let path = item.expect("cache entry").path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|ext| ext == "pack") {
                    packs += 1;
                } else {
                    entries += 1;
                }
            }
        }
        (packs, entries)
    }

    fn large_sources(files: usize, methods: usize) -> Vec<(String, String)> {
        use std::fmt::Write as _;
        (0..files)
            .map(|file| {
                let mut source = format!("package p{file};\npublic class C{file} {{\n");
                for method in 0..methods {
                    writeln!(
                        source,
                        "  public java.util.List<String> method{method}(int a, java.util.Map<String, Integer> b, java.util.List<Long> c) throws java.io.IOException {{ return null; }}"
                    )
                    .expect("write source");
                }
                source.push_str("}\n");
                (format!("C{file}.java"), source)
            })
            .collect()
    }

    #[test]
    fn prepare_stubs_publishes_large_pack_without_duplicate_stubs_and_reuses_it() {
        let cache = TempDir::new("large_pack");
        let store_dir = cache.0.join("stubs");
        let sources = large_sources(8, 120);
        let expected: Vec<_> = sources
            .iter()
            .map(|(_, source)| extract_shape(source))
            .collect();
        let (db, view, files) = open_view(&store_dir, &sources);
        assert_eq!(
            cache_file_counts(&store_dir),
            (1, 0),
            "large module must publish one pack without individual stubs"
        );
        for (file, shape) in files.iter().zip(&expected) {
            assert_eq!(file_decl_shape(&db, *file), shape);
        }
        let channel = view.config(&db).spec_channel.clone();
        let contents: Vec<_> = files.iter().map(|file| file.content_digest(&db)).collect();
        let store = StubStore::new(store_dir.clone());
        assert!(store.load_pack(pack_key(&contents), &channel).is_some());

        let (second, second_view, second_files) = open_view(&store_dir, &sources);
        assert!(second.stub_pack(second_view).is_some());
        for (file, shape) in second_files.iter().zip(&expected) {
            assert_eq!(file_decl_shape(&second, *file), shape);
        }
        assert_eq!(
            second.executions(QueryEventKind::ParseSkeleton),
            0,
            "warm pack must not parse skeletons"
        );
    }

    #[test]
    fn prepare_stubs_refreshes_pack_after_single_file_edit_and_self_heals_corruption() {
        let cache = TempDir::new("pack_refresh");
        let store_dir = cache.0.join("stubs");
        let mut sources = large_sources(8, 120);
        let original: Vec<_> = sources
            .iter()
            .map(|(_, source)| extract_shape(source))
            .collect();
        let (db, _, files) = open_view(&store_dir, &sources);
        for (file, shape) in files.iter().zip(&original) {
            assert_eq!(file_decl_shape(&db, *file), shape);
        }
        drop(db);

        let edited = sources[0]
            .1
            .strip_suffix("}\n")
            .expect("class closing brace")
            .to_owned();
        sources[0].1 = format!("{edited}  public int added() {{ return 7; }}\n}}\n");
        let expected: Vec<_> = sources
            .iter()
            .map(|(_, source)| extract_shape(source))
            .collect();
        assert_ne!(expected[0], original[0]);

        let (second, view, second_files) = open_view(&store_dir, &sources);
        for (file, shape) in second_files.iter().zip(&expected) {
            assert_eq!(file_decl_shape(&second, *file), shape);
        }
        assert_eq!(
            second.executions(QueryEventKind::ParseSkeleton),
            0,
            "refreshed pack must not parse skeletons"
        );
        let channel = view.config(&second).spec_channel.clone();
        let contents: Vec<_> = second_files
            .iter()
            .map(|file| file.content_digest(&second))
            .collect();
        let key = pack_key(&contents);
        assert_eq!(
            cache_file_counts(&store_dir),
            (2, 0),
            "pack refresh must not leave individual stub files"
        );
        drop(second);

        let pack_path = store_dir
            .join(Digest::hash(channel.cache_namespace().as_bytes()).to_hex())
            .join(key.to_hex())
            .with_extension("pack");
        let mut bytes = std::fs::read(&pack_path).expect("read refreshed pack");
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&pack_path, bytes).expect("corrupt refreshed pack");
        let store = StubStore::new(store_dir.clone());
        assert!(
            store.load_pack(key, &channel).is_none(),
            "corrupt payload must be rejected and discarded"
        );

        let (third, third_view, third_files) = open_view(&store_dir, &sources);
        assert!(third.stub_pack(third_view).is_some());
        for (file, shape) in third_files.iter().zip(&expected) {
            assert_eq!(file_decl_shape(&third, *file), shape);
        }
        assert!(
            store.load_pack(key, &channel).is_some(),
            "corrupt pack must self-heal on the next open"
        );
    }

    #[test]
    fn prepare_stubs_small_module_writes_individual_stubs_and_self_heals() {
        let cache = TempDir::new("small_module");
        let store_dir = cache.0.join("stubs");
        let sources = vec![
            (
                "A.java".to_owned(),
                "package p; class A { int value() { return 1; } }\n".to_owned(),
            ),
            (
                "B.java".to_owned(),
                "package p; record B(int x) {}\n".to_owned(),
            ),
        ];
        let expected: Vec<_> = sources
            .iter()
            .map(|(_, source)| extract_shape(source))
            .collect();
        let (db, view, files) = open_view(&store_dir, &sources);
        assert_eq!(
            cache_file_counts(&store_dir),
            (0, 2),
            "small module must write individual stubs only"
        );
        for (file, shape) in files.iter().zip(&expected) {
            assert_eq!(file_decl_shape(&db, *file), shape);
        }
        let channel = view.config(&db).spec_channel.clone();
        let digest = files[0].content_digest(&db);
        let store = StubStore::new(store_dir.clone());
        assert!(store.contains(digest, &channel));
        let entry = store_dir
            .join(Digest::hash(channel.cache_namespace().as_bytes()).to_hex())
            .join(digest.to_hex());
        let mut bytes = std::fs::read(&entry).expect("read individual stub");
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&entry, bytes).expect("corrupt individual stub");
        assert_eq!(store.load(digest, &channel), None);
        assert!(!entry.exists(), "corrupt individual stub must be discarded");
        drop(db);

        let (rebuilt, _, rebuilt_files) = open_view(&store_dir, &sources);
        for (file, shape) in rebuilt_files.iter().zip(&expected) {
            assert_eq!(file_decl_shape(&rebuilt, *file), shape);
        }
        assert!(
            store.load(digest, &channel).is_some(),
            "discarded stub must be rebuilt"
        );
    }

    #[test]
    fn snapshot_workers_share_memoized_queries_and_execution_counters() {
        let sources = vec![(
            "A.java".to_owned(),
            "class A { int value() { return 1; } }\n".to_owned(),
        )];
        let (db, _view, files) = open_memory_view(&sources);
        let file = files[0];
        let snapshot = db.snapshot();
        drop(db);

        let first_worker = snapshot.worker();
        let second_worker = snapshot.worker();
        let shape = file_decl_shape(&first_worker, file);
        assert_eq!(file_decl_shape(&first_worker, file), shape);
        assert_eq!(file_decl_shape(&second_worker, file), shape);
        assert_eq!(first_worker.executions(QueryEventKind::ParseSkeleton), 1);
        assert_eq!(first_worker.executions(QueryEventKind::DeclShape), 1);
        assert_eq!(second_worker.executions(QueryEventKind::ParseSkeleton), 1);
    }

    #[test]
    fn class_load_and_inference_counters_aggregate_across_workers() {
        let sources = vec![("A.java".to_owned(), "class A {}\n".to_owned())];
        let (db, _view, files) = open_memory_view(&sources);
        let file_id = files[0].file_id(&db);
        let other = FileId::new(99);
        let snapshot = db.snapshot();
        let worker = snapshot.worker();

        db.record_class_load(120);
        db.record_class_load(80);
        worker.record_class_load(5);
        assert_eq!(
            db.workload_stats(),
            WorkloadStats {
                class_entries_loaded: 3,
                class_bytes_loaded: 205,
            }
        );

        db.record_inference(file_id);
        worker.record_inference(file_id);
        db.record_inference(file_id);
        assert_eq!(db.inferred_bodies(file_id), 3);
        assert_eq!(worker.inferred_bodies(file_id), 3);
        assert_eq!(db.inferred_bodies(other), 0);
    }

    #[test]
    fn body_green_early_cutoffs_untouched_sibling_after_body_edit() {
        BODY_GREEN_RUNS[0].store(0, Ordering::Relaxed);
        BODY_GREEN_RUNS[1].store(0, Ordering::Relaxed);
        let sources = vec![(
            "A.java".to_owned(),
            "class A { int one() { return 1; } int two() { return 2; } }\n".to_owned(),
        )];
        let (mut db, _view, files) = open_memory_view(&sources);
        let file = files[0];
        assert_eq!(file_body_greens(&db, file).len(), 2);

        let first = tracked_body(&db, file, 0);
        let second = tracked_body(&db, file, 1);
        assert!(first.is_some());
        assert!(second.is_some());
        assert_eq!(
            [
                BODY_GREEN_RUNS[0].load(Ordering::Relaxed),
                BODY_GREEN_RUNS[1].load(Ordering::Relaxed)
            ],
            [1, 1]
        );
        assert_eq!(tracked_body(&db, file, 0), first);
        assert_eq!(tracked_body(&db, file, 1), second);

        let edited = sources[0].1.replace("return 1;", "return 42;");
        let text: Arc<str> = Arc::from(edited.as_str());
        file.set_text(&mut db).to(Arc::clone(&text));
        file.set_content_digest(&mut db)
            .to(Digest::hash(text.as_bytes()));

        let new_first = tracked_body(&db, file, 0);
        let new_second = tracked_body(&db, file, 1);
        assert_ne!(new_first, first);
        assert_eq!(new_second, second);
        assert_eq!(
            [
                BODY_GREEN_RUNS[0].load(Ordering::Relaxed),
                BODY_GREEN_RUNS[1].load(Ordering::Relaxed)
            ],
            [2, 1],
            "editing one method body must early-cutoff the untouched sibling query"
        );
    }
}
