//! Primitive promotions, array creation/access and evaluation-context conversions.

use super::{Checker, Nullness, expression, name, primitive, type_node};
use crate::relation::unbox;
use jux_diagnostics::Severity;
use jux_syntax::{SyntaxKind as K, SyntaxNode};

type ValueType = (String, Nullness);
fn numeric(ty: &str) -> Option<&str> {
    let t = unbox(ty).unwrap_or(ty);
    (primitive(t) && t != "boolean").then_some(t)
}
fn unary_promotion(ty: &str) -> &str {
    match ty {
        "char" | "short" | "byte" => "int",
        _ => ty,
    }
}

pub(super) fn numeric_promotion(left: &str, right: &str) -> Option<&'static str> {
    let left = numeric(left)?;
    let right = numeric(right)?;
    Some(
        ["double", "float", "long"]
            .into_iter()
            .find(|t| *t == left || *t == right)
            .unwrap_or("int"),
    )
}

impl Checker<'_> {
    pub(super) fn promoted(
        &mut self,
        node: &SyntaxNode,
        left: &SyntaxNode,
        l: ValueType,
        right: &SyntaxNode,
        r: ValueType,
    ) -> ValueType {
        let op = node.child_tokens().next().map(|t| t.kind());
        let ((lt, ln), (rt, rn)) = (l, r);
        if lt == "void" || rt == "void" {
            self.report(
                "type/invalid-operands",
                "a void method invocation does not produce a value",
                node,
                Severity::Error,
            );
            return (String::new(), Nullness::Unspecified);
        }
        if op == Some(K::Plus)
            && [lt.as_str(), rt.as_str()]
                .iter()
                .any(|s| matches!(*s, "String" | "java.lang.String"))
        {
            return ("String".into(), Nullness::NonNull);
        }
        if unbox(&lt).is_some() {
            self.dereference(ln, left);
        }
        if unbox(&rt).is_some() {
            self.dereference(rn, right);
        }
        let comparison = matches!(op, Some(K::Gt | K::Lt | K::GtEq | K::LtEq));
        let boolean = |s: &str| s == "boolean" || unbox(s) == Some("boolean");
        let both_boolean = boolean(&lt) && boolean(&rt);
        let both_known = |ty: &str| {
            primitive(ty)
                || unbox(ty).is_some()
                || matches!(
                    ty,
                    "String" | "java.lang.String" | "null" | "Object" | "java.lang.Object"
                )
                || jux_hir::resolve_in_class(self.db, self.class, super::raw_type(ty)).is_some()
        };
        let promoted = numeric_promotion(&lt, &rt);
        let integral = |s: &str| numeric(s).is_some_and(|s| !matches!(s, "double" | "float"));
        let ty = match op {
            Some(K::PipePipe | K::AmpAmp) => both_boolean.then_some("boolean"),
            Some(K::Pipe | K::Amp | K::Caret) if both_boolean => Some("boolean"),
            Some(K::Pipe | K::Amp | K::Caret) => {
                promoted.filter(|_| integral(&lt) && integral(&rt))
            }
            Some(K::Shl | K::Shr | K::Ushr) => numeric(&lt)
                .map(unary_promotion)
                .filter(|_| integral(&lt) && integral(&rt)),
            _ if comparison => promoted.map(|_| "boolean"),
            _ => promoted,
        };
        if let Some(ty) = ty {
            return (ty.to_owned(), Nullness::NonNull);
        }
        if comparison && (lt.is_empty() || rt.is_empty()) {
            return ("boolean".into(), Nullness::NonNull);
        }
        if both_known(&lt) && both_known(&rt) {
            self.report(
                "type/invalid-operands",
                format!("invalid operand types {lt} and {rt}"),
                node,
                Severity::Error,
            );
        }
        (String::new(), Nullness::Unspecified)
    }
    pub(super) fn unary(&mut self, node: &SyntaxNode) -> ValueType {
        let Some(operand) = node.children().find(expression) else {
            return (String::new(), Nullness::Unspecified);
        };
        let (ty, nullness) = self.expr(&operand);
        if unbox(&ty).is_some() {
            self.dereference(nullness, &operand);
        }
        let op = node.child_tokens().next().map(|t| t.kind());
        let unboxed = unbox(&ty).unwrap_or(&ty);
        let valid = match op {
            Some(K::Bang) => Some(unboxed == "boolean"),
            Some(K::Plus | K::Minus) => Some(numeric(&ty).is_some()),
            Some(K::Tilde) => Some(numeric(&ty).is_some_and(|t| !matches!(t, "float" | "double"))),
            _ => None,
        };
        if valid == Some(false)
            && (primitive(&ty)
                || unbox(&ty).is_some()
                || matches!(ty.as_str(), "String" | "java.lang.String" | "null")
                || super::binary_type(self.db, self.body.file(self.db), super::raw_type(&ty))
                    .is_some()
                || super::scoped_class(
                    self.db,
                    self.body.file(self.db),
                    Some(self.class),
                    super::raw_type(&ty),
                )
                .is_some())
        {
            self.report(
                "type/invalid-operand",
                format!("invalid operand type {ty}"),
                node,
                Severity::Error,
            );
        }
        match op {
            Some(K::Bang) => ("boolean".into(), Nullness::NonNull),
            Some(K::Plus | K::Minus | K::Tilde) => numeric(&ty).map_or_else(
                || (String::new(), Nullness::Unspecified),
                |number| (unary_promotion(number).into(), Nullness::NonNull),
            ),
            _ => (ty, nullness),
        }
    }
    fn array_index(&mut self, index: &SyntaxNode) {
        let (ty, nullness) = self.expr(index);
        if unbox(&ty).is_some() {
            self.dereference(nullness, index);
        }
        if matches!(
            unbox(&ty).unwrap_or(&ty),
            "long" | "float" | "double" | "boolean" | "String" | "java.lang.String" | "null"
        ) {
            self.report(
                "type/invalid-array-index",
                "array index must be convertible to int",
                index,
                Severity::Error,
            );
        }
    }
    pub(super) fn array_initializer(&mut self, node: &SyntaxNode, array: &str) {
        let component = array.strip_suffix("[]");
        for child in node.children().filter(expression) {
            let (ty, n) = self.target_expr(&child, component);
            if let Some(target) = component {
                self.assignment(&ty, n, target, false, &child);
            }
        }
    }
    pub(super) fn new_array(&mut self, node: &SyntaxNode) -> ValueType {
        let mut ty = node
            .children()
            .find(type_node)
            .map_or_else(String::new, |t| name(&t));
        for child in node.children() {
            match child.kind() {
                K::ArrayDim => {
                    if let Some(index) = child.children().find(expression) {
                        self.array_index(&index);
                    }
                    ty.push_str("[]");
                }
                K::ArrayInit => self.array_initializer(&child, &ty),
                _ => {}
            }
        }
        (ty, Nullness::NonNull)
    }
    pub(super) fn array_access(&mut self, node: &SyntaxNode) -> ValueType {
        let mut operands = node.children().filter(expression);
        let Some(array) = operands.next() else {
            return (String::new(), Nullness::Unspecified);
        };
        let (ty, n) = self.expr(&array);
        self.dereference(n, &array);
        if let Some(index) = operands.next() {
            self.array_index(&index);
        }
        let element = ty.strip_suffix("[]").unwrap_or_default();
        (
            element.to_owned(),
            if primitive(element) {
                Nullness::NonNull
            } else {
                Nullness::Unspecified
            },
        )
    }
}
