//! Non-ASCII golden tests (Chinese + 4-byte Emoji) and TTY rendering /
//! `CodeFix` contract tests for `jux_diagnostics`.

use jux_base::{FileId, LineIndex, LspPosition, Utf8Offset, Utf8Range, Utf16Offset, Utf16Range};
use jux_diagnostics::{
    Applicability, ApplyEditError, CodeFix, Diagnostic, FileSpan, FileTextEdit, RenderOptions,
    Severity, SingleFileSource, SourceFileView, SourceLookup, TextEdit, apply_text_edits,
    render_diagnostic,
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
