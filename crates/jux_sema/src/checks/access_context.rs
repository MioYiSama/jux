//! Instance availability in static contexts and constructor prologues.

use super::Check;
use jux_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

fn is_type(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        K::ClassDecl | K::EnumDecl | K::RecordDecl | K::InterfaceDecl | K::AnnotationDecl
    )
}

fn name(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.child_tokens().find(|t| t.kind() == K::Ident)
}

fn modifier(node: &SyntaxNode, kind: K) -> bool {
    node.children()
        .find(|n| n.kind() == K::Modifiers)
        .is_some_and(|n| n.child_tokens().any(|t| t.kind() == kind))
}

fn enclosing_type(node: &SyntaxNode) -> Option<SyntaxNode> {
    let mut cursor = node.parent();
    while let Some(n) = cursor {
        if is_type(&n) {
            return Some(n);
        }
        cursor = n.parent();
    }
    None
}

fn body(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.children()
        .find(|n| matches!(n.kind(), K::ClassBody | K::EnumBody))
}

fn anonymous_body(node: &SyntaxNode) -> bool {
    node.kind() == K::ClassBody && node.parent().is_some_and(|p| p.kind() == K::NewExpr)
}

fn static_context(node: &SyntaxNode) -> bool {
    let mut cursor = node.parent();
    while let Some(n) = cursor {
        if is_type(&n) || anonymous_body(&n) {
            return false;
        }
        if matches!(n.kind(), K::MethodDecl | K::FieldDecl | K::InitializerBlock) {
            return modifier(&n, K::StaticKw);
        }
        if n.kind() == K::ConstructorDecl {
            return false;
        }
        cursor = n.parent();
    }
    false
}

fn prologue(node: &SyntaxNode) -> Option<SyntaxNode> {
    let mut cursor = node.parent();
    while let Some(n) = cursor {
        if n.kind() == K::ConstructorDecl {
            let block = n.children().find(|c| c.kind() == K::Block)?;
            let invocation = block
                .children()
                .find(|c| c.kind() == K::ExplicitCtorInvocation)?;
            return (node.text_range().start() < invocation.text_range().end()).then_some(n);
        }
        if is_type(&n) || anonymous_body(&n) {
            return None;
        }
        cursor = n.parent();
    }
    None
}

fn type_named(root: &SyntaxNode, ident: &str) -> Option<SyntaxNode> {
    root.descendants()
        .find(|n| is_type(n) && name(n).is_some_and(|t| t.text() == ident))
}

fn type_at(root: &SyntaxNode, site: &SyntaxNode, ident: &str) -> Option<SyntaxNode> {
    let mut best: Option<(SyntaxNode, SyntaxNode)> = None;
    for ty in root
        .descendants()
        .filter(|n| is_type(n) && local_type(n) && name(n).is_some_and(|t| t.text() == ident))
    {
        let Some(scope) = ty.parent().and_then(|p| p.parent()) else {
            continue;
        };
        if scope.text_range().start() <= site.text_range().start()
            && scope.text_range().end() >= site.text_range().end()
            && ty.text_range().start() <= site.text_range().start()
            && best
                .as_ref()
                .is_none_or(|(_, old)| scope.text_range().start() >= old.text_range().start())
        {
            best = Some((ty, scope));
        }
    }
    if let Some((ty, _)) = best {
        return Some(ty);
    }
    let mut context = enclosing_type(site);
    while let Some(ty) = context {
        if name(&ty).is_some_and(|t| t.text() == ident) {
            return Some(ty);
        }
        if let Some(found) = body(&ty).and_then(|b| {
            b.children()
                .find(|n| is_type(n) && name(n).is_some_and(|t| t.text() == ident))
        }) {
            return Some(found);
        }
        context = enclosing_type(&ty);
    }
    root.children()
        .find(|n| is_type(n) && name(n).is_some_and(|t| t.text() == ident))
}

fn superclass(root: &SyntaxNode, ty: &SyntaxNode) -> Option<SyntaxNode> {
    let clause = ty.children().find(|n| n.kind() == K::ExtendsClause)?;
    let class_type = clause.children().find(|n| n.kind() == K::ClassType)?;
    let mut parts = class_type
        .children()
        .filter(|n| n.kind() == K::ClassTypeSegment);
    let first = parts.next().and_then(|n| name(&n))?;
    let mut class = type_at(root, ty, first.text())?;
    for part in parts {
        let ident = name(&part)?;
        class = body(&class)?
            .children()
            .find(|n| is_type(n) && name(n).is_some_and(|t| t.text() == ident.text()))?;
    }
    Some(class)
}

fn is_subclass(root: &SyntaxNode, ty: &SyntaxNode, target: &SyntaxNode) -> bool {
    let mut current = Some(ty.clone());
    for _ in 0..32 {
        let Some(class) = current else { return false };
        if class == *target {
            return true;
        }
        current = superclass(root, &class);
    }
    false
}

fn member(
    root: &SyntaxNode,
    ty: &SyntaxNode,
    ident: &str,
    method: bool,
) -> Option<(SyntaxNode, bool)> {
    let mut current = Some(ty.clone());
    let mut depth = 0;
    while let Some(class) = current {
        if let Some(b) = body(&class) {
            for item in b.children() {
                let found = if method {
                    item.kind() == K::MethodDecl && name(&item).is_some_and(|t| t.text() == ident)
                } else {
                    item.kind() == K::FieldDecl
                        && item
                            .children()
                            .filter(|n| n.kind() == K::VarDeclarator)
                            .any(|n| name(&n).is_some_and(|t| t.text() == ident))
                };
                if found && (depth == 0 || !modifier(&item, K::PrivateKw)) {
                    return Some((item, depth == 0));
                }
            }
        }
        depth += 1;
        if depth > 32 {
            break;
        }
        current = superclass(root, &class);
    }
    None
}

fn local_variable(node: &SyntaxNode, ident: &str) -> Option<SyntaxNode> {
    let mut child = node.clone();
    while let Some(scope) = child.parent() {
        if is_type(&scope) || anonymous_body(&scope) {
            break;
        }
        let matches_name = |n: &SyntaxNode| name(n).is_some_and(|t| t.text() == ident);
        let found = match scope.kind() {
            K::Block | K::SwitchGroup => scope
                .children()
                .take_while(|n| *n != child)
                .filter(|n| n.kind() == K::LocalVarDeclStmt)
                .flat_map(|n| n.children().collect::<Vec<_>>())
                .filter(|n| n.kind() == K::VarDeclarator && matches_name(n))
                .last(),
            K::LocalVarDeclStmt | K::ForInit | K::Resource => scope
                .children()
                .take_while(|n| n.text_range().start() <= node.text_range().start())
                .filter(|n| n.kind() == K::VarDeclarator && matches_name(n))
                .last(),
            K::ForStmt => scope
                .children()
                .find(|n| n.kind() == K::ForInit)
                .and_then(|init| {
                    init.children()
                        .filter(|n| {
                            n.kind() == K::VarDeclarator
                                && matches_name(n)
                                && n.text_range().start() <= node.text_range().start()
                        })
                        .last()
                }),
            K::EnhancedForStmt if scope.children().last().is_some_and(|body| body == child) => {
                matches_name(&scope).then(|| scope.clone())
            }
            K::CatchClause => scope
                .children()
                .find(|n| n.kind() == K::CatchParam && matches_name(n)),
            K::MethodDecl | K::ConstructorDecl => scope
                .children()
                .find(|n| n.kind() == K::ParamList)
                .and_then(|list| {
                    list.children()
                        .find(|n| n.kind() == K::Param && matches_name(n))
                }),
            K::LambdaExpr => scope
                .children()
                .find(|n| n.kind() == K::LambdaParamList)
                .and_then(|list| {
                    list.children()
                        .find(|n| n.kind() == K::LambdaParam && matches_name(n))
                })
                .or_else(|| {
                    scope
                        .children()
                        .find(|n| n.kind() == K::LambdaParam && matches_name(n))
                }),
            K::TryStmt if child.kind() != K::CatchClause && child.kind() != K::FinallyClause => {
                scope
                    .children()
                    .find(|n| n.kind() == K::ResourceSpec)
                    .and_then(|spec| {
                        spec.children()
                            .filter(|n| n.kind() == K::Resource)
                            .flat_map(|n| n.children().collect::<Vec<_>>())
                            .filter(|n| {
                                n.kind() == K::VarDeclarator
                                    && matches_name(n)
                                    && n.text_range().start() <= node.text_range().start()
                            })
                            .last()
                    })
            }
            _ => None,
        };
        if found.is_some() {
            return found;
        }
        child = scope;
    }
    None
}

fn shadowed(node: &SyntaxNode, ident: &str) -> bool {
    local_variable(node, ident).is_some()
}

fn assignment_target(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| {
        p.kind() == K::AssignExpr
            && p.children().next().is_some_and(|lhs| lhs == *node)
            && p.child_tokens().any(|t| t.kind() == K::Eq)
    })
}

fn own_assignment(node: &SyntaxNode, ty: &SyntaxNode) -> bool {
    let target = if node.kind() == K::ThisExpr {
        let Some(parent) = node.parent() else {
            return false;
        };
        if parent.kind() != K::FieldAccessExpr {
            return false;
        }
        parent
    } else {
        node.clone()
    };
    if !assignment_target(&target) {
        return false;
    }
    let Some(token) = target.last_token() else {
        return false;
    };
    body(ty).is_some_and(|b| {
        b.children()
            .filter(|n| n.kind() == K::FieldDecl && !modifier(n, K::StaticKw))
            .any(|f| {
                f.children()
                    .filter(|n| n.kind() == K::VarDeclarator)
                    .any(|v| name(&v).is_some_and(|n| n.text() == token.text()))
            })
    })
}

fn qualified_owner(node: &SyntaxNode) -> Option<String> {
    node.children()
        .next()?
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .filter(|token| token.kind() == K::Ident)
        .last()
        .map(|token| token.text().to_owned())
}

fn static_enclosing_boundary(node: &SyntaxNode, target: &str) -> bool {
    let mut cursor = enclosing_type(node);
    while let Some(ty) = cursor {
        if name(&ty).is_some_and(|t| t.text() == target) {
            return false;
        }
        if modifier(&ty, K::StaticKw)
            || matches!(ty.kind(), K::EnumDecl | K::RecordDecl | K::InterfaceDecl)
        {
            return true;
        }
        cursor = enclosing_type(&ty);
    }
    false
}

fn same_nest(a: &SyntaxNode, b: &SyntaxNode) -> bool {
    fn outermost(node: &SyntaxNode) -> SyntaxNode {
        let mut ty = node.clone();
        while let Some(parent) = enclosing_type(&ty) {
            ty = parent;
        }
        ty
    }
    outermost(a) == outermost(b)
}

fn declared_type(root: &SyntaxNode, declaration: &SyntaxNode) -> Option<SyntaxNode> {
    let class_type = declaration.children().find(|n| n.kind() == K::ClassType)?;
    let ident = class_type
        .descendants()
        .find(|n| n.kind() == K::ClassTypeSegment)
        .and_then(|n| name(&n))?;
    type_named(root, ident.text())
}

fn expression_type(root: &SyntaxNode, expr: &SyntaxNode) -> Option<SyntaxNode> {
    match expr.kind() {
        K::NameExpr => {
            let ident = expr.first_token()?;
            let mut cursor = expr.parent();
            while let Some(scope) = cursor {
                if matches!(scope.kind(), K::MethodDecl | K::ConstructorDecl) {
                    if let Some(var) = scope.descendants().find(|n| {
                        matches!(n.kind(), K::Param | K::VarDeclarator)
                            && n.text_range().start() < expr.text_range().start()
                            && name(n).is_some_and(|t| t.text() == ident.text())
                    }) {
                        let declaration = if var.kind() == K::Param {
                            var
                        } else {
                            var.parent()?
                        };
                        if let Some(ty) = declared_type(root, &declaration) {
                            return Some(ty);
                        }
                    }
                    break;
                }
                cursor = scope.parent();
            }
            let ty = enclosing_type(expr)?;
            let (field, _) = member(root, &ty, ident.text(), false)?;
            declared_type(root, &field)
        }
        K::FieldAccessExpr => {
            let receiver = expr.children().next()?;
            let ty = expression_type(root, &receiver)?;
            let field = expr.last_token()?;
            let (declaration, _) = member(root, &ty, field.text(), false)?;
            declared_type(root, &declaration)
        }
        K::NewExpr => declared_type(root, expr),
        _ => None,
    }
}

fn type_parameter(node: &SyntaxNode, ident: &str) -> Option<SyntaxNode> {
    let mut scope = Some(node.clone());
    while let Some(current) = scope {
        if let Some(list) = current.children().find(|n| n.kind() == K::TypeParamList)
            && let Some(param) = list
                .children()
                .find(|n| n.kind() == K::TypeParam && name(n).is_some_and(|t| t.text() == ident))
        {
            return Some(param);
        }
        scope = current.parent();
    }
    None
}

fn variable_declaration(root: &SyntaxNode, expr: &SyntaxNode) -> Option<SyntaxNode> {
    let token = expr.first_token()?;
    let mut cursor = expr.parent();
    while let Some(scope) = cursor {
        if matches!(scope.kind(), K::MethodDecl | K::ConstructorDecl)
            && let Some(var) = scope.descendants().find(|n| {
                matches!(n.kind(), K::Param | K::VarDeclarator)
                    && n.text_range().start() < expr.text_range().start()
                    && name(n).is_some_and(|t| t.text() == token.text())
            })
        {
            return if var.kind() == K::Param {
                Some(var)
            } else {
                var.parent()
            };
        }
        if is_type(&scope) {
            break;
        }
        cursor = scope.parent();
    }
    let ty = enclosing_type(expr)?;
    member(root, &ty, token.text(), false).map(|(field, _)| field)
}

fn receiver_parameter(root: &SyntaxNode, expr: &SyntaxNode) -> Option<SyntaxNode> {
    match expr.kind() {
        K::NameExpr => {
            let token = expr.first_token()?;
            if let Some(decl) = variable_declaration(root, expr) {
                let ty = decl.children().find(|n| n.kind() == K::ClassType)?;
                let ident = ty
                    .children()
                    .find(|n| n.kind() == K::ClassTypeSegment)
                    .and_then(|n| name(&n))?;
                type_parameter(&decl, ident.text())
            } else {
                type_parameter(expr, token.text())
            }
        }
        K::FieldAccessExpr => {
            let owner = expression_type(root, &expr.children().next()?)?;
            let field = name(expr)?;
            let (decl, _) = member(root, &owner, field.text(), false)?;
            let ty = decl.children().find(|n| n.kind() == K::ClassType)?;
            let ident = ty
                .children()
                .find(|n| n.kind() == K::ClassTypeSegment)
                .and_then(|n| name(&n))?;
            type_parameter(&decl, ident.text())
        }
        _ => None,
    }
}

fn bound_class(root: &SyntaxNode, parameter: &SyntaxNode) -> Option<SyntaxNode> {
    let mut param = parameter.clone();
    for _ in 0..32 {
        let bound = param.children().find(|n| n.kind() == K::TypeBound)?;
        let class_type = bound.children().find(|n| n.kind() == K::ClassType)?;
        let ident = class_type
            .children()
            .find(|n| n.kind() == K::ClassTypeSegment)
            .and_then(|n| name(&n))?;
        if let Some(next) = type_parameter(&param, ident.text()) {
            param = next;
        } else {
            return type_at(root, &param, ident.text());
        }
    }
    None
}

fn private_bound_member(
    root: &SyntaxNode,
    parameter: &SyntaxNode,
    ident: &str,
    method: bool,
) -> bool {
    let mut current = bound_class(root, parameter);
    for _ in 0..32 {
        let Some(class) = current else { return false };
        if let Some(item) = body(&class).and_then(|b| {
            b.children().find(|item| {
                if method {
                    item.kind() == K::MethodDecl && name(item).is_some_and(|t| t.text() == ident)
                } else {
                    item.kind() == K::FieldDecl
                        && item
                            .children()
                            .filter(|n| n.kind() == K::VarDeclarator)
                            .any(|n| name(&n).is_some_and(|t| t.text() == ident))
                }
            })
        }) {
            return modifier(&item, K::PrivateKw);
        }
        current = superclass(root, &class);
    }
    false
}

fn protected_object_member(root: &SyntaxNode, parameter: &SyntaxNode, ident: &str) -> bool {
    // These are the protected zero-argument instance methods declared by java.lang.Object.
    if !matches!(ident, "clone" | "finalize") {
        return false;
    }
    let Some(bound) = parameter.children().find(|n| n.kind() == K::TypeBound) else {
        return true;
    };
    let mut types = bound.children().filter(|n| n.kind() == K::ClassType);
    let Some(first) = types.next() else {
        return false;
    };
    let spelling = first.to_full_string();
    let spelling = spelling.trim();
    if !matches!(spelling, "Object" | "java.lang.Object")
        || spelling == "Object" && type_at(root, parameter, "Object").is_some()
    {
        return false;
    }
    !types.any(|ty| {
        let Some(token) = ty
            .children()
            .find(|n| n.kind() == K::ClassTypeSegment)
            .and_then(|n| name(&n))
        else {
            return false;
        };
        let Some(interface) = type_at(root, parameter, token.text()) else {
            return false;
        };
        member(root, &interface, ident, true).is_some_and(|(method, _)| {
            !modifier(&method, K::PrivateKw)
                && method
                    .children()
                    .find(|n| n.kind() == K::ParamList)
                    .is_some_and(|params| !params.children().any(|n| n.kind() == K::Param))
        })
    })
}

fn implicitly_static_type(node: &SyntaxNode) -> bool {
    modifier(node, K::StaticKw)
        || matches!(
            node.kind(),
            K::EnumDecl | K::RecordDecl | K::InterfaceDecl | K::AnnotationDecl
        )
        || enclosing_type(node)
            .is_some_and(|owner| matches!(owner.kind(), K::InterfaceDecl | K::AnnotationDecl))
}

fn local_type(node: &SyntaxNode) -> bool {
    node.parent()
        .is_some_and(|p| p.kind() == K::LocalTypeDeclStmt)
}

fn captures_local(root: &SyntaxNode, ty: &SyntaxNode) -> bool {
    ty.descendants()
        .filter(|n| n.kind() == K::NameExpr)
        .any(|reference| {
            let Some(token) = reference.first_token() else {
                return false;
            };
            let is_method = reference.parent().is_some_and(|p| {
                p.kind() == K::CallExpr && p.children().next().is_some_and(|c| c == reference)
            });
            !is_method
                && !shadowed(&reference, token.text())
                && enclosing_type(&reference)
                    .is_none_or(|owner| member(root, &owner, token.text(), false).is_none())
                && local_variable(ty, token.text()).is_some()
        })
}

fn crosses_static(node: &SyntaxNode, until: &SyntaxNode) -> bool {
    let mut cursor = node.parent();
    while let Some(n) = cursor {
        if until.ancestors().any(|ancestor| ancestor == n) {
            return false;
        }
        if matches!(n.kind(), K::MethodDecl | K::FieldDecl | K::InitializerBlock)
            && modifier(&n, K::StaticKw)
        {
            return true;
        }
        cursor = n.parent();
    }
    false
}

fn direct_superinterface(ty: &SyntaxNode, ident: &str) -> bool {
    let clause_kind = if matches!(ty.kind(), K::InterfaceDecl | K::AnnotationDecl) {
        K::ExtendsClause
    } else {
        K::ImplementsClause
    };
    ty.children()
        .filter(|n| n.kind() == clause_kind)
        .any(|clause| {
            clause
                .children()
                .filter(|n| n.kind() == K::ClassType)
                .any(|class| {
                    class
                        .children()
                        .filter(|n| n.kind() == K::ClassTypeSegment)
                        .last()
                        .and_then(|segment| name(&segment))
                        .is_some_and(|token| token.text() == ident)
                })
        })
}

fn enclosing_named(node: &SyntaxNode, ident: &str) -> bool {
    let mut current = enclosing_type(node);
    while let Some(ty) = current {
        if name(&ty).is_some_and(|t| t.text() == ident) {
            return true;
        }
        current = enclosing_type(&ty);
    }
    false
}

impl Check<'_> {
    pub(super) fn access_context(&mut self, root: &SyntaxNode) {
        for node in root.descendants() {
            match node.kind() {
                K::ThisExpr | K::SuperExpr => self.instance_keyword(root, &node),
                K::NameExpr => self.implicit_member(root, &node),
                K::NewExpr => {
                    self.early_inner_creation(root, &node);
                    self.qualified_creation(root, &node);
                    self.local_creation(root, &node);
                }
                K::MethodRefExpr => self.constructor_reference(root, &node),
                K::FieldAccessExpr => {
                    self.inaccessible_receiver(root, &node);
                    self.type_qualified_field(root, &node);
                    self.type_variable_member(root, &node);
                }
                K::ClassType => self.inaccessible_type(root, &node),
                K::ClassDecl => self.inner_superclass(root, &node),
                K::ReceiverParam => {
                    if static_context(&node)
                        && let Some(token) = node.child_tokens().find(|t| t.kind() == K::ThisKw)
                    {
                        self.emit(
                            "semantic/static-instance-reference",
                            "static methods cannot declare a receiver parameter",
                            token.text_range(),
                        );
                    }
                }
                _ => {}
            }
        }
    }

    fn local_creation(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        let Some(ty) = node.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let Some(token) = ty
            .descendants()
            .find(|n| n.kind() == K::ClassTypeSegment)
            .and_then(|n| name(&n))
        else {
            return;
        };
        let Some(created) = type_at(root, node, token.text()) else {
            return;
        };
        if local_type(&created)
            && captures_local(root, &created)
            && crosses_static(node, &created)
            && let Some(new) = node.child_tokens().find(|t| t.kind() == K::NewKw)
        {
            self.emit(
                "semantic/static-local-capture",
                "local class captures variables unavailable in this static context",
                new.text_range(),
            );
        }
    }

    fn constructor_reference(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        if !node.child_tokens().any(|t| t.kind() == K::NewKw) {
            return;
        }
        let Some(receiver) = node.children().next() else {
            return;
        };
        let Some(token) = receiver.first_token() else {
            return;
        };
        let Some(mut created) = type_at(root, node, token.text()).or_else(|| {
            let mut outer = enclosing_type(node)?;
            for _ in 0..32 {
                outer = superclass(root, &outer)?;
                if let Some(nested) = body(&outer)?
                    .children()
                    .find(|c| is_type(c) && name(c).is_some_and(|t| t.text() == token.text()))
                {
                    return Some(nested);
                }
            }
            None
        }) else {
            return;
        };
        for part in receiver
            .descendants_with_tokens()
            .filter_map(jux_syntax::SyntaxElement::into_token)
            .filter(|t| t.kind() == K::Ident)
            .skip(1)
        {
            let Some(nested) = body(&created).and_then(|b| {
                b.children()
                    .find(|n| is_type(n) && name(n).is_some_and(|t| t.text() == part.text()))
            }) else {
                return;
            };
            created = nested;
        }
        if implicitly_static_type(&created) || local_type(&created) {
            return;
        }
        let Some(owner) = enclosing_type(&created) else {
            return;
        };
        if owner.children().any(|n| n.kind() == K::TypeParamList)
            && !receiver.descendants().any(|n| n.kind() == K::TypeArgList)
            && let Some(enclosing) = name(&owner)
            && let Some(decl) = node
                .ancestors()
                .find(|a| matches!(a.kind(), K::FieldDecl | K::LocalVarDeclStmt))
            && decl
                .children()
                .filter(|n| n.kind() == K::ClassType)
                .any(|ty| {
                    ty.descendants().any(|seg| {
                        seg.kind() == K::ClassTypeSegment
                            && name(&seg).is_some_and(|n| n.text() == enclosing.text())
                            && seg.children().any(|n| n.kind() == K::TypeArgList)
                    })
                })
        {
            self.diagnostics.push(jux_diagnostics::Diagnostic::new(
                "type/unchecked-conversion",
                jux_diagnostics::Severity::Warning,
                "raw enclosing instance in constructor reference",
                jux_diagnostics::FileSpan::new(self.file.file_id(self.db), receiver.text_range()),
            ));
        }
        if static_context(node) {
            self.emit(
                "semantic/static-instance-reference",
                "inner class constructor requires an enclosing instance",
                token.text_range(),
            );
        } else if prologue(node).is_some()
            && enclosing_type(node).is_some_and(|current| is_subclass(root, &current, &owner))
        {
            self.emit(
                "semantic/early-instance-reference",
                "inner class constructor requires the current instance",
                token.text_range(),
            );
        }
    }

    fn inner_superclass(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        let Some(base) = superclass(root, node) else {
            return;
        };
        if local_type(&base) {
            if captures_local(root, &base)
                && crosses_static(node, &base)
                && let Some(token) = name(node)
            {
                self.emit(
                    "semantic/static-local-capture",
                    "local superclass captures variables unavailable in this static context",
                    token.text_range(),
                );
            }
            return;
        }
        let Some(owner) = enclosing_type(&base) else {
            return;
        };
        if modifier(&base, K::StaticKw) {
            return;
        }
        let Some(owner_name) = name(&owner) else {
            return;
        };
        if (modifier(node, K::StaticKw) || static_enclosing_boundary(node, owner_name.text()))
            && !body(node).is_some_and(|b| b.children().any(|n| n.kind() == K::ConstructorDecl))
            && let Some(token) = name(node)
        {
            self.emit(
                "semantic/missing-enclosing-instance",
                "superclass requires an enclosing instance",
                token.text_range(),
            );
        }
    }

    fn type_variable_member(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        let Some(receiver) = node.children().next() else {
            return;
        };
        let Some(parameter) = receiver_parameter(root, &receiver) else {
            return;
        };
        let Some(token) = name(node) else { return };
        let method = node.parent().is_some_and(|p| {
            p.kind() == K::CallExpr && p.children().next().is_some_and(|callee| callee == *node)
        });
        let no_arguments = method
            && node
                .parent()
                .and_then(|p| p.children().find(|n| n.kind() == K::ArgList))
                .is_some_and(|args| args.children().next().is_none());
        if private_bound_member(root, &parameter, token.text(), method)
            || no_arguments && protected_object_member(root, &parameter, token.text())
        {
            self.emit(
                "semantic/inaccessible-member",
                "member is not accessible through this type variable",
                token.text_range(),
            );
        }
    }

    fn type_qualified_field(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        let Some(receiver) = node.children().next() else {
            return;
        };
        if receiver.kind() != K::NameExpr {
            return;
        }
        let Some(token) = receiver.first_token() else {
            return;
        };
        if shadowed(&receiver, token.text()) || expression_type(root, &receiver).is_some() {
            return;
        }
        let Some(ty) = type_named(root, token.text()) else {
            return;
        };
        let Some(field) = name(node) else { return };
        if let Some((decl, _)) = member(root, &ty, field.text(), false)
            && !matches!(ty.kind(), K::InterfaceDecl | K::AnnotationDecl)
            && !modifier(&decl, K::StaticKw)
        {
            self.emit(
                "semantic/static-instance-reference",
                "instance field cannot be accessed through a type",
                field.text_range(),
            );
        }
    }

    fn qualified_creation(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        let Some(receiver) = node.children().next() else {
            return;
        };
        if receiver.kind() == K::ClassType {
            return;
        }
        let Some(class_type) = node.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let mut segments = class_type
            .children()
            .filter(|n| n.kind() == K::ClassTypeSegment);
        let Some(first) = segments.next().and_then(|n| name(&n)) else {
            return;
        };
        if let Some(extra) = segments.next().and_then(|n| name(&n)) {
            self.emit(
                "semantic/qualified-inner-type",
                "a qualified class creation requires a simple member type name",
                extra.text_range(),
            );
            return;
        }
        let local_static = expression_type(root, &receiver)
            .and_then(|owner| body(&owner))
            .is_some_and(|b| {
                b.children().any(|n| {
                    is_type(&n)
                        && modifier(&n, K::StaticKw)
                        && name(&n).is_some_and(|t| t.text() == first.text())
                })
            });
        let imported_static = self.external_qualified_static(&receiver, first.text());
        if local_static || imported_static {
            self.emit(
                "semantic/qualified-static-creation",
                "a static nested class cannot be created with an enclosing instance",
                first.text_range(),
            );
        }
    }

    fn external_qualified_static(&self, receiver: &SyntaxNode, ident: &str) -> bool {
        let Some(ty) = receiver.children().find(|n| n.kind() == K::ClassType) else {
            return false;
        };
        let text = ty.to_full_string();
        let Some(owner) = jux_hir::resolve_class(self.db, self.file, text.trim()) else {
            return false;
        };
        let Some(nested) = jux_hir::resolve_in_class(self.db, owner, ident) else {
            return false;
        };
        let shape = jux_db::file_decl_shape(self.db, nested.file(self.db));
        shape
            .types
            .get(nested.index(self.db) as usize)
            .is_some_and(|t| super::has(&t.modifiers, "static"))
    }

    fn inaccessible_receiver(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        let Some(receiver) = node.children().next() else {
            return;
        };
        if let Some(class) = self.external_expression_type(&receiver)
            && self.external_inaccessible(class)
            && let Some(token) = name(node)
        {
            self.emit(
                "semantic/inaccessible-type",
                "member is selected from an inaccessible type",
                token.text_range(),
            );
        }
        let Some(ty) = expression_type(root, &receiver) else {
            return;
        };
        if matches!(receiver.kind(), K::NewExpr | K::CallExpr | K::ThisExpr)
            && let Some(selected) = name(node)
            && body(&ty).is_some_and(|b| {
                b.children()
                    .any(|n| is_type(&n) && name(&n).is_some_and(|t| t.text() == selected.text()))
            })
        {
            self.emit(
                "semantic/qualified-type-expression",
                "a member type must be selected from a type, not an expression",
                node.text_range(),
            );
        }
        let Some(context) = enclosing_type(node) else {
            return;
        };
        if modifier(&ty, K::PrivateKw)
            && !same_nest(&ty, &context)
            && let Some(token) = node.child_tokens().find(|t| t.kind() == K::Ident)
        {
            self.emit(
                "semantic/inaccessible-type",
                "member is declared in an inaccessible type",
                token.text_range(),
            );
        }
    }

    fn external_expression_type(&self, node: &SyntaxNode) -> Option<jux_hir::ClassId> {
        match node.kind() {
            K::NameExpr => {
                let token = node.first_token()?;
                let mut cursor = node.parent();
                while let Some(scope) = cursor {
                    if matches!(scope.kind(), K::MethodDecl | K::ConstructorDecl) {
                        let var = scope.descendants().find(|n| {
                            matches!(n.kind(), K::Param | K::VarDeclarator)
                                && n.text_range().start() < node.text_range().start()
                                && name(n).is_some_and(|t| t.text() == token.text())
                        })?;
                        let declaration = if var.kind() == K::Param {
                            var
                        } else {
                            var.parent()?
                        };
                        let ty = declaration.children().find(|n| n.kind() == K::ClassType)?;
                        return jux_hir::resolve_class(
                            self.db,
                            self.file,
                            ty.to_full_string().trim(),
                        );
                    }
                    cursor = scope.parent();
                }
                None
            }
            K::FieldAccessExpr => {
                let owner = self.external_expression_type(&node.children().next()?)?;
                let token = name(node)?;
                let shape = jux_db::file_decl_shape(self.db, owner.file(self.db));
                let ty = shape.types.get(owner.index(self.db) as usize)?;
                let field = ty.fields.iter().find(|f| f.name == token.text())?;
                let field_type = field.ty.trim().trim_end_matches("[]").trim();
                jux_hir::resolve_in_class(self.db, owner, field_type)
            }
            K::CallExpr => self.external_call_type(node),
            _ => None,
        }
    }

    fn external_call_type(&self, node: &SyntaxNode) -> Option<jux_hir::ClassId> {
        let target = node.children().next()?;
        let token = name(&target)?;
        let owner = if target.kind() == K::FieldAccessExpr {
            self.external_expression_type(&target.children().next()?)?
        } else {
            let enclosing = enclosing_type(node)?;
            jux_hir::resolve_class(self.db, self.file, name(&enclosing)?.text())?
        };
        let arity = node
            .children()
            .find(|n| n.kind() == K::ArgList)?
            .children()
            .count();
        let mut pending = vec![owner];
        let mut visited = Vec::new();
        while let Some(class) = pending.pop() {
            if visited.contains(&class) {
                continue;
            }
            visited.push(class);
            let shape = jux_db::file_decl_shape(self.db, class.file(self.db));
            let ty = shape.types.get(class.index(self.db) as usize)?;
            let mut methods = ty.methods.iter().filter(|method| {
                !method.constructor && method.name == token.text() && method.params.len() == arity
            });
            if let Some(method) = methods.next() {
                if methods.any(|other| other.return_type != method.return_type) {
                    return None;
                }
                let result = method.return_type.split('<').next()?.trim();
                return jux_hir::resolve_in_class(self.db, class, result);
            }
            pending.extend(
                ty.extends
                    .iter()
                    .chain(&ty.implements)
                    .filter_map(|parent| {
                        jux_hir::header_type(
                            self.db,
                            class,
                            parent.split('<').next().unwrap_or(parent),
                        )
                    }),
            );
        }
        None
    }

    fn external_inaccessible(&self, class: jux_hir::ClassId) -> bool {
        let shape = jux_db::file_decl_shape(self.db, class.file(self.db));
        let Some(ty) = shape.types.get(class.index(self.db) as usize) else {
            return false;
        };
        if class.file(self.db) == self.file || super::has(&ty.modifiers, "public") {
            return false;
        }
        let current = jux_db::file_decl_shape(self.db, self.file);
        shape.package != current.package && !super::has(&ty.modifiers, "protected")
    }

    fn inaccessible_type(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        let Some(context) = enclosing_type(node) else {
            return;
        };
        let mut segments = node.children().filter(|n| n.kind() == K::ClassTypeSegment);
        let Some(first) = segments.next().and_then(|n| name(&n)) else {
            return;
        };
        let Some(mut owner) = type_named(root, first.text()) else {
            let Some(mut external) = jux_hir::resolve_class(self.db, self.file, first.text())
            else {
                return;
            };
            for segment in segments {
                let Some(token) = name(&segment) else { break };
                let Some(nested) = jux_hir::resolve_in_class(self.db, external, token.text())
                else {
                    break;
                };
                if self.external_inaccessible(nested) {
                    self.emit(
                        "semantic/inaccessible-type",
                        "nested type is not accessible",
                        token.text_range(),
                    );
                    break;
                }
                external = nested;
            }
            return;
        };
        for segment in segments {
            let Some(token) = name(&segment) else { break };
            let Some(nested) = body(&owner).and_then(|b| {
                b.children()
                    .find(|n| is_type(n) && name(n).is_some_and(|t| t.text() == token.text()))
            }) else {
                break;
            };
            if modifier(&nested, K::PrivateKw) && !same_nest(&nested, &context) {
                self.emit(
                    "semantic/inaccessible-type",
                    "nested type is private",
                    token.text_range(),
                );
                break;
            }
            owner = nested;
        }
    }

    fn standalone_qualified_super(
        &mut self,
        node: &SyntaxNode,
        token: &SyntaxToken,
        qualified: bool,
    ) -> bool {
        if node.kind() != K::SuperExpr
            || !qualified
            || node.parent().is_some_and(|parent| {
                matches!(
                    parent.kind(),
                    K::FieldAccessExpr | K::MethodRefExpr | K::CallExpr
                )
            })
        {
            return false;
        }
        self.emit(
            "semantic/standalone-qualified-super",
            "qualified super must select a member",
            token.text_range(),
        );
        true
    }

    fn superclass_invocation(node: &SyntaxNode) -> bool {
        if node.kind() != K::SuperExpr {
            return false;
        }
        let Some(call) = node.parent().filter(|n| n.kind() == K::CallExpr) else {
            return false;
        };
        call.children().next().is_some_and(|callee| callee == *node)
            && call.ancestors().skip(1).map(|p| p.kind()).take(3).eq([
                K::ExprStmt,
                K::Block,
                K::ConstructorDecl,
            ])
    }

    fn invalid_constructor_qualifier(
        &mut self,
        node: &SyntaxNode,
        token: &jux_syntax::SyntaxToken,
        qualifier: Option<&str>,
    ) -> bool {
        if let Some(q) = qualifier
            && node
                .ancestors()
                .filter(|n| n.kind() == K::LocalTypeDeclStmt || anonymous_body(n))
                .any(|n| {
                    prologue(&n)
                        .and_then(|ctor| enclosing_type(&ctor))
                        .and_then(|outer| name(&outer))
                        .is_some_and(|id| id.text() == q)
                })
        {
            self.emit(
                "semantic/early-instance-reference",
                "cannot capture the enclosing instance before constructor invocation",
                token.text_range(),
            );
            return true;
        }
        if self.standalone_qualified_super(node, token, qualifier.is_some()) {
            return true;
        }
        if node.kind() == K::ThisExpr
            && qualifier.is_none()
            && node.parent().is_some_and(|p| {
                p.kind() == K::SuperExpr
                    && p.parent().is_some_and(|call| call.kind() == K::CallExpr)
            })
        {
            self.emit(
                "semantic/early-instance-reference",
                "cannot use this as a superclass constructor qualifier",
                token.text_range(),
            );
            return true;
        }

        false
    }
    fn instance_keyword(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        let Some(token) = node
            .child_tokens()
            .find(|t| matches!(t.kind(), K::ThisKw | K::SuperKw))
        else {
            return;
        };
        let Some(ty) = enclosing_type(node) else {
            return;
        };
        if Self::superclass_invocation(node) {
            return;
        }
        let qualifier = qualified_owner(node);
        if self.invalid_constructor_qualifier(node, &token, qualifier.as_deref()) {
            return;
        }
        if let Some(q) = &qualifier
            && !enclosing_named(node, q)
        {
            let interface = node.kind() == K::SuperExpr
                && (direct_superinterface(&ty, q)
                    || type_at(root, node, q).is_some_and(|t| t.kind() == K::InterfaceDecl)
                    || jux_hir::resolve_class(self.db, self.file, q).is_some_and(|class| {
                        jux_augment::class_members(self.db, class).kind
                            == jux_stub::TypeKind::Interface
                    }));
            if interface && prologue(node).is_some() {
                self.emit(
                    "semantic/early-instance-reference",
                    "cannot use interface super before constructor invocation",
                    token.text_range(),
                );
            } else if !interface
                || node.parent().is_some_and(|p| {
                    p.kind() == K::FieldAccessExpr
                        && !p.parent().is_some_and(|call| {
                            call.kind() == K::CallExpr
                                && call.children().next().is_some_and(|c| c == p)
                        })
                })
            {
                self.emit(
                    "semantic/not-enclosing-class",
                    "qualified instance reference requires an enclosing class",
                    token.text_range(),
                );
            }
            return;
        }
        let current = qualifier
            .as_ref()
            .is_none_or(|q| name(&ty).is_some_and(|t| t.text() == q));
        if prologue(node).is_some() && current {
            if node.kind() == K::ThisExpr && own_assignment(node, &ty) {
                if self
                    .file
                    .view(self.db)
                    .config(self.db)
                    .source_level
                    .feature()
                    < 25
                {
                    self.emit(
                        "semantic/unsupported-feature",
                        "early field assignment requires Java 25 or later",
                        token.text_range(),
                    );
                }
            } else {
                self.emit(
                    "semantic/early-instance-reference",
                    "cannot reference the current instance before constructor invocation",
                    token.text_range(),
                );
            }
        } else if static_context(node)
            || qualifier
                .as_ref()
                .is_some_and(|q| static_enclosing_boundary(node, q))
        {
            self.emit(
                "semantic/static-instance-reference",
                "cannot reference an instance from a static context",
                token.text_range(),
            );
        }
    }

    fn implicit_member(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        let Some(token) = node.first_token() else {
            return;
        };
        let Some(ty) = enclosing_type(node) else {
            return;
        };
        let method = node.parent().is_some_and(|p| {
            p.kind() == K::CallExpr && p.children().next().is_some_and(|c| c == *node)
        });
        if !method && shadowed(node, token.text()) {
            return;
        }
        if let Some(parent) = node.ancestors().find(anonymous_body)
            && prologue(&parent).is_some()
            && !parent
                .children()
                .any(|member| name(&member).is_some_and(|n| n.text() == token.text()))
        {
            self.early_outer_member(root, node, token.text(), method);
            return;
        }
        let Some((decl, own)) = member(root, &ty, token.text(), method) else {
            self.early_outer_member(root, node, token.text(), method);
            return;
        };
        if modifier(&decl, K::StaticKw) {
            return;
        }
        if prologue(node).is_some() {
            if !method && own && own_assignment(node, &ty) {
                if self
                    .file
                    .view(self.db)
                    .config(self.db)
                    .source_level
                    .feature()
                    < 25
                {
                    self.emit(
                        "semantic/unsupported-feature",
                        "early field assignment requires Java 25 or later",
                        token.text_range(),
                    );
                }
            } else {
                self.emit(
                    "semantic/early-instance-reference",
                    "cannot reference an instance member before constructor invocation",
                    token.text_range(),
                );
            }
        } else if static_context(node) {
            self.emit(
                "semantic/static-instance-reference",
                "cannot reference an instance member from a static context",
                token.text_range(),
            );
        }
    }

    fn early_outer_member(
        &mut self,
        root: &SyntaxNode,
        node: &SyntaxNode,
        ident: &str,
        method: bool,
    ) {
        let mut cursor = node.parent();
        while let Some(parent) = cursor {
            if parent.kind() == K::LocalTypeDeclStmt || anonymous_body(&parent) {
                if let Some(ctor) = prologue(&parent)
                    && let Some(outer) = enclosing_type(&ctor)
                    && let Some((decl, _)) = member(root, &outer, ident, method)
                    && !modifier(&decl, K::StaticKw)
                    && let Some(token) = node.first_token()
                {
                    self.emit(
                        "semantic/early-instance-reference",
                        "cannot capture an instance member before constructor invocation",
                        token.text_range(),
                    );
                }
                return;
            }
            cursor = parent.parent();
        }
    }

    fn early_inner_creation(&mut self, root: &SyntaxNode, node: &SyntaxNode) {
        if prologue(node).is_none()
            || node
                .children()
                .next()
                .is_some_and(|n| n.kind() != K::ClassType)
        {
            return;
        }
        let Some(class_type) = node.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let Some(created_name) = class_type
            .descendants()
            .find(|n| n.kind() == K::ClassTypeSegment)
            .and_then(|n| name(&n))
        else {
            return;
        };
        let Some(created) = type_at(root, node, created_name.text()) else {
            return;
        };
        if created.kind() != K::ClassDecl
            || modifier(&created, K::StaticKw)
            || created
                .parent()
                .is_some_and(|p| p.kind() == K::LocalTypeDeclStmt)
        {
            return;
        }
        let Some(owner) = enclosing_type(&created) else {
            return;
        };
        let Some(current) = enclosing_type(node) else {
            return;
        };
        let mut candidate = Some(current);
        let mut depth = 0;
        while let Some(ty) = candidate {
            if ty == owner {
                if let Some(token) = node.child_tokens().find(|t| t.kind() == K::NewKw) {
                    self.emit(
                        "semantic/early-instance-reference",
                        "inner class requires the current instance before constructor invocation",
                        token.text_range(),
                    );
                }
                return;
            }
            depth += 1;
            if depth > 32 {
                return;
            }
            candidate = superclass(root, &ty);
        }
    }
}
