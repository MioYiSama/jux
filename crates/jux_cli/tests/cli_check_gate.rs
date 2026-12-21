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
fn check_tty_paths_show_cwd_relative_paths_and_keep_outside_prefixes() {
    let temp = TempDir::new().expect("temporary directory");
    let root = dunce::canonicalize(temp.path()).expect("canonical temporary directory");
    fs::write(root.join("jux.toml"), "[package]\nname = 'scratch'\n").expect("write manifest");
    let source = root.join("src/main/java/Scratch.java");
    fs::create_dir_all(source.parent().expect("source parent")).expect("source root");
    fs::write(&source, "class Scratch { long n = 1l; }\n").expect("write source");
    let dotted = std::path::PathBuf::from("./src/main/java/Scratch.java");
    let root_display = root.to_string_lossy().replace('\\', "/");
    let run = |cwd: &std::path::Path, arg: Option<&std::path::Path>, format: &str| {
        let mut command = Command::new(JUX);
        command
            .current_dir(cwd)
            .env("JUX_HOME", root.join("jux-home"))
            .args([
                "check",
                "--color",
                "never",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "--format",
                format,
            ]);
        if let Some(arg) = arg {
            command.arg(arg);
        }
        command.output().expect("run check")
    };
    for (label, arg) in [
        ("implicit", None),
        ("explicit", Some(dotted.as_path())),
        ("absolute", Some(source.as_path())),
    ] {
        let output = run(&root, arg, "tty");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{label}: {stderr}");
        assert!(
            stdout.contains("--> src/main/java/Scratch.java:1:"),
            "{label}: {stdout}"
        );
        assert!(
            !stdout.contains("./src/main/java/Scratch.java"),
            "{label}: {stdout}"
        );
        assert!(!stdout.contains(&root_display), "{label}: {stdout}");
    }

    let absolute_display = source.to_string_lossy().replace('\\', "/");
    let json = run(&root, Some(source.as_path()), "json");
    assert_eq!(
        json.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&json.stderr)
    );
    let report: Value = serde_json::from_slice(&json.stdout).expect("JSON output");
    let json_path = report["diagnostics"][0]["primary_span"]["path"]
        .as_str()
        .expect("JSON path");
    assert_eq!(json_path.replace('\\', "/"), absolute_display);

    let outside = root.join("caller");
    fs::create_dir(&outside).expect("caller directory");
    let external_absolute = run(&outside, Some(source.as_path()), "tty");
    let stdout = String::from_utf8_lossy(&external_absolute.stdout);
    assert_eq!(
        external_absolute.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&external_absolute.stderr)
    );
    assert!(
        stdout.contains(&format!("--> {absolute_display}:1:")),
        "{stdout}"
    );
    let external_relative = run(
        &outside,
        Some(std::path::Path::new("../src/main/java/Scratch.java")),
        "tty",
    );
    let stdout = String::from_utf8_lossy(&external_relative.stdout);
    assert_eq!(
        external_relative.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&external_relative.stderr)
    );
    assert!(
        // The project walk registers this file by its absolute module path.
        stdout.contains(&format!("--> {absolute_display}:1:")),
        "{stdout}"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one strict unused-local/method project gate covers configuration, project scope, fixes and detached mode"
)]
fn strict_unused_local_and_method_project_gate() {
    fn diagnostic_path(diagnostic: &Value, suffix: &str) -> bool {
        diagnostic["primary_span"]["path"]
            .as_str()
            .is_some_and(|path| path.replace('\\', "/").ends_with(suffix))
    }
    fn ranges(report: &Value, code: &str, suffix: Option<&str>) -> Vec<(usize, usize)> {
        let mut spans: Vec<_> = report["diagnostics"]
            .as_array()
            .expect("diagnostics array")
            .iter()
            .filter(|diagnostic| {
                diagnostic["code"].as_str() == Some(code)
                    && suffix.is_none_or(|suffix| diagnostic_path(diagnostic, suffix))
            })
            .map(|diagnostic| {
                let span = &diagnostic["primary_span"]["utf8_range"];
                (
                    usize::try_from(span["start"].as_u64().expect("start")).expect("start fits"),
                    usize::try_from(span["end"].as_u64().expect("end")).expect("end fits"),
                )
            })
            .collect();
        spans.sort_unstable();
        spans
    }
    fn name_span(source: &str, context: &str, name: &str) -> (usize, usize) {
        let start = source.find(context).expect("context present")
            + context.find(name).expect("name in context");
        (start, start + name.len())
    }
    fn sorted(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
        spans.sort_unstable();
        spans
    }

    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let home = root.join("jux-home");
    fs::create_dir_all(&home).expect("isolated home");
    let app_path = root.join("src/main/java/com/example/App.java");
    let peer_path = root.join("src/main/java/com/example/Peer.java");
    let test_path = root.join("src/test/java/com/example/AppTest.java");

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
            .expect("run jux command")
    };
    let init = run(&["init", "--group", "com.example", "--name", "app"]);
    assert!(
        init.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    assert!(
        app_path.is_file(),
        "init must create {}",
        app_path.display()
    );

    let write = |path: &std::path::Path, source: &str| {
        fs::create_dir_all(path.parent().expect("source parent")).expect("create source directory");
        fs::write(path, source).expect("write Java source");
    };
    let check = |extra: &[&str]| -> (Option<i32>, Value) {
        let mut args = vec!["check", "--format", "json"];
        args.extend_from_slice(extra);
        let output = run(&args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_ne!(
            output.status.code(),
            Some(2),
            "check {extra:?} failed: {stderr}"
        );
        let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "check {extra:?} returned invalid JSON: {error}; stdout: {}; stderr: {stderr}",
                String::from_utf8_lossy(&output.stdout)
            )
        });
        (output.status.code(), report)
    };

    let app_source = r#"package com.example;

import java.util.function.Supplier;

public final class App {
    private int field = 0;

    public static void main(String[] args) {
        int x = 1;
        int y = 2;
        y = 3;
        int z = 4;
        class Shadow {
            public void consume(int z) {
                System.out.println(z);
            }
        }
        new Shadow().consume(5);
        App app = new App();
        app.exercise();
        app.shadowParam(1);
    }

    private void exercise() {
        Runnable runnable = this::privateUsedByReference;
        runnable.run();
        int sum = over(1);
        System.out.println(sum);
        String captured = "captured";
        Supplier<String> supplier = () -> captured;
        System.out.println(supplier.get());
        String receiver = "receiver";
        Supplier<String> upper = receiver::toUpperCase;
        System.out.println(upper.get());
        int compound = 1;
        compound += 2;
        StringBuilder builder = new StringBuilder();
        builder.append("text");
        System.out.println(builder.length());
    }

    private void shadowParam(int x) {
        System.out.println(x);
    }

    private void privateUsedByReference() {
    }

    private int over(int value) {
        return value;
    }

    void f() {
    }

    void usedByPeer() {
    }

    void usedByTest() {
    }

    @Deprecated
    void annotated() {
    }

    // jux-ignore: style/unused-method
    private void suppressed() {
    }

    // jux-ignore: style/unused-method
    private void suppressedLocal() {
        // jux-ignore: style/unused-local
        int suppressed = 1;
    }
}
"#;
    let peer_source = r"package com.example;

public final class Peer {
    public void invoke(App app) {
        app.usedByPeer();
    }
}
";
    let test_source = r"package com.example;

public final class AppTest {
    public void invoke() {
        new App().usedByTest();
    }
}
";
    let parent_source = r"package com.example;

public class Parent {
    void hook() {
    }
}
";
    let child_source = r"package com.example;

public final class Child extends Parent {
    void hook() {
    }
}
";
    let task_source = r"package com.example;

public interface Task {
    void execute();
}
";
    let task_impl_source = r"package com.example;

public final class TaskImpl implements Task {
    public void execute() {
    }
}
";
    let marker_source = r"package com.example;

public @interface Marker {
    String value();
}
";
    let entry_source = r"package com.example;

public final class Entry {
    static void main(String[] args) {
    }

    static final class Varargs {
        static void main(String... args) {
        }
    }
}
";
    let recorded_source = r"package com.example;

import java.io.IOException;
import java.io.ObjectInputStream;
import java.io.ObjectOutputStream;
import java.io.Serializable;

public final class Recorded implements Serializable {
    private void writeObject(ObjectOutputStream out) throws IOException {
    }

    private void readObject(ObjectInputStream in) throws IOException, ClassNotFoundException {
    }

    private void readObjectNoData() {
    }

    private Object readResolve() {
        return this;
    }

    private Object writeReplace() {
        return this;
    }
}
";
    write(&app_path, app_source);
    write(&peer_path, peer_source);
    write(&test_path, test_source);
    write(
        &root.join("src/main/java/com/example/Parent.java"),
        parent_source,
    );
    write(
        &root.join("src/main/java/com/example/Child.java"),
        child_source,
    );
    write(
        &root.join("src/main/java/com/example/Task.java"),
        task_source,
    );
    write(
        &root.join("src/main/java/com/example/TaskImpl.java"),
        task_impl_source,
    );
    write(
        &root.join("src/main/java/com/example/Marker.java"),
        marker_source,
    );
    write(
        &root.join("src/main/java/com/example/Entry.java"),
        entry_source,
    );
    write(
        &root.join("src/main/java/com/example/Recorded.java"),
        recorded_source,
    );

    let base_locals = sorted(vec![
        name_span(app_source, "int x = 1;", "x"),
        name_span(app_source, "int y = 2;", "y"),
        name_span(app_source, "int z = 4;", "z"),
    ]);
    let base_methods = vec![name_span(app_source, "void f()", "f")];

    let (status, strict) = check(&["--preset", "strict"]);
    assert_eq!(
        status,
        Some(0),
        "strict warnings must stay warnings: {strict}"
    );
    assert_eq!(
        ranges(&strict, "style/unused-local", None),
        base_locals,
        "{strict}"
    );
    assert_eq!(
        ranges(&strict, "style/unused-method", None),
        base_methods,
        "{strict}"
    );
    assert_eq!(
        ranges(&strict, "style/unused-local", Some("com/example/App.java")),
        base_locals,
        "{strict}"
    );
    assert_eq!(
        ranges(&strict, "style/unused-method", Some("com/example/App.java")),
        base_methods,
        "{strict}"
    );
    let method_diagnostic = strict["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .find(|diagnostic| diagnostic["code"] == "style/unused-method")
        .expect("unused method diagnostic");
    let message = method_diagnostic["message"].as_str().expect("message");
    assert!(
        message.contains("current project") && message.contains("reflection"),
        "{message}"
    );

    let (status, default_preset) = check(&[]);
    assert_eq!(status, Some(0), "{default_preset}");
    assert!(
        default_preset["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .is_empty(),
        "default preset must not enable strict rules: {default_preset}"
    );

    let lint = run(&["lint", "--preset", "strict", "--format", "json"]);
    assert_eq!(
        lint.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&lint.stderr)
    );
    let lint_report: Value = serde_json::from_slice(&lint.stdout).expect("lint JSON");
    for diagnostic in lint_report["diagnostics"]
        .as_array()
        .expect("lint diagnostics")
    {
        assert!(
            !matches!(
                diagnostic["code"].as_str(),
                Some("style/unused-local" | "style/unused-method")
            ),
            "lint must not run semantic unused rules: {diagnostic}"
        );
    }
    let list_output = run(&["lint", "--list-rules"]);
    assert!(
        list_output.status.success(),
        "list rules failed: {}",
        String::from_utf8_lossy(&list_output.stderr)
    );
    let rules_list = String::from_utf8(list_output.stdout).expect("list rules UTF-8");
    for code in ["style/unused-local", "style/unused-method"] {
        assert!(
            rules_list
                .lines()
                .any(|line| line.starts_with(&format!("{code}\t"))),
            "missing {code} in {rules_list}"
        );
    }

    let (status, single) = check(&["--preset", "strict", "src/main/java/com/example/App.java"]);
    assert_eq!(status, Some(0), "{single}");
    assert_eq!(single["summary"]["checked_files"], 1, "{single}");
    assert_eq!(
        ranges(&single, "style/unused-local", Some("com/example/App.java")),
        base_locals,
        "{single}"
    );
    assert_eq!(
        ranges(&single, "style/unused-method", Some("com/example/App.java")),
        base_methods,
        "{single}"
    );

    let peer_calls_f = r"package com.example;

public final class Peer {
    public void invoke(App app) {
        app.usedByPeer();
        app.f();
    }
}
";
    write(&peer_path, peer_calls_f);
    let (_, called_by_peer) = check(&["--preset", "strict"]);
    assert!(
        ranges(&called_by_peer, "style/unused-method", None).is_empty(),
        "{called_by_peer}"
    );
    assert_eq!(
        ranges(&called_by_peer, "style/unused-local", None),
        base_locals,
        "{called_by_peer}"
    );
    let (_, single_called_by_peer) =
        check(&["--preset", "strict", "src/main/java/com/example/App.java"]);
    assert!(
        ranges(&single_called_by_peer, "style/unused-method", None).is_empty(),
        "{single_called_by_peer}"
    );
    write(&peer_path, peer_source);

    let test_calls_f = r"package com.example;

public final class AppTest {
    public void invoke() {
        App app = new App();
        app.usedByTest();
        app.f();
    }
}
";
    write(&test_path, test_calls_f);
    let (_, called_by_test) = check(&["--preset", "strict"]);
    assert!(
        ranges(&called_by_test, "style/unused-method", None).is_empty(),
        "{called_by_test}"
    );
    assert_eq!(
        ranges(&called_by_test, "style/unused-local", None),
        base_locals,
        "{called_by_test}"
    );
    write(&test_path, test_source);
    let (_, restored) = check(&["--preset", "strict"]);
    assert_eq!(
        ranges(&restored, "style/unused-method", None),
        base_methods,
        "{restored}"
    );

    let (_, select_local) = check(&["--select", "style/unused-local"]);
    assert_eq!(
        ranges(&select_local, "style/unused-local", None),
        base_locals,
        "{select_local}"
    );
    assert!(
        ranges(&select_local, "style/unused-method", None).is_empty(),
        "{select_local}"
    );
    let (_, select_method) = check(&["--select", "style/unused-method"]);
    assert!(
        ranges(&select_method, "style/unused-local", None).is_empty(),
        "{select_method}"
    );
    assert_eq!(
        ranges(&select_method, "style/unused-method", None),
        base_methods,
        "{select_method}"
    );
    let (_, ignore_local) = check(&["--preset", "strict", "--ignore", "style/unused-local"]);
    assert!(
        ranges(&ignore_local, "style/unused-local", None).is_empty(),
        "{ignore_local}"
    );
    assert_eq!(
        ranges(&ignore_local, "style/unused-method", None),
        base_methods,
        "{ignore_local}"
    );
    let (_, ignore_method) = check(&["--preset", "strict", "--ignore", "style/unused-method"]);
    assert_eq!(
        ranges(&ignore_method, "style/unused-local", None),
        base_locals,
        "{ignore_method}"
    );
    assert!(
        ranges(&ignore_method, "style/unused-method", None).is_empty(),
        "{ignore_method}"
    );

    let enable_config = "[lint]\npreset = \"minimal\"\n\n[lint.rules]\n\"style/unused-local\" = \"error\"\n\"style/unused-method\" = \"error\"\n";
    fs::write(root.join("rules.toml"), enable_config).expect("write enable config");
    let (status, configured) = check(&["--config", "rules.toml"]);
    assert_eq!(
        status,
        Some(1),
        "error-level findings must fail: {configured}"
    );
    assert_eq!(
        ranges(&configured, "style/unused-local", None),
        base_locals,
        "{configured}"
    );
    assert_eq!(
        ranges(&configured, "style/unused-method", None),
        base_methods,
        "{configured}"
    );
    for diagnostic in configured["diagnostics"].as_array().expect("diagnostics") {
        assert_eq!(diagnostic["severity"], "error", "{diagnostic}");
    }
    let disable_config =
        "[lint]\npreset = \"strict\"\n\n[lint.rules]\n\"style/unused-method\" = \"allow\"\n";
    fs::write(root.join("rules.toml"), disable_config).expect("write disable config");
    let (status, customized) = check(&["--config", "rules.toml"]);
    assert_eq!(status, Some(0), "{customized}");
    assert_eq!(
        ranges(&customized, "style/unused-local", None),
        base_locals,
        "{customized}"
    );
    assert!(
        ranges(&customized, "style/unused-method", None).is_empty(),
        "{customized}"
    );

    let before_app = fs::read_to_string(&app_path).expect("read App.java");
    let before_peer = fs::read_to_string(&peer_path).expect("read Peer.java");
    let before_test = fs::read_to_string(&test_path).expect("read AppTest.java");
    let fix_runs: [&[&str]; 2] = [
        &["--preset", "strict", "--fix"],
        &["--preset", "strict", "--fix", "--unsafe-fixes"],
    ];
    for extra in fix_runs {
        let (status, fixed) = check(extra);
        assert_eq!(status, Some(0), "{fixed}");
        assert_eq!(
            ranges(&fixed, "style/unused-local", None),
            base_locals,
            "{fixed}"
        );
        assert_eq!(
            ranges(&fixed, "style/unused-method", None),
            base_methods,
            "{fixed}"
        );
        assert_eq!(
            fs::read_to_string(&app_path).expect("read App.java"),
            before_app
        );
        assert_eq!(
            fs::read_to_string(&peer_path).expect("read Peer.java"),
            before_peer
        );
        assert_eq!(
            fs::read_to_string(&test_path).expect("read AppTest.java"),
            before_test
        );
    }

    let extra_local_source = app_source.replace(
        "        System.out.println(builder.length());\n",
        r"        System.out.println(builder.length());
        int field = 1;
        this.field = 2;
        int plain = 0;
        plain = 1;
        int compoundLocal = 1;
        compoundLocal += 2;
",
    );
    assert_ne!(extra_local_source, app_source, "local fixture insertion");
    write(&app_path, &extra_local_source);
    let (_, extra_locals) = check(&["--preset", "strict"]);
    let expected_extra_locals = sorted(vec![
        name_span(&extra_local_source, "int x = 1;", "x"),
        name_span(&extra_local_source, "int y = 2;", "y"),
        name_span(&extra_local_source, "int z = 4;", "z"),
        name_span(&extra_local_source, "int field = 1;", "field"),
        name_span(&extra_local_source, "int plain = 0;", "plain"),
    ]);
    assert_eq!(
        ranges(&extra_locals, "style/unused-local", None),
        expected_extra_locals,
        "{extra_locals}"
    );
    assert_eq!(
        ranges(&extra_locals, "style/unused-method", None),
        vec![name_span(&extra_local_source, "void f()", "f")],
        "{extra_locals}"
    );

    let mut extra_method_source = app_source.replace(
        "        System.out.println(builder.length());\n",
        r#"        System.out.println(builder.length());
        int picked = pick("x");
        System.out.println(picked);
        new Nested().nestedUsed();
"#,
    );
    extra_method_source = extra_method_source.replace(
        "    @Deprecated\n",
        r#"    private void unusedPrivate() {
    }

    private int pick(int value) {
        return value;
    }

    private int pick(String value) {
        return value.length();
    }

    private static final class Nested {
        private void nestedUnused() {
        }

        private void nestedUsed() {
            System.out.println("nested");
        }
    }

    @Deprecated
"#,
    );
    assert_ne!(extra_method_source, app_source, "method fixture insertion");
    write(&app_path, &extra_method_source);
    let (_, extra_methods) = check(&["--preset", "strict"]);
    let expected_extra_methods = sorted(vec![
        name_span(&extra_method_source, "void f()", "f"),
        name_span(
            &extra_method_source,
            "private void unusedPrivate()",
            "unusedPrivate",
        ),
        name_span(&extra_method_source, "private int pick(int value)", "pick"),
        name_span(
            &extra_method_source,
            "private void nestedUnused()",
            "nestedUnused",
        ),
    ]);
    assert_eq!(
        ranges(&extra_methods, "style/unused-local", None),
        sorted(vec![
            name_span(&extra_method_source, "int x = 1;", "x"),
            name_span(&extra_method_source, "int y = 2;", "y"),
            name_span(&extra_method_source, "int z = 4;", "z"),
        ]),
        "{extra_methods}"
    );
    assert_eq!(
        ranges(&extra_methods, "style/unused-method", None),
        expected_extra_methods,
        "{extra_methods}"
    );

    let detached_source = app_source.replace(
        "    @Deprecated\n",
        "    private void privateDetached() {\n    }\n\n    @Deprecated\n",
    );
    assert_ne!(detached_source, app_source, "detached fixture insertion");
    write(&app_path, &detached_source);
    let classes = root.join("classes");
    fs::create_dir_all(&classes).expect("classpath directory");
    let detached = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", &home)
        .env_remove("JUX_JDK")
        .env_remove("JUX_CACHE")
        .env_remove("JUX_CACHE_DIR")
        .env_remove("JUX_JDK_INDEX_URL")
        .args([
            "check",
            "--format",
            "json",
            "--preset",
            "strict",
            "--classpath",
        ])
        .arg(&classes)
        .args(["src/main/java/com/example/App.java"])
        .output()
        .expect("run detached check");
    assert_ne!(
        detached.status.code(),
        Some(2),
        "detached check failed: {}",
        String::from_utf8_lossy(&detached.stderr)
    );
    let detached_report: Value = serde_json::from_slice(&detached.stdout).expect("detached JSON");
    assert_eq!(
        ranges(&detached_report, "style/unused-local", None),
        sorted(vec![
            name_span(&detached_source, "int x = 1;", "x"),
            name_span(&detached_source, "int y = 2;", "y"),
            name_span(&detached_source, "int z = 4;", "z"),
        ]),
        "{detached_report}"
    );
    assert_eq!(
        ranges(&detached_report, "style/unused-method", None),
        vec![name_span(
            &detached_source,
            "private void privateDetached()",
            "privateDetached",
        )],
        "{detached_report}"
    );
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
    let mut fences = readme
        .split("```toml\n")
        .skip(1)
        .filter(|block| block.starts_with("[package]\n"));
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
        Some(0),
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
    assert_eq!(report["diagnostics"][0]["severity"], "warning");
    assert!(!String::from_utf8_lossy(&checked.stderr).contains("partial project model"));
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

#[cfg(unix)]
#[test]
fn check_permission_errors_include_failing_path_and_os_reason() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let home = root.join("jux-home");
    let file = root.join("Restricted.java");
    fs::write(&file, "class Restricted {}\n").expect("write source");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).expect("restrict source");
    let output = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", &home)
        .args(["check", "--format", "json", "Restricted.java"])
        .output()
        .expect("check unreadable source");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("restore source");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("Restricted.java"), "{stderr}");
    assert!(stderr.contains("Permission denied"), "{stderr}");

    let directory = root.join("restricted");
    fs::create_dir(&directory).expect("restricted directory");
    let canonical = directory.canonicalize().expect("normalize directory path");
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o000)).expect("restrict dir");
    let output = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", &home)
        .args(["check", "--format", "json"])
        .output()
        .expect("check unreadable directory");
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).expect("restore dir");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(&canonical.display().to_string()),
        "missing directory path in {stderr:?}"
    );
    assert!(stderr.contains("Permission denied"), "{stderr}");

    let manifest = root.join("jux.toml");
    fs::write(&manifest, "[package]\nname = 'app'\n").expect("write manifest");
    fs::set_permissions(&manifest, fs::Permissions::from_mode(0o000)).expect("restrict manifest");
    let output = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", &home)
        .args(["check", "--format", "json"])
        .output()
        .expect("check unreadable manifest");
    fs::set_permissions(&manifest, fs::Permissions::from_mode(0o644)).expect("restore manifest");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(
            &manifest
                .canonicalize()
                .expect("manifest path")
                .display()
                .to_string()
        ),
        "missing manifest path in {stderr:?}"
    );
    assert!(stderr.contains("Permission denied"), "{stderr}");
}

#[test]
fn project_notes_are_absent_for_empty_native_project_and_dependency_free_script() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let home = root.join("jux-home");
    let init = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", &home)
        .args(["init", "--group", "org.demo", "--name", "demo"])
        .output()
        .expect("run init");
    assert_eq!(
        init.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    assert!(!root.join("jux.lock").exists(), "init created a lockfile");
    fs::create_dir_all(root.join("src/test/java")).expect("empty test source root");
    let checked = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", &home)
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
        .expect("check generated project");
    let stderr = String::from_utf8_lossy(&checked.stderr);
    assert_eq!(
        checked.status.code(),
        Some(0),
        "stdout: {}\nstderr: {stderr}",
        String::from_utf8_lossy(&checked.stdout)
    );
    let report: Value = serde_json::from_slice(&checked.stdout).expect("project check JSON");
    assert_eq!(report["summary"]["checked_files"], 1);
    assert!(!stderr.contains("note: partial project model"), "{stderr}");
    assert!(
        !stderr.contains("note: partial test compilation"),
        "{stderr}"
    );
    assert!(!root.join("jux.lock").exists(), "check created a lockfile");

    let script_dir = TempDir::new().expect("script directory");
    fs::write(
        script_dir.path().join("Script.java"),
        "/// jux\n///\nclass Script {}\n",
    )
    .expect("write dependency-free script");
    let script = Command::new(JUX)
        .current_dir(script_dir.path())
        .env("JUX_HOME", script_dir.path().join("jux-home"))
        .args([
            "check",
            "--format",
            "json",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "Script.java",
        ])
        .output()
        .expect("check script");
    let stderr = String::from_utf8_lossy(&script.stderr);
    assert_eq!(
        script.status.code(),
        Some(0),
        "stdout: {}\nstderr: {stderr}",
        String::from_utf8_lossy(&script.stdout)
    );
    assert!(!stderr.contains("note: partial project model"), "{stderr}");
    assert!(
        !stderr.contains("note: partial test compilation"),
        "{stderr}"
    );
}

#[test]
fn script_dependency_notes_remain_until_explicit_classpath() {
    for header in [
        "/// jux\n/// dependencies = [\"org.example:dep:1.0\"]\n///\nclass Script {}\n",
        "/// jux\n/// boms = [\"org.example:bom:1.0\"]\n///\nclass Script {}\n",
    ] {
        let temp = TempDir::new().expect("temporary directory");
        fs::write(temp.path().join("Script.java"), header).expect("write script");
        let run = |extra: &[&str]| {
            Command::new(JUX)
                .current_dir(temp.path())
                .env("JUX_HOME", temp.path().join("jux-home"))
                .args([
                    "check",
                    "--format",
                    "json",
                    "--preset",
                    "minimal",
                    "--select",
                    "suspicious/lowercase-long-suffix",
                ])
                .args(extra)
                .arg("Script.java")
                .output()
                .expect("run check")
        };
        let unsynced = run(&[]);
        let stderr = String::from_utf8_lossy(&unsynced.stderr);
        assert_eq!(unsynced.status.code(), Some(0), "stderr: {stderr}");
        assert!(
            stderr.contains(
                "note: partial project model: script dependencies are unavailable without --sync or --classpath"
            ),
            "{stderr}"
        );
        assert!(
            !stderr.contains("note: partial test compilation"),
            "{stderr}"
        );
        let explicit = run(&["--classpath", "."]);
        let stderr = String::from_utf8_lossy(&explicit.stderr);
        assert_eq!(explicit.status.code(), Some(0), "stderr: {stderr}");
        assert!(!stderr.contains("note: partial project model"), "{stderr}");
        assert!(
            !stderr.contains("note: partial test compilation"),
            "{stderr}"
        );
    }
}

#[test]
fn dependency_project_without_lock_reports_test_gap_only_for_selected_test_files() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::write(
        root.join("jux.toml"),
        "[package]\ngroup = 'org.demo'\nname = 'demo'\n[dependencies]\n'org.example:dep' = '1.0'\n",
    )
    .expect("write manifest");
    let main_path = root.join("src/main/java/org/demo/App.java");
    fs::create_dir_all(main_path.parent().expect("main source parent")).expect("main source root");
    fs::write(&main_path, "package org.demo; class App {}\n").expect("main source");
    let run = |path: &str| {
        Command::new(JUX)
            .current_dir(root)
            .env("JUX_HOME", root.join("jux-home"))
            .args([
                "check",
                "--format",
                "json",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                path,
            ])
            .output()
            .expect("run check")
    };
    let main_only = run("src/main/java/org/demo/App.java");
    let stdout = String::from_utf8_lossy(&main_only.stdout);
    let stderr = String::from_utf8_lossy(&main_only.stderr);
    assert_ne!(
        main_only.status.code(),
        Some(2),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stderr.contains("note: partial project model:"), "{stderr}");
    assert!(
        !stderr.contains("note: partial test compilation"),
        "{stderr}"
    );

    let test_path = root.join("src/test/java/org/demo/AppTest.java");
    fs::create_dir_all(test_path.parent().expect("test source parent")).expect("test source root");
    fs::write(&test_path, "package org.demo; class AppTest {}\n").expect("test source");
    let test = run("src/test/java/org/demo/AppTest.java");
    let stdout = String::from_utf8_lossy(&test.stdout);
    let stderr = String::from_utf8_lossy(&test.stderr);
    assert_ne!(
        test.status.code(),
        Some(2),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stderr.contains("note: partial project model:"), "{stderr}");
    assert_eq!(
        stderr
            .matches("note: partial test compilation for ")
            .count(),
        1,
        "{stderr}"
    );
    assert!(
        stderr.contains("test graph unavailable; run jux sync"),
        "{stderr}"
    );

    let main_again = run("src/main/java/org/demo/App.java");
    let stderr = String::from_utf8_lossy(&main_again.stderr);
    assert!(stderr.contains("note: partial project model:"), "{stderr}");
    assert!(
        !stderr.contains("note: partial test compilation"),
        "{stderr}"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "keep the fixture and its end-to-end assertions together"
)]
fn missing_jdk_and_corrupt_lock_keep_project_notes_visible() {
    use jux_manifest::{LoadedWorkspace, LockModule, Lockfile};
    let missing = TempDir::new().expect("temporary directory");
    let root = missing.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'missing-jdk'\n").expect("manifest");
    let source = root.join("src/main/java/App.java");
    fs::create_dir_all(source.parent().expect("source parent")).expect("source root");
    fs::write(&source, "class App {}\n").expect("source");
    let empty_bin = root.join("empty-bin");
    fs::create_dir(&empty_bin).expect("empty PATH directory");
    let home = root.join("home");
    fs::create_dir(&home).expect("isolated home");
    let output = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("jux-home"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env_remove("JAVA_HOME")
        .env_remove("JUX_JDK")
        .env("PATH", &empty_bin)
        .args([
            "check",
            "--format",
            "json",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "src/main/java/App.java",
        ])
        .output()
        .expect("check without JDK");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("note: partial project model:")
            && stderr.to_ascii_lowercase().contains("jdk"),
        "{stderr}"
    );

    let corrupt = TempDir::new().expect("temporary directory");
    let root = corrupt.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'corrupt-lock'\n").expect("manifest");
    let source = root.join("src/main/java/App.java");
    fs::create_dir_all(source.parent().expect("source parent")).expect("source root");
    fs::write(&source, "class App {}\n").expect("source");
    fs::write(root.join("jux.lock"), "invalid = [\n").expect("corrupt lock");
    let output = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("jux-home"))
        .args([
            "check",
            "--format",
            "json",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "src/main/java/App.java",
        ])
        .output()
        .expect("check with corrupt lock");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("note: partial project model:"), "{stderr}");
    assert!(stderr.contains("lockfile"), "{stderr}");

    let stale = TempDir::new().expect("temporary directory");
    let root = stale.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'stale-lock'\n").expect("manifest");
    let source = root.join("src/main/java/App.java");
    fs::create_dir_all(source.parent().expect("source parent")).expect("source root");
    fs::write(&source, "class App {}\n").expect("source");
    let workspace = LoadedWorkspace::load(root).expect("load workspace");
    let lock = Lockfile {
        manifest_hash: format!("sha256:{}", workspace.manifest_hash()),
        module: workspace
            .modules
            .iter()
            .map(|module| LockModule {
                id: module.id.clone(),
                ..LockModule::default()
            })
            .collect(),
        ..Lockfile::default()
    };
    lock.save(&root.join("jux.lock")).expect("save lock");
    fs::write(
        root.join("jux.toml"),
        "[package]\nname = 'stale-lock-changed'\n",
    )
    .expect("change manifest");
    let output = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("jux-home"))
        .args([
            "check",
            "--format",
            "json",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "src/main/java/App.java",
        ])
        .output()
        .expect("check with stale lock");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("note: partial project model:"), "{stderr}");
    assert!(stderr.contains("lockfile is stale"), "{stderr}");
}

#[test]
fn partial_project_without_gap_uses_generic_incomplete_note() {
    use jux_project::model::{
        BuildSystemKind, CompletenessStatus, JdkDescriptor, ModelCompleteness, ModuleModel,
        ProjectModel, SCHEMA_VERSION_V0, SourceRoot, SourceRootKind,
    };

    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::write(root.join("App.java"), "class App {}\n").expect("source");
    let model = ProjectModel {
        schema_version: SCHEMA_VERSION_V0,
        workspace_root: root.into(),
        build_system: BuildSystemKind::Jux,
        completeness: ModelCompleteness {
            status: CompletenessStatus::Partial,
            gaps: Vec::new(),
        },
        jdks: [(
            "default".into(),
            JdkDescriptor {
                feature: Some("21".parse().expect("release")),
                ..JdkDescriptor::default()
            },
        )]
        .into_iter()
        .collect(),
        modules: vec![ModuleModel {
            id: "default".into(),
            name: "default".into(),
            root: root.into(),
            jdk: "default".into(),
            source_roots: vec![SourceRoot {
                path: root.into(),
                kind: SourceRootKind::Main,
            }],
            ..ModuleModel::default()
        }],
    };
    fs::write(
        root.join("model.json"),
        serde_json::to_vec(&model).expect("model JSON"),
    )
    .expect("write model");
    let output = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("jux-home"))
        .args([
            "check",
            "--project",
            "model.json",
            "--format",
            "json",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "App.java",
        ])
        .output()
        .expect("check partial project");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("note: partial project model: compilation information is incomplete"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("note: partial test compilation"),
        "{stderr}"
    );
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
fn check_fix_summary_counts_safe_and_multi_edit_fixes_and_repeat_zero() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let file = root.join("Scratch.java");
    fs::write(&file, "class Scratch { long n = 1l; }\n").expect("write source");
    let run = |args: &[&str]| {
        Command::new(JUX)
            .current_dir(root)
            .env("JUX_HOME", root.join("jux-home"))
            .args([
                "check",
                "--fix",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "--color",
                "never",
            ])
            .args(args)
            .output()
            .expect("run check")
    };
    let first = run(&["Scratch.java"]);
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert_eq!(first.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr.matches("Applied ").count(), 1, "{stderr}");
    assert!(
        stderr.contains("Applied 1 fixes; 0 diagnostics remaining"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&file).expect("fixed source"),
        "class Scratch { long n = 1L; }\n"
    );
    let second = run(&["Scratch.java"]);
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains("Applied 0 fixes; 0 diagnostics remaining"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&file).expect("unchanged source"),
        "class Scratch { long n = 1L; }\n"
    );

    let array_file = root.join("Array.java");
    fs::write(&array_file, "class Array { int values[] = new int[1]; }\n")
        .expect("write array source");
    let array = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("jux-home"))
        .args([
            "check",
            "--fix",
            "--preset",
            "minimal",
            "--select",
            "style/c-style-array-declarator",
            "--color",
            "never",
            "Array.java",
        ])
        .output()
        .expect("run array check");
    let stderr = String::from_utf8_lossy(&array.stderr);
    assert_eq!(array.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr.matches("Applied ").count(), 1, "{stderr}");
    assert!(
        stderr.contains("Applied 1 fixes; 0 diagnostics remaining"),
        "{stderr}"
    );
    let fixed_array = fs::read_to_string(&array_file).expect("fixed array source");
    assert!(fixed_array.contains("int[] values"), "{fixed_array}");
    assert!(!fixed_array.contains("values[]"), "{fixed_array}");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "keep the fixture and its end-to-end assertions together"
)]
fn check_fix_summary_tracks_unsafe_and_remaining_warning_rounds() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let import_file = root.join("ImportSample.java");
    let original_import = "import java.lang.String;\nclass ImportSample { String value; }\n";
    fs::write(&import_file, original_import).expect("write import sample");
    let run_import = |extra: &[&str]| {
        Command::new(JUX)
            .current_dir(root)
            .env("JUX_HOME", root.join("jux-home"))
            .args([
                "check",
                "--fix",
                "--preset",
                "minimal",
                "--select",
                "style/java-lang-import",
                "--color",
                "never",
            ])
            .args(extra)
            .arg("ImportSample.java")
            .output()
            .expect("run import check")
    };
    let safe_only = run_import(&[]);
    let stderr = String::from_utf8_lossy(&safe_only.stderr);
    assert_eq!(safe_only.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains("Applied 0 fixes; 1 diagnostics remaining"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&import_file).expect("unchanged import source"),
        original_import
    );
    let unsafe_applied = run_import(&["--unsafe-fixes"]);
    let stderr = String::from_utf8_lossy(&unsafe_applied.stderr);
    assert_eq!(unsafe_applied.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains("Applied 1 fixes; 0 diagnostics remaining"),
        "{stderr}"
    );
    let fixed_import = fs::read_to_string(&import_file).expect("fixed import source");
    assert!(
        !fixed_import.contains("import java.lang.String"),
        "{fixed_import}"
    );
    assert!(fixed_import.contains("String value;"), "{fixed_import}");
    let repeated = run_import(&["--unsafe-fixes"]);
    let stderr = String::from_utf8_lossy(&repeated.stderr);
    assert_eq!(repeated.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains("Applied 0 fixes; 0 diagnostics remaining"),
        "{stderr}"
    );

    let remaining_file = root.join("Remaining.java");
    fs::write(
        &remaining_file,
        "class Remaining { long n = 1l; int a, b; }\n",
    )
    .expect("write remaining source");
    let run_remaining = |deny_warnings: bool| {
        let mut command = Command::new(JUX);
        command
            .current_dir(root)
            .env("JUX_HOME", root.join("jux-home"))
            .args([
                "check",
                "--fix",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix,style/multiple-variable-declarations",
                "--color",
                "never",
            ]);
        if deny_warnings {
            command.arg("--deny-warnings");
        }
        command
            .arg("Remaining.java")
            .output()
            .expect("run remaining check")
    };
    let remaining = run_remaining(false);
    let stderr = String::from_utf8_lossy(&remaining.stderr);
    assert_eq!(remaining.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains("Applied 1 fixes; 1 diagnostics remaining"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&remaining_file).expect("remaining fixed source"),
        "class Remaining { long n = 1L; int a, b; }\n"
    );
    let remaining_again = run_remaining(true);
    let stderr = String::from_utf8_lossy(&remaining_again.stderr);
    assert_eq!(remaining_again.status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("Applied 0 fixes; 1 diagnostics remaining"),
        "{stderr}"
    );
}

#[test]
fn check_fix_summary_aggregates_multiple_files_once() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::write(root.join("A.java"), "class A { long a = 1l; }\n").expect("write A");
    fs::write(root.join("B.java"), "class B { long b = 2l; }\n").expect("write B");
    let run = || {
        Command::new(JUX)
            .current_dir(root)
            .env("JUX_HOME", root.join("jux-home"))
            .args([
                "check",
                "--fix",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "--color",
                "never",
                "A.java",
                "B.java",
            ])
            .output()
            .expect("run multi-file check")
    };
    let first = run();
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert_eq!(first.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr.matches("Applied ").count(), 1, "{stderr}");
    assert!(
        stderr.contains("Applied 2 fixes; 0 diagnostics remaining"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(root.join("A.java")).expect("fixed A"),
        "class A { long a = 1L; }\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("B.java")).expect("fixed B"),
        "class B { long b = 2L; }\n"
    );
    let second = run();
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains("Applied 0 fixes; 0 diagnostics remaining"),
        "{stderr}"
    );
}

#[test]
fn check_stdin_fix_keeps_stdout_source_and_summary_after_diagnostics() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let run = |source: &str| {
        let mut child = Command::new(JUX)
            .current_dir(root)
            .env("JUX_HOME", root.join("jux-home"))
            .args([
                "check",
                "--stdin-filename",
                "Virtual.java",
                "--fix",
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix,style/multiple-variable-declarations",
                "--color",
                "never",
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
            .write_all(source.as_bytes())
            .expect("write stdin");
        child.wait_with_output().expect("wait for stdin check")
    };
    let first = run("class Virtual { long n = 1l; int a, b; }\n");
    let expected = "class Virtual { long n = 1L; int a, b; }\n";
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert_eq!(first.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(String::from_utf8_lossy(&first.stdout), expected);
    assert_eq!(stderr.matches("Applied ").count(), 1, "{stderr}");
    assert!(
        stderr.contains("Applied 1 fixes; 1 diagnostics remaining"),
        "{stderr}"
    );
    let diagnostic = stderr
        .find("style/multiple-variable-declarations")
        .expect("diagnostic on stderr");
    let summary = stderr.find("Applied ").expect("summary on stderr");
    assert!(
        diagnostic < summary,
        "summary must follow diagnostics: {stderr}"
    );
    let second = run(expected);
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(String::from_utf8_lossy(&second.stdout), expected);
    assert!(
        stderr.contains("Applied 0 fixes; 1 diagnostics remaining"),
        "{stderr}"
    );
}

#[test]
fn structured_check_fix_outputs_do_not_include_summary_text() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let file = root.join("Sample.java");
    let dirty = "class Sample { long n = 1l; }\n";
    let fixed = "class Sample { long n = 1L; }\n";
    for format in ["json", "sarif", "checkstyle"] {
        fs::write(&file, dirty).expect("write dirty source");
        let output = Command::new(JUX)
            .current_dir(root)
            .env("JUX_HOME", root.join("jux-home"))
            .args([
                "check",
                "--fix",
                "--format",
                format,
                "--preset",
                "minimal",
                "--select",
                "suspicious/lowercase-long-suffix",
                "Sample.java",
            ])
            .output()
            .expect("run structured check");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(0),
            "format {format}: stdout: {stdout}\nstderr: {stderr}"
        );
        assert!(!stdout.contains("Applied "), "format {format}: {stdout}");
        assert!(!stderr.contains("Applied "), "format {format}: {stderr}");
        assert_eq!(
            fs::read_to_string(&file).expect("fixed source"),
            fixed,
            "format {format}"
        );
        match format {
            "json" => {
                let report: Value = serde_json::from_slice(&output.stdout).expect("check JSON");
                assert_eq!(report["summary"]["total"], 0);
            }
            "sarif" => {
                let report: Value = serde_json::from_slice(&output.stdout).expect("check SARIF");
                assert_eq!(
                    report["runs"][0]["results"]
                        .as_array()
                        .expect("SARIF results")
                        .len(),
                    0
                );
            }
            "checkstyle" => assert!(stdout.contains("<checkstyle"), "{stdout}"),
            _ => unreachable!(),
        }
    }

    let mut child = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("jux-home"))
        .args([
            "check",
            "--fix",
            "--format",
            "json",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "--stdin-filename",
            "Virtual.java",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stdin JSON check");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(dirty.as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait stdin JSON check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stdout, fixed);
    assert!(!stderr.contains("Applied "), "{stderr}");
    let report: Value = serde_json::from_slice(&output.stderr).expect("stdin check JSON");
    assert_eq!(report["summary"]["total"], 0);
}

#[test]
fn check_fix_summary_keeps_error_exit_status() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let file = root.join("Broken.java");
    fs::write(&file, "class Broken { long n = 1l; int a, b; }\n").expect("write source");
    fs::write(
        root.join("rules.toml"),
        "[lint]\n[lint.rules]\n'style/multiple-variable-declarations' = 'error'\n",
    )
    .expect("write lint config");
    let output = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("jux-home"))
        .args([
            "check",
            "--fix",
            "--config",
            "rules.toml",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix,style/multiple-variable-declarations",
            "--color",
            "never",
            "Broken.java",
        ])
        .output()
        .expect("run check with error diagnostic");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("Applied 1 fixes; 1 diagnostics remaining"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&file).expect("fixed source"),
        "class Broken { long n = 1L; int a, b; }\n"
    );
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
fn invalid_script_headers_report_one_path_for_run_and_check() {
    for (label, source, detail) in [
        (
            "unterminated",
            "/// jux\n/// release = \"21\"\nclass Broken {}\n",
            "unterminated jux header",
        ),
        (
            "credentials",
            "/// jux\n/// [[repositories]]\n/// id = \"bad\"\n/// url = \"https://user:s3cr3t-token@example.invalid/repo\"\n///\nclass Broken {}\n",
            "credentials are not permitted",
        ),
    ] {
        for mode in ["run", "check-file", "check-stdin"] {
            let temp = TempDir::new().expect("temporary directory");
            let cwd = temp.path();
            let file_name = "BrokenHeader.java";
            if mode != "check-stdin" {
                fs::write(cwd.join(file_name), source).expect("write script");
            }
            let mut command = Command::new(JUX);
            command
                .current_dir(cwd)
                .env("JUX_HOME", cwd.join("jux-home"));
            match mode {
                "run" => {
                    command.args(["run", file_name]);
                }
                "check-file" => {
                    command.args(["check", "--format", "json", file_name]);
                }
                "check-stdin" => {
                    command.args(["check", "--format", "json", "--stdin-filename", file_name]);
                }
                _ => unreachable!(),
            }
            let output = if mode == "check-stdin" {
                let mut child = command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("start stdin check");
                child
                    .stdin
                    .take()
                    .expect("stdin")
                    .write_all(source.as_bytes())
                    .expect("write stdin");
                child.wait_with_output().expect("wait for stdin check")
            } else {
                command.output().expect("run jux")
            };
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert_eq!(
                output.status.code(),
                Some(2),
                "{label}/{mode}: stdout: {}\nstderr: {stderr}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(output.stdout.is_empty(), "{label}/{mode}: {stderr}");
            assert!(
                stderr.contains("invalid header in "),
                "{label}/{mode}: {stderr}"
            );
            assert!(stderr.contains(detail), "{label}/{mode}: {stderr}");
            assert_eq!(
                stderr.matches(file_name).count(),
                1,
                "{label}/{mode}: {stderr}"
            );
            assert!(!stderr.contains("<script>:"), "{label}/{mode}: {stderr}");
            assert!(!stderr.contains("s3cr3t-token"), "{label}/{mode}: {stderr}");
        }
    }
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
#[expect(
    clippy::too_many_lines,
    reason = "keep the fixture and its end-to-end assertions together"
)]
fn sarif_rule_lists_match_report_scope_and_reference_results() {
    use jux_lint::RuleTier;

    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    fs::write(
        root.join("Sample.java"),
        "import java.util.List;\npublic class Sample { long n = 1l; }\n",
    )
    .expect("sample source");
    fs::write(root.join("Clean.java"), "public class Clean {}\n").expect("clean source");
    let run = |args: &[&str]| {
        Command::new(JUX)
            .current_dir(root)
            .env("JUX_HOME", root.join("jux-home"))
            .args(args)
            .output()
            .expect("run jux")
    };
    let rule_ids = |document: &Value| -> Vec<String> {
        document["runs"][0]["tool"]["driver"]["rules"]
            .as_array()
            .expect("SARIF rules")
            .iter()
            .map(|rule| rule["id"].as_str().expect("rule id").to_owned())
            .collect()
    };
    let result_ids = |document: &Value| -> Vec<String> {
        document["runs"][0]["results"]
            .as_array()
            .expect("SARIF results")
            .iter()
            .map(|result| result["ruleId"].as_str().expect("rule id").to_owned())
            .collect()
    };
    let all: Vec<String> = jux_lint::rules()
        .iter()
        .map(|rule| rule.code.to_owned())
        .collect();
    let syntax: Vec<String> = jux_lint::rules()
        .iter()
        .filter(|rule| rule.tier == RuleTier::Syntax)
        .map(|rule| rule.code.to_owned())
        .collect();

    let lint = run(&[
        "lint",
        "--format",
        "sarif",
        "--preset",
        "minimal",
        "--select",
        "suspicious/lowercase-long-suffix,style/unused-import",
        "Sample.java",
    ]);
    let stderr = String::from_utf8_lossy(&lint.stderr);
    assert_eq!(lint.status.code(), Some(0), "{stderr}");
    let document: Value = serde_json::from_slice(&lint.stdout).expect("lint SARIF");
    assert_eq!(rule_ids(&document).as_slice(), syntax.as_slice());
    let results = result_ids(&document);
    assert!(
        results
            .iter()
            .any(|code| code == "suspicious/lowercase-long-suffix"),
        "{results:?}"
    );
    assert!(
        !results.iter().any(|code| code == "style/unused-import"),
        "{results:?}"
    );
    assert!(
        results.iter().all(|code| syntax.contains(code)),
        "{results:?}"
    );

    let mut child = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("jux-home"))
        .args([
            "lint",
            "--format",
            "sarif",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "--stdin-filename",
            "StdinSample.java",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stdin lint");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"class StdinSample { long n = 1l; }\n")
        .expect("write stdin");
    let stdin = child.wait_with_output().expect("wait for stdin lint");
    let stderr = String::from_utf8_lossy(&stdin.stderr);
    assert_eq!(stdin.status.code(), Some(0), "{stderr}");
    let document: Value = serde_json::from_slice(&stdin.stdout).expect("stdin lint SARIF");
    assert_eq!(rule_ids(&document).as_slice(), syntax.as_slice());
    let results = result_ids(&document);
    assert!(
        results
            .iter()
            .any(|code| code == "suspicious/lowercase-long-suffix"),
        "{results:?}"
    );
    assert!(
        results.iter().all(|code| syntax.contains(code)),
        "{results:?}"
    );

    let check = run(&[
        "check",
        "--format",
        "sarif",
        "--preset",
        "minimal",
        "--select",
        "suspicious/lowercase-long-suffix,style/unused-import",
        "Sample.java",
    ]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(check.status.code(), Some(0), "{stderr}");
    let document: Value = serde_json::from_slice(&check.stdout).expect("check SARIF");
    assert_eq!(rule_ids(&document).as_slice(), all.as_slice());
    let results = result_ids(&document);
    assert!(
        results.iter().any(|code| code == "style/unused-import"),
        "{results:?}"
    );
    assert!(
        results
            .iter()
            .any(|code| code == "suspicious/lowercase-long-suffix"),
        "{results:?}"
    );
    assert!(results.iter().all(|code| all.contains(code)), "{results:?}");

    let assert_empty_results = |label: &str, args: &[&str], expected: &[String]| {
        let output = run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{label}: {stderr}");
        let document: Value = serde_json::from_slice(&output.stdout).expect("clean SARIF");
        assert_eq!(
            rule_ids(&document).as_slice(),
            expected,
            "{label} rule list"
        );
        assert!(
            document["runs"][0]["results"]
                .as_array()
                .expect("SARIF results")
                .is_empty(),
            "{label}"
        );
    };
    assert_empty_results(
        "lint",
        &[
            "lint",
            "--format",
            "sarif",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "Clean.java",
        ],
        &syntax,
    );
    assert_empty_results(
        "check",
        &[
            "check",
            "--format",
            "sarif",
            "--preset",
            "minimal",
            "--select",
            "suspicious/lowercase-long-suffix",
            "Clean.java",
        ],
        &all,
    );

    for subcommand in ["lint", "check"] {
        let output = run(&[subcommand, "--list-rules"]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{subcommand}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let listed: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| line.split_once('\t').expect("rule list tab").0.to_owned())
            .collect();
        assert_eq!(listed, all, "{subcommand} --list-rules");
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
#[expect(
    clippy::too_many_lines,
    reason = "covers both redundant-import rules across merge, disable, suppression, severity, and lint-only fixes"
)]
fn import_merge_prefers_specific_rule_and_safe_delete() {
    let temp = TempDir::new().expect("temporary directory");
    for (index, (source, specific, import_line)) in [
        (
            "package org.demo;\nimport org.demo.App;\nclass Demo {}\n",
            "style/same-package-import",
            "import org.demo.App;\n",
        ),
        (
            "import java.lang.String;\nclass Demo {}\n",
            "style/java-lang-import",
            "import java.lang.String;\n",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let root = temp.path().join(format!("case{index}"));
        fs::create_dir(&root).expect("case directory");
        if source.starts_with("package") {
            fs::write(root.join("App.java"), "package org.demo;\nclass App {}\n")
                .expect("same-package import target");
        }
        let file = root.join("Demo.java");
        let fixed = source.replacen(import_line, "", 1);
        let write_source = |text: &str| fs::write(&file, text).expect("write demo source");
        let run = |args: &[&str]| {
            Command::new(JUX)
                .current_dir(&root)
                .env("JUX_HOME", root.join("jux-home"))
                .args(args)
                .arg("Demo.java")
                .output()
                .expect("run jux")
        };
        let parse_report = |output: &std::process::Output, label: &str| -> Value {
            assert_eq!(
                output.status.code(),
                Some(0),
                "{specific} {label}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice(&output.stdout).expect("JSON diagnostics")
        };

        write_source(source);
        let output = run(&["check", "--format", "json"]);
        let report = parse_report(&output, "merged");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{specific}: {report}");
        assert_eq!(diagnostics[0]["code"], specific, "{report}");
        assert_eq!(diagnostics[0]["severity"], "warning", "{report}");
        let suggestions = diagnostics[0]["fixes"].as_array().expect("fixes");
        assert_eq!(suggestions.len(), 1, "{specific}: {report}");
        assert_eq!(suggestions[0]["applicability"], "safe", "{report}");

        let output = run(&["check", "--fix"]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{specific} check --fix: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(&file).expect("fixed source"),
            fixed,
            "{specific}"
        );

        write_source(source);
        let output = run(&["check", "--format", "json", "--ignore", specific]);
        let report = parse_report(&output, "ignore specific");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{specific}: {report}");
        assert_eq!(diagnostics[0]["code"], "style/unused-import", "{report}");
        assert_eq!(diagnostics[0]["fixes"][0]["applicability"], "safe");

        let suppressed_specific = source.replacen(
            import_line,
            &format!("// jux-ignore: {specific}\n{import_line}"),
            1,
        );
        write_source(&suppressed_specific);
        let output = run(&["check", "--format", "json"]);
        let report = parse_report(&output, "suppress specific");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{specific}: {report}");
        assert_eq!(diagnostics[0]["code"], "style/unused-import", "{report}");
        assert_eq!(diagnostics[0]["fixes"][0]["applicability"], "safe");

        write_source(source);
        let output = run(&[
            "check",
            "--format",
            "json",
            "--ignore",
            "style/unused-import",
        ]);
        let report = parse_report(&output, "ignore unused");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{specific}: {report}");
        assert_eq!(diagnostics[0]["code"], specific, "{report}");
        assert_eq!(diagnostics[0]["fixes"][0]["applicability"], "unsafe");

        let suppressed_unused = source.replacen(
            import_line,
            &format!("// jux-ignore: style/unused-import\n{import_line}"),
            1,
        );
        write_source(&suppressed_unused);
        let output = run(&["check", "--format", "json"]);
        let report = parse_report(&output, "suppress unused");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{specific}: {report}");
        assert_eq!(diagnostics[0]["code"], specific, "{report}");
        assert_eq!(diagnostics[0]["fixes"][0]["applicability"], "unsafe");

        write_source(source);
        let output = run(&["check", "--deny-warnings", "--format", "json"]);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{specific} deny-warnings: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("JSON diagnostics");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{specific}: {report}");
        assert_eq!(diagnostics[0]["code"], specific, "{report}");

        fs::write(
            root.join("severity.toml"),
            "[lint]\n[lint.rules]\n'style/unused-import' = 'error'\n",
        )
        .expect("severity config");
        let output = run(&["check", "--config", "severity.toml", "--format", "json"]);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{specific}: severity override"
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("JSON diagnostics");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{specific}: {report}");
        assert_eq!(diagnostics[0]["code"], specific, "{report}");
        assert_eq!(diagnostics[0]["severity"], "error", "{report}");

        write_source(source);
        let output = run(&["lint", "--format", "json"]);
        let report = parse_report(&output, "lint");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{specific}: {report}");
        assert_eq!(diagnostics[0]["code"], specific, "{report}");
        assert_eq!(diagnostics[0]["fixes"][0]["applicability"], "unsafe");

        let output = run(&["lint", "--fix"]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{specific} lint --fix: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(&file).expect("lint safe-only source"),
            source,
            "{specific}"
        );

        let output = run(&["lint", "--fix", "--unsafe-fixes"]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{specific} lint --unsafe-fixes: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(&file).expect("lint unsafe-fixed source"),
            source.replace(import_line.trim_end(), ""),
            "{specific}"
        );
    }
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
#[expect(
    clippy::too_many_lines,
    reason = "keep the fixture and its end-to-end assertions together"
)]
fn redundant_boolean_literal_cli_fix_requires_unsafe_and_is_idempotent() {
    let temp = TempDir::new().expect("temporary directory");
    let file = temp.path().join("BoolCases.java");
    let source = [
        "class BoolCases {",
        "    void checks(boolean flag) {",
        "        if (flag == true) {}",
        "        if (true == flag) {}",
        "        if (flag == false) {}",
        "        if (false == flag) {}",
        "        if (flag != true) {}",
        "        if (true != flag) {}",
        "        if (flag != false) {}",
        "        if (false != flag) {}",
        "    }",
        "    boolean precedence(boolean a, boolean b) {",
        "        if (a == true || b == false) {",
        "            return (a && b) == false;",
        "        }",
        "        return (a && b) == true;",
        "    }",
        "    boolean commented(boolean flag) {",
        "        if (flag == true /* keep */) {",
        "            return flag == false;",
        "        }",
        "        return flag;",
        "    }",
        "    boolean flip(boolean flag) {",
        "        if (flag) return false;",
        "        else return true;",
        "    }",
        "    boolean same(boolean flag) {",
        "        if (flag) return true;",
        "        else return false;",
        "    }",
        "    boolean compound(boolean a, boolean b) {",
        "        if (a && b) return false;",
        "        else return true;",
        "    }",
        "}",
        "",
    ]
    .join("\n");
    fs::write(&file, &source).expect("write source");
    let run = |args: &[&str]| {
        Command::new(JUX)
            .current_dir(temp.path())
            .args([
                "check",
                "--preset",
                "minimal",
                "--select",
                "style/redundant-boolean-literal",
                "--format",
                "json",
            ])
            .args(args)
            .arg("BoolCases.java")
            .output()
            .expect("run check")
    };
    let read_source = || {
        fs::read_to_string(&file)
            .expect("read source")
            .replace("\r\n", "\n")
    };

    let safe = run(&["--fix"]);
    assert_eq!(
        safe.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&safe.stderr)
    );
    assert_eq!(read_source(), source, "safe fixes must leave unsafe rules");
    let safe_report: Value = serde_json::from_slice(&safe.stdout).expect("safe JSON");
    assert_eq!(
        safe_report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .filter(|d| d["code"] == "style/redundant-boolean-literal")
            .count(),
        17
    );

    let fixed = run(&["--fix", "--unsafe-fixes"]);
    assert_eq!(
        fixed.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&fixed.stderr)
    );
    let expected = [
        "class BoolCases {",
        "    void checks(boolean flag) {",
        "        if (flag) {}",
        "        if (flag) {}",
        "        if (!flag) {}",
        "        if (!flag) {}",
        "        if (!flag) {}",
        "        if (!flag) {}",
        "        if (flag) {}",
        "        if (flag) {}",
        "    }",
        "    boolean precedence(boolean a, boolean b) {",
        "        if (a || !b) {",
        "            return !(a && b);",
        "        }",
        "        return a && b;",
        "    }",
        "    boolean commented(boolean flag) {",
        "        if (flag == true /* keep */) {",
        "            return !flag;",
        "        }",
        "        return flag;",
        "    }",
        "    boolean flip(boolean flag) {",
        "        return !flag;",
        "    }",
        "    boolean same(boolean flag) {",
        "        return flag;",
        "    }",
        "    boolean compound(boolean a, boolean b) {",
        "        return !(a && b);",
        "    }",
        "}",
        "",
    ]
    .join("\n");
    assert_eq!(read_source(), expected);
    let fixed_report: Value = serde_json::from_slice(&fixed.stdout).expect("fixed JSON");
    let remaining: Vec<_> = fixed_report["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["code"] == "style/redundant-boolean-literal")
        .collect();
    assert_eq!(remaining.len(), 1, "only the commented expression remains");

    let again = run(&["--fix", "--unsafe-fixes"]);
    assert_eq!(
        again.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    assert_eq!(read_source(), expected);
    let again_report: Value = serde_json::from_slice(&again.stdout).expect("second JSON");
    assert_eq!(
        again_report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .filter(|d| d["code"] == "style/redundant-boolean-literal")
            .count(),
        1
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "keep the fixture and its end-to-end assertions together"
)]
fn optional_get_without_presence_check_uses_jdk_types_and_chain_rules() {
    let temp = TempDir::new().expect("temporary directory");
    let cases = [
        (
            "variable",
            "import java.util.Optional;\nclass App { void f(Optional<String> opt) { opt.get(); } }\n",
            1,
        ),
        (
            "parenthesized",
            "import java.util.Optional;\nclass App { void f(Optional<String> opt) { ((opt)).get(); } }\n",
            1,
        ),
        (
            "chain",
            "import java.util.Optional;\nclass App { String f(String[] args) { return Optional.ofNullable(args.length > 0 ? args[0] : null).get(); } }\n",
            1,
        ),
        (
            "present_branch",
            "import java.util.Optional;\nclass App { String f(Optional<String> opt) { if (opt.isPresent()) { return opt.get(); } return \"\"; } }\n",
            0,
        ),
        (
            "empty_else_branch",
            "import java.util.Optional;\nclass App { String f(Optional<String> opt) { if (opt.isEmpty()) { return \"\"; } else { return opt.get(); } } }\n",
            0,
        ),
        (
            "empty_negated",
            "import java.util.Optional;\nclass App { String f(Optional<String> opt) { if (!opt.isEmpty()) { return opt.get(); } return \"\"; } }\n",
            0,
        ),
        (
            "present_else",
            "import java.util.Optional;\nclass App { String f(Optional<String> opt) { if (opt.isPresent()) { return \"\"; } else { return opt.get(); } } }\n",
            1,
        ),
        (
            "empty_branch",
            "import java.util.Optional;\nclass App { String f(Optional<String> opt) { if (opt.isEmpty()) { return opt.get(); } return \"\"; } }\n",
            1,
        ),
        (
            "local_variable",
            "import java.util.Optional;\nclass App { void f() { Optional<String> opt = Optional.empty(); opt.get(); } }\n",
            1,
        ),
        (
            "standard_of",
            "import java.util.Optional;\nclass App { String f() { return Optional.of(\"x\").get(); } }\n",
            0,
        ),
        (
            "parenthesized_of",
            "import java.util.Optional;\nclass App { String f() { return (Optional.of(\"x\")).get(); } }\n",
            0,
        ),
        (
            "of_nullable_chain",
            "import java.util.Optional;\nclass App { String f() { return Optional.ofNullable(\"x\").get(); } }\n",
            1,
        ),
        (
            "custom_optional",
            "class Optional { String get() { return \"\"; } }\nclass App { String f(Optional opt) { return opt.get(); } }\n",
            0,
        ),
        (
            "custom_myoptional",
            "class MyOptional { String get() { return \"\"; } }\nclass App { String f(MyOptional opt) { return opt.get(); } }\n",
            0,
        ),
        (
            "optional_int",
            "import java.util.OptionalInt;\nclass App { int f() { return OptionalInt.empty().getAsInt(); } }\n",
            1,
        ),
        (
            "optional_int_of",
            "import java.util.OptionalInt;\nclass App { int f() { return OptionalInt.of(1).getAsInt(); } }\n",
            0,
        ),
        (
            "optional_long",
            "import java.util.OptionalLong;\nclass App { long f() { return OptionalLong.empty().getAsLong(); } }\n",
            1,
        ),
        (
            "optional_double",
            "import java.util.OptionalDouble;\nclass App { double f() { return OptionalDouble.empty().getAsDouble(); } }\n",
            1,
        ),
    ];
    for (name, source, expected) in cases {
        let dir = temp.path().join(name);
        fs::create_dir(&dir).expect("create case directory");
        fs::write(dir.join("App.java"), source).expect("write source");
        let output = Command::new(JUX)
            .current_dir(&dir)
            .args([
                "check",
                "--preset",
                "minimal",
                "--select",
                "correctness/optional-get-without-is-present",
                "--format",
                "json",
                "App.java",
            ])
            .output()
            .expect("run check");
        assert_eq!(
            output.status.code(),
            Some(0),
            "{name}: stdout {} stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("diagnostics JSON");
        let found: Vec<_> = report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .filter(|d| d["code"] == "correctness/optional-get-without-is-present")
            .collect();
        assert_eq!(found.len(), expected, "{name}: {report}");
        for diagnostic in found {
            assert_eq!(
                diagnostic["message"], "optional value is read without a presence check",
                "{name}"
            );
        }
    }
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
