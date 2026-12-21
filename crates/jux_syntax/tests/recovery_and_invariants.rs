//! Error recovery, Roslyn trivia attachment, bounded `NodeCache`, custom `TreeSink`,
//! non-ASCII diagnostic spans, and `proptest` round-trip tests for `jux_syntax`.

use jux_base::{FileId, LineIndex};
use jux_diagnostics::{RenderOptions, SingleFileSource, render_diagnostic};
use jux_syntax::ast::{AstNode, MemberDecl, SourceFile, TypeDecl};
use jux_syntax::{NodeCache, ParseMode, SyntaxKind, TreeSink, parse, parse_into_sink};
use proptest::prelude::*;

#[test]
fn malformed_literals_report_original_ranges() {
    for literal in [
        "0x",
        "0b",
        "1e+",
        "0x1.2",
        "08",
        "1_",
        "0b_1",
        "''",
        "'ab'",
        "'\\q'",
        "\"\\q\"",
        "\"\"\"\n\\!\n\"\"\"",
        ".1e+",
        "1\\u0065+",
    ] {
        let src = format!("class C {{ int broken = {literal};\n int healthy = 1; }}");
        for mode in [ParseMode::Full, ParseMode::Chameleon] {
            let parsed = parse(&src, mode);
            assert_eq!(parsed.syntax().to_full_string(), src);
            assert_eq!(
                parsed.errors().len(),
                1,
                "{literal:?} {mode:?}: {:?}",
                parsed.errors()
            );
            assert_eq!(
                parsed.errors()[0].range.slice(&src),
                Some(if literal.starts_with("\"\"\"") {
                    "!"
                } else {
                    literal
                }),
                "{literal:?} {mode:?}"
            );
            let Some(SourceFile::CompilationUnit(cu)) = parsed.tree() else {
                panic!("expected compilation unit")
            };
            let TypeDecl::Class(cls) = cu.type_decls().next().expect("class") else {
                panic!("expected class")
            };
            assert!(
                cls.body()
                    .expect("body")
                    .members()
                    .any(|member| match member {
                        MemberDecl::Field(field) =>
                            field.syntax().to_full_string().contains("healthy"),
                        _ => false,
                    }),
                "lost following field for {literal:?} {mode:?}"
            );
        }
    }
    for literal in ["0_7", "1__2", "1.e2", "0x1.fp3", "'\\141'", "'\\u0061'"] {
        let src = format!("class C {{ int value = {literal}; int healthy = 1; }}");
        for mode in [ParseMode::Full, ParseMode::Chameleon] {
            let parsed = parse(&src, mode);
            assert!(parsed.ok(), "{literal:?} {mode:?}: {:?}", parsed.errors());
            assert_eq!(parsed.syntax().to_full_string(), src);
        }
    }
    for literal in ["'broken", "\"broken", "'\\u00zz'"] {
        let src = format!("class C {{ int value = {literal}\n; int healthy = 1; }}");
        for mode in [ParseMode::Full, ParseMode::Chameleon] {
            let parsed = parse(&src, mode);
            assert_eq!(
                parsed.errors().len(),
                1,
                "{literal:?} {mode:?}: {:?}",
                parsed.errors()
            );
            assert_eq!(parsed.errors()[0].range.slice(&src), Some(literal));
            assert_eq!(parsed.syntax().to_full_string(), src);
        }
    }
}

#[test]
fn missing_delimiters_are_reported_after_previous_token() {
    for (src, previous) in [
        ("void main() {\n  call()\n}", "call()"),
        ("enum E {\n A {}\n B, C;\n}", "A {}"),
        ("class C {\n int field\n}", "field"),
    ] {
        let parsed = parse(src, ParseMode::Full);
        assert_eq!(parsed.errors().len(), 1, "{src}: {:?}", parsed.errors());
        let expected = src.find(previous).expect("previous token") + previous.len();
        assert_eq!(parsed.errors()[0].range.start().as_u32() as usize, expected);
        assert_eq!(parsed.syntax().to_full_string(), src);
    }
}

#[test]
fn invalid_qualified_creation_and_explicit_field_type_arguments() {
    for src in [
        "class C { Object x = obj.new Outer.Inner(); }",
        "class C { Object x = obj.<String>field.toString(); }",
    ] {
        let parsed = parse(src, ParseMode::Full);
        assert!(!parsed.ok(), "{src}");
        assert_eq!(parsed.syntax().to_full_string(), src);
    }
    for src in [
        "class C { Object x = obj.new Inner<String>(); }",
        "class C { Object x = obj.<String>method(); }",
    ] {
        let parsed = parse(src, ParseMode::Full);
        assert!(parsed.ok(), "{src}: {:?}", parsed.errors());
    }
}

#[test]
fn yield_invocations_without_a_possible_yield_operand_parse_as_calls() {
    let src = "class C { void f() { yield(); yield(1, 2).toString(); \
        int x = switch (n) { default -> { yield (1 + 2); } }; } }";
    let parsed = parse(src, ParseMode::Full);
    assert!(parsed.ok(), "{:?}", parsed.errors());
    assert_eq!(parsed.syntax().to_full_string(), src);
    assert_eq!(
        parsed
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::YieldStmt)
            .count(),
        1
    );
}

#[test]
fn broken_member_recovers_and_parses_subsequent_valid_members() {
    let src = r#"
public class BrokenRecovery {
    private int broken = ;
    public @@@ garbage here;

    public String healthyAfterBrokenField(int count) {
        return "ok:" + count;
    }

    void brokenStmtMethod() {
        int x = 1 + ;
        String s = "unterminated string on this line
        int recovered = 42;
    }

    public int healthyAfterBrokenMethod(int a, int b) {
        return a + b;
    }
}
"#;
    let parsed = parse(src, ParseMode::Full);
    // Must report errors (not vacuous) AND stay 100% lossless!
    assert!(!parsed.ok(), "broken corpus must report syntax errors");
    assert_eq!(parsed.syntax().to_full_string(), src);

    let Some(SourceFile::CompilationUnit(cu)) = parsed.tree() else {
        panic!("expected CompilationUnit");
    };
    let TypeDecl::Class(cls) = cu.type_decls().next().expect("class") else {
        panic!("expected ClassDecl");
    };
    let method_names: Vec<String> = cls
        .body()
        .expect("class body")
        .members()
        .filter_map(|m| match m {
            MemberDecl::Method(md) => md.name().map(|t| t.text().to_owned()),
            _ => None,
        })
        .collect();

    assert!(
        method_names.contains(&"healthyAfterBrokenField".to_owned()),
        "parser failed to recover member after broken field; got {method_names:?}"
    );
    assert!(
        method_names.contains(&"healthyAfterBrokenMethod".to_owned()),
        "parser failed to recover member after broken method; got {method_names:?}"
    );
}

#[test]
fn malformed_parameter_brace_keeps_following_member_in_class() {
    let src = concat!(
        "public class BrokenParam {\n",
        "    void bad( { int y = 2; }\n",
        "    int b = 2;\n",
        "}\n",
    );
    for mode in [ParseMode::Full, ParseMode::Chameleon] {
        let parsed = parse(src, mode);
        assert!(
            !parsed.ok(),
            "{mode:?}: malformed source must report errors"
        );
        assert_eq!(parsed.syntax().to_full_string(), src, "{mode:?}");
        let Some(SourceFile::CompilationUnit(cu)) = parsed.tree() else {
            panic!("expected CompilationUnit in {mode:?}")
        };
        let type_decls: Vec<_> = cu.type_decls().collect();
        assert_eq!(type_decls.len(), 1, "{mode:?}: class body closed early");
        let TypeDecl::Class(cls) = &type_decls[0] else {
            panic!("expected ClassDecl in {mode:?}")
        };
        let members: Vec<_> = cls.body().expect("class body").members().collect();
        assert!(
            members.iter().any(|member| matches!(
                member,
                MemberDecl::Method(method)
                    if method.name().is_some_and(|name| name.text() == "bad")
            )),
            "{mode:?}: lost malformed method declaration; got {members:?}"
        );
        assert_eq!(
            members
                .iter()
                .filter(|member| matches!(member, MemberDecl::Field(_)))
                .count(),
            1,
            "{mode:?}: following field escaped the class; got {members:?}"
        );
    }
}

#[test]
fn roslyn_leading_and_trailing_trivia_attachment() {
    let src = concat!(
        "class TriviaDemo {\n",
        "    int first = 1; // trailing on first\n",
        "    /** Javadoc for second */\n",
        "    /// Markdown doc for second\n",
        "    int second = 2;\n",
        "}\n",
        "// trailing EOF comment",
    );

    let parsed = parse(src, ParseMode::Full);
    assert!(parsed.ok(), "errors: {:?}", parsed.errors());
    assert_eq!(parsed.syntax().to_full_string(), src);

    let Some(SourceFile::CompilationUnit(cu)) = parsed.tree() else {
        panic!("expected CompilationUnit");
    };
    let TypeDecl::Class(cls) = cu.type_decls().next().expect("class") else {
        panic!("expected ClassDecl");
    };
    let members: Vec<_> = cls.body().expect("body").members().collect();
    assert_eq!(members.len(), 2);

    // Trailing comment on line 2 attaches to `;` of `first`, NOT to `second`!
    let first_semi = members[0].syntax().last_token().expect("first semi");
    assert_eq!(first_semi.kind(), SyntaxKind::Semi);
    let first_trailing: Vec<_> = first_semi
        .trailing_trivia()
        .into_iter()
        .map(|t| (t.kind(), t.text().to_owned()))
        .collect();
    assert_eq!(
        first_trailing,
        vec![
            (SyntaxKind::Whitespace, " ".to_owned()),
            (SyntaxKind::LineComment, "// trailing on first".to_owned()),
            (SyntaxKind::Newline, "\n".to_owned()),
        ]
    );

    // Javadoc + Markdown Javadoc on lines 3-4 attach as leading trivia of `second`'s first token!
    let second_first_tok = members[1].syntax().first_token().expect("second first tok");
    assert_eq!(second_first_tok.kind(), SyntaxKind::IntKw);
    let second_leading_kinds: Vec<_> = second_first_tok
        .leading_trivia()
        .into_iter()
        .map(|t| t.kind())
        .collect();
    assert!(
        second_leading_kinds.contains(&SyntaxKind::DocComment),
        "Javadoc must attach to `second` leading trivia: {second_leading_kinds:?}"
    );
    assert!(
        second_leading_kinds.contains(&SyntaxKind::MarkdownDocComment),
        "Markdown Javadoc must attach to `second` leading trivia: {second_leading_kinds:?}"
    );

    // Trimmed `text_range()` of `second` excludes its leading Javadoc and trailing newline!
    let second_trimmed = members[1]
        .syntax()
        .text_range()
        .slice(src)
        .expect("valid slice");
    assert_eq!(second_trimmed, "int second = 2;");
}

#[test]
fn non_ascii_cjk_and_emoji_syntax_error_renders_accurately() {
    let src = "class 测试 { String s = \"中文🚀\"; int broken = ; }\n";
    let parsed = parse(src, ParseMode::Full);
    assert!(!parsed.ok());
    assert_eq!(parsed.syntax().to_full_string(), src);

    let file = FileId::new(1);
    let diag = parsed.errors()[0].to_diagnostic(file);
    let line_index = LineIndex::new(src);
    let source_view = SingleFileSource::new(file, "Test.java", src, &line_index);
    let rendered = render_diagnostic(&diag, &source_view, RenderOptions::plain());
    assert!(
        rendered.contains("Test.java:1:"),
        "expected file:line header in rendered diagnostic:\n{rendered}"
    );
    assert!(
        rendered.contains("中文🚀"),
        "expected non-ASCII source line preserved:\n{rendered}"
    );
}

#[test]
fn node_cache_is_strictly_bounded_for_long_lived_lsp() {
    let mut cache = NodeCache::new();
    for i in 0..10_000u32 {
        let short_ident = format!("id_{i}");
        let _ = cache.token(SyntaxKind::Ident, &short_ident, Vec::new(), Vec::new());
        let short_ws = format!("// c{i}");
        let _ = cache.trivia(SyntaxKind::LineComment, &short_ws);
        // Large strings are never cached.
        let big = "x".repeat(128);
        let _ = cache.token(SyntaxKind::StringLiteral, &big, Vec::new(), Vec::new());
    }
    assert!(
        cache.token_len() <= 4096,
        "token cache grew unbounded: {}",
        cache.token_len()
    );
    assert!(
        cache.trivia_len() <= 1024,
        "trivia cache grew unbounded: {}",
        cache.trivia_len()
    );
}

#[test]
fn decoupled_event_stream_supports_custom_tree_sink() {
    struct CountingSink {
        nodes: usize,
        tokens: usize,
        lazy_blocks: usize,
    }

    impl TreeSink for CountingSink {
        fn start_node(&mut self, _kind: SyntaxKind) {
            self.nodes += 1;
        }
        fn token(&mut self, _kind: SyntaxKind, _n_raw_tokens: u8) {
            self.tokens += 1;
        }
        fn lazy_block_content(&mut self, _n_raw_tokens: usize) {
            self.lazy_blocks += 1;
        }
        fn finish_node(&mut self) {}
        fn error(&mut self, _message: String) {}
    }

    let src = "public class Demo { void a() { int x = 1; } void b() { int y = 2; } }";
    let mut sink = CountingSink {
        nodes: 0,
        tokens: 0,
        lazy_blocks: 0,
    };
    parse_into_sink(src, ParseMode::Chameleon, &mut sink);
    assert!(sink.nodes > 0);
    assert!(sink.tokens > 0);
    assert_eq!(
        sink.lazy_blocks, 2,
        "expected 2 Chameleon lazy block interiors"
    );
}

fn extract_class_and_members(
    src: &str,
    mode: ParseMode,
) -> (jux_syntax::Parse, jux_syntax::ast::ClassDecl, Vec<String>) {
    let parsed = parse(src, mode);
    assert!(
        parsed.ok(),
        "unexpected errors in {mode:?}: {:?}",
        parsed.errors()
    );
    assert_eq!(parsed.syntax().to_full_string(), src);

    let Some(SourceFile::CompilationUnit(cu)) = parsed.tree() else {
        panic!("expected CompilationUnit");
    };
    let TypeDecl::Class(cls) = cu.type_decls().next().expect("class") else {
        panic!("expected ClassDecl");
    };
    let member_names: Vec<String> = cls
        .body()
        .expect("class body")
        .members()
        .filter_map(|m| match m {
            MemberDecl::Method(md) => md.name().map(|t| t.text().to_owned()),
            MemberDecl::Field(fd) => fd
                .syntax()
                .descendants()
                .find(|n| n.kind() == SyntaxKind::VarDeclarator)
                .and_then(|n| n.first_token())
                .map(|t| t.text().to_owned()),
            _ => None,
        })
        .collect();
    (parsed, cls, member_names)
}

#[test]
fn empty_lists_allow_a_single_trailing_comma_but_not_a_missing_first_element() {
    for src in [
        "@A({,}) class C { int[] x = {,}; int[] y = new int[] {,}; }",
        "enum E {,} enum F {,; int x;}",
    ] {
        for mode in [ParseMode::Full, ParseMode::Chameleon] {
            let parsed = parse(src, mode);
            assert!(parsed.ok(), "{src}: {:?}", parsed.errors());
            assert_eq!(parsed.syntax().to_full_string(), src);
        }
    }
    for src in [
        "enum E {,A}",
        "enum E {,,}",
        "class C { int[] a={,1}; }",
        "@A({,,}) class C {}",
    ] {
        assert!(!parse(src, ParseMode::Full).ok(), "{src}");
    }
}

#[test]
fn initializer_budget_characterizes_nested_array_initializers() {
    let src = r"
public class NestedArrayInits {
    private int[][] fieldMatrix = { { 1, 2 }, { 3, 4 } };

    public int[][] buildMatrix() {
        int[][] local = new int[][] { { 5, 6 }, { 7 } };
        return local;
    }

    public int subsequentMember() {
        return 42;
    }
}
";

    let (_full, full_cls, full_members) = extract_class_and_members(src, ParseMode::Full);
    let full_array_inits = full_cls
        .syntax()
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::ArrayInit)
        .count();
    assert!(
        full_array_inits >= 6,
        "expected nested ArrayInit nodes in Full mode, got {full_array_inits}"
    );
    assert!(full_members.contains(&"fieldMatrix".to_owned()));
    assert!(full_members.contains(&"buildMatrix".to_owned()));
    assert!(full_members.contains(&"subsequentMember".to_owned()));

    let (_cham, cham_cls, cham_members) = extract_class_and_members(src, ParseMode::Chameleon);
    let cham_field = cham_cls
        .body()
        .expect("class body")
        .members()
        .next()
        .expect("field member");
    assert!(
        cham_field
            .syntax()
            .descendants()
            .any(|n| n.kind() == SyntaxKind::ArrayInit),
        "field initializer should keep ArrayInit in Chameleon mode"
    );
    assert!(
        cham_cls
            .syntax()
            .descendants()
            .any(|n| n.kind() == SyntaxKind::LazyBlock),
        "method body should be deferred into LazyBlock in Chameleon mode"
    );
    assert!(cham_members.contains(&"subsequentMember".to_owned()));
}

#[test]
fn initializer_budget_characterizes_nested_annotation_values() {
    let src = r#"
@Outer(@Inner("top"))
public class NestedAnnotationValues {
    @Outer(value = @Inner(name = "field"))
    private int annotatedField = 1;

    @Outer(@Inner("method"))
    public void annotatedMethod() {}

    public int subsequentMember() {
        return 7;
    }
}
"#;

    for mode in [ParseMode::Full, ParseMode::Chameleon] {
        let (_parsed, cls, members) = extract_class_and_members(src, mode);
        let ann_count = cls
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::Annotation)
            .count();
        assert!(
            ann_count >= 6,
            "expected nested Annotation nodes in {mode:?}, got {ann_count}"
        );
        assert!(
            cls.syntax()
                .descendants()
                .any(|n| n.kind() == SyntaxKind::AnnotationArgList),
            "expected AnnotationArgList in {mode:?}"
        );
        assert!(
            cls.syntax()
                .descendants()
                .any(|n| n.kind() == SyntaxKind::AnnotationElemPair),
            "expected AnnotationElemPair in {mode:?}"
        );
        assert!(members.contains(&"annotatedField".to_owned()));
        assert!(members.contains(&"annotatedMethod".to_owned()));
        assert!(members.contains(&"subsequentMember".to_owned()));
    }
}

#[test]
fn initializer_budget_characterizes_annotation_array_values() {
    let src = r#"
@Tags({ @Tag("alpha"), @Tag("beta") })
public class AnnotationArrayValues {
    @Matrix(rows = { @Row({ 1, 2 }), @Row({ 3, 4 }) })
    private int matrixField = 0;

    public String subsequentMember() {
        return "ok";
    }
}
"#;

    for mode in [ParseMode::Full, ParseMode::Chameleon] {
        let (_parsed, cls, members) = extract_class_and_members(src, mode);
        let arr_init_count = cls
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::AnnotationArrayInit)
            .count();
        assert!(
            arr_init_count >= 4,
            "expected AnnotationArrayInit nodes in {mode:?}, got {arr_init_count}"
        );
        assert!(
            cls.syntax()
                .descendants()
                .any(|n| n.kind() == SyntaxKind::AnnotationElemPair),
            "expected AnnotationElemPair in {mode:?}"
        );
        assert!(members.contains(&"matrixField".to_owned()));
        assert!(members.contains(&"subsequentMember".to_owned()));
    }
}

#[test]
fn custom_sink_reports_lexical_errors() {
    struct DiagnosticSink {
        range_errors: Vec<(String, u32, u32)>,
        other_errors: Vec<String>,
    }

    impl TreeSink for DiagnosticSink {
        fn start_node(&mut self, _kind: SyntaxKind) {}
        fn token(&mut self, _kind: SyntaxKind, _n_raw_tokens: u8) {}
        fn lazy_block_content(&mut self, _n_raw_tokens: usize) {}
        fn finish_node(&mut self) {}
        fn error(&mut self, message: String) {
            self.other_errors.push(message);
        }
        fn error_at(&mut self, message: String, offset: u32) {
            self.other_errors.push(format!("{message}@{offset}"));
        }
        fn error_range(&mut self, message: String, start: u32, end: u32) {
            self.range_errors.push((message, start, end));
        }
    }

    struct ErrorOnlySink {
        messages: Vec<String>,
    }

    impl TreeSink for ErrorOnlySink {
        fn start_node(&mut self, _kind: SyntaxKind) {}
        fn token(&mut self, _kind: SyntaxKind, _n_raw_tokens: u8) {}
        fn lazy_block_content(&mut self, _n_raw_tokens: usize) {}
        fn finish_node(&mut self) {}
        fn error(&mut self, message: String) {
            self.messages.push(message);
        }
    }

    let src = concat!(
        "class 测试 {\n",
        "  String s = \"unterminated\n",
        "  char c = '\\u00zz';\n",
        "  int n = #;\n",
        "}\n",
    );
    let mut sink = DiagnosticSink {
        range_errors: Vec::new(),
        other_errors: Vec::new(),
    };
    parse_into_sink(src, ParseMode::Full, &mut sink);

    let lexical_messages = [
        "malformed unicode escape sequence",
        "unterminated string literal",
        "unterminated text block literal",
        "unterminated character literal",
        "unterminated block comment",
        "unterminated token",
        "malformed literal",
        "unexpected character",
    ];
    let parsed = parse(src, ParseMode::Full);
    let expected: Vec<(String, u32, u32)> = parsed
        .errors()
        .iter()
        .filter(|error| lexical_messages.contains(&error.message.as_str()))
        .map(|error| {
            (
                error.message.clone(),
                error.range.start().as_u32(),
                error.range.end().as_u32(),
            )
        })
        .collect();
    assert!(
        expected.len() >= 3,
        "fixture must produce lexical diagnostics, got {:?}",
        parsed.errors()
    );
    assert_eq!(sink.range_errors, expected);
    for (_, start, end) in &sink.range_errors {
        assert!(start < end, "lexical error range must be non-empty");
        assert!(
            src.get(*start as usize..*end as usize).is_some(),
            "range {start}..{end} must align to source bytes"
        );
    }

    // Sinks implementing only `error` still observe lexical diagnostics via the default path.
    let mut fallback = ErrorOnlySink {
        messages: Vec::new(),
    };
    parse_into_sink(src, ParseMode::Full, &mut fallback);
    assert!(
        fallback
            .messages
            .iter()
            .any(|message| message == "unexpected character"),
        "minimal sink missed lexical diagnostics: {:?}",
        fallback.messages
    );
}

#[test]
fn missing_required_types_report_targeted_diagnostics() {
    for (src, expected) in [
        ("class C extends {}", "expected type after extends"),
        ("class C implements {}", "expected type after implements"),
        ("class C permits {}", "expected type after permits"),
        (
            "class C { void m() throws {} }",
            "expected type after throws",
        ),
        (
            "class C<T extends> {}",
            "expected type after type parameter extends",
        ),
        (
            "class C<T extends Object &> {}",
            "expected type after type bound `&`",
        ),
        ("class C { Object o = new (); }", "expected type after new"),
        (
            "class C { java.util.List<? extends> x; }",
            "expected type after wildcard bound",
        ),
    ] {
        for mode in [ParseMode::Full, ParseMode::Chameleon] {
            let parsed = parse(src, mode);
            assert!(
                parsed
                    .errors()
                    .iter()
                    .any(|error| error.message == expected),
                "{src:?} {mode:?}: expected `{expected}`, got {:?}",
                parsed.errors()
            );
            assert_eq!(parsed.syntax().to_full_string(), src);
        }
    }
}

#[test]
fn reference_type_positions_reject_primitives_and_void() {
    for (src, expected) in [
        (
            "class C<T extends int> {}",
            "primitive type is not a valid reference type",
        ),
        (
            "class C<T extends void> {}",
            "void is not a valid reference type",
        ),
        (
            "class C { java.util.List<int> x; }",
            "primitive type is not a valid reference type",
        ),
        (
            "class C<T extends Object & int> {}",
            "primitive type is not a valid reference type",
        ),
        (
            "class C { void m() { boolean b = x instanceof void; } }",
            "void is not a valid reference type",
        ),
        (
            "class C { void m(void x) {} }",
            "parameter type cannot be void",
        ),
        ("class C { void x; }", "field type cannot be void"),
        (
            "class C { void m() { int.foo; } }",
            "expected `.class` or `::` after primitive type",
        ),
    ] {
        let parsed = parse(src, ParseMode::Full);
        assert!(
            parsed
                .errors()
                .iter()
                .any(|error| error.message == expected),
            "{src:?}: expected `{expected}`, got {:?}",
            parsed.errors()
        );
        assert_eq!(parsed.syntax().to_full_string(), src);
    }

    for src in [
        "class C { int[] x; java.util.List<int[]> y; void m() {} }",
        "class C { void m() { boolean b = x instanceof int; } }",
        "class C { void m() { boolean b = x instanceof byte; } }",
        "class C { void m() { boolean b = x instanceof int[]; } }",
        "class C { int.foo(); }",
    ] {
        let parsed = parse(src, ParseMode::Full);
        if src.contains("int.foo") {
            assert!(!parsed.ok(), "{src}");
        } else {
            assert!(parsed.ok(), "{src}: {:?}", parsed.errors());
        }
        assert_eq!(parsed.syntax().to_full_string(), src);
    }
}

#[test]
fn deeply_nested_malformed_input_is_bounded() {
    let depth = 1200usize;
    let nested_expr = format!(
        "class C {{ int x = {}0{}; }}",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    let nested = format!("{}String{}", "List<".repeat(depth), ">".repeat(depth));
    let nested_type = format!("class C {{ {nested}x; }}");
    for src in [&nested_expr, &nested_type] {
        for mode in [ParseMode::Full, ParseMode::Chameleon] {
            let parsed = parse(src, mode);
            assert!(
                parsed
                    .errors()
                    .iter()
                    .any(|error| error.message == "maximum nesting depth exceeded"),
                "{mode:?}: expected bounded nesting diagnostic, got {:?}",
                parsed.errors()
            );
            assert_eq!(parsed.syntax().to_full_string(), *src);
        }
    }
}

#[test]
fn seeded_malformed_snippets_parse_losslessly_without_panicking() {
    let base = "class C {\n  /** doc */\n  int x = 1; // tail\n  int[] a = {1, 2};\n}\n";
    let replacements = b"{}()[];,<>\"'/*\\#@\n ";
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut snippets = vec![
        "class C { /* unclosed".to_owned(),
        "class C { String s = \"unterminated; } // tail".to_owned(),
        "enum E { /* keep */ , }".to_owned(),
        "class C { int[] a = { /* keep */ , }; }".to_owned(),
        "class C { void f( { int x = ; } }".to_owned(),
        "\"\\u00zz\"; class C { # }".to_owned(),
    ];
    for _ in 0..48 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let base_len = u64::try_from(base.len()).expect("base length fits u64");
        let replacement_count =
            u64::try_from(replacements.len()).expect("replacement count fits u64");
        let index = usize::try_from(state % base_len).expect("index fits usize");
        let replacement_index =
            usize::try_from((state >> 32) % replacement_count).expect("replacement fits usize");
        let replacement = replacements[replacement_index];
        let mut bytes = base.as_bytes().to_vec();
        bytes[index] = replacement;
        snippets.push(String::from_utf8(bytes).expect("ASCII mutation stays UTF-8"));
    }
    for (idx, src) in snippets.iter().enumerate() {
        for mode in [ParseMode::Full, ParseMode::Chameleon] {
            let parsed = parse(src, mode);
            assert_eq!(
                parsed.syntax().to_full_string(),
                *src,
                "[{idx}] {mode:?} lost source bytes for {src:?}"
            );
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn proptest_arbitrary_utf8_round_trips_in_both_modes(src in ".*") {
        let full = parse(&src, ParseMode::Full);
        prop_assert_eq!(full.syntax().to_full_string(), src.as_str());

        let cham = parse(&src, ParseMode::Chameleon);
        prop_assert_eq!(cham.syntax().to_full_string(), src.as_str());
    }

    #[test]
    fn proptest_java_token_soup_round_trips_and_never_panics(
        tokens in prop::collection::vec(
            prop::sample::select(vec![
                "class", "interface", "record", "enum", "sealed", "non-sealed", "permits",
                "public", "private", "static", "final", "void", "int", "var", "yield", "when",
                "module", "open", "import", "package", "if", "else", "for", "while", "do",
                "switch", "case", "default", "try", "catch", "finally", "return", "throw",
                "new", "this", "super", "instanceof", "null", "true", "false", "_",
                "Foo", "bar", "x", "1", "3.14", "\"hi\"", "'a'", "\"\"\"\nhello\n\"\"\"",
                "(", ")", "{", "}", "[", "]", "<", ">", ">>", ">>>", ">=", ">>=", ">>>=",
                "->", "::", "...", ".", ",", ";", ":", "?", "@", "=", "==", "+", "-", "*", "/",
                "&&", "||", "&", "|", "!", "~", "++", "--", " ", "\n", "// c\n", "/// md\n",
                "/* bc */", "/** doc */", "\\u0063lass", "中文", "🚀",
            ]),
            0..64,
        )
    ) {
        let src = tokens.join(" ");
        let full = parse(&src, ParseMode::Full);
        prop_assert_eq!(full.syntax().to_full_string(), src.as_str());

        let cham = parse(&src, ParseMode::Chameleon);
        prop_assert_eq!(cham.syntax().to_full_string(), src.as_str());
    }
}
