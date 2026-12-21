//! Annotation expressions must be commensurate with the declared element (JLS 9.7.1).

use super::{Check, annotation_use, has, simple};
use jux_augment::class_members;
use jux_db::SourceFile;
use jux_db::file_decl_shape;
use jux_hir::{binary_declaration, resolve_class};
use jux_stub::TypeKind;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use rustc_hash::FxHashSet;

impl Check<'_> {
    pub(super) fn annotation_form(&mut self, annotation: &SyntaxNode) {
        let Some(args) = annotation
            .children()
            .find(|n| n.kind() == K::AnnotationArgList)
        else {
            return;
        };
        if args.children().nth(1).is_some()
            && let Some(unnamed) = args.children().find(|n| n.kind() != K::AnnotationElemPair)
        {
            self.emit(
                "type/unnamed-annotation-argument",
                "multiple annotation values require element names",
                unnamed.text_range(),
            );
        }
    }

    pub(super) fn platform_annotation(&mut self, node: &SyntaxNode, name: &str) {
        let full = name.strip_prefix("java.lang.annotation.");
        let short = full.unwrap_or(name);
        if !matches!(
            short,
            "Target" | "Retention" | "Repeatable" | "Inherited" | "Documented"
        ) {
            return;
        }
        if full.is_none()
            && !jux_db::file_decl_shape(self.db, self.file)
                .imports
                .iter()
                .any(|i| {
                    (i.wildcard && i.path == "java.lang.annotation")
                        || i.path.strip_prefix("java.lang.annotation.") == Some(short)
                })
        {
            return;
        }
        if node
            .parent()
            .and_then(|m| m.parent())
            .is_none_or(|n| n.kind() != K::AnnotationDecl)
        {
            self.emit(
                "type/annotation-target",
                format!("@{name} is only applicable to an annotation declaration"),
                node.text_range(),
            );
        }
        if short == "Target" {
            let mut seen = FxHashSet::default();
            for arg in node
                .descendants()
                .filter(|a| matches!(a.kind(), K::NameExpr | K::FieldAccessExpr))
            {
                if arg.parent().is_some_and(|p| p.kind() == K::FieldAccessExpr) {
                    continue;
                }
                if let Some(value) = arg.last_token()
                    && !seen.insert(value.text().to_owned())
                {
                    self.emit(
                        "annotation/duplicate-target",
                        format!("repeated annotation target {}", value.text()),
                        value.text_range(),
                    );
                }
            }
        }
    }

    fn enum_constant_in_scope(
        &self,
        expr: &SyntaxNode,
        class: jux_hir::ClassId,
        constant: &str,
    ) -> bool {
        let db = self.db;
        if class.file(db) == self.file {
            let map = jux_db::file_source_map(db, self.file);
            if let Some(span) = map.type_spans.get(class.index(db) as usize)
                && expr.ancestors().any(|node| {
                    node.kind() == K::EnumBody
                        && node
                            .parent()
                            .is_some_and(|parent| parent.text_range() == span.declaration_range)
                })
            {
                return true;
            }
        }
        jux_db::file_decl_shape(db, self.file)
            .imports
            .iter()
            .any(|import| {
                if !import.is_static {
                    return false;
                }
                let owner = if import.wildcard {
                    import.path.as_str()
                } else if let Some((owner, member)) = import.path.rsplit_once('.') {
                    if member != constant {
                        return false;
                    }
                    owner
                } else {
                    return false;
                };
                annotation_use::resolve(self, self.file, expr, owner) == Some(class)
            })
    }

    fn annotation_literal_checked(&mut self, expected: &str, expr: &SyntaxNode) -> bool {
        if let Some(value) = expr.descendants().find(|n| {
            matches!(
                n.kind(),
                K::CallExpr
                    | K::NewExpr
                    | K::NewArrayExpr
                    | K::AssignExpr
                    | K::LambdaExpr
                    | K::MethodRefExpr
            ) || (n.kind() == K::LiteralExpr
                && n.first_token().is_some_and(|t| t.kind() == K::NullKw))
        }) {
            self.emit(
                "type/nonconstant-annotation-value",
                "not a constant annotation value",
                value.text_range(),
            );
            return true;
        }
        let expects_class = simple(expected) == "Class";
        if expr.kind() == K::ClassLiteralExpr {
            if !expects_class {
                self.emit(
                    "type/annotation-value",
                    format!("class literal is not compatible with {expected}"),
                    expr.text_range(),
                );
            }
            return true;
        }
        if expects_class {
            self.emit(
                "type/annotation-value",
                "annotation element of type Class requires a class literal",
                expr.text_range(),
            );
            return true;
        }
        false
    }

    pub(super) fn annotation_value(&mut self, file: SourceFile, expected: &str, expr: &SyntaxNode) {
        let component = expected.strip_suffix("[]");
        if expr.kind() == K::AnnotationArrayInit {
            if let Some(element) = component {
                for child in expr.children() {
                    self.annotation_value(file, element, &child);
                }
            } else {
                self.emit(
                    "type/annotation-value",
                    "array initializer requires an array element type",
                    expr.text_range(),
                );
            }
            return;
        }
        let expected = component.unwrap_or(expected);
        if let Some(numeric) = numeric_value(expr) {
            if !literal_compatible(expected, &numeric) {
                self.emit(
                    "type/annotation-value",
                    format!("literal is not compatible with {}", simple(expected)),
                    expr.text_range(),
                );
            }
            return;
        }
        if expr.kind() == K::LiteralExpr
            && let Some(token) = expr.first_token()
        {
            let expected = simple(expected);
            let compatible = match token.kind() {
                K::TrueKw | K::FalseKw => expected == "boolean",
                K::StringLiteral | K::TextBlockLiteral => expected == "String",
                _ => true,
            };
            if !compatible {
                self.emit(
                    "type/annotation-value",
                    format!("literal is not compatible with {expected}"),
                    expr.text_range(),
                );
                return;
            }
        }
        if expr.kind() == K::Annotation {
            if let Some(actual) = annotation_use::name(expr)
                && simple(&actual) != simple(expected)
            {
                self.emit(
                    "type/annotation-value",
                    format!("expected {expected}, found @{actual}"),
                    expr.text_range(),
                );
            }
            return;
        }
        if self.annotation_literal_checked(expected, expr) {
            return;
        }
        if expr.kind() == K::NewExpr {
            self.emit(
                "type/nonconstant-annotation-value",
                "object creation is not an annotation value",
                expr.text_range(),
            );
            return;
        }
        if !matches!(expr.kind(), K::NameExpr | K::FieldAccessExpr) {
            if annotation_use::resolve(self, file, expr, expected)
                .is_some_and(|id| class_members(self.db, id).kind == TypeKind::Enum)
            {
                self.emit(
                    "type/annotation-value",
                    format!("annotation element of type {expected} requires an enum constant"),
                    expr.text_range(),
                );
            }
            return;
        }
        self.annotation_named_value(file, expected, expr);
    }

    fn annotation_named_value(&mut self, file: SourceFile, expected: &str, expr: &SyntaxNode) {
        let Some(last) = expr.last_token() else {
            return;
        };
        if let Some(id) = annotation_use::resolve(self, file, expr, expected)
            && class_members(self.db, id).kind == TypeKind::Enum
        {
            let ty = class_members(self.db, id);
            if expr.kind() == K::FieldAccessExpr
                && let Some(receiver) = expr.children().next()
            {
                let receiver_name = receiver
                    .to_full_string()
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>();
                if !receiver_name.is_empty()
                    && annotation_use::resolve(self, file, &receiver, &receiver_name) != Some(id)
                {
                    self.emit(
                        "type/annotation-value",
                        format!(
                            "annotation element of type {expected} requires an enum constant of that type"
                        ),
                        expr.text_range(),
                    );
                    return;
                }
            }
            if !ty.enum_constants.iter().any(|n| n == last.text()) {
                self.emit(
                    "type/annotation-value",
                    format!("{} is not a constant of {expected}", last.text()),
                    last.text_range(),
                );
            } else if expr.kind() == K::NameExpr
                && !self.enum_constant_in_scope(expr, id, last.text())
            {
                self.emit(
                    "type/annotation-value",
                    format!("enum constant {} is not in scope", last.text()),
                    last.text_range(),
                );
            }
        } else if let Some(binary) = self.binary_shape_named(expected)
            && binary.kind == TypeKind::Enum
        {
            if expr.kind() == K::FieldAccessExpr
                && let Some(receiver) = expr.children().next()
            {
                let receiver_name = receiver
                    .to_full_string()
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>();
                let matches = resolve_class(self.db, self.file, &receiver_name)
                    .is_some_and(|id| class_members(self.db, id).name == binary.name)
                    || self
                        .binary_shape_named(&receiver_name)
                        .is_some_and(|shape| shape.name == binary.name);
                if !matches {
                    self.emit(
                        "type/annotation-value",
                        format!(
                            "annotation element of type {expected} requires an enum constant of that type"
                        ),
                        expr.text_range(),
                    );
                    return;
                }
            }
            if !binary.enum_constants.iter().any(|n| n == last.text()) {
                self.emit(
                    "type/annotation-value",
                    format!("{} is not a constant of {expected}", last.text()),
                    last.text_range(),
                );
            }
        } else if expr.kind() == K::FieldAccessExpr
            && let Some(receiver) = expr.children().next()
            && let Some(id) = resolve_class(self.db, self.file, receiver.to_full_string().trim())
            && let Some(field) = class_members(self.db, id)
                .fields
                .iter()
                .find(|f| f.name == last.text())
            && class_members(self.db, id).kind == TypeKind::Class
            && !has(&field.modifiers, "final")
        {
            self.emit(
                "type/nonconstant-annotation-value",
                "a mutable field cannot be an annotation value",
                expr.text_range(),
            );
        }
    }
}
