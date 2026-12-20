//! Member lookup uses the declaration's import scope, but carries the type
//! arguments of the receiver through every superclass and interface edge.

use super::{
    Checker, Nullness, annotation_nullness, binary_type, nest_host, raw_type, scoped_class,
};
use crate::overload::Candidate;
use crate::ty::{Bound, Ty};
use jux_augment::{SyntheticType, TriggerDecl, augmented_class, class_members};
use jux_db::{SourceDatabase, SourceFile, file_decl_shape};
use jux_diagnostics::Severity;
use jux_hir::{BytecodeId, ClassId, EnumConstantId, FieldId, MethodId, Symbol};
use jux_stub::{MethodDeclShape, TypeDeclShape, TypeKind};
use jux_syntax::{SyntaxKind, SyntaxNode};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

fn subsumed(
    db: &dyn SourceDatabase,
    prior: &Method<'_>,
    params: &Candidate,
    owner: &Owner<'_>,
    m: &MethodDeclShape,
    candidate: &Candidate,
) -> bool {
    if std::ptr::eq(prior.owner, owner) || prior.declaration.name != m.name {
        return false;
    }
    params.params == candidate.params
        || same_generic_signature(params, candidate)
        || equivalent_params(db, prior.owner, owner, params, candidate)
        || (params.params.len() == candidate.params.len()
            && (params_differ_by_erasure(candidate, params)
                || prior.owner.interface()
                    && owner.interface()
                    && prior.owner.class() != owner.class())
            && params
                .params
                .iter()
                .zip(&candidate.params)
                .all(|(x, y)| erased(x, &[]) == erased(y, &[])))
}
fn equivalent_params(
    db: &dyn SourceDatabase,
    a: &Owner<'_>,
    b: &Owner<'_>,
    left: &Candidate,
    right: &Candidate,
) -> bool {
    let (Some(id), true) = (a.class().or_else(|| b.class()), a.binary() != b.binary()) else {
        return false;
    };
    if !left.type_params.is_empty()
        || !right.type_params.is_empty()
        || left.params.len() != right.params.len()
    {
        return false;
    }
    let cx = super::type_context(db, id.file(db), Some(id));
    left.params
        .iter()
        .zip(&right.params)
        .all(|(x, y)| cx.same_type(x, y))
}

fn params_differ_by_erasure(
    a: &crate::overload::Candidate,
    b: &crate::overload::Candidate,
) -> bool {
    a.params.iter().zip(&b.params).any(
        |(p, q)| matches!((p,q),(Ty::Named(_,ps),Ty::Named(_,qs)) if !ps.is_empty()&&qs.is_empty()),
    )
}
fn same_generic_signature(a: &Candidate, b: &Candidate) -> bool {
    if a.type_params.is_empty()
        || a.type_params.len() != b.type_params.len()
        || a.params.len() != b.params.len()
    {
        return false;
    }
    let normalize = |candidate: &Candidate| {
        let bindings: HashMap<_, _> = candidate
            .type_params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                (
                    param_name(param).to_owned(),
                    Ty::Named(format!("#{index}"), Vec::new()),
                )
            })
            .collect();
        let bounds: Vec<Vec<Ty>> = candidate
            .type_params
            .iter()
            .map(|param| {
                param
                    .split_once(" extends ")
                    .map_or("Object", |(_, bound)| bound)
                    .split('&')
                    .map(|bound| crate::infer_jls18::substitute(&Ty::parse(bound), &bindings))
                    .collect()
            })
            .collect();
        let params: Vec<Ty> = candidate
            .params
            .iter()
            .map(|param| crate::infer_jls18::substitute(param, &bindings))
            .collect();
        (bounds, params)
    };
    normalize(a) == normalize(b)
}

fn has(flags: &str, flag: &str) -> bool {
    flags.split_ascii_whitespace().any(|word| word == flag)
}
pub(super) fn param_name(decl: &str) -> &str {
    let head = decl
        .split_once(" extends ")
        .map_or(decl, |(head, _)| head)
        .trim_end();
    let start = head
        .char_indices()
        .rev()
        .find(|(_, ch)| !ch.is_alphanumeric() && *ch != '_' && *ch != '$')
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    &head[start..]
}

pub(super) fn read_type(ty: Ty) -> Ty {
    match ty {
        Ty::Wildcard(Some((Bound::Extends, bound))) => *bound,
        Ty::Wildcard(_) => Ty::parse("Object"),
        ty => ty,
    }
}

pub(super) fn inherited_binary(
    db: &dyn SourceDatabase,
    scope: ClassId,
    member: &str,
) -> Option<(String, std::sync::Arc<jux_stub::TypeDeclShape>)> {
    if member.contains('.') || !member.chars().next()?.is_uppercase() {
        return None;
    }
    let mut pending = Vec::new();
    let mut current = Some(scope);
    while let Some(class) = current {
        pending.push(class);
        current = file_decl_shape(db, class.file(db))
            .types
            .get(class.index(db) as usize)
            .and_then(|decl| decl.parent)
            .map(|index| ClassId::new(db, class.file(db), index));
    }
    let mut seen = HashSet::new();
    while let Some(class) = pending.pop() {
        if !seen.insert(class) {
            continue;
        }
        let file = class.file(db);
        let shape = file_decl_shape(db, file);
        let decl = &shape.types[class.index(db) as usize];
        for parent in decl.extends.iter().chain(&decl.implements) {
            let name = raw_type(parent);
            if let Some(id) = jux_hir::header_type(db, class, name) {
                pending.push(id);
                continue;
            }
            if let Some((base, parent_shape)) = binary_type(db, file, name)
                && let Some((fqn, member_class)) =
                    super::inherited_member_type(db, file.view(db), &base, &parent_shape, member)
                && !has(&member_class.modifiers, "private")
            {
                return Some((fqn, member_class));
            }
        }
    }
    None
}
enum Origin<'db> {
    Source(ClassId, &'db TypeDeclShape),
    Binary(String, Arc<TypeDeclShape>),
    Generated(ClassId, &'db SyntheticType),
}

pub(super) struct Owner<'db> {
    origin: Origin<'db>,
    bindings: HashMap<String, Ty>,
}

impl<'db> Owner<'db> {
    pub(super) fn source(db: &'db dyn SourceDatabase, id: ClassId) -> Self {
        Self {
            origin: Origin::Source(id, class_members(db, id)),
            bindings: HashMap::new(),
        }
    }
    pub(super) fn lookup(
        db: &'db dyn SourceDatabase,
        file: SourceFile,
        scope: Option<ClassId>,
        ty: &Ty,
    ) -> Option<Self> {
        let Ty::Named(name, args) = ty else {
            return None;
        };
        let mut owner = if let Some(id) = scoped_class(db, file, scope, name) {
            Self::source(db, id)
        } else if let Some((id, nested)) = Self::generated(db, file, scope, name) {
            Self {
                origin: Origin::Generated(id, nested),
                bindings: HashMap::new(),
            }
        } else {
            let (fqn, shape) =
                binary_type(db, file, name).or_else(|| inherited_binary(db, scope?, name))?;
            Self {
                origin: Origin::Binary(fqn, shape),
                bindings: HashMap::new(),
            }
        };
        if !args.is_empty() {
            owner.bindings = owner
                .shape()
                .type_params
                .iter()
                .zip(args)
                .map(|(p, a)| (param_name(p).to_owned(), a.clone()))
                .collect();
        }
        Some(owner)
    }
    pub(super) fn is_raw(&self) -> bool {
        self.bindings.is_empty() && !self.shape().type_params.is_empty()
    }
    pub(super) fn erased_type(&self, ty: &Ty, method: &MethodDeclShape) -> Ty {
        match ty {
            Ty::Array(element) => Ty::Array(Box::new(self.erased_type(element, method))),
            Ty::Named(n, _) => method
                .type_params
                .iter()
                .chain(&self.shape().type_params)
                .find(|p| param_name(p) == n)
                .map_or_else(
                    || Ty::parse(n),
                    |p| {
                        Ty::parse(p.split_once(" extends ").map_or("Object", |(_, b)| {
                            raw_type(b.split('&').next().unwrap_or(b))
                        }))
                    },
                ),
            _ => ty.clone(),
        }
    }
    pub(super) fn projected(&self) -> Ty {
        let args = self
            .shape()
            .type_params
            .iter()
            .filter_map(|p| self.bindings.get(param_name(p)).cloned())
            .collect();
        Ty::Named(self.shape().name.clone(), args)
    }
    pub(super) fn read(&self, decl: &str, member: Option<&MethodDeclShape>) -> Ty {
        let result = self.apply(decl, member);
        if matches!(result, Ty::Wildcard(_))
            && let Some((_, bounds)) = self
                .shape()
                .type_params
                .iter()
                .find(|p| param_name(p) == decl)
                .and_then(|p| p.split_once(" extends "))
        {
            if let Ty::Wildcard(Some((Bound::Extends, explicit))) = &result {
                let declared = self.apply(bounds, None);
                if explicit.as_ref() != &declared
                    && !matches!(bounds, "java.lang.Object" | "Object")
                {
                    return Ty::Named(format!("{explicit}&{declared}"), Vec::new());
                }
                return read_type(result);
            }
            // A declared upper bound can itself name a captured parameter.
            // Follow its bound rather than reading an unbounded '?' as Object.
            let mut upper = bounds;
            for _ in 0..self.shape().type_params.len() {
                match self.apply(upper, None) {
                    Ty::Wildcard(None | Some((Bound::Super, _))) => {
                        let Some((_, next)) = self
                            .shape()
                            .type_params
                            .iter()
                            .find(|p| param_name(p) == upper)
                            .and_then(|p| p.split_once(" extends "))
                        else {
                            break;
                        };
                        upper = next;
                    }
                    ty => return read_type(ty),
                }
            }
            return Ty::parse("Object");
        }
        read_type(result)
    }
    fn generated(
        db: &'db dyn SourceDatabase,
        file: SourceFile,
        scope: Option<ClassId>,
        name: &str,
    ) -> Option<(ClassId, &'db SyntheticType)> {
        let (id, nested) = if let Some((outer, nested)) = name.rsplit_once('.') {
            (scoped_class(db, file, scope, outer)?, nested)
        } else {
            (scope?, name)
        };
        let ty = augmented_class(db, id)
            .nested_types
            .iter()
            .find(|t| t.declaration.name == nested)?;
        Some((id, ty))
    }
    pub(super) fn shape(&self) -> &TypeDeclShape {
        match &self.origin {
            Origin::Source(_, s) => s,
            Origin::Binary(_, s) => s,
            Origin::Generated(_, t) => &t.declaration,
        }
    }
    pub(super) fn class(&self) -> Option<ClassId> {
        match self.origin {
            Origin::Source(id, _) => Some(id),
            _ => None,
        }
    }
    pub(super) fn is_binary_named(&self, name: &str) -> bool {
        matches!(&self.origin,Origin::Binary(fqn,_) if fqn==name)
    }
    pub(super) fn binary(&self) -> bool {
        matches!(self.origin, Origin::Binary(..))
    }
    fn package<'a>(&'a self, db: &'a dyn SourceDatabase) -> &'a str {
        match &self.origin {
            Origin::Source(id, _) | Origin::Generated(id, _) => file_decl_shape(db, id.file(db))
                .package
                .as_deref()
                .unwrap_or_default(),
            Origin::Binary(fqn, _) => fqn.rsplit_once('.').map_or("", |(pkg, _)| pkg),
        }
    }
    pub(super) fn same(&self, other: &Self) -> bool {
        match (&self.origin, &other.origin) {
            (Origin::Source(a, _), Origin::Source(b, _)) => a == b,
            (Origin::Generated(a, x), Origin::Generated(b, y)) => {
                a == b && x.declaration.name == y.declaration.name
            }
            (Origin::Binary(a, _), Origin::Binary(b, _)) => a == b,
            _ => false,
        }
    }
    pub(super) fn apply(&self, text: &str, method: Option<&MethodDeclShape>) -> Ty {
        let mut ty = Ty::parse(text);
        if !self.bindings.is_empty() {
            self.replace_params(&mut ty, method);
        }
        ty
    }
    // Receiver arguments live in the caller's scope; never substitute inside a replacement.
    pub(super) fn replace_params(&self, ty: &mut Ty, method: Option<&MethodDeclShape>) {
        match ty {
            Ty::Named(n, args) if args.is_empty() => {
                if let Some(value) = self.bindings.get(n)
                    && !method.is_some_and(|m| m.type_params.iter().any(|p| param_name(p) == n))
                {
                    *ty = value.clone();
                }
            }
            Ty::Named(_, args) => {
                for arg in args {
                    self.replace_params(arg, method);
                }
            }
            Ty::Array(t) | Ty::Wildcard(Some((_, t))) => self.replace_params(t, method),
            _ => {}
        }
    }
    pub(super) fn qualify_external(
        &self,
        db: &dyn SourceDatabase,
        caller: SourceFile,
        ty: &mut Ty,
    ) {
        if let Some(id) = self.class()
            && id.file(db) != caller
        {
            fn resolve(db: &dyn SourceDatabase, id: ClassId, caller: SourceFile, ty: &mut Ty) {
                match ty {
                    Ty::Named(name, args) => {
                        if !name.contains('.')
                            && !class_members(db, id)
                                .type_params
                                .iter()
                                .any(|p| param_name(p) == name)
                            && scoped_class(db, id.file(db), Some(id), name).is_none()
                            && let Some((fqn, _)) = binary_type(db, id.file(db), name)
                                .or_else(|| inherited_binary(db, id, name))
                            && !fqn.starts_with("java.lang.")
                            && binary_type(db, caller, name).is_none_or(|(other, _)| other != fqn)
                        {
                            *name = fqn;
                        }
                        for arg in args {
                            resolve(db, id, caller, arg);
                        }
                    }
                    Ty::Array(t) | Ty::Wildcard(Some((_, t))) => resolve(db, id, caller, t),
                    _ => {}
                }
            }
            resolve(db, id, caller, ty);
        }
    }
    pub(super) fn qualify_nested(&self, db: &dyn SourceDatabase, ty: &mut Ty) {
        let Some(id) = self.class() else {
            return;
        };
        match ty {
            Ty::Named(n, args) => {
                if !n.contains('.')
                    && let Some(member) = jux_hir::resolve_in_class(db, id, n)
                {
                    let shape = file_decl_shape(db, member.file(db));
                    let mut current = &shape.types[member.index(db) as usize];
                    while let Some(index) = current.parent {
                        current = &shape.types[index as usize];
                        *n = format!("{}.{n}", current.name);
                    }
                    if let Some(package) = &shape.package
                        && n.contains('.')
                    {
                        *n = format!("{package}.{n}");
                    }
                }
                for arg in args {
                    self.qualify_nested(db, arg);
                }
            }
            Ty::Array(inner) | Ty::Wildcard(Some((_, inner))) => self.qualify_nested(db, inner),
            _ => {}
        }
    }
    fn symbol(
        &self,
        db: &dyn SourceDatabase,
        file: SourceFile,
        index: usize,
        method: bool,
    ) -> Symbol {
        let ordinal = u32::try_from(index).expect("member ordinal fits in a source file");
        match &self.origin {
            Origin::Source(class, _) if method => {
                Symbol::Method(MethodId::new(db, *class, ordinal))
            }
            Origin::Source(class, _) => Symbol::Field(FieldId::new(db, *class, ordinal)),
            Origin::Generated(class, ty) => match ty.origin.trigger_decl {
                TriggerDecl::Method(i) => Symbol::Method(MethodId::new(db, *class, i)),
                TriggerDecl::Field(i) => Symbol::Field(FieldId::new(db, *class, i)),
                TriggerDecl::Type | TriggerDecl::Component(_) => Symbol::Class(*class),
            },
            Origin::Binary(name, shape) => {
                let signature = if method {
                    let m = &shape.methods[index];
                    format!(
                        "{}({})",
                        m.name,
                        m.params
                            .iter()
                            .map(|p| p.ty.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else {
                    shape.fields[index].name.clone()
                };
                Symbol::Bytecode(BytecodeId::new(
                    db,
                    file.view(db),
                    name.clone(),
                    Some(signature),
                ))
            }
        }
    }
    pub(super) fn method_symbol(
        &self,
        db: &dyn SourceDatabase,
        file: SourceFile,
        index: usize,
    ) -> Symbol {
        self.symbol(db, file, index, true)
    }
    pub(super) fn candidate(&self, m: &MethodDeclShape) -> Candidate {
        let params = m
            .params
            .iter()
            .map(|p| {
                let ty = self.apply(&p.ty, Some(m));
                if p.varargs {
                    Ty::Array(Box::new(ty))
                } else {
                    ty
                }
            })
            .collect();
        Candidate {
            params,
            type_params: m
                .type_params
                .iter()
                .map(|p| {
                    if !self.bindings.is_empty()
                        && let Some((key, upper)) = p.split_once(" extends ")
                    {
                        let bounds = upper
                            .split('&')
                            .map(|bound| self.apply(bound, Some(m)).to_string())
                            .collect::<Vec<_>>();
                        format!("{key} extends {}", bounds.join("&"))
                    } else {
                        p.clone()
                    }
                })
                .collect(),
            varargs: m.params.last().is_some_and(|p| p.varargs),
        }
    }
    // JLS 4.8: an inherited member of a raw type is erased in its
    // declaring type. A subclass may bound K by Enum while the parent
    // still has put(Object, Object); these are distinct raw overloads.
    fn erased_candidate(&self, method: &MethodDeclShape) -> Candidate {
        let params = method
            .params
            .iter()
            .map(|p| {
                let ty = self.erased_type(&Ty::parse(&p.ty), method);
                if p.varargs {
                    Ty::Array(Box::new(ty))
                } else {
                    ty
                }
            })
            .collect();
        Candidate {
            params,
            type_params: Vec::new(),
            varargs: method.params.last().is_some_and(|p| p.varargs),
        }
    }
    pub(super) fn interface(&self) -> bool {
        matches!(
            self.shape().kind,
            TypeKind::Interface | TypeKind::Annotation
        )
    }
    pub(super) fn accessible(
        &self,
        db: &'db dyn SourceDatabase,
        caller: ClassId,
        flags: &str,
        receiver: Option<ClassId>,
    ) -> bool {
        if has(flags, "private") {
            return self
                .class()
                .is_some_and(|id| nest_host(db, id) == nest_host(db, caller));
        }
        if self.interface()
            || has(flags, "public")
            || self.package(db)
                == file_decl_shape(db, caller.file(db))
                    .package
                    .as_deref()
                    .unwrap_or_default()
        {
            return true;
        }
        if !has(flags, "protected") {
            return false;
        }
        // JLS 6.6.2: outside the package, a subclass cannot use an arbitrary
        // instance of the protected member's declaring class as its receiver.
        if self.is_binary_named("java.lang.Object") && receiver.is_none() {
            return true;
        }
        let file = caller.file(db);
        let shape = file_decl_shape(db, file);
        let mut current = Some(caller);
        while let Some(class) = current {
            let lineage = Hierarchy::new(db, file, Self::source(db, class));
            if lineage.owners.iter().any(|base| self.same(base))
                && (has(flags, "static")
                    || receiver.is_none_or(|id| {
                        id == class
                            || Hierarchy::new(db, id.file(db), Self::source(db, id))
                                .owners
                                .iter()
                                .any(|o| o.class() == Some(class))
                    }))
            {
                return true;
            }
            current = shape.types[class.index(db) as usize]
                .parent
                .map(|index| ClassId::new(db, file, index));
        }
        false
    }
}

pub(super) struct Hierarchy<'db> {
    pub(super) owners: Vec<Owner<'db>>,
    pub(super) complete: bool,
}
impl<'db> Hierarchy<'db> {
    pub(super) fn missing_parent(&self, db: &dyn SourceDatabase, file: SourceFile) -> Option<&str> {
        if self.complete || file.view(db).config(db).jdk_home.is_none() {
            return None;
        }
        for owner in &self.owners {
            if !owner.binary() {
                continue;
            }
            let shape = owner.shape();
            for edge in shape.extends.iter().chain(&shape.implements) {
                let name = raw_type(edge);
                if jux_hir::resolve_class(db, file, name).is_none()
                    && jux_hir::bytecode_class_data(db, file.view(db), name).is_none()
                    && !jux_hir::platform_supertype_exists(db, file.view(db), name)
                {
                    return Some(name);
                }
            }
        }
        None
    }
    pub(super) fn has_method(&self, name: &str) -> bool {
        self.owners.iter().enumerate().any(|(i, o)| {
            o.shape().methods.iter().any(|m| {
                m.name == name
                    && !m.constructor
                    && (i == 0
                        || !(has(&m.modifiers, "private")
                            || o.interface() && has(&m.modifiers, "static")))
            })
        })
    }
    pub(super) fn single(root: Owner<'db>) -> Self {
        Self {
            owners: vec![root],
            complete: true,
        }
    }
    pub(super) fn new(db: &'db dyn SourceDatabase, file: SourceFile, root: Owner<'db>) -> Self {
        let mut tree = Self::single(root);
        let mut i = 0;
        while i < tree.owners.len() {
            let mut parents = Vec::new();
            let current = &tree.owners[i];
            let shape = current.shape();
            let scope = current.class();
            let origin = scope.map_or(file, |id| id.file(db));
            // Source annotation interfaces implicitly extend Annotation (JLS 9.6).
            // Binary declarations already carry this interface in their classfile.
            let annotation = (shape.kind == TypeKind::Annotation && !current.binary())
                .then_some("java.lang.annotation.Annotation");
            for edge in shape
                .extends
                .iter()
                .map(String::as_str)
                .chain(shape.implements.iter().map(String::as_str))
                .chain(annotation)
            {
                let mut ty = current.apply(edge, None);
                // Capture of a wildcard is bounded by the declaring parameter,
                // not only by the (possibly weaker) bound on an inherited member.
                if let (Ty::Named(_, params), Ty::Named(_, args)) = (Ty::parse(edge), &mut ty) {
                    for (param, arg) in params.iter().zip(args) {
                        if matches!(arg, Ty::Wildcard(None | Some((Bound::Super, _))))
                            && let Ty::Named(n, ps) = param
                            && ps.is_empty()
                            && let Some(bound) = current
                                .shape()
                                .type_params
                                .iter()
                                .find(|p| param_name(p) == n)
                                .and_then(|p| p.split_once(" extends ").map(|(_, b)| b))
                            && !matches!(bound, "Object" | "java.lang.Object")
                        {
                            *arg = Ty::Wildcard(Some((
                                Bound::Extends,
                                Box::new(current.apply(bound, None)),
                            )));
                        }
                    }
                }
                if let Some(owner) = Owner::lookup(db, origin, scope, &ty) {
                    if !tree
                        .owners
                        .iter()
                        .chain(&parents)
                        .any(|known| owner.same(known))
                    {
                        parents.push(owner);
                    }
                } else {
                    tree.complete = false;
                }
            }
            tree.owners.extend(parents);
            i += 1;
        }
        tree
    }
    pub(super) fn methods(
        &self,
        db: &'db dyn SourceDatabase,
        selector: Option<&str>,
        constructor: bool,
    ) -> (Vec<Method<'_>>, Vec<Candidate>) {
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut methods: Vec<Method<'_>> = Vec::new();
        for (level, owner) in self.owners.iter().enumerate() {
            for (index, m) in owner.shape().methods.iter().enumerate() {
                if m.constructor != constructor
                    || selector.is_some_and(|s| s != m.name)
                    || (owner.binary() && has(&m.modifiers, "bridge"))
                {
                    continue;
                }
                if level != 0
                    && (constructor
                        || has(&m.modifiers, "private")
                        || (owner.interface() && has(&m.modifiers, "static"))
                        || (!owner.interface()
                            && !has(&m.modifiers, "public")
                            && !has(&m.modifiers, "protected")
                            && owner.package(db) != self.owners[0].package(db)))
                {
                    continue;
                }
                let candidate = if !constructor
                    && self.owners[0].binary()
                    && self.owners[0].is_raw()
                    && !owner.shape().type_params.is_empty()
                    && !has(&m.modifiers, "static")
                {
                    owner.erased_candidate(m)
                } else {
                    owner.candidate(m)
                };
                if let Some(position) = methods
                    .iter()
                    .zip(&candidates)
                    .position(|(prior, params)| subsumed(db, prior, params, owner, m, &candidate))
                {
                    let prior = &methods[position];
                    if prior.owner.interface()
                        && owner.interface()
                        && prior.declaration.return_type == m.return_type
                        && params_differ_by_erasure(&candidates[position], &candidate)
                    {
                        methods[position] = Method {
                            owner,
                            index,
                            declaration: m,
                        };
                        candidates[position] = candidate;
                        continue;
                    }
                    if (prior.owner.interface() || has(&prior.declaration.modifiers, "abstract"))
                        && owner.interface()
                    {
                        let previous = prior
                            .owner
                            .apply(&prior.declaration.return_type, Some(prior.declaration));
                        let current = owner.apply(&m.return_type, Some(m));
                        if previous != current
                            && let (Ty::Named(prev, p), Ty::Named(next, n)) = (&previous, &current)
                            && (if n.is_empty()
                                && !p.is_empty()
                                && !self.owners[0].is_raw()
                                && !self.owners[0].shape().type_params.is_empty()
                                && params_differ_by_erasure(&candidates[position], &candidate)
                            {
                                false
                            } else if prev == next {
                                p.is_empty() && !n.is_empty()
                            } else {
                                matches!(prev.as_str(), "Object" | "java.lang.Object")
                                    || owner.class().is_some_and(|id| {
                                        is_subtype(db, id.file(db), Some(id), next, prev)
                                    })
                            })
                        {
                            methods[position] = Method {
                                owner,
                                index,
                                declaration: m,
                            };
                            candidates[position] = candidate;
                        }
                    }
                    continue;
                }
                methods.push(Method {
                    owner,
                    index,
                    declaration: m,
                });
                candidates.push(candidate);
            }
        }
        (methods, candidates)
    }
}

pub(super) struct Method<'a> {
    pub(super) owner: &'a Owner<'a>,
    pub(super) index: usize,
    pub(super) declaration: &'a MethodDeclShape,
}

fn erased(ty: &Ty, params: &[String]) -> String {
    match ty {
        Ty::Named(name, _) => params.iter().find(|p| param_name(p) == name).map_or_else(
            || name.strip_prefix("java.lang.").unwrap_or(name).to_owned(),
            |p| {
                p.split_once(" extends ")
                    .and_then(|(_, s)| s.split(['<', ' ', '&']).next())
                    .unwrap_or("Object")
                    .to_owned()
            },
        ),
        Ty::Array(element) => format!("{}[]", erased(element, params)),
        _ => ty.to_string(),
    }
}

pub(super) fn as_super(
    db: &dyn SourceDatabase,
    file: SourceFile,
    scope: Option<ClassId>,
    actual: &Ty,
    target: &str,
) -> Option<Ty> {
    let root = Owner::lookup(db, file, scope, actual)?;
    let base = Owner::lookup(db, file, scope, &Ty::parse(target))?;
    if root.same(&base) {
        return None;
    }
    let raw = root.bindings.is_empty() && !root.shape().type_params.is_empty();
    let tree = Hierarchy::new(db, file, root);
    let parent = tree.owners.iter().skip(1).find(|o| o.same(&base))?;
    let Ty::Named(_, params) = parent.projected() else {
        return None;
    };
    Some(Ty::Named(
        target.into(),
        if raw { Vec::new() } else { params },
    ))
}

pub(super) fn is_subtype(
    db: &dyn SourceDatabase,
    file: SourceFile,
    scope: Option<ClassId>,
    from: &str,
    to: &str,
) -> bool {
    if from == to {
        return true;
    }
    // Inherited member types can be used by simple name even when the
    // declaring binary type isn't imported (e.g. FileManager.Location).
    for (short, qualified) in [(from, to), (to, from)] {
        if let Some((outer, member)) = qualified.rsplit_once('$')
            && member == short
            && let Some(id) = scope
            && !short.contains('.')
            && scoped_class(db, file, scope, short).is_none()
            && Hierarchy::new(db, file, Owner::source(db, id))
                .owners
                .iter()
                .any(|o| o.is_binary_named(outer))
            && jux_hir::bytecode_class_data(db, file.view(db), qualified)
                .is_some_and(|c| !has(&c.modifiers, "private"))
        {
            return true;
        }
    }
    let Some(root) = Owner::lookup(db, file, scope, &Ty::parse(from)) else {
        return false;
    };
    let target = Owner::lookup(db, file, scope, &Ty::parse(to));
    if target.as_ref().is_some_and(|o| o.same(&root)) {
        return true;
    }
    Hierarchy::new(db, file, root).owners.iter().any(|o| {
        target.as_ref().is_some_and(|t| o.same(t))
            || o.shape()
                .extends
                .iter()
                .chain(&o.shape().implements)
                .any(|p| raw_type(p) == to)
    })
}

pub(super) fn functional(
    db: &dyn SourceDatabase,
    file: SourceFile,
    scope: Option<ClassId>,
    name: &str,
    args: &[Ty],
) -> Option<(Vec<Ty>, Ty)> {
    if name.contains('&') {
        let mut owners = Vec::new();
        for component in name.split('&') {
            let owner = Owner::lookup(db, file, scope, &Ty::parse(component))?;
            if owner.interface() {
                owners.push(owner);
            }
        }
        let mut merged = Vec::new();
        for root in owners {
            for owner in Hierarchy::new(db, file, root).owners {
                if !merged.iter().any(|e: &Owner<'_>| e.same(&owner)) {
                    merged.push(owner);
                }
            }
        }
        merged.sort_by_key(|owner| {
            !owner
                .shape()
                .methods
                .iter()
                .any(|m| has(&m.modifiers, "default"))
        });
        return descriptor(
            db,
            &Hierarchy {
                owners: merged,
                complete: true,
            },
            false,
        );
    }
    let args = args
        .iter()
        .map(|a| match a {
            Ty::Wildcard(Some((_, t))) => (**t).clone(),
            _ => read_type(a.clone()),
        })
        .collect();
    let root = Owner::lookup(db, file, scope, &Ty::Named(name.to_owned(), args))?;
    if !root.interface() {
        return None;
    }
    // A specialization can collapse distinct abstract signatures. JLS 9.8
    // requires the generic declaration itself to be functional first.
    if !root.is_raw()
        && root.shape().extends.len() > 1
        && !root.shape().type_params.is_empty()
        && let Some(id) = root.class()
    {
        descriptor(db, &Hierarchy::new(db, file, Owner::source(db, id)), false)?;
    }
    let raw = root.is_raw();
    let mut tree = Hierarchy::new(db, file, root);
    if raw {
        for owner in &mut tree.owners {
            owner.bindings.clear();
        }
    }
    descriptor(db, &tree, raw)
}
pub(super) fn functional_details(
    db: &dyn SourceDatabase,
    file: SourceFile,
    scope: Option<ClassId>,
    name: &str,
    args: &[Ty],
) -> Option<crate::relation::FunctionalDescriptor> {
    let args: Vec<_> = args
        .iter()
        .enumerate()
        .map(|(index, a)| match a {
            Ty::Wildcard(Some((Bound::Extends, _))) => {
                Ty::Named(format!("#capture:{name}:{index}"), Vec::new())
            }
            Ty::Wildcard(Some((_, t))) => (**t).clone(),
            _ => read_type(a.clone()),
        })
        .collect();
    let (params, result) = functional(db, file, scope, name, &args)?;
    let root = Owner::lookup(db, file, scope, &Ty::Named(name.to_owned(), args))?;
    let tree = Hierarchy::new(db, file, root);
    let (methods, _) = tree.methods(db, None, false);
    let method = methods.iter().find(|item| {
        let m = item.declaration;
        !["static", "default", "private"]
            .iter()
            .any(|f| has(&m.modifiers, f))
            && (!item.owner.binary() || has(&m.modifiers, "abstract"))
            && !matches!(
                (m.name.as_str(), m.params.len()),
                ("equals", 1) | ("toString" | "hashCode", 0)
            )
    })?;
    let variables = &method.declaration.type_params;
    let renames: HashMap<_, _> = variables
        .iter()
        .enumerate()
        .map(|(i, p)| {
            (
                param_name(p).to_owned(),
                Ty::Named(format!("#{i}"), Vec::new()),
            )
        })
        .collect();
    let normalize = |ty: &Ty| crate::infer_jls18::substitute(ty, &renames);
    let bounds = variables
        .iter()
        .map(|p| {
            p.split_once(" extends ")
                .map_or("Object", |(_, bounds)| bounds)
                .split('&')
                .map(|bound| normalize(&method.owner.apply(bound.trim(), Some(method.declaration))))
                .collect()
        })
        .collect();
    Some((
        params.iter().map(normalize).collect(),
        normalize(&result),
        bounds,
    ))
}

fn descriptor<'db>(
    db: &'db dyn SourceDatabase,
    tree: &Hierarchy<'db>,
    raw: bool,
) -> Option<(Vec<Ty>, Ty)> {
    let (methods, candidates) = tree.methods(db, None, false);
    let mut descriptors = methods.iter().zip(candidates).filter(|(item, _)| {
        let m = item.declaration;
        !["static", "default", "private"]
            .iter()
            .any(|f| has(&m.modifiers, f))
            && (!item.owner.binary() || has(&m.modifiers, "abstract"))
            && !matches!(
                (m.name.as_str(), m.params.len()),
                ("equals", 1) | ("toString" | "hashCode", 0)
            )
    });
    let (method, signature) = descriptors.next()?;
    if descriptors.next().is_some() {
        return None;
    }
    let result = method
        .owner
        .apply(&method.declaration.return_type, Some(method.declaration));
    if raw {
        return Some((
            signature
                .params
                .iter()
                .map(|p| method.owner.erased_type(p, method.declaration))
                .collect(),
            method.owner.erased_type(&result, method.declaration),
        ));
    }
    Some((signature.params, result))
}

impl Checker<'_> {
    pub(super) fn field(
        &mut self,
        node: &SyntaxNode,
        receiver: Option<&str>,
        key: &str,
    ) -> Option<(String, Nullness)> {
        let db = self.db;
        let file = self.body.file(db);
        if receiver.is_some_and(|s| s.ends_with("[]")) && key == "length" {
            return Some(("int".into(), Nullness::NonNull));
        }
        let root = if let Some(ty) = receiver {
            Owner::lookup(db, file, Some(self.class), &Ty::parse(ty))?
        } else {
            Owner::source(db, self.class)
        };
        let mut tree = if root.shape().fields.iter().any(|f| f.name == key) {
            Hierarchy::single(root)
        } else {
            Hierarchy::new(db, file, root)
        };
        let mut lexical = self.class;
        let mut inaccessible = None;
        loop {
            for (depth, owner) in tree.owners.iter().enumerate() {
                if let Some((index, field)) = owner
                    .shape()
                    .fields
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.name == key)
                {
                    // Private fields are accessible within a nest, but are never inherited.
                    if receiver.is_none() && depth > 0 && has(&field.modifiers, "private") {
                        continue;
                    }
                    let through_super = node.children().any(|n| n.kind() == SyntaxKind::SuperExpr);
                    let qualifier = if through_super {
                        None
                    } else {
                        tree.owners[0].class()
                    };
                    if !owner.accessible(db, self.class, &field.modifiers, qualifier) {
                        inaccessible.get_or_insert_with(|| {
                            (
                                owner.symbol(db, file, index, false),
                                owner.read(&field.ty, None).to_string(),
                            )
                        });
                        continue;
                    }
                    self.result
                        .resolved_symbols
                        .push((node.text_range(), owner.symbol(db, file, index, false)));
                    let nullness = annotation_nullness(
                        &field.annotations,
                        owner
                            .class()
                            .is_some_and(|id| super::null_marked(db, id, None)),
                    );
                    let mut ty = owner.read(&field.ty, None);
                    if owner.class() != Some(self.class) {
                        owner.qualify_nested(db, &mut ty);
                        owner.qualify_external(db, file, &mut ty);
                    }
                    return Some((ty.to_string(), nullness));
                }
            }
            if receiver.is_some() {
                break;
            }
            let shape = jux_db::file_decl_shape(db, file);
            let Some(index) = shape.types[lexical.index(db) as usize].parent else {
                break;
            };
            lexical = ClassId::new(db, file, index);
            let root = Owner::source(db, lexical);
            tree = if root.shape().fields.iter().any(|f| f.name == key) {
                Hierarchy::single(root)
            } else {
                Hierarchy::new(db, file, root)
            };
        }
        if let Some((symbol, ty)) = inaccessible {
            self.report(
                "type/inaccessible-field",
                format!("field {key} is not accessible here"),
                node,
                Severity::Error,
            );
            self.result
                .resolved_symbols
                .push((node.text_range(), symbol));
            return Some((ty, Nullness::Unspecified));
        }
        None
    }

    pub(super) fn field_access(&mut self, node: &SyntaxNode) -> (String, Nullness) {
        let Some(receiver) = node.children().find(super::expression) else {
            return (String::new(), Nullness::Unspecified);
        };
        let (ty, n) = self.expr(&receiver);
        self.dereference(n, &receiver);
        if let Some(token) = node
            .child_tokens()
            .filter(|t| t.kind() == SyntaxKind::Ident)
            .last()
            && let Some(id) = scoped_class(
                self.db,
                self.body.file(self.db),
                Some(self.class),
                raw_type(&ty),
            )
            && let Some(index) = class_members(self.db, id)
                .enum_constants
                .iter()
                .position(|v| v == token.text())
        {
            let ordinal = u32::try_from(index).expect("enum constant ordinal fits u32");
            self.result.resolved_symbols.push((
                node.text_range(),
                Symbol::EnumConstant(EnumConstantId::new(self.db, id, ordinal)),
            ));
            return (ty, Nullness::NonNull);
        }
        if let Some(id) = node
            .child_tokens()
            .filter(|t| t.kind() == SyntaxKind::Ident)
            .last()
            && let Some(result) = self.field(node, Some(&ty), id.text())
        {
            return result;
        }
        let path = super::name(node);
        let file = self.body.file(self.db);
        if !path.is_empty() {
            if let Some(class) = scoped_class(self.db, file, Some(self.class), raw_type(&path))
                .or_else(|| scoped_class(self.db, file, None, raw_type(&path)))
            {
                self.result
                    .resolved_symbols
                    .push((node.text_range(), Symbol::Class(class)));
                return (path, Nullness::NonNull);
            }
            if !path.contains('(')
                && let Some((fqn, _)) = binary_type(self.db, file, &path)
            {
                self.result.resolved_symbols.push((
                    node.text_range(),
                    Symbol::Bytecode(BytecodeId::new(
                        self.db,
                        file.view(self.db),
                        fqn,
                        None::<String>,
                    )),
                ));
                return (path, Nullness::NonNull);
            }
        }
        (String::new(), Nullness::Unspecified)
    }
}
