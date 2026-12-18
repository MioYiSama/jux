//! Structural restrictions on switch and pattern constructs.

mod fallthrough;
mod pattern_bindings;
mod pattern_effective_final;
mod pattern_scope;
mod pattern_types;
mod switch_scope;

use jux_syntax::{SyntaxKind as K, SyntaxNode};

use super::Check;

impl Check<'_> {
    pub(super) fn switch_rules(&mut self, root: &SyntaxNode) {
        self.pattern_bindings(root);
        self.pattern_scope(root);
        self.pattern_effective_final(root);
        self.pattern_types(root);
        self.switch_fallthrough(root);
        self.switch_scopes(root);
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
        for node in root.descendants() {
            match node.kind() {
                K::SwitchLabel => self.label_features(&node, level, preview),
                K::TypePattern => {
                    self.pattern_var_type(&node);
                    if node
                        .parent()
                        .is_none_or(|parent| parent.kind() != K::InstanceofExpr)
                    {
                        self.primitive_pattern_feature(&node, level, preview);
                    }
                }
                K::YieldStmt if level >= 14 && !returns_from_switch_expression(&node) => {
                    self.emit(
                        "semantic/yield-outside-switch-expression",
                        "yield is only permitted within a switch expression",
                        node.text_range(),
                    );
                }
                K::CallExpr if level >= 14 => {
                    if let Some(callee) = node.children().next()
                        && callee.kind() == K::NameExpr
                        && callee.to_full_string().trim() == "yield"
                    {
                        self.emit(
                            "semantic/unqualified-yield-invocation",
                            "a method named yield must be invoked with a qualifier",
                            callee.text_range(),
                        );
                    }
                }
                K::RecordPattern => {
                    self.record_pattern_type(&node);
                    if let Some(ty) = node.children().find(|n| n.kind() == K::VarType) {
                        self.emit(
                            "semantic/var-record-pattern-type",
                            "var cannot name the record type of a deconstruction pattern",
                            ty.text_range(),
                        );
                    }
                }
                K::ReturnStmt if returns_from_switch_expression(&node) => self.emit(
                    "semantic/return-from-switch-expression",
                    "cannot return from within a switch expression",
                    node.text_range(),
                ),
                K::Guard => {
                    if node.child_tokens().any(|token| token.kind() == K::WhenKw)
                        && let Some(expr) = node.children().next()
                        && expr.to_full_string().trim() == "false"
                    {
                        self.emit(
                            "semantic/false-pattern-guard",
                            "a pattern guard cannot be the constant false",
                            expr.text_range(),
                        );
                    }
                }
                _ => {}
            }
        }
    }

    fn label_features(&mut self, label: &SyntaxNode, level: u16, preview: bool) {
        let mut patterns = 0;
        if level < 14
            && let Some(comma) = label.child_tokens().find(|t| t.kind() == K::Comma)
        {
            self.emit(
                "semantic/unsupported-feature",
                "multiple case labels require Java 14 or later",
                comma.text_range(),
            );
        }
        for elem in label.children().filter(|n| n.kind() == K::CaseLabelElem) {
            let pattern = elem
                .children()
                .find(|n| matches!(n.kind(), K::TypePattern | K::RecordPattern));
            if let Some(pattern) = pattern {
                if level < 21 && !(level >= 17 && preview) {
                    self.emit(
                        "semantic/unsupported-feature",
                        "pattern switch requires Java 21 or preview",
                        pattern.text_range(),
                    );
                }
                patterns += 1;
                if patterns > 1 && level < 22 && !(level == 21 && preview) {
                    self.emit(
                        "semantic/unsupported-feature",
                        "multiple patterns in a case label require Java 22 or later",
                        pattern.text_range(),
                    );
                }
            } else if elem
                .child_tokens()
                .any(|token| token.kind() == K::DefaultKw)
                && level < 21
                && !(level >= 17 && preview)
            {
                self.emit(
                    "semantic/unsupported-feature",
                    "default in a case label requires pattern switch",
                    elem.text_range(),
                );
            } else if elem.to_full_string().trim() == "null"
                && level < 21
                && !(level >= 17 && preview)
            {
                self.emit(
                    "semantic/unsupported-feature",
                    "case null requires Java 21 or preview",
                    elem.text_range(),
                );
            } else if let Some(expr) = elem.children().find(|n| n.kind() == K::NameExpr)
                && pattern_types::expression_type(&expr).is_none()
                && !self.case_constant_named(&expr)
                && (jux_hir::resolve_class_at(self.db, self.file, &expr).is_some()
                    || implicit_java_lang_type(expr.to_full_string().trim()))
            {
                self.emit(
                    "semantic/pattern-expected",
                    "a type in a case label must be followed by a pattern",
                    expr.text_range(),
                );
            }
        }
    }

    fn case_constant_named(&self, expr: &SyntaxNode) -> bool {
        let text = expr.to_full_string();
        let name = text.trim();
        let field = expr
            .ancestors()
            .filter(|node| matches!(node.kind(), K::ClassDecl | K::RecordDecl | K::EnumDecl))
            .any(|class| {
                class
                    .children()
                    .find(|node| node.kind() == K::ClassBody)
                    .is_some_and(|body| {
                        body.children()
                            .filter(|node| node.kind() == K::FieldDecl)
                            .any(|field| {
                                field
                                    .children()
                                    .filter(|node| node.kind() == K::VarDeclarator)
                                    .any(|declaration| {
                                        declaration.child_tokens().any(|token| {
                                            token.kind() == K::Ident && token.text() == name
                                        })
                                    })
                            })
                    })
            });
        if field {
            return true;
        }
        let Some(switch) = expr
            .ancestors()
            .find(|node| matches!(node.kind(), K::SwitchStmt | K::SwitchExpr))
        else {
            return false;
        };
        let Some(selector) = switch.children().next() else {
            return false;
        };
        let Some(ty) = pattern_types::expression_type(&selector) else {
            return false;
        };
        jux_hir::resolve_class_at(self.db, self.file, expr)
            .and_then(|scope| jux_hir::resolve_in_class(self.db, scope, &ty))
            .or_else(|| jux_hir::resolve_class(self.db, self.file, &ty))
            .is_some_and(|id| {
                let shape = jux_augment::class_members(self.db, id);
                shape.kind == jux_stub::TypeKind::Enum
                    && shape.enum_constants.iter().any(|constant| constant == name)
            })
    }

    fn primitive_pattern_feature(&mut self, pattern: &SyntaxNode, level: u16, preview: bool) {
        if pattern
            .parent()
            .is_some_and(|parent| parent.kind() == K::RecordPatternList)
        {
            return;
        }
        if let Some(ty) = pattern.children().find(|n| n.kind() == K::PrimitiveType)
            && !(level >= 23 && preview)
        {
            self.emit(
                if level >= 23 {
                    "semantic/preview-disabled"
                } else {
                    "type/primitive-pattern"
                },
                "primitive patterns require the primitive patterns language feature",
                ty.text_range(),
            );
        }
    }

    fn record_pattern_type(&mut self, pattern: &SyntaxNode) {
        let Some(ty) = pattern.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let Some(class) = jux_hir::resolve_class_at(self.db, self.file, &ty) else {
            return;
        };
        let shape = jux_augment::class_members(self.db, class);
        if shape.kind != jux_stub::TypeKind::Record {
            self.emit(
                "type/non-record-pattern",
                "deconstruction patterns require a record type",
                ty.text_range(),
            );
        } else if let Some(list) = pattern
            .children()
            .find(|n| n.kind() == K::RecordPatternList)
        {
            let count = list
                .children()
                .filter(|n| {
                    matches!(
                        n.kind(),
                        K::TypePattern | K::RecordPattern | K::UnnamedPattern
                    )
                })
                .count();
            if count != shape.components.len() {
                self.emit(
                    "type/record-pattern-arity",
                    "record pattern has the wrong number of components",
                    ty.text_range(),
                );
            }
        }
    }

    fn pattern_var_type(&mut self, pattern: &SyntaxNode) {
        if pattern
            .parent()
            .is_some_and(|p| p.kind() == K::RecordPatternList)
        {
            return;
        }
        if let Some(ty) = pattern.children().find(|n| n.kind() == K::VarType) {
            self.emit(
                "semantic/var-pattern-type",
                "var is only permitted in a record component pattern",
                ty.text_range(),
            );
        }
    }
}

fn implicit_java_lang_type(name: &str) -> bool {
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
            | "Number"
            | "Class"
            | "Throwable"
            | "Exception"
            | "RuntimeException"
            | "Error"
            | "Enum"
            | "Record"
            | "Iterable"
            | "Comparable"
            | "CharSequence"
            | "Runnable"
    )
}

fn returns_from_switch_expression(node: &SyntaxNode) -> bool {
    for ancestor in node.ancestors().skip(1) {
        match ancestor.kind() {
            K::SwitchExpr => return true,
            K::LambdaExpr
            | K::MethodDecl
            | K::ConstructorDecl
            | K::ClassDecl
            | K::RecordDecl
            | K::EnumDecl
            | K::InterfaceDecl => return false,
            _ => {}
        }
    }
    false
}
