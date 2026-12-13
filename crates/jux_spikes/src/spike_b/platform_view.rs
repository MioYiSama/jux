//! Pure-Rust JEP 247 platform API readers (`$JDK_HOME/lib/ct.sym` and
//! `$JDK_HOME/lib/modules` `jimage`).
//!
//! Enforces Contract 1:
//! - [`PlatformApiMode::HistoricalRelease`] reads **only** `$JDK_HOME/lib/ct.sym`.
//! - [`PlatformApiMode::CurrentRelease`] reads `$JDK_HOME/lib/modules` (`jimage`)
//!   and enforces unqualified JPMS module exports (never relies on `ct.sym`
//!   containing stubs for the host JDK's own release).
//! - [`PlatformApiMode::SourceTargetOnly`] reads `$JDK_HOME/lib/modules` (`jimage`)
//!   without JPMS encapsulation restrictions (matching `javac -source 8 -target 8`).

use std::fs::{self, File};
use std::io::Read as _;
use std::path::Path;

use jux_base::{PlatformApiMode, ReleaseTarget};
use thiserror::Error;
use zip::ZipArchive;

use super::classfile::{ClassSummary, ClassfileError, parse_class_summary};

const JIMAGE_MAGIC: u32 = 0xCAFE_DADA;
const JIMAGE_HASH_MULTIPLIER: u32 = 0x0100_0193;
const JIMAGE_HEADER_SIZE: usize = 28;

const ATTR_MODULE: u8 = 1;
const ATTR_PARENT: u8 = 2;
const ATTR_BASE: u8 = 3;
const ATTR_EXTENSION: u8 = 4;
const ATTR_OFFSET: u8 = 5;
const ATTR_COMPRESSED: u8 = 6;
const ATTR_UNCOMPRESSED: u8 = 7;

/// Backing store queried by [`check_platform_api_visibility`] for a given [`PlatformApiMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformBackend {
    /// `$JDK_HOME/lib/ct.sym` historical release stubs.
    CtSym,
    /// `$JDK_HOME/lib/modules` (`jimage`) with JPMS export enforcement.
    HostJimageExportedOnly,
    /// `$JDK_HOME/lib/modules` (`jimage`) without JPMS encapsulation checks.
    HostJimageUnrestricted,
}

/// Result of querying whether a platform class (and optional method) is visible
/// under a [`PlatformApiMode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformLookupOutcome {
    /// Which physical JDK container was consulted.
    pub backend: PlatformBackend,
    /// Whether the target class/method is visible to user code.
    pub visible: bool,
}

/// Errors encountered while reading `$JDK_HOME/lib/ct.sym` or `lib/modules`.
#[derive(Debug, Error)]
pub enum PlatformViewError {
    /// I/O error opening or reading JDK runtime files.
    #[error("I/O error accessing JDK platform files: {0}")]
    Io(#[from] std::io::Error),
    /// ZIP decoding error reading `lib/ct.sym`.
    #[error("failed reading ct.sym archive: {0}")]
    Zip(#[from] zip::result::ZipError),
    /// Classfile decoding error on a `.sig` or `.class` resource.
    #[error("failed decoding platform classfile: {0}")]
    Classfile(#[from] ClassfileError),
    /// Invalid or unsupported `jimage` (`lib/modules`) header.
    #[error("invalid jimage header in lib/modules: {0}")]
    InvalidJimage(String),
    /// Unsupported mode in this narrow spike (explicit bootclasspath).
    #[error("explicit bootclasspath inspection is outside Spike B scope")]
    UnsupportedMode,
    /// Release feature number cannot be encoded as a single JEP 247 `ct.sym` code.
    #[error("release {0} cannot be mapped to a ct.sym version code")]
    InvalidCtSymRelease(ReleaseTarget),
}

/// Evaluates whether `internal_class` (for example `"java/util/List"`) and an
/// optional `method_name` (for example `Some("of")`) are visible under `mode`
/// on `jdk_home`.
///
/// # Errors
///
/// Returns [`PlatformViewError`] if `ct.sym` or `lib/modules` cannot be read.
pub fn check_platform_api_visibility(
    jdk_home: &Path,
    mode: PlatformApiMode,
    internal_class: &str,
    method_name: Option<&str>,
) -> Result<PlatformLookupOutcome, PlatformViewError> {
    match mode {
        PlatformApiMode::HistoricalRelease(target) => {
            let class = lookup_in_ct_sym(jdk_home, target, internal_class)?;
            let visible = match (class, method_name) {
                (None, _) => false,
                (Some(_), None) => true,
                (Some(summary), Some(m)) => summary.has_accessible_method(m),
            };
            Ok(PlatformLookupOutcome {
                backend: PlatformBackend::CtSym,
                visible,
            })
        }
        PlatformApiMode::CurrentRelease(_target) => {
            let jimage = Jimage::open(&jdk_home.join("lib").join("modules"))?;
            let class = jimage.lookup_class(internal_class, ExportPolicy::EnforceUnqualified)?;
            let visible = match (class, method_name) {
                (None, _) => false,
                (Some(_), None) => true,
                (Some(summary), Some(m)) => summary.has_accessible_method(m),
            };
            Ok(PlatformLookupOutcome {
                backend: PlatformBackend::HostJimageExportedOnly,
                visible,
            })
        }
        PlatformApiMode::SourceTargetOnly { .. } => {
            let jimage = Jimage::open(&jdk_home.join("lib").join("modules"))?;
            let class = jimage.lookup_class(internal_class, ExportPolicy::AllowAllPackages)?;
            let visible = match (class, method_name) {
                (None, _) => false,
                (Some(_), None) => true,
                (Some(summary), Some(m)) => summary.has_accessible_method(m),
            };
            Ok(PlatformLookupOutcome {
                backend: PlatformBackend::HostJimageUnrestricted,
                visible,
            })
        }
        _ => Err(PlatformViewError::UnsupportedMode),
    }
}

/// Intentionally **broken** platform lookup that wrongly shares the historical
/// `ct.sym` view across `--release 8` and `-source 8 -target 8` (or tries to
/// look up the host JDK's own release in `ct.sym`), used exclusively for the
/// Spike B self-check red test.
///
/// # Errors
///
/// Returns [`PlatformViewError`] if `ct.sym` cannot be read.
pub fn check_platform_api_buggy_shared_ct_sym(
    jdk_home: &Path,
    target_release: ReleaseTarget,
    internal_class: &str,
    method_name: Option<&str>,
) -> Result<PlatformLookupOutcome, PlatformViewError> {
    let class = lookup_in_ct_sym(jdk_home, target_release, internal_class)?;
    let visible = match (class, method_name) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(summary), Some(m)) => summary.has_accessible_method(m),
    };
    Ok(PlatformLookupOutcome {
        backend: PlatformBackend::CtSym,
        visible,
    })
}

fn ct_sym_release_char(release: ReleaseTarget) -> Result<char, PlatformViewError> {
    let feature = release.feature();
    match feature {
        8..=9 => Ok(char::from(b'0' + u8::try_from(feature).unwrap_or(0))),
        10..=35 => Ok(char::from(b'A' + u8::try_from(feature - 10).unwrap_or(0))),
        _ => Err(PlatformViewError::InvalidCtSymRelease(release)),
    }
}

fn lookup_in_ct_sym(
    jdk_home: &Path,
    release: ReleaseTarget,
    internal_class: &str,
) -> Result<Option<ClassSummary>, PlatformViewError> {
    let release_code = ct_sym_release_char(release)?;
    let ct_sym_path = jdk_home.join("lib").join("ct.sym");
    let file = File::open(&ct_sym_path)?;
    let mut archive = ZipArchive::new(file)?;
    let suffix = format!("/{internal_class}.sig");

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx)?;
        let name = entry.name()?;
        if !name.ends_with(&suffix) {
            continue;
        }
        let Some((version_mask, _rest)) = name.split_once('/') else {
            continue;
        };
        if version_mask.contains(release_code) {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf)?;
            return Ok(Some(parse_class_summary(&buf)?));
        }
    }

    Ok(None)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportPolicy {
    EnforceUnqualified,
    AllowAllPackages,
}

#[derive(Debug, Clone, Copy)]
enum Endian {
    Little,
    Big,
}

struct Jimage {
    data: Vec<u8>,
    endian: Endian,
    table_len: usize,
    redirect_offset: usize,
    offsets_offset: usize,
    locations_offset: usize,
    strings_offset: usize,
    resources_offset: usize,
}

impl Jimage {
    fn open(path: &Path) -> Result<Self, PlatformViewError> {
        let data = fs::read(path)?;
        if data.len() < JIMAGE_HEADER_SIZE {
            return Err(PlatformViewError::InvalidJimage(
                "file shorter than 28-byte header".to_owned(),
            ));
        }
        let le_magic = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let be_magic = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        let endian = if le_magic == JIMAGE_MAGIC {
            Endian::Little
        } else if be_magic == JIMAGE_MAGIC {
            Endian::Big
        } else {
            return Err(PlatformViewError::InvalidJimage(format!(
                "unexpected magic 0x{le_magic:08x}"
            )));
        };

        let table_len = read_u32_at(&data, 16, endian)? as usize;
        let locations_size = read_u32_at(&data, 20, endian)? as usize;
        let strings_size = read_u32_at(&data, 24, endian)? as usize;

        if table_len == 0 {
            return Err(PlatformViewError::InvalidJimage(
                "table length is zero".to_owned(),
            ));
        }

        let redirect_offset = JIMAGE_HEADER_SIZE;
        let offsets_offset = redirect_offset + table_len * 4;
        let locations_offset = offsets_offset + table_len * 4;
        let strings_offset = locations_offset + locations_size;
        let resources_offset = strings_offset + strings_size;

        if resources_offset > data.len() {
            return Err(PlatformViewError::InvalidJimage(
                "jimage table offsets exceed file size".to_owned(),
            ));
        }

        Ok(Self {
            data,
            endian,
            table_len,
            redirect_offset,
            offsets_offset,
            locations_offset,
            strings_offset,
            resources_offset,
        })
    }

    fn lookup_class(
        &self,
        internal_class: &str,
        policy: ExportPolicy,
    ) -> Result<Option<ClassSummary>, PlatformViewError> {
        let Some((internal_pkg, _simple_name)) = internal_class.rsplit_once('/') else {
            return Ok(None);
        };
        let dot_pkg = internal_pkg.replace('/', ".");
        let modules = self.modules_for_package(&dot_pkg)?;

        for module in modules {
            if policy == ExportPolicy::EnforceUnqualified
                && !self.module_exports_unqualified(&module, internal_pkg)?
            {
                continue;
            }
            let resource_path = format!("/{module}/{internal_class}.class");
            if let Some(bytes) = self.read_resource(&resource_path)? {
                return Ok(Some(parse_class_summary(bytes)?));
            }
        }

        Ok(None)
    }

    fn modules_for_package(&self, dot_pkg: &str) -> Result<Vec<String>, PlatformViewError> {
        let pkg_path = format!("/packages/{dot_pkg}");
        let Some(raw) = self.read_resource(&pkg_path)? else {
            return Ok(Vec::new());
        };
        let mut modules = Vec::new();
        for chunk in raw.as_chunks::<8>().0 {
            let flags = read_u32_slice(chunk, 0, self.endian);
            let name_offset = read_u32_slice(chunk, 4, self.endian) as usize;
            // `flags == 0` marks a non-empty package owner module in OpenJDK jimage.
            if flags == 0
                && let Some(mod_name) = self.read_string(name_offset)
            {
                modules.push(mod_name.to_owned());
            }
        }
        Ok(modules)
    }

    fn module_exports_unqualified(
        &self,
        module: &str,
        internal_pkg: &str,
    ) -> Result<bool, PlatformViewError> {
        let mod_info_path = format!("/{module}/module-info.class");
        let Some(bytes) = self.read_resource(&mod_info_path)? else {
            return Ok(false);
        };
        let summary = parse_class_summary(bytes)?;
        Ok(summary
            .unqualified_exports
            .iter()
            .any(|pkg| pkg == internal_pkg))
    }

    fn read_resource(&self, path: &str) -> Result<Option<&[u8]>, PlatformViewError> {
        let path_bytes = path.as_bytes();
        let hash = jimage_hash(path_bytes, JIMAGE_HASH_MULTIPLIER);
        let idx = (hash as usize) % self.table_len;
        let redirect = i32::from_ne_bytes(
            read_u32_at(&self.data, self.redirect_offset + idx * 4, self.endian)?.to_ne_bytes(),
        );
        if redirect == 0 {
            return Ok(None);
        }
        let slot = if redirect < 0 {
            usize::try_from(-1 - redirect).map_err(|_| {
                PlatformViewError::InvalidJimage("negative redirect overflow".to_owned())
            })?
        } else {
            let seed = u32::from_ne_bytes(redirect.to_ne_bytes());
            (jimage_hash(path_bytes, seed) as usize) % self.table_len
        };
        if slot >= self.table_len {
            return Ok(None);
        }

        let loc_rel =
            read_u32_at(&self.data, self.offsets_offset + slot * 4, self.endian)? as usize;
        let Some(attrs) = self.decode_location(loc_rel) else {
            return Ok(None);
        };

        // Verify reconstructed full path matches requested path (resolving hash collisions).
        if !self.matches_location(&attrs, path) {
            return Ok(None);
        }

        if attrs.compressed != 0 {
            return Err(PlatformViewError::InvalidJimage(format!(
                "compressed jimage resource not expected for {path}"
            )));
        }

        let start = self
            .resources_offset
            .checked_add(attrs.offset)
            .ok_or_else(|| {
                PlatformViewError::InvalidJimage("resource offset overflow".to_owned())
            })?;
        let end = start
            .checked_add(attrs.uncompressed)
            .ok_or_else(|| PlatformViewError::InvalidJimage("resource size overflow".to_owned()))?;
        let slice = self
            .data
            .get(start..end)
            .ok_or_else(|| PlatformViewError::InvalidJimage("resource out of bounds".to_owned()))?;
        Ok(Some(slice))
    }

    fn decode_location(&self, loc_rel: usize) -> Option<LocationAttrs> {
        let mut pos = self.locations_offset.checked_add(loc_rel)?;
        let mut attrs = LocationAttrs::default();

        while pos < self.strings_offset {
            let header = *self.data.get(pos)?;
            pos += 1;
            let kind = header >> 3;
            if kind == 0 {
                return Some(attrs);
            }
            let len = usize::from((header & 0x7) + 1);
            let mut val: u64 = 0;
            for _ in 0..len {
                val = (val << 8) | u64::from(*self.data.get(pos)?);
                pos += 1;
            }
            let val_usize = usize::try_from(val).ok()?;
            match kind {
                ATTR_MODULE => attrs.module = val_usize,
                ATTR_PARENT => attrs.parent = val_usize,
                ATTR_BASE => attrs.base = val_usize,
                ATTR_EXTENSION => attrs.extension = val_usize,
                ATTR_OFFSET => attrs.offset = val_usize,
                ATTR_COMPRESSED => attrs.compressed = val_usize,
                ATTR_UNCOMPRESSED => attrs.uncompressed = val_usize,
                _ => {}
            }
        }

        None
    }

    fn matches_location(&self, attrs: &LocationAttrs, expected_path: &str) -> bool {
        let module = self.read_string(attrs.module).unwrap_or("");
        let parent = self.read_string(attrs.parent).unwrap_or("");
        let base = self.read_string(attrs.base).unwrap_or("");
        let ext = self.read_string(attrs.extension).unwrap_or("");

        let mut reconstructed = String::with_capacity(expected_path.len());
        if !module.is_empty() {
            reconstructed.push('/');
            reconstructed.push_str(module);
        }
        if !parent.is_empty() {
            reconstructed.push('/');
            reconstructed.push_str(parent);
        }
        if !base.is_empty() {
            reconstructed.push('/');
            reconstructed.push_str(base);
        }
        if !ext.is_empty() {
            reconstructed.push('.');
            reconstructed.push_str(ext);
        }
        reconstructed == expected_path
    }

    fn read_string(&self, rel_offset: usize) -> Option<&str> {
        let start = self.strings_offset.checked_add(rel_offset)?;
        let tail = self.data.get(start..self.resources_offset)?;
        let nul = tail.iter().position(|&b| b == 0)?;
        std::str::from_utf8(&tail[..nul]).ok()
    }
}

#[derive(Debug, Default)]
struct LocationAttrs {
    module: usize,
    parent: usize,
    base: usize,
    extension: usize,
    offset: usize,
    compressed: usize,
    uncompressed: usize,
}

fn jimage_hash(bytes: &[u8], seed: u32) -> u32 {
    let mut h = seed;
    for &b in bytes {
        h = h.wrapping_mul(JIMAGE_HASH_MULTIPLIER) ^ u32::from(b);
    }
    h & 0x7FFF_FFFF
}

fn read_u32_at(data: &[u8], offset: usize, endian: Endian) -> Result<u32, PlatformViewError> {
    let slice = data.get(offset..offset + 4).ok_or_else(|| {
        PlatformViewError::InvalidJimage("header offset out of bounds".to_owned())
    })?;
    Ok(read_u32_slice(slice, 0, endian))
}

fn read_u32_slice(slice: &[u8], offset: usize, endian: Endian) -> u32 {
    let bytes = [
        slice[offset],
        slice[offset + 1],
        slice[offset + 2],
        slice[offset + 3],
    ];
    match endian {
        Endian::Little => u32::from_le_bytes(bytes),
        Endian::Big => u32::from_be_bytes(bytes),
    }
}
