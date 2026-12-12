//! Cross-format coordinates and fixes for non-ASCII source text.

use jux_base::{FileId, LineIndex, Utf8Offset, Utf8Range};
use jux_diagnostics::{
    CodeFix, Diagnostic, FileSpan, FileTextEdit, RenderOptions, RuleDescriptor, SingleFileSource,
    render_diagnostic, render_diagnostics_checkstyle_xml, render_diagnostics_json,
    render_diagnostics_sarif,
};
use serde_json::Value;

#[test]
fn non_ascii_positions_and_fixes_agree() {
    let text = "class X {\n    String s = \"你好🚀\"; badToken();\n}\n";
    let index = LineIndex::new(text);
    let id = FileId::new(0);
    let start = text.find("badToken").expect("token exists");
    let range = Utf8Range::new(
        Utf8Offset::try_from_usize(start).expect("fits"),
        Utf8Offset::try_from_usize(start + 8).expect("fits"),
    );
    let diagnostic = Diagnostic::error(
        "test/bad",
        "bad <token> & \"name\"",
        FileSpan::new(id, range),
    )
    .with_fix(CodeFix::safe(
        "replace",
        vec![FileTextEdit::replace(id, range, "goodToken")],
    ));
    let sources = SingleFileSource::new(id, "a & b.java", text, &index);
    let tty = render_diagnostic(&diagnostic, &sources, RenderOptions::plain());
    let caret = tty
        .lines()
        .find(|line| line.contains("^^^^^^^^"))
        .expect("underline exists");
    assert_eq!(
        caret
            .split_once("| ")
            .expect("gutter")
            .1
            .bytes()
            .take_while(|b| *b == b' ')
            .count(),
        25
    );
    let diagnostics = [diagnostic];
    let json: Value =
        serde_json::from_str(&render_diagnostics_json(&diagnostics, &sources, "1", 1))
            .expect("valid JSON");
    let span = &json["diagnostics"][0]["primary_span"];
    assert_eq!(span["utf8_range"]["start"], start);
    assert_eq!(span["start"]["utf16_column"], 24);
    assert_eq!(span["start"]["column"], 23);
    assert_eq!(
        json["diagnostics"][0]["fixes"][0]["edits"][0]["span"],
        *span
    );
    let sarif: Value = serde_json::from_str(&render_diagnostics_sarif(
        &diagnostics,
        &sources,
        &[RuleDescriptor {
            code: "test/bad",
            summary: "bad token",
        }],
        "1",
    ))
    .expect("valid SARIF");
    let run = &sarif["runs"][0];
    assert_eq!(run["columnKind"], "utf16CodeUnits");
    let result = &run["results"][0];
    let region = &result["locations"][0]["physicalLocation"]["region"];
    assert_eq!(region["startLine"], 2);
    assert_eq!(region["startColumn"], 24);
    assert_eq!(region["endColumn"], 32);
    assert_eq!(region["byteOffset"], start);
    assert_eq!(region["byteLength"], 8);
    assert_eq!(
        result["fixes"][0]["artifactChanges"][0]["replacements"][0]["deletedRegion"],
        *region
    );
    assert_eq!(
        result["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
        "a%20%26%20b.java"
    );
    let xml = render_diagnostics_checkstyle_xml(&diagnostics, &sources);
    assert!(xml.contains("name=\"a &amp; b.java\""));
    assert!(xml.contains("line=\"2\" column=\"24\""));
    assert!(xml.contains("bad &lt;token&gt; &amp; &quot;name&quot;"));
}

#[test]
fn joined_emoji_preserves_structured_coordinates_and_fix_bytes() {
    let text = "👩‍💻\tbadToken";
    let index = LineIndex::new(text);
    let id = FileId::new(0);
    let start = text.find("badToken").expect("token exists");
    let range = Utf8Range::new(
        Utf8Offset::try_from_usize(start).expect("fits"),
        Utf8Offset::try_from_usize(start + 8).expect("fits"),
    );
    let diagnostic =
        Diagnostic::error("test/bad", "bad", FileSpan::new(id, range)).with_fix(CodeFix::safe(
            "replace",
            vec![FileTextEdit::replace(id, range, "goodToken")],
        ));
    let sources = SingleFileSource::new(id, "test.java", text, &index);
    let json: Value =
        serde_json::from_str(&render_diagnostics_json(&[diagnostic], &sources, "1", 1))
            .expect("valid JSON");
    let span = &json["diagnostics"][0]["primary_span"];
    assert_eq!(span["utf8_range"]["start"], 12);
    assert_eq!(span["utf8_range"]["end"], 20);
    assert_eq!(span["start"]["utf16_column"], 7);
    assert_eq!(
        json["diagnostics"][0]["fixes"][0]["edits"][0]["span"],
        *span
    );
    assert_eq!(
        index.utf8_to_lsp(range.start()),
        Some(jux_base::LspPosition::new(0, 6))
    );
}

#[test]
fn related_locations_and_unavailable_fixes_are_not_misrepresented() {
    let text = "🚀x";
    let index = LineIndex::new(text);
    let id = FileId::new(1);
    let missing = FileId::new(2);
    let range = Utf8Range::new(Utf8Offset::new(4), Utf8Offset::new(5));
    let diagnostic = Diagnostic::error("x", "bad\u{1}value\nnext", FileSpan::new(id, range))
        .with_related(FileSpan::new(id, range), "related")
        .with_fix(CodeFix::safe(
            "two files",
            vec![
                FileTextEdit::replace(id, range, "y"),
                FileTextEdit::replace(missing, range, "z"),
            ],
        ));
    let sources = SingleFileSource::new(id, "x.java", text, &index);
    let diagnostics = [diagnostic];
    let sarif: Value =
        serde_json::from_str(&render_diagnostics_sarif(&diagnostics, &sources, &[], "1"))
            .expect("valid SARIF");
    let result = &sarif["runs"][0]["results"][0];
    assert_eq!(
        result["relatedLocations"][0]["physicalLocation"]["region"]["startColumn"],
        3
    );
    assert!(
        result.get("fixes").is_none(),
        "a partial fix must not be emitted"
    );
    let xml = render_diagnostics_checkstyle_xml(&diagnostics, &sources);
    assert!(xml.contains("badvalue&#10;next"));
    assert!(!xml.contains('\u{1}'));
}
