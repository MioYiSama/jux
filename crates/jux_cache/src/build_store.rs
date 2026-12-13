use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};

use jux_base::{Digest, DigestHasher};

use crate::{FileLockGuard, StagingDir};

/// Local build snapshots addressed by action key. Restores never share mutable inodes.
#[derive(Debug, Clone)]
pub struct BuildStore {
    root: PathBuf,
}

impl BuildStore {
    /// Constructs a store handle without filesystem access.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into().join("v2"),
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
        let _guard = FileLockGuard::acquire(path.with_extension("lock"))?;
        if let Some(expected) = snapshot_digest(&path)?
            && recoverable(tree_digest(&path.join("tree"), key).map(|digest| digest == expected))?
        {
            return Ok(());
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_dir() => fs::remove_dir_all(&path)?,
            Ok(_) => fs::remove_file(&path)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "snapshot path has no shard")
        })?;
        let stage = StagingDir::new_in(parent, ".snapshot-")?;
        let tree = stage.path().join("tree");
        copy_tree(source, &tree)?;
        let digest = tree_digest(&tree, key)?;
        fs::write(stage.path().join("digest"), digest.as_bytes())?;
        stage.publish_atomic(&path)
    }

    /// Restores a snapshot into a fresh or empty staging directory, if present.
    ///
    /// # Errors
    /// Returns copying errors or rejects a nonempty destination. The caller owns stage cleanup.
    pub fn restore(&self, key: Digest, dest: &Path) -> io::Result<bool> {
        let path = self.path(key);
        let _guard = FileLockGuard::acquire(path.with_extension("lock"))?;
        let Some(expected) = snapshot_digest(&path)? else {
            return Ok(false);
        };
        match fs::symlink_metadata(dest) {
            Ok(meta) if meta.file_type().is_dir() => {
                if fs::read_dir(dest)?.next().transpose()?.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "snapshot destination is not empty",
                    ));
                }
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "snapshot destination is not an empty directory",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let parent = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let scratch = StagingDir::new_in(parent, ".snapshot-restore-")?;
        let copied = scratch.path().join("tree");
        let result = (|| {
            copy_tree(&path.join("tree"), &copied)?;
            Ok(expected == tree_digest(&copied, key)?)
        })();
        if !recoverable(result)? {
            return Ok(false);
        }
        match fs::remove_dir(dest) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        fs::rename(copied, dest)?;
        Ok(true)
    }
}

fn recoverable<T: Default>(result: io::Result<T>) -> io::Result<T> {
    match result {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::InvalidData
                    | io::ErrorKind::NotADirectory
                    | io::ErrorKind::UnexpectedEof
            ) =>
        {
            Ok(T::default())
        }
        other => other,
    }
}

fn snapshot_digest(path: &Path) -> io::Result<Option<Digest>> {
    fn read_fixed<const N: usize>(path: &Path) -> io::Result<Option<[u8; N]>> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.len() != N as u64 {
            return Ok(None);
        }
        let mut bytes = [0; N];
        File::open(path)?.read_exact(&mut bytes)?;
        Ok(Some(bytes))
    }
    recoverable((|| {
        if !fs::symlink_metadata(path)?.is_dir()
            || read_fixed(&path.join(".complete"))? != Some(*b"complete\n")
        {
            return Ok(None);
        }
        Ok(read_fixed(&path.join("digest"))?.map(Digest::from_bytes))
    })())
}

fn tree_digest(root: &Path, key: Digest) -> io::Result<Digest> {
    fn visit(
        path: &Path,
        name: &[u8],
        hash: &mut DigestHasher,
        buffer: &mut [u8],
    ) -> io::Result<()> {
        let kind = fs::symlink_metadata(path)?.file_type();
        if kind.is_dir() {
            hash.update_bytes(b"directory").update_bytes(name);
            let mut names = fs::read_dir(path)?
                .map(|entry| entry.map(|e| e.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            names.sort_unstable();
            for name in names {
                visit(&path.join(&name), name.as_encoded_bytes(), hash, buffer)?;
            }
            hash.update_bytes(b"end-directory");
        } else if kind.is_file() {
            hash.update_bytes(b"file").update_bytes(name);
            let mut content = DigestHasher::new_domain("jux build snapshot file v2");
            let mut file = File::open(path)?;
            loop {
                let count = file.read(buffer)?;
                if count == 0 {
                    break;
                }
                content.update_raw(&buffer[..count]);
            }
            hash.update_bytes(content.finalize().as_bytes());
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "non-regular snapshot entry",
            ));
        }
        Ok(())
    }
    let mut hash = DigestHasher::new_domain("jux build snapshot tree v2");
    hash.update_bytes(key.as_bytes());
    if !fs::symlink_metadata(root)?.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "snapshot tree is not a directory",
        ));
    }
    visit(root, b"", &mut hash, &mut [0; 16 * 1024])?;
    Ok(hash.finalize())
}

fn copy_tree(source: &Path, dest: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(source)?.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "snapshot tree is not a directory",
        ));
    }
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
