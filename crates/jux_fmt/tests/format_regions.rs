//! Focused gates for `@formatter:off` line indentation and syntax-error recovery
//! around malformed method parameter lists.

use jux_fmt::{FormatOptions, StylePreset, format_source_checked};
use jux_syntax::{ParseMode, SyntaxElement, SyntaxKind, SyntaxNode, parse};

fn format_idempotent(src: &str, options: &FormatOptions) -> String {
    let first = format_source_checked(src, options)
        .unwrap_or_else(|error| panic!("first pass dropped comments: {error}\nSRC:\n{src}"));
    let second = format_source_checked(&first.output, options).unwrap_or_else(|error| {
        panic!(
            "second pass dropped comments: {error}\nOUT:\n{}",
            first.output
        )
    });
    assert_eq!(
        second.output, first.output,
        "formatter is not idempotent!\n--- FIRST PASS ---\n{}\n--- SECOND PASS ---\n{}",
        first.output, second.output
    );
    assert!(!second.changed, "second pass must report changed == false");
    first.output
}

fn non_trivia_tokens(root: &SyntaxNode) -> Vec<(SyntaxKind, String)> {
    root.descendants_with_tokens()
        .filter_map(|elem| match elem {
            SyntaxElement::Token(tok) if tok.kind() != SyntaxKind::Eof => {
                Some((tok.kind(), tok.text().to_owned()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn standalone_formatter_off_marker_preserves_original_indent_with_four_space_presets() {
    let src = concat!(
        "public class Matrix {\n",
        "  int   before=1;\n",
        "  // @formatter:off\n",
        "  int   rawA=   10;\n",
        "  int   rawB =      20;\n",
        "  // @formatter:on\n",
        "  int   after=2;\n",
        "\n",
        "  void build() {\n",
        "    int   x=1;\n",
        "    // @formatter:off\n",
        "    int   raw=   2;\n",
        "    // @formatter:on\n",
        "    int   y=3;\n",
        "  }\n",
        "}\n",
    );

    for preset in [StylePreset::Palantir, StylePreset::Standard] {
        let opts = FormatOptions::from_preset(preset);
        let out = format_idempotent(src, &opts);
        let lines: Vec<&str> = out.lines().collect();

        let class_off = lines
            .iter()
            .position(|line| *line == "  // @formatter:off")
            .unwrap_or_else(|| {
                panic!("class @formatter:off marker was re-indented under {preset:?}:\n{out}")
            });
        assert_eq!(lines[class_off + 1], "  int   rawA=   10;", "{out}");
        assert_eq!(lines[class_off + 2], "  int   rawB =      20;", "{out}");
        assert_eq!(lines[class_off + 3], "  // @formatter:on", "{out}");

        let method_off = lines
            .iter()
            .position(|line| *line == "    // @formatter:off")
            .unwrap_or_else(|| {
                panic!("method @formatter:off marker was re-indented under {preset:?}:\n{out}")
            });
        assert_eq!(lines[method_off + 1], "    int   raw=   2;", "{out}");
        assert_eq!(lines[method_off + 2], "    // @formatter:on", "{out}");

        assert!(lines.contains(&"    int before = 1;"), "{out}");
        assert!(lines.contains(&"    int after = 2;"), "{out}");
        assert!(lines.contains(&"        int x = 1;"), "{out}");
        assert!(lines.contains(&"        int y = 3;"), "{out}");
    }
}

#[test]
fn standalone_formatter_off_marker_preserves_zero_crlf_comment_only_and_unclosed_indent() {
    let opts = FormatOptions::from_preset(StylePreset::Palantir);

    let column_zero = concat!(
        "class Zero {\n",
        "// @formatter:off\n",
        "int   raw=   1;\n",
        "// @formatter:on\n",
        "int   after=2;\n",
        "}\n",
    );
    let out = format_idempotent(column_zero, &opts);
    let lines: Vec<&str> = out.lines().collect();
    let off = lines
        .iter()
        .position(|line| *line == "// @formatter:off")
        .unwrap_or_else(|| panic!("zero-indent marker changed:\n{out}"));
    assert_eq!(lines[off + 1], "int   raw=   1;", "{out}");
    assert_eq!(lines[off + 2], "// @formatter:on", "{out}");
    assert!(lines.contains(&"    int after = 2;"), "{out}");

    let crlf = concat!(
        "class Crlf {\r\n",
        "  // @formatter:off\r\n",
        "  int   raw=   1;\r\n",
        "  // @formatter:on\r\n",
        "  int   after=2;\r\n",
        "}\r\n",
    );
    let out = format_idempotent(crlf, &opts);
    assert!(
        out.contains("  // @formatter:off\r\n  int   raw=   1;\r\n  // @formatter:on\r\n"),
        "CRLF protected block was re-indented:\n{out}"
    );
    assert!(out.contains("    int after = 2;\r\n"), "{out}");

    let comment_only = concat!(
        "class CommentOnly {\n",
        "  // @formatter:off\n",
        "  // raw   comment   spacing\n",
        "  // @formatter:on\n",
        "  int   after=1;\n",
        "}\n",
    );
    let out = format_idempotent(comment_only, &opts);
    assert!(
        out.contains("  // @formatter:off\n  // raw   comment   spacing\n  // @formatter:on\n"),
        "comment-only protected block was re-indented:\n{out}"
    );
    assert!(out.contains("    int after = 1;"), "{out}");

    let unclosed = concat!(
        "class Open {\n",
        "  int   before=1;\n",
        "  // @formatter:off\n",
        "  int   raw=   2;\n",
        "}\n",
    );
    let out = format_idempotent(unclosed, &opts);
    assert!(out.contains("    int before = 1;\n"), "{out}");
    assert!(
        out.contains("\n  // @formatter:off\n  int   raw=   2;\n}\n"),
        "unclosed protected block lost its original indentation:\n{out}"
    );
}

#[test]
fn malformed_method_brace_keeps_following_class_member_indented_and_preserves_tokens() {
    let src = concat!(
        "public class Broken {\n",
        "    void bad( { int y = 2; }\n",
        "    int b = 2;\n",
        "}\n",
    );
    let input_tokens = non_trivia_tokens(&parse(src, ParseMode::Full).syntax());

    for preset in [
        StylePreset::Google,
        StylePreset::Palantir,
        StylePreset::Standard,
    ] {
        let opts = FormatOptions::from_preset(preset);
        let first = format_source_checked(src, &opts)
            .unwrap_or_else(|error| panic!("first pass dropped comments: {error}\n{src}"));
        assert!(
            first.syntax_error_count > 0,
            "fixture must report syntax errors under {preset:?}"
        );
        let second = format_source_checked(&first.output, &opts).unwrap_or_else(|error| {
            panic!("second pass dropped comments: {error}\n{}", first.output)
        });
        assert_eq!(
            second.output, first.output,
            "formatter is not idempotent under {preset:?}!\n--- FIRST PASS ---\n{}\n--- SECOND PASS ---\n{}",
            first.output, second.output
        );
        let out = &first.output;

        let expected_b = format!("{}int b = 2;", " ".repeat(opts.indent_width));
        assert!(
            out.lines().any(|line| line == expected_b.as_str()),
            "following field `{expected_b}` is missing or flush left under {preset:?}:\n{out}"
        );
        assert!(
            out.contains("void bad( {"),
            "malformed method signature was lost under {preset:?}:\n{out}"
        );

        let reparsed = parse(out, ParseMode::Full);
        assert_eq!(reparsed.syntax().to_full_string(), *out);
        assert_eq!(
            non_trivia_tokens(&reparsed.syntax()),
            input_tokens,
            "token stream changed under {preset:?}:\n{out}"
        );
        assert_eq!(
            reparsed.syntax().kind(),
            SyntaxKind::CompilationUnit,
            "class body closed early under {preset:?}:\n{out}"
        );
        let class_body = reparsed
            .syntax()
            .descendants()
            .find(|node| node.kind() == SyntaxKind::ClassBody)
            .unwrap_or_else(|| panic!("missing ClassBody under {preset:?}:\n{out}"));
        let body_kinds: Vec<SyntaxKind> = class_body.children().map(|node| node.kind()).collect();
        assert_eq!(
            body_kinds,
            vec![SyntaxKind::MethodDecl, SyntaxKind::FieldDecl],
            "unexpected class members under {preset:?}:\n{out}"
        );
        assert!(
            !reparsed
                .syntax()
                .children()
                .any(|node| node.kind() == SyntaxKind::FieldDecl),
            "field escaped the class under {preset:?}:\n{out}"
        );
    }
}

#[test]
fn malformed_parameter_brace_recovery_terminates_and_stays_lossless() {
    let opts = FormatOptions::from_preset(StylePreset::Palantir);
    let cases = [
        "class Pathological {\n    void bad( { int y = 2;\n    int b = 2;\n}\n",
        "class Pathological {\n    void bad( { } int b = 2;\n}\n",
        "class Pathological {\n    void bad( } int b = 2;\n}\n",
        "class Pathological {\n    void bad( { { int y = 2; } }\n    int b = 2;\n}\n",
        "class Pathological {\n    void bad( { int y = 2;\n",
    ];
    for src in cases {
        let tokens = non_trivia_tokens(&parse(src, ParseMode::Full).syntax());
        let checked = format_source_checked(src, &opts)
            .unwrap_or_else(|error| panic!("first pass dropped comments: {error}\n{src}"));
        let second = format_source_checked(&checked.output, &opts).unwrap_or_else(|error| {
            panic!(
                "second pass dropped comments: {error}\nOUT:\n{}",
                checked.output
            )
        });
        assert_eq!(
            second.output, checked.output,
            "formatter is not idempotent!\nSRC:\n{src}\nOUT:\n{}",
            checked.output
        );
        assert_eq!(
            non_trivia_tokens(&parse(&checked.output, ParseMode::Full).syntax()),
            tokens,
            "token stream changed!\nSRC:\n{src}\nOUT:\n{}",
            checked.output
        );
    }
}
