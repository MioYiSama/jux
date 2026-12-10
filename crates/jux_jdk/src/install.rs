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
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(600))
            .build()?;
        if let Some(url) = mirror {
            match fetch(&client, &url, output, &release.sha256).await {
                Ok(()) => return Ok(()),
                Err(JdkError::Http(e))
                    if e.status().is_none_or(|s| {
                        s == reqwest::StatusCode::NOT_FOUND || s.is_server_error()
                    }) => {}
                Err(e) => return Err(e),
            }
        }
        fetch(&client, &release.url, output, &release.sha256).await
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

async fn fetch(client: &reqwest::Client, url: &str, output: &Path, expected: &str) -> Result<()> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut file = fs::File::create(output)?;
    let mut hasher = Sha256Hasher::new();
    while let Some(chunk) = response.chunk().await? {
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
        for (path, target) in links {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, path)?;
            #[cfg(not(unix))]
            {
                let _ = (path, target);
                return Err(JdkError::Invalid(
                    "ZIP symlinks unsupported on this platform".into(),
                ));
            }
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
    use super::mirror_url;
    use crate::{FixedRegionDetector, GlobalConfig, JdkRelease};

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
