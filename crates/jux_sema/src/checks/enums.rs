//! Restrictions specific to enum declarations and initialization.

use super::Check;
use jux_augment::class_members;
use jux_stub::TypeKind;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use rustc_hash::FxHashSet;

fn modifier(node: &SyntaxNode, kind: K) -> bool {
    node.children()
        .find(|n| n.kind() == K::Modifiers)
        .is_some_and(|m| m.child_tokens().any(|t| t.kind() == kind))
}

fn name(node: &SyntaxNode) -> Option<jux_syntax::SyntaxToken> {
    node.child_tokens().find(|t| t.kind() == K::Ident)
}

fn params(node: &SyntaxNode) -> usize {
    node.children()
        .find(|n| n.kind() == K::ParamList)
        .map_or(0, |p| p.children().filter(|n| n.kind() == K::Param).count())
}

fn constant_variable(field: &SyntaxNode, var: &SyntaxNode) -> bool {
    if !modifier(field, K::FinalKw) || var.children().any(|n| n.kind() == K::ArrayDim) {
        return false;
    }
    let scalar = field.children().any(|n| {
        n.kind() == K::PrimitiveType
            || (n.kind() == K::ClassType
                && matches!(n.to_full_string().trim(), "String" | "java.lang.String"))
    });
    if !scalar {
        return false;
    }
    let Some(init) = var.children().find(|n| n.kind() != K::ArrayDim) else {
        return false;
    };
    !init.descendants().any(|n| {
        matches!(
            n.kind(),
            K::CallExpr | K::NewExpr | K::NewArrayExpr | K::ArrayAccessExpr | K::LambdaExpr
        ) || (n.kind() == K::LiteralExpr && n.child_tokens().any(|t| t.kind() == K::NullKw))
    })
}

fn enum_fields(body: &SyntaxNode) -> FxHashSet<String> {
    let mut fields = FxHashSet::default();
    for member in body.children() {
        if member.kind() == K::EnumConstant {
            if let Some(token) = name(&member) {
                fields.insert(token.text().to_owned());
            }
        } else if member.kind() == K::FieldDecl && modifier(&member, K::StaticKw) {
            for var in member.children().filter(|n| n.kind() == K::VarDeclarator) {
                if !constant_variable(&member, &var)
                    && let Some(token) = name(&var)
                {
                    fields.insert(token.text().to_owned());
                }
            }
        }
    }
    fields
}

fn shadowed(scope: &SyntaxNode, ident: &str) -> bool {
    scope.descendants().any(|n| match n.kind() {
        K::Param | K::LambdaParam => n
            .child_tokens()
            .any(|t| t.kind() == K::Ident && t.text() == ident),
        K::VarDeclarator if n.parent().is_some_and(|p| p.kind() != K::FieldDecl) => {
            name(&n).is_some_and(|t| t.text() == ident)
        }
        _ => false,
    })
}

fn constant_shadows(node: &SyntaxNode, body: &SyntaxNode, ident: &str) -> bool {
    let mut current = node.parent();
    while let Some(parent) = current {
        if parent == *body {
            break;
        }
        if parent.kind() == K::ClassBody
            && parent.parent().is_some_and(|p| p.kind() == K::EnumConstant)
        {
            return parent
                .children()
                .filter(|n| n.kind() == K::FieldDecl)
                .any(|field| {
                    field
                        .children()
                        .filter(|n| n.kind() == K::VarDeclarator)
                        .any(|var| name(&var).is_some_and(|t| t.text() == ident))
                });
        }
        current = parent.parent();
    }
    false
}

fn reference_scope(node: &SyntaxNode, body: &SyntaxNode) -> Option<SyntaxNode> {
    let mut current = node.parent();
    let mut scope = None;
    while let Some(parent) = current {
        if parent == *body {
            return scope;
        }
        match parent.kind() {
            K::ConstructorDecl => scope = Some(parent.clone()),
            K::InitializerBlock | K::FieldDecl if !modifier(&parent, K::StaticKw) => {
                scope = Some(parent.clone());
            }
            K::MethodDecl
            | K::ClassDecl
            | K::EnumDecl
            | K::RecordDecl
            | K::InterfaceDecl
            | K::AnnotationDecl
            | K::InitializerBlock
            | K::FieldDecl => return None,
            K::EnumConstant if scope.is_none() => return None,
            _ => {}
        }
        current = parent.parent();
    }
    None
}

impl Check<'_> {
    pub(super) fn enum_rules(&mut self, root: &SyntaxNode) {
        for declaration in root.descendants().filter(|n| n.kind() == K::EnumDecl) {
            self.enum_declaration(&declaration);
        }
        self.enum_subclasses(root);
    }

    fn enum_declaration(&mut self, declaration: &SyntaxNode) {
        let Some(enum_name) = name(declaration) else {
            return;
        };
        let Some(body) = declaration.children().find(|n| n.kind() == K::EnumBody) else {
            return;
        };
        if let Some(modifiers) = declaration.children().find(|n| n.kind() == K::Modifiers) {
            for token in modifiers.child_tokens().filter(|t| {
                matches!(
                    t.kind(),
                    K::AbstractKw | K::FinalKw | K::SealedKw | K::NonSealedKw
                )
            }) {
                self.emit(
                    "semantic/invalid-enum-modifier",
                    "enum declaration cannot have this modifier",
                    token.text_range(),
                );
            }
        }
        for member in body.children() {
            if member.kind() == K::EnumConstant
                && let Some(constant) = name(&member)
            {
                for expr in member
                    .descendants()
                    .filter(|n| n.kind() == K::FieldAccessExpr)
                {
                    if expr
                        .children()
                        .next()
                        .and_then(|n| n.first_token())
                        .is_some_and(|id| id.text() == enum_name.text())
                        && expr
                            .last_token()
                            .is_some_and(|id| id.text() == constant.text())
                        && !expr
                            .ancestors()
                            .take_while(|n| n != &member)
                            .any(|n| matches!(n.kind(), K::ClassBody | K::LambdaExpr))
                    {
                        self.emit(
                            "semantic/illegal-self-reference",
                            "an enum constant cannot refer to itself in its initializer",
                            expr.text_range(),
                        );
                    }
                }
            }
            if member.kind() == K::ConstructorDecl
                && let Some(modifiers) = member.children().find(|n| n.kind() == K::Modifiers)
            {
                for token in modifiers
                    .child_tokens()
                    .filter(|t| matches!(t.kind(), K::PublicKw | K::ProtectedKw))
                {
                    self.emit(
                        "semantic/invalid-enum-constructor",
                        "enum constructor cannot be public or protected",
                        token.text_range(),
                    );
                }
            }
            if member.kind() == K::MethodDecl {
                self.enum_finalize(&member);
            }
            if member.kind() == K::EnumConstant
                && let Some(class_body) = member.children().find(|n| n.kind() == K::ClassBody)
            {
                for method in class_body.children().filter(|n| n.kind() == K::MethodDecl) {
                    self.enum_finalize(&method);
                }
                if class_body.children().any(|method| {
                    method.kind() == K::MethodDecl && modifier(&method, K::AbstractKw)
                }) && let Some(token) = name(&member)
                {
                    self.emit(
                        "semantic/abstract-enum-constant",
                        "enum constant class cannot declare an abstract method",
                        token.text_range(),
                    );
                }
            }
        }
        self.enum_abstract_methods(&body, &enum_name);
        self.enum_static_references(&body, enum_name.text());
    }

    fn enum_finalize(&mut self, method: &SyntaxNode) {
        if params(method) == 0
            && let Some(token) = name(method)
            && token.text() == "finalize"
        {
            self.emit(
                "semantic/enum-finalize",
                "enum classes cannot declare finalize()",
                token.text_range(),
            );
        }
    }

    fn enum_abstract_methods(&mut self, body: &SyntaxNode, enum_name: &jux_syntax::SyntaxToken) {
        let methods: Vec<_> = body
            .children()
            .filter(|n| n.kind() == K::MethodDecl && modifier(n, K::AbstractKw))
            .collect();
        if methods.is_empty() {
            return;
        }
        let constants: Vec<_> = body
            .children()
            .filter(|n| n.kind() == K::EnumConstant)
            .collect();
        if constants.is_empty() {
            self.emit(
                "semantic/abstract-enum-constant",
                "enum with abstract methods must declare constants implementing them",
                enum_name.text_range(),
            );
            return;
        }
        for constant in constants {
            let Some(token) = name(&constant) else {
                continue;
            };
            let class_body = constant.children().find(|n| n.kind() == K::ClassBody);
            let missing = methods.iter().any(|method| {
                let Some(required) = name(method) else {
                    return false;
                };
                !class_body.as_ref().is_some_and(|b| {
                    b.children().any(|m| {
                        m.kind() == K::MethodDecl
                            && !modifier(&m, K::AbstractKw)
                            && name(&m).is_some_and(|n| n.text() == required.text())
                            && params(&m) == params(method)
                    })
                })
            });
            if missing {
                self.emit(
                    "semantic/abstract-enum-constant",
                    "enum constant must implement abstract methods",
                    token.text_range(),
                );
            }
        }
    }

    fn enum_static_references(&mut self, body: &SyntaxNode, enum_name: &str) {
        let fields = enum_fields(body);
        if fields.is_empty() {
            return;
        }
        for expr in body
            .descendants()
            .filter(|n| matches!(n.kind(), K::NameExpr | K::FieldAccessExpr))
        {
            let Some(scope) = reference_scope(&expr, body) else {
                continue;
            };
            if expr.parent().is_some_and(|p| {
                p.kind() == K::CallExpr && p.children().next().is_some_and(|callee| callee == expr)
            }) {
                continue;
            }
            let Some(token) = expr.last_token() else {
                continue;
            };
            if !fields.contains(token.text()) {
                continue;
            }
            let qualified = expr.kind() == K::FieldAccessExpr;
            if qualified {
                let Some(receiver) = expr.children().next() else {
                    continue;
                };
                if receiver.kind() != K::NameExpr
                    || receiver.first_token().is_none_or(|t| t.text() != enum_name)
                    || shadowed(&scope, enum_name)
                {
                    continue;
                }
            } else if shadowed(&scope, token.text())
                || constant_shadows(&expr, body, token.text())
                || expr
                    .parent()
                    .is_some_and(|p| p.kind() == K::FieldAccessExpr)
            {
                continue;
            }
            self.emit(
                "semantic/enum-static-reference",
                "enum initialization cannot reference a non-constant static field",
                token.text_range(),
            );
        }
    }

    fn enum_subclasses(&mut self, root: &SyntaxNode) {
        for class in root.descendants().filter(|n| n.kind() == K::ClassDecl) {
            let Some(clause) = class.children().find(|n| n.kind() == K::ExtendsClause) else {
                continue;
            };
            let Some(ty) = clause.children().find(|n| n.kind() == K::ClassType) else {
                continue;
            };
            let spelling = ty.to_full_string();
            let base = spelling.trim().split('<').next().unwrap_or("").trim();
            let is_enum = if base == "java.lang.Enum" {
                true
            } else if let Some(id) = super::annotation_use::resolve(self, self.file, &ty, base) {
                class_members(self.db, id).kind == TypeKind::Enum
            } else {
                base == "Enum"
            };
            if is_enum {
                self.emit(
                    "semantic/extends-enum",
                    "enum types cannot be explicitly subclassed",
                    ty.text_range(),
                );
            }
        }
    }
}
