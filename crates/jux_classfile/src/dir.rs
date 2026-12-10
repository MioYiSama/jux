//! Bytecode reads from mutable local build outputs.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Reads individual classes without mapping mutable build outputs.
#[derive(Debug, Clone)]
pub struct ClassDirReader {
    root: PathBuf,
}

impl ClassDirReader {
    /// Uses `root` as the class-output directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Returns the directory searched by this reader.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Reads a JVM internal name from disk, returning `None` for an absent class.
    ///
    /// # Errors
    /// Returns an error for invalid internal names and non-absence filesystem errors.
    pub fn read_class(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        if !is_internal_name(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid JVM internal name",
            ));
        }
        let mut path = self.root.join(name);
        path.set_extension("class");
        match fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Tests whether a slash-delimited binary name can safely name a class file.
pub fn is_internal_name(name: &str) -> bool {
    !name.contains(['.', ';', '[', '\\', ':', '\0']) && name.split('/').all(|part| !part.is_empty())
}
