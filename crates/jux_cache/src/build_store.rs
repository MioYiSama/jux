use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};

use jux_base::Digest;

use crate::{StagingDir, with_single_flight};

/// Local build snapshots addressed by action key. Restores never share mutable inodes.
#[derive(Debug, Clone)]
pub struct BuildStore {
    root: PathBuf,
}

impl BuildStore {
    /// Constructs a store handle without filesystem access.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into().join("v1"),
        }
    }

    fn path(&self, key: Digest) -> PathBuf {
        let hex = key.to_hex();
        self.root.join(&hex[..2]).join(hex)
    }

    /// Publishes a complete snapshot of the supplied tree under its action key.
    ///
    /// # Errors
    /// Returns filesystem errors, including files that are neither regular nor directories.
    pub fn save(&self, key: Digest, source: &Path) -> io::Result<()> {
        let path = self.path(key);
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "snapshot path has no shard")
        })?;
        with_single_flight(
            path.with_extension("lock"),
            || Ok(path.join(".complete").try_exists()?.then_some(())),
            || {
                let stage = StagingDir::new_in(parent, ".snapshot-")?;
                copy_tree(source, &stage.path().join("tree"))?;
                stage.publish_atomic(&path)
            },
        )
    }

    /// Restores a snapshot into a fresh or empty staging directory, if present.
    ///
    /// # Errors
    /// Returns copying errors or rejects a nonempty destination. The caller owns stage cleanup.
    pub fn restore(&self, key: Digest, dest: &Path) -> io::Result<bool> {
        let path = self.path(key);
        if !path.join(".complete").try_exists()? {
            return Ok(false);
        }
        match fs::read_dir(dest) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "snapshot destination is not empty",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        copy_tree(&path.join("tree"), dest)?;
        Ok(true)
    }
}

fn copy_tree(source: &Path, dest: &Path) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let destination = dest.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&source_path, &destination)?;
        } else if kind.is_file() {
            let mut input = File::open(source_path)?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(destination)?;
            if reflink_copy::reflink_file(&input, &output).is_err() {
                output.set_len(0)?;
                output.rewind()?;
                input.rewind()?;
                io::copy(&mut input, &mut output)?;
            }
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "non-regular snapshot entry",
            ));
        }
    }
    Ok(())
}
