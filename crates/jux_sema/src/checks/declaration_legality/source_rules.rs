//! Source-level declaration and lambda restrictions.

use super::{Check, K, SyntaxNode, has_modifier, is_type, local_type, modifiers, name};

fn inner_body(body: &SyntaxNode) -> bool {
    let Some(owner) = body.parent() else {
        return false;
    };
    if matches!(owner.kind(), K::NewExpr | K::EnumConstant) {
        return true;
    }
    owner.kind() == K::ClassDecl
        && (local_type(&owner)
            || (!has_modifier(&owner, K::StaticKw)
                && owner.parent().is_some_and(|p| p.kind() == K::ClassBody)
                && owner
                    .ancestors()
                    .skip(1)
                    .find(is_type)
                    .is_some_and(|p| !matches!(p.kind(), K::InterfaceDecl | K::AnnotationDecl))))
}

fn declared_field_is_nonconstant(owner: &SyntaxNode, ident: &str) -> Option<bool> {
    let body = owner
        .children()
        .find(|n| matches!(n.kind(), K::ClassBody | K::EnumBody | K::AnnotationBody))?;
    for field in body.children().filter(|n| n.kind() == K::FieldDecl) {
        for var in field.children().filter(|n| n.kind() == K::VarDeclarator) {
            if name(&var).is_some_and(|t| t.text() == ident) {
                let implicit_final = matches!(owner.kind(), K::InterfaceDecl | K::AnnotationDecl);
                return Some(!implicit_final && !has_modifier(&field, K::FinalKw));
            }
        }
    }
    None
}

fn known_nonconstant_reference(reference: &SyntaxNode) -> bool {
    let (qualifier, ident) = match reference.kind() {
        K::NameExpr
            if reference
                .parent()
                .is_none_or(|p| p.kind() != K::FieldAccessExpr) =>
        {
            (None, name(reference))
        }
        K::FieldAccessExpr => {
            let Some(qualifier) = reference
                .children()
                .next()
                .filter(|n| n.kind() == K::NameExpr)
                .and_then(|n| name(&n))
            else {
                return false;
            };
            (Some(qualifier), name(reference))
        }
        _ => return false,
    };
    let Some(ident) = ident else { return false };
    for owner in reference.ancestors().filter(is_type) {
        if let Some(qualifier) = &qualifier {
            if declared_field_is_nonconstant(&owner, qualifier.text()).is_some() {
                return false;
            }
            let Some(body) = owner.children().find(|n| n.kind() == K::ClassBody) else {
                continue;
            };
            let Some(qualified_type) = body
                .children()
                .filter(is_type)
                .find(|n| name(n).is_some_and(|t| t.text() == qualifier.text()))
            else {
                continue;
            };
            return declared_field_is_nonconstant(&qualified_type, ident.text()).unwrap_or(false);
        }
        if let Some(nonconstant) = declared_field_is_nonconstant(&owner, ident.text()) {
            return nonconstant;
        }
    }
    false
}

fn provably_nonconstant(field: &SyntaxNode, var: &SyntaxNode) -> bool {
    if var.children().any(|n| n.kind() == K::ArrayDim)
        || !field.children().any(|n| {
            n.kind() == K::PrimitiveType
                || (n.kind() == K::ClassType
                    && matches!(n.to_full_string().trim(), "String" | "java.lang.String"))
        })
    {
        return true;
    }
    var.descendants().any(|n| {
        matches!(
            n.kind(),
            K::CallExpr
                | K::NewExpr
                | K::NewArrayExpr
                | K::ArrayAccessExpr
                | K::LambdaExpr
                | K::ClassLiteralExpr
        ) || (n.kind() == K::LiteralExpr && n.child_tokens().any(|t| t.kind() == K::NullKw))
            || known_nonconstant_reference(&n)
    })
}

impl Check<'_> {
    pub(super) fn check_source_declaration_rules(&mut self, node: &SyntaxNode) {
        let level = self
            .file
            .view(self.db)
            .config(self.db)
            .source_level
            .feature();
        if level >= 10
            && (is_type(node) || node.kind() == K::TypeParam)
            && let Some(ident) = name(node).filter(|t| t.text() == "var")
        {
            self.emit(
                "semantic/restricted-type-name",
                "var cannot be used as a type name since Java 10",
                ident.text_range(),
            );
        }
        match node.kind() {
            K::ConstructorDecl => {
                if let Some(token) = modifiers(node)
                    .and_then(|m| m.child_tokens().find(|t| t.kind() == K::StrictfpKw))
                {
                    self.emit(
                        "semantic/invalid-constructor-modifier",
                        "strictfp is not allowed on a constructor",
                        token.text_range(),
                    );
                }
            }
            K::FieldDecl => {
                self.check_interface_initializers(node);
                if level < 16 {
                    self.check_inner_static_field(node);
                }
            }
            K::MethodDecl if level < 16 && has_modifier(node, K::StaticKw) => {
                if node.parent().is_some_and(|body| inner_body(&body))
                    && let Some(ident) = name(node)
                {
                    self.emit(
                        "semantic/inner-static-declaration",
                        "inner classes cannot declare static methods before Java 16",
                        ident.text_range(),
                    );
                }
            }
            K::InterfaceDecl | K::EnumDecl if level < 16 => self.check_old_nested_type(node),
            K::ClassDecl | K::RecordDecl if level < 16 && !local_type(node) => {
                if (has_modifier(node, K::StaticKw) || node.kind() == K::RecordDecl)
                    && node.parent().is_some_and(|body| inner_body(&body))
                    && let Some(ident) = name(node)
                {
                    self.emit(
                        "semantic/inner-static-declaration",
                        "inner classes cannot declare static types before Java 16",
                        ident.text_range(),
                    );
                }
            }
            K::InitializerBlock if level < 16 && has_modifier(node, K::StaticKw) => {
                if node.parent().is_some_and(|body| inner_body(&body))
                    && let Some(token) = modifiers(node)
                        .and_then(|m| m.child_tokens().find(|t| t.kind() == K::StaticKw))
                {
                    self.emit(
                        "semantic/inner-static-declaration",
                        "inner classes cannot declare static initializers before Java 16",
                        token.text_range(),
                    );
                }
            }
            K::LambdaParamList => self.check_lambda_parameters(node, level),
            _ => {}
        }
    }

    fn check_interface_initializers(&mut self, field: &SyntaxNode) {
        if !field
            .parent()
            .and_then(|p| p.parent())
            .is_some_and(|p| matches!(p.kind(), K::InterfaceDecl | K::AnnotationDecl))
        {
            return;
        }
        for var in field.children().filter(|n| n.kind() == K::VarDeclarator) {
            if !var.child_tokens().any(|t| t.kind() == K::Eq)
                && let Some(ident) = name(&var)
            {
                self.emit(
                    "semantic/interface-field-initializer",
                    "interface fields require an initializer",
                    ident.text_range(),
                );
            }
        }
    }

    fn check_inner_static_field(&mut self, field: &SyntaxNode) {
        if !has_modifier(field, K::StaticKw) || !field.parent().is_some_and(|p| inner_body(&p)) {
            return;
        }
        for var in field.children().filter(|n| n.kind() == K::VarDeclarator) {
            if (!has_modifier(field, K::FinalKw)
                || !var.child_tokens().any(|t| t.kind() == K::Eq)
                || provably_nonconstant(field, &var))
                && let Some(ident) = name(&var)
            {
                self.emit("semantic/inner-static-declaration", "inner classes cannot declare static fields other than constant variables before Java 16", ident.text_range());
            }
        }
    }

    fn check_old_nested_type(&mut self, node: &SyntaxNode) {
        let local = local_type(node);
        let nested_inner = node.parent().is_some_and(|p| inner_body(&p));
        if !local && !nested_inner {
            return;
        }
        let keyword = if node.kind() == K::EnumDecl {
            K::EnumKw
        } else {
            K::InterfaceKw
        };
        if let Some(token) = node.child_tokens().find(|t| t.kind() == keyword) {
            self.emit(
                "semantic/inner-static-declaration",
                "this declaration is not allowed in an inner class or local scope before Java 16",
                token.text_range(),
            );
        }
    }

    fn check_lambda_parameters(&mut self, list: &SyntaxNode, level: u16) {
        let mut implicit = false;
        let mut explicit = false;
        let mut inferred = false;
        for param in list.children().filter(|n| n.kind() == K::LambdaParam) {
            let var = param.children().find(|n| n.kind() == K::VarType);
            if let Some(var) = var {
                // Before Java 10, var in a typed lambda is an ordinary identifier.
                if level < 10 {
                    explicit = true;
                    continue;
                }
                inferred = true;
                if level < 11 {
                    self.emit(
                        "semantic/unsupported-feature",
                        "var lambda parameters require Java 11 or later",
                        Self::feature_span(&var),
                    );
                }
                if let Some(dim) = param.children().find(|n| n.kind() == K::ArrayDim) {
                    self.emit(
                        "semantic/invalid-var-array",
                        "var lambda parameters cannot have array dimensions",
                        dim.text_range(),
                    );
                }
            } else if param.children().any(|n| n.kind() != K::Modifiers) {
                explicit = true;
            } else {
                implicit = true;
            }
        }
        if (implicit && explicit) || (level >= 11 && inferred && (implicit || explicit)) {
            let span = list
                .children()
                .find(|n| n.kind() == K::LambdaParam)
                .map_or(list.text_range(), |n| n.text_range());
            self.emit(
                "semantic/mixed-lambda-parameters",
                "lambda parameters must use the same declaration style",
                span,
            );
        }
    }
}
