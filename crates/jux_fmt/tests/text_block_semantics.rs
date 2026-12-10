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
    FormatOptions, IndentStyle, StylePreset, evaluate_text_block, format_source_checked,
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
