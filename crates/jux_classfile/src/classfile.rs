//! Checked decoder for JVM classfiles and signature files.
use crate::{
    attributes::{self, Attributes},
    constant_pool::LazyConstantPool,
    signature::SignatureContext,
};
use jux_base::SpecChannel;
use std::borrow::Cow;
use thiserror::Error;

/// An invalid or unsupported classfile.
#[derive(Debug, Error)]
pub enum ClassfileError {
    /// The classfile version is not supported by the selected channel.
    #[error("unsupported classfile version {major}.{minor}: {reason}")]
    UnsupportedClassVersion {
        /// Major version.
        major: u16,
        /// Minor version.
        minor: u16,
        /// Explanation.
        reason: &'static str,
    },
    /// Malformed classfile data.
    #[error("malformed classfile: {0}")]
    Malformed(&'static str),
    /// An input file could not be read.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// An archive entry could not be read.
    #[error(transparent)]
    Archive(#[from] crate::zip_index::ArchiveError),
}
/// Declaration whose flags are interpreted under JVMS §4.1, §4.5 or §4.6.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessTarget {
    /// A class or an `InnerClasses` entry.
    Class,
    /// A field declaration.
    Field,
    /// A method or constructor declaration.
    Method,
}

impl AccessTarget {
    /// Renders declaration modifiers, excluding VM-only class flags such as `ACC_SUPER`.
    pub fn modifiers(self, flags: u16) -> String {
        let mut result = String::new();
        let mut add = |bit, word: &str| {
            if flags & bit != 0 {
                if !result.is_empty() {
                    result.push(' ');
                }
                result.push_str(word);
            }
        };
        add(0x0001, "public");
        add(0x0002, "private");
        add(0x0004, "protected");
        add(0x0008, "static");
        add(0x0010, "final");
        add(0x0400, "abstract");
        match self {
            Self::Class => (),
            Self::Field => {
                add(0x0040, "volatile");
                add(0x0080, "transient");
            }
            Self::Method => {
                add(0x0800, "strictfp");
                add(0x0020, "synchronized");
                add(0x0040, "bridge");
                add(0x0100, "native");
            }
        }
        result
    }
}

/// Classification of a decoded class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassFlavor {
    /// Ordinary identity class.
    Identity,
    /// Experimental value class.
    Value,
    /// Interface.
    Interface,
    /// Annotation interface.
    Annotation,
    /// Enum.
    Enum,
    /// Record.
    Record,
    /// Module descriptor.
    Module,
}
/// A field or method declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member<'a> {
    /// Declared name.
    pub name: Cow<'a, str>,
    /// JVM descriptor.
    pub descriptor: Cow<'a, str>,
    /// JVM access flags.
    pub access_flags: u16,
    /// Decoded declaration attributes.
    pub attributes: Attributes<'a>,
}
/// Decoded class declaration; strings borrow the class bytes when possible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BytecodeClassDef<'a> {
    /// Internal JVM name.
    pub name: Cow<'a, str>,
    /// Major version.
    pub major: u16,
    /// Minor version.
    pub minor: u16,
    /// JVM access flags.
    pub access_flags: u16,
    /// Superclass, absent for Object and module descriptors.
    pub super_name: Option<Cow<'a, str>>,
    /// Implemented interfaces.
    pub interfaces: Vec<Cow<'a, str>>,
    /// Fields in classfile order.
    pub fields: Vec<Member<'a>>,
    /// Methods in classfile order.
    pub methods: Vec<Member<'a>>,
    /// Class attributes.
    pub attributes: Attributes<'a>,
    /// Declaration classification.
    pub flavor: ClassFlavor,
}
// JVMS §4.1: public, final, super, interface, abstract, synthetic, annotation, enum, module.
const CLASS_ACCESS_FLAGS: u16 = 0xf631;

/// Decodes a JVM classfile with the selected specification channel.
///
/// # Errors
/// Returns an error on unsupported versions, truncated data or malformed structures.
pub fn decode_class<'a>(
    bytes: &'a [u8],
    channel: &SpecChannel,
) -> Result<BytecodeClassDef<'a>, ClassfileError> {
    let _span = jux_base::trace::span("classfile_index", "decode_class");
    let mut r = Reader::new(bytes);
    if r.u32()? != 0xcafe_babe {
        return Err(ClassfileError::Malformed("invalid magic"));
    }
    let minor = r.u16()?;
    let major = r.u16()?;
    if !(45..=69).contains(&major) {
        return Err(ClassfileError::UnsupportedClassVersion {
            major,
            minor,
            reason: "unsupported major version",
        });
    }
    if major >= 56 && !matches!(minor, 0 | u16::MAX) {
        return Err(ClassfileError::UnsupportedClassVersion {
            major,
            minor,
            reason: "unknown minor version",
        });
    }
    if minor == u16::MAX && channel.is_stable() {
        return Err(ClassfileError::UnsupportedClassVersion {
            major,
            minor,
            reason: "preview classfile",
        });
    }
    let cp = LazyConstantPool::read(&mut r)?;
    let access_flags = r.u16()?;
    if channel.is_stable() && access_flags & !CLASS_ACCESS_FLAGS != 0 {
        return Err(ClassfileError::UnsupportedClassVersion {
            major,
            minor,
            reason: "unknown class access flags in stable channel",
        });
    }
    let name = cp.named(r.u16()?, 7)?;
    let s = r.u16()?;
    let super_name = if s == 0 { None } else { Some(cp.named(s, 7)?) };
    if access_flags & 0x8000 != 0 && super_name.is_some() {
        return Err(ClassfileError::Malformed(
            "module descriptor has a superclass",
        ));
    }
    let interfaces = read_vec(&mut r, |r| cp.named(r.u16()?, 7))?;
    let fields = read_vec(&mut r, |r| member(r, &cp, SignatureContext::Field))?;
    let methods = read_vec(&mut r, |r| member(r, &cp, SignatureContext::Method))?;
    let attributes = attributes::read(&mut r, &cp, 0, SignatureContext::Class)?;
    if !r.is_empty() {
        return Err(ClassfileError::Malformed("trailing classfile bytes"));
    }
    let flavor = if access_flags & 0x8000 != 0 {
        ClassFlavor::Module
    } else if access_flags & 0x2000 != 0 {
        ClassFlavor::Annotation
    } else if access_flags & 0x0200 != 0 {
        ClassFlavor::Interface
    } else if access_flags & 0x4000 != 0 {
        ClassFlavor::Enum
    } else if attributes.is_record {
        ClassFlavor::Record
    } else {
        ClassFlavor::Identity
    };
    Ok(BytecodeClassDef {
        name,
        major,
        minor,
        access_flags,
        super_name,
        interfaces,
        fields,
        methods,
        attributes,
        flavor,
    })
}
fn member<'a>(
    r: &mut Reader<'a>,
    cp: &LazyConstantPool<'a>,
    context: SignatureContext,
) -> Result<Member<'a>, ClassfileError> {
    let access_flags = r.u16()?;
    if (access_flags & 0x0007).count_ones() > 1 {
        return Err(ClassfileError::Malformed("conflicting member access flags"));
    }
    match context {
        SignatureContext::Field if access_flags & 0x0050 == 0x0050 => {
            return Err(ClassfileError::Malformed(
                "field is both final and volatile",
            ));
        }
        SignatureContext::Method if access_flags & 0x0400 != 0 && access_flags & 0x013a != 0 => {
            return Err(ClassfileError::Malformed(
                "invalid abstract method access flags",
            ));
        }
        _ => {}
    }
    let name = cp.utf8(r.u16()?)?;
    let descriptor = cp.utf8(r.u16()?)?;
    let attributes = attributes::read(r, cp, 0, context)?;
    Ok(Member {
        name,
        descriptor,
        access_flags,
        attributes,
    })
}
pub(crate) fn read_vec<'a, T>(
    r: &mut Reader<'a>,
    mut f: impl FnMut(&mut Reader<'a>) -> Result<T, ClassfileError>,
) -> Result<Vec<T>, ClassfileError> {
    let n = usize::from(r.u16()?);
    if n > r.bytes.len() - r.pos {
        return Err(ClassfileError::Malformed("truncated classfile list"));
    }
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(f(r)?);
    }
    Ok(v)
}
#[derive(Clone)]
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.pos == self.bytes.len()
    }
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], ClassfileError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(ClassfileError::Malformed("size overflow"))?;
        let b = self
            .bytes
            .get(self.pos..end)
            .ok_or(ClassfileError::Malformed("truncated classfile"))?;
        self.pos = end;
        Ok(b)
    }
    pub(crate) fn u8(&mut self) -> Result<u8, ClassfileError> {
        Ok(self.take(1)?[0])
    }
    pub(crate) fn u16(&mut self) -> Result<u16, ClassfileError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    pub(crate) fn u32(&mut self) -> Result<u32, ClassfileError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub(crate) fn u64(&mut self) -> Result<u64, ClassfileError> {
        Ok((u64::from(self.u32()?) << 32) | u64::from(self.u32()?))
    }
}
