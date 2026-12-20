//! Indexed access to JEP 247 historical signatures.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::path::Path;

use foldhash::fast::RandomState;
use thiserror::Error;

use crate::mmap::{ImmutableFileRole, ImmutableMmap};
use crate::zip_index::{ArchiveError, ZipIndex};

/// Failure opening or reading a historical signature archive.
#[derive(Debug, Error)]
pub enum CtSymError {
    /// The archive could not be opened.
    #[error("cannot open ct.sym: {0}")]
    Io(#[from] io::Error),
    /// The ZIP archive is malformed or cannot be decompressed.
    #[error("invalid ct.sym: {0}")]
    Archive(#[from] ArchiveError),
}

#[derive(Debug)]
struct Entry {
    versions: u64,
    module: Box<str>,
    index: usize,
}

/// A historical signature and its owning module.
pub type CtSymClass<'a> = (&'a str, Cow<'a, [u8]>);

/// Mapped signature archive with a release-independent class index.
#[derive(Debug)]
pub struct CtSymArchive {
    map: ImmutableMmap,
    zip: ZipIndex,
    entries: HashMap<Box<str>, Vec<Entry>, RandomState>,
    ancestor_packages: HashMap<Box<str>, u64, RandomState>,
    system_modules: Vec<(u64, usize)>,
    versions: u64,
}

impl CtSymArchive {
    /// Opens and indexes a JDK's immutable `ct.sym`.
    ///
    /// # Errors
    /// Returns an error if the file or its ZIP directory cannot be read.
    pub fn open(path: &Path) -> Result<Self, CtSymError> {
        let _span = jux_base::trace::span("classfile_index", "ct_sym_open");
        Self::from_backing(ImmutableMmap::open(path, ImmutableFileRole::JdkCtSym)?)
    }

    /// Indexes an already acquired immutable signature archive backing.
    ///
    /// # Errors
    /// Returns an error if the ZIP directory is invalid.
    pub fn from_backing(map: ImmutableMmap) -> Result<Self, CtSymError> {
        let zip = ZipIndex::parse(map.as_bytes())?;
        let mut entries: HashMap<Box<str>, Vec<Entry>, RandomState> = HashMap::default();
        let mut ancestor_packages: HashMap<Box<str>, u64, RandomState> = HashMap::default();
        let mut system_modules = Vec::new();
        let mut versions = 0;
        for (index, name) in zip.entries() {
            let Some((mask, rest)) = name.split_once('/') else {
                continue;
            };
            let bits = mask
                .bytes()
                .try_fold(0_u64, |bits, ch| {
                    let bit = release_bit(ch);
                    (bit != 0).then_some(bits | bit)
                })
                .unwrap_or(0);
            if bits == 0 {
                continue;
            }
            if rest == "system-modules" {
                system_modules.push((bits, index));
                continue;
            }
            let Some((module, class)) = rest.split_once('/') else {
                continue;
            };
            let Some(class) = class.strip_suffix(".sig") else {
                continue;
            };
            versions |= bits;
            if let Some((package, _)) = class.rsplit_once('/') {
                let mut ancestor = package;
                while let Some((parent, _)) = ancestor.rsplit_once('/') {
                    if let Some(mask) = ancestor_packages.get_mut(parent) {
                        *mask |= bits;
                    } else {
                        ancestor_packages.insert(parent.into(), bits);
                    }
                    ancestor = parent;
                }
            }
            entries.entry(class.into()).or_default().push(Entry {
                versions: bits,
                module: module.into(),
                index,
            });
        }
        Ok(Self {
            map,
            zip,
            entries,
            ancestor_packages,
            system_modules,
            versions,
        })
    }

    /// Whether the archive contains signatures for a release.
    pub fn supports_release(&self, release: u16) -> bool {
        release < 64 && self.versions & (1_u64 << release) != 0
    }

    /// Whether a historical release contains a class in a descendant package.
    pub fn has_descendant_package(&self, release: u16, internal_package: &str) -> bool {
        self.ancestor_packages
            .get(internal_package)
            .is_some_and(|mask| mask & 1_u64.checked_shl(u32::from(release)).unwrap_or(0) != 0)
    }

    /// Reads the legacy `system-modules` list used by JDK 17–23 for the host release.
    ///
    /// # Errors
    /// Returns an error if the list cannot be decompressed or is not UTF-8.
    pub fn system_modules(&self, release: u16) -> Result<Option<Vec<Box<str>>>, CtSymError> {
        let bit = 1_u64.checked_shl(u32::from(release)).unwrap_or(0);
        let Some((_, index)) = self.system_modules.iter().find(|(mask, _)| mask & bit != 0) else {
            return Ok(None);
        };
        let bytes = self.zip.read_entry(self.map.as_bytes(), *index)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| ArchiveError::Invalid("invalid ct.sym module list"))?;
        Ok(Some(
            text.lines()
                .filter(|line| !line.is_empty())
                .map(Into::into)
                .collect(),
        ))
    }

    /// Enumerates module owners and internal class names without decompressing entries.
    pub fn classes_in_package(&self, release: u16, internal_package: &str) -> Vec<(&str, &str)> {
        self.directory_classes(release, Some(internal_package))
    }

    pub(crate) fn directory_classes(
        &self,
        release: u16,
        filter: Option<&str>,
    ) -> Vec<(&str, &str)> {
        let bit = 1_u64.checked_shl(u32::from(release)).unwrap_or(0);
        let mut result = Vec::new();
        for (name, entries) in &self.entries {
            let (package, _) = name.rsplit_once('/').unwrap_or(("", name));
            if filter.is_none_or(|p| p == package) {
                for entry in entries.iter().filter(|entry| entry.versions & bit != 0) {
                    result.push((entry.module.as_ref(), name.as_ref()));
                }
            }
        }
        result.sort_unstable();
        result.dedup();
        result
    }

    /// Returns all module owners of a historical class and their signatures.
    ///
    /// # Errors
    /// Returns an error if an entry cannot be decompressed.
    pub fn lookup(
        &self,
        release: u16,
        internal_name: &str,
    ) -> Result<Vec<CtSymClass<'_>>, CtSymError> {
        let bit = if release < 64 { 1_u64 << release } else { 0 };
        let mut found = Vec::new();
        if let Some(entries) = self.entries.get(internal_name) {
            for entry in entries.iter().filter(|entry| entry.versions & bit != 0) {
                found.push((
                    entry.module.as_ref(),
                    self.zip.read_entry(self.map.as_bytes(), entry.index)?,
                ));
            }
        }
        Ok(found)
    }

    /// Reads a specific historical module descriptor.
    ///
    /// # Errors
    /// Returns an error if the signature cannot be decompressed.
    pub fn module_info(
        &self,
        release: u16,
        module: &str,
    ) -> Result<Option<Cow<'_, [u8]>>, CtSymError> {
        let bit = if release < 64 { 1_u64 << release } else { 0 };
        if let Some(entry) = self.entries.get("module-info").and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.versions & bit != 0 && entry.module.as_ref() == module)
        }) {
            return Ok(Some(self.zip.read_entry(self.map.as_bytes(), entry.index)?));
        }
        Ok(None)
    }
}

fn release_bit(ch: u8) -> u64 {
    let release = match ch {
        // JDK 17 stores some Java 7+ signatures under shared masks such as
        // 879A. The mask must decode in full even when targeting release 10.
        b'7'..=b'9' => ch - b'0',
        b'A'..=b'Z' => ch - b'A' + 10,
        _ => return 0,
    };
    1_u64 << release
}
