//! Body-local semantic facts. All ranges are relative to the body root.

mod cfg;
mod constraints;
mod contextual;
mod explicit;
mod expressions;
mod instantiation;
mod invocation;
mod lexical;
mod members;
mod signatures;
pub use signatures::MethodSignature;
mod patterns;
mod poly;

use std::collections::HashMap;

use jux_base::Utf8Range;
use jux_db::{QueryEventKind, SourceDatabase};
use jux_diagnostics::Severity;
use jux_hir::{BodyId, BytecodeId, ClassId, EnumConstantId, MethodId, Symbol};
use jux_syntax::{SyntaxKind, SyntaxNode};

use crate::{overload, relation, ty::Ty};

/// Nullability known at a program point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Nullness {
    /// Definitely non-null.
    NonNull,
    /// May be null.
    Nullable,
    /// No nullability contract is known.
    Unspecified,
    /// Nullability depends on a type parameter.
    Parametric,
}

/// A diagnostic anchored to the body rather than to the containing file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyDiagnostic {
    /// Stable diagnostic code.
    pub code: &'static str,
    /// Human-readable explanation.
    pub message: String,
    /// Relative source range.
    pub range: Utf8Range,
    /// Diagnostic severity.
    pub severity: Severity,
    /// Optional replacement of the diagnostic range.
    pub replacement: Option<String>,
}

/// Semantic information computed for one body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BodyInferenceResult {
    /// Type and nullness for expressions, in body-relative coordinates.
    pub expr_types: Vec<(Utf8Range, String, Nullness)>,
    /// Deduplicated structural types for this body.
    pub types: crate::TypeInterner,
    /// Expression types as handles into `types`.
    pub expr_type_ids: Vec<(Utf8Range, crate::TypeId)>,
    /// Resolved source method calls.
    pub resolved_calls: Vec<(Utf8Range, MethodId)>,
    /// Exception types after receiver and invocation type substitution.
    pub invocation_throws: Vec<(Utf8Range, Vec<String>)>,
    /// Field accesses, generated members and binary invocations, keyed by expression range.
    pub resolved_symbols: Vec<(Utf8Range, jux_hir::Symbol)>,
    /// Body-relative errors and semantic lint findings.
    pub diagnostics: Vec<BodyDiagnostic>,
}

#[derive(Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent definite-assignment, escape, presence and nullness facts join separately"
)]
struct Value {
    ty: String,
    nullness: Nullness,
    definitely_null: bool,
    explicit_nullable: bool,
    assigned: bool,
    resource: bool,
    closed: bool,
    escaped: bool,
    present: bool,
    range: Utf8Range,
}

impl Value {
    fn join(&mut self, other: &Self) {
        self.assigned &= other.assigned;
        self.nullness = join_null(self.nullness, other.nullness);
        self.definitely_null &= other.definitely_null;
        self.closed &= other.closed;
        self.escaped &= other.escaped;
        self.present &= other.present;
    }
}
struct Checker<'db> {
    db: &'db dyn SourceDatabase,
    body: BodyId,
    class: ClassId,
    vars: HashMap<String, Value>,
    unclosed_resources: Vec<Utf8Range>,
    exhaustive_switches: std::collections::HashSet<Utf8Range>,
    has_local_types: bool,
    source_level: jux_base::ReleaseTarget,
    result: BodyInferenceResult,
    return_type: String,
    return_nonnull: bool,
    null_marked: bool,
}

/// Infers a single body, memoized independently from other bodies in the file.
#[salsa::tracked(returns(ref))]
pub fn infer_body(db: &dyn SourceDatabase, body: BodyId) -> BodyInferenceResult {
    let _span = jux_base::trace::span("salsa_query", "infer_body");
    db.record_query_event(QueryEventKind::InferBody);
    db.record_inference(body.file(db).file_id(db));
    let hir = jux_hir::lower_body_hir(db, body);
    let class = ClassId::new(db, body.file(db), hir.owner);
    let shape = jux_augment::class_members(db, class);
    let method = hir
        .method
        .and_then(|index| shape.methods.get(index as usize));
    let null_marked = null_marked(db, class, method);
    let mut checker = Checker {
        db,
        body,
        class,
        vars: HashMap::new(),
        unclosed_resources: Vec::new(),
        exhaustive_switches: std::collections::HashSet::new(),
        has_local_types: false,
        source_level: body.file(db).view(db).config(db).source_level,
        result: BodyInferenceResult::default(),
        return_type: method.map_or_else(String::new, |m| m.return_type.clone()),
        return_nonnull: method.is_some_and(|m| {
            annotation_nonnull(&m.annotations)
                || (null_marked && !annotation_nullable(&m.annotations))
        }),
        null_marked,
    };
    if let Some(method) = method {
        for param in &method.params {
            let nullness = annotation_nullness(&param.annotations, null_marked);
            checker.vars.insert(
                param.name.clone(),
                Value {
                    ty: if param.varargs {
                        format!("{}[]", param.ty)
                    } else {
                        param.ty.clone()
                    },
                    nullness,
                    definitely_null: false,
                    explicit_nullable: annotation_nullable(&param.annotations),
                    assigned: true,
                    resource: false,
                    closed: false,
                    escaped: false,
                    present: false,
                    range: hir.root.text_range(),
                },
            );
        }
    }
    if method.is_some_and(|m| m.constructor) {
        checker.constructor_prologue(&hir.root);
    }
    if expression(&hir.root)
        && let Some(field) = shape
            .fields
            .iter()
            .find(|field| field.body == Some(body.index(db)))
    {
        let (value, n) = checker.target_expr(&hir.root, Some(&field.ty));
        checker.assignment(
            &value,
            n,
            &field.ty,
            annotation_nonnull(&field.annotations),
            &hir.root,
        );
    } else {
        checker.statement(&hir.root);
    }
    checker.check_lexical_types(&hir.root);
    cfg::analyze(&mut checker, &hir.root);
    let mut resources = checker.unclosed_resources;
    for value in checker.vars.values() {
        if value.resource && !value.closed && !value.escaped {
            resources.push(value.range);
        }
    }
    resources.sort_by_key(|range| (range.start(), range.end()));
    resources.dedup();
    for range in resources {
        checker.result.diagnostics.push(BodyDiagnostic {
            code: "correctness/unclosed-resource",
            message: "resource is not closed on all paths".into(),
            range,
            severity: Severity::Warning,
            replacement: None,
        });
    }
    checker.result
}

fn scope_mark(annotations: &[String]) -> Option<bool> {
    annotations.iter().find_map(|a| {
        match a
            .trim_start_matches('@')
            .split('(')
            .next()?
            .rsplit('.')
            .next()?
        {
            "NullMarked" => Some(true),
            "NullUnmarked" => Some(false),
            _ => None,
        }
    })
}

#[salsa::tracked(returns(ref))]
fn package_marks(
    db: &dyn SourceDatabase,
    view: jux_db::CompilationViewInput,
) -> HashMap<String, bool> {
    let mut result = HashMap::new();
    for file in view
        .files(db)
        .iter()
        .copied()
        .filter(|file| file.path(db).ends_with("package-info.java"))
    {
        let Some(package) = jux_db::file_decl_shape(db, file).package.as_ref() else {
            continue;
        };
        let root = jux_db::parse_skeleton(db, file).syntax();
        if let Some(declaration) = root
            .children()
            .find(|n| n.kind() == SyntaxKind::PackageDecl)
        {
            let annotations: Vec<_> = declaration
                .descendants()
                .filter(|n| n.kind() == SyntaxKind::Annotation)
                .map(|n| name(&n))
                .collect();
            if let Some(mark) = scope_mark(&annotations) {
                result.insert(package.clone(), mark);
            }
        }
    }
    result
}

fn null_marked(
    db: &dyn SourceDatabase,
    class: ClassId,
    method: Option<&jux_stub::MethodDeclShape>,
) -> bool {
    if let Some(mark) = method.and_then(|m| scope_mark(&m.annotations)) {
        return mark;
    }
    let file = class.file(db);
    let shape = jux_db::file_decl_shape(db, file);
    let mut index = Some(class.index(db));
    while let Some(i) = index {
        let owner = &shape.types[i as usize];
        if let Some(mark) = scope_mark(&owner.annotations) {
            return mark;
        }
        index = owner.parent;
    }
    let view = file.view(db);
    package_marks(db, view)
        .get(shape.package.as_deref().unwrap_or_default())
        .copied()
        .unwrap_or_else(|| view.config(db).null_marked)
}
fn annotation_nullable(annotations: &[String]) -> bool {
    annotations
        .iter()
        .any(|a| a.contains("Nullable") || a.contains("CheckForNull"))
}
fn annotation_nonnull(annotations: &[String]) -> bool {
    annotations
        .iter()
        .any(|a| a.contains("NonNull") || a.contains("Nonnull") || a.contains("NotNull"))
}
fn annotation_nullness(annotations: &[String], default_nonnull: bool) -> Nullness {
    if annotation_nullable(annotations) {
        Nullness::Nullable
    } else if annotation_nonnull(annotations) || default_nonnull {
        Nullness::NonNull
    } else {
        Nullness::Unspecified
    }
}
fn type_node(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        SyntaxKind::PrimitiveType
            | SyntaxKind::ClassType
            | SyntaxKind::ArrayType
            | SyntaxKind::VarType
    )
}
fn expression(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        SyntaxKind::AssignExpr
            | SyntaxKind::TernaryExpr
            | SyntaxKind::BinaryExpr
            | SyntaxKind::InstanceofExpr
            | SyntaxKind::PrefixExpr
            | SyntaxKind::PostfixExpr
            | SyntaxKind::CastExpr
            | SyntaxKind::ParenExpr
            | SyntaxKind::LiteralExpr
            | SyntaxKind::NameExpr
            | SyntaxKind::ThisExpr
            | SyntaxKind::SuperExpr
            | SyntaxKind::FieldAccessExpr
            | SyntaxKind::CallExpr
            | SyntaxKind::ArrayAccessExpr
            | SyntaxKind::NewExpr
            | SyntaxKind::NewArrayExpr
            | SyntaxKind::ArrayInit
            | SyntaxKind::ClassLiteralExpr
            | SyntaxKind::MethodRefExpr
            | SyntaxKind::LambdaExpr
            | SyntaxKind::TemplateExpr
            | SyntaxKind::SwitchExpr
    )
}
fn is_null_literal(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::ParenExpr | SyntaxKind::CastExpr => node
            .children()
            .find(expression)
            .is_some_and(|inner| is_null_literal(&inner)),
        SyntaxKind::LiteralExpr => node
            .first_token()
            .is_some_and(|t| t.kind() == SyntaxKind::NullKw),
        _ => false,
    }
}
fn name(node: &SyntaxNode) -> String {
    // Leading trivia belongs to the first token, never to a type or name.
    if let Some(token) = node.first_token()
        && token.text_range() == node.text_range()
    {
        return token.text().to_owned();
    }
    let mut result = String::new();
    for token in node
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
    {
        if result.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$')
            && token
                .text()
                .starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$')
        {
            result.push(' ');
        }
        result.push_str(token.text());
    }
    result
}
fn join_null(a: Nullness, b: Nullness) -> Nullness {
    if a == b {
        a
    } else if a == Nullness::Nullable || b == Nullness::Nullable {
        Nullness::Nullable
    } else {
        Nullness::Unspecified
    }
}

impl Checker<'_> {
    fn report(
        &mut self,
        code: &'static str,
        message: impl Into<String>,
        node: &SyntaxNode,
        severity: Severity,
    ) {
        self.report_range(code, message, node.text_range(), severity);
    }
    fn report_range(
        &mut self,
        code: &'static str,
        message: impl Into<String>,
        range: Utf8Range,
        severity: Severity,
    ) {
        self.result.diagnostics.push(BodyDiagnostic {
            code,
            message: message.into(),
            range,
            severity,
            replacement: None,
        });
    }

    fn with_scope<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let outer = self.vars.clone();
        let result = body(self);
        self.vars = self.take_scoped(outer);
        result
    }

    /// Restores `outer`, keeping in-place updates to its bindings and recording
    /// dropped lexical bindings in `unclosed_resources`.
    fn take_scoped(&mut self, outer: HashMap<String, Value>) -> HashMap<String, Value> {
        let after = std::mem::take(&mut self.vars);
        let mut merged = outer;
        for (key, value) in after {
            match merged.get(&key) {
                // Same declaration range means this is an update to an outer binding.
                Some(previous) if previous.range == value.range => {
                    merged.insert(key, value);
                }
                // A different range shadows an outer binding, whose value is kept;
                // new local/pattern bindings are dropped when leaving the scope.
                Some(_) | None => {
                    if value.resource && !value.closed && !value.escaped {
                        self.unclosed_resources.push(value.range);
                    }
                }
            }
        }
        merged
    }

    /// Restores `outer`, joining updates to its bindings with the values seen
    /// before a loop ran. Loop-local and condition-introduced bindings are dropped.
    fn take_joined(&mut self, outer: HashMap<String, Value>) -> HashMap<String, Value> {
        let after = std::mem::take(&mut self.vars);
        let mut merged = outer;
        for (key, value) in after {
            match merged.get_mut(&key) {
                Some(previous) if previous.range == value.range => previous.join(&value),
                Some(_) | None => {
                    if value.resource && !value.closed && !value.escaped {
                        self.unclosed_resources.push(value.range);
                    }
                }
            }
        }
        merged
    }

    fn statement(&mut self, node: &SyntaxNode) {
        match node.kind() {
            SyntaxKind::ClassDecl
            | SyntaxKind::InterfaceDecl
            | SyntaxKind::RecordDecl
            | SyntaxKind::EnumDecl
            | SyntaxKind::AnnotationDecl => {}
            SyntaxKind::LocalTypeDeclStmt => self.has_local_types = true,
            SyntaxKind::LocalVarDeclStmt => self.local(node),
            SyntaxKind::Resource | SyntaxKind::ForInit => {
                if node
                    .children()
                    .any(|n| n.kind() == SyntaxKind::VarDeclarator)
                {
                    self.local(node);
                } else if let Some(expr) = node.children().find(expression) {
                    self.expr(&expr);
                    if node.kind() == SyntaxKind::Resource
                        && let Some(value) = self.vars.get_mut(&name(&expr))
                    {
                        value.closed = true;
                    }
                }
            }
            SyntaxKind::ExplicitCtorInvocation => self.constructor_invocation(node),
            SyntaxKind::IfStmt => self.if_statement(node),
            SyntaxKind::WhileStmt => self.while_statement(node),
            SyntaxKind::ForStmt => self.for_statement(node),
            SyntaxKind::DoWhileStmt => self.do_while_statement(node),
            SyntaxKind::EnhancedForStmt => {
                self.with_scope(|checker| {
                    let before = checker.vars.clone();
                    checker.enhanced_for(node);
                    for (key, value) in &mut checker.vars {
                        if let Some(initial) = before.get(key) {
                            value.join(initial);
                        }
                    }
                });
            }
            SyntaxKind::SwitchStmt | SyntaxKind::SwitchExpr => {
                self.switch(node);
            }
            SyntaxKind::ReturnStmt | SyntaxKind::ThrowStmt => {
                if let Some(expr) = node.children().find(expression) {
                    let returning = node.kind() == SyntaxKind::ReturnStmt;
                    let target = returning.then(|| self.return_type.clone());
                    let (ty, nullness) = self.target_expr(&expr, target.as_deref());
                    if returning {
                        self.assignment(
                            &ty,
                            nullness,
                            &self.return_type.clone(),
                            self.return_nonnull,
                            &expr,
                        );
                        if expr.kind() == SyntaxKind::NameExpr
                            && let Some(v) = self.vars.get_mut(&name(&expr))
                        {
                            v.escaped = true;
                        }
                    } else {
                        self.dereference(nullness, &expr);
                    }
                }
            }
            SyntaxKind::SynchronizedStmt => {
                for child in node.children() {
                    if expression(&child) {
                        let (ty, n) = self.expr(&child);
                        self.dereference(n, &child);
                        if self.value_class(&ty) {
                            self.report(
                                "valhalla/identity-lock-on-value-class",
                                "value class instances cannot be used as identity locks",
                                &child,
                                Severity::Error,
                            );
                        }
                    } else {
                        self.statement(&child);
                    }
                }
            }
            SyntaxKind::Block => self.with_scope(|checker| {
                for child in node.children() {
                    checker.statement(&child);
                }
            }),
            _ if expression(node) => {
                self.expr(node);
            }
            _ => {
                for child in node.children() {
                    self.statement(&child);
                }
            }
        }
    }

    fn value_class(&self, ty: &str) -> bool {
        matches!(
            &self
                .body
                .file(self.db)
                .view(self.db)
                .config(self.db)
                .spec_channel,
            jux_base::SpecChannel::Experimental(_)
        ) && jux_hir::resolve_class(self.db, self.body.file(self.db), raw_type(ty)).is_some_and(
            |id| {
                jux_augment::class_members(self.db, id)
                    .modifiers
                    .split_whitespace()
                    .any(|m| m == "value")
            },
        )
    }

    fn constructor_prologue(&mut self, root: &SyntaxNode) {
        let statements: Vec<_> = root.children().collect();
        let Some(invocation) = statements
            .iter()
            .position(|n| n.kind() == SyntaxKind::ExplicitCtorInvocation)
        else {
            return;
        };
        let shape = jux_augment::class_members(self.db, self.class);
        let fields: std::collections::HashSet<_> = shape
            .fields
            .iter()
            .filter(|f| !f.modifiers.split_whitespace().any(|m| m == "static"))
            .map(|f| f.name.clone())
            .collect();
        let instance_methods: std::collections::HashSet<_> = shape
            .methods
            .iter()
            .filter(|m| !m.constructor && !m.modifiers.split_whitespace().any(|m| m == "static"))
            .map(|m| m.name.clone())
            .collect();
        for stmt in &statements[..invocation] {
            for node in stmt.descendants() {
                if node
                    .ancestors()
                    .take_while(|n| n != stmt)
                    .any(|n| n.kind() == SyntaxKind::ClassBody)
                    || matches!(node.kind(), SyntaxKind::ThisExpr | SyntaxKind::SuperExpr)
                        && node
                            .children()
                            .find(expression)
                            .is_some_and(|q| name(&q) != shape.name)
                {
                    continue;
                }
                if node.kind() == SyntaxKind::SuperExpr {
                    self.report(
                        "semantic/constructor-prologue",
                        "cannot use super before the constructor invocation",
                        &node,
                        Severity::Error,
                    );
                } else if node.kind() == SyntaxKind::ThisExpr {
                    let permitted = node
                        .parent()
                        .filter(|p| p.kind() == SyntaxKind::FieldAccessExpr)
                        .is_some_and(|field| {
                            let field_name = field
                                .child_tokens()
                                .filter(|t| t.kind() == SyntaxKind::Ident)
                                .last()
                                .map(|t| t.text().to_owned());
                            let direct_assignment = field
                                .parent()
                                .filter(|p| p.kind() == SyntaxKind::AssignExpr)
                                .and_then(|p| p.children().find(expression))
                                .is_some_and(|lhs| lhs == field);
                            direct_assignment
                                && field_name.is_some_and(|name| fields.contains(&name))
                        });
                    if !permitted {
                        self.report(
                            "semantic/constructor-prologue",
                            "cannot use this before the constructor invocation",
                            &node,
                            Severity::Error,
                        );
                    }
                } else if node.kind() == SyntaxKind::CallExpr
                    && let Some(callee) = node.children().find(expression)
                    && callee.kind() == SyntaxKind::NameExpr
                    && instance_methods.contains(&name(&callee))
                {
                    self.report(
                        "semantic/constructor-prologue",
                        "cannot invoke an instance method before the constructor invocation",
                        &node,
                        Severity::Error,
                    );
                }
            }
        }
    }

    fn local(&mut self, node: &SyntaxNode) {
        let ty = node
            .children()
            .find(type_node)
            .map_or_else(String::new, |n| name(&n));
        let modifiers = node
            .children()
            .find(|n| n.kind() == SyntaxKind::Modifiers)
            .map_or_else(String::new, |n| name(&n));
        for decl in node
            .children()
            .filter(|n| n.kind() == SyntaxKind::VarDeclarator)
        {
            let Some(token) = decl.child_tokens().find(|t| t.kind() == SyntaxKind::Ident) else {
                continue;
            };
            let var_name = token.text().to_owned();
            let dimensions = decl
                .children()
                .filter(|n| n.kind() == SyntaxKind::ArrayDim)
                .count();
            let ty = if dimensions == 0 {
                std::borrow::Cow::Borrowed(ty.as_str())
            } else {
                std::borrow::Cow::Owned(format!("{ty}{}", "[]".repeat(dimensions)))
            };
            let initializer = decl.children().find(expression);
            let (actual, initial_null) = initializer.as_ref().map_or_else(
                || (String::new(), Nullness::Unspecified),
                |e| self.target_expr(e, (ty != "var").then_some(ty.as_ref())),
            );
            let target = if ty == "var" {
                actual.clone()
            } else {
                ty.into_owned()
            };
            let nullable = modifiers.contains("Nullable") || modifiers.contains("CheckForNull");
            let nonnull = modifiers.contains("NonNull")
                || modifiers.contains("NotNull")
                || (self.null_marked && !nullable);
            if let Some(expr) = &initializer {
                self.assignment(&actual, initial_null, &target, nonnull, expr);
            }
            let is_resource = initializer
                .as_ref()
                .is_some_and(|e| e.kind() == SyntaxKind::NewExpr)
                && (is_resource_type(&target)
                    || type_context(self.db, self.body.file(self.db), Some(self.class))
                        .strict(&Ty::parse(&target), &Ty::parse("AutoCloseable")));
            let in_resource_spec = node
                .ancestors()
                .any(|a| a.kind() == SyntaxKind::ResourceSpec);
            let nullness = if nullable {
                Nullness::Nullable
            } else if nonnull {
                Nullness::NonNull
            } else {
                initial_null
            };
            let definitely_null = initializer
                .as_ref()
                .is_some_and(|expr| self.definitely_null(expr));
            self.vars.insert(
                var_name,
                Value {
                    ty: target,
                    nullness,
                    definitely_null,
                    explicit_nullable: nullable,
                    assigned: initializer.is_some(),
                    resource: is_resource,
                    closed: in_resource_spec,
                    escaped: false,
                    present: false,
                    range: decl.text_range(),
                },
            );
        }
    }

    fn if_statement(&mut self, node: &SyntaxNode) {
        let children: Vec<_> = node.children().collect();
        let Some(cond) = children.iter().find(|n| expression(n)) else {
            return;
        };
        self.expr(cond);
        let known = self.condition_value(cond);
        let initial = self.vars.clone();
        let branches: Vec<_> = children.iter().filter(|n| !expression(n)).collect();

        self.vars.clone_from(&initial);
        self.refine(cond, true);
        let then_outer = self.vars.clone();
        if let Some(then) = branches.first() {
            self.statement(then);
        }
        let then_vars = self.take_scoped(then_outer);

        self.vars.clone_from(&initial);
        self.refine(cond, false);
        let else_outer = self.vars.clone();
        if let Some(otherwise) = branches.get(1) {
            self.statement(otherwise);
        }
        let else_vars = self.take_scoped(else_outer);

        let then_terminates = branches.first().is_some_and(|n| terminates(n));
        let else_terminates = branches.get(1).is_some_and(|n| terminates(n));
        self.vars = match known {
            Some(true) => then_vars,
            Some(false) => else_vars,
            None if then_terminates && !else_terminates => else_vars,
            None if else_terminates && !then_terminates => then_vars,
            None => join_conditional_states(&initial, &then_vars, &else_vars),
        };
    }

    fn while_statement(&mut self, node: &SyntaxNode) {
        let children: Vec<_> = node.children().collect();
        let condition = children.iter().find(|n| expression(n));
        let body = children.iter().find(|n| !expression(n));
        let before = self.vars.clone();
        if let Some(condition) = condition {
            self.expr(condition);
            self.refine(condition, true);
        }
        let body_outer = self.vars.clone();
        if let Some(body) = body {
            self.statement(body);
            self.vars = self.take_scoped(body_outer);
        }
        let mut result = self.take_joined(before);
        if !loop_has_exiting_break(node)
            && let Some(condition) = condition
        {
            self.vars = result;
            self.refine(condition, false);
            result = std::mem::take(&mut self.vars);
        }
        self.vars = result;
    }

    fn for_statement(&mut self, node: &SyntaxNode) {
        let children: Vec<_> = node.children().collect();
        let before = self.vars.clone();
        if let Some(init) = children.iter().find(|n| n.kind() == SyntaxKind::ForInit) {
            self.statement(init);
        }
        let condition = children.iter().find(|n| expression(n));
        if let Some(condition) = condition {
            self.expr(condition);
            self.refine(condition, true);
        }
        let loop_outer = self.vars.clone();
        if let Some(body) = children.iter().find(|n| {
            !expression(n) && !matches!(n.kind(), SyntaxKind::ForInit | SyntaxKind::ForUpdate)
        }) {
            self.statement(body);
            self.vars = self.take_scoped(loop_outer);
        }
        if let Some(update) = children.iter().find(|n| n.kind() == SyntaxKind::ForUpdate) {
            let update_outer = self.vars.clone();
            self.statement(update);
            self.vars = self.take_scoped(update_outer);
        }
        let mut result = self.take_joined(before);
        if !loop_has_exiting_break(node)
            && let Some(condition) = condition
        {
            self.vars = result;
            self.refine(condition, false);
            result = std::mem::take(&mut self.vars);
        }
        self.vars = result;
    }

    fn do_while_statement(&mut self, node: &SyntaxNode) {
        let children: Vec<_> = node.children().collect();
        let condition = children.iter().find(|n| expression(n));
        let body = children.iter().find(|n| !expression(n));
        let before = self.vars.clone();
        if let Some(body) = body {
            self.statement(body);
            self.vars = self.take_scoped(before.clone());
        }
        if let Some(condition) = condition {
            self.expr(condition);
        }
        let mut result = self.take_joined(before);
        if !loop_has_exiting_break(node)
            && let Some(condition) = condition
        {
            self.vars = result;
            self.refine(condition, false);
            result = std::mem::take(&mut self.vars);
        }
        self.vars = result;
    }

    fn refine(&mut self, cond: &SyntaxNode, truth: bool) {
        if cond.kind() == SyntaxKind::ParenExpr {
            if let Some(inner) = cond.children().find(expression) {
                self.refine(&inner, truth);
            }
            return;
        }
        if cond.kind() == SyntaxKind::PrefixExpr
            && cond.child_tokens().any(|t| t.kind() == SyntaxKind::Bang)
        {
            if let Some(inner) = cond.children().find(expression) {
                self.refine(&inner, !truth);
            }
            return;
        }
        if cond.kind() == SyntaxKind::InstanceofExpr && truth {
            if let Some(operand) = cond.children().find(expression)
                && let Some(value) = self.vars.get_mut(&name(&operand))
            {
                value.nullness = Nullness::NonNull;
                value.definitely_null = false;
            }
            if let Some(pattern) = cond.children().find(|n| {
                matches!(
                    n.kind(),
                    SyntaxKind::TypePattern | SyntaxKind::RecordPattern
                )
            }) {
                patterns::bind_pattern(self, &pattern, "");
            }
            return;
        }
        if cond.kind() == SyntaxKind::BinaryExpr {
            let operands: Vec<_> = cond.children().filter(expression).collect();
            if let Some(operator) = cond
                .child_tokens()
                .find(|t| matches!(t.kind(), SyntaxKind::AmpAmp | SyntaxKind::PipePipe))
            {
                if (operator.kind() == SyntaxKind::AmpAmp && truth)
                    || (operator.kind() == SyntaxKind::PipePipe && !truth)
                {
                    // Flat boolean chains have an unbounded left spine just like arithmetic.
                    let mut work: Vec<_> = operands.into_iter().rev().collect();
                    while let Some(operand) = work.pop() {
                        if operand.kind() == SyntaxKind::BinaryExpr
                            && operand.child_tokens().any(|t| t.kind() == operator.kind())
                        {
                            let mut parts = operand.children().filter(expression);
                            let first = parts.next();
                            work.extend(parts.next());
                            work.extend(first);
                        } else {
                            self.refine(&operand, truth);
                        }
                    }
                }
                return;
            }
            let op = cond
                .child_tokens()
                .find(|t| matches!(t.kind(), SyntaxKind::EqEq | SyntaxKind::BangEq));
            if let (Some(op), [left, right]) = (op, operands.as_slice()) {
                let variable = if is_null_literal(right) {
                    Some(left)
                } else if is_null_literal(left) {
                    Some(right)
                } else {
                    None
                };
                if let Some(var) = variable.filter(|v| v.kind() == SyntaxKind::NameExpr)
                    && let Some(value) = self.vars.get_mut(&name(var))
                {
                    let nonnull = (op.kind() == SyntaxKind::BangEq) == truth;
                    value.nullness = if nonnull {
                        Nullness::NonNull
                    } else {
                        Nullness::Nullable
                    };
                    value.definitely_null = !nonnull;
                }
            }
        }
        if cond.kind() == SyntaxKind::CallExpr {
            let text = name(cond);
            for suffix in [".isPresent()", ".isEmpty()"] {
                if let Some(receiver) = text.strip_suffix(suffix)
                    && let Some(value) = self.vars.get_mut(receiver.trim())
                {
                    value.present = truth == (suffix == ".isPresent()");
                }
            }
        }
    }

    fn condition_value(&self, node: &SyntaxNode) -> Option<bool> {
        match node.kind() {
            SyntaxKind::ParenExpr => node
                .children()
                .find(expression)
                .and_then(|inner| self.condition_value(&inner)),
            SyntaxKind::PrefixExpr if node.child_tokens().any(|t| t.kind() == SyntaxKind::Bang) => {
                node.children()
                    .find(expression)
                    .and_then(|inner| self.condition_value(&inner))
                    .map(|value| !value)
            }
            SyntaxKind::BinaryExpr => {
                let operands: Vec<_> = node.children().filter(expression).collect();
                let [left, right] = operands.as_slice() else {
                    return None;
                };
                if let Some(operator) = node
                    .child_tokens()
                    .find(|t| matches!(t.kind(), SyntaxKind::AmpAmp | SyntaxKind::PipePipe))
                {
                    let left = self.condition_value(left);
                    let right = self.condition_value(right);
                    return match operator.kind() {
                        SyntaxKind::AmpAmp => match (left, right) {
                            (Some(false), _) | (_, Some(false)) => Some(false),
                            (Some(true), Some(true)) => Some(true),
                            _ => None,
                        },
                        SyntaxKind::PipePipe => match (left, right) {
                            (Some(true), _) | (_, Some(true)) => Some(true),
                            (Some(false), Some(false)) => Some(false),
                            _ => None,
                        },
                        _ => None,
                    };
                }
                let op = node
                    .child_tokens()
                    .find(|t| matches!(t.kind(), SyntaxKind::EqEq | SyntaxKind::BangEq))?;
                let subject = if is_null_literal(right) {
                    left
                } else if is_null_literal(left) {
                    right
                } else {
                    return None;
                };
                let (ty, nullness) = self
                    .result
                    .expr_types
                    .iter()
                    .rev()
                    .find(|(range, _, _)| *range == subject.text_range())
                    .map(|(_, ty, nullness)| (ty.as_str(), *nullness))?;
                self.null_comparison_result(op.kind(), subject, ty, nullness)
            }
            _ => None,
        }
    }

    fn narrow_field_constant(&self, from: &str, target: &str, node: &SyntaxNode) -> bool {
        if !narrowing_conversion(from, target) || node.kind() != SyntaxKind::NameExpr {
            return false;
        }
        let key = name(node);
        if let Some(value) = self.vars.get(&key) {
            let root = jux_hir::lower_body_hir(self.db, self.body);
            return root
                .root
                .descendants()
                .find(|n| n.kind() == SyntaxKind::VarDeclarator && n.text_range() == value.range)
                .filter(|decl| {
                    decl.parent().is_some_and(|p| {
                        p.children().any(|n| {
                            n.kind() == SyntaxKind::Modifiers
                                && n.child_tokens().any(|t| t.text() == "final")
                        })
                    })
                })
                .and_then(|decl| decl.children().find(expression))
                .is_some_and(|expr| constant_narrows(from, target, &expr));
        }
        let db = self.db;
        let Some(index) = jux_augment::class_members(db, self.class)
            .fields
            .iter()
            .find(|f| f.name == key && f.modifiers.split_whitespace().any(|m| m == "final"))
            .and_then(|f| f.body)
        else {
            return false;
        };
        let value = &jux_hir::lower_body_hir(db, BodyId::new(db, self.body.file(db), index)).root;
        constant_narrows(from, target, value)
    }
    fn assignment(
        &mut self,
        from: &str,
        nullness: Nullness,
        target: &str,
        nonnull: bool,
        node: &SyntaxNode,
    ) {
        if primitive(target) && relation::unbox(from).is_some() {
            self.dereference(nullness, node);
        } else if nonnull && nullness == Nullness::Nullable {
            self.report(
                "nullness/nullable-assignment",
                "nullable value assigned to a non-null target",
                node,
                Severity::Error,
            );
        }
        if !from.is_empty()
            && !target.is_empty()
            && !constant_narrows(from, target, node)
            && !self.narrow_field_constant(from, target, node)
            && !self
                .invocation_context()
                .is_assignable(&Ty::parse(from), &Ty::parse(target))
            && (from == "void"
                || self.pre_java8() && from.contains('<') && raw_type(from) == raw_type(target)
                || (matches!(from, "Object" | "java.lang.Object")
                    && scoped_class(
                        self.db,
                        self.body.file(self.db),
                        Some(self.class),
                        raw_type(target),
                    )
                    .is_some())
                || primitive(from)
                || primitive(target)
                || (known_final_type(&Ty::parse(from)) && known_final_type(&Ty::parse(target)))
                || (from.contains('.')
                    && !from.contains('<')
                    && !target.contains('<')
                    && binary_type(self.db, self.body.file(self.db), from).is_some()
                    && binary_type(self.db, self.body.file(self.db), target).is_some())
                || (jux_hir::resolve_class(self.db, self.body.file(self.db), raw_type(from))
                    .is_some()
                    && jux_hir::resolve_class(self.db, self.body.file(self.db), raw_type(target))
                        .is_some()))
        {
            self.report(
                "type/incompatible-assignment",
                format!("cannot assign {from} to {target}"),
                node,
                Severity::Error,
            );
        }
    }
    fn dereference(&mut self, nullness: Nullness, node: &SyntaxNode) {
        if nullness == Nullness::Nullable {
            self.report(
                "nullness/nullable-dereference",
                "dereference of a nullable value",
                node,
                if self.null_marked
                    || (node.kind() == SyntaxKind::NameExpr
                        && self
                            .vars
                            .get(&name(node))
                            .is_some_and(|v| v.explicit_nullable))
                {
                    Severity::Error
                } else {
                    Severity::Warning
                },
            );
        }
    }

    fn parenthesized(&mut self, node: &SyntaxNode) -> (String, Nullness) {
        let Some(inner) = node.children().find(expression) else {
            return (String::new(), Nullness::Unspecified);
        };
        let value = self.expr(&inner);
        if !matches!(
            inner.kind(),
            SyntaxKind::NameExpr | SyntaxKind::FieldAccessExpr
        ) {
            return value;
        }
        let key = name(&inner);
        let head = key.split('.').next().unwrap_or(&key);
        let file = self.body.file(self.db);
        if self.vars.contains_key(head)
            || jux_augment::class_members(self.db, self.class)
                .fields
                .iter()
                .any(|f| f.name == head)
        {
            return value;
        }
        let mut outer = node.parent();
        let mut qualified = key;
        loop {
            if scoped_class(self.db, file, Some(self.class), &qualified).is_some()
                || binary_type(self.db, file, &qualified).is_some()
                || is_value_reference(&qualified)
            {
                self.report(
                    "type/parenthesized-name",
                    "a type or package is not a value",
                    node,
                    Severity::Error,
                );
                break;
            }
            let Some(next) = outer.filter(|n| n.kind() == SyntaxKind::FieldAccessExpr) else {
                break;
            };
            let Some(t) = next.last_token() else {
                break;
            };
            qualified.push('.');
            qualified.push_str(t.text());
            outer = next.parent();
        }
        value
    }
    fn unresolved_expression_name(&mut self, node: &SyntaxNode, key: &str) {
        let db = self.db;
        let file = self.body.file(db);
        if !file.view(db).config(db).complete
            || !node.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    SyntaxKind::ArgList | SyntaxKind::FieldAccessExpr | SyntaxKind::AssignExpr
                )
            })
        {
            return;
        }
        // A local enters scope at its own declarator, before its initializer
        // has completed. Definite assignment is checked by the CFG.
        if node.ancestors().any(|n| match n.kind() {
            SyntaxKind::VarDeclarator => n
                .child_tokens()
                .find(|t| t.kind() == SyntaxKind::Ident)
                .is_some_and(|t| t.text() == key),
            SyntaxKind::YieldStmt => {
                file.view(db).config(db).source_level.feature() < 14
                    && !n.ancestors().any(|p| p.kind() == SyntaxKind::SwitchExpr)
            }
            _ => false,
        }) {
            return;
        }
        let shape = jux_db::file_decl_shape(db, file);
        if shape
            .imports
            .iter()
            .any(|i| i.is_static && (i.wildcard || i.path.rsplit('.').next() == Some(key)))
            || node.ancestors().any(|n| {
                matches!(
                    n.kind(),
                    SyntaxKind::LambdaExpr
                        | SyntaxKind::ClassBody
                        | SyntaxKind::SwitchBlock
                        | SyntaxKind::CatchClause
                )
            })
        {
            return;
        }
        if let Some(parent) = node
            .parent()
            .filter(|p| p.kind() == SyntaxKind::FieldAccessExpr)
            && (parent
                .parent()
                .is_some_and(|p| p.kind() == SyntaxKind::FieldAccessExpr)
                || binary_type(db, file, &name(&parent)).is_some()
                || scoped_class(db, file, Some(self.class), &name(&parent)).is_some())
        {
            return;
        }
        let class = jux_augment::class_members(db, self.class);
        if class.parent.is_some()
            || !class.extends.is_empty()
            || !class.implements.is_empty()
            || class
                .type_params
                .iter()
                .any(|s| members::param_name(s) == key)
            || class
                .methods
                .iter()
                .any(|m| m.type_params.iter().any(|s| members::param_name(s) == key))
            || class.fields.iter().any(|f| f.name == key)
        {
            return;
        }
        self.report(
            "type/unresolved-variable",
            format!("cannot resolve variable {key}"),
            node,
            Severity::Error,
        );
    }
    fn expression_name(&mut self, node: &SyntaxNode) -> (String, Nullness) {
        let key = name(node);
        let db = self.db;
        let file = self.body.file(db);
        if let Some(v) = self.vars.get(&key) {
            (v.ty.clone(), v.nullness)
        } else if let Some(value) = self.field(node, None, &key) {
            value
        } else if let Some(value) = self.enum_constant_name(node, &key) {
            value
        } else if let Some(class) = scoped_class(db, file, Some(self.class), &key) {
            self.result
                .resolved_symbols
                .push((node.text_range(), Symbol::Class(class)));
            (key, Nullness::NonNull)
        } else if let Some((fqn, _)) = binary_type(db, file, &key) {
            self.result.resolved_symbols.push((
                node.text_range(),
                Symbol::Bytecode(BytecodeId::new(db, file.view(db), fqn, None::<String>)),
            ));
            (key, Nullness::NonNull)
        } else {
            self.unresolved_expression_name(node, &key);
            (String::new(), Nullness::Unspecified)
        }
    }
    fn enum_constant_name(&mut self, node: &SyntaxNode, key: &str) -> Option<(String, Nullness)> {
        let db = self.db;
        let file = self.body.file(db);
        let mut current = Some(self.class);
        while let Some(class) = current {
            let shape = jux_augment::class_members(db, class);
            if let Some(index) = shape.enum_constants.iter().position(|name| name == key) {
                let ordinal = u32::try_from(index).expect("enum constant ordinal fits u32");
                self.result.resolved_symbols.push((
                    node.text_range(),
                    Symbol::EnumConstant(EnumConstantId::new(db, class, ordinal)),
                ));
                return Some((shape.name.clone(), Nullness::NonNull));
            }
            current = shape.parent.map(|parent| ClassId::new(db, file, parent));
        }
        let shape = jux_db::file_decl_shape(db, file);
        for import in shape.imports.iter().filter(|import| import.is_static) {
            let owner = if import.wildcard {
                import.path.clone()
            } else if import.path.rsplit('.').next() == Some(key) {
                let (owner, _) = import.path.rsplit_once('.')?;
                owner.to_owned()
            } else {
                continue;
            };
            if let Some(class) = jux_hir::resolve_class(db, file, &owner) {
                let enum_shape = jux_augment::class_members(db, class);
                if let Some(index) = enum_shape
                    .enum_constants
                    .iter()
                    .position(|name| name == key)
                {
                    let ordinal = u32::try_from(index).expect("enum constant ordinal fits u32");
                    self.result.resolved_symbols.push((
                        node.text_range(),
                        Symbol::EnumConstant(EnumConstantId::new(db, class, ordinal)),
                    ));
                    return Some((enum_shape.name.clone(), Nullness::NonNull));
                }
            } else if let Some((fqn, enum_shape)) = binary_type(db, file, &owner)
                && enum_shape.enum_constants.iter().any(|name| name == key)
            {
                self.result.resolved_symbols.push((
                    node.text_range(),
                    Symbol::Bytecode(BytecodeId::new(
                        db,
                        file.view(db),
                        fqn.clone(),
                        Some(key.to_owned()),
                    )),
                ));
                return Some((fqn, Nullness::NonNull));
            }
        }
        None
    }
    fn assign_expression(&mut self, node: &SyntaxNode) -> (String, Nullness) {
        let children: Vec<_> = node.children().filter(expression).collect();
        if let [lhs, rhs] = children.as_slice() {
            // Evaluate the receiver/index before the RHS. A field or array
            // element supplies a target type for poly expressions, too.
            let expected = if lhs.kind() == SyntaxKind::NameExpr {
                self.vars.get(&name(lhs)).map(|v| v.ty.clone())
            } else {
                let ty = self.expr(lhs).0;
                (!ty.is_empty()).then_some(ty)
            };
            let (actual, n) = self.target_expr(rhs, expected.as_deref());

            if lhs.kind() == SyntaxKind::ClassLiteralExpr {
                self.report(
                    "type/invalid-assignment-target",
                    "cannot assign to a class literal",
                    lhs,
                    Severity::Error,
                );
            }
            if node.child_tokens().any(|t| t.kind() == SyntaxKind::PlusEq)
                && (actual == "void"
                    || actual == "null"
                        && self.vars.get(&name(lhs)).is_some_and(|v| {
                            matches!(v.ty.as_str(), "Object" | "java.lang.Object")
                        }))
            {
                self.report(
                    "type/invalid-operands",
                    "invalid compound addition",
                    node,
                    Severity::Error,
                );
            }
            if lhs.kind() == SyntaxKind::NameExpr {
                let key = name(lhs);
                let plain = node.child_tokens().any(|t| t.kind() == SyntaxKind::Eq);
                if !node.child_tokens().any(|t| t.kind() == SyntaxKind::Eq) {
                    self.expr(lhs);
                } else if !self.vars.contains_key(&key) {
                    self.unresolved_expression_name(lhs, &key);
                }
                if let Some(var) = self.vars.get(&key) {
                    let target = var.ty.clone();
                    if node.child_tokens().any(|t| t.kind() == SyntaxKind::Eq) {
                        self.assignment(&actual, n, &target, false, rhs);
                    }
                }
                let definitely_null = plain && self.definitely_null(rhs);
                if let Some(var) = self.vars.get_mut(&key) {
                    var.assigned = true;
                    var.nullness = n;
                    var.definitely_null = definitely_null;
                }
            } else {
                let element = expected.as_deref().unwrap_or_default();
                if lhs.kind() == SyntaxKind::ArrayAccessExpr
                    && element.starts_with('?')
                    && !actual.is_empty()
                    && actual != "null"
                    && !self
                        .invocation_context()
                        .is_assignable(&Ty::parse(&actual), &Ty::parse(element))
                {
                    self.report(
                        "type/incompatible-capture",
                        format!(
                            "cannot store {actual} in an array with captured component {element}"
                        ),
                        rhs,
                        Severity::Error,
                    );
                }
            }
            (actual, n)
        } else {
            (String::new(), Nullness::Unspecified)
        }
    }
    fn expr(&mut self, node: &SyntaxNode) -> (String, Nullness) {
        let value = match node.kind() {
            SyntaxKind::ParenExpr => self.parenthesized(node),
            SyntaxKind::LiteralExpr => literal(node),
            SyntaxKind::NameExpr => self.expression_name(node),
            SyntaxKind::NewExpr => self.construct(node, None),
            SyntaxKind::NewArrayExpr => self.new_array(node),
            SyntaxKind::ThisExpr | SyntaxKind::SuperExpr => self.qualified_self(node),
            SyntaxKind::ClassLiteralExpr => {
                let class = node
                    .children()
                    .next()
                    .map_or_else(String::new, |child| name(&child));
                (format!("Class<{class}>"), Nullness::NonNull)
            }
            SyntaxKind::CallExpr => self.call(node, None),
            SyntaxKind::LambdaExpr | SyntaxKind::MethodRefExpr => {
                (String::new(), Nullness::NonNull)
            }
            SyntaxKind::SwitchExpr => self.switch(node),
            SyntaxKind::FieldAccessExpr => self.field_access(node),
            SyntaxKind::ArrayAccessExpr => self.array_access(node),
            SyntaxKind::AssignExpr => self.assign_expression(node),
            SyntaxKind::PrefixExpr | SyntaxKind::PostfixExpr => self.unary(node),
            SyntaxKind::BinaryExpr => self.binary(node),
            SyntaxKind::InstanceofExpr => {
                if let Some(value) = node.children().find(expression) {
                    self.expr(&value);
                }
                ("boolean".to_owned(), Nullness::NonNull)
            }
            SyntaxKind::CastExpr => self.cast(node),
            SyntaxKind::TernaryExpr => self.conditional(node, None),
            _ => {
                let mut result = (String::new(), Nullness::Unspecified);
                for child in node.children().filter(expression) {
                    result = self.expr(&child);
                }
                result
            }
        };
        self.record_type(node, value)
    }

    fn record_type(&mut self, node: &SyntaxNode, value: (String, Nullness)) -> (String, Nullness) {
        let type_id = self.result.types.parse(&value.0, value.1);
        self.result.expr_type_ids.push((node.text_range(), type_id));
        self.result
            .expr_types
            .push((node.text_range(), value.0.clone(), value.1));
        value
    }

    fn target_expr(&mut self, node: &SyntaxNode, target: Option<&str>) -> (String, Nullness) {
        if node.kind() == SyntaxKind::ParenExpr
            && let Some(inner) = node.children().find(expression)
            && !matches!(
                inner.kind(),
                SyntaxKind::NameExpr | SyntaxKind::FieldAccessExpr
            )
        {
            let value = self.target_expr(&inner, target);
            return self.record_type(node, value);
        }
        if node.kind() == SyntaxKind::ArrayInit {
            match target {
                Some(array) if array.ends_with("[]") => {
                    self.array_initializer(node, array);
                    return self.record_type(node, (array.into(), Nullness::NonNull));
                }
                Some(array) => {
                    self.report(
                        "type/incompatible-assignment",
                        format!("illegal initializer for {array}"),
                        node,
                        Severity::Error,
                    );
                    for child in node.children().filter(expression) {
                        self.expr(&child);
                    }
                    return self.record_type(node, (array.into(), Nullness::NonNull));
                }
                None => {
                    self.report(
                        "type/missing-target",
                        "an array initializer requires a target type",
                        node,
                        Severity::Error,
                    );
                    for child in node.children().filter(expression) {
                        self.expr(&child);
                    }
                    return self.record_type(node, (String::new(), Nullness::Unspecified));
                }
            }
        }
        if node.kind() == SyntaxKind::NewExpr {
            let value = self.construct(node, target);
            return self.record_type(node, value);
        }
        if node.kind() == SyntaxKind::CallExpr {
            let value = self.call(node, target);
            return self.record_type(node, value);
        }
        if node.kind() == SyntaxKind::TernaryExpr {
            let value = self.conditional(node, target);
            return self.record_type(node, value);
        }
        if let Some(target) = target {
            match node.kind() {
                SyntaxKind::MethodRefExpr => self.check_reference(node, &Ty::parse(target)),
                SyntaxKind::LambdaExpr => self.check_lambda(node, &Ty::parse(target)),
                _ => {}
            }
        }
        self.expr(node)
    }

    fn pre_java8(&self) -> bool {
        self.source_level < jux_base::ReleaseTarget::JAVA_8
    }

    fn conditional(&mut self, node: &SyntaxNode, target: Option<&str>) -> (String, Nullness) {
        let mut operands = node.children().filter(expression);
        let (Some(test), Some(yes), Some(no)) = (operands.next(), operands.next(), operands.next())
        else {
            return (String::new(), Nullness::Unspecified);
        };
        // An invocation argument is a poly expression. Its target is supplied
        // after overload selection, not during the first pass over the arms.
        let invocation = node
            .ancestors()
            .skip(1)
            .find(|parent| {
                !matches!(
                    parent.kind(),
                    SyntaxKind::ParenExpr | SyntaxKind::TernaryExpr
                )
            })
            .is_some_and(|parent| parent.kind() == SyntaxKind::ArgList);
        if target.is_none() && !invocation {
            for branch in [&yes, &no] {
                if matches!(
                    branch.kind(),
                    SyntaxKind::LambdaExpr | SyntaxKind::MethodRefExpr
                ) {
                    self.report(
                        "type/missing-target",
                        "a functional expression requires a target type",
                        branch,
                        Severity::Error,
                    );
                }
            }
        }
        self.expr(&test);
        let initial = self.vars.clone();
        self.refine(&test, true);
        // Before Java 8 a conditional expression was standalone: neither
        // operand can use the target of the surrounding assignment.
        let target = target.filter(|_| !self.pre_java8());
        let (left, ln) = self.target_expr(&yes, target);
        let true_vars = std::mem::replace(&mut self.vars, initial);
        self.refine(&test, false);
        let (right, rn) = self.target_expr(&no, target);
        for (key, value) in &mut self.vars {
            if let Some(other) = true_vars.get(key) {
                value.join(other);
            }
        }
        let cx = type_context(self.db, self.body.file(self.db), Some(self.class));
        let ty = if left.is_empty() || right.is_empty() {
            String::new()
        } else if left != right
            && let Some(number) = expressions::numeric_promotion(&left, &right)
        {
            number.to_owned()
        } else if cx.strict(&Ty::parse(&left), &Ty::parse(&right)) {
            right
        } else if cx.strict(&Ty::parse(&right), &Ty::parse(&left)) {
            left
        } else if self.pre_java8() {
            crate::infer_jls18::lub(
                &Ty::parse(&left),
                &Ty::parse(&right),
                &self.invocation_context(),
            )
            .to_string()
        } else {
            String::new()
        };
        (ty, join_null(ln, rn))
    }

    fn binary(&mut self, node: &SyntaxNode) -> (String, Nullness) {
        // Pratt parsing leaves the left spine of a flat chain unbounded. Walk it
        // via parent links, preserving Java's evaluation order without recursion.
        let mut left = node.clone();
        let mut depth = 0;
        while left.kind() == SyntaxKind::BinaryExpr {
            let Some(child) = left.children().find(expression) else {
                return (String::new(), Nullness::Unspecified);
            };
            left = child;
            depth += 1;
        }
        let mut value = self.expr(&left);
        while depth > 0 {
            let parent = left.parent().expect("left spine has a binary parent");
            if let Some(right) = parent.children().filter(expression).nth(1) {
                value = self.combine(&parent, &left, value, &right);
            }
            depth -= 1;
            if depth > 0 {
                value = self.record_type(&parent, value);
            }
            left = parent;
        }
        value
    }

    fn combine(
        &mut self,
        node: &SyntaxNode,
        left: &SyntaxNode,
        (lt, ln): (String, Nullness),
        right: &SyntaxNode,
    ) -> (String, Nullness) {
        let short = node
            .child_tokens()
            .find(|t| matches!(t.kind(), SyntaxKind::AmpAmp | SyntaxKind::PipePipe));
        let (rt, rn) = if let Some(operator) = short {
            let initial = self.vars.clone();
            self.refine(left, operator.kind() == SyntaxKind::AmpAmp);
            let result = self.expr(right);
            for (key, value) in &mut self.vars {
                if let Some(before) = initial.get(key) {
                    value.join(before);
                }
            }
            result
        } else {
            self.expr(right)
        };
        let op = node
            .child_tokens()
            .find(|t| matches!(t.kind(), SyntaxKind::EqEq | SyntaxKind::BangEq));
        if let Some(op) = op {
            let subject = if is_null_literal(right) {
                Some((left, lt.as_str(), ln))
            } else if is_null_literal(left) {
                Some((right, rt.as_str(), rn))
            } else {
                None
            };
            let comparison = subject.and_then(|(subject, ty, nullness)| {
                self.null_comparison_result(op.kind(), subject, ty, nullness)
            });
            if let Some(holds) = comparison {
                self.report(
                    "nullness/redundant-null-check",
                    if holds {
                        "comparison with null is always true"
                    } else {
                        "comparison with null is always false"
                    },
                    node,
                    Severity::Warning,
                );
            } else if is_value_reference(&lt)
                && is_value_reference(&rt)
                && !is_null_literal(left)
                && !is_null_literal(right)
            {
                let not = op.kind() == SyntaxKind::BangEq;
                let replacement = format!(
                    "{}{}.equals({})",
                    if not { "!" } else { "" },
                    name(left),
                    name(right)
                );
                self.result.diagnostics.push(BodyDiagnostic {
                    code: "suspicious/reference-equality",
                    message: "reference equality compares identity, not value".into(),
                    range: node.text_range(),
                    severity: Severity::Warning,
                    replacement: Some(replacement),
                });
            }
            return ("boolean".into(), Nullness::NonNull);
        }
        self.promoted(node, left, (lt, ln), right, (rt, rn))
    }

    fn definitely_null(&self, node: &SyntaxNode) -> bool {
        match node.kind() {
            SyntaxKind::LiteralExpr => is_null_literal(node),
            SyntaxKind::ParenExpr => node
                .children()
                .find(expression)
                .is_some_and(|inner| self.definitely_null(&inner)),
            SyntaxKind::NameExpr => self
                .vars
                .get(&name(node))
                .is_some_and(|value| value.definitely_null),
            SyntaxKind::CastExpr => node
                .children()
                .find(expression)
                .is_some_and(|inner| self.definitely_null(&inner)),
            SyntaxKind::AssignExpr => {
                let mut operands = node.children().filter(expression);
                operands.next().is_some_and(|lhs| {
                    lhs.kind() == SyntaxKind::NameExpr
                        && self
                            .vars
                            .get(&name(&lhs))
                            .is_some_and(|value| value.definitely_null)
                })
            }
            SyntaxKind::TernaryExpr => {
                let mut operands = node.children().filter(expression);
                let (Some(_test), Some(yes), Some(no)) =
                    (operands.next(), operands.next(), operands.next())
                else {
                    return false;
                };
                self.definitely_null(&yes) && self.definitely_null(&no)
            }
            _ => false,
        }
    }

    fn null_comparison_result(
        &self,
        op: SyntaxKind,
        subject: &SyntaxNode,
        ty: &str,
        nullness: Nullness,
    ) -> Option<bool> {
        if !null_comparison_type(ty) {
            return None;
        }
        let is_null = if self.definitely_null(subject) {
            true
        } else if nullness == Nullness::NonNull {
            false
        } else {
            return None;
        };
        Some((op == SyntaxKind::EqEq) == is_null)
    }

    fn call(&mut self, node: &SyntaxNode, target: Option<&str>) -> (String, Nullness) {
        let callee = node.children().find(expression);
        if node.child_tokens().any(|t| t.kind() == SyntaxKind::SuperKw)
            || callee
                .as_ref()
                .is_some_and(|callee| callee.kind() == SyntaxKind::SuperExpr)
        {
            if let Some(qualifier) = callee.and_then(|callee| callee.children().find(expression)) {
                let (ty, _) = self.expr(&qualifier);
                if ty == "null" || primitive(&ty) || ty.ends_with("[]") {
                    self.report(
                        "type/invalid-enclosing-instance",
                        "a superclass constructor requires an enclosing instance",
                        &qualifier,
                        Severity::Error,
                    );
                }
            }
            self.constructor_invocation(node);
            return (String::new(), Nullness::NonNull);
        }
        let children: Vec<_> = node.children().collect();
        let Some(callee) = children.iter().find(|c| expression(c)) else {
            return (String::new(), Nullness::Unspecified);
        };
        let (method_name, receiver) =
            if let Some(id) = node.child_tokens().find(|t| t.kind() == SyntaxKind::Ident) {
                (id.text().to_owned(), Some(callee.clone()))
            } else if callee.kind() == SyntaxKind::FieldAccessExpr {
                let method_name = callee
                    .child_tokens()
                    .filter(|t| t.kind() == SyntaxKind::Ident)
                    .last()
                    .map_or_else(String::new, |t| t.text().to_owned());
                (method_name, callee.children().find(expression))
            } else {
                (name(callee), None)
            };
        let mut receiver_ty = String::new();
        if let Some(receiver) = &receiver {
            let (ty, n) = self.expr(receiver);
            self.dereference(n, receiver);
            receiver_ty = ty;
            if receiver_ty.contains('&')
                && let Some(actual) = receiver_ty.split('&').find(|p| {
                    members::Owner::lookup(
                        self.db,
                        self.body.file(self.db),
                        Some(self.class),
                        &Ty::parse(p),
                    )
                    .is_some_and(|o| o.shape().methods.iter().any(|m| m.name == method_name))
                })
            {
                receiver_ty = actual.to_owned();
            }
            if receiver.kind() == SyntaxKind::NameExpr
                && method_name == "close"
                && let Some(value) = self.vars.get_mut(&name(receiver))
            {
                value.closed = true;
            }
        }
        let args: Vec<_> = children
            .iter()
            .find(|c| c.kind() == SyntaxKind::ArgList)
            .map_or_else(Vec::new, |a| a.children().filter(expression).collect());
        if let Some(bound) = self.method_receiver_bound(&receiver_ty, &method_name) {
            receiver_ty = bound;
        }
        let actual = self.argument_types(&args);
        let discarded = node
            .parent()
            .is_some_and(|p| p.kind() == SyntaxKind::ExprStmt);
        let site = CallSite {
            target,
            node,
            args: &args,
            actual: &actual,
            method_name: &method_name,
            receiver_ty: &receiver_ty,
            discarded,
        };
        self.call_lints(&site, receiver.as_ref());
        self.invoke(&site, receiver.as_ref())
    }

    fn call_lints(&mut self, site: &CallSite<'_>, receiver: Option<&SyntaxNode>) {
        let CallSite {
            node,
            args,
            actual,
            method_name,
            receiver_ty,
            discarded,
            ..
        } = *site;
        if let (Ty::Named(container, parameters), Some(argument)) =
            (Ty::parse(receiver_ty), actual.first())
        {
            let element = match (
                container.rsplit('.').next().unwrap_or(&container),
                method_name,
            ) {
                (
                    "Collection" | "List" | "Set" | "ArrayList" | "HashSet",
                    "contains" | "remove" | "indexOf" | "lastIndexOf",
                ) => parameters.first(),
                ("Map" | "HashMap" | "TreeMap", "get" | "containsKey" | "remove") => {
                    parameters.first()
                }
                ("Map" | "HashMap" | "TreeMap", "containsValue") => parameters.get(1),
                _ => None,
            };
            if let Some(element) = element
                && known_final_type(element)
                && known_final_type(argument)
                && !type_context(self.db, self.body.file(self.db), Some(self.class))
                    .is_assignable(argument, element)
                && !type_context(self.db, self.body.file(self.db), Some(self.class))
                    .is_assignable(element, argument)
            {
                self.report(
                    "correctness/incompatible-collection-arg",
                    "argument type is incompatible with the collection element type",
                    &args[0],
                    Severity::Warning,
                );
            }
        }
        if discarded && is_pure_call(receiver_ty, method_name) {
            self.report(
                "correctness/ignored-return-value",
                "return value of a pure operation is ignored",
                node,
                Severity::Warning,
            );
        }
        if method_name == "identityHashCode"
            && receiver.is_some_and(|r| name(r) == "System" || name(r) == "java.lang.System")
            && let Some(arg) = args.first()
            && self
                .result
                .expr_types
                .iter()
                .rev()
                .find(|(r, _, _)| *r == arg.text_range())
                .is_some_and(|(_, ty, _)| self.value_class(ty))
        {
            self.report(
                "valhalla/identity-sensitive-value-class",
                "identity-sensitive operation on a value class",
                arg,
                Severity::Error,
            );
        }
        if args.is_empty()
            && let Some(expected) = optional_access_type(method_name)
            && let Some(owner) = members::Owner::lookup(
                self.db,
                self.body.file(self.db),
                Some(self.class),
                &Ty::parse(receiver_ty),
            )
            && owner.is_binary_named(expected)
            && owner
                .shape()
                .methods
                .iter()
                .any(|method| method.name == method_name && method.params.is_empty())
        {
            self.check_optional_presence(site, receiver, expected);
        }
    }

    fn check_optional_presence(
        &mut self,
        site: &CallSite<'_>,
        receiver: Option<&SyntaxNode>,
        expected: &str,
    ) {
        let Some(receiver) = receiver else {
            return;
        };
        let mut receiver = SyntaxNode::clone(receiver);
        while receiver.kind() == SyntaxKind::ParenExpr {
            let Some(inner) = receiver.children().find(expression) else {
                return;
            };
            receiver = inner;
        }
        if receiver.kind() == SyntaxKind::NameExpr {
            if self
                .vars
                .get(&name(&receiver))
                .is_some_and(|value| !value.present)
            {
                self.report(
                    "correctness/optional-get-without-is-present",
                    "optional value is read without a presence check",
                    site.node,
                    Severity::Warning,
                );
            }
            return;
        }
        if !self.direct_optional_of(&receiver, expected) {
            self.report(
                "correctness/optional-get-without-is-present",
                "optional value is read without a presence check",
                site.node,
                Severity::Warning,
            );
        }
    }

    fn direct_optional_of(&self, receiver: &SyntaxNode, expected: &str) -> bool {
        receiver.kind() == SyntaxKind::CallExpr
            && self
                .result
                .resolved_symbols
                .iter()
                .rev()
                .find(|(range, _)| *range == receiver.text_range())
                .is_some_and(|(_, symbol)| match symbol {
                    Symbol::Bytecode(id) => {
                        id.class_name(self.db) == expected
                            && id
                                .signature(self.db)
                                .as_deref()
                                .is_some_and(|signature| signature.starts_with("of("))
                    }
                    _ => false,
                })
    }

    fn selected(
        &mut self,
        site: &CallSite<'_>,
        method: &jux_stub::MethodDeclShape,
        marked: bool,
        varargs: bool,
    ) {
        let CallSite {
            node,
            method_name,
            receiver_ty,
            args,
            discarded,
            ..
        } = *site;

        for (index, arg) in args.iter().enumerate() {
            let param = if varargs && index >= method.params.len().saturating_sub(1) {
                method.params.last()
            } else {
                method.params.get(index)
            };
            let Some(param) = param else {
                continue;
            };
            let n = self
                .result
                .expr_types
                .iter()
                .rev()
                .find(|(range, _, _)| *range == arg.text_range())
                .map_or(Nullness::Unspecified, |(_, _, n)| *n);
            if (annotation_nonnull(&param.annotations)
                || (marked && !annotation_nullable(&param.annotations)))
                && n == Nullness::Nullable
            {
                self.report(
                    "nullness/nullable-assignment",
                    "nullable argument passed to a non-null parameter",
                    arg,
                    Severity::Error,
                );
            }
        }
        if discarded
            && !is_pure_call(receiver_ty, method_name)
            && method
                .annotations
                .iter()
                .any(|a| a.contains("CheckReturnValue"))
        {
            self.report(
                "correctness/ignored-return-value",
                "return value must be used",
                node,
                Severity::Warning,
            );
        }
    }
}

struct CallSite<'a> {
    target: Option<&'a str>,
    node: &'a SyntaxNode,
    args: &'a [SyntaxNode],
    actual: &'a [Ty],
    method_name: &'a str,
    receiver_ty: &'a str,
    discarded: bool,
}

impl CallSite<'_> {
    fn arguments(&self) -> Vec<overload::Argument> {
        let Self { args, actual, .. } = *self;
        let arguments: Vec<_> = args
            .iter()
            .zip(actual)
            .map(|(arg, ty)| match arg.kind() {
                SyntaxKind::LambdaExpr => overload::Argument::Lambda {
                    arity: lambda_arity(arg),
                    returns_value: !arg.descendants().any(|n| n.kind() == SyntaxKind::Block)
                        || arg.descendants().any(|n| {
                            n.kind() == SyntaxKind::ReturnStmt
                                && n.children().any(|c| expression(&c))
                        }),
                },
                SyntaxKind::MethodRefExpr => overload::Argument::MethodReference,
                _ => overload::Argument::Typed(ty.clone()),
            })
            .collect();

        arguments
    }
}

fn literal(node: &SyntaxNode) -> (String, Nullness) {
    let Some(token) = node.first_token() else {
        return (String::new(), Nullness::Unspecified);
    };
    let ty = match token.kind() {
        SyntaxKind::NullKw => return ("null".into(), Nullness::Nullable),
        SyntaxKind::TrueKw | SyntaxKind::FalseKw => "boolean",
        SyntaxKind::StringLiteral | SyntaxKind::TextBlockLiteral => "String",
        SyntaxKind::CharLiteral => "char",
        SyntaxKind::FloatLiteral if token.text().ends_with(['f', 'F']) => "float",
        SyntaxKind::FloatLiteral => "double",
        SyntaxKind::IntLiteral if token.text().ends_with(['l', 'L']) => "long",
        SyntaxKind::IntLiteral => "int",
        _ => "",
    };
    (ty.into(), Nullness::NonNull)
}

fn join_conditional_states(
    initial: &HashMap<String, Value>,
    then_vars: &HashMap<String, Value>,
    else_vars: &HashMap<String, Value>,
) -> HashMap<String, Value> {
    let mut joined = HashMap::new();
    for (key, left) in then_vars {
        let Some(right) = else_vars.get(key) else {
            continue;
        };
        if left.range == right.range {
            let mut value = left.clone();
            value.join(right);
            joined.insert(key.clone(), value);
        } else if let Some(outer) = initial.get(key) {
            // One branch shadows an enclosing binding; the enclosing binding
            // remains in scope because the other branch keeps it visible.
            let survivor = if left.range == outer.range {
                left
            } else if right.range == outer.range {
                right
            } else {
                outer
            };
            joined.insert(key.clone(), survivor.clone());
        }
    }
    for (key, outer) in initial {
        joined.entry(key.clone()).or_insert_with(|| outer.clone());
    }
    joined
}

fn loop_has_exiting_break(loop_node: &SyntaxNode) -> bool {
    let mut labels = Vec::new();
    let mut current = loop_node.clone();
    while let Some(parent) = current
        .parent()
        .filter(|parent| parent.kind() == SyntaxKind::LabeledStmt)
    {
        if let Some(token) = parent
            .child_tokens()
            .find(|token| token.kind() == SyntaxKind::Ident)
        {
            labels.push(token.text().to_owned());
        }
        current = parent;
    }
    loop_node
        .descendants()
        .filter(|node| node.kind() == SyntaxKind::BreakStmt)
        .any(|brk| {
            if let Some(target) = brk.child_tokens().find(|t| t.kind() == SyntaxKind::Ident) {
                return labels.iter().any(|label| label == target.text());
            }
            brk.ancestors()
                .skip(1)
                .find(|node| {
                    matches!(
                        node.kind(),
                        SyntaxKind::WhileStmt
                            | SyntaxKind::ForStmt
                            | SyntaxKind::EnhancedForStmt
                            | SyntaxKind::DoWhileStmt
                            | SyntaxKind::SwitchStmt
                            | SyntaxKind::SwitchExpr
                    )
                })
                .is_some_and(|target| target == *loop_node)
        })
}

fn terminates(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::ReturnStmt
        | SyntaxKind::ThrowStmt
        | SyntaxKind::BreakStmt
        | SyntaxKind::ContinueStmt => true,
        SyntaxKind::Block => node.children().last().is_some_and(|n| terminates(&n)),
        SyntaxKind::IfStmt => {
            let branches: Vec<_> = node.children().filter(|n| !expression(n)).collect();
            branches.len() == 2 && branches.iter().all(terminates)
        }
        _ => false,
    }
}

// JLS 5.2 permits narrowing a representable integral constant before boxing.
fn narrowing_conversion(from: &str, target: &str) -> bool {
    matches!(from, "byte" | "short" | "char" | "int")
        && matches!(
            relation::unbox(target).unwrap_or(target),
            "byte" | "short" | "char"
        )
}
fn constant_narrows(from: &str, target: &str, node: &SyntaxNode) -> bool {
    if !narrowing_conversion(from, target) {
        return false;
    }
    let Some(value) = cfg::int_constant(node) else {
        return false;
    };
    match relation::unbox(target).unwrap_or(target) {
        "byte" => i8::try_from(value).is_ok(),
        "short" => i16::try_from(value).is_ok(),
        "char" => u16::try_from(value).is_ok(),
        _ => false,
    }
}

fn raw_type(ty: &str) -> &str {
    ty.split('<')
        .next()
        .unwrap_or(ty)
        .trim()
        .trim_end_matches("[]")
}

fn inherited_member_type(
    db: &dyn SourceDatabase,
    view: jux_db::CompilationViewInput,
    base: &str,
    shape: &jux_stub::TypeDeclShape,
    member: &str,
) -> Option<(String, std::sync::Arc<jux_stub::TypeDeclShape>)> {
    let member = member.replace('.', "$");
    let direct = |name: &str| {
        let candidate = format!("{name}${member}");
        jux_hir::bytecode_class_data(db, view, &candidate).map(|ty| (candidate, ty))
    };
    if let Some(found) = direct(base) {
        return Some(found);
    }
    let mut visited = std::collections::HashSet::new();
    let mut parents: Vec<_> = shape
        .extends
        .iter()
        .chain(&shape.implements)
        .map(|p| raw_type(p).to_owned())
        .collect();
    while let Some(name) = parents.pop() {
        if !visited.insert(name.clone()) {
            continue;
        }
        if let Some(found) =
            direct(&name).filter(|(_, ty)| !ty.modifiers.split_whitespace().any(|m| m == "private"))
        {
            return Some(found);
        }
        if let Some(parent) = jux_hir::bytecode_class_data(db, view, &name) {
            parents.extend(
                parent
                    .extends
                    .iter()
                    .chain(&parent.implements)
                    .map(|p| raw_type(p).to_owned()),
            );
        }
    }
    None
}
fn binary_type(
    db: &dyn SourceDatabase,
    file: jux_db::SourceFile,
    name: &str,
) -> Option<(String, std::sync::Arc<jux_stub::TypeDeclShape>)> {
    let view = file.view(db);
    if name.is_empty()
        || primitive(name)
        || name == "null"
        || name == "void"
        || name.ends_with("[]")
    {
        return None;
    }
    if let Some((outer, member)) = name.split_once('.') {
        if let Some(found) = jux_hir::binary_declaration(db, view, name) {
            return Some(found);
        }
        let (base, shape) = binary_type(db, file, outer)?;
        return inherited_member_type(db, view, &base, &shape, member);
    }
    let shape = jux_db::file_decl_shape(db, file);
    for import in shape
        .imports
        .iter()
        .filter(|i| !i.wildcard)
        .chain(shape.imports.iter().filter(|i| i.wildcard))
    {
        if !import.is_module {
            let fqn = if import.wildcard {
                format!("{}.{}", import.path, name)
            } else if import.path.rsplit('.').next() == Some(name) {
                import.path.clone()
            } else {
                continue;
            };
            if let Some(found) = jux_hir::binary_declaration(db, view, &fqn) {
                return Some(found);
            }
        }
    }
    let local = shape
        .package
        .as_ref()
        .map_or_else(|| name.to_owned(), |package| format!("{package}.{name}"));
    if let Some(class) = jux_hir::bytecode_class_data(db, view, &local) {
        return Some((local, class));
    }
    let fqn = format!("java.lang.{name}");
    jux_hir::bytecode_class_data(db, view, &fqn).map(|shape| (fqn, shape))
}

fn scoped_class(
    db: &dyn SourceDatabase,
    file: jux_db::SourceFile,
    scope: Option<ClassId>,
    name: &str,
) -> Option<ClassId> {
    scope.map_or_else(
        || jux_hir::resolve_class(db, file, name),
        |id| jux_hir::resolve_in_class(db, id, name),
    )
}
/// Tests assignment containment with the declaration-site bounds of captured
/// wildcards. The source and destination must be reference types in this scope.
#[must_use]
pub fn contained_subtype(
    db: &dyn jux_db::SourceDatabase,
    scope: ClassId,
    from: &str,
    to: &str,
) -> bool {
    type_context(db, scope.file(db), Some(scope))
        .contained_subtype(&Ty::parse(from), &Ty::parse(to))
}
fn type_context(
    db: &dyn SourceDatabase,
    file: jux_db::SourceFile,
    scope: Option<ClassId>,
) -> relation::Context<'_> {
    relation::Context::new(
        move |from, to| members::is_subtype(db, file, scope, from, to),
        move |name, args| members::functional(db, file, scope, name, args),
    )
    .with_functional_details(move |name, args| {
        members::functional_details(db, file, scope, name, args)
    })
    .with_projection(move |actual, target| members::as_super(db, file, scope, actual, target))
    .with_capture_bound(move |ty, index| constraints::capture_bound(db, file, scope, ty, index))
}
fn lambda_arity(node: &SyntaxNode) -> usize {
    if let Some(params) = node
        .children()
        .find(|n| n.kind() == SyntaxKind::LambdaParamList)
    {
        params
            .children()
            .filter(|n| n.kind() == SyntaxKind::LambdaParam)
            .count()
    } else {
        node.children()
            .filter(|n| n.kind() == SyntaxKind::LambdaParam)
            .count()
    }
}
fn nest_host(db: &dyn SourceDatabase, mut class: ClassId) -> ClassId {
    let file = class.file(db);
    let shape = jux_db::file_decl_shape(db, file);
    while let Some(parent) = shape.types[class.index(db) as usize].parent {
        class = ClassId::new(db, file, parent);
    }
    class
}
fn definite_mismatch(candidates: &[overload::Candidate], actual: &[Ty]) -> bool {
    candidates.iter().all(|candidate| {
        if candidate.varargs {
            return actual.len() + 1 < candidate.params.len();
        }
        actual.len() != candidate.params.len()
            || candidate
                .params
                .iter()
                .zip(actual)
                .any(|(formal, argument)| {
                    (known_final_type(formal) || matches!(formal, Ty::Wildcard(_)))
                        && (known_final_type(argument) || matches!(argument, Ty::Null))
                        && !relation::Context::new(|_, _| false, |_, _| None)
                            .is_assignable(argument, formal)
                })
    })
}
fn known_final_type(ty: &Ty) -> bool {
    matches!(ty, Ty::Primitive(_))
        || matches!(ty, Ty::Named(name, _) if is_value_reference(name) || matches!(name.as_str(), "BigInteger" | "BigDecimal" | "java.math.BigInteger" | "java.math.BigDecimal"))
}
fn is_pure_call(ty: &str, method: &str) -> bool {
    let simple = ty.rsplit('.').next().unwrap_or(ty);
    match simple {
        "String" => matches!(
            method,
            "trim"
                | "strip"
                | "toLowerCase"
                | "toUpperCase"
                | "replace"
                | "replaceAll"
                | "replaceFirst"
                | "substring"
                | "concat"
                | "repeat"
                | "formatted"
        ),
        "BigInteger" | "BigDecimal" => matches!(
            method,
            "add"
                | "subtract"
                | "multiply"
                | "divide"
                | "negate"
                | "abs"
                | "pow"
                | "remainder"
                | "setScale"
        ),
        "LocalDate" | "LocalTime" | "LocalDateTime" | "Instant" | "Duration" | "Period" => {
            method.starts_with("with") || method.starts_with("plus") || method.starts_with("minus")
        }
        _ => false,
    }
}
fn primitive(ty: &str) -> bool {
    matches!(
        ty,
        "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
    )
}
fn null_comparison_type(ty: &str) -> bool {
    !ty.is_empty() && ty != "void" && !primitive(ty)
}
fn optional_access_type(method: &str) -> Option<&'static str> {
    match method {
        "get" => Some("java.util.Optional"),
        "getAsInt" => Some("java.util.OptionalInt"),
        "getAsLong" => Some("java.util.OptionalLong"),
        "getAsDouble" => Some("java.util.OptionalDouble"),
        _ => None,
    }
}
fn is_resource_type(ty: &str) -> bool {
    [
        "InputStream",
        "OutputStream",
        "Reader",
        "Writer",
        "Scanner",
        "Socket",
        "Channel",
        "Connection",
        "Statement",
        "ResultSet",
        "ZipFile",
    ]
    .iter()
    .any(|suffix| ty.ends_with(suffix))
}
fn is_value_reference(ty: &str) -> bool {
    matches!(
        ty.rsplit('.').next().unwrap_or(ty),
        "String"
            | "Integer"
            | "Long"
            | "Short"
            | "Byte"
            | "Double"
            | "Float"
            | "Boolean"
            | "Character"
            | "Optional"
            | "OptionalInt"
            | "OptionalLong"
            | "OptionalDouble"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignment_narrows_only_representable_integer_constants() {
        let parsed = jux_syntax::parse(
            "class C { void f() { byte x = 127; byte y = 128; } }",
            jux_syntax::ParseMode::Full,
        );
        let literals: Vec<_> = parsed
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::LiteralExpr)
            .collect();
        assert!(constant_narrows("int", "byte", &literals[0]));
        assert!(!constant_narrows("int", "byte", &literals[1]));
    }
}
