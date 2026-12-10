//! Immutable file snapshots for archive readers.
//!
//! Ordinary files may be modified or truncated by another process even when opened
//! read-only. The safe constructor copies them; mapping requires a caller guarantee
//! that the mapped inode remains immutable for the lifetime of the mapping.

use std::{
    fs,
    io::{self, Read},
    path::Path,
};

/// The intended use of an immutable archive snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImmutableFileRole {
    /// A content-addressed JAR.
    CasJar,
    /// A JDK runtime image.
    JdkJimage,
    /// A JDK historical API archive.
    JdkCtSym,
}

#[derive(Debug)]
enum Backing {
    Snapshot(Box<[u8]>),
    Map(memmap2::Mmap),
}

/// Immutable backing for a regular file, either copied or caller-guaranteed mapped.
#[derive(Debug)]
pub struct ImmutableMmap {
    backing: Backing,
}

impl ImmutableMmap {
    /// Reads a regular file into an immutable snapshot.
    ///
    /// # Errors
    /// Returns an I/O error if the file cannot be read or is not regular.
    pub fn open(path: &Path, _role: ImmutableFileRole) -> io::Result<Self> {
        let file = fs::File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        let mut bytes = Vec::new();
        let mut file = file;
        file.read_to_end(&mut bytes)?;
        Ok(Self {
            backing: Backing::Snapshot(bytes.into_boxed_slice()),
        })
    }

    /// Maps a file whose underlying contents are guaranteed immutable by the caller.
    ///
    /// Empty files use an empty snapshot instead of a zero-length mapping.
    ///
    /// # Errors
    /// Returns an I/O error if the file cannot be opened, is not regular, or mapping fails.
    ///
    /// # Safety
    /// The opened inode must not be modified or truncated by any process, including
    /// through other paths or handles, until this value and all its borrows are dropped.
    /// Read-only permissions or a read-only handle alone do not establish this guarantee.
    pub unsafe fn map_immutable(path: &Path, _role: ImmutableFileRole) -> io::Result<Self> {
        let file = fs::File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        if metadata.len() == 0 {
            return Ok(Self {
                backing: Backing::Snapshot(Box::new([])),
            });
        }
        // SAFETY: the caller guarantees this inode remains unmodified and untruncated
        // throughout the mapping's lifetime, as required by memmap2.
        let mapping = unsafe { memmap2::Mmap::map(&file)? };
        Ok(Self {
            backing: Backing::Map(mapping),
        })
    }

    /// Returns the immutable bytes for the lifetime of this backing.
    pub fn as_bytes(&self) -> &[u8] {
        match &self.backing {
            Backing::Snapshot(bytes) => bytes,
            Backing::Map(mapping) => mapping,
        }
    }
}
