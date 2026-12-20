//! Deterministic, specification-channel-separated public ABI fingerprints.
use crate::{
    attributes::{Annotation, Attributes, ConstantValue, ElementValue, Module, TypeAnnotation},
    classfile::{BytecodeClassDef, ClassfileError, Member, decode_class},
    zip_index::JarArchive,
};
use jux_base::{Digest, DigestHasher, ReleaseTarget, SpecChannel};
use std::{
    borrow::Cow,
    fs,
    path::{Path, PathBuf},
};

/// A BLAKE3 fingerprint of the externally observable bytecode ABI.
pub type PublicAbiFingerprint = Digest;
fn optional(h: &mut DigestHasher, s: Option<&str>) {
    match s {
        Some(s) => {
            h.update_u8(1).update_str(s);
        }
        None => {
            h.update_u8(0);
        }
    }
}
fn strings(h: &mut DigestHasher, items: &[Cow<'_, str>]) {
    h.update_u64(items.len() as u64);
    for value in items {
        h.update_str(value);
    }
}

fn string_set(h: &mut DigestHasher, items: &[Cow<'_, str>]) {
    let mut values: Vec<&str> = items.iter().map(AsRef::as_ref).collect();
    values.sort_unstable();
    h.update_u64(values.len() as u64);
    for value in values {
        h.update_str(value);
    }
}

fn constant(h: &mut DigestHasher, value: &ConstantValue<'_>) {
    match value {
        ConstantValue::Integer(value) => {
            h.update_u8(3).update_raw(&value.to_le_bytes());
        }
        ConstantValue::FloatBits(value) => {
            h.update_u8(4).update_u32(*value);
        }
        ConstantValue::Long(value) => {
            h.update_u8(5).update_raw(&value.to_le_bytes());
        }
        ConstantValue::DoubleBits(value) => {
            h.update_u8(6).update_u64(*value);
        }
        ConstantValue::String(value) => {
            h.update_u8(8).update_str(value);
        }
        ConstantValue::StringUtf16(value) => {
            h.update_u8(9).update_u64(value.len() as u64);
            for &unit in value {
                h.update_u16(unit);
            }
        }
    }
}
fn element(h: &mut DigestHasher, v: &ElementValue<'_>) {
    match v {
        ElementValue::Constant(tag, c) => {
            h.update_u8(*tag);
            constant(h, c);
        }
        ElementValue::Enum(t, n) => {
            h.update_u8(b'e').update_str(t).update_str(n);
        }
        ElementValue::Class(c) => {
            h.update_u8(b'c').update_str(c);
        }
        ElementValue::Annotation(a) => {
            h.update_u8(b'@');
            annotation(h, a);
        }
        ElementValue::Array(a) => {
            h.update_u8(b'[').update_u64(a.len() as u64);
            for v in a {
                element(h, v);
            }
        }
    }
}
fn annotation(h: &mut DigestHasher, a: &Annotation<'_>) {
    h.update_str(&a.descriptor);
    let mut items: Vec<_> = a.elements.iter().collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    h.update_u64(items.len() as u64);
    for (name, v) in items {
        h.update_str(name);
        element(h, v);
    }
}
fn annotation_list(h: &mut DigestHasher, list: &[Annotation<'_>]) {
    let mut digests: Vec<_> = list
        .iter()
        .map(|a| {
            let mut h = DigestHasher::new_domain("jux.annotation.v1");
            annotation(&mut h, a);
            h.finalize()
        })
        .collect();
    digests.sort_unstable();
    h.update_u64(digests.len() as u64);
    for d in digests {
        h.update_digest(d);
    }
}
fn type_annotations(h: &mut DigestHasher, list: &[TypeAnnotation<'_>]) {
    let mut digests: Vec<_> = list
        .iter()
        .map(|a| {
            let mut h = DigestHasher::new_domain("jux.type-annotation.v1");
            h.update_u8(a.target_type).update_bytes(&a.target);
            h.update_u64(a.path.len() as u64);
            for &(kind, index) in &a.path {
                h.update_u8(kind).update_u8(index);
            }
            annotation(&mut h, &a.annotation);
            h.finalize()
        })
        .collect();
    digests.sort_unstable();
    h.update_u64(digests.len() as u64);
    for d in digests {
        h.update_digest(d);
    }
}
fn attrs(h: &mut DigestHasher, a: &Attributes<'_>) {
    optional(
        h,
        a.signature
            .as_ref()
            .map(crate::signature::Signature::as_str),
    );
    h.update_u8(u8::from(a.deprecated))
        .update_u8(u8::from(a.synthetic));
    annotation_list(h, &a.visible_annotations);
    annotation_list(h, &a.invisible_annotations);
    type_annotations(h, &a.visible_type_annotations);
    type_annotations(h, &a.invisible_type_annotations);
    for params in [
        &a.visible_parameter_annotations,
        &a.invisible_parameter_annotations,
    ] {
        h.update_u64(params.len() as u64);
        for p in params {
            annotation_list(h, p);
        }
    }
    match &a.annotation_default {
        Some(v) => {
            h.update_u8(1);
            element(h, v);
        }
        None => {
            h.update_u8(0);
        }
    }
    match &a.constant_value {
        Some(c) => {
            h.update_u8(1);
            constant(h, c);
        }
        None => {
            h.update_u8(0);
        }
    }
    // Type annotation target indices refer to positions in this list.
    strings(h, &a.exceptions);
    // MethodParameters is positional in JVMS §4.7.24; preserve declaration order.
    h.update_u64(a.method_parameters.len() as u64);
    for (name, flags) in &a.method_parameters {
        optional(h, name.as_deref());
        h.update_u16(*flags);
    }
}
fn module(h: &mut DigestHasher, m: Option<&Module<'_>>) {
    match m {
        None => {
            h.update_u8(0);
        }
        Some(m) => {
            h.update_u8(1).update_str(&m.name).update_u16(m.flags);
            optional(h, m.version.as_deref());
            let mut requires: Vec<_> = m.requires.iter().collect();
            requires.sort_unstable_by(|a, b| a.name.cmp(&b.name));
            h.update_u64(requires.len() as u64);
            for dependency in requires {
                h.update_str(&dependency.name).update_u16(dependency.flags);
                optional(h, dependency.version.as_deref());
            }
            for collection in [&m.exports, &m.opens] {
                let mut entries: Vec<_> = collection.iter().collect();
                entries.sort_unstable_by(|a, b| a.package.cmp(&b.package));
                h.update_u64(entries.len() as u64);
                for entry in entries {
                    h.update_str(&entry.package).update_u16(entry.flags);
                    string_set(h, &entry.targets);
                }
            }
            string_set(h, &m.uses);
            let mut providers: Vec<_> = m.provides.iter().collect();
            providers.sort_unstable_by(|a, b| a.service.cmp(&b.service));
            h.update_u64(providers.len() as u64);
            for provider in providers {
                h.update_str(&provider.service);
                strings(h, &provider.implementations);
            }
        }
    }
}
fn members(h: &mut DigestHasher, items: &[Member<'_>], methods: bool) {
    let mut members: Vec<_> = items
        .iter()
        .filter(|m| {
            m.access_flags & 2 == 0
                && !(methods && m.access_flags & 0x1000 != 0 && m.name.starts_with("lambda$"))
        })
        .collect();
    members.sort_by(|a, b| (&a.name, &a.descriptor).cmp(&(&b.name, &b.descriptor)));
    h.update_u64(members.len() as u64);
    for m in members {
        h.update_str(&m.name)
            .update_str(&m.descriptor)
            .update_u16(m.access_flags);
        attrs(h, &m.attributes);
    }
}
fn hash_class(h: &mut DigestHasher, c: &BytecodeClassDef<'_>) {
    h.update_u16(c.major)
        .update_u16(c.minor)
        .update_u16(c.access_flags)
        .update_str(&c.name);
    optional(h, c.super_name.as_deref());
    strings(h, &c.interfaces);
    attrs(h, &c.attributes);
    h.update_u64(c.attributes.record_components.len() as u64);
    for r in &c.attributes.record_components {
        h.update_str(&r.name).update_str(&r.descriptor);
        attrs(h, &r.attributes);
    }
    string_set(h, &c.attributes.permitted_subclasses);
    let mut inners: Vec<_> = c
        .attributes
        .inner_classes
        .iter()
        .filter(|entry| {
            entry.access_flags & 2 == 0
                && entry.name.is_some()
                && (entry.outer.as_deref() == Some(c.name.as_ref())
                    || entry.inner.as_deref() == Some(c.name.as_ref()))
        })
        .collect();
    inners.sort_unstable_by(|a, b| a.inner.cmp(&b.inner));
    h.update_u64(inners.len() as u64);
    for entry in inners {
        optional(h, entry.inner.as_deref());
        optional(h, entry.outer.as_deref());
        optional(h, entry.name.as_deref());
        h.update_u16(entry.access_flags);
    }
    module(h, c.attributes.module.as_ref());
    members(h, &c.fields, false);
    members(h, &c.methods, true);
}
fn hasher(channel: &SpecChannel) -> DigestHasher {
    let mut h = DigestHasher::new_domain("jux.public-abi.v2");
    channel.hash_into(&mut h);
    h
}
/// Fingerprints an already decoded class.
pub fn fingerprint_class(
    class: &BytecodeClassDef<'_>,
    channel: &SpecChannel,
) -> PublicAbiFingerprint {
    let mut h = hasher(channel);
    hash_class(&mut h, class);
    h.finalize()
}
/// Decodes and fingerprints a single classfile.
///
/// # Errors
/// Returns a classfile decoding error for malformed or unsupported input.
pub fn compute_class_public_abi(
    bytes: &[u8],
    channel: &SpecChannel,
) -> Result<PublicAbiFingerprint, ClassfileError> {
    Ok(fingerprint_class(&decode_class(bytes, channel)?, channel))
}
fn collect(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), std::io::Error> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect(root, &path, out)?;
        } else if kind.is_file() && path.extension().is_some_and(|x| x == "class") {
            let relative = path
                .strip_prefix(root)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
            let mut name = String::new();
            for component in relative.components() {
                if !name.is_empty() {
                    name.push('/');
                }
                name.push_str(component.as_os_str().to_str().ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "non-UTF-8 class path")
                })?);
            }
            name.truncate(name.len() - ".class".len());
            out.push((name, path));
        }
    }
    Ok(())
}
/// Fingerprints all classfiles in a mutable output directory, in stable path order.
///
/// # Errors
/// Returns an I/O or classfile decoding error.
pub fn compute_dir_public_abi(
    root: &Path,
    channel: &SpecChannel,
) -> Result<PublicAbiFingerprint, ClassfileError> {
    let mut files = Vec::new();
    collect(root, root, &mut files)?;
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut h = DigestHasher::new_domain("jux.public-abi.container.v3");
    channel.hash_into(&mut h);
    h.update_u64(files.len() as u64);
    for (name, path) in files {
        let bytes = fs::read(path)?;
        h.update_str(&name);
        hash_class(&mut h, &decode_class(&bytes, channel)?);
    }
    Ok(h.finalize())
}
/// Fingerprints the selected class entries of a JAR at the requested release.
///
/// # Errors
/// Returns an archive or classfile decoding error.
pub fn compute_jar_public_abi(
    jar: &JarArchive,
    target: ReleaseTarget,
    channel: &SpecChannel,
) -> Result<PublicAbiFingerprint, ClassfileError> {
    let mut names: Vec<_> = jar.class_names().collect();
    names.sort_unstable();
    let mut h = DigestHasher::new_domain("jux.public-abi.container.v3");
    channel.hash_into(&mut h);
    let selected: Vec<_> = names
        .into_iter()
        .filter_map(|name| jar.select(name, target).entry.map(|entry| (name, entry)))
        .collect();
    h.update_u64(selected.len() as u64);
    for (name, entry) in selected {
        let bytes = jar.read_entry(entry)?;
        h.update_str(name);
        hash_class(&mut h, &decode_class(&bytes, channel)?);
    }
    Ok(h.finalize())
}
