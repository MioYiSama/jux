//! Conservative expression extraction refactorings.

use std::fmt::Write as _;

use jux_base::{Utf8Offset, Utf8Range};
use jux_syntax::{SyntaxKind, SyntaxNode};

use crate::{Context, Edit, code_actions::Action};

fn pure_expression(node: &SyntaxNode) -> bool {
    node.descendants().all(|n| {
        matches!(
            n.kind(),
            SyntaxKind::LiteralExpr
                | SyntaxKind::NameExpr
                | SyntaxKind::BinaryExpr
                | SyntaxKind::ParenExpr
                | SyntaxKind::PrefixExpr
        )
    }) && !node
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .any(|token| matches!(token.kind(), SyntaxKind::PlusPlus | SyntaxKind::MinusMinus))
}

fn selected(ctx: &Context<'_>, range: Utf8Range) -> Option<SyntaxNode> {
    let parse = ctx.session.parse(ctx.file);
    if !parse.ok() {
        return None;
    }
    parse
        .syntax()
        .descendants()
        .find(|node| node.text_range() == range && pure_expression(node))
}

fn usable_local_type(ty: &str) -> bool {
    !ty.is_empty() && !matches!(ty, "var" | "null") && !ty.contains('|') && !ty.contains("capture")
}

fn fresh(source: &str, prefix: &str) -> String {
    let mut candidate = prefix.to_owned();
    let mut suffix = 2;
    while source
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
        .any(|word| word == candidate)
    {
        candidate = format!("{prefix}{suffix}");
        suffix += 1;
    }
    candidate
}

/// Extracts a side-effect-free return expression into a final local variable.
pub fn extract_local(ctx: &Context<'_>, range: Utf8Range) -> Option<Action> {
    let expr = selected(ctx, range)?;
    let stmt = expr.parent()?;
    if stmt.kind() != SyntaxKind::ReturnStmt || stmt.parent()?.kind() != SyntaxKind::Block {
        return None;
    }
    let source = ctx.session.text(ctx.file);
    let start = stmt.text_range().start().as_usize();
    let line_start = source[..start].rfind('\n').map_or(0, |i| i + 1);
    let indent = &source[line_start..start];
    if !indent.chars().all(char::is_whitespace) {
        return None;
    }
    let facts = ctx.session.body_facts(ctx.file, range.start())?;
    let relative = Utf8Range::new(
        range.start().checked_sub(facts.base)?,
        range.end().checked_sub(facts.base)?,
    );
    let ty = facts
        .inference
        .expr_types
        .iter()
        .find(|(r, _, _)| *r == relative)
        .map(|(_, t, _)| t.as_str())?;
    if ty == "void" || ty == "null" || ty.is_empty() {
        return None;
    }
    let type_name = if ctx.session.view(ctx.file).source_level.feature() >= 10 {
        "var"
    } else {
        ty
    };
    let name = fresh(source, "value");
    let expression = source.get(range.start().as_usize()..range.end().as_usize())?;
    let line_ending = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let insert = format!("final {type_name} {name} = {expression};{line_ending}{indent}");
    Some(Action {
        title: "Extract local variable".into(),
        kind: "refactor.extract",
        preferred: false,
        edits: vec![
            (
                ctx.file,
                Edit {
                    range: Utf8Range::empty(stmt.text_range().start()),
                    text: insert,
                },
            ),
            (ctx.file, Edit { range, text: name }),
        ],
    })
}

/// Extracts a pure expression into a method when all referenced locals have known types.
#[expect(
    clippy::too_many_lines,
    reason = "expression validation and method construction share semantic state"
)]
pub fn extract_method(ctx: &Context<'_>, range: Utf8Range) -> Option<Action> {
    let expr = selected(ctx, range)?;
    let facts = ctx.session.body_facts(ctx.file, range.start())?;
    let relative = Utf8Range::new(
        range.start().checked_sub(facts.base)?,
        range.end().checked_sub(facts.base)?,
    );
    let ty = facts
        .inference
        .expr_types
        .iter()
        .find(|(r, _, _)| *r == relative)
        .map(|(_, t, _)| t.as_str())?;
    if ty.is_empty() || ty == "void" || ty == "null" || ty.contains("capture") {
        return None;
    }
    let method = expr
        .ancestors()
        .find(|node| node.kind() == SyntaxKind::MethodDecl)?;
    if method
        .children()
        .any(|node| node.kind() == SyntaxKind::TypeParamList)
    {
        return None;
    }
    let class_body = method.parent()?;
    if class_body.kind() != SyntaxKind::ClassBody {
        return None;
    }
    let source = ctx.session.text(ctx.file);
    let mut args: Vec<(&str, &str)> = Vec::new();
    for node in expr
        .descendants()
        .filter(|node| node.kind() == SyntaxKind::NameExpr)
    {
        let r = node.text_range();
        let name = source.get(r.start().as_usize()..r.end().as_usize())?;
        let (_, ty) = facts.locals.iter().find(|(local, _)| local == name)?;
        if !usable_local_type(ty) {
            return None;
        }
        if !args.iter().any(|(existing, _)| *existing == name) {
            args.push((name, ty));
        }
    }
    let name = fresh(source, "extracted");
    let params = args
        .iter()
        .map(|(name, ty)| format!("{ty} {name}"))
        .collect::<Vec<_>>()
        .join(", ");
    let arguments = args
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ");
    let method_start = method.text_range().start().as_usize();
    let line_start = source[..method_start].rfind('\n').map_or(0, |i| i + 1);
    let indent = &source[line_start..method_start];
    if !indent.chars().all(char::is_whitespace) {
        return None;
    }
    let static_modifier = if method
        .children()
        .filter(|child| child.kind() == SyntaxKind::Modifiers)
        .any(|child| {
            child
                .descendants_with_tokens()
                .filter_map(jux_syntax::SyntaxElement::into_token)
                .any(|token| token.kind() == SyntaxKind::StaticKw)
        }) {
        "static "
    } else {
        ""
    };
    let expression = source.get(range.start().as_usize()..range.end().as_usize())?;
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let insertion = format!(
        "{newline}{newline}{indent}private {static_modifier}{ty} {name}({params}) {{{newline}{indent}    return {expression};{newline}{indent}}}"
    );
    let at = Utf8Offset::try_from_usize(method.text_range().end().as_usize()).ok()?;
    Some(Action {
        title: "Extract method".into(),
        kind: "refactor.extract",
        preferred: false,
        edits: vec![
            (
                ctx.file,
                Edit {
                    range,
                    text: format!("{name}({arguments})"),
                },
            ),
            (
                ctx.file,
                Edit {
                    range: Utf8Range::empty(at),
                    text: insertion,
                },
            ),
        ],
    })
}

/// Extracts contiguous expression statements when local data flow is unambiguous.
/// Multiple written locals or control-flow statements are rejected.
#[expect(
    clippy::too_many_lines,
    reason = "selection, data-flow validation and edit construction share the same analysis state"
)]
pub fn extract_statements(ctx: &Context<'_>, range: Utf8Range) -> Option<Action> {
    let source = ctx.session.text(ctx.file);
    let selection = source.get(range.start().as_usize()..range.end().as_usize())?;
    let trimmed = selection.trim();
    if trimmed.is_empty() {
        return None;
    }
    let start = range.start().as_usize() + (selection.len() - selection.trim_start().len());
    let end = start + trimmed.len();
    let parsed = ctx.session.parse(ctx.file);
    if !parsed.ok() {
        return None;
    }
    let (block, statements) = parsed
        .syntax()
        .descendants()
        .filter(|node| node.kind() == SyntaxKind::Block)
        .find_map(|block| {
            let statements: Vec<_> = block
                .children()
                .filter(|node| {
                    let r = node.text_range();
                    r.start().as_usize() >= start && r.end().as_usize() <= end
                })
                .collect();
            if statements.first()?.text_range().start().as_usize() != start
                || statements.last()?.text_range().end().as_usize() != end
            {
                return None;
            }
            Some((block, statements))
        })?;
    if statements
        .iter()
        .any(|stmt| stmt.kind() != SyntaxKind::ExprStmt)
    {
        return None;
    }
    let method = block
        .ancestors()
        .find(|node| node.kind() == SyntaxKind::MethodDecl)?;
    if method.parent()?.kind() != SyntaxKind::ClassBody
        || method
            .children()
            .any(|node| node.kind() == SyntaxKind::TypeParamList)
    {
        return None;
    }
    let facts = ctx
        .session
        .body_facts(ctx.file, Utf8Offset::try_from_usize(start).ok()?)?;
    let mut written: Option<String> = None;
    let mut defined = false;
    let mut arguments: Vec<(String, String)> = Vec::new();
    let mut throws = Vec::<String>::new();
    for stmt in &statements {
        let expr = stmt.children().next()?;
        if defined
            && (expr.descendants().any(|node| {
                matches!(
                    node.kind(),
                    SyntaxKind::CallExpr
                        | SyntaxKind::FieldAccessExpr
                        | SyntaxKind::ArrayAccessExpr
                ) || (node.kind() == SyntaxKind::AssignExpr
                    && node.text_range() != expr.text_range())
            }) || expr
                .descendants_with_tokens()
                .filter_map(jux_syntax::SyntaxElement::into_token)
                .any(|token| matches!(token.kind(), SyntaxKind::Slash | SyntaxKind::Percent)))
        {
            return None;
        }
        if expr.kind() == SyntaxKind::CallExpr
            && expr
                .descendants()
                .any(|node| node.kind() == SyntaxKind::AssignExpr)
        {
            return None;
        }
        if !matches!(expr.kind(), SyntaxKind::AssignExpr | SyntaxKind::CallExpr) {
            return None;
        }
        let assignment = if expr.kind() == SyntaxKind::AssignExpr {
            if expr
                .descendants()
                .filter(|n| n.kind() == SyntaxKind::AssignExpr)
                .count()
                != 1
                || !expr.child_tokens().any(|t| t.kind() == SyntaxKind::Eq)
            {
                return None;
            }
            let lhs = expr.children().next()?;
            if lhs.kind() != SyntaxKind::NameExpr {
                return None;
            }
            let r = lhs.text_range();
            let name = source
                .get(r.start().as_usize()..r.end().as_usize())?
                .to_owned();
            if written.as_ref().is_some_and(|old| old != &name) {
                return None;
            }
            written = Some(name.clone());
            Some((lhs.text_range(), name))
        } else {
            None
        };
        if expr.descendants().any(|n| {
            matches!(
                n.kind(),
                SyntaxKind::LambdaExpr
                    | SyntaxKind::NewExpr
                    | SyntaxKind::NewArrayExpr
                    | SyntaxKind::PostfixExpr
                    | SyntaxKind::SwitchExpr
            )
        }) || expr
            .descendants_with_tokens()
            .filter_map(jux_syntax::SyntaxElement::into_token)
            .any(|t| matches!(t.kind(), SyntaxKind::PlusPlus | SyntaxKind::MinusMinus))
        {
            return None;
        }
        for call in expr
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::CallExpr)
        {
            let r = call.text_range();
            let relative = Utf8Range::new(
                r.start().checked_sub(facts.base)?,
                r.end().checked_sub(facts.base)?,
            );
            if !facts
                .inference
                .resolved_calls
                .iter()
                .any(|(r, _)| relative.contains_range(*r))
                && !facts
                    .inference
                    .resolved_symbols
                    .iter()
                    .any(|(r, _)| relative.contains_range(*r))
            {
                return None;
            }
            for (r, exceptions) in &facts.inference.invocation_throws {
                if relative.contains_range(*r) {
                    for exception in exceptions {
                        if !throws.contains(exception) {
                            throws.push(exception.clone());
                        }
                    }
                }
            }
        }
        for node in expr
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::NameExpr)
        {
            let r = node.text_range();
            if assignment.as_ref().is_some_and(|(lhs, _)| *lhs == r) {
                continue;
            }
            if node.parent().is_some_and(|parent| {
                parent.kind() == SyntaxKind::CallExpr
                    && parent
                        .children()
                        .next()
                        .is_some_and(|first| first.text_range() == r)
            }) {
                continue;
            }
            let name = source.get(r.start().as_usize()..r.end().as_usize())?;
            let (_, ty) = facts.locals.iter().find(|(local, _)| local == name)?;
            if !usable_local_type(ty) {
                return None;
            }
            if written.as_deref() == Some(name) && defined {
                continue;
            }
            if !arguments.iter().any(|(existing, _)| existing == name) {
                arguments.push((name.to_owned(), ty.clone()));
            }
        }
        if assignment.is_some() {
            defined = true;
        }
    }
    let result_type = if let Some(name) = &written {
        facts
            .locals
            .iter()
            .find(|(local, _)| local == name)?
            .1
            .as_str()
    } else {
        "void"
    };
    if result_type != "void" && !usable_local_type(result_type) {
        return None;
    }
    let name = fresh(source, "extracted");
    let params = arguments
        .iter()
        .map(|(name, ty)| format!("{ty} {name}"))
        .collect::<Vec<_>>()
        .join(", ");
    let args = arguments
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let method_start = method.text_range().start().as_usize();
    let method_line = source[..method_start].rfind('\n').map_or(0, |i| i + 1);
    let indent = &source[method_line..method_start];
    if !indent.chars().all(char::is_whitespace) {
        return None;
    }
    let static_modifier = if method
        .children()
        .filter(|n| n.kind() == SyntaxKind::Modifiers)
        .any(|node| {
            node.descendants_with_tokens()
                .filter_map(jux_syntax::SyntaxElement::into_token)
                .any(|token| token.kind() == SyntaxKind::StaticKw)
        }) {
        "static "
    } else {
        ""
    };
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let body_indent = format!("{indent}    ");
    let statement_line = source[..start].rfind('\n').map_or(0, |i| i + 1);
    let old_indent = &source[statement_line..start];
    if !old_indent.chars().all(char::is_whitespace) {
        return None;
    }
    let mut body = String::new();
    if let Some(output) = &written
        && !arguments.iter().any(|(arg, _)| arg == output)
    {
        write!(body, "{body_indent}{result_type} {output};{newline}").ok()?;
    }
    for (index, line) in trimmed.lines().enumerate() {
        let line = if index == 0 {
            line
        } else {
            line.strip_prefix(old_indent).unwrap_or(line)
        };
        body.push_str(&body_indent);
        body.push_str(line.trim_end_matches('\r'));
        body.push_str(newline);
    }
    if let Some(output) = &written {
        write!(body, "{body_indent}return {output};{newline}").ok()?;
    }
    let throws = if throws.is_empty() {
        String::new()
    } else {
        format!(" throws {}", throws.join(", "))
    };
    let insertion = format!(
        "{newline}{newline}{indent}private {static_modifier}{result_type} {name}({params}){throws} {{{newline}{body}{indent}}}"
    );
    let invocation = if let Some(output) = written {
        format!("{output} = {name}({args});")
    } else {
        format!("{name}({args});")
    };
    Some(Action {
        title: "Extract method".into(),
        kind: "refactor.extract",
        preferred: false,
        edits: vec![
            (
                ctx.file,
                Edit {
                    range: Utf8Range::new(
                        Utf8Offset::try_from_usize(start).ok()?,
                        Utf8Offset::try_from_usize(end).ok()?,
                    ),
                    text: invocation,
                },
            ),
            (
                ctx.file,
                Edit {
                    range: Utf8Range::empty(method.text_range().end()),
                    text: insertion,
                },
            ),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::{collections::HashMap, path::Path, sync::Arc};

    fn with_selection(source: &str, selected: &str, check: impl FnOnce(&Context<'_>, Utf8Range)) {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file,
            index: None,
            archives: &archives,
            cache: Path::new("."),
        };
        let start = source.find(selected).expect("selection appears in source");
        let range = Utf8Range::new(
            Utf8Offset::try_from_usize(start).expect("small source"),
            Utf8Offset::try_from_usize(start + selected.len()).expect("small source"),
        );
        check(&ctx, range);
    }

    #[test]
    fn extracts_single_live_out_and_rejects_multiple_writes() {
        let source = "class Example {\n  int f(int a, int b) {\n    a = a + b;\n    a = a + 1;\n    return a;\n  }\n}";
        with_selection(source, "a = a + b;\n    a = a + 1;", |ctx, range| {
            let action = extract_statements(ctx, range).expect("single live-out is supported");
            assert_eq!(action.edits[0].1.text, "a = extracted(a, b);");
            assert!(action.edits[1].1.text.contains("return a;"));
        });
        let source = "class Example {\n  int f(int a, int b) {\n    a = 1;\n    b = 2;\n    return a + b;\n  }\n}";
        with_selection(source, "a = 1;\n    b = 2;", |ctx, range| {
            assert!(extract_statements(ctx, range).is_none());
        });
    }

    #[test]
    fn rejects_control_flow_and_exception_after_write() {
        let source = "class Example {\n  int f(int a, int b) {\n    a = 1;\n    a = a / b;\n    return a;\n  }\n}";
        with_selection(source, "a = 1;\n    a = a / b;", |ctx, range| {
            assert!(extract_statements(ctx, range).is_none());
        });
        with_selection(source, "return a;", |ctx, range| {
            assert!(extract_statements(ctx, range).is_none());
        });
    }

    fn apply_action(source: &str, action: &Action, file: jux_base::FileId) -> String {
        let mut edits: Vec<_> = action
            .edits
            .iter()
            .filter(|(edit_file, _)| *edit_file == file)
            .map(|(_, edit)| edit)
            .collect();
        edits.sort_by_key(|edit| edit.range.start());
        let mut output = source.to_owned();
        for edit in edits.into_iter().rev() {
            let start = edit.range.start().as_usize();
            let end = edit.range.end().as_usize();
            assert!(
                output.is_char_boundary(start) && output.is_char_boundary(end) && start <= end,
                "edit range {start}..{end} is valid"
            );
            output.replace_range(start..end, &edit.text);
        }
        output
    }

    fn refactor_and_check(
        source: &str,
        selected: &str,
        run: fn(&Context<'_>, Utf8Range) -> Option<Action>,
    ) -> Option<(Action, String)> {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let (action, rewritten) = {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            let archives = HashMap::new();
            let ctx = Context {
                session: &session,
                file,
                index: None,
                archives: &archives,
                cache: Path::new("."),
            };
            let start = source.find(selected).expect("selection appears in source");
            let range = Utf8Range::new(
                Utf8Offset::try_from_usize(start).expect("small source"),
                Utf8Offset::try_from_usize(start + selected.len()).expect("small source"),
            );
            let action = run(&ctx, range)?;
            let rewritten = apply_action(source, &action, file);
            (action, rewritten)
        };
        host.update_file(file, Arc::from(rewritten.as_str()));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let report = session.check_file(file);
        assert!(
            report.parse.ok(),
            "rewritten source failed to parse:\n{rewritten}"
        );
        assert!(
            report.diagnostics.is_empty(),
            "rewritten source produced diagnostics:\n{rewritten}\n{:?}",
            report.diagnostics
        );
        Some((action, rewritten))
    }

    #[test]
    fn disjoint_sibling_blocks_resolve_to_the_in_scope_local() {
        let method_source = "class A {\n  String m() {\n    { int x = 1; }\n    { String x = \"ok\"; return x + \"!\"; }\n  }\n}";
        let (action, _) = refactor_and_check(method_source, "x + \"!\"", extract_method)
            .expect("extract_method is offered");
        let inserted = &action.edits[1].1.text;
        assert!(
            inserted.contains("private String extracted(String x)"),
            "{inserted}"
        );

        let local_source = "class A {\n  String m() {\n    { int x = 1; }\n    {\n      String x = \"ok\";\n      return x + \"!\";\n    }\n  }\n}";
        let (_, rewritten) = refactor_and_check(local_source, "x + \"!\"", extract_local)
            .expect("extract_local is offered");
        assert!(
            rewritten.contains("final var value = x + \"!\";"),
            "{rewritten}"
        );
        assert!(rewritten.contains("return value;"), "{rewritten}");

        let statements_source = "class A {\n  String m() {\n    { int x = 1; }\n    {\n      String x = \"ok\";\n      x = x + \"!\";\n      return x;\n    }\n  }\n}";
        let (action, rewritten) =
            refactor_and_check(statements_source, "x = x + \"!\";", extract_statements)
                .expect("extract_statements is offered");
        let inserted = &action.edits[1].1.text;
        assert!(
            inserted.contains("private String extracted(String x)"),
            "{inserted}"
        );
        assert!(rewritten.contains("x = extracted(x);"), "{rewritten}");
    }

    #[test]
    fn annotated_and_final_locals_keep_declared_type() {
        for declaration in ["@Deprecated String x = \"ok\";", "final String x = \"ok\";"] {
            let source = format!(
                "class A {{\n  String m() {{\n    {declaration}\n    return x + \"!\";\n  }}\n}}"
            );
            let (action, rewritten) = refactor_and_check(&source, "x + \"!\"", extract_method)
                .unwrap_or_else(|| panic!("extract_method is offered for `{declaration}`"));
            let inserted = &action.edits[1].1.text;
            assert!(
                inserted.contains("private String extracted(String x)"),
                "{declaration}: {inserted}"
            );
            let (_, rewritten_local) = refactor_and_check(&source, "x + \"!\"", extract_local)
                .unwrap_or_else(|| panic!("extract_local is offered for `{declaration}`"));
            assert!(
                rewritten_local.contains("final var value = x + \"!\";"),
                "{declaration}: {rewritten_local}"
            );
            assert!(
                rewritten.contains("extracted(x)"),
                "{declaration}: {rewritten}"
            );
        }

        let annotated_source = "class A {\n  String m() {\n    @Deprecated String x = \"ok\";\n    x = x + \"!\";\n    return x;\n  }\n}";
        let (action, _) =
            refactor_and_check(annotated_source, "x = x + \"!\";", extract_statements)
                .expect("extract_statements is offered for an annotated local");
        assert!(
            action.edits[1]
                .1
                .text
                .contains("private String extracted(String x)"),
            "{}",
            action.edits[1].1.text
        );
    }

    #[test]
    fn control_flow_bindings_use_known_types_and_reject_unknown_ones() {
        // Cursor facts now supply declared types for enhanced-for and catch
        // bindings, so extraction can safely pass them as typed parameters.
        let typed_method_cases = [
            (
                "class A {\n  String m(java.util.List<String> list) {\n    for (String x : list) {\n      return x + \"!\";\n    }\n    return \"\";\n  }\n}",
                "x + \"!\"",
                "x",
                "String",
            ),
            (
                "class A {\n  String m() {\n    try {\n      return \"\";\n    } catch (RuntimeException e) {\n      return e + \"!\";\n    }\n  }\n}",
                "e + \"!\"",
                "e",
                "RuntimeException",
            ),
        ];
        for (source, selection, binding, ty) in typed_method_cases {
            let (action, rewritten) = refactor_and_check(source, selection, extract_method)
                .unwrap_or_else(|| panic!("extract_method is offered for `{selection}`"));
            let inserted = &action.edits[1].1.text;
            assert!(
                inserted.contains(&format!("private String extracted({ty} {binding})")),
                "{selection}: {inserted}"
            );
            assert!(
                rewritten.contains(&format!("extracted({binding})")),
                "{selection}: {rewritten}"
            );
            assert!(
                refactor_and_check(source, selection, extract_local).is_some(),
                "extract_local does not need the binding type for `{selection}`"
            );
        }

        // Pattern bindings are still absent from cursor local facts, so method
        // extraction must stay conservative until their type is available.
        let pattern_method_source = "class A {\n  String m(Object o) {\n    if (o instanceof String s) {\n      return s + \"!\";\n    }\n    return \"\";\n  }\n}";
        assert!(
            refactor_and_check(pattern_method_source, "s + \"!\"", extract_method).is_none(),
            "extract_method must reject a pattern binding without a known type"
        );
        assert!(
            refactor_and_check(pattern_method_source, "s + \"!\"", extract_local).is_some(),
            "extract_local does not need the binding type"
        );

        let typed_statement_cases = [
            (
                "class A {\n  String m(java.util.List<String> list) {\n    for (String x : list) {\n      x = x + \"!\";\n    }\n    return \"\";\n  }\n}",
                "x = x + \"!\";",
                "private String extracted(String x)",
                "x = extracted(x);",
            ),
            (
                "class A {\n  String m() {\n    try {\n      return \"\";\n    } catch (RuntimeException e) {\n      e = null;\n      return \"\";\n    }\n  }\n}",
                "e = null;",
                "private RuntimeException extracted()",
                "e = extracted();",
            ),
        ];
        for (source, selection, signature, invocation) in typed_statement_cases {
            let (action, rewritten) = refactor_and_check(source, selection, extract_statements)
                .unwrap_or_else(|| panic!("extract_statements is offered for `{selection}`"));
            let inserted = &action.edits[1].1.text;
            assert!(inserted.contains(signature), "{selection}: {inserted}");
            assert!(rewritten.contains(invocation), "{selection}: {rewritten}");
        }

        let pattern_statement_source = "class A {\n  String m(Object o) {\n    if (o instanceof String s) {\n      s = s + \"!\";\n    }\n    return \"\";\n  }\n}";
        assert!(
            refactor_and_check(
                pattern_statement_source,
                "s = s + \"!\";",
                extract_statements
            )
            .is_none(),
            "extract_statements must reject a pattern binding without a known type"
        );

        let multi_catch_source = "class A {\n  String m() {\n    try {\n      return \"\";\n    } catch (RuntimeException | Error e) {\n      return e + \"!\";\n    }\n  }\n}";
        assert!(
            refactor_and_check(multi_catch_source, "e + \"!\"", extract_method).is_none(),
            "extract_method must reject a multi-catch union type as a parameter"
        );
        let multi_catch_statements = "class A {\n  String m() {\n    try {\n      return \"\";\n    } catch (RuntimeException | Error e) {\n      e = null;\n      return \"\";\n    }\n  }\n}";
        assert!(
            refactor_and_check(multi_catch_statements, "e = null;", extract_statements).is_none(),
            "extract_statements must reject a multi-catch union type as a helper signature"
        );
    }

    #[test]
    fn var_initializer_infers_root_expression_type() {
        let method_source = "class Box {\n  String get(int i) { return \"ok\"; }\n}\nclass A {\n  String m(Box b) {\n    var x = b.get(0);\n    return x + \"!\";\n  }\n}";
        let (action, _) = refactor_and_check(method_source, "x + \"!\"", extract_method)
            .expect("extract_method is offered for a var local");
        let inserted = &action.edits[1].1.text;
        assert!(
            inserted.contains("private String extracted(String x)"),
            "{inserted}"
        );
        assert!(!inserted.contains("Box x"), "{inserted}");

        let statements_source = "class List {\n  String get(int i) { return \"ok\"; }\n}\nclass A {\n  String m(List list) {\n    var x = list.get(0);\n    x = x + \"!\";\n    return x;\n  }\n}";
        let (action, _) =
            refactor_and_check(statements_source, "x = x + \"!\";", extract_statements)
                .expect("extract_statements is offered for a var local");
        let inserted = &action.edits[1].1.text;
        assert!(
            inserted.contains("private String extracted(String x)"),
            "{inserted}"
        );
        assert!(inserted.contains("return x;"), "{inserted}");

        let (_, rewritten) = refactor_and_check(method_source, "x + \"!\"", extract_local)
            .expect("extract_local is offered for a var local");
        assert!(
            rewritten.contains("final var value = x + \"!\";"),
            "{rewritten}"
        );
    }

    #[test]
    fn rejects_selections_containing_local_declarations() {
        let source = "class A {\n  String m() {\n    String x = \"ok\";\n    x = x + \"!\";\n    return x;\n  }\n}";
        assert!(
            refactor_and_check(
                source,
                "String x = \"ok\";\n    x = x + \"!\";",
                extract_statements
            )
            .is_none()
        );
    }
}

#[cfg(test)]
mod java8_tests {
    use super::*;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::{collections::HashMap, path::Path, sync::Arc};

    #[test]
    fn extracted_local_uses_explicit_type_before_java_10() {
        let source = "class Example {\n  int f(int a) {\n    return a + 1;\n  }\n}";
        let mut host = AnalysisHost::default();
        let view = CompilationView {
            source_level: jux_base::ReleaseTarget::JAVA_8,
            ..CompilationView::default()
        };
        let module = host.add_module(view);
        let file = host.add_file(module, "Example.java".into(), Arc::from(source));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file,
            index: None,
            archives: &archives,
            cache: Path::new("."),
        };
        let start = source.find("a + 1").expect("expression exists");
        let range = Utf8Range::new(
            Utf8Offset::try_from_usize(start).expect("small source"),
            Utf8Offset::try_from_usize(start + 5).expect("small source"),
        );
        let action = extract_local(&ctx, range).expect("expression has an inferred type");
        assert!(action.edits[0].1.text.starts_with("final int value = "));
    }
}
