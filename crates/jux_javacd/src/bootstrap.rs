use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
use zip::write::SimpleFileOptions;

/// Domain separator for the embedded runtime cache key. Changing it invalidates old entries.
const RUNTIME_CACHE_DOMAIN: &[u8] = b"jux-javacd-runtime-v2";
/// Buffer size used when hashing the `javac` launcher binary.
const HASH_BUFFER_BYTES: usize = 16 * 1024;
/// Bounded retries for transient ETXTBSY after a concurrent process fork.
const BUSY_SPAWN_RETRIES: usize = 20;
/// Delay between spawn retries for a just-written executable.
const BUSY_SPAWN_DELAY: Duration = Duration::from_millis(5);

struct JavacVersion {
    output: Vec<u8>,
    major: u16,
}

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
    let version = query_javac_version(javac)?;
    let jdk8 = validate_javac_version(&version, release)?;
    let digest = runtime_digest(javac, &version.output, sources, release)?;
    let runtime = cache_dir.join("runtime");
    fs::create_dir_all(&runtime)?;
    let jar = runtime.join(format!("{name}-{digest}.jar"));
    let lock = runtime.join(format!("{name}-{digest}.lock"));
    jux_cache::with_single_flight(
        lock,
        || Ok(jar.is_file().then(|| jar.clone())),
        || {
            let temp = tempfile::tempdir_in(&runtime)?;
            let classes = temp.path().join("classes");
            fs::create_dir(&classes)?;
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
            let result = output_with_busy_retry(&mut command)?;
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

// On Unix, a concurrently forked child can briefly retain a writable descriptor
// for a newly written executable, causing ETXTBSY in another test or caller.
fn output_with_busy_retry(command: &mut Command) -> io::Result<Output> {
    let mut attempts = 0;
    loop {
        match command.output() {
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy
                    && attempts < BUSY_SPAWN_RETRIES =>
            {
                attempts += 1;
                std::thread::sleep(BUSY_SPAWN_DELAY);
            }
            result => return result,
        }
    }
}

fn query_javac_version(javac: &Path) -> io::Result<JavacVersion> {
    let mut version = Command::new(javac);
    version.arg("-version");
    let output = output_with_busy_retry(&mut version)?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "failed to query javac version: {}",
            javac.display()
        )));
    }
    let output = if output.stdout.is_empty() {
        output.stderr
    } else {
        output.stdout
    };
    let text = String::from_utf8_lossy(&output);
    let token = text
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| io::Error::other("unrecognized javac version"))?;
    let major =
        parse_major_version(token).ok_or_else(|| io::Error::other("unrecognized javac version"))?;
    Ok(JavacVersion { output, major })
}

fn parse_major_version(token: &str) -> Option<u16> {
    let mut parts = token
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty());
    let first = parts.next()?.parse::<u16>().ok()?;
    if first == 1 {
        parts.next()?.parse::<u16>().ok()
    } else {
        Some(first)
    }
}

fn validate_javac_version(version: &JavacVersion, release: u16) -> io::Result<bool> {
    if version.major < 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "embedded runtime requires JDK 8 or newer",
        ));
    }
    if version.major == 8 && release != 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "JDK 8 can only compile the Java 8 runtime",
        ));
    }
    Ok(version.major == 8)
}

fn hash_field(hash: &mut Sha256, tag: &[u8], value: &[u8]) {
    hash.update((tag.len() as u64).to_be_bytes());
    hash.update(tag);
    hash.update((value.len() as u64).to_be_bytes());
    hash.update(value);
}

fn hash_optional_field(hash: &mut Sha256, tag: &[u8], value: Option<&[u8]>) {
    if let Some(value) = value {
        hash.update([1]);
        hash_field(hash, tag, value);
    } else {
        hash.update([0]);
        hash_field(hash, tag, &[]);
    }
}

fn metadata_bytes(metadata: &fs::Metadata) -> io::Result<[u8; 21]> {
    let modified = metadata.modified()?;
    let (before_epoch, elapsed) = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => (0_u8, duration),
        Err(error) => (1_u8, error.duration()),
    };
    let mut bytes = [0_u8; 21];
    bytes[..8].copy_from_slice(&metadata.len().to_be_bytes());
    bytes[8] = before_epoch;
    bytes[9..17].copy_from_slice(&elapsed.as_secs().to_be_bytes());
    bytes[17..].copy_from_slice(&elapsed.subsec_nanos().to_be_bytes());
    Ok(bytes)
}

fn file_digest(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; HASH_BUFFER_BYTES];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let mut digest = [0_u8; 32];
    digest.copy_from_slice(&hasher.finalize());
    Ok(digest)
}

fn runtime_digest(
    javac: &Path,
    version_output: &[u8],
    sources: &[(&str, &str)],
    release: u16,
) -> io::Result<String> {
    let javac = fs::canonicalize(javac)?;
    let metadata = fs::metadata(&javac)?;
    let stats = metadata_bytes(&metadata)?;
    let content = file_digest(&javac)?;
    let mut hash = Sha256::new();
    hash_field(&mut hash, b"domain", RUNTIME_CACHE_DOMAIN);
    hash_field(&mut hash, b"release", &release.to_be_bytes());
    hash_field(
        &mut hash,
        b"javac-path",
        javac.as_os_str().as_encoded_bytes(),
    );
    hash_field(&mut hash, b"javac-metadata", &stats);
    hash_field(&mut hash, b"javac-content", &content);
    hash_field(&mut hash, b"javac-version", version_output);
    let home = javac.parent().and_then(Path::parent);
    let release_file = home.map(|home| home.join("release"));
    match release_file.as_deref().map(fs::read) {
        Some(Ok(bytes)) => hash_optional_field(&mut hash, b"jdk-release", Some(&bytes)),
        Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            hash_optional_field(&mut hash, b"jdk-release", None);
        }
        Some(Err(error)) => return Err(error),
        None => hash_optional_field(&mut hash, b"jdk-release", None),
    }
    let modules = home.map(|home| home.join("lib/modules"));
    match modules.as_deref().map(fs::metadata) {
        Some(Ok(metadata)) => {
            let stats = metadata_bytes(&metadata)?;
            hash_optional_field(&mut hash, b"jdk-modules", Some(&stats));
        }
        Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            hash_optional_field(&mut hash, b"jdk-modules", None);
        }
        Some(Err(error)) => return Err(error),
        None => hash_optional_field(&mut hash, b"jdk-modules", None),
    }
    for (path, content) in sources {
        let p = Path::new(path);
        if p.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid source path",
            ));
        }
        hash_field(&mut hash, b"source-path", path.as_bytes());
        hash_field(&mut hash, b"source-content", content.as_bytes());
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
