//! Pinned, opt-in `OpenJDK` javac regression corpus.

#[path = "openjdk/actions.rs"]
mod actions;
#[path = "openjdk/jtreg.rs"]
mod jtreg;
#[path = "openjdk/sources.rs"]
mod sources;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;

use jux_base::{PlatformApiMode, ReleaseTarget};
use jux_diagnostics::Severity;
use jux_sema::{AnalysisHost, CompilationView};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Manifest {
    release: u16,
    sha: String,
    accepted: Vec<String>,
    rejected: Vec<String>,
    known_failures: Vec<String>,
    jtreg: Vec<String>,
    companions: BTreeMap<String, String>,
    upstream_failures: BTreeMap<String, String>,
}

fn collect_tests(root: &Path, dir: &Path, tests: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).expect("read langtools directory") {
        let path = entry.expect("read langtools entry").path();
        if path.is_dir() {
            collect_tests(root, &path, tests);
        } else if path.extension().is_some_and(|ext| ext == "java") {
            let bytes = fs::read(&path).expect("read langtools Java source");
            let text = String::from_utf8_lossy(&bytes);
            if text.match_indices("@test").any(|(index, _)| {
                text[index + 5..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '_')
            }) {
                let relative = path
                    .strip_prefix(root)
                    .expect("source under langtools root");
                tests.insert(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

// The pinned inventory also exercises ignored tests. Inserting an @ignore line
// after generating a golden file can shift every position into a comment.
// Recover the original input only if *all* referenced positions corroborate
// the header edit. Never accept adjacent lines when comparing diagnostics.
fn active_test_source(mut source: String, path: &Path, directive: &str) -> String {
    let Some(start) = source.find("@ignore") else {
        return source;
    };
    let Some(test) = source.find("@test") else {
        return source;
    };
    if start < test || source[test..start].contains("*/") {
        return source;
    }
    let Some(reference) = directive
        .split_whitespace()
        .next()
        .and_then(|a| a.split('/').find_map(|s| s.strip_prefix("ref=")))
    else {
        return source;
    };
    let Ok(golden) = fs::read_to_string(path.with_file_name(reference)) else {
        return source;
    };
    let lines: Vec<_> = source.lines().collect();
    let mut anchors = BTreeSet::new();
    for line in golden.lines() {
        let Some((file, rest)) = line.split_once(':') else {
            continue;
        };
        if path.file_name().and_then(|n| n.to_str()) != Some(file) {
            continue;
        }
        let Some((row, col)) = rest.split_once(':') else {
            return source;
        };
        let (Ok(row), Some(col)) = (
            row.parse::<usize>(),
            col.split(':').next().and_then(|s| s.parse::<usize>().ok()),
        ) else {
            return source;
        };
        if !lines
            .get(row.saturating_sub(1))
            .is_some_and(|s| s.trim_start().starts_with("//"))
            || !lines
                .get(row)
                .is_some_and(|s| !s.trim_start().starts_with("//") && s.len() >= col)
        {
            return source;
        }
        anchors.insert(row);
    }
    if anchors.len() > 1
        && let Some(begin) = source[..start].rfind('\n')
        && source[begin..start].trim() == "*"
        && let Some(end) = source[start..].find('\n')
    {
        source.replace_range(begin + 1..=start + end, "");
    }
    source
}

fn run_case(host: &mut AnalysisHost, root: &Path, relative: &str, release: u16) -> (bool, bool) {
    let path = root.join(relative);
    let (plan, source) = actions::load(&path, release);
    let first = plan
        .actions
        .first()
        .unwrap_or_else(|| panic!("no compile action in {relative}"));
    let source: Arc<str> = match source {
        Ok(text) => active_test_source(text, &path, first).into(),
        Err(error) => return (error.matches(&path, first), true),
    };
    let mut correct = true;
    let mut negative = false;
    for action in &plan.actions {
        let words: Vec<_> = action.split_whitespace().collect();
        let fail = words[0].split('/').any(|part| part == "fail");
        let mut config = compilation_view(relative, release, &words);
        config.extra_add_modules.clone_from(&plan.modules);
        if plan.preview && !words.contains(&"--enable-preview") {
            config.compiler_options.push("--enable-preview".into());
        }
        let files = sources::inputs(&path, &source, &words, &mut config.classpath);
        let mut isolated;
        let context = if files.len() == 1 && plan.actions.len() == 1 {
            &mut *host
        } else {
            isolated = AnalysisHost::default();
            &mut isolated
        };
        let module = context.add_module(config);
        let ids: Vec<_> = files
            .iter()
            .map(|(p, text)| context.add_file(module, p.clone(), Arc::clone(text)))
            .collect();
        let snapshot = context.snapshot();
        let session = snapshot.session();
        let inputs: Vec<_> = files
            .iter()
            .zip(ids)
            .map(|((p, text), id)| (p.as_path(), text.as_ref(), session.check_file(id)))
            .collect();
        // A mixed case is a rejection case, but every action must match.
        correct &= compare_case(&path, &inputs, fail, &words);
        negative |= fail;
    }
    (correct, negative)
}

fn compilation_view(relative: &str, release: u16, words: &[&str]) -> CompilationView {
    let host_release = ReleaseTarget::try_new(release).expect("supported host release");
    let mut source_level = host_release;
    let mut target = host_release;
    let mut release_target = None;
    let mut explicit_target = false;
    for (index, word) in words.iter().enumerate() {
        let (option, value) = word.split_once('=').map_or_else(
            || (*word, words.get(index + 1).copied()),
            |(option, value)| (option, Some(value)),
        );
        if matches!(
            option,
            "--release" | "-source" | "--source" | "-target" | "--target"
        ) {
            let value = value.expect("version follows javac option");
            // javac also accepts the legacy alias 1.9 for -source and -target.
            let version = ReleaseTarget::try_new(
                value
                    .strip_prefix("1.")
                    .unwrap_or(value)
                    .parse()
                    .expect("numeric javac version"),
            )
            .expect("supported javac version");
            match option {
                "--release" => release_target = Some(version),
                "-source" | "--source" => source_level = version,
                "-target" | "--target" => {
                    target = version;
                    explicit_target = true;
                }
                _ => unreachable!(),
            }
        }
    }
    let mode = if let Some(version) = release_target {
        source_level = version;
        target = version;
        PlatformApiMode::for_release(host_release, version).expect("release supported by host JDK")
    } else {
        if !explicit_target {
            target = source_level;
        }
        PlatformApiMode::SourceTargetOnly {
            source: source_level,
            target,
        }
    };
    CompilationView {
        module_id: relative.to_owned(),
        compiler_options: words[1..]
            .iter()
            .filter(|s| s.starts_with('-'))
            .map(|s| (*s).to_owned())
            .collect(),
        modulepath: words
            .windows(2)
            .filter(|w| matches!(w[0], "--module-path" | "-p"))
            .flat_map(|w| std::env::split_paths(w[1]))
            .collect(),
        release: target,
        source_level,
        host_release: Some(host_release),
        mode,
        jdk_home: std::env::var_os("JAVA_HOME").map(PathBuf::from),
        complete: true,
        ..CompilationView::default()
    }
}

fn compare_case(
    path: &Path,
    inputs: &[(&Path, &str, jux_sema::FileSemanticReport)],
    expected_error: bool,
    options: &[&str],
) -> bool {
    let action = options[0];
    let unchecked_errors = options.contains(&"-Werror")
        && options
            .iter()
            .any(|option| matches!(*option, "-Xlint" | "-Xlint:all" | "-Xlint:unchecked"));
    let errors: Vec<_> = inputs
        .iter()
        .flat_map(|(path, text, report)| report.diagnostics.iter().map(move |d| (*path, *text, d)))
        .filter(|(_, _, diagnostic)| {
            diagnostic.severity == Severity::Error
                || unchecked_errors && diagnostic.code.as_str().starts_with("type/unchecked-")
        })
        .collect();
    // -XDexpectKeys changes javac's exit status: the requested diagnostics
    // must be observed, not merely requested in the options.
    if let Some(keys) = options
        .iter()
        .find_map(|s| s.strip_prefix("-XDexpectKeys="))
    {
        let actual: BTreeSet<_> = errors
            .iter()
            .map(|(_, _, d)| match d.code.as_str() {
                "semantic/class-completion-failed" | "semantic/unresolved-type" => {
                    "compiler.err.cant.resolve.location"
                }
                code => code,
            })
            .collect();
        return (actual != keys.split(',').collect()) == expected_error;
    }
    let mut correct = errors.is_empty() != expected_error;
    if expected_error
        && correct
        && let Some(reference) = action.split('/').find_map(|part| part.strip_prefix("ref="))
    {
        let reference = path.parent().expect("source parent").join(reference);
        if let Ok(output) = fs::read_to_string(reference) {
            let expected_lines: BTreeSet<(&str, usize)> = output
                .lines()
                .filter_map(|line| {
                    let (file, rest) = line.split_once(':')?;
                    inputs
                        .iter()
                        .any(|(p, _, _)| p.file_name().and_then(|n| n.to_str()) == Some(file))
                        .then_some((file, rest.split(':').next()?.parse().ok()?))
                })
                .collect();
            if !expected_lines.is_empty() {
                correct = errors.iter().any(|(path, source, error)| {
                    let offset = error.primary_span.range.start().as_usize();
                    source.get(..offset).is_some_and(|prefix| {
                        expected_lines.contains(&(
                            path.file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or_default(),
                            prefix.bytes().filter(|byte| *byte == b'\n').count() + 1,
                        ))
                    })
                });
            }
        }
    }
    if !correct && std::env::var_os("JUX_LANGTOOLS_DETAILS").is_some() {
        let details = errors
            .iter()
            .take(4)
            .map(|(_, source, d)| {
                let start = d.primary_span.range.start().as_usize();
                let line = source[..start].bytes().filter(|b| *b == b'\n').count() + 1;
                format!("{line}:{} {}", d.code.as_str(), d.message)
            })
            .collect::<Vec<_>>();
        #[expect(
            clippy::print_stderr,
            reason = "opt-in javac corpus diagnostics for investigating mismatches"
        )]
        {
            eprintln!(
                "{} | {} | {}",
                path.display(),
                options.join(" "),
                details.join("; ")
            );
        }
    }
    correct
}

fn check_release(version: u16, checkout: &Path) {
    let manifest_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../tests/conformance/openjdk/jdk{version}_manifest.toml"
    ));
    let mut manifest: Manifest =
        toml::from_str(&fs::read_to_string(&manifest_path).expect("read pinned manifest"))
            .expect("parse pinned manifest");
    assert_eq!(manifest.release, version, "manifest release mismatch");
    assert!(
        std::env::var_os("JUX_LANGTOOLS_REBASE").is_some()
            || !(manifest.accepted.is_empty() && manifest.rejected.is_empty()),
        "JDK {version} has no measured passing baseline; regenerate it with JUX_LANGTOOLS_REBASE=1"
    );
    let (root, total) = verified_root(checkout, &manifest);
    let root = root.canonicalize().expect("resolve checkout");
    let external = jtreg::run(&root, &manifest);
    let direct = run_manifest(version, &root, &mut manifest, &manifest_path);
    let covered = external + direct + manifest.companions.len();
    assert_eq!(covered, total, "not all OpenJDK inputs were exercised");
    #[expect(clippy::print_stdout, reason = "opt-in conformance report")]
    {
        println!(
            "JDK {version}: {covered}/{total} files exercised, skipped {}",
            total - covered
        );
    }
}

fn verified_root(checkout: &Path, manifest: &Manifest) -> (PathBuf, usize) {
    let output = Command::new("git")
        .args(["-C"])
        .arg(checkout)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "langtools directory must be a git checkout"
    );
    assert_eq!(
        String::from_utf8(output.stdout)
            .expect("git output UTF-8")
            .trim(),
        manifest.sha,
        "wrong OpenJDK checkout"
    );
    let root = checkout.join("test/langtools/tools/javac");
    let mut actual = BTreeSet::new();
    collect_tests(&root, &root, &mut actual);
    let mut expected = BTreeSet::new();
    for path in manifest
        .accepted
        .iter()
        .chain(&manifest.rejected)
        .chain(&manifest.known_failures)
        .chain(manifest.companions.keys())
    {
        assert!(
            expected.insert(path.clone()),
            "duplicate manifest case: {path}"
        );
    }
    for (file, driver) in &manifest.companions {
        assert!(
            manifest.accepted.contains(driver),
            "{driver}: companion must have a passing compile action"
        );
        let path = root.join(driver);
        let (plan, _) = actions::load(&path, manifest.release);
        assert!(
            plan.actions
                .iter()
                .any(|action| action.split_whitespace().any(|word| path
                    .parent()
                    .expect("test directory")
                    .join(word)
                    == root.join(file))),
            "{file} not compiled by {driver}"
        );
    }
    for file in manifest
        .jtreg
        .iter()
        .map(|id| jtreg::source(id))
        .collect::<BTreeSet<_>>()
    {
        assert!(
            expected.insert(file.to_owned()),
            "duplicate test file: {file}"
        );
    }
    assert_eq!(
        actual, expected,
        "langtools denominator differs from pinned manifest"
    );
    (root, actual.len())
}

fn run_manifest(version: u16, root: &Path, manifest: &mut Manifest, manifest_path: &Path) -> usize {
    let cases: Vec<_> = manifest
        .accepted
        .iter()
        .map(|path| (path, Some(false)))
        .chain(manifest.rejected.iter().map(|path| (path, Some(true))))
        .chain(manifest.known_failures.iter().map(|path| (path, None)))
        .collect();
    let workers = thread::available_parallelism().map_or(1, usize::from);
    let chunk_size = cases.len().div_ceil(workers).max(1);
    let mut regressions = Vec::new();
    let mut improvements = 0;
    let mut rebased_accepted = Vec::new();
    let mut rebased_rejected = Vec::new();
    let mut rebased_failures = Vec::new();
    thread::scope(|scope| {
        let jobs: Vec<_> = cases
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    let mut host = AnalysisHost::default();
                    chunk
                        .iter()
                        .map(|(path, baseline)| {
                            let (correct, negative) = run_case(&mut host, root, path, version);
                            ((*path).clone(), *baseline, correct, negative)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for job in jobs {
            for (path, baseline, correct, negative) in
                job.join().expect("langtools worker panicked")
            {
                match baseline {
                    Some(expected_negative) if !correct || expected_negative != negative => {
                        regressions.push(path.clone());
                    }
                    None if correct => improvements += 1,
                    _ => {}
                }
                if !correct {
                    rebased_failures.push(path);
                } else if negative {
                    rebased_rejected.push(path);
                } else {
                    rebased_accepted.push(path);
                }
            }
        }
    });
    let count = rebased_accepted.len() + rebased_rejected.len() + rebased_failures.len();
    assert!(
        regressions.is_empty(),
        "OpenJDK regressions: {regressions:#?}"
    );
    #[expect(
        clippy::print_stdout,
        reason = "the opt-in conformance gate emits a CI summary"
    )]
    {
        println!(
            "JDK {version}: Jux standalone accepted {}, rejected {}, known failures {} ({} now passing), {} companion files",
            manifest.accepted.len(),
            manifest.rejected.len(),
            manifest.known_failures.len(),
            improvements,
            manifest.companions.len()
        );
    }
    if std::env::var_os("JUX_LANGTOOLS_REBASE").is_some() {
        manifest.accepted = rebased_accepted;
        manifest.rejected = rebased_rejected;
        manifest.known_failures = rebased_failures;
        manifest.accepted.sort();
        manifest.rejected.sort();
        manifest.known_failures.sort();
        fs::write(
            manifest_path,
            toml::to_string(manifest).expect("serialize baseline"),
        )
        .expect("write regenerated baseline");
    }
    count
}

#[test]
#[ignore = "requires pinned OpenJDK sparse checkouts"]
fn openjdk_langtools_conformance() {
    let mut configured = false;
    for version in [17, 21, 25] {
        if let Some(path) = std::env::var_os(format!("JUX_LANGTOOLS_{version}_DIR")) {
            configured = true;
            check_release(version, Path::new(&path));
        }
    }
    assert!(configured, "set at least one JUX_LANGTOOLS_<version>_DIR");
}
