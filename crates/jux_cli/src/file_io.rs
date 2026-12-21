//! Same-directory, symlink-safe replacement for CLI writes.

use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path};

/// Renders `path` relative to `cwd` for terminal and patch output.
///
/// Absolute paths beneath `cwd` lose the `cwd` prefix; relative paths lose a
/// leading `.` component. Paths outside `cwd` keep their prefix, and
/// components are joined with `/` regardless of platform separators. Windows
/// verbatim prefixes are removed when safe so normalized paths still match cwd.
pub(crate) fn display_path(path: &Path, cwd: &Path) -> String {
    let path = dunce::simplified(path);
    let cwd = dunce::simplified(cwd);
    let canonical;
    let display = if path.is_absolute() {
        if let Ok(relative) = path.strip_prefix(cwd) {
            relative
        } else if let (Ok(canonical_path), Ok(canonical_cwd)) =
            (dunce::canonicalize(path), dunce::canonicalize(cwd))
        {
            canonical = canonical_path;
            canonical.strip_prefix(&canonical_cwd).unwrap_or(&canonical)
        } else {
            path
        }
    } else {
        path
    };
    let mut out = String::new();
    for component in display.components() {
        match component {
            Component::CurDir => {}
            Component::RootDir => {
                if !out.ends_with('/') {
                    out.push('/');
                }
            }
            Component::Prefix(prefix) => {
                out.push_str(&prefix.as_os_str().to_string_lossy().replace('\\', "/"));
            }
            Component::Normal(part) => {
                if !out.is_empty() && !out.ends_with('/') {
                    out.push('/');
                }
                out.push_str(&part.to_string_lossy());
            }
            Component::ParentDir => {
                if !out.is_empty() && !out.ends_with('/') {
                    out.push('/');
                }
                out.push_str("..");
            }
        }
    }
    if out.is_empty() {
        out.push('.');
    }
    out
}

pub(crate) fn replace_file_safely(path: &Path, content: &[u8]) -> io::Result<()> {
    replace_file_with_writer(path, |file| file.write_all(content))
}

pub(crate) fn replace_file_with_writer(
    path: &Path,
    write_content: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    replace_file_impl(path, None, write_content)
}

pub(crate) fn replace_source_safely(
    path: &Path,
    original: &[u8],
    content: &[u8],
) -> io::Result<()> {
    replace_source_with_writer(path, original, content, |file| file.write_all(content))
}

fn replace_source_with_writer(
    path: &Path,
    original: &[u8],
    content: &[u8],
    write_content: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    replace_file_impl(path, Some((original, content)), write_content)
}

fn writable_metadata(path: &Path) -> io::Result<fs::Metadata> {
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
    if metadata.permissions().readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "target file is read-only",
        ));
    }
    Ok(metadata)
}

fn replace_file_impl(
    path: &Path,
    revision: Option<(&[u8], &[u8])>,
    write_content: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let permissions = writable_metadata(path)?.permissions();
    // Check write access without truncating; close before replacing on Windows.
    drop(fs::OpenOptions::new().write(true).open(path)?);
    let mut temp = temp_for(path)?;
    write_content(temp.as_file_mut())?;
    temp.as_file_mut().flush()?;
    temp.as_file().set_permissions(permissions)?;
    if let Some((original, content)) = revision {
        writable_metadata(path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        let current = fs::read(path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        if current == content {
            return Ok(());
        }
        if current != original {
            return Err(io::Error::other(format!(
                "{}: source changed since analysis; retry",
                path.display()
            )));
        }
    }
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn create_file_safely(path: &Path, content: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    let permissions = default_creation_permissions(parent_for(path))?;
    let mut temp = temp_for(path)?;
    temp.write_all(content)?;
    temp.flush()?;
    #[cfg(unix)]
    temp.as_file().set_permissions(permissions)?;
    temp.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

// Derive the process umask without changing it by reading a throwaway file
// created with the standard 0o666 mode.
#[cfg(unix)]
fn default_creation_permissions(parent: &Path) -> io::Result<fs::Permissions> {
    use std::os::unix::fs::PermissionsExt;

    let probe = tempfile::Builder::new()
        .prefix(".jux-mode-")
        .permissions(fs::Permissions::from_mode(0o666))
        .tempfile_in(parent)?;
    let mode = probe.as_file().metadata()?.permissions().mode() & 0o777;
    Ok(fs::Permissions::from_mode(mode))
}

fn parent_for(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn temp_for(path: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".jux-write-")
        .suffix(".tmp")
        .tempfile_in(parent_for(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_path_strips_cwd_and_curdir_without_losing_outside_prefixes() {
        let cwd = std::env::temp_dir().join("jux-display-cwd");
        assert_eq!(
            display_path(&cwd.join("src").join("Scratch.java"), &cwd),
            "src/Scratch.java"
        );
        assert_eq!(
            display_path(Path::new("./src/Scratch.java"), &cwd),
            "src/Scratch.java"
        );
        assert_eq!(
            display_path(Path::new("../src/Scratch.java"), &cwd),
            "../src/Scratch.java"
        );
        let outside = cwd
            .parent()
            .expect("temp dir has parent")
            .join("outside")
            .join("Scratch.java");
        let expected = outside.to_string_lossy().replace('\\', "/");
        assert_eq!(display_path(&outside, &cwd), expected);
    }

    #[cfg(unix)]
    #[test]
    fn display_path_canonicalizes_cwd_aliases() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let real = temp.path().join("real");
        let link = temp.path().join("link");
        fs::create_dir_all(real.join("nested"))?;
        std::os::unix::fs::symlink(&real, &link)?;
        let file = real.join("nested").join("Scratch.java");
        fs::write(&file, "class Scratch {}")?;
        assert_eq!(display_path(&file, &link.join("nested")), "Scratch.java");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn display_path_normalizes_verbatim_windows_prefixes() {
        let cwd = Path::new(r"C:\Users\runner\project");
        let verbatim = Path::new(r"\\?\C:\Users\runner\project\target\a.jar");
        assert_eq!(display_path(verbatim, cwd), "target/a.jar");
        assert_eq!(
            display_path(
                &cwd.join("target").join("a.jar"),
                Path::new(r"\\?\C:\Users\runner\project")
            ),
            "target/a.jar"
        );
        assert_eq!(display_path(cwd, verbatim), "C:/Users/runner/project");
    }

    #[test]
    fn source_revision_conflicts_and_cleans_up() -> io::Result<()> {
        for replacement in ["newer", "longer change"] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("Test.java");
            fs::write(&path, "input")?;
            let error = replace_source_with_writer(&path, b"input", b"fixed", |file| {
                file.write_all(b"fixed")?;
                fs::write(&path, replacement)
            })
            .expect_err("changed source must conflict");
            assert!(error.to_string().contains(&path.display().to_string()));
            assert!(error.to_string().contains("source changed"));
            assert_eq!(fs::read_to_string(&path)?, replacement);
            assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        }
        Ok(())
    }

    #[test]
    fn source_revision_missing_cleans_up() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Test.java");
        fs::write(&path, "input")?;
        let error = replace_source_with_writer(&path, b"input", b"fixed", |file| {
            file.write_all(b"fixed")?;
            fs::remove_file(&path)
        })
        .expect_err("missing source must fail");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains(&path.display().to_string()));
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn source_revision_matching_input_is_replaced() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Test.java");
        fs::write(&path, "input")?;
        replace_source_safely(&path, b"input", b"fixed")?;
        assert_eq!(fs::read(&path)?, b"fixed");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn source_revision_already_published_is_kept() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Test.java");
        fs::write(&path, "input")?;
        replace_source_with_writer(&path, b"input", b"fixed", |file| {
            file.write_all(b"fixed")?;
            fs::write(&path, "fixed")
        })?;
        assert_eq!(fs::read(&path)?, b"fixed");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
