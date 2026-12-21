//! Constructor obligations and checked exception propagation across calls.

use super::{Check, has, ordinal, simple};
use crate::absolute;
use jux_augment::class_members;
use jux_db::{SourceFile, file_decl_shape, file_source_map};
use jux_hir::{BodyId, ClassId, lower_body_hir, resolve_class, resolve_in_class};
use jux_stub::{TypeDeclShape, TypeKind};
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use rustc_hash::FxHashSet;

// An unknown superclass in an incomplete view is not evidence
// of a checked exception. Only propagate proven obligations.
fn known_checked_exception(name: &str) -> bool {
    matches!(
        name,
        "Exception"
            | "IOException"
            | "FileNotFoundException"
            | "SQLException"
            | "SQLTransientException"
            | "InterruptedException"
            | "ReflectiveOperationException"
            | "ClassNotFoundException"
            | "ParseException"
            | "EOFException"
            | "UnsupportedEncodingException"
            | "InterruptedIOException"
            | "NoSuchMethodException"
            | "NoSuchFieldException"
            | "IllegalAccessException"
            | "InstantiationException"
            | "URISyntaxException"
            | "TimeoutException"
            | "ExecutionException"
    )
}

// Each bit represents a reachable state: unassigned/assigned, and the same
// states after a constructor return. Thrown paths do not complete normally.
const UNASSIGNED: u8 = 1;
const ASSIGNED: u8 = 2;
const RETURNED_UNASSIGNED: u8 = 4;
const RETURNED_ASSIGNED: u8 = 8;
const BROKEN_UNASSIGNED: u8 = 16;
const BROKEN_ASSIGNED: u8 = 32;

fn assignment_states(node: &SyntaxNode, field: &str, shadowed: bool, state: u8) -> u8 {
    let returned =
        state & (RETURNED_UNASSIGNED | RETURNED_ASSIGNED | BROKEN_UNASSIGNED | BROKEN_ASSIGNED);
    let active = state & (UNASSIGNED | ASSIGNED);
    if active == 0 {
        return returned;
    }
    match node.kind() {
        K::ThrowStmt => returned,
        K::ReturnStmt => returned | (active << 2),
        K::BreakStmt => returned | (active << 4),
        K::LabeledStmt => {
            let paths = node
                .children()
                .fold(active, |s, n| assignment_states(&n, field, shadowed, s));
            returned
                | (paths & !(BROKEN_UNASSIGNED | BROKEN_ASSIGNED))
                | ((paths >> 4) & (UNASSIGNED | ASSIGNED))
        }
        K::ExplicitCtorInvocation if node.child_tokens().any(|t| t.kind() == K::ThisKw) => {
            returned | ASSIGNED
        }
        K::ExplicitCtorInvocation => node.children().fold(returned | active, |s, child| {
            assignment_states(&child, field, shadowed, s)
        }),
        K::ArgList => node.children().fold(returned | active, |s, child| {
            assignment_states(&child, field, shadowed, s)
        }),
        K::AssignExpr => {
            let matches = node.children().next().is_some_and(|lhs| {
                let plain = lhs.kind() == K::NameExpr && !shadowed;
                let qualified = lhs.kind() == K::FieldAccessExpr
                    && lhs
                        .children()
                        .next()
                        .is_some_and(|n| n.kind() == K::ThisExpr);
                (plain || qualified) && lhs.last_token().is_some_and(|t| t.text() == field)
            });
            let after_rhs = node
                .children()
                .skip(1)
                .fold(active, |s, n| assignment_states(&n, field, shadowed, s));
            returned | if matches { ASSIGNED } else { after_rhs }
        }
        K::IfStmt => {
            let mut branches = node.children().skip(1);
            let then_state = branches
                .next()
                .map_or(active, |n| assignment_states(&n, field, shadowed, active));
            let else_state = branches
                .next()
                .map_or(active, |n| assignment_states(&n, field, shadowed, active));
            returned | then_state | else_state
        }
        K::TryStmt => returned | assignment_states_try(node, field, shadowed, active),
        K::ExprStmt
        | K::Block
        | K::ParenExpr
        | K::CatchClause
        | K::FinallyClause
        | K::SynchronizedStmt => node.children().fold(returned | active, |s, n| {
            assignment_states(&n, field, shadowed, s)
        }),
        K::SwitchExpr if !assigns_within(node, field, shadowed) => returned | active,
        K::SwitchStmt
        | K::SwitchExpr
        | K::ForStmt
        | K::EnhancedForStmt
        | K::WhileStmt
        | K::DoWhileStmt => returned | ASSIGNED,
        _ => returned | active,
    }
}

fn assignment_states_try(node: &SyntaxNode, field: &str, shadowed: bool, active: u8) -> u8 {
    let mut paths = 0;
    let mut has_path = false;
    for child in node
        .children()
        .filter(|n| matches!(n.kind(), K::Block | K::CatchClause))
    {
        has_path = true;
        paths |= assignment_states(&child, field, shadowed, active);
    }
    if !has_path {
        paths = active;
    }
    if let Some(finally) = node.children().find(|n| n.kind() == K::FinallyClause) {
        let normal = assignment_states(&finally, field, shadowed, paths & (ASSIGNED | UNASSIGNED));
        let exits = assignment_states(
            &finally,
            field,
            shadowed,
            (paths >> 2) & (ASSIGNED | UNASSIGNED),
        );
        let breaks = assignment_states(
            &finally,
            field,
            shadowed,
            (paths >> 4) & (ASSIGNED | UNASSIGNED),
        );
        paths = normal
            | ((exits & (ASSIGNED | UNASSIGNED)) << 2)
            | (exits & !(ASSIGNED | UNASSIGNED))
            | ((breaks & (ASSIGNED | UNASSIGNED)) << 4)
            | (breaks & !(ASSIGNED | UNASSIGNED));
    }
    paths
}

fn unassigned_return(
    node: &SyntaxNode,
    field: &str,
    shadowed: bool,
    state: u8,
) -> Option<jux_base::Utf8Range> {
    if state & UNASSIGNED == 0 {
        return None;
    }
    match node.kind() {
        K::ReturnStmt => Some(node.text_range()),
        K::IfStmt => node
            .children()
            .skip(1)
            .find_map(|child| unassigned_return(&child, field, shadowed, state)),
        K::Block | K::LabeledStmt => {
            let mut state = state;
            for child in node.children() {
                if let Some(range) = unassigned_return(&child, field, shadowed, state) {
                    return Some(range);
                }
                state = assignment_states(&child, field, shadowed, state);
            }
            None
        }
        _ => None,
    }
}

fn same_parameter_type(left: &str, right: &str) -> bool {
    let left = left.split('<').next().unwrap_or(left).trim();
    let right = right.split('<').next().unwrap_or(right).trim();
    simple(left) == simple(right)
}

fn raw_type_name(name: &str) -> String {
    name.trim()
        .split('<')
        .next()
        .unwrap_or(name)
        .replace(char::is_whitespace, "")
}

fn binding_name(node: &SyntaxNode) -> Option<String> {
    match node.kind() {
        K::VarDeclarator | K::CatchParam => node
            .child_tokens()
            .find(|t| t.kind() == K::Ident)
            .map(|t| t.text().to_owned()),
        K::EnhancedForStmt => node
            .child_tokens()
            .find(|t| t.kind() == K::Ident)
            .map(|t| t.text().to_owned()),
        K::TypePattern | K::LambdaParam => node
            .child_tokens()
            .filter(|t| t.kind() == K::Ident)
            .last()
            .map(|t| t.text().to_owned()),
        _ => None,
    }
}

fn pattern_binds(node: &SyntaxNode, name: &str) -> bool {
    matches!(node.kind(), K::TypePattern | K::RecordPattern)
        && ((node.kind() == K::TypePattern && binding_name(node).as_deref() == Some(name))
            || node
                .descendants()
                .filter(|n| n.kind() == K::TypePattern)
                .any(|n| binding_name(&n).as_deref() == Some(name)))
}

fn lexically_bound(node: &SyntaxNode, name: &str) -> bool {
    let position = node.text_range().start();
    for ancestor in node.ancestors() {
        match ancestor.kind() {
            K::Block => {
                for declaration in ancestor
                    .children()
                    .filter(|n| n.kind() == K::LocalVarDeclStmt)
                {
                    for var in declaration
                        .children()
                        .filter(|n| n.kind() == K::VarDeclarator)
                    {
                        if var.text_range().start() < position
                            && binding_name(&var).as_deref() == Some(name)
                        {
                            return true;
                        }
                    }
                }
            }
            K::CatchClause => {
                if ancestor
                    .children()
                    .any(|n| n.kind() == K::CatchParam && binding_name(&n).as_deref() == Some(name))
                {
                    return true;
                }
            }
            K::ForStmt => {
                if ancestor.children().any(|init| {
                    init.kind() == K::ForInit
                        && init.descendants().any(|n| {
                            n.kind() == K::VarDeclarator
                                && n.text_range().start() < position
                                && binding_name(&n).as_deref() == Some(name)
                        })
                }) {
                    return true;
                }
            }
            K::EnhancedForStmt => {
                if binding_name(&ancestor).as_deref() == Some(name)
                    && ancestor
                        .children()
                        .last()
                        .is_some_and(|body| body.text_range().contains_range(node.text_range()))
                {
                    return true;
                }
            }
            K::SwitchGroup | K::SwitchRule => {
                if ancestor
                    .descendants()
                    .any(|n| n.text_range().start() < position && pattern_binds(&n, name))
                {
                    return true;
                }
            }
            K::LambdaExpr => {
                if ancestor
                    .children()
                    .filter(|n| n.kind() == K::LambdaParamList)
                    .flat_map(|list| list.children().filter(|n| n.kind() == K::LambdaParam))
                    .any(|param| binding_name(&param).as_deref() == Some(name))
                {
                    return true;
                }
            }
            K::ClassBody => break,
            _ => {}
        }
    }
    false
}

fn is_java_lang_builtin(name: &str) -> bool {
    matches!(
        name,
        "Object"
            | "String"
            | "Class"
            | "Number"
            | "Integer"
            | "Double"
            | "Long"
            | "Boolean"
            | "Character"
            | "Byte"
            | "Short"
            | "Float"
            | "Void"
            | "Enum"
            | "Exception"
            | "RuntimeException"
            | "Throwable"
            | "Error"
            | "Runnable"
            | "Comparable"
            | "Iterable"
            | "CharSequence"
            | "StringBuilder"
            | "AutoCloseable"
    )
}

fn builtin_identity(name: &str) -> Option<&str> {
    if name.is_empty() || name.ends_with("[]") {
        return None;
    }
    if !name.contains('.') {
        if matches!(
            name,
            "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double" | "void"
        ) || is_java_lang_builtin(name)
            || matches!(
                name,
                "IOException"
                    | "FileNotFoundException"
                    | "EOFException"
                    | "Closeable"
                    | "Serializable"
            )
        {
            return Some(name);
        }
        return None;
    }
    if let Some(rest) = name.strip_prefix("java.lang.")
        && !rest.contains('.')
        && is_java_lang_builtin(rest)
    {
        return Some(rest);
    }
    if let Some(rest) = name.strip_prefix("java.io.")
        && matches!(
            rest,
            "IOException" | "FileNotFoundException" | "EOFException" | "Closeable" | "Serializable"
        )
    {
        return Some(rest);
    }
    None
}

fn known_non_resource(name: &str) -> bool {
    let Some(name) = builtin_identity(name) else {
        return false;
    };
    !matches!(name, "AutoCloseable" | "Closeable")
}

fn is_closeable_identity(name: &str) -> bool {
    matches!(
        name,
        "AutoCloseable" | "java.lang.AutoCloseable" | "Closeable" | "java.io.Closeable"
    )
}

fn is_closeable_fqn(fqn: &str) -> bool {
    matches!(fqn, "java.lang.AutoCloseable" | "java.io.Closeable")
}

fn is_this(node: &SyntaxNode) -> bool {
    node.kind() == K::ThisExpr
        || node.kind() == K::ParenExpr && node.children().next().is_some_and(|n| is_this(&n))
}

fn field_reference(node: &SyntaxNode, field: &str, shadowed: bool) -> bool {
    let access = node.kind() == K::NameExpr && !shadowed
        || node.kind() == K::FieldAccessExpr && node.children().next().is_some_and(|n| is_this(&n));
    access && node.last_token().is_some_and(|t| t.text() == field)
}

fn field_reads(
    node: &SyntaxNode,
    field: &str,
    shadowed: bool,
    state: u8,
    findings: &mut Vec<(jux_base::Utf8Range, bool)>,
) -> u8 {
    if state == 0 {
        return 0;
    }
    match node.kind() {
        K::ClassBody => state,
        K::ThrowStmt | K::ReturnStmt => {
            for child in node.children() {
                field_reads(&child, field, shadowed, state, findings);
            }
            0
        }
        K::BreakStmt | K::ContinueStmt => 0,
        K::BinaryExpr => {
            let mut state = state;
            // Evaluate the left spine in source order without using a native
            // stack frame for every operator in a constant expression.
            let mut pending = vec![node.clone()];
            while let Some(expr) = pending.pop() {
                if expr.kind() == K::BinaryExpr {
                    let mut children = expr.children();
                    let left = children.next();
                    pending.extend(children);
                    pending.extend(left);
                } else {
                    state = field_reads(&expr, field, shadowed, state, findings);
                }
            }
            state
        }
        K::LambdaExpr => {
            lambda_field_reads(node, field, shadowed, state, findings);
            state
        }
        K::NameExpr | K::FieldAccessExpr if field_reference(node, field, shadowed) => {
            let method_name = node.parent().is_some_and(|parent| {
                parent.kind() == K::CallExpr
                    && parent
                        .children()
                        .next()
                        .is_some_and(|callee| callee == *node)
            });
            if !method_name && state & UNASSIGNED != 0 {
                findings.push((node.text_range(), false));
            }
            state
        }
        K::AssignExpr => {
            let mut children = node.children();
            let lhs = children.next();
            let next = children.fold(state, |s, n| field_reads(&n, field, shadowed, s, findings));
            if lhs.is_some_and(|n| field_reference(&n, field, shadowed)) {
                ASSIGNED
            } else {
                next
            }
        }
        K::IfStmt => {
            let mut children = node.children();
            let before = children
                .next()
                .map_or(state, |n| field_reads(&n, field, shadowed, state, findings));
            let yes = children.next().map_or(before, |n| {
                field_reads(&n, field, shadowed, before, findings)
            });
            let no = children.next().map_or(before, |n| {
                field_reads(&n, field, shadowed, before, findings)
            });
            yes | no
        }
        _ => node
            .children()
            .fold(state, |s, n| field_reads(&n, field, shadowed, s, findings)),
    }
}

fn lambda_field_reads(
    node: &SyntaxNode,
    field: &str,
    shadowed: bool,
    state: u8,
    findings: &mut Vec<(jux_base::Utf8Range, bool)>,
) {
    for child in node.children() {
        field_reads(&child, field, shadowed, state, findings);
    }
    for assignment in node.descendants().filter(|n| n.kind() == K::AssignExpr) {
        if let Some(lhs) = assignment.children().next()
            && field_reference(&lhs, field, shadowed)
        {
            findings.push((lhs.text_range(), true));
        }
    }
}

fn assigns_within(node: &SyntaxNode, field: &str, shadowed: bool) -> bool {
    node.descendants().any(|n| {
        n.kind() == K::AssignExpr
            && n.children()
                .next()
                .is_some_and(|lhs| field_reference(&lhs, field, shadowed))
    })
}

fn reassigned(
    node: &SyntaxNode,
    field: &str,
    shadowed: bool,
    state: u8,
    violations: &mut Vec<jux_base::Utf8Range>,
) -> u8 {
    if state == 0 {
        return 0;
    }
    match node.kind() {
        K::ReturnStmt | K::ThrowStmt => 0,
        K::AssignExpr => {
            let state = node
                .children()
                .skip(1)
                .fold(state, |s, n| reassigned(&n, field, shadowed, s, violations));
            let lhs = node.children().next();
            if let Some(lhs) = lhs {
                let qualified = lhs.kind() == K::FieldAccessExpr
                    && lhs
                        .children()
                        .next()
                        .is_some_and(|n| n.kind() == K::ThisExpr);
                let plain = lhs.kind() == K::NameExpr && !shadowed;
                if (qualified || plain) && lhs.last_token().is_some_and(|t| t.text() == field) {
                    if state & ASSIGNED != 0 {
                        violations.push(lhs.text_range());
                    }
                    return ASSIGNED;
                }
            }
            state
        }
        K::IfStmt => {
            let mut branches = node.children().skip(1);
            let yes = branches.next().map_or(state, |n| {
                reassigned(&n, field, shadowed, state, violations)
            });
            let no = branches.next().map_or(state, |n| {
                reassigned(&n, field, shadowed, state, violations)
            });
            yes | no
        }
        K::Block | K::ExprStmt | K::ParenExpr | K::SynchronizedStmt => node
            .children()
            .fold(state, |s, n| reassigned(&n, field, shadowed, s, violations)),
        K::TryStmt => {
            let paths = node
                .children()
                .filter(|n| matches!(n.kind(), K::Block | K::CatchClause))
                .fold(0, |paths, child| {
                    paths | reassigned(&child, field, shadowed, state, violations)
                });
            node.children()
                .find(|n| n.kind() == K::FinallyClause)
                .map_or(paths, |finally| {
                    reassigned(&finally, field, shadowed, paths, violations)
                })
        }
        K::CatchClause | K::FinallyClause | K::LabeledStmt => node
            .children()
            .fold(state, |s, n| reassigned(&n, field, shadowed, s, violations)),
        K::SwitchStmt
        | K::SwitchExpr
        | K::ForStmt
        | K::EnhancedForStmt
        | K::WhileStmt
        | K::DoWhileStmt => {
            if assigns_within(node, field, shadowed) {
                state | ASSIGNED
            } else {
                state
            }
        }
        K::ExplicitCtorInvocation => {
            let initial = if node.child_tokens().any(|t| t.kind() == K::ThisKw) {
                ASSIGNED
            } else {
                state
            };
            node.children().fold(initial, |s, child| {
                reassigned(&child, field, shadowed, s, violations)
            })
        }
        K::ArgList => node.children().fold(state, |s, child| {
            reassigned(&child, field, shadowed, s, violations)
        }),
        _ => state,
    }
}

// A non-completing finally discards exceptions from the protected region.
fn cannot_complete(node: &SyntaxNode) -> bool {
    match node.kind() {
        K::ReturnStmt | K::ThrowStmt | K::BreakStmt | K::ContinueStmt => true,
        K::Block | K::FinallyClause => node.children().any(|child| cannot_complete(&child)),
        K::IfStmt => {
            let mut branches = node.children().skip(1);
            match (branches.next(), branches.next()) {
                (Some(yes), Some(no)) => cannot_complete(&yes) && cannot_complete(&no),
                _ => false,
            }
        }
        _ => false,
    }
}

fn earlier_catches(parent: &SyntaxNode, catch: &SyntaxNode) -> Vec<String> {
    let mut earlier = Vec::new();
    for clause in parent.children().filter(|n| n.kind() == K::CatchClause) {
        if clause == *catch {
            break;
        }
        earlier.extend(
            clause
                .children()
                .filter(|n| n.kind() == K::CatchParam)
                .flat_map(|p| {
                    p.descendants()
                        .filter(|n| n.kind() == K::ClassType)
                        .map(|n| n.to_full_string())
                        .collect::<Vec<_>>()
                }),
        );
    }
    earlier
}

impl Check<'_> {
    fn report_field_reads(
        &mut self,
        root: &SyntaxNode,
        field: &str,
        shadowed: bool,
        state: u8,
        base: jux_base::Utf8Offset,
    ) {
        let mut findings = Vec::new();
        field_reads(root, field, shadowed, state, &mut findings);
        for (range, assignment) in findings {
            let (code, message) = if assignment {
                (
                    "type/reassigned-final-field",
                    format!("final field {field} cannot be assigned in a lambda"),
                )
            } else {
                (
                    "type/unassigned-final-field",
                    format!("final field {field} might not have been initialized"),
                )
            };
            self.emit(code, message, absolute(range, base));
        }
    }

    fn preinitializer_state(&self, ty: &TypeDeclShape, field: &str) -> u8 {
        let mut result = 0;
        for ctor in ty.methods.iter().filter(|m| m.constructor) {
            let Some(index) = ctor.body else { continue };
            let root = &lower_body_hir(self.db, BodyId::new(self.db, self.file, index)).root;
            let statements: Vec<_> = root.children().collect();
            let Some(end) = statements
                .iter()
                .position(|n| n.kind() == K::ExplicitCtorInvocation)
            else {
                result |= UNASSIGNED;
                continue;
            };
            let shadowed = ctor.params.iter().any(|p| p.name == field);
            result |= statements[..=end]
                .iter()
                .fold(UNASSIGNED, |s, n| assignment_states(n, field, shadowed, s));
        }
        if result == 0 { UNASSIGNED } else { result }
    }

    fn check_anonymous_initializer_reads(
        &mut self,
        root: &SyntaxNode,
        field: &str,
        base: jux_base::Utf8Offset,
    ) {
        for reference in root.descendants().filter(|n| {
            n.kind() == K::NameExpr && n.first_token().is_some_and(|t| t.text() == field)
        }) {
            let mut in_initializer = false;
            let mut anonymous = false;
            for ancestor in reference.ancestors() {
                if matches!(
                    ancestor.kind(),
                    K::LambdaExpr | K::MethodDecl | K::ConstructorDecl
                ) {
                    break;
                }
                if matches!(ancestor.kind(), K::FieldDecl | K::InitializerBlock) {
                    in_initializer = true;
                }
                if ancestor.kind() == K::ClassBody {
                    anonymous = ancestor.parent().is_some_and(|p| p.kind() == K::NewExpr);
                    break;
                }
            }
            if in_initializer && anonymous {
                self.emit(
                    "type/unassigned-final-field",
                    format!("final field {field} might not have been initialized"),
                    absolute(reference.text_range(), base),
                );
            }
        }
    }

    fn field_initializer_states(
        &mut self,
        class: ClassId,
        ty: &TypeDeclShape,
        field_index: usize,
        static_initializers: &FxHashSet<jux_base::Utf8Offset>,
    ) -> u8 {
        let db = self.db;
        let file = self.file;
        let map = file_source_map(db, file);
        let field = &ty.fields[field_index];
        let is_static = has(&field.modifiers, "static");
        let mut state = UNASSIGNED;
        let mut read_state = if is_static {
            UNASSIGNED
        } else {
            self.preinitializer_state(ty, &field.name)
        };
        for (n, anchor) in map
            .body_anchors
            .iter()
            .enumerate()
            .filter(|(_, a)| a.owner == class.index(db) && a.method.is_none())
        {
            let matching = anchor.field.map_or_else(
                || static_initializers.contains(&anchor.base) == is_static,
                |index| {
                    ty.fields
                        .get(index as usize)
                        .is_some_and(|f| has(&f.modifiers, "static") == is_static)
                },
            );
            if !matching {
                continue;
            }
            let root = &lower_body_hir(db, BodyId::new(db, file, ordinal(n))).root;
            if !is_static && read_state & UNASSIGNED != 0 {
                self.check_anonymous_initializer_reads(root, &field.name, anchor.base);
            }
            self.report_field_reads(root, &field.name, false, read_state, anchor.base);
            read_state = assignment_states(root, &field.name, false, read_state);
            let mut violations = Vec::new();
            reassigned(root, &field.name, false, state, &mut violations);
            for range in violations {
                self.emit(
                    "type/reassigned-final-field",
                    format!(
                        "final field {} might already have been assigned",
                        field.name
                    ),
                    absolute(range, anchor.base),
                );
            }
            state = assignment_states(root, &field.name, false, state);
            if anchor.field == Some(ordinal(field_index)) && state != 0 {
                if state & ASSIGNED != 0 {
                    self.emit(
                        "type/reassigned-final-field",
                        format!(
                            "final field {} might already have been assigned",
                            field.name
                        ),
                        map.field_spans[class.index(db) as usize][field_index].name_range,
                    );
                }
                state = ASSIGNED;
                read_state = ASSIGNED;
            }
        }
        state
    }

    fn initializer_exception(
        &mut self,
        ty: &TypeDeclShape,
        is_static: bool,
        origin: SourceFile,
        name: &str,
        site: &SyntaxNode,
        base: jux_base::Utf8Offset,
    ) {
        if is_static {
            self.report_exception(origin, name, site, &[], base);
            return;
        }
        let mut constructors = ty.methods.iter().filter(|m| m.constructor).peekable();
        if constructors.peek().is_none() {
            self.report_exception(origin, name, site, &[], base);
        } else if let Some(ctor) =
            constructors.find(|m| !self.handled(origin, name, site, &m.throws))
        {
            self.report_exception(origin, name, site, &ctor.throws, base);
        }
    }

    fn initializer_call_exceptions(
        &mut self,
        ty: &TypeDeclShape,
        is_static: bool,
        node: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        names: &[String],
        base: jux_base::Utf8Offset,
    ) {
        let file = self.file;
        let origin = facts
            .resolved_calls
            .iter()
            .find(|(range, _)| *range == node.text_range())
            .map_or(file, |(_, id)| id.class(self.db).file(self.db));
        let intersection = node
            .children()
            .find(|n| n.kind() == K::NameExpr)
            .and_then(|callee| callee.first_token())
            .and_then(|name| self.inherited_exceptions(file, &ty.name, name.text()))
            .filter(|sets| sets.len() > 1);
        if let Some(sets) = intersection {
            for (origin, candidates) in &sets {
                for exception in candidates {
                    if sets.iter().all(|(_, allowed)| {
                        allowed
                            .iter()
                            .any(|a| self.exception_is(*origin, exception, simple(a)))
                    }) {
                        self.initializer_exception(ty, is_static, *origin, exception, node, base);
                    }
                }
            }
        } else {
            for name in names {
                self.initializer_exception(ty, is_static, origin, name, node, base);
            }
        }
    }

    fn initializer_exceptions(
        &mut self,
        class: ClassId,
        ty: &TypeDeclShape,
        static_initializers: &FxHashSet<jux_base::Utf8Offset>,
    ) {
        let db = self.db;
        let file = self.file;
        let map = file_source_map(db, file);
        for (index, anchor) in map
            .body_anchors
            .iter()
            .enumerate()
            .filter(|(_, a)| a.owner == class.index(db) && a.method.is_none())
        {
            let is_static = anchor.field.map_or_else(
                || static_initializers.contains(&anchor.base),
                |i| {
                    ty.fields
                        .get(i as usize)
                        .is_some_and(|f| has(&f.modifiers, "static"))
                },
            );
            let body = BodyId::new(db, file, ordinal(index));
            let root = &lower_body_hir(db, body).root;
            let facts = jux_types::infer_body(db, body);
            for node in root
                .descendants()
                .filter(|n| matches!(n.kind(), K::ThrowStmt | K::CallExpr | K::NewExpr))
            {
                if node.ancestors().any(|n| n.kind() == K::LambdaExpr) {
                    continue;
                }
                if node.kind() == K::ThrowStmt {
                    if let Some(expr) = node.children().next() {
                        let name = if expr.kind() == K::NewExpr {
                            expr.children()
                                .find(|n| n.kind() == K::ClassType)
                                .map(|n| n.to_full_string())
                        } else {
                            facts
                                .expr_types
                                .iter()
                                .find(|(range, _, _)| *range == expr.text_range())
                                .map(|(_, name, _)| name.clone())
                        };
                        if let Some(name) = name {
                            self.initializer_exception(
                                ty,
                                is_static,
                                file,
                                &name,
                                &expr,
                                anchor.base,
                            );
                        }
                    }
                } else if let Some((_, names)) = facts
                    .invocation_throws
                    .iter()
                    .find(|(range, _)| *range == node.text_range())
                {
                    self.initializer_call_exceptions(
                        ty,
                        is_static,
                        &node,
                        facts,
                        names,
                        anchor.base,
                    );
                }
            }
        }
    }

    fn enum_constructor_exceptions(&mut self, class: ClassId, ty: &TypeDeclShape) {
        let map = file_source_map(self.db, self.file);
        let span = map.type_spans[class.index(self.db) as usize].declaration_range;
        let root = jux_db::parse_skeleton(self.db, self.file).syntax();
        let Some(decl) = root
            .descendants()
            .find(|n| n.kind() == K::EnumDecl && n.text_range() == span)
        else {
            return;
        };
        let Some(body) = decl.children().find(|n| n.kind() == K::EnumBody) else {
            return;
        };
        for constant in body.children().filter(|n| n.kind() == K::EnumConstant) {
            let count = constant
                .children()
                .find(|n| n.kind() == K::ArgList)
                .map_or(0, |n| n.children().count());
            let mut candidates = ty
                .methods
                .iter()
                .filter(|m| m.constructor && m.params.len() == count);
            let Some(constructor) = candidates.next() else {
                continue;
            };
            if candidates.next().is_some() {
                continue;
            }
            for exception in &constructor.throws {
                if self.exception_is(self.file, exception, "checked")
                    && !self.exception_is(self.file, exception, "RuntimeException")
                    && !self.exception_is(self.file, exception, "Error")
                {
                    let range = constant
                        .child_tokens()
                        .find(|t| t.kind() == K::Ident)
                        .map_or(constant.text_range(), |t| t.text_range());
                    self.emit(
                        "type/unhandled-exception",
                        format!("unreported exception {exception}; must be caught or declared"),
                        range,
                    );
                }
            }
        }
    }

    fn check_constructor_field_uses(&mut self, ty: &TypeDeclShape, field: &str, initial: u8) {
        let db = self.db;
        let file = self.file;
        let map = file_source_map(db, file);
        for ctor in ty.methods.iter().filter(|m| m.constructor) {
            let Some(index) = ctor.body else { continue };
            let root = &lower_body_hir(db, BodyId::new(db, file, index)).root;
            let mut violations = Vec::new();
            let shadowed = ctor.params.iter().any(|p| p.name == field)
                || root
                    .descendants()
                    .filter(|n| n.kind() == K::VarDeclarator)
                    .any(|n| {
                        n.child_tokens()
                            .any(|t| t.kind() == K::Ident && t.text() == field)
                    });
            self.report_field_reads(
                root,
                field,
                shadowed,
                initial,
                map.body_anchors[index as usize].base,
            );
            reassigned(root, field, shadowed, initial, &mut violations);
            for range in violations {
                self.emit(
                    "type/reassigned-final-field",
                    format!("final field {field} might already have been assigned"),
                    absolute(range, map.body_anchors[index as usize].base),
                );
            }
        }
    }

    fn final_field_error_range(
        &self,
        ty: &TypeDeclShape,
        field: &str,
        is_static: bool,
        initial: u8,
    ) -> Option<jux_base::Utf8Range> {
        let db = self.db;
        let file = self.file;
        let map = file_source_map(db, file);
        let config = file.view(db).config(db);
        if is_static && config.host_release.unwrap_or(config.release).feature() >= 21 {
            return None;
        }
        ty.methods
            .iter()
            .filter(|m| m.constructor)
            .find_map(|ctor| {
                let index = ctor.body?;
                let root = &lower_body_hir(db, BodyId::new(db, file, index)).root;
                let range = if is_static {
                    if root.children().next().is_some_and(|n| {
                        n.kind() == K::ExplicitCtorInvocation
                            && n.child_tokens().any(|t| t.kind() == K::ThisKw)
                    }) {
                        return None;
                    }
                    root.child_tokens()
                        .find(|t| t.kind() == K::RBrace)?
                        .text_range()
                } else {
                    let shadowed = ctor.params.iter().any(|p| p.name == field);
                    unassigned_return(root, field, shadowed, initial)?
                };
                Some(absolute(range, map.body_anchors[index as usize].base))
            })
    }

    fn check_static_final_instance_assignments(
        &mut self,
        class: ClassId,
        field: &str,
        static_initializers: &FxHashSet<jux_base::Utf8Offset>,
    ) {
        let db = self.db;
        let file = self.file;
        let map = file_source_map(db, file);
        for (index, anchor) in map.body_anchors.iter().enumerate().filter(|(_, anchor)| {
            anchor.owner == class.index(db)
                && anchor.method.is_none()
                && anchor.field.is_none()
                && !static_initializers.contains(&anchor.base)
        }) {
            let root = &lower_body_hir(db, BodyId::new(db, file, ordinal(index))).root;
            for assignment in root.descendants().filter(|n| n.kind() == K::AssignExpr) {
                let Some(lhs) = assignment.children().next() else {
                    continue;
                };
                let shadowed = root.descendants().any(|declaration| {
                    declaration.kind() == K::VarDeclarator
                        && declaration.text_range().start() < assignment.text_range().start()
                        && declaration
                            .child_tokens()
                            .any(|t| t.kind() == K::Ident && t.text() == field)
                        && declaration
                            .ancestors()
                            .find(|n| n.kind() == K::Block)
                            .is_some_and(|scope| assignment.ancestors().any(|n| n == scope))
                });
                if field_reference(&lhs, field, shadowed)
                    && !assignment
                        .ancestors()
                        .any(|n| matches!(n.kind(), K::LambdaExpr | K::ClassBody | K::MethodDecl))
                {
                    self.emit(
                        "type/reassigned-final-field",
                        format!("static final field {field} cannot be assigned in an instance initializer"),
                        absolute(lhs.text_range(), anchor.base),
                    );
                }
            }
        }
    }

    pub(super) fn initialization(&mut self, class: ClassId, ty: &TypeDeclShape) {
        if ty.kind == TypeKind::Enum {
            self.enum_constructor_exceptions(class, ty);
            return;
        }
        if ty.kind != TypeKind::Class {
            return;
        }
        let db = self.db;
        let file = self.file;
        let i = class.index(db) as usize;
        let map = file_source_map(db, file);
        let static_initializers: FxHashSet<_> = jux_db::parse_skeleton(db, file)
            .syntax()
            .descendants()
            .filter(|n| {
                n.kind() == K::InitializerBlock
                    && n.descendants().any(|m| {
                        m.kind() == K::Modifiers
                            && m.child_tokens().any(|t| t.kind() == K::StaticKw)
                    })
            })
            .filter_map(|n| {
                n.children()
                    .find(|b| matches!(b.kind(), K::Block | K::LazyBlock))
                    .map(|b| b.text_range().start())
            })
            .collect();
        self.initializer_exceptions(class, ty, &static_initializers);
        for (field_index, (field, span)) in ty.fields.iter().zip(&map.field_spans[i]).enumerate() {
            if !has(&field.modifiers, "final") {
                continue;
            }
            let is_static = has(&field.modifiers, "static");
            let initial =
                self.field_initializer_states(class, ty, field_index, &static_initializers);
            if is_static {
                self.check_static_final_instance_assignments(
                    class,
                    &field.name,
                    &static_initializers,
                );
            } else {
                self.check_constructor_field_uses(ty, &field.name, initial);
            }
            let mut constructors = ty.methods.iter().filter(|m| m.constructor).peekable();
            let missing = if is_static || constructors.peek().is_none() {
                initial & UNASSIGNED != 0
            } else {
                constructors.any(|ctor| {
                    let shadowed = ctor.params.iter().any(|p| p.name == field.name);
                    ctor.body.is_some_and(|b| {
                        assignment_states(
                            &lower_body_hir(db, BodyId::new(db, file, b)).root,
                            &field.name,
                            shadowed,
                            initial,
                        ) & (UNASSIGNED | RETURNED_UNASSIGNED)
                            != 0
                    })
                })
            };
            if missing {
                let range = self
                    .final_field_error_range(ty, &field.name, is_static, initial)
                    .unwrap_or(span.name_range);
                self.emit(
                    "type/unassigned-final-field",
                    format!("final field {} might not have been initialized", field.name),
                    range,
                );
            }
        }
    }

    fn exception_class(&self, file: SourceFile, name: &str) -> Option<ClassId> {
        resolve_class(self.db, file, name).or_else(|| {
            let shape = file_decl_shape(self.db, file);
            let mut matches = shape
                .types
                .iter()
                .enumerate()
                .filter(|(_, ty)| ty.parent.is_some() && ty.name == name);
            let (index, _) = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            Some(ClassId::new(self.db, file, ordinal(index)))
        })
    }

    pub(super) fn exception_is(
        &self,
        mut file: jux_db::SourceFile,
        name: &str,
        target: &str,
    ) -> bool {
        let mut name = name.trim();
        let mut visited = FxHashSet::default();
        loop {
            if simple(name).rsplit('$').next()
                == Some(simple(target).rsplit('$').next().unwrap_or(target))
            {
                return true;
            }
            if let Some(class) = self.exception_class(file, name) {
                if !visited.insert(class) {
                    return false;
                }
                file = class.file(self.db);
                let declaration =
                    &file_decl_shape(self.db, file).types[class.index(self.db) as usize];
                let Some(parent) = declaration.extends.first() else {
                    return false;
                };
                name = parent;
            } else {
                let short_name = simple(name);
                let known = match target {
                    "Throwable" => {
                        self.exception_is(file, name, "checked")
                            || self.exception_is(file, name, "RuntimeException")
                            || self.exception_is(file, name, "Error")
                    }
                    "Exception" => {
                        self.exception_is(file, name, "RuntimeException")
                            || known_checked_exception(short_name)
                    }
                    "Error" => short_name == "Error",
                    "checked" if matches!(short_name, "Error" | "RuntimeException") => {
                        return false;
                    }
                    "checked" => short_name == "Throwable" || known_checked_exception(short_name),
                    "SQLException" => short_name == "SQLTransientException",
                    "IOException" => matches!(
                        short_name,
                        "FileNotFoundException"
                            | "EOFException"
                            | "UnsupportedEncodingException"
                            | "InterruptedIOException"
                    ),
                    "RuntimeException" => matches!(
                        short_name,
                        "IllegalArgumentException"
                            | "IllegalStateException"
                            | "UnsupportedOperationException"
                            | "NullPointerException"
                            | "IndexOutOfBoundsException"
                            | "ClassCastException"
                            | "ArithmeticException"
                            | "SecurityException"
                            | "NumberFormatException"
                            | "NoSuchElementException"
                            | "ConcurrentModificationException"
                    ),
                    _ => false,
                };
                return known
                    || self
                        .exception_binary_type(file, name)
                        .is_some_and(|binary| {
                            binary.extends.first().is_some_and(|parent| {
                                parent != name && self.exception_is(file, parent, target)
                            })
                        });
            }
        }
    }

    fn handled(
        &self,
        origin: jux_db::SourceFile,
        name: &str,
        site: &SyntaxNode,
        throws: &[String],
    ) -> bool {
        for child in site.ancestors() {
            let Some(parent) = child.parent() else { break };
            if matches!(parent.kind(), K::LambdaExpr | K::MethodDecl | K::ClassBody) {
                break;
            }
            if parent.kind() == K::TryStmt
                && matches!(child.kind(), K::Block | K::ResourceSpec | K::CatchClause)
                && parent
                    .children()
                    .any(|n| n.kind() == K::FinallyClause && cannot_complete(&n))
            {
                return true;
            }
        }
        if !self.exception_is(origin, name, "checked")
            || self.exception_is(origin, name, "RuntimeException")
            || self.exception_is(origin, name, "Error")
            || throws
                .iter()
                .any(|t| self.exception_is(origin, name, simple(t)))
        {
            return true;
        }
        for child in site.ancestors() {
            let Some(parent) = child.parent() else { break };
            if parent.kind() == K::LambdaExpr {
                return false;
            }
            if matches!(parent.kind(), K::MethodDecl | K::ClassBody) {
                return true;
            }
            if parent.kind() != K::TryStmt || !matches!(child.kind(), K::Block | K::ResourceSpec) {
                continue;
            }
            if parent
                .children()
                .filter(|n| n.kind() == K::CatchClause)
                .filter_map(|n| n.children().find(|c| c.kind() == K::CatchParam))
                .any(|p| {
                    p.descendants()
                        .filter(|n| n.kind() == K::ClassType)
                        .any(|n| self.exception_is(origin, name, simple(&n.to_full_string())))
                })
            {
                return true;
            }
        }
        false
    }

    // Each path stops at its first declaration: a more specific override replaces
    // its ancestors, while unrelated inherited declarations contribute an intersection.
    fn inherited_exceptions(
        &self,
        file: SourceFile,
        receiver: &str,
        method_name: &str,
    ) -> Option<Vec<(SourceFile, Vec<String>)>> {
        self.inherited_exceptions_for_signature(file, receiver, method_name, None)
    }

    fn inherited_exceptions_for_signature(
        &self,
        file: SourceFile,
        receiver: &str,
        method_name: &str,
        signature: Option<&[String]>,
    ) -> Option<Vec<(SourceFile, Vec<String>)>> {
        let mut sets = Vec::new();
        Self::visit_throws(
            self,
            file,
            receiver,
            (method_name, signature),
            None,
            &mut FxHashSet::default(),
            &mut sets,
        )?;
        (!sets.is_empty()).then_some(sets)
    }

    fn binary_throws(
        &self,
        file: SourceFile,
        name: &str,
        (method_name, signature): (&str, Option<&[String]>),
        sets: &mut Vec<(SourceFile, Vec<String>)>,
    ) -> Option<()> {
        match simple(name) {
            "AutoCloseable" if method_name == "close" => {
                sets.push((file, vec!["Exception".into()]));
            }
            "Closeable" if method_name == "close" => {
                sets.push((file, vec!["IOException".into()]));
            }
            "Object" => {}
            _ => {
                let shape = self.exception_binary_type(file, name)?;
                let method = shape.methods.iter().find(|m| {
                    !m.constructor
                        && m.name == method_name
                        && !has(&m.modifiers, "static")
                        && signature.is_none_or(|types| {
                            m.params.len() == types.len()
                                && m.params
                                    .iter()
                                    .zip(types)
                                    .all(|(p, ty)| same_parameter_type(&p.ty, ty))
                        })
                })?;
                sets.push((file, method.throws.clone()));
            }
        }
        Some(())
    }

    fn visit_throws(
        check: &Check<'_>,
        file: SourceFile,
        reference: &str,
        method: (&str, Option<&[String]>),
        current: Option<ClassId>,
        visiting: &mut FxHashSet<ClassId>,
        sets: &mut Vec<(SourceFile, Vec<String>)>,
    ) -> Option<()> {
        let (method_name, signature) = method;
        let (name, args) = match reference.trim().split_once('<') {
            Some((name, args)) => (name.trim(), Some(args.strip_suffix('>')?)),
            None => (reference.trim(), None),
        };
        let class = current
            .and_then(|class| jux_hir::resolve_in_class(check.db, class, name))
            .or_else(|| check.exception_class(file, name));
        let Some(class) = class else {
            return check.binary_throws(file, name, method, sets);
        };
        if !visiting.insert(class) {
            return None;
        }
        let declaration = class_members(check.db, class);
        let args: Vec<_> = args.map_or_else(Vec::new, |a| a.split(',').map(str::trim).collect());
        if declaration.type_params.len() != args.len() || args.iter().any(|a| a.contains('<')) {
            return None;
        }
        let apply = |text: &str| -> String {
            declaration
                .type_params
                .iter()
                .zip(&args)
                .find(|(p, _)| p.split_whitespace().next() == Some(text.trim()))
                .map_or_else(|| text.to_owned(), |(_, arg)| (*arg).to_owned())
        };
        let mut methods = declaration.methods.iter().filter(|m| {
            !m.constructor
                && m.name == method_name
                && !has(&m.modifiers, "private")
                && !has(&m.modifiers, "static")
                && m.type_params.is_empty()
                && signature.is_none_or(|types| {
                    m.params.len() == types.len()
                        && m.params
                            .iter()
                            .zip(types)
                            .all(|(p, ty)| same_parameter_type(&apply(&p.ty), ty))
                })
        });
        let method = methods.next();
        if method.is_some() && methods.next().is_some() {
            return None;
        }
        if let Some(method) = method {
            sets.push((
                class.file(check.db),
                method.throws.iter().map(|t| apply(t)).collect(),
            ));
        } else {
            for parent in declaration.extends.iter().chain(&declaration.implements) {
                let parent = if let Some((raw, inner)) = parent.split_once('<') {
                    let inner = inner.strip_suffix('>')?;
                    if inner.contains('<') {
                        return None;
                    }
                    format!(
                        "{}<{}>",
                        raw,
                        inner
                            .split(',')
                            .map(|arg| apply(arg.trim()))
                            .collect::<Vec<_>>()
                            .join(",")
                    )
                } else {
                    apply(parent)
                };
                Self::visit_throws(
                    check,
                    class.file(check.db),
                    &parent,
                    (method_name, signature),
                    Some(class),
                    visiting,
                    sets,
                )?;
            }
        }
        visiting.remove(&class);
        Some(())
    }

    fn binary_resource_type(
        &self,
        file: SourceFile,
        name: &str,
    ) -> Option<(String, std::sync::Arc<TypeDeclShape>)> {
        let view = file.view(self.db);
        let shape = file_decl_shape(self.db, file);
        let mut candidates = Vec::new();
        if name.contains('.') {
            candidates.push(name.to_owned());
        }
        for import in &shape.imports {
            if import.is_static {
                continue;
            }
            if import.wildcard {
                candidates.push(format!("{}.{name}", import.path));
            } else if let Some(suffix) = name.strip_prefix(simple(&import.path))
                && (suffix.is_empty() || suffix.starts_with('.'))
            {
                candidates.push(format!("{}{suffix}", import.path));
            }
        }
        if let Some(package) = &shape.package {
            candidates.push(format!("{package}.{name}"));
        }
        candidates.push(format!("java.lang.{name}"));
        candidates.into_iter().find_map(|mut candidate| {
            loop {
                if let Some(class) = jux_hir::bytecode_class_data(self.db, view, &candidate) {
                    return Some((candidate.replace('$', "."), class));
                }
                let dot = candidate.rfind('.')?;
                candidate.replace_range(dot..=dot, "$");
            }
        })
    }

    fn exception_binary_type(
        &self,
        file: SourceFile,
        name: &str,
    ) -> Option<std::sync::Arc<TypeDeclShape>> {
        self.binary_resource_type(file, name)
            .map(|(_, shape)| shape)
    }

    fn thrown_in(
        &self,
        file: SourceFile,
        node: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
    ) -> Option<Vec<(SourceFile, String)>> {
        if matches!(node.kind(), K::LambdaExpr | K::ClassBody) {
            return Some(Vec::new());
        }
        if node.kind() == K::TryStmt {
            return self.thrown_in_try(file, node, facts);
        }
        let mut result = Vec::new();
        if node.kind() == K::ThrowStmt {
            let expr = node.children().next()?;
            let precise = if expr.kind() == K::NameExpr {
                expr.first_token().and_then(|name| {
                    node.ancestors()
                        .find(|n| n.kind() == K::CatchClause)
                        .and_then(|catch| {
                            let param = catch.children().find(|p| {
                                p.kind() == K::CatchParam
                                    && p.child_tokens()
                                        .any(|t| t.kind() == K::Ident && t.text() == name.text())
                            })?;
                            self.precise_rethrow(file, &catch, &param, name.text(), facts)
                        })
                })
            } else {
                None
            };
            if let Some(precise) = precise {
                result.extend(precise);
            } else {
                let name = if expr.kind() == K::NewExpr {
                    expr.children()
                        .find(|n| n.kind() == K::ClassType)?
                        .to_full_string()
                } else {
                    facts
                        .expr_types
                        .iter()
                        .find(|(range, _, _)| *range == expr.text_range())?
                        .1
                        .clone()
                };
                result.push((file, name));
            }
        }
        if matches!(node.kind(), K::CallExpr | K::NewExpr) {
            if let Some((_, names)) = facts
                .invocation_throws
                .iter()
                .find(|(range, _)| *range == node.text_range())
            {
                let origin = facts
                    .resolved_calls
                    .iter()
                    .find(|(range, _)| *range == node.text_range())
                    .map_or(file, |(_, id)| id.class(self.db).file(self.db));
                result.extend(names.iter().cloned().map(|name| (origin, name)));
            } else if !facts
                .resolved_calls
                .iter()
                .any(|(range, _)| *range == node.text_range())
                && !facts.resolved_symbols.iter().any(|(range, symbol)| {
                    *range == node.text_range()
                        && matches!(
                            symbol,
                            jux_hir::Symbol::Method(_) | jux_hir::Symbol::Bytecode(_)
                        )
                })
            {
                if node.kind() == K::CallExpr {
                    return None;
                }
                let ty = node
                    .children()
                    .find(|n| n.kind() == K::ClassType)?
                    .to_full_string();
                if let Some(class) = self.exception_class(file, simple(&ty)) {
                    if class_members(self.db, class)
                        .methods
                        .iter()
                        .any(|m| m.constructor && !m.throws.is_empty())
                    {
                        return None;
                    }
                } else {
                    let declaration = self.exception_binary_type(file, &ty)?;
                    if declaration
                        .methods
                        .iter()
                        .any(|m| m.constructor && !m.throws.is_empty())
                    {
                        return None;
                    }
                }
            }
        }
        for child in node.children() {
            result.extend(self.thrown_in(file, &child, facts)?);
        }
        Some(result)
    }

    fn resource_exceptions(
        &self,
        file: SourceFile,
        spec: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
    ) -> Option<Vec<(SourceFile, String)>> {
        let mut result = Vec::new();
        for resource in spec.children().filter(|n| n.kind() == K::Resource) {
            let ty = if let Some(ty) = resource.children().find(|n| n.kind() == K::ClassType) {
                ty.to_full_string()
            } else {
                let expr = resource.children().next()?;
                facts
                    .expr_types
                    .iter()
                    .find(|(range, _, _)| *range == expr.text_range())?
                    .1
                    .clone()
            };
            let sets = self.inherited_exceptions(file, &ty, "close")?;
            for (origin, exceptions) in &sets {
                for exception in exceptions {
                    if sets.iter().all(|(_, allowed)| {
                        allowed
                            .iter()
                            .any(|a| self.exception_is(*origin, exception, simple(a)))
                    }) {
                        result.push((*origin, exception.clone()));
                    }
                }
            }
        }
        Some(result)
    }

    fn thrown_in_try(
        &self,
        file: SourceFile,
        node: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
    ) -> Option<Vec<(SourceFile, String)>> {
        let finally = node.children().find(|n| n.kind() == K::FinallyClause);
        if finally.as_ref().is_some_and(cannot_complete) {
            return self.thrown_in(file, finally.as_ref()?, facts);
        }
        let body = node.children().find(|n| n.kind() == K::Block)?;
        let mut result = self.thrown_in(file, &body, facts)?;
        if let Some(spec) = node.children().find(|n| n.kind() == K::ResourceSpec) {
            result.extend(self.thrown_in(file, &spec, facts)?);
            result.extend(self.resource_exceptions(file, &spec, facts)?);
        }
        let mut catch_exceptions = Vec::new();
        for catch in node.children().filter(|n| n.kind() == K::CatchClause) {
            let param = catch.children().find(|n| n.kind() == K::CatchParam)?;
            let types: Vec<_> = param
                .descendants()
                .filter(|n| n.kind() == K::ClassType)
                .map(|n| n.to_full_string())
                .collect();
            result.retain(|(origin, name)| {
                !types
                    .iter()
                    .any(|ty| self.exception_is(*origin, name, simple(ty)))
            });
            if let Some(block) = catch.children().find(|n| n.kind() == K::Block) {
                catch_exceptions.extend(self.thrown_in(file, &block, facts)?);
            }
        }
        result.extend(catch_exceptions);
        if let Some(finally) = finally {
            result.extend(self.thrown_in(file, &finally, facts)?);
        }
        Some(result)
    }

    fn precise_rethrow(
        &self,
        file: SourceFile,
        catch: &SyntaxNode,
        param: &SyntaxNode,
        variable: &str,
        facts: &jux_types::BodyInferenceResult,
    ) -> Option<Vec<(SourceFile, String)>> {
        if catch.descendants().any(|node| {
            matches!(node.kind(), K::AssignExpr | K::PrefixExpr | K::PostfixExpr)
                && node.children().next().is_some_and(|lhs| {
                    lhs.kind() == K::NameExpr
                        && lhs.first_token().is_some_and(|t| t.text() == variable)
                })
                && (node.kind() == K::AssignExpr
                    || node
                        .child_tokens()
                        .any(|t| matches!(t.kind(), K::PlusPlus | K::MinusMinus)))
        }) {
            return None;
        }
        let parent = catch.parent()?;
        let body = parent.children().find(|n| n.kind() == K::Block)?;
        let catch_types: Vec<_> = param
            .descendants()
            .filter(|n| n.kind() == K::ClassType)
            .map(|n| n.to_full_string())
            .collect();
        let earlier = earlier_catches(&parent, catch);
        let mut thrown = self.thrown_in(file, &body, facts)?;
        if let Some(spec) = parent.children().find(|n| n.kind() == K::ResourceSpec) {
            thrown.extend(self.thrown_in(file, &spec, facts)?);
            thrown.extend(self.resource_exceptions(file, &spec, facts)?);
        }
        // A throw whose static type is broader than this catch can still
        // deliver any checked subtype accepted by the catch parameter.
        for (origin, name) in &mut thrown {
            if let Some(ty) = catch_types.iter().find(|ty| {
                self.exception_is(file, simple(ty), simple(name))
                    && !self.exception_is(*origin, name, simple(ty))
            }) {
                *origin = file;
                *name = simple(ty).to_owned();
            }
        }
        thrown.retain(|(origin, name)| {
            catch_types
                .iter()
                .any(|ty| self.exception_is(*origin, name, simple(ty)))
                && !earlier
                    .iter()
                    .any(|ty| self.exception_is(*origin, name, simple(ty)))
        });
        Some(thrown)
    }

    fn report_exception(
        &mut self,
        origin: SourceFile,
        name: &str,
        site: &SyntaxNode,
        throws: &[String],
        base: jux_base::Utf8Offset,
    ) {
        if !self.handled(origin, name, site, throws) {
            self.emit(
                "type/unhandled-exception",
                format!("unreported exception {name}; must be caught or declared"),
                absolute(site.text_range(), base),
            );
        }
    }

    fn check_rethrow(
        &mut self,
        node: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        throws: &[String],
        base: jux_base::Utf8Offset,
    ) {
        let file = self.file;
        if let Some(expr) = node.children().find(|n| n.kind() == K::NameExpr)
            && let Some(token) = expr.first_token()
        {
            let catch = node
                .ancestors()
                .find(|n| n.kind() == K::CatchClause)
                .and_then(|c| {
                    c.children()
                        .find(|p| {
                            p.kind() == K::CatchParam
                                && p.child_tokens()
                                    .any(|t| t.kind() == K::Ident && t.text() == token.text())
                        })
                        .map(|p| (c, p))
                });
            if let Some((clause, param)) = catch {
                if let Some(thrown) =
                    self.precise_rethrow(file, &clause, &param, token.text(), facts)
                {
                    for (origin, ty) in thrown {
                        self.report_exception(origin, &ty, &expr, throws, base);
                    }
                } else {
                    for ty in param.descendants().filter(|n| n.kind() == K::ClassType) {
                        self.report_exception(file, &ty.to_full_string(), &expr, throws, base);
                    }
                }
            } else if let Some((_, ty, _)) = facts
                .expr_types
                .iter()
                .find(|(span, _, _)| *span == expr.text_range())
            {
                self.report_exception(file, ty, &expr, throws, base);
            }
        }
    }

    fn check_invocation_exceptions(
        &mut self,
        node: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        names: &[String],
        throws: &[String],
        base: jux_base::Utf8Offset,
    ) {
        let file = self.file;
        let db = self.db;
        let resolved = facts
            .resolved_calls
            .iter()
            .find(|(span, _)| *span == node.text_range())
            .map(|(_, id)| *id);
        let origin = resolved.map_or(file, |id| id.class(db).file(db));
        let intersection = if node.kind() == K::CallExpr && resolved.is_some() {
            node.children()
                .find(|n| n.kind() == K::FieldAccessExpr)
                .and_then(|callee| {
                    let name = callee
                        .child_tokens()
                        .filter(|t| t.kind() == K::Ident)
                        .last()?;
                    let receiver = callee.children().next()?;
                    let (_, receiver_ty, _) = facts
                        .expr_types
                        .iter()
                        .find(|(span, _, _)| *span == receiver.text_range())?;
                    let id = resolved?;
                    let shape = class_members(db, id.class(db));
                    let signature: Vec<_> = shape.methods[id.index(db) as usize]
                        .params
                        .iter()
                        .map(|p| p.ty.clone())
                        .collect();
                    self.inherited_exceptions_for_signature(
                        file,
                        receiver_ty,
                        name.text(),
                        Some(&signature),
                    )
                })
        } else {
            None
        };
        if let Some(sets) = intersection.filter(|sets| sets.len() > 1) {
            for (exception_file, candidates) in &sets {
                for name in candidates {
                    if sets.iter().all(|(_, allowed)| {
                        allowed
                            .iter()
                            .any(|target| self.exception_is(*exception_file, name, simple(target)))
                    }) {
                        self.report_exception(*exception_file, name, node, throws, base);
                    }
                }
            }
        } else {
            for name in names {
                self.report_exception(origin, name, node, throws, base);
            }
        }
    }

    fn throwable_type(&self, name: &str) -> Option<bool> {
        if self.exception_is(self.file, name, "Throwable") {
            return Some(true);
        }
        let mut file = self.file;
        let mut name = name.to_owned();
        let mut seen = FxHashSet::default();
        loop {
            if matches!(
                simple(&name),
                "Object" | "String" | "Integer" | "Long" | "Runnable"
            ) {
                return Some(false);
            }
            let class = self.exception_class(file, simple(&name))?;
            if !seen.insert(class) {
                return None;
            }
            file = class.file(self.db);
            let shape = class_members(self.db, class);
            let Some(parent) = shape.extends.first() else {
                return Some(false);
            };
            name.clone_from(parent);
        }
    }

    fn catch_thrown(
        &self,
        parent: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
    ) -> Option<Vec<(SourceFile, String)>> {
        let body = parent.children().find(|n| n.kind() == K::Block)?;
        let mut thrown = self.thrown_in(self.file, &body, facts)?;
        if let Some(spec) = parent.children().find(|n| n.kind() == K::ResourceSpec) {
            thrown.extend(self.thrown_in(self.file, &spec, facts)?);
            thrown.extend(self.resource_exceptions(self.file, &spec, facts)?);
        }
        Some(thrown)
    }

    fn check_catches(
        &mut self,
        root: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
    ) {
        for catch in root.descendants().filter(|n| n.kind() == K::CatchClause) {
            let Some(param) = catch.children().find(|n| n.kind() == K::CatchParam) else {
                continue;
            };
            let Some(name) = param.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            let types: Vec<_> = param
                .descendants()
                .filter(|n| n.kind() == K::ClassType)
                .collect();
            let Some(parent) = catch.parent() else {
                continue;
            };
            let earlier = earlier_catches(&parent, &catch);
            let mut thrown = self.catch_thrown(&parent, facts);
            if let Some(exceptions) = &mut thrown {
                exceptions.retain(|(origin, name)| {
                    !earlier
                        .iter()
                        .any(|previous| self.exception_is(*origin, name, simple(previous)))
                });
            }
            for (index, ty) in types.iter().enumerate() {
                let text = ty.to_full_string();
                let target = simple(&text);
                if self.throwable_type(target) == Some(false) {
                    self.emit(
                        "type/invalid-catch-type",
                        format!("{target} is not a Throwable"),
                        absolute(ty.text_range(), base),
                    );
                    continue;
                }
                if types[..index].iter().any(|other| {
                    let other = other.to_full_string();
                    self.exception_is(self.file, target, simple(&other))
                        || self.exception_is(self.file, simple(&other), target)
                }) {
                    self.emit(
                        "type/related-multicatch",
                        "multi-catch alternatives cannot be related by inheritance",
                        absolute(ty.text_range(), base),
                    );
                }
                let dominated = earlier
                    .iter()
                    .any(|previous| self.exception_is(self.file, target, simple(previous)));
                let impossible = self.exception_is(self.file, target, "checked")
                    && !self.exception_is(self.file, target, "RuntimeException")
                    && !self.exception_is(self.file, target, "Error")
                    && !self.exception_is(self.file, "RuntimeException", target)
                    && !self.exception_is(self.file, "Error", target)
                    && thrown.as_ref().is_some_and(|exceptions| {
                        !exceptions.iter().any(|(origin, exception)| {
                            self.exception_is(*origin, exception, target)
                                || self.exception_is(self.file, target, simple(exception))
                        })
                    });
                if dominated || impossible {
                    self.emit(
                        "type/unreachable-catch",
                        format!("exception {target} is not catchable here"),
                        absolute(ty.text_range(), base),
                    );
                }
            }
            let is_final = types.len() > 1
                || param
                    .descendants()
                    .any(|n| n.child_tokens().any(|t| t.kind() == K::FinalKw))
                || param.child_tokens().any(|t| t.kind() == K::FinalKw);
            if is_final {
                for assignment in catch
                    .descendants()
                    .filter(|n| matches!(n.kind(), K::AssignExpr | K::PrefixExpr | K::PostfixExpr))
                {
                    let mutation = assignment.kind() == K::AssignExpr
                        || assignment
                            .child_tokens()
                            .any(|t| matches!(t.kind(), K::PlusPlus | K::MinusMinus));
                    if mutation
                        && let Some(lhs) = assignment.children().next()
                        && lhs.kind() == K::NameExpr
                        && lhs.first_token().is_some_and(|t| t.text() == name.text())
                    {
                        self.emit(
                            "type/reassigned-final-variable",
                            format!("cannot assign to final exception parameter {}", name.text()),
                            absolute(lhs.text_range(), base),
                        );
                    }
                }
            }
        }
    }

    fn class_field(&self, class: ClassId, name: &str) -> Option<(String, bool)> {
        enum Node {
            Source(ClassId),
            Binary(std::sync::Arc<TypeDeclShape>),
        }
        let db = self.db;
        let mut stack = vec![Node::Source(class)];
        let mut seen_sources = FxHashSet::default();
        let mut seen_binary = FxHashSet::default();
        while let Some(node) = stack.pop() {
            match node {
                Node::Source(id) => {
                    if !seen_sources.insert(id) {
                        continue;
                    }
                    let shape = class_members(db, id);
                    if let Some(field) = shape.fields.iter().find(|field| field.name == name) {
                        return Some((field.ty.clone(), has(&field.modifiers, "final")));
                    }
                    for parent in shape.extends.iter().chain(&shape.implements) {
                        let raw = raw_type_name(parent);
                        if let Some(parent) = resolve_in_class(db, id, &raw) {
                            stack.push(Node::Source(parent));
                        } else if let Some(parent) = self.exception_binary_type(id.file(db), &raw) {
                            stack.push(Node::Binary(parent));
                        }
                    }
                }
                Node::Binary(shape) => {
                    let key = std::sync::Arc::as_ptr(&shape) as usize;
                    if !seen_binary.insert(key) {
                        continue;
                    }
                    if let Some(field) = shape.fields.iter().find(|field| field.name == name) {
                        return Some((field.ty.clone(), has(&field.modifiers, "final")));
                    }
                    for parent in shape.extends.iter().chain(&shape.implements) {
                        let raw = raw_type_name(parent);
                        if let Some(parent) = self.exception_binary_type(self.file, &raw) {
                            stack.push(Node::Binary(parent));
                        }
                    }
                }
            }
        }
        None
    }

    fn class_has_field(&self, class: Option<ClassId>, owner: &TypeDeclShape, name: &str) -> bool {
        if let Some(class) = class
            && self.class_field(class, name).is_some()
        {
            return true;
        }
        owner.fields.iter().any(|field| field.name == name)
    }

    fn source_resource_type(&self, class: ClassId) -> Option<bool> {
        enum Node {
            Source(ClassId),
            Binary(std::sync::Arc<TypeDeclShape>),
        }
        let db = self.db;
        let mut stack = vec![Node::Source(class)];
        let mut seen_sources = FxHashSet::default();
        let mut seen_binary = FxHashSet::default();
        let mut unknown = false;
        while let Some(node) = stack.pop() {
            match node {
                Node::Source(id) => {
                    if !seen_sources.insert(id) {
                        continue;
                    }
                    let shape = class_members(db, id);
                    for parent in shape.extends.iter().chain(&shape.implements) {
                        let raw = raw_type_name(parent);
                        if let Some(parent) = resolve_in_class(db, id, &raw) {
                            stack.push(Node::Source(parent));
                        } else if let Some((fqn, parent)) =
                            self.binary_resource_type(id.file(db), &raw)
                        {
                            if is_closeable_fqn(&fqn) {
                                return Some(true);
                            }
                            stack.push(Node::Binary(parent));
                        } else if is_closeable_identity(&raw) {
                            return Some(true);
                        } else if !known_non_resource(&raw) {
                            unknown = true;
                        }
                    }
                }
                Node::Binary(shape) => {
                    let key = std::sync::Arc::as_ptr(&shape) as usize;
                    if !seen_binary.insert(key) {
                        continue;
                    }
                    for parent in shape.extends.iter().chain(&shape.implements) {
                        let raw = raw_type_name(parent);
                        if let Some((fqn, parent)) = self.binary_resource_type(self.file, &raw) {
                            if is_closeable_fqn(&fqn) {
                                return Some(true);
                            }
                            stack.push(Node::Binary(parent));
                        } else if is_closeable_identity(&raw) {
                            return Some(true);
                        } else if !known_non_resource(&raw) {
                            unknown = true;
                        }
                    }
                }
            }
        }
        (!unknown).then_some(false)
    }

    fn resource_type(
        &self,
        name: &str,
        parameters: &[String],
        context: Option<ClassId>,
    ) -> Option<bool> {
        let raw = raw_type_name(name);
        if raw.is_empty() {
            return None;
        }
        if let Some(parameter) = parameters
            .iter()
            .find(|p| p.split_whitespace().next() == Some(raw.as_str()))
        {
            let Some((_, bounds)) = parameter.split_once("extends") else {
                return Some(false);
            };
            let mut unknown = false;
            for bound in bounds.split('&') {
                match self.resource_type(bound, &[], context) {
                    Some(true) => return Some(true),
                    None => unknown = true,
                    Some(false) => {}
                }
            }
            return (!unknown).then_some(false);
        }
        if raw.ends_with("[]")
            || matches!(
                simple(&raw),
                "boolean"
                    | "byte"
                    | "short"
                    | "char"
                    | "int"
                    | "long"
                    | "float"
                    | "double"
                    | "void"
            )
        {
            return Some(false);
        }
        let source = context
            .and_then(|class| resolve_in_class(self.db, class, &raw))
            .or_else(|| resolve_class(self.db, self.file, &raw))
            .or_else(|| self.exception_class(self.file, &raw));
        if let Some(class) = source {
            return self.source_resource_type(class);
        }
        if let Some((fqn, binary)) = self.binary_resource_type(self.file, &raw) {
            if is_closeable_fqn(&fqn) {
                return Some(true);
            }
            let mut stack = vec![binary];
            let mut seen = FxHashSet::default();
            let mut unknown = false;
            while let Some(shape) = stack.pop() {
                let key = std::sync::Arc::as_ptr(&shape) as usize;
                if !seen.insert(key) {
                    continue;
                }
                for parent in shape.extends.iter().chain(&shape.implements) {
                    let raw = raw_type_name(parent);
                    if let Some((fqn, parent)) = self.binary_resource_type(self.file, &raw) {
                        if is_closeable_fqn(&fqn) {
                            return Some(true);
                        }
                        stack.push(parent);
                    } else if is_closeable_identity(&raw) {
                        return Some(true);
                    } else if !known_non_resource(&raw) {
                        unknown = true;
                    }
                }
            }
            return (!unknown).then_some(false);
        }
        if is_closeable_identity(&raw) {
            return Some(true);
        }
        if known_non_resource(&raw) {
            return Some(false);
        }
        None
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "resource checks thread body inference and declaration context"
    )]
    fn check_resource_expression(
        &mut self,
        root: &SyntaxNode,
        resource: &SyntaxNode,
        owner: &TypeDeclShape,
        class: Option<ClassId>,
        method: &jux_stub::MethodDeclShape,
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
    ) {
        if resource.children().any(|n| n.kind() == K::VarDeclarator) {
            return;
        }
        let Some(expr) = resource.children().next() else {
            return;
        };
        if !matches!(expr.kind(), K::NameExpr | K::FieldAccessExpr) {
            self.emit(
                "type/invalid-resource-expression",
                "resource must be a variable access",
                absolute(expr.text_range(), base),
            );
            return;
        }
        if expr.kind() == K::FieldAccessExpr
            && let Some((_, jux_hir::Symbol::Field(id))) = facts
                .resolved_symbols
                .iter()
                .find(|(range, _)| *range == expr.text_range())
            && let Some(field) = class_members(self.db, id.class(self.db))
                .fields
                .get(id.index(self.db) as usize)
            && !has(&field.modifiers, "final")
        {
            self.emit(
                "type/non-final-resource",
                "resource field is not final",
                absolute(expr.text_range(), base),
            );
        }
        if expr.kind() == K::NameExpr
            && let Some(name) = expr.first_token()
        {
            let declaration = root.descendants().find(|n| {
                n.kind() == K::VarDeclarator
                    && n.child_tokens()
                        .any(|t| t.kind() == K::Ident && t.text() == name.text())
            });
            let mutations = root
                .descendants()
                .filter(|n| matches!(n.kind(), K::AssignExpr | K::PrefixExpr | K::PostfixExpr))
                .filter(|n| {
                    let changes = n.kind() == K::AssignExpr
                        || n.child_tokens()
                            .any(|t| matches!(t.kind(), K::PlusPlus | K::MinusMinus));
                    changes
                        && n.children().next().is_some_and(|lhs| {
                            lhs.kind() == K::NameExpr
                                && lhs.first_token().is_some_and(|t| t.text() == name.text())
                        })
                })
                .count();
            let permitted = usize::from(
                declaration
                    .as_ref()
                    .is_some_and(|d| d.children().next().is_none()),
            );
            let field_final = class
                .and_then(|class| self.class_field(class, name.text()))
                .map(|(_, final_flag)| final_flag)
                .or_else(|| {
                    owner
                        .fields
                        .iter()
                        .find(|f| f.name == name.text())
                        .map(|f| has(&f.modifiers, "final"))
                });
            let nonfinal_field = field_final == Some(false)
                && declaration.is_none()
                && !method.params.iter().any(|p| p.name == name.text());
            if mutations > permitted || nonfinal_field {
                self.emit(
                    "type/non-final-resource",
                    format!("resource {} is not effectively final", name.text()),
                    absolute(expr.text_range(), base),
                );
            }
        }
    }

    fn check_declared_resource_body(
        &mut self,
        body: &SyntaxNode,
        name: &str,
        base: jux_base::Utf8Offset,
    ) {
        for nested in body
            .descendants()
            .filter(|n| {
                matches!(
                    n.kind(),
                    K::VarDeclarator | K::CatchParam | K::EnhancedForStmt | K::TypePattern
                )
            })
            .filter(|n| {
                !n.ancestors()
                    .take_while(|a| a != body)
                    .any(|a| a.kind() == K::ClassBody)
            })
        {
            if binding_name(&nested).as_deref() == Some(name) {
                let token = nested
                    .child_tokens()
                    .find(|t| t.kind() == K::Ident && t.text() == name)
                    .map_or_else(|| nested.text_range(), |t| t.text_range());
                self.emit(
                    "type/duplicate-resource",
                    format!("variable {name} conflicts with a resource"),
                    absolute(token, base),
                );
            }
        }
        for assignment in body
            .descendants()
            .filter(|n| matches!(n.kind(), K::AssignExpr | K::PrefixExpr | K::PostfixExpr))
            .filter(|n| {
                !n.ancestors()
                    .take_while(|a| a != body)
                    .any(|a| a.kind() == K::ClassBody)
            })
        {
            let changes = assignment.kind() == K::AssignExpr
                || assignment
                    .child_tokens()
                    .any(|t| matches!(t.kind(), K::PlusPlus | K::MinusMinus));
            if changes
                && let Some(lhs) = assignment.children().next()
                && lhs.kind() == K::NameExpr
                && lhs.first_token().is_some_and(|t| t.text() == name)
            {
                self.emit(
                    "type/reassigned-final-variable",
                    format!("resource {name} is implicitly final"),
                    absolute(lhs.text_range(), base),
                );
            }
        }
    }

    fn check_resource_clauses(
        &mut self,
        statement: &SyntaxNode,
        owner: &TypeDeclShape,
        class: Option<ClassId>,
        method: &jux_stub::MethodDeclShape,
        name: &str,
        base: jux_base::Utf8Offset,
    ) {
        let field = self.class_has_field(class, owner, name);
        let parameter = method.params.iter().any(|param| param.name == name);
        for clause in statement
            .children()
            .filter(|n| matches!(n.kind(), K::CatchClause | K::FinallyClause))
        {
            let Some(body) = clause.children().find(|n| n.kind() == K::Block) else {
                continue;
            };
            for reference in body.descendants().filter(|n| {
                n.kind() == K::NameExpr && n.first_token().is_some_and(|t| t.text() == name)
            }) {
                if field || parameter || lexically_bound(&reference, name) {
                    continue;
                }
                self.emit(
                    "name/unresolved",
                    format!("resource {name} is out of scope"),
                    absolute(reference.text_range(), base),
                );
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "resource checks thread body inference and declaration context"
    )]
    fn check_resource_scope(
        &mut self,
        root: &SyntaxNode,
        statement: &SyntaxNode,
        spec: &SyntaxNode,
        method: &jux_stub::MethodDeclShape,
        owner: &TypeDeclShape,
        class: Option<ClassId>,
        base: jux_base::Utf8Offset,
    ) {
        let Some(body) = statement.children().find(|n| n.kind() == K::Block) else {
            return;
        };
        for resource in spec.children().filter(|n| n.kind() == K::Resource) {
            let Some(decl) = resource.children().find(|n| n.kind() == K::VarDeclarator) else {
                if let Some(expr) = resource.children().find(|n| n.kind() == K::NameExpr)
                    && let Some(name) = expr.first_token()
                    && (method.params.iter().any(|p| p.name == name.text())
                        || root.descendants().any(|n| {
                            n.kind() == K::VarDeclarator
                                && n.text_range().start() < statement.text_range().start()
                                && n.child_tokens()
                                    .any(|t| t.kind() == K::Ident && t.text() == name.text())
                        })
                        || self.class_has_field(class, owner, name.text()))
                {
                    for nested in body
                        .descendants()
                        .filter(|n| {
                            matches!(
                                n.kind(),
                                K::VarDeclarator
                                    | K::CatchParam
                                    | K::EnhancedForStmt
                                    | K::TypePattern
                            )
                        })
                        .filter(|n| {
                            !n.ancestors()
                                .take_while(|a| a != &body)
                                .any(|a| a.kind() == K::ClassBody)
                        })
                    {
                        if binding_name(&nested).as_deref() == Some(name.text()) {
                            let token = nested
                                .child_tokens()
                                .find(|t| t.kind() == K::Ident && t.text() == name.text())
                                .map_or_else(|| nested.text_range(), |t| t.text_range());
                            self.emit(
                                "type/duplicate-resource",
                                format!("variable {} conflicts with a local variable", name.text()),
                                absolute(token, base),
                            );
                        }
                    }
                }
                continue;
            };
            let Some(name) = decl.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            let previous_local = root
                .descendants()
                .filter(|n| {
                    matches!(
                        n.kind(),
                        K::VarDeclarator | K::CatchParam | K::EnhancedForStmt | K::TypePattern
                    ) && n.text_range().start() < statement.text_range().start()
                })
                .any(|n| {
                    binding_name(&n).as_deref() == Some(name.text())
                        && n.ancestors()
                            .find(|a| {
                                matches!(
                                    a.kind(),
                                    K::Block
                                        | K::ForStmt
                                        | K::EnhancedForStmt
                                        | K::CatchClause
                                        | K::ResourceSpec
                                )
                            })
                            .is_some_and(|scope| statement.ancestors().any(|a| a == scope))
                });
            if previous_local || method.params.iter().any(|p| p.name == name.text()) {
                self.emit(
                    "type/duplicate-resource",
                    format!("resource {} conflicts with a local variable", name.text()),
                    absolute(name.text_range(), base),
                );
            }
            self.check_declared_resource_body(&body, name.text(), base);
            self.check_resource_clauses(statement, owner, class, method, name.text(), base);
        }
    }

    fn check_resource_type_and_close(
        &mut self,
        resource: &SyntaxNode,
        method: &jux_stub::MethodDeclShape,
        owner: &TypeDeclShape,
        class: Option<ClassId>,
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
    ) {
        let type_node = resource
            .children()
            .find(|n| matches!(n.kind(), K::ClassType | K::PrimitiveType));
        let decl = resource.children().find(|n| n.kind() == K::VarDeclarator);
        let expr = resource
            .children()
            .find(|n| matches!(n.kind(), K::NameExpr | K::FieldAccessExpr))
            .or_else(|| {
                decl.as_ref()
                    .and_then(|decl| decl.children().find(|n| !matches!(n.kind(), K::ArrayDim)))
            });
        let inferred = |expr: &SyntaxNode| {
            facts
                .expr_types
                .iter()
                .find(|(range, _, _)| *range == expr.text_range())
                .map(|(_, ty, _)| ty.clone())
        };
        let text = type_node
            .as_ref()
            .map(SyntaxNode::to_full_string)
            .or_else(|| {
                let expr = expr.as_ref()?;
                inferred(expr)
                    .or_else(|| {
                        method
                            .params
                            .iter()
                            .find(|p| expr.first_token().is_some_and(|t| t.text() == p.name))
                            .map(|p| p.ty.clone())
                    })
                    .or_else(|| {
                        let name = expr.first_token()?.text().to_owned();
                        class
                            .and_then(|class| self.class_field(class, &name))
                            .map(|(ty, _)| ty)
                    })
            });
        let Some(text) = text else { return };
        if text.trim() == "var" {
            return;
        }
        let parameters: Vec<_> = owner
            .type_params
            .iter()
            .chain(&method.type_params)
            .cloned()
            .collect();
        if self.resource_type(&text, &parameters, class) == Some(false) {
            let range = type_node
                .as_ref()
                .or(expr.as_ref())
                .map_or(resource.text_range(), SyntaxNode::text_range);
            self.emit(
                "type/not-auto-closeable",
                format!("resource type {text} is not AutoCloseable"),
                absolute(range, base),
            );
            return;
        }
        if let Some(sets) = self.inherited_exceptions(self.file, &text, "close") {
            for (origin, exceptions) in &sets {
                for exception in exceptions {
                    if sets.iter().all(|(_, allowed)| {
                        allowed
                            .iter()
                            .any(|a| self.exception_is(*origin, exception, simple(a)))
                    }) {
                        self.report_exception(*origin, exception, resource, &method.throws, base);
                    }
                }
            }
        } else if matches!(simple(&text), "AutoCloseable" | "Closeable") {
            let exception = if simple(&text) == "Closeable" {
                "IOException"
            } else {
                "Exception"
            };
            self.report_exception(self.file, exception, resource, &method.throws, base);
        }
    }

    fn check_resources(
        &mut self,
        root: &SyntaxNode,
        method: &jux_stub::MethodDeclShape,
        owner: &TypeDeclShape,
        class: Option<ClassId>,
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
    ) {
        for statement in root.descendants().filter(|n| n.kind() == K::TryStmt) {
            let Some(spec) = statement.children().find(|n| n.kind() == K::ResourceSpec) else {
                if !statement
                    .children()
                    .any(|n| matches!(n.kind(), K::CatchClause | K::FinallyClause))
                {
                    self.emit(
                        "type/invalid-try",
                        "try requires a catch, finally, or resources",
                        absolute(statement.text_range(), base),
                    );
                }
                continue;
            };
            self.check_resource_scope(root, &statement, &spec, method, owner, class, base);
            let mut names = FxHashSet::default();
            for resource in spec.children().filter(|n| n.kind() == K::Resource) {
                if self
                    .file
                    .view(self.db)
                    .config(self.db)
                    .source_level
                    .feature()
                    < 9
                    && !resource.children().any(|n| n.kind() == K::VarDeclarator)
                {
                    self.emit(
                        "semantic/unsupported-feature",
                        "existing variables as resources require Java 9 or later",
                        absolute(resource.text_range(), base),
                    );
                }
                if let Some(decl) = resource.children().find(|n| n.kind() == K::VarDeclarator)
                    && let Some(name) = decl.child_tokens().find(|t| t.kind() == K::Ident)
                    && !names.insert(name.text().to_owned())
                {
                    self.emit(
                        "type/duplicate-resource",
                        format!("duplicate resource {}", name.text()),
                        absolute(name.text_range(), base),
                    );
                }
                self.check_resource_expression(root, &resource, owner, class, method, facts, base);
                self.check_resource_type_and_close(&resource, method, owner, class, facts, base);
            }
        }
    }

    fn check_switch_local_reads(&mut self, root: &SyntaxNode, base: jux_base::Utf8Offset) {
        for block in root.descendants().filter(|n| n.kind() == K::SwitchBlock) {
            let mut earlier = FxHashSet::default();
            for group in block.children().filter(|n| n.kind() == K::SwitchGroup) {
                for label in group.children().filter(|n| n.kind() == K::SwitchLabel) {
                    for reference in label.descendants().filter(|n| n.kind() == K::NameExpr) {
                        if let Some(name) = reference.first_token()
                            && earlier.contains(name.text())
                        {
                            self.emit(
                                "type/unassigned-local",
                                format!("variable {} might not have been initialized", name.text()),
                                absolute(reference.text_range(), base),
                            );
                        }
                    }
                }
                for declaration in group.children().filter(|n| n.kind() == K::LocalVarDeclStmt) {
                    for variable in declaration
                        .children()
                        .filter(|n| n.kind() == K::VarDeclarator)
                    {
                        if let Some(name) = variable.child_tokens().find(|t| t.kind() == K::Ident) {
                            earlier.insert(name.text().to_owned());
                        }
                    }
                }
            }
        }
    }

    fn lambda_target(
        &self,
        lambda: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
    ) -> Option<String> {
        let mut node = lambda.clone();
        loop {
            let parent = node.parent()?;
            match parent.kind() {
                K::ParenExpr => node = parent,
                K::VarDeclarator => {
                    let declaration = parent.parent()?;
                    return declaration
                        .children()
                        .find(|n| n.kind() == K::ClassType)
                        .map(|n| n.to_full_string());
                }
                K::ArgList => {
                    let index = parent.children().position(|n| n == node)?;
                    let call = parent.parent()?;
                    let (_, method) = facts
                        .resolved_calls
                        .iter()
                        .find(|(range, _)| *range == call.text_range())?;
                    return class_members(self.db, method.class(self.db))
                        .methods
                        .get(method.index(self.db) as usize)?
                        .params
                        .get(index)
                        .map(|p| p.ty.clone());
                }
                K::CastExpr => {
                    return parent
                        .children()
                        .find(|n| n.kind() == K::ClassType)
                        .map(|n| n.to_full_string());
                }
                _ => return None,
            }
        }
    }

    fn lambda_inference_bound(
        &self,
        lambda: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        variable: &str,
    ) -> Option<String> {
        let mut argument = lambda.clone();
        while argument.parent().is_some_and(|n| n.kind() == K::ParenExpr) {
            argument = argument.parent()?;
        }
        let arguments = argument.parent()?;
        if arguments.kind() != K::ArgList {
            return None;
        }
        let index = arguments.children().position(|n| n == argument)?;
        let call = arguments.parent()?;
        if call
            .children()
            .filter(|n| n.kind() != K::ArgList)
            .any(|n| n.descendants().any(|d| d.kind() == K::TypeArgList))
        {
            return None;
        }
        let (_, id) = facts
            .resolved_calls
            .iter()
            .find(|(range, _)| *range == call.text_range())?;
        let shape = class_members(self.db, id.class(self.db));
        let method = shape.methods.get(id.index(self.db) as usize)?;
        let parameter = method
            .type_params
            .iter()
            .find(|p| p.split_whitespace().next() == Some(variable))?;
        let mentions = |text: &str| {
            text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
                .any(|word| word == variable)
        };
        if mentions(&method.return_type)
            || method
                .params
                .iter()
                .enumerate()
                .any(|(i, p)| i != index && mentions(&p.ty))
        {
            return None;
        }
        let (_, bound) = parameter.split_once("extends")?;
        Some(bound.split('&').next()?.trim().to_owned())
    }

    fn lambda_throws(
        &self,
        lambda: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
    ) -> Option<Vec<String>> {
        let target = self.lambda_target(lambda, facts)?;
        let raw = simple(&target);
        let shape = self
            .exception_class(self.file, raw)
            .map(|class| class_members(self.db, class).clone())
            .or_else(|| {
                self.exception_binary_type(self.file, raw)
                    .map(|shape| (*shape).clone())
            })?;
        let mut stack = vec![shape];
        let mut seen = FxHashSet::default();
        let mut names = FxHashSet::default();
        while let Some(shape) = stack.pop() {
            if !seen.insert(shape.name.clone()) {
                continue;
            }
            for method in &shape.methods {
                if !method.constructor
                    && !has(&method.modifiers, "static")
                    && !has(&method.modifiers, "default")
                    && !has(&method.modifiers, "private")
                {
                    names.insert(method.name.clone());
                }
            }
            for parent in shape.extends.iter().chain(&shape.implements) {
                let name = simple(parent);
                if let Some(class) = self.exception_class(self.file, name) {
                    stack.push(class_members(self.db, class).clone());
                } else if let Some(binary) = self.exception_binary_type(self.file, name) {
                    stack.push((*binary).clone());
                }
            }
        }
        if names.len() != 1 {
            return None;
        }
        let method = names.into_iter().next()?;
        let mut sets = self.inherited_exceptions(self.file, &target, &method)?;
        for (_, candidates) in &mut sets {
            for candidate in candidates {
                if let Some(bound) = self.lambda_inference_bound(lambda, facts, candidate) {
                    *candidate = bound;
                }
            }
        }
        let mut allowed = Vec::new();
        for (origin, candidates) in &sets {
            for candidate in candidates {
                if sets.iter().all(|(_, group)| {
                    group
                        .iter()
                        .any(|other| self.exception_is(*origin, candidate, simple(other)))
                }) {
                    allowed.push(candidate.clone());
                }
            }
        }
        Some(allowed)
    }

    fn local_default_constructor_exceptions(
        &mut self,
        root: &SyntaxNode,
        base: jux_base::Utf8Offset,
    ) {
        for class in root.descendants().filter(|n| n.kind() == K::ClassDecl) {
            let Some(body) = class.children().find(|n| n.kind() == K::ClassBody) else {
                continue;
            };
            if body.children().any(|n| n.kind() == K::ConstructorDecl) {
                continue;
            }
            let Some(parent) = class
                .children()
                .find(|n| n.kind() == K::ExtendsClause)
                .and_then(|n| n.children().find(|n| n.kind() == K::ClassType))
            else {
                continue;
            };
            let spelling = parent.to_full_string();
            let Some(superclass) = self.exception_class(self.file, simple(spelling.trim())) else {
                continue;
            };
            let members = class_members(self.db, superclass);
            let Some(constructor) = members
                .methods
                .iter()
                .find(|m| m.constructor && m.params.is_empty())
            else {
                continue;
            };
            let Some(name) = class.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            for exception in &constructor.throws {
                let origin = superclass.file(self.db);
                if self.exception_is(origin, exception, "checked")
                    && !self.exception_is(origin, exception, "RuntimeException")
                    && !self.exception_is(origin, exception, "Error")
                {
                    self.emit(
                        "type/unhandled-exception",
                        format!("unreported exception {exception}; must be caught or declared"),
                        absolute(name.text_range(), base),
                    );
                }
            }
        }
    }

    pub(super) fn exceptions(&mut self, ty: &TypeDeclShape) {
        let db = self.db;
        let file = self.file;
        let map = file_source_map(db, file);
        for method in &ty.methods {
            let Some(index) = method.body else { continue };
            if method
                .annotations
                .iter()
                .any(|a| a.contains("SneakyThrows"))
            {
                continue;
            }
            let body = BodyId::new(db, file, index);
            let root = &lower_body_hir(db, body).root;
            let facts = jux_types::infer_body(db, body);
            let base = map.body_anchors[index as usize].base;
            self.local_default_constructor_exceptions(root, base);
            self.check_catches(root, facts, base);
            let owner = ClassId::new(db, file, map.body_anchors[index as usize].owner);
            self.check_resources(root, method, ty, Some(owner), facts, base);
            self.check_switch_local_reads(root, base);
            for node in root
                .descendants()
                .filter(|n| matches!(n.kind(), K::ThrowStmt | K::CallExpr | K::NewExpr))
            {
                let lambda = node
                    .ancestors()
                    .take_while(|n| n.kind() != K::ClassBody)
                    .find(|n| n.kind() == K::LambdaExpr);
                let lambda_throws = if let Some(lambda) = lambda {
                    let Some(throws) = self.lambda_throws(&lambda, facts) else {
                        continue;
                    };
                    Some(throws)
                } else {
                    None
                };
                let throws = lambda_throws.as_deref().unwrap_or(&method.throws);
                if node.kind() == K::ThrowStmt {
                    let Some(new) = node.children().find(|n| n.kind() == K::NewExpr) else {
                        self.check_rethrow(&node, facts, throws, base);
                        continue;
                    };
                    let Some(ty) = new.children().find(|n| n.kind() == K::ClassType) else {
                        continue;
                    };
                    let name = ty.to_full_string();
                    let simple_name = simple(&name);
                    if matches!(
                        simple_name,
                        "Exception"
                            | "Throwable"
                            | "IOException"
                            | "FileNotFoundException"
                            | "SQLException"
                            | "InterruptedException"
                            | "ReflectiveOperationException"
                            | "ClassNotFoundException"
                    ) || self.exception_class(file, simple_name).is_some()
                    {
                        self.report_exception(file, simple_name, &ty, throws, base);
                    }
                } else if let Some((_, names)) = facts
                    .invocation_throws
                    .iter()
                    .find(|(span, _)| *span == node.text_range())
                {
                    self.check_invocation_exceptions(&node, facts, names, throws, base);
                }
            }
        }
    }
}
