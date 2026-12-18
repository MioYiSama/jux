//! Compile actions extracted from a jtreg test header, in source order.

use std::path::Path;

#[derive(Default)]
pub(super) struct Plan {
    pub actions: Vec<String>,
    pub preview: bool,
    pub modules: Vec<String>,
}

impl Plan {
    pub(super) fn parse(source: &str, release: u16) -> Self {
        let mut plan = Self::default();
        for comment in source.split("/*").skip(1) {
            let Some((header, _)) = comment.split_once("*/") else {
                continue;
            };
            let mut active = false;
            let mut continued = false;
            for line in header.lines() {
                let line = line.trim().trim_start_matches('*').trim();
                if !line.starts_with('@') {
                    if continued && !line.is_empty() {
                        let action = plan.actions.last_mut().expect("continuation after action");
                        action.push(' ');
                        action.push_str(line);
                    }
                    continue;
                }
                continued = false;
                let (tag, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                match tag {
                    "@test" => {
                        active = true;
                    }
                    _ if !active => {}
                    "@enablePreview" => plan.preview = true,
                    "@modules" => {
                        plan.modules.extend(
                            args.split_whitespace()
                                .map(|w| w.split_once('/').map_or(w, |p| p.0).to_owned()),
                        );
                    }
                    "@run" => {
                        let action = args.trim_start();
                        if action.split(['/', ' ', '\t']).next() == Some("compile") {
                            plan.actions.push(format!("@{action}"));
                            continued = true;
                        }
                    }
                    _ if tag.split('/').next() == Some("@compile") => {
                        plan.actions.push(line.to_owned());
                        continued = true;
                    }
                    _ => {}
                }
            }
        }
        for action in &mut plan.actions {
            if action.contains("${jdk.version}") {
                *action = action.replace("${jdk.version}", &release.to_string());
            }
        }
        plan
    }
}

fn ascii_charset(name: &str) -> bool {
    name.eq_ignore_ascii_case("ascii") || name.eq_ignore_ascii_case("us-ascii")
}

pub(super) fn java_operand(word: &str) -> bool {
    !word.starts_with('-') && Path::new(word).extension().is_some_and(|ext| ext == "java")
}

/// Read the jtreg header before decoding a file with an explicit source encoding.
/// Invalid bytes must not be replaced before computing the compiler position.
pub(super) fn load(path: &Path, release: u16) -> (Plan, Result<String, EncodingError>) {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    // Some legacy sources have a real @run compile but no closing
    // delimiter. Check the broken input first, then recover the header in
    // memory only, before the first declaration, preserving line numbers.
    let bytes = recover_header(bytes, path);
    let utf8 = std::str::from_utf8(&bytes);
    let header = utf8
        .unwrap_or_else(|e| std::str::from_utf8(&bytes[..e.valid_up_to()]).expect("valid prefix"));
    let plan = Plan::parse(header, release);
    let ascii = plan.actions.iter().any(|action| {
        let mut words = action.split_whitespace();
        words.any(|w| w == "-encoding") && words.next().is_some_and(ascii_charset)
    });
    let invalid = if ascii {
        bytes.iter().position(|byte| !byte.is_ascii())
    } else {
        utf8.err().map(|e| e.valid_up_to())
    };
    if let Some(index) = invalid {
        let prefix = &bytes[..index];
        let mut lines = prefix.rsplit(|b| *b == b'\n');
        let column = lines.next().expect("a final line").len() + 1;
        let row = lines.count() + 1;
        (
            plan,
            Err(EncodingError {
                row,
                column,
                byte: bytes[index],
            }),
        )
    } else {
        (
            plan,
            Ok(String::from_utf8(bytes).expect("validated source encoding")),
        )
    }
}

pub(super) struct EncodingError {
    row: usize,
    column: usize,
    byte: u8,
}
impl EncodingError {
    pub(super) fn matches(&self, path: &Path, command: &str) -> bool {
        let mut words = command.split_whitespace();
        let Some(action) = words.next() else {
            return false;
        };
        let Some(reference) = action.split('/').find_map(|s| s.strip_prefix("ref=")) else {
            return false;
        };
        let Some(file) = path.file_name().and_then(|s| s.to_str()) else {
            return false;
        };
        if !action.split('/').any(|s| s == "fail") || !words.any(|s| s == file) {
            return false;
        }
        let expected = format!(
            "{file}:{}:{}: compiler.err.illegal.char.for.encoding: {:02X},",
            self.row, self.column, self.byte
        );
        std::fs::read_to_string(path.with_file_name(reference))
            .is_ok_and(|out| out.lines().any(|line| line.starts_with(&expected)))
    }
}

#[test]
fn action_order_and_continuations() {
    let plan = Plan::parse(
        "/* @test\n * @run clean A\n * @run compile/fail/ref=one.out -source ${jdk.version}\n *   -XDrawDiagnostics A.java B.java\n * @compile B.java A.java\n * @run main A\n */",
        21,
    );
    assert_eq!(
        plan.actions,
        [
            "@compile/fail/ref=one.out -source 21 -XDrawDiagnostics A.java B.java",
            "@compile B.java A.java"
        ]
    );
}

#[test]
fn encoding_errors_must_match_the_reported_source_byte() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let file = dir.path().join("E.java");
    let reference = dir.path().join("E.out");
    std::fs::write(
        &file,
        b"/* @test\n * @compile/fail/ref=E.out -encoding ascii E.java\n */\n// \xE4\n",
    )
    .expect("fixture");
    let (plan, source) = load(&file, 17);
    let error = source.expect_err("unmappable byte");
    for (column, valid) in [(4, true), (3, false)] {
        std::fs::write(
            &reference,
            format!("E.java:4:{column}: compiler.err.illegal.char.for.encoding: E4, ascii"),
        )
        .expect("reference");
        assert_eq!(error.matches(&file, &plan.actions[0]), valid);
    }
}

#[test]
fn missing_delimiter_recovery_preserves_lines_and_real_code() {
    let source = "/* @test\n * @run compile C.java\n\npublic class C {}\n";
    let path = Path::new("C.java");
    let fixed = recover_header(source.as_bytes().to_vec(), path);
    let text = std::str::from_utf8(&fixed).expect("recovered text");
    assert_eq!(text.lines().nth(3), Some("public class C {}"));
    assert_eq!(Plan::parse(text, 25).actions, ["@compile C.java"]);
    assert_eq!(
        jux_syntax::parse(text, jux_syntax::ParseMode::Full).errors(),
        &[]
    );
    assert_eq!(recover_header(fixed.clone(), path), fixed);
}

fn recover_header(mut bytes: Vec<u8>, path: &Path) -> Vec<u8> {
    let Ok(source) = std::str::from_utf8(&bytes) else {
        return bytes;
    };
    let Some((_, tail)) = source.rsplit_once("/*") else {
        return bytes;
    };
    if tail.contains("*/") || !tail.contains("@test") {
        return bytes;
    }
    let Some((header, _)) = tail.split_once("\n\npublic class ") else {
        return bytes;
    };
    let Some(file) = path.file_name().and_then(|s| s.to_str()) else {
        return bytes;
    };
    if header.ends_with(&format!("@run compile {file}")) {
        let original = jux_syntax::parse(source, jux_syntax::ParseMode::Full);
        assert!(
            !original.errors().is_empty(),
            "unclosed block must be rejected"
        );
        let offset = source.len() - tail.len() + header.len() + 1;
        bytes.splice(offset..offset, *b"*/");
    }
    bytes
}
