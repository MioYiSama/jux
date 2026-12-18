//! Override-equivalence, erased descriptor conflicts and inherited defaults.

use super::interface_methods::binary_parent;
use super::{Check, access, has, incompatible_return, simple};
use jux_augment::class_members;
use jux_base::Utf8Range;
use jux_db::{SourceDatabase, file_source_map};
use jux_hir::{ClassId, resolve_in_class};
use jux_stub::{MethodDeclShape, TypeDeclShape, TypeKind};
use jux_types::MethodSignature;
use rustc_hash::{FxHashMap, FxHashSet};

fn type_arguments(name: &str) -> Option<Vec<&str>> {
    let inner = name.split_once('<')?.1.strip_suffix('>')?;
    let mut depth = 0usize;
    let mut start = 0;
    let mut result = Vec::new();
    for (index, ch) in inner.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                result.push(inner[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    result.push(inner[start..].trim());
    Some(result)
}

fn binary_signatures(
    parent: &TypeDeclShape,
    use_site: &str,
    method: &MethodDeclShape,
) -> Option<(MethodDeclShape, MethodDeclShape)> {
    if !method.type_params.is_empty() {
        return None;
    }
    let arguments = type_arguments(use_site)?;
    if arguments.len() != parent.type_params.len() {
        return None;
    }
    let mut projected = method.clone();
    let mut erased = method.clone();
    for ((parameter, adapted), raw) in method
        .params
        .iter()
        .zip(&mut projected.params)
        .zip(&mut erased.params)
    {
        let ty = parameter.ty.trim();
        let mut element = ty;
        while let Some(inner) = element.strip_suffix("[]") {
            element = inner.trim_end();
        }
        let suffix = &ty[element.len()..];
        if element.contains('<') {
            return None;
        }
        if let Some(index) = parent
            .type_params
            .iter()
            .position(|p| p.split_whitespace().next() == Some(element))
        {
            let bound = parent.type_params[index]
                .split_once(" extends ")
                .map_or("Object", |(_, bound)| {
                    bound.split('&').next().unwrap_or(bound).trim()
                });
            adapted.ty = format!("{}{suffix}", arguments[index]);
            raw.ty = format!("{}{suffix}", bound.split('<').next().unwrap_or(bound));
        }
    }
    Some((projected, erased))
}

struct Entry<'a> {
    owner: ClassId,
    method: &'a MethodDeclShape,
    local: Option<Utf8Range>,
}

fn extends(db: &dyn SourceDatabase, from: ClassId, to: ClassId) -> bool {
    let mut seen = FxHashSet::default();
    let mut stack = vec![from];
    while let Some(id) = stack.pop() {
        if id == to {
            return true;
        }
        if !seen.insert(id) {
            continue;
        }
        let shape = class_members(db, id);
        for parent in shape.extends.iter().chain(&shape.implements) {
            if let Some(base) = resolve_in_class(db, id, parent.split('<').next().unwrap_or(parent))
            {
                stack.push(base);
            }
        }
    }
    false
}

fn overrides_before_projection(db: &dyn SourceDatabase, sub: &Entry<'_>, base: &Entry<'_>) -> bool {
    if sub.owner == base.owner || !extends(db, sub.owner, base.owner) {
        return false;
    }
    let local = MethodSignature::in_class(db, sub.owner, sub.owner, sub.method);
    let inherited = MethodSignature::in_class(db, sub.owner, base.owner, base.method);
    local
        .zip(inherited)
        .is_some_and(|(a, b)| a.subsignature_of(&b))
}

impl Check<'_> {
    pub(super) fn check_overrides<'a>(
        &mut self,
        class: ClassId,
        ty: &'a TypeDeclShape,
        inherited: impl Iterator<Item = (ClassId, &'a MethodDeclShape)>,
    ) {
        let db = self.db;
        let map = file_source_map(db, self.file);
        let index = class.index(db) as usize;
        let mut groups = FxHashMap::default();
        let mut insert = |entry: Entry<'a>| {
            let m = entry.method;
            groups
                .entry((m.name.as_str(), m.params.len(), m.constructor))
                .or_insert_with(Vec::new)
                .push(entry);
        };
        for (method, span) in ty.methods.iter().zip(&map.method_spans[index]) {
            insert(Entry {
                owner: class,
                method,
                local: Some(span.name_range),
            });
        }
        for (owner, method) in inherited {
            insert(Entry {
                owner,
                method,
                local: None,
            });
        }
        for group in groups.values().filter(|g| g.len() > 1) {
            let mut members = Vec::with_capacity(group.len());
            for entry in group {
                if let Some(sig) = MethodSignature::in_class(db, class, entry.owner, entry.method) {
                    members.push((entry, sig));
                }
            }
            self.compare_signatures(&members, map.type_spans[index].name_range);
            self.binary_bridge_clashes(class, ty, &members);
        }
    }
    fn binary_bridge_clashes(
        &mut self,
        class: ClassId,
        ty: &TypeDeclShape,
        members: &[(&Entry<'_>, MethodSignature)],
    ) {
        let db = self.db;
        if !members.iter().any(|(entry, _)| entry.local.is_some())
            || !members.iter().any(|(entry, _)| entry.local.is_none())
        {
            return;
        }
        for name in ty.extends.iter().chain(&ty.implements) {
            if !name.contains('<')
                || resolve_in_class(db, class, name.split('<').next().unwrap_or(name).trim())
                    .is_some()
            {
                continue;
            }
            let Some((_, parent)) = binary_parent(db, class, name) else {
                continue;
            };
            for binary in &parent.methods {
                if binary.constructor
                    || has(&binary.modifiers, "static")
                    || has(&binary.modifiers, "private")
                {
                    continue;
                }
                let Some((projected, erased)) = binary_signatures(&parent, name, binary) else {
                    continue;
                };
                let Some(projected) = MethodSignature::in_class(db, class, class, &projected)
                else {
                    continue;
                };
                let Some(erased) = MethodSignature::in_class(db, class, class, &erased) else {
                    continue;
                };
                let conflict = members.iter().any(|(entry, signature)| {
                    entry.local.is_none()
                        && entry.method.name == binary.name
                        && !has(&entry.method.modifiers, "static")
                        && signature.same_erasure(&erased)
                        && !signature.subsignature_of(&projected)
                        && !projected.subsignature_of(signature)
                });
                if !conflict {
                    continue;
                }
                for (entry, signature) in members {
                    if let Some(span) = entry.local
                        && entry.method.name == binary.name
                        && signature.subsignature_of(&projected)
                    {
                        self.name_clash(entry.method, span);
                    }
                }
            }
        }
    }

    fn compare_signatures(&mut self, members: &[(&Entry<'_>, MethodSignature)], span: Utf8Range) {
        let db = self.db;
        for (i, (a, left)) in members.iter().enumerate() {
            for (b, right) in &members[i + 1..] {
                match (a.local, b.local) {
                    (Some(_), Some(span))
                        if left.same_erasure(right)
                            || left.subsignature_of(right) && right.subsignature_of(left) =>
                    {
                        let code = if left.subsignature_of(right) && right.subsignature_of(left) {
                            "semantic/duplicate-method"
                        } else {
                            "semantic/name-clash"
                        };
                        self.emit(
                            code,
                            format!(
                                "method {} has the same erasure as an earlier declaration",
                                a.method.name
                            ),
                            span,
                        );
                    }
                    (Some(span), None) if left.subsignature_of(right) => {
                        self.check_override(a, b, right.return_type(), span);
                    }
                    (Some(span), None)
                        if left.same_erasure(right)
                            && !(self.file.view(db).config(db).source_level.feature() < 8
                                && right.subsignature_of(left)) =>
                    {
                        self.name_clash(a.method, span);
                    }
                    (None, None)
                        if !left.same_erasure(right)
                            && left.subsignature_of(right)
                            && right.subsignature_of(left)
                            && (a.owner == b.owner
                                || extends(db, a.owner, b.owner)
                                || extends(db, b.owner, a.owner))
                            && a.method.params != b.method.params
                            && (a.owner == b.owner
                                || !overrides_before_projection(db, a, b)
                                    && !overrides_before_projection(db, b, a))
                            && !members.iter().any(|(entry, sig)| {
                                entry.local.is_some() && sig.subsignature_of(left)
                            }) =>
                    {
                        self.projected_clash(a, b, left, right, span);
                    }
                    (None, None)
                        if a.owner != b.owner
                            && (left.same_erasure(right)
                                || left.subsignature_of(right)
                                || right.subsignature_of(left)) =>
                    {
                        if self.conflicting_local_implementations(members, left, right) {
                            continue;
                        }
                        if members.iter().any(|(e, s)| {
                            (e.local.is_some()
                                || (e.owner != a.owner
                                    && e.owner != b.owner
                                    && extends(db, e.owner, a.owner)
                                    && extends(db, e.owner, b.owner))
                                || (e.owner != a.owner
                                    && e.owner != b.owner
                                    && class_members(db, e.owner).kind == TypeKind::Class
                                    && !has(&e.method.modifiers, "static")
                                    && !has(&e.method.modifiers, "abstract")
                                    && has(&e.method.modifiers, "public")
                                    && !incompatible_return(
                                        db,
                                        a.owner,
                                        e.owner,
                                        left.return_type(),
                                        s.return_type(),
                                    )
                                    && !incompatible_return(
                                        db,
                                        b.owner,
                                        e.owner,
                                        right.return_type(),
                                        s.return_type(),
                                    )))
                                && s.subsignature_of(left)
                                && s.subsignature_of(right)
                        }) {
                            continue;
                        }
                        self.inherited_pair((a, left), (b, right), span);
                    }
                    _ => {}
                }
            }
        }
    }

    fn conflicting_local_implementations(
        &mut self,
        members: &[(&Entry<'_>, MethodSignature)],
        left: &MethodSignature,
        right: &MethodSignature,
    ) -> bool {
        if !left.same_erasure(right)
            || left.subsignature_of(right)
            || right.subsignature_of(left)
            || members.iter().any(|(entry, signature)| {
                entry.local.is_some()
                    && signature.subsignature_of(left)
                    && signature.subsignature_of(right)
            })
        {
            return false;
        }
        let mut reported = false;
        for (entry, signature) in members {
            if let Some(location) = entry.local
                && (signature.subsignature_of(left) || signature.subsignature_of(right))
            {
                self.name_clash(entry.method, location);
                reported = true;
            }
        }
        reported
    }

    fn projected_clash(
        &mut self,
        a: &Entry<'_>,
        b: &Entry<'_>,
        left: &MethodSignature,
        right: &MethodSignature,
        span: Utf8Range,
    ) {
        let abstract_method = |e: &Entry<'_>| {
            has(&e.method.modifiers, "abstract")
                || class_members(self.db, e.owner).kind == TypeKind::Interface
                    && !has(&e.method.modifiers, "default")
        };
        if (!abstract_method(a) && !abstract_method(b))
            || incompatible_return(
                self.db,
                a.owner,
                b.owner,
                left.return_type(),
                right.return_type(),
            ) && incompatible_return(
                self.db,
                b.owner,
                a.owner,
                right.return_type(),
                left.return_type(),
            )
        {
            self.emit(
                "semantic/inherited-signature-clash",
                format!(
                    "inherited overloads of {} have the same signature after substitution",
                    a.method.name
                ),
                span,
            );
        }
    }

    fn name_clash(&mut self, method: &MethodDeclShape, span: Utf8Range) {
        self.emit("semantic/name-clash",format!("method {} has the same erasure as an inherited method but does not override or hide it",method.name),span);
    }

    fn check_override(
        &mut self,
        local: &Entry<'_>,
        inherited: &Entry<'_>,
        result: &str,
        span: Utf8Range,
    ) {
        let db = self.db;
        let method = local.method;
        let base = inherited.method;
        let interface = |owner| class_members(db, owner).kind == TypeKind::Interface;
        if has(&base.modifiers, "final") {
            self.emit(
                "semantic/override-final",
                format!("cannot override final method {}", method.name),
                span,
            );
        } else if has(&base.modifiers, "static") != has(&method.modifiers, "static") {
            self.emit(
                "semantic/override-static",
                format!("inconsistent static modifier on {}", method.name),
                span,
            );
        } else if access(method, interface(local.owner)) < access(base, interface(inherited.owner))
        {
            self.emit(
                "semantic/weaker-access",
                format!("cannot reduce access to {}", method.name),
                span,
            );
        } else if incompatible_return(
            db,
            inherited.owner,
            local.owner,
            result,
            &method.return_type,
        ) {
            self.emit(
                "semantic/incompatible-override-return",
                format!("incompatible return type for {}", method.name),
                span,
            );
        } else {
            self.override_exceptions(local, inherited, span);
            let generic_return = method.type_params.is_empty()
                && base
                    .type_params
                    .iter()
                    .any(|parameter| parameter.split_whitespace().next() == Some(result.trim()));
            if generic_return
                || result.contains('<')
                    && !result.split_once('<').is_some_and(|(_, args)| {
                        args.trim_end_matches('>')
                            .split(',')
                            .all(|arg| arg.trim() == "?")
                    })
                    && !method.return_type.contains('<')
                    && simple(result) == simple(&method.return_type)
            {
                self.lint(
                    "unchecked",
                    "type/unchecked-override-return",
                    format!("unchecked return conversion to {result}"),
                    span,
                );
            }
        }
    }

    fn override_exceptions(&mut self, local: &Entry<'_>, base: &Entry<'_>, span: Utf8Range) {
        let db = self.db;
        for exception in &local.method.throws {
            if !self.exception_is(local.owner.file(db), exception, "checked") {
                continue;
            }
            let declared = &base.method.throws;
            if declared
                .iter()
                .any(|name| self.exception_is(local.owner.file(db), exception, simple(name)))
            {
                continue;
            }
            let parameters = base
                .method
                .type_params
                .iter()
                .chain(&class_members(db, base.owner).type_params);
            if parameters
                .filter_map(|p| p.split_once(" extends "))
                .any(|(var, bound)| {
                    declared.iter().any(|e| e == var)
                        && self.exception_is(local.owner.file(db), exception, simple(bound))
                })
            {
                self.lint(
                    "unchecked",
                    "type/unchecked-override-throws",
                    format!("unchecked override throws {exception}"),
                    span,
                );
            } else if declared.is_empty()
                || declared
                    .iter()
                    .all(|e| self.exception_is(base.owner.file(db), e, "checked"))
            {
                self.emit(
                    "semantic/incompatible-override-throws",
                    format!("{} does not declare {exception}", base.method.name),
                    span,
                );
            }
        }
    }

    fn inherited_pair(
        &mut self,
        (a, left): (&Entry<'_>, &MethodSignature),
        (b, right): (&Entry<'_>, &MethodSignature),
        span: Utf8Range,
    ) {
        let db = self.db;
        if extends(db, a.owner, b.owner) || extends(db, b.owner, a.owner) {
            return;
        }
        if !left.subsignature_of(right) && !right.subsignature_of(left) {
            self.name_clash(a.method, span);
            return;
        }
        let (x, y) = (left.return_type(), right.return_type());
        let other_return = incompatible_return(db, a.owner, b.owner, x, y)
            && incompatible_return(db, b.owner, a.owner, y, x);
        let disjoint_arguments = x != y
            && simple(x) == simple(y)
            && [x, y].iter().all(|s| s.contains('<') && !s.contains('?'));
        let interface =
            |entry: &Entry<'_>| class_members(db, entry.owner).kind == TypeKind::Interface;
        if interface(a) != interface(b)
            && !has(
                &if interface(a) { b } else { a }.method.modifiers,
                "abstract",
            )
        {
            if interface(a) {
                self.check_override(b, a, x, span);
            } else {
                self.check_override(a, b, y, span);
            }
        } else if other_return || disjoint_arguments {
            self.emit(
                "semantic/inherited-return-conflict",
                format!(
                    "inherited methods {} have incompatible returns {x} and {y}",
                    a.method.name
                ),
                span,
            );
        } else if [a, b]
            .iter()
            .all(|e| class_members(db, e.owner).kind == TypeKind::Interface)
            && [a, b].iter().any(|e| has(&e.method.modifiers, "default"))
        {
            self.emit(
                "semantic/conflicting-defaults",
                format!(
                    "unrelated interfaces supply conflicting declarations of {}",
                    a.method.name
                ),
                span,
            );
        }
    }
}
