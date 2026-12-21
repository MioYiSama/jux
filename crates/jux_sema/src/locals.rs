//! Lexical local bindings shared by editor reference queries and lint checks.

use std::cmp::Reverse;

use jux_base::{FileId, Utf8Offset, Utf8Range};
use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};
use rustc_hash::FxHashMap;

use crate::AnalysisSession;

/// A local variable or parameter binding within a lexical scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    /// Bound identifier name.
    pub name: String,
    /// Exact range of the declaring identifier.
    pub declaration: Utf8Range,
    /// Range of the lexical scope that encloses the binding.
    pub scope: Utf8Range,
    /// First position at which the binding is visible.
    pub visible_from: Utf8Offset,
    parameter: bool,
}

/// Collects local variables and parameters declared under `root`.
///
/// Only ordinary local declarations (block variables, `for` initializers, and
/// enhanced-for variables) and parameters are included. Fields, resources,
/// pattern variables, and unnamed placeholders are excluded.
#[must_use]
pub fn local_declarations(root: &SyntaxNode) -> Vec<Local> {
    let mut locals = Vec::new();
    for node in root.descendants() {
        match node.kind() {
            SyntaxKind::VarDeclarator => {
                if !node.parent().is_some_and(|parent| {
                    matches!(
                        parent.kind(),
                        SyntaxKind::LocalVarDeclStmt
                            | SyntaxKind::ForInit
                            | SyntaxKind::EnhancedForStmt
                    )
                }) {
                    continue;
                }
                let Some(token) = node
                    .child_tokens()
                    .find(|token| token.kind() == SyntaxKind::Ident)
                else {
                    continue;
                };
                let Some(scope) = node.ancestors().skip(1).find(|ancestor| {
                    matches!(
                        ancestor.kind(),
                        SyntaxKind::Block | SyntaxKind::ForStmt | SyntaxKind::EnhancedForStmt
                    )
                }) else {
                    continue;
                };
                let declaration = token.text_range();
                locals.push(Local {
                    name: token.text().to_owned(),
                    declaration,
                    scope: scope.text_range(),
                    visible_from: declaration.start(),
                    parameter: false,
                });
            }
            SyntaxKind::EnhancedForStmt => {
                let Some(token) = node
                    .child_tokens()
                    .find(|token| token.kind() == SyntaxKind::Ident)
                else {
                    continue;
                };
                let declaration = token.text_range();
                let scope = node.text_range();
                let visible_from = node
                    .children()
                    .last()
                    .map_or(scope.start(), |body| body.text_range().start());
                locals.push(Local {
                    name: token.text().to_owned(),
                    declaration,
                    scope,
                    visible_from,
                    parameter: false,
                });
            }
            SyntaxKind::Param | SyntaxKind::LambdaParam | SyntaxKind::CatchParam => {
                let Some(token) = node
                    .child_tokens()
                    .filter(|token| token.kind() == SyntaxKind::Ident)
                    .last()
                else {
                    continue;
                };
                let Some(scope) = node.ancestors().skip(1).find(|ancestor| {
                    matches!(
                        ancestor.kind(),
                        SyntaxKind::MethodDecl
                            | SyntaxKind::ConstructorDecl
                            | SyntaxKind::LambdaExpr
                            | SyntaxKind::CatchClause
                    )
                }) else {
                    continue;
                };
                let declaration = token.text_range();
                let scope_range = scope.text_range();
                locals.push(Local {
                    name: token.text().to_owned(),
                    declaration,
                    scope: scope_range,
                    visible_from: scope_range.start(),
                    parameter: true,
                });
            }
            _ => {}
        }
    }
    locals
}

fn choose_binding<'a>(
    candidates: impl Iterator<Item = (usize, &'a Local)>,
    position: Utf8Offset,
) -> Option<(usize, &'a Local)> {
    candidates
        .filter(|(_, local)| local.scope.contains(position) && local.visible_from <= position)
        .min_by_key(|(_, local)| (local.scope.len(), Reverse(local.visible_from)))
}

/// Resolves the innermost local binding named `name` visible at `position`.
#[must_use]
pub fn binding<'a>(locals: &'a [Local], name: &str, position: Utf8Offset) -> Option<&'a Local> {
    choose_binding(
        locals
            .iter()
            .enumerate()
            .filter(|(_, local)| local.name == name),
        position,
    )
    .map(|(_, local)| local)
}

fn binding_index(locals: &[Local], candidates: &[usize], position: Utf8Offset) -> Option<usize> {
    choose_binding(
        candidates.iter().map(|&index| (index, &locals[index])),
        position,
    )
    .map(|(index, _)| index)
}

/// Returns `true` when `token` names a local variable rather than a call target.
#[must_use]
pub fn is_local_use(token: &SyntaxToken) -> bool {
    let parent = token.parent();
    if parent.kind() != SyntaxKind::NameExpr {
        return false;
    }
    !parent.parent().is_some_and(|node| {
        // An unqualified call has no direct tokens between the `NameExpr` and its
        // `ArgList`. A receiver call with explicit type arguments keeps the receiver
        // as the first child but also owns direct tokens (`.`, type arguments, name).
        node.kind() == SyntaxKind::CallExpr
            && node.children().next().is_some_and(|first| first == parent)
            && node.child_tokens().next().is_none()
    })
}

fn is_read_use(token: &SyntaxToken) -> bool {
    if !is_local_use(token) {
        return false;
    }
    let mut expression = token.parent();
    loop {
        let Some(parent) = expression.parent() else {
            return true;
        };
        match parent.kind() {
            SyntaxKind::ParenExpr => expression = parent,
            SyntaxKind::AssignExpr => {
                let plain_target = parent
                    .children()
                    .next()
                    .is_some_and(|left| left == expression)
                    && parent
                        .child_tokens()
                        .any(|token| token.kind() == SyntaxKind::Eq);
                return !plain_target;
            }
            _ => return true,
        }
    }
}

fn type_body_declares_field(body: &SyntaxNode, name: &str) -> bool {
    let direct = body.children().any(|member| {
        member.kind() == SyntaxKind::FieldDecl
            && member
                .children()
                .filter(|declarator| declarator.kind() == SyntaxKind::VarDeclarator)
                .filter_map(|declarator| {
                    declarator
                        .child_tokens()
                        .find(|token| token.kind() == SyntaxKind::Ident)
                })
                .any(|token| token.text() == name)
    });
    direct
        || body.parent().is_some_and(|parent| {
            parent.kind() == SyntaxKind::RecordDecl
                && parent
                    .children()
                    .find(|child| child.kind() == SyntaxKind::RecordHeader)
                    .is_some_and(|header| {
                        header.children().any(|component| {
                            component.kind() == SyntaxKind::RecordComponent
                                && component
                                    .child_tokens()
                                    .filter(|token| token.kind() == SyntaxKind::Ident)
                                    .last()
                                    .is_some_and(|token| token.text() == name)
                        })
                    })
        })
}

/// Returns `true` when a nested type encloses `token` and declares a field
/// named like `token`, hiding the enclosing local binding.
fn field_shadows_local(token: &SyntaxToken, local: &Local) -> bool {
    let name = token.text();
    token.parent().ancestors().any(|node| {
        matches!(
            node.kind(),
            SyntaxKind::ClassBody | SyntaxKind::EnumBody | SyntaxKind::AnnotationBody
        ) && local.scope.contains_range(node.text_range())
            && node.text_range().start() >= local.visible_from
            && type_body_declares_field(&node, name)
    })
}

/// Returns the declaration-name ranges of unread ordinary local variables in `file`.
///
/// Parameters participate in shadowing resolution but are not reported. Plain
/// assignment targets are not reads; compound assignments, calls on the receiver,
/// lambda captures, and method references are reads. Fields declared by nested
/// types shadow same-named enclosing locals.
#[must_use]
pub fn unused_locals(session: &AnalysisSession<'_>, file: FileId) -> Vec<Utf8Range> {
    let parse = session.parse(file);
    unused_locals_in(&parse.syntax())
}

fn unused_locals_in(root: &SyntaxNode) -> Vec<Utf8Range> {
    let locals = local_declarations(root);
    if locals.iter().all(|local| local.parameter) {
        return Vec::new();
    }
    let mut buckets: FxHashMap<String, Vec<usize>> = FxHashMap::default();
    for (index, local) in locals.iter().enumerate() {
        buckets.entry(local.name.clone()).or_default().push(index);
    }
    let mut used = vec![false; locals.len()];
    for token in root
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
    {
        if token.kind() != SyntaxKind::Ident {
            continue;
        }
        let Some(candidates) = buckets.get(token.text()) else {
            continue;
        };
        if !is_read_use(&token) {
            continue;
        }
        let position = token.text_range().start();
        if let Some(index) = binding_index(&locals, candidates, position)
            && !used[index]
            && !field_shadows_local(&token, &locals[index])
        {
            used[index] = true;
        }
    }
    let mut unused: Vec<_> = locals
        .iter()
        .zip(used)
        .filter_map(|(local, is_used)| (!is_used && !local.parameter).then_some(local.declaration))
        .collect();
    unused.sort();
    unused.dedup();
    unused
}

#[cfg(test)]
mod tests {
    use super::{binding, local_declarations, unused_locals, unused_locals_in};
    use crate::{AnalysisHost, CompilationView};
    use jux_base::Utf8Offset;
    use jux_syntax::{Parse, ParseMode, parse};
    use std::sync::Arc;

    fn parse_root(source: &str) -> Parse {
        let parsed = parse(source, ParseMode::Full);
        assert!(parsed.ok(), "{source}: {:?}", parsed.errors());
        parsed
    }

    fn unused_names(source: &str) -> Vec<&str> {
        let parsed = parse_root(source);
        let root = parsed.syntax();
        unused_locals_in(&root)
            .into_iter()
            .map(|range| &source[range.start().as_usize()..range.end().as_usize()])
            .collect()
    }

    #[test]
    fn unused_locals_reports_only_unread_ordinary_locals() {
        let source = r"
class A {
    int field = 0;
    void f(int parameter) {
        int used = 1;
        int remainder = used;
        consume(remainder);
        int unused = 0;
        try (AutoCloseable resource = open()) {
        } catch (Exception caught) {
        }
        int _ = 1;
        if (parameter instanceof String patterned) {
            consume(patterned);
        }
        Runnable r = () -> { int lambdaLocal = 0; consume(lambdaLocal); };
        r.run();
    }
    AutoCloseable open() { return null; }
    void consume(Object value) {}
}
";
        assert_eq!(unused_names(source), ["unused"]);
    }

    #[test]
    fn unused_locals_distinguishes_plain_writes_from_reads() {
        let source = r"
class A {
    void f() {
        int plain = 0;
        plain = 1;
        int compound = 0;
        compound += 1;
        int receiver = new Object();
        receiver.toString();
        int argument = 0;
        consume(argument);
        int captured = 0;
        Runnable runnable = () -> consume(captured);
        runnable.run();
        int referenced = 0;
        Supplier<String> reference = referenced::toString;
        reference.get();
        int member = 0;
        this.member.toString();
        Object object = new Object();
        object.member = 1;
        int index = 0;
        int[] array = new int[1];
        array[index] = 1;
        consume(array);
    }
    void consume(Object value) {}
}
";
        assert_eq!(unused_names(source), ["plain", "member"]);
    }

    #[test]
    fn unused_locals_ignores_references_shadowed_by_nested_type_fields() {
        let source = r"
class A {
    void f() {
        int outerLocal = 0;
        int captured = 0;
        class Inner {
            int outerLocal = 1;
            void show() {
                System.out.println(outerLocal);
                System.out.println(captured);
            }
        }
        new Inner().show();
        int anonymousShadowed = 0;
        int anonymousCaptured = 0;
        Runnable anonymous = new Runnable() {
            int anonymousShadowed = 1;
            public void run() {
                System.out.println(anonymousShadowed);
                System.out.println(anonymousCaptured);
            }
        };
        anonymous.run();
        int recordLocal = 0;
        record InnerRecord(int recordLocal) {
            void show() {
                System.out.println(recordLocal);
            }
        }
        new InnerRecord(1).show();
    }
}
";
        assert_eq!(
            unused_names(source),
            ["outerLocal", "anonymousShadowed", "recordLocal"]
        );
    }

    #[test]
    fn unused_locals_does_not_count_member_accesses_as_reads() {
        let source = r"
class A {
    void f() {
        int foo = 0;
        this.foo();
        int bar = 0;
        this.bar.toString();
    }
    void foo() {}
}
";
        assert_eq!(unused_names(source), ["foo", "bar"]);
    }

    #[test]
    fn unused_locals_respects_shadowing_and_parameters() {
        let source = r"
class A {
    void f(int parameter) {
        int outer = 0;
        {
            int outer = 1;
            consume(outer);
        }
        int x = 0;
        Runnable runnable = x -> consume(x);
        runnable.run();
        int y = 0;
        try {
            consume(parameter);
        } catch (Exception y) {
            consume(y);
        }
        int z = 0;
        Runnable other = () -> consume(z);
        other.run();
    }
    void consume(Object value) {}
}
";
        assert_eq!(unused_names(source), ["outer", "x", "y"]);
    }

    #[test]
    fn unused_locals_tracks_loop_variables_and_enhanced_for_visibility() {
        let source = r"
class A {
    void f(String[] items) {
        for (String item : items) {
            consume(item);
        }
        for (String unusedItem : items) {
        }
        for (int i = 0; i < items.length; i++) {
        }
        for (int j = 0; false; ) {
        }
        String[] same = new String[0];
        for (String same : same) {
        }
    }
    void consume(Object value) {}
}
";
        let parsed = parse_root(source);
        let root = parsed.syntax();
        let ranges = unused_locals_in(&root);
        let names: Vec<_> = ranges
            .iter()
            .map(|range| &source[range.start().as_usize()..range.end().as_usize()])
            .collect();
        assert_eq!(names, ["unusedItem", "j", "same"]);
        let loop_same =
            source.find("for (String same").expect("loop declaration") + "for (String ".len();
        assert_eq!(
            ranges.last().expect("loop binding").start().as_usize(),
            loop_same,
            "the loop variable is unused, not the iterable binding"
        );
        let locals = local_declarations(&root);
        let use_position =
            Utf8Offset::try_from_usize(source.find("consume(item)").expect("loop use") + 8)
                .expect("offset");
        assert!(
            binding(&locals, "item", use_position).is_some(),
            "enhanced-for variable binds in the loop body"
        );
    }

    #[test]
    fn unused_locals_queries_the_current_session_revision() {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let file = host.add_file(
            module,
            "A.java".into(),
            Arc::from("class A { void f() { int x = 0; } }"),
        );
        {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            let source = session.text(file);
            let ranges = unused_locals(&session, file);
            let names: Vec<_> = ranges
                .iter()
                .map(|range| &source[range.start().as_usize()..range.end().as_usize()])
                .collect();
            assert_eq!(names, ["x"]);
            assert_eq!(ranges.len(), 1);
            assert_eq!(ranges[0].len(), 1, "diagnostic anchors the identifier only");
        }

        host.update_file(file, Arc::from("class A { void f() { int y = 0; } }"));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let source = session.text(file);
        let names: Vec<_> = unused_locals(&session, file)
            .into_iter()
            .map(|range| &source[range.start().as_usize()..range.end().as_usize()])
            .collect();
        assert_eq!(names, ["y"]);
    }
}
