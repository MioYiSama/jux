//! Checks uses of source annotation interfaces.

use super::{Check, ordinal};
use jux_db::{SourceFile, file_decl_shape, file_source_map, parse_skeleton};
use jux_hir::{ClassId, resolve_class};
use jux_stub::TypeKind;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use rustc_hash::FxHashSet;

pub(super) fn name(node: &SyntaxNode) -> Option<String> {
    let qualified = node.children().find(|n| n.kind() == K::QualifiedName)?;
    Some(
        qualified
            .child_tokens()
            .map(|t| t.text().to_owned())
            .collect(),
    )
}

pub(super) fn resolve(
    check: &Check<'_>,
    file: SourceFile,
    node: &SyntaxNode,
    name: &str,
) -> Option<ClassId> {
    if !name.contains('.') {
        let map = file_source_map(check.db, file);
        let enclosing = map
            .type_spans
            .iter()
            .enumerate()
            .filter(|(_, span)| {
                span.full_range.contains_range(node.text_range())
                    && node.ancestors().any(|n| {
                        matches!(
                            n.kind(),
                            K::ClassBody | K::EnumBody | K::AnnotationBody | K::RecordDecl
                        ) && span.full_range.contains_range(n.text_range())
                    })
            })
            .min_by_key(|(_, span)| span.full_range.len());
        if let Some((index, _)) = enclosing
            && let Some(class) = jux_hir::resolve_in_class(
                check.db,
                ClassId::new(check.db, file, ordinal(index)),
                name,
            )
        {
            return Some(class);
        }
    }
    resolve_class(check.db, file, name)
}

fn declaration(check: &Check<'_>, class: ClassId) -> Option<SyntaxNode> {
    let file = class.file(check.db);
    let map = file_source_map(check.db, file);
    let span = map.type_spans.get(class.index(check.db) as usize)?;
    parse_skeleton(check.db, file)
        .syntax()
        .descendants()
        .find(|n| n.kind() == K::AnnotationDecl && n.text_range() == span.declaration_range)
}

fn metadata_annotation(
    check: &Check<'_>,
    file: SourceFile,
    decl: &SyntaxNode,
    expected: &str,
) -> Option<SyntaxNode> {
    decl.children()
        .find(|n| n.kind() == K::Modifiers)?
        .children()
        .filter(|n| n.kind() == K::Annotation)
        .find(|n| {
            name(n).is_some_and(|s| {
                if s == format!("java.lang.annotation.{expected}") {
                    return true;
                }
                if s != expected || resolve(check, file, n, &s).is_some() {
                    return false;
                }
                file_decl_shape(check.db, file)
                    .imports
                    .iter()
                    .any(|import| {
                        !import.is_static
                            && ((import.wildcard && import.path == "java.lang.annotation")
                                || (!import.wildcard
                                    && import.path == format!("java.lang.annotation.{expected}")))
                    })
            })
        })
}

fn targets(check: &Check<'_>, file: SourceFile, decl: &SyntaxNode) -> Option<FxHashSet<String>> {
    let annotation = metadata_annotation(check, file, decl, "Target")?;
    let args = annotation
        .children()
        .find(|n| n.kind() == K::AnnotationArgList)?;
    let mut result = FxHashSet::default();
    for token in args
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
    {
        if token.kind() == K::Ident {
            let text = token.text();
            if matches!(
                text,
                "TYPE"
                    | "FIELD"
                    | "METHOD"
                    | "PARAMETER"
                    | "CONSTRUCTOR"
                    | "LOCAL_VARIABLE"
                    | "ANNOTATION_TYPE"
                    | "PACKAGE"
                    | "TYPE_PARAMETER"
                    | "TYPE_USE"
                    | "MODULE"
                    | "RECORD_COMPONENT"
            ) {
                result.insert(text.to_owned());
            } else if !matches!(
                text,
                "ElementType" | "java" | "lang" | "annotation" | "value"
            ) {
                return None;
            }
        }
    }
    Some(result)
}

fn allowed_targets(
    check: &Check<'_>,
    file: SourceFile,
    decl: &SyntaxNode,
) -> Option<FxHashSet<String>> {
    if metadata_annotation(check, file, decl, "Target").is_some() {
        targets(check, file, decl)
    } else {
        let config = check.file.view(check.db).config(check.db);
        let parameter = (config.source_level.feature() >= 14
            && config.host_release.unwrap_or(config.source_level).feature() >= 21)
            .then_some("TYPE_PARAMETER");
        Some(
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
            .chain(parameter)
            .map(str::to_owned)
            .collect(),
        )
    }
}

fn container(check: &Check<'_>, file: SourceFile, decl: &SyntaxNode) -> Option<String> {
    let annotation = metadata_annotation(check, file, decl, "Repeatable")?;
    let args = annotation
        .children()
        .find(|n| n.kind() == K::AnnotationArgList)?;
    let mut parts = Vec::new();
    for token in args
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
    {
        if token.kind() == K::ClassKw {
            break;
        }
        if token.kind() == K::Ident && token.text() != "value" {
            parts.push(token.text().to_owned());
        }
    }
    (!parts.is_empty()).then(|| parts.join("."))
}

fn applicable(annotation: &SyntaxNode, targets: &FxHashSet<String>) -> bool {
    let Some(parent) = annotation.parent() else {
        return true;
    };
    // An annotation between method type parameters and the result type can be
    // a declaration annotation, even though the CST attaches it to the type.
    if targets.contains("METHOD") && matches!(parent.kind(), K::ClassTypeSegment | K::PrimitiveType)
    {
        let mut owner = parent.parent();
        if parent.kind() == K::ClassTypeSegment
            && let Some(ty) = &owner
            && ty.children().next().as_ref() == Some(&parent)
        {
            owner = ty.parent();
        }
        if let Some(array) = &owner
            && array.kind() == K::ArrayType
        {
            owner = array.parent();
        }
        if owner.is_some_and(|m| m.kind() == K::MethodDecl) {
            return true;
        }
    }
    if parent.kind() != K::Modifiers {
        return match parent.kind() {
            K::AnnotationArgList
            | K::AnnotationElemPair
            | K::AnnotationArrayInit
            | K::DefaultValue => true,
            K::TypeParam => targets.contains("TYPE_PARAMETER") || targets.contains("TYPE_USE"),
            _ => targets.contains("TYPE_USE"),
        };
    }
    let Some(owner) = parent.parent() else {
        return true;
    };
    let (target, type_use) = match owner.kind() {
        K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl => ("TYPE", true),
        K::AnnotationDecl => {
            return targets.contains("ANNOTATION_TYPE")
                || targets.contains("TYPE")
                || targets.contains("TYPE_USE");
        }
        K::FieldDecl | K::EnumConstant => ("FIELD", owner.kind() == K::FieldDecl),
        K::MethodDecl | K::AnnotationElemDecl => (
            "METHOD",
            !owner.children().any(|n| {
                n.kind() == K::PrimitiveType && n.child_tokens().any(|t| t.kind() == K::VoidKw)
            }),
        ),
        K::ConstructorDecl | K::CompactConstructorDecl => ("CONSTRUCTOR", true),
        K::Param => ("PARAMETER", true),
        K::ReceiverParam => return targets.contains("TYPE_USE"),
        K::LocalVarDeclStmt | K::EnhancedForStmt => ("LOCAL_VARIABLE", true),
        K::RecordComponent => {
            return [
                "RECORD_COMPONENT",
                "FIELD",
                "METHOD",
                "PARAMETER",
                "TYPE_USE",
            ]
            .iter()
            .any(|target| targets.contains(*target));
        }
        K::PackageDecl => ("PACKAGE", false),
        K::ModuleDecl => ("MODULE", false),
        _ => return true,
    };
    targets.contains(target) || (type_use && targets.contains("TYPE_USE"))
}

impl Check<'_> {
    // Only one compilation unit may annotate a given package (JLS 7.4.1).
    fn package_annotation(&mut self, root: &SyntaxNode) {
        let Some(annotation) = root
            .children()
            .find(|n| n.kind() == K::PackageDecl)
            .and_then(|p| p.descendants().find(|n| n.kind() == K::Annotation))
        else {
            return;
        };
        let db = self.db;
        let package = &file_decl_shape(db, self.file).package;
        if self
            .file
            .view(db)
            .files(db)
            .iter()
            .copied()
            .take_while(|f| *f != self.file)
            .any(|file| {
                file_decl_shape(db, file).package == *package
                    && parse_skeleton(db, file)
                        .syntax()
                        .children()
                        .find(|n| n.kind() == K::PackageDecl)
                        .is_some_and(|p| p.descendants().any(|n| n.kind() == K::Annotation))
            })
        {
            self.emit(
                "type/duplicate-package-annotation",
                "package was already annotated in another compilation unit",
                annotation.text_range(),
            );
        }
    }
    pub(super) fn annotation_uses(&mut self, root: &SyntaxNode) {
        self.package_annotation(root);
        for ty in root.descendants().filter(|n| n.kind() == K::ClassType) {
            self.annotation_scoping(&ty);
        }
        for annotation in root.descendants().filter(|n| n.kind() == K::Annotation) {
            let Some(annotation_name) = name(&annotation) else {
                continue;
            };
            self.annotation_form(&annotation);
            if super::generics::parameter_in_scope(&annotation, &annotation_name) {
                self.emit(
                    "type/not-annotation",
                    format!("{annotation_name} is a type parameter"),
                    annotation.text_range(),
                );
                continue;
            }
            let Some(class) = resolve(self, self.file, &annotation, &annotation_name) else {
                self.platform_annotation(&annotation, &annotation_name);
                self.binary_annotation(&annotation, &annotation_name);
                continue;
            };
            let shape = file_decl_shape(self.db, class.file(self.db));
            let Some(ty) = shape.types.get(class.index(self.db) as usize) else {
                continue;
            };
            if ty.kind != TypeKind::Annotation {
                self.emit(
                    "type/not-annotation",
                    format!("{annotation_name} is not an annotation interface"),
                    annotation.text_range(),
                );
                continue;
            }
            let Some(decl) = declaration(self, class) else {
                continue;
            };
            self.annotation_arguments(&annotation, &annotation_name, class.file(self.db), ty);
            let allowed = allowed_targets(self, class.file(self.db), &decl);
            if allowed.is_some_and(|allowed| !applicable(&annotation, &allowed)) {
                self.emit(
                    "type/annotation-target",
                    format!("annotation {annotation_name} is not applicable here"),
                    annotation.text_range(),
                );
            }
            self.annotation_repetition(&annotation, &annotation_name, class, &decl);
        }
    }

    fn binary_annotation(&mut self, annotation: &SyntaxNode, annotation_name: &str) {
        let db = self.db;
        let view = self.file.view(db);
        let shape = file_decl_shape(db, self.file);
        let lookup = |name: &str| jux_hir::binary_declaration(db, view, name).map(|(_, ty)| ty);
        let binary = if annotation_name.contains('.') {
            lookup(annotation_name)
        } else {
            shape
                .imports
                .iter()
                .filter(|import| !import.is_module)
                .find_map(|import| {
                    if import.wildcard {
                        lookup(&format!("{}.{annotation_name}", import.path))
                    } else if import.path.rsplit('.').next() == Some(annotation_name) {
                        lookup(&import.path)
                    } else {
                        None
                    }
                })
                .or_else(|| match &shape.package {
                    Some(package) => lookup(&format!("{package}.{annotation_name}")),
                    None => lookup(annotation_name),
                })
                .or_else(|| lookup(&format!("java.lang.{annotation_name}")))
                .or_else(|| self.inherited_binary_type(annotation, annotation_name))
        };
        if let Some(binary) = binary {
            if binary.kind != TypeKind::Annotation {
                self.emit(
                    "type/not-annotation",
                    format!("{annotation_name} is not an annotation interface"),
                    annotation.text_range(),
                );
                return;
            }
            self.annotation_arguments(annotation, annotation_name, self.file, &binary);
            if let Some(meta) = binary
                .annotations
                .iter()
                .find(|meta| meta.starts_with("@java.lang.annotation.Target("))
            {
                if let Some((_, element_type)) =
                    jux_hir::binary_declaration(db, view, "java.lang.annotation.ElementType")
                {
                    for item in meta.split("java.lang.annotation.ElementType.").skip(1) {
                        let constant = item
                            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                            .next()
                            .unwrap_or("");
                        if !element_type
                            .enum_constants
                            .iter()
                            .any(|known| known == constant)
                        {
                            self.emit("type/annotation-target", format!("annotation {annotation_name} has unrecognized target {constant}"), annotation.text_range());
                        }
                    }
                }
                let allowed: FxHashSet<String> = meta
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .filter(|part| {
                        matches!(
                            *part,
                            "TYPE"
                                | "FIELD"
                                | "METHOD"
                                | "PARAMETER"
                                | "CONSTRUCTOR"
                                | "LOCAL_VARIABLE"
                                | "ANNOTATION_TYPE"
                                | "PACKAGE"
                                | "TYPE_PARAMETER"
                                | "TYPE_USE"
                                | "MODULE"
                                | "RECORD_COMPONENT"
                        )
                    })
                    .map(str::to_owned)
                    .collect();
                if !applicable(annotation, &allowed) {
                    self.emit(
                        "type/annotation-target",
                        format!("annotation {annotation_name} is not applicable here"),
                        annotation.text_range(),
                    );
                }
            }
            self.binary_annotation_repetition(annotation, annotation_name, &binary);
        } else if view.config(db).complete && view.config(db).jdk_home.is_some() {
            self.emit(
                "semantic/unresolved-type",
                format!("cannot resolve annotation type {annotation_name}"),
                annotation.text_range(),
            );
        }
    }

    fn binary_annotation_repetition(
        &mut self,
        annotation: &SyntaxNode,
        annotation_name: &str,
        binary: &jux_stub::TypeDeclShape,
    ) {
        let Some(parent) = annotation.parent() else {
            return;
        };
        if matches!(
            parent.kind(),
            K::AnnotationArgList | K::AnnotationElemPair | K::AnnotationArrayInit | K::DefaultValue
        ) {
            return;
        }
        let previous = parent
            .children()
            .filter(|node| node.kind() == K::Annotation)
            .take_while(|node| node.text_range().start() < annotation.text_range().start())
            .any(|node| name(&node).as_deref() == Some(annotation_name));
        if !previous {
            return;
        }
        if self
            .file
            .view(self.db)
            .config(self.db)
            .source_level
            .feature()
            < 8
        {
            self.emit(
                "semantic/unsupported-feature",
                "repeated annotations require Java 8 or later",
                annotation.text_range(),
            );
            return;
        }
        let container = binary.annotations.iter().find_map(|meta| {
            meta.strip_prefix("@java.lang.annotation.Repeatable(value=")?
                .strip_suffix(".class)")
        });
        let Some(container) = container else {
            self.emit(
                "type/repeated-annotation",
                format!("annotation {annotation_name} is not repeatable"),
                annotation.text_range(),
            );
            return;
        };
        let view = self.file.view(self.db);
        let Some((_, shape)) = jux_hir::binary_declaration(self.db, view, container) else {
            return;
        };
        let valid = shape.kind == TypeKind::Annotation
            && shape.methods.iter().any(|method| {
                method.name == "value"
                    && method
                        .return_type
                        .strip_suffix("[]")
                        .is_some_and(|element| {
                            super::simple(element) == super::simple(annotation_name)
                        })
            })
            && shape
                .methods
                .iter()
                .all(|method| method.name == "value" || method.default_value.is_some());
        if !valid {
            self.emit(
                "type/invalid-annotation-container",
                format!("{container} cannot contain repeated @{annotation_name}"),
                annotation.text_range(),
            );
        }
    }

    fn annotation_scoping(&mut self, ty: &SyntaxNode) {
        let segments: Vec<_> = ty
            .children()
            .filter(|n| n.kind() == K::ClassTypeSegment)
            .collect();
        if segments.len() < 2 {
            return;
        }
        let Some(first) = segments[0].child_tokens().find(|t| t.kind() == K::Ident) else {
            return;
        };
        let Some(mut class) = resolve(self, self.file, ty, first.text()) else {
            self.package_type_annotations(ty, &segments);
            return;
        };
        let mut annotations: Vec<_> = segments[0]
            .children()
            .filter(|n| n.kind() == K::Annotation)
            .collect();
        if let Some(owner) = ty.parent()
            && let Some(modifiers) = owner.children().find(|n| n.kind() == K::Modifiers)
        {
            annotations.extend(modifiers.children().filter(|n| n.kind() == K::Annotation));
        }
        for segment in &segments[1..] {
            let Some(token) = segment.child_tokens().find(|t| t.kind() == K::Ident) else {
                return;
            };
            let shape = file_decl_shape(self.db, class.file(self.db));
            let Some((index, member)) = shape.types.iter().enumerate().find(|(_, member)| {
                member.parent == Some(class.index(self.db)) && member.name == token.text()
            }) else {
                return;
            };
            let parent = &shape.types[class.index(self.db) as usize];
            let is_static = super::has(&member.modifiers, "static")
                || matches!(
                    member.kind,
                    TypeKind::Interface | TypeKind::Annotation | TypeKind::Enum | TypeKind::Record
                )
                || matches!(parent.kind, TypeKind::Interface | TypeKind::Annotation);
            if is_static {
                for annotation in annotations.drain(..) {
                    self.scoping_annotation(
                        &annotation,
                        "a scoping type of a static member cannot be annotated",
                    );
                }
            }
            annotations.extend(segment.children().filter(|n| n.kind() == K::Annotation));
            class = ClassId::new(self.db, class.file(self.db), ordinal(index));
        }
    }

    fn package_type_annotations(&mut self, ty: &SyntaxNode, segments: &[SyntaxNode]) {
        let mut prefix = String::new();
        let view = self.file.view(self.db);
        let mut type_index = None;
        for (index, segment) in segments.iter().enumerate() {
            let Some(token) = segment.child_tokens().find(|t| t.kind() == K::Ident) else {
                return;
            };
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(token.text());
            if resolve_class(self.db, self.file, &prefix).is_some()
                || jux_hir::bytecode_class_data(self.db, view, &prefix).is_some()
            {
                type_index = Some(index);
                break;
            }
        }
        let Some(type_index) = type_index else { return };
        if type_index == 0 {
            return;
        }
        let mut annotations: Vec<_> = segments[..type_index]
            .iter()
            .flat_map(|segment| segment.children().filter(|n| n.kind() == K::Annotation))
            .collect();
        if let Some(owner) = ty.parent()
            && let Some(modifiers) = owner.children().find(|n| n.kind() == K::Modifiers)
        {
            annotations.extend(modifiers.children().filter(|n| n.kind() == K::Annotation));
        }
        for annotation in annotations {
            self.scoping_annotation(&annotation, "a package qualifier cannot be annotated");
        }
    }

    fn scoping_annotation(&mut self, annotation: &SyntaxNode, message: &'static str) {
        let Some(annotation_name) = name(annotation) else {
            return;
        };
        let Some(class) = resolve(self, self.file, annotation, &annotation_name) else {
            return;
        };
        let Some(decl) = declaration(self, class) else {
            return;
        };
        let Some(targets) = allowed_targets(self, class.file(self.db), &decl) else {
            return;
        };
        if let Some(owner) = annotation
            .parent()
            .filter(|p| p.kind() == K::Modifiers)
            .and_then(|p| p.parent())
        {
            let declaration_target = match owner.kind() {
                K::FieldDecl => Some("FIELD"),
                K::MethodDecl | K::AnnotationElemDecl => Some("METHOD"),
                K::Param => Some("PARAMETER"),
                K::LocalVarDeclStmt | K::EnhancedForStmt => Some("LOCAL_VARIABLE"),
                K::RecordComponent => Some("RECORD_COMPONENT"),
                _ => None,
            };
            if declaration_target.is_some_and(|target| targets.contains(target)) {
                return;
            }
        }
        self.emit("type/annotation-scoping", message, annotation.text_range());
    }

    fn annotation_arguments(
        &mut self,
        annotation: &SyntaxNode,
        annotation_name: &str,
        origin: SourceFile,
        ty: &jux_stub::TypeDeclShape,
    ) {
        let mut seen = FxHashSet::default();
        if let Some(args) = annotation
            .children()
            .find(|n| n.kind() == K::AnnotationArgList)
        {
            for item in args.children() {
                if item.kind() == K::AnnotationElemPair {
                    let Some(key) = item.child_tokens().find(|t| t.kind() == K::Ident) else {
                        continue;
                    };
                    let key_name = key.text();
                    if !seen.insert(key_name.to_owned()) {
                        self.emit(
                            "type/duplicate-annotation-element",
                            format!("duplicate annotation element {key_name}"),
                            key.text_range(),
                        );
                    } else if let Some(method) = ty.methods.iter().find(|m| m.name == key_name) {
                        if let Some(value) = item.children().next() {
                            self.annotation_value(origin, &method.return_type, &value);
                        }
                    } else {
                        self.emit(
                            "type/unknown-annotation-element",
                            format!("unknown annotation element {key_name}"),
                            key.text_range(),
                        );
                    }
                } else {
                    seen.insert("value".to_owned());
                    if let Some(method) = ty.methods.iter().find(|m| m.name == "value") {
                        self.annotation_value(origin, &method.return_type, &item);
                    } else {
                        self.emit(
                            "type/unknown-annotation-element",
                            "annotation has no value element",
                            item.text_range(),
                        );
                    }
                }
            }
        }
        if ty
            .methods
            .iter()
            .any(|method| method.default_value.is_none() && !seen.contains(&method.name))
        {
            self.emit(
                "type/missing-annotation-element",
                format!("annotation {annotation_name} is missing required elements"),
                annotation.text_range(),
            );
        }
    }

    fn annotation_repetition(
        &mut self,
        annotation: &SyntaxNode,
        annotation_name: &str,
        class: ClassId,
        decl: &SyntaxNode,
    ) {
        let Some(parent) = annotation.parent() else {
            return;
        };
        if matches!(
            parent.kind(),
            K::AnnotationArgList | K::AnnotationElemPair | K::AnnotationArrayInit | K::DefaultValue
        ) {
            return;
        }
        let siblings: Vec<_> = parent
            .children()
            .filter(|n| n.kind() == K::Annotation)
            .collect();
        let previous = siblings
            .iter()
            .filter(|n| n.text_range().start() < annotation.text_range().start())
            .any(|n| name(n).and_then(|s| resolve(self, self.file, n, &s)) == Some(class));
        if !previous {
            return;
        }
        if self
            .file
            .view(self.db)
            .config(self.db)
            .source_level
            .feature()
            < 8
        {
            self.emit(
                "semantic/unsupported-feature",
                "repeated annotations require Java 8 or later",
                annotation.text_range(),
            );
            return;
        }
        let Some(container_name) = container(self, class.file(self.db), decl) else {
            self.emit(
                "type/repeated-annotation",
                format!("annotation {annotation_name} is not repeatable"),
                annotation.text_range(),
            );
            return;
        };
        let Some(container_class) = resolve(self, class.file(self.db), decl, &container_name)
        else {
            return;
        };
        let shape = jux_augment::class_members(self.db, container_class);
        if !shape.methods.iter().any(|m| {
            m.name == "value"
                && m.return_type
                    .strip_suffix("[]")
                    .is_some_and(|n| super::simple(n) == super::simple(annotation_name))
        }) || shape
            .methods
            .iter()
            .any(|m| m.name != "value" && m.default_value.is_none())
        {
            self.emit(
                "type/invalid-annotation-container",
                format!("{container_name} cannot contain repeated @{annotation_name}"),
                annotation.text_range(),
            );
        }
        if let Some(container_decl) = declaration(self, container_class)
            && allowed_targets(self, container_class.file(self.db), &container_decl)
                .is_some_and(|allowed| !applicable(annotation, &allowed))
        {
            self.emit(
                "type/annotation-target",
                format!("container for {annotation_name} is not applicable here"),
                annotation.text_range(),
            );
        }
        if let Some(explicit) = siblings.iter().find(|n| {
            name(n).and_then(|s| resolve(self, self.file, n, &s)) == Some(container_class)
        }) {
            self.emit(
                "type/repeated-annotation-container",
                format!("repeated annotation {annotation_name} and its container are both present"),
                explicit.text_range(),
            );
        }
    }
}
