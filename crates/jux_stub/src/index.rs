use crate::FileDeclShape;
use jux_base::FileId;
use std::{collections::BTreeMap, path::PathBuf};

/// Location of a source or binary class.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ClassOrigin {
    /// Source declaration.
    Source {
        /// Source file.
        file: FileId,
        /// Type index.
        index: u32,
    },
    /// Class in an ordered binary search entry.
    Binary {
        /// Archive path.
        path: PathBuf,
        /// Binary class name.
        name: String,
    },
}
/// Candidate returned by a short-name lookup.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SymbolCandidate {
    /// Fully qualified class name.
    pub fqn: String,
    /// Origin of the candidate.
    pub origin: ClassOrigin,
}
/// An annotated source declaration.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AnnotatedTarget {
    /// Source file.
    pub file: FileId,
    /// Type index.
    pub type_index: u32,
    /// Field index if applicable.
    pub field: Option<u32>,
    /// Method index if applicable.
    pub method: Option<u32>,
}
/// A class in a package.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PackageMember {
    /// Simple name.
    pub name: String,
    /// Origin of the class.
    pub origin: ClassOrigin,
}
/// Immutable-snapshot-friendly inverted source and binary declaration index.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StubIndex {
    /// Candidates by simple name, in insertion order.
    pub short_names: BTreeMap<String, Vec<SymbolCandidate>>,
    /// Origins by fully qualified name, in search priority order.
    pub fqns: BTreeMap<String, Vec<ClassOrigin>>,
    /// Source subtypes by declared supertype spelling.
    pub supertypes: BTreeMap<String, Vec<(FileId, u32)>>,
    /// Source declarations by annotation spelling.
    pub annotations: BTreeMap<String, Vec<AnnotatedTarget>>,
    /// Package members in insertion order.
    pub packages: BTreeMap<String, Vec<PackageMember>>,
}
impl StubIndex {
    /// Creates an empty index.
    pub fn new() -> Self {
        Self::default()
    }
    /// Adds one class preserving caller-provided search order.
    pub fn insert_class(&mut self, fqn: &str, origin: ClassOrigin) {
        let (package, name) = fqn.rsplit_once('.').unwrap_or(("", fqn));
        self.short_names
            .entry(name.to_owned())
            .or_default()
            .push(SymbolCandidate {
                fqn: fqn.to_owned(),
                origin: origin.clone(),
            });
        self.fqns
            .entry(fqn.to_owned())
            .or_default()
            .push(origin.clone());
        self.packages
            .entry(package.to_owned())
            .or_default()
            .push(PackageMember {
                name: name.to_owned(),
                origin,
            });
    }
    /// Adds classes visible for the target release using the JAR directory only.
    pub fn insert_jar(
        &mut self,
        path: &std::path::Path,
        archive: &jux_classfile::zip_index::JarArchive,
        release: jux_base::ReleaseTarget,
    ) {
        for name in archive.class_names() {
            if name == "module-info"
                || name.ends_with("/package-info")
                || archive.select(name, release).entry.is_none()
            {
                continue;
            }
            self.insert_class(
                &name.replace('/', "."),
                ClassOrigin::Binary {
                    path: path.to_path_buf(),
                    name: name.to_owned(),
                },
            );
        }
    }
    /// Adds visible classes in a platform package without decompressing classfiles.
    ///
    /// # Errors
    /// Returns an error when the platform catalog cannot enumerate the package.
    pub fn insert_platform_package(
        &mut self,
        catalog: &jux_classfile::platform::PlatformCatalog<'_>,
        mode: jux_base::PlatformApiMode,
        package: &str,
        extra_modules: &[&str],
        archive_path: &std::path::Path,
    ) -> Result<(), jux_classfile::platform::PlatformError> {
        for entry in catalog.list_package_classes(mode, package, extra_modules)? {
            self.insert_class(
                &entry.internal_name.replace('/', "."),
                ClassOrigin::Binary {
                    path: archive_path.to_path_buf(),
                    name: entry.internal_name,
                },
            );
        }
        Ok(())
    }
    /// Adds source declarations, their supertypes and annotations.
    ///
    /// # Panics
    /// A caller-constructed shape must fit in the 32-bit file ordinal space.
    pub fn insert_file(&mut self, file: FileId, shape: &FileDeclShape) {
        let mut names = Vec::with_capacity(shape.types.len());
        for (i, t) in shape.types.iter().enumerate() {
            let prefix = t
                .parent
                .and_then(|p| names.get(p as usize))
                .map_or_else(|| shape.package.clone().unwrap_or_default(), Clone::clone);
            let fqn = if prefix.is_empty() {
                t.name.clone()
            } else {
                format!("{prefix}.{}", t.name)
            };
            let index = u32::try_from(i).expect("source file has more than u32::MAX types");
            self.insert_class(&fqn, ClassOrigin::Source { file, index });
            names.push(fqn);
            for s in t.extends.iter().chain(&t.implements) {
                self.supertypes
                    .entry(s.clone())
                    .or_default()
                    .push((file, index));
            }
            for annotation in &t.annotations {
                self.annotations
                    .entry(annotation.clone())
                    .or_default()
                    .push(AnnotatedTarget {
                        file,
                        type_index: index,
                        field: None,
                        method: None,
                    });
            }
            for (j, f) in t.fields.iter().enumerate() {
                for annotation in &f.annotations {
                    self.annotations
                        .entry(annotation.clone())
                        .or_default()
                        .push(AnnotatedTarget {
                            file,
                            type_index: index,
                            field: Some(u32::try_from(j).expect("too many fields")),
                            method: None,
                        });
                }
            }
            for (j, m) in t.methods.iter().enumerate() {
                for annotation in &m.annotations {
                    self.annotations
                        .entry(annotation.clone())
                        .or_default()
                        .push(AnnotatedTarget {
                            file,
                            type_index: index,
                            field: None,
                            method: Some(u32::try_from(j).expect("too many methods")),
                        });
                }
            }
        }
    }
}

/// Sorted, deduplicated identifier fingerprints. Collisions only add candidates;
/// every occurrence is subsequently checked against its semantic destination.
#[derive(Clone, Debug, Default)]
pub struct IdentifierFilter(Box<[u64]>);

impl IdentifierFilter {
    fn fingerprint(name: &str) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        name.hash(&mut hash);
        hash.finish()
    }

    /// Scans without constructing a syntax tree or attributing method bodies.
    pub fn new(text: &str) -> Self {
        let mut at = 0;
        let mut names = Vec::new();
        for token in jux_lexer::tokenize(text) {
            let end = at + token.len as usize;
            if token.kind == jux_lexer::TokenKind::Ident {
                names.push(Self::fingerprint(&jux_lexer::decode_unicode_escapes(
                    &text[at..end],
                )));
            }
            at = end;
        }
        names.sort_unstable();
        names.dedup();
        Self(names.into_boxed_slice())
    }

    /// False proves that the Java identifier is absent.
    pub fn contains(&self, name: &str) -> bool {
        self.0.binary_search(&Self::fingerprint(name)).is_ok()
    }
}
