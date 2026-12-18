//! Semantic declaration attributes from classfiles.
use crate::{
    classfile::{ClassfileError, Reader, read_vec},
    constant_pool::LazyConstantPool,
    signature::{Signature, SignatureContext},
};
use std::borrow::Cow;

/// A compile-time constant, preserving floating-point bit patterns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstantValue<'a> {
    /// Integer constant.
    Integer(i32),
    /// Long constant.
    Long(i64),
    /// Float bits.
    FloatBits(u32),
    /// Double bits.
    DoubleBits(u64),
    /// String constant.
    String(Cow<'a, str>),
    /// String containing unpaired UTF-16 surrogate units.
    StringUtf16(Vec<u16>),
}
/// An annotation element value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementValue<'a> {
    /// Primitive or string with its JVM tag.
    Constant(u8, ConstantValue<'a>),
    /// Enum type and constant name.
    Enum(Cow<'a, str>, Cow<'a, str>),
    /// Class descriptor.
    Class(Cow<'a, str>),
    /// Nested annotation.
    Annotation(Box<Annotation<'a>>),
    /// Array of values.
    Array(Vec<ElementValue<'a>>),
}
/// A runtime annotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation<'a> {
    /// Annotation descriptor.
    pub descriptor: Cow<'a, str>,
    /// Named elements.
    pub elements: Vec<(Cow<'a, str>, ElementValue<'a>)>,
}
/// A type annotation including its target and type path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeAnnotation<'a> {
    /// JVMS target type.
    pub target_type: u8,
    /// Target-specific data (without constant-pool indices).
    pub target: Vec<u8>,
    /// Type path entries.
    pub path: Vec<(u8, u8)>,
    /// Annotation payload.
    pub annotation: Annotation<'a>,
}
/// Module dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleRequire<'a> {
    /// Required module.
    pub name: Cow<'a, str>,
    /// Module flags.
    pub flags: u16,
    /// Compiled version.
    pub version: Option<Cow<'a, str>>,
}
/// Exported package and optional qualified targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleExport<'a> {
    /// Internal package name.
    pub package: Cow<'a, str>,
    /// Export flags.
    pub flags: u16,
    /// Qualified target modules, empty for an unqualified export.
    pub targets: Vec<Cow<'a, str>>,
}
/// A service provider declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleProvide<'a> {
    /// Service class.
    pub service: Cow<'a, str>,
    /// Implementation classes.
    pub implementations: Vec<Cow<'a, str>>,
}
/// JVM module descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module<'a> {
    /// Module name.
    pub name: Cow<'a, str>,
    /// Module flags.
    pub flags: u16,
    /// Module version.
    pub version: Option<Cow<'a, str>>,
    /// Required modules.
    pub requires: Vec<ModuleRequire<'a>>,
    /// Exported packages.
    pub exports: Vec<ModuleExport<'a>>,
    /// Open packages.
    pub opens: Vec<ModuleExport<'a>>,
    /// Used services.
    pub uses: Vec<Cow<'a, str>>,
    /// Provided services.
    pub provides: Vec<ModuleProvide<'a>>,
}
/// Inner class metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnerClass<'a> {
    /// Inner class name.
    pub inner: Option<Cow<'a, str>>,
    /// Enclosing class name.
    pub outer: Option<Cow<'a, str>>,
    /// Simple inner name.
    pub name: Option<Cow<'a, str>>,
    /// Access flags.
    pub access_flags: u16,
}
/// Record component declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordComponent<'a> {
    /// Name.
    pub name: Cow<'a, str>,
    /// Descriptor.
    pub descriptor: Cow<'a, str>,
    /// Component attributes.
    pub attributes: Attributes<'a>,
}
/// An enclosing class and its optional method name and descriptor.
pub type EnclosingMethod<'a> = (Cow<'a, str>, Option<(Cow<'a, str>, Cow<'a, str>)>);

/// Decoded declaration attributes. Unknown and code-only attributes are skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attributes<'a> {
    /// Generic signature.
    pub signature: Option<Signature<'a>>,
    /// Field constant.
    pub constant_value: Option<ConstantValue<'a>>,
    /// Declared exceptions.
    pub exceptions: Vec<Cow<'a, str>>,
    /// Inner class table.
    pub inner_classes: Vec<InnerClass<'a>>,
    /// Enclosing class and optional method.
    pub enclosing_method: Option<EnclosingMethod<'a>>,
    /// Parameter names and flags.
    pub method_parameters: Vec<(Option<Cow<'a, str>>, u16)>,
    /// Deprecated marker.
    pub deprecated: bool,
    /// Synthetic marker.
    pub synthetic: bool,
    /// Visible annotations.
    pub visible_annotations: Vec<Annotation<'a>>,
    /// Invisible annotations.
    pub invisible_annotations: Vec<Annotation<'a>>,
    /// Visible parameter annotations.
    pub visible_parameter_annotations: Vec<Vec<Annotation<'a>>>,
    /// Invisible parameter annotations.
    pub invisible_parameter_annotations: Vec<Vec<Annotation<'a>>>,
    /// Visible type annotations.
    pub visible_type_annotations: Vec<TypeAnnotation<'a>>,
    /// Invisible type annotations.
    pub invisible_type_annotations: Vec<TypeAnnotation<'a>>,
    /// Annotation method default.
    pub annotation_default: Option<ElementValue<'a>>,
    /// Record marker, including empty records.
    pub is_record: bool,
    /// Record components.
    pub record_components: Vec<RecordComponent<'a>>,
    /// Permitted direct subclasses.
    pub permitted_subclasses: Vec<Cow<'a, str>>,
    /// Nest host.
    pub nest_host: Option<Cow<'a, str>>,
    /// Nest members.
    pub nest_members: Vec<Cow<'a, str>>,
    /// Module descriptor.
    pub module: Option<Module<'a>>,
    /// Module packages.
    pub module_packages: Vec<Cow<'a, str>>,
    /// Module main class.
    pub module_main_class: Option<Cow<'a, str>>,
    /// `ModuleResolution` flags.
    pub module_resolution: Option<u16>,
}
fn optional<'a>(
    cp: &LazyConstantPool<'a>,
    i: u16,
    tag: u8,
) -> Result<Option<Cow<'a, str>>, ClassfileError> {
    if i == 0 {
        Ok(None)
    } else if tag == 1 {
        Ok(Some(cp.utf8(i)?))
    } else {
        Ok(Some(cp.named(i, tag)?))
    }
}
fn names<'a>(
    r: &mut Reader<'a>,
    cp: &LazyConstantPool<'a>,
    tag: u8,
) -> Result<Vec<Cow<'a, str>>, ClassfileError> {
    read_vec(r, |r| cp.named(r.u16()?, tag))
}
fn export<'a>(
    r: &mut Reader<'a>,
    cp: &LazyConstantPool<'a>,
) -> Result<ModuleExport<'a>, ClassfileError> {
    Ok(ModuleExport {
        package: cp.named(r.u16()?, 20)?,
        flags: r.u16()?,
        targets: names(r, cp, 19)?,
    })
}
fn module<'a>(r: &mut Reader<'a>, cp: &LazyConstantPool<'a>) -> Result<Module<'a>, ClassfileError> {
    let name = cp.named(r.u16()?, 19)?;
    let flags = r.u16()?;
    let version = optional(cp, r.u16()?, 1)?;
    let requires = read_vec(r, |r| {
        Ok(ModuleRequire {
            name: cp.named(r.u16()?, 19)?,
            flags: r.u16()?,
            version: optional(cp, r.u16()?, 1)?,
        })
    })?;
    let exports = read_vec(r, |r| export(r, cp))?;
    let opens = read_vec(r, |r| export(r, cp))?;
    let uses = names(r, cp, 7)?;
    let provides = read_vec(r, |r| {
        Ok(ModuleProvide {
            service: cp.named(r.u16()?, 7)?,
            implementations: names(r, cp, 7)?,
        })
    })?;
    Ok(Module {
        name,
        flags,
        version,
        requires,
        exports,
        opens,
        uses,
        provides,
    })
}
fn annotation<'a>(
    r: &mut Reader<'a>,
    cp: &LazyConstantPool<'a>,
    depth: u8,
) -> Result<Annotation<'a>, ClassfileError> {
    if depth > 64 {
        return Err(ClassfileError::Malformed("annotation nesting too deep"));
    }
    let descriptor = cp.utf8(r.u16()?)?;
    let elements = read_vec(r, |r| Ok((cp.utf8(r.u16()?)?, value(r, cp, depth + 1)?)))?;
    Ok(Annotation {
        descriptor,
        elements,
    })
}
fn value<'a>(
    r: &mut Reader<'a>,
    cp: &LazyConstantPool<'a>,
    depth: u8,
) -> Result<ElementValue<'a>, ClassfileError> {
    if depth > 64 {
        return Err(ClassfileError::Malformed("annotation nesting too deep"));
    }
    let tag = r.u8()?;
    Ok(match tag {
        b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z' | b's' => {
            let constant = cp.annotation_constant(r.u16()?)?;
            let valid = matches!(
                (tag, &constant),
                (b'B' | b'C' | b'I' | b'S' | b'Z', ConstantValue::Integer(_))
                    | (b'D', ConstantValue::DoubleBits(_))
                    | (b'F', ConstantValue::FloatBits(_))
                    | (b'J', ConstantValue::Long(_))
                    | (
                        b's',
                        ConstantValue::String(_) | ConstantValue::StringUtf16(_)
                    )
            );
            if !valid {
                return Err(ClassfileError::Malformed(
                    "invalid annotation constant type",
                ));
            }
            ElementValue::Constant(tag, constant)
        }
        b'e' => ElementValue::Enum(cp.utf8(r.u16()?)?, cp.utf8(r.u16()?)?),
        b'c' => ElementValue::Class(cp.utf8(r.u16()?)?),
        b'@' => ElementValue::Annotation(Box::new(annotation(r, cp, depth + 1)?)),
        b'[' => ElementValue::Array(read_vec(r, |r| value(r, cp, depth + 1))?),
        _ => return Err(ClassfileError::Malformed("invalid annotation element tag")),
    })
}
fn type_annotation<'a>(
    r: &mut Reader<'a>,
    cp: &LazyConstantPool<'a>,
    depth: u8,
) -> Result<TypeAnnotation<'a>, ClassfileError> {
    let target_type = r.u8()?;
    let size = match target_type {
        0x00 | 0x01 | 0x16 => 1,
        0x10 | 0x11 | 0x12 | 0x17 | 0x42..=0x46 => 2,
        0x13..=0x15 => 0,
        0x47..=0x4b => 3,
        0x40 | 0x41 => {
            let count = r.u16()?;
            let n = usize::from(count);
            let mut target = Vec::with_capacity(2 + n * 6);
            target.extend_from_slice(&count.to_be_bytes());
            target.extend_from_slice(r.take(n * 6)?);
            let count = r.u8()?;
            let mut path = Vec::with_capacity(usize::from(count));
            for _ in 0..count {
                path.push((r.u8()?, r.u8()?));
            }
            return Ok(TypeAnnotation {
                target_type,
                target,
                path,
                annotation: annotation(r, cp, depth + 1)?,
            });
        }
        _ => return Err(ClassfileError::Malformed("invalid type annotation target")),
    };
    let target = r.take(size)?.to_vec();
    let count = r.u8()?;
    let mut path = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        path.push((r.u8()?, r.u8()?));
    }
    Ok(TypeAnnotation {
        target_type,
        target,
        path,
        annotation: annotation(r, cp, depth + 1)?,
    })
}
fn parameter_annotations<'a>(
    r: &mut Reader<'a>,
    cp: &LazyConstantPool<'a>,
    depth: u8,
) -> Result<Vec<Vec<Annotation<'a>>>, ClassfileError> {
    let n = r.u8()?;
    let mut out = Vec::with_capacity(usize::from(n));
    for _ in 0..n {
        out.push(read_vec(r, |r| annotation(r, cp, depth + 1))?);
    }
    Ok(out)
}
pub(crate) fn read<'a>(
    r: &mut Reader<'a>,
    cp: &LazyConstantPool<'a>,
    depth: u8,
    context: SignatureContext,
) -> Result<Attributes<'a>, ClassfileError> {
    if depth > 64 {
        return Err(ClassfileError::Malformed("attribute nesting too deep"));
    }
    let mut out = Attributes::default();
    let count = r.u16()?;
    for _ in 0..count {
        let name = cp.utf8(r.u16()?)?;
        let len = usize::try_from(r.u32()?)
            .map_err(|_| ClassfileError::Malformed("attribute too large"))?;
        let bytes = r.take(len)?;
        let mut a = Reader::new(bytes);
        match name.as_ref() {
            "Signature" => out.signature = Some(Signature::parse(cp.utf8(a.u16()?)?, context)?),
            "ConstantValue" => out.constant_value = Some(cp.constant(a.u16()?)?),
            "Exceptions" => out.exceptions = names(&mut a, cp, 7)?,
            "InnerClasses" => {
                out.inner_classes = read_vec(&mut a, |r| {
                    Ok(InnerClass {
                        inner: optional(cp, r.u16()?, 7)?,
                        outer: optional(cp, r.u16()?, 7)?,
                        name: optional(cp, r.u16()?, 1)?,
                        access_flags: r.u16()?,
                    })
                })?;
            }
            "EnclosingMethod" => {
                let class = cp.named(a.u16()?, 7)?;
                let i = a.u16()?;
                out.enclosing_method = Some((
                    class,
                    if i == 0 {
                        None
                    } else {
                        Some(cp.name_and_type(i)?)
                    },
                ));
            }
            "MethodParameters" => {
                let n = a.u8()?;
                for _ in 0..n {
                    out.method_parameters
                        .push((optional(cp, a.u16()?, 1)?, a.u16()?));
                }
            }
            "Deprecated" => out.deprecated = true,
            "Synthetic" => out.synthetic = true,
            "RuntimeVisibleAnnotations" => {
                out.visible_annotations = read_vec(&mut a, |r| annotation(r, cp, depth + 1))?;
            }
            "RuntimeInvisibleAnnotations" => {
                out.invisible_annotations = read_vec(&mut a, |r| annotation(r, cp, depth + 1))?;
            }
            "RuntimeVisibleParameterAnnotations" => {
                out.visible_parameter_annotations = parameter_annotations(&mut a, cp, depth + 1)?;
            }
            "RuntimeInvisibleParameterAnnotations" => {
                out.invisible_parameter_annotations = parameter_annotations(&mut a, cp, depth + 1)?;
            }
            "RuntimeVisibleTypeAnnotations" => {
                out.visible_type_annotations =
                    read_vec(&mut a, |r| type_annotation(r, cp, depth + 1))?;
            }
            "RuntimeInvisibleTypeAnnotations" => {
                out.invisible_type_annotations =
                    read_vec(&mut a, |r| type_annotation(r, cp, depth + 1))?;
            }
            "AnnotationDefault" => out.annotation_default = Some(value(&mut a, cp, depth + 1)?),
            "Record" => {
                out.is_record = true;
                out.record_components = read_vec(&mut a, |r| {
                    Ok(RecordComponent {
                        name: cp.utf8(r.u16()?)?,
                        descriptor: cp.utf8(r.u16()?)?,
                        attributes: read(r, cp, depth + 1, SignatureContext::Field)?,
                    })
                })?;
            }
            "PermittedSubclasses" => out.permitted_subclasses = names(&mut a, cp, 7)?,
            "NestHost" => out.nest_host = Some(cp.named(a.u16()?, 7)?),
            "NestMembers" => out.nest_members = names(&mut a, cp, 7)?,
            "Module" => out.module = Some(module(&mut a, cp)?),
            "ModulePackages" => out.module_packages = names(&mut a, cp, 20)?,
            "ModuleMainClass" => out.module_main_class = Some(cp.named(a.u16()?, 7)?),
            "ModuleResolution" => out.module_resolution = Some(a.u16()?),
            _ => continue,
        }
        if !a.is_empty() {
            return Err(ClassfileError::Malformed("invalid attribute length"));
        }
    }
    Ok(out)
}
