//! Definite casting-conversion failures in type tests.

use jux_syntax::{SyntaxKind as K, SyntaxNode};

use super::{Check, pattern_scope};

impl Check<'_> {
    pub(super) fn pattern_types(&mut self, root: &SyntaxNode) {
        for test in root.descendants().filter(|n| n.kind() == K::InstanceofExpr) {
            self.pattern_type_test(&test);
        }
    }

    fn pattern_type_test(&mut self, test: &SyntaxNode) {
        let mut children = test.children();
        let Some(operand) = children.next() else {
            return;
        };
        let Some(target_node) = children.next() else {
            return;
        };
        let pattern = matches!(target_node.kind(), K::TypePattern | K::RecordPattern);
        let ty_node = if pattern {
            target_node.children().find(is_type)
        } else {
            Some(target_node.clone())
        };
        let Some(ty_node) = ty_node else { return };
        let target = type_text(&ty_node);
        let level = self
            .file
            .view(self.db)
            .config(self.db)
            .source_level
            .feature();
        let preview = self
            .file
            .view(self.db)
            .config(self.db)
            .compiler_options
            .iter()
            .any(|option| option == "--enable-preview");
        if pattern && ty_node.kind() == K::PrimitiveType && !(level >= 23 && preview) {
            self.emit(
                if level >= 23 {
                    "semantic/preview-disabled"
                } else {
                    "type/primitive-pattern"
                },
                "primitive patterns require the primitive patterns language feature",
                ty_node.text_range(),
            );
            return;
        }
        let Some(source) = expression_type(&operand) else {
            return;
        };
        if pattern
            && level < 21
            && source != "null"
            && !is_primitive(&source)
            && (source == target
                || matches!(target.as_str(), "Object" | "java.lang.Object")
                || (arguments(&target).is_none()
                    && jux_hir::resolve_class_at(self.db, self.file, &ty_node).is_some_and(
                        |target_id| {
                            jux_hir::resolve_in_class(self.db, target_id, raw(&source)).is_some_and(
                                |source_id| class_subtype(self, source_id, target_id) == Some(true),
                            )
                        },
                    )))
        {
            self.emit(
                "semantic/unsupported-feature",
                "unconditional patterns in instanceof require Java 21 or later",
                ty_node.text_range(),
            );
        } else if pattern && source == "null" && level < 21 {
            self.emit(
                "type/incompatible-pattern",
                "the null type cannot be matched by a type pattern at this language level",
                operand.text_range(),
            );
        } else if definitely_inconvertible(&source, &target)
            || source_classes_inconvertible(self, &ty_node, &source, &target)
        {
            self.emit(
                "type/incompatible-pattern",
                format!("{source} cannot be converted to {target}"),
                operand.text_range(),
            );
        } else if matches!(source.as_str(), "Object" | "java.lang.Object") && non_reifiable(&target)
        {
            self.emit(
                "type/unchecked-pattern",
                "the type test would require an unchecked conversion",
                operand.text_range(),
            );
        }
    }
}

fn is_type(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        K::ClassType | K::ArrayType | K::PrimitiveType | K::VarType
    )
}

fn type_text(node: &SyntaxNode) -> String {
    node.to_full_string()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

pub(super) fn expression_type(expr: &SyntaxNode) -> Option<String> {
    if expr.kind() == K::LiteralExpr && expr.first_token().is_some_and(|t| t.kind() == K::NullKw) {
        return Some("null".into());
    }
    if expr.kind() == K::ParenExpr {
        return expression_type(&expr.children().next()?);
    }
    if expr.kind() != K::NameExpr {
        return None;
    }
    let text = expr.to_full_string();
    let name = text.trim();
    let method = expr
        .ancestors()
        .find(|n| matches!(n.kind(), K::MethodDecl | K::ConstructorDecl))?;
    let declaration = method
        .descendants()
        .filter(|n| {
            matches!(n.kind(), K::Param | K::VarDeclarator)
                && n.text_range().start() < expr.text_range().start()
                && pattern_scope::belongs_to(n, &method)
                && n.child_tokens()
                    .any(|t| t.kind() == K::Ident && t.text() == name)
                && (n.kind() == K::Param
                    || n.parent()
                        .and_then(|p| p.parent())
                        .is_some_and(|scope| expr.ancestors().any(|a| a == scope)))
        })
        .max_by_key(|n| n.text_range().start())?;
    let holder = if declaration.kind() == K::Param {
        declaration
    } else {
        declaration.parent()?
    };
    let mut ty = holder.children().find(is_type).map(|n| type_text(&n))?;
    if holder.children().any(|n| n.kind() == K::ArrayDim) {
        ty.push_str("[]");
    }
    if let Some(param) = method
        .descendants()
        .filter(|n| n.kind() == K::TypeParam)
        .find(|n| {
            n.child_tokens()
                .find(|t| t.kind() == K::Ident)
                .is_some_and(|t| t.text() == ty)
        })
        && let Some(bound) = param.children().find(|n| n.kind() == K::TypeBound)
        && let Some(bound_ty) = bound.children().find(is_type)
    {
        ty = type_text(&bound_ty);
    }
    Some(ty)
}

fn source_classes_inconvertible(
    check: &Check<'_>,
    node: &SyntaxNode,
    source: &str,
    target: &str,
) -> bool {
    let Some(target_id) = jux_hir::resolve_class_at(check.db, check.file, node) else {
        return false;
    };
    let Some(source_id) = jux_hir::resolve_in_class(check.db, target_id, raw(source)) else {
        return false;
    };
    let a = jux_augment::class_members(check.db, source_id);
    let b = jux_augment::class_members(check.db, target_id);
    if a.kind != jux_stub::TypeKind::Class || b.kind != jux_stub::TypeKind::Class {
        return false;
    }
    if source_id == target_id {
        return incompatible_arguments(check, target_id, source, target);
    }
    let target_is_subclass = class_subtype(check, target_id, source_id);
    if target_is_subclass == Some(true) {
        return b.extends.first().is_some_and(|parent| {
            let Some((_, parent_args)) = arguments(parent) else {
                return false;
            };
            let Some((_, target_args)) = arguments(target) else {
                return false;
            };
            let params: Vec<_> = b
                .type_params
                .iter()
                .map(|p| p.split_whitespace().next().unwrap_or(p))
                .collect();
            let projected: Vec<_> = parent_args
                .iter()
                .map(|arg| {
                    params
                        .iter()
                        .position(|p| p == arg)
                        .and_then(|i| target_args.get(i))
                        .copied()
                        .unwrap_or(arg)
                })
                .collect();
            arguments(source)
                .is_some_and(|(_, args)| disjoint_arguments(check, target_id, &args, &projected))
        });
    }
    target_is_subclass == Some(false) && class_subtype(check, source_id, target_id) == Some(false)
}

fn raw(ty: &str) -> &str {
    ty.split('<').next().unwrap_or(ty).trim()
}

fn class_subtype(
    check: &Check<'_>,
    mut child: jux_hir::ClassId,
    ancestor: jux_hir::ClassId,
) -> Option<bool> {
    let mut seen = std::collections::HashSet::new();
    while seen.insert(child) {
        if child == ancestor {
            return Some(true);
        }
        let shape = jux_augment::class_members(check.db, child);
        let Some(parent) = shape.extends.first() else {
            return Some(false);
        };
        if matches!(raw(parent), "Object" | "java.lang.Object") {
            return Some(false);
        }
        child = jux_hir::resolve_in_class(check.db, child, raw(parent))?;
    }
    None
}

fn arguments(ty: &str) -> Option<(&str, Vec<&str>)> {
    let (name, args) = ty.split_once('<')?;
    let args = args.strip_suffix('>')?;
    if args.contains('<') {
        return None;
    }
    Some((name, args.split(',').map(str::trim).collect()))
}

fn concrete_argument(check: &Check<'_>, scope: jux_hir::ClassId, arg: &str) -> bool {
    let name = arg.strip_prefix("java.lang.").unwrap_or(arg);
    matches!(
        name,
        "Object"
            | "String"
            | "Boolean"
            | "Byte"
            | "Short"
            | "Character"
            | "Integer"
            | "Long"
            | "Float"
            | "Double"
    ) || jux_hir::resolve_in_class(check.db, scope, arg).is_some()
}

fn disjoint_arguments(check: &Check<'_>, scope: jux_hir::ClassId, a: &[&str], b: &[&str]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).any(|(x, y)| {
            x.strip_prefix("java.lang.").unwrap_or(x) != y.strip_prefix("java.lang.").unwrap_or(y)
                && concrete_argument(check, scope, x)
                && concrete_argument(check, scope, y)
        })
}

fn incompatible_arguments(check: &Check<'_>, scope: jux_hir::ClassId, a: &str, b: &str) -> bool {
    match (arguments(a), arguments(b)) {
        (Some((_, left)), Some((_, right))) => disjoint_arguments(check, scope, &left, &right),
        _ => false,
    }
}

fn non_reifiable(target: &str) -> bool {
    target
        .split_once('<')
        .and_then(|(_, rest)| rest.rsplit_once('>'))
        .is_some_and(|(arguments, _)| arguments.split(',').any(|arg| arg != "?"))
}

fn primitive(name: &str) -> Option<&str> {
    match name.strip_prefix("java.lang.").unwrap_or(name) {
        "boolean" | "Boolean" => Some("boolean"),
        "byte" | "Byte" => Some("byte"),
        "short" | "Short" => Some("short"),
        "char" | "Character" => Some("char"),
        "int" | "Integer" => Some("int"),
        "long" | "Long" => Some("long"),
        "float" | "Float" => Some("float"),
        "double" | "Double" => Some("double"),
        _ => None,
    }
}

fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
    )
}

fn widens(from: &str, to: &str) -> bool {
    from == to
        || match from {
            "byte" => matches!(to, "short" | "int" | "long" | "float" | "double"),
            "short" | "char" => matches!(to, "int" | "long" | "float" | "double"),
            "int" => matches!(to, "long" | "float" | "double"),
            "long" => matches!(to, "float" | "double"),
            "float" => to == "double",
            _ => false,
        }
}

fn definitely_inconvertible(source: &str, target: &str) -> bool {
    if source.ends_with("[]") && matches!(target, "String" | "java.lang.String")
        || target.ends_with("[]") && matches!(source, "String" | "java.lang.String")
    {
        return true;
    }
    if let (Some(from), Some(to)) = (primitive(source), primitive(target)) {
        if is_primitive(source) && !is_primitive(target) {
            return from != to;
        }
        if !is_primitive(source) && is_primitive(target) {
            return !widens(from, to);
        }
    }
    false
}
