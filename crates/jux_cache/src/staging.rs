#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios"
))]
use std::ffi::CString;
#[cfg(unix)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use tempfile::{Builder, TempDir};

/// A temporary directory on the destination filesystem, removed on drop.
#[derive(Debug)]
pub struct StagingDir {
    dir: TempDir,
}

impl StagingDir {
    /// Creates a uniquely named staging directory in `parent`.
    ///
    /// # Errors
    /// Returns filesystem errors.
    pub fn new_in(parent: impl AsRef<Path>, prefix: &str) -> io::Result<Self> {
        fs::create_dir_all(parent.as_ref())?;
        Ok(Self {
            dir: Builder::new().prefix(prefix).tempdir_in(parent)?,
        })
    }

    /// Returns the staging directory path.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Removes abandoned directories with a key-specific prefix while holding that key's lock.
    ///
    /// The caller must hold the corresponding installation lock and use a prefix
    /// that cannot match any other installation's staging directories.
    ///
    /// # Errors
    /// Returns directory traversal or removal errors.
    pub fn cleanup_stale(parent: impl AsRef<Path>, prefix: &str) -> io::Result<()> {
        if prefix.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "staging prefix must not be empty",
            ));
        }
        let entries = match fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(prefix)
                && entry.file_type()?.is_dir()
            {
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    /// Writes a completion marker and atomically publishes without replacing a target.
    ///
    /// # Errors
    /// Returns an error if syncing or publication fails, including an existing target.
    pub fn publish_atomic(self, target: impl AsRef<Path>) -> io::Result<()> {
        let source = self.path().to_owned();
        self.publish_subdir_atomic(source, target)
    }

    /// Publishes a directory within staging without replacing an existing target.
    ///
    /// # Errors
    /// Returns an error if the source is outside staging, syncing fails, or the target exists.
    pub fn publish_subdir_atomic(
        self,
        source: impl AsRef<Path>,
        target: impl AsRef<Path>,
    ) -> io::Result<()> {
        let root = self.path().canonicalize()?;
        let source = source.as_ref().canonicalize()?;
        if !source.starts_with(&root) || !source.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "source is outside staging",
            ));
        }
        let marker = source.join(".complete");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(marker)?;
        file.write_all(b"complete\n")?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        File::open(&source)?.sync_all()?;
        rename_noreplace(&source, target.as_ref())?;
        Ok(())
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios"
))]
fn rename_noreplace(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let src = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let dst = CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    // SAFETY: Both C strings are valid and remain alive for the duration of the call.
    let result = unsafe {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            libc::renameat2(
                libc::AT_FDCWD,
                src.as_ptr(),
                libc::AT_FDCWD,
                dst.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            libc::renamex_np(src.as_ptr(), dst.as_ptr(), libc::RENAME_EXCL)
        }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn rename_noreplace(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;

    let name = dst
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing target name"))?;
    let dir = dst
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dst = dir.canonicalize()?.join(name);
    let src: Vec<u16> = src.as_os_str().encode_wide().chain([0]).collect();
    let dst: Vec<u16> = dst.as_os_str().encode_wide().chain([0]).collect();
    if dst[..dst.len() - 1].contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains NUL",
        ));
    }
    // SAFETY: both canonicalized paths are NUL-terminated buffers and remain alive.
    if unsafe { MoveFileW(src.as_ptr(), dst.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    windows
)))]
fn rename_noreplace(_src: &Path, _dst: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace rename is unavailable",
    ))
}
