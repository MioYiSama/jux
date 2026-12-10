//! External real-Java corpus gate (Guava / Spring / Kafka) verifying:
//! - 0 panics across every `.java` file in `JUX_CORPUS_DIR`
//! - 0 comment losses (`format_source_checked`)
//! - 100% mathematical idempotency `fmt(fmt(src)) == fmt(src)`
//! - Exact file count match against `JUX_EXPECTED_FILES` when set.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use jux_fmt::{FormatOptions, StylePreset, format_source_checked};

fn collect_java_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_java_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("java") {
            out.push(path);
        }
    }
}

#[test]
#[ignore = "requires JUX_CORPUS_DIR pointing to a pinned real-world Java repository"]
fn pinned_external_corpus_idempotent_and_comment_lossless() {
    let corpus_dir = env::var("JUX_CORPUS_DIR")
        .expect("set JUX_CORPUS_DIR to run external corpus formatter gate");
    let expected_files: Option<usize> = env::var("JUX_EXPECTED_FILES")
        .ok()
        .map(|s| s.parse().expect("JUX_EXPECTED_FILES must be an integer"));

    let mut files = Vec::new();
    collect_java_files(Path::new(&corpus_dir), &mut files);
    files.sort();

    if let Some(expected) = expected_files {
        assert_eq!(
            files.len(),
            expected,
            "unexpected .java file count in {corpus_dir}"
        );
    } else {
        assert!(!files.is_empty(), "no .java files found in {corpus_dir}");
    }

    let opts = FormatOptions::from_preset(StylePreset::Google);
    for file in &files {
        let Ok(src) = fs::read_to_string(file) else {
            // Skip non-UTF-8 legacy fixture files if any exist in external repos.
            continue;
        };
        let first = format_source_checked(&src, &opts).unwrap_or_else(|e| {
            panic!("comment loss on {}: {e}", file.display());
        });
        let second = format_source_checked(&first.output, &opts).unwrap_or_else(|e| {
            panic!("second-pass comment loss on {}: {e}", file.display());
        });
        assert_eq!(
            first.output,
            second.output,
            "non-idempotent formatting on {}",
            file.display()
        );
    }
}
