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
///
/// Network geolocation is opt-in through `JUX_JDK_REGION_PROBE=network` so
/// default JDK operations never contact an external endpoint when local
/// signals are inconclusive.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemRegionDetector {
    network_probe: bool,
}

impl SystemRegionDetector {
    /// Builds the detector, honoring the explicit `JUX_JDK_REGION_PROBE` opt-in.
    ///
    /// # Errors
    /// Returns an error when `JUX_JDK_REGION_PROBE` has an unrecognized value.
    pub fn from_env() -> Result<Self> {
        let value = match std::env::var("JUX_JDK_REGION_PROBE") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(JdkError::Invalid(
                    "JUX_JDK_REGION_PROBE must be valid UTF-8".into(),
                ));
            }
        };
        Ok(Self {
            network_probe: region_probe_enabled(value.as_deref())?,
        })
    }
}

fn region_probe_enabled(value: Option<&str>) -> Result<bool> {
    let value = value.map(|value| value.trim().to_ascii_lowercase());
    match value.as_deref() {
        None | Some("" | "off" | "none" | "false" | "0") => Ok(false),
        Some("network") => Ok(true),
        Some(other) => Err(JdkError::Invalid(format!(
            "invalid JUX_JDK_REGION_PROBE value {other:?}; expected 'network' or 'off'"
        ))),
    }
}

fn local_mainland_china() -> bool {
    const ZONES: &[&str] = &[
        "Asia/Shanghai",
        "Asia/Chongqing",
        "Asia/Harbin",
        "Asia/Urumqi",
        "Asia/Chungking",
        "Asia/PRC",
    ];
    let detected = ["TZ", "LC_ALL", "LC_TIME", "LANG"].into_iter().any(|key| {
        std::env::var(key).is_ok_and(|value| {
            value.starts_with("zh_CN") || ZONES.iter().any(|zone| value.contains(zone))
        })
    }) || fs::read_link("/etc/localtime").is_ok_and(|path| {
        let path = path.to_string_lossy();
        ZONES.iter().any(|zone| path.ends_with(zone))
    });
    #[cfg(windows)]
    let detected = detected
        || std::process::Command::new("tzutil")
            .arg("/g")
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("China Standard Time"));
    detected
}

impl RegionDetector for SystemRegionDetector {
    fn mainland_china(&self) -> bool {
        local_mainland_china() || (self.network_probe && probe_region())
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
    validate_releases(&index.releases, os, arch)?;
    Ok(index.releases)
}

fn validate_releases(releases: &[JdkRelease], os: &str, arch: &str) -> Result<()> {
    for r in releases {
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
        validate_download_url(&r.url)?;
    }
    Ok(())
}

pub(crate) fn validate_download_url(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw)
        .map_err(|error| JdkError::Invalid(format!("invalid JDK download URL: {error}")))?;
    let loopback_http = url.scheme() == "http"
        && url.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        });
    if url.scheme() != "https" && !loopback_http {
        return Err(JdkError::Invalid(
            "JDK download URL must use HTTPS or loopback HTTP".into(),
        ));
    }
    Ok(url)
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
            let bytes =
                fs::read(&path).map_err(|error| crate::io_error("cannot read", &path, error))?;
            parse(&bytes, os, arch)?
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
// Allow room for the cache envelope and HTTP validator beyond the response limit.
const MAX_CACHE_BYTES: usize = 2 * MAX_INDEX_BYTES;

fn read_cached_shard(path: &Path, os: &str, arch: &str) -> Result<Option<CachedShard>> {
    use std::io::Read;

    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(crate::io_error("cannot read", path, err)),
    };
    let mut body = Vec::new();
    file.take((MAX_CACHE_BYTES + 1) as u64)
        .read_to_end(&mut body)
        .map_err(|err| crate::io_error("cannot read", path, err))?;
    if body.len() > MAX_CACHE_BYTES {
        return Ok(None);
    }
    let Ok(cached) = serde_json::from_slice::<CachedShard>(&body) else {
        return Ok(None);
    };
    if validate_releases(&cached.releases, os, arch).is_err()
        || cached
            .etag
            .as_deref()
            .is_some_and(|etag| reqwest::header::HeaderValue::from_str(etag).is_err())
    {
        return Ok(None);
    }
    Ok(Some(cached))
}

fn persist_shard(path: &Path, shard: CachedShard) -> Result<Vec<JdkRelease>> {
    let body = serde_json::to_vec(&shard)?;
    if body.len() <= MAX_CACHE_BYTES {
        atomic_write(path, &body)?;
    }
    Ok(shard.releases)
}

fn remote(dirs: &JuxDirs, url: reqwest::Url, os: &str, arch: &str) -> Result<Vec<JdkRelease>> {
    use jux_base::Sha256Digest;

    index_scheme(&url)?;
    // Each URL has its own validator. Persist it with the matching data in one rename.
    let key = Sha256Digest::hash(url.as_str().as_bytes()).to_hex();
    let cache = dirs.jdk_index_cache_dir();
    let _guard = jux_cache::FileLockGuard::acquire(cache.join(format!("{key}.lock")))?;
    let path = cache.join(format!("{key}.json"));
    let previous = read_cached_shard(&path, os, arch)?;
    let result = runtime()?.block_on(fetch_index(
        url,
        previous.as_ref().and_then(|s| s.etag.as_deref()),
        os,
        arch,
    ));
    match (result, previous) {
        (Ok(Some(next)), _) => persist_shard(&path, next),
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

pub(crate) fn redirect_allowed(previous: &reqwest::Url, next: &reqwest::Url) -> bool {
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
    fn region_probe_is_explicit_opt_in() {
        assert!(
            !super::SystemRegionDetector::default().network_probe,
            "default detector must not perform network geolocation"
        );
        for disabled in [
            None,
            Some(""),
            Some("off"),
            Some("none"),
            Some("0"),
            Some("FALSE"),
        ] {
            assert!(
                !super::region_probe_enabled(disabled).expect("disabled value"),
                "{disabled:?}"
            );
        }
        for enabled in [Some("network"), Some(" NETWORK ")] {
            assert!(
                super::region_probe_enabled(enabled).expect("enabled value"),
                "{enabled:?}"
            );
        }
        assert!(matches!(
            super::region_probe_enabled(Some("ipapi")),
            Err(crate::JdkError::Invalid(_))
        ));
    }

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
    fn download_urls_require_https_or_loopback_http() {
        for input in [
            "https://example.com/jdk.tar.gz",
            "http://127.0.0.1:8080/x",
            "http://[::1]:8080/x",
        ] {
            assert!(
                super::validate_download_url(input).is_ok(),
                "accepted: {input}"
            );
        }
        for input in [
            "http://example.com/x",
            "ftp://example.com/x",
            "file:///tmp/x",
        ] {
            assert!(
                matches!(
                    super::validate_download_url(input),
                    Err(crate::JdkError::Invalid(_))
                ),
                "rejected: {input}"
            );
        }
        let (os, arch, _) = shard().expect("native shard");
        let body = serde_json::json!({
            "schema_version": 1,
            "releases": [{
                "vendor": "temurin",
                "version": "21.0.1",
                "channel": "ga",
                "os": os,
                "arch": arch,
                "url": "http://example.com/x",
                "sha256": "0".repeat(64),
            }],
        });
        let result = super::parse(&serde_json::to_vec(&body).expect("encode index"), os, arch);
        assert!(
            matches!(result, Err(crate::JdkError::Invalid(_))),
            "remote plain HTTP release must be rejected"
        );
        assert_eq!(
            super::validate_download_url("https://example.com/jdk.tar.gz")
                .expect("valid URL")
                .as_str(),
            "https://example.com/jdk.tar.gz"
        );
    }

    #[test]
    fn cached_shard_rejects_invalid_records() {
        let (os, arch, embedded) = shard().expect("native shard");
        let releases = super::parse(embedded.as_bytes(), os, arch).expect("valid index");
        let body = serde_json::json!({ "schema_version": 1, "releases": releases }).to_string();
        for case in [
            "os",
            "arch",
            "channel",
            "short sha",
            "bad sha",
            "vendor",
            "version",
            "json",
            "oversize",
            "etag",
            "valid",
            "limit",
        ] {
            for status in [200, 304, 503] {
                let temp = tempfile::tempdir().expect("test directory");
                let dirs = JuxDirs::from_root(temp.path()).expect("isolated directory layout");
                let listener = TcpListener::bind("127.0.0.1:0").expect("local HTTP server");
                let url = reqwest::Url::parse(&format!(
                    "http://{}/index.json",
                    listener.local_addr().expect("address")
                ))
                .expect("URL");
                let response_body = body.clone();
                let valid = case == "valid" || case == "limit";
                let server = thread::spawn(move || {
                    for (response_status, conditional) in [(200, false), (status, valid)] {
                        let (mut stream, _) = listener.accept().expect("request");
                        stream
                            .set_read_timeout(Some(Duration::from_secs(3)))
                            .expect("deadline");
                        let mut reader = BufReader::new(&mut stream);
                        let mut has_validator = false;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).expect("header") == 0 || line == "\r\n" {
                                break;
                            }
                            has_validator |=
                                line.to_ascii_lowercase().starts_with("if-none-match:");
                        }
                        assert_eq!(has_validator, conditional, "case {case}, status {status}");
                        if response_status == 200 {
                            write!(stream, "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}", response_body.len()).expect("response");
                        } else {
                            write!(stream, "HTTP/1.1 {response_status} Response\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("response");
                        }
                    }
                });
                super::remote(&dirs, url.clone(), os, arch).expect("initial response");
                let key = jux_base::Sha256Digest::hash(url.as_str().as_bytes()).to_hex();
                let path = dirs.jdk_index_cache_dir().join(format!("{key}.json"));
                let mut cached: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&path).expect("cache")).expect("JSON");
                match case {
                    "os" | "arch" | "channel" => cached["releases"][0][case] = "invalid".into(),
                    "short sha" => cached["releases"][0]["sha256"] = "a".into(),
                    "bad sha" => cached["releases"][0]["sha256"] = "z".repeat(64).into(),
                    "vendor" | "version" => cached["releases"][0][case] = "".into(),
                    "etag" => cached["etag"] = "bad\nheader".into(),
                    _ => {}
                }
                let mut bytes = serde_json::to_vec(&cached).expect("serialize");
                match case {
                    "json" => bytes = b"{".to_vec(),
                    "oversize" => bytes.resize(super::MAX_CACHE_BYTES + 1, b' '),
                    "limit" => bytes.resize(super::MAX_CACHE_BYTES, b' '),
                    _ => {}
                }
                std::fs::write(&path, bytes).expect("tamper cache");
                let result = super::remote(&dirs, url, os, arch);
                assert_eq!(
                    result.is_ok(),
                    status == 200 || valid,
                    "case {case}, status {status}"
                );
                server.join().expect("server");
            }
        }
    }

    #[test]
    fn oversized_shard_is_returned_without_persisting() {
        let (os, arch, embedded) = shard().expect("native shard");
        let releases = super::parse(embedded.as_bytes(), os, arch).expect("valid index");
        // The response limit prevents this fixture from arriving over HTTP, so exercise
        // the same persistence boundary used after a successful fetch.
        let mut record = releases.first().expect("baseline release").clone();
        record.vendor = "v".repeat(super::MAX_CACHE_BYTES);
        let network_body = serde_json::json!({ "schema_version": 1, "releases": [&record] });
        let valid_releases = super::parse(
            &serde_json::to_vec(&network_body).expect("encode index"),
            os,
            arch,
        )
        .expect("valid release fields");
        let temp = tempfile::tempdir().expect("test directory");
        let path = temp.path().join("cache.json");
        for existing in [false, true] {
            if existing {
                std::fs::write(&path, b"previous cache").expect("existing cache");
            }
            let shard = super::CachedShard {
                etag: None,
                releases: valid_releases.clone(),
            };
            assert!(
                serde_json::to_vec(&shard).expect("encode cache").len() > super::MAX_CACHE_BYTES
            );
            let returned = super::persist_shard(&path, shard).expect("return oversized shard");
            assert_eq!(returned[0].vendor, record.vendor);
            if existing {
                assert_eq!(
                    std::fs::read(&path).expect("cache remains"),
                    b"previous cache"
                );
            } else {
                assert!(!path.exists(), "oversized cache must not be created");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn cache_permission_errors_are_not_misses() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("test directory");
        let dirs = JuxDirs::from_root(temp.path()).expect("isolated directory layout");
        let url = reqwest::Url::parse("http://127.0.0.1:1/index.json").expect("URL");
        let key = jux_base::Sha256Digest::hash(url.as_str().as_bytes()).to_hex();
        let path = dirs.jdk_index_cache_dir().join(format!("{key}.json"));
        std::fs::create_dir_all(dirs.jdk_index_cache_dir()).expect("cache directory");
        std::fs::write(&path, b"{}").expect("cache file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))
            .expect("restrict cache");
        let (os, arch, _) = shard().expect("native shard");
        let result = super::remote(&dirs, url, os, arch);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("restore permissions");
        assert!(
            matches!(result, Err(crate::JdkError::Io(err)) if err.kind() == std::io::ErrorKind::PermissionDenied)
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
