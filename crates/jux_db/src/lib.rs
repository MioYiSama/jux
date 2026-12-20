//! The incremental Java database. The only inputs are local values, not project adapters.

mod archive;
#[allow(missing_docs)] // Salsa generates builder and setter items for every input.
mod input;
mod queries;

use jux_stub::{StubPack, StubStore};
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
        self.resources.counts[kind as usize].fetch_add(1, Ordering::Relaxed);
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
        let channel = &view.config(self).spec_channel;
        let contents: Vec<_> = files.iter().map(|f| f.content_digest(self)).collect();
        if let Some(pack) = store.load_pack(jux_stub::pack_key(&contents), channel) {
            Arc::make_mut(&mut self.packs).insert(view, Arc::new(pack));
        } else {
            let entries: Vec<_> = contents
                .into_iter()
                .zip(files.iter().map(|&file| file_decl_shape(self, file)))
                .collect();
            let _ = store.save_pack_if_large(channel, &entries);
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
