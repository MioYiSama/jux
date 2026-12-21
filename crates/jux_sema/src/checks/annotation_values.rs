//! Annotation expressions must be commensurate with the declared element (JLS 9.7.1).

use super::{Check, annotation_use, has, simple};
use jux_augment::class_members;
use jux_db::SourceFile;
use jux_db::file_decl_shape;
use jux_hir::{binary_declaration, resolve_class};
use jux_stub::TypeKind;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use rustc_hash::FxHashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumericKind {
    Int,
    Long,
    Float,
    Double,
    Char,
}

struct Numeric {
    kind: NumericKind,
    value: i128,
    implicit_long: bool,
}

fn parse_int_literal(text: &str) -> Option<(i128, bool)> {
    let mut digits = text.replace('_', "");
    let explicit_long = digits.ends_with(['l', 'L']);
    if explicit_long {
        digits.pop();
    }
    let (radix, digits) = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, hex)
    } else if let Some(binary) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        (2, binary)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (8, &digits[1..])
    } else {
        (10, digits.as_str())
    };
    let value = i128::from_str_radix(digits, radix).ok()?;
    Some((value, explicit_long))
}

fn char_literal_value(text: &str) -> Option<i128> {
    let body = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut chars = body.chars();
    let value = match chars.next()? {
        '\\' => {
            let first = chars.next()?;
            match first {
                'n' => 10,
                't' => 9,
                'r' => 13,
                'b' => 8,
                'f' => 12,
                's' => 32,
                '\\' => 92,
                '\'' => 39,
                '"' => 34,
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if hex.len() != 4 {
                        return None;
                    }
                    i128::from_str_radix(&hex, 16).ok()?
                }
                '0'..='7' => {
                    let mut value = i128::from(first.to_digit(8)?);
                    let extra = if first <= '3' { 2 } else { 1 };
                    for _ in 0..extra {
                        let Some(next) = chars.clone().next() else {
                            break;
                        };
                        if !matches!(next, '0'..='7') {
                            break;
                        }
                        chars.next();
                        value = value * 8 + i128::from(next.to_digit(8)?);
                    }
                    value
                }
                _ => return None,
            }
        }
        ch => ch as i128,
    };
    if chars.next().is_some() {
        return None;
    }
    Some(value)
}
fn numeric_value(expr: &SyntaxNode) -> Option<Numeric> {
    match expr.kind() {
        K::ParenExpr => numeric_value(&expr.children().next()?),
        K::LiteralExpr => {
            let token = expr.first_token()?;
            match token.kind() {
                K::IntLiteral => {
                    let (value, explicit_long) = parse_int_literal(token.text())?;
                    let (kind, implicit_long) = if explicit_long {
                        (NumericKind::Long, false)
                    } else if value <= i128::from(i32::MAX) {
                        (NumericKind::Int, false)
                    } else {
                        (NumericKind::Long, true)
                    };
                    Some(Numeric {
                        kind,
                        value,
                        implicit_long,
                    })
                }
                K::FloatLiteral => Some(Numeric {
                    kind: if token.text().ends_with(['f', 'F']) {
                        NumericKind::Float
                    } else {
                        NumericKind::Double
                    },
                    value: 0,
                    implicit_long: false,
                }),
                K::CharLiteral => Some(Numeric {
                    kind: NumericKind::Char,
                    value: char_literal_value(token.text())?,
                    implicit_long: false,
                }),
                _ => None,
            }
        }
        K::PrefixExpr => {
            let operator = expr.first_token()?;
            let mut numeric = numeric_value(&expr.children().next()?)?;
            match operator.kind() {
                K::Minus => {
                    if numeric.kind == NumericKind::Long
                        && numeric.implicit_long
                        && numeric.value == 2_147_483_648
                    {
                        numeric.kind = NumericKind::Int;
                        numeric.implicit_long = false;
                    }
                    numeric.value = -numeric.value;
                }
                K::Plus => {}
                K::Tilde => {
                    if matches!(numeric.kind, NumericKind::Int | NumericKind::Long) {
                        numeric.value = !numeric.value;
                    } else {
                        return None;
                    }
                }
                _ => return None,
            }
            Some(numeric)
        }
        _ => None,
    }
}

fn literal_compatible(expected: &str, numeric: &Numeric) -> bool {
    let expected = simple(expected);
    match numeric.kind {
        NumericKind::Int => match expected {
            "byte" => (-128..=127).contains(&numeric.value),
            "short" => (-32768..=32767).contains(&numeric.value),
            "char" => (0..=65535).contains(&numeric.value),
            "int" => (i128::from(i32::MIN)..=i128::from(i32::MAX)).contains(&numeric.value),
            "long" | "float" | "double" => {
                (i128::from(i32::MIN)..=i128::from(i32::MAX)).contains(&numeric.value)
            }
            _ => false,
        },
        NumericKind::Char => match expected {
            "char" => (0..=65535).contains(&numeric.value),
            "byte" => (0..=127).contains(&numeric.value),
            "short" => (0..=32767).contains(&numeric.value),
            "int" | "long" | "float" | "double" => true,
            _ => false,
        },
        NumericKind::Long => match expected {
            "long" | "float" | "double" => {
                (i128::from(i64::MIN)..=i128::from(i64::MAX)).contains(&numeric.value)
            }
            _ => false,
        },
        NumericKind::Float => matches!(expected, "float" | "double"),
        NumericKind::Double => expected == "double",
    }
}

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

    fn binary_shape_named(&self, name: &str) -> Option<std::sync::Arc<jux_stub::TypeDeclShape>> {
        let db = self.db;
        let view = self.file.view(db);
        let shape = file_decl_shape(db, self.file);
        let lookup = |path: &str| binary_declaration(db, view, path).map(|(_, ty)| ty);
        if name.contains('.') {
            return lookup(name);
        }
        for import in shape
            .imports
            .iter()
            .filter(|import| !import.wildcard && !import.is_module)
        {
            if import.path.rsplit('.').next() == Some(name) {
                return lookup(&import.path);
            }
        }
        if let Some(package) = &shape.package {
            if let Some(ty) = lookup(&format!("{package}.{name}")) {
                return Some(ty);
            }
        } else if let Some(ty) = lookup(name) {
            return Some(ty);
        }
        let mut found = None;
        for import in shape
            .imports
            .iter()
            .filter(|import| import.wildcard && !import.is_module)
        {
            if let Some(ty) = lookup(&format!("{}.{name}", import.path)) {
                if found.is_some() {
                    return None;
                }
                found = Some(ty);
            }
        }
        if found.is_some() {
            return found;
        }
        lookup(&format!("java.lang.{name}"))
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
