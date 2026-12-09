//! Minimal pure-Rust JVMS `.class` / `.sig` parser for Spike B.
//!
//! Extracts:
//! - Class/interface header, non-private fields (including `ConstantValue`
//!   literals), and non-private methods (ignoring `Code` bodies) for
//!   deterministic `PublicAbiFingerprint` computation;
//! - Unqualified exported packages from `module-info.class` `Module` attributes
//!   for JEP 247 `CurrentRelease` visibility checks.

use std::fs;
use std::path::Path;

use jux_base::{Digest, DigestHasher, SpecChannel};
use thiserror::Error;

const CLASS_MAGIC: u32 = 0xCAFE_BABE;
const ACC_PRIVATE: u16 = 0x0002;

/// Error decoding a `.class` or `.sig` binary.
#[derive(Debug, Error)]
pub enum ClassfileError {
    /// Unexpected end of bytecode buffer.
    #[error("unexpected EOF while decoding classfile")]
    UnexpectedEof,
    /// Invalid `0xCAFEBABE` classfile magic header.
    #[error("invalid classfile magic: 0x{0:08x}")]
    InvalidMagic(u32),
    /// Unknown constant pool tag.
    #[error("unknown constant pool tag: {0}")]
    UnknownConstantTag(u8),
    /// Constant pool index out of bounds or wrong entry type.
    #[error("invalid constant pool reference #{0}")]
    InvalidConstantPoolIndex(u16),
    /// Invalid UTF-8 in a constant pool UTF-8 entry.
    #[error("invalid UTF-8 in constant pool entry")]
    InvalidUtf8,
    /// Underlying I/O error reading a `.class` file.
    #[error("I/O error reading classfile: {0}")]
    Io(#[from] std::io::Error),
}

/// Decoded compile-time constant literal from a field's `ConstantValue` attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstantLiteral {
    /// `int`, `short`, `char`, `byte`, or `boolean` constant.
    Integer(i32),
    /// `long` constant.
    Long(i64),
    /// `float` constant stored as IEEE-754 raw bits for deterministic equality/hashing.
    FloatBits(u32),
    /// `double` constant stored as IEEE-754 raw bits for deterministic equality/hashing.
    DoubleBits(u64),
    /// `java.lang.String` constant.
    String(String),
}

/// Summary of a field declared in a classfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSummary {
    /// JVMS access flags.
    pub access_flags: u16,
    /// Field name.
    pub name: String,
    /// JVMS field descriptor.
    pub descriptor: String,
    /// `ConstantValue` attribute literal, if present.
    pub constant_value: Option<ConstantLiteral>,
}

/// Summary of a method declared in a classfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodSummary {
    /// JVMS access flags.
    pub access_flags: u16,
    /// Method name.
    pub name: String,
    /// JVMS method descriptor.
    pub descriptor: String,
}

/// Decoded ABI and module-export summary of a `.class` or `.sig` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassSummary {
    /// Classfile major version.
    pub major_version: u16,
    /// Classfile minor version.
    pub minor_version: u16,
    /// JVMS class access flags.
    pub access_flags: u16,
    /// Internal binary name of this class (e.g. `"java/util/List"`).
    pub this_class: String,
    /// Internal binary name of the superclass, if any.
    pub super_class: Option<String>,
    /// Internal binary names of implemented interfaces.
    pub interfaces: Vec<String>,
    /// Declared fields.
    pub fields: Vec<FieldSummary>,
    /// Declared methods.
    pub methods: Vec<MethodSummary>,
    /// Unqualified exported packages (internal slash form, e.g. `"java/util"`)
    /// parsed from `module-info.class`'s `Module` attribute.
    pub unqualified_exports: Vec<String>,
}

impl ClassSummary {
    /// Returns `true` if this class declares a non-private method named `name`.
    pub fn has_accessible_method(&self, name: &str) -> bool {
        self.methods
            .iter()
            .any(|m| (m.access_flags & ACC_PRIVATE) == 0 && m.name == name)
    }

    /// Feeds the public/protected ABI (including non-private `ConstantValue`
    /// attributes) canonically into `hasher`, ignoring private members and all
    /// method `Code` bodies.
    pub fn hash_public_abi(&self, hasher: &mut DigestHasher) {
        hasher.update_u16(self.access_flags);
        hasher.update_str(&self.this_class);
        hasher.update_str(self.super_class.as_deref().unwrap_or(""));

        hasher.update_u32(u32::try_from(self.interfaces.len()).unwrap_or(u32::MAX));
        for iface in &self.interfaces {
            hasher.update_str(iface);
        }

        let mut public_fields: Vec<&FieldSummary> = self
            .fields
            .iter()
            .filter(|f| (f.access_flags & ACC_PRIVATE) == 0)
            .collect();
        public_fields.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.descriptor.cmp(&b.descriptor))
        });

        hasher.update_u32(u32::try_from(public_fields.len()).unwrap_or(u32::MAX));
        for field in public_fields {
            hasher.update_u16(field.access_flags);
            hasher.update_str(&field.name);
            hasher.update_str(&field.descriptor);
            match &field.constant_value {
                None => {
                    hasher.update_u8(0);
                }
                Some(ConstantLiteral::Integer(v)) => {
                    hasher.update_u8(1);
                    hasher.update_u32(u32::from_ne_bytes(v.to_ne_bytes()));
                }
                Some(ConstantLiteral::Long(v)) => {
                    hasher.update_u8(2);
                    hasher.update_u64(u64::from_ne_bytes(v.to_ne_bytes()));
                }
                Some(ConstantLiteral::FloatBits(bits)) => {
                    hasher.update_u8(3);
                    hasher.update_u32(*bits);
                }
                Some(ConstantLiteral::DoubleBits(bits)) => {
                    hasher.update_u8(4);
                    hasher.update_u64(*bits);
                }
                Some(ConstantLiteral::String(s)) => {
                    hasher.update_u8(5);
                    hasher.update_str(s);
                }
            }
        }

        let mut public_methods: Vec<&MethodSummary> = self
            .methods
            .iter()
            .filter(|m| (m.access_flags & ACC_PRIVATE) == 0)
            .collect();
        public_methods.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.descriptor.cmp(&b.descriptor))
        });

        hasher.update_u32(u32::try_from(public_methods.len()).unwrap_or(u32::MAX));
        for method in public_methods {
            hasher.update_u16(method.access_flags);
            hasher.update_str(&method.name);
            hasher.update_str(&method.descriptor);
        }
    }
}

/// Computes a deterministic `PublicAbiFingerprint` for all `.class` files in
/// `output_dir`, namespaced by `spec_channel`.
///
/// Private members and method bytecode bodies are excluded; non-private
/// `ConstantValue` literals are explicitly included so modifying a
/// `public static final` constant always invalidates downstream compilations.
///
/// # Errors
///
/// Returns [`ClassfileError`] if reading or parsing any `.class` file fails.
pub fn compute_dir_public_abi(
    output_dir: &Path,
    spec_channel: &SpecChannel,
) -> Result<Digest, ClassfileError> {
    let mut class_files = Vec::new();
    collect_class_files(output_dir, output_dir, &mut class_files)?;
    class_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = DigestHasher::new_domain("jux.public_abi.v0");
    spec_channel.hash_into(&mut hasher);
    hasher.update_u32(u32::try_from(class_files.len()).unwrap_or(u32::MAX));

    for (rel_path, full_path) in class_files {
        let bytes = fs::read(&full_path)?;
        let summary = parse_class_summary(&bytes)?;
        hasher.update_str(&rel_path);
        summary.hash_public_abi(&mut hasher);
    }

    Ok(hasher.finalize())
}

fn collect_class_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, std::path::PathBuf)>,
) -> Result<(), std::io::Error> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_class_files(root, &path, out)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("class") {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
enum CpEntry {
    Empty,
    Utf8(String),
    Integer(i32),
    FloatBits(u32),
    Long(i64),
    DoubleBits(u64),
    Class(u16),
    String(u16),
    Package(u16),
    Other,
}

/// Decodes a JVMS `.class` or `ct.sym` `.sig` binary into a [`ClassSummary`].
///
/// # Errors
///
/// Returns [`ClassfileError`] if `bytes` is truncated or malformed.
pub fn parse_class_summary(bytes: &[u8]) -> Result<ClassSummary, ClassfileError> {
    let mut r = Reader::new(bytes);

    let magic = r.read_u32()?;
    if magic != CLASS_MAGIC {
        return Err(ClassfileError::InvalidMagic(magic));
    }

    let minor_version = r.read_u16()?;
    let major_version = r.read_u16()?;

    let cp = parse_constant_pool(&mut r)?;

    let access_flags = r.read_u16()?;
    let this_class_idx = r.read_u16()?;
    let super_class_idx = r.read_u16()?;

    let this_class = cp_class_name(&cp, this_class_idx)?.to_owned();
    let super_class = if super_class_idx == 0 {
        None
    } else {
        Some(cp_class_name(&cp, super_class_idx)?.to_owned())
    };

    let interfaces_count = usize::from(r.read_u16()?);
    let mut interfaces = Vec::with_capacity(interfaces_count);
    for _ in 0..interfaces_count {
        let iface_idx = r.read_u16()?;
        interfaces.push(cp_class_name(&cp, iface_idx)?.to_owned());
    }

    let fields_count = usize::from(r.read_u16()?);
    let mut fields = Vec::with_capacity(fields_count);
    for _ in 0..fields_count {
        let f_flags = r.read_u16()?;
        let f_name = cp_utf8(&cp, r.read_u16()?)?.to_owned();
        let f_desc = cp_utf8(&cp, r.read_u16()?)?.to_owned();
        let attrs_count = usize::from(r.read_u16()?);
        let mut constant_value = None;
        for _ in 0..attrs_count {
            let attr_name = cp_utf8(&cp, r.read_u16()?)?;
            let attr_len = r.read_u32()? as usize;
            let attr_bytes = r.read_bytes(attr_len)?;
            if attr_name == "ConstantValue" && attr_bytes.len() == 2 {
                let cv_idx = u16::from_be_bytes([attr_bytes[0], attr_bytes[1]]);
                constant_value = Some(cp_constant_literal(&cp, cv_idx)?);
            }
        }
        fields.push(FieldSummary {
            access_flags: f_flags,
            name: f_name,
            descriptor: f_desc,
            constant_value,
        });
    }

    let methods_count = usize::from(r.read_u16()?);
    let mut methods = Vec::with_capacity(methods_count);
    for _ in 0..methods_count {
        let m_flags = r.read_u16()?;
        let m_name = cp_utf8(&cp, r.read_u16()?)?.to_owned();
        let m_desc = cp_utf8(&cp, r.read_u16()?)?.to_owned();
        let attrs_count = usize::from(r.read_u16()?);
        for _ in 0..attrs_count {
            let _attr_name_idx = r.read_u16()?;
            let attr_len = r.read_u32()? as usize;
            r.skip(attr_len)?;
        }
        methods.push(MethodSummary {
            access_flags: m_flags,
            name: m_name,
            descriptor: m_desc,
        });
    }

    // Class attributes: decode `Module` attribute if present (for module-info.class).
    let class_attrs_count = usize::from(r.read_u16()?);
    let mut unqualified_exports = Vec::new();
    for _ in 0..class_attrs_count {
        let attr_name = cp_utf8(&cp, r.read_u16()?)?;
        let attr_len = r.read_u32()? as usize;
        let attr_bytes = r.read_bytes(attr_len)?;
        if attr_name == "Module" {
            unqualified_exports = parse_module_unqualified_exports(attr_bytes, &cp)?;
        }
    }

    Ok(ClassSummary {
        major_version,
        minor_version,
        access_flags,
        this_class,
        super_class,
        interfaces,
        fields,
        methods,
        unqualified_exports,
    })
}

fn parse_constant_pool(r: &mut Reader<'_>) -> Result<Vec<CpEntry>, ClassfileError> {
    let cp_count = usize::from(r.read_u16()?);
    let mut cp = vec![CpEntry::Empty; cp_count];
    let mut idx = 1;
    while idx < cp_count {
        let tag = r.read_u8()?;
        match tag {
            1 => {
                let len = usize::from(r.read_u16()?);
                let raw = r.read_bytes(len)?;
                cp[idx] = CpEntry::Utf8(decode_mutf8(raw)?);
                idx += 1;
            }
            3 => {
                cp[idx] = CpEntry::Integer(i32::from_ne_bytes(r.read_u32()?.to_ne_bytes()));
                idx += 1;
            }
            4 => {
                cp[idx] = CpEntry::FloatBits(r.read_u32()?);
                idx += 1;
            }
            5 => {
                cp[idx] = CpEntry::Long(i64::from_ne_bytes(r.read_u64()?.to_ne_bytes()));
                idx += 2;
            }
            6 => {
                cp[idx] = CpEntry::DoubleBits(r.read_u64()?);
                idx += 2;
            }
            7 => {
                cp[idx] = CpEntry::Class(r.read_u16()?);
                idx += 1;
            }
            8 => {
                cp[idx] = CpEntry::String(r.read_u16()?);
                idx += 1;
            }
            9..=12 | 17 | 18 => {
                r.skip(4)?;
                cp[idx] = CpEntry::Other;
                idx += 1;
            }
            15 => {
                r.skip(3)?;
                cp[idx] = CpEntry::Other;
                idx += 1;
            }
            16 | 19 => {
                r.skip(2)?;
                cp[idx] = CpEntry::Other;
                idx += 1;
            }
            20 => {
                cp[idx] = CpEntry::Package(r.read_u16()?);
                idx += 1;
            }
            other => return Err(ClassfileError::UnknownConstantTag(other)),
        }
    }
    Ok(cp)
}

fn parse_module_unqualified_exports(
    attr_bytes: &[u8],
    cp: &[CpEntry],
) -> Result<Vec<String>, ClassfileError> {
    let mut r = Reader::new(attr_bytes);
    // module_name_index (u2), module_flags (u2), module_version_index (u2)
    r.skip(6)?;
    // requires_count
    let requires_count = usize::from(r.read_u16()?);
    r.skip(requires_count * 6)?;

    // exports_count
    let exports_count = usize::from(r.read_u16()?);
    let mut exports = Vec::new();
    for _ in 0..exports_count {
        let pkg_idx = r.read_u16()?;
        let _flags = r.read_u16()?;
        let exports_to_count = usize::from(r.read_u16()?);
        r.skip(exports_to_count * 2)?;
        if exports_to_count == 0 {
            let pkg_name = cp_package_name(cp, pkg_idx)?;
            exports.push(pkg_name.to_owned());
        }
    }
    Ok(exports)
}

fn cp_utf8(cp: &[CpEntry], idx: u16) -> Result<&str, ClassfileError> {
    match cp.get(usize::from(idx)) {
        Some(CpEntry::Utf8(s)) => Ok(s.as_str()),
        _ => Err(ClassfileError::InvalidConstantPoolIndex(idx)),
    }
}

fn cp_class_name(cp: &[CpEntry], idx: u16) -> Result<&str, ClassfileError> {
    match cp.get(usize::from(idx)) {
        Some(CpEntry::Class(name_idx)) => cp_utf8(cp, *name_idx),
        _ => Err(ClassfileError::InvalidConstantPoolIndex(idx)),
    }
}

fn cp_package_name(cp: &[CpEntry], idx: u16) -> Result<&str, ClassfileError> {
    match cp.get(usize::from(idx)) {
        Some(CpEntry::Package(name_idx)) => cp_utf8(cp, *name_idx),
        _ => Err(ClassfileError::InvalidConstantPoolIndex(idx)),
    }
}

fn cp_constant_literal(cp: &[CpEntry], idx: u16) -> Result<ConstantLiteral, ClassfileError> {
    match cp.get(usize::from(idx)) {
        Some(CpEntry::Integer(v)) => Ok(ConstantLiteral::Integer(*v)),
        Some(CpEntry::Long(v)) => Ok(ConstantLiteral::Long(*v)),
        Some(CpEntry::FloatBits(bits)) => Ok(ConstantLiteral::FloatBits(*bits)),
        Some(CpEntry::DoubleBits(bits)) => Ok(ConstantLiteral::DoubleBits(*bits)),
        Some(CpEntry::String(utf8_idx)) => {
            Ok(ConstantLiteral::String(cp_utf8(cp, *utf8_idx)?.to_owned()))
        }
        _ => Err(ClassfileError::InvalidConstantPoolIndex(idx)),
    }
}

/// Decodes JVMS Modified UTF-8 (fast path for valid UTF-8, fallback for MUTF-8
/// embedded NUL `0xC0 0x80` and CESU-8 surrogate pairs).
fn decode_mutf8(raw: &[u8]) -> Result<String, ClassfileError> {
    if let Ok(s) = std::str::from_utf8(raw) {
        return Ok(s.to_owned());
    }
    // Minimal MUTF-8 fallback: convert 0xC0 0x80 -> NUL and otherwise lossy-fail.
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == 0xC0 && i + 1 < raw.len() && raw[i + 1] == 0x80 {
            out.push(0);
            i += 2;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ClassfileError::InvalidUtf8)
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], ClassfileError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(ClassfileError::UnexpectedEof)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(ClassfileError::UnexpectedEof)?;
        self.pos = end;
        Ok(slice)
    }

    fn skip(&mut self, n: usize) -> Result<(), ClassfileError> {
        let _ = self.read_bytes(n)?;
        Ok(())
    }

    fn read_u8(&mut self) -> Result<u8, ClassfileError> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, ClassfileError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, ClassfileError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, ClassfileError> {
        let b = self.read_bytes(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}
