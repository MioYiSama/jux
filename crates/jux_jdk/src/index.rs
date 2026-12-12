use std::{fs, path::Path, time::Duration};

use jux_cache::JuxDirs;
use serde::{Deserialize, Serialize};

use crate::{JdkError, Result};

/// A downloadable, checksummed JDK release.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JdkRelease {
    /// Distribution name.
    pub vendor: String,
    /// Full release version.
    pub version: String,
    /// Either `ga` or `ea`.
    pub channel: String,
    /// Operating system.
    pub os: String,
    /// Processor architecture.
    pub arch: String,
    /// Official archive URL.
    pub url: String,
    /// Expected archive SHA-256 in hexadecimal.
    pub sha256: String,
    /// Optional CERNET URL path.
    #[serde(default)]
    pub cernet_mirror_path: Option<String>,
}

#[derive(Deserialize)]
struct Index {
    schema_version: u32,
    releases: Vec<JdkRelease>,
}

/// Determines whether CERNET should be preferred.
pub trait RegionDetector {
    /// Returns whether the system appears to be in mainland China.
    fn mainland_china(&self) -> bool;
}

/// A deterministic region detector, useful when region is known in advance.
#[derive(Clone, Copy, Debug)]
pub enum FixedRegionDetector {
    /// Prefer mainland China mirrors.
    MainlandChina,
    /// Prefer the upstream distribution source.
    Other,
}
impl RegionDetector for FixedRegionDetector {
    fn mainland_china(&self) -> bool {
        matches!(self, Self::MainlandChina)
    }
}

/// Detects the region using local locale and timezone signals.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemRegionDetector;
impl RegionDetector for SystemRegionDetector {
    fn mainland_china(&self) -> bool {
        const ZONES: &[&str] = &[
            "Asia/Shanghai",
            "Asia/Chongqing",
            "Asia/Harbin",
            "Asia/Urumqi",
            "Asia/Chungking",
            "Asia/PRC",
        ];
        if ["TZ", "LC_ALL", "LC_TIME", "LANG"].into_iter().any(|key| {
            std::env::var(key).is_ok_and(|value| {
                value.starts_with("zh_CN") || ZONES.iter().any(|zone| value.contains(zone))
            })
        }) || fs::read_link("/etc/localtime").is_ok_and(|path| {
            let path = path.to_string_lossy();
            ZONES.iter().any(|zone| path.ends_with(zone))
        }) {
            return true;
        }
        #[cfg(windows)]
        if std::process::Command::new("tzutil")
            .arg("/g")
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("China Standard Time"))
        {
            return true;
        }
        probe_region()
    }
}

fn probe_region() -> bool {
    use std::sync::LazyLock;

    static PROBE: LazyLock<bool> = LazyLock::new(|| {
        const CACHE_AGE: Duration = Duration::from_secs(24 * 60 * 60);
        let cache = JuxDirs::discover()
            .ok()
            .map(|dirs| dirs.jdk_index_cache_dir().join("region"));
        if let Some(path) = &cache
            && fs::metadata(path)
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age < CACHE_AGE))
            && let Ok(country) = fs::read_to_string(path)
        {
            return country == "CN";
        }
        let country = runtime().ok().and_then(|rt| {
            rt.block_on(async {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_millis(800))
                    .build()
                    .ok()?;
                let response = client
                    .get("https://ipapi.co/country/")
                    .send()
                    .await
                    .ok()?
                    .error_for_status()
                    .ok()?;
                response.text().await.ok()
            })
        });
        let country = country
            .as_deref()
            .map(str::trim)
            .filter(|code| code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_uppercase()));
        if let (Some(path), Some(code)) = (cache, country) {
            let _ = atomic_write(&path, code.as_bytes());
        }
        country == Some("CN")
    });
    *PROBE
}

fn shard() -> Result<(&'static str, &'static str, &'static str)> {
    let os = match std::env::consts::OS {
        "macos" => "macos",
        "linux" => "linux",
        "windows" => "windows",
        other => return Err(JdkError::Invalid(format!("unsupported OS: {other}"))),
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        "x86_64" => "x86_64",
        other => {
            return Err(JdkError::Invalid(format!(
                "unsupported architecture: {other}"
            )));
        }
    };
    let json = match (os, arch) {
        ("linux", "x86_64") => include_str!("../index/linux-x86_64.json"),
        ("linux", "aarch64") => include_str!("../index/linux-aarch64.json"),
        ("macos", "x86_64") => include_str!("../index/macos-x86_64.json"),
        ("macos", "aarch64") => include_str!("../index/macos-aarch64.json"),
        ("windows", "x86_64") => include_str!("../index/windows-x86_64.json"),
        ("windows", "aarch64") => include_str!("../index/windows-aarch64.json"),
        _ => unreachable!(),
    };
    Ok((os, arch, json))
}

fn parse(data: &[u8], os: &str, arch: &str) -> Result<Vec<JdkRelease>> {
    let index: Index = serde_json::from_slice(data)?;
    if index.schema_version != 1 {
        return Err(JdkError::Invalid("unsupported JDK index schema".into()));
    }
    for r in &index.releases {
        if r.os != os
            || r.arch != arch
            || !matches!(r.channel.as_str(), "ga" | "ea")
            || r.sha256.len() != 64
            || !r.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || r.version.is_empty()
            || r.vendor.is_empty()
        {
            return Err(JdkError::Invalid("invalid JDK index entry".into()));
        }
    }
    Ok(index.releases)
}

pub(crate) fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

pub(crate) fn load(dirs: &JuxDirs, configured: Option<&str>) -> Result<Vec<JdkRelease>> {
    let (os, arch, embedded) = shard()?;
    let mut releases = parse(embedded.as_bytes(), os, arch)?;
    let Some(configured) = configured else {
        return Ok(releases);
    };
    let mut url =
        reqwest::Url::parse(configured).map_err(|err| JdkError::Invalid(err.to_string()))?;
    if !Path::new(url.path())
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        url.set_path(&format!(
            "{}/{os}-{arch}.json",
            url.path().trim_end_matches('/')
        ));
    }
    let overlay = match index_scheme(&url)? {
        "file" => {
            let path = url
                .to_file_path()
                .map_err(|()| JdkError::Invalid("invalid file index URL".into()))?;
            parse(&fs::read(path)?, os, arch)?
        }
        "http" | "https" => remote(dirs, url, os, arch)?,
        _ => unreachable!("validated index scheme"),
    };
    for item in overlay {
        if let Some(previous) = releases.iter_mut().find(|r| {
            r.vendor == item.vendor && r.version == item.version && r.channel == item.channel
        }) {
            *previous = item;
        } else {
            releases.push(item);
        }
    }
    Ok(releases)
}

fn index_scheme(url: &reqwest::Url) -> Result<&str> {
    match url.scheme() {
        "file" | "https" => Ok(url.scheme()),
        "http"
            if url.host_str().is_some_and(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
            }) =>
        {
            Ok(url.scheme())
        }
        _ => Err(JdkError::Invalid(
            "index URL must use HTTPS or file (HTTP is allowed only for loopback IPs)".into(),
        )),
    }
}

#[derive(Deserialize, Serialize)]
struct CachedShard {
    etag: Option<String>,
    releases: Vec<JdkRelease>,
}

// Sparse metadata must remain small even when a configured endpoint omits Content-Length.
const MAX_INDEX_BYTES: usize = 1024 * 1024;

fn remote(dirs: &JuxDirs, url: reqwest::Url, os: &str, arch: &str) -> Result<Vec<JdkRelease>> {
    use jux_base::Sha256Digest;

    index_scheme(&url)?;
    // Each URL has its own validator. Persist it with the matching data in one rename.
    let key = Sha256Digest::hash(url.as_str().as_bytes()).to_hex();
    let cache = dirs.jdk_index_cache_dir();
    let _guard = jux_cache::FileLockGuard::acquire(cache.join(format!("{key}.lock")))?;
    let path = cache.join(format!("{key}.json"));
    let previous: Option<CachedShard> = match fs::read(&path) {
        Ok(body) => serde_json::from_slice(&body).ok(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };
    let result = runtime()?.block_on(fetch_index(
        url,
        previous.as_ref().and_then(|s| s.etag.as_deref()),
        os,
        arch,
    ));
    match (result, previous) {
        (Ok(Some(next)), _) => {
            atomic_write(&path, &serde_json::to_vec(&next)?)?;
            Ok(next.releases)
        }
        (Ok(None), Some(previous)) => Ok(previous.releases),
        (Ok(None), None) => Err(JdkError::Invalid(
            "index returned 304 without cached metadata".into(),
        )),
        (Err(JdkError::Http(error)), Some(previous))
            if error.is_connect()
                || error.is_timeout()
                || error.status().is_some_and(|s| s.is_server_error()) =>
        {
            Ok(previous.releases)
        }
        (Err(err), _) => Err(err),
    }
}

fn redirect_allowed(previous: &reqwest::Url, next: &reqwest::Url) -> bool {
    if index_scheme(next).is_err() {
        return false;
    }
    match previous.scheme() {
        "https" => next.scheme() == "https",
        "http" => {
            next.scheme() == "https"
                || (next.scheme() == "http" && previous.origin() == next.origin())
        }
        _ => false,
    }
}

async fn fetch_index(
    url: reqwest::Url,
    etag: Option<&str>,
    os: &str,
    arch: &str,
) -> Result<Option<CachedShard>> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > 10 {
                return attempt.error("too many index redirects");
            }
            if attempt
                .previous()
                .last()
                .is_some_and(|previous| redirect_allowed(previous, attempt.url()))
            {
                attempt.follow()
            } else {
                attempt.error("index redirect rejected; use HTTPS or file")
            }
        }))
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut request = client.get(url);
    if let Some(etag) = etag {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let mut response = request.send().await?.error_for_status()?;
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|tag| tag.to_str().ok())
        .map(str::to_owned);
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MAX_INDEX_BYTES {
            return Err(JdkError::Invalid("JDK index exceeds 1 MiB".into()));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(CachedShard {
        etag,
        releases: parse(&body, os, arch)?,
    }))
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| JdkError::Invalid("invalid path".into()))?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    use jux_cache::JuxDirs;

    use super::{load, shard};

    #[test]
    fn index_transport_enforces_trust() {
        let url = |s| reqwest::Url::parse(s).expect("valid URL");
        for input in [
            "https://example.com/index.json",
            "file:///tmp/index.json",
            "http://127.0.0.1/index.json",
            "http://[::1]/index.json",
        ] {
            assert!(
                super::index_scheme(&url(input)).is_ok(),
                "accepted: {input}"
            );
        }
        for input in [
            "http://example.com/index.json",
            "http://localhost/index.json",
            "http://192.0.2.1/index.json",
            "ftp://example.com/index.json",
        ] {
            assert!(
                super::index_scheme(&url(input)).is_err(),
                "rejected: {input}"
            );
        }
        for (from, to, allowed) in [
            ("https://example.com", "https://other.example", true),
            ("https://example.com", "http://127.0.0.1", false),
            ("https://example.com", "http://example.com", false),
            ("http://127.0.0.1:1234", "http://127.0.0.1:1234/next", true),
            ("http://127.0.0.1:1234", "http://127.0.0.1:1235/next", false),
            ("http://127.0.0.1:1234", "http://[::1]:1234/next", false),
            ("http://127.0.0.1", "https://example.com", true),
            ("http://127.0.0.1", "file:///tmp/index.json", false),
        ] {
            assert_eq!(
                super::redirect_allowed(&url(from), &url(to)),
                allowed,
                "{from} -> {to}"
            );
        }

        let temp = tempfile::tempdir().expect("isolated directory");
        let dirs = JuxDirs::from_root(temp.path()).expect("isolated layout");
        let (os, arch, embedded) = shard().expect("native shard");
        assert!(super::remote(&dirs, url("http://example.com/index.json"), os, arch).is_err());
        assert!(
            !dirs.jdk_index_cache_dir().exists(),
            "rejected URL must not read or create cache"
        );
        let file = temp.path().join("index.json");
        std::fs::write(&file, embedded).expect("write local index");
        let file_url = reqwest::Url::from_file_path(&file).expect("local file URL");
        assert!(load(&dirs, Some(file_url.as_str())).is_ok());

        let target = TcpListener::bind("127.0.0.1:0").expect("redirect target");
        target.set_nonblocking(true).expect("nonblocking target");
        let target_addr = target.local_addr().expect("target address");
        let listener = TcpListener::bind("127.0.0.1:0").expect("index server");
        let origin = format!(
            "http://{}/index.json",
            listener.local_addr().expect("server address")
        );
        let body = embedded.to_owned();
        let server = thread::spawn(move || {
            for response in 0..4 {
                let (mut stream, _) = listener.accept().expect("index request");
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .expect("deadline");
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).expect("request header") == 0 || line == "\r\n" {
                        break;
                    }
                }
                match response {
                    0 => write!(stream, "HTTP/1.1 302 Found\r\nLocation: /final.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("relative redirect"),
                    1 => write!(stream, "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).expect("index response"),
                    2 => stream.write_all(b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n").expect("cached response"),
                    _ => write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/other.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("cross-origin redirect"),
                }
            }
        });
        assert!(
            load(&dirs, Some(&origin)).is_ok(),
            "same-origin redirect and 200"
        );
        assert!(load(&dirs, Some(&origin)).is_ok(), "304 cache");
        assert!(
            load(&dirs, Some(&origin)).is_err(),
            "redirect rejection must not fall back to cache"
        );
        server.join().expect("index server completed");
        assert_eq!(
            target
                .accept()
                .expect_err("must not follow redirect")
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn remote_shard_overrides_embedded_record_and_reuses_304_cache() {
        let temp = tempfile::tempdir().expect("test directories");
        let dirs = JuxDirs::from_root(temp.path()).expect("isolated directory layout");
        let (os, arch, embedded) = shard().expect("native shard");
        let embedded = super::parse(embedded.as_bytes(), os, arch).expect("valid embedded index");
        let mut changed = embedded.first().expect("nonempty baseline").clone();
        changed.url = "https://download.example/enterprise.tar.gz".into();
        let body = serde_json::json!({ "schema_version": 1, "releases": [&changed] }).to_string();
        let listener = TcpListener::bind("127.0.0.1:0").expect("local HTTP server");
        let origin = format!(
            "http://{}/index",
            listener.local_addr().expect("listener address")
        );
        let server = thread::spawn(move || {
            for expected in [false, true] {
                let (mut stream, _) = listener.accept().expect("incoming index request");
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .expect("set deadline");
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).expect("request line");
                assert_eq!(
                    line.trim_end(),
                    format!("GET /index/{os}-{arch}.json HTTP/1.1")
                );
                let mut conditional = false;
                loop {
                    line.clear();
                    let len = reader.read_line(&mut line).expect("request header");
                    if len == 0 || line == "\r\n" {
                        break;
                    }
                    conditional |= line
                        .trim_end()
                        .eq_ignore_ascii_case("if-none-match: \"enterprise-v1\"");
                }
                assert_eq!(conditional, expected);
                if expected {
                    stream
                        .write_all(b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n")
                        .expect("return 304");
                } else {
                    write!(stream, "HTTP/1.1 200 OK\r\nETag: \"enterprise-v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).expect("send overlay");
                }
            }
        });
        for _ in 0..2 {
            let merged = load(&dirs, Some(&origin)).expect("load overlay");
            assert_eq!(
                merged.len(),
                embedded.len(),
                "override replaces and does not duplicate a record"
            );
            assert!(merged.iter().any(|record| record.vendor == changed.vendor
                && record.version == changed.version
                && record.url == changed.url));
        }
        server.join().expect("local server completed");
    }
}
