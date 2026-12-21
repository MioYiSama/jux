//! Conservative source hierarchy queries for navigation and refactoring.

use jux_base::{FileId, Utf8Offset, Utf8Range};
use jux_db::file_decl_shape;
use jux_hir::{ClassId, resolve_class, resolve_in_class};
use jux_types::contained_subtype;

use crate::{AnalysisSession, NavigationTarget};

fn supported_method(target: &jux_stub::MethodDeclShape) -> bool {
    !target.constructor
        && target.type_params.is_empty()
        && !target
            .modifiers
            .split_whitespace()
            .any(|modifier| matches!(modifier, "private" | "static"))
        && !matches!(
            target.name.as_str(),
            "equals" | "hashCode" | "toString" | "clone" | "finalize"
        )
        && target.params.iter().all(|param| {
            matches!(
                param.ty.trim_end_matches("[]"),
                "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
            )
        })
}

impl AnalysisSession<'_> {
    /// Tests whether a source class is a subtype of another source class.
    pub fn is_subtype(
        &self,
        file: FileId,
        index: u32,
        target_file: FileId,
        target_index: u32,
    ) -> bool {
        let (Some(&source), Some(&target)) =
            (self.sources.get(&file), self.sources.get(&target_file))
        else {
            return false;
        };
        let db = &self.db;
        let Some(from) = file_decl_shape(db, source).types.get(index as usize) else {
            return false;
        };
        let Some(to) = file_decl_shape(db, target).types.get(target_index as usize) else {
            return false;
        };
        let class = ClassId::new(db, source, index);
        let destination = ClassId::new(db, target, target_index);
        if class == destination {
            return true;
        }
        if resolve_in_class(db, class, &to.name) != Some(destination) {
            return false;
        }
        contained_subtype(db, class, &from.name, &to.name)
    }

    /// Returns `(FileId, type index)` pairs for source classes related to `(file, index)`
    /// by subtype or supertype, including the type itself.
    #[must_use]
    pub fn related_source_types(&self, file: FileId, index: u32) -> Vec<(FileId, u32)> {
        let mut related = Vec::new();
        for other_file in self.files() {
            let other_shape = self.decl_shape(other_file);
            for other_index in 0..other_shape.types.len() {
                let Ok(other_index_u32) = u32::try_from(other_index) else {
                    continue;
                };
                if (other_file == file && other_index_u32 == index)
                    || self.is_subtype(other_file, other_index_u32, file, index)
                    || self.is_subtype(file, index, other_file, other_index_u32)
                {
                    related.push((other_file, other_index_u32));
                }
            }
        }
        related
    }

    /// Tests whether every supertype of the related source types resolves.
    #[must_use]
    pub fn related_hierarchy_complete(&self, related: &[(FileId, u32)]) -> bool {
        related.iter().all(|&(file, index)| {
            let Some(&source) = self.sources.get(&file) else {
                return false;
            };
            let Some(class) = file_decl_shape(&self.db, source).types.get(index as usize) else {
                return false;
            };
            let class_id = ClassId::new(&self.db, source, index);
            class
                .extends
                .iter()
                .chain(&class.implements)
                .all(|parent| resolve_in_class(&self.db, class_id, parent).is_some())
        })
    }

    /// Finds the source declaration of the type at a cursor, when unambiguous.
    pub fn type_definition(&self, file: FileId, offset: Utf8Offset) -> Option<NavigationTarget> {
        let facts = self.body_facts(file, offset)?;
        let relative = offset.as_u32().checked_sub(facts.base.as_u32())?;
        let ty = facts
            .inference
            .expr_types
            .iter()
            .filter(|(range, _, _)| {
                range.start().as_u32() <= relative && relative < range.end().as_u32()
            })
            .min_by_key(|(range, _, _)| range.end().as_u32() - range.start().as_u32())
            .map(|(_, ty, _)| ty.as_str())?;
        let source = *self.sources.get(&file)?;
        let class = resolve_class(&self.db, source, ty)?;
        let target_file = class.file(&self.db);
        let range = self
            .source_map(target_file.file_id(&self.db))
            .type_spans
            .get(class.index(&self.db) as usize)?
            .name_range;
        Some(NavigationTarget::Source {
            file: target_file.file_id(&self.db),
            range,
        })
    }

    /// Tests an established source override relationship between two method ordinals.
    pub fn overrides(
        &self,
        file: FileId,
        index: u32,
        method: u32,
        target_file: FileId,
        target_index: u32,
        target_method: u32,
    ) -> bool {
        if (file, index) == (target_file, target_index)
            || !self.is_subtype(file, index, target_file, target_index)
        {
            return false;
        }
        let Some(target) = self
            .source_map(target_file)
            .method_spans
            .get(target_index as usize)
            .and_then(|methods| methods.get(target_method as usize))
        else {
            return false;
        };
        let Some(candidate) = self
            .source_map(file)
            .method_spans
            .get(index as usize)
            .and_then(|methods| methods.get(method as usize))
        else {
            return false;
        };
        self.override_family(target_file, target.name_range)
            .is_some_and(|family| family.contains(&(file, candidate.name_range)))
    }

    /// Returns an established source-only override family, or `None` if uncertain.
    pub fn override_family(
        &self,
        file: FileId,
        declaration: Utf8Range,
    ) -> Option<Vec<(FileId, Utf8Range)>> {
        let map = self.source_map(file);
        let (owner, method) = map
            .method_spans
            .iter()
            .enumerate()
            .find_map(|(owner, spans)| {
                spans
                    .iter()
                    .position(|span| span.name_range == declaration)
                    .map(|method| (owner, method))
            })?;
        let owner = u32::try_from(owner).ok()?;
        let shape = self.decl_shape(file);
        let target = shape.types.get(owner as usize)?.methods.get(method)?;
        if !supported_method(target) {
            return None;
        }
        let mut family = vec![(file, owner, declaration)];
        loop {
            let previous_len = family.len();
            for other in self.files() {
                let other_shape = self.decl_shape(other);
                for (index, class) in other_shape.types.iter().enumerate() {
                    let index = u32::try_from(index).ok()?;
                    let related = family.iter().any(|&(family_file, family_owner, _)| {
                        self.is_subtype(other, index, family_file, family_owner)
                            || self.is_subtype(family_file, family_owner, other, index)
                    });
                    if !related {
                        continue;
                    }
                    if !class.type_params.is_empty() {
                        return None;
                    }
                    let source = *self.sources.get(&other)?;
                    let class_id = ClassId::new(&self.db, source, index);
                    for parent in class.extends.iter().chain(&class.implements) {
                        resolve_in_class(&self.db, class_id, parent)?;
                    }
                    for (method_index, candidate) in class.methods.iter().enumerate() {
                        if candidate.name != target.name
                            || candidate.params.len() != target.params.len()
                        {
                            continue;
                        }
                        if candidate
                            .params
                            .iter()
                            .zip(&target.params)
                            .any(|(a, b)| a.ty != b.ty)
                        {
                            continue;
                        }
                        let modifiers: Vec<_> = candidate.modifiers.split_whitespace().collect();
                        if !candidate.type_params.is_empty()
                            || modifiers
                                .iter()
                                .any(|modifier| matches!(*modifier, "private" | "static" | "final"))
                            || (!modifiers.contains(&"public")
                                && !modifiers.contains(&"protected")
                                && other_shape.package != shape.package
                                && !matches!(
                                    class.kind,
                                    jux_stub::TypeKind::Interface | jux_stub::TypeKind::Annotation
                                ))
                        {
                            return None;
                        }
                        let member = (
                            other,
                            index,
                            self.source_map(other)
                                .method_spans
                                .get(index as usize)?
                                .get(method_index)?
                                .name_range,
                        );
                        if !family.contains(&member) {
                            family.push(member);
                        }
                    }
                }
            }
            if family.len() == previous_len {
                break;
            }
        }
        Some(
            family
                .into_iter()
                .map(|(file, _, range)| (file, range))
                .collect(),
        )
    }
}
