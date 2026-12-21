use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use jux_base::Sha256Hasher;
use jux_cache::{StagingDir, with_single_flight};

use crate::{
    JdkError, JdkRelease, Result,
    index::{self, RegionDetector},
    manager::{GlobalConfig, InstalledJdk, JdkManager, java_path, safe},
};

pub(crate) fn install(
    manager: &JdkManager,
    release: &JdkRelease,
    config: &GlobalConfig,
    detector: &dyn RegionDetector,
) -> Result<InstalledJdk> {
    let id = format!(
        "{}-{}{}",
        safe(&release.vendor),
        safe(&release.version),
        if release.channel == "ea" { "-ea" } else { "" }
    );
    let parent = manager.dirs.jdks_dir();
    let target = parent.join(&id);
    let lock = manager.dirs.jdk_locks_dir().join(format!("{id}.lock"));
    let meta = target.join(".jux-jdk-meta.json");
    with_single_flight(
        &lock,
        || match fs::read(&meta) {
            Ok(data) => {
                let jdk: InstalledJdk = serde_json::from_slice(&data)?;
                if java_path(&jdk.home).is_file() {
                    Ok(Some(jdk))
                } else {
                    Ok(None)
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        },
        || {
            fs::create_dir_all(&parent)?;
            let prefix = format!(".tmp-{id}~");
            StagingDir::cleanup_stale(&parent, &prefix)?;
            let stage = StagingDir::new_in(&parent, &prefix)?;
            let archive = stage.path().join("archive");
            download(release, config, detector, &archive)?;
            let extracted = stage.path().join("contents");
            fs::create_dir(&extracted)?;
            extract(&archive, &extracted, &release.url)?;
            fs::remove_file(archive)?;
            let home = find_home(&extracted)?;
            validate_home_links(&home)?;
            let jdk = InstalledJdk {
                id: id.clone(),
                vendor: release.vendor.clone(),
                version: release.version.clone(),
                channel: release.channel.clone(),
                home: target.clone(),
                adopted: false,
            };
            index::atomic_write(&home.join(".jux-jdk-meta.json"), &serde_json::to_vec(&jdk)?)?;
            stage.publish_subdir_atomic(&home, &target)?;
            Ok(jdk)
        },
    )
}

// Match the Maven artifact ceiling; JDK archives are untrusted remote input.
const MAX_JDK_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

fn download(
    release: &JdkRelease,
    config: &GlobalConfig,
    detector: &dyn RegionDetector,
    output: &Path,
) -> Result<()> {
    let environment = std::env::var("JUX_JDK_MIRROR").ok();
    let mirror = mirror_url(release, config, detector, environment.as_deref());
    let rt = index::runtime()?;
    rt.block_on(async {
        let client = reqwest::Client::builder()
            // CERNET rejects anonymous archive requests before redirecting to a mirror.
            .user_agent(concat!("jux/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() > 10 {
                    return attempt.error("too many JDK download redirects");
                }
                if attempt
                    .previous()
                    .last()
                    .is_some_and(|previous| index::redirect_allowed(previous, attempt.url()))
                {
                    attempt.follow()
                } else {
                    attempt.error("unsafe JDK download redirect")
                }
            }))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(600))
            .build()?;
        if let Some(url) = mirror {
            let url = index::validate_download_url(&url)?;
            match fetch(&client, &url, output, &release.sha256).await {
                Ok(()) => return Ok(()),
                Err(JdkError::Http(e))
                    if e.status().is_none_or(|s| {
                        matches!(
                            s,
                            reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::NOT_FOUND
                        ) || s.is_server_error()
                    }) => {}
                Err(e) => return Err(e),
            }
        }
        let url = index::validate_download_url(&release.url)?;
        fetch(&client, &url, output, &release.sha256).await
    })
}

fn mirror_url(
    release: &JdkRelease,
    config: &GlobalConfig,
    detector: &dyn RegionDetector,
    environment: Option<&str>,
) -> Option<String> {
    const CERNET: &str = "https://mirrors.cernet.edu.cn";
    if release.channel != "ga" || !matches!(release.vendor.as_str(), "temurin" | "openjdk") {
        return None;
    }
    let path = release.cernet_mirror_path.as_deref()?;
    let base = match environment.or(config.jdk_mirror.as_deref()) {
        Some("upstream" | "off" | "none") => return None,
        Some("cernet") => CERNET,
        Some(base) => base.trim_end_matches('/'),
        None if detector.mainland_china() => CERNET,
        None => return None,
    };
    Some(format!("{base}/{}", path.trim_start_matches('/')))
}

async fn fetch(
    client: &reqwest::Client,
    url: &reqwest::Url,
    output: &Path,
    expected: &str,
) -> Result<()> {
    fetch_with_limit(client, url, output, expected, MAX_JDK_ARCHIVE_BYTES).await
}

async fn fetch_with_limit(
    client: &reqwest::Client,
    url: &reqwest::Url,
    output: &Path,
    expected: &str,
    max_bytes: u64,
) -> Result<()> {
    let mut response = client.get(url.clone()).send().await?.error_for_status()?;
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes)
    {
        return Err(JdkError::Invalid("JDK archive exceeds size limit".into()));
    }
    let mut file = fs::File::create(output)?;
    let mut hasher = Sha256Hasher::new();
    let mut written = 0u64;
    while let Some(chunk) = response.chunk().await? {
        let len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        if len > max_bytes.saturating_sub(written) {
            drop(file);
            let _ = fs::remove_file(output);
            return Err(JdkError::Invalid("JDK archive exceeds size limit".into()));
        }
        written += len;
        file.write_all(&chunk)?;
        hasher.update(&chunk);
    }
    let actual = hasher.finalize().to_string();
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(JdkError::ChecksumMismatch {
            expected: expected.to_owned(),
            actual,
        });
    }
    file.sync_all()?;
    Ok(())
}

// Resolve links against the directory that will become JAVA_HOME, not the archive root.
fn validate_home_links(home: &Path) -> Result<()> {
    fn resolve(home: &Path, path: &Path) -> Result<()> {
        use std::{collections::VecDeque, ffi::OsString};

        let mut pending: VecDeque<OsString> = path
            .components()
            .map(|c| c.as_os_str().to_owned())
            .collect();
        let mut resolved = PathBuf::new();
        let mut links = 0;
        while let Some(part) = pending.pop_front() {
            if part == "." {
                continue;
            }
            if part == ".." {
                if !resolved.pop() {
                    return Err(JdkError::Invalid("symlink escapes JDK home".into()));
                }
                continue;
            }
            resolved.push(&part);
            match fs::symlink_metadata(home.join(&resolved)) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    links += 1;
                    if links > 40 {
                        return Err(JdkError::Invalid("symlink cycle in JDK home".into()));
                    }
                    let target = fs::read_link(home.join(&resolved))?;
                    if target.is_absolute() {
                        return Err(JdkError::Invalid("absolute symlink in JDK home".into()));
                    }
                    resolved.pop();
                    for component in target.components().rev() {
                        pending.push_front(component.as_os_str().to_owned());
                    }
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn walk(home: &Path, dir: &Path) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                let relative = path
                    .strip_prefix(home)
                    .map_err(|_| JdkError::Invalid("invalid JDK home".into()))?;
                resolve(home, relative)?;
            } else if kind.is_dir() {
                walk(home, &path)?;
            }
        }
        Ok(())
    }
    walk(home, home)
}

fn safe_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}
fn safe_link(path: &Path, target: &Path) -> bool {
    let mut depth = path.parent().map_or(0, |p| {
        p.components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .count()
    });
    for component in target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}
fn extract(archive: &Path, dest: &Path, url: &str) -> Result<()> {
    let file = fs::File::open(archive)?;
    let is_zip = url
        .split('?')
        .next()
        .is_some_and(|u| u.to_ascii_lowercase().ends_with(".zip"));
    if is_zip {
        let mut zip = zip::ZipArchive::new(file)?;
        let mut links = Vec::new();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let path = entry
                .enclosed_name()
                .ok_or_else(|| JdkError::Invalid("unsafe ZIP entry path".into()))?;
            if !safe_path(&path) {
                return Err(JdkError::Invalid("unsafe ZIP entry path".into()));
            }
            let out = dest.join(&path);
            if entry.is_dir() {
                fs::create_dir_all(&out)?;
                continue;
            }
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            let mode = entry.unix_mode().unwrap_or(0);
            if mode & 0o170_000 == 0o120_000 {
                let mut target = String::new();
                entry.read_to_string(&mut target)?;
                if !safe_link(&path, Path::new(&target)) {
                    return Err(JdkError::Invalid("unsafe ZIP symlink".into()));
                }
                links.push((out, target));
                continue;
            }
            let mut output = fs::File::create(&out)?;
            std::io::copy(&mut entry, &mut output)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if mode != 0 {
                    fs::set_permissions(&out, fs::Permissions::from_mode(mode & 0o777))?;
                }
            }
        }
        #[cfg(unix)]
        for (path, target) in links {
            std::os::unix::fs::symlink(target, path)?;
        }
        #[cfg(not(unix))]
        if !links.is_empty() {
            return Err(JdkError::Invalid(
                "ZIP symlinks unsupported on this platform".into(),
            ));
        }
    } else {
        let decoder = flate2::read::GzDecoder::new(file);
        let mut tar = tar::Archive::new(decoder);
        for entry in tar.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            if !safe_path(&path) {
                return Err(JdkError::Invalid("unsafe tar entry path".into()));
            }
            let kind = entry.header().entry_type();
            if kind.is_symlink() || kind.is_hard_link() {
                let target = entry
                    .link_name()?
                    .ok_or_else(|| JdkError::Invalid("missing archive link target".into()))?;
                if !(if kind.is_hard_link() {
                    safe_path(&target)
                } else {
                    safe_link(&path, &target)
                }) {
                    return Err(JdkError::Invalid("unsafe tar link".into()));
                }
            } else if !(kind.is_file() || kind.is_dir()) {
                return Err(JdkError::Invalid("unsupported tar entry type".into()));
            }
            if !entry.unpack_in(dest)? {
                return Err(JdkError::Invalid("unsafe tar entry".into()));
            }
        }
    }
    Ok(())
}
fn find_home(root: &Path) -> Result<PathBuf> {
    let mut current = root.to_owned();
    for _ in 0..8 {
        if java_path(&current).is_file() {
            return Ok(current);
        }
        let mac = current.join("Contents/Home");
        if java_path(&mac).is_file() {
            return Ok(mac);
        }
        let mut dirs = fs::read_dir(&current)?
            .filter_map(std::result::Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()));
        let Some(first) = dirs.next() else { break };
        if dirs.next().is_some() {
            break;
        }
        current = first.path();
    }
    Err(JdkError::Invalid(
        "archive does not contain a JDK home".into(),
    ))
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    use super::mirror_url;
    use crate::{FixedRegionDetector, GlobalConfig, JdkRelease, index};

    fn serve_once(response: &'static str) -> (reqwest::Url, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local server");
        let url = reqwest::Url::parse(&format!(
            "http://{}/archive",
            listener.local_addr().expect("server address")
        ))
        .expect("server URL");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("incoming request");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("request deadline");
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).expect("request header") == 0 || line == "\r\n" {
                    break;
                }
            }
            stream
                .write_all(response.as_bytes())
                .expect("write response");
        });
        (url, server)
    }

    #[test]
    fn bounded_fetch_rejects_oversized_content_length() {
        let (url, server) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Length: 17\r\nConnection: close\r\n\r\n0123456789abcdefg",
        );
        let temp = tempfile::tempdir().expect("tempdir");
        let output = temp.path().join("archive");
        let expected = "0".repeat(64);
        let result = index::runtime()
            .expect("runtime")
            .block_on(super::fetch_with_limit(
                &reqwest::Client::new(),
                &url,
                &output,
                &expected,
                8,
            ));
        assert!(matches!(result, Err(crate::JdkError::Invalid(_))));
        assert!(
            !output.exists(),
            "rejected download must not leave an archive"
        );
        server.join().expect("server completed");
    }

    #[test]
    fn bounded_fetch_rejects_oversized_chunked_body() {
        let (url, server) = serve_once(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n5\r\nworld\r\n0\r\n\r\n",
        );
        let temp = tempfile::tempdir().expect("tempdir");
        let output = temp.path().join("archive");
        let expected = "0".repeat(64);
        let result = index::runtime()
            .expect("runtime")
            .block_on(super::fetch_with_limit(
                &reqwest::Client::new(),
                &url,
                &output,
                &expected,
                8,
            ));
        assert!(matches!(result, Err(crate::JdkError::Invalid(_))));
        assert!(
            !output.exists(),
            "rejected download must not leave an archive"
        );
        server.join().expect("server completed");
    }

    #[test]
    fn cernet_routing_respects_region_overrides_and_ea_isolation() {
        for (vendor, path) in [
            ("temurin", "/Adoptium/21/jdk/aarch64/mac/archive.tar.gz"),
            ("openjdk", "/openjdk/21.0.2/archive.tar.gz"),
        ] {
            let mut release = JdkRelease {
                vendor: vendor.into(),
                version: "21.0.2".into(),
                channel: "ga".into(),
                os: "macos".into(),
                arch: "aarch64".into(),
                url: "https://example.test/archive.tar.gz".into(),
                sha256: "0".repeat(64),
                cernet_mirror_path: Some(path.into()),
            };
            let mut config = GlobalConfig::default();
            let china = FixedRegionDetector::MainlandChina;
            let other = FixedRegionDetector::Other;
            assert_eq!(
                mirror_url(&release, &config, &china, None),
                Some(format!("https://mirrors.cernet.edu.cn{path}"))
            );
            assert_eq!(mirror_url(&release, &config, &other, None), None);
            config.jdk_mirror = Some("upstream".into());
            assert_eq!(mirror_url(&release, &config, &china, None), None);
            assert_eq!(
                mirror_url(&release, &config, &other, Some("https://internal.test/")),
                Some(format!("https://internal.test{path}"))
            );
            release.channel = "ea".into();
            assert_eq!(mirror_url(&release, &config, &china, Some("cernet")), None);
        }
    }
}
