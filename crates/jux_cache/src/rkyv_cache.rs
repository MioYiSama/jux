//! Checked, versioned envelopes for archived local metadata.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::Path;

use jux_base::Digest;
use rkyv::{rancor::Error, util::AlignedVec};
use tempfile::NamedTempFile;

const MAGIC: &[u8; 8] = b"JUXRKYV\0";
const VERSION: u16 = 1;
const ENDIAN: u8 = if cfg!(target_endian = "little") { 1 } else { 2 };
const HEADER_LEN: usize = 8 + 2 + 1 + 8 + 32 + 32;
// These caches describe local metadata, not classfiles or artifacts.
const MAX_PAYLOAD_LEN: usize = 256 * 1024 * 1024;

/// Identity of a cache schema and of the inputs or configuration it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheNamespace {
    schema_tag: [u8; 8],
    namespace: Digest,
}

impl CacheNamespace {
    /// Creates an identity using a caller-assigned schema tag and an input digest.
    pub const fn new(schema_tag: [u8; 8], namespace: Digest) -> Self {
        Self {
            schema_tag,
            namespace,
        }
    }

    fn header(self, payload_digest: Digest) -> [u8; HEADER_LEN] {
        let mut bytes = [0; HEADER_LEN];
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8..10].copy_from_slice(&VERSION.to_be_bytes());
        bytes[10] = ENDIAN;
        bytes[11..19].copy_from_slice(&self.schema_tag);
        bytes[19..51].copy_from_slice(self.namespace.as_bytes());
        bytes[51..].copy_from_slice(payload_digest.as_bytes());
        bytes
    }
}

/// Reads a cache entry and runs the caller's checked rkyv decoder on an aligned payload.
///
/// A corrupt, incompatible, or missing entry is a cache miss. Use `rkyv::access`
/// or `rkyv::from_bytes` in the decoder; the envelope does not validate the archived schema.
///
/// # Errors
/// Returns non-corruption filesystem errors.
pub fn read<T>(
    path: &Path,
    namespace: CacheNamespace,
    decode: impl Fn(&[u8]) -> Result<T, Error>,
) -> io::Result<Option<T>> {
    let read = || match read_entry(path, namespace, &decode) {
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(ReadResult::Corrupt),
        result => result,
    };
    match read()? {
        ReadResult::Hit(value) => Ok(Some(value)),
        ReadResult::Missing => Ok(None),
        ReadResult::Corrupt => {
            let _guard = crate::FileLockGuard::acquire_project_config(path)?;
            match read()? {
                ReadResult::Hit(value) => Ok(Some(value)),
                ReadResult::Missing => Ok(None),
                ReadResult::Corrupt => {
                    fs::remove_file(path)?;
                    Ok(None)
                }
            }
        }
    }
}

#[derive(Debug)]
enum ReadResult<T> {
    Hit(T),
    Missing,
    Corrupt,
}

fn read_entry<T>(
    path: &Path,
    namespace: CacheNamespace,
    decode: impl Fn(&[u8]) -> Result<T, Error>,
) -> io::Result<ReadResult<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ReadResult::Missing),
        Err(error) => return Err(error),
    };
    let Some(len) = usize::try_from(file.metadata()?.len())
        .ok()
        .and_then(|len| len.checked_sub(HEADER_LEN))
        .filter(|len| *len <= MAX_PAYLOAD_LEN)
    else {
        return Ok(ReadResult::Corrupt);
    };
    let mut file = BufReader::new(file);
    let mut header = [0; HEADER_LEN];
    let mut payload = AlignedVec::<16>::new();
    if let Err(error) = file.read_exact(&mut header) {
        return truncated(error);
    }
    if header[..51] != namespace.header(Digest::from_bytes([0; 32]))[..51] {
        return Ok(ReadResult::Corrupt);
    }
    payload.resize(len, 0);
    if let Err(error) = file.read_exact(&mut payload) {
        return truncated(error);
    }
    if header[51..] != Digest::hash(&payload).as_bytes()[..] || file.read(&mut [0])? != 0 {
        return Ok(ReadResult::Corrupt);
    }
    Ok(match decode(&payload) {
        Ok(value) => ReadResult::Hit(value),
        Err(_) => ReadResult::Corrupt,
    })
}

fn truncated<T>(error: io::Error) -> io::Result<ReadResult<T>> {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        Ok(ReadResult::Corrupt)
    } else {
        Err(error)
    }
}

/// Atomically publishes an archived payload in the checked cache envelope.
///
/// # Errors
/// Returns filesystem errors or rejects an oversized entry.
pub fn write(path: &Path, namespace: CacheNamespace, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_PAYLOAD_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cache entry too large",
        ));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    file.write_all(&namespace.header(Digest::hash(payload)))?;
    file.write_all(payload)?;
    let _guard = crate::FileLockGuard::acquire_project_config(path)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}
