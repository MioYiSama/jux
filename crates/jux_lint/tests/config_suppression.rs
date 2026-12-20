//! Configuration and suppression behavior through the public lint API.

use jux_base::FileId;
use jux_diagnostics::Severity;
use jux_lint::{LintConfig, LintEngine, LintSession};

#[test]
fn explicit_rule_severity_overrides_preset() {
    let config = LintConfig::from_toml(
        "[lint]\npreset = 'minimal'\n[lint.rules]\n'suspicious/lowercase-long-suffix' = 'error'\n",
    )
    .expect("valid configuration");
    let diagnostics = LintEngine::new(&config).lint(
        &mut LintSession::new(),
        FileId::new(0),
        "class A { long a = 1l; }",
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code.as_ref() == "suspicious/lowercase-long-suffix"
                && d.severity == Severity::Error)
    );
    assert!(LintConfig::from_toml("[lint]\nselect = ['not-a-rule']").is_err());
}

#[test]
fn comment_and_annotation_suppress_only_their_scopes() {
    let source = "class A {\n @SuppressWarnings(\"jux:suspicious/lowercase-long-suffix\") long a = 1l;\n // jux-ignore: suspicious/lowercase-long-suffix\n long b = 2l;\n long c = 3l;\n}\n";
    let diagnostics = LintEngine::new(&LintConfig::default()).lint(
        &mut LintSession::new(),
        FileId::new(0),
        source,
    );
    let found: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.code.as_ref() == "suspicious/lowercase-long-suffix")
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    let offset = found[0].primary_span.range.start().as_usize();
    assert!(offset >= source.find("long c").expect("declaration exists"));
}

#[test]
fn block_inline_and_qualified_annotation_suppression_respect_boundaries() {
    let source = r#"class A {
        @java.lang.SuppressWarnings(value = { /* "unrelated" */ "checkstyle:UpperEll" })
        void example() { long a = 1l; }
        // jux-ignore-start: suspicious/lowercase-long-suffix -- legacy
        long b = 2l;
        // jux-ignore-end
        long c = 3l; // jux-ignore: suspicious/lowercase-long-suffix
        long d = 4l;
        @SuppressWarnings("not-" + "all") long e = 5l;
    }"#;
    let diagnostics = LintEngine::new(&LintConfig::default()).lint(
        &mut LintSession::new(),
        FileId::new(0),
        source,
    );
    let flagged: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code.as_ref() == "suspicious/lowercase-long-suffix")
        .map(|diagnostic| {
            let range = diagnostic.primary_span.range;
            &source[range.start().as_usize()..range.end().as_usize()]
        })
        .collect();
    assert_eq!(flagged, ["4l", "5l"]);
}

#[test]
fn workspace_lint_table_is_read_and_root_lint_takes_precedence() {
    let config = LintConfig::from_toml(
        "[workspace.lint]\npreset = 'minimal'\n[workspace.lint.rules]\n'suspicious/lowercase-long-suffix' = 'error'\n",
    )
    .expect("workspace.lint configuration");
    assert_eq!(config.preset, jux_lint::LintPreset::Minimal);
    let diagnostics = LintEngine::new(&config).lint(
        &mut LintSession::new(),
        FileId::new(0),
        "class A { long a = 1l; }",
    );
    assert!(diagnostics.iter().any(|diagnostic| diagnostic.code.as_ref()
        == "suspicious/lowercase-long-suffix"
        && diagnostic.severity == Severity::Error));
    let precedence = LintConfig::from_toml(
        "[lint]\npreset = 'minimal'\n[workspace.lint]\npreset = 'recommended'\n",
    )
    .expect("root lint takes precedence");
    assert_eq!(precedence.preset, jux_lint::LintPreset::Minimal);
    let error = LintConfig::from_toml("[workspace.lint]\nselect = ['not-a-rule']\n")
        .expect_err("workspace lint selectors are validated");
    assert!(error.to_string().contains("not-a-rule"), "{error}");
}
