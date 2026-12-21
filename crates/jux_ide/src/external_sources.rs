//! Materialization of source archives and binary declaration stubs.

use crate::{Context, Target};
use jux_base::Utf8Range;
use jux_stub::{DeclSourceMap, FileDeclShape, TypeDeclShape, TypeKind};
use std::fmt::Write as _;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

fn digest(bytes: &[u8]) -> String {
    jux_base::Digest::hash(bytes).to_hex()
}

fn materialize(path: &Path, text: &str) -> io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing cache directory"))?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(text.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o444))?;
    }
    #[cfg(windows)]
    {
        let mut permissions = file.as_file().metadata()?.permissions();
        permissions.set_readonly(true);
        file.as_file().set_permissions(permissions)?;
    }
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn signature_name(signature: &str) -> &str {
    signature.split('(').next().unwrap_or(signature)
}
fn select(
    shape: &FileDeclShape,
    map: &DeclSourceMap,
    class: &str,
    signature: Option<&str>,
) -> Option<Utf8Range> {
    let simple = class.rsplit(['.', '$']).next()?;
    let (i, ty) = shape
        .types
        .iter()
        .enumerate()
        .find(|(_, ty)| ty.name == simple)?;
    let Some(sig) = signature else {
        return Some(map.type_spans.get(i)?.name_range);
    };
    let name = signature_name(sig);
    if sig.contains('(') {
        let params = sig.split_once('(')?.1.strip_suffix(')')?;
        let wanted: Vec<_> = if params.is_empty() {
            Vec::new()
        } else {
            params.split(',').map(str::trim).collect()
        };
        let pos = ty.methods.iter().position(|m| {
            m.name == name
                && m.params.len() == wanted.len()
                && m.params.iter().zip(&wanted).all(|(p, want)| {
                    p.ty == *want || p.ty.rsplit('.').next() == want.rsplit('.').next()
                })
        })?;
        Some(map.method_spans.get(i)?.get(pos)?.name_range)
    } else if let Some(pos) = ty
        .enum_constants
        .iter()
        .position(|constant| constant == name)
    {
        Some(map.enum_constant_spans.get(i)?.get(pos)?.name_range)
    } else {
        let pos = ty.fields.iter().position(|f| f.name == name)?;
        Some(map.field_spans.get(i)?.get(pos)?.name_range)
    }
}

pub(crate) struct ExternalSource<'a> {
    pub(crate) text: &'a str,
    pub(crate) shape: FileDeclShape,
    pub(crate) map: DeclSourceMap,
    pub(crate) range: Utf8Range,
}

impl<'a> ExternalSource<'a> {
    fn parse(text: &'a str, class: &str, signature: Option<&str>) -> Option<Self> {
        let parse = jux_syntax::parse(text, jux_syntax::ParseMode::Chameleon);
        let (shape, map, _) = jux_stub::extract(&parse.syntax(), text);
        let range = select(&shape, &map, class, signature)?;
        Some(Self {
            text,
            shape,
            map,
            range,
        })
    }
}

#[cfg(test)]
fn parse_select(text: &str, class: &str, signature: Option<&str>) -> Option<Utf8Range> {
    Some(ExternalSource::parse(text, class, signature)?.range)
}

fn render(class: &str, ty: &TypeDeclShape) -> String {
    let mut out = String::new();
    if let Some((package, _)) = class.rsplit_once('.') {
        let _ = write!(out, "package {package};\n\n");
    }
    for a in &ty.annotations {
        out.push_str(a);
        out.push('\n');
    }
    let kind = match ty.kind {
        TypeKind::Record => "record",
        TypeKind::Enum => "enum",
        TypeKind::Interface => "interface",
        TypeKind::Annotation => "@interface",
        _ => "class",
    };
    let modifiers = ty
        .modifiers
        .split_whitespace()
        .filter(|modifier| {
            !(matches!(ty.kind, TypeKind::Enum | TypeKind::Record) && *modifier == "final")
        })
        .collect::<Vec<_>>()
        .join(" ");
    let _ = write!(out, "{modifiers} {kind} {}", ty.name);
    if !ty.type_params.is_empty() {
        let _ = write!(out, "<{}>", ty.type_params.join(", "));
    }
    if ty.kind == TypeKind::Record {
        let _ = write!(
            out,
            "({})",
            ty.components
                .iter()
                .map(|c| format!("{} {}", c.ty, c.name))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !ty.extends.is_empty() && !matches!(ty.kind, TypeKind::Enum | TypeKind::Record) {
        let _ = write!(out, " extends {}", ty.extends.join(", "));
    }
    if !ty.implements.is_empty() {
        let _ = write!(out, " implements {}", ty.implements.join(", "));
    }
    if !ty.permits.is_empty() {
        let _ = write!(out, " permits {}", ty.permits.join(", "));
    }
    out.push_str(" {\n");
    if ty.kind == TypeKind::Enum && !ty.enum_constants.is_empty() {
        let _ = writeln!(out, "    {};", ty.enum_constants.join(", "));
    }
    render_members(&mut out, ty);
    out.push_str("}\n");
    out
}

fn render_members(out: &mut String, ty: &TypeDeclShape) {
    for f in &ty.fields {
        for a in &f.annotations {
            let _ = writeln!(out, "    {a}");
        }
        let _ = write!(out, "    {} {} {}", f.modifiers, f.ty, f.name);
        if let Some(value) = &f.constant {
            let _ = write!(out, " = {value}");
        } else if f.modifiers.split_whitespace().any(|m| m == "final")
            || matches!(ty.kind, TypeKind::Interface | TypeKind::Annotation)
        {
            let value = match f.ty.as_str() {
                "boolean" => "false",
                "byte" | "short" | "int" | "long" | "char" => "0",
                "float" => "0.0f",
                "double" => "0.0",
                _ => "null",
            };
            let _ = write!(out, " = {value}");
        }
        out.push_str(";\n");
    }
    for m in &ty.methods {
        for a in &m.annotations {
            let _ = writeln!(out, "    {a}");
        }
        let _ = write!(out, "    {} ", m.modifiers);
        if !m.type_params.is_empty() {
            let _ = write!(out, "<{}> ", m.type_params.join(", "));
        }
        if !m.constructor {
            let _ = write!(out, "{} ", m.return_type);
        }
        let _ = write!(
            out,
            "{}({})",
            if m.constructor { &ty.name } else { &m.name },
            m.params
                .iter()
                .map(|p| format!("{}{} {}", p.ty, if p.varargs { "..." } else { "" }, p.name))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if !m.throws.is_empty() {
            let _ = write!(out, " throws {}", m.throws.join(", "));
        }
        if m.modifiers
            .split_whitespace()
            .any(|s| s == "abstract" || s == "native")
            || matches!(ty.kind, TypeKind::Interface | TypeKind::Annotation)
        {
            out.push_str(";\n");
        } else {
            out.push_str(" { throw new UnsupportedOperationException(\"compiled bytecode\"); }\n");
        }
    }
}

fn archive_source<T>(
    ctx: &Context<'_>,
    archive: &Path,
    class: &str,
    signature: Option<&str>,
    consume: &impl Fn(ExternalSource<'_>, &dyn Fn() -> std::path::PathBuf) -> Option<T>,
) -> Option<T> {
    let jar = ctx.session.archives().jar(archive).ok()?;
    let outer = class.split('$').next().unwrap_or(class).replace('.', "/");
    let entry = format!("{outer}.java");
    let suffix = format!("/{entry}");
    let (index, _) = jar
        .entries()
        .find(|(_, name)| *name == entry || name.ends_with(&suffix))?;
    let bytes = jar.read_entry(index).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    consume(ExternalSource::parse(text, class, signature)?, &|| {
        ctx.cache
            .join("lsp-sources/src")
            .join(jar.digest().to_hex())
            .join(&entry)
    })
}

// Hover consumes the parsed declaration directly. Only navigation needs a file on disk.
pub(crate) fn with_source<T>(
    ctx: &Context<'_>,
    class: &str,
    signature: Option<&str>,
    consume: impl Fn(ExternalSource<'_>, &dyn Fn() -> std::path::PathBuf) -> Option<T>,
) -> Option<T> {
    let binary = ctx.session.resolve_binary_class(ctx.file, class)?;
    if let Some(result) = ctx
        .archives
        .get(&binary.archive)
        .or_else(|| ctx.archives.get(binary.archive.parent()?.parent()?))
        .and_then(|source| archive_source(ctx, source, class, signature, &consume))
    {
        return Some(result);
    }
    let text = render(class, &binary.shape);
    consume(ExternalSource::parse(&text, class, signature)?, &|| {
        ctx.cache
            .join("lsp-sources/stubs")
            .join(digest(&binary.bytes))
            .join(format!("{}.java", class.replace('.', "/")))
    })
}

/// Locates a binary symbol in attached sources or an immutable rendered stub.
#[must_use]
pub fn resolve(ctx: &Context<'_>, class: &str, signature: Option<&str>) -> Option<Target> {
    with_source(ctx, class, signature, |source, path| {
        let path = path();
        materialize(&path, source.text).ok()?;
        Some(Target {
            path,
            range: source.range,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{materialize, parse_select, render};
    use jux_stub::{MethodDeclShape, ParamShape, TypeDeclShape};

    #[test]
    fn selects_an_enum_constant_before_a_same_named_synthetic_field() {
        let shape = TypeDeclShape {
            name: "E".into(),
            kind: jux_stub::TypeKind::Enum,
            enum_constants: vec!["A".into()],
            fields: vec![jux_stub::FieldDeclShape {
                name: "A".into(),
                ty: "p.E".into(),
                ..jux_stub::FieldDeclShape::default()
            }],
            ..TypeDeclShape::default()
        };
        let text = render("p.E", &shape);
        let selected = parse_select(&text, "p.E", Some("A")).expect("enum constant is present");
        assert_eq!(
            &text[selected.start().as_usize()..selected.end().as_usize()],
            "A"
        );
        assert_eq!(
            selected.start().as_usize(),
            text.find('A').expect("enum constant line")
        );
    }

    #[test]
    fn selects_the_requested_overload_from_source() {
        let source = "package p; class C { void run(int n) {} void run(String s) {} int field; }";
        let selected = parse_select(source, "p.C", Some("run(String)"))
            .expect("the matching overload is present");
        assert_eq!(
            &source[selected.start().as_usize()..selected.end().as_usize()],
            "run"
        );
        assert!(selected.start().as_usize() > source.find("run(int").expect("first overload"));
        assert!(parse_select(source, "p.C", Some("run(boolean)")).is_none());
    }

    #[test]
    fn rendered_stub_exposes_member_and_is_read_only() {
        let shape = TypeDeclShape {
            name: "C".into(),
            methods: vec![MethodDeclShape {
                name: "get".into(),
                return_type: "int".into(),
                params: vec![ParamShape {
                    name: "n".into(),
                    ty: "int".into(),
                    ..ParamShape::default()
                }],
                ..MethodDeclShape::default()
            }],
            ..TypeDeclShape::default()
        };
        let text = render("p.C", &shape);
        assert!(parse_select(&text, "p.C", Some("get(int)")).is_some());
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("p/C.java");
        materialize(&path, &text).expect("materialize stub");
        assert_eq!(std::fs::read_to_string(&path).expect("read stub"), text);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path)
                    .expect("stub metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o444
            );
        }
    }
}
