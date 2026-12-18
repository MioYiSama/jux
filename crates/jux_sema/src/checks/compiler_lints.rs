//! Source-level compiler warnings that depend on lint options.

use jux_base::Utf8Offset;
use jux_db::{file_decl_shape, file_source_map};
use jux_hir::{BodyId, lower_body_hir};
use jux_syntax::{SyntaxKind as K, SyntaxNode};

use super::Check;
use crate::absolute;

mod additional;

fn declaration(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        K::ClassDecl
            | K::InterfaceDecl
            | K::AnnotationDecl
            | K::EnumDecl
            | K::RecordDecl
            | K::MethodDecl
            | K::ConstructorDecl
            | K::FieldDecl
            | K::AnnotationElemDecl
    )
}

fn suppressed(node: &SyntaxNode, category: &str) -> bool {
    node.ancestors().any(|decl| {
        decl.children()
            .filter(|n| n.kind() == K::Modifiers)
            .flat_map(|n| n.children())
            .filter(|n| n.kind() == K::Annotation)
            .any(|annotation| {
                let text = annotation.to_full_string();
                text.contains("SuppressWarnings")
                    && (text.contains(&format!("\"{category}\"")) || text.contains("\"all\""))
            })
    })
}

fn deprecated(node: &SyntaxNode) -> bool {
    let annotation = node
        .children()
        .find(|n| n.kind() == K::Modifiers)
        .is_some_and(|mods| {
            mods.children()
                .filter(|n| n.kind() == K::Annotation)
                .any(|n| {
                    super::annotation_use::name(&n)
                        .is_some_and(|name| name == "Deprecated" || name == "java.lang.Deprecated")
                })
        });
    annotation || doc_deprecated(node)
}

fn doc_deprecated(node: &SyntaxNode) -> bool {
    let Some(token) = node.first_token() else {
        return false;
    };
    let has_tag = |trivia: &jux_syntax::SyntaxTrivia| {
        trivia.kind() == K::DocComment && deprecated_tag(trivia.text())
    };
    if token.leading_trivia().iter().any(has_tag) {
        return true;
    }
    for current in node.ancestors() {
        let Some(parent) = current.parent() else {
            break;
        };
        let previous = parent.children_with_tokens().take_while(|element| {
            !matches!(element, jux_syntax::SyntaxElement::Node(sibling) if *sibling == current)
        }).last();
        if let Some(previous) = previous {
            let previous = match previous {
                jux_syntax::SyntaxElement::Node(sibling) => sibling.last_token(),
                jux_syntax::SyntaxElement::Token(token) => Some(token),
            };
            return previous.is_some_and(|token| token.trailing_trivia().iter().any(has_tag));
        }
    }
    false
}

fn deprecated_tag(comment: &str) -> bool {
    comment.lines().any(|line| {
        let line = line
            .trim_start()
            .strip_prefix("/**")
            .unwrap_or(line.trim_start());
        let line = line
            .trim_start()
            .strip_prefix('*')
            .unwrap_or(line.trim_start());
        line.trim_start()
            .strip_prefix("@deprecated")
            .is_some_and(|rest| {
                rest.starts_with(char::is_whitespace) || rest.starts_with("*/") || rest.is_empty()
            })
    })
}

fn has_deprecated_annotation(node: &SyntaxNode) -> bool {
    node.children()
        .find(|n| n.kind() == K::Modifiers)
        .is_some_and(|mods| {
            mods.children()
                .filter(|n| n.kind() == K::Annotation)
                .any(|n| {
                    super::annotation_use::name(&n)
                        .is_some_and(|name| name == "Deprecated" || name == "java.lang.Deprecated")
                })
        })
}

fn outer_type_range(node: &SyntaxNode) -> Option<jux_base::Utf8Range> {
    node.ancestors()
        .filter(|n| {
            matches!(
                n.kind(),
                K::ClassDecl | K::InterfaceDecl | K::AnnotationDecl | K::EnumDecl | K::RecordDecl
            )
        })
        .last()
        .map(|n| n.text_range())
}

fn type_name(node: &SyntaxNode) -> Option<String> {
    node.child_tokens()
        .find(|t| t.kind() == K::Ident)
        .map(|t| t.text().to_owned())
}

impl Check<'_> {
    pub(super) fn compiler_lints(&mut self, root: &SyntaxNode) {
        self.option_lints(root);
        self.declaration_lints(root);
        let options = &self.file.view(self.db).config(self.db).compiler_options;
        if !options.iter().any(|option| {
            option.starts_with("-Xlint")
                || option == "-deprecation"
                || option.starts_with("-XDfind=")
                || option.starts_with("-XDwarnOnAccessToMembers")
        }) {
            return;
        }
        self.enum_constant_accesses(root);
        let db = self.db;
        let file = self.file;
        let map = file_source_map(db, file);
        for (index, anchor) in map.body_anchors.iter().enumerate() {
            let body = BodyId::new(
                db,
                file,
                u32::try_from(index).expect("body count is bounded by file size"),
            );
            let body_root = &lower_body_hir(db, body).root;
            let facts = jux_types::infer_body(db, body);
            self.body_lints(body_root, root, anchor, facts);
        }
    }

    fn deprecated_declaration(
        &mut self,
        node: &SyntaxNode,
        elements: &[(String, String, Option<jux_base::Utf8Range>)],
    ) {
        if node.kind() == K::Annotation
            && !suppressed(node, "deprecation")
            && let Some(owner) = super::annotation_use::name(node)
        {
            for pair in node
                .descendants()
                .filter(|n| n.kind() == K::AnnotationElemPair)
            {
                if let Some(name) = type_name(&pair)
                    && elements.iter().any(|(ty, elem, scope)| {
                        *ty == owner && *elem == name && *scope != outer_type_range(node)
                    })
                {
                    self.lint(
                        "deprecation",
                        "lint/deprecation",
                        format!("use of deprecated annotation element {name}"),
                        pair.text_range(),
                    );
                }
            }
        }
        if declaration(node)
            && doc_deprecated(node)
            && !has_deprecated_annotation(node)
            && !suppressed(node, "dep-ann")
        {
            self.deprecated_annotation_lint(node);
        }
        if matches!(
            node.kind(),
            K::PackageDecl | K::Param | K::CatchParam | K::ReceiverParam | K::LocalVarDeclStmt
        ) && has_deprecated_annotation(node)
            && !suppressed(node, "deprecation")
        {
            self.lint(
                "deprecation",
                "lint/deprecated-ineffective",
                "@Deprecated has no effect on this declaration",
                node.text_range(),
            );
        }
    }
    fn declaration_lints(&mut self, root: &SyntaxNode) {
        let shape = file_decl_shape(self.db, self.file);
        self.overload_lints();
        let identity_lints = self
            .file
            .view(self.db)
            .config(self.db)
            .compiler_options
            .iter()
            .any(|option| option.starts_with("-Xlint"));
        let deprecated_types: Vec<_> = root
            .descendants()
            .filter(|n| {
                matches!(
                    n.kind(),
                    K::ClassDecl
                        | K::InterfaceDecl
                        | K::EnumDecl
                        | K::AnnotationDecl
                        | K::RecordDecl
                ) && deprecated(n)
            })
            .filter_map(|n| type_name(&n).map(|name| (name, outer_type_range(&n))))
            .collect();
        let deprecated_elements: Vec<_> = root
            .descendants()
            .filter(|n| n.kind() == K::AnnotationElemDecl && deprecated(n))
            .filter_map(|n| {
                let name = type_name(&n)?;
                let owner = n
                    .ancestors()
                    .find(|a| a.kind() == K::AnnotationDecl)
                    .and_then(|a| type_name(&a))?;
                Some((owner, name, outer_type_range(&n)))
            })
            .collect();
        for node in root.descendants() {
            self.deprecated_declaration(&node, &deprecated_elements);
            self.auxiliary_class_lint(&node);
            if identity_lints
                && !node
                    .ancestors()
                    .any(|n| matches!(n.kind(), K::Block | K::LazyBlock))
            {
                self.identity_type_argument_lint(&node, None);
            }

            self.serial_declaration_lint(&node, &shape.types);
            if node.kind() == K::ClassType && !suppressed(&node, "deprecation") {
                let name = node.to_full_string();
                if deprecated_types.iter().any(|(d, owner)| {
                    *owner != outer_type_range(&node)
                        && name.trim().split('.').any(|part| part == d)
                }) && !node.ancestors().any(|n| declaration(&n) && deprecated(&n))
                {
                    self.lint(
                        "deprecation",
                        "lint/deprecation",
                        format!("use of deprecated type {}", name.trim()),
                        node.text_range(),
                    );
                }
            }
            if node.kind() == K::ClassTypeSegment
                && !node
                    .ancestors()
                    .any(|n| matches!(n.kind(), K::Block | K::LazyBlock | K::VarDeclarator))
                && !suppressed(&node, "rawtypes")
                && !node.children().any(|n| n.kind() == K::TypeArgList)
            {
                let Some(name) = type_name(&node) else {
                    continue;
                };
                let generic = known_generic_type(shape, &name)
                    || jux_hir::resolve_class(self.db, self.file, &name).is_some_and(|class| {
                        !jux_augment::class_members(self.db, class)
                            .type_params
                            .is_empty()
                    });
                if generic {
                    self.lint(
                        "rawtypes",
                        "lint/rawtypes",
                        format!("raw use of generic type {name}"),
                        node.text_range(),
                    );
                }
            }
        }
    }

    fn serial_declaration_lint(&mut self, node: &SyntaxNode, types: &[jux_stub::TypeDeclShape]) {
        if node.kind() != K::ClassDecl || suppressed(node, "serial") {
            return;
        }
        let serializable = type_name(node).is_some_and(|name| serializable_type(types, &name));
        let uid = node
            .children()
            .find(|n| n.kind() == K::ClassBody)
            .is_some_and(|body| {
                body.children()
                    .filter(|n| n.kind() == K::FieldDecl)
                    .any(|field| field.to_full_string().contains("serialVersionUID"))
            });
        if serializable && !uid {
            self.lint(
                "serial",
                "lint/serial",
                "serializable class has no serialVersionUID",
                node.text_range(),
            );
        }
    }

    fn overload_lints(&mut self) {
        let shape = file_decl_shape(self.db, self.file);
        let map = file_source_map(self.db, self.file);
        let config = self.file.view(self.db).config(self.db);
        // JDK 21 changed overload checking to visit methods in declaration order.
        let earlier_declaration = config.host_release.unwrap_or(config.release).feature() < 21;
        for (index, ty) in shape.types.iter().enumerate() {
            for (i, method) in ty.methods.iter().enumerate() {
                for (j, other) in ty.methods[..i].iter().enumerate() {
                    if ty
                        .annotations
                        .iter()
                        .chain(&method.annotations)
                        .any(|annotation| {
                            annotation.contains("SuppressWarnings")
                                && (annotation.contains("overloads") || annotation.contains("all"))
                        })
                    {
                        continue;
                    }
                    if method.constructor
                        || method.name != other.name
                        || method.params.len() != other.params.len()
                    {
                        continue;
                    }
                    let mut functional_difference = false;
                    let compatible = method.params.iter().zip(&other.params).all(|(a, b)| {
                        if a.ty == b.ty || a.ty == "Object" || b.ty == "Object" {
                            return true;
                        }
                        if let (Some(left), Some(right)) = (
                            functional_arity(&shape.types, &a.ty),
                            functional_arity(&shape.types, &b.ty),
                        ) && left == right
                        {
                            functional_difference = true;
                            return true;
                        }
                        false
                    });
                    if compatible
                        && functional_difference
                        && let Some(span) = map
                            .method_spans
                            .get(index)
                            .and_then(|spans| spans.get(if earlier_declaration { j } else { i }))
                    {
                        self.lint(
                            "overloads",
                            "lint/overloads",
                            format!("overloads of {} may be ambiguous for a lambda", method.name),
                            span.name_range,
                        );
                    }
                }
            }
        }
    }

    fn body_lints(
        &mut self,
        root: &SyntaxNode,
        file_root: &SyntaxNode,
        anchor: &jux_stub::BodyAnchor,
        facts: &jux_types::BodyInferenceResult,
    ) {
        let base = anchor.base;
        for node in root.descendants() {
            let category = match node.kind() {
                K::SwitchBlock => "fallthrough",
                K::CastExpr => "cast",
                K::NewExpr => "find=lambda",
                K::LocalVarDeclStmt | K::Resource => "find=local",
                K::ClassTypeSegment => "rawtypes",
                K::AssignExpr => "lossy-conversions",
                _ => "",
            };
            if !category.is_empty() && self.body_suppressed(&node, file_root, base, category) {
                continue;
            }
            match node.kind() {
                K::SwitchBlock => self.fallthrough(&node, base),
                K::CastExpr => self.redundant_cast(&node, base, facts),
                K::NewExpr => self.lambda_candidate(&node, base),
                K::LocalVarDeclStmt | K::Resource => self.local_candidate(&node, base, facts),
                K::ClassTypeSegment => self.body_raw_type(&node, base),
                K::AssignExpr => self.lossy_conversion(&node, base, facts),
                _ => {}
            }
            self.body_deprecation(&node, file_root, base);
            self.additional_body_lints(&node, file_root, anchor, facts);
            if matches!(node.kind(), K::NameExpr | K::FieldAccessExpr | K::CallExpr) {
                self.serializable_access(&node, file_root, anchor);
            }
        }
    }

    pub(super) fn body_suppressed(
        &self,
        node: &SyntaxNode,
        root: &SyntaxNode,
        base: Utf8Offset,
        category: &str,
    ) -> bool {
        let shape = file_decl_shape(self.db, self.file);
        let position = absolute(node.text_range(), base).start();
        node.ancestors()
            .chain(root.descendants().filter(|n| {
                declaration(n)
                    && n.full_range().start() <= position
                    && position < n.full_range().end()
            }))
            .any(|decl| {
                decl.children()
                    .filter(|n| n.kind() == K::Modifiers)
                    .flat_map(|n| n.children())
                    .filter(|n| n.kind() == K::Annotation)
                    .any(|annotation| {
                        self.suppression_annotation(&annotation, category, &shape.types)
                    })
            })
    }

    fn suppression_annotation(
        &self,
        annotation: &SyntaxNode,
        category: &str,
        types: &[jux_stub::TypeDeclShape],
    ) -> bool {
        if !super::annotation_use::name(annotation)
            .is_some_and(|name| name == "SuppressWarnings" || name == "java.lang.SuppressWarnings")
        {
            return false;
        }
        annotation
            .descendants_with_tokens()
            .filter_map(jux_syntax::SyntaxElement::into_token)
            .any(|token| {
                if token.kind() == K::StringLiteral {
                    return matches_suppression(token.text(), category);
                }
                if token.kind() != K::Ident {
                    return false;
                }
                types.iter().flat_map(|ty| &ty.fields).any(|field| {
                    if field.name != token.text() || !super::has(&field.modifiers, "final") {
                        return false;
                    }
                    if field
                        .constant
                        .as_deref()
                        .is_some_and(|value| matches_suppression(value, category))
                    {
                        return true;
                    }
                    let Some(index) = field.body else {
                        return false;
                    };
                    let body = BodyId::new(self.db, self.file, index);
                    let root = &lower_body_hir(self.db, body).root;
                    let value = if root.kind() == K::CastExpr {
                        root.children().last()
                    } else {
                        Some(root.clone())
                    };
                    value
                        .filter(|n| n.kind() == K::LiteralExpr)
                        .and_then(|n| n.first_token())
                        .is_some_and(|literal| {
                            literal.kind() == K::StringLiteral
                                && matches_suppression(literal.text(), category)
                        })
                })
            })
    }

    fn body_deprecation(&mut self, node: &SyntaxNode, root: &SyntaxNode, base: Utf8Offset) {
        if !matches!(
            node.kind(),
            K::LocalVarDeclStmt
                | K::Param
                | K::CatchParam
                | K::Resource
                | K::EnhancedForStmt
                | K::FieldAccessExpr
                | K::NameExpr
        ) {
            return;
        }
        let options = &self.file.view(self.db).config(self.db).compiler_options;
        if !options.iter().any(|o| {
            o == "-deprecation"
                || o == "-Xlint"
                || o.starts_with("-Xlint:") && (o.contains("deprecation") || o.contains("all"))
        }) {
            return;
        }
        if self.body_suppressed(node, root, base, "deprecation") {
            return;
        }
        if matches!(
            node.kind(),
            K::LocalVarDeclStmt | K::Param | K::CatchParam | K::Resource | K::EnhancedForStmt
        ) && has_deprecated_annotation(node)
        {
            self.lint(
                "deprecation",
                "lint/deprecated-ineffective",
                "@Deprecated has no effect on this declaration",
                absolute(node.text_range(), base),
            );
        }
        if !matches!(node.kind(), K::FieldAccessExpr | K::NameExpr) {
            return;
        }
        let Some(token) = node.child_tokens().filter(|t| t.kind() == K::Ident).last() else {
            return;
        };
        let shape = file_decl_shape(self.db, self.file);
        let position = absolute(node.text_range(), base).start();
        let enclosing = root
            .descendants()
            .filter(|n| {
                matches!(
                    n.kind(),
                    K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl
                ) && n.full_range().start() <= position
                    && position < n.full_range().end()
            })
            .last()
            .and_then(|n| type_name(&n));
        if shape
            .types
            .iter()
            .filter(|ty| Some(&ty.name) != enclosing.as_ref())
            .any(|ty| {
                ty.fields.iter().any(|field| {
                    field.name == token.text()
                        && field.annotations.iter().any(|a| a.contains("Deprecated"))
                })
            })
        {
            self.lint(
                "deprecation",
                "lint/deprecation",
                format!("use of deprecated field {}", token.text()),
                absolute(token.text_range(), base),
            );
        }
    }

    fn lossy_conversion(
        &mut self,
        node: &SyntaxNode,
        base: Utf8Offset,
        facts: &jux_types::BodyInferenceResult,
    ) {
        if node.child_tokens().any(|t| t.kind() == K::Eq) {
            return;
        }
        let mut operands = node.children();
        let (Some(left), Some(right)) = (operands.next(), operands.next()) else {
            return;
        };
        let ty = |expr: &SyntaxNode| {
            facts
                .expr_types
                .iter()
                .find(|(range, _, _)| *range == expr.text_range())
                .map(|(_, ty, _)| ty.as_str())
        };
        let (Some(target), Some(source)) = (ty(&left), ty(&right)) else {
            return;
        };
        if numeric_widening(source, target)
            || (source == "int" && integer_constant_fits(&right, target))
        {
            return;
        }
        if numeric_type(source) && numeric_type(target) {
            self.lint(
                "lossy-conversions",
                "lint/lossy-conversions",
                format!("compound assignment may lose precision converting {source} to {target}"),
                absolute(right.text_range(), base),
            );
        }
    }

    fn body_raw_type(&mut self, node: &SyntaxNode, base: Utf8Offset) {
        if suppressed(node, "rawtypes")
            || node.children().any(|n| n.kind() == K::TypeArgList)
            || node
                .parent()
                .and_then(|n| n.parent())
                .is_some_and(|parent| matches!(parent.kind(), K::CastExpr | K::InstanceofExpr))
        {
            return;
        }
        let Some(name) = type_name(node) else { return };
        let shape = file_decl_shape(self.db, self.file);
        let generic = known_generic_type(shape, &name)
            || jux_hir::resolve_class(self.db, self.file, &name).is_some_and(|class| {
                !jux_augment::class_members(self.db, class)
                    .type_params
                    .is_empty()
            });
        if generic {
            self.lint(
                "rawtypes",
                "lint/rawtypes",
                format!("raw use of generic type {name}"),
                absolute(node.text_range(), base),
            );
        }
    }

    fn fallthrough(&mut self, block: &SyntaxNode, base: Utf8Offset) {
        let mut previous = None;
        for group in block.children().filter(|n| n.kind() == K::SwitchGroup) {
            if let Some(last) = previous.take()
                && completes_normally(&last)
                && !suppressed(&group, "fallthrough")
            {
                self.lint(
                    "fallthrough",
                    "lint/fallthrough",
                    "possible fall-through into case",
                    absolute(group.text_range(), base),
                );
            }
            previous = group
                .children()
                .filter(|n| n.kind() != K::SwitchLabel)
                .last();
        }
    }

    fn redundant_cast(
        &mut self,
        node: &SyntaxNode,
        base: Utf8Offset,
        facts: &jux_types::BodyInferenceResult,
    ) {
        if suppressed(node, "cast") {
            return;
        }
        let mut children = node.children();
        let (Some(target), Some(expr)) = (children.next(), children.next()) else {
            return;
        };
        let Some((_, ty, _)) = facts
            .expr_types
            .iter()
            .find(|(range, _, _)| *range == expr.text_range())
        else {
            return;
        };
        let target_text = target.to_full_string();
        let target_name = target_text.trim();
        if target_name == ty
            || target_name.strip_prefix("java.lang.") == Some(ty.as_str())
            || ty.strip_prefix("java.lang.") == Some(target_name)
        {
            self.lint(
                "cast",
                "lint/cast",
                format!("redundant cast to {target_name}"),
                absolute(node.text_range(), base),
            );
        }
    }

    fn lambda_candidate(&mut self, node: &SyntaxNode, base: Utf8Offset) {
        let Some(body) = node.children().find(|n| n.kind() == K::ClassBody) else {
            return;
        };
        let methods: Vec<_> = body
            .children()
            .filter(|n| n.kind() == K::MethodDecl)
            .collect();
        let Some(ty) = node.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let shape = file_decl_shape(self.db, self.file);
        if self
            .file
            .view(self.db)
            .config(self.db)
            .source_level
            .feature()
            < 8
            || functional_arity(&shape.types, ty.to_full_string().trim()).is_none()
        {
            return;
        }
        let interface_name = ty.to_full_string();
        let inherited_member_types: Vec<_> = shape
            .types
            .iter()
            .enumerate()
            .filter(|(_, t)| t.name == super::simple(interface_name.trim()))
            .flat_map(|(index, _)| {
                shape
                    .types
                    .iter()
                    .filter(move |t| t.parent == u32::try_from(index).ok())
                    .map(|t| t.name.as_str())
            })
            .collect();
        if methods.len() == 1
            && !methods[0]
                .children()
                .filter(|n| matches!(n.kind(), K::Block | K::LazyBlock))
                .flat_map(|n| n.descendants_with_tokens())
                .filter_map(jux_syntax::SyntaxElement::into_token)
                .any(|token| {
                    token.kind() == K::Ident && inherited_member_types.contains(&token.text())
                })
            && !node.ancestors().any(|n| n.kind() == K::ClassBody)
            && !body
                .children()
                .any(|n| matches!(n.kind(), K::FieldDecl | K::InitializerBlock | K::ClassDecl))
            && !methods[0]
                .descendants()
                .any(|n| matches!(n.kind(), K::ThisExpr | K::SuperExpr))
        {
            self.lint(
                "find=lambda",
                "lint/potential-lambda",
                "anonymous class may be replaced with a lambda",
                absolute(node.text_range(), base),
            );
        }
    }

    fn enum_constant_accesses(&mut self, root: &SyntaxNode) {
        if !self
            .file
            .view(self.db)
            .config(self.db)
            .compiler_options
            .iter()
            .any(|flag| flag == "-XDwarnOnAccessToMembers")
        {
            return;
        }
        let map = file_source_map(self.db, self.file);
        for constant in root.descendants().filter(|n| n.kind() == K::EnumConstant) {
            let Some(enclosing) = constant.ancestors().find(|n| n.kind() == K::EnumDecl) else {
                continue;
            };
            let Some(owner) = map
                .type_spans
                .iter()
                .position(|span| span.declaration_range == enclosing.text_range())
            else {
                continue;
            };
            for block in constant.descendants().filter(|n| n.kind() == K::LazyBlock) {
                let parsed = jux_syntax::inflate_lazy_block(&block);
                let anchor = jux_stub::BodyAnchor {
                    base: block.full_range().start(),
                    owner: u32::try_from(owner).expect("type count is bounded by file size"),
                    method: None,
                    field: None,
                };
                for node in parsed
                    .syntax()
                    .descendants()
                    .filter(|n| matches!(n.kind(), K::NameExpr | K::FieldAccessExpr | K::CallExpr))
                {
                    self.serializable_access(&node, root, &anchor);
                }
            }
        }
    }

    fn serializable_access(
        &mut self,
        node: &SyntaxNode,
        _root: &SyntaxNode,
        anchor: &jux_stub::BodyAnchor,
    ) {
        let options = &self.file.view(self.db).config(self.db).compiler_options;
        if !options
            .iter()
            .any(|flag| flag == "-XDwarnOnAccessToMembers")
        {
            return;
        }
        if node.ancestors().any(|n| n.kind() == K::LambdaExpr) {
            return;
        }
        let shape = file_decl_shape(self.db, self.file);
        let owner = anchor.owner as usize;
        let anonymous_serial = node
            .ancestors()
            .filter(|n| n.kind() == K::NewExpr)
            .any(|n| {
                n.children().any(|c| c.kind() == K::ClassBody)
                    && n.children()
                        .find(|c| c.kind() == K::ClassType)
                        .is_some_and(|ty| {
                            serializable_type(&shape.types, ty.to_full_string().trim())
                        })
            });
        let serial_owner = shape
            .types
            .get(owner)
            .is_some_and(|ty| serializable_type(&shape.types, &ty.name));
        if !anonymous_serial && !serial_owner {
            return;
        }
        let Some(token) = node.child_tokens().filter(|t| t.kind() == K::Ident).last() else {
            return;
        };
        let Some((member_owner, public)) = member_owner(&shape.types, owner, token.text()) else {
            return;
        };
        if (member_owner == owner && !anonymous_serial)
            || serializable_type(&shape.types, &shape.types[member_owner].name)
        {
            return;
        }
        if public && super::has(&shape.types[member_owner].modifiers, "public") {
            return;
        }
        self.lint(
            "warnOnAccessToMembers",
            "lint/serializable-access",
            format!(
                "serializable class accesses non-public member {}",
                token.text()
            ),
            absolute(token.text_range(), anchor.base),
        );
    }

    fn local_candidate(
        &mut self,
        node: &SyntaxNode,
        base: Utf8Offset,
        facts: &jux_types::BodyInferenceResult,
    ) {
        if self
            .file
            .view(self.db)
            .config(self.db)
            .source_level
            .feature()
            < 10
        {
            return;
        }
        let Some(ty) = node.children().find(|n| {
            matches!(
                n.kind(),
                K::PrimitiveType | K::ClassType | K::ArrayType | K::VarType
            )
        }) else {
            return;
        };
        if ty.kind() == K::VarType {
            return;
        }
        let declarators: Vec<_> = node
            .children()
            .filter(|n| n.kind() == K::VarDeclarator)
            .collect();
        if declarators.len() != 1 {
            return;
        }
        let Some(initializer) = declarators[0].children().last() else {
            return;
        };
        if matches!(
            initializer.kind(),
            K::LambdaExpr | K::MethodRefExpr | K::ArrayInit
        ) {
            return;
        }
        let Some((_, inferred, _)) = facts
            .expr_types
            .iter()
            .find(|(range, _, _)| *range == initializer.text_range())
        else {
            return;
        };
        let explicit = ty.to_full_string();
        if explicit.trim() != inferred
            && inferred.strip_prefix("java.lang.") != Some(explicit.trim())
        {
            return;
        }
        self.lint(
            "find=local",
            "lint/redundant-local-type",
            "local variable type can be inferred",
            absolute(ty.text_range(), base),
        );
    }
}

fn known_generic_type(shape: &jux_stub::FileDeclShape, name: &str) -> bool {
    if shape.types.iter().any(|ty| ty.name == name) {
        return shape
            .types
            .iter()
            .any(|ty| ty.name == name && !ty.type_params.is_empty());
    }
    let java_util = matches!(
        name,
        "List"
            | "Collection"
            | "Set"
            | "Map"
            | "Iterator"
            | "Iterable"
            | "Optional"
            | "Comparator"
            | "ArrayList"
            | "HashMap"
            | "HashSet"
    );
    java_util
        && shape.imports.iter().any(|import| {
            !import.is_static
                && ((import.wildcard && import.path == "java.util")
                    || import.path == format!("java.util.{name}"))
        })
}

fn serializable_type(types: &[jux_stub::TypeDeclShape], name: &str) -> bool {
    let mut pending = vec![super::simple(name)];
    let mut seen = std::collections::HashSet::new();
    while let Some(name) = pending.pop() {
        if !types.iter().any(|ty| ty.name == name)
            && matches!(
                name,
                "Serializable" | "Throwable" | "Exception" | "RuntimeException" | "Error"
            )
        {
            return true;
        }
        if !seen.insert(name) {
            continue;
        }
        if let Some(ty) = types.iter().find(|ty| ty.name == name) {
            if ty.kind == jux_stub::TypeKind::Enum {
                return true;
            }
            pending.extend(
                ty.extends
                    .iter()
                    .chain(&ty.implements)
                    .map(|s| super::simple(s)),
            );
        }
    }
    false
}

fn member_owner(
    types: &[jux_stub::TypeDeclShape],
    owner: usize,
    name: &str,
) -> Option<(usize, bool)> {
    let mut current = Some(owner);
    while let Some(index) = current {
        let ty = types.get(index)?;
        if let Some(field) = ty.fields.iter().find(|field| field.name == name) {
            return Some((index, super::has(&field.modifiers, "public")));
        }
        if let Some(method) = ty.methods.iter().find(|method| method.name == name) {
            return Some((index, super::has(&method.modifiers, "public")));
        }
        current = ty.parent.map(|parent| parent as usize);
    }
    types.iter().enumerate().find_map(|(index, ty)| {
        ty.fields
            .iter()
            .find(|field| field.name == name)
            .map(|field| (index, super::has(&field.modifiers, "public")))
            .or_else(|| {
                ty.methods
                    .iter()
                    .find(|method| method.name == name)
                    .map(|method| (index, super::has(&method.modifiers, "public")))
            })
    })
}

fn numeric_type(ty: &str) -> bool {
    matches!(
        ty,
        "byte" | "short" | "char" | "int" | "long" | "float" | "double"
    )
}

fn numeric_widening(from: &str, to: &str) -> bool {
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

fn integer_constant_fits(node: &SyntaxNode, target: &str) -> bool {
    if node.kind() != K::LiteralExpr {
        return false;
    }
    let Some(token) = node.first_token().filter(|t| t.kind() == K::IntLiteral) else {
        return false;
    };
    let text = token.text().replace('_', "");
    let value = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()
    } else if let Some(binary) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
        i64::from_str_radix(binary, 2).ok()
    } else {
        text.parse::<i64>().ok()
    };
    value.is_some_and(|value| match target {
        "byte" => i8::try_from(value).is_ok(),
        "short" => i16::try_from(value).is_ok(),
        "char" => u16::try_from(value).is_ok(),
        _ => false,
    })
}

fn matches_suppression(value: &str, category: &str) -> bool {
    let value = value.trim().trim_matches('"');
    value == category || value == "all"
}

fn functional_arity(types: &[jux_stub::TypeDeclShape], name: &str) -> Option<usize> {
    let simple = super::simple(name);
    match simple {
        "Consumer" | "IntConsumer" | "LongConsumer" | "DoubleConsumer" | "Function"
        | "Predicate" => return Some(1),
        "Supplier" | "Runnable" => return Some(0),
        _ => {}
    }
    let ty = types
        .iter()
        .find(|ty| ty.name == simple && ty.kind == jux_stub::TypeKind::Interface)?;
    let mut methods = ty
        .methods
        .iter()
        .filter(|m| !super::has(&m.modifiers, "default") && !super::has(&m.modifiers, "static"));
    let method = methods.next()?;
    methods.next().is_none().then_some(method.params.len())
}

fn completes_normally(node: &SyntaxNode) -> bool {
    match node.kind() {
        K::BreakStmt | K::ContinueStmt | K::ReturnStmt | K::ThrowStmt | K::YieldStmt => false,
        K::Block => node
            .children()
            .last()
            .is_none_or(|last| completes_normally(&last)),
        K::IfStmt => {
            let branches: Vec<_> = node.children().skip(1).collect();
            branches.len() < 2 || branches.iter().any(completes_normally)
        }
        K::WhileStmt => {
            let infinite = node.children().next().is_some_and(|condition| {
                condition
                    .to_full_string()
                    .trim()
                    .trim_matches(['(', ')'])
                    .trim()
                    == "true"
            });
            !infinite || node.descendants().any(|child| child.kind() == K::BreakStmt)
        }
        K::TryStmt => node
            .children()
            .find(|child| child.kind() == K::FinallyClause)
            .and_then(|clause| clause.children().find(|child| child.kind() == K::Block))
            .is_none_or(|block| completes_normally(&block)),
        _ => true,
    }
}
