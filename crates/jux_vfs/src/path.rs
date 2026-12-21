//! Real-path normalization and workspace confinement helpers.

use std::path::{Path, PathBuf};

/// Canonicalizes the longest existing ancestor of an absolute path and appends
/// any missing trailing components.
///
/// # Errors
/// Returns I/O errors from `std::path::absolute` or `dunce::canonicalize`.
/// Fails when an existing component is a dangling symlink.
pub fn normalize_path(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut ancestor = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        match dunce::canonicalize(ancestor) {
            Ok(mut existing) => {
                for component in missing.iter().rev() {
                    existing.push(component);
                }
                return Ok(existing);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::symlink_metadata(ancestor) {
                    Ok(_) => return Err(error),
                    Err(metadata_error)
                        if metadata_error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(metadata_error) => return Err(metadata_error),
                }
                let Some(name) = ancestor.file_name() else {
                    return Err(error);
                };
                missing.push(name.to_os_string());
                let Some(parent) = ancestor.parent() else {
                    return Err(error);
                };
                ancestor = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Resolves a relative or absolute path against `root`, normalizes it, and
/// returns `Some(candidate)` only when the result stays inside `root`.
///
/// # Errors
/// Returns I/O errors from normalization.
pub fn resolve_within(root: &Path, path: &Path) -> std::io::Result<Option<PathBuf>> {
    let root = normalize_path(root)?;
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let candidate = normalize_path(&joined)?;
    Ok(candidate.starts_with(&root).then_some(candidate))
}
