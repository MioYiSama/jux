//! File identity, disk snapshots, in-memory source overlays, and path confinement.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use jux_base::{Digest, FileId};
use rustc_hash::FxHashMap;
use thiserror::Error;

mod path;
pub use path::{normalize_path, resolve_within};

/// A real filesystem path or an ephemeral virtual name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum VfsPath {
    /// A filesystem path.
    Real(PathBuf),
    /// A virtual file name.
    Virtual(String),
}

/// Metadata used to avoid reading unchanged disk files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    /// Modification time in nanoseconds since the Unix epoch, when available.
    pub modified_nanos: Option<u128>,
    /// File length in bytes.
    pub len: u64,
}

/// Effect of an update on the visible file content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// Previously absent content was introduced.
    Created,
    /// Visible content was changed or removed.
    Changed,
    /// Visible content is identical.
    Unchanged,
}

/// A failed filesystem operation or invalid UTF-8 source file.
#[derive(Debug, Error)]
pub enum VfsError {
    /// A filesystem operation failed.
    #[error("filesystem operation failed: {0}")]
    Io(#[from] std::io::Error),
    /// The file is not valid UTF-8.
    #[error("source file is not valid UTF-8: {0}")]
    InvalidUtf8(#[from] std::string::FromUtf8Error),
    /// The file identifier does not exist.
    #[error("unknown file id {0}")]
    UnknownFile(FileId),
}

#[derive(Debug, Clone)]
struct Content {
    text: Arc<str>,
    digest: Digest,
}
impl Content {
    fn new(text: Arc<str>) -> Self {
        let digest = Digest::hash(text.as_bytes());
        Self { text, digest }
    }
}

#[derive(Debug)]
struct Entry {
    path: VfsPath,
    removed: bool,
    disk: Option<Content>,
    stamp: Option<FileStamp>,
    overlay: Option<Content>,
}
impl Entry {
    fn visible(&self) -> Option<&Content> {
        if self.removed {
            return None;
        }
        self.overlay.as_ref().or(self.disk.as_ref())
    }
}

/// Mutable virtual file system; shared access can be synchronized by its owner.
#[derive(Debug, Default)]
pub struct Vfs {
    paths: FxHashMap<VfsPath, FileId>,
    entries: Vec<Entry>,
}

impl Vfs {
    /// Creates an empty file system.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a stable identity for a path, allocating it if necessary.
    ///
    /// # Panics
    /// Panics if more than `u32::MAX` file identities are allocated.
    pub fn alloc_file_id(&mut self, path: VfsPath) -> FileId {
        let path = normalize(path);
        if let Some(&id) = self.paths.get(&path) {
            let entry = &mut self.entries[id.as_u32() as usize];
            if entry.removed {
                entry.removed = false;
                entry.disk = None;
                entry.stamp = None;
                entry.overlay = None;
            }
            return id;
        }
        let id = FileId::new(
            u32::try_from(self.entries.len()).expect("VFS file identity space exhausted"),
        );
        self.entries.push(Entry {
            path: path.clone(),
            removed: false,
            disk: None,
            stamp: None,
            overlay: None,
        });
        self.paths.insert(path, id);
        id
    }

    /// Looks up an allocated path.
    pub fn file_id(&self, path: &VfsPath) -> Option<FileId> {
        self.paths
            .get(&normalize(path.clone()))
            .copied()
            .filter(|&id| self.is_registered(id))
    }

    /// Returns whether `id` currently names a live entry.
    pub fn is_registered(&self, id: FileId) -> bool {
        self.entries
            .get(id.as_u32() as usize)
            .is_some_and(|entry| !entry.removed)
    }

    /// Detaches an entry from its contents without reading disk.
    ///
    /// The path keeps its identity slot so re-registering the same path reuses
    /// the `FileId`; lookups and visibility treat removed entries as absent.
    /// Returns `false` when `id` is unknown or already removed.
    pub fn remove(&mut self, id: FileId) -> bool {
        let Some(entry) = self.entries.get_mut(id.as_u32() as usize) else {
            return false;
        };
        if entry.removed {
            return false;
        }
        entry.removed = true;
        entry.disk = None;
        entry.stamp = None;
        entry.overlay = None;
        true
    }

    /// Returns the path associated with an allocated identity.
    ///
    /// # Panics
    /// Panics when `id` was not allocated by this VFS.
    pub fn file_path(&self, id: FileId) -> &VfsPath {
        &self.entries[id.as_u32() as usize].path
    }

    /// Returns the currently visible text, if any.
    pub fn text(&self, id: FileId) -> Option<&Arc<str>> {
        self.entries
            .get(id.as_u32() as usize)?
            .visible()
            .map(|content| &content.text)
    }

    /// Returns the digest of the currently visible text, if any.
    pub fn digest(&self, id: FileId) -> Option<Digest> {
        self.entries
            .get(id.as_u32() as usize)?
            .visible()
            .map(|content| content.digest)
    }

    /// Loads a disk snapshot, leaving an active overlay visible.
    ///
    /// # Errors
    /// Returns an I/O error or an error for non-UTF-8 contents.
    pub fn load_disk_file(&mut self, path: &Path) -> Result<(FileId, ChangeKind), VfsError> {
        let path = dunce::canonicalize(path)?;
        let metadata = fs::metadata(&path)?;
        let stamp = FileStamp {
            modified_nanos: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos()),
            len: metadata.len(),
        };
        let id = self.alloc_file_id(VfsPath::Real(path.clone()));
        let entry = &mut self.entries[id.as_u32() as usize];
        if stamp.modified_nanos.is_some() && entry.stamp == Some(stamp) && entry.disk.is_some() {
            return Ok((id, ChangeKind::Unchanged));
        }
        let text = String::from_utf8(fs::read(path)?)?;
        let content = Content::new(Arc::from(text));
        let before = entry.visible().map(|value| value.digest);
        entry.disk = Some(content);
        entry.stamp = Some(stamp);
        Ok((
            id,
            change(before, entry.visible().map(|value| value.digest)),
        ))
    }

    /// Sets the visible in-memory content for a path.
    pub fn set_overlay(&mut self, path: VfsPath, text: Arc<str>) -> (FileId, ChangeKind) {
        let id = self.alloc_file_id(path);
        let entry = &mut self.entries[id.as_u32() as usize];
        let before = entry.visible().map(|value| value.digest);
        entry.overlay = Some(Content::new(text));
        (
            id,
            change(before, entry.visible().map(|value| value.digest)),
        )
    }

    /// Removes an overlay and restores the latest disk snapshot.
    ///
    /// # Errors
    /// Returns an error for an unknown identity or an unreadable real file.
    pub fn clear_overlay(&mut self, id: FileId) -> Result<ChangeKind, VfsError> {
        let entry = self
            .entries
            .get(id.as_u32() as usize)
            .filter(|entry| !entry.removed)
            .ok_or(VfsError::UnknownFile(id))?;
        if entry.overlay.is_none() {
            return Ok(ChangeKind::Unchanged);
        }
        let before = entry.visible().map(|value| value.digest);
        if let VfsPath::Real(path) = &entry.path {
            let path = path.clone();
            match self.load_disk_file(&path) {
                Ok(_) => {}
                Err(VfsError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                    let entry = &mut self.entries[id.as_u32() as usize];
                    entry.disk = None;
                    entry.stamp = None;
                }
                Err(error) => return Err(error),
            }
        }
        let entry = &mut self.entries[id.as_u32() as usize];
        entry.overlay = None;
        Ok(change(before, entry.visible().map(|value| value.digest)))
    }
}

fn normalize(path: VfsPath) -> VfsPath {
    match path {
        VfsPath::Real(path) => VfsPath::Real(
            dunce::canonicalize(&path)
                .or_else(|_| std::path::absolute(&path))
                .unwrap_or(path),
        ),
        virtual_path => virtual_path,
    }
}

fn change(before: Option<Digest>, after: Option<Digest>) -> ChangeKind {
    if before == after {
        ChangeKind::Unchanged
    } else if before.is_none() {
        ChangeKind::Created
    } else {
        ChangeKind::Changed
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Vfs>();
};

#[cfg(test)]
mod tests {
    use super::{ChangeKind, Vfs, VfsPath};
    use std::sync::Arc;

    #[test]
    fn overlays_report_visible_changes() {
        let mut vfs = Vfs::new();
        let path = VfsPath::Virtual("Example.java".into());
        let (id, first) = vfs.set_overlay(path.clone(), Arc::from("class A {}"));
        assert_eq!(first, ChangeKind::Created);
        assert_eq!(
            vfs.set_overlay(path, Arc::from("class A {}")).1,
            ChangeKind::Unchanged
        );
        assert_eq!(vfs.text(id).map(AsRef::as_ref), Some("class A {}"));
        assert_eq!(
            vfs.clear_overlay(id).expect("allocated file"),
            ChangeKind::Changed
        );
        assert!(vfs.text(id).is_none());
    }
}
