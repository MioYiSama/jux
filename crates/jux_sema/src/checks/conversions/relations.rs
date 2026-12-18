//! Source hierarchy and generic argument relations used by casting checks.

use jux_augment::class_members;
use jux_db::{SourceDatabase, file_decl_shape};
use jux_hir::{ClassId, bytecode_class_data, resolve_in_class};
use jux_stub::{MethodDeclShape, TypeDeclShape, TypeKind};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

use super::known_subtype;

pub(in crate::checks) struct Relations<'a> {
    db: &'a dyn SourceDatabase,
    scope: ClassId,
    bounds: FxHashMap<String, String>,
}

pub(super) fn segments(text: &str) -> Vec<(&str, Vec<&str>)> {
    let text = text.trim().strip_suffix("[]").unwrap_or(text.trim());
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    let mut arg_start = 0;
    let mut args = Vec::new();
    let mut raw = "";
    for (i, c) in text.char_indices() {
        match c {
            '<' if depth == 0 => {
                raw = text[start..i].trim();
                arg_start = i + 1;
                depth = 1;
            }
            '<' => depth += 1,
            '>' if depth == 1 => {
                args.push(text[arg_start..i].trim());
                parts.push((raw, std::mem::take(&mut args)));
                depth = 0;
                start = i + 1;
            }
            '>' if depth > 1 => depth -= 1,
            ',' if depth == 1 => {
                args.push(text[arg_start..i].trim());
                arg_start = i + 1;
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        parts.push((text, Vec::new()));
    }
    parts
}

fn wildcard_bound<'a>(text: &'a str, direction: &str) -> Option<&'a str> {
    text.strip_prefix('?')?
        .trim_start()
        .strip_prefix(direction)?
        .strip_prefix(char::is_whitespace)
        .map(str::trim_start)
}
fn raw(text: &str) -> &str {
    text.split('<').next().unwrap_or(text).trim()
}

fn erased_name(ty: &str) -> String {
    let mut result = String::new();
    let mut depth = 0usize;
    for ch in ty.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 && !ch.is_whitespace() => result.push(ch),
            _ => {}
        }
    }
    result
}

fn short(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

fn param_name(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or(text)
}

fn substitute(text: &str, bindings: &FxHashMap<&str, &str>) -> String {
    let mut result = String::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if !c.is_alphanumeric() && c != '_' && c != '$' {
            if start < i {
                result.push_str(
                    bindings
                        .get(&text[start..i])
                        .copied()
                        .unwrap_or(&text[start..i]),
                );
            }
            result.push(c);
            start = i + c.len_utf8();
        }
    }
    if start < text.len() {
        result.push_str(
            bindings
                .get(&text[start..])
                .copied()
                .unwrap_or(&text[start..]),
        );
    }
    result
}

impl<'a> Relations<'a> {
    pub(in crate::checks) fn new(
        db: &'a dyn SourceDatabase,
        scope: ClassId,
        method: Option<u32>,
    ) -> Self {
        let shape = class_members(db, scope);
        let mut bounds = FxHashMap::default();
        let method = method.and_then(|i| shape.methods.get(i as usize));
        // A member type hides a same-named class type parameter in the
        // body, but a method's own type parameters are closer still.
        let visible = shape.type_params.iter().filter(|p| {
            let name = p.split_whitespace().next().unwrap_or_default();
            !file_decl_shape(db, scope.file(db))
                .types
                .iter()
                .any(|t| t.parent == Some(scope.index(db)) && t.name == name)
        });
        for param in visible.chain(method.into_iter().flat_map(|m| &m.type_params)) {
            let (name, bound) = param.split_once(" extends ").unwrap_or((param, "Object"));
            bounds.insert(name.trim().to_owned(), bound.trim().to_owned());
        }
        Self { db, scope, bounds }
    }

    fn binary(&self, name: &str) -> Option<(String, Arc<TypeDeclShape>)> {
        let file = self.scope.file(self.db);
        let view = file.view(self.db);
        let load =
            |name: String| bytecode_class_data(self.db, view, &name).map(|shape| (name, shape));
        if name.contains('.') {
            return load(name.to_owned());
        }
        let shape = file_decl_shape(self.db, file);
        for import in &shape.imports {
            if import.is_static || import.is_module {
                continue;
            }
            let fqn = if import.wildcard {
                format!("{}.{name}", import.path)
            } else if import.path.rsplit('.').next() == Some(name) {
                import.path.clone()
            } else {
                continue;
            };
            if let Some(found) = load(fqn) {
                return Some(found);
            }
        }
        if let Some(package) = &shape.package
            && let Some(found) = load(format!("{package}.{name}"))
        {
            return Some(found);
        }
        load(format!("java.lang.{name}"))
    }

    fn same_name(&self, a: &str, b: &str) -> bool {
        if a.trim() == b.trim() {
            return true;
        }
        if let (Some(a), Some(b)) = (
            resolve_in_class(self.db, self.scope, a),
            resolve_in_class(self.db, self.scope, b),
        ) {
            return a == b;
        }
        match (self.binary(a), self.binary(b)) {
            (Some((a, _)), Some((b, _))) => a == b,
            _ => false,
        }
    }

    fn subtype_walk(&self, from: &str, to: &str, visited: &mut FxHashSet<ClassId>) -> Option<bool> {
        if let Some(answer) = known_subtype(from, to) {
            return Some(answer);
        }
        let to_id = resolve_in_class(self.db, self.scope, raw(to))?;
        let Some(from_id) = resolve_in_class(self.db, self.scope, raw(from)) else {
            let target = class_members(self.db, to_id);
            let platform_throwable = matches!(
                raw(from),
                "Throwable"
                    | "Exception"
                    | "RuntimeException"
                    | "Error"
                    | "java.lang.Throwable"
                    | "java.lang.Exception"
                    | "java.lang.RuntimeException"
                    | "java.lang.Error"
            );
            return (target.parent.is_some()
                && (platform_throwable || self.binary(raw(from)).is_some()))
            .then_some(false);
        };
        if from_id == to_id {
            return Some(true);
        }
        if !visited.insert(from_id) {
            return Some(false);
        }
        let shape = class_members(self.db, from_id);
        let mut unknown = false;
        let annotation =
            (shape.kind == TypeKind::Annotation).then_some("java.lang.annotation.Annotation");
        for parent in shape
            .extends
            .iter()
            .map(String::as_str)
            .chain(shape.implements.iter().map(String::as_str))
            .chain(annotation)
        {
            match self.subtype_walk(parent, to, visited) {
                Some(true) => return Some(true),
                None => unknown = true,
                Some(false) => {}
            }
        }
        if unknown { None } else { Some(false) }
    }

    fn subtype(&self, from: &str, to: &str) -> Option<bool> {
        let (from, to) = (from.trim(), to.trim());
        if self.project(from, to).is_some() {
            return Some(true);
        }
        self.subtype_walk(from, to, &mut FxHashSet::default())
    }

    fn bound<'b>(&'b self, ty: &'b str) -> &'b str {
        self.bounds.get(ty.trim()).map_or(ty.trim(), String::as_str)
    }

    fn no_overlap(&self, a: &str, b: &str) -> bool {
        let (a, b) = (self.bound(a), self.bound(b));
        if self.subtype(a, b) != Some(false) || self.subtype(b, a) != Some(false) {
            return false;
        }
        let class = |name| {
            resolve_in_class(self.db, self.scope, raw(name)).map(|id| class_members(self.db, id))
        };
        let (a_shape, b_shape) = (class(a), class(b));
        let final_type = |name: &str, shape: Option<&jux_stub::TypeDeclShape>| {
            super::final_builtin(name)
                || shape.is_some_and(|s| {
                    s.modifiers.split_whitespace().any(|m| m == "final")
                        || matches!(s.kind, TypeKind::Enum | TypeKind::Record)
                })
        };
        final_type(a, a_shape)
            || final_type(b, b_shape)
            || a_shape
                .zip(b_shape)
                .is_some_and(|(a, b)| a.kind == TypeKind::Class && b.kind == TypeKind::Class)
    }

    fn arg_disjoint(&self, a: &str, b: &str) -> bool {
        let (a, b) = (a.trim(), b.trim());
        if a == b || a == "?" || b == "?" {
            return false;
        }
        if let Some(bound) = a
            .strip_prefix('?')
            .map(str::trim_start)
            .and_then(|s| s.strip_prefix("extends "))
        {
            if b.starts_with('?') {
                return false;
            }
            return if self.bounds.contains_key(b) {
                self.no_overlap(bound, b)
            } else {
                self.subtype(b, bound) == Some(false)
            };
        }
        if let Some(bound) = a
            .strip_prefix('?')
            .map(str::trim_start)
            .and_then(|s| s.strip_prefix("super "))
        {
            if b.starts_with('?') {
                return false;
            }
            return self.subtype(bound, self.bound(b)) == Some(false);
        }
        if b.starts_with('?') {
            return self.arg_disjoint(b, a);
        }
        if self.bounds.contains_key(a) || self.bounds.contains_key(b) {
            return self.no_overlap(a, b);
        }
        if a.contains('<') && b.contains('<') && self.arguments_disjoint(a, b) {
            return true;
        }
        // Different concrete type arguments are provably distinct when both resolve.
        let a_class = resolve_in_class(self.db, self.scope, raw(a));
        let b_class = resolve_in_class(self.db, self.scope, raw(b));
        if let (Some(a), Some(b)) = (a_class, b_class) {
            return a != b;
        }
        if (a_class.is_some() && super::final_builtin(b))
            || (b_class.is_some() && super::final_builtin(a))
        {
            return true;
        }
        let builtin = |name: &str| {
            super::final_builtin(name)
                || matches!(
                    name,
                    "Object" | "java.lang.Object" | "Number" | "java.lang.Number"
                )
        };
        if builtin(a) && builtin(b) {
            return short(a) != short(b);
        }
        known_subtype(a, b) == Some(false) || known_subtype(b, a) == Some(false)
    }

    pub(super) fn arguments_disjoint(&self, from: &str, to: &str) -> bool {
        let (a, b) = (segments(from), segments(to));
        if a.len() != b.len() {
            return false;
        }
        a.iter().zip(&b).any(|((an, aa), (bn, ba))| {
            self.same_name(an.trim(), bn.trim())
                && !aa.is_empty()
                && aa.len() == ba.len()
                && aa.iter().zip(ba).any(|(x, y)| self.arg_disjoint(x, y))
        })
    }

    fn binary_project(
        &self,
        ty: &str,
        target: &str,
        visited: &mut FxHashSet<String>,
    ) -> Option<String> {
        if self.same_name(raw(ty), raw(target)) {
            return Some(ty.to_owned());
        }
        let (name, shape) = self.binary(raw(ty))?;
        if !visited.insert(name) {
            return None;
        }
        let parts = segments(ty);
        let args = &parts.first()?.1;
        let bindings: FxHashMap<_, _> = shape
            .type_params
            .iter()
            .zip(args)
            .map(|(p, a)| (param_name(p), *a))
            .collect();
        for parent in shape.extends.iter().chain(&shape.implements) {
            let parent = substitute(parent, &bindings);
            if let Some(projected) = self.binary_project(&parent, target, visited) {
                return Some(projected);
            }
        }
        None
    }

    fn project_walk(
        &self,
        ty: &str,
        target: &str,
        visited: &mut FxHashSet<ClassId>,
    ) -> Option<String> {
        if self.same_name(raw(ty), raw(target)) {
            return Some(ty.to_owned());
        }
        let Some(id) = resolve_in_class(self.db, self.scope, raw(ty)) else {
            return self.binary_project(ty, target, &mut FxHashSet::default());
        };
        if !visited.insert(id) {
            return None;
        }
        let shape = class_members(self.db, id);
        let parts = segments(ty);
        let args = &parts.first()?.1;
        let bindings: FxHashMap<_, _> = shape
            .type_params
            .iter()
            .zip(args)
            .map(|(p, a)| (param_name(p), *a))
            .collect();
        let annotation =
            (shape.kind == TypeKind::Annotation).then_some("java.lang.annotation.Annotation");
        for parent in shape
            .extends
            .iter()
            .map(String::as_str)
            .chain(shape.implements.iter().map(String::as_str))
            .chain(annotation)
        {
            let parent = substitute(parent, &bindings);
            if let Some(projected) = self.project_walk(&parent, target, visited) {
                return Some(projected);
            }
        }
        None
    }

    pub(super) fn project(&self, ty: &str, target: &str) -> Option<String> {
        let source = raw(ty);
        let destination = raw(target);
        if super::wrapper(source).is_some()
            && matches!(destination, "Comparable" | "java.lang.Comparable")
            && resolve_in_class(self.db, self.scope, source).is_none()
            && resolve_in_class(self.db, self.scope, destination).is_none()
        {
            return Some(format!("{destination}<{source}>"));
        }
        if let Some(bound) = self.bounds.get(ty.trim()) {
            return bound
                .split('&')
                .map(str::trim)
                .find_map(|part| self.project_walk(part, target, &mut FxHashSet::default()));
        }
        self.project_walk(ty, target, &mut FxHashSet::default())
    }

    pub(super) fn capture_project(&self, ty: &str, target: &str) -> Option<String> {
        if self.same_name(raw(ty), raw(target)) {
            return self.project(ty, target);
        }
        let parts = segments(ty);
        let (name, args) = parts.first()?;
        if parts.len() != 1 || !args.iter().any(|a| a.starts_with('?')) {
            return self.project(ty, target);
        }
        let args: Vec<String> = args
            .iter()
            .enumerate()
            .map(|(i, arg)| {
                if arg.starts_with('?') {
                    format!("__jux_capture_{i}")
                } else {
                    (*arg).to_owned()
                }
            })
            .collect();
        self.project(&format!("{name}<{}>", args.join(",")), target)
    }

    fn parents(&self, ty: &str) -> Vec<String> {
        let parts = segments(ty);
        let Some((_, args)) = parts.first() else {
            return Vec::new();
        };
        let source =
            resolve_in_class(self.db, self.scope, raw(ty)).map(|id| class_members(self.db, id));
        let binary = if source.is_none() {
            self.binary(raw(ty))
        } else {
            None
        };
        let Some(shape) = source.or_else(|| binary.as_ref().map(|(_, shape)| shape.as_ref()))
        else {
            return Vec::new();
        };
        let bindings: FxHashMap<_, _> = shape
            .type_params
            .iter()
            .zip(args)
            .map(|(p, a)| (param_name(p), *a))
            .collect();
        shape
            .extends
            .iter()
            .chain(&shape.implements)
            .map(|p| substitute(p, &bindings))
            .collect()
    }

    fn supertypes(&self, ty: &str) -> Vec<String> {
        let mut pending = vec![ty.to_owned()];
        let mut seen = FxHashSet::default();
        let mut result = Vec::new();
        while let Some(current) = pending.pop() {
            if !seen.insert(raw(&current).to_owned()) {
                continue;
            }
            pending.extend(self.parents(&current));
            result.push(current);
        }
        result
    }

    pub(super) fn common_superclass(&self, types: &[String]) -> Option<String> {
        let first = types.first()?;
        self.supertypes(first).into_iter().find(|candidate| {
            let class = resolve_in_class(self.db, self.scope, raw(candidate))
                .map(|id| class_members(self.db, id).kind)
                .or_else(|| self.binary(raw(candidate)).map(|(_, shape)| shape.kind));
            matches!(
                class,
                Some(TypeKind::Class | TypeKind::Record | TypeKind::Enum)
            ) && types
                .iter()
                .skip(1)
                .all(|other| self.project(other, candidate).is_some())
        })
    }

    fn raw_generic(&self, ty: &str) -> bool {
        let parts = segments(ty);
        let Some((name, args)) = parts.first() else {
            return false;
        };
        if !args.is_empty() {
            return false;
        }
        resolve_in_class(self.db, self.scope, name)
            .is_some_and(|id| !class_members(self.db, id).type_params.is_empty())
            || self
                .binary(name)
                .is_some_and(|(_, shape)| !shape.type_params.is_empty())
    }

    fn incompatible_supertypes(&self, from: &str, to: &str) -> bool {
        if self.raw_generic(from) || self.raw_generic(to) {
            return false;
        }
        let left = self.supertypes(from);
        let right = self.supertypes(to);
        left.iter()
            .any(|a| right.iter().any(|b| self.arguments_disjoint(a, b)))
    }

    fn variable_cast_disjoint(&self, from: &str, to: &str) -> bool {
        let Some(bound) = self.bounds.get(to.trim()) else {
            return false;
        };
        let Some(id) = resolve_in_class(self.db, self.scope, raw(from)) else {
            return false;
        };
        let shape = class_members(self.db, id);
        if !shape.modifiers.split_whitespace().any(|m| m == "final")
            && !matches!(shape.kind, TypeKind::Enum | TypeKind::Record)
        {
            return false;
        }
        let mut bindings = FxHashMap::default();
        bindings.insert(to.trim(), from.trim());
        bound.split('&').map(str::trim).any(|part| {
            let part = substitute(part, &bindings);
            self.project(from, &part)
                .is_some_and(|p| self.arguments_disjoint(&p, &part))
        })
    }

    fn array_reference_disjoint(&self, array: &str, other: &str) -> bool {
        if !array.ends_with("[]") || other.ends_with("[]") || self.bounds.contains_key(other) {
            return false;
        }
        let name = raw(other);
        if matches!(
            name,
            "Object"
                | "java.lang.Object"
                | "Cloneable"
                | "java.lang.Cloneable"
                | "Serializable"
                | "java.io.Serializable"
        ) {
            return false;
        }
        resolve_in_class(self.db, self.scope, name).is_some() || self.binary(name).is_some()
    }

    fn source_class(&self, ty: &str) -> bool {
        resolve_in_class(self.db, self.scope, raw(ty)).is_some_and(|id| {
            matches!(
                class_members(self.db, id).kind,
                TypeKind::Class | TypeKind::Record | TypeKind::Enum
            )
        })
    }

    pub(super) fn disjoint(&self, from: &str, to: &str) -> bool {
        let (mut from, mut to) = (from.trim(), to.trim());
        if from.is_empty() || to.is_empty() || from == "null" || from == to {
            return false;
        }
        if super::primitive(from) {
            return self.source_class(to);
        }
        if super::primitive(to) {
            return self.source_class(from);
        }
        if (self.source_class(from) && super::final_builtin(to) && !self.source_class(to))
            || (self.source_class(to) && super::final_builtin(from) && !self.source_class(from))
        {
            return true;
        }
        if self.array_reference_disjoint(from, to) || self.array_reference_disjoint(to, from) {
            return true;
        }
        while let (Some(a), Some(b)) = (from.strip_suffix("[]"), to.strip_suffix("[]")) {
            from = a;
            to = b;
            if self.array_reference_disjoint(from, to) || self.array_reference_disjoint(to, from) {
                return true;
            }
        }
        if self.arguments_disjoint(from, to)
            || self.variable_cast_disjoint(from, to)
            || self.no_overlap(from, to)
        {
            return true;
        }
        if let Some(p) = self.project(from, to)
            && self.arguments_disjoint(&p, to)
        {
            return true;
        }
        if let Some(p) = self.project(to, from)
            && self.arguments_disjoint(from, &p)
        {
            return true;
        }
        let left = resolve_in_class(self.db, self.scope, raw(from));
        let right = resolve_in_class(self.db, self.scope, raw(to));
        if let (Some(a), Some(b)) = (left, right)
            && (class_members(self.db, a).kind == TypeKind::Interface
                || class_members(self.db, b).kind == TypeKind::Interface)
        {
            return self.incompatible_supertypes(from, to);
        }
        false
    }

    pub(super) fn is_variable(&self, ty: &str) -> bool {
        self.bounds.contains_key(ty.trim())
    }

    fn contained_subtype(&self, from: &str, to: &str, depth: usize) -> bool {
        if depth >= 64 {
            return false;
        }
        let Some(projected) = self.project(from, to) else {
            return self.subtype(from, to) == Some(true) && !to.contains('<');
        };
        if !to.contains('<') {
            return true;
        }
        self.arguments_contained_at(&projected, to, depth + 1)
    }

    fn argument_contained(&self, from: &str, to: &str, depth: usize) -> bool {
        let (from, to) = (from.trim(), to.trim());
        if from == to || to == "?" {
            return true;
        }
        if let Some(bound) = wildcard_bound(to, "extends") {
            let from = wildcard_bound(from, "extends").unwrap_or(from);
            return !from.starts_with('?')
                && self.contained_subtype(self.bound(from), bound, depth);
        }
        if let Some(bound) = wildcard_bound(to, "super") {
            let from = wildcard_bound(from, "super").unwrap_or(from);
            return !from.starts_with('?') && self.contained_subtype(bound, from, depth);
        }
        false
    }

    fn arguments_contained(&self, from: &str, to: &str) -> bool {
        self.arguments_contained_at(from, to, 0)
    }

    fn arguments_contained_at(&self, from: &str, to: &str, depth: usize) -> bool {
        let (a, b) = (segments(from), segments(to));
        a.len() == b.len()
            && a.iter().zip(&b).all(|((_, aa), (_, ba))| {
                !aa.is_empty()
                    && aa.len() == ba.len()
                    && aa
                        .iter()
                        .zip(ba)
                        .all(|(x, y)| self.argument_contained(x, y, depth))
            })
    }

    fn nested_exact_conflict(&self, from: &str, to: &str) -> bool {
        let (a, b) = (segments(from), segments(to));
        a.len() == b.len()
            && a.iter().zip(&b).any(|((an, aa), (bn, ba))| {
                self.same_name(an, bn)
                    && (aa.is_empty() != ba.is_empty()
                        || !aa.is_empty()
                            && aa.len() == ba.len()
                            && aa.iter().zip(ba).any(|(x, y)| {
                                let (x, y) = (x.trim(), y.trim());
                                x != y
                                    && ((x.starts_with('?') != y.starts_with('?'))
                                        || self.nested_exact_conflict(x, y)
                                        || self.arg_disjoint(x, y))
                            }))
            })
    }

    fn argument_assignment_conflict(&self, from: &str, to: &str, depth: usize) -> bool {
        if depth >= 64 {
            return true;
        }
        let (from, to) = (from.trim(), to.trim());
        if from == to || to == "?" {
            return false;
        }
        if let Some(target) = wildcard_bound(to, "extends") {
            if wildcard_bound(from, "super").is_some() || from == "?" {
                return true;
            }
            let source = wildcard_bound(from, "extends").unwrap_or(from);
            return self.reference_assignment_conflict(source, target, depth + 1);
        }
        if let Some(target) = wildcard_bound(to, "super") {
            if wildcard_bound(from, "extends").is_some() || from == "?" {
                return true;
            }
            let source = wildcard_bound(from, "super").unwrap_or(from);
            if self.is_variable(target)
                && self
                    .project(target, source)
                    .is_some_and(|p| p != source && self.arguments_disjoint(&p, source))
            {
                return true;
            }
            return self.reference_assignment_conflict(target, source, depth + 1);
        }
        if from.starts_with('?') {
            return true;
        }
        if self.bounds.contains_key(from) || self.bounds.contains_key(to) {
            return from != to;
        }
        self.nested_exact_conflict(from, to) || self.arg_disjoint(from, to)
    }

    fn reference_assignment_conflict(&self, from: &str, to: &str, depth: usize) -> bool {
        if depth >= 64 {
            return true;
        }
        if let Some(projected) = self.project(from, to) {
            let (a, b) = (segments(&projected), segments(to));
            if a.len() != b.len() {
                return false;
            }
            return a.iter().zip(&b).any(|((_, aa), (_, ba))| {
                !ba.is_empty()
                    && (aa.is_empty()
                        || (aa.len() == ba.len()
                            && aa
                                .iter()
                                .zip(ba)
                                .any(|(x, y)| self.argument_assignment_conflict(x, y, depth + 1))))
            });
        }
        self.subtype(from, to) == Some(false)
            || (matches!(from, "Object" | "java.lang.Object")
                && (super::final_builtin(to)
                    || to.ends_with("[]")
                    || resolve_in_class(self.db, self.scope, raw(to)).is_some()
                    || self.binary(raw(to)).is_some()))
    }

    fn collapsed_capture<'b>(&self, container: &str, index: usize, argument: &'b str) -> &'b str {
        let Some(lower) = wildcard_bound(argument, "super") else {
            return argument;
        };
        let Some(id) = resolve_in_class(self.db, self.scope, raw(container)) else {
            return argument;
        };
        let Some(parameter) = class_members(self.db, id).type_params.get(index) else {
            return argument;
        };
        let upper = parameter
            .split_once(" extends ")
            .map_or("java.lang.Object", |(_, upper)| upper);
        if lower.trim().trim_start_matches("java.lang.")
            == upper.trim().trim_start_matches("java.lang.")
            || self.same_name(lower.trim(), upper.trim())
        {
            lower
        } else {
            argument
        }
    }

    pub(super) fn incompatible_assignment(&self, from: &str, to: &str) -> bool {
        let (from, to) = (from.trim(), to.trim());
        if from.is_empty()
            || to.is_empty()
            || from == to
            || from == "null"
            || to == "var"
            || from.contains("<>")
            || to.contains("<>")
        {
            return false;
        }
        if !from.contains('<') && to.contains(">.") && self.same_name(from, &erased_name(to)) {
            return false;
        }
        if let Some(bound) = wildcard_bound(from, "extends") {
            return self.incompatible_assignment(bound, to);
        }
        if self.is_variable(to) {
            if from.split('&').any(|part| part.trim() == to) {
                return false;
            }
            return !self.is_variable(from) || self.subtype(from, to) != Some(true);
        }
        if from.starts_with('?') {
            return self.reference_assignment_conflict("Object", to, 0);
        }
        if super::primitive(from) || super::primitive(to) {
            return false;
        }
        let Some(projected) = self.project(from, to) else {
            return self.reference_assignment_conflict(from, to, 0);
        };
        if projected.contains('?')
            && to.contains("extends")
            && jux_types::contained_subtype(self.db, self.scope, &projected, to)
        {
            return false;
        }
        let (a, b) = (segments(&projected), segments(to));
        a.len() == b.len()
            && a.iter().zip(&b).any(|((_, aa), (_, ba))| {
                !aa.is_empty()
                    && aa.len() == ba.len()
                    && aa.iter().zip(ba).enumerate().any(|(index, (x, y))| {
                        self.argument_assignment_conflict(
                            self.collapsed_capture(&projected, index, x),
                            y,
                            0,
                        )
                    })
            })
    }

    pub(super) fn captured_enclosing_return(&self, receiver: &str, method: &str) -> Option<String> {
        let (outer, rest) = receiver.split_once('<')?;
        let (_, inner) = rest.split_once('>')?;
        let inner = inner.strip_prefix('.')?.trim();
        let outer_id = resolve_in_class(self.db, self.scope, outer.trim())?;
        let nested = format!("{}.{inner}", outer.trim());
        let inner_id = resolve_in_class(self.db, self.scope, &nested)?;
        let owner = class_members(self.db, outer_id);
        let method = class_members(self.db, inner_id)
            .methods
            .iter()
            .find(|m| m.name == method)?;
        let parts = segments(receiver);
        let args = &parts.first()?.1;
        owner
            .type_params
            .iter()
            .zip(args)
            .find_map(|(parameter, arg)| {
                (param_name(parameter) == method.return_type.trim() && arg.starts_with('?'))
                    .then(|| (*arg).to_owned())
            })
    }

    pub(super) fn captured_field_bound(
        &self,
        owner: ClassId,
        field_ty: &str,
        receiver: &str,
    ) -> Option<String> {
        let shape = class_members(self.db, owner);
        let parts = segments(receiver);
        let args = &parts.first()?.1;
        let mut name = field_ty.trim();
        for _ in 0..shape.type_params.len() {
            let (index, parameter) = shape
                .type_params
                .iter()
                .enumerate()
                .find(|(_, p)| param_name(p) == name)?;
            if !args.get(index)?.starts_with('?') {
                return None;
            }
            let (_, bound) = parameter.split_once(" extends ")?;
            name = bound.trim();
            if !shape.type_params.iter().any(|p| param_name(p) == name) {
                return Some(name.to_owned());
            }
        }
        None
    }

    pub(super) fn unresolved_captured_field_conflict(
        &self,
        receiver: &str,
        name: &str,
        from: &str,
    ) -> bool {
        let Some(owner) = resolve_in_class(self.db, self.scope, raw(receiver)) else {
            return false;
        };
        let shape = class_members(self.db, owner);
        let Some(field) = shape.fields.iter().find(|f| f.name == name) else {
            return false;
        };
        self.captured_field_conflict(owner, &field.ty, receiver, from)
    }

    pub(super) fn captured_field_conflict(
        &self,
        owner: ClassId,
        field_ty: &str,
        receiver: &str,
        from: &str,
    ) -> bool {
        let shape = class_members(self.db, owner);
        let projected = self
            .project(receiver, &shape.name)
            .unwrap_or_else(|| receiver.to_owned());
        let receiver_parts = segments(&projected);
        let Some((_, receiver_args)) = receiver_parts.first() else {
            return false;
        };
        let captured: FxHashSet<_> = shape
            .type_params
            .iter()
            .zip(receiver_args)
            .filter_map(|(p, a)| a.starts_with('?').then_some(param_name(p)))
            .collect();
        if captured.is_empty() || from.trim() == "null" || from.is_empty() {
            return false;
        }
        if captured.contains(field_ty.trim()) {
            return !from.trim().starts_with('?');
        }
        let (declared, actual) = (segments(field_ty), segments(from));
        declared.len() == actual.len()
            && declared.iter().zip(&actual).any(|((dn, da), (an, aa))| {
                self.same_name(dn, an)
                    && da.len() == aa.len()
                    && da
                        .iter()
                        .zip(aa)
                        .any(|(d, a)| captured.contains(d.trim()) && !a.trim().starts_with('?'))
            })
    }

    fn lambda_result_target(
        &self,
        method: &MethodDeclShape,
        index: usize,
        expected: &str,
    ) -> Option<String> {
        let projected = self.project(&method.return_type, expected)?;
        let (a, b) = (segments(&projected), segments(expected));
        let (a, b) = (&a.first()?.1, &b.first()?.1);
        if a.len() != b.len() {
            return None;
        }
        let method_bindings: FxHashMap<_, _> = a
            .iter()
            .zip(b)
            .filter_map(|(formal, actual)| {
                method
                    .type_params
                    .iter()
                    .any(|p| param_name(p) == *formal)
                    .then_some((*formal, *actual))
            })
            .collect();
        let param = method.params.get(index)?;
        let functional = substitute(&param.ty, &method_bindings);
        let id = resolve_in_class(self.db, self.scope, raw(&functional))?;
        let shape = class_members(self.db, id);
        if shape.kind != TypeKind::Interface {
            return None;
        }
        let mut abstract_methods = shape.methods.iter().filter(|m| {
            !m.constructor
                && !m
                    .modifiers
                    .split_whitespace()
                    .any(|flag| matches!(flag, "static" | "private" | "default"))
        });
        let sam = abstract_methods.next()?;
        if abstract_methods.next().is_some() {
            return None;
        }
        let parts = segments(&functional);
        let args = &parts.first()?.1;
        let bindings: FxHashMap<_, _> = shape
            .type_params
            .iter()
            .zip(args)
            .map(|(p, a)| (param_name(p), *a))
            .collect();
        Some(substitute(&sam.return_type, &bindings))
    }

    pub(super) fn invalid_diamond_result(
        &self,
        method: &MethodDeclShape,
        index: usize,
        expected: &str,
        ty: &str,
    ) -> bool {
        let Some(result_target) = self.lambda_result_target(method, index, expected) else {
            return false;
        };
        let Some((name, suffix)) = ty.split_once('<') else {
            return false;
        };
        if suffix.trim() != ">" {
            return false;
        }
        let Some(id) = resolve_in_class(self.db, self.scope, name.trim()) else {
            return false;
        };
        let shape = class_members(self.db, id);
        let placeholders: Vec<String> = (0..shape.type_params.len())
            .map(|i| format!("__jux_diamond_{i}"))
            .collect();
        if placeholders.is_empty() {
            return false;
        }
        let instantiated = format!("{}<{}>", name.trim(), placeholders.join(","));
        let Some(projected) = self.project(&instantiated, &result_target) else {
            return false;
        };
        let (a, b) = (segments(&projected), segments(&result_target));
        let (Some((_, formals)), Some((_, actuals))) = (a.first(), b.first()) else {
            return false;
        };
        if formals.len() != actuals.len() {
            return false;
        }
        let bindings: FxHashMap<_, _> = formals
            .iter()
            .zip(actuals)
            .filter(|(_, actual)| !actual.starts_with('?'))
            .map(|(formal, actual)| (*formal, *actual))
            .collect();
        shape
            .type_params
            .iter()
            .zip(&placeholders)
            .any(|(parameter, placeholder)| {
                let Some(actual) = bindings.get(placeholder.as_str()) else {
                    return false;
                };
                let Some((_, bound)) = parameter.split_once(" extends ") else {
                    return false;
                };
                self.reference_assignment_conflict(actual, bound.trim(), 0)
            })
    }

    pub(super) fn non_interface_component(&self, ty: &str) -> bool {
        if let Some(id) = resolve_in_class(self.db, self.scope, raw(ty)) {
            return class_members(self.db, id).kind != TypeKind::Interface;
        }
        // JLS 4.9 induces an interface when the class bound is Object.
        self.binary(raw(ty)).is_some_and(|(name, decl)| {
            name != "java.lang.Object" && decl.kind != TypeKind::Interface
        })
    }

    pub(super) fn invalid_function_ground(&self, ty: &str) -> bool {
        let Some(id) = resolve_in_class(self.db, self.scope, raw(ty)) else {
            return false;
        };
        let shape = class_members(self.db, id);
        if shape.kind != TypeKind::Interface {
            return false;
        }
        let parts = segments(ty);
        let Some((_, args)) = parts.first() else {
            return false;
        };
        if args.len() != shape.type_params.len() {
            return false;
        }
        let names: FxHashSet<_> = shape.type_params.iter().map(|p| param_name(p)).collect();
        let mut ground = FxHashMap::default();
        for (parameter, arg) in shape.type_params.iter().zip(args) {
            let bound = parameter
                .split_once(" extends ")
                .map_or("Object", |(_, b)| b.trim());
            let value = if *arg == "?" {
                if names.contains(bound) {
                    "Object"
                } else {
                    bound
                }
            } else if let Some(bound) =
                wildcard_bound(arg, "extends").or_else(|| wildcard_bound(arg, "super"))
            {
                bound
            } else if arg.starts_with('?') {
                "Object"
            } else {
                *arg
            };
            ground.insert(param_name(parameter), value);
        }
        shape.type_params.iter().any(|parameter| {
            let Some((_, bound)) = parameter.split_once(" extends ") else {
                return false;
            };
            let target = substitute(bound.trim(), &ground);
            if target == bound.trim() {
                return false;
            }
            let value = ground
                .get(param_name(parameter))
                .copied()
                .unwrap_or("Object");
            self.reference_assignment_conflict(value, &target, 0)
        })
    }

    pub(in crate::checks) fn unchecked(&self, from: &str, to: &str) -> bool {
        let (from, to) = (from.trim(), to.trim());
        if from.is_empty() || from == "null" || from == to || super::primitive(from) {
            return false;
        }
        let mut component = to;
        let mut source_component = from;
        while let Some(inner) = component.strip_suffix("[]") {
            component = inner.trim();
            source_component = source_component.strip_suffix("[]").unwrap_or("").trim();
        }
        if self.is_variable(component) {
            return source_component.is_empty()
                || self.subtype(source_component, component) != Some(true);
        }
        let target = segments(to);
        if !target
            .iter()
            .any(|(_, args)| args.iter().any(|a| *a != "?"))
        {
            return false;
        }
        if let Some(p) = self.project(from, to)
            && self.arguments_contained(&p, to)
        {
            return false;
        }
        if let Some(p) = self.project(to, from)
            && self.arguments_contained(from, &p)
        {
            return false;
        }
        // These platform interfaces preserve the element type along this edge.
        let from_raw = short(raw(from));
        let to_raw = short(raw(to));
        !(matches!(
            (from_raw, to_raw),
            ("Iterable", "Collection" | "List" | "Set") | ("Collection", "List" | "Set")
        ) && self.arguments_contained(from, to))
    }
}
