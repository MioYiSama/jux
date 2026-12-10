//! Same-directory, symlink-safe replacement for CLI writes.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

pub(crate) fn replace_file_safely(path: &Path, content: &[u8]) -> io::Result<()> {
    replace_file_with_writer(path, |file| file.write_all(content))
}

pub(crate) fn replace_file_with_writer(
    path: &Path,
    write_content: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to write to symbolic link target",
        ));
    }
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "target is not a regular file",
        ));
    }
    let permissions = metadata.permissions();
    if permissions.readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "target file is read-only",
        ));
    }

    // Check write access without truncating; close before replacing on Windows.
    drop(fs::OpenOptions::new().write(true).open(path)?);
    let mut temp = temp_for(path)?;
    write_content(temp.as_file_mut())?;
    temp.as_file_mut().flush()?;
    temp.as_file().set_permissions(permissions)?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn create_file_safely(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut temp = temp_for(path)?;
    temp.write_all(content)?;
    temp.flush()?;
    temp.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

fn temp_for(path: &Path) -> io::Result<tempfile::NamedTempFile> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    tempfile::Builder::new()
        .prefix(".jux-write-")
        .suffix(".tmp")
        .tempfile_in(parent)
}
