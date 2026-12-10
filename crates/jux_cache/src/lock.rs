use fs4::FileExt;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

/// An exclusive cross-process lock, released when dropped.
#[derive(Debug)]
pub struct FileLockGuard {
    file: File,
}

impl FileLockGuard {
    /// Creates and exclusively locks a separate lock file.
    ///
    /// # Errors
    /// Returns filesystem or locking errors.
    pub fn acquire(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        FileExt::lock(&file)?;
        Ok(Self { file })
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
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
