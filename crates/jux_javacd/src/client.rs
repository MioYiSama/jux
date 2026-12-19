use crate::{CompileJob, CompileOutcome, bootstrap, protocol};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SOURCE: &str = include_str!("../../../runtime/javacd/src/dev/jux/javacd/JavacdMain.java");
const FILE_MANAGER: &str =
    include_str!("../../../runtime/javacd/src/dev/jux/javacd/CachedCasFileManager.java");
#[derive(Serialize, Deserialize)]
struct Metadata {
    token: [u8; 32],
    endpoint: PathBuf,
}
fn feed_identity(hash: &mut blake3::Hasher, java: &Path) -> io::Result<()> {
    fn field(hash: &mut blake3::Hasher, tag: &[u8], value: Option<&[u8]>) {
        hash.update(&(tag.len() as u64).to_le_bytes());
        hash.update(tag);
        match value {
            Some(value) => {
                hash.update(&[1]);
                hash.update(&(value.len() as u64).to_le_bytes());
                hash.update(value);
            }
            None => {
                hash.update(&[0]);
            }
        }
    }
    fn file_metadata(hash: &mut blake3::Hasher, tag: &[u8], path: &Path) -> io::Result<()> {
        match fs::metadata(path) {
            Ok(meta) => {
                let modified = meta.modified()?;
                let (before_epoch, elapsed) = match modified.duration_since(std::time::UNIX_EPOCH) {
                    Ok(duration) => (0, duration),
                    Err(error) => (1, error.duration()),
                };
                let mut value = [0_u8; 21];
                value[..8].copy_from_slice(&meta.len().to_le_bytes());
                value[8] = before_epoch;
                value[9..17].copy_from_slice(&elapsed.as_secs().to_le_bytes());
                value[17..].copy_from_slice(&elapsed.subsec_nanos().to_le_bytes());
                field(hash, tag, Some(&value));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => field(hash, tag, None),
            Err(error) => return Err(error),
        }
        Ok(())
    }

    let home = java.parent().and_then(Path::parent).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "java path has no installation home",
        )
    })?;
    field(hash, b"domain", Some(b"jux-javacd-host-identity-v1"));
    field(
        hash,
        b"java-path",
        Some(java.as_os_str().as_encoded_bytes()),
    );
    match fs::read(home.join("release")) {
        Ok(bytes) => field(hash, b"release", Some(&bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => field(hash, b"release", None),
        Err(error) => return Err(error),
    }
    file_metadata(hash, b"java", java)?;
    file_metadata(
        hash,
        b"javac",
        &home
            .join("bin")
            .join(format!("javac{}", std::env::consts::EXE_SUFFIX)),
    )?;
    file_metadata(hash, b"modules", &home.join("lib/modules"))?;
    field(hash, b"source", Some(SOURCE.as_bytes()));
    field(hash, b"file-manager", Some(FILE_MANAGER.as_bytes()));
    for (tag, name) in [
        (b"idle".as_slice(), "JUX_JAVACD_IDLE_SECONDS"),
        (b"mx".as_slice(), "JUX_JAVACD_MX"),
    ] {
        let value = std::env::var_os(name);
        field(
            hash,
            tag,
            value.as_deref().map(std::ffi::OsStr::as_encoded_bytes),
        );
    }
    Ok(())
}

fn locations(java: &Path, cache: &Path) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let java = fs::canonicalize(java)?;
    let mut hash = blake3::Hasher::new();
    feed_identity(&mut hash, &java)?;
    let id = hash.finalize().to_hex().to_string();
    let runtime = cache.join("runtime");
    fs::create_dir_all(&runtime)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700))?;
    }
    Ok((
        runtime.join(format!("javacd-{}.json", &id[..24])),
        runtime.join(format!("javacd-{}.sock", &id[..24])),
        runtime.join(format!("javacd-{}.lock", &id[..24])),
    ))
}
#[cfg(unix)]
fn connect(endpoint: &Path) -> io::Result<impl Read + Write> {
    let stream = std::os::unix::net::UnixStream::connect(endpoint)?;
    stream.set_read_timeout(Some(Duration::from_secs(300)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    Ok(stream)
}
#[cfg(windows)]
fn connect(endpoint: &Path) -> io::Result<impl Read + Write> {
    let port = fs::read_to_string(endpoint)?
        .parse::<u16>()
        .map_err(io::Error::other)?;
    let stream = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_secs(2),
    )?;
    stream.set_read_timeout(Some(Duration::from_secs(300)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    Ok(stream)
}
fn metadata(path: &Path) -> io::Result<Metadata> {
    serde_json::from_slice(&fs::read(path)?).map_err(io::Error::other)
}
fn call(meta: &Metadata, op: u8, job: Option<&CompileJob>) -> io::Result<Vec<u8>> {
    protocol::request(&mut connect(&meta.endpoint)?, &meta.token, op, job)
}
pub(crate) fn compile(job: &CompileJob, java: &Path) -> io::Result<CompileOutcome> {
    let cwd = match &job.cwd {
        Some(path) => fs::canonicalize(path)?,
        None => std::env::current_dir()?,
    };
    let cache = if job.cache_dir.is_absolute() {
        job.cache_dir.clone()
    } else {
        std::env::current_dir()?.join(&job.cache_dir)
    };
    let (meta_path, default_endpoint, lock) = locations(java, &cache)?;
    if let Ok(meta) = metadata(&meta_path)
        && let Ok(bytes) = call(&meta, 3, Some(job))
    {
        return protocol::outcome(&bytes);
    }
    let _lock = jux_cache::FileLockGuard::acquire(lock)?;
    if let Ok(meta) = metadata(&meta_path)
        && let Ok(bytes) = call(&meta, 3, Some(job))
    {
        return protocol::outcome(&bytes);
    }
    let _ = fs::remove_file(&meta_path);
    let _ = fs::remove_file(&default_endpoint);
    let javac = java.with_file_name(if cfg!(windows) { "javac.exe" } else { "javac" });
    let jar = bootstrap::compile_embedded_runtime(
        &javac,
        &cache,
        "javacd",
        &[
            ("dev/jux/javacd/JavacdMain.java", SOURCE),
            ("dev/jux/javacd/CachedCasFileManager.java", FILE_MANAGER),
        ],
    )?;
    let meta = start_daemon(java, &cache, &cwd, &meta_path, &default_endpoint, &jar)?;
    protocol::outcome(&call(&meta, 3, Some(job))?)
}

fn start_daemon(
    java: &Path,
    cache: &Path,
    cwd: &Path,
    meta_path: &Path,
    default_endpoint: &Path,
    jar: &Path,
) -> io::Result<Metadata> {
    #[cfg(unix)]
    let _ = default_endpoint;
    #[cfg(unix)]
    let socket_dir = tempfile::Builder::new().prefix("jux-").tempdir_in("/tmp")?;
    #[cfg(unix)]
    let endpoint = socket_dir.path().join("s");
    #[cfg(windows)]
    let endpoint = default_endpoint.to_path_buf();
    let idle = match std::env::var("JUX_JAVACD_IDLE_SECONDS") {
        Ok(value) => value
            .parse::<u64>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid JUX_JAVACD_IDLE_SECONDS",
                )
            })?,
        Err(_) => 600,
    };
    let mut token = [0; 32];
    getrandom::fill(&mut token).map_err(io::Error::other)?;
    let mut cmd = Command::new(fs::canonicalize(java)?);
    cmd.arg(format!(
        "-Xmx{}",
        std::env::var("JUX_JAVACD_MX").unwrap_or_else(|_| "1g".to_owned())
    ))
    .arg("-cp")
    .arg(jar)
    .arg("dev.jux.javacd.JavacdMain");
    if cfg!(unix) {
        cmd.arg("--socket");
    } else {
        cmd.arg("--tcp-loopback");
    }
    let mut child = cmd
        .arg(&endpoint)
        .arg(cache.join("cas"))
        .arg(meta_path)
        .arg(idle.to_string())
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&token)?;
    }
    let meta = Metadata { token, endpoint };
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if call(&meta, 1, None).is_ok() {
            break;
        }
        if child.try_wait()?.is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "javac daemon did not start",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let tmp = tempfile::NamedTempFile::new_in(
        meta_path
            .parent()
            .ok_or_else(|| io::Error::other("invalid metadata path"))?,
    )?;
    serde_json::to_writer(tmp.as_file(), &meta).map_err(io::Error::other)?;
    tmp.persist(meta_path).map_err(io::Error::other)?;
    #[cfg(unix)]
    let _socket_dir = socket_dir.keep();
    Ok(meta)
}
pub(crate) fn shutdown(java: &Path, cache: &Path) -> io::Result<()> {
    let (path, _, lock) = locations(java, cache)?;
    let _lock = jux_cache::FileLockGuard::acquire(lock)?;
    let meta = match metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    call(&meta, 2, None)?;
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use std::fs::{File, FileTimes};

    fn installation(root: &Path) -> io::Result<PathBuf> {
        let bin = root.join("bin");
        fs::create_dir_all(&bin)?;
        fs::create_dir_all(root.join("lib"))?;
        let java = bin.join(format!("java{}", std::env::consts::EXE_SUFFIX));
        fs::write(&java, b"java")?;
        fs::write(
            bin.join(format!("javac{}", std::env::consts::EXE_SUFFIX)),
            b"javac",
        )?;
        fs::write(root.join("release"), b"VERSION=1")?;
        fs::write(root.join("lib/modules"), b"image")?;
        Ok(java)
    }

    fn assert_switched(before: &(PathBuf, PathBuf, PathBuf), after: &(PathBuf, PathBuf, PathBuf)) {
        assert_ne!(before.0, after.0, "metadata path must switch");
        assert_ne!(before.1, after.1, "endpoint path must switch");
        assert_ne!(before.2, after.2, "lock path must switch");
    }

    #[test]
    fn daemon_identity_release_bytes_change_with_preserved_mtime() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("jdk");
        let java = installation(&home)?;
        let cache = temp.path().join("cache");
        let original = locations(&java, &cache)?;
        assert_eq!(original, locations(&java, &cache)?);
        let release = home.join("release");
        let mtime = fs::metadata(&release)?.modified()?;
        fs::write(&release, b"VERSION=2")?;
        File::options()
            .write(true)
            .open(&release)?
            .set_times(FileTimes::new().set_modified(mtime))?;
        assert_switched(&original, &locations(&java, &cache)?);
        Ok(())
    }

    #[test]
    fn daemon_identity_image_size_changes_with_preserved_mtime() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("jdk");
        let java = installation(&home)?;
        let cache = temp.path().join("cache");
        let original = locations(&java, &cache)?;
        let image = home.join("lib/modules");
        let mtime = fs::metadata(&image)?.modified()?;
        fs::write(&image, b"larger image")?;
        File::options()
            .write(true)
            .open(&image)?
            .set_times(FileTimes::new().set_modified(mtime))?;
        assert_switched(&original, &locations(&java, &cache)?);
        Ok(())
    }

    #[test]
    fn daemon_identity_missing_optional_files_and_separate_homes() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let first = temp.path().join("first");
        let java = installation(&first)?;
        let other = installation(&temp.path().join("second"))?;
        let cache = temp.path().join("cache");
        let original = locations(&java, &cache)?;
        assert_switched(&original, &locations(&other, &cache)?);
        let mut previous = original;
        for path in [
            first.join("release"),
            first
                .join("bin")
                .join(format!("javac{}", std::env::consts::EXE_SUFFIX)),
            first.join("lib/modules"),
        ] {
            fs::remove_file(path)?;
            let next = locations(&java, &cache)?;
            assert_switched(&previous, &next);
            assert_eq!(next, locations(&java, &cache)?);
            previous = next;
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn jdk() -> Option<(PathBuf, PathBuf)> {
        let mut dirs = Vec::new();
        if let Some(home) = std::env::var_os("JAVA_HOME") {
            dirs.push(PathBuf::from(home).join("bin"));
        }
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        for dir in dirs {
            let javac = dir.join("javac");
            let java = dir.join("java");
            if !javac.is_file() || !java.is_file() {
                continue;
            }
            let Ok(output) = Command::new(&javac).arg("-version").output() else {
                continue;
            };
            let text = String::from_utf8_lossy(if output.stdout.is_empty() {
                &output.stderr
            } else {
                &output.stdout
            });
            let version = text
                .split_whitespace()
                .nth(1)
                .and_then(|v| v.split('.').next())
                .and_then(|v| v.parse::<u16>().ok());
            if output.status.success() && version.is_some_and(|v| v >= 17) {
                return Some((javac, java));
            }
        }
        None
    }

    #[test]
    fn reuses_daemon_across_projects_and_maps_unicode_diagnostic() -> io::Result<()> {
        let Some((javac, java)) = jdk() else {
            return Ok(());
        };
        let temp = tempfile::tempdir()?;
        let cache = temp.path().join("cache");
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::create_dir_all(&first)?;
        fs::create_dir_all(&second)?;
        let source = "class Example { String 名 = \"😀\"; int x = missing; }\n";
        for cwd in [&first, &second] {
            fs::write(cwd.join("Example.java"), source)?;
            fs::create_dir(cwd.join("classes"))?;
        }
        let mut job = CompileJob {
            javac,
            java: Some(java.clone()),
            cache_dir: cache.clone(),
            cwd: Some(first.clone()),
            sources: vec![PathBuf::from("Example.java")],
            options: vec![
                "-encoding".into(),
                "UTF-8".into(),
                "-d".into(),
                "classes".into(),
            ],
        };
        fs::write(
            first.join("Example.java"),
            "class Example { String 名 = \"😀\"; }\n",
        )?;
        let valid = compile(&job, &java)?;
        assert!(
            valid.success,
            "valid Unicode source must compile: {}",
            valid.output
        );
        assert!(first.join("classes/Example.class").is_file());
        fs::write(first.join("Example.java"), source)?;
        let result = compile(&job, &java)?;
        assert!(!result.success, "missing identifier must fail");
        let diagnostic = result
            .diagnostics
            .iter()
            .find(|d| d.code.contains("cant.resolve"))
            .ok_or_else(|| io::Error::other("missing compiler diagnostic"))?;
        let start = u32::try_from(
            source
                .find("missing")
                .ok_or_else(|| io::Error::other("missing fixture token"))?,
        )
        .map_err(io::Error::other)?;
        assert_eq!(
            diagnostic.range,
            Some(jux_base::Utf8Range::new(
                jux_base::Utf8Offset::new(start),
                jux_base::Utf8Offset::new(start + 7)
            ))
        );
        let (metadata_path, _, _) = locations(&java, &cache)?;
        let original = metadata(&metadata_path)?.endpoint;
        job.cwd = Some(second);
        let second_result = compile(&job, &java)?;
        assert!(!second_result.success);
        assert_eq!(
            metadata(&metadata_path)?.endpoint,
            original,
            "pure jobs should reuse one daemon"
        );
        shutdown(&java, &cache)?;
        Ok(())
    }

    #[test]
    fn idle_exit_closes_stalled_handshake_and_removes_endpoint() -> io::Result<()> {
        let Some((javac, java)) = jdk() else {
            return Ok(());
        };
        let temp = tempfile::tempdir()?;
        let jar = bootstrap::compile_embedded_runtime(
            &javac,
            temp.path(),
            "idle-test",
            &[
                ("dev/jux/javacd/JavacdMain.java", SOURCE),
                ("dev/jux/javacd/CachedCasFileManager.java", FILE_MANAGER),
            ],
        )?;
        let socket_dir = tempfile::Builder::new()
            .prefix("jux-test-")
            .tempdir_in("/tmp")?;
        let endpoint = socket_dir.path().join("s");
        let metadata_path = temp.path().join("daemon.json");
        let token = [42_u8; 32];
        let mut child = ChildGuard(
            Command::new(java)
                .arg("-cp")
                .arg(jar)
                .arg("dev.jux.javacd.JavacdMain")
                .arg("--socket")
                .arg(&endpoint)
                .arg(temp.path().join("cas"))
                .arg(&metadata_path)
                .arg("1")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        child
            .0
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing daemon stdin"))?
            .write_all(&token)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let stream = loop {
            match UnixStream::connect(&endpoint) {
                Ok(stream) => break stream,
                Err(error) if Instant::now() >= deadline => return Err(error),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        serde_json::to_writer(
            fs::File::create(&metadata_path)?,
            &Metadata {
                token,
                endpoint: endpoint.clone(),
            },
        )
        .map_err(io::Error::other)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = child.0.try_wait()? {
                assert!(status.success(), "idle daemon exited unsuccessfully");
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "daemon did not exit after stalled handshake",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(stream);
        assert!(!endpoint.exists(), "idle exit must remove socket");
        assert!(!metadata_path.exists(), "idle exit must remove metadata");
        Ok(())
    }
}
