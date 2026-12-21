use crate::FileDeclShape;
use jux_base::FileId;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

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
#[derive(Debug, Default, Clone)]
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
    order: OrderState,
}

impl PartialEq for StubIndex {
    fn eq(&self, other: &Self) -> bool {
        self.short_names == other.short_names
            && self.fqns == other.fqns
            && self.supertypes == other.supertypes
            && self.annotations == other.annotations
            && self.packages == other.packages
    }
}

impl Eq for StubIndex {}

/// Insertion provenance used to keep replacement entries in full-rebuild order.
#[derive(Debug, Default, Clone)]
struct OrderState {
    source_paths: BTreeMap<FileId, PathBuf>,
    binary_paths: HashMap<ClassOrigin, Vec<PathBuf>>,
}

fn insertion_index_origin<'a, 'o, T>(
    entries: &'a [T],
    new_path: &Path,
    new_phase: u8,
    order: &'o OrderState,
    mut origin: impl FnMut(&'a T) -> &'a ClassOrigin,
) -> usize {
    let new_rank = (new_path, new_phase);
    let mut binary_occurrences: HashMap<&'a ClassOrigin, usize> = HashMap::new();
    entries
        .iter()
        .position(|entry| {
            let existing = match origin(entry) {
                ClassOrigin::Source { file, .. } => {
                    order.source_paths.get(file).map(|path| (path.as_path(), 0))
                }
                ClassOrigin::Binary { .. } => {
                    let origin = origin(entry);
                    let occurrence = binary_occurrences.get(origin).copied().unwrap_or(0);
                    binary_occurrences.insert(origin, occurrence + 1);
                    order
                        .binary_paths
                        .get(origin)
                        .and_then(|paths| paths.get(occurrence))
                        .map(|path| (path.as_path(), 1))
                }
            };
            match existing {
                Some(existing) => existing > new_rank,
                None => true,
            }
        })
        .unwrap_or(entries.len())
}

fn insertion_index_file<'a, T>(
    entries: &'a [T],
    new_path: &Path,
    new_phase: u8,
    order: &OrderState,
    mut file: impl FnMut(&'a T) -> FileId,
) -> usize {
    let new_rank = (new_path, new_phase);
    entries
        .iter()
        .position(|entry| match order.source_paths.get(&file(entry)) {
            Some(path) => (path.as_path(), 0) > new_rank,
            None => true,
        })
        .unwrap_or(entries.len())
}

impl StubIndex {
    /// Creates an empty index.
    pub fn new() -> Self {
        Self::default()
    }
    /// Adds one class preserving caller-provided search order.
    pub fn insert_class(&mut self, fqn: &str, origin: ClassOrigin) {
        self.insert_class_with_order(fqn, origin, None);
    }
    /// Adds one binary class attributed to `owner_path` in full-rebuild order.
    pub fn insert_binary_class(&mut self, fqn: &str, origin: ClassOrigin, owner_path: &Path) {
        if matches!(origin, ClassOrigin::Binary { .. }) {
            self.order
                .binary_paths
                .entry(origin.clone())
                .or_default()
                .push(owner_path.to_path_buf());
        }
        self.insert_class(fqn, origin);
    }
    fn insert_class_with_order(
        &mut self,
        fqn: &str,
        origin: ClassOrigin,
        order: Option<(&Path, u8)>,
    ) {
        let (package, name) = fqn.rsplit_once('.').unwrap_or(("", fqn));
        let candidate = SymbolCandidate {
            fqn: fqn.to_owned(),
            origin: origin.clone(),
        };
        let member = PackageMember {
            name: name.to_owned(),
            origin: origin.clone(),
        };
        if let Some((path, phase)) = order {
            let position = self.short_names.get(name).map_or(0, |entries| {
                insertion_index_origin(entries, path, phase, &self.order, |c| &c.origin)
            });
            self.short_names
                .entry(name.to_owned())
                .or_default()
                .insert(position, candidate);
            let position = self.fqns.get(fqn).map_or(0, |entries| {
                insertion_index_origin(entries, path, phase, &self.order, |origin| origin)
            });
            self.fqns
                .entry(fqn.to_owned())
                .or_default()
                .insert(position, origin);
            let position = self.packages.get(package).map_or(0, |entries| {
                insertion_index_origin(entries, path, phase, &self.order, |member| &member.origin)
            });
            self.packages
                .entry(package.to_owned())
                .or_default()
                .insert(position, member);
        } else {
            self.short_names
                .entry(name.to_owned())
                .or_default()
                .push(candidate);
            self.fqns.entry(fqn.to_owned()).or_default().push(origin);
            self.packages
                .entry(package.to_owned())
                .or_default()
                .push(member);
        }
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
    /// Adds source declarations in full-build append order and records provenance.
    ///
    /// # Panics
    /// A caller-constructed shape must fit in the 32-bit file ordinal space.
    pub fn insert_source_file(&mut self, file: FileId, shape: &FileDeclShape, path: &Path) {
        self.order.source_paths.insert(file, path.to_path_buf());
        self.insert_file_impl(file, shape, None);
    }
    fn insert_source_file_ordered(&mut self, file: FileId, shape: &FileDeclShape, path: &Path) {
        self.order.source_paths.insert(file, path.to_path_buf());
        self.insert_file_impl(file, shape, Some(path));
    }
    /// Adds source declarations, their supertypes and annotations.
    ///
    /// # Panics
    /// A caller-constructed shape must fit in the 32-bit file ordinal space.
    pub fn insert_file(&mut self, file: FileId, shape: &FileDeclShape) {
        self.insert_file_impl(file, shape, None);
    }
    fn insert_file_impl(&mut self, file: FileId, shape: &FileDeclShape, order: Option<&Path>) {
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
            match order {
                Some(path) => self.insert_class_with_order(
                    &fqn,
                    ClassOrigin::Source { file, index },
                    Some((path, 0)),
                ),
                None => self.insert_class(&fqn, ClassOrigin::Source { file, index }),
            }
            names.push(fqn);
            for s in t.extends.iter().chain(&t.implements) {
                self.insert_supertype(s, (file, index), order);
            }
            for annotation in &t.annotations {
                self.insert_annotation(
                    annotation,
                    AnnotatedTarget {
                        file,
                        type_index: index,
                        field: None,
                        method: None,
                    },
                    order,
                );
            }
            for (j, f) in t.fields.iter().enumerate() {
                for annotation in &f.annotations {
                    self.insert_annotation(
                        annotation,
                        AnnotatedTarget {
                            file,
                            type_index: index,
                            field: Some(u32::try_from(j).expect("too many fields")),
                            method: None,
                        },
                        order,
                    );
                }
            }
            for (j, m) in t.methods.iter().enumerate() {
                for annotation in &m.annotations {
                    self.insert_annotation(
                        annotation,
                        AnnotatedTarget {
                            file,
                            type_index: index,
                            field: None,
                            method: Some(u32::try_from(j).expect("too many methods")),
                        },
                        order,
                    );
                }
            }
        }
    }
    fn insert_supertype(&mut self, spelling: &str, entry: (FileId, u32), order: Option<&Path>) {
        match order {
            Some(path) => {
                let position = self.supertypes.get(spelling).map_or(0, |entries| {
                    insertion_index_file(entries, path, 0, &self.order, |&(owner, _)| owner)
                });
                self.supertypes
                    .entry(spelling.to_owned())
                    .or_default()
                    .insert(position, entry);
            }
            None => self
                .supertypes
                .entry(spelling.to_owned())
                .or_default()
                .push(entry),
        }
    }
    fn insert_annotation(&mut self, spelling: &str, target: AnnotatedTarget, order: Option<&Path>) {
        match order {
            Some(path) => {
                let position = self.annotations.get(spelling).map_or(0, |entries| {
                    insertion_index_file(entries, path, 0, &self.order, |target| target.file)
                });
                self.annotations
                    .entry(spelling.to_owned())
                    .or_default()
                    .insert(position, target);
            }
            None => self
                .annotations
                .entry(spelling.to_owned())
                .or_default()
                .push(target),
        }
    }
    /// Removes every source contribution owned by `file`, preserving other entries.
    pub fn remove_file(&mut self, file: FileId) {
        fn retain_entries<T>(map: &mut BTreeMap<String, Vec<T>>, mut keep: impl FnMut(&T) -> bool) {
            map.retain(|_, entries| {
                entries.retain(&mut keep);
                !entries.is_empty()
            });
        }
        fn is_source(origin: &ClassOrigin, file: FileId) -> bool {
            matches!(origin, ClassOrigin::Source { file: owner, .. } if *owner == file)
        }
        retain_entries(&mut self.short_names, |candidate| {
            !is_source(&candidate.origin, file)
        });
        retain_entries(&mut self.fqns, |origin| !is_source(origin, file));
        retain_entries(&mut self.supertypes, |&(owner, _)| owner != file);
        retain_entries(&mut self.annotations, |target| target.file != file);
        retain_entries(&mut self.packages, |member| {
            !is_source(&member.origin, file)
        });
        self.order.source_paths.remove(&file);
    }
    /// Replaces all source contributions for `file` with `shape`.
    pub fn replace_file(&mut self, file: FileId, shape: &FileDeclShape) {
        let path = self.order.source_paths.get(&file).cloned();
        self.remove_file(file);
        match path {
            Some(path) => self.insert_source_file_ordered(file, shape, &path),
            None => self.insert_file(file, shape),
        }
    }
    /// Replaces source contributions for `file` at `path`, preserving full-rebuild order.
    pub fn replace_file_at(&mut self, file: FileId, shape: &FileDeclShape, path: &Path) {
        self.remove_file(file);
        self.insert_source_file_ordered(file, shape, path);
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

#[cfg(test)]
mod tests {
    use super::{ClassOrigin, StubIndex};
    use crate::FileDeclShape;
    use jux_base::FileId;
    use std::path::PathBuf;

    fn shape(source: &str) -> FileDeclShape {
        let parse = jux_syntax::parse(source, jux_syntax::ParseMode::Full);
        crate::extract(&parse.syntax(), source).0
    }

    fn binary(path: &str, name: &str) -> ClassOrigin {
        ClassOrigin::Binary {
            path: PathBuf::from(path),
            name: name.to_owned(),
        }
    }

    #[test]
    fn remove_file_matches_fresh_index_with_remaining_file() {
        let first = shape(
            "package p; @Deprecated class A extends Base implements Runnable { @Mark int f; }",
        );
        let second = shape("package q; @Ann class B extends Base { @Override void m() {} }");
        let mut index = StubIndex::new();
        index.insert_file(FileId::new(0), &first);
        index.insert_file(FileId::new(1), &second);
        index.remove_file(FileId::new(0));

        let mut fresh = StubIndex::new();
        fresh.insert_file(FileId::new(1), &second);
        assert_eq!(index, fresh);
    }

    #[test]
    fn remove_file_preserves_order_of_other_sources_and_prunes_empty_keys() {
        let first = shape("package p; class Shared extends Base { @Old int f; }");
        let second = shape("package p; class Shared extends Base { @Middle int f; }");
        let third = shape("package p; class Shared extends Base { @New int f; }");
        let mut index = StubIndex::new();
        index.insert_file(FileId::new(0), &first);
        index.insert_file(FileId::new(1), &second);
        index.insert_file(FileId::new(2), &third);
        index.remove_file(FileId::new(1));

        assert_eq!(
            index.supertypes.get("Base"),
            Some(&vec![(FileId::new(0), 0), (FileId::new(2), 0)])
        );
        assert!(!index.annotations.contains_key("@Middle"));
        assert_eq!(
            index.annotations.get("@Old").map(|targets| targets[0].file),
            Some(FileId::new(0))
        );
        assert_eq!(
            index.annotations.get("@New").map(|targets| targets[0].file),
            Some(FileId::new(2))
        );
        assert!(
            index
                .short_names
                .get("Shared")
                .is_some_and(|entries| entries.len() == 2)
        );
        assert!(
            index
                .packages
                .get("p")
                .is_some_and(|entries| entries.len() == 2)
        );
    }

    #[test]
    fn replace_file_removes_stale_package_type_supertype_and_annotation_entries() {
        let before = shape(
            "package a; @Old class Thing extends OldBase implements OldInterface { @Mark int f; }",
        );
        let after = shape(
            "package b; @New class Renamed extends NewBase implements NewInterface { @Other void m() {} }",
        );
        let mut index = StubIndex::new();
        index.insert_file(FileId::new(0), &before);
        index.replace_file(FileId::new(0), &after);

        let mut fresh = StubIndex::new();
        fresh.insert_file(FileId::new(0), &after);
        assert_eq!(index, fresh);
        assert!(!index.short_names.contains_key("Thing"));
        assert!(!index.fqns.contains_key("a.Thing"));
        assert!(!index.packages.contains_key("a"));
        assert!(!index.supertypes.contains_key("OldBase"));
        assert!(!index.supertypes.contains_key("OldInterface"));
        assert!(!index.annotations.contains_key("@Old"));
        assert!(!index.annotations.contains_key("@Mark"));
        assert!(index.fqns.contains_key("b.Renamed"));
        assert!(index.annotations.contains_key("@New"));
        assert!(index.annotations.contains_key("@Other"));
    }

    #[test]
    fn replace_file_preserves_full_rebuild_precedence_for_shared_and_binary_keys() {
        let first_path = PathBuf::from("/workspace/A.java");
        let second_path = PathBuf::from("/workspace/B.java");
        let first_before = shape("package p; @Shared class Shared extends Base { @Ann int f; }");
        let second = shape("package q; @Shared class Shared extends Base { @Ann int f; }");
        let first_after =
            shape("package p; @Shared class Shared extends Base implements Extra { @Ann int f; }");
        let renamed = shape("package p; @Shared class Renamed extends Base { @Ann int f; }");
        let shared_binary = binary("lib.jar", "p/Shared");
        let renamed_binary = binary("lib.jar", "p/Renamed");
        let mut index = StubIndex::new();
        index.insert_source_file(FileId::new(0), &first_before, &first_path);
        index.insert_binary_class("p.Shared", shared_binary.clone(), &first_path);
        index.insert_binary_class("p.Renamed", renamed_binary.clone(), &first_path);
        index.insert_source_file(FileId::new(1), &second, &second_path);

        index.replace_file(FileId::new(0), &first_after);
        let mut fresh = StubIndex::new();
        fresh.insert_source_file(FileId::new(0), &first_after, &first_path);
        fresh.insert_binary_class("p.Shared", shared_binary.clone(), &first_path);
        fresh.insert_binary_class("p.Renamed", renamed_binary.clone(), &first_path);
        fresh.insert_source_file(FileId::new(1), &second, &second_path);
        assert_eq!(index, fresh);
        let origins = index.fqns.get("p.Shared").expect("shared fqn");
        assert!(matches!(
            &origins[0],
            ClassOrigin::Source { file, .. } if *file == FileId::new(0)
        ));
        assert!(matches!(&origins[1], ClassOrigin::Binary { .. }));
        assert_eq!(
            index
                .supertypes
                .get("Base")
                .expect("shared supertype")
                .as_slice(),
            &[(FileId::new(0), 0), (FileId::new(1), 0)]
        );
        assert_eq!(
            index
                .annotations
                .get("@Shared")
                .expect("shared annotation")
                .iter()
                .map(|target| target.file)
                .collect::<Vec<_>>(),
            vec![FileId::new(0), FileId::new(1)]
        );

        index.replace_file(FileId::new(0), &renamed);
        let mut fresh = StubIndex::new();
        fresh.insert_source_file(FileId::new(0), &renamed, &first_path);
        fresh.insert_binary_class("p.Shared", shared_binary, &first_path);
        fresh.insert_binary_class("p.Renamed", renamed_binary, &first_path);
        fresh.insert_source_file(FileId::new(1), &second, &second_path);
        assert_eq!(index, fresh);
        let origins = index.fqns.get("p.Renamed").expect("renamed fqn");
        assert!(matches!(
            &origins[0],
            ClassOrigin::Source { file, .. } if *file == FileId::new(0)
        ));
        assert!(matches!(&origins[1], ClassOrigin::Binary { .. }));
    }

    #[test]
    fn remove_file_keeps_binary_and_other_source_duplicate_fqns() {
        let removed = shape("package p; @Removed class C extends RemovedBase {}");
        let kept = shape("package p; @Kept class C implements KeptBase {}");
        let mut index = StubIndex::new();
        index.insert_class("p.C", binary("library.jar", "p/C"));
        index.insert_file(FileId::new(0), &removed);
        index.insert_file(FileId::new(1), &kept);
        index.remove_file(FileId::new(0));

        let origins = index.fqns.get("p.C").expect("duplicate fqn remains");
        assert_eq!(origins.len(), 2);
        assert!(matches!(&origins[0], ClassOrigin::Binary { .. }));
        assert!(matches!(
            &origins[1],
            ClassOrigin::Source { file, index: 0 } if *file == FileId::new(1)
        ));
        assert!(
            index
                .short_names
                .get("C")
                .is_some_and(|entries| entries.len() == 2)
        );
        assert!(
            index
                .packages
                .get("p")
                .is_some_and(|entries| entries.len() == 2)
        );
        assert!(!index.annotations.contains_key("@Removed"));
        assert!(index.annotations.contains_key("@Kept"));
        assert!(!index.supertypes.contains_key("RemovedBase"));
        assert!(index.supertypes.contains_key("KeptBase"));

        index.remove_file(FileId::new(1));
        let origins = index.fqns.get("p.C").expect("binary fqn remains");
        assert_eq!(origins.as_slice(), &[binary("library.jar", "p/C")]);
        assert!(index.annotations.is_empty());
        assert!(index.supertypes.is_empty());
    }
}
