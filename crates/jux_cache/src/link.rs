use std::fs::{self, File};
use std::io::{self, Seek, SeekFrom};
use std::path::Path;
use tempfile::NamedTempFile;

/// Materializes an executable without overwriting an existing destination.
///
/// Hard links and symbolic links are preferred; a reflink or ordinary copy is
/// used when linking is unavailable. A symbolic link always points to the
/// canonical source, so it remains valid regardless of the destination directory.
///
/// # Errors
/// Returns an error if the destination exists or every materialization method fails.
pub fn materialize_executable_link(src: impl AsRef<Path>, dst: impl AsRef<Path>) -> io::Result<()> {
    let src = src.as_ref();
    let dst = dst.as_ref();
    match fs::hard_link(src, dst) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    let absolute = fs::canonicalize(src)?;
    #[cfg(unix)]
    let link_result = std::os::unix::fs::symlink(&absolute, dst);
    #[cfg(windows)]
    let link_result = std::os::windows::fs::symlink_file(&absolute, dst);
    #[cfg(not(any(unix, windows)))]
    let link_result: io::Result<()> = Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "symbolic links unavailable",
    ));
    match link_result {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(parent)?;
    let mut source = File::open(&absolute)?;
    if reflink_copy::reflink_file(&source, temp.as_file()).is_err() {
        temp.as_file().set_len(0)?;
        temp.seek(SeekFrom::Start(0))?;
        source.seek(SeekFrom::Start(0))?;
        io::copy(&mut source, &mut temp)?;
    }
    temp.as_file()
        .set_permissions(source.metadata()?.permissions())?;
    temp.persist_noclobber(dst).map_err(|e| e.error)?;
    Ok(())
}
