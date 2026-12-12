//! Non-ASCII golden tests (Chinese + 4-byte Emoji) and TTY rendering /
//! `CodeFix` contract tests for `jux_diagnostics`.

use std::fmt;

use jux_base::{FileId, LineIndex, LspPosition, Utf8Offset, Utf8Range, Utf16Offset, Utf16Range};
use jux_diagnostics::{
    Applicability, ApplyEditError, CodeFix, Diagnostic, FileSpan, FileTextEdit, RenderOptions,
    Severity, SingleFileSource, SourceFileView, SourceLookup, TextEdit, apply_text_edits,
    render_diagnostic, write_diagnostic,
};

#[test]
fn non_ascii_golden_chinese_and_four_byte_emoji_alignment_and_codefix() {
    // Contract 4 golden scenario:
    // Chinese characters (3 UTF-8 bytes, 1 UTF-16 unit, 2 terminal cols each)
    // and a 4-byte Emoji 🚀 (4 UTF-8 bytes, 2 UTF-16 surrogate units, 2 terminal cols)
    // placed on the same line BEFORE the diagnostic target token `badToken`.
    let source = concat!(
        "class Demo {\n",
        "    String msg = \"你好🚀\"; badToken();\n",
        "}\n",
    );
    let line_index = LineIndex::new(source);
    let file_id = FileId::new(0);

    // Locate `badToken` in canonical UTF-8 first to verify both external coordinate systems.
    let token = "badToken";
    let token_start_byte = source.find(token).expect("token exists");
    let expected_utf8_range = Utf8Range::new(
        Utf8Offset::try_from_usize(token_start_byte).expect("fits"),
        Utf8Offset::try_from_usize(token_start_byte + token.len()).expect("fits"),
    );

    // 1. Simulate `jux-javacd` receiving UTF-16 offsets from `javax.tools.Diagnostic`:
    // Line 0: "class Demo {\n" -> 13 UTF-16 units
    // Line 1 prefix: `    String msg = "` (18) + `你` (1) + `好` (1) + `🚀` (2) + `"; ` (3) = 25 UTF-16 units
    // Document UTF-16 start = 13 + 25 = 38, end = 38 + 8 = 46.
    let javac_utf16_range = Utf16Range::new(Utf16Offset::new(38), Utf16Offset::new(46));
    let from_javac = line_index
        .utf16_range_to_utf8(javac_utf16_range)
        .expect("javac UTF-16 range converts cleanly");
    assert_eq!(from_javac, expected_utf8_range);
    assert_eq!(from_javac.slice(source), Some("badToken"));

    // 2. Simulate LSP JSON-RPC receiving `(line = 1, utf16_col = 25..33)`:
    let from_lsp_start = line_index
        .lsp_to_utf8(LspPosition::new(1, 25))
        .expect("LSP start converts cleanly");
    let from_lsp_end = line_index
        .lsp_to_utf8(LspPosition::new(1, 33))
        .expect("LSP end converts cleanly");
    let from_lsp = Utf8Range::new(from_lsp_start, from_lsp_end);
    assert_eq!(from_lsp, expected_utf8_range);

    // 3. Build unified Diagnostic + Safe CodeFix anchored to the converted UTF-8 range.
    let fix = CodeFix::safe(
        "replace `badToken` with `goodToken`",
        vec![FileTextEdit::replace(file_id, from_javac, "goodToken")],
    );
    let diagnostic = Diagnostic::error(
        "javac/cant-resolve-symbol",
        "cannot find symbol `badToken`",
        FileSpan::new(file_id, from_javac),
    )
    .with_primary_label("not found in this scope")
    .with_fix(fix);

    // 4. Verify TTY rendering aligns `^^^^^^^^` directly under `badToken` using display columns:
    // `    String msg = "` = 18 cols
    // `你` = 2 cols (20)
    // `好` = 2 cols (22)
    // `🚀` = 2 cols (24)
    // `"; ` = 3 cols (27)
    // => 27 leading spaces followed by 8 carets `^^^^^^^^`.
    let sources = SingleFileSource::new(file_id, "src/Demo.java", source, &line_index);
    let rendered = render_diagnostic(&diagnostic, &sources, RenderOptions::plain());

    let expected_rendered = concat!(
        "error[javac/cant-resolve-symbol]: cannot find symbol `badToken`\n",
        " --> src/Demo.java:2:25\n",
        "  |\n",
        "2 |     String msg = \"你好🚀\"; badToken();\n",
        "  |                            ^^^^^^^^ not found in this scope\n",
        "  |\n",
        "  = help: replace `badToken` with `goodToken`\n",
    );
    assert_eq!(rendered, expected_rendered);

    // Double-check the exact visual padding count programmatically.
    let caret_line = rendered
        .lines()
        .find(|line| line.contains("^^^^^^^^"))
        .expect("caret line present");
    let after_pipe = caret_line.split_once("| ").expect("gutter separator").1;
    let leading_spaces = after_pipe.bytes().take_while(|&b| b == b' ').count();
    assert_eq!(
        leading_spaces, 27,
        "expected 27 display columns before `badToken`"
    );

    // 5. Apply CodeFix edits and verify zero offset drift.
    let edits: Vec<TextEdit> = diagnostic.fixes[0]
        .edits
        .iter()
        .map(|fe| fe.edit.clone())
        .collect();
    let fixed = apply_text_edits(source, &edits).expect("fix applies cleanly");
    assert_eq!(
        fixed,
        concat!(
            "class Demo {\n",
            "    String msg = \"你好🚀\"; goodToken();\n",
            "}\n",
        )
    );
}

#[test]
fn joined_emoji_caret_and_tabs_agree() {
    use unicode_width::UnicodeWidthStr;

    assert_eq!("👩‍💻".width(), 2);
    for (prefix, rendered_prefix, tab_width, columns) in [
        ("👩‍💻\t", "👩‍💻  ", 4, 4),
        ("👩‍💻\t", "👩‍💻      ", 8, 8),
        ("👩‍💻\t", "👩‍💻 ", 0, 3),
        ("1️⃣", "1️⃣", 4, 2),
        ("✈️", "✈️", 4, 2),
        ("e\u{301}", "e\u{301}", 4, 1),
        ("中", "中", 4, 2),
        ("abc", "abc", 4, 3),
        ("", "", 4, 0),
        ("👩‍💻\u{1}\t", "👩‍💻\\x01  ", 4, 8),
    ] {
        let source = format!("first\n\n{prefix}badToken");
        let index = LineIndex::new(&source);
        let file = FileId::new(0);
        let start = source.find("badToken").expect("token exists");
        let range = Utf8Range::new(
            Utf8Offset::try_from_usize(start).expect("fits"),
            Utf8Offset::try_from_usize(start + 8).expect("fits"),
        );
        let diag =
            Diagnostic::error("test", "test", FileSpan::new(file, range)).with_fix(CodeFix::safe(
                "replace",
                vec![FileTextEdit::replace(file, range, "goodToken")],
            ));
        let sources = SingleFileSource::new(file, "test.java", &source, &index);
        let rendered = render_diagnostic(
            &diag,
            &sources,
            RenderOptions::plain().with_tab_width(tab_width),
        );
        assert!(
            rendered.contains(&format!("3 | {rendered_prefix}badToken\n")),
            "{rendered}"
        );
        assert!(
            rendered.contains(&format!("  | {}^^^^^^^^\n", " ".repeat(columns))),
            "{rendered}"
        );
        let edits: Vec<_> = diag.fixes[0]
            .edits
            .iter()
            .map(|edit| edit.edit.clone())
            .collect();
        assert_eq!(
            apply_text_edits(&source, &edits).expect("fix applies"),
            format!("first\n\n{prefix}goodToken")
        );
        assert_eq!(
            index.utf8_to_lsp(range.start()),
            Some(LspPosition::new(
                2,
                u32::try_from(prefix.encode_utf16().count()).expect("prefix length fits"),
            ))
        );
    }

    let source = "👩‍💻\tbadToken\n👩‍💻\tend";
    let index = LineIndex::new(source);
    let file = FileId::new(0);
    let start = source.find("badToken").expect("token exists");
    let end = source.find("end").expect("end exists");
    let range = Utf8Range::new(
        Utf8Offset::try_from_usize(start).expect("fits"),
        Utf8Offset::try_from_usize(end).expect("fits"),
    );
    let diag = Diagnostic::error("test", "test", FileSpan::new(file, range));
    let sources = SingleFileSource::new(file, "test.java", source, &index);
    let rendered = render_diagnostic(&diag, &sources, RenderOptions::plain());
    assert!(
        rendered.contains("1 | 👩‍💻  badToken\n  |     ^^^^^^^^\n"),
        "{rendered}"
    );
    assert!(rendered.contains("2 | 👩‍💻  end\n  | ^^^^\n"), "{rendered}");
}

#[test]
fn tty_renderer_expands_tabs_consistently_with_non_ascii_prefix() {
    let source = "\t// 注释🚀\n\tfoo();";
    let line_index = LineIndex::new(source);
    let file_id = FileId::new(1);
    let foo_start = source.find("foo").expect("foo exists");
    let range = Utf8Range::new(
        Utf8Offset::try_from_usize(foo_start).expect("fits"),
        Utf8Offset::try_from_usize(foo_start + 3).expect("fits"),
    );

    let diag = Diagnostic::warning("lint/demo", "demo warning", FileSpan::new(file_id, range));
    let sources = SingleFileSource::new(file_id, "Tab.java", source, &line_index);
    let rendered = render_diagnostic(&diag, &sources, RenderOptions::plain().with_tab_width(4));

    let expected = concat!(
        "warning[lint/demo]: demo warning\n",
        " --> Tab.java:2:2\n",
        "  |\n",
        "2 |     foo();\n",
        "  |     ^^^\n",
        "  |\n",
    );
    assert_eq!(rendered, expected);
}

#[test]
fn tty_renderer_handles_multiline_related_spans_notes_and_ansi() {
    struct TwoFileSources<'a> {
        a: (FileId, SourceFileView<'a>),
        b: (FileId, SourceFileView<'a>),
    }

    impl SourceLookup for TwoFileSources<'_> {
        fn source(&self, file_id: FileId) -> Option<SourceFileView<'_>> {
            if file_id == self.a.0 {
                Some(self.a.1)
            } else if file_id == self.b.0 {
                Some(self.b.1)
            } else {
                None
            }
        }
    }

    let text_a = "class A {\n    void run() {\n        int v = 1;\n    }\n}\n";
    let idx_a = LineIndex::new(text_a);
    let text_b = "interface B {\n    void run();\n}\n";
    let idx_b = LineIndex::new(text_b);

    let file_a = FileId::new(10);
    let file_b = FileId::new(20);

    let span_start = text_a.find("void run()").expect("method header");
    let span_end = text_a.find("int v = 1;").expect("body") + "int v = 1;".len();
    let primary = FileSpan::new(
        file_a,
        Utf8Range::new(
            Utf8Offset::try_from_usize(span_start).expect("fits"),
            Utf8Offset::try_from_usize(span_end).expect("fits"),
        ),
    );

    let rel_start = text_b.find("void run();").expect("interface method");
    let related = FileSpan::new(
        file_b,
        Utf8Range::new(
            Utf8Offset::try_from_usize(rel_start).expect("fits"),
            Utf8Offset::try_from_usize(rel_start + "void run();".len()).expect("fits"),
        ),
    );

    let diag = Diagnostic::new(
        "types/override-mismatch",
        Severity::Error,
        "incompatible override",
        primary,
    )
    .with_primary_label("method body conflicts with supertype")
    .with_related(related, "declared here in `B`")
    .with_note("see JLS §8.4.8.3");

    let sources = TwoFileSources {
        a: (file_a, SourceFileView::new("A.java", text_a, &idx_a)),
        b: (file_b, SourceFileView::new("B.java", text_b, &idx_b)),
    };

    let plain = render_diagnostic(&diag, &sources, RenderOptions::plain());
    assert!(plain.contains("--> A.java:2:5"));
    assert!(plain.contains("--> B.java:2:5"));
    assert!(plain.contains("----------- declared here in `B`"));
    assert!(plain.contains("= note: see JLS §8.4.8.3"));
    assert!(!plain.contains('\x1b'));

    let ansi = render_diagnostic(&diag, &sources, RenderOptions::ansi());
    assert!(ansi.contains("\x1b[1;31merror[types/override-mismatch]\x1b[0m"));
}

#[test]
fn tty_renderer_handles_zero_width_eof_and_trailing_newline_clamping() {
    let source = "int x = 1\n";
    let idx = LineIndex::new(source);
    let file_id = FileId::new(0);
    let sources = SingleFileSource::new(file_id, "Eof.java", source, &idx);

    // Zero-width EOF diagnostic
    let eof_diag = Diagnostic::error(
        "syntax/missing-semicolon",
        "expected `;`",
        FileSpan::new(file_id, Utf8Range::empty(idx.utf8_len())),
    );
    let eof_rendered = render_diagnostic(&eof_diag, &sources, RenderOptions::plain());
    assert!(eof_rendered.contains("--> Eof.java:2:1"));
    assert!(eof_rendered.contains('^'));

    // Span covering full line 0 including `\n` should not bleed onto line 2.
    let line0_full = idx.line_range_with_terminator(0).expect("line 0 exists");
    let line_diag = Diagnostic::warning(
        "lint/full-line",
        "full line",
        FileSpan::new(file_id, line0_full),
    );
    let line_rendered = render_diagnostic(&line_diag, &sources, RenderOptions::plain());
    assert!(line_rendered.contains("1 | int x = 1"));
    assert!(line_rendered.contains("^^^^^^^^^"));
    assert!(!line_rendered.contains("2 |"));
}

#[test]
fn apply_text_edits_supports_unsorted_adjacent_and_rejects_invalid() {
    let src = "你好🚀 world!";
    // Replace "你好" (0..6) with "Hello" and insert "!" at end (17..17).
    let edits = [
        TextEdit::insert(Utf8Offset::try_from_usize(src.len()).expect("fits"), "!"),
        TextEdit::replace(
            Utf8Range::new(Utf8Offset::new(0), Utf8Offset::new(6)),
            "Hello",
        ),
    ];
    let updated = apply_text_edits(src, &edits).expect("valid edits");
    assert_eq!(updated, "Hello🚀 world!!");

    // Reject overlapping edits.
    let overlapping = [
        TextEdit::replace(Utf8Range::new(Utf8Offset::new(0), Utf8Offset::new(10)), "a"),
        TextEdit::replace(Utf8Range::new(Utf8Offset::new(6), Utf8Offset::new(11)), "b"),
    ];
    assert!(matches!(
        apply_text_edits(src, &overlapping),
        Err(ApplyEditError::Overlapping { .. })
    ));

    // Reject ambiguous duplicate zero-width insertion at the same offset.
    let dup_insert = [
        TextEdit::insert(Utf8Offset::new(6), "A"),
        TextEdit::insert(Utf8Offset::new(6), "B"),
    ];
    assert!(matches!(
        apply_text_edits(src, &dup_insert),
        Err(ApplyEditError::Overlapping { .. })
    ));

    // Reject mid-UTF-8-char range.
    let mid_char = [TextEdit::delete(Utf8Range::new(
        Utf8Offset::new(1),
        Utf8Offset::new(4),
    ))];
    assert!(matches!(
        apply_text_edits(src, &mid_char),
        Err(ApplyEditError::InvalidCharBoundary { .. })
    ));

    // Reject out-of-bounds range.
    let oob = [TextEdit::delete(Utf8Range::new(
        Utf8Offset::new(0),
        Utf8Offset::new(999),
    ))];
    assert!(matches!(
        apply_text_edits(src, &oob),
        Err(ApplyEditError::OutOfBounds { .. })
    ));

    // Confirm Applicability variants exist as expected.
    let safe = CodeFix::safe("s", vec![]);
    let unsafe_fix = CodeFix::unsafe_fix("u", vec![]);
    let display = CodeFix::display_only("d", vec![]);
    assert_eq!(safe.applicability, Applicability::Safe);
    assert_eq!(unsafe_fix.applicability, Applicability::Unsafe);
    assert_eq!(display.applicability, Applicability::DisplayOnly);
}

#[cfg(feature = "serde")]
#[test]
fn serde_text_range_valid_wire_format_roundtrip() {
    let utf8_cases = [
        (3_u32, 11_u32),
        (0_u32, 0_u32),
        (7_u32, 7_u32),
        (u32::MAX, u32::MAX),
    ];
    for (start, end) in utf8_cases {
        let range = Utf8Range::new(Utf8Offset::new(start), Utf8Offset::new(end));
        let value = serde_json::to_value(range).expect("Utf8Range serializes to JSON value");
        assert_eq!(
            value,
            serde_json::json!({ "start": start, "end": end }),
            "Utf8Range wire format for ({start}, {end})"
        );

        let encoded = serde_json::to_string(&range).expect("Utf8Range serializes to JSON string");
        let decoded: Utf8Range =
            serde_json::from_str(&encoded).expect("Utf8Range round-trips from JSON");
        assert_eq!(decoded, range);

        let reversed_fields = format!(r#"{{"end":{end},"start":{start}}}"#);
        let from_reversed: Utf8Range = serde_json::from_str(&reversed_fields)
            .expect("Utf8Range deserializes regardless of JSON field order");
        assert_eq!(from_reversed, range);
    }

    let utf16_cases = [
        (38_u32, 46_u32),
        (0_u32, 0_u32),
        (7_u32, 7_u32),
        (u32::MAX, u32::MAX),
    ];
    for (start, end) in utf16_cases {
        let range = Utf16Range::new(Utf16Offset::new(start), Utf16Offset::new(end));
        let value = serde_json::to_value(range).expect("Utf16Range serializes to JSON value");
        assert_eq!(
            value,
            serde_json::json!({ "start": start, "end": end }),
            "Utf16Range wire format for ({start}, {end})"
        );

        let encoded = serde_json::to_string(&range).expect("Utf16Range serializes to JSON string");
        let decoded: Utf16Range =
            serde_json::from_str(&encoded).expect("Utf16Range round-trips from JSON");
        assert_eq!(decoded, range);

        let reversed_fields = format!(r#"{{"end":{end},"start":{start}}}"#);
        let from_reversed: Utf16Range = serde_json::from_str(&reversed_fields)
            .expect("Utf16Range deserializes regardless of JSON field order");
        assert_eq!(from_reversed, range);
    }
}

#[cfg(feature = "serde")]
#[test]
fn serde_text_range_rejects_reversed_and_malformed_ranges() {
    let invalid_inputs = [
        r#"{"start":10,"end":5}"#,
        r#"{"end":5,"start":10}"#,
        r#"{"start":1,"end":0}"#,
        r#"{"start":1}"#,
        r#"{"end":1}"#,
        r#"{"start":1,"start":2,"end":3}"#,
    ];

    for input in invalid_inputs {
        assert!(
            serde_json::from_str::<Utf8Range>(input).is_err(),
            "Utf8Range should reject invalid payload: {input}"
        );
        assert!(
            serde_json::from_str::<Utf16Range>(input).is_err(),
            "Utf16Range should reject invalid payload: {input}"
        );
    }
}

#[cfg(feature = "serde")]
#[test]
fn serde_text_range_text_edit_rejects_reversed_and_applies_valid_non_ascii() {
    let reversed_edit_json = r#"{"range":{"start":10,"end":5},"replacement":"goodToken"}"#;
    assert!(
        serde_json::from_str::<TextEdit>(reversed_edit_json).is_err(),
        "TextEdit deserialization must fail before edit application when range is reversed"
    );

    let source = concat!(
        "class Demo {\n",
        "    String msg = \"你好🚀\"; badToken();\n",
        "}\n",
    );
    let token = "badToken";
    let start = source.find(token).expect("token exists");
    let end = start + token.len();

    let valid_edit_json = serde_json::json!({
        "range": { "start": start, "end": end },
        "replacement": "goodToken",
    })
    .to_string();
    let edit: TextEdit =
        serde_json::from_str(&valid_edit_json).expect("valid TextEdit deserializes cleanly");
    let updated = apply_text_edits(source, &[edit]).expect("deserialized edit applies cleanly");
    assert_eq!(
        updated,
        concat!(
            "class Demo {\n",
            "    String msg = \"你好🚀\"; goodToken();\n",
            "}\n",
        )
    );
}

fn strip_known_palette_ansi(text: &str) -> String {
    const KNOWN_PALETTE_SEQUENCES: [&str; 7] = [
        "\x1b[0m",
        "\x1b[1m",
        "\x1b[1;31m",
        "\x1b[1;33m",
        "\x1b[1;36m",
        "\x1b[1;32m",
        "\x1b[1;34m",
    ];
    let mut stripped = text.to_owned();
    for seq in KNOWN_PALETTE_SEQUENCES {
        stripped = stripped.replace(seq, "");
    }
    stripped
}

fn measure_underline(line: &str, underline_char: char) -> (usize, usize) {
    let after_pipe = line
        .split_once("| ")
        .expect("underline line has gutter separator")
        .1;
    let leading_spaces = after_pipe.bytes().take_while(|&b| b == b' ').count();
    let underline_count = after_pipe[leading_spaces..]
        .chars()
        .take_while(|&ch| ch == underline_char)
        .count();
    (leading_spaces, underline_count)
}

#[test]
fn tty_control_single_line_before_target_with_tab_and_wide_chars() {
    let file_id = FileId::new(0);

    // 1. Plain single-line without control characters keeps fast-path rendering exact.
    let plain_src = "int ok = 1;\n";
    let plain_idx = LineIndex::new(plain_src);
    let ok_start = plain_src.find("ok").expect("ok exists");
    let ok_range = Utf8Range::new(
        Utf8Offset::try_from_usize(ok_start).expect("fits"),
        Utf8Offset::try_from_usize(ok_start + 2).expect("fits"),
    );
    let plain_diag = Diagnostic::error("lint/plain", "plain msg", FileSpan::new(file_id, ok_range));
    let plain_sources = SingleFileSource::new(file_id, "Plain.java", plain_src, &plain_idx);
    let plain_rendered = render_diagnostic(&plain_diag, &plain_sources, RenderOptions::plain());
    assert_eq!(
        plain_rendered,
        concat!(
            "error[lint/plain]: plain msg\n",
            " --> Plain.java:1:5\n",
            "  |\n",
            "1 | int ok = 1;\n",
            "  |     ^^\n",
            "  |\n",
        )
    );

    // 2. Control scalar before target, followed by tab and wide CJK + emoji characters:
    // 'a' (col 0..1) + '\x07' -> `\x07` (col 1..5) + '\t' (3 spaces to tab stop 8, col 5..8)
    // + '你' (col 8..10) + '好' (col 10..12) + '🚀' (col 12..14) + ' ' (col 14..15)
    // => `target` starts at display col 15 (original 1-based char col 8), width 6.
    let source = "a\x07\t你好🚀 target;\n";
    let line_index = LineIndex::new(source);
    let target_start = source.find("target").expect("target exists");
    let target_range = Utf8Range::new(
        Utf8Offset::try_from_usize(target_start).expect("fits"),
        Utf8Offset::try_from_usize(target_start + "target".len()).expect("fits"),
    );
    assert_eq!(target_range.slice(source), Some("target"));

    let diag = Diagnostic::error(
        "lint/ctrl",
        "bad target",
        FileSpan::new(file_id, target_range),
    );
    let sources = SingleFileSource::new(file_id, "Ctrl.java", source, &line_index);
    let rendered = render_diagnostic(&diag, &sources, RenderOptions::plain().with_tab_width(4));

    let expected = concat!(
        "error[lint/ctrl]: bad target\n",
        " --> Ctrl.java:1:8\n",
        "  |\n",
        "1 | a\\x07   你好🚀 target;\n",
        "  |                ^^^^^^\n",
        "  |\n",
    );
    assert_eq!(rendered, expected);

    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines[3], "1 | a\\x07   你好🚀 target;");
    assert_eq!(measure_underline(lines[4], '^'), (15, 6));
}

#[test]
fn tty_control_single_line_target_is_control_char_four_column_underline() {
    let file_id = FileId::new(1);

    // C0 control scalar (U+0007) as the exact diagnostic target -> 4 carets.
    let c0_src = "x\x07y\n";
    let c0_idx = LineIndex::new(c0_src);
    let c0_range = Utf8Range::new(Utf8Offset::new(1), Utf8Offset::new(2));
    assert_eq!(c0_range.slice(c0_src), Some("\x07"));
    let c0_diag = Diagnostic::error(
        "lex/control",
        "unexpected control scalar",
        FileSpan::new(file_id, c0_range),
    );
    let c0_sources = SingleFileSource::new(file_id, "Bell.java", c0_src, &c0_idx);
    let c0_rendered = render_diagnostic(&c0_diag, &c0_sources, RenderOptions::plain());
    assert_eq!(
        c0_rendered,
        concat!(
            "error[lex/control]: unexpected control scalar\n",
            " --> Bell.java:1:2\n",
            "  |\n",
            "1 | x\\x07y\n",
            "  |  ^^^^\n",
            "  |\n",
        )
    );
    let c0_lines: Vec<&str> = c0_rendered.lines().collect();
    assert_eq!(c0_lines[3], "1 | x\\x07y");
    assert_eq!(measure_underline(c0_lines[4], '^'), (1, 4));

    // DEL (U+007F) preceding a 2-byte UTF-8 C1 control scalar (U+0085) as target -> 4 spaces, 4 carets.
    let c1_src = "\x7f\u{0085}z\n";
    let c1_idx = LineIndex::new(c1_src);
    let c1_range = Utf8Range::new(Utf8Offset::new(1), Utf8Offset::new(3));
    assert_eq!(c1_range.slice(c1_src), Some("\u{0085}"));
    let c1_diag = Diagnostic::warning(
        "lex/c1-control",
        "unexpected C1 scalar",
        FileSpan::new(file_id, c1_range),
    );
    let c1_sources = SingleFileSource::new(file_id, "C1.java", c1_src, &c1_idx);
    let c1_rendered = render_diagnostic(&c1_diag, &c1_sources, RenderOptions::plain());
    assert_eq!(
        c1_rendered,
        concat!(
            "warning[lex/c1-control]: unexpected C1 scalar\n",
            " --> C1.java:1:2\n",
            "  |\n",
            "1 | \\x7F\\x85z\n",
            "  |     ^^^^\n",
            "  |\n",
        )
    );
    let c1_lines: Vec<&str> = c1_rendered.lines().collect();
    assert_eq!(c1_lines[3], "1 | \\x7F\\x85z");
    assert_eq!(measure_underline(c1_lines[4], '^'), (4, 4));
}

#[test]
fn tty_control_multiline_span_with_controls_and_c1() {
    let file_id = FileId::new(2);
    let source = "a\x07start\u{0085}z\n\x7f\t中\nend\u{009b} tail\n";
    let line_index = LineIndex::new(source);

    let span_start = source.find("start").expect("start exists");
    let span_end = source.find('\u{009b}').expect("C1 exists") + '\u{009b}'.len_utf8();
    let range = Utf8Range::new(
        Utf8Offset::try_from_usize(span_start).expect("fits"),
        Utf8Offset::try_from_usize(span_end).expect("fits"),
    );
    assert_eq!(
        range.slice(source),
        Some("start\u{0085}z\n\x7f\t中\nend\u{009b}")
    );

    let diag = Diagnostic::error(
        "syntax/multiline-ctrl",
        "multiline span with controls",
        FileSpan::new(file_id, range),
    )
    .with_primary_label("ends\x07here");
    let sources = SingleFileSource::new(file_id, "Multi.java", source, &line_index);
    let rendered = render_diagnostic(&diag, &sources, RenderOptions::plain().with_tab_width(4));

    let expected = concat!(
        "error[syntax/multiline-ctrl]: multiline span with controls\n",
        " --> Multi.java:1:3\n",
        "  |\n",
        "1 | a\\x07start\\x85z\n",
        "  |      ^^^^^^^^^^\n",
        "2 | \\x7F    中\n",
        "  | ^^^^^^^^^^\n",
        "3 | end\\x9B tail\n",
        "  | ^^^^^^^ ends\\x07here\n",
        "  |\n",
    );
    assert_eq!(rendered, expected);

    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines[3], "1 | a\\x07start\\x85z");
    assert_eq!(measure_underline(lines[4], '^'), (5, 10));
    assert_eq!(lines[5], "2 | \\x7F    中");
    assert_eq!(measure_underline(lines[6], '^'), (0, 10));
    assert_eq!(lines[7], "3 | end\\x9B tail");
    assert_eq!(measure_underline(lines[8], '^'), (0, 7));
}

#[test]
fn tty_control_dynamic_fields_plain_and_ansi_golden() {
    let file_id = FileId::new(3);
    let source = "alpha();\nbeta\x07();\n";
    let line_index = LineIndex::new(source);

    let alpha_start = source.find("alpha").expect("alpha exists");
    let alpha_range = Utf8Range::new(
        Utf8Offset::try_from_usize(alpha_start).expect("fits"),
        Utf8Offset::try_from_usize(alpha_start + "alpha".len()).expect("fits"),
    );
    let beta_start = source.find("beta").expect("beta exists");
    let beta_range = Utf8Range::new(
        Utf8Offset::try_from_usize(beta_start).expect("fits"),
        Utf8Offset::try_from_usize(beta_start + "beta".len()).expect("fits"),
    );

    let primary_span = FileSpan::new(file_id, beta_range);
    let related_span = FileSpan::new(file_id, alpha_range);
    let fix = CodeFix::safe(
        "fix\x7ftitle",
        vec![FileTextEdit::replace(file_id, beta_range, "gamma")],
    );

    let diagnostic = Diagnostic::error("lint/bad\x07code", "msg\twith\x1besc", primary_span)
        .with_primary_label("primary\x07label")
        .with_related(related_span, "related\tlabel\u{0085}")
        .with_note("first\nsecond\r\tline")
        .with_fix(fix);

    // Diagnostic fields and spans remain untouched in memory.
    assert_eq!(diagnostic.code.as_str(), "lint/bad\x07code");
    assert_eq!(diagnostic.message, "msg\twith\x1besc");
    assert_eq!(diagnostic.primary_span.range.slice(source), Some("beta"));
    assert_eq!(
        diagnostic.related[0].span.range.slice(source),
        Some("alpha")
    );

    let sources = SingleFileSource::new(file_id, "src/a\x07b.java", source, &line_index);
    let plain = render_diagnostic(&diagnostic, &sources, RenderOptions::plain());

    let expected_plain = concat!(
        "error[lint/bad\\x07code]: msg\\x09with\\x1Besc\n",
        " --> src/a\\x07b.java:2:1\n",
        "  |\n",
        "2 | beta\\x07();\n",
        "  | ^^^^ primary\\x07label\n",
        "  |\n",
        " --> src/a\\x07b.java:1:1\n",
        "  |\n",
        "1 | alpha();\n",
        "  | ----- related\\x09label\\x85\n",
        "  |\n",
        "  = note: first\\x0Asecond\\x0D\\x09line\n",
        "  = help: fix\\x7Ftitle\n",
    );
    assert_eq!(plain, expected_plain);
    assert!(
        plain.chars().all(|ch| ch == '\n' || !ch.is_control()),
        "plain output must contain no control characters other than template newlines"
    );

    // `write_diagnostic` must produce byte-for-byte identical output to `render_diagnostic`.
    let mut written = String::new();
    write_diagnostic(&mut written, &diagnostic, &sources, RenderOptions::plain())
        .expect("writing to String succeeds");
    assert_eq!(written, plain);

    // ANSI output must match plain output once only the fixed Palette::ANSI codes are removed.
    let ansi = render_diagnostic(&diagnostic, &sources, RenderOptions::ansi());
    assert_ne!(ansi, plain);
    let stripped = strip_known_palette_ansi(&ansi);
    assert_eq!(stripped, plain);
    assert!(
        stripped.chars().all(|ch| ch == '\n' || !ch.is_control()),
        "stripped ANSI output must contain no residual control characters"
    );

    // Original CodeFix edits still apply cleanly against raw source coordinates.
    let edits: Vec<TextEdit> = diagnostic.fixes[0]
        .edits
        .iter()
        .map(|fe| fe.edit.clone())
        .collect();
    let fixed = apply_text_edits(source, &edits).expect("fix applies cleanly");
    assert_eq!(fixed, "alpha();\ngamma\x07();\n");
}

#[test]
fn tty_control_invalid_range_path_and_fmt_error_propagation() {
    struct FailingWriter;

    impl fmt::Write for FailingWriter {
        fn write_str(&mut self, _s: &str) -> fmt::Result {
            Err(fmt::Error)
        }
    }

    let file_id = FileId::new(4);
    let source = "int x = 1;\n";
    let line_index = LineIndex::new(source);
    let invalid_range = Utf8Range::new(Utf8Offset::new(999), Utf8Offset::new(1000));
    let diag = Diagnostic::error(
        "lint/oob",
        "invalid span",
        FileSpan::new(file_id, invalid_range),
    );
    let sources = SingleFileSource::new(file_id, "bad\npath\x07.java", source, &line_index);

    let plain = render_diagnostic(&diag, &sources, RenderOptions::plain());
    assert_eq!(
        plain,
        concat!(
            "error[lint/oob]: invalid span\n",
            " --> bad\\x0Apath\\x07.java (invalid range 999..1000)\n",
        )
    );
    assert!(plain.chars().all(|ch| ch == '\n' || !ch.is_control()));

    let write_res = write_diagnostic(&mut FailingWriter, &diag, &sources, RenderOptions::plain());
    assert_eq!(write_res, Err(fmt::Error));
}
