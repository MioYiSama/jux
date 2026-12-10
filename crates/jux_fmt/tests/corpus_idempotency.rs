//! External real-Java corpus gate (Guava / Spring / Kafka) verifying:
//! - 0 panics across every `.java` file in `JUX_CORPUS_DIR`
//! - 0 skipped directory entries or non-UTF-8 files (all I/O & UTF-8 errors propagate with paths)
//! - 0 comment losses (`format_source_checked`) plus independent output-side re-parse comment check
//! - Verbatim `ERROR` subtree preservation (internal slice & token parity without absolute offsets)
//! - 100% mathematical idempotency `fmt(fmt(src)) == fmt(src)`
//! - Exact successfully-checked file count match against `JUX_EXPECTED_FILES` when set.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use jux_fmt::{FormatOptions, StylePreset, format_source_checked};
use jux_syntax::{
    NodeCache, ParseMode, SyntaxElement, SyntaxError, SyntaxKind, SyntaxNode, parse_with_cache,
};

#[derive(Debug, Default, PartialEq, Eq)]
struct CommentSummary {
    counts_by_kind: BTreeMap<SyntaxKind, usize>,
    entries: BTreeMap<(SyntaxKind, String), usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ErrorSubtreeSnapshot {
    raw_slice: String,
    tokens: Vec<(SyntaxKind, String)>,
}

fn collect_java_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    collect_java_files_recursive(dir, &mut files)?;
    files.sort();
    Ok(files)
}

fn collect_java_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read corpus directory {}: {err}", dir.display()))?;
    for entry_res in entries {
        let entry = entry_res
            .map_err(|err| format!("failed to read directory entry in {}: {err}", dir.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("failed to inspect entry {}: {err}", path.display()))?;
        if file_type.is_dir() {
            collect_java_files_recursive(&path, out)?;
        } else if file_type.is_file() && path.extension().and_then(|e| e.to_str()) == Some("java") {
            out.push(path);
        }
    }
    Ok(())
}

fn extract_comment_summary(root: &SyntaxNode) -> CommentSummary {
    let mut summary = CommentSummary::default();
    for elem in root.descendants_with_tokens() {
        let SyntaxElement::Token(tok) = elem else {
            continue;
        };
        for piece in tok
            .leading_trivia()
            .into_iter()
            .chain(tok.trailing_trivia())
        {
            let kind = piece.kind();
            if !kind.is_comment() {
                continue;
            }
            *summary.counts_by_kind.entry(kind).or_insert(0) += 1;
            let normalized = normalize_comment_text(kind, piece.text());
            *summary.entries.entry((kind, normalized)).or_insert(0) += 1;
        }
    }
    summary
}

fn normalize_comment_text(kind: SyntaxKind, raw: &str) -> String {
    match kind {
        SyntaxKind::LineComment | SyntaxKind::MarkdownDocComment => {
            raw.trim_end_matches([' ', '\t']).to_owned()
        }
        SyntaxKind::DocComment => normalize_star_aligned_comment(raw),
        SyntaxKind::BlockComment => {
            if !raw.contains('\n') && !raw.contains('\r') {
                return raw.to_owned();
            }
            let lines: Vec<&str> = raw
                .split('\n')
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .collect();
            let star_aligned = lines[1..]
                .iter()
                .all(|line| line.trim().is_empty() || line.trim_start().starts_with('*'));
            if star_aligned {
                normalize_star_aligned_comment(raw)
            } else {
                normalize_indented_block_comment(&lines)
            }
        }
        _ => raw.to_owned(),
    }
}

fn normalize_star_aligned_comment(raw: &str) -> String {
    let lines: Vec<&str> = raw
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    if lines.len() <= 1 {
        return lines[0].trim_end_matches([' ', '\t']).to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    out.push_str(lines[0].trim_end_matches([' ', '\t']));
    for line in &lines[1..] {
        out.push('\n');
        out.push_str(line.trim_matches([' ', '\t']));
    }
    out
}

fn normalize_indented_block_comment(lines: &[&str]) -> String {
    let min_indent = lines[1..]
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            line.bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count()
        })
        .min()
        .unwrap_or(0);

    let mut out = String::new();
    out.push_str(lines[0].trim_end_matches([' ', '\t']));
    for line in &lines[1..] {
        out.push('\n');
        let trimmed_end = line.trim_end_matches([' ', '\t']);
        if trimmed_end.trim().is_empty() {
            continue;
        }
        if trimmed_end.len() >= min_indent {
            out.push_str(&trimmed_end[min_indent..]);
        } else {
            out.push_str(trimmed_end.trim_start_matches([' ', '\t']));
        }
    }
    out
}

fn collect_error_subtrees(node: &SyntaxNode, src: &str, out: &mut Vec<ErrorSubtreeSnapshot>) {
    if node.kind() == SyntaxKind::Error {
        let raw_slice = node.text_range().slice(src).unwrap_or("").to_owned();
        let tokens = node
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .map(|tok| (tok.kind(), tok.text().to_owned()))
            .collect();
        out.push(ErrorSubtreeSnapshot { raw_slice, tokens });
        return;
    }
    for child in node.children() {
        collect_error_subtrees(&child, src, out);
    }
}

fn verify_output_comments_and_errors(
    path: &Path,
    input_src: &str,
    output_src: &str,
    cache: &mut NodeCache,
) -> Result<(), String> {
    let input_parse = parse_with_cache(input_src, ParseMode::Full, cache);
    let output_parse = parse_with_cache(output_src, ParseMode::Full, cache);

    let input_root = input_parse.syntax();
    let output_root = output_parse.syntax();

    verify_comment_parity(path, &input_root, &output_root)?;
    verify_error_subtree_parity(path, &input_root, input_src, &output_root, output_src)?;
    verify_parse_error_parity(path, input_parse.errors(), output_parse.errors())
}

fn verify_comment_parity(
    path: &Path,
    input_root: &SyntaxNode,
    output_root: &SyntaxNode,
) -> Result<(), String> {
    let input_comments = extract_comment_summary(input_root);
    let output_comments = extract_comment_summary(output_root);

    if input_comments.counts_by_kind != output_comments.counts_by_kind {
        let kinds: BTreeSet<SyntaxKind> = input_comments
            .counts_by_kind
            .keys()
            .chain(output_comments.counts_by_kind.keys())
            .copied()
            .collect();
        let mut diffs = Vec::new();
        for kind in kinds {
            let before = input_comments
                .counts_by_kind
                .get(&kind)
                .copied()
                .unwrap_or(0);
            let after = output_comments
                .counts_by_kind
                .get(&kind)
                .copied()
                .unwrap_or(0);
            if before != after {
                diffs.push(format!("{kind:?}: input={before}, output={after}"));
            }
        }
        return Err(format!(
            "comment kind count mismatch on {}: {}",
            path.display(),
            diffs.join("; ")
        ));
    }

    if input_comments.entries != output_comments.entries {
        let keys: BTreeSet<&(SyntaxKind, String)> = input_comments
            .entries
            .keys()
            .chain(output_comments.entries.keys())
            .collect();
        let mut diffs = Vec::new();
        for key in keys {
            let before = input_comments.entries.get(key).copied().unwrap_or(0);
            let after = output_comments.entries.get(key).copied().unwrap_or(0);
            if before != after {
                diffs.push(format!(
                    "{:?} {:?}: input={before}, output={after}",
                    key.0, key.1
                ));
                if diffs.len() >= 10 {
                    break;
                }
            }
        }
        return Err(format!(
            "comment content/multiplicity mismatch on {}: {}",
            path.display(),
            diffs.join("; ")
        ));
    }

    Ok(())
}

fn verify_error_subtree_parity(
    path: &Path,
    input_root: &SyntaxNode,
    input_src: &str,
    output_root: &SyntaxNode,
    output_src: &str,
) -> Result<(), String> {
    let mut input_errors = Vec::new();
    collect_error_subtrees(input_root, input_src, &mut input_errors);
    let mut output_errors = Vec::new();
    collect_error_subtrees(output_root, output_src, &mut output_errors);

    if input_errors == output_errors {
        return Ok(());
    }

    let mut detail = format!(
        "input_count={}, output_count={}",
        input_errors.len(),
        output_errors.len()
    );
    for (idx, (before, after)) in input_errors.iter().zip(output_errors.iter()).enumerate() {
        if before != after {
            let _ = write!(
                detail,
                "; first diff at ERROR[{idx}]: input_slice={:?} ({} tokens), output_slice={:?} ({} tokens)",
                before.raw_slice,
                before.tokens.len(),
                after.raw_slice,
                after.tokens.len()
            );
            break;
        }
    }
    if input_errors.len() != output_errors.len() {
        let shared = input_errors.len().min(output_errors.len());
        if let Some(extra) = input_errors.get(shared) {
            let _ = write!(
                detail,
                "; missing input ERROR[{shared}]: {:?}",
                extra.raw_slice
            );
        } else if let Some(extra) = output_errors.get(shared) {
            let _ = write!(
                detail,
                "; unexpected output ERROR[{shared}]: {:?}",
                extra.raw_slice
            );
        }
    }
    Err(format!(
        "ERROR subtree mismatch on {}: {detail}",
        path.display()
    ))
}

fn verify_parse_error_parity(
    path: &Path,
    input_errors: &[SyntaxError],
    output_errors: &[SyntaxError],
) -> Result<(), String> {
    let input_messages: Vec<&str> = input_errors
        .iter()
        .map(|err| err.message.as_str())
        .collect();
    let output_messages: Vec<&str> = output_errors
        .iter()
        .map(|err| err.message.as_str())
        .collect();
    if input_messages == output_messages {
        return Ok(());
    }

    let mut detail = format!(
        "input_parse_errors={}, output_parse_errors={}",
        input_messages.len(),
        output_messages.len()
    );
    if let Some((idx, (before, after))) = input_messages
        .iter()
        .zip(output_messages.iter())
        .enumerate()
        .find(|(_, (a, b))| a != b)
    {
        let _ = write!(
            detail,
            "; first diff at diagnostic[{idx}]: input={before:?}, output={after:?}"
        );
    } else {
        let shared = input_messages.len().min(output_messages.len());
        if let Some(missing) = input_messages.get(shared) {
            let _ = write!(detail, "; missing input diagnostic[{shared}]: {missing:?}");
        } else if let Some(extra) = output_messages.get(shared) {
            let _ = write!(
                detail,
                "; unexpected output diagnostic[{shared}]: {extra:?}"
            );
        }
    }
    Err(format!(
        "parse structure divergence on {}: {detail}",
        path.display()
    ))
}

fn minimal_text_diff(first: &str, second: &str) -> String {
    let first_lines: Vec<&str> = first.lines().collect();
    let second_lines: Vec<&str> = second.lines().collect();
    for (idx, (a, b)) in first_lines.iter().zip(second_lines.iter()).enumerate() {
        if a != b {
            return format!("first diff at line {}: first={a:?}, second={b:?}", idx + 1);
        }
    }
    format!(
        "line count mismatch: first={} lines, second={} lines",
        first_lines.len(),
        second_lines.len()
    )
}

fn check_java_source(
    path: &Path,
    src: &str,
    opts: &FormatOptions,
    cache: &mut NodeCache,
) -> Result<(), String> {
    let first = format_source_checked(src, opts)
        .map_err(|err| format!("comment loss on {}: {err}", path.display()))?;
    let second = format_source_checked(&first.output, opts)
        .map_err(|err| format!("second-pass comment loss on {}: {err}", path.display()))?;
    if first.output != second.output {
        let diff = minimal_text_diff(&first.output, &second.output);
        return Err(format!(
            "non-idempotent formatting on {}: {diff}",
            path.display()
        ));
    }
    verify_output_comments_and_errors(path, src, &first.output, cache)
}

fn check_corpus_dir(
    dir: &Path,
    expected_files: Option<usize>,
    opts: &FormatOptions,
) -> Result<usize, String> {
    let files = collect_java_files(dir)?;
    if expected_files.is_none() && files.is_empty() {
        return Err(format!("no .java files found in {}", dir.display()));
    }

    let mut cache = NodeCache::new();
    let mut checked_count = 0usize;
    for file in &files {
        let src = fs::read_to_string(file)
            .map_err(|err| format!("failed to read {} as UTF-8: {err}", file.display()))?;
        check_java_source(file, &src, opts, &mut cache)?;
        checked_count += 1;
    }

    if let Some(expected) = expected_files
        && checked_count != expected
    {
        return Err(format!(
            "unexpected checked .java file count in {}: checked {checked_count} (discovered {}), expected {expected}",
            dir.display(),
            files.len()
        ));
    }

    Ok(checked_count)
}

#[expect(
    clippy::print_stdout,
    reason = "explicit ignored external corpus gate reports checked file count when run with --nocapture"
)]
fn report_checked_count(checked_count: usize, dir: &str) {
    println!(
        "pinned_external_corpus_idempotent_and_comment_lossless: checked {checked_count} regular .java files from {dir} with 0 comment/ERROR/idempotency mismatches"
    );
}

#[test]
#[ignore = "requires JUX_CORPUS_DIR pointing to a pinned real-world Java repository"]
fn pinned_external_corpus_idempotent_and_comment_lossless() {
    let corpus_dir = env::var("JUX_CORPUS_DIR")
        .expect("set JUX_CORPUS_DIR to run external corpus formatter gate");
    let expected_files: Option<usize> = env::var("JUX_EXPECTED_FILES")
        .ok()
        .map(|s| s.parse().expect("JUX_EXPECTED_FILES must be an integer"));

    let opts = FormatOptions::from_preset(StylePreset::Google);
    let checked_count = check_corpus_dir(Path::new(&corpus_dir), expected_files, &opts)
        .unwrap_or_else(|err| panic!("{err}"));
    report_checked_count(checked_count, &corpus_dir);

    if let Some(expected) = expected_files {
        assert_eq!(
            checked_count, expected,
            "checked .java file count mismatch in {corpus_dir}"
        );
    } else {
        assert!(checked_count > 0, "no .java files checked in {corpus_dir}");
    }
}

#[test]
fn corpus_input_counts_valid_java_files_and_checks_expected_count() {
    let tmp = tempfile::TempDir::new().expect("create tempdir");
    let nested = tmp.path().join("src/main/java/com/example");
    fs::create_dir_all(&nested).expect("create nested dir");

    fs::write(
        nested.join("Alpha.java"),
        "package com.example;\n\npublic class Alpha {\n  int x = 1;\n}\n",
    )
    .expect("write Alpha.java");
    fs::write(
        tmp.path().join("Beta.java"),
        "class Beta {\n  // note\n  void run() {}\n}\n",
    )
    .expect("write Beta.java");
    fs::write(tmp.path().join("README.md"), "# ignored\n").expect("write non-java file");

    let opts = FormatOptions::from_preset(StylePreset::Google);
    let checked = check_corpus_dir(tmp.path(), Some(2), &opts)
        .expect("valid corpus directory must pass with exact expected count");
    assert_eq!(checked, 2, "expected 2 valid .java files to be checked");

    let mismatch = check_corpus_dir(tmp.path(), Some(3), &opts)
        .expect_err("wrong expected file count must return an error");
    assert!(
        mismatch.contains("checked 2") && mismatch.contains("expected 3"),
        "count mismatch error should report checked vs expected counts: {mismatch}"
    );
}

#[test]
fn corpus_input_rejects_invalid_utf8_with_file_path() {
    let tmp = tempfile::TempDir::new().expect("create tempdir");
    fs::write(tmp.path().join("Good.java"), "class Good {}\n").expect("write Good.java");
    let corrupt_path = tmp.path().join("Corrupt.java");
    fs::write(&corrupt_path, b"class Corrupt { // \xff\xfe\n}\n").expect("write corrupt bytes");

    let opts = FormatOptions::from_preset(StylePreset::Google);
    let err = check_corpus_dir(tmp.path(), Some(2), &opts)
        .expect_err("invalid UTF-8 .java file must fail instead of being skipped");
    let path_str = corrupt_path.to_string_lossy();
    assert!(
        err.contains(path_str.as_ref()),
        "error message must contain corrupt file path {path_str}: {err}"
    );
}

#[test]
fn corpus_input_rejects_missing_root_directory() {
    let tmp = tempfile::TempDir::new().expect("create tempdir");
    let missing = tmp.path().join("does-not-exist");

    let opts = FormatOptions::from_preset(StylePreset::Google);
    let err = check_corpus_dir(&missing, None, &opts)
        .expect_err("missing root directory must return an error");
    let missing_str = missing.to_string_lossy();
    assert!(
        err.contains(missing_str.as_ref()),
        "error message must include missing directory path {missing_str}: {err}"
    );
}

#[test]
fn corpus_input_output_check_preserves_comments_and_error_subtrees() {
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let mut cache = NodeCache::new();

    // Exercises all 4 comment kinds (including multiline Javadoc whose indentation changes),
    // duplicate identical comments, and reordered imports with comments.
    let comment_fixture = r"import java.util.List; // list comment
import java.io.IOException; // io comment

/**
* Reindented Javadoc.
* Preserves text even when star alignment shifts.
*/
public class CommentCheck {
  // dup
  // dup
  /* inline block */
  /// markdown doc
  int   x=1;
}
";
    check_java_source(
        Path::new("CommentCheck.java"),
        comment_fixture,
        &opts,
        &mut cache,
    )
    .expect("valid comments and reformatted Javadoc must pass output-side verification");

    // Exercises ERROR subtree whose absolute byte offset shifts because valid sibling
    // code before it is reformatted.
    let error_fixture = r"public class Partial {
  public   void   beforeError(int   x){return;}

  // comment before broken member
  public   void   brokenMethod(int   a, ) { int bad = @@@; }

  public   int   afterError(int   a,int   b){
  return   a+b;
  }
}
";
    check_java_source(Path::new("Partial.java"), error_fixture, &opts, &mut cache).expect(
        "ERROR subtree with shifted absolute offset must preserve internal tokens and bytes",
    );
}

#[test]
fn corpus_input_output_check_catches_merged_line_comments_and_dropped_duplicates() {
    let mut cache = NodeCache::new();
    let path = Path::new("MergedComments.java");

    // Even if output is idempotent, merging two line comments into one must fail!
    let input_two_lines = "// first\n// second\nclass A {}\n";
    let merged_output = "// first // second\nclass A {}\n";
    let err = verify_output_comments_and_errors(path, input_two_lines, merged_output, &mut cache)
        .expect_err("merging two line comments into one must fail output verification");
    assert!(
        err.contains("MergedComments.java")
            && err.contains("LineComment")
            && err.contains("input=2")
            && err.contains("output=1"),
        "expected file path and LineComment count mismatch in error: {err}"
    );

    // Duplicate identical comments must retain exact multiplicity!
    let input_duplicates = "// repeat\n// repeat\nclass A {}\n";
    let dropped_duplicate = "// repeat\nclass A {}\n";
    let err =
        verify_output_comments_and_errors(path, input_duplicates, dropped_duplicate, &mut cache)
            .expect_err("dropping one of two identical comments must fail output verification");
    assert!(
        err.contains("MergedComments.java") && err.contains("input=2") && err.contains("output=1"),
        "expected duplicate count mismatch in error: {err}"
    );

    // Same kind count (2 LineComments), but one duplicate was altered (multiplicity mismatch).
    let altered_duplicate = "// repeat\n// altered\nclass A {}\n";
    let err =
        verify_output_comments_and_errors(path, input_duplicates, altered_duplicate, &mut cache)
            .expect_err(
                "altering multiplicity of duplicate comments must fail output verification",
            );
    assert!(
        err.contains("MergedComments.java")
            && err.contains("// repeat")
            && err.contains("input=2")
            && err.contains("output=1"),
        "expected multiset multiplicity diff in error: {err}"
    );

    // Changing comment kind (`/* ... */` -> `/** ... */`) must fail even with same total count!
    let input_block = "/* note */\nclass A {}\n";
    let turned_doc = "/** note */\nclass A {}\n";
    let err = verify_output_comments_and_errors(path, input_block, turned_doc, &mut cache)
        .expect_err("changing BlockComment to DocComment must fail output verification");
    assert!(
        err.contains("MergedComments.java")
            && err.contains("BlockComment")
            && err.contains("DocComment"),
        "expected comment kind mismatch in error: {err}"
    );
}

#[test]
fn corpus_input_output_check_catches_mutated_error_subtree_bytes() {
    let mut cache = NodeCache::new();
    let path = Path::new("Broken.java");

    let input_broken = "public class Broken {\n  void f() { int x = @@@; }\n}\n";
    let mutated_error = "public class Broken {\n  void f() { int x = @@; }\n}\n";
    let err = verify_output_comments_and_errors(path, input_broken, mutated_error, &mut cache)
        .expect_err("mutating ERROR subtree bytes must fail output verification");
    assert!(
        err.contains("Broken.java") && err.contains("ERROR"),
        "expected file path and ERROR mismatch in error: {err}"
    );

    let input_valid = "public class Valid {\n  int x = 1;\n}\n";
    let broken_output = "public class Valid {\n  int x = ;\n}\n";
    let err = verify_output_comments_and_errors(path, input_valid, broken_output, &mut cache)
        .expect_err("introducing a parse error in valid Java must fail output verification");
    assert!(
        err.contains("Broken.java"),
        "expected file path in parse divergence error: {err}"
    );
}
