//! Lazy conversion of referenced JVM classes into declaration shapes.

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use jux_classfile::attributes::{Annotation, Attributes, ConstantValue, ElementValue};
use jux_classfile::classfile::{BytecodeClassDef, ClassFlavor, Member, decode_class};
use jux_classfile::dir::ClassDirReader;
use jux_classfile::platform::{
    InvisibilityReason, PlatformCatalog, PlatformLookup, is_jdk_or_sun_package,
};
use jux_classfile::signature::{SignatureKind, TypeArgument, TypeParameter, TypeSignature};
use jux_db::{CompilationView, CompilationViewInput, SourceDatabase};
use jux_stub::{
    FieldDeclShape, MethodDeclShape, ParamShape, TypeAnnotationShape, TypeDeclShape, TypeKind,
};

/// Resolves and decodes a referenced binary class in the compilation view.
pub fn bytecode_class_data(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    fqn: &str,
) -> Option<Arc<TypeDeclShape>> {
    bytecode_class_lookup(db, view, fqn).ok().flatten()
}

/// Checks for a platform supertype used by a classfile, independently of
/// whether the package is exported to the source compilation unit.
pub fn platform_supertype_exists(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    name: &str,
) -> bool {
    let config = view.config(db);
    let (Some(home), Some(host)) = (&config.jdk_home, config.host_release) else {
        return false;
    };
    !matches!(
        config.mode,
        jux_base::PlatformApiMode::ExplicitBootClasspath
    ) && PlatformCatalog::new(home, host.feature(), db.archive_cache())
        .is_ok_and(|catalog| matches!(catalog.host_class(&name.replace('.', "/")), Ok(Some(_))))
}

/// Resolves a binary class, retaining errors from a classfile that was found.
///
/// # Errors
/// Returns the classfile decoding error when the selected class is malformed.
pub fn bytecode_class_lookup(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    fqn: &str,
) -> Result<Option<Arc<TypeDeclShape>>, String> {
    bytecode_class_query(db, view, fqn.to_owned())
}

#[salsa::tracked(returns(clone))]
fn bytecode_class_query(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    fqn: String,
) -> Result<Option<Arc<TypeDeclShape>>, String> {
    let config = view.config(db);
    let internal = fqn.replace('.', "/");
    let readable = readable_modules(db, view);
    let requester = source_module(db, view)
        .as_ref()
        .map(|module| module.name.as_str());
    for path in &config.upgrade_modulepath {
        if !module_path_readable(db, config, path, readable.as_ref().map(|r| &r.modules)) {
            continue;
        }
        if let Some(shape) = read_path(db, config, path, &internal, true, requester)? {
            return Ok(Some(shape));
        }
    }
    if !matches!(
        config.mode,
        jux_base::PlatformApiMode::ExplicitBootClasspath
    ) && let (Some(home), Some(host)) = (&config.jdk_home, config.host_release)
        && let Ok(catalog) = PlatformCatalog::new(home, host.feature(), db.archive_cache())
    {
        let extra: Vec<&str> = config
            .extra_add_modules
            .iter()
            .map(String::as_str)
            .chain(
                readable
                    .iter()
                    .flat_map(|r| r.modules.iter().map(String::as_str)),
            )
            .collect();
        let lookup = catalog.lookup_class(config.mode, &internal, &extra);
        if let Ok(PlatformLookup::Found(class)) = &lookup
            && readable
                .as_ref()
                .is_none_or(|r| r.modules.contains(&class.module))
        {
            db.record_class_load(class.bytes.len());
            let decoded = decode_class(&class.bytes, &config.spec_channel)
                .map_err(|error| error.to_string())?;
            return Ok(Some(Arc::new(convert_class(&decoded))));
        }
        if requester.is_none()
            && matches!(
                config.mode,
                jux_base::PlatformApiMode::SourceTargetOnly { .. }
            )
            && let Ok(PlatformLookup::Missing(InvisibilityReason::PackageNotExported {
                module,
                package,
                ..
            })) = lookup
            && added_export(config, &module, &package, None)
            && let Ok(Some(class)) = catalog.host_class(&internal)
            && class.module == module
        {
            db.record_class_load(class.bytes.len());
            let decoded = decode_class(&class.bytes, &config.spec_channel)
                .map_err(|error| error.to_string())?;
            return Ok(Some(Arc::new(convert_class(&decoded))));
        }
        if is_jdk_or_sun_package(&internal)
            && let Ok(Some(class)) = catalog.lookup_class_unrestricted(config.mode, &internal)
        {
            db.record_class_load(class.bytes.len());
            let decoded = decode_class(&class.bytes, &config.spec_channel)
                .map_err(|error| error.to_string())?;
            return Ok(Some(Arc::new(convert_class(&decoded))));
        }
    }
    if let (Some(readable), Some(requester)) = (readable.as_ref(), requester)
        && let Some(shape) = named_platform_class(db, view, &internal, requester, &readable.modules)
    {
        return Ok(Some(shape));
    }
    for path in &config.modulepath {
        if !module_path_readable(db, config, path, readable.as_ref().map(|r| &r.modules)) {
            continue;
        }
        if let Some(shape) = read_path(db, config, path, &internal, true, requester)? {
            return Ok(Some(shape));
        }
    }
    if readable.as_ref().is_none_or(|r| r.unnamed) {
        for path in &config.classpath {
            if let Some(shape) = read_path(db, config, path, &internal, false, None)? {
                return Ok(Some(shape));
            }
        }
    }
    Ok(None)
}

/// Returns whether a package contains a class visible in this compilation view.
pub(crate) fn binary_package_exists(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    package: &str,
) -> bool {
    let config = view.config(db);
    let readable = readable_modules(db, view);
    let requester = source_module(db, view)
        .as_ref()
        .map(|module| module.name.as_str());
    let internal = package.replace('.', "/");
    for path in config.upgrade_modulepath.iter().chain(&config.modulepath) {
        if module_path_readable(db, config, path, readable.as_ref().map(|r| &r.modules))
            && path_has_package(db, config, path, &internal, true, requester)
        {
            return true;
        }
    }
    if readable.as_ref().is_none_or(|r| r.unnamed)
        && config
            .classpath
            .iter()
            .any(|path| path_has_package(db, config, path, &internal, false, None))
    {
        return true;
    }
    platform_package_exists(db, view, package, &internal, requester)
}

fn platform_package_exists(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    package: &str,
    internal: &str,
    requester: Option<&str>,
) -> bool {
    let config = view.config(db);
    let readable = readable_modules(db, view);
    let (Some(home), Some(host)) = (&config.jdk_home, config.host_release) else {
        return false;
    };
    if is_jdk_or_sun_package(internal) && jdk_package_in_host(db, home, package) {
        return true;
    }
    if let (Some(readable), Some(requester)) = (readable.as_ref(), requester) {
        return readable.modules.iter().any(|module| {
            find_module(db, view, module.clone())
                .as_ref()
                .is_some_and(|info| {
                    (info.exports.iter().any(|(export, targets)| {
                        export == package
                            && (targets.is_empty()
                                || targets.iter().any(|target| target == requester))
                    }) || matches!(
                        config.mode,
                        jux_base::PlatformApiMode::SourceTargetOnly { .. }
                    ) && added_export(config, module, internal, Some(requester)))
                        && !platform_package_entries(db, view, module.clone(), package.to_owned())
                            .is_empty()
                })
        });
    }
    if config.source_level.feature() < 9 {
        let descendant = match config.mode {
            jux_base::PlatformApiMode::HistoricalRelease(release)
                if release.feature() < host.feature() =>
            {
                db.archive_cache()
                    .ct_sym(&home.join("lib/ct.sym"))
                    .is_ok_and(|archive| {
                        archive.has_descendant_package(release.feature(), internal)
                    })
            }
            jux_base::PlatformApiMode::SourceTargetOnly { source, target }
                if source <= target && target.feature() <= host.feature() =>
            {
                db.archive_cache()
                    .jimage(&home.join("lib/modules"))
                    .is_ok_and(|image| image.has_descendant_package(internal).unwrap_or(false))
            }
            _ => false,
        };
        if descendant {
            return true;
        }
    }
    let Ok(catalog) = PlatformCatalog::new(home, host.feature(), db.archive_cache()) else {
        return false;
    };
    let extra: Vec<&str> = config
        .extra_add_modules
        .iter()
        .map(String::as_str)
        .chain(
            readable
                .iter()
                .flat_map(|r| r.modules.iter().map(String::as_str)),
        )
        .collect();
    if catalog
        .list_package_classes(config.mode, package, &extra)
        .is_ok_and(|entries| !entries.is_empty())
    {
        return true;
    }
    if !matches!(
        config.mode,
        jux_base::PlatformApiMode::SourceTargetOnly { .. }
    ) {
        return false;
    }
    let Ok(image) = db.archive_cache().jimage(&home.join("lib/modules")) else {
        return false;
    };
    image.modules_for_package(package).is_ok_and(|modules| {
        modules.iter().any(|module| {
            if !added_export(config, module, internal, None) {
                return false;
            }
            platform_package_entries(db, view, module.clone(), package.to_owned())
                .iter()
                .any(|name| {
                    matches!(
                        catalog.lookup_class(config.mode, name, &extra),
                        Ok(PlatformLookup::Missing(InvisibilityReason::PackageNotExported {
                            module: owner, ..
                        })) if owner == *module
                    )
                })
        })
    })
}

fn path_has_package(
    db: &dyn SourceDatabase,
    config: &CompilationView,
    path: &Path,
    package: &str,
    module_path: bool,
    requester: Option<&str>,
) -> bool {
    let probe = format!("{package}/_");
    if path.is_dir() {
        let reader = ClassDirReader::new(path);
        if module_path
            && let Some(info) = reader.read_class("module-info").ok().flatten()
            && !exports_package(&info, config, &probe, requester)
        {
            return false;
        }
        return directory_has_package(
            &path.join(package),
            config.source_level.feature() < 9,
            !module_path,
        );
    }
    let Ok(jar) = db.archive_cache().jar(path) else {
        return false;
    };
    if module_path
        && let Some(index) = jar.select("module-info", config.release).entry
        && jar
            .read_entry(index)
            .ok()
            .is_none_or(|bytes| !exports_package(&bytes, config, &probe, requester))
    {
        return false;
    }
    jar.class_names().any(|name| {
        name.rsplit_once('/').is_some_and(|(parent, _)| {
            parent == package
                || (config.source_level.feature() < 9
                    && parent
                        .strip_prefix(package)
                        .is_some_and(|tail| tail.starts_with('/')))
        }) && jar.select(name, config.release).entry.is_some()
    })
}

// Without an explicit source path javac also searches the user class
// path for .java files. Package observability needs no eager attribution.
fn directory_has_package(path: &Path, descendants: bool, sources: bool) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| {
        entries.any(|entry| {
            entry.is_ok_and(|entry| {
                let path = entry.path();
                path.extension()
                    .is_some_and(|ext| ext == "class" || sources && ext == "java")
                    || (descendants
                        && entry.file_type().is_ok_and(|kind| kind.is_dir())
                        && directory_has_package(&path, true, sources))
            })
        })
    })
}

fn read_path(
    db: &dyn SourceDatabase,
    config: &CompilationView,
    path: &Path,
    name: &str,
    module_path: bool,
    requester: Option<&str>,
) -> Result<Option<Arc<TypeDeclShape>>, String> {
    let bytes = if path.is_dir() {
        let reader = ClassDirReader::new(path);
        if module_path
            && let Some(info) = reader.read_class("module-info").ok().flatten()
            && !exports_package(&info, config, name, requester)
        {
            return Ok(None);
        }
        let Some(bytes) = reader.read_class(name).map_err(|error| error.to_string())? else {
            return Ok(None);
        };
        db.record_class_load(bytes.len());
        bytes
    } else {
        let Ok(jar) = db.archive_cache().jar(path) else {
            return Ok(None);
        };
        if module_path {
            let descriptor = jar.select("module-info", config.release);
            if let Some(index) = descriptor.entry {
                let bytes = jar.read_entry(index).map_err(|error| error.to_string())?;
                db.record_class_load(bytes.len());
                if !exports_package(&bytes, config, name, requester) {
                    return Ok(None);
                }
            }
        }
        let Some(index) = jar.select(name, config.release).entry else {
            return Ok(None);
        };
        let bytes = jar.read_entry(index).map_err(|error| error.to_string())?;
        db.record_class_load(bytes.len());
        let class =
            decode_class(&bytes, &config.spec_channel).map_err(|error| error.to_string())?;
        return Ok((class.name == name).then(|| Arc::new(convert_class(&class))));
    };
    let class = decode_class(&bytes, &config.spec_channel).map_err(|error| error.to_string())?;
    // Case-insensitive filesystems can return an unrelated namesake.
    Ok((class.name == name).then(|| Arc::new(convert_class(&class))))
}

fn option_values<'a>(config: &'a CompilationView, flag: &str) -> Vec<&'a str> {
    let mut values = Vec::new();
    let mut options = config.compiler_options.iter();
    while let Some(option) = options.next() {
        if option == flag {
            if let Some(value) = options.next() {
                values.push(value.as_str());
            }
        } else if let Some(value) = option
            .strip_prefix(flag)
            .and_then(|rest| rest.strip_prefix('='))
        {
            values.push(value);
        }
    }
    values
}

fn add_reads_targets<'a>(config: &'a CompilationView, source: &str) -> Vec<&'a str> {
    let mut targets = Vec::new();
    for value in option_values(config, "--add-reads") {
        if let Some((owner, list)) = value.split_once('=')
            && owner == source
        {
            targets.extend(list.split(',').filter(|target| !target.is_empty()));
        }
    }
    targets
}

fn added_export(
    config: &CompilationView,
    module: &str,
    package: &str,
    requester: Option<&str>,
) -> bool {
    if requester.is_none_or(|name| name == module)
        && option_values(config, "--patch-module")
            .into_iter()
            .any(|value| {
                value
                    .split_once('=')
                    .is_some_and(|(target, _)| target == module)
            })
    {
        return true;
    }
    option_values(config, "--add-exports")
        .into_iter()
        .filter_map(|value| value.split_once('='))
        .any(|(source, targets)| {
            let Some((owner, exported_package)) = source.split_once('/') else {
                return false;
            };
            owner == module
                && exported_package.split('.').eq(package.split('/'))
                && targets
                    .split(',')
                    .any(|target| requester.map_or(target == "ALL-UNNAMED", |name| target == name))
        })
}

fn exports_package(
    bytes: &[u8],
    config: &CompilationView,
    name: &str,
    requester: Option<&str>,
) -> bool {
    let Ok(class) = decode_class(bytes, &config.spec_channel) else {
        return false;
    };
    let Some(module) = class.attributes.module else {
        return false;
    };
    let package = name.rsplit_once('/').map_or("", |(package, _)| package);
    requester == Some(module.name.as_ref())
        || added_export(config, &module.name, package, requester)
        || module.exports.iter().any(|export| {
            export.package == package
                && (export.targets.is_empty()
                    || requester.is_some_and(|name| {
                        export.targets.iter().any(|target| target.as_ref() == name)
                    }))
        })
}

fn convert_class(class: &BytecodeClassDef<'_>) -> TypeDeclShape {
    // JVMS 4.7.6: private, protected and static member flags live on the
    // InnerClasses entry, not in ClassFile.access_flags. A '$' by itself
    // does not imply nesting: it is legal in a top-level identifier.
    let member =
        class.attributes.inner_classes.iter().find(|entry| {
            entry.outer.is_some() && entry.inner.as_deref() == Some(class.name.as_ref())
        });
    let simple_name = member
        .and_then(|entry| entry.name.as_deref())
        .unwrap_or_else(|| class.name.rsplit('/').next().unwrap_or(&class.name));
    let mut shape = TypeDeclShape {
        name: simple_name.to_owned(),
        modifiers: modifiers(
            member.map_or(class.access_flags, |entry| entry.access_flags),
            false,
        ),
        annotations: annotations(&class.attributes),
        type_annotations: type_annotations(&class.attributes),
        kind: match class.flavor {
            ClassFlavor::Interface => TypeKind::Interface,
            ClassFlavor::Annotation => TypeKind::Annotation,
            ClassFlavor::Enum => TypeKind::Enum,
            ClassFlavor::Record => TypeKind::Record,
            _ => TypeKind::Class,
        },
        extends: class
            .super_name
            .iter()
            .map(|name| name.replace('/', "."))
            .collect(),
        implements: class
            .interfaces
            .iter()
            .map(|name| name.replace('/', "."))
            .collect(),
        permits: class
            .attributes
            .permitted_subclasses
            .iter()
            .map(|name| name.replace('/', "."))
            .collect(),
        fields: class.fields.iter().map(convert_field).collect(),
        methods: class
            .methods
            .iter()
            .filter(|method| method.name != "<clinit>")
            .map(|method| convert_method(method, &class.name))
            .collect(),
        ..TypeDeclShape::default()
    };
    if matches!(shape.kind, TypeKind::Interface | TypeKind::Annotation) {
        shape.extends = std::mem::take(&mut shape.implements);
    }
    if let Some(signature) = &class.attributes.signature
        && let SignatureKind::Class {
            parameters,
            supertypes,
        } = &signature.kind
    {
        shape.type_params = parameters.iter().map(type_parameter).collect();
        if let Some((first, rest)) = supertypes.split_first() {
            if matches!(shape.kind, TypeKind::Interface | TypeKind::Annotation) {
                shape.extends = rest.iter().map(type_signature).collect();
                shape.implements.clear();
            } else {
                shape.extends = vec![type_signature(first)];
                shape.implements = rest.iter().map(type_signature).collect();
            }
        }
    }
    shape.components = class
        .attributes
        .record_components
        .iter()
        .map(|component| FieldDeclShape {
            name: component.name.to_string(),
            ty: field_type(&component.descriptor, &component.attributes),
            annotations: annotations(&component.attributes),
            type_annotations: type_annotations(&component.attributes),
            ..FieldDeclShape::default()
        })
        .collect();
    shape.enum_constants = class
        .fields
        .iter()
        .filter(|field| field.access_flags & 0x4000 != 0)
        .map(|field| field.name.to_string())
        .collect();
    shape
}

fn convert_field(field: &Member<'_>) -> FieldDeclShape {
    FieldDeclShape {
        name: field.name.to_string(),
        ty: field_type(&field.descriptor, &field.attributes),
        modifiers: modifiers(field.access_flags, false),
        annotations: annotations(&field.attributes),
        constant: field.attributes.constant_value.as_ref().map(constant),
        type_annotations: type_annotations(&field.attributes),
        ..FieldDeclShape::default()
    }
}

fn convert_method(method: &Member<'_>, owner: &str) -> MethodDeclShape {
    let constructor = method.name == "<init>";
    let (mut args, mut result) = method_descriptor(&method.descriptor);
    let mut type_params = Vec::new();
    let mut throws: Vec<String> = method
        .attributes
        .exceptions
        .iter()
        .map(|name| name.replace('/', "."))
        .collect();
    if let Some(signature) = &method.attributes.signature
        && let SignatureKind::Method {
            parameters,
            arguments,
            result: return_type,
            throws: generic_throws,
        } = &signature.kind
    {
        type_params = parameters.iter().map(type_parameter).collect();
        args = arguments.iter().map(type_signature).collect();
        result = return_type
            .as_ref()
            .map_or_else(|| "void".to_owned(), type_signature);
        if !generic_throws.is_empty() {
            throws = generic_throws.iter().map(type_signature).collect();
        }
    }
    let last = args.len().saturating_sub(1);
    let params = args
        .into_iter()
        .enumerate()
        .map(|(index, ty)| ParamShape {
            name: method
                .attributes
                .method_parameters
                .get(index)
                .and_then(|(name, _)| name.as_ref())
                .map_or_else(|| format!("arg{index}"), ToString::to_string),
            // ParamShape stores the element type of the trailing ellipsis,
            // whereas a JVM descriptor includes its outer array dimension.
            ty: if method.access_flags & 0x80 != 0 && index == last && ty.ends_with("[]") {
                let mut element = ty;
                element.truncate(element.len() - 2);
                element
            } else {
                ty
            },
            annotations: method
                .attributes
                .visible_parameter_annotations
                .get(index)
                .into_iter()
                .chain(method.attributes.invisible_parameter_annotations.get(index))
                .flatten()
                .map(annotation)
                .collect(),
            varargs: method.access_flags & 0x80 != 0 && index == last,
        })
        .collect();
    MethodDeclShape {
        name: if constructor {
            owner
                .rsplit('/')
                .next()
                .unwrap_or(owner)
                .rsplit('$')
                .next()
                .unwrap_or(owner)
                .to_owned()
        } else {
            method.name.to_string()
        },
        return_type: if constructor { String::new() } else { result },
        params,
        modifiers: modifiers(method.access_flags, true),
        annotations: annotations(&method.attributes),
        type_params,
        throws,
        type_annotations: type_annotations(&method.attributes),
        default_value: method
            .attributes
            .annotation_default
            .as_ref()
            .map(element_value),
        constructor,
        ..MethodDeclShape::default()
    }
}

fn type_annotations(attributes: &Attributes<'_>) -> Vec<TypeAnnotationShape> {
    attributes
        .visible_type_annotations
        .iter()
        .chain(&attributes.invisible_type_annotations)
        .map(|item| TypeAnnotationShape {
            target_type: item.target_type,
            target: item.target.clone(),
            path: item.path.clone(),
            annotation: annotation(&item.annotation),
        })
        .collect()
}

fn annotations(attributes: &Attributes<'_>) -> Vec<String> {
    attributes
        .visible_annotations
        .iter()
        .chain(&attributes.invisible_annotations)
        .map(annotation)
        .chain(
            attributes
                .visible_type_annotations
                .iter()
                .chain(&attributes.invisible_type_annotations)
                .map(|item| annotation(&item.annotation)),
        )
        .collect()
}
fn constant(value: &ConstantValue<'_>) -> String {
    match value {
        ConstantValue::Integer(value) => value.to_string(),
        ConstantValue::Long(value) => format!("{value}L"),
        ConstantValue::FloatBits(bits) => format!("{}f", f32::from_bits(*bits)),
        ConstantValue::DoubleBits(bits) => f64::from_bits(*bits).to_string(),
        ConstantValue::String(value) => format!("{value:?}"),
        ConstantValue::StringUtf16(value) => format!("{:?}", String::from_utf16_lossy(value)),
    }
}
fn element_value(value: &ElementValue<'_>) -> String {
    match value {
        ElementValue::Constant(b'Z', ConstantValue::Integer(value)) => (*value != 0).to_string(),
        ElementValue::Constant(b'C', ConstantValue::Integer(value)) => u32::try_from(*value)
            .ok()
            .and_then(char::from_u32)
            .map_or_else(|| format!("'\\u{:04x}'", *value), |c| format!("{c:?}")),
        ElementValue::Constant(_, value) => constant(value),
        ElementValue::Enum(ty, name) => format!(
            "{}.{name}",
            ty.trim_start_matches('L')
                .trim_end_matches(';')
                .replace('/', ".")
        ),
        ElementValue::Class(descriptor) => format!(
            "{}.class",
            descriptor_type(&mut descriptor.as_ref()).unwrap_or_else(|| descriptor.to_string())
        ),
        ElementValue::Annotation(value) => annotation(value),
        ElementValue::Array(values) => format!(
            "{{{}}}",
            values
                .iter()
                .map(element_value)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}
fn annotation(value: &Annotation<'_>) -> String {
    let name = value
        .descriptor
        .trim_start_matches('L')
        .trim_end_matches(';')
        .replace('/', ".");
    if value.elements.is_empty() {
        return format!("@{name}");
    }
    let elements = value
        .elements
        .iter()
        .map(|(name, value)| format!("{name}={}", element_value(value)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("@{name}({elements})")
}
fn modifiers(flags: u16, method: bool) -> String {
    let mut words = Vec::new();
    for (bit, word) in [
        (0x0001, "public"),
        (0x0002, "private"),
        (0x0004, "protected"),
        (0x0008, "static"),
        (0x0010, "final"),
        (0x0400, "abstract"),
        (0x0800, "strictfp"),
    ] {
        if flags & bit != 0 {
            words.push(word);
        }
    }
    if method && flags & 0x0020 != 0 {
        words.push("synchronized");
    }
    if method && flags & 0x0040 != 0 {
        words.push("bridge");
    }
    if method && flags & 0x0100 != 0 {
        words.push("native");
    }
    if !method && flags & 0x0040 != 0 {
        words.push("volatile");
    }
    if !method && flags & 0x0080 != 0 {
        words.push("transient");
    }
    words.join(" ")
}
fn field_type(descriptor: &str, attributes: &Attributes<'_>) -> String {
    if let Some(signature) = &attributes.signature
        && let SignatureKind::Field(ty) = &signature.kind
    {
        return type_signature(ty);
    }
    let mut input = descriptor;
    descriptor_type(&mut input).unwrap_or_default()
}
fn descriptor_type(input: &mut &str) -> Option<String> {
    let (head, rest) = input.split_at_checked(1)?;
    *input = rest;
    Some(match head {
        "B" => "byte".into(),
        "C" => "char".into(),
        "D" => "double".into(),
        "F" => "float".into(),
        "I" => "int".into(),
        "J" => "long".into(),
        "S" => "short".into(),
        "Z" => "boolean".into(),
        "V" => "void".into(),
        "[" => format!("{}[]", descriptor_type(input)?),
        "L" | "Q" => {
            let (name, rest) = input.split_once(';')?;
            *input = rest;
            name.replace('/', ".")
        }
        _ => return None,
    })
}
/// Decodes a JVM method descriptor into Java parameter types and its result.
pub fn method_descriptor(descriptor: &str) -> (Vec<String>, String) {
    let Some(mut input) = descriptor.strip_prefix('(') else {
        return (Vec::new(), String::new());
    };
    let mut args = Vec::new();
    while !input.starts_with(')') {
        let Some(ty) = descriptor_type(&mut input) else {
            return (Vec::new(), String::new());
        };
        args.push(ty);
    }
    input = &input[1..];
    (args, descriptor_type(&mut input).unwrap_or_default())
}
fn type_parameter(param: &TypeParameter) -> String {
    let bounds: Vec<String> = param
        .class_bound
        .iter()
        .chain(&param.interface_bounds)
        .map(type_signature)
        .filter(|bound| bound != "java.lang.Object")
        .collect();
    if bounds.is_empty() {
        param.name.clone()
    } else {
        format!("{} extends {}", param.name, bounds.join(" & "))
    }
}
fn type_signature(ty: &TypeSignature) -> String {
    match ty {
        TypeSignature::Base(ch) => {
            let s = ch.to_string();
            descriptor_type(&mut s.as_str()).unwrap_or_default()
        }
        TypeSignature::Variable(name) => name.clone(),
        TypeSignature::Array(inner) => format!("{}[]", type_signature(inner)),
        TypeSignature::Class(parts) => parts
            .iter()
            .map(|part| {
                let mut name = part.name.replace('/', ".");
                if !part.arguments.is_empty() {
                    let arguments: Vec<String> = part
                        .arguments
                        .iter()
                        .map(|arg| match arg {
                            TypeArgument::Any => "?".to_owned(),
                            TypeArgument::Exact(ty) => type_signature(ty),
                            TypeArgument::Extends(ty) => {
                                format!("? extends {}", type_signature(ty))
                            }
                            TypeArgument::Super(ty) => format!("? super {}", type_signature(ty)),
                        })
                        .collect();
                    name.push('<');
                    name.push_str(&arguments.join(", "));
                    name.push('>');
                }
                name
            })
            .collect::<Vec<_>>()
            .join("."),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ModuleInfo {
    name: String,
    requires: Vec<(String, bool)>,
    exports: Vec<(String, Vec<String>)>,
    automatic: bool,
}

fn module_info(module: &jux_classfile::attributes::Module<'_>) -> ModuleInfo {
    ModuleInfo {
        name: module.name.to_string(),
        requires: module
            .requires
            .iter()
            .map(|item| (item.name.to_string(), item.flags & 0x20 != 0))
            .collect(),
        exports: module
            .exports
            .iter()
            .map(|item| {
                (
                    item.package.replace('/', "."),
                    item.targets.iter().map(ToString::to_string).collect(),
                )
            })
            .collect(),
        automatic: false,
    }
}

fn path_module(
    db: &dyn SourceDatabase,
    config: &CompilationView,
    path: &Path,
) -> Option<ModuleInfo> {
    if path.is_dir() {
        let bytes = ClassDirReader::new(path)
            .read_class("module-info")
            .ok()
            .flatten()?;
        let class = decode_class(&bytes, &config.spec_channel).ok()?;
        return class.attributes.module.as_ref().map(module_info);
    }
    let jar = db.archive_cache().jar(path).ok()?;
    if let Some(index) = jar.select("module-info", config.release).entry {
        let bytes = jar.read_entry(index).ok()?;
        db.record_class_load(bytes.len());
        let class = decode_class(&bytes, &config.spec_channel).ok()?;
        return class.attributes.module.as_ref().map(module_info);
    }
    let filename = path.file_name()?.to_str()?;
    let name = jux_classfile::jpms::resolve_jar_module_name(
        &jar,
        filename,
        config.release,
        &config.spec_channel,
    )
    .ok()
    .flatten()?
    .name;
    Some(ModuleInfo {
        name,
        automatic: true,
        ..ModuleInfo::default()
    })
}

fn module_path_readable(
    db: &dyn SourceDatabase,
    config: &CompilationView,
    path: &Path,
    readable: Option<&HashSet<String>>,
) -> bool {
    readable.is_none_or(|readable| {
        path_module(db, config, path).is_some_and(|module| readable.contains(&module.name))
    })
}

#[salsa::tracked(returns(ref))]
fn find_module(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    name: String,
) -> Option<ModuleInfo> {
    let config = view.config(db);
    for path in &config.upgrade_modulepath {
        if let Some(info) = path_module(db, config, path)
            && info.name == name
        {
            return Some(info);
        }
    }
    if let (Some(home), Some(host)) = (&config.jdk_home, config.host_release)
        && let Ok(catalog) = PlatformCatalog::new(home, host.feature(), db.archive_cache())
        && let Ok(Some(module)) = catalog.read_module_descriptor(config.mode, &name)
    {
        return Some(module_info(&module));
    }
    for path in &config.modulepath {
        if let Some(info) = path_module(db, config, path)
            && info.name == name
        {
            return Some(info);
        }
    }
    None
}

#[salsa::tracked(returns(ref))]
fn source_module(db: &dyn SourceDatabase, view: CompilationViewInput) -> Option<ModuleInfo> {
    let file = view.files(db).iter().find(|file| {
        file.path(db)
            .file_name()
            .is_some_and(|name| name == "module-info.java")
    })?;
    let text = jux_db::file_decl_shape(db, *file).module.as_deref()?;
    let text = module_tokens(text);
    let tokens: Vec<&str> = text
        .split(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '_' | '$' | '.')))
        .filter(|s| !s.is_empty())
        .collect();
    let name = tokens
        .windows(2)
        .find(|pair| pair[0] == "module")?
        .get(1)?
        .to_string();
    let mut requires = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i] == "requires" {
            i += 1;
            let mut transitive = false;
            while i < tokens.len() && matches!(tokens[i], "static" | "transitive") {
                transitive |= tokens[i] == "transitive";
                i += 1;
            }
            if let Some(name) = tokens.get(i) {
                requires.push(((*name).to_owned(), transitive));
            }
        }
        i += 1;
    }
    let exports = text
        .split_once('{')?
        .1
        .split(';')
        .filter_map(|directive| {
            let mut parts = directive.trim().strip_prefix("exports ")?.splitn(2, " to ");
            let package = parts.next()?.to_owned();
            let targets = parts.next().map_or_else(Vec::new, |names| {
                names.split(',').map(str::to_owned).collect()
            });
            Some((package, targets))
        })
        .collect();
    Some(ModuleInfo {
        name,
        requires,
        exports,
        automatic: false,
    })
}

fn module_tokens(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut result = String::with_capacity(text.len());
    while let Some(ch) = chars.next() {
        match (ch, chars.peek().copied()) {
            ('/', Some('/')) => {
                chars.next();
                for next in chars.by_ref() {
                    if next == '\n' {
                        break;
                    }
                }
                result.push(' ');
            }
            ('/', Some('*')) => {
                chars.next();
                let mut star = false;
                for next in chars.by_ref() {
                    if star && next == '/' {
                        break;
                    }
                    star = next == '*';
                }
                result.push(' ');
            }
            ('"' | '\'', _) => {
                let mut escape = false;
                for next in chars.by_ref() {
                    if !escape && next == ch {
                        break;
                    }
                    escape = !escape && next == '\\';
                }
                result.push(' ');
            }
            _ => result.push(ch),
        }
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Readability {
    modules: HashSet<String>,
    unnamed: bool,
}

#[salsa::tracked(returns(ref))]
fn readable_modules(db: &dyn SourceDatabase, view: CompilationViewInput) -> Option<Readability> {
    let source = source_module(db, view).as_ref()?;
    let config = view.config(db);
    let mut seen = HashSet::from([source.name.clone(), "java.base".to_owned()]);
    let mut unnamed = false;
    let mut queue: VecDeque<String> = source
        .requires
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    for target in add_reads_targets(config, &source.name) {
        if target == "ALL-UNNAMED" {
            unnamed = true;
        } else {
            queue.push_back(target.to_owned());
        }
    }
    while let Some(name) = queue.pop_front() {
        if !seen.insert(name.clone()) {
            continue;
        }
        if let Some(module) = find_module(db, view, name.clone()) {
            queue.extend(
                module
                    .requires
                    .iter()
                    .filter_map(|(dependency, transitive)| {
                        transitive.then_some(dependency.clone())
                    }),
            );
        }
    }
    Some(Readability {
        modules: seen,
        unnamed,
    })
}

pub(crate) fn source_package_visible(
    db: &dyn SourceDatabase,
    from: CompilationViewInput,
    to: CompilationViewInput,
    package: &str,
) -> bool {
    let from_config = from.config(db);
    let requester = source_module(db, from);
    let requester_name = requester.as_ref().map(|module| module.name.as_str());
    let reads_unnamed = requester_name
        .is_some_and(|name| add_reads_targets(from_config, name).contains(&"ALL-UNNAMED"));
    let Some(target) = source_module(db, to) else {
        return requester.is_none() || reads_unnamed;
    };
    if requester_name == Some(target.name.as_str()) {
        return true;
    }
    let exported = target.exports.iter().any(|(pkg, targets)| {
        pkg == package
            && (targets.is_empty()
                || requester_name.is_some_and(|name| targets.iter().any(|t| t.as_str() == name)))
    });
    if !exported
        && !added_export(
            from_config,
            &target.name,
            &package.replace('.', "/"),
            requester_name,
        )
    {
        return false;
    }
    let Some(requester) = requester else {
        return true;
    };
    let reads = add_reads_targets(from_config, &requester.name);
    if reads.contains(&target.name.as_str()) {
        return true;
    }
    let mut queue: VecDeque<(CompilationViewInput, String)> = requester
        .requires
        .iter()
        .map(|(dependency, _)| (from, dependency.clone()))
        .collect();
    for target_read in reads {
        if target_read != "ALL-UNNAMED" {
            queue.push_back((from, target_read.to_owned()));
        }
    }
    let mut visited = HashSet::new();
    while let Some((view, name)) = queue.pop_front() {
        if name.as_str() == target.name.as_str() {
            return true;
        }
        if !visited.insert(name.clone()) {
            continue;
        }
        for &dep in view.dependencies(db) {
            if let Some(module) = source_module(db, dep)
                && module.name == name
            {
                queue.extend(
                    module
                        .requires
                        .iter()
                        .filter_map(|(next, transitive)| transitive.then_some((dep, next.clone()))),
                );
            }
        }
        if let Some(module) = find_module(db, view, name.clone()).as_ref() {
            queue.extend(
                module
                    .requires
                    .iter()
                    .filter_map(|(next, transitive)| transitive.then_some((view, next.clone()))),
            );
        }
    }
    false
}

/// Finds classes exposed by a module import and its transitive module dependencies.
pub fn module_import_candidates(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    module: &str,
    name: &str,
) -> Vec<String> {
    module_import_query(db, view, module.to_owned(), name.to_owned()).clone()
}

#[salsa::tracked(returns(ref))]
fn module_import_query(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    module: String,
    name: String,
) -> Vec<String> {
    let config = view.config(db);
    let readable = readable_modules(db, view);
    if readable
        .as_ref()
        .is_some_and(|r| !r.modules.contains(&module))
    {
        return Vec::new();
    }
    let requesting = source_module(db, view).as_ref().map(|info| &info.name);
    let mut visited = HashSet::new();
    let mut queue = VecDeque::from([module.clone()]);
    let mut result = Vec::new();
    while let Some(current) = queue.pop_front() {
        if !visited.insert(current.clone()) {
            continue;
        }
        let Some(info) = find_module(db, view, current.clone()) else {
            continue;
        };
        queue.extend(
            info.requires
                .iter()
                .filter_map(|(dependency, transitive)| transitive.then_some(dependency.clone())),
        );
        if info.automatic {
            for path in config.upgrade_modulepath.iter().chain(&config.modulepath) {
                if path_module(db, config, path).is_none_or(|candidate| candidate.name != current) {
                    continue;
                }
                if let Ok(jar) = db.archive_cache().jar(path) {
                    result.extend(
                        jar.class_names()
                            .filter(|entry| {
                                entry.rsplit('/').next() == Some(name.as_str())
                                    && jar.select(entry, config.release).entry.is_some()
                            })
                            .map(|entry| entry.replace('/', ".")),
                    );
                }
            }
            continue;
        }
        for (package, targets) in &info.exports {
            if !targets.is_empty() && !requesting.is_some_and(|name| targets.contains(name)) {
                continue;
            }
            let fqn = format!("{package}.{name}");
            let internal = fqn.replace('.', "/");
            let mut found = false;
            for path in config.upgrade_modulepath.iter().chain(&config.modulepath) {
                if path_module(db, config, path).is_some_and(|candidate| candidate.name == current)
                    && if path.is_dir() {
                        path.join(format!("{internal}.class")).is_file()
                    } else {
                        db.archive_cache()
                            .jar(path)
                            .is_ok_and(|jar| jar.select(&internal, config.release).entry.is_some())
                    }
                {
                    found = true;
                    break;
                }
            }
            if !found {
                found = platform_package_entries(db, view, current.clone(), package.clone())
                    .contains(&internal);
            }
            if found {
                result.push(fqn);
            }
        }
    }
    result.sort_unstable();
    result.dedup();
    result
}

fn jdk_package_in_host(db: &dyn SourceDatabase, home: &Path, package: &str) -> bool {
    db.archive_cache()
        .jimage(&home.join("lib/modules"))
        .ok()
        .and_then(|image| image.modules_for_package(package).ok())
        .is_some_and(|modules| !modules.is_empty())
}

fn named_platform_class(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    internal: &str,
    requester: &str,
    readable: &HashSet<String>,
) -> Option<Arc<TypeDeclShape>> {
    let config = view.config(db);
    let (Some(home), Some(host)) = (&config.jdk_home, config.host_release) else {
        return None;
    };
    let package = internal
        .rsplit_once('/')
        .map_or("", |(package, _)| package)
        .replace('/', ".");
    let visible = |owner: &str| {
        readable.contains(owner)
            && find_module(db, view, owner.to_owned())
                .as_ref()
                .is_some_and(|module| {
                    module.exports.iter().any(|(export, targets)| {
                        export == &package
                            && (targets.is_empty()
                                || targets.iter().any(|target| target == requester))
                    }) || matches!(
                        config.mode,
                        jux_base::PlatformApiMode::SourceTargetOnly { .. }
                    ) && added_export(
                        config,
                        owner,
                        internal.rsplit_once('/').map_or("", |(pkg, _)| pkg),
                        Some(requester),
                    )
                })
    };
    match config.mode {
        jux_base::PlatformApiMode::HistoricalRelease(release)
            if release.feature() < host.feature() =>
        {
            let archive = db.archive_cache().ct_sym(&home.join("lib/ct.sym")).ok()?;
            for (owner, bytes) in archive.lookup(release.feature(), internal).ok()? {
                db.record_class_load(bytes.len());
                if visible(owner)
                    && let Ok(class) = decode_class(&bytes, &config.spec_channel)
                {
                    return Some(Arc::new(convert_class(&class)));
                }
            }
            None
        }
        jux_base::PlatformApiMode::CurrentRelease(release)
            if release.feature() == host.feature() =>
        {
            let catalog = PlatformCatalog::new(home, host.feature(), db.archive_cache()).ok()?;
            let class = catalog.host_class(internal).ok()??;
            if !visible(&class.module) {
                return None;
            }
            db.record_class_load(class.bytes.len());
            decode_class(&class.bytes, &config.spec_channel)
                .ok()
                .map(|class| Arc::new(convert_class(&class)))
        }
        jux_base::PlatformApiMode::SourceTargetOnly { source, target }
            if source <= target && target.feature() <= host.feature() =>
        {
            let catalog = PlatformCatalog::new(home, host.feature(), db.archive_cache()).ok()?;
            let class = catalog.host_class(internal).ok()??;
            if !visible(&class.module) {
                return None;
            }
            db.record_class_load(class.bytes.len());
            decode_class(&class.bytes, &config.spec_channel)
                .ok()
                .map(|class| Arc::new(convert_class(&class)))
        }
        _ => None,
    }
}

#[salsa::tracked(returns(ref))]
fn platform_package_entries(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    module: String,
    package: String,
) -> Vec<String> {
    let config = view.config(db);
    let (Some(home), Some(host)) = (&config.jdk_home, config.host_release) else {
        return Vec::new();
    };
    let internal = package.replace('.', "/");
    match config.mode {
        jux_base::PlatformApiMode::HistoricalRelease(release)
            if release.feature() < host.feature() =>
        {
            let Ok(archive) = db.archive_cache().ct_sym(&home.join("lib/ct.sym")) else {
                return Vec::new();
            };
            archive
                .classes_in_package(release.feature(), &internal)
                .into_iter()
                .filter(|(owner, _)| *owner == module)
                .map(|(_, name)| name.to_owned())
                .collect()
        }
        jux_base::PlatformApiMode::CurrentRelease(release)
            if release.feature() == host.feature() =>
        {
            db.archive_cache()
                .jimage(&home.join("lib/modules"))
                .ok()
                .and_then(|image| image.package_classes(&module, &internal).ok())
                .unwrap_or_default()
        }
        jux_base::PlatformApiMode::SourceTargetOnly { source, target }
            if source <= target && target.feature() <= host.feature() =>
        {
            db.archive_cache()
                .jimage(&home.join("lib/modules"))
                .ok()
                .and_then(|image| image.package_classes(&module, &internal).ok())
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        binary_package_exists, bytecode_class_data, descriptor_type, method_descriptor,
        source_package_visible,
    };
    use jux_base::{Digest, FileId, PlatformApiMode, ReleaseTarget};
    use jux_db::{CompilationView, CompilationViewInput, RootDatabase, SourceFile};
    use salsa::Setter as _;
    use std::{path::PathBuf, sync::Arc};

    fn platform_config(options: &[&str]) -> Option<CompilationView> {
        let home = PathBuf::from(std::env::var_os("JAVA_HOME")?);
        if !home.join("lib/modules").is_file() {
            return None;
        }
        let release_file = std::fs::read_to_string(home.join("release")).expect("JDK release file");
        let version = release_file
            .lines()
            .find_map(|line| line.strip_prefix("JAVA_VERSION=\""))
            .expect("JDK version")
            .split(['.', '"', '-'])
            .next()
            .expect("feature version");
        let host = ReleaseTarget::try_new(version.parse().expect("numeric JDK version"))
            .expect("supported JDK version");
        Some(CompilationView {
            jdk_home: Some(home),
            host_release: Some(host),
            release: host,
            source_level: host,
            mode: PlatformApiMode::SourceTargetOnly {
                source: host,
                target: host,
            },
            compiler_options: options.iter().map(|option| (*option).to_owned()).collect(),
            ..CompilationView::default()
        })
    }

    fn view(
        db: &mut RootDatabase,
        config: CompilationView,
        module: Option<&str>,
    ) -> CompilationViewInput {
        let view = CompilationViewInput::new(db, config, Vec::new(), Vec::new());
        if let Some(text) = module {
            let file = SourceFile::new(
                db,
                FileId::new(0),
                view,
                "module-info.java".into(),
                Arc::from(text),
                Digest::hash(text.as_bytes()),
                String::new(),
            );
            view.set_files(db).to(vec![file]);
        }
        view
    }

    #[test]
    fn add_exports_platform_visibility() {
        let Some(base_config) = platform_config(&[]) else {
            return;
        };
        let mut db = RootDatabase::default();
        let class = "com.sun.crypto.provider.SunJCE";
        let package = "com.sun.crypto.provider";
        let cases: &[(&[&str], Option<&str>, bool)] = &[
            (&[], None, false),
            (
                &["--add-exports=java.base/com.sun.crypto.provider=ALL-UNNAMED"],
                None,
                true,
            ),
            (
                &[
                    "--add-exports",
                    "java.base/com.sun.crypto.provider=other,ALL-UNNAMED",
                ],
                None,
                true,
            ),
            (
                &["--add-exports=java.sql/com.sun.crypto.provider=ALL-UNNAMED"],
                None,
                false,
            ),
            (
                &["--add-exports=java.base/com.sun.crypto.provider.extra=ALL-UNNAMED"],
                None,
                false,
            ),
            (
                &["--add-exports=java.base/com.sun.crypto.provider=other"],
                None,
                false,
            ),
            (
                &["--add-opens=java.base/com.sun.crypto.provider=ALL-UNNAMED"],
                None,
                false,
            ),
            (
                &["--add-exports=java.base/com.sun.crypto.provider=ALL-UNNAMED"],
                Some("module client {}"),
                false,
            ),
            (
                &[
                    "--add-exports",
                    "java.base/com.sun.crypto.provider=other,client",
                ],
                Some("module client {}"),
                true,
            ),
        ];
        for (options, module, expected) in cases {
            let mut config = base_config.clone();
            config.compiler_options = options.iter().map(|option| (*option).to_owned()).collect();
            let view = view(&mut db, config, *module);
            assert_eq!(
                bytecode_class_data(&db, view, class).is_some(),
                *expected,
                "class {options:?} {module:?}"
            );
            assert_eq!(
                binary_package_exists(&db, view, package),
                *expected,
                "package {options:?} {module:?}"
            );
        }
        let mut config = base_config;
        config
            .compiler_options
            .push("--add-exports=java.base/com.sun.crypto.provider=ALL-UNNAMED".into());
        config.mode = PlatformApiMode::CurrentRelease(config.release);
        let current = view(&mut db, config.clone(), None);
        assert!(bytecode_class_data(&db, current, class).is_none());
        assert!(!binary_package_exists(&db, current, package));
        if config.release.feature() > 11 {
            config.release = ReleaseTarget::JAVA_11;
            config.source_level = ReleaseTarget::JAVA_11;
            config.mode = PlatformApiMode::HistoricalRelease(ReleaseTarget::JAVA_11);
            let historical = view(&mut db, config, None);
            assert!(bytecode_class_data(&db, historical, class).is_none());
            assert!(!binary_package_exists(&db, historical, package));
        }
    }

    #[test]
    fn jdk_internal_platform_classes_are_resolvable() {
        let Some(base_config) = platform_config(&[]) else {
            return;
        };
        let mut db = RootDatabase::default();
        let classes = [
            (
                "jdk.internal.vm.annotation.IntrinsicCandidate",
                "jdk.internal.vm.annotation",
            ),
            ("sun.security.util.Debug", "sun.security.util"),
        ];
        let host = base_config.release;
        for mode in [
            PlatformApiMode::SourceTargetOnly {
                source: host,
                target: host,
            },
            PlatformApiMode::CurrentRelease(host),
        ] {
            let mut config = base_config.clone();
            config.mode = mode;
            let view = view(&mut db, config, None);
            for (class, package) in classes {
                assert!(
                    bytecode_class_data(&db, view, class).is_some(),
                    "{mode:?} {class}"
                );
                assert!(
                    binary_package_exists(&db, view, package),
                    "{mode:?} {package}"
                );
            }
        }
    }

    #[test]
    fn add_exports_does_not_grant_readability() {
        let Some(mut config) =
            platform_config(&["--add-exports=java.sql.rowset/com.sun.rowset=client"])
        else {
            return;
        };
        let mut db = RootDatabase::default();
        config.extra_add_modules.push("java.sql.rowset".into());
        let not_reading = view(&mut db, config.clone(), Some("module client {}"));
        assert!(bytecode_class_data(&db, not_reading, "com.sun.rowset.JdbcRowSetImpl").is_none());
        assert!(!binary_package_exists(&db, not_reading, "com.sun.rowset"));
        let reading = view(
            &mut db,
            config,
            Some("module client { requires java.sql.rowset; }"),
        );
        assert!(bytecode_class_data(&db, reading, "com.sun.rowset.JdbcRowSetImpl").is_some());
        assert!(binary_package_exists(&db, reading, "com.sun.rowset"));
    }

    #[test]
    fn add_reads_and_patch_module_control_visibility() {
        let Some(base_config) = platform_config(&[]) else {
            return;
        };
        let mut db = RootDatabase::default();
        let class = "com.sun.rowset.JdbcRowSetImpl";
        let package = "com.sun.rowset";
        let options = [
            "--add-exports=java.sql.rowset/com.sun.rowset=client",
            "--add-reads=client=java.sql.rowset",
        ];
        let with_reads = {
            let mut config = base_config.clone();
            config.compiler_options = options.iter().map(|option| (*option).to_owned()).collect();
            view(&mut db, config, Some("module client {}"))
        };
        assert!(bytecode_class_data(&db, with_reads, class).is_some());
        assert!(binary_package_exists(&db, with_reads, package));
        let mut no_reads_config = base_config.clone();
        no_reads_config.compiler_options =
            vec!["--add-exports=java.sql.rowset/com.sun.rowset=client".into()];
        let no_reads = view(&mut db, no_reads_config, Some("module client {}"));
        assert!(bytecode_class_data(&db, no_reads, class).is_none());
        assert!(!binary_package_exists(&db, no_reads, package));
        let mut all_unnamed_config = base_config;
        all_unnamed_config.extra_add_modules = vec!["java.sql.rowset".into()];
        all_unnamed_config.compiler_options =
            vec!["--add-exports=java.sql.rowset/com.sun.rowset=ALL-UNNAMED".into()];
        let all_unnamed = view(&mut db, all_unnamed_config, None);
        assert!(bytecode_class_data(&db, all_unnamed, class).is_some());

        let target = view(
            &mut db,
            CompilationView::default(),
            Some("module target { exports internal; }"),
        );
        let sealed = view(
            &mut db,
            CompilationView::default(),
            Some("module sealed {}"),
        );
        let plain = view(&mut db, CompilationView::default(), None);
        assert!(!source_package_visible(&db, plain, sealed, "internal"));
        let patch_config = CompilationView {
            compiler_options: vec!["--patch-module=sealed=src".into()],
            ..CompilationView::default()
        };
        let patched = view(&mut db, patch_config, None);
        assert!(source_package_visible(&db, patched, sealed, "internal"));
        let other_module = view(
            &mut db,
            CompilationView {
                compiler_options: vec!["--patch-module=sealed=src".into()],
                ..CompilationView::default()
            },
            Some("module client {}"),
        );
        assert!(!source_package_visible(
            &db,
            other_module,
            sealed,
            "internal"
        ));
        let reads_unnamed = view(
            &mut db,
            CompilationView {
                compiler_options: vec!["--add-reads=client=ALL-UNNAMED".into()],
                ..CompilationView::default()
            },
            Some("module client {}"),
        );
        assert!(source_package_visible(
            &db,
            reads_unnamed,
            plain,
            "internal"
        ));
        let reads_target = view(
            &mut db,
            CompilationView {
                compiler_options: vec!["--add-reads=client=target".into()],
                ..CompilationView::default()
            },
            Some("module client {}"),
        );
        assert!(source_package_visible(
            &db,
            reads_target,
            target,
            "internal"
        ));
        let no_reads = view(
            &mut db,
            CompilationView::default(),
            Some("module client {}"),
        );
        assert!(!source_package_visible(&db, no_reads, target, "internal"));
    }

    #[test]
    fn descriptors_preserve_arrays_and_nested_class_names() {
        assert_eq!(
            method_descriptor("(I[[Ljava/lang/String;)Ljava/util/List;"),
            (
                vec!["int".to_owned(), "java.lang.String[][]".to_owned()],
                "java.util.List".to_owned()
            )
        );
        assert_eq!(
            descriptor_type(&mut "[Qp/Value;"),
            Some("p.Value[]".to_owned())
        );
        assert_eq!(descriptor_type(&mut "Lbroken"), None);
    }
}
