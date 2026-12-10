use jux_base::{Sha256Digest, Sha256Hasher};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

/// A SHA-256 content-addressed store rooted at a cache directory.
#[derive(Debug, Clone)]
pub struct CasStore {
    root: PathBuf,
}

impl CasStore {
    /// Creates a store handle without accessing the filesystem.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Returns the location for a digest, whether or not it is present.
    pub fn path(&self, digest: Sha256Digest) -> PathBuf {
        let hex = digest.to_hex();
        self.root.join("sha256").join(&hex[..2]).join(hex)
    }

    /// Streams bytes into the store, optionally checking their expected digest.
    ///
    /// Concurrent writers never replace an existing entry. Existing entries are
    /// verified before reuse, so corruption cannot silently satisfy a request.
    ///
    /// # Errors
    /// Returns I/O errors, checksum mismatches, or existing-entry corruption.
    pub fn put_reader(
        &self,
        mut reader: impl Read,
        expected: Option<Sha256Digest>,
    ) -> io::Result<Sha256Digest> {
        let parent = self.root.join("sha256");
        fs::create_dir_all(&parent)?;
        let mut temp = NamedTempFile::new_in(&parent)?;
        let digest = hash_stream(&mut reader, &mut temp)?;
        if expected.is_some_and(|value| value != digest) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "SHA-256 checksum mismatch",
            ));
        }
        temp.as_file().sync_all()?;
        let target = self.path(digest);
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir)?;
        }
        make_read_only(temp.path())?;
        match temp.persist_noclobber(&target) {
            Ok(_) => Ok(digest),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                #[cfg(windows)]
                restore_writable(error.file.path())?;
                verify_existing(&target, digest)?;
                Ok(digest)
            }
            Err(error) => {
                #[cfg(windows)]
                restore_writable(error.file.path())?;
                Err(error.error)
            }
        }
    }
}

fn verify_existing(path: &Path, expected: Sha256Digest) -> io::Result<()> {
    if hash_stream(File::open(path)?, io::sink())? != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "corrupt content-addressed entry",
        ));
    }
    Ok(())
}

fn hash_stream(mut input: impl Read, mut output: impl Write) -> io::Result<Sha256Digest> {
    const BUFFER_SIZE: usize = 16 * 1024;
    let mut hasher = Sha256Hasher::new();
    let mut buffer = [0; BUFFER_SIZE];
    loop {
        let count = match input.read(&mut buffer) {
            Ok(0) => return Ok(hasher.finalize()),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let bytes = &buffer[..count];
        output.write_all(bytes)?;
        hasher.update(bytes);
    }
}

#[cfg(windows)]
fn restore_writable(path: &Path) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions)
}

fn make_read_only(path: &Path) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o444);
    }
    #[cfg(not(unix))]
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions)
}
