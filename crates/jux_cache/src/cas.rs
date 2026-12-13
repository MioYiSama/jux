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

    /// Returns the `.jar`-suffixed CAS path suitable for `javac`.
    pub fn jar_path(&self, digest: Sha256Digest) -> PathBuf {
        self.path(digest).with_extension("jar")
    }

    /// Streams bytes into the store, optionally checking their expected digest.
    ///
    /// Existing entries are verified and never overwritten.
    ///
    /// # Errors
    /// Returns I/O errors, checksum mismatches, or existing-entry corruption.
    pub fn put_reader(
        &self,
        reader: impl Read,
        expected: Option<Sha256Digest>,
    ) -> io::Result<Sha256Digest> {
        self.put(reader, expected, Self::path)
    }

    /// Streams bytes to the archive namespace while verifying the expected digest, if given.
    ///
    /// # Errors
    /// Returns I/O errors, checksum mismatches, or existing-entry corruption.
    pub fn put_jar_reader(
        &self,
        reader: impl Read,
        expected: Option<Sha256Digest>,
    ) -> io::Result<Sha256Digest> {
        self.put(reader, expected, Self::jar_path)
    }

    /// Publishes an in-memory archive to the archive namespace.
    ///
    /// # Errors
    /// Returns I/O errors, checksum mismatches, or existing-entry corruption.
    pub fn put_jar_bytes(
        &self,
        bytes: &[u8],
        expected: Option<Sha256Digest>,
    ) -> io::Result<Sha256Digest> {
        self.put_jar_reader(bytes, expected)
    }

    /// Checks whether the archive is present and matches its SHA-256.
    ///
    /// # Errors
    /// Returns read errors other than absence, including checksum mismatches.
    pub fn has_verified_jar(&self, digest: Sha256Digest) -> io::Result<bool> {
        match verify_existing(&self.jar_path(digest), digest) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn put(
        &self,
        reader: impl Read,
        expected: Option<Sha256Digest>,
        target_path: impl FnOnce(&Self, Sha256Digest) -> PathBuf,
    ) -> io::Result<Sha256Digest> {
        let parent = self.root.join("sha256");
        fs::create_dir_all(&parent)?;
        let mut temp = NamedTempFile::new_in(&parent)?;
        let digest = hash_stream(reader, &mut temp)?;
        if expected.is_some_and(|value| value != digest) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "SHA-256 checksum mismatch",
            ));
        }
        temp.as_file().sync_all()?;
        let target = target_path(self, digest);
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir)?;
        }
        #[cfg(not(windows))]
        make_read_only(temp.as_file())?;
        match temp.persist_noclobber(&target) {
            Ok(file) => {
                // On Windows, tempfile clears the temporary file's attributes when persisting it.
                #[cfg(windows)]
                make_read_only(&file)?;
                drop(file);
                Ok(digest)
            }
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                verify_existing(&target, digest)?;
                Ok(digest)
            }
            Err(error) => Err(error.error),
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

fn make_read_only(file: &File) -> io::Result<()> {
    let mut permissions = file.metadata()?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o444);
    }
    #[cfg(not(unix))]
    permissions.set_readonly(true);
    file.set_permissions(permissions)
}
