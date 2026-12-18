//! Legality of declarations, initializer references, and receiver parameters.

mod source_rules;

use super::Check;
use jux_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};
use rustc_hash::FxHashMap;

fn is_type(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl | K::AnnotationDecl
    )
}

fn name(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.child_tokens().find(|t| t.kind() == K::Ident)
}

fn modifiers(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.children().find(|n| n.kind() == K::Modifiers)
}

fn has_modifier(node: &SyntaxNode, kind: K) -> bool {
    modifiers(node).is_some_and(|m| m.child_tokens().any(|t| t.kind() == kind))
}

fn erased_variable_type(variable: &SyntaxNode) -> Option<String> {
    let declaration = if variable.kind() == K::Param {
        variable.clone()
    } else {
        variable.parent()?
    };
    let ty = declaration
        .children()
        .find(|n| matches!(n.kind(), K::PrimitiveType | K::ClassType | K::ArrayType))?;
    let mut result = String::new();
    let mut depth = 0usize;
    for c in ty.to_full_string().chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 && !c.is_whitespace() => result.push(c),
            _ => {}
        }
    }
    for _ in variable.children().filter(|n| n.kind() == K::ArrayDim) {
        result.push_str("[]");
    }
    Some(result)
}

fn local_type(node: &SyntaxNode) -> bool {
    node.parent()
        .is_some_and(|p| p.kind() == K::LocalTypeDeclStmt)
}

fn enclosing_type(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors().skip(1).find(is_type)
}

fn local_conflict(node: &SyntaxNode, ident: &str) -> bool {
    node.ancestors()
        .skip(1)
        .take_while(|p| !is_type(p))
        .filter(|p| matches!(p.kind(), K::Block | K::SwitchBlock))
        .any(|block| {
            block
                .children()
                .take_while(|s| s.text_range().start() < node.text_range().start())
                .filter(|s| s.kind() == K::LocalTypeDeclStmt)
                .filter_map(|s| s.children().find(is_type))
                .any(|other| name(&other).is_some_and(|t| t.text() == ident))
        })
}

fn shadows_field(reference: &SyntaxNode, initializer: &SyntaxNode, ident: &str) -> bool {
    reference
        .ancestors()
        .take_while(|n| *n != *initializer)
        .any(|scope| {
            if scope.kind() == K::LambdaExpr {
                return scope
                    .children()
                    .filter(|n| {
                        matches!(n.kind(), K::LambdaParam | K::LambdaParamList | K::ParamList)
                    })
                    .any(|n| {
                        n.descendants()
                            .filter(|d| matches!(d.kind(), K::LambdaParam | K::Param))
                            .any(|d| name(&d).is_some_and(|t| t.text() == ident))
                    });
            }
            if matches!(scope.kind(), K::MethodDecl | K::ConstructorDecl) {
                return scope
                    .children()
                    .filter(|n| n.kind() == K::ParamList)
                    .any(|list| {
                        list.children()
                            .filter(|n| n.kind() == K::Param)
                            .any(|param| name(&param).is_some_and(|t| t.text() == ident))
                    });
            }
            if scope.kind() != K::Block {
                return false;
            }
            scope
                .children()
                .filter(|n| {
                    n.kind() == K::LocalVarDeclStmt
                        && n.text_range().start() < reference.text_range().start()
                })
                .any(|n| {
                    n.children()
                        .filter(|v| v.kind() == K::VarDeclarator)
                        .any(|v| name(&v).is_some_and(|t| t.text() == ident))
                })
        })
}

fn simple_assignment_target(reference: &SyntaxNode) -> bool {
    let mut target = reference.clone();
    while let Some(parent) = target.parent().filter(|p| p.kind() == K::ParenExpr) {
        target = parent;
    }
    target.parent().is_some_and(|parent| {
        parent.kind() == K::AssignExpr
            && parent.children().next().is_some_and(|lhs| lhs == target)
            && parent.child_tokens().any(|token| token.kind() == K::Eq)
    })
}

fn binary_name(node: &SyntaxNode) -> Option<String> {
    if local_type(node) {
        return None;
    }
    let ident = name(node)?;
    let Some(parent) = enclosing_type(node) else {
        return Some(ident.text().to_owned());
    };
    if node.ancestors().take_while(|a| *a != parent).any(|a| {
        matches!(
            a.kind(),
            K::MethodDecl | K::ConstructorDecl | K::InitializerBlock | K::NewExpr
        )
    }) {
        return None;
    }
    Some(format!("{}${}", binary_name(&parent)?, ident.text()))
}

impl Check<'_> {
    pub(super) fn declaration_legality(&mut self, root: &SyntaxNode) {
        let mut binaries = FxHashMap::default();
        for node in root.descendants() {
            self.check_source_declaration_rules(&node);
            if is_type(&node) {
                self.check_type_declaration(&node, &mut binaries);
            }
            match node.kind() {
                K::MethodDecl | K::ConstructorDecl | K::FieldDecl => {
                    self.check_access_modifiers(&node);
                }
                K::ReceiverParam => self.check_receiver(&node),
                K::ClassBody | K::EnumBody | K::AnnotationBody => self.check_fields(&node),
                K::InitializerBlock => self.check_initializer(&node),
                K::LocalVarDeclStmt => self.check_local_variables(&node),
                K::ParamList | K::LambdaParamList => self.check_duplicate_parameters(&node),
                _ => {}
            }
        }
    }

    fn check_type_declaration(
        &mut self,
        node: &SyntaxNode,
        binaries: &mut FxHashMap<String, SyntaxNode>,
    ) {
        let Some(ident) = name(node) else { return };
        self.check_access_modifiers(node);
        self.check_type_modifiers(node);
        self.check_synthetic_fields(node);
        if node.kind() == K::AnnotationDecl && local_type(node) {
            self.emit(
                "semantic/local-annotation",
                "annotation interfaces cannot be declared locally",
                ident.text_range(),
            );
        }
        if node
            .ancestors()
            .skip(1)
            .filter(is_type)
            .any(|a| name(&a).is_some_and(|n| n.text() == ident.text()))
            || (local_type(node) && local_conflict(node, ident.text()))
        {
            self.emit(
                "semantic/duplicate-type",
                format!("type {} is already defined in this scope", ident.text()),
                ident.text_range(),
            );
        }
        if let Some(binary) = binary_name(node)
            && binaries.insert(binary, node.clone()).is_some()
        {
            self.emit(
                "semantic/duplicate-binary-name",
                "types have the same binary name",
                ident.text_range(),
            );
        }
        if node
            .parent()
            .is_some_and(|p| p.kind() == K::CompilationUnit)
            && has_modifier(node, K::PublicKw)
            && self.file.view(self.db).config(self.db).complete
        {
            let path = self.file.path(self.db);
            if path.extension().is_some_and(|ext| ext == "java")
                && path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|stem| stem != ident.text())
            {
                self.emit(
                    "semantic/public-type-file-name",
                    format!(
                        "public type {} must be declared in {}.java",
                        ident.text(),
                        ident.text()
                    ),
                    ident.text_range(),
                );
            }
        }
    }

    fn check_synthetic_fields(&mut self, node: &SyntaxNode) {
        self.check_outer_synthetic_field(node);
        if !local_type(node) {
            return;
        }
        let Some(callable) = node.ancestors().skip(1).find(|n| {
            matches!(
                n.kind(),
                K::MethodDecl | K::ConstructorDecl | K::InitializerBlock
            )
        }) else {
            return;
        };
        let Some(body) = node.children().find(|n| n.kind() == K::ClassBody) else {
            return;
        };
        for field in body.children().filter(|n| n.kind() == K::FieldDecl) {
            for var in field.children().filter(|n| n.kind() == K::VarDeclarator) {
                let Some(ident) = name(&var) else { continue };
                let Some(captured) = ident.text().strip_prefix("val$") else {
                    continue;
                };
                let captured_type = callable.descendants().find_map(|n| {
                    (matches!(n.kind(), K::Param | K::VarDeclarator)
                        && n.text_range().start() < node.text_range().start()
                        && name(&n).is_some_and(|t| t.text() == captured)
                        && !n
                            .ancestors()
                            .take_while(|a| *a != callable)
                            .any(|n| is_type(&n)))
                    .then(|| erased_variable_type(&n))
                    .flatten()
                });
                let conflicts =
                    captured_type.is_some() && captured_type == erased_variable_type(&var);
                let own_field = body
                    .children()
                    .filter(|n| n.kind() == K::FieldDecl)
                    .any(|f| {
                        f.children()
                            .filter(|n| n.kind() == K::VarDeclarator)
                            .any(|v| name(&v).is_some_and(|t| t.text() == captured))
                    });
                let used = body
                    .descendants()
                    .filter(|n| n.kind() == K::NameExpr)
                    .any(|r| {
                        name(&r).is_some_and(|t| t.text() == captured)
                            && !shadows_field(&r, &body, captured)
                    });
                if conflicts && !own_field && used {
                    self.emit(
                        "semantic/synthetic-name-conflict",
                        format!("field {} conflicts with a captured variable", ident.text()),
                        ident.text_range(),
                    );
                }
            }
        }
    }

    fn check_outer_synthetic_field(&mut self, node: &SyntaxNode) {
        let Some(body) = node.children().find(|n| n.kind() == K::ClassBody) else {
            return;
        };
        let needs_outer = !has_modifier(node, K::StaticKw)
            && !local_type(node)
            && enclosing_type(node).is_some()
            && body.descendants().any(|n| {
                n.kind() == K::ThisExpr
                    && n.children().filter(|c| c.kind() == K::NameExpr).any(|c| {
                        name(&c).is_some_and(|q| {
                            node.ancestors()
                                .skip(1)
                                .filter(is_type)
                                .any(|outer| name(&outer).is_some_and(|t| t.text() == q.text()))
                        })
                    })
                    && !n
                        .ancestors()
                        .take_while(|a| *a != body)
                        .any(|n| is_type(&n))
            });
        let qualified_super = node.children().any(|n| n.kind() == K::ExtendsClause)
            && body
                .children()
                .filter(|n| n.kind() == K::ConstructorDecl)
                .any(|ctor| {
                    ctor.descendants()
                        .filter(|n| matches!(n.kind(), K::CallExpr | K::ExplicitCtorInvocation))
                        .any(|call| {
                            let qualified =
                                call.children().any(|n| {
                                    n.kind() == K::SuperExpr
                                        && n.child_tokens().any(|t| t.kind() == K::Dot)
                                }) || (call.child_tokens().any(|t| t.kind() == K::SuperKw)
                                    && call.child_tokens().any(|t| t.kind() == K::Dot));
                            qualified
                                && !call
                                    .ancestors()
                                    .take_while(|n| *n != ctor)
                                    .any(|n| is_type(&n) || n.kind() == K::LambdaExpr)
                        })
                });
        if !needs_outer && !qualified_super {
            return;
        }
        for field in body.children().filter(|n| n.kind() == K::FieldDecl) {
            for var in field.children().filter(|n| n.kind() == K::VarDeclarator) {
                if let Some(ident) = name(&var).filter(|n| n.text() == "this$0") {
                    self.emit(
                        "semantic/synthetic-name-conflict",
                        "field this$0 conflicts with an enclosing instance",
                        ident.text_range(),
                    );
                }
            }
        }
    }

    fn check_type_modifiers(&mut self, node: &SyntaxNode) {
        let Some(mods) = modifiers(node) else { return };
        let interface_member = node
            .parent()
            .and_then(|p| p.parent())
            .is_some_and(|p| matches!(p.kind(), K::InterfaceDecl | K::AnnotationDecl));
        for token in mods.child_tokens() {
            if token.kind() == K::SynchronizedKw
                || (interface_member && matches!(token.kind(), K::PrivateKw | K::ProtectedKw))
            {
                self.emit(
                    "semantic/invalid-type-modifier",
                    "modifier is not allowed on this type declaration",
                    token.text_range(),
                );
            }
        }
    }

    fn check_access_modifiers(&mut self, node: &SyntaxNode) {
        let Some(mods) = modifiers(node) else { return };
        let mut seen = false;
        for token in mods
            .child_tokens()
            .filter(|t| matches!(t.kind(), K::PublicKw | K::ProtectedKw | K::PrivateKw))
        {
            if seen {
                self.emit(
                    "semantic/conflicting-access-modifiers",
                    "access modifiers cannot be combined",
                    token.text_range(),
                );
            }
            seen = true;
        }
    }

    fn check_receiver(&mut self, node: &SyntaxNode) {
        let Some(list) = node.parent() else { return };
        let Some(decl) = list.parent() else { return };
        let first = list
            .children()
            .find(|n| matches!(n.kind(), K::Param | K::ReceiverParam));
        let ty = enclosing_type(&decl);
        let constructor = decl.kind() == K::ConstructorDecl;
        let target = if constructor {
            ty.as_ref().and_then(enclosing_type)
        } else {
            ty.clone()
        };
        let qualifier = node.child_tokens().find(|t| t.kind() == K::Ident);
        let valid_qualifier = if constructor {
            qualifier.as_ref().is_some_and(|q| {
                target
                    .as_ref()
                    .and_then(name)
                    .is_some_and(|n| n.text() == q.text())
            })
        } else {
            qualifier.is_none()
        };
        let receiver_type = node
            .children()
            .find(|n| n.kind() == K::ClassType)
            .and_then(|n| {
                n.children()
                    .filter(|d| d.kind() == K::ClassTypeSegment)
                    .last()
            })
            .and_then(|n| name(&n));
        let valid_type = receiver_type.as_ref().is_some_and(|r| {
            target
                .as_ref()
                .and_then(name)
                .is_some_and(|n| n.text() == r.text())
        });
        if first.as_ref() != Some(node)
            || has_modifier(&decl, K::StaticKw)
            || !node.child_tokens().any(|t| t.kind() == K::ThisKw)
            || !valid_qualifier
            || !valid_type
        {
            self.emit(
                "semantic/invalid-receiver",
                "invalid receiver parameter",
                node.text_range(),
            );
        }
    }

    fn check_fields(&mut self, body: &SyntaxNode) {
        let mut fields = FxHashMap::default();
        for field in body.children().filter(|n| n.kind() == K::FieldDecl) {
            for var in field.children().filter(|n| n.kind() == K::VarDeclarator) {
                if let Some(ident) = name(&var)
                    && fields
                        .insert(ident.text().to_owned(), var.clone())
                        .is_some()
                {
                    self.emit(
                        "semantic/duplicate-field",
                        format!("field {} is already declared", ident.text()),
                        ident.text_range(),
                    );
                }
            }
        }
        for field in body.children().filter(|n| n.kind() == K::FieldDecl) {
            self.check_field_references(&field, &fields);
        }
        for init in body.children().filter(|n| n.kind() == K::InitializerBlock) {
            self.check_field_references(&init, &fields);
        }
    }

    fn check_field_references(
        &mut self,
        initializer: &SyntaxNode,
        fields: &FxHashMap<String, SyntaxNode>,
    ) {
        let interface = initializer
            .parent()
            .and_then(|b| b.parent())
            .is_some_and(|p| matches!(p.kind(), K::InterfaceDecl | K::AnnotationDecl));
        let is_static = interface || has_modifier(initializer, K::StaticKw);
        for reference in initializer
            .descendants()
            .filter(|n| n.kind() == K::NameExpr)
        {
            if reference
                .ancestors()
                .take_while(|a| *a != *initializer)
                .any(|a| {
                    is_type(&a)
                        || matches!(a.kind(), K::ClassBody | K::MethodDecl | K::ConstructorDecl)
                })
            {
                continue;
            }
            let Some(ident) = name(&reference) else {
                continue;
            };
            if shadows_field(&reference, initializer, ident.text()) {
                continue;
            }
            let Some(target) = fields.get(ident.text()) else {
                continue;
            };
            let Some(field) = target.parent() else {
                continue;
            };
            if (interface || has_modifier(&field, K::StaticKw)) != is_static {
                continue;
            }
            let current = reference.ancestors().find(|n| {
                n.kind() == K::VarDeclarator && n.parent().is_some_and(|p| p == *initializer)
            });
            let is_self = current.as_ref() == Some(target);
            if !is_self && target.text_range().start() <= reference.text_range().start() {
                continue;
            }
            if simple_assignment_target(&reference) {
                continue;
            }
            self.emit(
                if is_self {
                    "semantic/illegal-self-reference"
                } else {
                    "semantic/illegal-forward-reference"
                },
                "illegal reference to field during initialization",
                ident.text_range(),
            );
        }
    }

    fn check_duplicate_parameters(&mut self, list: &SyntaxNode) {
        let mut names = rustc_hash::FxHashSet::default();
        for param in list
            .children()
            .filter(|n| matches!(n.kind(), K::Param | K::LambdaParam))
        {
            if let Some(ident) = name(&param)
                && !names.insert(ident.text().to_owned())
            {
                self.emit(
                    "semantic/duplicate-parameter",
                    format!("parameter {} is already declared", ident.text()),
                    ident.text_range(),
                );
            }
        }
    }

    fn check_local_variables(&mut self, declaration: &SyntaxNode) {
        let Some(block) = declaration.parent().filter(|n| n.kind() == K::Block) else {
            return;
        };
        let mut names = rustc_hash::FxHashSet::default();
        for stmt in block.children().filter(|n| {
            n.kind() == K::LocalVarDeclStmt
                && n.text_range().start() <= declaration.text_range().start()
        }) {
            for var in stmt.children().filter(|n| n.kind() == K::VarDeclarator) {
                if let Some(ident) = name(&var) {
                    let duplicate = !names.insert(ident.text().to_owned());
                    if duplicate && stmt == *declaration {
                        self.emit(
                            "semantic/duplicate-local",
                            format!("local variable {} is already declared", ident.text()),
                            ident.text_range(),
                        );
                    }
                }
            }
        }
    }

    fn check_initializer(&mut self, init: &SyntaxNode) {
        if init
            .children()
            .find(|n| n.kind() == K::Block)
            .and_then(|block| block.children().last())
            .is_some_and(|last| {
                matches!(
                    last.kind(),
                    K::ThrowStmt | K::ReturnStmt | K::BreakStmt | K::ContinueStmt
                )
            })
        {
            self.emit(
                "semantic/initializer-cannot-complete",
                "initializer must be able to complete normally",
                init.text_range(),
            );
        }
        for stmt in init
            .descendants()
            .filter(|n| matches!(n.kind(), K::ReturnStmt | K::BreakStmt | K::ContinueStmt))
        {
            if stmt.ancestors().take_while(|a| *a != *init).any(|a| {
                is_type(&a)
                    || matches!(a.kind(), K::LambdaExpr | K::MethodDecl | K::ConstructorDecl)
            }) {
                continue;
            }
            let invalid = match stmt.kind() {
                K::ReturnStmt => true,
                K::BreakStmt => !stmt.ancestors().take_while(|a| *a != *init).any(|a| {
                    matches!(
                        a.kind(),
                        K::ForStmt
                            | K::EnhancedForStmt
                            | K::WhileStmt
                            | K::DoWhileStmt
                            | K::SwitchStmt
                            | K::LabeledStmt
                    )
                }),
                K::ContinueStmt => !stmt.ancestors().take_while(|a| *a != *init).any(|a| {
                    matches!(
                        a.kind(),
                        K::ForStmt | K::EnhancedForStmt | K::WhileStmt | K::DoWhileStmt
                    )
                }),
                _ => false,
            };
            if invalid {
                self.emit(
                    "semantic/invalid-initializer-exit",
                    "invalid control transfer in initializer",
                    stmt.text_range(),
                );
            }
        }
    }
}
