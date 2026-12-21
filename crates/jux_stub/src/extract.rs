use crate::{
    BodyAnchor, CompilationUnitKind, DeclSourceMap, DeclSpan, FieldDeclShape, FileDeclShape,
    ImportDeclShape, MethodDeclShape, ParamShape, TypeDeclShape, TypeKind,
};
use jux_base::Utf8Range;
use jux_syntax::{GreenNode, SyntaxKind as K, SyntaxNode, SyntaxToken};

fn text(n: &SyntaxNode) -> String {
    text_without_annotations(n, false)
}

fn text_without_annotations(n: &SyntaxNode, omit_annotations: bool) -> String {
    let mut result = String::new();
    for token in n
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .filter(|token| {
            !omit_annotations
                || !token
                    .parent()
                    .ancestors()
                    .any(|node| node.kind() == K::Annotation)
        })
    {
        let value = token.text();
        if result
            .chars()
            .last()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
            && value
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
        {
            result.push(' ');
        }
        result.push_str(value);
    }
    result
}
fn child(n: &SyntaxNode, k: K) -> Option<SyntaxNode> {
    n.children().find(|c| c.kind() == k)
}
fn name(n: &SyntaxNode) -> Option<SyntaxToken> {
    n.child_tokens().find(|t| t.kind() == K::Ident)
}
fn type_node(n: &SyntaxNode) -> Option<SyntaxNode> {
    n.children().find(|c| {
        matches!(
            c.kind(),
            K::PrimitiveType | K::ClassType | K::ArrayType | K::VarType
        )
    })
}
fn modifiers(n: &SyntaxNode) -> (String, Vec<String>) {
    child(n, K::Modifiers).map_or_else(Default::default, |m| {
        let flags = m
            .child_tokens()
            .map(|t| t.text().to_owned())
            .collect::<Vec<_>>()
            .join(" ");
        let anns = m
            .children()
            .filter(|c| c.kind() == K::Annotation)
            .map(|c| text(&c))
            .collect();
        (flags, anns)
    })
}
/// Returns the documentation comment immediately preceding `n`, if any.
fn javadoc_range(n: &SyntaxNode) -> Option<Utf8Range> {
    let trivia = n.first_token()?.leading_trivia();
    let mut newlines = 0u8;
    let mut cursor = trivia.len();
    let doc = loop {
        cursor = cursor.checked_sub(1)?;
        match trivia[cursor].kind() {
            K::Whitespace => {}
            K::Newline => {
                newlines += 1;
                if newlines > 1 {
                    return None;
                }
            }
            K::DocComment | K::MarkdownDocComment => break cursor,
            _ => return None,
        }
    };
    if trivia[doc].kind() == K::DocComment {
        return Some(trivia[doc].range());
    }
    let mut start = trivia[doc].range().start();
    let end = trivia[doc].range().end();
    let mut line = doc;
    loop {
        let mut cursor = line;
        while cursor > 0 && trivia[cursor - 1].kind() == K::Whitespace {
            cursor -= 1;
        }
        if cursor == 0 || trivia[cursor - 1].kind() != K::Newline {
            break;
        }
        cursor -= 1;
        if cursor == 0 || trivia[cursor - 1].kind() != K::MarkdownDocComment {
            break;
        }
        cursor -= 1;
        line = cursor;
        start = trivia[line].range().start();
    }
    Some(Utf8Range::new(start, end))
}
fn span(n: &SyntaxNode, token: Option<SyntaxToken>) -> DeclSpan {
    let javadoc_range = javadoc_range(n);
    DeclSpan {
        name_range: token.map_or(n.text_range(), |t| t.text_range()),
        full_range: n.full_range(),
        declaration_range: n.text_range(),
        javadoc_range,
    }
}
fn list(n: &SyntaxNode, kind: K, item: K) -> Vec<String> {
    child(n, kind).map_or_else(Vec::new, |c| {
        c.children()
            .filter(|x| x.kind() == item)
            .map(|x| text(&x))
            .collect()
    })
}
fn param(n: &SyntaxNode) -> ParamShape {
    let (_, mut annotations) = modifiers(n);
    annotations.extend(
        n.children()
            .filter(|c| c.kind() == K::Annotation)
            .map(|c| text(&c)),
    );
    let mut ty = type_node(n).map_or_else(String::new, |x| text(&x));
    for dim in n.children().filter(|c| c.kind() == K::ArrayDim) {
        ty.push_str(&text(&dim));
    }
    ParamShape {
        name: name(n).map_or_else(String::new, |t| t.text().to_owned()),
        ty,
        annotations,
        varargs: n.child_tokens().any(|t| t.kind() == K::DotDotDot),
    }
}
fn is_type(k: K) -> bool {
    matches!(
        k,
        K::ClassDecl | K::InterfaceDecl | K::AnnotationDecl | K::EnumDecl | K::RecordDecl
    )
}
fn idx(n: usize) -> u32 {
    u32::try_from(n).expect("source file has more than u32::MAX declarations")
}
struct Extraction {
    shape: FileDeclShape,
    map: DeclSourceMap,
    greens: Vec<GreenNode>,
}
impl Extraction {
    fn body(&mut self, n: &SyntaxNode, owner: u32, method: Option<u32>, field: Option<u32>) -> u32 {
        let i = idx(self.greens.len());
        self.shape.body_owners.push(owner);
        self.map.body_anchors.push(BodyAnchor {
            base: n.full_range().start(),
            owner,
            method,
            field,
        });
        self.greens.push(n.green().clone());
        i
    }
    fn add_type(&mut self, n: &SyntaxNode, parent: Option<u32>) {
        let i = idx(self.shape.types.len());
        if parent.is_none() {
            self.shape.top_level_types.push(i);
        }
        let (mods, annotations) = modifiers(n);
        let t = TypeDeclShape {
            name: name(n).map_or_else(String::new, |t| t.text().to_owned()),
            modifiers: mods,
            annotations,
            kind: match n.kind() {
                K::RecordDecl => TypeKind::Record,
                K::EnumDecl => TypeKind::Enum,
                K::InterfaceDecl => TypeKind::Interface,
                K::AnnotationDecl => TypeKind::Annotation,
                K::CompactCompilationUnit => TypeKind::Compact,
                _ => TypeKind::Class,
            },
            parent,
            extends: list(n, K::ExtendsClause, K::ClassType),
            implements: list(n, K::ImplementsClause, K::ClassType),
            permits: list(n, K::PermitsClause, K::ClassType),
            type_params: list(n, K::TypeParamList, K::TypeParam),
            ..Default::default()
        };
        self.shape.types.push(t);
        self.map.type_spans.push(span(n, name(n)));
        self.map.field_spans.push(Vec::new());
        self.map.method_spans.push(Vec::new());
        self.map.component_spans.push(Vec::new());
        self.map.enum_constant_spans.push(Vec::new());
        self.map.type_param_spans.push(Vec::new());
        self.map.method_type_param_spans.push(Vec::new());
        if let Some(list) = child(n, K::TypeParamList) {
            for parameter in list.children().filter(|x| x.kind() == K::TypeParam) {
                self.map.type_param_spans[i as usize].push(span(&parameter, name(&parameter)));
            }
        }
        if let Some(header) = child(n, K::RecordHeader) {
            for c in header.children().filter(|x| x.kind() == K::RecordComponent) {
                let p = param(&c);
                self.map.component_spans[i as usize].push(span(&c, name(&c)));
                self.shape.types[i as usize]
                    .components
                    .push(FieldDeclShape {
                        name: p.name,
                        ty: if p.varargs {
                            format!("{}[]", p.ty)
                        } else {
                            p.ty
                        },
                        modifiers: if p.varargs {
                            "varargs".into()
                        } else {
                            String::new()
                        },
                        annotations: p.annotations,
                        ..Default::default()
                    });
            }
        }
        let body = if n.kind() == K::CompactCompilationUnit {
            Some(n.clone())
        } else {
            n.children()
                .find(|x| matches!(x.kind(), K::ClassBody | K::EnumBody | K::AnnotationBody))
        };
        if let Some(body) = body {
            for member in body.children() {
                match member.kind() {
                    K::EnumConstant => {
                        if let Some(t) = name(&member) {
                            self.shape.types[i as usize]
                                .enum_constants
                                .push(t.text().to_owned());
                            self.map.enum_constant_spans[i as usize].push(span(&member, Some(t)));
                        }
                    }
                    K::FieldDecl => self.fields(&member, i),
                    K::MethodDecl
                    | K::ConstructorDecl
                    | K::CompactConstructorDecl
                    | K::AnnotationElemDecl => self.method(&member, i),
                    K::InitializerBlock => {
                        if let Some(b) = member
                            .children()
                            .find(|x| matches!(x.kind(), K::Block | K::LazyBlock))
                        {
                            self.body(&b, i, None, None);
                        }
                    }
                    k if is_type(k) => self.add_type(&member, Some(i)),
                    _ => {}
                }
            }
        }
    }
    fn fields(&mut self, n: &SyntaxNode, owner: u32) {
        let (modifiers, annotations) = modifiers(n);
        let ty = type_node(n).map_or_else(String::new, |x| text(&x));
        let mut decls: Vec<_> = n
            .children()
            .filter(|x| x.kind() == K::VarDeclarator)
            .collect();
        // Annotation constant fields have their first name directly on the declaration.
        if name(n).is_some() {
            decls.insert(0, n.clone());
        }
        for d in decls {
            let field = idx(self.shape.types[owner as usize].fields.len());
            let init = d.children().find(|c| {
                !matches!(
                    c.kind(),
                    K::ArrayDim
                        | K::Modifiers
                        | K::PrimitiveType
                        | K::ClassType
                        | K::ArrayType
                        | K::VarDeclarator
                )
            });
            let constant = init
                .as_ref()
                .filter(|x| x.kind() == K::LiteralExpr)
                .map(text);
            let body = init
                .as_ref()
                .map(|x| self.body(x, owner, None, Some(field)));
            let mut field_ty = ty.clone();
            for dim in d.children().filter(|x| x.kind() == K::ArrayDim) {
                field_ty.push_str(&text(&dim));
            }
            self.shape.types[owner as usize]
                .fields
                .push(FieldDeclShape {
                    name: name(&d).map_or_else(String::new, |t| t.text().to_owned()),
                    ty: field_ty,
                    modifiers: modifiers.clone(),
                    annotations: annotations.clone(),
                    body,
                    constant,
                    ..Default::default()
                });
            self.map.field_spans[owner as usize].push(span(n, name(&d)));
        }
    }
    fn method(&mut self, n: &SyntaxNode, owner: u32) {
        let method = idx(self.shape.types[owner as usize].methods.len());
        let (modifiers, annotations) = modifiers(n);
        let body = n
            .children()
            .find(|x| matches!(x.kind(), K::Block | K::LazyBlock))
            .map(|b| self.body(&b, owner, Some(method), None));
        let params = child(n, K::ParamList);
        let mut return_type = type_node(n).map_or_else(String::new, |x| text(&x));
        for d in n.children().filter(|x| x.kind() == K::ArrayDim) {
            return_type.push_str(&text(&d));
        }
        let m = MethodDeclShape {
            name: name(n).map_or_else(String::new, |t| t.text().to_owned()),
            return_type,
            params: if n.kind() == K::CompactConstructorDecl {
                n.ancestors()
                    .find(|ancestor| ancestor.kind() == K::RecordDecl)
                    .and_then(|record| child(&record, K::RecordHeader))
                    .map_or_else(Vec::new, |header| {
                        header
                            .children()
                            .filter(|component| component.kind() == K::RecordComponent)
                            .map(|component| param(&component))
                            .collect()
                    })
            } else {
                params.as_ref().map_or_else(Vec::new, |p| {
                    p.children()
                        .filter(|x| x.kind() == K::Param)
                        .map(|x| param(&x))
                        .collect()
                })
            },
            receiver: params
                .and_then(|p| child(&p, K::ReceiverParam))
                .map(|p| param(&p)),
            modifiers,
            annotations,
            type_params: list(n, K::TypeParamList, K::TypeParam),
            throws: child(n, K::ThrowsClause).map_or_else(Vec::new, |clause| {
                clause
                    .children()
                    .filter(|node| node.kind() == K::ClassType)
                    .map(|node| text_without_annotations(&node, true))
                    .collect()
            }),
            body,
            constructor: matches!(n.kind(), K::ConstructorDecl | K::CompactConstructorDecl),
            default_value: child(n, K::DefaultValue).map(|x| text(&x)),
            ..Default::default()
        };
        self.shape.types[owner as usize].methods.push(m);
        self.map.method_spans[owner as usize].push(span(n, name(n)));
        let mut parameter_spans = Vec::new();
        if let Some(list) = child(n, K::TypeParamList) {
            for parameter in list.children().filter(|x| x.kind() == K::TypeParam) {
                parameter_spans.push(span(&parameter, name(&parameter)));
            }
        }
        self.map.method_type_param_spans[owner as usize].push(parameter_spans);
    }
}
/// Extracts a position-independent declaration shape and corresponding body nodes.
///
/// Body nodes and anchors have identical ordering and start at the full node range.
pub fn extract(root: &SyntaxNode, source: &str) -> (FileDeclShape, DeclSourceMap, Vec<GreenNode>) {
    let _span =
        jux_base::trace::span_with_arg("stub", "extract", || format!("bytes={}", source.len()));
    let mut e = Extraction {
        shape: FileDeclShape::default(),
        map: DeclSourceMap {
            line_index: jux_base::LineIndex::new(source),
            ..DeclSourceMap::default()
        },
        greens: Vec::new(),
    };
    e.shape.kind = match root.kind() {
        K::CompactCompilationUnit => CompilationUnitKind::Compact,
        K::ModuleCompilationUnit => CompilationUnitKind::Module,
        _ => CompilationUnitKind::Ordinary,
    };
    for n in root.children() {
        match n.kind() {
            K::PackageDecl => e.shape.package = child(&n, K::QualifiedName).map(|x| text(&x)),
            K::ModuleDecl => e.shape.module = Some(text(&n)),
            K::ImportDecl => {
                e.shape.imports.push(ImportDeclShape {
                    path: child(&n, K::QualifiedName).map_or_else(String::new, |x| text(&x)),
                    is_static: n.child_tokens().any(|t| t.kind() == K::StaticKw),
                    is_module: n.child_tokens().any(|t| t.kind() == K::ModuleKw),
                    wildcard: n.child_tokens().any(|t| t.kind() == K::Star),
                });
                e.map.import_spans.push(span(&n, None));
            }
            k if is_type(k) && root.kind() != K::CompactCompilationUnit => e.add_type(&n, None),
            _ => {}
        }
    }
    if root.kind() == K::CompactCompilationUnit {
        e.add_type(root, None);
    }
    e.shape.has_syntax_errors = root.descendants().any(|n| {
        n.kind() == K::Error
            && !n
                .ancestors()
                .any(|a| matches!(a.kind(), K::Block | K::LazyBlock))
    });
    (e.shape, e.map, e.greens)
}
