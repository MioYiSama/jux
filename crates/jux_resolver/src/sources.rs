//! Local source-archive associations and bounded absence caching.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jux_base::Sha256Digest;
use jux_cache::CasStore;
use tempfile::NamedTempFile;

/// How long a confirmed missing sources artifact suppresses warm retries.
const SOURCE_ABSENCE_TTL: Duration = Duration::from_secs(15 * 60);

/// Returns the locally associated sources archive for a binary JAR digest.
///
/// The lookup reads only local cache state and never contacts a repository.
/// Missing, unreadable, or corrupt associations return `None`.
#[must_use]
pub fn cached_sources(cas: &CasStore, digest: Sha256Digest) -> Option<PathBuf> {
    let contents = fs::read_to_string(source_association_path(cas, digest)).ok()?;
    let encoded = contents.trim();
    let source: Sha256Digest = encoded.parse().ok()?;
    if source.to_hex().as_str() != encoded {
        return None;
    }
    let path = cas.jar_path(source);
    path.is_file().then_some(path)
}

/// Returns whether a confirmed absence is still within the retry window.
pub(crate) fn has_fresh_source_absence(cas: &CasStore, digest: Sha256Digest) -> bool {
    let Ok(contents) = fs::read_to_string(source_absence_path(cas, digest)) else {
        return false;
    };
    let Ok(recorded) = contents.trim().parse::<u64>() else {
        return false;
    };
    unix_seconds()
        .checked_sub(recorded)
        .is_some_and(|age| age < SOURCE_ABSENCE_TTL.as_secs())
}

/// Records a confirmed missing sources artifact for a bounded interval.
pub(crate) fn record_source_absence(cas: &CasStore, digest: Sha256Digest) -> io::Result<()> {
    let recorded = unix_seconds().to_string();
    write_atomic(&source_absence_path(cas, digest), recorded.as_bytes())
}

/// Associates a verified sources digest with a binary JAR digest.
pub(crate) fn record_source_association(
    cas: &CasStore,
    binary: Sha256Digest,
    source: Sha256Digest,
) -> io::Result<()> {
    write_atomic(
        &source_association_path(cas, binary),
        source.to_hex().as_bytes(),
    )?;
    match fs::remove_file(source_absence_path(cas, binary)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn source_association_path(cas: &CasStore, digest: Sha256Digest) -> PathBuf {
    cas.path(digest).with_extension("sources")
}

fn source_absence_path(cas: &CasStore, digest: Sha256Digest) -> PathBuf {
    cas.path(digest).with_extension("sources-missing")
}

fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    file.write_all(contents)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
