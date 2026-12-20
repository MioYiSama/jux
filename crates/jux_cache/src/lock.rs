use fs4::FileExt;
use same_file::Handle;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// An exclusive cross-process lock, released and removed when dropped.
#[derive(Debug)]
pub struct FileLockGuard {
    file: File,
    path: PathBuf,
}

impl FileLockGuard {
    /// Locks a hidden sibling of a project configuration file.
    ///
    /// The parent must exist and is canonicalized so directory aliases share a lock.
    /// The lock file is removed when the guard is dropped.
    ///
    /// # Errors
    /// Returns filesystem or locking errors, including an invalid file name.
    pub fn acquire_project_config(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let name = path.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "configuration path has no file name",
            )
        })?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut lock_name = std::ffi::OsString::from(".");
        lock_name.push(name);
        lock_name.push(".write.lock");
        Self::acquire(fs::canonicalize(parent)?.join(lock_name))
    }

    /// Creates and exclusively locks a separate lock file.
    ///
    /// The lock file is removed when the guard is dropped.
    ///
    /// # Errors
    /// Returns filesystem or locking errors.
    pub fn acquire(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        loop {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            FileExt::lock(&file)?;
            let current = match Handle::from_path(path) {
                Ok(current) => current,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let opened = Handle::from_file(file.try_clone()?)?;
            if current == opened {
                return Ok(Self {
                    file,
                    path: path.to_path_buf(),
                });
            }
            // The previous holder unlinked this inode while releasing the lock.
            // Retry against the current directory entry.
        }
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        // Unlink while still holding the exclusive lock so a waiter that already
        // opened this inode observes a path mismatch and retries instead of
        // racing with a new lock file at the same path.
        let _ = fs::remove_file(&self.path);
        let _ = FileExt::unlock(&self.file);
    }
}

/// Checks for a result before and after locking; only the winner publishes it.
///
/// # Errors
/// Returns errors from either callback or the filesystem lock.
pub fn with_single_flight<T, E>(
    path: impl AsRef<Path>,
    mut check: impl FnMut() -> Result<Option<T>, E>,
    publish: impl FnOnce() -> Result<T, E>,
) -> Result<T, E>
where
    E: From<io::Error>,
{
    if let Some(value) = check()? {
        return Ok(value);
    }
    let _guard = FileLockGuard::acquire(path)?;
    if let Some(value) = check()? {
        return Ok(value);
    }
    publish()
}
