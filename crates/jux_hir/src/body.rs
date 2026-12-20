//! Chameleon inflation and block-local source maps.

use crate::BodyId;
use jux_base::{Arena, Idx};
use jux_db::{
    QueryEventKind, SourceDatabase, SourceFile, body_green, file_decl_shape, file_source_map,
    parse_skeleton,
};
use jux_syntax::{
    Parse, SyntaxKind, SyntaxNode, SyntaxNodePtr,
    ast::{self, AstNode},
    inflate_lazy_block,
};

macro_rules! body_map {
    ($($name:ident: $id:ident => $node:ident),+ $(,)?) => {
        $(
            #[doc = concat!("Body-local ", stringify!($node), " handle.")]
            pub type $id = Idx<$node>;
            #[doc = concat!("Syntax anchor for a ", stringify!($node), ".")]
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub struct $node(pub SyntaxNodePtr);
        )+
        /// All anchors are relative to the beginning of the body, including trivia.
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct BodySourceMap {
            $(#[doc = concat!("Source locations of ", stringify!($name), ".")]
            pub $name: Arena<$node>,)+
        }
        impl Default for BodySourceMap {
            fn default() -> Self {Self { $($name:Arena::new(),)+ }}
        }
    }
}
body_map!(expressions:ExprId=>Expr, statements:StmtId=>Stmt, patterns:PatId=>Pat, locals:LocalId=>LocalBinding, types:TypeRefId=>HirTypeRef);

/// A method, constructor, initializer or field expression with no absolute offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyHir {
    /// Inflated block or initializer expression anchored at zero.
    pub root: SyntaxNode,
    /// Declaring type ordinal.
    pub owner: u32,
    /// Method ordinal, absent for fields and initializer blocks.
    pub method: Option<u32>,
    /// Body-local identifiers in preorder.
    pub source_map: BodySourceMap,
    expanded: Option<Parse>,
}

impl BodySourceMap {
    fn lower(root: &SyntaxNode) -> Self {
        let mut map = Self::default();
        for node in root.descendants() {
            let kind = node.kind();
            let anchor = SyntaxNodePtr::new(&node);
            if ast::Expr::can_cast(kind) {
                map.expressions.alloc(Expr(anchor));
            } else if ast::Stmt::can_cast(kind) {
                map.statements.alloc(Stmt(anchor));
            } else if ast::Type::can_cast(kind) {
                map.types.alloc(HirTypeRef(anchor));
            } else if ast::Pat::can_cast(kind) {
                map.patterns.alloc(Pat(anchor));
            }
            if matches!(
                kind,
                SyntaxKind::VarDeclarator
                    | SyntaxKind::CatchParam
                    | SyntaxKind::LambdaParam
                    | SyntaxKind::TypePattern
                    | SyntaxKind::Resource
            ) {
                map.locals.alloc(LocalBinding(anchor));
            }
        }
        map
    }
}

/// Lowers one live body, without reading any file-level position data.
///
/// # Panics
/// The handle must refer to an existing body in the current snapshot.
#[salsa::tracked]
pub fn lower_body_hir(db: &dyn SourceDatabase, body: BodyId) -> BodyHir {
    db.record_query_event(QueryEventKind::LowerBody);
    let file = body.file(db);
    let index = body.index(db);
    let green = body_green(db, file, index)
        .as_ref()
        .expect("body exists in this revision");
    let raw = SyntaxNode::new_root(green.clone());
    let expanded = (raw.kind() == SyntaxKind::LazyBlock).then(|| inflate_lazy_block(&raw));
    let root = expanded.as_ref().map_or(raw, Parse::syntax);
    let shape = file_decl_shape(db, file);
    let owner = shape.body_owners[index as usize];
    let method = shape.types[owner as usize]
        .methods
        .iter()
        .position(|method| method.body == Some(index))
        .and_then(|i| u32::try_from(i).ok());
    let source_map = BodySourceMap::lower(&root);
    BodyHir {
        root,
        owner,
        method,
        source_map,
        expanded,
    }
}

/// Assembles a full lint tree from memoized bodies. Only malformed, unowned
/// blocks need inflation outside the body table.
#[salsa::tracked]
pub fn expanded_file(db: &dyn SourceDatabase, file: SourceFile) -> Parse {
    let _span = jux_base::trace::span("salsa_query", "expanded_file");
    let anchors = &file_source_map(db, file).body_anchors;
    let by_offset: rustc_hash::FxHashMap<_, _> = anchors
        .iter()
        .enumerate()
        .map(|(i, a)| (a.base, i))
        .collect();
    parse_skeleton(db, file).expand_blocks(|node| {
        by_offset
            .get(&node.full_range().start())
            .and_then(|i| u32::try_from(*i).ok())
            .and_then(|i| {
                lower_body_hir(db, BodyId::new(db, file, i))
                    .expanded
                    .clone()
            })
            .unwrap_or_else(|| inflate_lazy_block(node))
    })
}
