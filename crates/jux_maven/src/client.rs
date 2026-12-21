use crate::{
    ArtifactCoord, GradleModule, GroupArtifact, MavenError, RawPom, Settings, pom::parse_xml,
};
use jux_base::{Digest, Sha256Digest};
use jux_cache::{
    CasStore,
    rkyv_cache::{self, CacheNamespace},
};
use jux_manifest::{repository_transport_allowed, validate_repository_url};
use sha1::Digest as _;
use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Mutex, OnceLock},
    time::Duration,
};

/// TCP/TLS handshake limit for repository HTTP connections, matching `jux_jdk`.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Idle time between received response chunks before a stalled socket is aborted.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Environment flag overriding legacy SHA-1 sidecar verification (`0` disables it).
const ALLOW_SHA1_ENV: &str = "JUX_MAVEN_ALLOW_SHA1";
/// Hard ceiling for in-memory metadata responses (POM, `.module`, metadata XML, checksums).
const MAX_METADATA_BYTES: usize = 32 * 1024 * 1024;
/// Hard ceiling for a single artifact download streamed to disk.
const MAX_ARTIFACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// A Maven repository endpoint.
#[derive(Debug, Clone, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Repository {
    /// Repository identifier used for credential lookup.
    pub id: String,
    /// Base URL; credentials must not appear in this value.
    pub url: String,
    /// Whether release artifacts are enabled.
    pub releases: bool,
    /// Whether snapshot artifacts are enabled.
    pub snapshots: bool,
}
/// Extension and classifier identifying an artifact file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactFileSpec {
    /// File extension without the leading dot.
    pub extension: String,
    /// Optional classifier.
    pub classifier: Option<String>,
}
impl Default for ArtifactFileSpec {
    fn default() -> Self {
        Self {
            extension: "jar".into(),
            classifier: None,
        }
    }
}
/// A verified artifact stored in the content-addressed cache.
#[derive(Debug, Clone)]
pub struct Artifact {
    /// Local verified content path.
    pub path: PathBuf,
    /// SHA-256 of the bytes.
    pub sha256: Sha256Digest,
    /// Artifact size in bytes.
    pub size: u64,
    /// Repository source URL.
    pub repository: String,
    /// Repository identifier used to locate credentials.
    pub repository_id: String,
    /// Original Maven filename for Java module name derivation.
    pub logical_filename: String,
}
type DownloadWithChecksum = (fs::File, Option<Vec<u8>>);
enum LocalChecksum {
    Sha256(Vec<u8>),
    Sha1(Vec<u8>),
}
fn read_local_checksum(local: &Path, allow_sha1: bool) -> Option<LocalChecksum> {
    if let Ok(sum) = fs::read(format!("{}.sha256", local.display())) {
        return Some(LocalChecksum::Sha256(sum));
    }
    if allow_sha1 && let Ok(sum) = fs::read(format!("{}.sha1", local.display())) {
        return Some(LocalChecksum::Sha1(sum));
    }
    None
}

struct Network {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
    permits: tokio::sync::Semaphore,
}
impl Network {
    async fn response(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<Option<(tokio::sync::SemaphorePermit<'_>, reqwest::Response)>, MavenError> {
        let permit = self
            .permits
            .acquire()
            .await
            .map_err(|e| MavenError::Invalid(e.to_string()))?;
        let response = request.send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some((permit, response.error_for_status()?)))
    }

    async fn bytes(&self, request: reqwest::RequestBuilder) -> Result<Option<Vec<u8>>, MavenError> {
        let Some((_permit, mut response)) = self.response(request).await? else {
            return Ok(None);
        };
        if response
            .content_length()
            .is_some_and(|length| length > MAX_METADATA_BYTES as u64)
        {
            return Err(MavenError::Invalid(
                "metadata response exceeds size limit".into(),
            ));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if chunk.len() > MAX_METADATA_BYTES - body.len() {
                return Err(MavenError::Invalid(
                    "metadata response exceeds size limit".into(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Some(body))
    }

    async fn file(&self, request: reqwest::RequestBuilder) -> Result<Option<fs::File>, MavenError> {
        let Some((_permit, mut response)) = self.response(request).await? else {
            return Ok(None);
        };
        if response
            .content_length()
            .is_some_and(|length| length > MAX_ARTIFACT_BYTES)
        {
            return Err(MavenError::Invalid("artifact exceeds size limit".into()));
        }
        let mut file = tempfile::tempfile()?;
        let mut written = 0_u64;
        while let Some(chunk) = response.chunk().await? {
            let chunk_len = chunk.len() as u64;
            if chunk_len > MAX_ARTIFACT_BYTES - written {
                return Err(MavenError::Invalid("artifact exceeds size limit".into()));
            }
            file.write_all(&chunk)?;
            written += chunk_len;
        }
        file.seek(SeekFrom::Start(0))?;
        Ok(Some(file))
    }
}

/// Repository client with lazy network initialization and verified local storage.
pub struct RepositoryClient {
    repos: Vec<Repository>,
    cache: PathBuf,
    settings: Settings,
    offline: bool,
    read_timeout: Duration,
    network: OnceLock<Network>,
    refreshed: Mutex<HashSet<(String, [u8; 8])>>,
    allow_sha1: bool,
}
impl std::fmt::Debug for RepositoryClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepositoryClient")
            .field("repos", &self.repos)
            .field("cache", &self.cache)
            .field("offline", &self.offline)
            .finish_non_exhaustive()
    }
}
fn repository_url(repo: &Repository, path: &str) -> Result<reqwest::Url, MavenError> {
    let base = reqwest::Url::parse(&format!("{}/", repo.url.trim_end_matches('/')))
        .map_err(|error| MavenError::Invalid(error.to_string()))?;
    let url = base
        .join(path)
        .map_err(|error| MavenError::Invalid(error.to_string()))?;
    if !safe_url(&url) {
        return Err(MavenError::Invalid("unsafe artifact URL".into()));
    }
    Ok(url)
}

fn safe_url(url: &reqwest::Url) -> bool {
    repository_transport_allowed(url.scheme(), url.host_str())
        && url.username().is_empty()
        && url.password().is_none()
}
fn origin_key(url: &reqwest::Url) -> (String, Option<u16>) {
    (
        format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default()),
        url.port_or_known_default(),
    )
}
fn normalized_repository_url(raw: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw).ok()?;
    if !safe_url(&parsed) {
        return None;
    }
    Some(parsed.as_str().trim_end_matches('/').to_owned())
}
fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}
fn checksum(b: &[u8]) -> Result<&str, MavenError> {
    std::str::from_utf8(b)
        .map_err(|e| MavenError::Invalid(e.to_string()))?
        .split_whitespace()
        .next()
        .ok_or_else(|| MavenError::Invalid("empty checksum".into()))
}
fn verify_sha1(
    file: &mut fs::File,
    sum: &[u8],
    coordinate: &ArtifactCoord,
) -> Result<(), MavenError> {
    let mut hash = sha1::Sha1::new();
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    file.seek(SeekFrom::Start(0))?;
    let actual = format!("{:x}", hash.finalize());
    if !actual.eq_ignore_ascii_case(checksum(sum)?) {
        return Err(MavenError::Invalid(format!(
            "SHA-1 mismatch for {coordinate}"
        )));
    }
    Ok(())
}
fn coordinate_path(c: &ArtifactCoord) -> Result<String, MavenError> {
    if !c.group.split('.').all(valid_segment)
        || !valid_segment(&c.artifact)
        || !valid_segment(&c.version)
    {
        return Err(MavenError::Invalid(format!("unsafe coordinate {c}")));
    }
    Ok(format!(
        "{}/{}/{}",
        c.group.replace('.', "/"),
        c.artifact,
        c.version
    ))
}
fn filename(c: &ArtifactCoord, s: &ArtifactFileSpec) -> Result<String, MavenError> {
    if !valid_segment(&s.extension) || s.classifier.as_deref().is_some_and(|v| !valid_segment(v)) {
        return Err(MavenError::Invalid("unsafe artifact file spec".into()));
    }
    Ok(format!(
        "{}-{}{}.{}",
        c.artifact,
        c.version,
        s.classifier
            .as_ref()
            .map(|v| format!("-{v}"))
            .unwrap_or_default(),
        s.extension
    ))
}
impl RepositoryClient {
    /// Constructs a client; no network connection or runtime is created yet.
    ///
    /// # Errors
    /// Returns an error for unsafe repository URLs or unreadable settings.
    pub fn new(mut repositories: Vec<Repository>, cache_dir: PathBuf) -> Result<Self, MavenError> {
        let home =
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
        let settings_path = home.as_ref().map(|h| h.join(".m2/settings.xml"));
        let mut settings = if let Some(path) = settings_path.filter(|p| p.exists()) {
            Settings::load(&path)?
        } else {
            Settings::default()
        };
        let config = std::env::var_os("JUX_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                jux_cache::JuxDirs::discover()
                    .ok()
                    .map(|dirs| dirs.config_home().to_path_buf())
            });
        if let Some(path) = config
            .map(|p| p.join("credentials.toml"))
            .filter(|p| p.exists())
        {
            settings.load_credentials(&path)?;
        }
        if settings.local_repository.is_none() {
            settings.local_repository = home.map(|h| h.join(".m2/repository"));
        }
        settings.validate_repository_ids(repositories.iter().map(|repo| repo.id.as_str()))?;
        for repo in &mut repositories {
            if let Some(m) = settings
                .mirrors
                .iter()
                .find(|m| m.matches(&repo.id, &repo.url))
            {
                repo.id = m.id.clone();
                repo.url = m.url.clone();
            }
            if let Err(error) = validate_repository_url(&repo.url) {
                return Err(MavenError::Invalid(format!(
                    "repository {:?}: {error}",
                    repo.id
                )));
            }
        }
        settings.validate_repository_ids(repositories.iter().map(|repo| repo.id.as_str()))?;
        Ok(Self {
            repos: repositories,
            cache: cache_dir,
            settings,
            offline: false,
            read_timeout: READ_TIMEOUT,
            network: OnceLock::new(),
            refreshed: Mutex::new(HashSet::new()),
            allow_sha1: std::env::var_os(ALLOW_SHA1_ENV)
                .is_none_or(|value| value != std::ffi::OsStr::new("0")),
        })
    }
    /// Returns true when `(repository_id, source)` names a repository this
    /// client was configured with, after setting mirrors have been applied.
    #[must_use]
    pub fn is_trusted_source(&self, repository_id: Option<&str>, source: &str) -> bool {
        let Some(source) = normalized_repository_url(source) else {
            return false;
        };
        self.repos.iter().any(|repo| {
            repository_id.is_none_or(|id| repo.id == id)
                && normalized_repository_url(&repo.url).as_deref() == Some(source.as_str())
        })
    }
    /// Enables legacy SHA-1 sidecar verification when a repository publishes no SHA-256.
    ///
    /// Enabled by default to interoperate with repositories that only publish `.sha1`;
    /// prefer `.sha256` when available. Setting `JUX_MAVEN_ALLOW_SHA1=0` disables legacy
    /// SHA-1 verification, while this method explicitly enables it.
    #[must_use]
    pub fn allow_legacy_sha1(mut self) -> Self {
        self.allow_sha1 = true;
        self
    }
    /// Disables all remote requests while retaining verified local cache access.
    #[must_use]
    pub fn offline(mut self) -> Self {
        self.offline = true;
        self
    }
    /// Overrides the idle HTTP read timeout, primarily for tests.
    ///
    /// Has no effect once the network client has been initialized.
    #[doc(hidden)]
    #[must_use]
    pub fn with_read_timeout(mut self, timeout: Duration) -> Self {
        self.read_timeout = timeout;
        self
    }
    fn network(&self) -> Result<&Network, MavenError> {
        if let Some(n) = self.network.get() {
            return Ok(n);
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut credential_origins = HashSet::new();
        for repo in &self.repos {
            if self.settings.try_credentials(&repo.id)?.is_some()
                && let Ok(url) = reqwest::Url::parse(&repo.url)
            {
                credential_origins.insert(origin_key(&url));
            }
        }
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(self.read_timeout)
            .redirect(reqwest::redirect::Policy::custom(move |a| {
                // Credentialed repositories must not cross origins on redirect.
                if a.previous().len() >= 10
                    || !safe_url(a.url())
                    || a.previous()
                        .last()
                        .is_some_and(|p| p.scheme() == "https" && a.url().scheme() != "https")
                    || a.previous().last().is_some_and(|previous| {
                        credential_origins.contains(&origin_key(previous))
                            && origin_key(a.url()) != origin_key(previous)
                    })
                {
                    a.error("unsafe redirect")
                } else {
                    a.follow()
                }
            }))
            .build()?;
        let _ = self.network.set(Network {
            runtime,
            client,
            permits: tokio::sync::Semaphore::new(32),
        });
        self.network
            .get()
            .ok_or_else(|| MavenError::Invalid("network initialization failed".into()))
    }
    fn read_url(&self, repo: &Repository, path: &str) -> Result<Option<Vec<u8>>, MavenError> {
        let url = repository_url(repo, path)?;
        if url.scheme() == "file" {
            let p = url
                .to_file_path()
                .map_err(|()| MavenError::Invalid("invalid file URL".into()))?;
            match fs::metadata(&p) {
                Ok(metadata) if metadata.len() > MAX_METADATA_BYTES as u64 => {
                    return Err(MavenError::Invalid(
                        "metadata response exceeds size limit".into(),
                    ));
                }
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
            return match fs::read(p) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            };
        }
        if self.offline {
            return Ok(None);
        }
        let network = self.network()?;
        network
            .runtime
            .block_on(network.bytes(self.get(network, repo, url)?))
    }
    fn download(&self, repo: &Repository, path: &str) -> Result<Option<fs::File>, MavenError> {
        let url = repository_url(repo, path)?;
        self.download_url(repo, url)
    }

    fn download_url(
        &self,
        repo: &Repository,
        url: reqwest::Url,
    ) -> Result<Option<fs::File>, MavenError> {
        if url.scheme() == "file" {
            let path = url
                .to_file_path()
                .map_err(|()| MavenError::Invalid("invalid file URL".into()))?;
            return match fs::File::open(path) {
                Ok(file) => Ok(Some(file)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            };
        }
        if self.offline {
            return Ok(None);
        }
        let network = self.network()?;
        network
            .runtime
            .block_on(network.file(self.get(network, repo, url)?))
    }

    fn get(
        &self,
        network: &Network,
        repo: &Repository,
        url: reqwest::Url,
    ) -> Result<reqwest::RequestBuilder, MavenError> {
        let request = network.client.get(url);
        let Some(credentials) = self.settings.try_credentials(&repo.id)? else {
            return Ok(request);
        };
        Ok(if let Some(token) = credentials.token {
            request.bearer_auth(token)
        } else if let Some(user) = credentials.username {
            request.basic_auth(user, credentials.password)
        } else {
            request
        })
    }

    fn download_with_sha256(
        &self,
        repo: &Repository,
        path: &str,
    ) -> Result<Option<DownloadWithChecksum>, MavenError> {
        let url = repository_url(repo, path)?;
        let checksum = format!("{path}.sha256");
        if url.scheme() == "file" || self.offline {
            return match self.download_url(repo, url)? {
                Some(file) => Ok(Some((file, self.read_url(repo, &checksum)?))),
                None => Ok(None),
            };
        }
        let network = self.network()?;
        let download = self.get(network, repo, url)?;
        let sha256 = self.get(network, repo, repository_url(repo, &checksum)?)?;
        let (file, bytes) = network
            .runtime
            .block_on(async { tokio::join!(network.file(download), network.bytes(sha256)) });
        match file? {
            Some(file) => Ok(Some((file, bytes?))),
            None => Ok(None),
        }
    }
    fn cache_path(&self, path: &str) -> PathBuf {
        let digest = Digest::hash(path.as_bytes());
        self.cache.join("metadata").join(format!("{digest}.rkyv"))
    }
    fn metadata(&self, path: &str, snapshot: bool) -> Result<Option<Vec<u8>>, MavenError> {
        self.metadata_with(
            path,
            snapshot,
            *b"maven001",
            rkyv::from_bytes::<Vec<u8>, rkyv::rancor::Error>,
            rkyv::to_bytes,
            |bytes| {
                if path.ends_with("/maven-metadata.xml") {
                    let xml = std::str::from_utf8(&bytes)
                        .map_err(|e| MavenError::Invalid(e.to_string()))?;
                    let root = parse_xml(xml)?;
                    if root.children.len() != 1
                        || root.child("metadata").is_none()
                        || !root.text.trim().is_empty()
                    {
                        return Err(MavenError::Invalid("invalid Maven metadata root".into()));
                    }
                } else if snapshot && path.ends_with(".module") {
                    GradleModule::parse(&bytes)?;
                }
                Ok(bytes)
            },
        )
    }

    fn metadata_with<T>(
        &self,
        path: &str,
        snapshot: bool,
        schema: [u8; 8],
        decode: impl Fn(&[u8]) -> Result<T, rkyv::rancor::Error>,
        encode: impl Fn(&T) -> Result<rkyv::util::AlignedVec, rkyv::rancor::Error>,
        parse: impl Fn(Vec<u8>) -> Result<T, MavenError>,
    ) -> Result<Option<T>, MavenError> {
        let mutable = path.ends_with("/maven-metadata.xml")
            || (snapshot
                && matches!(
                    Path::new(path).extension().and_then(|s| s.to_str()),
                    Some("pom" | "module")
                ));
        for repo in &self.repos {
            if (snapshot && !repo.snapshots) || (!snapshot && !repo.releases) {
                continue;
            }
            let cache_key = format!("{}:{path}", repo.url);
            let cache_path = self.cache_path(&cache_key);
            let ns = CacheNamespace::new(schema, Digest::hash(cache_key.as_bytes()));
            let refreshed_key = (cache_key, schema);
            if (!mutable
                || self.offline
                || self
                    .refreshed
                    .lock()
                    .expect("refresh lock poisoned")
                    .contains(&refreshed_key))
                && let Some(parsed) = rkyv_cache::read(&cache_path, ns, &decode)?
            {
                return Ok(Some(parsed));
            }
            if !mutable
                && let Some(local) = self
                    .settings
                    .local_repository
                    .as_ref()
                    .map(|p| p.join(path))
                    .filter(|p| p.is_file())
            {
                return parse(fs::read(local)?).map(Some);
            }
            if (!mutable || !self.offline)
                && let Some(bytes) = self.read_url(repo, path)?
            {
                let parsed = parse(bytes)?;
                let encoded = encode(&parsed).map_err(|e| MavenError::Invalid(e.to_string()))?;
                rkyv_cache::write(&cache_path, ns, &encoded)?;
                if mutable {
                    self.refreshed
                        .lock()
                        .expect("refresh lock poisoned")
                        .insert(refreshed_key);
                }
                return Ok(Some(parsed));
            }
        }
        if mutable
            && let Some(local) = self
                .settings
                .local_repository
                .as_ref()
                .map(|p| p.join(path))
                .filter(|p| p.is_file())
        {
            return parse(fs::read(local)?).map(Some);
        }
        Ok(None)
    }
    fn resolved_filename(
        &self,
        c: &ArtifactCoord,
        s: &ArtifactFileSpec,
    ) -> Result<String, MavenError> {
        let fallback = filename(c, s)?;
        if !c.version.ends_with("-SNAPSHOT") {
            return Ok(fallback);
        }
        let metadata_path = format!("{}/maven-metadata.xml", coordinate_path(c)?);
        let Some(bytes) = self.metadata(&metadata_path, true)? else {
            return Ok(fallback);
        };
        let xml = std::str::from_utf8(&bytes).map_err(|e| MavenError::Invalid(e.to_string()))?;
        let root = parse_xml(xml)?;
        let versioning = root.child("metadata").and_then(|n| n.child("versioning"));
        let resolved = versioning
            .and_then(|n| n.child("snapshotVersions"))
            .and_then(|v| {
                v.children
                    .iter()
                    .find(|entry| {
                        entry.name == "snapshotVersion"
                            && entry.value("extension") == Some(s.extension.as_str())
                            && entry.value("classifier").filter(|v| !v.is_empty())
                                == s.classifier.as_deref()
                    })
                    .and_then(|entry| entry.value("value"))
            })
            .map(str::to_owned)
            .or_else(|| {
                let snap = versioning?.child("snapshot")?;
                Some(format!(
                    "{}-{}-{}",
                    c.version.strip_suffix("-SNAPSHOT")?,
                    snap.value("timestamp")?,
                    snap.value("buildNumber")?
                ))
            });
        if let Some(version) = resolved {
            if !valid_segment(&version) {
                return Err(MavenError::Invalid("unsafe snapshot version".into()));
            }
            Ok(format!(
                "{}-{version}{}.{}",
                c.artifact,
                s.classifier
                    .as_ref()
                    .map(|v| format!("-{v}"))
                    .unwrap_or_default(),
                s.extension
            ))
        } else {
            Ok(fallback)
        }
    }
    /// Fetches and parses a POM.
    ///
    /// # Errors
    /// Returns missing metadata, malformed POM, or repository errors.
    pub fn pom(&self, c: &ArtifactCoord) -> Result<RawPom, MavenError> {
        let path = format!(
            "{}/{}",
            coordinate_path(c)?,
            self.resolved_filename(
                c,
                &ArtifactFileSpec {
                    extension: "pom".into(),
                    classifier: None
                }
            )?
        );
        self.metadata_with(
            &path,
            c.version.ends_with("-SNAPSHOT"),
            *b"mavenp02",
            rkyv::from_bytes::<RawPom, rkyv::rancor::Error>,
            rkyv::to_bytes,
            |bytes| {
                let xml =
                    std::str::from_utf8(&bytes).map_err(|e| MavenError::Invalid(e.to_string()))?;
                RawPom::parse(xml)
            },
        )?
        .ok_or_else(|| MavenError::Invalid(format!("POM not found: {c}")))
    }
    /// Returns the release version advertised by Maven metadata, if present.
    ///
    /// # Errors
    /// Returns missing, malformed, or unreadable metadata errors.
    pub fn latest_release(&self, ga: &GroupArtifact) -> Result<Option<String>, MavenError> {
        if !ga.group.split('.').all(valid_segment) || !valid_segment(&ga.artifact) {
            return Err(MavenError::Invalid(format!("unsafe coordinate {ga}")));
        }
        let path = format!(
            "{}/{}/maven-metadata.xml",
            ga.group.replace('.', "/"),
            ga.artifact
        );
        let bytes = self
            .metadata(&path, false)?
            .ok_or_else(|| MavenError::Invalid(format!("version metadata not found: {ga}")))?;
        let xml = std::str::from_utf8(&bytes).map_err(|e| MavenError::Invalid(e.to_string()))?;
        let root = parse_xml(xml)?;
        Ok(root
            .child("metadata")
            .and_then(|n| n.child("versioning"))
            .and_then(|n| n.value("release"))
            .filter(|release| !release.is_empty())
            .map(str::to_owned))
    }
    /// Lists published versions from Maven metadata.
    ///
    /// File repositories without metadata fall back to listing version directories.
    ///
    /// # Errors
    /// Returns missing, malformed, or unreadable metadata errors.
    pub fn versions(&self, ga: &GroupArtifact) -> Result<Vec<String>, MavenError> {
        if !ga.group.split('.').all(valid_segment) || !valid_segment(&ga.artifact) {
            return Err(MavenError::Invalid(format!("unsafe coordinate {ga}")));
        }
        let path = format!(
            "{}/{}/maven-metadata.xml",
            ga.group.replace('.', "/"),
            ga.artifact
        );
        let Some(bytes) = self.metadata(&path, false)? else {
            return self.file_versions(ga);
        };
        let xml = std::str::from_utf8(&bytes).map_err(|e| MavenError::Invalid(e.to_string()))?;
        let root = parse_xml(xml)?;
        let vs = root
            .child("metadata")
            .and_then(|n| n.child("versioning"))
            .and_then(|n| n.child("versions"));
        Ok(vs
            .into_iter()
            .flat_map(|v| {
                v.children
                    .iter()
                    .filter(|n| n.name == "version")
                    .map(|n| n.text.trim().to_owned())
            })
            .collect())
    }
    fn file_versions(&self, ga: &GroupArtifact) -> Result<Vec<String>, MavenError> {
        let relative = format!("{}/{}", ga.group.replace('.', "/"), ga.artifact);
        for repo in &self.repos {
            if !repo.releases {
                continue;
            }
            let url = repository_url(repo, "")?;
            let Ok(base) = url.to_file_path() else {
                continue;
            };
            let Ok(entries) = fs::read_dir(base.join(&relative)) else {
                continue;
            };
            let mut versions = Vec::new();
            for entry in entries {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if valid_segment(&name) {
                    versions.push(name);
                }
            }
            if !versions.is_empty() {
                versions.sort();
                return Ok(versions);
            }
        }
        Err(MavenError::Invalid(format!(
            "version metadata not found: {ga}"
        )))
    }
    /// Fetches Gradle module metadata only when explicitly requested.
    ///
    /// # Errors
    /// Returns malformed metadata or repository errors.
    pub fn gradle_module(&self, c: &ArtifactCoord) -> Result<Option<GradleModule>, MavenError> {
        self.gradle_module_inner(c, &mut std::collections::HashSet::new())
    }
    fn gradle_module_inner(
        &self,
        c: &ArtifactCoord,
        seen: &mut std::collections::HashSet<ArtifactCoord>,
    ) -> Result<Option<GradleModule>, MavenError> {
        if !seen.insert(c.clone()) {
            return Err(MavenError::Invalid(format!(
                "cyclic Gradle metadata redirect: {c}"
            )));
        }
        let path = format!(
            "{}/{}",
            coordinate_path(c)?,
            self.resolved_filename(
                c,
                &ArtifactFileSpec {
                    extension: "module".into(),
                    classifier: None
                }
            )?
        );
        let Some(bytes) = self.metadata(&path, c.version.ends_with("-SNAPSHOT"))? else {
            seen.remove(c);
            return Ok(None);
        };
        let mut result = GradleModule::parse(&bytes)?;
        for variant in &mut result.variants {
            if let Some(target) = variant.available_at.as_ref() {
                let target = ArtifactCoord {
                    group: target.group.clone(),
                    artifact: target.module.clone(),
                    version: target.version.clone(),
                };
                let redirected = self.gradle_module_inner(&target, seen)?.ok_or_else(|| {
                    MavenError::Invalid(format!("redirected Gradle metadata not found: {target}"))
                })?;
                let usage = variant.attributes.get("org.gradle.usage");
                let selected = redirected
                    .variants
                    .iter()
                    .find(|v| v.name == variant.name)
                    .or_else(|| {
                        redirected.variants.iter().find(|v| {
                            usage.is_some() && v.attributes.get("org.gradle.usage") == usage
                        })
                    })
                    .ok_or_else(|| {
                        MavenError::Invalid(format!(
                            "redirected Gradle variant not found: {target}"
                        ))
                    })?;
                let name = variant.name.clone();
                let attributes = variant.attributes.clone();
                let target_location = variant.available_at.clone();
                *variant = selected.clone();
                variant.name = name;
                variant.attributes.extend(attributes);
                if variant.available_at.is_none() {
                    variant.available_at = target_location;
                }
            }
        }
        seen.remove(c);
        Ok(Some(result))
    }
    /// Retrieves a Gradle variant file using its metadata or sidecar SHA-256.
    ///
    /// # Errors
    /// Returns an error for unsafe paths, missing checksums, or download failures.
    pub fn gradle_artifact(
        &self,
        c: &ArtifactCoord,
        file: &crate::GradleFile,
    ) -> Result<Artifact, MavenError> {
        if !valid_segment(&file.name)
            || file.url.is_empty()
            || !file.url.split('/').all(valid_segment)
        {
            return Err(MavenError::Invalid("unsafe Gradle artifact path".into()));
        }
        let declared = file
            .sha256
            .as_deref()
            .map(Sha256Digest::from_str)
            .transpose()
            .map_err(|e| MavenError::Invalid(e.to_string()))?;
        let path = format!("{}/{}", coordinate_path(c)?, file.url);
        let store = CasStore::new(self.cache.join("cas"));
        for repo in &self.repos {
            if (c.version.ends_with("-SNAPSHOT") && !repo.snapshots)
                || (!c.version.ends_with("-SNAPSHOT") && !repo.releases)
            {
                continue;
            }
            if let Some(digest) = declared {
                if store.has_verified_jar(digest)? {
                    let path = store.jar_path(digest);
                    let size = fs::metadata(&path)?.len();
                    if file.size.is_some_and(|s| s != size) {
                        return Err(MavenError::Invalid("Gradle artifact size mismatch".into()));
                    }
                    return Ok(Artifact {
                        path,
                        sha256: digest,
                        size,
                        repository: repo.url.clone(),
                        repository_id: repo.id.clone(),
                        logical_filename: file.name.clone(),
                    });
                }
                let Some(input) = self.download(repo, &path)? else {
                    continue;
                };
                let size = input.metadata()?.len();
                if file.size.is_some_and(|s| s != size) {
                    return Err(MavenError::Invalid("Gradle artifact size mismatch".into()));
                }
                let actual = store.put_jar_reader(input, Some(digest))?;
                return Ok(Artifact {
                    path: store.jar_path(actual),
                    sha256: actual,
                    size,
                    repository: repo.url.clone(),
                    repository_id: repo.id.clone(),
                    logical_filename: file.name.clone(),
                });
            }
            let Some((mut input, sha256)) = self.download_with_sha256(repo, &path)? else {
                continue;
            };
            let expected = match sha256 {
                Some(sum) => Some(
                    Sha256Digest::from_str(checksum(&sum)?)
                        .map_err(|e| MavenError::Invalid(e.to_string()))?,
                ),
                None if self.allow_sha1 => {
                    let Some(sum) = self.read_url(repo, &format!("{path}.sha1"))? else {
                        return Err(MavenError::Invalid(format!("no SHA-256 checksum for {c}")));
                    };
                    verify_sha1(&mut input, &sum, c)?;
                    None
                }
                None => {
                    return Err(MavenError::Invalid(format!("no SHA-256 checksum for {c}")));
                }
            };
            let size = input.metadata()?.len();
            if file.size.is_some_and(|s| s != size) {
                return Err(MavenError::Invalid("Gradle artifact size mismatch".into()));
            }
            let actual = store.put_jar_reader(input, expected)?;
            return Ok(Artifact {
                path: store.jar_path(actual),
                sha256: actual,
                size,
                repository: repo.url.clone(),
                repository_id: repo.id.clone(),
                logical_filename: file.name.clone(),
            });
        }
        Err(MavenError::Invalid(format!(
            "Gradle artifact not found: {c}"
        )))
    }
    /// Imports an explicitly configured system-scoped JAR into the content store.
    ///
    /// # Errors
    /// Returns an error when the path is not a readable file or cannot be stored.
    pub fn import_system_jar(&self, path: &Path) -> Result<Artifact, MavenError> {
        let logical_filename = path
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or_else(|| {
                MavenError::Invalid(format!("invalid system JAR path {}", path.display()))
            })?
            .to_owned();
        let file = fs::File::open(path)?;
        let size = file.metadata()?.len();
        let store = CasStore::new(self.cache.join("cas"));
        let digest = store.put_jar_reader(file, None)?;
        let source = reqwest::Url::from_file_path(fs::canonicalize(path)?).map_err(|()| {
            MavenError::Invalid(format!("invalid system JAR path {}", path.display()))
        })?;
        Ok(Artifact {
            path: store.jar_path(digest),
            sha256: digest,
            size,
            repository: source.to_string(),
            repository_id: "system".into(),
            logical_filename,
        })
    }
    /// Retrieves an artifact using a trusted lockfile SHA-256 without sidecars.
    ///
    /// # Errors
    /// Returns missing artifact, checksum mismatch, or I/O errors.
    pub fn artifact_with_digest(
        &self,
        c: &ArtifactCoord,
        s: &ArtifactFileSpec,
        expected: Sha256Digest,
    ) -> Result<Artifact, MavenError> {
        let name = self.resolved_filename(c, s)?;
        self.artifact_with_locked_filename(c, s, &name, expected)
    }
    /// Retrieves the exact filename recorded in a lockfile without consulting snapshot metadata.
    ///
    /// # Errors
    /// Returns an error for unsafe filenames, missing artifacts, checksum mismatches, or I/O errors.
    pub fn artifact_with_locked_filename(
        &self,
        c: &ArtifactCoord,
        s: &ArtifactFileSpec,
        name: &str,
        expected: Sha256Digest,
    ) -> Result<Artifact, MavenError> {
        let _ = filename(c, s)?;
        if !valid_segment(name) {
            return Err(MavenError::Invalid(
                "unsafe locked artifact filename".into(),
            ));
        }
        let name = name.to_owned();
        let relative = format!("{}/{name}", coordinate_path(c)?);
        let store = CasStore::new(self.cache.join("cas"));
        for repo in &self.repos {
            if (c.version.ends_with("-SNAPSHOT") && !repo.snapshots)
                || (!c.version.ends_with("-SNAPSHOT") && !repo.releases)
            {
                continue;
            }
            if store.has_verified_jar(expected)? {
                let path = store.jar_path(expected);
                let size = fs::metadata(&path)?.len();
                return Ok(Artifact {
                    path,
                    sha256: expected,
                    size,
                    repository: repo.url.clone(),
                    repository_id: repo.id.clone(),
                    logical_filename: name,
                });
            }
            let local = self
                .settings
                .local_repository
                .as_ref()
                .map(|p| p.join(&relative))
                .filter(|p| p.is_file());
            let input = if let Some(path) = local {
                Some(fs::File::open(path)?)
            } else {
                self.download(repo, &relative)?
            };
            let Some(input) = input else { continue };
            let size = input.metadata()?.len();
            let digest = store.put_jar_reader(input, Some(expected))?;
            return Ok(Artifact {
                path: store.jar_path(digest),
                sha256: digest,
                size,
                repository: repo.url.clone(),
                repository_id: repo.id.clone(),
                logical_filename: name,
            });
        }
        Err(MavenError::Invalid(format!("artifact not found: {c}")))
    }
    /// Retrieves and verifies a published artifact before writing it to CAS.
    ///
    /// # Errors
    /// Returns missing artifacts, missing checksums, mismatches, or I/O errors.
    pub fn artifact(
        &self,
        c: &ArtifactCoord,
        s: &ArtifactFileSpec,
    ) -> Result<Artifact, MavenError> {
        self.artifact_if_present(c, s)?
            .ok_or_else(|| MavenError::Invalid(format!("artifact not found: {c}")))
    }
    /// Retrieves and verifies a published artifact, reporting absence as `None`.
    ///
    /// Returns `Ok(None)` only when every eligible repository lacks the artifact.
    /// Missing checksums, checksum mismatches, and I/O or network errors remain errors.
    ///
    /// # Errors
    /// Returns missing checksums, mismatches, or I/O and repository errors.
    pub fn artifact_if_present(
        &self,
        c: &ArtifactCoord,
        s: &ArtifactFileSpec,
    ) -> Result<Option<Artifact>, MavenError> {
        let name = self.resolved_filename(c, s)?;
        let mutable = c.version.ends_with("-SNAPSHOT") && name == filename(c, s)?;
        let path = format!("{}/{name}", coordinate_path(c)?);
        let store = CasStore::new(self.cache.join("cas"));
        for repo in &self.repos {
            if (c.version.ends_with("-SNAPSHOT") && !repo.snapshots)
                || (!c.version.ends_with("-SNAPSHOT") && !repo.releases)
            {
                continue;
            }
            let cache_key = format!("artifact:{}:{path}", repo.url);
            let index = self.cache_path(&cache_key);
            let ns = CacheNamespace::new(*b"mavenjar", Digest::hash(cache_key.as_bytes()));
            if (!mutable || self.offline)
                && let Some(digest) = rkyv_cache::read(&index, ns, |data| {
                    rkyv::from_bytes::<String, rkyv::rancor::Error>(data)
                })?
                .and_then(|s| Sha256Digest::from_str(&s).ok())
                && store.has_verified_jar(digest)?
            {
                let path = store.jar_path(digest);
                let size = fs::metadata(&path)?.len();
                return Ok(Some(Artifact {
                    path,
                    sha256: digest,
                    size,
                    repository: repo.url.clone(),
                    repository_id: repo.id.clone(),
                    logical_filename: name,
                }));
            }
            let local = self
                .settings
                .local_repository
                .as_ref()
                .map(|p| p.join(&path))
                .filter(|p| p.is_file())
                .filter(|_| !mutable || self.offline);
            let local_checksum = local
                .as_ref()
                .and_then(|local| read_local_checksum(local, self.allow_sha1));
            let (mut file, sidecar) = match (local, local_checksum) {
                (Some(local), Some(LocalChecksum::Sha256(sum))) => {
                    (fs::File::open(local)?, LocalChecksum::Sha256(sum))
                }
                (Some(local), Some(LocalChecksum::Sha1(sum))) => {
                    (fs::File::open(local)?, LocalChecksum::Sha1(sum))
                }
                (local, _) => {
                    let Some((file, sha256)) = self.download_with_sha256(repo, &path)? else {
                        if local.is_some() {
                            return Err(MavenError::Invalid(format!(
                                "no SHA-256 checksum for {c}"
                            )));
                        }
                        continue;
                    };
                    match sha256 {
                        Some(sum) => (file, LocalChecksum::Sha256(sum)),
                        None if self.allow_sha1 => {
                            let Some(sum) = self.read_url(repo, &format!("{path}.sha1"))? else {
                                return Err(MavenError::Invalid(format!("no checksum for {c}")));
                            };
                            (file, LocalChecksum::Sha1(sum))
                        }
                        None => {
                            return Err(MavenError::Invalid(format!(
                                "no SHA-256 checksum for {c}"
                            )));
                        }
                    }
                }
            };
            let expected = match sidecar {
                LocalChecksum::Sha256(sum) => Some(
                    Sha256Digest::from_str(checksum(&sum)?)
                        .map_err(|e| MavenError::Invalid(e.to_string()))?,
                ),
                LocalChecksum::Sha1(sum) => {
                    verify_sha1(&mut file, &sum, c)?;
                    None
                }
            };
            let size = file.metadata()?.len();
            let digest = store.put_jar_reader(file, expected)?;
            let encoded = rkyv::to_bytes::<rkyv::rancor::Error>(&digest.to_string())
                .map_err(|e| MavenError::Invalid(e.to_string()))?;
            rkyv_cache::write(&index, ns, &encoded)?;
            let path = store.jar_path(digest);
            return Ok(Some(Artifact {
                path,
                sha256: digest,
                size,
                repository: repo.url.clone(),
                repository_id: repo.id.clone(),
                logical_filename: name,
            }));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Credentials;
    use std::{
        io::{ErrorKind, Read},
        net::{TcpListener, TcpStream},
        thread,
        time::Instant,
    };

    const SERVER_TIMEOUT: Duration = Duration::from_secs(10);

    fn client_with_token(repo: Repository, cache: PathBuf, token: &str) -> RepositoryClient {
        let id = repo.id.clone();
        let mut settings = Settings::default();
        settings.servers.insert(
            id,
            Credentials {
                token: Some(token.to_owned()),
                ..Credentials::default()
            },
        );
        RepositoryClient {
            repos: vec![repo],
            cache,
            settings,
            offline: false,
            read_timeout: READ_TIMEOUT,
            network: OnceLock::new(),
            refreshed: Mutex::new(HashSet::new()),
            allow_sha1: false,
        }
    }

    fn accept_before(listener: &TcpListener, timeout: Duration) -> io::Result<TcpStream> {
        listener.set_nonblocking(true)?;
        let deadline = Instant::now() + timeout;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false)?;
                    return Ok(stream);
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for a repository request"
                    );
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn read_request_headers(stream: &mut TcpStream) -> io::Result<String> {
        stream.set_read_timeout(Some(SERVER_TIMEOUT))?;
        let mut request = Vec::new();
        let mut chunk = [0_u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream.read(&mut chunk)?;
            assert!(read > 0, "request closed before the headers completed");
            request.extend_from_slice(&chunk[..read]);
        }
        Ok(String::from_utf8_lossy(&request).into_owned())
    }

    fn write_response(stream: &mut TcpStream, response: &str) -> io::Result<()> {
        stream.write_all(response.as_bytes())?;
        stream.flush()
    }

    #[test]
    fn trusted_source_matches_configured_repository() {
        let client = client_with_token(
            Repository {
                id: "private".into(),
                url: "https://repo.example/maven".into(),
                releases: true,
                snapshots: false,
            },
            PathBuf::new(),
            "secret-token",
        );
        assert!(client.is_trusted_source(Some("private"), "https://repo.example/maven/"));
        assert!(client.is_trusted_source(None, "https://repo.example/maven"));
        assert!(!client.is_trusted_source(Some("other"), "https://repo.example/maven"));
        assert!(!client.is_trusted_source(Some("private"), "https://attacker.example/maven"));
        assert!(!client.is_trusted_source(Some("private"), "https://user:pw@repo.example/maven"));
    }

    #[test]
    fn credentialed_cross_origin_redirect_is_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind redirect source");
        let source = listener.local_addr().expect("source address");
        let other = TcpListener::bind("127.0.0.1:0").expect("bind redirect target");
        let target = other.local_addr().expect("target address");
        other
            .set_nonblocking(true)
            .expect("blue nonblocking listener");
        let server = thread::spawn(move || -> io::Result<()> {
            let mut stream = accept_before(&listener, SERVER_TIMEOUT)?;
            let headers = read_request_headers(&mut stream)?;
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer secret-token"),
                "missing bearer token in {headers:?}"
            );
            write_response(
                &mut stream,
                &format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{target}/g/a/1/a-1.pom\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ),
            )
        });
        let dir = tempfile::tempdir().expect("temporary cache");
        let client = client_with_token(
            Repository {
                id: "private".into(),
                url: format!("http://{source}"),
                releases: true,
                snapshots: false,
            },
            dir.path().to_path_buf(),
            "secret-token",
        );
        let coord: ArtifactCoord = "g:a:1".parse().expect("coordinate");
        let error = client.pom(&coord).expect_err("redirect must be rejected");
        assert!(
            error.to_string().to_lowercase().contains("redirect"),
            "{error}"
        );
        server
            .join()
            .expect("server thread panicked")
            .expect("server I/O");
        let rejected = other
            .accept()
            .expect_err("redirect target must not be contacted");
        assert_eq!(rejected.kind(), ErrorKind::WouldBlock);
    }

    #[test]
    fn same_origin_credentialed_redirect_keeps_credentials() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind repository server");
        let source = listener.local_addr().expect("source address");
        let server = thread::spawn(move || -> io::Result<()> {
            let mut first = accept_before(&listener, SERVER_TIMEOUT)?;
            let headers = read_request_headers(&mut first)?;
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer secret-token"),
                "missing bearer token on redirect request in {headers:?}"
            );
            write_response(
                &mut first,
                "HTTP/1.1 302 Found\r\nLocation: /g/a/1/a-1.pom\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
            let mut second = accept_before(&listener, SERVER_TIMEOUT)?;
            let headers = read_request_headers(&mut second)?;
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer secret-token"),
                "missing bearer token after redirect in {headers:?}"
            );
            let body = "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>a</artifactId><version>1</version></project>";
            write_response(
                &mut second,
                &format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            )
        });
        let dir = tempfile::tempdir().expect("temporary cache");
        let client = client_with_token(
            Repository {
                id: "private".into(),
                url: format!("http://{source}"),
                releases: true,
                snapshots: false,
            },
            dir.path().to_path_buf(),
            "secret-token",
        );
        let coord: ArtifactCoord = "g:a:1".parse().expect("coordinate");
        let pom = client
            .pom(&coord)
            .expect("same-origin redirect must succeed");
        assert_eq!(pom.artifact, "a");
        server
            .join()
            .expect("server thread panicked")
            .expect("server I/O");
    }

    #[test]
    fn token_credentials_take_precedence_over_basic_auth() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind repository server");
        let source = listener.local_addr().expect("source address");
        let server = thread::spawn(move || -> io::Result<()> {
            let mut stream = accept_before(&listener, SERVER_TIMEOUT)?;
            let headers = read_request_headers(&mut stream)?;
            let lower = headers.to_ascii_lowercase();
            assert!(
                lower.contains("authorization: bearer secret-token"),
                "missing bearer token in {headers:?}"
            );
            assert!(
                !lower.contains("authorization: basic "),
                "basic credentials must not replace token auth in {headers:?}"
            );
            let body = "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>a</artifactId><version>1</version></project>";
            write_response(
                &mut stream,
                &format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            )
        });
        let dir = tempfile::tempdir().expect("temporary cache");
        let mut settings = Settings::default();
        settings.servers.insert(
            "private".into(),
            Credentials {
                username: Some("user".into()),
                password: Some("password".into()),
                token: Some("secret-token".into()),
            },
        );
        let client = RepositoryClient {
            repos: vec![Repository {
                id: "private".into(),
                url: format!("http://{source}"),
                releases: true,
                snapshots: false,
            }],
            cache: dir.path().to_path_buf(),
            settings,
            offline: false,
            read_timeout: READ_TIMEOUT,
            network: OnceLock::new(),
            refreshed: Mutex::new(HashSet::new()),
            allow_sha1: false,
        };
        let coord: ArtifactCoord = "g:a:1".parse().expect("coordinate");
        let pom = client.pom(&coord).expect("token request must succeed");
        assert_eq!(pom.artifact, "a");
        server
            .join()
            .expect("server thread panicked")
            .expect("server I/O");
    }

    #[test]
    fn legacy_sha1_opt_in_verifies_and_rejects_mismatch() -> io::Result<()> {
        use sha1::Digest as _;
        let dir = tempfile::tempdir()?;
        let repo = dir.path().join("repo");
        let folder = repo.join("g/a/1");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("a-1.jar"), b"content")?;
        fs::write(
            folder.join("a-1.jar.sha1"),
            format!("{:x}", sha1::Sha1::digest(b"content")),
        )?;
        let client = RepositoryClient {
            repos: vec![Repository {
                id: "fixture".into(),
                url: format!("file://{}", repo.display()),
                releases: true,
                snapshots: false,
            }],
            cache: dir.path().join("cache"),
            settings: Settings::default(),
            offline: false,
            read_timeout: READ_TIMEOUT,
            network: OnceLock::new(),
            refreshed: Mutex::new(HashSet::new()),
            allow_sha1: false,
        }
        .allow_legacy_sha1();
        let artifact = client
            .artifact(
                &"g:a:1".parse().expect("coordinate"),
                &ArtifactFileSpec::default(),
            )
            .expect("valid SHA-1 is accepted with explicit opt-in");
        assert_eq!(fs::read(&artifact.path)?, b"content");

        let mismatch = repo.join("g/b/1");
        fs::create_dir_all(&mismatch)?;
        fs::write(mismatch.join("b-1.jar"), b"other")?;
        fs::write(mismatch.join("b-1.jar.sha1"), "0".repeat(40))?;
        let error = client
            .artifact(
                &"g:b:1".parse().expect("coordinate"),
                &ArtifactFileSpec::default(),
            )
            .expect_err("SHA-1 mismatch must fail even with opt-in");
        assert!(
            matches!(&error, MavenError::Invalid(message) if message.contains("SHA-1 mismatch")),
            "unexpected error: {error:?}"
        );
        Ok(())
    }
}
