//! Syntax-only lint rules.

mod complexity;
mod correctness;
mod style;
mod suspicious;
#[cfg(test)]
mod tests;

use crate::context::LintContext;
use jux_base::Utf8Range;
use jux_diagnostics::{Applicability, CodeFix, FileTextEdit};
use jux_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

pub(crate) const DISPATCH_KINDS: &[K] = &[
    K::AssignExpr,
    K::BinaryExpr,
    K::CallExpr,
    K::NewExpr,
    K::ReturnStmt,
    K::ThrowStmt,
    K::BreakStmt,
    K::ContinueStmt,
    K::IfStmt,
    K::ForStmt,
    K::EnhancedForStmt,
    K::WhileStmt,
    K::DoWhileStmt,
    K::CatchClause,
    K::SwitchBlock,
    K::LiteralExpr,
    K::ClassDecl,
    K::EnumDecl,
    K::RecordDecl,
    K::InterfaceDecl,
    K::AnnotationDecl,
    K::MethodDecl,
    K::ConstructorDecl,
    K::CompactConstructorDecl,
    K::ImportDecl,
    K::Modifiers,
    K::EmptyDecl,
    K::EmptyStmt,
    K::VarDeclarator,
    K::Param,
    K::FieldDecl,
    K::LocalVarDeclStmt,
];

pub(crate) fn codes_for_kind(kind: K) -> &'static [&'static str] {
    match kind {
        K::AssignExpr => &["correctness/self-assignment"],
        K::BinaryExpr => &[
            "correctness/self-comparison",
            "correctness/duplicate-branch-condition",
            "correctness/float-nan-comparison",
            "correctness/string-literal-equality",
            "correctness/division-by-zero-literal",
            "correctness/impossible-shift-amount",
            "style/redundant-boolean-literal",
        ],
        K::CallExpr => &["correctness/self-comparison", "restriction/no-system-print"],
        K::NewExpr => &[
            "correctness/instantiating-boxed-primitive",
            "suspicious/double-brace-initialization",
            "style/explicit-diamond-type-args",
        ],
        K::ReturnStmt => &["correctness/return-in-finally"],
        K::ThrowStmt => &["correctness/throw-in-finally"],
        K::BreakStmt | K::ContinueStmt => &["correctness/jump-in-finally"],
        K::IfStmt => &[
            "correctness/duplicate-branch-condition",
            "suspicious/missing-control-braces",
            "suspicious/empty-control-body",
            "suspicious/assignment-in-condition",
            "style/redundant-boolean-literal",
        ],
        K::ForStmt | K::EnhancedForStmt | K::WhileStmt | K::DoWhileStmt => &[
            "suspicious/missing-control-braces",
            "suspicious/empty-control-body",
            "suspicious/assignment-in-condition",
        ],
        K::CatchClause => &["suspicious/empty-catch-block"],
        K::SwitchBlock => &[
            "suspicious/switch-fallthrough",
            "suspicious/missing-switch-default",
            "suspicious/default-not-last",
        ],
        K::LiteralExpr => &[
            "suspicious/confusing-octal-literal",
            "suspicious/lowercase-long-suffix",
        ],
        K::ClassDecl | K::EnumDecl | K::RecordDecl => &[
            "suspicious/equals-without-hashcode",
            "style/type-naming-convention",
            "style/one-top-level-type",
        ],
        K::InterfaceDecl | K::AnnotationDecl => {
            &["style/type-naming-convention", "style/one-top-level-type"]
        }
        K::MethodDecl => &[
            "suspicious/finalize-declaration",
            "style/member-and-local-naming-convention",
            "complexity/cyclomatic-complexity",
            "complexity/too-many-parameters",
            "complexity/deep-nesting",
            "complexity/method-too-long",
        ],
        K::ConstructorDecl | K::CompactConstructorDecl => &[
            "complexity/cyclomatic-complexity",
            "complexity/too-many-parameters",
            "complexity/deep-nesting",
            "complexity/method-too-long",
        ],
        K::ImportDecl => &[
            "style/duplicate-import",
            "style/java-lang-import",
            "style/same-package-import",
            "restriction/avoid-star-import",
        ],
        K::Modifiers => &["style/redundant-modifier", "style/modifier-order"],
        K::EmptyDecl | K::EmptyStmt => &["style/unnecessary-semicolon"],
        K::VarDeclarator | K::Param => &[
            "style/c-style-array-declarator",
            "style/member-and-local-naming-convention",
        ],
        K::FieldDecl | K::LocalVarDeclStmt => &["style/multiple-variable-declarations"],
        _ => &[],
    }
}

pub(crate) fn check(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    match node.kind() {
        K::AssignExpr | K::ThrowStmt | K::BreakStmt | K::ContinueStmt => {
            correctness::check(node, ctx);
        }
        K::BinaryExpr | K::CallExpr | K::NewExpr => {
            correctness::check(node, ctx);
            style::check(node, ctx);
            if node.kind() == K::NewExpr {
                suspicious::check(node, ctx);
            }
        }
        K::ReturnStmt => correctness::check(node, ctx),
        K::IfStmt => {
            correctness::check(node, ctx);
            suspicious::check(node, ctx);
            style::check(node, ctx);
        }
        K::CatchClause
        | K::SwitchBlock
        | K::ForStmt
        | K::EnhancedForStmt
        | K::WhileStmt
        | K::DoWhileStmt
        | K::LiteralExpr => suspicious::check(node, ctx),
        K::MethodDecl => {
            suspicious::check(node, ctx);
            style::check(node, ctx);
            complexity::check(node, ctx);
        }
        K::ConstructorDecl | K::CompactConstructorDecl => complexity::check(node, ctx),
        K::ClassDecl | K::EnumDecl | K::RecordDecl => {
            suspicious::check(node, ctx);
            style::check(node, ctx);
        }
        K::ImportDecl
        | K::Modifiers
        | K::EmptyDecl
        | K::EmptyStmt
        | K::VarDeclarator
        | K::Param
        | K::FieldDecl
        | K::LocalVarDeclStmt
        | K::InterfaceDecl
        | K::AnnotationDecl => style::check(node, ctx),
        _ => {}
    }
}

fn text<'a>(node: &SyntaxNode, source: &'a str) -> &'a str {
    let range = node.text_range();
    &source[range.start().as_usize()..range.end().as_usize()]
}

fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
}

fn child(node: &SyntaxNode, kind: K) -> Option<SyntaxNode> {
    node.children().find(|n| n.kind() == kind)
}

fn has_comment(node: &SyntaxNode) -> bool {
    let range = node.text_range();
    tokens(node).any(|t| {
        t.leading_trivia()
            .into_iter()
            .chain(t.trailing_trivia())
            .any(|tr| {
                tr.kind().is_comment()
                    && range.start() <= tr.range().start()
                    && tr.range().end() <= range.end()
            })
    })
}

fn fix(
    ctx: &LintContext<'_>,
    range: Utf8Range,
    replacement: impl Into<String>,
    title: &str,
    applicability: Applicability,
) -> CodeFix {
    CodeFix::new(
        title,
        applicability,
        vec![FileTextEdit::replace(ctx.file_id, range, replacement)],
    )
}

fn simple_reference(node: &SyntaxNode) -> bool {
    node.kind() == K::NameExpr
        || (node.kind() == K::FieldAccessExpr
            && node
                .children()
                .next()
                .is_some_and(|n| n.kind() == K::ThisExpr))
}

fn method_name(node: &SyntaxNode) -> Option<String> {
    let mut name = None;
    for element in node.children_with_tokens() {
        if let Some(n) = element.clone().into_node()
            && n.kind() == K::ParamList
        {
            break;
        }
        if let Some(t) = element.into_token()
            && t.kind() == K::Ident
        {
            name = Some(t.text().to_owned());
        }
    }
    name
}

fn is_type(kind: K) -> bool {
    matches!(
        kind,
        K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl | K::AnnotationDecl
    )
}
