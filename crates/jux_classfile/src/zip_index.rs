//! Immutable ZIP/ZIP64 indexing and JEP 238 multi-release JAR selection.

use crate::mmap::{ImmutableFileRole, ImmutableMmap};
use flate2::read::DeflateDecoder;
use jux_base::ReleaseTarget;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    io::{self, Read},
    path::Path,
};
use thiserror::Error;

// A single class or manifest should never need an unbounded allocation.
const MAX_ENTRY_SIZE: u64 = 256 * 1024 * 1024;

/// Errors reading an archive or an individual entry.
#[derive(Debug, Error)]
pub enum ArchiveError {
    /// The underlying file could not be read.
    #[error("archive I/O: {0}")]
    Io(#[from] io::Error),
    /// The archive is malformed, truncated, or uses an unsupported ZIP feature.
    #[error("invalid or unsupported ZIP: {0}")]
    Invalid(&'static str),
}

#[derive(Debug)]
struct Entry {
    name: String,
    offset: u64,
    compressed: u64,
    uncompressed: u64,
    method: u16,
    flags: u16,
    crc: u32,
}

/// Owned central-directory index; offsets are relative to the original input bytes.
#[derive(Debug)]
pub struct ZipIndex {
    entries: Vec<Entry>,
    directory_offset: usize,
}

fn slice(bytes: &[u8], start: usize, len: usize) -> Result<&[u8], ArchiveError> {
    bytes
        .get(
            start
                ..start
                    .checked_add(len)
                    .ok_or(ArchiveError::Invalid("offset overflow"))?,
        )
        .ok_or(ArchiveError::Invalid("truncated record"))
}
fn u16le(b: &[u8], p: usize) -> Result<u16, ArchiveError> {
    let x = slice(b, p, 2)?;
    Ok(u16::from_le_bytes([x[0], x[1]]))
}
fn u32le(b: &[u8], p: usize) -> Result<u32, ArchiveError> {
    let x = slice(b, p, 4)?;
    Ok(u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}
fn u64le(b: &[u8], p: usize) -> Result<u64, ArchiveError> {
    let x = slice(b, p, 8)?;
    Ok(u64::from_le_bytes([
        x[0], x[1], x[2], x[3], x[4], x[5], x[6], x[7],
    ]))
}
fn usize_of(v: u64) -> Result<usize, ArchiveError> {
    usize::try_from(v).map_err(|_| ArchiveError::Invalid("offset too large"))
}
fn add(a: usize, b: usize) -> Result<usize, ArchiveError> {
    a.checked_add(b)
        .ok_or(ArchiveError::Invalid("offset overflow"))
}

fn directory_bounds(bytes: &[u8]) -> Result<(usize, usize, usize), ArchiveError> {
    if bytes.len() < 22 {
        return Err(ArchiveError::Invalid("missing end record"));
    }
    let start = bytes.len().saturating_sub(22 + usize::from(u16::MAX));
    let eocd = (start..=bytes.len() - 22)
        .rev()
        .find(|&p| {
            bytes.get(p..p + 4) == Some(b"PK\x05\x06")
                && u16le(bytes, p + 20).is_ok_and(|n| p + 22 + usize::from(n) == bytes.len())
        })
        .ok_or(ArchiveError::Invalid("missing end record"))?;
    if u16le(bytes, eocd + 4)? != 0 || u16le(bytes, eocd + 6)? != 0 {
        return Err(ArchiveError::Invalid("multi-disk archive"));
    }
    let disk_count = u16le(bytes, eocd + 8)?;
    let count16 = u16le(bytes, eocd + 10)?;
    let size32 = u32le(bytes, eocd + 12)?;
    let off32 = u32le(bytes, eocd + 16)?;
    let (count, size, offset, directory_end_limit) =
        if count16 == u16::MAX || disk_count == u16::MAX || size32 == u32::MAX || off32 == u32::MAX
        {
            let loc = eocd
                .checked_sub(20)
                .ok_or(ArchiveError::Invalid("missing ZIP64 locator"))?;
            if u32le(bytes, loc)? != 0x0706_4b50
                || u32le(bytes, loc + 4)? != 0
                || u32le(bytes, loc + 16)? != 1
            {
                return Err(ArchiveError::Invalid("invalid ZIP64 locator"));
            }
            let p = usize_of(u64le(bytes, loc + 8)?)?;
            if u32le(bytes, p)? != 0x0606_4b50 {
                return Err(ArchiveError::Invalid("missing ZIP64 end record"));
            }
            let record_size = usize_of(u64le(bytes, add(p, 4)?)?)?;
            if record_size < 44 || add(add(p, 12)?, record_size)? != loc {
                return Err(ArchiveError::Invalid("invalid ZIP64 end record"));
            }
            if u32le(bytes, add(p, 16)?)? != 0
                || u32le(bytes, add(p, 20)?)? != 0
                || u64le(bytes, add(p, 24)?)? != u64le(bytes, add(p, 32)?)?
            {
                return Err(ArchiveError::Invalid("multi-disk archive"));
            }
            (
                usize_of(u64le(bytes, add(p, 32)?)?)?,
                usize_of(u64le(bytes, add(p, 40)?)?)?,
                usize_of(u64le(bytes, add(p, 48)?)?)?,
                p,
            )
        } else {
            if disk_count != count16 {
                return Err(ArchiveError::Invalid("multi-disk archive"));
            }
            (
                usize::from(count16),
                usize_of(u64::from(size32))?,
                usize_of(u64::from(off32))?,
                eocd,
            )
        };
    let end = add(offset, size)?;
    if end > directory_end_limit || end > bytes.len() || count > size / 46 {
        return Err(ArchiveError::Invalid("invalid central directory bounds"));
    }
    Ok((count, offset, end))
}

impl ZipIndex {
    /// Parses the central directory without borrowing the input.
    ///
    /// # Errors
    /// Returns an error for malformed, truncated, multi-disk, or unsupported archives.
    pub fn parse(bytes: &[u8]) -> Result<Self, ArchiveError> {
        let (count, offset, end) = directory_bounds(bytes)?;
        let mut entries = Vec::with_capacity(count);
        let mut pos = offset;
        for _ in 0..count {
            let h = slice(bytes, pos, 46)?;
            if u32le(h, 0)? != 0x0201_4b50 {
                return Err(ArchiveError::Invalid("invalid central directory entry"));
            }
            let flags = u16le(h, 8)?;
            let method = u16le(h, 10)?;
            let crc = u32le(h, 16)?;
            let mut compressed = u64::from(u32le(h, 20)?);
            let mut uncompressed = u64::from(u32le(h, 24)?);
            let name_len = usize::from(u16le(h, 28)?);
            let extra_len = usize::from(u16le(h, 30)?);
            let comment_len = usize::from(u16le(h, 32)?);
            let mut disk = u32::from(u16le(h, 34)?);
            let mut local = u64::from(u32le(h, 42)?);
            let variable = add(pos, 46)?;
            let next = add(add(add(variable, name_len)?, extra_len)?, comment_len)?;
            if next > end {
                return Err(ArchiveError::Invalid(
                    "central directory entry outside bounds",
                ));
            }
            let name = std::str::from_utf8(slice(bytes, variable, name_len)?)
                .map_err(|_| ArchiveError::Invalid("non-UTF-8 entry name"))?
                .to_owned();
            let extra = slice(bytes, add(variable, name_len)?, extra_len)?;
            let need_zip64 = uncompressed == u64::from(u32::MAX)
                || compressed == u64::from(u32::MAX)
                || local == u64::from(u32::MAX)
                || disk == u32::from(u16::MAX);
            let mut found = false;
            let mut ep = 0;
            while ep < extra.len() {
                let kind = u16le(extra, ep)?;
                let len = usize::from(u16le(extra, add(ep, 2)?)?);
                let data_start = add(ep, 4)?;
                let data = slice(extra, data_start, len)?;
                ep = add(data_start, len)?;
                if kind == 1 && need_zip64 {
                    if found {
                        return Err(ArchiveError::Invalid("duplicate ZIP64 extra field"));
                    }
                    found = true;
                    let mut q = 0;
                    if uncompressed == u64::from(u32::MAX) {
                        uncompressed = u64le(data, q)?;
                        q += 8;
                    }
                    if compressed == u64::from(u32::MAX) {
                        compressed = u64le(data, q)?;
                        q += 8;
                    }
                    if local == u64::from(u32::MAX) {
                        local = u64le(data, q)?;
                        q += 8;
                    }
                    if disk == u32::from(u16::MAX) {
                        disk = u32le(data, q)?;
                    }
                }
            }
            if need_zip64 && !found {
                return Err(ArchiveError::Invalid("missing ZIP64 extra field"));
            }
            if disk != 0 {
                return Err(ArchiveError::Invalid("multi-disk entry"));
            }
            entries.push(Entry {
                name,
                offset: local,
                compressed,
                uncompressed,
                method,
                flags,
                crc,
            });
            pos = next;
        }
        if pos != end {
            return Err(ArchiveError::Invalid("central directory size mismatch"));
        }
        Ok(Self {
            entries,
            directory_offset: offset,
        })
    }

    /// Iterates over entry indices and UTF-8 names in central-directory order.
    pub fn entries(&self) -> impl Iterator<Item = (usize, &str)> {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, e)| (i, e.name.as_str()))
    }

    /// Reads an entry from the same immutable bytes used to create this index.
    /// Stored entries borrow the input; deflated entries are independently decompressed.
    ///
    /// # Errors
    /// Returns an error for invalid indices, unsupported compression, corrupt data, or oversized entries.
    pub fn read_entry<'a>(
        &self,
        bytes: &'a [u8],
        index: usize,
    ) -> Result<Cow<'a, [u8]>, ArchiveError> {
        let e = self
            .entries
            .get(index)
            .ok_or(ArchiveError::Invalid("entry index out of bounds"))?;
        if e.flags & 1 != 0 {
            return Err(ArchiveError::Invalid("encrypted entry"));
        }
        if e.uncompressed > MAX_ENTRY_SIZE {
            return Err(ArchiveError::Invalid("entry exceeds size limit"));
        }
        let p = usize_of(e.offset)?;
        let h = slice(bytes, p, 30)?;
        if u32le(h, 0)? != 0x0403_4b50 || u16le(h, 6)? != e.flags || u16le(h, 8)? != e.method {
            return Err(ArchiveError::Invalid("local header mismatch"));
        }
        let name_len = usize::from(u16le(h, 26)?);
        let extra_len = usize::from(u16le(h, 28)?);
        let name_start = add(p, 30)?;
        if slice(bytes, name_start, name_len)? != e.name.as_bytes() {
            return Err(ArchiveError::Invalid("local entry name mismatch"));
        }
        let start = add(add(name_start, name_len)?, extra_len)?;
        let end = add(start, usize_of(e.compressed)?)?;
        if end > self.directory_offset {
            return Err(ArchiveError::Invalid("entry overlaps central directory"));
        }
        let data = slice(bytes, start, end - start)?;
        let output = match e.method {
            0 => {
                if e.compressed != e.uncompressed {
                    return Err(ArchiveError::Invalid("stored size mismatch"));
                }
                Cow::Borrowed(data)
            }
            8 => {
                let mut decoder = DeflateDecoder::new(data);
                let mut out = Vec::new();
                decoder
                    .by_ref()
                    .take(e.uncompressed + 1)
                    .read_to_end(&mut out)?;
                if u64::try_from(out.len()).ok() != Some(e.uncompressed)
                    || decoder.total_in() != e.compressed
                {
                    return Err(ArchiveError::Invalid("deflate size mismatch"));
                }
                Cow::Owned(out)
            }
            _ => return Err(ArchiveError::Invalid("unsupported compression method")),
        };
        let mut crc = flate2::Crc::new();
        crc.update(&output);
        if crc.sum() != e.crc {
            return Err(ArchiveError::Invalid("entry CRC mismatch"));
        }
        Ok(output)
    }
}

/// Main-section JAR manifest attributes relevant to class resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    /// Whether `Multi-Release: true` enables versioned entries.
    pub multi_release: bool,
    /// The optional automatic module name.
    pub automatic_module_name: Option<String>,
    /// The optional main class.
    pub main_class: Option<String>,
}

fn manifest(bytes: &[u8]) -> Result<Manifest, ArchiveError> {
    let mut attributes: Vec<(String, Vec<u8>)> = Vec::new();
    for line in bytes.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        if let Some(continuation) = line.strip_prefix(b" ") {
            let Some((_, value)) = attributes.last_mut() else {
                return Err(ArchiveError::Invalid("orphan manifest continuation"));
            };
            value.extend_from_slice(continuation);
        } else {
            let colon = line
                .iter()
                .position(|&b| b == b':')
                .ok_or(ArchiveError::Invalid("invalid manifest attribute"))?;
            if line.get(colon + 1) != Some(&b' ') {
                return Err(ArchiveError::Invalid("invalid manifest attribute"));
            }
            let key = std::str::from_utf8(&line[..colon])
                .map_err(|_| ArchiveError::Invalid("invalid manifest attribute name"))?;
            attributes.push((key.to_ascii_lowercase(), line[colon + 2..].to_vec()));
        }
    }
    let mut result = Manifest::default();
    for (key, value) in attributes {
        let value = String::from_utf8(value)
            .map_err(|_| ArchiveError::Invalid("invalid manifest UTF-8"))?;
        match key.as_str() {
            "multi-release" => result.multi_release = value.eq_ignore_ascii_case("true"),
            "automatic-module-name" => result.automatic_module_name = Some(value),
            "main-class" => result.main_class = Some(value),
            _ => {}
        }
    }
    Ok(result)
}

#[derive(Debug, Default)]
struct ClassEntries {
    root: Option<usize>,
    versions: BTreeMap<u16, usize>,
}

/// A selected JAR entry and all version layers present for its class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MrJarSelection {
    /// The selected central-directory index, if any.
    pub entry: Option<usize>,
    /// The selected version, or `None` for the root entry or no entry.
    pub version: Option<u16>,
    /// All present version layers in ascending order, including disabled layers.
    pub versions: Vec<u16>,
}

/// A thread-safe JAR snapshot with an immutable index.
#[derive(Debug)]
pub struct JarArchive {
    backing: ImmutableMmap,
    digest: std::sync::OnceLock<jux_base::Digest>,
    index: ZipIndex,
    manifest: Manifest,
    classes: BTreeMap<String, ClassEntries>,
    has_versioned_entries: bool,
}

impl JarArchive {
    /// Opens and snapshots a JAR.
    ///
    /// # Errors
    /// Returns an error if the file, ZIP directory, or manifest cannot be read.
    pub fn open(path: &Path) -> Result<Self, ArchiveError> {
        let _span = jux_base::trace::span("classfile_index", "jar_open");
        let backing = ImmutableMmap::open(path, ImmutableFileRole::CasJar)?;
        Self::from_backing(backing)
    }

    /// Indexes an existing immutable snapshot or caller-guaranteed mapping.
    ///
    /// # Errors
    /// Returns an error if the ZIP directory or manifest is malformed or unsupported.
    pub fn from_backing(backing: ImmutableMmap) -> Result<Self, ArchiveError> {
        let index = ZipIndex::parse(backing.as_bytes())?;
        let mut manifest_value = Manifest::default();
        if let Some((i, _)) = index
            .entries()
            .find(|(_, name)| name.eq_ignore_ascii_case("META-INF/MANIFEST.MF"))
        {
            manifest_value = manifest(&index.read_entry(backing.as_bytes(), i)?)?;
        }
        let mut classes: BTreeMap<String, ClassEntries> = BTreeMap::new();
        let mut has_versioned_entries = false;
        for (i, name) in index.entries() {
            if let Some(rest) = name.strip_prefix("META-INF/versions/") {
                has_versioned_entries = true;
                if let Some((version, class)) = rest.split_once('/')
                    && !version.is_empty()
                    && version.bytes().all(|b| b.is_ascii_digit())
                    && !version.starts_with('0')
                    && let Ok(version) = version.parse::<u16>()
                    && version >= 9
                    && let Some(name) = class.strip_suffix(".class")
                    && !class.starts_with("META-INF/")
                {
                    classes
                        .entry(name.to_owned())
                        .or_default()
                        .versions
                        .entry(version)
                        .or_insert(i);
                }
            } else if let Some(name) = name.strip_suffix(".class")
                && !name.starts_with("META-INF/")
            {
                classes
                    .entry(name.to_owned())
                    .or_default()
                    .root
                    .get_or_insert(i);
            }
        }
        Ok(Self {
            backing,
            digest: std::sync::OnceLock::new(),
            index,
            manifest: manifest_value,
            classes,
            has_versioned_entries,
        })
    }

    /// Stable cache key computed once from this immutable archive snapshot.
    pub fn digest(&self) -> jux_base::Digest {
        *self
            .digest
            .get_or_init(|| jux_base::Digest::hash(self.backing.as_bytes()))
    }

    /// Iterates over source or resource paths without inflating their contents.
    pub fn entries(&self) -> impl Iterator<Item = (usize, &str)> {
        self.index.entries()
    }
    /// Returns the parsed main manifest section.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    /// Whether any entries exist below `META-INF/versions/`, even if MR is disabled.
    pub fn has_versioned_entries(&self) -> bool {
        self.has_versioned_entries
    }
    /// Iterates over internal class names without the `.class` suffix.
    pub fn class_names(&self) -> impl Iterator<Item = &str> {
        self.classes.keys().map(String::as_str)
    }
    /// Selects the highest applicable enabled version, falling back to the root.
    pub fn select(&self, name: &str, target: ReleaseTarget) -> MrJarSelection {
        let Some(class) = self.classes.get(name) else {
            return MrJarSelection {
                entry: None,
                version: None,
                versions: Vec::new(),
            };
        };
        let versions = class.versions.keys().copied().collect();
        let selected = if self.manifest.multi_release {
            class.versions.range(..=target.feature()).next_back()
        } else {
            None
        };
        let (entry, version) = selected.map_or((class.root, None), |(&v, &i)| (Some(i), Some(v)));
        MrJarSelection {
            entry,
            version,
            versions,
        }
    }
    /// Reads an indexed entry from this snapshot.
    ///
    /// # Errors
    /// Returns an error if the entry is invalid, unsupported, or corrupt.
    pub fn read_entry(&self, index: usize) -> Result<Cow<'_, [u8]>, ArchiveError> {
        self.index.read_entry(self.backing.as_bytes(), index)
    }
}
