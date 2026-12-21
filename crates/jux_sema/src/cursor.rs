//! Snapshot inspection and cursor-oriented semantic facts.

use std::path::{Path, PathBuf};

use jux_base::{FileId, Utf8Offset, Utf8Range};
use jux_classfile::platform::{PlatformBackend, PlatformCatalog, PlatformLookup};
use jux_db::{CompilationView, SourceDatabase, file_decl_shape, file_source_map};
use jux_hir::{BodyHir, BodyId, bytecode_class_data, lower_body_hir};
use jux_stub::{BodyAnchor, DeclSourceMap, FileDeclShape, TypeDeclShape};
use jux_syntax::{
    Parse, SyntaxKind, SyntaxNode,
    ast::{self, AstNode},
};
use jux_types::{BodyInferenceResult, infer_body};

use crate::{AnalysisSession, NavigationTarget};

/// A resolved occurrence and its canonical destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolResolution {
    /// Canonical declaration or binary signature.
    pub target: NavigationTarget,
    /// Identifier at the cursor.
    pub range: Utf8Range,
}

/// Semantic facts belonging to the body enclosing the cursor.
#[derive(Debug)]
pub struct BodyCursorContext<'a> {
    /// Offset of the body-relative coordinate system.
    pub base: Utf8Offset,
    /// Lowered body and its source map.
    pub hir: &'a BodyHir,
    /// Body-relative inference results.
    pub inference: &'a BodyInferenceResult,
    /// Visible local names and their inferred or declared types.
    pub locals: Vec<(String, String)>,
    /// Type expected at the cursor, when known.
    pub expected_type: Option<String>,
}

/// Physical bytes and declaration shape for a resolved binary class.
#[derive(Debug, Clone)]
pub struct BinaryClassLocation {
    /// Archive or class directory containing the binary.
    pub archive: PathBuf,
    /// Entry within the container.
    pub entry: String,
    /// Release-selected classfile or signature bytes.
    pub bytes: Vec<u8>,
    /// Decoded declaration shape.
    pub shape: TypeDeclShape,
}

impl AnalysisSession<'_> {
    /// Iterates over files present in this revision.
    pub fn files(&self) -> impl Iterator<Item = FileId> + '_ {
        self.sources.keys().copied()
    }

    /// Returns the registered path for a file in this revision.
    pub fn path(&self, file: FileId) -> &Path {
        self.sources[&file].path(&self.db)
    }

    /// Returns the compilation view of a file.
    pub fn view(&self, file: FileId) -> &CompilationView {
        self.sources[&file].view(&self.db).config(&self.db)
    }

    /// Returns the position-independent declarations of a file.
    pub fn decl_shape(&self, file: FileId) -> &FileDeclShape {
        file_decl_shape(&self.db, self.sources[&file])
    }

    /// Returns declaration positions for this revision.
    pub fn source_map(&self, file: FileId) -> &DeclSourceMap {
        file_source_map(&self.db, self.sources[&file])
    }

    /// Returns the full syntax tree, including inflated method bodies.
    pub fn parse(&self, file: FileId) -> Parse {
        jux_hir::expanded_file(&self.db, self.sources[&file]).clone()
    }

    /// Returns inferred facts for the body containing the cursor.
    pub fn body_facts(&self, file: FileId, offset: Utf8Offset) -> Option<BodyCursorContext<'_>> {
        let file = *self.sources.get(&file)?;
        let db = &self.db;
        let map = file_source_map(db, file);
        let greens = jux_db::file_body_greens(db, file);
        let (index, anchor) = map
            .body_anchors
            .iter()
            .enumerate()
            .find(|(index, anchor)| {
                anchor.base <= offset
                    && greens.get(*index).is_some_and(|green| {
                        offset.as_u32() - anchor.base.as_u32() <= green.full_len()
                    })
            })?;
        let body = BodyId::new(db, file, u32::try_from(index).ok()?);
        let hir = lower_body_hir(db, body);
        let inference = infer_body(db, body);
        let shape = file_decl_shape(db, file);
        let relative = offset.as_u32() - anchor.base.as_u32();
        let locals = Self::visible_locals(hir, inference, shape, anchor, relative);
        let expected_type = Self::expected_at(db, hir, inference, shape, anchor, relative, &locals);
        Some(BodyCursorContext {
            base: anchor.base,
            hir,
            inference,
            locals,
            expected_type,
        })
    }

    fn visible_locals(
        hir: &BodyHir,
        inference: &BodyInferenceResult,
        shape: &FileDeclShape,
        anchor: &BodyAnchor,
        relative: u32,
    ) -> Vec<(String, String)> {
        let mut locals = Vec::new();
        if let Some(method) = anchor.method.and_then(|m| {
            shape
                .types
                .get(anchor.owner as usize)?
                .methods
                .get(m as usize)
        }) {
            locals.extend(
                method
                    .params
                    .iter()
                    .map(|param| (param.name.clone(), param.ty.clone())),
            );
        }
        for node in hir.root.descendants() {
            match node.kind() {
                SyntaxKind::LocalVarDeclStmt => {
                    collect_block_declaration(&mut locals, &node, inference, relative);
                }
                SyntaxKind::ForInit => {
                    collect_for_init(&mut locals, &node, inference, relative);
                }
                SyntaxKind::EnhancedForStmt => {
                    collect_enhanced_for(&mut locals, &node, relative);
                }
                SyntaxKind::CatchParam => {
                    collect_catch_param(&mut locals, &node, relative);
                }
                SyntaxKind::LambdaParam => {
                    collect_lambda_param(&mut locals, &node, inference, relative);
                }
                _ => {}
            }
        }
        locals
    }

    fn expected_at(
        db: &jux_db::RootDatabase,
        hir: &BodyHir,
        inference: &BodyInferenceResult,
        shape: &FileDeclShape,
        anchor: &BodyAnchor,
        relative: u32,
        locals: &[(String, String)],
    ) -> Option<String> {
        let mut nodes: Vec<_> = hir
            .root
            .descendants()
            .filter(|node| {
                node.text_range().start().as_u32() <= relative
                    && relative <= node.text_range().end().as_u32()
            })
            .collect();
        nodes.reverse();
        for node in nodes {
            match node.kind() {
                SyntaxKind::ArgList => {
                    let call = node.parent()?;
                    let index = node
                        .child_tokens()
                        .filter(|token| {
                            token.kind() == SyntaxKind::Comma
                                && token.text_range().end().as_u32() <= relative
                        })
                        .count();
                    if let Some((_, method)) = inference
                        .resolved_calls
                        .iter()
                        .find(|(range, _)| *range == call.text_range())
                    {
                        let class = method.class(db);
                        let declaration = &jux_augment::augmented_class(db, class).declaration;
                        if let Some(param) = declaration
                            .methods
                            .get(method.index(db) as usize)
                            .and_then(|method| method.params.get(index))
                        {
                            return Some(param.ty.clone());
                        }
                    }
                }
                SyntaxKind::AssignExpr => {
                    if let Some(lhs) = node.children().next()
                        && lhs.text_range().end().as_u32() <= relative
                    {
                        if let Some((_, ty, _)) = inference
                            .expr_types
                            .iter()
                            .find(|(range, _, _)| *range == lhs.text_range())
                        {
                            return Some(ty.clone());
                        }
                        let name = lhs.to_full_string();
                        if let Some((_, ty)) =
                            locals.iter().rev().find(|(local, _)| local == name.trim())
                        {
                            return Some(ty.clone());
                        }
                    }
                }
                SyntaxKind::VarDeclarator => {
                    if let Some(parent) = node.parent()
                        && parent.kind() == SyntaxKind::LocalVarDeclStmt
                        && node.child_tokens().any(|token| {
                            token.kind() == SyntaxKind::Eq
                                && token.text_range().end().as_u32() <= relative
                        })
                        && let Some(ty) = parent.children().find(|child| {
                            matches!(
                                child.kind(),
                                SyntaxKind::PrimitiveType
                                    | SyntaxKind::ClassType
                                    | SyntaxKind::ArrayType
                            )
                        })
                    {
                        return Some(ty.to_full_string().trim().to_owned());
                    }
                }
                SyntaxKind::ReturnStmt => {
                    let ty = &shape
                        .types
                        .get(anchor.owner as usize)?
                        .methods
                        .get(anchor.method? as usize)?
                        .return_type;
                    if !ty.is_empty() && ty != "void" {
                        return Some(ty.clone());
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Resolves an identifier to its semantic destination.
    pub fn symbol_at(&self, file: FileId, offset: Utf8Offset) -> Option<SymbolResolution> {
        let parse = self.parse(file);
        let token = parse
            .syntax()
            .descendants_with_tokens()
            .filter_map(jux_syntax::SyntaxElement::into_token)
            .find(|token| {
                token.kind() == SyntaxKind::Ident && token.text_range().contains(offset)
            })?;
        let range = token.text_range();
        let parent = token.parent();
        if matches!(
            parent.kind(),
            SyntaxKind::Param | SyntaxKind::LambdaParam | SyntaxKind::CatchParam
        ) || (parent.kind() == SyntaxKind::NameExpr
            && !parent.parent().is_some_and(|node| {
                node.kind() == SyntaxKind::CallExpr
                    && node.children().next().is_some_and(|first| first == parent)
            })
            && self
                .body_facts(file, offset)
                .is_some_and(|facts| facts.locals.iter().any(|(name, _)| name == token.text())))
        {
            return None;
        }
        let map = self.source_map(file);
        let target = map
            .type_spans
            .iter()
            .chain(map.field_spans.iter().flatten())
            .chain(map.enum_constant_spans.iter().flatten())
            .chain(map.type_param_spans.iter().flatten())
            .chain(map.method_type_param_spans.iter().flatten().flatten())
            .chain(map.method_spans.iter().flatten())
            .chain(map.component_spans.iter().flatten())
            .find(|span| span.name_range == range)
            .map(|span| NavigationTarget::Source {
                file,
                range: span.name_range,
            })
            .or_else(|| self.inferred_target(file, &token))
            .or_else(|| self.type_parameter_target(file, &token))
            .or_else(|| self.annotation_target(file, &token))
            .or_else(|| {
                if parent.kind() == SyntaxKind::ClassTypeSegment
                    || self.body_facts(file, offset).is_none()
                {
                    self.goto_definition(file, offset).into_iter().next()
                } else {
                    None
                }
            })?;
        Some(SymbolResolution { target, range })
    }

    /// Loads just the cached declaration without reading the underlying entry again.
    pub fn binary_shape(&self, file: FileId, fqn: &str) -> Option<std::sync::Arc<TypeDeclShape>> {
        if fqn
            .split('.')
            .any(|part| part.is_empty() || part.contains(['/', '\\', ':']))
        {
            return None;
        }
        bytecode_class_data(&self.db, self.sources.get(&file)?.view(&self.db), fqn)
    }

    /// Finds the physical release-selected binary backing a resolved class.
    pub fn resolve_binary_class(&self, file: FileId, fqn: &str) -> Option<BinaryClassLocation> {
        let db = &self.db;
        let view = self.sources.get(&file)?.view(db);
        let shape = self.binary_shape(file, fqn)?.as_ref().clone();
        let config = view.config(db);
        let internal = fqn.replace('.', "/");
        let from_path = |path: &PathBuf| -> Option<(PathBuf, String, Vec<u8>)> {
            if path.is_dir() {
                let entry = format!("{internal}.class");
                if let Ok(bytes) = std::fs::read(path.join(&entry)) {
                    db.record_class_load(bytes.len());
                    return Some((path.clone(), entry, bytes));
                }
            } else if let Ok(jar) = db.archive_cache().jar(path) {
                let selection = jar.select(&internal, config.release);
                if let Some(index) = selection.entry
                    && let Ok(bytes) = jar.read_entry(index)
                {
                    let entry = selection.version.map_or_else(
                        || format!("{internal}.class"),
                        |version| format!("META-INF/versions/{version}/{internal}.class"),
                    );
                    db.record_class_load(bytes.len());
                    return Some((path.clone(), entry, bytes.into_owned()));
                }
            }
            None
        };
        if let Some((archive, entry, bytes)) = config.upgrade_modulepath.iter().find_map(from_path)
        {
            return Some(BinaryClassLocation {
                archive,
                entry,
                bytes,
                shape,
            });
        }
        let platform = (|| {
            let home = config.jdk_home.as_ref()?;
            let catalog =
                PlatformCatalog::new(home, config.host_release?.feature(), db.archive_cache())
                    .ok()?;
            let extra: Vec<_> = config
                .extra_add_modules
                .iter()
                .map(String::as_str)
                .collect();
            let class = match catalog.lookup_class(config.mode, &internal, &extra).ok()? {
                PlatformLookup::Found(class) => class,
                PlatformLookup::Missing(_)
                    if jux_classfile::platform::is_jdk_or_sun_package(&internal) =>
                {
                    catalog
                        .lookup_class_unrestricted(config.mode, &internal)
                        .ok()??
                }
                PlatformLookup::Missing(_) => return None,
            };
            let archive = match class.backend {
                PlatformBackend::CtSym => home.join("lib/ct.sym"),
                PlatformBackend::Jimage => home.join("lib/modules"),
            };
            let entry = format!("{}/{internal}.class", class.module);
            db.record_class_load(class.bytes.len());
            Some((archive, entry, class.bytes.into_owned()))
        })();
        let (archive, entry, bytes) = platform.or_else(|| {
            config
                .modulepath
                .iter()
                .chain(&config.classpath)
                .find_map(from_path)
        })?;
        Some(BinaryClassLocation {
            archive,
            entry,
            bytes,
            shape,
        })
    }
}

fn is_local_type_node(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::PrimitiveType
            | SyntaxKind::ClassType
            | SyntaxKind::ArrayType
            | SyntaxKind::VarType
    )
}

fn declaration_type(node: &SyntaxNode) -> Option<String> {
    node.children()
        .find(|child| is_local_type_node(child.kind()))
        .map(|child| child.to_full_string().trim().to_owned())
}

fn scope_owner(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors().skip(1).find(|ancestor| {
        matches!(
            ancestor.kind(),
            SyntaxKind::Block
                | SyntaxKind::ForStmt
                | SyntaxKind::EnhancedForStmt
                | SyntaxKind::CatchClause
                | SyntaxKind::LambdaExpr
                | SyntaxKind::MethodDecl
                | SyntaxKind::ConstructorDecl
                | SyntaxKind::ClassBody
        )
    })
}

fn push_local(locals: &mut Vec<(String, String)>, name: &str, ty: String) {
    locals.retain(|(existing, _)| existing != name);
    locals.push((name.to_string(), ty));
}

fn collect_declarators(
    locals: &mut Vec<(String, String)>,
    node: &SyntaxNode,
    ty: &str,
    inference: &BodyInferenceResult,
    relative: u32,
) {
    for decl in node.children().filter(|child| {
        child.kind() == SyntaxKind::VarDeclarator && child.text_range().start().as_u32() < relative
    }) {
        let Some(name) = decl
            .child_tokens()
            .find(|token| token.kind() == SyntaxKind::Ident)
        else {
            continue;
        };
        let inferred = if ty == "var" {
            decl.children()
                .find(|child| ast::Expr::can_cast(child.kind()))
                .and_then(|initializer| {
                    inference
                        .expr_types
                        .iter()
                        .rev()
                        .find(|(range, _, _)| *range == initializer.text_range())
                        .map(|(_, ty, _)| ty.clone())
                })
                .unwrap_or_else(|| ty.to_owned())
        } else {
            ty.to_owned()
        };
        push_local(locals, name.text(), inferred);
    }
}

fn collect_block_declaration(
    locals: &mut Vec<(String, String)>,
    node: &SyntaxNode,
    inference: &BodyInferenceResult,
    relative: u32,
) {
    let Some(owner) = scope_owner(node) else {
        return;
    };
    if node.text_range().start().as_u32() >= relative
        || relative > owner.text_range().end().as_u32()
    {
        return;
    }
    let ty = declaration_type(node).unwrap_or_default();
    collect_declarators(locals, node, &ty, inference, relative);
}

fn collect_for_init(
    locals: &mut Vec<(String, String)>,
    node: &SyntaxNode,
    inference: &BodyInferenceResult,
    relative: u32,
) {
    let Some(owner) = scope_owner(node) else {
        return;
    };
    if relative > owner.text_range().end().as_u32()
        || !node
            .children()
            .any(|child| child.kind() == SyntaxKind::VarDeclarator)
    {
        return;
    }
    let ty = declaration_type(node).unwrap_or_default();
    collect_declarators(locals, node, &ty, inference, relative);
}

fn collect_enhanced_for(locals: &mut Vec<(String, String)>, node: &SyntaxNode, relative: u32) {
    let Some(ty) = declaration_type(node) else {
        return;
    };
    let Some(name) = node
        .child_tokens()
        .find(|token| token.kind() == SyntaxKind::Ident)
    else {
        return;
    };
    if name.text_range().start().as_u32() < relative && relative <= node.text_range().end().as_u32()
    {
        push_local(locals, name.text(), ty);
    }
}

fn collect_catch_param(locals: &mut Vec<(String, String)>, node: &SyntaxNode, relative: u32) {
    let Some(clause) = node
        .parent()
        .filter(|parent| parent.kind() == SyntaxKind::CatchClause)
    else {
        return;
    };
    let Some(body) = clause
        .children()
        .find(|child| child.kind() == SyntaxKind::Block)
    else {
        return;
    };
    let Some(ty) = node
        .children()
        .find(|child| matches!(child.kind(), SyntaxKind::ClassType | SyntaxKind::UnionType))
        .map(|child| child.to_full_string().trim().to_owned())
    else {
        return;
    };
    let Some(name) = node
        .child_tokens()
        .filter(|token| token.kind() == SyntaxKind::Ident)
        .last()
    else {
        return;
    };
    if name.text_range().start().as_u32() < relative
        && relative >= body.text_range().start().as_u32()
        && relative <= body.text_range().end().as_u32()
    {
        push_local(locals, name.text(), ty);
    }
}

fn collect_lambda_param(
    locals: &mut Vec<(String, String)>,
    node: &SyntaxNode,
    inference: &BodyInferenceResult,
    relative: u32,
) {
    let Some(lambda) = node
        .ancestors()
        .find(|ancestor| ancestor.kind() == SyntaxKind::LambdaExpr)
    else {
        return;
    };
    let Some(name) = node
        .child_tokens()
        .filter(|token| token.kind() == SyntaxKind::Ident)
        .last()
    else {
        return;
    };
    if name.text_range().start().as_u32() >= relative
        || relative > lambda.text_range().end().as_u32()
    {
        return;
    }
    let explicit = node
        .children()
        .find(|child| is_local_type_node(child.kind()))
        .map(|child| child.to_full_string().trim().to_owned());
    let ty = match explicit {
        Some(ty) if ty != "var" => Some(ty),
        _ => inference
            .expr_types
            .iter()
            .rev()
            .find(|(range, _, _)| *range == node.text_range())
            .map(|(_, ty, _)| ty.clone())
            .filter(|ty| !ty.is_empty()),
    };
    if let Some(ty) = ty {
        push_local(locals, name.text(), ty);
    }
}
