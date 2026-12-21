//! Rules for annotation interface declarations.

use super::Check;
use jux_augment::class_members;
use jux_db::{file_decl_shape, parse_skeleton};
use jux_hir::{binary_declaration, bytecode_class_data, resolve_class};
use jux_stub::TypeKind;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use rustc_hash::FxHashSet;

fn name(node: &SyntaxNode) -> Option<String> {
    node.child_tokens()
        .find(|t| t.kind() == K::Ident)
        .map(|t| t.text().to_owned())
}

fn elements(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> {
    node.children()
        .find(|n| n.kind() == K::AnnotationBody)
        .into_iter()
        .flat_map(|body| {
            body.children()
                .filter(|n| n.kind() == K::AnnotationElemDecl)
        })
}

fn element_type(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.children()
        .find(|n| matches!(n.kind(), K::PrimitiveType | K::ClassType | K::ArrayType))
}

fn type_name(node: &SyntaxNode) -> String {
    node.descendants()
        .find(|n| n.kind() == K::ClassType)
        .map_or_else(String::new, |ty| {
            ty.children()
                .filter(|n| n.kind() == K::ClassTypeSegment)
                .filter_map(|n| {
                    n.child_tokens()
                        .find(|t| t.kind() == K::Ident)
                        .map(|t| t.text().to_owned())
                })
                .collect::<Vec<_>>()
                .join(".")
        })
}

fn dimensions(element: &SyntaxNode, ty: &SyntaxNode) -> usize {
    ty.descendants().filter(|n| n.kind() == K::ArrayDim).count()
        + element
            .children()
            .filter(|n| n.kind() == K::ArrayDim)
            .count()
}

fn annotation(node: &SyntaxNode, wanted: &str) -> Option<SyntaxNode> {
    node.children()
        .find(|n| n.kind() == K::Modifiers)?
        .children()
        .filter(|n| n.kind() == K::Annotation)
        .find(|n| {
            n.children()
                .find(|n| n.kind() == K::QualifiedName)
                .is_some_and(|q| {
                    let text = q.to_full_string().replace(char::is_whitespace, "");
                    if text == format!("java.lang.annotation.{wanted}") {
                        return true;
                    }
                    if text != wanted {
                        return false;
                    }
                    let Some(root) = node.ancestors().last() else {
                        return false;
                    };
                    let shadowed = root.descendants().any(|decl| {
                        matches!(
                            decl.kind(),
                            K::ClassDecl
                                | K::InterfaceDecl
                                | K::AnnotationDecl
                                | K::EnumDecl
                                | K::RecordDecl
                        ) && name(&decl).as_deref() == Some(wanted)
                    });
                    let other_import =
                        root.children()
                            .filter(|n| n.kind() == K::ImportDecl)
                            .any(|import| {
                                let text: String = import
                                    .descendants_with_tokens()
                                    .filter_map(jux_syntax::SyntaxElement::into_token)
                                    .map(|t| t.text().to_owned())
                                    .collect();
                                text.ends_with(&format!(".{wanted};"))
                                    && text != format!("importjava.lang.annotation.{wanted};")
                            });
                    !shadowed && !other_import
                })
        })
}

fn argument_names(ann: &SyntaxNode) -> Vec<String> {
    ann.children()
        .find(|n| n.kind() == K::AnnotationArgList)
        .into_iter()
        .flat_map(|args| {
            args.descendants_with_tokens()
                .filter_map(jux_syntax::SyntaxElement::into_token)
                .filter(|t| t.kind() == K::Ident)
                .map(|t| t.text().to_owned())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn annotation_named<'a>(decls: &'a [SyntaxNode], requested: &str) -> Option<&'a SyntaxNode> {
    let mut matches = decls
        .iter()
        .filter(|n| name(n).as_deref() == Some(requested));
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

fn target_set(node: &SyntaxNode) -> Option<FxHashSet<String>> {
    let ann = annotation(node, "Target")?;
    let names = argument_names(&ann);
    let valid = [
        "TYPE",
        "FIELD",
        "METHOD",
        "PARAMETER",
        "CONSTRUCTOR",
        "LOCAL_VARIABLE",
        "ANNOTATION_TYPE",
        "PACKAGE",
        "TYPE_PARAMETER",
        "TYPE_USE",
        "MODULE",
        "RECORD_COMPONENT",
    ];
    Some(
        names
            .into_iter()
            .filter(|n| valid.contains(&n.as_str()))
            .collect(),
    )
}

fn target_allowed(target: &str, repeated: &FxHashSet<String>) -> bool {
    repeated.contains(target)
        || match target {
            "ANNOTATION_TYPE" => repeated.contains("TYPE") || repeated.contains("TYPE_USE"),
            "TYPE" | "TYPE_PARAMETER" => repeated.contains("TYPE_USE"),
            _ => false,
        }
}

fn retention(node: &SyntaxNode) -> Option<u8> {
    let Some(ann) = annotation(node, "Retention") else {
        return Some(1);
    };
    let names = argument_names(&ann);
    if names.iter().any(|n| n == "SOURCE") {
        Some(0)
    } else if names.iter().any(|n| n == "CLASS") {
        Some(1)
    } else if names.iter().any(|n| n == "RUNTIME") {
        Some(2)
    } else {
        None
    }
}

impl Check<'_> {
    pub(super) fn annotation_declarations(&mut self, root: &SyntaxNode) {
        let decls: Vec<_> = root
            .descendants()
            .filter(|n| n.kind() == K::AnnotationDecl)
            .collect();
        for decl in &decls {
            self.annotation_elements(decl, &decls);
            self.repeatable_declaration(decl, &decls);
        }
    }

    fn annotation_elements(&mut self, decl: &SyntaxNode, decls: &[SyntaxNode]) {
        for element in elements(decl) {
            let Some(ty) = element_type(&element) else {
                continue;
            };
            if let Some(modifiers) = element.children().find(|n| n.kind() == K::Modifiers) {
                for token in modifiers
                    .child_tokens()
                    .filter(|t| !matches!(t.kind(), K::PublicKw | K::AbstractKw))
                {
                    self.emit(
                        "annotation/invalid-element-modifier",
                        "invalid annotation element modifier",
                        token.text_range(),
                    );
                }
            }
            if let Some(token) = element.child_tokens().find(|t| t.kind() == K::Ident)
                && matches!(
                    token.text(),
                    "clone"
                        | "finalize"
                        | "getClass"
                        | "hashCode"
                        | "notify"
                        | "notifyAll"
                        | "toString"
                        | "wait"
                        | "annotationType"
                )
            {
                self.emit(
                    "annotation/reserved-element",
                    "annotation element conflicts with an inherited method",
                    token.text_range(),
                );
            }
            if !self.valid_element_type(&element, &ty, decls) {
                self.emit(
                    "annotation/invalid-element-type",
                    "invalid annotation element type",
                    ty.text_range(),
                );
                continue;
            }
            if let Some(value) = element
                .children()
                .find(|n| n.kind() == K::DefaultValue)
                .and_then(|n| n.children().next())
            {
                let range = ty.text_range();
                let source = self.file.text(self.db);
                self.annotation_value(
                    self.file,
                    &source[range.start().as_usize()..range.end().as_usize()],
                    &value,
                );
            }
            let target = type_name(&ty);
            if let Some(target_decl) = annotation_named(decls, &target)
                && reaches(target_decl, decl, decls, &mut FxHashSet::default())
            {
                self.emit(
                    "annotation/cyclic-element",
                    "cyclic annotation element type",
                    ty.text_range(),
                );
            }
        }
    }

    fn binary_type_named(&self, name: &str) -> Option<std::sync::Arc<jux_stub::TypeDeclShape>> {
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

    fn valid_element_type(
        &self,
        element: &SyntaxNode,
        ty: &SyntaxNode,
        decls: &[SyntaxNode],
    ) -> bool {
        if dimensions(element, ty) > 1 {
            return false;
        }
        if let Some(primitive) = ty.descendants().find(|n| n.kind() == K::PrimitiveType) {
            return !primitive.child_tokens().any(|t| t.kind() == K::VoidKw);
        }
        let name = type_name(ty);
        if name.is_empty() {
            return true;
        }
        let parameterized = ty.descendants().any(|n| n.kind() == K::TypeArgList);
        if matches!(name.as_str(), "Class" | "java.lang.Class") {
            return true;
        }
        if parameterized {
            return false;
        }
        if matches!(name.as_str(), "String" | "java.lang.String") {
            return true;
        }
        if annotation_named(decls, &name).is_some() {
            return true;
        }
        if let Some(class) = resolve_class(self.db, self.file, &name) {
            return matches!(
                class_members(self.db, class).kind,
                TypeKind::Annotation | TypeKind::Enum
            );
        }
        if let Some(binary) = self.binary_type_named(&name) {
            return matches!(binary.kind, TypeKind::Annotation | TypeKind::Enum);
        }
        // Unresolved references are diagnosed by name resolution, not guessed here.
        true
    }

    fn repeatable_declaration(&mut self, decl: &SyntaxNode, decls: &[SyntaxNode]) {
        let Some(repeatable) = annotation(decl, "Repeatable") else {
            return;
        };
        let Some(literal) = repeatable
            .descendants()
            .find(|n| n.kind() == K::ClassLiteralExpr)
        else {
            return;
        };
        let text = literal.to_full_string().replace(char::is_whitespace, "");
        let Some(container_name) = text.strip_suffix(".class") else {
            return;
        };
        let container = annotation_named(decls, container_name)
            .cloned()
            .or_else(|| {
                let class = resolve_class(self.db, self.file, container_name)?;
                let shape = class_members(self.db, class);
                if shape.kind != TypeKind::Annotation {
                    return None;
                }
                let root = parse_skeleton(self.db, class.file(self.db)).syntax();
                let candidates: Vec<_> = root
                    .descendants()
                    .filter(|n| n.kind() == K::AnnotationDecl)
                    .collect();
                annotation_named(&candidates, &shape.name).cloned()
            });
        let Some(container) = container else {
            if self.binary_repeatable_container(decl, container_name, &literal) {
                return;
            }
            if resolve_class(self.db, self.file, container_name)
                .is_some_and(|class| class_members(self.db, class).kind != TypeKind::Annotation)
            {
                self.emit(
                    "annotation/invalid-container-value",
                    "repeatable container must be an annotation interface",
                    literal.text_range(),
                );
            }
            return;
        };
        let Some(repeated_name) = name(decl) else {
            return;
        };
        let value = elements(&container).find(|e| name(e).as_deref() == Some("value"));
        let valid_value = value
            .and_then(|e| element_type(&e).map(|ty| (e, ty)))
            .is_some_and(|(e, ty)| {
                dimensions(&e, &ty) == 1
                    && type_name(&ty).rsplit('.').next() == Some(repeated_name.as_str())
            });
        if !valid_value {
            self.emit(
                "annotation/invalid-container-value",
                "repeatable container must declare value returning the repeated annotation array",
                literal.text_range(),
            );
            return;
        }
        if elements(&container).any(|e| {
            name(&e).as_deref() != Some("value")
                && !e.children().any(|n| n.kind() == K::DefaultValue)
        }) {
            self.emit(
                "annotation/container-missing-default",
                "other container elements must have default values",
                literal.text_range(),
            );
        }
        if retention(decl)
            .zip(retention(&container))
            .is_some_and(|(repeated, container)| container < repeated)
        {
            self.emit(
                "annotation/container-retention",
                "container retention is shorter than repeated annotation retention",
                literal.text_range(),
            );
        }
        for (meta, code) in [
            ("Documented", "annotation/container-documented"),
            ("Inherited", "annotation/container-inherited"),
        ] {
            if annotation(decl, meta).is_some() && annotation(&container, meta).is_none() {
                self.emit(
                    code,
                    format!("repeatable container must be @{meta}"),
                    literal.text_range(),
                );
            }
        }
        self.repeatable_targets(decl, &container, &literal);
    }

    fn binary_repeatable_container(
        &mut self,
        decl: &SyntaxNode,
        container_name: &str,
        literal: &SyntaxNode,
    ) -> bool {
        let shape = file_decl_shape(self.db, self.file);
        let view = self.file.view(self.db);
        let binary = if container_name.contains('.') {
            bytecode_class_data(self.db, view, container_name)
        } else {
            shape
                .imports
                .iter()
                .filter(|import| !import.is_static)
                .find_map(|import| {
                    let candidate = if import.wildcard {
                        format!("{}.{container_name}", import.path)
                    } else if import.path.rsplit('.').next() == Some(container_name) {
                        import.path.clone()
                    } else {
                        return None;
                    };
                    bytecode_class_data(self.db, view, &candidate)
                })
                .or_else(|| {
                    bytecode_class_data(self.db, view, &format!("java.lang.{container_name}"))
                })
        };
        let Some(binary) = binary else { return false };
        let repeated_name = name(decl).unwrap_or_default();
        if binary.kind != TypeKind::Annotation
            || !binary.methods.iter().any(|method| {
                method.name == "value"
                    && method
                        .return_type
                        .strip_suffix("[]")
                        .is_some_and(|element| {
                            element.rsplit('.').next() == Some(repeated_name.as_str())
                        })
            })
            || binary
                .methods
                .iter()
                .any(|method| method.name != "value" && method.default_value.is_none())
        {
            self.emit(
                "annotation/invalid-container-value",
                "repeatable container must declare value returning the repeated annotation array",
                literal.text_range(),
            );
        }
        true
    }

    fn repeatable_targets(
        &mut self,
        decl: &SyntaxNode,
        container: &SyntaxNode,
        literal: &SyntaxNode,
    ) {
        let config = self.file.view(self.db).config(self.db);
        let host = config.host_release.unwrap_or(config.source_level).feature();
        let default = || {
            [
                "TYPE",
                "FIELD",
                "METHOD",
                "PARAMETER",
                "CONSTRUCTOR",
                "LOCAL_VARIABLE",
                "ANNOTATION_TYPE",
                "PACKAGE",
                "MODULE",
                "RECORD_COMPONENT",
            ]
            .into_iter()
            // The legacy javac repeatability check omitted MODULE from its implicit set.
            .filter(|site| {
                (*site != "MODULE" || host > 17) && (*site != "RECORD_COMPONENT" || host >= 16)
            })
            .map(str::to_owned)
            .collect::<FxHashSet<_>>()
        };
        let repeated = target_set(decl).unwrap_or_else(default);
        let container = target_set(container).unwrap_or_else(default);
        if container
            .iter()
            .any(|target| !target_allowed(target, &repeated))
        {
            self.emit(
                "annotation/container-target",
                "container target is not applicable to the repeated annotation",
                literal.text_range(),
            );
        }
    }
}

fn reaches(
    current: &SyntaxNode,
    goal: &SyntaxNode,
    decls: &[SyntaxNode],
    visited: &mut FxHashSet<String>,
) -> bool {
    if current == goal {
        return true;
    }
    let Some(current_name) = name(current) else {
        return false;
    };
    if !visited.insert(current_name) {
        return false;
    }
    elements(current)
        .filter_map(|e| element_type(&e))
        .any(|ty| {
            annotation_named(decls, &type_name(&ty))
                .is_some_and(|next| reaches(next, goal, decls, visited))
        })
}
