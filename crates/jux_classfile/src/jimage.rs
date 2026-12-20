//! Read-only access to JDK jimage resources.

use std::borrow::Cow;
use std::collections::HashSet;
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::OnceLock;

use flate2::read::ZlibDecoder;
use thiserror::Error;

#[cfg(not(any(unix, windows)))]
use crate::mmap::ImmutableFileRole;
use crate::mmap::ImmutableMmap;

const MAGIC: u32 = 0xcafe_dada;
const COMPRESSED_MAGIC: u32 = 0xcafe_fafa;
const HASH_SEED: u32 = 0x0100_0193;
const HEADER_SIZE: usize = 28;
const COMPRESSED_HEADER: usize = 29;
const MAX_RESOURCE: usize = 256 * 1024 * 1024;

/// Failure opening or reading a JDK image.
#[derive(Debug, Error)]
pub enum JimageError {
    /// The image could not be opened.
    #[error("cannot open jimage: {0}")]
    Io(#[from] io::Error),
    /// The image contains an invalid or unsupported structure.
    #[error("invalid jimage: {0}")]
    Invalid(&'static str),
}

#[derive(Debug, Clone, Copy)]
enum Endian {
    Little,
    Big,
}

#[derive(Debug)]
enum ImageBacking {
    Mapped(ImmutableMmap),
    #[cfg(any(unix, windows))]
    File {
        file: std::fs::File,
        directory: Box<[u8]>,
        len: u64,
    },
}

impl ImageBacking {
    fn directory(&self) -> &[u8] {
        match self {
            Self::Mapped(map) => map.as_bytes(),
            #[cfg(any(unix, windows))]
            Self::File { directory, .. } => directory,
        }
    }

    fn resource(&self, start: usize, end: usize) -> Result<Cow<'_, [u8]>, JimageError> {
        match self {
            Self::Mapped(map) => Ok(Cow::Borrowed(
                map.as_bytes()
                    .get(start..end)
                    .ok_or(JimageError::Invalid("resource outside image"))?,
            )),
            #[cfg(any(unix, windows))]
            Self::File { file, len, .. } => {
                if end as u64 > *len || end - start > MAX_RESOURCE {
                    return Err(JimageError::Invalid("resource outside image or too large"));
                }
                let mut data = vec![0; end - start];
                #[cfg(any(unix, windows))]
                read_exact_at(file, &mut data, start as u64)?;
                Ok(Cow::Owned(data))
            }
        }
    }
}

#[cfg(unix)]
fn read_exact_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    file.read_exact_at(buf, offset)
}

#[cfg(windows)]
fn read_exact_at(file: &std::fs::File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt as _;

    // Every read specifies its own offset; the shared file cursor is never used.
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => {
                buf = &mut buf[count..];
                offset += count as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// An image and its immutable perfect-hash directory.
#[derive(Debug)]
pub struct JimageArchive {
    backing: ImageBacking,
    endian: Endian,
    table_len: usize,
    offsets: usize,
    locations: usize,
    strings: usize,
    resources: usize,
    ancestor_packages: OnceLock<HashSet<Box<str>>>,
}

#[derive(Default)]
struct Location {
    module: usize,
    parent: usize,
    base: usize,
    extension: usize,
    offset: usize,
    compressed: usize,
    uncompressed: usize,
}

impl JimageArchive {
    /// Opens an immutable JDK image without decompressing its resources.
    ///
    /// # Errors
    /// Returns an error if the file or its directory is invalid.
    pub fn open(path: &Path) -> Result<Self, JimageError> {
        let _span = jux_base::trace::span("classfile_index", "jimage_open");
        #[cfg(any(unix, windows))]
        {
            let mut file = std::fs::File::open(path)?;
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                return Err(JimageError::Invalid("not a regular file"));
            }
            let mut header = [0; HEADER_SIZE];
            file.read_exact(&mut header)?;
            let magic = u32::from_le_bytes(
                header[..4]
                    .try_into()
                    .map_err(|_| JimageError::Invalid("short header"))?,
            );
            let endian = if magic == MAGIC {
                Endian::Little
            } else if magic.swap_bytes() == MAGIC {
                Endian::Big
            } else {
                return Err(JimageError::Invalid("bad magic"));
            };
            let table = u32_at(&header, 16, endian)? as usize;
            let size = HEADER_SIZE
                .checked_add(
                    table
                        .checked_mul(8)
                        .ok_or(JimageError::Invalid("table overflow"))?,
                )
                .and_then(|v| v.checked_add(u32_at(&header, 20, endian).ok()? as usize))
                .and_then(|v| v.checked_add(u32_at(&header, 24, endian).ok()? as usize))
                .ok_or(JimageError::Invalid("table overflow"))?;
            if size as u64 > metadata.len() || size > MAX_RESOURCE {
                return Err(JimageError::Invalid("directory outside image or too large"));
            }
            let mut directory = vec![0; size];
            directory[..HEADER_SIZE].copy_from_slice(&header);
            file.read_exact(&mut directory[HEADER_SIZE..])?;
            Self::from_image(ImageBacking::File {
                file,
                directory: directory.into_boxed_slice(),
                len: metadata.len(),
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            Self::from_backing(ImmutableMmap::open(path, ImmutableFileRole::JdkJimage)?)
        }
    }

    /// Indexes an already acquired immutable image backing.
    ///
    /// # Errors
    /// Returns an error if the image directory is invalid.
    pub fn from_backing(map: ImmutableMmap) -> Result<Self, JimageError> {
        Self::from_image(ImageBacking::Mapped(map))
    }

    fn from_image(backing: ImageBacking) -> Result<Self, JimageError> {
        let bytes = backing.directory();
        let magic: [u8; 4] = bytes
            .get(..4)
            .ok_or(JimageError::Invalid("short header"))?
            .try_into()
            .map_err(|_| JimageError::Invalid("short header"))?;
        let endian = if u32::from_le_bytes(magic) == MAGIC {
            Endian::Little
        } else if u32::from_be_bytes(magic) == MAGIC {
            Endian::Big
        } else {
            return Err(JimageError::Invalid("bad magic"));
        };
        let version = u32_at(bytes, 4, endian)?;
        if version >> 16 != 1 {
            return Err(JimageError::Invalid("unsupported version"));
        }
        let table_len = usize::try_from(u32_at(bytes, 16, endian)?)
            .map_err(|_| JimageError::Invalid("table size"))?;
        if table_len == 0 {
            return Err(JimageError::Invalid("empty hash table"));
        }
        let table_bytes = table_len
            .checked_mul(4)
            .ok_or(JimageError::Invalid("table overflow"))?;
        let offsets = HEADER_SIZE
            .checked_add(table_bytes)
            .ok_or(JimageError::Invalid("table overflow"))?;
        let locations = offsets
            .checked_add(table_bytes)
            .ok_or(JimageError::Invalid("table overflow"))?;
        let strings = locations
            .checked_add(u32_at(bytes, 20, endian)? as usize)
            .ok_or(JimageError::Invalid("table overflow"))?;
        let resources = strings
            .checked_add(u32_at(bytes, 24, endian)? as usize)
            .ok_or(JimageError::Invalid("table overflow"))?;
        if resources > bytes.len() {
            return Err(JimageError::Invalid("directory outside image"));
        }
        Ok(Self {
            backing,
            endian,
            table_len,
            offsets,
            locations,
            strings,
            resources,
            ancestor_packages: OnceLock::new(),
        })
    }

    /// Reads a resource using the image's perfect hash table.
    ///
    /// # Errors
    /// Returns an error for malformed locations or compressed data.
    pub fn read_resource(&self, path: &str) -> Result<Option<Cow<'_, [u8]>>, JimageError> {
        let data = self.backing.directory();
        let bucket = hash(path.as_bytes(), HASH_SEED) as usize % self.table_len;
        let raw_redirect = u32_at(data, HEADER_SIZE + bucket * 4, self.endian)?;
        let redirect = i32::from_ne_bytes(raw_redirect.to_ne_bytes());
        if redirect == 0 {
            return Ok(None);
        }
        let slot = if redirect < 0 {
            usize::try_from(-1_i64 - i64::from(redirect))
                .map_err(|_| JimageError::Invalid("hash slot overflow"))?
        } else {
            hash(path.as_bytes(), raw_redirect) as usize % self.table_len
        };
        if slot >= self.table_len {
            return Err(JimageError::Invalid("hash slot outside table"));
        }
        let location = u32_at(data, self.offsets + slot * 4, self.endian)? as usize;
        let attrs = self.location(location)?;
        if !self.matches(&attrs, path)? {
            return Ok(None);
        }
        let size = if attrs.compressed == 0 {
            attrs.uncompressed
        } else {
            attrs.compressed
        };
        let start = self
            .resources
            .checked_add(attrs.offset)
            .ok_or(JimageError::Invalid("resource offset overflow"))?;
        let end = start
            .checked_add(size)
            .ok_or(JimageError::Invalid("resource size overflow"))?;
        let raw = self.backing.resource(start, end)?;
        if attrs.compressed == 0 {
            return Ok(Some(raw));
        }
        let mut current = raw;
        for _ in 0..16 {
            let bytes = current.as_ref();
            if bytes.len() < COMPRESSED_HEADER || u32_at(bytes, 0, self.endian)? != COMPRESSED_MAGIC
            {
                return Err(JimageError::Invalid("missing compressed header"));
            }
            let compressed = usize::try_from(u64_at(bytes, 4, self.endian)?)
                .map_err(|_| JimageError::Invalid("compressed size"))?;
            let expected = usize::try_from(u64_at(bytes, 12, self.endian)?)
                .map_err(|_| JimageError::Invalid("uncompressed size"))?;
            if expected > MAX_RESOURCE {
                return Err(JimageError::Invalid("resource too large"));
            }
            let name = self.string(u32_at(bytes, 20, self.endian)? as usize)?;
            let terminal = bytes[28];
            if terminal > 1 {
                return Err(JimageError::Invalid("invalid terminal flag"));
            }
            let payload = bytes
                .get(
                    COMPRESSED_HEADER
                        ..COMPRESSED_HEADER
                            .checked_add(compressed)
                            .ok_or(JimageError::Invalid("compressed size overflow"))?,
                )
                .ok_or(JimageError::Invalid("compressed resource truncated"))?;
            let output = match name {
                b"zip" => {
                    let mut out = Vec::new();
                    ZlibDecoder::new(payload)
                        .take((expected as u64) + 1)
                        .read_to_end(&mut out)?;
                    out
                }
                b"compact-cp" => self.expand_constant_pool(payload)?,
                _ => return Err(JimageError::Invalid("unknown decompressor")),
            };
            if output.len() != expected {
                return Err(JimageError::Invalid("decompressed size mismatch"));
            }
            current = Cow::Owned(output);
            if terminal == 1 {
                if current.len() != attrs.uncompressed {
                    return Err(JimageError::Invalid("resource size mismatch"));
                }
                return Ok(Some(current));
            }
        }
        Err(JimageError::Invalid("too many compression layers"))
    }

    /// Reads a class from a named module.
    ///
    /// # Errors
    /// Returns an error if the resource is malformed or cannot be decompressed.
    pub fn read_class(
        &self,
        module: &str,
        internal_name: &str,
    ) -> Result<Option<Cow<'_, [u8]>>, JimageError> {
        self.read_resource(&format!("/{module}/{internal_name}.class"))
    }

    /// Whether the image contains a class in a descendant of an internal package.
    ///
    /// # Errors
    /// Returns an error if the image directory is malformed.
    pub fn has_descendant_package(&self, package: &str) -> Result<bool, JimageError> {
        if let Some(packages) = self.ancestor_packages.get() {
            return Ok(packages.contains(package));
        }
        let mut packages = HashSet::new();
        for slot in 0..self.table_len {
            let offset = u32_at(
                self.backing.directory(),
                self.offsets + slot * 4,
                self.endian,
            )? as usize;
            if offset == 0 {
                continue;
            }
            let location = self.location(offset)?;
            if self.string(location.extension)? != b"class" {
                continue;
            }
            let mut parent = std::str::from_utf8(self.string(location.parent)?)
                .map_err(|_| JimageError::Invalid("invalid package name"))?;
            while let Some((ancestor, _)) = parent.rsplit_once('/') {
                if !packages.contains(ancestor) {
                    packages.insert(Box::<str>::from(ancestor));
                }
                parent = ancestor;
            }
        }
        let found = packages.contains(package);
        let _ = self.ancestor_packages.set(packages);
        Ok(found)
    }

    /// Lists modules owning a dotted package name.
    ///
    /// # Errors
    /// Returns an error if the package resource is malformed.
    pub fn modules_for_package(&self, package: &str) -> Result<Vec<String>, JimageError> {
        let Some(raw) = self.read_resource(&format!("/packages/{package}"))? else {
            return Ok(Vec::new());
        };
        if raw.len() % 8 != 0 {
            return Err(JimageError::Invalid("invalid package index"));
        }
        let mut modules = Vec::new();
        for chunk in raw.as_chunks::<8>().0 {
            if u32_at(chunk, 0, self.endian)? == 0 {
                let name = self.string(u32_at(chunk, 4, self.endian)? as usize)?;
                modules.push(
                    std::str::from_utf8(name)
                        .map_err(|_| JimageError::Invalid("invalid module name"))?
                        .to_owned(),
                );
            }
        }
        Ok(modules)
    }

    /// Lists class names in an internal package without reading class resources.
    ///
    /// # Errors
    /// Returns an error if the image directory is malformed.
    pub fn package_classes(
        &self,
        module: &str,
        internal_package: &str,
    ) -> Result<Vec<String>, JimageError> {
        let mut result = Vec::new();
        for slot in 0..self.table_len {
            let offset = u32_at(
                self.backing.directory(),
                self.offsets + slot * 4,
                self.endian,
            )? as usize;
            if offset == 0 {
                continue;
            }
            let location = self.location(offset)?;
            if self.string(location.module)? == module.as_bytes()
                && self.string(location.parent)? == internal_package.as_bytes()
                && self.string(location.extension)? == b"class"
            {
                let base = std::str::from_utf8(self.string(location.base)?)
                    .map_err(|_| JimageError::Invalid("invalid class name"))?;
                result.push(if internal_package.is_empty() {
                    base.to_owned()
                } else {
                    format!("{internal_package}/{base}")
                });
            }
        }
        result.sort_unstable();
        result.dedup();
        Ok(result)
    }

    /// Lists module and internal class names for a package without reading resources.
    ///
    /// # Errors
    /// Returns an error if the image directory is malformed.
    pub fn classes_in_package(
        &self,
        internal_package: &str,
    ) -> Result<Vec<(String, String)>, JimageError> {
        self.directory_classes(Some(internal_package))
    }

    pub(crate) fn directory_classes(
        &self,
        package: Option<&str>,
    ) -> Result<Vec<(String, String)>, JimageError> {
        let mut result = Vec::new();
        for slot in 0..self.table_len {
            let offset = u32_at(
                self.backing.directory(),
                self.offsets + slot * 4,
                self.endian,
            )? as usize;
            if offset == 0 {
                continue;
            }
            let location = self.location(offset)?;
            let internal_package = std::str::from_utf8(self.string(location.parent)?)
                .map_err(|_| JimageError::Invalid("invalid package name"))?;
            if package.is_some_and(|p| p != internal_package)
                || self.string(location.extension)? != b"class"
            {
                continue;
            }
            let module = std::str::from_utf8(self.string(location.module)?)
                .map_err(|_| JimageError::Invalid("invalid module name"))?;
            let base = std::str::from_utf8(self.string(location.base)?)
                .map_err(|_| JimageError::Invalid("invalid class name"))?;
            if module.is_empty() {
                continue;
            }
            let name = if internal_package.is_empty() {
                base.to_owned()
            } else {
                format!("{internal_package}/{base}")
            };
            result.push((module.to_owned(), name));
        }
        result.sort_unstable();
        result.dedup();
        Ok(result)
    }

    /// Lists modules from the image directory without reading resources.
    ///
    /// # Errors
    /// Returns an error if the image directory is malformed.
    pub fn all_module_names(&self) -> Result<Vec<String>, JimageError> {
        let mut names = Vec::new();
        for slot in 0..self.table_len {
            let offset = u32_at(
                self.backing.directory(),
                self.offsets + slot * 4,
                self.endian,
            )? as usize;
            if offset == 0 {
                continue;
            }
            let location = self.location(offset)?;
            let module = self.string(location.module)?;
            if !module.is_empty() && module != b"packages" && module != b"modules" {
                names.push(
                    std::str::from_utf8(module)
                        .map_err(|_| JimageError::Invalid("invalid module name"))?
                        .to_owned(),
                );
            }
        }
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    fn string(&self, offset: usize) -> Result<&[u8], JimageError> {
        let start = self
            .strings
            .checked_add(offset)
            .ok_or(JimageError::Invalid("string offset overflow"))?;
        let tail = self
            .backing
            .directory()
            .get(start..self.resources)
            .ok_or(JimageError::Invalid("string outside table"))?;
        let end = tail
            .iter()
            .position(|&b| b == 0)
            .ok_or(JimageError::Invalid("unterminated string"))?;
        Ok(&tail[..end])
    }
    fn location(&self, offset: usize) -> Result<Location, JimageError> {
        let start = self
            .locations
            .checked_add(offset)
            .ok_or(JimageError::Invalid("location overflow"))?;
        let data = self
            .backing
            .directory()
            .get(start..self.strings)
            .ok_or(JimageError::Invalid("location outside table"))?;
        let mut pos = 0;
        let mut result = Location::default();
        loop {
            let head = *data
                .get(pos)
                .ok_or(JimageError::Invalid("unterminated location"))?;
            pos += 1;
            let kind = head >> 3;
            if kind == 0 {
                return Ok(result);
            }
            let len = usize::from((head & 7) + 1);
            let bytes = data
                .get(pos..pos + len)
                .ok_or(JimageError::Invalid("truncated location"))?;
            pos += len;
            let mut value = 0_u64;
            for &b in bytes {
                value = (value << 8) | u64::from(b);
            }
            let value = usize::try_from(value)
                .map_err(|_| JimageError::Invalid("location value overflow"))?;
            match kind {
                1 => result.module = value,
                2 => result.parent = value,
                3 => result.base = value,
                4 => result.extension = value,
                5 => result.offset = value,
                6 => result.compressed = value,
                7 => result.uncompressed = value,
                _ => return Err(JimageError::Invalid("unknown location attribute")),
            }
        }
    }
    fn matches(&self, loc: &Location, path: &str) -> Result<bool, JimageError> {
        let mut full = Vec::with_capacity(path.len());
        for offset in [loc.module, loc.parent, loc.base] {
            let part = self.string(offset)?;
            if !part.is_empty() {
                full.push(b'/');
                full.extend_from_slice(part);
            }
        }
        let ext = self.string(loc.extension)?;
        if !ext.is_empty() {
            full.push(b'.');
            full.extend_from_slice(ext);
        }
        Ok(full == path.as_bytes())
    }
    fn expand_constant_pool(&self, bytes: &[u8]) -> Result<Vec<u8>, JimageError> {
        let mut cursor = Cursor { bytes, pos: 0 };
        let mut out = Vec::with_capacity(bytes.len());
        out.extend_from_slice(cursor.take(8)?);
        let count_bytes = cursor.take(2)?;
        let count = u16::from_be_bytes([count_bytes[0], count_bytes[1]]);
        out.extend_from_slice(count_bytes);
        let mut index = 1;
        while index < count {
            let tag = cursor.byte()?;
            index += 1;
            match tag {
                23 => {
                    let string_index = cursor.index()?;
                    push_utf(&mut out, self.string(string_index)?)?;
                }
                25 => {
                    let descriptor = self.string(cursor.index()?)?;
                    let len = cursor.index()?;
                    let flow = cursor.take(len)?;
                    let mut indexes = Cursor {
                        bytes: flow,
                        pos: 0,
                    };
                    let mut expanded = Vec::new();
                    for &b in descriptor {
                        expanded.push(b);
                        if b == b'L' {
                            let package = self.string(indexes.index()?)?;
                            if !package.is_empty() {
                                expanded.extend_from_slice(package);
                                expanded.push(b'/');
                            }
                            expanded.extend_from_slice(self.string(indexes.index()?)?);
                        }
                    }
                    if indexes.pos != flow.len() {
                        return Err(JimageError::Invalid("extra descriptor indexes"));
                    }
                    push_utf(&mut out, &expanded)?;
                }
                1 => {
                    let size = cursor.take(2)?;
                    let len = usize::from(u16::from_be_bytes([size[0], size[1]]));
                    out.push(tag);
                    out.extend_from_slice(size);
                    out.extend_from_slice(cursor.take(len)?);
                }
                _ => {
                    let len = match tag {
                        3 | 4 | 9..=12 | 17 | 18 => 4,
                        5 | 6 => {
                            index += 1;
                            8
                        }
                        7 | 8 | 16 | 19 | 20 => 2,
                        15 => 3,
                        _ => return Err(JimageError::Invalid("unknown constant pool tag")),
                    };
                    out.push(tag);
                    out.extend_from_slice(cursor.take(len)?);
                }
            }
            if out.len() > MAX_RESOURCE {
                return Err(JimageError::Invalid("resource too large"));
            }
        }
        out.extend_from_slice(cursor.take(bytes.len() - cursor.pos)?);
        Ok(out)
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Cursor<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], JimageError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(JimageError::Invalid("offset overflow"))?;
        let value = self
            .bytes
            .get(self.pos..end)
            .ok_or(JimageError::Invalid("truncated resource"))?;
        self.pos = end;
        Ok(value)
    }
    fn byte(&mut self) -> Result<u8, JimageError> {
        Ok(self.take(1)?[0])
    }
    fn index(&mut self) -> Result<usize, JimageError> {
        let first = self.byte()?;
        let length = if first & 0x80 != 0 {
            usize::from((first >> 5) & 3)
        } else {
            4
        };
        if length == 0 {
            return Err(JimageError::Invalid("invalid compressed index"));
        }
        let mut result = usize::from(if first & 0x80 != 0 { first & 31 } else { first });
        for &b in self.take(length - 1)? {
            result = (result << 8) | usize::from(b);
        }
        Ok(result)
    }
}
fn push_utf(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), JimageError> {
    let len = u16::try_from(bytes.len()).map_err(|_| JimageError::Invalid("constant too long"))?;
    out.push(1);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}
fn hash(bytes: &[u8], seed: u32) -> u32 {
    bytes
        .iter()
        .fold(seed, |h, &b| h.wrapping_mul(HASH_SEED) ^ u32::from(b))
        & 0x7fff_ffff
}
fn u32_at(bytes: &[u8], offset: usize, endian: Endian) -> Result<u32, JimageError> {
    let value: [u8; 4] = bytes
        .get(
            offset
                ..offset
                    .checked_add(4)
                    .ok_or(JimageError::Invalid("offset overflow"))?,
        )
        .ok_or(JimageError::Invalid("truncated integer"))?
        .try_into()
        .map_err(|_| JimageError::Invalid("truncated integer"))?;
    Ok(match endian {
        Endian::Little => u32::from_le_bytes(value),
        Endian::Big => u32::from_be_bytes(value),
    })
}
fn u64_at(bytes: &[u8], offset: usize, endian: Endian) -> Result<u64, JimageError> {
    let value: [u8; 8] = bytes
        .get(
            offset
                ..offset
                    .checked_add(8)
                    .ok_or(JimageError::Invalid("offset overflow"))?,
        )
        .ok_or(JimageError::Invalid("truncated integer"))?
        .try_into()
        .map_err(|_| JimageError::Invalid("truncated integer"))?;
    Ok(match endian {
        Endian::Little => u64::from_le_bytes(value),
        Endian::Big => u64::from_be_bytes(value),
    })
}

#[cfg(test)]
mod tests {
    use super::JimageArchive;
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    fn header(name: u32, payload: &[u8], size: usize, terminal: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0xcafe_fafa_u32.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        out.extend_from_slice(&(size as u64).to_le_bytes());
        out.extend_from_slice(&name.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.push(u8::from(terminal));
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn chained_zip_and_compact_constant_pool() {
        let strings = b"\0m\0X\0class\0zip\0compact-cp\0hello\0";
        let mut compact = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52, 0, 2, 23, 0xba];
        compact.extend_from_slice(&[0, 0]);
        let expected = [
            0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52, 0, 2, 1, 0, 5, b'h', b'e', b'l', b'l', b'o', 0, 0,
        ];
        let inner = header(15, &compact, expected.len(), true);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&inner).expect("write compressed fixture");
        let zipped = encoder.finish().expect("finish compressed fixture");
        let payload = header(11, &zipped, inner.len(), false);
        let location = [
            0,
            8,
            1,
            24,
            3,
            32,
            5,
            48,
            u8::try_from(payload.len()).expect("fixture compressed size fits"),
            56,
            u8::try_from(expected.len()).expect("fixture class size fits"),
            0,
        ];
        let mut image = Vec::new();
        for value in [
            0xcafe_dada_u32,
            0x0001_0000,
            0,
            1,
            1,
            u32::try_from(location.len()).expect("fixture location size fits"),
            u32::try_from(strings.len()).expect("fixture string size fits"),
            u32::MAX,
            1,
        ] {
            image.extend_from_slice(&value.to_le_bytes());
        }
        image.extend_from_slice(&location);
        image.extend_from_slice(strings);
        image.extend_from_slice(&payload);
        let temp = tempfile::tempdir().expect("temporary directory");
        let path = temp.path().join("modules");
        std::fs::write(&path, image).expect("write image fixture");
        let archive = JimageArchive::open(&path).expect("open image fixture");
        assert_eq!(archive.all_module_names().expect("module directory"), ["m"]);
        assert_eq!(
            archive.package_classes("m", "").expect("package directory"),
            ["X"]
        );
        assert_eq!(
            archive.classes_in_package("").expect("all package entries"),
            [("m".to_owned(), "X".to_owned())]
        );
        let result = archive
            .read_class("m", "X")
            .expect("decompress image")
            .expect("find class");
        assert_eq!(
            result.as_ref(),
            expected,
            "chained decompression must reconstruct a normal constant pool"
        );
    }
}
