//! M1A Go/No-Go Text Block Semantic Preservation Gate (JLS §3.10.6).
//!
//! Verifies that formatting complex Java Text Blocks (varied closing delimiter
//! indentation, empty/whitespace lines, `\s` trailing space escapes, `\` line
//! continuations, escaped triple quotes, and non-ASCII/Emoji content) produces
//! **100% identical runtime String values** both according to `evaluate_text_block`
//! and when compiled and executed with real `javac` + `java`.

use std::fs;
use std::process::Command;

use jux_fmt::{
    FormatOptions, IndentStyle, LineEnding, StylePreset, evaluate_text_block, format_source_checked,
};
use jux_syntax::{ParseMode, SyntaxElement, SyntaxKind, parse};
use tempfile::TempDir;

const TEXT_BLOCK_FIXTURE: &str = r#"
public class TextBlockOracle {
  static String basicIndent() {
    return """
        SELECT id, name
        FROM users
        WHERE active = true
        """;
  }

  static String closingDelimiterLessIndented() {
    return """
            indented four
              indented six
        """;
  }

  static String closingDelimiterMoreIndented() {
    return """
        zero indent
            four indent
            """;
  }

  static String closingDelimiterOnContentLine() {
    return """
        line one
        line two""";
  }

  static String trailingSpaceAndLineContinuation() {
    return """
        keep trailing spaces   \s
        line one \
        line two \
        line three
        blank below

        after blank
        """;
  }

  static String escapedQuotesAndUnicode() {
    return """
        quotes: \"\"\"vip\"\"\"
        cjk: 你好世界 🚀
        backslash: \\\\ and tab:\t!
        """;
  }

  static String emptyAndWhitespaceLines() {
    return """
        first
            
        \s
        last
        """;
  }

  public static void main(String[] args) {
    String[] cases = new String[] {
      basicIndent(),
      closingDelimiterLessIndented(),
      closingDelimiterMoreIndented(),
      closingDelimiterOnContentLine(),
      trailingSpaceAndLineContinuation(),
      escapedQuotesAndUnicode(),
      emptyAndWhitespaceLines(),
    };
    for (int i = 0; i < cases.length; i++) {
      System.out.println("CASE_" + i + "_LEN=" + cases[i].length());
      StringBuilder hex = new StringBuilder();
      for (int j = 0; j < cases[i].length(); j++) {
        hex.append(String.format("%04x", (int) cases[i].charAt(j)));
      }
      System.out.println("CASE_" + i + "_HEX=" + hex);
    }
  }
}
"#;

fn extract_text_block_values(src: &str) -> Vec<String> {
    let parsed = parse(src, ParseMode::Full);
    assert!(
        parsed.errors().is_empty(),
        "unexpected parse errors: {:?}",
        parsed.errors()
    );
    parsed
        .syntax()
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| t.kind() == SyntaxKind::TextBlockLiteral)
        .map(|t| {
            evaluate_text_block(t.text())
                .unwrap_or_else(|| panic!("failed to evaluate text block:\n{}", t.text()))
        })
        .collect()
}

fn compile_and_run_java(src: &str) -> Option<String> {
    let javac_ok = Command::new("javac")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !javac_ok {
        return None;
    }

    let tmp = TempDir::new().expect("tempdir");
    let java_file = tmp.path().join("TextBlockOracle.java");
    fs::write(&java_file, src).expect("write java file");

    let compile = Command::new("javac")
        .arg("-encoding")
        .arg("UTF-8")
        .arg(&java_file)
        .current_dir(tmp.path())
        .output()
        .expect("run javac");
    assert!(
        compile.status.success(),
        "javac failed:\n{}\nSOURCE:\n{src}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let run = Command::new("java")
        .arg("-cp")
        .arg(tmp.path())
        .arg("TextBlockOracle")
        .output()
        .expect("run java");
    assert!(
        run.status.success(),
        "java failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );

    Some(String::from_utf8(run.stdout).expect("utf-8 stdout"))
}

#[test]
fn text_blocks_preserve_exact_runtime_string_values_across_all_styles() {
    let original_eval = extract_text_block_values(TEXT_BLOCK_FIXTURE);
    assert_eq!(original_eval.len(), 7);

    let original_jvm = compile_and_run_java(TEXT_BLOCK_FIXTURE);

    let mut tab_opts = FormatOptions::from_preset(StylePreset::Google);
    tab_opts.indent_style = IndentStyle::Tabs;

    let style_configs = [
        ("google", FormatOptions::from_preset(StylePreset::Google)),
        (
            "palantir",
            FormatOptions::from_preset(StylePreset::Palantir),
        ),
        (
            "standard",
            FormatOptions::from_preset(StylePreset::Standard),
        ),
        ("tabs", tab_opts),
    ];

    for (label, opts) in style_configs {
        let first = format_source_checked(TEXT_BLOCK_FIXTURE, &opts)
            .unwrap_or_else(|e| panic!("[{label}] dropped comments: {e}"));
        let second = format_source_checked(&first.output, &opts)
            .unwrap_or_else(|e| panic!("[{label}] second pass dropped comments: {e}"));
        assert_eq!(
            first.output, second.output,
            "[{label}] text block formatting must be idempotent"
        );

        // 1. Exact JLS §3.10.6 evaluator comparison.
        let formatted_eval = extract_text_block_values(&first.output);
        assert_eq!(
            formatted_eval, original_eval,
            "[{label}] evaluator detected Text Block value drift!\nFORMATTED:\n{}",
            first.output
        );

        // 2. Real `javac` + `java` runtime comparison when JDK is installed (always in CI!).
        if let Some(ref orig_stdout) = original_jvm {
            let formatted_stdout = compile_and_run_java(&first.output)
                .expect("javac was available for original source");
            assert_eq!(
                &formatted_stdout, orig_stdout,
                "[{label}] real JVM runtime String value changed after formatting!\nFORMATTED:\n{}",
                first.output
            );
        }
    }
}

const UNICODE_ESCAPE_TEXT_BLOCK_FIXTURE: &str = r#"
public class TextBlockOracle {
  static String nonLeadingLfEscape() {
    return """
            x\u000a y
            """;
  }

  static String multiULfEscape() {
    return """
            a\uuuu000a  b
            """;
  }

  static String nonLeadingCrEscape() {
    return """
            p\u000d q
            """;
  }

  static String leadingUnicodeEscape() {
    return """
            \u0020leading
            \u000a afterLeadingLf
            """;
  }

  static String escapedBackslashBeforeU() {
    return """
            literal \\u000a text
            """;
  }

  static String backslashControlWithoutUnicode() {
    return """
            keep trailing   \s
            joined \
            line with \t and \\ and \"\"\"
            """;
  }

  public static void main(String[] args) {
    String[] cases = new String[] {
      nonLeadingLfEscape(),
      multiULfEscape(),
      nonLeadingCrEscape(),
      leadingUnicodeEscape(),
      escapedBackslashBeforeU(),
      backslashControlWithoutUnicode(),
    };
    for (int i = 0; i < cases.length; i++) {
      System.out.println("CASE_" + i + "_LEN=" + cases[i].length());
      StringBuilder hex = new StringBuilder();
      for (int j = 0; j < cases[i].length(); j++) {
        hex.append(String.format("%04x", (int) cases[i].charAt(j)));
      }
      System.out.println("CASE_" + i + "_HEX=" + hex);
    }
  }
}
"#;

fn extract_text_block_raw_tokens(src: &str) -> Vec<String> {
    let parsed = parse(src, ParseMode::Full);
    assert!(
        parsed.errors().is_empty(),
        "unexpected parse errors: {:?}",
        parsed.errors()
    );
    parsed
        .syntax()
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| t.kind() == SyntaxKind::TextBlockLiteral)
        .map(|t| t.text().to_owned())
        .collect()
}

fn unicode_escape_style_configs() -> Vec<(&'static str, FormatOptions)> {
    let mut tab_opts = FormatOptions::from_preset(StylePreset::Google);
    tab_opts.indent_style = IndentStyle::Tabs;

    let mut lf_google_opts = FormatOptions::from_preset(StylePreset::Google);
    lf_google_opts.line_ending = LineEnding::Lf;

    vec![
        ("google", FormatOptions::from_preset(StylePreset::Google)),
        ("google-lf", lf_google_opts),
        (
            "palantir",
            FormatOptions::from_preset(StylePreset::Palantir),
        ),
        (
            "standard",
            FormatOptions::from_preset(StylePreset::Standard),
        ),
        ("tabs", tab_opts),
    ]
}

#[test]
fn unicode_escape_text_block_preserves_raw_token_bytes_lf_and_crlf() {
    let crlf_fixture = UNICODE_ESCAPE_TEXT_BLOCK_FIXTURE.replace('\n', "\r\n");
    let inputs = [
        ("lf", UNICODE_ESCAPE_TEXT_BLOCK_FIXTURE),
        ("crlf", &crlf_fixture),
    ];

    for (eol_label, src) in inputs {
        let original_tokens = extract_text_block_raw_tokens(src);
        assert_eq!(
            original_tokens.len(),
            6,
            "[{eol_label}] expected 6 text block literals in unicode fixture"
        );
        // Indices 0..5 contain `\u` candidates; index 5 is the non-unicode backslash control.
        for (idx, raw) in original_tokens[..5].iter().enumerate() {
            assert!(
                raw.contains("\\u"),
                "[{eol_label}] fixture case {idx} must contain a \\u candidate: {raw:?}"
            );
        }
        assert!(
            !original_tokens[5].contains("\\u"),
            "[{eol_label}] control fixture case 5 must not contain \\u"
        );
        let original_control_val = evaluate_text_block(&original_tokens[5])
            .expect("control text block without unicode escapes must evaluate");

        for (style_label, opts) in unicode_escape_style_configs() {
            let first = format_source_checked(src, &opts)
                .unwrap_or_else(|e| panic!("[{eol_label}/{style_label}] dropped comments: {e}"));
            let second = format_source_checked(&first.output, &opts).unwrap_or_else(|e| {
                panic!("[{eol_label}/{style_label}] second pass dropped comments: {e}")
            });
            assert_eq!(
                first.output, second.output,
                "[{eol_label}/{style_label}] formatting must be idempotent"
            );

            let formatted_tokens = extract_text_block_raw_tokens(&first.output);
            assert_eq!(
                formatted_tokens.len(),
                original_tokens.len(),
                "[{eol_label}/{style_label}] text block token count changed"
            );

            // Dangerous literals (including conservative `\\u` false positives) must stay byte-identical.
            for idx in 0..5 {
                assert_eq!(
                    formatted_tokens[idx].as_bytes(),
                    original_tokens[idx].as_bytes(),
                    "[{eol_label}/{style_label}] unicode-escape candidate text block #{idx} raw bytes changed!\nBEFORE:\n{:?}\nAFTER:\n{:?}",
                    original_tokens[idx],
                    formatted_tokens[idx],
                );
            }

            // Control literal (backslashes with `\s` and line continuation, no `\u`) must still be
            // re-indented cleanly while preserving its evaluated string value.
            assert_ne!(
                formatted_tokens[5], original_tokens[5],
                "[{eol_label}/{style_label}] control text block without \\u should still be re-indented"
            );
            let formatted_control_val = evaluate_text_block(&formatted_tokens[5])
                .expect("formatted control text block must evaluate");
            assert_eq!(
                formatted_control_val, original_control_val,
                "[{eol_label}/{style_label}] control text block runtime value changed"
            );
        }
    }
}

#[test]
fn unicode_escape_text_block_preserves_jvm_runtime_values_across_styles() {
    let crlf_fixture = UNICODE_ESCAPE_TEXT_BLOCK_FIXTURE.replace('\n', "\r\n");
    let inputs = [
        ("lf", UNICODE_ESCAPE_TEXT_BLOCK_FIXTURE),
        ("crlf", &crlf_fixture),
    ];

    for (eol_label, src) in inputs {
        let Some(orig_stdout) = compile_and_run_java(src) else {
            return;
        };
        assert!(
            orig_stdout.contains("CASE_0_LEN=15"),
            "[{eol_label}] expected CASE_0 (`x\\u000a y` with 12-space indent) to have length 15, got:\n{orig_stdout}"
        );
        assert!(
            orig_stdout.contains("CASE_5_HEX="),
            "[{eol_label}] expected all 6 oracle cases in JVM stdout, got:\n{orig_stdout}"
        );

        for (style_label, opts) in unicode_escape_style_configs() {
            let first = format_source_checked(src, &opts)
                .unwrap_or_else(|e| panic!("[{eol_label}/{style_label}] dropped comments: {e}"));
            let formatted_stdout = compile_and_run_java(&first.output)
                .expect("javac was available for original source");
            assert_eq!(
                formatted_stdout.as_bytes(),
                orig_stdout.as_bytes(),
                "[{eol_label}/{style_label}] real JVM runtime String value changed after formatting!\nBEFORE STDOUT:\n{orig_stdout}\nAFTER STDOUT:\n{formatted_stdout}\nFORMATTED:\n{}",
                first.output
            );
        }
    }
}
