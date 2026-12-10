//! Concurrent sharing of immutable physical archive snapshots.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    ct_sym::{CtSymArchive, CtSymError},
    jimage::{JimageArchive, JimageError},
    zip_index::{ArchiveError, JarArchive},
};

/// Shared physical containers, never keyed by release or used to cache semantic results.
///
/// Use a new cache when inputs may have changed since the previous view was created.
#[derive(Debug, Default)]
pub struct PhysicalArchiveCache {
    jars: papaya::HashMap<PathBuf, Arc<JarArchive>>,
    jimages: papaya::HashMap<PathBuf, Arc<JimageArchive>>,
    ct_syms: papaya::HashMap<PathBuf, Arc<CtSymArchive>>,
}

impl PhysicalArchiveCache {
    /// Creates a cache for a set of read-only views.
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens or shares the snapshot of a JAR.
    ///
    /// # Errors
    /// Returns errors reading or indexing the archive.
    pub fn jar(&self, path: &Path) -> Result<Arc<JarArchive>, ArchiveError> {
        open(&self.jars, path, JarArchive::open)
    }

    /// Opens or shares the JDK runtime image at `path`.
    ///
    /// # Errors
    /// Returns errors reading or indexing the image.
    pub fn jimage(&self, path: &Path) -> Result<Arc<JimageArchive>, JimageError> {
        open(&self.jimages, path, JimageArchive::open)
    }

    /// Opens or shares the JDK signature archive at `path`.
    ///
    /// # Errors
    /// Returns errors reading or indexing the archive.
    pub fn ct_sym(&self, path: &Path) -> Result<Arc<CtSymArchive>, CtSymError> {
        open(&self.ct_syms, path, CtSymArchive::open)
    }
}

fn open<T, E>(
    cache: &papaya::HashMap<PathBuf, Arc<T>>,
    path: &Path,
    read: impl FnOnce(&Path) -> Result<T, E>,
) -> Result<Arc<T>, E> {
    let cache = cache.pin();
    if let Some(opened) = cache.get(path) {
        return Ok(Arc::clone(opened));
    }
    let opened = Arc::new(read(path)?);
    Ok(Arc::clone(cache.get_or_insert(path.to_owned(), opened)))
}

const _: () = {
    const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
    assert_send_sync_static::<PhysicalArchiveCache>();
};
