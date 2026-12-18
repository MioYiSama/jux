//! Typed anchors and lossless inflation of malformed bodies.

use jux_syntax::ast::{AstNode, CallExpr, Expr};
use jux_syntax::{AstPtr, ParseMode, SyntaxKind, inflate_lazy_block, parse};

#[test]
fn typed_expression_pointers_resolve_in_the_original_tree() {
    let parse = parse("class A { void m() { foo(); } }", ParseMode::Full);
    let root = parse.syntax();
    let call = root
        .descendants()
        .find_map(CallExpr::cast)
        .expect("call expression");
    let ptr = AstPtr::new(&call);
    assert_eq!(ptr.to_node(&root), Some(call.clone()));
    assert!(Expr::cast(call.syntax().clone()).is_some());
}

#[test]
fn expanding_lazy_blocks_preserves_text_and_reports_local_errors() {
    let source = "class A { void a() { int x = ; } void b() { foo(); } }";
    let skeleton = parse(source, ParseMode::Chameleon);
    let expanded = skeleton.expand_blocks(inflate_lazy_block);
    assert_eq!(expanded.syntax().to_full_string(), source);
    assert!(
        expanded
            .syntax()
            .descendants()
            .all(|node| node.kind() != SyntaxKind::LazyBlock)
    );
    assert_ne!(expanded.errors(), []);
    let block_start = source.find("{ int x").expect("first block");
    assert!(
        expanded
            .errors()
            .iter()
            .all(|error| error.range.start().as_usize() >= block_start)
    );
}
