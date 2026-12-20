//! End-to-end lint, fix, and configuration migration acceptance gates.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use tempfile::TempDir;

const JUX: &str = env!("CARGO_BIN_EXE_jux");
const SUFFIX: &str = "suspicious/lowercase-long-suffix";
const JAVA: &str = "class Sample { String s = \"中文🚀\"; long n = 123l; }\n";

fn run(cwd: &Path, args: &[&str]) -> Output {
    Command::new(JUX)
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("start jux")
}

fn check_status(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn fix_preserves_distinct_import_kinds_and_compilability() {
    let temp = TempDir::new().expect("temp directory");
    let root = temp.path();
    fs::create_dir_all(root.join("p")).expect("static package");
    fs::create_dir_all(root.join("staticp/Tools")).expect("type package");
    fs::write(
        root.join("p/Tools.java"),
        "package p; public class Tools { public static int value = 1; }\n",
    )
    .expect("static member");
    fs::write(
        root.join("staticp/Tools/Widget.java"),
        "package staticp.Tools; public class Widget {}\n",
    )
    .expect("imported type");
    let source = "import static p.Tools.*;\nimport staticp.Tools.*;\nclass Sample { Widget widget; int n = value; }\n";
    fs::write(root.join("Sample.java"), source).expect("main source");
    let compile = || {
        let output = Command::new("javac")
            .current_dir(root)
            .args([
                "-encoding",
                "UTF-8",
                "Sample.java",
                "p/Tools.java",
                "staticp/Tools/Widget.java",
            ])
            .output()
            .expect("javac is required");
        check_status(&output, 0);
    };
    compile();
    let lint = run(root, &["lint", "--format", "json", "Sample.java"]);
    check_status(&lint, 0);
    let report: Value = serde_json::from_slice(&lint.stdout).expect("lint JSON");
    assert!(
        !report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|d| d["code"] == "style/duplicate-import")
    );
    check_status(&run(root, &["lint", "--fix", "Sample.java"]), 0);
    assert_eq!(
        fs::read_to_string(root.join("Sample.java")).expect("fixed source"),
        source
    );
    compile();
}

#[test]
fn finally_jump_only_reports_external_targets() {
    let temp = TempDir::new().expect("temp directory");
    let file = temp.path().join("Sample.java");
    for (source, status) in [
        (
            "class Sample { void f() { try {} finally { while (true) { break; } } } }",
            0,
        ),
        (
            "class Sample { void f() { while (true) { try {} finally { break; } } } }",
            1,
        ),
    ] {
        fs::write(&file, source).expect("Java fixture");
        let output = run(
            temp.path(),
            &[
                "lint",
                "--preset",
                "minimal",
                "--format",
                "json",
                "Sample.java",
            ],
        );
        check_status(&output, status);
        let report: Value = serde_json::from_slice(&output.stdout).expect("lint JSON");
        assert_eq!(report["summary"]["error"], status);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).contains("correctness/jump-in-finally"),
            status == 1
        );
    }
}

#[test]
fn coordinates_exit_codes_and_fix_survive_the_cli() {
    let temp = TempDir::new().expect("temp directory");
    let file = temp.path().join("Sample.java");
    fs::write(&file, JAVA).expect("Java fixture");
    let defaults = ["lint", "--preset", "minimal", "--select", SUFFIX];
    let invoke = |extra: &[&str]| {
        let mut argv = defaults.to_vec();
        argv.extend_from_slice(extra);
        argv.push("Sample.java");
        run(temp.path(), &argv)
    };
    let start = JAVA.find("123l").expect("long literal");
    let tty = invoke(&["--color", "never"]);
    check_status(&tty, 0);
    assert!(String::from_utf8_lossy(&tty.stdout).contains(SUFFIX));
    check_status(&invoke(&["--deny-warnings"]), 1);
    let sarif = invoke(&["--format", "sarif"]);
    check_status(&sarif, 0);
    let sarif: Value = serde_json::from_slice(&sarif.stdout).expect("SARIF JSON");
    let result = &sarif["runs"][0]["results"][0];
    let region = &result["locations"][0]["physicalLocation"]["region"];
    let edit = &result["fixes"][0]["artifactChanges"][0]["replacements"][0];
    assert_eq!(
        region["startColumn"],
        JAVA[..start].encode_utf16().count() + 1
    );
    assert_eq!(region["byteOffset"], start);
    let edit_start = usize::try_from(
        edit["deletedRegion"]["byteOffset"]
            .as_u64()
            .expect("edit offset"),
    )
    .expect("offset fits");
    let edit_len = usize::try_from(
        edit["deletedRegion"]["byteLength"]
            .as_u64()
            .expect("edit length"),
    )
    .expect("length fits");
    let mut expected = JAVA.to_owned();
    expected.replace_range(
        edit_start..edit_start + edit_len,
        edit["insertedContent"]["text"]
            .as_str()
            .expect("inserted source"),
    );
    assert_eq!(expected, JAVA.replace("123l", "123L"));
    let xml = invoke(&["--format", "checkstyle"]);
    check_status(&xml, 0);
    assert!(String::from_utf8_lossy(&xml.stdout).contains(&format!("source=\"jux.{SUFFIX}\"")));
    assert_eq!(fs::read_to_string(&file).expect("unmodified fixture"), JAVA);
    check_status(&invoke(&["--fix", "--deny-warnings"]), 0);
    assert_eq!(fs::read_to_string(&file).expect("fixed source"), expected);

    if Command::new("javac")
        .arg("-version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        let javac = Command::new("javac")
            .current_dir(temp.path())
            .arg("-encoding")
            .arg("UTF-8")
            .arg("Sample.java")
            .output()
            .expect("start javac");
        check_status(&javac, 0);
    }
    check_status(
        &run(
            temp.path(),
            &["lint", "--select", "unknown-rule", "Sample.java"],
        ),
        2,
    );
    check_status(&run(temp.path(), &["lint", "does-not-exist.java"]), 2);
    check_status(
        &run(temp.path(), &["lint", "--unsafe-fixes", "Sample.java"]),
        2,
    );
}

#[test]
fn default_fix_preserves_sealed_modifiers_on_disk() {
    let temp = TempDir::new().expect("temp directory");
    let file = temp.path().join("Base.java");
    let source = "abstract public sealed class Base {} final class Child extends Base {}\n";
    let expected = "public abstract sealed class Base {} final class Child extends Base {}\n";
    fs::write(&file, source).expect("Java fixture");
    check_status(&run(temp.path(), &["lint", "--fix", "Base.java"]), 0);
    assert_eq!(fs::read_to_string(&file).expect("fixed source"), expected);
    check_status(&run(temp.path(), &["lint", "--fix", "Base.java"]), 0);
    assert_eq!(fs::read_to_string(&file).expect("fixed source"), expected);
}

#[test]
fn json_counts_checked_files_not_diagnostics() {
    let temp = TempDir::new().expect("temp directory");
    let root = temp.path();
    fs::write(root.join("Clean.java"), "class Clean {}\n").expect("Java fixture");
    fs::write(
        root.join("Dirty.java"),
        "class Dirty { long a = 1l, b = 2l; }\n",
    )
    .expect("Java fixture");
    fs::create_dir(root.join("ignored")).expect("ignored directory");
    fs::write(root.join("ignored/Ignored.java"), JAVA).expect("ignored fixture");
    fs::write(root.join(".juxignore"), "ignored/\n").expect("ignore file");
    let check = |args: &[&str], status: i32, files: u64, diagnostics: u64| {
        let output = run(root, args);
        check_status(&output, status);
        let report: Value = serde_json::from_slice(&output.stdout).expect("lint JSON");
        assert_eq!(report["summary"]["checked_files"], files);
        assert_eq!(report["summary"]["total"], diagnostics);
    };
    let base = [
        "lint", "--preset", "minimal", "--select", SUFFIX, "--format", "json",
    ];
    for threads in ["1", "2"] {
        let mut args = base.to_vec();
        args.extend(["--threads", threads, "."]);
        check(&args, 0, 2, 2);
        args.push("Clean.java");
        check(&args, 0, 2, 2);
    }
    let mut args = base.to_vec();
    args.push("Clean.java");
    check(&args, 0, 1, 0);
    args.pop();
    args.push(".");
    fs::remove_file(root.join("Clean.java")).expect("remove clean fixture");
    fs::remove_file(root.join("Dirty.java")).expect("remove dirty fixture");
    check(&args, 0, 0, 0);
    fs::write(root.join("Dirty.java"), JAVA).expect("fix fixture");
    let mut fix = base.to_vec();
    fix.extend(["--fix", "Dirty.java"]);
    check(&fix, 0, 1, 0);
    fs::write(root.join("Bad.java"), [0xff]).expect("invalid UTF-8 fixture");
    let mut bad = base.to_vec();
    bad.push("Bad.java");
    check_status(&run(root, &bad), 2);
    let mut child = Command::new(JUX)
        .current_dir(root)
        .args(base)
        .args(["--stdin-filename", "Virtual.java"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn stdin lint");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(b"class Virtual {}\n")
        .expect("write stdin");
    let output = child.wait_with_output().expect("read stdin lint");
    check_status(&output, 0);
    let report: Value = serde_json::from_slice(&output.stdout).expect("lint JSON");
    assert_eq!(report["summary"]["checked_files"], 1);
}

#[test]
fn configured_walk_is_read_only_and_fix_stdin_keeps_json_off_stdout() {
    let temp = TempDir::new().expect("temp directory");
    let root = temp.path();
    fs::create_dir(root.join("sub")).expect("nested directory");
    fs::write(root.join(".juxignore"), "Ignored.java\n").expect("juxignore");
    fs::write(root.join(".gitignore"), "GitIgnored.java\n").expect("gitignore");
    fs::write(
        root.join("jux.toml"),
        format!(
            "[workspace.lint]\npreset = 'minimal'\n[workspace.lint.rules]\n'{SUFFIX}' = 'error'\n"
        ),
    )
    .expect("workspace config");
    fs::write(root.join("sub/jux.toml"), "[fmt]\nline-width = 90\n")
        .expect("unrelated module configuration");
    let paths = [
        "sub/A.java",
        "sub/B.java",
        "sub/Ignored.java",
        "sub/GitIgnored.java",
    ];
    for path in paths {
        fs::write(root.join(path), JAVA).expect("Java fixture");
    }
    let output = run(root, &["lint", "--format", "json", "--threads", "2", "sub"]);
    check_status(&output, 1);
    check_status(&run(root, &["lint", "--ignore", SUFFIX, "sub"]), 0);
    let report: Value = serde_json::from_slice(&output.stdout).expect("lint JSON");
    assert_eq!(report["summary"]["error"], 2);
    for (index, name) in ["A.java", "B.java"].iter().enumerate() {
        let span = &report["diagnostics"][index]["primary_span"];
        assert!(span["path"].as_str().expect("source path").ends_with(name));
        assert_eq!(span["file_id"], index);
    }
    for path in paths {
        assert_eq!(
            fs::read_to_string(root.join(path)).expect("unmodified file"),
            JAVA
        );
    }
    let mut child = Command::new(JUX)
        .current_dir(root)
        .args([
            "lint",
            "--stdin-filename",
            "sub/Virtual.java",
            "--fix",
            "--format",
            "json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn jux lint");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(JAVA.as_bytes())
        .expect("write source");
    let output = child.wait_with_output().expect("read child output");
    check_status(&output, 0);
    assert_eq!(output.stdout, JAVA.replace("123l", "123L").as_bytes());
    let report: Value = serde_json::from_slice(&output.stderr).expect("stderr JSON");
    assert_eq!(report["summary"]["total"], 0);
    assert!(!root.join("sub/Virtual.java").exists());
}

#[cfg(unix)]
#[test]
fn lint_fix_refuses_a_symbolic_link() {
    let temp = TempDir::new().expect("temp directory");
    fs::write(temp.path().join("Real.java"), JAVA).expect("real file");
    std::os::unix::fs::symlink("Real.java", temp.path().join("Link.java")).expect("create symlink");
    let output = run(temp.path(), &["lint", "--fix", "Link.java"]);
    check_status(&output, 2);
    assert!(String::from_utf8_lossy(&output.stderr).contains("symbolic link"));
    assert_eq!(
        fs::read_to_string(temp.path().join("Real.java")).expect("read untouched target"),
        JAVA
    );
}

#[test]
fn concurrent_pin_and_migrate_preserve_both() {
    use jux_cache::FileLockGuard;
    use std::time::{Duration, Instant};

    let temp = TempDir::new().expect("temp directory");
    let root = temp.path();
    let config = root.join("jux.toml");
    fs::write(&config, "# keep this comment\n[fmt]\nline-width = 92\n").expect("config");
    fs::write(root.join("checkstyle.xml"), "<module name=\"Checker\"><module name=\"TreeWalker\"><module name=\"UpperEll\"/></module></module>").expect("XML");
    let guard = FileLockGuard::acquire(root.join(".jux.toml.write.lock")).expect("lock");
    let mut pin = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("pin-home"))
        .args(["jdk", "pin", "21"])
        .spawn()
        .expect("pin");
    let mut migrate = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("migrate-home"))
        .args(["migrate", "--from", "checkstyle", "--output", "./jux.toml"])
        .spawn()
        .expect("migrate");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut completed_early = false;
    while Instant::now() < deadline {
        if pin.try_wait().expect("pin status").is_some()
            || migrate.try_wait().expect("migrate status").is_some()
        {
            completed_early = true;
            break;
        }
        std::thread::yield_now();
    }
    fs::write(
        &config,
        "# keep this comment\nsentinel = true\n[fmt]\nline-width = 92\n",
    )
    .expect("sentinel");
    drop(guard);
    assert!(pin.wait().expect("pin result").success());
    assert!(migrate.wait().expect("migrate result").success());
    assert!(
        !completed_early,
        "writer completed while project lock was held"
    );
    let text = fs::read_to_string(config).expect("read config");
    let value: toml::Value = toml::from_str(&text).expect("valid TOML");
    assert!(text.contains("# keep this comment"));
    assert_eq!(value["sentinel"].as_bool(), Some(true));
    assert_eq!(value["toolchain"]["jdk"].as_str(), Some("21"));
    assert!(text.contains("lowercase-long-suffix"));
}

#[test]
fn migration_lock_boundaries_and_first_creation() {
    let temp = TempDir::new().expect("temp directory");
    let root = temp.path();
    fs::write(root.join("checkstyle.xml"), "<module name=\"Checker\"/>").expect("XML");
    check_status(
        &run(root, &["migrate", "--from", "checkstyle", "--dry-run"]),
        0,
    );
    assert!(!root.join("jux.toml").exists());
    assert!(!root.join(".jux.toml.write.lock").exists());
    check_status(
        &run(
            root,
            &[
                "migrate",
                "--from",
                "checkstyle",
                "--output",
                "missing/jux.toml",
            ],
        ),
        2,
    );
    assert!(!root.join("missing").exists());
    fs::write(root.join("jux.toml"), "invalid = [").expect("invalid config");
    check_status(&run(root, &["migrate", "--from", "checkstyle"]), 2);
    fs::remove_file(root.join("jux.toml")).expect("remove invalid config");
    check_status(&run(root, &["migrate", "--from", "checkstyle"]), 0);
    assert!(root.join("jux.toml").is_file());
    let pin = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("home"))
        .args(["jdk", "pin", "21"])
        .output()
        .expect("pin");
    check_status(&pin, 0);
    let value: toml::Value =
        toml::from_str(&fs::read_to_string(root.join("jux.toml")).expect("config"))
            .expect("valid TOML");
    assert_eq!(value["toolchain"]["jdk"].as_str(), Some("21"));
}

#[cfg(unix)]
#[test]
fn migrate_refuses_final_symlink() {
    let temp = TempDir::new().expect("temp directory");
    let root = temp.path();
    fs::write(root.join("checkstyle.xml"), "<module name=\"Checker\"/>").expect("XML");
    fs::write(root.join("real.toml"), "# untouched\n").expect("target");
    std::os::unix::fs::symlink("real.toml", root.join("jux.toml")).expect("symlink");
    check_status(&run(root, &["migrate", "--from", "checkstyle"]), 2);
    assert_eq!(
        fs::read_to_string(root.join("real.toml")).expect("target"),
        "# untouched\n"
    );
}

#[test]
fn pin_creates_missing_configuration() {
    let temp = TempDir::new().expect("temp directory");
    let root = temp.path();
    let output = Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("home"))
        .args(["jdk", "pin", "21"])
        .output()
        .expect("pin");
    check_status(&output, 0);
    let value: toml::Value =
        toml::from_str(&fs::read_to_string(root.join("jux.toml")).expect("config"))
            .expect("valid TOML");
    assert_eq!(value["toolchain"]["jdk"].as_str(), Some("21"));
}

#[test]
fn checkstyle_migration_preserves_existing_config_and_activates_rules() {
    let temp = TempDir::new().expect("temp directory");
    let root = temp.path();
    fs::write(
        root.join("checkstyle.xml"),
        r#"<!DOCTYPE module SYSTEM "https://invalid.example/dtd">
        <module name="Checker">
          <module name="LineLength"><property name="max" value="101"/></module>
          <module name="TreeWalker"><module name="UpperEll"/><module name="UnusedImports"/></module>
        </module>"#,
    )
    .expect("XML fixture");
    fs::write(root.join(".editorconfig"), "[*]\nindent_size = 3\n").expect("EditorConfig fixture");
    let existing = "[fmt]\nline-width = 92\n[toolchain]\njava = '21'\n";
    fs::write(root.join("jux.toml"), existing).expect("existing TOML");
    fs::write(root.join("Sample.java"), JAVA).expect("Java fixture");
    let dry = run(root, &["migrate", "--from", "checkstyle", "--dry-run"]);
    check_status(&dry, 0);
    assert!(String::from_utf8_lossy(&dry.stderr).contains("UnusedImports"));
    assert_eq!(
        fs::read_to_string(root.join("jux.toml")).expect("dry-run retains config"),
        existing
    );
    let written = run(root, &["migrate", "--from", "checkstyle"]);
    check_status(&written, 0);
    let config = fs::read(root.join("jux.toml")).expect("written config");
    assert_eq!(config, dry.stdout);
    let toml: toml::Value =
        toml::from_str(&String::from_utf8(config).expect("UTF-8 config")).expect("valid TOML");
    assert_eq!(toml["fmt"]["line-width"].as_integer(), Some(92));
    assert_eq!(toml["fmt"]["indent-width"].as_integer(), Some(3));
    assert_eq!(toml["toolchain"]["java"].as_str(), Some("21"));
    check_status(&run(root, &["lint", "Sample.java"]), 1);
}
