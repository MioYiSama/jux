//! Protocol-independent Java editor queries over a single semantic revision.
pub mod code_actions;
pub mod completion;
pub mod diagnostics;
pub mod external_sources;
pub mod formatting;
pub mod goto;
pub mod hover;
pub mod inlay_hints;
pub mod javadoc;
pub mod refactor;
pub mod references;
pub mod rename;
pub use rename::RewriteDenialReason;
pub mod semantic_tokens;
pub mod signature_help;
pub mod symbols;

use jux_base::{FileId, PlatformApiMode, ReleaseTarget, SpecChannel, Utf8Range};
use jux_sema::AnalysisSession;
use jux_stub::{ClassOrigin, FileDeclShape, IdentifierFilter, StubIndex};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};

/// Debug-build counters for index construction and source updates.
pub mod index_metrics {
    #[cfg(debug_assertions)]
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Cumulative index operation counters, active in debug builds only.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct IndexMetrics {
        /// Binary and platform index builds.
        pub binary_builds: u64,
        /// JAR archive listings during binary index builds.
        pub jar_listings: u64,
        /// Platform catalog listings during binary index builds.
        pub platform_listings: u64,
        /// Source files scanned during full index assembly.
        pub source_scans: u64,
        /// Per-file source replacements applied incrementally.
        pub source_replacements: u64,
        /// Per-file source removals applied incrementally.
        pub source_removals: u64,
    }

    #[cfg(debug_assertions)]
    static BINARY_BUILDS: AtomicU64 = AtomicU64::new(0);
    #[cfg(debug_assertions)]
    static JAR_LISTINGS: AtomicU64 = AtomicU64::new(0);
    #[cfg(debug_assertions)]
    static PLATFORM_LISTINGS: AtomicU64 = AtomicU64::new(0);
    #[cfg(debug_assertions)]
    static SOURCE_SCANS: AtomicU64 = AtomicU64::new(0);
    #[cfg(debug_assertions)]
    static SOURCE_REPLACEMENTS: AtomicU64 = AtomicU64::new(0);
    #[cfg(debug_assertions)]
    static SOURCE_REMOVALS: AtomicU64 = AtomicU64::new(0);

    /// Returns a snapshot of the process-wide debug counters.
    #[must_use]
    pub fn snapshot() -> IndexMetrics {
        #[cfg(debug_assertions)]
        {
            IndexMetrics {
                binary_builds: BINARY_BUILDS.load(Ordering::Relaxed),
                jar_listings: JAR_LISTINGS.load(Ordering::Relaxed),
                platform_listings: PLATFORM_LISTINGS.load(Ordering::Relaxed),
                source_scans: SOURCE_SCANS.load(Ordering::Relaxed),
                source_replacements: SOURCE_REPLACEMENTS.load(Ordering::Relaxed),
                source_removals: SOURCE_REMOVALS.load(Ordering::Relaxed),
            }
        }
        #[cfg(not(debug_assertions))]
        {
            IndexMetrics::default()
        }
    }

    /// Resets all debug counters to zero.
    pub fn reset() {
        #[cfg(debug_assertions)]
        {
            BINARY_BUILDS.store(0, Ordering::Relaxed);
            JAR_LISTINGS.store(0, Ordering::Relaxed);
            PLATFORM_LISTINGS.store(0, Ordering::Relaxed);
            SOURCE_SCANS.store(0, Ordering::Relaxed);
            SOURCE_REPLACEMENTS.store(0, Ordering::Relaxed);
            SOURCE_REMOVALS.store(0, Ordering::Relaxed);
        }
    }

    #[inline]
    pub(crate) fn record_binary_build() {
        #[cfg(debug_assertions)]
        BINARY_BUILDS.fetch_add(1, Ordering::Relaxed);
    }
    #[inline]
    pub(crate) fn record_jar_listing() {
        #[cfg(debug_assertions)]
        JAR_LISTINGS.fetch_add(1, Ordering::Relaxed);
    }
    #[inline]
    pub(crate) fn record_platform_listing() {
        #[cfg(debug_assertions)]
        PLATFORM_LISTINGS.fetch_add(1, Ordering::Relaxed);
    }
    #[inline]
    pub(crate) fn record_source_scan() {
        #[cfg(debug_assertions)]
        SOURCE_SCANS.fetch_add(1, Ordering::Relaxed);
    }
    #[inline]
    pub(crate) fn record_source_replacement() {
        #[cfg(debug_assertions)]
        SOURCE_REPLACEMENTS.fetch_add(1, Ordering::Relaxed);
    }
    #[inline]
    pub(crate) fn record_source_removal() {
        #[cfg(debug_assertions)]
        SOURCE_REMOVALS.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum BinaryKey {
    Jar {
        path: PathBuf,
        release: ReleaseTarget,
    },
    Platform {
        home: PathBuf,
        mode: PlatformApiMode,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FileStamp {
    len: u64,
    modified: Option<(u64, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BinaryInput {
    key: BinaryKey,
    spec_channel: SpecChannel,
    host_release: Option<ReleaseTarget>,
    extra_add_modules: Vec<String>,
    metadata: Vec<Option<FileStamp>>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| (duration.as_secs(), duration.subsec_nanos()));
    Some(FileStamp {
        len: metadata.len(),
        modified,
    })
}

/// Reusable binary and platform declarations keyed by effective compiler inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryIndex {
    inputs: Vec<BinaryInput>,
    entries: HashMap<BinaryKey, Vec<(String, ClassOrigin)>>,
}

impl BinaryIndex {
    fn inputs(session: &AnalysisSession<'_>) -> Vec<BinaryInput> {
        let mut files: Vec<_> = session.files().collect();
        files.sort_unstable_by_key(|&id| session.path(id));
        let mut seen = HashSet::new();
        let mut inputs = Vec::new();
        for file in files {
            let view = session.view(file);
            for path in view
                .upgrade_modulepath
                .iter()
                .chain(&view.modulepath)
                .chain(&view.classpath)
            {
                let key = BinaryKey::Jar {
                    path: path.clone(),
                    release: view.release,
                };
                if seen.insert(key.clone()) {
                    inputs.push(BinaryInput {
                        key,
                        spec_channel: view.spec_channel.clone(),
                        host_release: None,
                        extra_add_modules: Vec::new(),
                        metadata: vec![file_stamp(path)],
                    });
                }
            }
            if let (Some(home), Some(host)) = (&view.jdk_home, view.host_release) {
                let key = BinaryKey::Platform {
                    home: home.clone(),
                    mode: view.mode,
                };
                if seen.insert(key.clone()) {
                    inputs.push(BinaryInput {
                        key,
                        spec_channel: view.spec_channel.clone(),
                        host_release: Some(host),
                        extra_add_modules: view.extra_add_modules.clone(),
                        metadata: vec![
                            file_stamp(home),
                            file_stamp(&home.join("lib/modules")),
                            file_stamp(&home.join("lib/ct.sym")),
                        ],
                    });
                }
            }
        }
        inputs
    }

    fn build_from_inputs(session: &AnalysisSession<'_>, inputs: Vec<BinaryInput>) -> Self {
        index_metrics::record_binary_build();
        let mut entries = HashMap::with_capacity(inputs.len());
        for input in &inputs {
            let entry = match &input.key {
                BinaryKey::Jar { path, release } => Self::jar_entries(session, path, *release),
                BinaryKey::Platform { home, mode } => {
                    Self::platform_entries(session, input, home, *mode)
                }
            };
            entries.insert(input.key.clone(), entry);
        }
        Self { inputs, entries }
    }

    fn jar_entries(
        session: &AnalysisSession<'_>,
        path: &Path,
        release: ReleaseTarget,
    ) -> Vec<(String, ClassOrigin)> {
        index_metrics::record_jar_listing();
        let Ok(jar) = session.archives().jar(path) else {
            return Vec::new();
        };
        jar.class_names()
            .filter(|name| {
                *name != "module-info"
                    && !name.ends_with("/package-info")
                    && jar.select(name, release).entry.is_some()
            })
            .map(|name| {
                (
                    name.replace('/', "."),
                    ClassOrigin::Binary {
                        path: path.to_path_buf(),
                        name: name.to_owned(),
                    },
                )
            })
            .collect()
    }

    fn platform_entries(
        session: &AnalysisSession<'_>,
        input: &BinaryInput,
        home: &Path,
        mode: PlatformApiMode,
    ) -> Vec<(String, ClassOrigin)> {
        index_metrics::record_platform_listing();
        let Some(host) = input.host_release else {
            return Vec::new();
        };
        let Ok(catalog) =
            jux_classfile::platform::PlatformCatalog::new(home, host.feature(), session.archives())
        else {
            return Vec::new();
        };
        let extra: Vec<_> = input.extra_add_modules.iter().map(String::as_str).collect();
        let Ok(names) = catalog.visible_class_names_including_internal(mode, &extra) else {
            return Vec::new();
        };
        names
            .into_iter()
            .map(|name| {
                (
                    name.replace('/', "."),
                    ClassOrigin::Binary {
                        path: home.to_path_buf(),
                        name,
                    },
                )
            })
            .collect()
    }
}

/// Features available at this revision, independent of model completeness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum ReadinessStage {
    /// Only editor text is mounted.
    SyntaxReady,
    /// The project graph is mounted.
    LocalSemanticReady,
    /// Every source and dependency directory has been indexed.
    GlobalIndexReady,
}

/// Reverse lookup data shared by concurrent requests.
#[derive(Clone, Debug, Default)]
pub struct Index {
    /// Searchable source declarations and binary directories.
    pub stubs: Arc<StubIndex>,
    /// Per-file spelling prefilter, never proof of identity.
    pub filters: HashMap<FileId, IdentifierFilter>,
}

impl Index {
    /// Indexes signatures without decoding every binary or inferring bodies.
    pub fn build(session: &AnalysisSession<'_>) -> Self {
        Self::build_with_binary(session, None).0
    }

    /// Builds an index, reusing cached binary entries when inputs are unchanged.
    ///
    /// Returns the index and a freshly built binary index when `cached` was
    /// absent or stale.
    pub fn build_with_binary(
        session: &AnalysisSession<'_>,
        cached: Option<&BinaryIndex>,
    ) -> (Self, Option<BinaryIndex>) {
        let inputs = BinaryIndex::inputs(session);
        match cached {
            Some(binary) if binary.inputs == inputs => (Self::assemble(session, binary), None),
            _ => {
                let binary = BinaryIndex::build_from_inputs(session, inputs);
                let index = Self::assemble(session, &binary);
                (index, Some(binary))
            }
        }
    }

    fn assemble(session: &AnalysisSession<'_>, binary: &BinaryIndex) -> Self {
        let mut stubs = StubIndex::default();
        let mut filters = HashMap::new();
        let mut files: Vec<_> = session.files().collect();
        files.sort_unstable_by_key(|&id| session.path(id));
        let mut seen = HashSet::new();
        for file in files {
            index_metrics::record_source_scan();
            let source_path = session.path(file);
            stubs.insert_source_file(file, session.decl_shape(file), source_path);
            filters.insert(file, IdentifierFilter::new(session.text(file)));
            let view = session.view(file);
            for jar_path in view
                .upgrade_modulepath
                .iter()
                .chain(&view.modulepath)
                .chain(&view.classpath)
            {
                let key = BinaryKey::Jar {
                    path: jar_path.clone(),
                    release: view.release,
                };
                if seen.insert(key.clone())
                    && let Some(entries) = binary.entries.get(&key)
                {
                    for (fqn, origin) in entries {
                        stubs.insert_binary_class(fqn, origin.clone(), source_path);
                    }
                }
            }
            if let (Some(home), Some(_host)) = (&view.jdk_home, view.host_release) {
                let key = BinaryKey::Platform {
                    home: home.clone(),
                    mode: view.mode,
                };
                if seen.insert(key.clone())
                    && let Some(entries) = binary.entries.get(&key)
                {
                    for (fqn, origin) in entries {
                        stubs.insert_binary_class(fqn, origin.clone(), source_path);
                    }
                }
            }
        }
        Self {
            stubs: Arc::new(stubs),
            filters,
        }
    }

    /// Replaces one source file's declarations and spelling prefilter at `path`.
    pub fn update_source(
        &mut self,
        file: FileId,
        shape: &FileDeclShape,
        filter: IdentifierFilter,
        path: &Path,
    ) {
        index_metrics::record_source_replacement();
        Arc::make_mut(&mut self.stubs).replace_file_at(file, shape, path);
        self.filters.insert(file, filter);
    }

    /// Updates the spelling prefilter for a source whose declaration shape is unchanged.
    pub fn update_filter(&mut self, file: FileId, filter: IdentifierFilter) {
        self.filters.insert(file, filter);
    }

    /// Removes one source file's declarations and spelling prefilter.
    pub fn remove_source(&mut self, file: FileId) {
        index_metrics::record_source_removal();
        Arc::make_mut(&mut self.stubs).remove_file(file);
        self.filters.remove(&file);
    }
}

/// Inputs borrowed for the duration of one editor request.
pub struct Context<'a> {
    /// Immutable semantic revision.
    pub session: &'a AnalysisSession<'a>,
    /// Active source.
    pub file: FileId,
    /// Absent until global search is safe.
    pub index: Option<&'a Index>,
    /// Binary archive or JDK home to source archive.
    pub archives: &'a HashMap<PathBuf, PathBuf>,
    /// Root of the disposable cache.
    pub cache: &'a Path,
}

/// A replacement relative to the exact revision queried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// Half-open UTF-8 byte span.
    pub range: Utf8Range,
    /// Replacement text.
    pub text: String,
}

/// A source or materialized binary navigation destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// Absolute source path.
    pub path: PathBuf,
    /// Identifier span.
    pub range: Utf8Range,
}

#[cfg(test)]
mod tests {
    use super::Index;
    use jux_base::{PlatformApiMode, ReleaseTarget};
    use jux_sema::{AnalysisHost, CompilationView};
    use jux_stub::IdentifierFilter;
    use std::{fs, path::PathBuf, sync::Arc};

    fn assert_index_equivalent(actual: &Index, expected: &Index) {
        assert_eq!(
            &*actual.stubs, &*expected.stubs,
            "incremental index must match full rebuild in exact entry order"
        );
        let mut actual_filters: Vec<_> = actual.filters.keys().copied().collect();
        let mut expected_filters: Vec<_> = expected.filters.keys().copied().collect();
        actual_filters.sort_unstable();
        expected_filters.sort_unstable();
        assert_eq!(actual_filters, expected_filters);
    }

    #[test]
    fn incremental_source_updates_match_full_rebuild_oracle() {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let first_source = "package a; @Old @Shared class Alpha extends OldBase implements OldInterface, SharedBase { @Mark int f; }";
        let second_source = "package b; @Ann @Shared class Beta extends OldBase implements SharedBase { @Override void m() {} }";
        let first = host.add_file(
            module,
            PathBuf::from("/workspace/A.java"),
            Arc::from(first_source),
        );
        let second = host.add_file(
            module,
            PathBuf::from("/workspace/B.java"),
            Arc::from(second_source),
        );
        let initial = {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            let initial = Index::build(&session);
            let (cached, rebuilt) = Index::build_with_binary(&session, None);
            assert!(rebuilt.is_some(), "first build populates binary cache");
            assert_index_equivalent(&cached, &initial);
            initial
        };

        let updated_source = "package c; @New @Shared class Omega extends NewBase implements NewInterface, SharedBase { @Other void m() {} }";
        host.update_file(first, Arc::from(updated_source));
        let mut updated = initial.clone();
        {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            updated.update_source(
                first,
                session.decl_shape(first),
                IdentifierFilter::new(session.text(first)),
                session.path(first),
            );
            let oracle = Index::build(&session);
            assert_index_equivalent(&updated, &oracle);
        }
        assert!(!updated.stubs.short_names.contains_key("Alpha"));
        assert!(!updated.stubs.fqns.contains_key("a.Alpha"));
        assert!(!updated.stubs.packages.contains_key("a"));
        assert!(!updated.stubs.annotations.contains_key("@Old"));
        assert!(!updated.stubs.annotations.contains_key("@Mark"));
        assert_eq!(
            updated.stubs.supertypes.get("OldBase"),
            Some(&vec![(second, 0)]),
            "only the untouched file may retain the old supertype"
        );
        assert!(!updated.stubs.supertypes.contains_key("OldInterface"));
        assert!(updated.stubs.fqns.contains_key("c.Omega"));
        assert!(updated.stubs.supertypes.contains_key("NewBase"));
        assert!(updated.stubs.annotations.contains_key("@New"));
        assert!(
            updated
                .filters
                .get(&first)
                .is_some_and(|filter| filter.contains("Omega") && !filter.contains("Alpha"))
        );

        host.remove_file(second);
        {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            updated.remove_source(second);
            let oracle = Index::build(&session);
            assert_index_equivalent(&updated, &oracle);
        }
        assert!(!updated.filters.contains_key(&second));
        assert!(!updated.stubs.fqns.contains_key("b.Beta"));
        assert!(!updated.stubs.annotations.contains_key("@Ann"));
        assert!(!updated.stubs.supertypes.contains_key("OldBase"));
    }

    #[test]
    fn binary_cache_reuses_matching_inputs_and_rebuilds_on_input_change() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let jar = dir.path().join("library.jar");
        let jdk = dir.path().join("jdk");
        let mut host = AnalysisHost::default();
        let view = CompilationView {
            release: ReleaseTarget::JAVA_17,
            classpath: vec![jar.clone()],
            jdk_home: Some(jdk),
            host_release: Some(ReleaseTarget::JAVA_25),
            mode: PlatformApiMode::CurrentRelease(ReleaseTarget::JAVA_25),
            ..CompilationView::default()
        };
        let module = host.add_module(view);
        let file = host.add_file(
            module,
            PathBuf::from("/workspace/A.java"),
            Arc::from("class A { int value() { return 1; } }"),
        );
        let binary = {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            let (first, rebuilt) = Index::build_with_binary(&session, None);
            let binary = rebuilt.expect("initial build creates binary cache");
            let (again, reused) = Index::build_with_binary(&session, Some(&binary));
            assert!(reused.is_none(), "matching inputs reuse binary entries");
            assert_index_equivalent(&first, &again);
            binary
        };

        host.update_file(
            file,
            Arc::from("class Renamed { int value() { return 2; } }"),
        );
        let binary = {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            let (_, reused) = Index::build_with_binary(&session, Some(&binary));
            assert!(
                reused.is_none(),
                "source text edits must not invalidate binary inputs"
            );

            fs::write(&jar, b"changed archive metadata").expect("write jar metadata");
            let (_, rebuilt) = Index::build_with_binary(&session, Some(&binary));
            assert!(
                rebuilt.is_some(),
                "archive metadata change invalidates binary cache"
            );
            rebuilt.expect("archive metadata change rebuilds cache")
        };

        let changed_view = CompilationView {
            release: ReleaseTarget::JAVA_21,
            classpath: vec![jar.clone()],
            jdk_home: None,
            host_release: None,
            mode: PlatformApiMode::CurrentRelease(ReleaseTarget::JAVA_21),
            ..CompilationView::default()
        };
        let mut other = AnalysisHost::default();
        let other_module = other.add_module(changed_view);
        other.add_file(
            other_module,
            PathBuf::from("/workspace/A.java"),
            Arc::from("class A {}"),
        );
        let snapshot = other.snapshot();
        let session = snapshot.session();
        let (_, rebuilt) = Index::build_with_binary(&session, Some(&binary));
        assert!(rebuilt.is_some(), "release change invalidates binary cache");
        let binary = rebuilt.expect("release change rebuilds cache");
        let (_, reused) = Index::build_with_binary(&session, Some(&binary));
        assert!(reused.is_none());
    }
}
