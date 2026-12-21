use std::collections::{HashMap, HashSet};

use jux_db::{SourceDatabase, SourceFile};
use jux_diagnostics::Severity;
use jux_hir::{BytecodeId, ClassId, EnumConstantId, Symbol};
use jux_syntax::{SyntaxKind, SyntaxNode};

use super::{
    Checker, Nullness, Value, expression, join_null, name, raw_type, type_context, type_node,
};
use crate::ty::Ty;

#[derive(Clone)]
enum PatternValue {
    Atom(String, Option<ClassId>),
    EnumConstant(String, Option<ClassId>, String),
    Record(String, Option<ClassId>, Vec<PatternValue>),
    Null(String, Option<ClassId>),
    Unknown(String, Vec<ClassId>),
    Binary(Vec<String>),
}

fn erased_class_name(ty: &str) -> String {
    let mut depth = 0usize;
    let mut result = String::with_capacity(ty.len());
    for ch in ty.chars() {
        match ch {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 && !ch.is_whitespace() => result.push(ch),
            _ => {}
        }
    }
    result
}

fn implicit_permitted(db: &dyn SourceDatabase, id: ClassId) -> Vec<ClassId> {
    let shape = jux_augment::class_members(db, id);
    if !shape.permits.is_empty() || !shape.modifiers.split_whitespace().any(|m| m == "sealed") {
        return Vec::new();
    }
    let file = id.file(db);
    let declarations = jux_db::file_decl_shape(db, file);
    declarations
        .types
        .iter()
        .enumerate()
        .filter_map(|(index, declaration)| {
            let candidate = ClassId::new(db, file, u32::try_from(index).ok()?);
            declaration
                .extends
                .iter()
                .chain(&declaration.implements)
                .any(|parent| {
                    jux_hir::resolve_in_class(db, candidate, &erased_class_name(parent)) == Some(id)
                })
                .then_some(candidate)
        })
        .collect()
}

fn platform_atom(ty: &str) -> Option<Vec<PatternValue>> {
    let name = raw_type(ty);
    (super::primitive(ty)
        || matches!(
            name.strip_prefix("java.lang.").unwrap_or(name),
            "Object" | "String" | "Integer" | "Long" | "Boolean"
        ))
    .then(|| vec![PatternValue::Atom(ty.to_owned(), None)])
}
fn pattern_space(
    db: &dyn SourceDatabase,
    file: SourceFile,
    ty: &str,
    scope: Option<ClassId>,
    stack: &mut Vec<ClassId>,
    include_null: bool,
) -> Option<Vec<PatternValue>> {
    const MAX_SPACE: usize = 4096;
    let erased = erased_class_name(ty);
    let resolved = scope
        .and_then(|owner| jux_hir::resolve_in_class(db, owner, &erased))
        .or_else(|| jux_hir::resolve_class(db, file, &erased));
    let Some(id) = resolved else {
        // Do not infer a closed hierarchy for an unavailable dependency.
        return platform_atom(ty);
    };
    if stack.contains(&id) {
        return None;
    }
    stack.push(id);
    let shape = jux_augment::class_members(db, id);
    let result = (|| {
        let implicit = implicit_permitted(db, id);
        if !shape.permits.is_empty() || !implicit.is_empty() {
            let mut values = Vec::new();
            for subtype in implicit {
                let subtype_shape = jux_augment::class_members(db, subtype);
                values.extend(pattern_space(
                    db,
                    subtype.file(db),
                    &subtype_shape.name,
                    Some(subtype),
                    stack,
                    include_null,
                )?);
                if values.len() > MAX_SPACE {
                    return None;
                }
            }
            for subtype in &shape.permits {
                if jux_hir::resolve_in_class(db, id, &erased_class_name(subtype)).is_some() {
                    values.extend(pattern_space(
                        db,
                        id.file(db),
                        subtype,
                        Some(id),
                        stack,
                        include_null,
                    )?);
                } else {
                    values.push(PatternValue::Unknown(subtype.clone(), stack.clone()));
                }
                if values.len() > MAX_SPACE {
                    return None;
                }
            }
            Some(values)
        } else if shape.kind == jux_stub::TypeKind::Enum {
            Some(
                shape
                    .enum_constants
                    .iter()
                    .map(|constant| {
                        PatternValue::EnumConstant(ty.to_owned(), Some(id), constant.clone())
                    })
                    .collect(),
            )
        } else if shape.kind == jux_stub::TypeKind::Record {
            let mut combinations: Vec<Vec<PatternValue>> = vec![Vec::new()];
            for component in &shape.components {
                let mut choices = pattern_space(
                    db,
                    id.file(db),
                    &component.ty,
                    Some(id),
                    stack,
                    include_null,
                )?;
                if include_null && !super::primitive(&component.ty) {
                    let component_class =
                        jux_hir::resolve_in_class(db, id, &erased_class_name(&component.ty));
                    choices.push(PatternValue::Null(component.ty.clone(), component_class));
                }
                if combinations.len().saturating_mul(choices.len()) > MAX_SPACE {
                    return None;
                }
                let mut next = Vec::with_capacity(combinations.len() * choices.len());
                for combination in &combinations {
                    for choice in &choices {
                        let mut extended = combination.clone();
                        extended.push(choice.clone());
                        next.push(extended);
                    }
                }
                combinations = next;
            }
            Some(
                combinations
                    .into_iter()
                    .map(|parts| PatternValue::Record(ty.to_owned(), Some(id), parts))
                    .collect(),
            )
        } else {
            Some(vec![PatternValue::Atom(ty.to_owned(), Some(id))])
        }
    })();
    stack.pop();
    result
}

fn binary_pattern_space(
    db: &dyn SourceDatabase,
    file: SourceFile,
    name: &str,
    ancestors: &mut Vec<String>,
    values: &mut Vec<PatternValue>,
) -> Option<()> {
    if ancestors.iter().any(|ancestor| ancestor == name) || values.len() >= 4096 {
        return None;
    }
    ancestors.push(name.to_owned());
    let shape = jux_hir::bytecode_class_data(db, file.view(db), name);
    if let Some(shape) = shape.filter(|shape| !shape.permits.is_empty()) {
        for permitted in &shape.permits {
            binary_pattern_space(db, file, permitted, ancestors, values)?;
        }
    } else {
        values.push(PatternValue::Binary(ancestors.clone()));
    }
    ancestors.pop();
    Some(())
}

fn pattern_matches(
    db: &dyn SourceDatabase,
    file: SourceFile,
    scope: Option<ClassId>,
    pattern: &SyntaxNode,
    value: &PatternValue,
) -> bool {
    if pattern.kind() == SyntaxKind::UnnamedPattern {
        return true;
    }
    let Some(ty) = pattern.children().find(type_node).map(|n| name(&n)) else {
        return false;
    };
    if ty == "var" {
        return true;
    }
    if matches!(value, PatternValue::Null(_, _)) && pattern.kind() != SyntaxKind::TypePattern {
        return false;
    }
    let pattern_class =
        scope.and_then(|owner| jux_hir::resolve_in_class(db, owner, &erased_class_name(&ty)));
    let (actual, actual_class) = match value {
        PatternValue::Null(ty, class)
        | PatternValue::Atom(ty, class)
        | PatternValue::EnumConstant(ty, class, _)
        | PatternValue::Record(ty, class, _) => (ty, class),
        PatternValue::Unknown(actual, ancestors) => {
            return pattern.kind() == SyntaxKind::TypePattern
                && (actual == &ty || pattern_class.is_some_and(|id| ancestors.contains(&id)));
        }
        PatternValue::Binary(ancestors) => {
            return pattern.kind() == SyntaxKind::TypePattern
                && super::binary_type(db, file, &erased_class_name(&ty))
                    .is_some_and(|(name, _)| ancestors.contains(&name));
        }
    };
    let same_class = actual_class.is_some()
        && *actual_class == pattern_class
        && (!actual.contains('<')
            || actual
                .chars()
                .filter(|c| !c.is_whitespace())
                .eq(ty.chars().filter(|c| !c.is_whitespace())));
    let config = file.view(db).config(db);
    let primitive_total = config.source_level.feature() >= 23
        && config
            .compiler_options
            .iter()
            .any(|option| option == "--enable-preview")
        && primitive_pattern_total(actual, &ty);
    if !same_class
        && !primitive_total
        && !type_context(db, file, scope).strict(&Ty::parse(actual), &Ty::parse(&ty))
    {
        return false;
    }
    if pattern.kind() == SyntaxKind::TypePattern {
        return true;
    }
    let PatternValue::Record(_, _, parts) = value else {
        return false;
    };
    let Some(list) = pattern
        .children()
        .find(|n| n.kind() == SyntaxKind::RecordPatternList)
    else {
        return false;
    };
    let patterns: Vec<_> = list.children().filter(is_pattern).collect();
    patterns.len() == parts.len()
        && patterns
            .iter()
            .zip(parts)
            .all(|(p, v)| pattern_matches(db, file, scope, p, v))
}

fn primitive_pattern_total(selector: &str, pattern: &str) -> bool {
    let from = crate::relation::unbox(selector).unwrap_or(selector);
    let to = crate::relation::unbox(pattern).unwrap_or(pattern);
    if from == to {
        return super::primitive(from);
    }
    super::primitive(pattern)
        && matches!(
            (from, to),
            ("byte", "short" | "int" | "long" | "float" | "double")
                | ("short" | "char", "int" | "long" | "float" | "double")
                | ("int", "long" | "double")
                | ("float", "double")
        )
}

fn is_pattern(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        SyntaxKind::TypePattern | SyntaxKind::RecordPattern | SyntaxKind::UnnamedPattern
    )
}

pub(super) fn bind_pattern(checker: &mut Checker<'_>, pattern: &SyntaxNode, inferred: &str) {
    if pattern.kind() == SyntaxKind::TypePattern {
        let ty = pattern
            .children()
            .find(type_node)
            .map_or_else(String::new, |n| name(&n));
        let ty = if ty == "var" { inferred.to_owned() } else { ty };
        if let Some(token) = pattern
            .child_tokens()
            .find(|t| t.kind() == SyntaxKind::Ident)
        {
            checker.vars.insert(
                token.text().to_owned(),
                Value {
                    ty,
                    nullness: Nullness::NonNull,
                    definitely_null: false,
                    explicit_nullable: false,
                    assigned: true,
                    resource: false,
                    closed: false,
                    escaped: false,
                    present: false,
                    range: pattern.text_range(),
                },
            );
        }
    } else if pattern.kind() == SyntaxKind::RecordPattern {
        let ty = pattern
            .children()
            .find(type_node)
            .map_or_else(String::new, |n| name(&n));
        let class = jux_hir::resolve_in_class(checker.db, checker.class, &erased_class_name(&ty));
        let components = class.map(|id| &jux_augment::class_members(checker.db, id).components);
        if let Some(list) = pattern
            .children()
            .find(|n| n.kind() == SyntaxKind::RecordPatternList)
        {
            for (index, child) in list.children().filter(is_pattern).enumerate() {
                let component = components
                    .and_then(|c| c.get(index))
                    .map_or("", |c| c.ty.as_str());
                bind_pattern(checker, &child, component);
            }
        }
    }
}

fn string_literal(node: &SyntaxNode) -> Option<String> {
    let token = node.first_token()?;
    if token.kind() != SyntaxKind::StringLiteral {
        return None;
    }
    let text = token.text().strip_prefix('"')?.strip_suffix('"')?;
    let mut result = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            result.push(ch);
            continue;
        }
        let escaped = chars.next()?;
        result.push(match escaped {
            'b' => '\u{8}',
            't' => '\t',
            'n' => '\n',
            'f' => '\u{c}',
            'r' => '\r',
            '"' => '"',
            '\'' => '\'',
            '\\' => '\\',
            's' => ' ',
            digit @ '0'..='7' => {
                let mut value = digit.to_digit(8)?;
                let extra = if value <= 3 { 2 } else { 1 };
                for _ in 0..extra {
                    let Some(next) = chars.peek().and_then(|c| c.to_digit(8)) else {
                        break;
                    };
                    chars.next();
                    value = value * 8 + next;
                }
                char::from_u32(value)?
            }
            _ => return None,
        });
    }
    Some(result)
}

fn local_declaration(node: &SyntaxNode, range: jux_base::Utf8Range) -> Option<SyntaxNode> {
    node.ancestors()
        .last()?
        .descendants()
        .find(|n| n.kind() == SyntaxKind::VarDeclarator && n.text_range() == range)
}

fn nonconstant_local(checker: &Checker<'_>, node: &SyntaxNode) -> bool {
    let Some(value) = checker.vars.get(&name(node)) else {
        return false;
    };
    let Some(decl) = local_declaration(node, value.range) else {
        return true;
    };
    !decl.parent().is_some_and(|local| {
        local.children().any(|n| {
            n.kind() == SyntaxKind::Modifiers
                && n.child_tokens().any(|t| t.kind() == SyntaxKind::FinalKw)
        })
    })
}

fn string_constant(checker: &Checker<'_>, node: &SyntaxNode, depth: usize) -> Option<String> {
    if depth > 64 {
        return None;
    }
    match node.kind() {
        SyntaxKind::LiteralExpr => string_literal(node),
        SyntaxKind::ParenExpr => {
            string_constant(checker, &node.children().find(expression)?, depth + 1)
        }
        SyntaxKind::BinaryExpr if node.child_tokens().any(|t| t.kind() == SyntaxKind::Plus) => {
            let mut operands = node.children().filter(expression);
            let mut left = string_constant(checker, &operands.next()?, depth + 1)?;
            left.push_str(&string_constant(checker, &operands.next()?, depth + 1)?);
            Some(left)
        }
        SyntaxKind::NameExpr => {
            let value = checker.vars.get(&name(node))?;
            let decl = local_declaration(node, value.range)?;
            let local = decl.parent()?;
            let final_modifier = local
                .children()
                .find(|n| n.kind() == SyntaxKind::Modifiers)?;
            if !final_modifier
                .child_tokens()
                .any(|t| t.kind() == SyntaxKind::FinalKw)
            {
                return None;
            }
            string_constant(checker, &decl.children().find(expression)?, depth + 1)
        }
        _ => None,
    }
}

fn imported_field_type(checker: &Checker<'_>, reference: &SyntaxNode) -> Option<String> {
    if reference.kind() != SyntaxKind::NameExpr || checker.vars.contains_key(&name(reference)) {
        return None;
    }
    let db = checker.db;
    let file = checker.body.file(db);
    let key = name(reference);
    for import in &jux_db::file_decl_shape(db, file).imports {
        if !import.is_static {
            continue;
        }
        let owner = if import.wildcard {
            import.path.as_str()
        } else {
            let Some((owner, member)) = import.path.rsplit_once('.') else {
                continue;
            };
            if member != key {
                continue;
            }
            owner
        };
        let source =
            jux_hir::resolve_class(db, file, owner).map(|id| jux_augment::class_members(db, id));
        let binary = source
            .is_none()
            .then(|| jux_hir::bytecode_class_data(db, file.view(db), owner))
            .flatten();
        let shape = source.or(binary.as_deref());
        if let Some(shape) = shape {
            if let Some(field) = shape.fields.iter().find(|f| f.name == key) {
                return Some(field.ty.clone());
            }
            if shape.enum_constants.iter().any(|constant| constant == &key) {
                return Some(owner.to_owned());
            }
        }
    }
    None
}

fn yield_exprs(node: &SyntaxNode, out: &mut Vec<SyntaxNode>) {
    if matches!(node.kind(), SyntaxKind::SwitchExpr | SyntaxKind::SwitchStmt) {
        return;
    }
    if node.kind() == SyntaxKind::YieldStmt {
        if let Some(expr) = node.children().find(expression) {
            out.push(expr);
        }
        return;
    }
    for child in node.children() {
        yield_exprs(&child, out);
    }
}

impl Checker<'_> {
    fn record_enum_constant_label(
        &mut self,
        expr: &SyntaxNode,
        text: &str,
        selector_class: Option<ClassId>,
        selector_ty: &str,
    ) {
        let db = self.db;
        let file = self.body.file(db);
        let (qualifier, member) = text
            .rsplit_once('.')
            .map_or((None, text), |(qualifier, member)| {
                (Some(qualifier), member)
            });
        let source = qualifier.map_or(selector_class, |qualifier| {
            super::scoped_class(db, file, Some(self.class), qualifier)
        });
        if let Some(class) = source {
            let shape = jux_augment::class_members(db, class);
            if let Some(index) = shape.enum_constants.iter().position(|name| name == member) {
                let ordinal = u32::try_from(index).expect("enum constant ordinal fits u32");
                self.result.resolved_symbols.push((
                    expr.text_range(),
                    Symbol::EnumConstant(EnumConstantId::new(db, class, ordinal)),
                ));
                return;
            }
        }
        let owner = qualifier.map_or_else(|| erased_class_name(selector_ty), str::to_owned);
        if let Some((fqn, shape)) = super::binary_type(db, file, &owner)
            && shape.enum_constants.iter().any(|name| name == member)
        {
            self.result.resolved_symbols.push((
                expr.text_range(),
                Symbol::Bytecode(BytecodeId::new(
                    db,
                    file.view(db),
                    fqn,
                    Some(member.to_owned()),
                )),
            ));
        }
    }
    #[expect(
        clippy::too_many_lines,
        reason = "coverage, dominance and branch flow share the switch labels"
    )]
    pub(super) fn switch(&mut self, node: &SyntaxNode) -> (String, Nullness) {
        let Some(selector) = node.children().find(expression) else {
            return (String::new(), Nullness::Unspecified);
        };
        let (selector_ty, _) = self.expr(&selector);
        let file = self.body.file(self.db);
        let config = file.view(self.db).config(self.db);
        let level = config.source_level.feature();
        let preview = config
            .compiler_options
            .iter()
            .any(|option| option == "--enable-preview");
        let invalid_primitive_selector = matches!(
            selector_ty.as_str(),
            "boolean" | "long" | "float" | "double"
        ) && !(level >= 23 && preview);
        if selector_ty.is_empty()
            && selector.kind() == SyntaxKind::NameExpr
            && !self.vars.contains_key(&name(&selector))
            && imported_field_type(self, &selector).is_none()
            && !jux_db::file_decl_shape(self.db, file)
                .imports
                .iter()
                .any(|i| i.is_static && i.wildcard)
            && jux_augment::class_members(self.db, self.class)
                .extends
                .is_empty()
            && !jux_augment::class_members(self.db, self.class)
                .fields
                .iter()
                .any(|f| f.name == name(&selector))
        {
            self.report(
                "type/unresolved-switch-selector",
                "cannot resolve switch selector",
                &selector,
                Severity::Error,
            );
        }
        let class =
            jux_hir::resolve_in_class(self.db, self.class, &erased_class_name(&selector_ty));
        let space = class
            .and_then(|id| {
                let shape = jux_augment::class_members(self.db, id);
                (shape.kind == jux_stub::TypeKind::Record
                    || !shape.permits.is_empty()
                    || !implicit_permitted(self.db, id).is_empty())
                .then(|| {
                    pattern_space(
                        self.db,
                        file,
                        &selector_ty,
                        Some(self.class),
                        &mut Vec::new(),
                        false,
                    )
                })
                .flatten()
            })
            .or_else(|| {
                let (name, shape) =
                    super::binary_type(self.db, file, &erased_class_name(&selector_ty))?;
                if shape.permits.is_empty() {
                    return None;
                }
                let mut values = Vec::new();
                binary_pattern_space(self.db, file, &name, &mut Vec::new(), &mut values)?;
                Some(values)
            });
        let mut space_covered = space.as_ref().map(|s| vec![false; s.len()]);
        let dominance_space = space.as_ref().and_then(|values| {
            if class.is_none() {
                Some(values.clone())
            } else {
                pattern_space(
                    self.db,
                    file,
                    &selector_ty,
                    Some(self.class),
                    &mut Vec::new(),
                    true,
                )
            }
        });
        let mut dominance_covered = dominance_space.as_ref().map(|s| vec![false; s.len()]);
        let mut constants = HashSet::new();
        let mut string_constants = HashSet::new();
        let mut patterns: Vec<String> = Vec::new();
        let mut has_default = false;
        let mut default_node = None;
        let mut enhanced = false;
        let mut branches: Vec<HashMap<String, Value>> = Vec::new();
        let mut results: Vec<(String, Nullness)> = Vec::new();
        let Some(block) = node
            .children()
            .find(|n| n.kind() == SyntaxKind::SwitchBlock)
        else {
            return (String::new(), Nullness::Unspecified);
        };
        if invalid_primitive_selector {
            let has_constant = block
                .children()
                .flat_map(|group| group.children())
                .filter(|n| n.kind() == SyntaxKind::SwitchLabel)
                .flat_map(|label| label.children())
                .any(|elem| {
                    elem.kind() == SyntaxKind::CaseLabelElem
                        && name(&elem) != "default"
                        && elem.children().all(|n| !is_pattern(&n))
                });
            if level == 17 && selector_ty == "boolean" && !preview {
                self.report(
                    "semantic/preview-disabled",
                    "pattern matching in switch requires preview at this language level",
                    &selector,
                    Severity::Error,
                );
            } else if !has_constant {
                self.report(
                    "type/unsupported-switch-selector",
                    "this primitive switch selector requires primitive patterns in switch",
                    &selector,
                    Severity::Error,
                );
            }
        }
        let initial = self.vars.clone();
        for group in block.children() {
            self.vars.clone_from(&initial);
            let labels: Vec<_> = group
                .children()
                .filter(|n| n.kind() == SyntaxKind::SwitchLabel)
                .collect();
            for label in &labels {
                let guard = label.descendants().find(|n| n.kind() == SyntaxKind::Guard);
                let unconditional = guard.as_ref().is_none_or(|g| {
                    g.children()
                        .find(expression)
                        .is_some_and(|e| name(&e) == "true")
                });
                if label
                    .child_tokens()
                    .any(|t| t.kind() == SyntaxKind::DefaultKw)
                {
                    if has_default {
                        self.report(
                            "type/duplicate-default",
                            "duplicate default label",
                            label,
                            Severity::Error,
                        );
                    }
                    has_default = true;
                    default_node = Some(label.clone());
                }
                for elem in label
                    .children()
                    .filter(|n| n.kind() == SyntaxKind::CaseLabelElem)
                {
                    let text = name(&elem);
                    if text == "default" {
                        if has_default {
                            self.report(
                                "type/duplicate-default",
                                "duplicate default label",
                                &elem,
                                Severity::Error,
                            );
                        }
                        has_default = true;
                        default_node = Some(elem.clone());
                        continue;
                    }
                    let pattern = elem.children().find(is_pattern);
                    if pattern.is_none()
                        && !matches!(text.as_str(), "default" | "null")
                        && let Some(expr) = elem.children().find(expression)
                        && matches!(
                            expr.kind(),
                            SyntaxKind::NameExpr | SyntaxKind::FieldAccessExpr
                        )
                    {
                        self.record_enum_constant_label(&expr, &text, class, &selector_ty);
                    }
                    if pattern.is_none()
                        && text
                            .split_once('.')
                            .is_some_and(|(qualifier, _)| self.vars.contains_key(qualifier))
                    {
                        self.report(
                            "type/nonconstant-switch-label",
                            "a constant expression cannot use a variable as a qualifier",
                            &elem,
                            Severity::Error,
                        );
                    }
                    if invalid_primitive_selector && pattern.is_none() {
                        self.report(
                            "type/incompatible-switch-label",
                            "constant label is not compatible with the switch selector",
                            &elem,
                            Severity::Error,
                        );
                    }
                    if pattern.is_none()
                        && matches!(raw_type(&selector_ty), "Object" | "java.lang.Object")
                        && text != "null"
                        && elem.children().find(expression).is_some_and(|expr| {
                            matches!(
                                expr.kind(),
                                SyntaxKind::LiteralExpr | SyntaxKind::PrefixExpr
                            )
                        })
                    {
                        self.report(
                            "type/incompatible-switch-label",
                            "constant label is not compatible with the switch selector",
                            &elem,
                            Severity::Error,
                        );
                    }
                    if pattern.is_none()
                        && self
                            .body
                            .file(self.db)
                            .view(self.db)
                            .config(self.db)
                            .source_level
                            .feature()
                            < 21
                        && let Some(id) = class
                        && let Some((qualifier, member)) = text.rsplit_once('.')
                        && qualifier == raw_type(&selector_ty)
                        && jux_augment::class_members(self.db, id).kind == jux_stub::TypeKind::Enum
                        && jux_augment::class_members(self.db, id)
                            .enum_constants
                            .iter()
                            .any(|c| c == member)
                    {
                        self.report(
                            "type/qualified-enum-switch-label",
                            "enum switch labels must be unqualified before Java 21",
                            &elem,
                            Severity::Error,
                        );
                    }
                    // In the first preview a null label alone did not turn a
                    // traditional enum switch into an enhanced statement.
                    enhanced |= pattern.is_some() || level >= 18 && text == "null";
                    let ty = pattern
                        .as_ref()
                        .filter(|p| p.kind() == SyntaxKind::TypePattern)
                        .and_then(|p| p.children().find(type_node))
                        .map(|n| name(&n));
                    let matching: Vec<usize> = match (&space, &pattern) {
                        (Some(values), Some(p)) => values
                            .iter()
                            .enumerate()
                            .filter_map(|(i, v)| {
                                pattern_matches(self.db, file, Some(self.class), p, v).then_some(i)
                            })
                            .collect(),
                        (Some(values), None) => {
                            text.rsplit_once('.')
                                .map_or_else(Vec::new, |(qualifier, member)| {
                                    let id =
                                        jux_hir::resolve_in_class(self.db, self.class, qualifier);
                                    values
                                        .iter()
                                        .enumerate()
                                        .filter_map(|(i, value)| match value {
                                            PatternValue::EnumConstant(_, class, constant)
                                                if id.is_some()
                                                    && id == *class
                                                    && member == constant =>
                                            {
                                                Some(i)
                                            }
                                            _ => None,
                                        })
                                        .collect()
                                })
                        }
                        _ => Vec::new(),
                    };
                    let pattern_ty = pattern
                        .as_ref()
                        .and_then(|p| p.children().find(type_node))
                        .map(|n| name(&n));
                    let by_type = pattern_ty.as_ref().is_some_and(|t| {
                        t != "var"
                            && patterns.iter().any(|previous| {
                                type_context(self.db, file, Some(self.class))
                                    .strict(&Ty::parse(t), &Ty::parse(previous))
                            })
                    });
                    let dominance_matching: Vec<usize> = match (&dominance_space, &pattern) {
                        (Some(values), Some(p)) => values
                            .iter()
                            .enumerate()
                            .filter_map(|(i, value)| {
                                pattern_matches(self.db, file, Some(self.class), p, value)
                                    .then_some(i)
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    let by_space = pattern
                        .as_ref()
                        .is_some_and(|p| p.kind() == SyntaxKind::RecordPattern)
                        && !dominance_matching.is_empty()
                        && dominance_covered
                            .as_ref()
                            .is_some_and(|c| dominance_matching.iter().all(|&i| c[i]));
                    let constant_key = text
                        .rsplit_once('.')
                        .and_then(|(qualifier, member)| {
                            let id = class?;
                            let shape = jux_augment::class_members(self.db, id);
                            (shape.kind == jux_stub::TypeKind::Enum
                                && qualifier == raw_type(&selector_ty)
                                && shape.enum_constants.iter().any(|c| c == member))
                            .then_some(member)
                        })
                        .unwrap_or(&text);
                    let mut by_constant = pattern.is_none() && constants.contains(constant_key);
                    if pattern.is_none()
                        && matches!(raw_type(&selector_ty), "String" | "java.lang.String")
                        && text != "null"
                        && let Some(expr) = elem.children().find(expression)
                    {
                        if let Some(value) = string_constant(self, &expr, 0) {
                            by_constant |= !string_constants.insert(value);
                        } else if expr.kind() == SyntaxKind::LiteralExpr
                            && expr.first_token().is_some_and(|t| {
                                !matches!(
                                    t.kind(),
                                    SyntaxKind::StringLiteral | SyntaxKind::TextBlockLiteral
                                )
                            })
                            || imported_field_type(self, &expr).is_some_and(|ty| {
                                !matches!(raw_type(&ty), "String" | "java.lang.String")
                            })
                        {
                            self.report(
                                "type/incompatible-switch-label",
                                "case label is not compatible with the switch selector",
                                &elem,
                                Severity::Error,
                            );
                        } else if expr.descendants().any(|n| {
                            n.kind() == SyntaxKind::NameExpr && nonconstant_local(self, &n)
                        }) || expr
                            .descendants()
                            .any(|n| matches!(n.kind(), SyntaxKind::CallExpr | SyntaxKind::NewExpr))
                        {
                            self.report(
                                "type/nonconstant-switch-label",
                                "case label must be a constant expression",
                                &elem,
                                Severity::Error,
                            );
                        }
                    }
                    if by_type || by_space || by_constant {
                        self.report(
                            "type/dominated-pattern",
                            "case label is dominated by an earlier label",
                            &elem,
                            Severity::Error,
                        );
                    }
                    if unconditional {
                        if let Some(coverage) = &mut dominance_covered {
                            for index in dominance_matching {
                                coverage[index] = true;
                            }
                        }
                        if let Some(coverage) = &mut space_covered {
                            for index in matching {
                                coverage[index] = true;
                            }
                        }
                        if let Some(t) = ty {
                            patterns.push(t);
                        } else if pattern.is_none() {
                            constants.insert(constant_key.to_owned());
                        }
                    }
                    if let Some(p) = &pattern {
                        bind_pattern(self, p, &selector_ty);
                    }
                    if selector.kind() == SyntaxKind::NameExpr
                        && (pattern.is_some() || text == "null")
                        && let Some(value) = self.vars.get_mut(&name(&selector))
                    {
                        if text == "null" {
                            value.nullness = Nullness::Nullable;
                            value.definitely_null = true;
                        } else {
                            value.nullness = Nullness::NonNull;
                            value.definitely_null = false;
                        }
                    }
                }
                let default_only = (label
                    .child_tokens()
                    .any(|t| t.kind() == SyntaxKind::DefaultKw)
                    || label
                        .children()
                        .any(|n| n.kind() == SyntaxKind::CaseLabelElem && name(&n) == "default"))
                    && !label
                        .children()
                        .any(|n| n.kind() == SyntaxKind::CaseLabelElem && name(&n) == "null");
                if default_only
                    && selector.kind() == SyntaxKind::NameExpr
                    && let Some(value) = self.vars.get_mut(&name(&selector))
                {
                    value.nullness = Nullness::NonNull;
                    value.definitely_null = false;
                }
                if let Some(guard) = guard
                    && let Some(expr) = guard.children().find(expression)
                {
                    self.expr(&expr);
                }
            }
            for child in group
                .children()
                .filter(|n| n.kind() != SyntaxKind::SwitchLabel)
            {
                if node.kind() == SyntaxKind::SwitchExpr && expression(&child) {
                    results.push(self.expr(&child));
                } else {
                    self.statement(&child);
                    if node.kind() == SyntaxKind::SwitchExpr {
                        let mut yields = Vec::new();
                        yield_exprs(&child, &mut yields);
                        for expr in yields {
                            if let Some((_, ty, nullness)) = self
                                .result
                                .expr_types
                                .iter()
                                .rev()
                                .find(|(range, _, _)| *range == expr.text_range())
                            {
                                results.push((ty.clone(), *nullness));
                            }
                        }
                    }
                }
            }
            self.vars.retain(|key, _| initial.contains_key(key));
            branches.push(self.vars.clone());
        }
        let total_pattern = patterns.iter().any(|p| {
            if level >= 23 && preview && super::primitive(&selector_ty) && super::primitive(p) {
                primitive_pattern_total(&selector_ty, p)
            } else {
                type_context(self.db, file, Some(self.class))
                    .strict(&Ty::parse(&selector_ty), &Ty::parse(p))
                    || level >= 23 && preview && primitive_pattern_total(&selector_ty, p)
            }
        });
        let unconditional_pattern = patterns.iter().any(|pattern| {
            (!super::primitive(pattern) || super::primitive(&selector_ty))
                && if level >= 23 && preview && super::primitive(&selector_ty) {
                    primitive_pattern_total(&selector_ty, pattern)
                } else {
                    type_context(self.db, file, Some(self.class))
                        .strict(&Ty::parse(&selector_ty), &Ty::parse(pattern))
                }
        });
        if unconditional_pattern && let Some(default) = &default_node {
            self.report(
                "type/default-with-total-pattern",
                "a switch cannot have both a default label and an unconditional pattern",
                default,
                Severity::Error,
            );
        }
        let boolean_exhaustive = level >= 23
            && preview
            && matches!(
                raw_type(&selector_ty),
                "boolean" | "Boolean" | "java.lang.Boolean"
            )
            && constants.contains("true")
            && constants.contains("false");
        let mut proven_exhaustive = has_default || total_pattern || boolean_exhaustive;
        let mut known_missing = false;
        if let Some(id) = class {
            let shape = jux_augment::class_members(self.db, id);
            if shape.kind == jux_stub::TypeKind::Enum {
                let all = shape.enum_constants.iter().all(|c| constants.contains(c));
                proven_exhaustive |= all;
                known_missing |= !all;
            } else if let (Some(coverage), Some(values)) = (&space_covered, &space) {
                let all = coverage.iter().all(|covered| *covered);
                proven_exhaustive |= all;
                let final_patterns = patterns.iter().all(|pattern| {
                    let Some(id) =
                        jux_hir::resolve_in_class(self.db, self.class, &erased_class_name(pattern))
                    else {
                        return false;
                    };
                    let shape = jux_augment::class_members(self.db, id);
                    shape.kind == jux_stub::TypeKind::Record
                        || shape.kind == jux_stub::TypeKind::Enum
                        || shape
                            .modifiers
                            .split_whitespace()
                            .any(|modifier| modifier == "final")
                });
                known_missing |= values.iter().zip(coverage).any(|(value, covered)| {
                    !covered && (!matches!(value, PatternValue::Unknown(..)) || final_patterns)
                });
            } else if shape.permits.is_empty() && shape.kind != jux_stub::TypeKind::Record {
                known_missing = true;
            }
        } else if let Some(coverage) = &space_covered {
            let all = coverage.iter().all(|covered| *covered);
            proven_exhaustive |= all;
            known_missing |= !all;
        } else if !selector_ty.is_empty() {
            known_missing = true;
        }
        if !proven_exhaustive
            && known_missing
            && (node.kind() == SyntaxKind::SwitchExpr || enhanced)
        {
            self.report(
                "type/non-exhaustive-switch",
                "switch does not cover all possible cases",
                node,
                Severity::Error,
            );
        }
        if proven_exhaustive
            && (enhanced
                || node.kind() == SyntaxKind::SwitchExpr
                || matches!(
                    raw_type(&selector_ty),
                    "boolean" | "Boolean" | "java.lang.Boolean" | "long" | "float" | "double"
                ))
        {
            self.exhaustive_switches.insert(node.text_range());
        }
        if !proven_exhaustive || branches.is_empty() {
            branches.push(initial.clone());
        }
        self.vars = branches.remove(0);
        for branch in &branches {
            for (key, value) in &mut self.vars {
                if let Some(other) = branch.get(key) {
                    value.join(other);
                }
            }
        }
        let Some((mut ty, mut nullness)) = results.into_iter().reduce(|(left, ln), (right, rn)| {
            let cx = type_context(self.db, file, Some(self.class));
            let ty = if left.is_empty() || right.is_empty() {
                String::new()
            } else if cx.strict(&Ty::parse(&left), &Ty::parse(&right)) {
                right
            } else if cx.strict(&Ty::parse(&right), &Ty::parse(&left)) {
                left
            } else {
                String::new()
            };
            (ty, join_null(ln, rn))
        }) else {
            return (String::new(), Nullness::Unspecified);
        };
        if ty == "null" {
            ty.clear();
            nullness = Nullness::Nullable;
        }
        (ty, nullness)
    }
}
