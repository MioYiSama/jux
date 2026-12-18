//! Completion of referenced binary declarations and their supertypes.
use super::{Check, K, SyntaxNode};
use jux_db::file_decl_shape;
use jux_hir::{bytecode_class_lookup, resolve_class, resolve_class_at};
use jux_stub::{FileDeclShape, TypeDeclShape};
use rustc_hash::FxHashSet;

fn header_owner(unit: &FileDeclShape, node: &SyntaxNode) -> Option<String> {
    if !node
        .parent()
        .is_some_and(|n| matches!(n.kind(), K::ExtendsClause | K::ImplementsClause))
    {
        return None;
    }
    let mut parts: Vec<_> = node
        .ancestors()
        .filter(|n| {
            matches!(
                n.kind(),
                K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl
            )
        })
        .filter_map(|n| {
            n.child_tokens()
                .find(|t| t.kind() == K::Ident)
                .map(|t| t.text().to_owned())
        })
        .collect();
    parts.reverse();
    let mut owner = parts.join("$");
    if let Some(package) = &unit.package {
        owner = format!("{package}.{owner}");
    }
    Some(owner)
}

fn candidates<'a>(unit: &'a FileDeclShape, name: &'a str) -> impl Iterator<Item = String> + 'a {
    let imports = unit.imports.iter().filter(|i| !i.is_static && !i.is_module);
    let singles = imports
        .clone()
        .filter(move |i| !i.wildcard && i.path.rsplit('.').next() == Some(name))
        .map(|i| i.path.clone());
    let local = unit
        .package
        .as_ref()
        .map_or_else(|| name.to_owned(), |p| format!("{p}.{name}"));
    let wildcards = imports
        .filter(|i| i.wildcard)
        .map(move |i| format!("{}.{name}", i.path));
    name.contains('.')
        .then(|| name.to_owned())
        .into_iter()
        .chain(singles)
        .chain([local, format!("java.lang.{name}")])
        .chain(wildcards)
}

impl Check<'_> {
    pub(super) fn classfile_validation(&mut self, root: &SyntaxNode) {
        let db = self.db;
        let file = self.file;
        let view = file.view(db);
        let config = view.config(db);
        if !config.complete || config.classpath.is_empty() && config.modulepath.is_empty() {
            return;
        }
        if config.source_level.feature() >= 9
            && config
                .classpath
                .iter()
                .any(|p| p.join("module-info.class").is_file())
            && let Err(error) = bytecode_class_lookup(db, view, "module-info")
        {
            self.emit("semantic/bad-class-file", error, root.text_range());
        }
        let unit = file_decl_shape(db, file);
        let mut checked = FxHashSet::default();
        for node in root.descendants().filter(|n| n.kind() == K::ClassType) {
            let name = node
                .children()
                .filter(|n| n.kind() == K::ClassTypeSegment)
                .filter_map(|n| n.child_tokens().find(|t| t.kind() == K::Ident))
                .map(|t| t.text().to_owned())
                .collect::<Vec<_>>()
                .join(".");
            if name.is_empty() || resolve_class_at(db, file, &node).is_some() {
                continue;
            }
            let owner = header_owner(unit, &node);
            if !checked.insert((name.clone(), owner.clone())) {
                continue;
            }
            for path in candidates(unit, &name) {
                match bytecode_class_lookup(db, view, &path) {
                    Ok(None) => continue,
                    Err(error) => self.emit(
                        "semantic/bad-class-file",
                        format!("cannot access {path}: {error}"),
                        node.text_range(),
                    ),
                    Ok(Some(class)) => {
                        self.complete_hierarchy(&path, &class, owner.as_deref(), &node);
                    }
                }
                break;
            }
        }
    }

    fn complete_hierarchy(
        &mut self,
        name: &str,
        class: &TypeDeclShape,
        owner: Option<&str>,
        node: &SyntaxNode,
    ) {
        let db = self.db;
        let view = self.file.view(db);
        let mut pending: Vec<_> = class
            .extends
            .iter()
            .chain(&class.implements)
            .cloned()
            .collect();
        let mut visited = FxHashSet::default();
        while let Some(parent) = pending.pop() {
            let parent = parent.split('<').next().unwrap_or(&parent).trim();
            if owner == Some(parent) || parent == name {
                self.emit(
                    "semantic/cyclic-inheritance",
                    format!("cyclic inheritance involving {parent}"),
                    node.text_range(),
                );
                return;
            }
            if !visited.insert(parent.to_owned()) || resolve_class(db, self.file, parent).is_some()
            {
                continue;
            }
            match bytecode_class_lookup(db, view, parent) {
                Ok(Some(base)) => {
                    pending.extend(base.extends.iter().chain(&base.implements).cloned());
                }
                // Non-header references do not force completion of inherited
                // members. That happens when the receiver is actually used.
                Ok(None) if owner.is_none() || view.config(db).jdk_home.is_none() => {}
                Ok(None) => {
                    self.emit(
                        "semantic/class-completion-failed",
                        format!("cannot access {name}: class file for {parent} not found"),
                        node.text_range(),
                    );
                    return;
                }
                Err(error) => {
                    self.emit(
                        "semantic/bad-class-file",
                        format!("cannot access {parent}: {error}"),
                        node.text_range(),
                    );
                    return;
                }
            }
        }
    }
}
