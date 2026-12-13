//! JPMS descriptors and automatic module names for logically named JARs.

use jux_base::{ReleaseTarget, SpecChannel};

use crate::classfile::{ClassfileError, decode_class};
use crate::zip_index::JarArchive;

/// How JPMS determined a module's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ModuleNameSource {
    /// Declared in a module descriptor.
    Explicit,
    /// Declared in the main manifest section.
    Manifest,
    /// Derived from the original archive filename.
    FilenameDerived,
}

/// The name visible to `ModuleFinder`, with its source.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ResolvedModuleName {
    /// Java module name.
    pub name: String,
    /// Origin of the name.
    pub source: ModuleNameSource,
}

/// Resolves a descriptor selected for the target release, or the archive's automatic name.
///
/// Returns `None` when the target predates JPMS.
///
/// # Errors
/// Returns an error for an invalid descriptor, manifest name, or automatic module name.
pub fn resolve_jar_module_name(
    jar: &JarArchive,
    logical_filename: &str,
    target: ReleaseTarget,
    channel: &SpecChannel,
) -> Result<Option<ResolvedModuleName>, ClassfileError> {
    if target.feature() < 9 {
        return Ok(None);
    }
    let (name, source) =
        if let Some(entry) = jar.select("module-info", target).entry {
            let bytes = jar.read_entry(entry)?;
            let module = decode_class(&bytes, channel)?.attributes.module.ok_or(
                ClassfileError::Malformed("module-info.class lacks Module attribute"),
            )?;
            (module.name.into_owned(), ModuleNameSource::Explicit)
        } else if let Some(name) = &jar.manifest().automatic_module_name {
            (name.clone(), ModuleNameSource::Manifest)
        } else {
            (
                derive_automatic_module_name(logical_filename)?,
                ModuleNameSource::FilenameDerived,
            )
        };
    if !is_module_name(&name) {
        return Err(ClassfileError::Malformed("invalid JPMS module name"));
    }
    Ok(Some(ResolvedModuleName { name, source }))
}

/// Derives an automatic module name using the `OpenJDK` JAR filename rules.
///
/// # Errors
/// Returns an error if the filename cannot produce a valid Java module name.
pub fn derive_automatic_module_name(logical_filename: &str) -> Result<String, ClassfileError> {
    let stem = logical_filename
        .strip_suffix(".jar")
        .filter(|name| !name.contains(['/', '\\']))
        .ok_or(ClassfileError::Malformed("not a logical JAR filename"))?;
    let stem = match stem.match_indices('-').find(|(index, _)| {
        let tail = &stem.as_bytes()[index + 1..];
        let digits = tail.iter().take_while(|byte| byte.is_ascii_digit()).count();
        digits != 0 && matches!(tail.get(digits), None | Some(b'.'))
    }) {
        Some((index, _)) => &stem[..index],
        None => stem,
    };
    let mut name = String::with_capacity(stem.len());
    for segment in stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(segment);
    }
    if !is_module_name(&name) {
        return Err(ClassfileError::Malformed(
            "filename yields an invalid JPMS module name",
        ));
    }
    Ok(name)
}

fn is_module_name(name: &str) -> bool {
    name.split('.').all(|segment| {
        let mut chars = segment.chars();
        chars.next().is_some_and(java_start)
            && chars
                .all(|c| java_start(c) || c.is_numeric() || ('\u{300}'..='\u{36f}').contains(&c))
            && !matches!(
                segment,
                "abstract"
                    | "assert"
                    | "boolean"
                    | "break"
                    | "byte"
                    | "case"
                    | "catch"
                    | "char"
                    | "class"
                    | "const"
                    | "continue"
                    | "default"
                    | "do"
                    | "double"
                    | "else"
                    | "enum"
                    | "extends"
                    | "final"
                    | "finally"
                    | "float"
                    | "for"
                    | "goto"
                    | "if"
                    | "implements"
                    | "import"
                    | "instanceof"
                    | "int"
                    | "interface"
                    | "long"
                    | "native"
                    | "new"
                    | "package"
                    | "private"
                    | "protected"
                    | "public"
                    | "return"
                    | "short"
                    | "static"
                    | "strictfp"
                    | "super"
                    | "switch"
                    | "synchronized"
                    | "this"
                    | "throw"
                    | "throws"
                    | "transient"
                    | "try"
                    | "void"
                    | "volatile"
                    | "while"
                    | "_"
                    | "true"
                    | "false"
                    | "null"
            )
    })
}

fn java_start(c: char) -> bool {
    c.is_alphabetic() || matches!(c, '$' | '_')
}

#[cfg(test)]
mod tests {
    use super::derive_automatic_module_name;

    #[test]
    fn derives_names_from_the_first_openjdk_version_boundary() {
        for (filename, name) in [
            ("foo---bar_thing-1.2.3-tests.jar", "foo.bar.thing"),
            ("-foo-42rc.jar", "foo.42rc"),
            ("foo-1-2.jar", "foo.1"),
            ("foo-Bar42+tools.jar", "foo.Bar42.tools"),
            ("org.slf4j-api-2.1.jar", "org.slf4j.api"),
        ] {
            if name
                .split('.')
                .any(|part| part.as_bytes()[0].is_ascii_digit())
            {
                assert!(
                    derive_automatic_module_name(filename).is_err(),
                    "{filename}"
                );
            } else {
                assert_eq!(
                    derive_automatic_module_name(filename).as_deref().ok(),
                    Some(name),
                    "{filename}"
                );
            }
        }
        for filename in [
            "class-1.jar",
            "..-1.jar",
            "../../foo.jar",
            "foo.zip",
            "foo-null.jar",
        ] {
            assert!(
                derive_automatic_module_name(filename).is_err(),
                "{filename}"
            );
        }
    }
}
