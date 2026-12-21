//! End-to-end checks of semantic command output and fix behavior.

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;
use tempfile::TempDir;

const JUX: &str = env!("CARGO_BIN_EXE_jux");

fn native_role_workspace() -> TempDir {
    use jux_manifest::{LoadedWorkspace, LockModule, Lockfile};

    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::write(
        root.join("jux.toml"),
        "[workspace]\nmembers = ['app', 'lib', 'other']\n",
    )
    .expect("workspace manifest");
    for name in ["app", "lib", "other"] {
        fs::create_dir(root.join(name)).expect("module directory");
        fs::write(
            root.join(name).join("jux.toml"),
            format!("[package]\nname = '{name}'\n"),
        )
        .expect("module manifest");
    }
    for (path, source) in [
        (
            "app/src/main/java/app/Main.java",
            "package app; public class Main {}\n",
        ),
        (
            "app/src/test/java/app/Use.java",
            "package app; import lib.TestOnly; class Use { Main main; TestOnly value; }\n",
        ),
        (
            "lib/src/test/java/lib/TestOnly.java",
            "package lib; public class TestOnly {}\n",
        ),
        (
            "lib/src/main/java/lib/MainOnly.java",
            "package lib; public class MainOnly {}\n",
        ),
        (
            "other/src/test/java/other/Hidden.java",
            "package other; public class Hidden {}\n",
        ),
        (
            "app/target/jux/generated-sources/apt/main/gen/GeneratedMain.java",
            "package gen; public class GeneratedMain {}\n",
        ),
        (
            "app/target/jux/generated-sources/apt/test/gen/GeneratedTest.java",
            "package gen; public class GeneratedTest {}\n",
        ),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("source parent")).expect("source directory");
        fs::write(path, source).expect("source");
    }
    let workspace = LoadedWorkspace::load(root).expect("load workspace");
    let lock = Lockfile {
        manifest_hash: format!("sha256:{}", workspace.manifest_hash()),
        module: workspace
            .modules
            .iter()
            .map(|module| LockModule {
                id: module.id.clone(),
                compile: if module.id == "app" {
                    vec!["module:lib".into()]
                } else {
                    Vec::new()
                },
                test_compile: if module.id == "app" {
                    vec!["module:lib#test".into()]
                } else {
                    Vec::new()
                },
                ..LockModule::default()
            })
            .collect(),
        ..Lockfile::default()
    };
    lock.save(&root.join("jux.lock")).expect("save lock");
    temp
}

#[test]
fn native_role_classpath_is_detached_from_project_discovery() {
    let workspace = native_role_workspace();
    let control = TempDir::new().expect("control directory");
    let classes = control.path().join("classes");
    fs::create_dir(&classes).expect("classpath directory");
    let source = "package app; import lib.TestOnly; class OverrideUse { TestOnly value; }\n";
    let workspace_dir = workspace.path().join("app/src/test/java/app");
    fs::write(workspace_dir.join("OverrideUse.java"), source).expect("workspace source");
    fs::write(control.path().join("OverrideUse.java"), source).expect("control source");
    let run = |dir: &std::path::Path| {
        Command::new(JUX)
            .current_dir(dir)
            .args([
                "check",
                "--format",
                "json",
                "--preset",
                "minimal",
                "--classpath",
            ])
            .arg(&classes)
            .arg("OverrideUse.java")
            .output()
            .expect("run check")
    };
    let baseline = run(control.path());
    assert_ne!(
        baseline.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&baseline.stderr)
    );
    let baseline_json: Value = serde_json::from_slice(&baseline.stdout).expect("control JSON");
    assert_eq!(baseline_json["summary"]["checked_files"], 1);
    for malformed in [false, true] {
        if malformed {
            fs::write(workspace.path().join("jux-project.json"), "{").expect("malformed model");
        }
        let output = run(&workspace_dir);
        assert_eq!(
            output.status.code(),
            baseline.status.code(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("workspace JSON");
        assert_eq!(report, baseline_json, "malformed model: {malformed}");
        assert_eq!(
            output.stderr, baseline.stderr,
            "malformed model: {malformed}"
        );
    }
}

#[test]
fn native_role_test_sees_test_dependency_but_main_does_not() {
    let temp = native_role_workspace();
    let root = temp.path();
    let run = |path: &str| {
        Command::new(JUX)
            .current_dir(root)
            .args(["check", "--format", "json", "--preset", "minimal", path])
            .output()
            .expect("run check")
    };
    let test = run("app/src/test/java/app/Use.java");
    assert_eq!(
        test.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&test.stdout),
        String::from_utf8_lossy(&test.stderr)
    );
    let implicit = Command::new(JUX)
        .current_dir(root)
        .args([
            "check", "--module", "app", "--format", "json", "--preset", "minimal",
        ])
        .output()
        .expect("implicit module roots");
    assert_eq!(
        implicit.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&implicit.stdout),
        String::from_utf8_lossy(&implicit.stderr)
    );
    let report: Value = serde_json::from_slice(&implicit.stdout).expect("implicit JSON");
    assert_eq!(report["summary"]["checked_files"], 4);
    fs::write(
        root.join("app/src/test/java/app/Unrelated.java"),
        "package app; import other.Hidden; class Unrelated { Hidden value; }\n",
    )
    .expect("unrelated test source");
    let unrelated = run("app/src/test/java/app/Unrelated.java");
    assert_eq!(
        unrelated.status.code(),
        Some(1),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&unrelated.stdout),
        String::from_utf8_lossy(&unrelated.stderr)
    );
    assert!(String::from_utf8_lossy(&unrelated.stdout).contains("semantic/unresolved-import"));
    check_native_role_negatives(root);
}

fn check_native_role_negatives(root: &std::path::Path) {
    let run = |path: &str| {
        Command::new(JUX)
            .current_dir(root)
            .args(["check", "--format", "json", "--preset", "minimal", path])
            .output()
            .expect("run check")
    };
    fs::write(
        root.join("app/src/main/java/app/Bad.java"),
        "package app; import lib.TestOnly; class Bad { TestOnly value; }\n",
    )
    .expect("main source");
    let main = run("app/src/main/java/app/Bad.java");
    assert_eq!(
        main.status.code(),
        Some(1),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&main.stdout),
        String::from_utf8_lossy(&main.stderr)
    );
    assert!(String::from_utf8_lossy(&main.stdout).contains("semantic/unresolved-import"));
    fs::write(
        root.join("app/src/test/java/app/Forbidden.java"),
        "package app; import lib.MainOnly; class Forbidden { MainOnly value; }\n",
    )
    .expect("test negative control");
    let forbidden = run("app/src/test/java/app/Forbidden.java");
    assert_eq!(
        forbidden.status.code(),
        Some(1),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&forbidden.stdout),
        String::from_utf8_lossy(&forbidden.stderr)
    );
    assert!(String::from_utf8_lossy(&forbidden.stdout).contains("semantic/unresolved-import"));
    fs::write(root.join("app/src/test/java/app/GeneratedUse.java"), "package app; import gen.GeneratedMain; import gen.GeneratedTest; class GeneratedUse { GeneratedMain a; GeneratedTest b; }\n").expect("generated test use");
    let generated = run("app/src/test/java/app/GeneratedUse.java");
    assert_eq!(
        generated.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&generated.stdout),
        String::from_utf8_lossy(&generated.stderr)
    );
    fs::write(
        root.join("app/src/main/java/app/GeneratedBad.java"),
        "package app; import gen.GeneratedTest; class GeneratedBad { GeneratedTest value; }\n",
    )
    .expect("generated negative control");
    let generated_main = run("app/src/main/java/app/GeneratedBad.java");
    assert_eq!(
        generated_main.status.code(),
        Some(1),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&generated_main.stdout),
        String::from_utf8_lossy(&generated_main.stderr)
    );
    assert!(String::from_utf8_lossy(&generated_main.stdout).contains("semantic/unresolved-import"));
    let mut child = Command::new(JUX)
        .current_dir(root)
        .args([
            "check",
            "--module",
            "app",
            "--stdin-filename",
            "app/src/test/java/app/Use.java",
            "--format",
            "json",
            "--preset",
            "minimal",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start stdin check");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"package app; import lib.TestOnly; class Use { Main main; TestOnly value; }")
        .expect("write stdin");
    let stdin = child.wait_with_output().expect("wait for stdin check");
    assert_eq!(
        stdin.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&stdin.stdout),
        String::from_utf8_lossy(&stdin.stderr)
    );
}

#[test]
fn check_output_is_deterministic_across_worker_counts() {
    let temp = TempDir::new().expect("temporary directory");
    fs::write(temp.path().join("B.java"), "class B { long n = 12l; }\n").expect("write source B");
    fs::write(
        temp.path().join("A.java"),
        "class A { String text = \"中文🚀\"; long n = 7l; }\n",
    )
    .expect("write source A");
    let run = |threads: &str| {
        Command::new(JUX)
            .current_dir(temp.path())
            .args([
                "check",
                "--format",
                "json",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "--threads",
                threads,
                ".",
            ])
            .output()
            .expect("run check")
    };
    let one = run("1");
    let many = run("4");
    assert_eq!(
        one.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&one.stderr)
    );
    assert_eq!(
        one.stdout, many.stdout,
        "output must not depend on scheduling"
    );
    let report: Value = serde_json::from_slice(&one.stdout).expect("JSON output");
    assert_eq!(report["summary"]["checked_files"], 2);
    assert_eq!(report["summary"]["total"], 2);
}

#[test]
fn check_respects_juxignore_and_thread_counts_deterministically() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
    for (path, source) in [
        ("src/main/java/A.java", "class A { long n = 1l; }\n"),
        ("src/main/java/pkg/B.java", "class B { long n = 2l; }\n"),
        ("src/main/java/ignored/C.java", "class C { long n = 3l; }\n"),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("create source dir");
        fs::write(path, source).expect("write source");
    }
    fs::write(root.join("src/main/java/.juxignore"), "ignored/\n").expect("write juxignore");
    let run = |threads: &str| {
        Command::new(JUX)
            .current_dir(root)
            .args([
                "check",
                "--format",
                "json",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "--threads",
                threads,
                ".",
            ])
            .output()
            .expect("run check")
    };
    let one = run("1");
    let four = run("4");
    assert_eq!(
        one.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&one.stderr)
    );
    assert_eq!(
        four.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&four.stderr)
    );
    assert_eq!(
        one.stdout, four.stdout,
        "output must not depend on thread count"
    );
    let report: Value = serde_json::from_slice(&one.stdout).expect("JSON output");
    assert_eq!(report["summary"]["checked_files"], 2);
    assert_eq!(report["summary"]["total"], 2);
}

#[test]
fn check_explicit_paths_select_only_requested_files_but_keep_module_context() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
    for (path, source) in [
        ("src/main/java/A.java", "class A { long n = 1l; }\n"),
        ("src/main/java/B.java", "class B { long n = 2l; }\n"),
        ("extra/Outside.java", "class Outside { long n = 3l; }\n"),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("create source dir");
        fs::write(path, source).expect("write source");
    }
    let run = |args: &[&str]| {
        Command::new(JUX)
            .current_dir(root)
            .args([
                "check",
                "--format",
                "json",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "--threads",
                "2",
            ])
            .args(args)
            .output()
            .expect("run check")
    };
    let selected = run(&["src/main/java/A.java"]);
    assert_eq!(
        selected.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&selected.stderr)
    );
    let report: Value = serde_json::from_slice(&selected.stdout).expect("JSON output");
    assert_eq!(report["summary"]["checked_files"], 1);
    let path = report["diagnostics"][0]["primary_span"]["path"]
        .as_str()
        .expect("diagnostic path");
    assert!(
        path.ends_with("A.java"),
        "unexpected diagnostic path: {path}"
    );
    assert!(!path.ends_with("B.java"), "unselected file was checked");

    let outside = run(&["extra/Outside.java"]);
    assert_eq!(
        outside.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&outside.stderr)
    );
    let report: Value = serde_json::from_slice(&outside.stdout).expect("JSON output");
    assert_eq!(report["summary"]["checked_files"], 1);
    let path = report["diagnostics"][0]["primary_span"]["path"]
        .as_str()
        .expect("diagnostic path");
    assert!(
        path.ends_with("Outside.java"),
        "unexpected diagnostic path: {path}"
    );

    for args in [
        &["--module", "does-not-exist", "src/main/java/A.java"][..],
        &[
            "--module",
            "does-not-exist",
            "--stdin-filename",
            "src/main/java/A.java",
        ][..],
    ] {
        let missing = run(args);
        assert_ne!(missing.status.code(), Some(0));
        assert!(
            String::from_utf8_lossy(&missing.stderr).contains("no matching project module"),
            "stderr: {}",
            String::from_utf8_lossy(&missing.stderr)
        );
    }
}

#[test]
fn check_duplicate_roots_are_deduplicated_across_threads() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
    let source = root.join("src/main/java/A.java");
    fs::create_dir_all(source.parent().expect("parent")).expect("create source dir");
    fs::write(&source, "class A { long n = 1l; }\n").expect("write source");
    let run = |threads: &str| {
        Command::new(JUX)
            .current_dir(root)
            .args([
                "check",
                "--format",
                "json",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "--threads",
                threads,
                "src/main/java",
                "src/main/java",
                ".",
            ])
            .output()
            .expect("run check")
    };
    let one = run("1");
    let four = run("4");
    assert_eq!(
        one.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&one.stderr)
    );
    assert_eq!(
        four.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&four.stderr)
    );
    assert_eq!(one.stdout, four.stdout, "output must not depend on threads");
    let report: Value = serde_json::from_slice(&one.stdout).expect("JSON output");
    assert_eq!(report["summary"]["checked_files"], 1);
}

#[test]
fn check_stdin_skips_disk_file_even_when_invalid_utf8() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
    let dir = root.join("src/main/java");
    fs::create_dir_all(&dir).expect("create source dir");
    fs::write(dir.join("A.java"), "class A {}\n").expect("write context source");
    fs::write(dir.join("B.java"), [0xff, 0xfe]).expect("write invalid utf8 source");
    let run = |threads: &str| {
        let mut child = Command::new(JUX)
            .current_dir(root)
            .args([
                "check",
                "--format",
                "json",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "--threads",
                threads,
                "--stdin-filename",
                "src/main/java/B.java",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start check");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(b"class B {}\n")
            .expect("write stdin");
        child.wait_with_output().expect("wait for check")
    };
    let one = run("1");
    let four = run("4");
    assert_eq!(
        one.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&one.stderr)
    );
    assert_eq!(
        four.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&four.stderr)
    );
    assert_eq!(one.stdout, four.stdout, "output must not depend on threads");
    let report: Value = serde_json::from_slice(&one.stdout).expect("JSON output");
    assert_eq!(report["summary"]["checked_files"], 1);
    assert_eq!(report["summary"]["total"], 0);
}

#[test]
fn readme_manifest_checks_local_source() {
    let readme = include_str!("../../../README.md").replace("\r\n", "\n");
    let section = readme
        .split_once("## 构建与依赖管理\n")
        .expect("native build section")
        .1
        .split_once("\n## ")
        .expect("end of native build section")
        .0;
    let mut fences = section.split("```toml\n");
    fences.next().expect("section before TOML fence");
    let manifest = fences
        .next()
        .expect("README manifest fence")
        .split_once("\n```")
        .expect("end of README manifest fence")
        .0;
    assert!(fences.next().is_none(), "ambiguous TOML fences");

    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let home = root.join("jux-home");
    fs::create_dir(&home).expect("isolated Jux home");
    fs::write(root.join("jux.toml"), manifest).expect("write README manifest");
    let source = root.join("src/main/java/Example.java");
    fs::create_dir_all(source.parent().expect("source directory"))
        .expect("create source directory");
    fs::write(&source, "class Example { long n = 7l; }\n").expect("write source");
    let run = |args: &[&str]| {
        Command::new(JUX)
            .current_dir(root)
            .env("JUX_HOME", &home)
            .env_remove("JUX_JDK")
            .env_remove("JUX_CACHE")
            .env_remove("JUX_CACHE_DIR")
            .env_remove("JUX_JDK_INDEX_URL")
            .args(args)
            .output()
            .expect("run check")
    };
    let checked = run(&["check", "--format", "json"]);
    assert_eq!(
        checked.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let report: Value = serde_json::from_slice(&checked.stdout).expect("JSON output");
    assert_eq!(report["summary"]["checked_files"], 1);
    assert_eq!(report["summary"]["total"], 1);
    assert_eq!(
        report["diagnostics"][0]["code"],
        "suspicious/lowercase-long-suffix"
    );
    assert_eq!(report["diagnostics"][0]["severity"], "error");
    let fixed = run(&["check", "--fix"]);
    assert_eq!(
        fixed.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&fixed.stderr)
    );
    assert_eq!(
        fs::read(&source).expect("read fixed source"),
        b"class Example { long n = 7L; }\n"
    );
    assert!(!root.join("jux.lock").exists(), "check created a lockfile");
}

#[test]
fn config_cache_precedence_and_workers() {
    const RULE: &str = "suspicious/lowercase-long-suffix";
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::create_dir_all(root.join("sub/nested")).expect("directories");
    fs::write(
        root.join("jux.toml"),
        format!(
            "[workspace.lint]\npreset = 'minimal'\n[workspace.lint.rules]\n'{RULE}' = 'error'\n"
        ),
    )
    .expect("ancestor config");
    fs::write(root.join("sub/jux.toml"), "[fmt]\nline-width = 90\n").expect("fmt config");
    fs::write(
        root.join("sub/nested/jux.toml"),
        format!("[lint]\npreset = 'minimal'\n[lint.rules]\n'{RULE}' = 'allow'\n"),
    )
    .expect("nested config");
    for path in ["sub/A.java", "sub/B.java", "sub/nested/C.java"] {
        fs::write(root.join(path), "class Example { long n = 12l; }\n").expect("source");
    }
    let run = |threads: &str, extra: &[&str]| {
        Command::new(JUX)
            .current_dir(root)
            .args(["check", "--format", "json", "--threads", threads])
            .args(extra)
            .arg("sub")
            .output()
            .expect("run check")
    };
    let one = run("1", &[]);
    let four = run("4", &[]);
    assert_eq!(one.status.code(), Some(1));
    assert_eq!(one.status.code(), four.status.code());
    assert_eq!(one.stdout, four.stdout);
    let report: Value = serde_json::from_slice(&one.stdout).expect("JSON");
    assert_eq!(report["summary"]["error"], 2);
    assert_eq!(run("1", &["--ignore", RULE]).status.code(), Some(0));
    fs::write(
        root.join("explicit.toml"),
        format!("[lint]\npreset = 'minimal'\n[lint.rules]\n'{RULE}' = 'error'\n"),
    )
    .expect("explicit config");
    let explicit = run("1", &["--config", "explicit.toml"]);
    assert_eq!(explicit.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&explicit.stdout).expect("JSON");
    assert_eq!(report["summary"]["error"], 3);
    let original = "class Example { long n = 12l; }\n";
    let fixed_one = run("1", &["--fix"]);
    let bytes_one: Vec<_> = ["sub/A.java", "sub/B.java", "sub/nested/C.java"]
        .iter()
        .map(|path| fs::read(root.join(path)).expect("fixed source"))
        .collect();
    for path in ["sub/A.java", "sub/B.java", "sub/nested/C.java"] {
        fs::write(root.join(path), original).expect("reset source");
    }
    let fixed_four = run("4", &["--fix"]);
    assert_eq!(fixed_one.status.code(), fixed_four.status.code());
    assert_eq!(fixed_one.stdout, fixed_four.stdout);
    let bytes_four: Vec<_> = ["sub/A.java", "sub/B.java", "sub/nested/C.java"]
        .iter()
        .map(|path| fs::read(root.join(path)).expect("fixed source"))
        .collect();
    assert_eq!(bytes_one, bytes_four);
    assert_eq!(bytes_one[0], b"class Example { long n = 12L; }\n");
    assert_eq!(bytes_one[2], original.as_bytes());
    fs::write(root.join("jux.toml"), "[lint]\npreset = 'minimal'\n").expect("edited config");
    for path in ["sub/A.java", "sub/B.java"] {
        fs::write(root.join(path), original).expect("reset source");
    }
    assert_eq!(run("1", &[]).status.code(), Some(0));
}

#[test]
fn config_cache_errors_stdin_and_empty_selection() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::create_dir(root.join("empty")).expect("empty directory");
    let invoke = |args: &[&str]| {
        Command::new(JUX)
            .current_dir(root)
            .args(["check", "--format", "json"])
            .args(args)
            .output()
            .expect("check")
    };
    assert_eq!(
        invoke(&["--config", "missing.toml", "empty"]).status.code(),
        Some(0)
    );
    fs::write(root.join("invalid.toml"), "[lint\n").expect("invalid config");
    fs::write(
        root.join("Example.java"),
        "class Example { long n = 12l; }\n",
    )
    .expect("source");
    let invalid = invoke(&["--config", "invalid.toml", "Example.java"]);
    assert_ne!(invalid.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid config file"));
    fs::write(root.join("jux.toml"), "[lint]\npreset = 'minimal'\n").expect("valid config");
    let invalid_selector = invoke(&["--select", "not-a-real-rule", "Example.java"]);
    assert_ne!(invalid_selector.status.code(), Some(0));
    let mut child = Command::new(JUX)
        .current_dir(root)
        .args([
            "check",
            "--stdin-filename",
            "Virtual.java",
            "--format",
            "json",
            "--select",
            "suspicious/lowercase-long-suffix",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stdin check");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"class Virtual { long n = 12l; }\n")
        .expect("write stdin");
    let output = child.wait_with_output().expect("stdin output");
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).expect("stdin JSON");
    assert_eq!(report["summary"]["total"], 1);
}

#[test]
fn formatting_check_and_fix_report_correct_exit_status() {
    let temp = TempDir::new().expect("temporary directory");
    let file = temp.path().join("Example.java");
    fs::write(&file, "class Example{int x;}\n").expect("write source");
    let invoke = |extra: &[&str]| {
        Command::new(JUX)
            .current_dir(temp.path())
            .args(["check", "--preset", "minimal", "--fmt"])
            .args(extra)
            .arg("Example.java")
            .output()
            .expect("run check")
    };
    let result = invoke(&["--format", "json"]);
    assert_eq!(result.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&result.stdout).expect("format report");
    assert_eq!(json["diagnostics"][0]["code"], "format/not-formatted");
    assert_eq!(
        json["diagnostics"][0]["primary_span"]["utf8_range"]["start"],
        13
    );
    assert_eq!(invoke(&["--fix"]).status.code(), Some(0));
    assert_eq!(invoke(&[]).status.code(), Some(0));
}

#[test]
fn stdin_fix_writes_source_to_stdout_and_json_to_stderr() {
    let temp = TempDir::new().expect("temporary directory");
    let mut child = Command::new(JUX)
        .current_dir(temp.path())
        .args([
            "check",
            "--stdin-filename",
            "Example.java",
            "--fix",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "--format",
            "json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start check");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"class Example { long x = 7l; }\n")
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait for check");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("7L"));
    let report: Value = serde_json::from_slice(&output.stderr).expect("diagnostics JSON");
    assert_eq!(report["summary"]["checked_files"], 1);
}

#[test]
fn project_module_selection_and_invalid_platform_options_are_reported() {
    use jux_project::model::{
        BuildSystemKind, JdkDescriptor, ModelCompleteness, ModuleModel, ProjectModel,
        SCHEMA_VERSION_V0, SourceRoot, SourceRootKind,
    };
    let temp = TempDir::new().expect("temporary directory");
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    fs::create_dir_all(&a).expect("module a");
    fs::create_dir_all(&b).expect("module b");
    fs::write(a.join("A.java"), "class A { long n = 1l; }\n").expect("source A");
    fs::write(b.join("B.java"), "class B { long n = 1l; }\n").expect("source B");
    let module = |id: &str, root: &std::path::Path| ModuleModel {
        id: id.into(),
        name: id.into(),
        root: root.into(),
        jdk: "default".into(),
        source_roots: vec![SourceRoot {
            path: root.into(),
            kind: SourceRootKind::Main,
        }],
        ..ModuleModel::default()
    };
    let model = ProjectModel {
        schema_version: SCHEMA_VERSION_V0,
        workspace_root: temp.path().into(),
        build_system: BuildSystemKind::Jux,
        completeness: ModelCompleteness::default(),
        jdks: [("default".into(), JdkDescriptor::default())]
            .into_iter()
            .collect(),
        modules: vec![module("a", &a), module("b", &b)],
    };
    let project = temp.path().join("model.json");
    fs::write(&project, serde_json::to_vec(&model).expect("project JSON")).expect("write model");
    let run = |args: &[&str]| {
        Command::new(JUX)
            .current_dir(temp.path())
            .args(args)
            .output()
            .expect("run check")
    };
    let output = run(&[
        "check",
        "--project",
        "model.json",
        "--module",
        "a",
        "--format",
        "json",
        "--preset",
        "minimal",
        "--select",
        "suspicious/lowercase-long-suffix",
    ]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("diagnostics JSON");
    assert_eq!(report["summary"]["checked_files"], 1);
    assert_eq!(report["summary"]["total"], 1);
    assert_eq!(
        run(&["check", "--project", "model.json", "--module", "missing"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run(&["check", "--source", "21", "--target", "17"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run(&["check", "--experimental-channel", "invalid", "a/A.java"])
            .status
            .code(),
        Some(2)
    );
}

struct ImplicitRootsFixture {
    caller: TempDir,
    project_dir: TempDir,
    model: jux_project::model::ProjectModel,
}

impl ImplicitRootsFixture {
    fn new(roots: Vec<std::path::PathBuf>) -> Self {
        use jux_project::model::{
            BuildSystemKind, JdkDescriptor, ModelCompleteness, ModuleModel, ProjectModel,
            SCHEMA_VERSION_V0, SourceRoot, SourceRootKind,
        };
        let caller = TempDir::new().expect("caller directory");
        let project_dir = TempDir::new().expect("project directory");
        let model = ProjectModel {
            schema_version: SCHEMA_VERSION_V0,
            workspace_root: project_dir.path().into(),
            build_system: BuildSystemKind::Jux,
            completeness: ModelCompleteness::default(),
            jdks: [("default".into(), JdkDescriptor::default())]
                .into_iter()
                .collect(),
            modules: vec![ModuleModel {
                id: "app".into(),
                name: "app".into(),
                root: project_dir.path().into(),
                jdk: "default".into(),
                source_roots: roots
                    .into_iter()
                    .map(|path| SourceRoot {
                        path,
                        kind: SourceRootKind::Main,
                    })
                    .collect(),
                ..ModuleModel::default()
            }],
        };
        fs::write(
            caller.path().join("Unrelated.java"),
            "class Unrelated{ long n=1l; }\n",
        )
        .expect("write unrelated source");
        Self {
            caller,
            project_dir,
            model,
        }
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        let project = self.project_dir.path().join("model.json");
        fs::write(
            &project,
            serde_json::to_vec(&self.model).expect("project JSON"),
        )
        .expect("write project");
        Command::new(JUX)
            .current_dir(self.caller.path())
            .args(["check", "--project"])
            .arg(project)
            .args([
                "--format",
                "json",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
            ])
            .args(args)
            .output()
            .expect("run check")
    }
}

fn assert_checked(output: &std::process::Output, count: u64) -> Value {
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("diagnostics JSON");
    assert_eq!(report["summary"]["checked_files"], count);
    report
}

#[test]
fn implicit_roots_absent_and_undeclared_do_not_check_caller() {
    for declared in [false, true] {
        let mut fixture = ImplicitRootsFixture::new(Vec::new());
        if declared {
            use jux_project::model::{SourceRoot, SourceRootKind};
            fixture.model.modules[0].source_roots = ["src/main/java", "src/test/java"]
                .into_iter()
                .map(|path| SourceRoot {
                    path: fixture.project_dir.path().join(path),
                    kind: SourceRootKind::Main,
                })
                .collect();
        }
        let unrelated = fixture.caller.path().join("Unrelated.java");
        let original = fs::read(&unrelated).expect("read unrelated source");
        for args in [&[][..], &["--fmt", "--fix"][..], &["--module", "app"][..]] {
            let report = assert_checked(&fixture.run(args), 0);
            assert_eq!(
                report["diagnostics"].as_array().expect("diagnostics").len(),
                0
            );
            assert_eq!(
                fs::read(&unrelated).expect("read unrelated source"),
                original
            );
        }
        assert_eq!(fixture.run(&["--module", "missing"]).status.code(), Some(2));
    }
}

#[test]
fn implicit_roots_mixed_and_explicit_paths_stay_bounded() {
    use jux_project::model::{SourceRoot, SourceRootKind};

    let mut fixture = ImplicitRootsFixture::new(Vec::new());
    let root = fixture.project_dir.path().join("src/main/java");
    fs::create_dir_all(&root).expect("create source root");
    let source = root.join("Inside.java");
    fs::write(&source, "class Inside{ long n=1l; }\n").expect("write source");
    fixture.model.modules[0].source_roots = [root, fixture.project_dir.path().join("missing")]
        .into_iter()
        .map(|path| SourceRoot {
            path,
            kind: SourceRootKind::Main,
        })
        .collect();
    let unrelated = fixture.caller.path().join("Unrelated.java");
    let original = fs::read(&unrelated).expect("read unrelated source");
    assert_checked(&fixture.run(&["--fmt", "--fix"]), 1);
    assert_ne!(
        fs::read(&source).expect("read source"),
        b"class Inside{ long n=1l; }\n"
    );
    assert_eq!(
        fs::read(&unrelated).expect("read unrelated source"),
        original
    );
    assert_checked(&fixture.run(&["--fix", "Unrelated.java"]), 1);
    assert_ne!(
        fs::read(&unrelated).expect("read unrelated source"),
        original
    );
}

#[test]
fn implicit_roots_detached_checks_cwd_source() {
    let caller = TempDir::new().expect("caller directory");
    fs::write(
        caller.path().join("Only.java"),
        "class Only { long n = 1l; }\n",
    )
    .expect("write source");
    let output = Command::new(JUX)
        .current_dir(caller.path())
        .args([
            "check",
            "--format",
            "json",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
        ])
        .output()
        .expect("run detached check");
    let report = assert_checked(&output, 1);
    assert_eq!(report["summary"]["total"], 1);
}

fn compare_disk_and_stdin(temp: &TempDir, source: &[u8]) {
    let run = |stdin: bool| {
        let mut command = Command::new(JUX);
        command.current_dir(temp.path()).args([
            "check",
            "--project",
            "model.json",
            "--format",
            "json",
        ]);
        if stdin {
            command
                .args(["--stdin-filename", "b/B.java"])
                .stdin(Stdio::piped());
        } else {
            command.arg("b/B.java");
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start check");
        if stdin {
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(source)
                .expect("write stdin");
        }
        child.wait_with_output().expect("wait for check")
    };
    let disk = run(false);
    let stdin = run(true);
    let disk_report: Value = serde_json::from_slice(&disk.stdout).expect("disk JSON");
    let stdin_report: Value = serde_json::from_slice(&stdin.stdout).expect("stdin JSON");
    assert_eq!(disk_report["summary"]["checked_files"], 1);
    assert_eq!(stdin_report["summary"]["checked_files"], 1);
    assert_eq!(
        stdin.status.code(),
        disk.status.code(),
        "stdin: {}",
        String::from_utf8_lossy(&stdin.stdout)
    );
    let mut mismatch = Command::new(JUX)
        .current_dir(temp.path())
        .args([
            "check",
            "--project",
            "model.json",
            "--module",
            "a",
            "--stdin-filename",
            "b/B.java",
            "--format",
            "json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start mismatch check");
    mismatch
        .stdin
        .take()
        .expect("stdin")
        .write_all(source)
        .expect("write stdin");
    let output = mismatch.wait_with_output().expect("wait for check");
    assert_eq!(output.status.code(), Some(2), "mismatch must be rejected");
    assert_eq!(
        disk.status.code(),
        Some(0),
        "disk: {}",
        String::from_utf8_lossy(&disk.stdout)
    );
    assert!(
        !disk_report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|d| d["code"] == "semantic/unsupported-feature")
    );
    assert!(
        !stdin_report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|d| d["code"] == "semantic/unsupported-feature")
    );
}

fn check_paths(
    temp: &TempDir,
    model: &jux_project::model::ProjectModel,
    source: &[u8],
    invoke: &impl Fn(&str, &[u8], &[&str]) -> std::process::Output,
) {
    let virtual_path = temp.path().join("b/missing/deeper/B.java");
    for reverse in [false, true] {
        let mut reordered = model.clone();
        if reverse {
            reordered.modules.reverse();
        }
        fs::write(
            temp.path().join("model.json"),
            serde_json::to_vec(&reordered).expect("model JSON"),
        )
        .expect("write model");
        compare_disk_and_stdin(temp, source);
        for path in [
            "b/B.java",
            "b/missing/deeper/B.java",
            virtual_path.to_str().expect("path UTF-8"),
        ] {
            let output = invoke(path, source, &[]);
            assert_eq!(
                output.status.code(),
                Some(0),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let report: Value = serde_json::from_slice(&output.stdout).expect("JSON");
            assert_eq!(report["summary"]["checked_files"], 1);
            assert!(
                !report["diagnostics"]
                    .as_array()
                    .expect("diagnostics")
                    .iter()
                    .any(|d| d["code"] == "semantic/unsupported-feature")
            );
        }
    }
    assert!(!virtual_path.exists());
    assert!(!temp.path().join("b/missing").exists());
    let old_level = invoke("a/A.java", source, &[]);
    assert_eq!(old_level.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&old_level.stdout).expect("JSON");
    assert!(
        report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|d| d["code"] == "semantic/unsupported-feature")
    );
    let mut nested = model.clone();
    nested.modules[0].root = ".".into();
    nested.modules[0].source_roots[0].path = ".".into();
    nested.modules[1].root = "b".into();
    nested.modules[1].source_roots[0].path = "b".into();
    fs::write(
        temp.path().join("model.json"),
        serde_json::to_vec(&nested).expect("model JSON"),
    )
    .expect("write model");
    let output = invoke("b/B.java", source, &[]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert!(
        !report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|d| d["code"] == "semantic/unsupported-feature")
    );
    fs::write(
        temp.path().join("model.json"),
        serde_json::to_vec(&model).expect("model JSON"),
    )
    .expect("write model");
}

fn check_script_and_fix(
    temp: &TempDir,
    model: &jux_project::model::ProjectModel,
    source: &[u8],
    invoke: &impl Fn(&str, &[u8], &[&str]) -> std::process::Output,
) {
    assert_eq!(
        invoke("b/B.java", source, &["--module", "missing"])
            .status
            .code(),
        Some(2)
    );
    let fixed = invoke(
        "b/B.java",
        b"class B { long n = 7l; }\n",
        &[
            "--fix",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
        ],
    );
    assert_eq!(
        fixed.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&fixed.stderr)
    );
    assert!(String::from_utf8_lossy(&fixed.stdout).contains("7L"));
    assert_eq!(
        fs::read(temp.path().join("b/B.java")).expect("disk source"),
        source
    );
    let script = b"/// jux\n/// release = \"8\"\n///\nrecord B(int value) {}\n";
    let output = invoke("b/B.java", script, &[]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert!(
        report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|d| d["code"] == "semantic/unsupported-feature")
    );
    let script_new = b"/// jux\n/// release = \"21\"\n///\nrecord A(int value) {}\n";
    let output = invoke("a/A.java", script_new, &[]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(report["summary"]["checked_files"], 1);
    assert!(
        !report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|d| d["code"] == "semantic/unsupported-feature")
    );
    let mut empty = model.clone();
    empty.modules.clear();
    fs::write(
        temp.path().join("model.json"),
        serde_json::to_vec(&empty).expect("model JSON"),
    )
    .expect("write model");
    let output = invoke("b/B.java", script, &[]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, [] as [u8; 0]);
}

#[test]
fn module_owner_stdin_uses_owning_module_language_level() {
    use jux_project::model::{
        BuildSystemKind, JdkDescriptor, ModelCompleteness, ModuleModel, ProjectModel,
        SCHEMA_VERSION_V0, SourceRoot, SourceRootKind,
    };

    let temp = TempDir::new().expect("temporary directory");
    let module = |id: &str, release: &str| {
        let root = temp.path().join(id);
        fs::create_dir_all(&root).expect("module directory");
        let mut module = ModuleModel {
            id: id.into(),
            name: id.into(),
            root: root.clone(),
            jdk: "default".into(),
            source_roots: vec![SourceRoot {
                path: root,
                kind: SourceRootKind::Main,
            }],
            ..ModuleModel::default()
        };
        module.language_level.release = Some(release.parse().expect("release"));
        module
    };
    let model = ProjectModel {
        schema_version: SCHEMA_VERSION_V0,
        workspace_root: temp.path().into(),
        build_system: BuildSystemKind::Jux,
        completeness: ModelCompleteness::default(),
        jdks: [("default".into(), JdkDescriptor::default())]
            .into_iter()
            .collect(),
        modules: vec![module("a", "8"), module("b", "21")],
    };
    fs::write(
        temp.path().join("model.json"),
        serde_json::to_vec(&model).expect("model JSON"),
    )
    .expect("write model");
    let source = b"record B(int value) {}\n";
    fs::write(temp.path().join("b/B.java"), source).expect("write source");
    compare_disk_and_stdin(&temp, source);
    let invoke = |path: &str, source: &[u8], extra: &[&str]| {
        let mut child = Command::new(JUX)
            .current_dir(temp.path())
            .args([
                "check",
                "--project",
                "model.json",
                "--stdin-filename",
                path,
                "--format",
                "json",
            ])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start check");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(source)
            .expect("write stdin");
        child.wait_with_output().expect("wait for check")
    };
    check_paths(&temp, &model, source, &invoke);
    check_script_and_fix(&temp, &model, source, &invoke);
}

#[test]
fn module_owner_rejects_equal_source_roots_in_either_order() {
    use jux_project::model::{
        BuildSystemKind, JdkDescriptor, ModelCompleteness, ModuleModel, ProjectModel,
        SCHEMA_VERSION_V0, SourceRoot, SourceRootKind,
    };
    let temp = TempDir::new().expect("temporary directory");
    fs::write(temp.path().join("Shared.java"), "class Shared {}\n").expect("source");
    let module = |id: &str| ModuleModel {
        id: id.into(),
        name: id.into(),
        root: temp.path().join(id),
        jdk: "default".into(),
        source_roots: vec![SourceRoot {
            path: temp.path().into(),
            kind: SourceRootKind::Main,
        }],
        ..ModuleModel::default()
    };
    let mut model = ProjectModel {
        schema_version: SCHEMA_VERSION_V0,
        workspace_root: temp.path().into(),
        build_system: BuildSystemKind::Jux,
        completeness: ModelCompleteness::default(),
        jdks: [("default".into(), JdkDescriptor::default())]
            .into_iter()
            .collect(),
        modules: vec![module("a"), module("b")],
    };
    for _ in 0..2 {
        fs::write(
            temp.path().join("model.json"),
            serde_json::to_vec(&model).expect("model"),
        )
        .expect("write model");
        for selector in [None, Some("a")] {
            let mut command = Command::new(JUX);
            command.current_dir(temp.path()).args([
                "check",
                "--project",
                "model.json",
                "--format",
                "json",
            ]);
            if let Some(id) = selector {
                command.args(["--module", id]);
            }
            let output = command.arg("Shared.java").output().expect("run check");
            assert_eq!(output.status.code(), Some(2));
            assert_eq!(output.stdout, [] as [u8; 0]);
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("belongs to multiple project modules")
            );
        }
        model.modules.reverse();
    }
}

#[test]
fn host_level_implicit_and_explicit_settings() {
    let temp = TempDir::new().expect("temporary directory");
    let jdk = temp.path().join("jdk");
    fs::create_dir(&jdk).expect("JDK fixture");
    fs::write(temp.path().join("Example.java"), "void main() {}\n").expect("source");
    let run = |extra: &[&str]| {
        Command::new(JUX)
            .current_dir(temp.path())
            .args([
                "check", "--jdk", "jdk", "--format", "json", "--preset", "minimal",
            ])
            .args(extra)
            .arg("Example.java")
            .output()
            .expect("run check")
    };
    for (version, status, unsupported) in [(21, 1, true), (25, 0, false)] {
        fs::write(jdk.join("release"), format!("JAVA_VERSION=\"{version}\"\n"))
            .expect("JDK release");
        let output = run(&[]);
        assert_eq!(
            output.status.code(),
            Some(status),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("diagnostics JSON");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(
            diagnostics
                .iter()
                .any(|d| d["code"] == "semantic/unsupported-feature"),
            unsupported
        );
        assert!(!diagnostics.iter().any(|d| {
            d["code"]
                .as_str()
                .is_some_and(|code| code.starts_with("syntax/"))
        }));
    }
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("JDK release");
    for args in [
        ["--source", "25", "--target", "25"],
        ["--source", "21", "--target", "17"],
    ] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stdout, [] as [u8; 0]);
        assert_ne!(output.stderr, [] as [u8; 0]);
    }
    fs::write(
        temp.path().join("Example.java"),
        "record Example(int n) {}\n",
    )
    .expect("source");
    let output = run(&["--release", "8"]);
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).expect("diagnostics JSON");
    assert!(
        report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|d| d["code"] == "semantic/unsupported-feature")
    );
}

fn assert_host_level_module(
    temp: &TempDir,
    module: &str,
    extra: &[&str],
    status: i32,
    unsupported: bool,
) {
    let output = Command::new(JUX)
        .current_dir(temp.path())
        .args([
            "check",
            "--project",
            "model.json",
            "--module",
            module,
            "--format",
            "json",
            "--preset",
            "minimal",
        ])
        .args(extra)
        .output()
        .expect("run check");
    assert_eq!(
        output.status.code(),
        Some(status),
        "{module}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("diagnostics JSON");
    let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(
        diagnostics
            .iter()
            .any(|d| d["code"] == "semantic/unsupported-feature"),
        unsupported,
        "{module}"
    );
    assert!(
        !diagnostics.iter().any(|d| d["code"]
            .as_str()
            .is_some_and(|code| code.starts_with("syntax/"))),
        "{module}"
    );
}

#[test]
fn host_level_module_models_and_unknown_host() {
    use jux_base::ReleaseTarget;
    use jux_project::model::{
        BuildSystemKind, JdkDescriptor, ModelCompleteness, ModuleModel, ProjectModel,
        SCHEMA_VERSION_V0, SourceRoot, SourceRootKind,
    };
    let temp = TempDir::new().expect("temporary directory");
    let module = |id: &str, jdk: &str, source: &str| {
        let root = temp.path().join(id);
        fs::create_dir(&root).expect("module directory");
        let root = fs::canonicalize(root).expect("canonical module directory");
        fs::write(root.join("Example.java"), source).expect("source");
        ModuleModel {
            id: id.into(),
            name: id.into(),
            root: root.clone(),
            jdk: jdk.into(),
            source_roots: vec![SourceRoot {
                path: root,
                kind: SourceRootKind::Main,
            }],
            ..ModuleModel::default()
        }
    };
    let mut release_module = module("release", "21", "record Example(int n) {}\n");
    release_module.language_level.release = Some(ReleaseTarget::JAVA_8);
    let model = ProjectModel {
        schema_version: SCHEMA_VERSION_V0,
        workspace_root: temp.path().into(),
        build_system: BuildSystemKind::Detached,
        completeness: ModelCompleteness::default(),
        jdks: [
            (
                "21".into(),
                JdkDescriptor {
                    home: None,
                    feature: Some(ReleaseTarget::JAVA_21),
                },
            ),
            (
                "25".into(),
                JdkDescriptor {
                    home: None,
                    feature: Some(ReleaseTarget::JAVA_25),
                },
            ),
            ("unknown".into(), JdkDescriptor::default()),
        ]
        .into_iter()
        .collect(),
        modules: vec![
            module("old", "21", "void main() {}\n"),
            module("new", "25", "void main() {}\n"),
            module("unknown", "unknown", "void main() {}\n"),
            release_module,
        ],
    };
    fs::write(
        temp.path().join("model.json"),
        serde_json::to_vec(&model).expect("model JSON"),
    )
    .expect("write model");
    assert_host_level_module(&temp, "old", &[], 1, true);
    assert_host_level_module(&temp, "new", &[], 0, false);
    assert_host_level_module(&temp, "unknown", &[], 0, false);
    assert_host_level_module(&temp, "release", &[], 1, true);
    assert_host_level_module(
        &temp,
        "release",
        &["--source", "21", "--target", "21"],
        0,
        false,
    );
}

#[test]
fn malformed_script_metadata_is_a_tool_error() {
    let temp = TempDir::new().expect("temporary directory");
    fs::write(
        temp.path().join("Script.java"),
        "/// jux\n/// release = [\n///\nclass Script {}\n",
    )
    .expect("write script");
    let output = Command::new(JUX)
        .current_dir(temp.path())
        .args(["check", "Script.java"])
        .output()
        .expect("run check");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn output_formats_warning_policy_and_cli_classpath() {
    let temp = TempDir::new().expect("temporary directory");
    fs::write(temp.path().join("A.java"), "class A { long n = 1l; }\n").expect("source");
    let run = |format: &str, extra: &[&str]| {
        Command::new(JUX)
            .current_dir(temp.path())
            .args([
                "check",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "--format",
                format,
                "--classpath",
                ".",
            ])
            .args(extra)
            .arg("A.java")
            .output()
            .expect("run check")
    };
    for (format, marker) in [
        ("tty", "suspicious/lowercase-long-suffix"),
        ("json", "\"diagnostics\""),
        ("sarif", "\"runs\""),
        ("checkstyle", "<checkstyle"),
    ] {
        let output = run(format, &["--deny-warnings"]);
        assert_eq!(
            output.status.code(),
            Some(1),
            "format {format}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(marker),
            "format {format}"
        );
    }
}

#[test]
fn semantic_import_fix_preserves_unicode_and_compiler_errors_fail_check() {
    let temp = TempDir::new().expect("temporary directory");
    let file = temp.path().join("A.java");
    fs::write(&file, "// 中文🚀\nimport java.util.List;\nimport java.util.Set;\n/** 文档 {@link List} */\nclass A {}\n").expect("source");
    let run = |args: &[&str]| {
        Command::new(JUX)
            .current_dir(temp.path())
            .args([
                "check",
                "--preset",
                "minimal",
                "--select",
                "style/unused-import",
            ])
            .args(args)
            .arg("A.java")
            .output()
            .expect("run check")
    };
    let fixed = run(&["--fix"]);
    assert_eq!(
        fixed.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&fixed.stderr)
    );
    assert_eq!(
        fs::read_to_string(&file).expect("fixed source"),
        "// 中文🚀\nimport java.util.List;\n/** 文档 {@link List} */\nclass A {}\n"
    );
    fs::write(&file, "class A { void f( }\n").expect("invalid source");
    let invalid = run(&["--format", "json"]);
    assert_eq!(invalid.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&invalid.stdout).expect("diagnostics JSON");
    assert!(report["summary"]["error"].as_u64().expect("error count") > 0);
}
#[test]
fn script_preview_opt_in_accepts_compact_unit() {
    let temp = TempDir::new().expect("temporary directory");
    let jdk = temp.path().join("jdk");
    fs::create_dir(&jdk).expect("JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("JDK release");
    fs::write(
        temp.path().join("Script.java"),
        "/// jux\n/// release = '21'\n/// preview = true\n///\nvoid main() {}\n",
    )
    .expect("script");
    let output = Command::new(JUX)
        .current_dir(temp.path())
        .env("JUX_HOME", temp.path().join("home"))
        .args(["check", "--jdk"])
        .arg(&jdk)
        .args(["--format", "json", "Script.java"])
        .output()
        .expect("run check");
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON diagnostics");
    assert!(
        !report.to_string().contains("semantic/unsupported-feature"),
        "{report}"
    );
    assert_eq!(output.status.code(), Some(0), "{report}");
}

#[test]
fn script_preview_channel_and_host_controls() {
    let temp = TempDir::new().expect("temporary directory");
    let jdk = temp.path().join("jdk");
    fs::create_dir(&jdk).expect("JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("JDK release");
    for (metadata, channel, expected, unsupported) in [
        ("preview = true", false, 0, false),
        ("preview = true", true, 0, false),
        ("preview = false", false, 1, true),
        ("", false, 1, true),
        ("", true, 1, true),
    ] {
        let source =
            format!("/// jux\n/// release = '21'\n/// {metadata}\n///\nvoid main() {{}}\n");
        // An empty metadata line is the terminator, so omit it for the absent flag.
        let source = if metadata.is_empty() {
            "/// jux\n/// release = '21'\n///\nvoid main() {}\n".to_owned()
        } else {
            source
        };
        fs::write(temp.path().join("Script.java"), source).expect("script");
        let mut command = Command::new(JUX);
        command
            .current_dir(temp.path())
            .env("JUX_HOME", temp.path().join("home"))
            .args(["check", "--jdk"])
            .arg(&jdk)
            .args(["--format", "json"]);
        if channel {
            command.args(["--experimental-channel", "preview:fixture"]);
        }
        let output = command.arg("Script.java").output().expect("run check");
        let report: Value = serde_json::from_slice(&output.stdout).expect("JSON diagnostics");
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{metadata:?}, {channel}: {report}"
        );
        assert_eq!(
            report.to_string().contains("semantic/unsupported-feature"),
            unsupported,
            "{report}"
        );
    }
    fs::write(
        temp.path().join("Script.java"),
        "/// jux\n/// release = '17'\n/// preview = true\n///\nvoid main() {}\n",
    )
    .expect("script");
    for channel in [false, true] {
        let mut command = Command::new(JUX);
        command
            .current_dir(temp.path())
            .env("JUX_HOME", temp.path().join("home"))
            .args(["check", "--jdk"])
            .arg(&jdk)
            .args(["--format", "json"]);
        if channel {
            command.args(["--experimental-channel", "preview:fixture"]);
        }
        let output = command.arg("Script.java").output().expect("run check");
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stdout, [] as [u8; 0]);
        assert!(String::from_utf8_lossy(&output.stderr).contains("preview requires"));
    }
}

#[test]
fn script_preview_uses_the_owning_project_module() {
    use jux_project::model::{
        BuildSystemKind, JdkDescriptor, ModelCompleteness, ModuleModel, ProjectModel,
        SCHEMA_VERSION_V0, SourceRoot, SourceRootKind,
    };
    let temp = TempDir::new().expect("temporary directory");
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    fs::create_dir_all(&a).expect("module a");
    fs::create_dir_all(&b).expect("module b");
    fs::write(
        b.join("Script.java"),
        "/// jux\n/// release = '21'\n/// preview = true\n///\nvoid main() {}\n",
    )
    .expect("script");
    let module = |id: &str, root: &std::path::Path| ModuleModel {
        id: id.into(),
        name: id.into(),
        root: root.into(),
        jdk: id.into(),
        source_roots: vec![SourceRoot {
            path: root.into(),
            kind: SourceRootKind::Main,
        }],
        ..ModuleModel::default()
    };
    let model = ProjectModel {
        schema_version: SCHEMA_VERSION_V0,
        workspace_root: temp.path().into(),
        build_system: BuildSystemKind::Jux,
        completeness: ModelCompleteness::default(),
        jdks: [
            (
                "a".into(),
                JdkDescriptor {
                    feature: Some("17".parse().expect("release")),
                    ..JdkDescriptor::default()
                },
            ),
            (
                "b".into(),
                JdkDescriptor {
                    feature: Some("21".parse().expect("release")),
                    ..JdkDescriptor::default()
                },
            ),
        ]
        .into_iter()
        .collect(),
        modules: vec![module("a", &a), module("b", &b)],
    };
    fs::write(
        temp.path().join("model.json"),
        serde_json::to_vec(&model).expect("model JSON"),
    )
    .expect("model");
    let output = Command::new(JUX)
        .current_dir(temp.path())
        .env("JUX_HOME", temp.path().join("home"))
        .args([
            "check",
            "--project",
            "model.json",
            "--format",
            "json",
            "b/Script.java",
        ])
        .output()
        .expect("run check");
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON diagnostics");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{report}; {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !report.to_string().contains("semantic/unsupported-feature"),
        "{report}"
    );
}

#[test]
fn script_preview_stdin_accepts_compact_unit() {
    let temp = TempDir::new().expect("temporary directory");
    let jdk = temp.path().join("jdk");
    fs::create_dir(&jdk).expect("JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("JDK release");
    let mut child = Command::new(JUX)
        .current_dir(temp.path())
        .env("JUX_HOME", temp.path().join("home"))
        .args(["check", "--jdk"])
        .arg(&jdk)
        .args(["--format", "json", "--stdin-filename", "Script.java"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start check");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"/// jux\n/// release = '21'\n/// preview = true\n///\nvoid main() {}\n")
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait for check");
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON diagnostics");
    assert_eq!(output.status.code(), Some(0), "{report}");
    assert!(
        !report.to_string().contains("semantic/unsupported-feature"),
        "{report}"
    );
}
