//! File-level source name lookup and conservative import-use proofs.

use std::collections::HashSet;

use jux_base::Utf8Range;
use jux_db::{CompilationViewInput, SourceDatabase, SourceFile, file_decl_shape, file_source_map};
use jux_diagnostics::{Diagnostic, FileSpan};
use jux_stub::ImportDeclShape;
use jux_syntax::{SyntaxKind, SyntaxNode};

use crate::{ClassId, bytecode_class_data};

/// The source range and removal proof for an import declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportFact {
    /// The complete import declaration, excluding unrelated trivia.
    pub range: Utf8Range,
    /// Whether the import is unnecessary for all observed references.
    pub unused: bool,
    /// Whether deleting the import preserves the observed bindings.
    pub safe_to_remove: bool,
}

fn views(db: &dyn SourceDatabase, root: CompilationViewInput) -> Vec<CompilationViewInput> {
    let mut result = vec![root];
    if root.config(db).source_visibility == jux_db::SourceVisibility::Direct {
        for &dependency in root.dependencies(db) {
            if !result.contains(&dependency) {
                result.push(dependency);
            }
        }
        return result;
    }
    let mut i = 0;
    while i < result.len() {
        for &dependency in result[i].dependencies(db) {
            if !result.contains(&dependency) {
                result.push(dependency);
            }
        }
        i += 1;
    }
    result
}

#[derive(Debug, PartialEq, Eq)]
struct SourceIndex {
    declarations: jux_stub::StubIndex,
    files: std::collections::HashMap<jux_base::FileId, SourceFile>,
}

#[salsa::tracked(returns(ref))]
fn source_index(db: &dyn SourceDatabase, view: CompilationViewInput) -> SourceIndex {
    let mut result = SourceIndex {
        declarations: jux_stub::StubIndex::new(),
        files: std::collections::HashMap::new(),
    };
    for dependency in views(db, view) {
        for &file in dependency.files(db) {
            let shape = file_decl_shape(db, file);
            if dependency != view
                && !crate::bytecode::source_package_visible(
                    db,
                    view,
                    dependency,
                    shape.package.as_deref().unwrap_or_default(),
                )
            {
                continue;
            }
            result.declarations.insert_file(file.file_id(db), shape);
            result.files.insert(file.file_id(db), file);
        }
    }
    result
}

fn source_fqn(db: &dyn SourceDatabase, view: CompilationViewInput, fqn: &str) -> Option<ClassId> {
    let index = source_index(db, view);
    match index.declarations.fqns.get(fqn)?.first()? {
        jux_stub::ClassOrigin::Source {
            file,
            index: declaration,
        } => Some(ClassId::new(db, *index.files.get(file)?, *declaration)),
        jux_stub::ClassOrigin::Binary { .. } => None,
    }
}

/// Returns whether a package is observable from a compilation view.
pub fn package_exists(db: &dyn SourceDatabase, view: CompilationViewInput, package: &str) -> bool {
    let legacy = view.config(db).source_level.feature() < 9;
    views(db, view).iter().any(|&dependency| {
        dependency.files(db).iter().any(|&file| {
            let shape = file_decl_shape(db, file);
            let Some(found) = shape.package.as_deref() else {
                return false;
            };
            (found == package
                || (legacy
                    && found
                        .strip_prefix(package)
                        .is_some_and(|tail| tail.starts_with('.'))))
                && (dependency == view
                    || crate::bytecode::source_package_visible(db, view, dependency, found))
        })
    }) || crate::bytecode::binary_package_exists(db, view, package)
}

fn is_accessible(db: &dyn SourceDatabase, from: SourceFile, class: ClassId) -> bool {
    let origin = file_decl_shape(db, class.file(db));
    let caller = file_decl_shape(db, from);
    let same_package = origin.package == caller.package;
    let mut current = Some(class.index(db));
    while let Some(index) = current {
        let Some(ty) = origin.types.get(index as usize) else {
            return false;
        };
        let implicitly_public = ty
            .parent
            .and_then(|parent| origin.types.get(parent as usize))
            .is_some_and(|parent| {
                matches!(
                    parent.kind,
                    jux_stub::TypeKind::Interface | jux_stub::TypeKind::Annotation
                )
            });
        if !same_package
            && !implicitly_public
            && !ty
                .modifiers
                .split_whitespace()
                .any(|modifier| modifier == "public")
        {
            return false;
        }
        if ty
            .modifiers
            .split_whitespace()
            .any(|modifier| modifier == "private")
            && class.file(db) != from
        {
            return false;
        }
        current = ty.parent;
    }
    true
}

fn is_static_type(db: &dyn SourceDatabase, class: ClassId) -> bool {
    let shape = file_decl_shape(db, class.file(db));
    let Some(ty) = shape.types.get(class.index(db) as usize) else {
        return false;
    };
    let Some(parent) = ty.parent.and_then(|index| shape.types.get(index as usize)) else {
        return false;
    };
    ty.modifiers
        .split_whitespace()
        .any(|modifier| modifier == "static")
        || matches!(
            ty.kind,
            jux_stub::TypeKind::Interface
                | jux_stub::TypeKind::Annotation
                | jux_stub::TypeKind::Enum
                | jux_stub::TypeKind::Record
        )
        || matches!(
            parent.kind,
            jux_stub::TypeKind::Interface | jux_stub::TypeKind::Annotation
        )
}

fn qualified(package: &str, name: &str) -> String {
    if package.is_empty() {
        name.to_owned()
    } else {
        format!("{package}.{name}")
    }
}

/// Looks up a canonical binary type, resolving member names through their
/// enclosing classes. Never interpret a package segment as a class solely
/// because a top-level binary happens to contain a dollar sign.
pub fn binary_declaration(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    name: &str,
) -> Option<(String, std::sync::Arc<jux_stub::TypeDeclShape>)> {
    if let Some(ty) = bytecode_class_data(db, view, name) {
        return Some((name.to_owned(), ty));
    }
    for (end, _) in name.rmatch_indices('.') {
        let owner = &name[..end];
        if bytecode_class_data(db, view, owner).is_none() {
            continue;
        }
        let mut binary = owner.to_owned();
        let mut result = None;
        for segment in name[end + 1..].split('.') {
            binary.push('$');
            binary.push_str(segment);
            let ty = bytecode_class_data(db, view, &binary)?;
            if ty.name != segment {
                return None;
            }
            result = Some(ty);
        }
        return Some((binary, result?));
    }
    None
}

/// Resolves a source class visible from a compilation unit.
///
/// Binary types have no source `ClassId` and return `None`. Ambiguous source
/// on-demand imports also return `None` instead of choosing an arbitrary winner.
pub fn resolve_class(db: &dyn SourceDatabase, file: SourceFile, name: &str) -> Option<ClassId> {
    resolve_class_inner(db, file, name, &mut HashSet::new())
}

fn resolve_class_inner(
    db: &dyn SourceDatabase,
    file: SourceFile,
    name: &str,
    active: &mut HashSet<ClassId>,
) -> Option<ClassId> {
    let shape = file_decl_shape(db, file);
    let view = file.view(db);
    if name.contains('.') {
        if let Some(found) =
            source_fqn(db, view, name).filter(|&class| is_accessible(db, file, class))
        {
            return Some(found);
        }
        let (head, tail) = name.split_once('.')?;
        let mut outer = resolve_class_inner(db, file, head, active)?;
        for segment in tail.split('.') {
            outer = member_type_inner(db, outer, segment, active)?;
            if !is_accessible(db, file, outer) {
                return None;
            }
        }
        return Some(outer);
    }
    if let Some(&index) = shape.top_level_types.iter().find(|&&index| {
        shape
            .types
            .get(index as usize)
            .is_some_and(|ty| ty.name == name)
    }) {
        return Some(ClassId::new(db, file, index));
    }
    let mut single = None;
    for import in &shape.imports {
        if !import.is_module && !import.wildcard && import.path.rsplit('.').next() == Some(name) {
            let candidate = source_fqn(db, view, &import.path).filter(|&candidate| {
                is_accessible(db, file, candidate)
                    && (!import.is_static || is_static_type(db, candidate))
            });
            if single.is_some() && single != candidate {
                return None;
            }
            if candidate.is_none() && bytecode_class_data(db, view, &import.path).is_some() {
                return None;
            }
            single = candidate.or(single);
        }
    }
    if single.is_some() {
        return single;
    }
    let package = shape.package.as_deref().unwrap_or("");
    let local_name = qualified(package, name);
    if let Some(found) = source_fqn(db, view, &local_name) {
        return Some(found);
    }
    if bytecode_class_data(db, view, &local_name).is_some() {
        return None;
    }
    let mut winner = None;
    let mut binary = false;
    for (package, is_static) in shape
        .imports
        .iter()
        .filter(|import| import.wildcard && !import.is_module)
        .map(|import| (import.path.as_str(), import.is_static))
        .chain(std::iter::once(("java.lang", false)))
    {
        let fqn = qualified(package, name);
        let source = source_fqn(db, view, &fqn).or_else(|| {
            let owner = source_fqn(db, view, package)?;
            member_type_inner(db, owner, name, active)
        });
        if let Some(candidate) = source.filter(|&candidate| {
            // A public inherited member may be selected through an accessible
            // subtype even if the member's declaring class isn't accessible.
            (is_accessible(db, file, candidate)
                || (source_fqn(db, view, package)
                    .is_some_and(|owner| is_accessible(db, file, owner))
                    && file_decl_shape(db, candidate.file(db)).types[candidate.index(db) as usize]
                        .modifiers
                        .split_whitespace()
                        .any(|flag| flag == "public")))
                && (!is_static || is_static_type(db, candidate))
        }) {
            if binary || winner.is_some_and(|other| other != candidate) {
                return None;
            }
            winner = Some(candidate);
        } else if bytecode_class_data(db, view, &fqn).is_some() {
            if winner.is_some() || binary {
                return None;
            }
            binary = true;
        }
    }
    module_import_winner(db, file, name, winner, binary)
        .ok()
        .flatten()
}

fn module_import_winner(
    db: &dyn SourceDatabase,
    file: SourceFile,
    name: &str,
    mut winner: Option<ClassId>,
    mut binary: bool,
) -> Result<Option<ClassId>, ()> {
    let shape = file_decl_shape(db, file);
    let view = file.view(db);
    for module in shape
        .imports
        .iter()
        .filter(|import| import.is_module)
        .map(|import| import.path.as_str())
        .chain((shape.kind == jux_stub::CompilationUnitKind::Compact).then_some("java.base"))
    {
        for fqn in crate::bytecode::module_import_candidates(db, view, module, name) {
            if let Some(candidate) = source_fqn(db, view, &fqn) {
                if binary || winner.is_some_and(|other| other != candidate) {
                    return Err(());
                }
                winner = Some(candidate);
            } else if bytecode_class_data(db, view, &fqn).is_some() {
                if winner.is_some() {
                    return Err(());
                }
                binary = true;
            }
        }
    }
    Ok(winner)
}

/// Looks up a declaration name from a class header or member signature.
/// Lexical and inherited member types take precedence over unit imports.
pub fn resolve_in_class(db: &dyn SourceDatabase, class: ClassId, name: &str) -> Option<ClassId> {
    let file = class.file(db);
    let shape = file_decl_shape(db, file);
    let mut parts = name.split('.');
    let head = parts.next()?;
    let mut current = Some(class);
    while let Some(scope) = current {
        let ty = shape.types.get(scope.index(db) as usize)?;
        if let Some(mut found) = (ty.name == head)
            .then_some(scope)
            .or_else(|| member_type(db, scope, head))
        {
            for segment in parts {
                found = member_type(db, found, segment)?;
            }
            return Some(found);
        }
        current = ty.parent.map(|index| ClassId::new(db, file, index));
    }
    resolve_class(db, file, name)
}

fn direct_member(db: &dyn SourceDatabase, owner: ClassId, name: &str) -> Option<ClassId> {
    let file = owner.file(db);
    let index = file_decl_shape(db, file)
        .types
        .iter()
        .position(|t| t.parent == Some(owner.index(db)) && t.name == name)?;
    Some(ClassId::new(db, file, u32::try_from(index).ok()?))
}

/// Resolves a name in an extends or implements clause, outside the class body.
/// Its own members are not in scope here (JLS §6.3).
pub fn header_type(db: &dyn SourceDatabase, owner: ClassId, name: &str) -> Option<ClassId> {
    header_type_inner(db, owner, name, &mut HashSet::new())
}

fn header_type_inner(
    db: &dyn SourceDatabase,
    owner: ClassId,
    name: &str,
    active: &mut HashSet<ClassId>,
) -> Option<ClassId> {
    let file = owner.file(db);
    let shape = file_decl_shape(db, file);
    let mut parts = name.split('.');
    let first = parts.next()?;
    let mut index = shape.types.get(owner.index(db) as usize)?.parent;
    while let Some(i) = index {
        let parent = ClassId::new(db, file, i);
        let ty = shape.types.get(i as usize)?;
        if let Some(mut found) = (ty.name == first)
            .then_some(parent)
            .or_else(|| member_type_inner(db, parent, first, active))
        {
            for part in parts {
                found = direct_member(db, found, part)?;
            }
            return Some(found);
        }
        index = ty.parent;
    }
    resolve_class_inner(db, file, name, active)
}

fn member_type(db: &dyn SourceDatabase, owner: ClassId, name: &str) -> Option<ClassId> {
    member_type_inner(db, owner, name, &mut HashSet::new())
}

fn member_type_inner(
    db: &dyn SourceDatabase,
    owner: ClassId,
    name: &str,
    active: &mut HashSet<ClassId>,
) -> Option<ClassId> {
    if !active.insert(owner) {
        return None;
    }
    let result = find_member_type(db, owner, name, active);
    active.remove(&owner);
    result
}

fn find_member_type(
    db: &dyn SourceDatabase,
    owner: ClassId,
    name: &str,
    active: &mut HashSet<ClassId>,
) -> Option<ClassId> {
    let shape = file_decl_shape(db, owner.file(db));
    let ty = &shape.types[owner.index(db) as usize];
    if let Some(found) = direct_member(db, owner, name) {
        return Some(found);
    }
    if ty.extends.is_empty() && ty.implements.is_empty() {
        return None;
    }
    let mut seen = HashSet::new();
    let mut todo = vec![owner];
    let mut candidate = None;
    while let Some(scope) = todo.pop() {
        if !seen.insert(scope) {
            continue;
        }
        if scope != owner
            && let Some(found) = direct_member(db, scope, name)
        {
            let child = &file_decl_shape(db, found.file(db)).types[found.index(db) as usize];
            if !child.modifiers.split_whitespace().any(|m| m == "private")
                && is_accessible(db, owner.file(db), found)
            {
                if candidate.is_some_and(|id| id != found) {
                    return None;
                }
                candidate = Some(found);
            }
            continue;
        }
        let shape = file_decl_shape(db, scope.file(db));
        let ty = &shape.types[scope.index(db) as usize];
        for base in ty.extends.iter().chain(&ty.implements) {
            if let Some(parent) =
                header_type_inner(db, scope, base.split('<').next()?.trim(), active)
            {
                todo.push(parent);
            }
        }
    }
    candidate
}

/// Resolves a type name at a syntax location, including enclosing member types.
///
/// The node should contain the name being resolved in the file's full syntax tree.
pub fn resolve_class_at(
    db: &dyn SourceDatabase,
    file: SourceFile,
    node: &SyntaxNode,
) -> Option<ClassId> {
    let mut name = String::new();
    for token in node
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
    {
        match token.kind() {
            SyntaxKind::Ident => name.push_str(token.identifier_text()?.as_ref()),
            SyntaxKind::Dot => name.push('.'),
            SyntaxKind::Lt => break,
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    let (first, suffix) = name
        .split_once('.')
        .map_or((name.as_str(), None), |(first, rest)| (first, Some(rest)));
    let map = file_source_map(db, file);
    let mut scopes: Vec<_> = map
        .type_spans
        .iter()
        .enumerate()
        .filter(|(_, span)| span.full_range.contains_range(node.text_range()))
        .collect();
    scopes.sort_by_key(|(_, span)| span.full_range.len());
    for (index, _) in scopes {
        let Ok(index) = u32::try_from(index) else {
            continue;
        };
        let mut todo = vec![ClassId::new(db, file, index)];
        let mut seen = HashSet::new();
        while let Some(scope) = todo.pop() {
            if !seen.insert(scope) {
                continue;
            }
            let owner_shape = file_decl_shape(db, scope.file(db));
            let Some(owner) = owner_shape.types.get(scope.index(db) as usize) else {
                continue;
            };
            let found = if owner.name == first {
                Some(scope)
            } else {
                owner_shape
                    .types
                    .iter()
                    .enumerate()
                    .find(|(_, ty)| ty.parent == Some(scope.index(db)) && ty.name == first)
                    .and_then(|(i, _)| u32::try_from(i).ok())
                    .map(|i| ClassId::new(db, scope.file(db), i))
            };
            if let Some(found) = found {
                if let Some(suffix) = suffix {
                    let owner_shape = file_decl_shape(db, found.file(db));
                    let mut current = found.index(db);
                    for segment in suffix.split('.') {
                        let (index, _) = owner_shape
                            .types
                            .iter()
                            .enumerate()
                            .find(|(_, ty)| ty.parent == Some(current) && ty.name == segment)?;
                        current = u32::try_from(index).ok()?;
                    }
                    return Some(ClassId::new(db, found.file(db), current));
                }
                return Some(found);
            }
            for base in owner.extends.iter().chain(&owner.implements) {
                if let Some(base) =
                    resolve_in_class(db, scope, base.split('<').next().unwrap_or(base))
                {
                    todo.push(base);
                }
            }
        }
    }
    resolve_class(db, file, &name)
}

fn doc_references(text: &str, names: &mut HashSet<String>) {
    // Only documentation references count; prose and code examples do not.
    for marker in ["{@link", "{@linkplain", "@see", "@throws", "@exception"] {
        for (position, _) in text.match_indices(marker) {
            let rest = &text[position + marker.len()..];
            if !rest.starts_with(char::is_whitespace) {
                continue;
            }
            let target = rest
                .trim_start()
                .split(['}', '\n', '\r'])
                .next()
                .unwrap_or("");
            for part in target.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')) {
                if !part.is_empty() {
                    names.insert(part.to_owned());
                }
            }
        }
    }
}

fn references(root: &SyntaxNode) -> HashSet<String> {
    let mut names = HashSet::new();
    for token in root
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
    {
        for trivia in token
            .leading_trivia()
            .into_iter()
            .chain(token.trailing_trivia())
        {
            if matches!(
                trivia.kind(),
                SyntaxKind::DocComment | SyntaxKind::MarkdownDocComment
            ) {
                doc_references(trivia.text(), &mut names);
            }
        }
        if token.kind() != SyntaxKind::Ident
            || token.parent().ancestors().any(|node| {
                matches!(
                    node.kind(),
                    SyntaxKind::ImportDecl | SyntaxKind::PackageDecl
                )
            })
        {
            continue;
        }
        if let Some(name) = token.identifier_text() {
            names.insert(name.into_owned());
        }
    }
    names
}

fn import_may_supply(
    db: &dyn SourceDatabase,
    view: CompilationViewInput,
    import: &ImportDeclShape,
    names: &HashSet<String>,
) -> bool {
    if import.is_module {
        // A module import can export many packages. Without a complete module
        // export index, absence of a particular type cannot be proven.
        return !names.is_empty();
    }
    if !import.wildcard {
        return import
            .path
            .rsplit('.')
            .next()
            .is_some_and(|name| names.contains(name));
    }
    if import.is_static {
        // Inherited members and overload sets may contribute names not present
        // on the declaring class itself, so retain on-demand static imports.
        return !names.is_empty();
    }
    if !view.config(db).complete {
        return !names.is_empty();
    }
    names.iter().any(|name| {
        let fqn = qualified(&import.path, name);
        source_fqn(db, view, &fqn).is_some() || bytecode_class_data(db, view, &fqn).is_some()
    })
}

/// Computes import usage, retaining imports whenever a removal cannot be proven safe.
pub fn import_usage(
    db: &dyn SourceDatabase,
    file: SourceFile,
    root: &SyntaxNode,
) -> Vec<ImportFact> {
    let shape = file_decl_shape(db, file);
    let source_map = file_source_map(db, file);
    let names = references(root);
    let view = file.view(db);
    let incomplete_tree = root
        .descendants()
        .any(|node| node.kind() == SyntaxKind::LazyBlock);
    shape
        .imports
        .iter()
        .zip(&source_map.import_spans)
        .map(|(import, span)| {
            let same_package = !import.is_static
                && !import.wildcard
                && !import.is_module
                && import.path.rsplit_once('.').is_some_and(|(package, name)| {
                    Some(package) == shape.package.as_deref()
                        && (source_fqn(db, view, &import.path).is_some()
                            || bytecode_class_data(db, view, &import.path).is_some())
                        && !shape.imports.iter().any(|other| {
                            !other.is_static
                                && !other.wildcard
                                && !other.is_module
                                && other.path != import.path
                                && other.path.rsplit('.').next() == Some(name)
                        })
                });
            let java_lang = !import.is_static
                && !import.wildcard
                && !import.is_module
                && view.config(db).complete
                && import.path.strip_prefix("java.lang.").is_some_and(|name| {
                    !name.contains('.')
                        && bytecode_class_data(db, view, &import.path).is_some()
                        && !shape
                            .types
                            .iter()
                            .any(|ty| ty.parent.is_none() && ty.name == name)
                        && source_fqn(
                            db,
                            view,
                            &qualified(shape.package.as_deref().unwrap_or(""), name),
                        )
                        .is_none()
                        && bytecode_class_data(
                            db,
                            view,
                            &qualified(shape.package.as_deref().unwrap_or(""), name),
                        )
                        .is_none()
                        && !shape.imports.iter().any(|other| {
                            other.is_module
                                || other.wildcard
                                || (other.path != import.path
                                    && other.path.rsplit('.').next() == Some(name))
                        })
                });
            let unused = !shape.has_syntax_errors
                && !incomplete_tree
                && (same_package || java_lang || !import_may_supply(db, view, import, &names));
            ImportFact {
                range: span.declaration_range,
                unused,
                safe_to_remove: unused,
            }
        })
        .collect()
}

/// Reports conflicting top-level declarations and explicit type imports.
pub fn declaration_diagnostics(db: &dyn SourceDatabase, file: SourceFile) -> Vec<Diagnostic> {
    let shape = file_decl_shape(db, file);
    let map = file_source_map(db, file);
    let mut diagnostics = Vec::new();
    let mut types = HashSet::new();
    for (ty, span) in shape.types.iter().zip(&map.type_spans) {
        if !types.insert((ty.parent, ty.name.as_str())) {
            diagnostics.push(Diagnostic::error(
                "semantic/duplicate-type",
                format!("duplicate type {}", ty.name),
                FileSpan::new(file.file_id(db), span.name_range),
            ));
        }
    }
    let mut imported = std::collections::HashMap::new();
    for (import, span) in shape.imports.iter().zip(&map.import_spans) {
        if file.view(db).config(db).complete
            && !shape.has_syntax_errors
            && !import.is_module
            && !import.wildcard
        {
            let view = file.view(db);
            let missing = if import.is_static {
                if let Some((owner, member)) = import.path.rsplit_once('.') {
                    let source = source_fqn(db, view, owner);
                    if let Some(class) = source {
                        let declarations = file_decl_shape(db, class.file(db));
                        let ty = &declarations.types[class.index(db) as usize];
                        !ty.fields.iter().any(|field| field.name == member)
                            && !ty.methods.iter().any(|method| method.name == member)
                            && !ty.enum_constants.iter().any(|name| name == member)
                            && !declarations.types.iter().any(|nested| {
                                nested.parent == Some(class.index(db)) && nested.name == member
                            })
                            && ty.extends.is_empty()
                            && ty.implements.is_empty()
                    } else if let Some((_, ty)) = binary_declaration(db, view, owner) {
                        !ty.fields.iter().any(|field| field.name == member)
                            && !ty.methods.iter().any(|method| method.name == member)
                            && ty.extends.is_empty()
                            && ty.implements.is_empty()
                    } else {
                        true
                    }
                } else {
                    true
                }
            } else {
                source_fqn(db, view, &import.path).is_none()
                    && binary_declaration(db, view, &import.path).is_none()
            };
            if missing {
                diagnostics.push(Diagnostic::error(
                    "semantic/unresolved-import",
                    format!("cannot resolve import {}", import.path),
                    FileSpan::new(file.file_id(db), span.name_range),
                ));
            }
        }
        if import.is_static || import.is_module || import.wildcard {
            continue;
        }
        let Some(name) = import.path.rsplit('.').next() else {
            continue;
        };
        if let Some(previous) = imported.insert(name, import.path.as_str())
            && previous != import.path
        {
            diagnostics.push(Diagnostic::error(
                "semantic/conflicting-import",
                format!("conflicting imports for {name}"),
                FileSpan::new(file.file_id(db), span.name_range),
            ));
        }
    }
    conflicting_static_type_imports(db, file, &mut diagnostics);
    diagnostics
}

fn conflicting_static_type_imports(
    db: &dyn SourceDatabase,
    file: SourceFile,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let shape = file_decl_shape(db, file);
    let map = file_source_map(db, file);
    for (index, import) in shape.imports.iter().enumerate() {
        if import.wildcard || import.is_module {
            continue;
        }
        let Some(name) = import.path.rsplit('.').next() else {
            continue;
        };
        let Some(first) = imported_type(db, file, import) else {
            continue;
        };
        for (offset, other) in shape.imports[index + 1..].iter().enumerate() {
            if !other.wildcard
                && !other.is_module
                && other.is_static != import.is_static
                && other.path.rsplit('.').next() == Some(name)
                && imported_type(db, file, other).is_some_and(|second| second != first)
            {
                diagnostics.push(Diagnostic::error(
                    "semantic/conflicting-import",
                    format!("conflicting imports for {name}"),
                    FileSpan::new(
                        file.file_id(db),
                        map.import_spans[index + 1 + offset].declaration_range,
                    ),
                ));
            }
        }
    }
}

fn imported_type<'a>(
    db: &dyn SourceDatabase,
    file: SourceFile,
    import: &'a ImportDeclShape,
) -> Option<&'a str> {
    let view = file.view(db);
    if let Some(class) = source_fqn(db, view, &import.path) {
        return (is_accessible(db, file, class)
            && (!import.is_static || is_static_type(db, class)))
        .then_some(import.path.as_str());
    }
    bytecode_class_data(db, view, &import.path).map(|_| import.path.as_str())
}

#[cfg(test)]
mod tests {
    use super::references;
    use jux_syntax::{ParseMode, parse};

    #[test]
    fn imports_do_not_count_as_references_but_documentation_does() {
        let source = "import a.Unused; import a.Linked; import a.Failure; /** {@link Linked} @throws Failure when failed */ class Demo {}";
        let names = references(&parse(source, ParseMode::Full).syntax());
        assert!(!names.contains("Unused"));
        assert!(names.contains("Linked"));
        assert!(names.contains("Failure"));
    }

    #[test]
    fn javadoc_method_parameter_types_are_references() {
        let source =
            "import a.First; import a.Second; /** {@link #call(First, Second)} */ class Demo {}";
        let names = references(&parse(source, ParseMode::Full).syntax());
        assert!(names.contains("First"));
        assert!(names.contains("Second"));
    }

    #[test]
    fn ordinary_comments_and_string_literals_do_not_count_as_references() {
        let source = "import a.Unused; // Unused\nclass Demo { String s = \"Unused\"; }";
        let names = references(&parse(source, ParseMode::Full).syntax());
        assert!(!names.contains("Unused"));
    }
}
