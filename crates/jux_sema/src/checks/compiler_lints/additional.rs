use jux_base::Utf8Offset;
use jux_db::file_decl_shape;
use jux_diagnostics::{Diagnostic, FileSpan, Severity};
use jux_syntax::{SyntaxKind as K, SyntaxNode};

use super::{
    Check, absolute, completes_normally, deprecated, outer_type_range, suppressed, type_name,
};

impl Check<'_> {
    pub(super) fn deprecated_annotation_lint(&mut self, node: &SyntaxNode) {
        let flags = &self.file.view(self.db).config(self.db).compiler_options;
        let mut enabled = true;
        for flag in flags {
            if flag == "-nowarn" {
                enabled = false;
            }
            if let Some(items) = flag.strip_prefix("-Xlint:") {
                for item in items.split(',') {
                    match item {
                        "none" | "-dep-ann" => enabled = false,
                        "all" | "dep-ann" => enabled = true,
                        _ => {}
                    }
                }
            }
        }
        if enabled {
            let severity = if flags.iter().any(|flag| flag == "-Werror") {
                Severity::Error
            } else {
                Severity::Warning
            };
            let range = node
                .child_tokens()
                .find(|token| token.kind() == K::Ident)
                .map_or(node.text_range(), |token| token.text_range());
            self.diagnostics.push(Diagnostic::new(
                "lint/dep-ann",
                severity,
                "deprecated declaration is not annotated with @Deprecated",
                FileSpan::new(self.file.file_id(self.db), range),
            ));
        }
    }

    pub(super) fn option_lints(&mut self, root: &SyntaxNode) {
        let config = self.file.view(self.db).config(self.db);
        let flags = &config.compiler_options;
        let mut enabled = true;
        for flag in flags {
            if flag == "-nowarn" {
                enabled = false;
            }
            if let Some(items) = flag.strip_prefix("-Xlint:") {
                for item in items.split(',') {
                    match item {
                        "none" | "-options" => enabled = false,
                        "all" | "options" => enabled = true,
                        _ => {}
                    }
                }
            }
        }
        let source_requested = flags
            .iter()
            .any(|f| f == "-source" || f == "--source" || f.starts_with("--source="));
        let release_requested = flags
            .iter()
            .any(|f| f == "--release" || f.starts_with("--release="));
        let platform_set = flags.iter().any(|f| {
            matches!(
                f.as_str(),
                "-bootclasspath" | "--boot-class-path" | "--system"
            ) || f.starts_with("--system=")
                || f.starts_with("--boot-class-path=")
        });
        let host = config.host_release.unwrap_or(config.release).feature();
        let source = config.source_level.feature();
        if !enabled || !source_requested || release_requested || platform_set || source >= host {
            return;
        }
        let severity = if flags.iter().any(|f| f == "-Werror") {
            Severity::Error
        } else {
            Severity::Warning
        };
        let range = Self::feature_span(root);
        self.diagnostics.push(Diagnostic::new(
            "lint/options",
            severity,
            if source < 9 {
                "bootstrap class path is not set with the specified source level"
            } else {
                "system modules path is not set with the specified source level"
            },
            FileSpan::new(self.file.file_id(self.db), range),
        ));
    }

    pub(super) fn auxiliary_class_lint(&mut self, node: &SyntaxNode) {
        if node.kind() != K::ClassTypeSegment || suppressed(node, "auxiliaryclass") {
            return;
        }
        let Some(name) = type_name(node) else {
            return;
        };
        let Some(class) = jux_hir::resolve_class(self.db, self.file, &name) else {
            return;
        };
        let file = class.file(self.db);
        if file == self.file {
            return;
        }
        let shape = file_decl_shape(self.db, file);
        let Some(ty) = shape.types.get(class.index(self.db) as usize) else {
            return;
        };
        if ty.parent.is_some()
            || file.path(self.db).file_stem().and_then(|s| s.to_str()) == Some(ty.name.as_str())
        {
            return;
        }
        self.lint(
            "auxiliaryclass",
            "lint/auxiliaryclass",
            format!(
                "auxiliary class {} is accessed from another source file",
                ty.name
            ),
            node.text_range(),
        );
    }

    pub(super) fn identity_type_argument_lint(
        &mut self,
        node: &SyntaxNode,
        body: Option<(&SyntaxNode, Utf8Offset)>,
    ) {
        if node.kind() != K::ClassTypeSegment {
            return;
        }
        let Some(args) = node.children().find(|n| n.kind() == K::TypeArgList) else {
            return;
        };
        let Some(name) = type_name(node) else { return };
        let required: Vec<bool> = if let Some(class) =
            super::super::annotation_use::resolve(self, self.file, node, &name)
        {
            let Some(required) = self.identity_source_parameters(class) else {
                return;
            };
            required
        } else if let Some(class) = self.binary_lint_class(&name) {
            (0..class.type_params.len())
                .map(|index| {
                    class.type_annotations.iter().any(|annotation| {
                        annotation.target_type == 0
                            && annotation
                                .target
                                .first()
                                .is_some_and(|target| usize::from(*target) == index)
                            && annotation
                                .annotation
                                .starts_with("@jdk.internal.RequiresIdentity")
                    })
                })
                .collect()
        } else {
            return;
        };
        let category = self.identity_lint_category();
        let is_suppressed = if let Some((root, base)) = body {
            self.body_suppressed(node, root, base, category)
        } else {
            suppressed(node, category)
        };
        if is_suppressed {
            return;
        }
        for (required, arg) in required.into_iter().zip(args.children()) {
            if !required {
                continue;
            }
            let Some(segment) = arg.descendants().find(|n| n.kind() == K::ClassTypeSegment) else {
                continue;
            };
            let Some(argument) = type_name(&segment) else {
                continue;
            };
            if self.identity_value_based(&argument) {
                let range = body.map_or(arg.text_range(), |(_, base)| {
                    absolute(arg.text_range(), base)
                });
                self.lint(
                    category,
                    "lint/identity",
                    "value-based type used where identity is required",
                    range,
                );
            }
        }
    }

    fn identity_source_parameters(&self, class: jux_hir::ClassId) -> Option<Vec<bool>> {
        let file = class.file(self.db);
        let map = jux_db::file_source_map(self.db, file);
        let span = map.type_spans.get(class.index(self.db) as usize)?;
        let decl = jux_db::parse_skeleton(self.db, file)
            .syntax()
            .descendants()
            .find(|n| {
                matches!(
                    n.kind(),
                    K::ClassDecl
                        | K::InterfaceDecl
                        | K::EnumDecl
                        | K::RecordDecl
                        | K::AnnotationDecl
                ) && n.text_range() == span.declaration_range
            })?;
        let params = decl.children().find(|n| n.kind() == K::TypeParamList)?;
        Some(
            params
                .children()
                .filter(|n| n.kind() == K::TypeParam)
                .map(|param| {
                    param.children().any(|n| {
                        n.kind() == K::Annotation
                            && super::super::annotation_use::name(&n).is_some_and(|name| {
                                name == "jdk.internal.RequiresIdentity"
                                    || name == "RequiresIdentity"
                                        && file_decl_shape(self.db, file).imports.iter().any(
                                            |import| {
                                                !import.is_static
                                                    && (import.path
                                                        == "jdk.internal.RequiresIdentity"
                                                        || import.wildcard
                                                            && import.path == "jdk.internal")
                                            },
                                        )
                            })
                    })
                })
                .collect(),
        )
    }

    fn identity_value_based(&self, ty: &str) -> bool {
        if let Some(class) = jux_hir::resolve_class(self.db, self.file, ty) {
            jux_augment::class_members(self.db, class)
                .annotations
                .iter()
                .any(|a| a.contains("jdk.internal.ValueBased"))
        } else {
            self.binary_lint_class(ty).is_some_and(|class| {
                class
                    .annotations
                    .iter()
                    .any(|a| a.contains("jdk.internal.ValueBased"))
            })
        }
    }

    fn identity_call_lint(
        &mut self,
        node: &SyntaxNode,
        root: &SyntaxNode,
        base: Utf8Offset,
        facts: &jux_types::BodyInferenceResult,
    ) {
        if node.kind() != K::CallExpr {
            return;
        }
        let category = self.identity_lint_category();
        if self.body_suppressed(node, root, base, category) {
            return;
        }
        let Some((_, id)) = facts
            .resolved_calls
            .iter()
            .find(|(range, _)| *range == node.text_range())
        else {
            return;
        };
        let class = jux_augment::class_members(self.db, id.class(self.db));
        let Some(method) = class.methods.get(id.index(self.db) as usize) else {
            return;
        };
        let Some(args) = node.children().find(|n| n.kind() == K::ArgList) else {
            return;
        };
        for (index, arg) in args.children().enumerate() {
            let Some(param) = method
                .params
                .get(index)
                .or_else(|| method.params.last().filter(|param| param.varargs))
            else {
                continue;
            };
            if !param
                .annotations
                .iter()
                .any(|a| a.starts_with("@jdk.internal.RequiresIdentity"))
            {
                continue;
            }
            if expression_type(&arg, facts).is_some_and(|ty| self.identity_value_based(ty)) {
                self.lint(
                    category,
                    "lint/identity",
                    "value-based argument used where identity is required",
                    absolute(arg.text_range(), base),
                );
            }
        }
    }

    fn identity_lint_category(&self) -> &'static str {
        self.file
            .view(self.db)
            .config(self.db)
            .compiler_options
            .iter()
            .filter_map(|flag| flag.strip_prefix("-Xlint:"))
            .flat_map(|items| items.split(','))
            .filter_map(|item| match item.trim_start_matches('-') {
                "identity" => Some("identity"),
                "synchronization" => Some("synchronization"),
                _ => None,
            })
            .next_back()
            .unwrap_or("synchronization")
    }

    pub(super) fn additional_body_lints(
        &mut self,
        node: &SyntaxNode,
        root: &SyntaxNode,
        anchor: &jux_stub::BodyAnchor,
        facts: &jux_types::BodyInferenceResult,
    ) {
        let base = anchor.base;
        self.identity_type_argument_lint(node, Some((root, base)));
        self.identity_call_lint(node, root, base, facts);
        if node.kind() == K::FinallyClause
            && !self.body_suppressed(node, root, base, "finally")
            && let Some(block) = node.children().find(|n| n.kind() == K::Block)
            && !completes_normally(&block)
        {
            let range = block
                .last_token()
                .map_or(block.text_range(), |token| token.text_range());
            self.lint(
                "finally",
                "lint/finally",
                "finally clause cannot complete normally",
                absolute(range, base),
            );
        }
        if node.kind() == K::SynchronizedStmt {
            self.synchronization_lint(node, root, base, facts);
        }
        if matches!(node.kind(), K::CallExpr | K::MethodRefExpr) {
            self.deprecated_method_lint(node, root, anchor, facts);
            self.restricted_method_lint(node, root, anchor, facts);
        }
        if node.kind() == K::FieldAccessExpr {
            self.static_access_lint(node, root, base, facts);
        }
    }

    fn synchronization_lint(
        &mut self,
        node: &SyntaxNode,
        root: &SyntaxNode,
        base: Utf8Offset,
        facts: &jux_types::BodyInferenceResult,
    ) {
        let Some(expr) = node.children().next() else {
            return;
        };
        let Some(ty) = expression_type(&expr, facts) else {
            return;
        };
        let name = super::super::simple(ty);
        let source = jux_hir::resolve_class(self.db, self.file, ty);
        let value_based = if let Some(class) = source {
            jux_augment::class_members(self.db, class)
                .annotations
                .iter()
                .any(|a| a.contains("ValueBased"))
        } else if let Some(class) = self.binary_lint_class(ty) {
            class
                .annotations
                .iter()
                .any(|a| a.contains("jdk.internal.ValueBased"))
        } else {
            (!ty.contains('.') || ty.strip_prefix("java.lang.") == Some(name))
                && matches!(
                    name,
                    "Boolean"
                        | "Byte"
                        | "Short"
                        | "Character"
                        | "Integer"
                        | "Long"
                        | "Float"
                        | "Double"
                )
        };
        if !value_based {
            return;
        }
        let flags = &self.file.view(self.db).config(self.db).compiler_options;
        let category = flags
            .iter()
            .filter_map(|flag| flag.strip_prefix("-Xlint:"))
            .flat_map(|items| items.split(','))
            .filter_map(|item| match item.trim_start_matches('-') {
                "identity" => Some("identity"),
                "synchronization" => Some("synchronization"),
                _ => None,
            })
            .next_back()
            .unwrap_or("synchronization");
        if !self.body_suppressed(node, root, base, category) {
            self.lint(
                category,
                "lint/synchronization",
                "synchronization on an instance of a value-based class",
                absolute(
                    node.first_token()
                        .map_or(node.text_range(), |t| t.text_range()),
                    base,
                ),
            );
        }
    }

    fn deprecated_method_lint(
        &mut self,
        node: &SyntaxNode,
        root: &SyntaxNode,
        anchor: &jux_stub::BodyAnchor,
        facts: &jux_types::BodyInferenceResult,
    ) {
        let base = anchor.base;
        if self.body_suppressed(node, root, base, "deprecation") {
            return;
        }
        let select = if node.kind() == K::CallExpr {
            node.children().next()
        } else {
            Some(node.clone())
        };
        let Some(select) = select else {
            return;
        };
        let Some(token) = select
            .child_tokens()
            .filter(|t| t.kind() == K::Ident)
            .last()
        else {
            return;
        };
        let Some(receiver) = select.children().next() else {
            return;
        };
        let Some(receiver_ty) = self.reference_receiver_type(&receiver, anchor, facts) else {
            return;
        };
        let owner = super::super::simple(&receiver_ty);
        let position = absolute(node.text_range(), base).start();
        let enclosing = root
            .descendants()
            .filter(|n| n.full_range().start() <= position && position < n.full_range().end())
            .filter(|n| {
                matches!(
                    n.kind(),
                    K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl
                )
            })
            .last();
        if enclosing.as_ref().and_then(type_name).as_deref() == Some(owner) {
            return;
        }
        if enclosing.as_ref().is_some_and(deprecated) {
            return;
        }
        let found = root
            .descendants()
            .filter(|n| n.kind() == K::MethodDecl && deprecated(n))
            .any(|method| {
                type_name(&method).as_deref() == Some(token.text())
                    && method
                        .ancestors()
                        .find(|n| {
                            matches!(
                                n.kind(),
                                K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl
                            )
                        })
                        .and_then(|n| type_name(&n))
                        .as_deref()
                        == Some(owner)
                    && outer_type_range(&method) != enclosing.as_ref().and_then(outer_type_range)
            });
        if found || self.external_deprecated_method(&receiver_ty, token.text()) {
            self.lint(
                "deprecation",
                "lint/deprecation",
                format!("use of deprecated method {}", token.text()),
                absolute(token.text_range(), base),
            );
        }
    }

    fn external_deprecated_method(&self, receiver_ty: &str, name: &str) -> bool {
        if let Some(class) = jux_hir::resolve_class(self.db, self.file, receiver_ty) {
            let file = class.file(self.db);
            if file == self.file {
                false
            } else {
                let map = jux_db::file_source_map(self.db, file);
                map.type_spans
                    .get(class.index(self.db) as usize)
                    .is_some_and(|span| {
                        jux_db::parse_skeleton(self.db, file)
                            .syntax()
                            .descendants()
                            .find(|decl| {
                                matches!(
                                    decl.kind(),
                                    K::ClassDecl
                                        | K::InterfaceDecl
                                        | K::EnumDecl
                                        | K::RecordDecl
                                        | K::AnnotationDecl
                                ) && decl.text_range() == span.declaration_range
                            })
                            .is_some_and(|decl| {
                                decl.children()
                                    .filter(|body| {
                                        matches!(
                                            body.kind(),
                                            K::ClassBody | K::EnumBody | K::AnnotationBody
                                        )
                                    })
                                    .flat_map(|body| body.children())
                                    .any(|method| {
                                        method.kind() == K::MethodDecl
                                            && type_name(&method).as_deref() == Some(name)
                                            && deprecated(&method)
                                    })
                            })
                    })
            }
        } else {
            self.binary_lint_class(receiver_ty).is_some_and(|class| {
                class.methods.iter().any(|method| {
                    method.name == name
                        && method
                            .annotations
                            .iter()
                            .any(|annotation| annotation.contains("java.lang.Deprecated"))
                })
            })
        }
    }

    fn restricted_method_lint(
        &mut self,
        node: &SyntaxNode,
        root: &SyntaxNode,
        anchor: &jux_stub::BodyAnchor,
        facts: &jux_types::BodyInferenceResult,
    ) {
        let base = anchor.base;
        if self.body_suppressed(node, root, base, "restricted") {
            return;
        }
        let select = if node.kind() == K::CallExpr {
            node.children().next()
        } else {
            Some(node.clone())
        };
        let Some(select) = select else {
            return;
        };
        let Some(receiver) = select.children().next() else {
            return;
        };
        let Some(ty) = self.reference_receiver_type(&receiver, anchor, facts) else {
            return;
        };
        let Some(member) = select
            .child_tokens()
            .filter(|t| t.kind() == K::Ident)
            .last()
        else {
            return;
        };
        let restricted = if let Some(class) = jux_hir::resolve_class(self.db, self.file, &ty) {
            restricted_member(jux_augment::class_members(self.db, class), member.text())
        } else {
            self.binary_lint_class(&ty)
                .is_some_and(|class| restricted_member(&class, member.text()))
        };
        if restricted {
            let range = if node.kind() == K::MethodRefExpr {
                node.text_range()
            } else {
                member.text_range()
            };
            self.lint(
                "restricted",
                "lint/restricted",
                format!("use of restricted method {}", member.text()),
                absolute(range, base),
            );
        }
    }

    fn reference_receiver_type(
        &self,
        node: &SyntaxNode,
        anchor: &jux_stub::BodyAnchor,
        facts: &jux_types::BodyInferenceResult,
    ) -> Option<String> {
        if let Some(ty) = expression_type(node, facts).filter(|ty| !ty.is_empty()) {
            return Some(ty.to_owned());
        }
        if node.kind() == K::FieldAccessExpr {
            let receiver = node.children().next()?;
            let owner = self.reference_receiver_type(&receiver, anchor, facts)?;
            let member = node
                .child_tokens()
                .filter(|t| t.kind() == K::Ident)
                .last()?;
            if let Some(class) = jux_hir::resolve_class(self.db, self.file, &owner) {
                return jux_augment::class_members(self.db, class)
                    .fields
                    .iter()
                    .find(|field| field.name == member.text())
                    .map(|field| field.ty.clone());
            }
            return self
                .binary_lint_class(&owner)?
                .fields
                .iter()
                .find(|field| field.name == member.text())
                .map(|field| field.ty.clone());
        }
        if node.kind() != K::NameExpr {
            return None;
        }
        let name = node.first_token()?;
        let shape = file_decl_shape(self.db, self.file);
        let owner = shape.types.get(anchor.owner as usize)?;
        if let Some(param) = anchor
            .method
            .and_then(|index| owner.methods.get(index as usize))
            .and_then(|method| method.params.iter().find(|param| param.name == name.text()))
        {
            return Some(param.ty.clone());
        }
        if let Some(field) = owner.fields.iter().find(|field| field.name == name.text()) {
            return Some(field.ty.clone());
        }
        if jux_hir::resolve_class(self.db, self.file, name.text()).is_some()
            || self.binary_lint_class(name.text()).is_some()
        {
            return Some(name.text().to_owned());
        }
        None
    }

    fn binary_lint_class(&self, ty: &str) -> Option<std::sync::Arc<jux_stub::TypeDeclShape>> {
        let view = self.file.view(self.db);
        if ty.contains('.') {
            return jux_hir::bytecode_class_data(self.db, view, ty);
        }
        let shape = file_decl_shape(self.db, self.file);
        if let Some(import) = shape
            .imports
            .iter()
            .find(|i| !i.is_static && !i.wildcard && i.path.rsplit('.').next() == Some(ty))
        {
            return jux_hir::bytecode_class_data(self.db, view, &import.path);
        }
        jux_hir::bytecode_class_data(self.db, view, &format!("java.lang.{ty}")).or_else(|| {
            shape
                .imports
                .iter()
                .filter(|i| !i.is_static && i.wildcard)
                .find_map(|i| {
                    jux_hir::bytecode_class_data(self.db, view, &format!("{}.{ty}", i.path))
                })
        })
    }

    fn static_access_lint(
        &mut self,
        node: &SyntaxNode,
        root: &SyntaxNode,
        base: Utf8Offset,
        facts: &jux_types::BodyInferenceResult,
    ) {
        if self.body_suppressed(node, root, base, "static") {
            return;
        }
        let Some(receiver) = node.children().next() else {
            return;
        };
        let Some(ty) = expression_type(&receiver, facts) else {
            return;
        };
        let owner = super::super::simple(ty);
        if receiver.kind() == K::NameExpr
            && receiver.first_token().is_some_and(|t| t.text() == owner)
        {
            return;
        }
        let Some(member) = node.child_tokens().filter(|t| t.kind() == K::Ident).last() else {
            return;
        };
        let shape = file_decl_shape(self.db, self.file);
        let is_call = node.parent().is_some_and(|p| p.kind() == K::CallExpr);
        let is_static = shape
            .types
            .iter()
            .find(|t| t.name == owner)
            .is_some_and(|class| {
                if is_call {
                    class.methods.iter().any(|m| {
                        m.name == member.text() && super::super::has(&m.modifiers, "static")
                    })
                } else {
                    class.fields.iter().any(|f| {
                        f.name == member.text() && super::super::has(&f.modifiers, "static")
                    })
                }
            })
            || anonymous_static_member(&receiver, member.text(), is_call);
        if is_static {
            self.lint(
                "static",
                "lint/static",
                "static member accessed through an instance",
                absolute(member.text_range(), base),
            );
        }
    }
}

fn anonymous_static_member(receiver: &SyntaxNode, name: &str, is_call: bool) -> bool {
    if receiver.kind() != K::NameExpr {
        return false;
    }
    let Some(variable) = receiver.first_token() else {
        return false;
    };
    let Some(block) = receiver.ancestors().find(|n| n.kind() == K::Block) else {
        return false;
    };
    block
        .children()
        .filter(|n| {
            n.kind() == K::LocalVarDeclStmt
                && n.text_range().start() < receiver.text_range().start()
        })
        .any(|decl| {
            if !decl.children().any(|n| n.kind() == K::VarType) {
                return false;
            }
            decl.children()
                .filter(|n| n.kind() == K::VarDeclarator)
                .any(|var| {
                    type_name(&var).as_deref() == Some(variable.text())
                        && var
                            .children()
                            .filter(|n| n.kind() == K::NewExpr)
                            .flat_map(|n| n.children().filter(|n| n.kind() == K::ClassBody))
                            .flat_map(|n| n.children())
                            .any(|member| {
                                let kind = if is_call { K::MethodDecl } else { K::FieldDecl };
                                member.kind() == kind
                                    && member
                                        .children()
                                        .find(|n| n.kind() == K::Modifiers)
                                        .is_some_and(|m| {
                                            m.child_tokens().any(|t| t.text() == "static")
                                        })
                                    && if is_call {
                                        type_name(&member).as_deref() == Some(name)
                                    } else {
                                        member.children().any(|n| {
                                            n.kind() == K::VarDeclarator
                                                && type_name(&n).as_deref() == Some(name)
                                        })
                                    }
                            })
                })
        })
}

fn restricted_member(class: &jux_stub::TypeDeclShape, name: &str) -> bool {
    class.methods.iter().any(|method| {
        method.name == name
            && method
                .annotations
                .iter()
                .any(|annotation| annotation.contains("jdk.internal.javac.Restricted"))
    })
}

fn expression_type<'a>(
    node: &SyntaxNode,
    facts: &'a jux_types::BodyInferenceResult,
) -> Option<&'a str> {
    facts
        .expr_types
        .iter()
        .find(|(range, _, _)| *range == node.text_range())
        .map(|(_, ty, _)| ty.as_str())
}
