use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use zip::write::SimpleFileOptions;

/// Compile Java 17 source files and package their classes in a deterministic cached JAR.
///
/// Source names must be relative paths. The compiler must support `--release 17`.
///
/// # Errors
/// Returns errors for invalid paths, compilation failure, or filesystem operations.
pub fn compile_embedded_runtime(
    javac: &Path,
    cache_dir: &Path,
    name: &str,
    sources: &[(&str, &str)],
) -> io::Result<PathBuf> {
    compile_embedded_runtime_release(javac, cache_dir, name, sources, 17)
}

/// Compile and package embedded Java sources for a specified Java feature release.
///
/// Source names must be relative paths. JDK 8 uses `-source 8 -target 8`;
/// newer compilers use `--release` for the requested platform API.
///
/// # Errors
/// Returns errors for invalid paths, unsupported releases, compiler failures, or filesystem operations.
pub fn compile_embedded_runtime_release(
    javac: &Path,
    cache_dir: &Path,
    name: &str,
    sources: &[(&str, &str)],
    release: u16,
) -> io::Result<PathBuf> {
    if release < 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "embedded runtime requires Java 8 or newer",
        ));
    }
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid runtime name",
        ));
    }
    let digest = source_digest(sources, release)?;
    let runtime = cache_dir.join("runtime");
    fs::create_dir_all(&runtime)?;
    let jar = runtime.join(format!("{name}-{digest}.jar"));
    let lock = runtime.join(format!("{name}-{digest}.lock"));
    jux_cache::with_single_flight(
        lock,
        || {
            Ok(if jar.is_file() {
                Some(jar.clone())
            } else {
                None
            })
        },
        || {
            let temp = tempfile::tempdir_in(&runtime)?;
            let classes = temp.path().join("classes");
            fs::create_dir(&classes)?;
            let version = Command::new(javac).arg("-version").output()?;
            if !version.status.success() {
                return Err(io::Error::other("failed to query javac version"));
            }
            let version_text = if version.stdout.is_empty() {
                &version.stderr
            } else {
                &version.stdout
            };
            let version_text = String::from_utf8_lossy(version_text);
            let version_number = version_text
                .split_whitespace()
                .nth(1)
                .ok_or_else(|| io::Error::other("unrecognized javac version"))?;
            let jdk8 = version_number.starts_with("1.8.") || version_number == "1.8";
            if jdk8 && release != 8 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "JDK 8 can only compile the Java 8 runtime",
                ));
            }
            let release_text = release.to_string();
            let mut command = Command::new(javac);
            if jdk8 {
                command.args(["-source", "8", "-target", "8"]);
            } else {
                command.arg("--release").arg(&release_text);
            }
            command.args(["-encoding", "UTF-8", "-d"]).arg(&classes);
            for (path, content) in sources {
                let source = temp.path().join("src").join(path);
                if let Some(parent) = source.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&source, content)?;
                command.arg(source);
            }
            let result = command.output()?;
            if !result.status.success() {
                return Err(io::Error::other(format!(
                    "runtime compilation failed: {}",
                    String::from_utf8_lossy(&result.stderr)
                )));
            }
            let tmpjar = temp.path().join("runtime.jar");
            package_classes(&classes, &tmpjar)?;
            fs::rename(tmpjar, &jar)?;
            Ok(jar.clone())
        },
    )
}

fn source_digest(sources: &[(&str, &str)], release: u16) -> io::Result<String> {
    let mut hash = Sha256::new();
    hash.update(release.to_be_bytes());
    for (path, content) in sources {
        let p = Path::new(path);
        if p.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid source path",
            ));
        }
        hash.update((path.len() as u64).to_be_bytes());
        hash.update(path.as_bytes());
        hash.update((content.len() as u64).to_be_bytes());
        hash.update(content.as_bytes());
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn collect(root: &Path, path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let p = entry?.path();
        if p.is_dir() {
            collect(root, &p, files)?;
        } else {
            files.push(p.strip_prefix(root).map_err(io::Error::other)?.to_owned());
        }
    }
    Ok(())
}

fn package_classes(classes: &Path, jar: &Path) -> io::Result<()> {
    let mut files = Vec::new();
    collect(classes, classes, &mut files)?;
    files.sort();
    let mut zip = zip::ZipWriter::new(File::create(jar)?);
    for path in files {
        let entry = path.to_string_lossy().replace('\\', "/");
        zip.start_file(
            entry,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .map_err(io::Error::other)?;
        zip.write_all(&fs::read(classes.join(path))?)?;
    }
    zip.finish().map_err(io::Error::other)?;
    Ok(())
}
