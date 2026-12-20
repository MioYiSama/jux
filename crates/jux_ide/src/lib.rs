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

use jux_base::{FileId, Utf8Range};
use jux_sema::AnalysisSession;
use jux_stub::{IdentifierFilter, StubIndex};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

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
        let mut stubs = StubIndex::default();
        let mut filters = HashMap::new();
        let mut files: Vec<_> = session.files().collect();
        files.sort_unstable_by_key(|&id| session.path(id));
        let mut jars = HashSet::new();
        let mut platforms = HashSet::new();
        for file in files {
            stubs.insert_file(file, session.decl_shape(file));
            filters.insert(file, IdentifierFilter::new(session.text(file)));
            let view = session.view(file);
            for path in view
                .upgrade_modulepath
                .iter()
                .chain(&view.modulepath)
                .chain(&view.classpath)
            {
                if jars.insert((path, view.release))
                    && let Ok(jar) = session.archives().jar(path)
                {
                    stubs.insert_jar(path, &jar, view.release);
                }
            }
            if let (Some(home), Some(host)) = (&view.jdk_home, view.host_release)
                && platforms.insert((home, view.mode))
                && let Ok(catalog) = jux_classfile::platform::PlatformCatalog::new(
                    home,
                    host.feature(),
                    session.archives(),
                )
            {
                let extra: Vec<_> = view.extra_add_modules.iter().map(String::as_str).collect();
                if let Ok(names) = catalog.visible_class_names_including_internal(view.mode, &extra)
                {
                    for name in names {
                        stubs.insert_class(
                            &name.replace('/', "."),
                            jux_stub::ClassOrigin::Binary {
                                path: home.clone(),
                                name,
                            },
                        );
                    }
                }
            }
        }
        Self {
            stubs: Arc::new(stubs),
            filters,
        }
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
