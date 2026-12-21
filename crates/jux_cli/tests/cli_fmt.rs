//! End-to-end M1A CLI tests exercising the compiled `jux` binary:
//! - Anti-vacuous gate: `jux fmt --check` fails without modifying disk ->
//!   `jux fmt --diff` prints unified diff without modifying disk ->
//!   `jux fmt` rewrites to byte-exact golden output ->
//!   `jux fmt --check` exits 0!
//! - `--stdin-filename` with `jux.toml` / `.editorconfig` resolution
//! - Parallel directory traversal respecting `.gitignore` and `.juxignore`
//! - Real `javac` compilation verification after formatting.

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use tempfile::TempDir;

const JUX_BIN: &str = env!("CARGO_BIN_EXE_jux");

const UNFORMATTED_JAVA: &str = r#"import java.util.List;
import static java.util.Collections.singletonList;

public class Hello {
  static   public final String MSG = """
          hello 世界 🚀
          line \
          continued \s
      """;

  // comment preserved
  public static void main(String[] args){
  List<String> xs=singletonList(MSG);
  System.out.println(xs.get(0));
  }
}
"#;

const GOLDEN_JAVA: &str = r#"import static java.util.Collections.singletonList;

import java.util.List;

public class Hello {
  public static final String MSG = """
          hello 世界 🚀
          line \
          continued \s
      """;

  // comment preserved
  public static void main(String[] args) {
    List<String> xs = singletonList(MSG);
    System.out.println(xs.get(0));
  }
}
"#;

#[test]
fn anti_vacuous_cli_check_diff_write_recheck_gate() {
    let tmp = TempDir::new().expect("tempdir");
    let file = tmp.path().join("Hello.java");
    fs::write(&file, UNFORMATTED_JAVA).expect("write fixture");

    // 1. First `jux fmt --check` MUST exit non-zero and MUST NOT modify disk.
    let check1 = Command::new(JUX_BIN)
        .args(["fmt", "--check"])
        .arg(&file)
        .output()
        .expect("run jux fmt --check");
    assert_eq!(
        check1.status.code(),
        Some(1),
        "unformatted file must fail --check; stderr: {}",
        String::from_utf8_lossy(&check1.stderr)
    );
    assert_eq!(
        fs::read_to_string(&file).expect("read after --check"),
        UNFORMATTED_JAVA,
        "--check must NOT modify disk"
    );

    // 2. `jux fmt --diff` MUST exit non-zero, print unified diff, and MUST NOT modify disk.
    let diff = Command::new(JUX_BIN)
        .args(["fmt", "--diff"])
        .arg(&file)
        .output()
        .expect("run jux fmt --diff");
    assert_eq!(diff.status.code(), Some(1));
    let diff_out = String::from_utf8_lossy(&diff.stdout);
    assert!(
        diff_out.contains("--- a/"),
        "expected unified diff header: {diff_out}"
    );
    assert!(
        diff_out.contains("+++ b/"),
        "expected unified diff header: {diff_out}"
    );
    assert_eq!(
        fs::read_to_string(&file).expect("read after --diff"),
        UNFORMATTED_JAVA,
        "--diff must NOT modify disk"
    );

    // 3. `jux fmt` MUST exit 0 and match the reviewed golden file byte-for-byte.
    let fmt = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&file)
        .output()
        .expect("run jux fmt");
    assert!(
        fmt.status.success(),
        "jux fmt failed: {}",
        String::from_utf8_lossy(&fmt.stderr)
    );
    let actual = fs::read_to_string(&file).expect("read after fmt");
    assert_eq!(
        actual, GOLDEN_JAVA,
        "formatted output must match golden byte-for-byte"
    );

    // 4. Second `jux fmt --check` MUST exit 0.
    let check2 = Command::new(JUX_BIN)
        .args(["fmt", "--check"])
        .arg(&file)
        .output()
        .expect("run second jux fmt --check");
    assert!(
        check2.status.success(),
        "formatted file must pass --check; stdout: {} stderr: {}",
        String::from_utf8_lossy(&check2.stdout),
        String::from_utf8_lossy(&check2.stderr)
    );

    // 5. Real `javac` compile verification if JDK is present.
    if Command::new("javac")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let compile = Command::new("javac")
            .args(["-encoding", "UTF-8"])
            .arg(&file)
            .current_dir(tmp.path())
            .output()
            .expect("run javac");
        assert!(
            compile.status.success(),
            "formatted Java file failed to compile:\n{}",
            String::from_utf8_lossy(&compile.stderr)
        );
    }
}

#[test]
fn cli_stdin_filename_resolves_jux_toml_and_formats_stdout() {
    let tmp = TempDir::new().expect("tempdir");
    fs::write(tmp.path().join("jux.toml"), "[fmt]\nstyle = \"palantir\"\n")
        .expect("write jux.toml");
    let virtual_path = tmp.path().join("src/App.java");

    let mut child = Command::new(JUX_BIN)
        .args(["fmt", "--stdin-filename"])
        .arg(&virtual_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn jux fmt --stdin-filename");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"class App{void f(){int x=1;}}\n")
        .expect("write stdin");

    let out = child.wait_with_output().expect("wait");
    assert!(
        out.status.success(),
        "stdin formatting failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).expect("utf-8");
    // Palantir style uses 4-space indentation!
    assert_eq!(
        stdout,
        "class App {\n    void f() {\n        int x = 1;\n    }\n}\n"
    );
}

#[test]
fn gitignore_applies_without_git_repository() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    fs::create_dir_all(root.join("ignored")).expect("mkdir ignored");
    fs::create_dir_all(root.join("src")).expect("mkdir src");

    let messy = "class   Messy{int   x=1;}\n";
    fs::write(root.join(".gitignore"), "ignored/\n").expect("write .gitignore");
    fs::write(root.join("ignored/Skip.java"), messy).expect("write ignored Java");
    fs::write(root.join("src/Main.java"), messy).expect("write source Java");

    let out = Command::new(JUX_BIN)
        .args(["fmt", "--check", "."])
        .current_dir(root)
        .output()
        .expect("run jux fmt --check on non-git directory");

    assert_eq!(
        out.status.code(),
        Some(1),
        "expected check to report unformatted source file; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8_lossy(&out.stdout).replace('\\', "/");
    assert!(
        stdout.contains("src/Main.java"),
        "source file must be reported; stdout={stdout}"
    );
    assert!(
        !stdout.contains("ignored/Skip.java"),
        "gitignored file must not be reported outside a git repository; stdout={stdout}"
    );
    assert_eq!(
        fs::read_to_string(root.join("ignored/Skip.java")).expect("read ignored Java"),
        messy,
        "gitignored file must remain unchanged"
    );
    assert_eq!(
        fs::read_to_string(root.join("src/Main.java")).expect("read source Java"),
        messy,
        "check mode must remain read-only"
    );
}

#[test]
fn cli_rejects_conflicting_fmt_flags_without_modifying_files() {
    let tmp = TempDir::new().expect("tempdir");
    let file = tmp.path().join("App.java");
    fs::write(&file, "class App{void f(){int x=1;}}\n").expect("write fixture");

    let check_diff = Command::new(JUX_BIN)
        .current_dir(tmp.path())
        .args(["fmt", "--check", "--diff"])
        .arg(&file)
        .output()
        .expect("run jux fmt --check --diff");
    assert_eq!(
        check_diff.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&check_diff.stderr)
    );
    let stderr = String::from_utf8_lossy(&check_diff.stderr);
    assert!(
        stderr.contains("--check") && stderr.contains("--diff"),
        "conflict diagnostic must name both flags: {stderr}"
    );

    let stdin_with_path = Command::new(JUX_BIN)
        .current_dir(tmp.path())
        .args(["fmt", "--stdin-filename"])
        .arg(tmp.path().join("Virtual.java"))
        .arg(&file)
        .output()
        .expect("run jux fmt --stdin-filename with path");
    assert_eq!(
        stdin_with_path.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&stdin_with_path.stderr)
    );
    assert!(
        String::from_utf8_lossy(&stdin_with_path.stderr).contains("--stdin-filename"),
        "conflict diagnostic must name --stdin-filename: {}",
        String::from_utf8_lossy(&stdin_with_path.stderr)
    );
    assert_eq!(
        fs::read_to_string(&file).expect("read unchanged file"),
        "class App{void f(){int x=1;}}\n",
        "rejected flag combinations must not modify files"
    );
}

#[test]
fn cli_parallel_directory_walk_respects_gitignore_and_juxignore() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    // Create a `.git` directory so `ignore` recognizes `.gitignore`.
    fs::create_dir_all(root.join(".git")).expect("mkdir .git");
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    fs::create_dir_all(root.join("generated")).expect("mkdir generated");
    fs::create_dir_all(root.join("vendor")).expect("mkdir vendor");

    fs::write(root.join(".gitignore"), "generated/\n").expect("write .gitignore");
    fs::write(root.join(".juxignore"), "vendor/\n").expect("write .juxignore");

    let messy = "class   Messy{int   x=1;}\n";
    let src_file = root.join("src/App.java");
    let gitignored_file = root.join("generated/Gen.java");
    let juxignored_file = root.join("vendor/ThirdParty.java");

    fs::write(&src_file, messy).expect("write src");
    fs::write(&gitignored_file, messy).expect("write generated");
    fs::write(&juxignored_file, messy).expect("write vendor");

    let run = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(root)
        .output()
        .expect("run jux fmt on dir");
    assert!(
        run.status.success(),
        "directory fmt failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    assert_eq!(
        fs::read_to_string(&src_file).expect("read src"),
        "class Messy {\n  int x = 1;\n}\n"
    );
    assert_eq!(
        fs::read_to_string(&gitignored_file).expect("read gitignored"),
        messy,
        ".gitignore path must not be modified"
    );
    assert_eq!(
        fs::read_to_string(&juxignored_file).expect("read juxignored"),
        messy,
        ".juxignore path must not be modified"
    );
}

fn dir_entry_names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn safe_target_rejects_explicit_non_java_file() {
    let tmp = TempDir::new().expect("tempdir");
    let gradle = tmp.path().join("build.gradle");
    let original = b"plugins { id 'java' }\nclass   Fake{int   x=1;}\n";
    fs::write(&gradle, original).expect("write build.gradle");

    let upper_java = tmp.path().join("Upper.JAVA");
    let upper_original = UNFORMATTED_JAVA.as_bytes();
    fs::write(&upper_java, upper_original).expect("write Upper.JAVA");

    for (path, expected_bytes) in [
        (&gradle, original.as_slice()),
        (&upper_java, upper_original),
    ] {
        for flag in [None, Some("--check"), Some("--diff")] {
            let mut cmd = Command::new(JUX_BIN);
            cmd.arg("fmt");
            if let Some(f) = flag {
                cmd.arg(f);
            }
            let out = cmd.arg(path).output().expect("run jux fmt on non-java");
            assert_eq!(
                out.status.code(),
                Some(2),
                "expected exit 2 for non-Java target {} (flag {flag:?}); stdout={} stderr={}",
                path.display(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
            assert_eq!(
                fs::read(path).expect("read non-java after jux fmt"),
                expected_bytes,
                "non-Java target {} must keep exact original bytes",
                path.display(),
            );
        }
    }
}

#[test]
fn safe_target_mixed_explicit_list_preserves_all_files_on_invalid_tail() {
    let tmp = TempDir::new().expect("tempdir");
    let first_java = tmp.path().join("First.java");
    let trailing_non_java = tmp.path().join("build.gradle");
    let gradle_bytes = b"dependencies { implementation 'org.example:lib:1.0' }\n";

    fs::write(&first_java, UNFORMATTED_JAVA.as_bytes()).expect("write First.java");
    fs::write(&trailing_non_java, gradle_bytes).expect("write build.gradle");

    let out = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&first_java)
        .arg(&trailing_non_java)
        .output()
        .expect("run jux fmt on mixed explicit list");

    assert_eq!(
        out.status.code(),
        Some(2),
        "mixed list with non-Java tail must exit 2; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert_eq!(
        fs::read(&first_java).expect("read First.java"),
        UNFORMATTED_JAVA.as_bytes(),
        "valid Java file before invalid tail must remain byte-identical"
    );
    assert_eq!(
        fs::read(&trailing_non_java).expect("read build.gradle"),
        gradle_bytes,
        "non-Java tail must remain byte-identical"
    );
}

#[test]
fn safe_target_directory_walk_formats_only_java_files() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    fs::create_dir_all(root.join("src")).expect("mkdir src");

    let java_file = root.join("src/Hello.java");
    let upper_java = root.join("src/Upper.JAVA");
    let gradle_file = root.join("build.gradle");
    let readme_file = root.join("README.md");

    let gradle_bytes = b"plugins{id 'java'}\n";
    let readme_bytes = b"# Project\nclass   NotJava{int x=1;}\n";

    fs::write(&java_file, UNFORMATTED_JAVA.as_bytes()).expect("write Hello.java");
    fs::write(&upper_java, UNFORMATTED_JAVA.as_bytes()).expect("write Upper.JAVA");
    fs::write(&gradle_file, gradle_bytes).expect("write build.gradle");
    fs::write(&readme_file, readme_bytes).expect("write README.md");

    let out = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(root)
        .output()
        .expect("run jux fmt on mixed dir");

    assert_eq!(
        out.status.code(),
        Some(0),
        "mixed directory walk must succeed; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read(&java_file).expect("read Hello.java"),
        GOLDEN_JAVA.as_bytes(),
        ".java file in directory must be formatted"
    );
    assert_eq!(
        fs::read(&upper_java).expect("read Upper.JAVA"),
        UNFORMATTED_JAVA.as_bytes(),
        ".JAVA file in directory must not be modified"
    );
    assert_eq!(
        fs::read(&gradle_file).expect("read build.gradle"),
        gradle_bytes,
        "build.gradle in directory must not be modified"
    );
    assert_eq!(
        fs::read(&readme_file).expect("read README.md"),
        readme_bytes,
        "README.md in directory must not be modified"
    );
}

#[test]
fn safe_target_valid_direct_java_file_replaces_and_rechecks_clean() {
    let tmp = TempDir::new().expect("tempdir");
    let file = tmp.path().join("Hello.java");
    fs::write(&file, UNFORMATTED_JAVA.as_bytes()).expect("write Hello.java");

    let fmt = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&file)
        .output()
        .expect("run jux fmt");
    assert_eq!(
        fmt.status.code(),
        Some(0),
        "jux fmt on valid .java file failed: {}",
        String::from_utf8_lossy(&fmt.stderr)
    );
    assert_eq!(
        fs::read(&file).expect("read formatted file"),
        GOLDEN_JAVA.as_bytes()
    );
    assert_eq!(
        dir_entry_names(tmp.path()),
        vec!["Hello.java".to_owned()],
        "no leftover temporary files may remain in parent directory"
    );

    let recheck = Command::new(JUX_BIN)
        .args(["fmt", "--check"])
        .arg(&file)
        .output()
        .expect("run second jux fmt --check");
    assert_eq!(
        recheck.status.code(),
        Some(0),
        "second --check after replace must exit 0; stdout={} stderr={}",
        String::from_utf8_lossy(&recheck.stdout),
        String::from_utf8_lossy(&recheck.stderr),
    );
    assert_eq!(
        fs::read(&file).expect("read after recheck"),
        GOLDEN_JAVA.as_bytes()
    );
}

#[test]
fn safe_target_check_and_diff_leave_disk_untouched() {
    let tmp = TempDir::new().expect("tempdir");
    let file = tmp.path().join("Hello.java");
    fs::write(&file, UNFORMATTED_JAVA.as_bytes()).expect("write Hello.java");

    for flag in ["--check", "--diff"] {
        let out = Command::new(JUX_BIN)
            .args(["fmt", flag])
            .arg(&file)
            .output()
            .expect("run read-only mode");
        assert_eq!(
            out.status.code(),
            Some(1),
            "{flag} on unformatted file must exit 1; stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            fs::read(&file).expect("read after read-only mode"),
            UNFORMATTED_JAVA.as_bytes(),
            "{flag} must not modify file bytes"
        );
        assert_eq!(
            dir_entry_names(tmp.path()),
            vec!["Hello.java".to_owned()],
            "{flag} must not leave temp files"
        );
    }
}

#[test]
fn safe_target_rejects_readonly_java_file() {
    let tmp = TempDir::new().expect("tempdir");
    let file = tmp.path().join("ReadOnly.java");
    fs::write(&file, UNFORMATTED_JAVA.as_bytes()).expect("write ReadOnly.java");

    let original_permissions = fs::metadata(&file).expect("metadata").permissions();
    let mut perms = original_permissions.clone();
    perms.set_readonly(true);
    fs::set_permissions(&file, perms).expect("set readonly");

    let out = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&file)
        .output()
        .expect("run jux fmt on readonly file");

    let actual_bytes = fs::read(&file).expect("read readonly file");
    let entries = dir_entry_names(tmp.path());

    // Restore writable permission so TempDir cleanup works on all platforms.
    fs::set_permissions(&file, original_permissions).expect("restore permissions");

    assert_eq!(
        out.status.code(),
        Some(2),
        "read-only Java file must be rejected with exit 2; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert_eq!(
        actual_bytes,
        UNFORMATTED_JAVA.as_bytes(),
        "read-only Java file bytes must remain unchanged"
    );
    assert_eq!(
        entries,
        vec!["ReadOnly.java".to_owned()],
        "failed write on read-only file must not leave temp files"
    );
}

#[test]
fn safe_target_stdin_virtual_path_bypasses_file_checks() {
    let tmp = TempDir::new().expect("tempdir");
    let virtual_path = tmp.path().join("nonexistent/Snippet.txt");

    let mut child = Command::new(JUX_BIN)
        .args(["fmt", "--stdin-filename"])
        .arg(&virtual_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn jux fmt --stdin-filename");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"class S{int x=1;}\n")
        .expect("write stdin");

    let out = child.wait_with_output().expect("wait");
    assert_eq!(
        out.status.code(),
        Some(0),
        "virtual --stdin-filename should bypass disk/extension checks; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).expect("utf-8"),
        "class S {\n  int x = 1;\n}\n"
    );
}

#[cfg(unix)]
#[test]
fn safe_target_preserves_unix_file_mode() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().expect("tempdir");
    let mode_640 = tmp.path().join("Mode640.java");
    let mode_750 = tmp.path().join("Mode750.java");

    fs::write(&mode_640, UNFORMATTED_JAVA.as_bytes()).expect("write Mode640.java");
    fs::write(&mode_750, UNFORMATTED_JAVA.as_bytes()).expect("write Mode750.java");
    fs::set_permissions(&mode_640, fs::Permissions::from_mode(0o640)).expect("chmod 640");
    fs::set_permissions(&mode_750, fs::Permissions::from_mode(0o750)).expect("chmod 750");

    let out = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&mode_640)
        .arg(&mode_750)
        .output()
        .expect("run jux fmt on custom-mode files");

    assert_eq!(
        out.status.code(),
        Some(0),
        "jux fmt failed on custom-mode files: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read(&mode_640).expect("read Mode640.java"),
        GOLDEN_JAVA.as_bytes()
    );
    assert_eq!(
        fs::read(&mode_750).expect("read Mode750.java"),
        GOLDEN_JAVA.as_bytes()
    );
    assert_eq!(
        fs::metadata(&mode_640)
            .expect("stat Mode640.java")
            .permissions()
            .mode()
            & 0o777,
        0o640,
        "Mode640.java permission bits must be preserved"
    );
    assert_eq!(
        fs::metadata(&mode_750)
            .expect("stat Mode750.java")
            .permissions()
            .mode()
            & 0o777,
        0o750,
        "Mode750.java permission bits must be preserved"
    );
}

#[cfg(unix)]
#[test]
fn write_rejects_symlinked_directory_target() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");
    let outside = tmp.path().join("outside");
    let project = tmp.path().join("project");
    fs::create_dir_all(&outside).expect("mkdir outside");
    fs::create_dir_all(&project).expect("mkdir project");

    let outside_file = outside.join("Keep.java");
    let original = "class Keep{int x=1;}\n";
    fs::write(&outside_file, original).expect("write Keep.java");
    symlink(&outside, project.join("link")).expect("create directory symlink");

    let write = Command::new(JUX_BIN)
        .args(["fmt", "link"])
        .current_dir(&project)
        .output()
        .expect("run jux fmt on symlinked directory");
    assert_eq!(
        write.status.code(),
        Some(2),
        "write mode must refuse a symlinked directory target; stdout={} stderr={}",
        String::from_utf8_lossy(&write.stdout),
        String::from_utf8_lossy(&write.stderr),
    );
    assert!(
        String::from_utf8_lossy(&write.stderr).contains("refusing to write via symbolic link"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&write.stderr)
    );
    assert_eq!(
        fs::read_to_string(&outside_file).expect("read Keep.java after write"),
        original,
        "file behind symlinked directory must remain unchanged"
    );

    let check = Command::new(JUX_BIN)
        .args(["fmt", "--check", "link"])
        .current_dir(&project)
        .output()
        .expect("run jux fmt --check on symlinked directory");
    assert_eq!(
        check.status.code(),
        Some(1),
        "check mode must inspect through symlinked directory; stdout={} stderr={}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr),
    );
    assert!(
        String::from_utf8_lossy(&check.stdout).contains("Keep.java"),
        "check mode must report file behind symlinked directory; stdout={}",
        String::from_utf8_lossy(&check.stdout)
    );
    assert_eq!(
        fs::read_to_string(&outside_file).expect("read Keep.java after check"),
        original,
        "check mode must not modify symlink target"
    );
}

#[cfg(unix)]
#[test]
fn safe_target_rejects_explicit_symlink_without_modifying_link_or_target() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");
    let real_file = tmp.path().join("Real.java");
    let link_file = tmp.path().join("Link.java");
    let other_valid = tmp.path().join("Other.java");

    fs::write(&real_file, UNFORMATTED_JAVA.as_bytes()).expect("write Real.java");
    fs::write(&other_valid, UNFORMATTED_JAVA.as_bytes()).expect("write Other.java");
    symlink(&real_file, &link_file).expect("create symlink");

    // 1. Direct symlink target must be rejected; link and target stay intact.
    let single = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&link_file)
        .output()
        .expect("run jux fmt on symlink");
    assert_eq!(
        single.status.code(),
        Some(2),
        "explicit symlink target must exit 2; stdout={} stderr={}",
        String::from_utf8_lossy(&single.stdout),
        String::from_utf8_lossy(&single.stderr),
    );
    assert!(
        fs::symlink_metadata(&link_file)
            .expect("lstat Link.java")
            .file_type()
            .is_symlink(),
        "Link.java must remain a symlink"
    );
    assert_eq!(
        fs::read_link(&link_file).expect("read_link"),
        real_file,
        "Link.java must still point to Real.java"
    );
    assert_eq!(
        fs::read(&real_file).expect("read Real.java"),
        UNFORMATTED_JAVA.as_bytes(),
        "symlink target bytes must remain unchanged"
    );

    // 2. Mixed list with a valid file followed by a symlink must leave all files untouched.
    let mixed = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&other_valid)
        .arg(&link_file)
        .output()
        .expect("run jux fmt on valid file + symlink");
    assert_eq!(
        mixed.status.code(),
        Some(2),
        "mixed list with symlink tail must exit 2; stdout={} stderr={}",
        String::from_utf8_lossy(&mixed.stdout),
        String::from_utf8_lossy(&mixed.stderr),
    );
    assert_eq!(
        fs::read(&other_valid).expect("read Other.java"),
        UNFORMATTED_JAVA.as_bytes(),
        "valid Java file before symlink target must remain unchanged"
    );
    assert!(
        fs::symlink_metadata(&link_file)
            .expect("lstat Link.java after mixed")
            .file_type()
            .is_symlink(),
        "Link.java must remain a symlink after mixed run"
    );
    assert_eq!(
        fs::read(&real_file).expect("read Real.java after mixed"),
        UNFORMATTED_JAVA.as_bytes(),
        "Real.java must remain unchanged after mixed run"
    );
}

const RELATIVE_CONFIG_INPUT: &str = "\
import static java.lang.Math.max;
import com.acme.Foo;
import java.util.List;

class App {
void f(){int x=max(1,2);}
}
";

const RELATIVE_CONFIG_ROOT_EXPECTED: &str = concat!(
    "import java.util.List;\r\n",
    "\r\n",
    "import com.acme.Foo;\r\n",
    "\r\n",
    "import static java.lang.Math.max;\r\n",
    "\r\n",
    "class App {\r\n",
    "    void f() {\r\n",
    "        int x = max(1, 2);\r\n",
    "    }\r\n",
    "}\r\n",
);

fn setup_repo_with_root_config() -> (TempDir, std::path::PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let repo = tmp.path().join("repo");
    let module_src = repo.join("module/src");
    fs::create_dir_all(&module_src).expect("create repo/module/src");

    fs::write(
        repo.join(".editorconfig"),
        "root = true\n\n[*.java]\nindent_style = space\nindent_size = 4\nend_of_line = crlf\n",
    )
    .expect("write root .editorconfig");
    fs::write(
        repo.join("jux.toml"),
        "[fmt]\nimport-order = [\"java\", \"*\", \"static\"]\n",
    )
    .expect("write root jux.toml");

    (tmp, repo)
}

fn run_stdin_fmt(cwd: &std::path::Path, stdin_filename: &std::path::Path, input: &str) -> Vec<u8> {
    let mut child = Command::new(JUX_BIN)
        .args(["fmt", "--stdin-filename"])
        .arg(stdin_filename)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn jux fmt --stdin-filename");

    child
        .stdin
        .as_mut()
        .expect("stdin pipe")
        .write_all(input.as_bytes())
        .expect("write stdin");

    let out = child.wait_with_output().expect("wait for jux");
    assert!(
        out.status.success(),
        "jux fmt --stdin-filename {} failed: {}",
        stdin_filename.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
fn relative_config_direct_file_matches_absolute_and_applies_root_config() {
    let (_tmp, repo) = setup_repo_with_root_config();
    let module = repo.join("module");
    let abs_file = module.join("src/App.java");
    fs::write(&abs_file, RELATIVE_CONFIG_INPUT).expect("write App.java");

    // Verify `--diff` preserves the user-supplied relative display path.
    let diff = Command::new(JUX_BIN)
        .args(["fmt", "--diff", "src/App.java"])
        .current_dir(&module)
        .output()
        .expect("run jux fmt --diff with relative path");
    assert_eq!(diff.status.code(), Some(1), "expected diff exit code 1");
    let diff_out = String::from_utf8_lossy(&diff.stdout);
    assert!(
        diff_out.contains("--- a/src/App.java"),
        "expected relative path in diff header, got:\n{diff_out}"
    );
    assert!(
        diff_out.contains("+++ b/src/App.java"),
        "expected relative path in diff header, got:\n{diff_out}"
    );

    // Format using relative path from `module`.
    let rel_run = Command::new(JUX_BIN)
        .args(["fmt", "src/App.java"])
        .current_dir(&module)
        .output()
        .expect("run jux fmt with relative file");
    assert!(
        rel_run.status.success(),
        "relative file fmt failed: {}",
        String::from_utf8_lossy(&rel_run.stderr)
    );
    let rel_bytes = fs::read(&abs_file).expect("read formatted relative file");

    // Restore input and format using absolute path from `module`.
    fs::write(&abs_file, RELATIVE_CONFIG_INPUT).expect("restore App.java");
    let abs_run = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&abs_file)
        .current_dir(&module)
        .output()
        .expect("run jux fmt with absolute file");
    assert!(
        abs_run.status.success(),
        "absolute file fmt failed: {}",
        String::from_utf8_lossy(&abs_run.stderr)
    );
    let abs_bytes = fs::read(&abs_file).expect("read formatted absolute file");

    assert_eq!(
        rel_bytes, abs_bytes,
        "relative and absolute file formatting must produce identical bytes"
    );
    assert_eq!(
        rel_bytes,
        RELATIVE_CONFIG_ROOT_EXPECTED.as_bytes(),
        "root .editorconfig (CRLF + 4 spaces) and root jux.toml (import-order) must apply"
    );

    // Also verify a bare filename with no directory separator from `module/src`.
    fs::write(&abs_file, RELATIVE_CONFIG_INPUT).expect("restore App.java for bare filename");
    let bare_run = Command::new(JUX_BIN)
        .args(["fmt", "App.java"])
        .current_dir(module.join("src"))
        .output()
        .expect("run jux fmt with bare filename");
    assert!(
        bare_run.status.success(),
        "bare filename fmt failed: {}",
        String::from_utf8_lossy(&bare_run.stderr)
    );
    assert_eq!(
        fs::read(&abs_file).expect("read formatted bare file"),
        abs_bytes,
        "bare filename formatting must match absolute path formatting"
    );
}

#[test]
fn relative_config_directory_dot_matches_absolute_and_applies_root_config() {
    let (_tmp, repo) = setup_repo_with_root_config();
    let module = repo.join("module");
    let abs_file = module.join("src/App.java");
    fs::write(&abs_file, RELATIVE_CONFIG_INPUT).expect("write App.java");

    // Format using `.` from `module`.
    let rel_run = Command::new(JUX_BIN)
        .args(["fmt", "."])
        .current_dir(&module)
        .output()
        .expect("run jux fmt .");
    assert!(
        rel_run.status.success(),
        "relative dir `.` fmt failed: {}",
        String::from_utf8_lossy(&rel_run.stderr)
    );
    let rel_bytes = fs::read(&abs_file).expect("read formatted file after `.`");

    // Restore input and format using absolute module directory.
    fs::write(&abs_file, RELATIVE_CONFIG_INPUT).expect("restore App.java");
    let abs_run = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&module)
        .current_dir(&module)
        .output()
        .expect("run jux fmt on absolute module dir");
    assert!(
        abs_run.status.success(),
        "absolute dir fmt failed: {}",
        String::from_utf8_lossy(&abs_run.stderr)
    );
    let abs_bytes = fs::read(&abs_file).expect("read formatted file after absolute dir");

    assert_eq!(
        rel_bytes, abs_bytes,
        "directory `.` and absolute directory formatting must produce identical bytes"
    );
    assert_eq!(
        rel_bytes,
        RELATIVE_CONFIG_ROOT_EXPECTED.as_bytes(),
        "root config must apply when formatting directory `.`"
    );
}

#[test]
fn relative_config_stdin_filename_nonexistent_matches_absolute() {
    let (_tmp, repo) = setup_repo_with_root_config();
    let module = repo.join("module");

    // 1. Non-existent file under an existing relative directory (`src/New.java`).
    let rel_virtual = std::path::Path::new("src/New.java");
    let abs_virtual = module.join(rel_virtual);
    assert!(
        !abs_virtual.exists(),
        "virtual target must not exist on disk"
    );

    let rel_stdout = run_stdin_fmt(&module, rel_virtual, RELATIVE_CONFIG_INPUT);
    let abs_stdout = run_stdin_fmt(&module, &abs_virtual, RELATIVE_CONFIG_INPUT);
    assert!(
        !abs_virtual.exists(),
        "formatting virtual stdin target must not create the file"
    );
    assert_eq!(
        rel_stdout, abs_stdout,
        "relative and absolute --stdin-filename must produce identical bytes"
    );
    assert_eq!(
        rel_stdout,
        RELATIVE_CONFIG_ROOT_EXPECTED.as_bytes(),
        "root config must apply to non-existent relative --stdin-filename"
    );

    // 2. Non-existent file whose intermediate parent directory also does not exist.
    let rel_deep_virtual = std::path::Path::new("src/newpkg/Fresh.java");
    let abs_deep_virtual = module.join(rel_deep_virtual);
    assert!(
        !abs_deep_virtual.parent().expect("parent").exists(),
        "intermediate virtual directory must not exist on disk"
    );

    let rel_deep_stdout = run_stdin_fmt(&module, rel_deep_virtual, RELATIVE_CONFIG_INPUT);
    let abs_deep_stdout = run_stdin_fmt(&module, &abs_deep_virtual, RELATIVE_CONFIG_INPUT);
    assert_eq!(rel_deep_stdout, abs_deep_stdout);
    assert_eq!(rel_deep_stdout, RELATIVE_CONFIG_ROOT_EXPECTED.as_bytes());
}

#[test]
fn relative_config_nearest_jux_toml_overrides_outer() {
    let (_tmp, repo) = setup_repo_with_root_config();
    let module = repo.join("module");
    let abs_file = module.join("src/App.java");

    // Outer jux.toml sets indent-width = 2 and line-ending = lf.
    fs::write(
        repo.join("jux.toml"),
        "[fmt]\nindent-width = 2\nline-ending = \"lf\"\n",
    )
    .expect("overwrite root jux.toml");
    // Nearest jux.toml in module sets indent-width = 6 (leaving line-ending to root .editorconfig CRLF).
    fs::write(module.join("jux.toml"), "[fmt]\nindent-width = 6\n").expect("write module jux.toml");

    let input = "class App {\nvoid f(){int x=1;}\n}\n";
    let expected = concat!(
        "class App {\r\n",
        "      void f() {\r\n",
        "            int x = 1;\r\n",
        "      }\r\n",
        "}\r\n",
    );

    fs::write(&abs_file, input).expect("write App.java");
    let rel_run = Command::new(JUX_BIN)
        .args(["fmt", "src/App.java"])
        .current_dir(&module)
        .output()
        .expect("run jux fmt with relative file");
    assert!(
        rel_run.status.success(),
        "relative fmt failed: {}",
        String::from_utf8_lossy(&rel_run.stderr)
    );
    let rel_bytes = fs::read(&abs_file).expect("read relative formatted file");

    fs::write(&abs_file, input).expect("restore App.java");
    let abs_run = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&abs_file)
        .current_dir(&module)
        .output()
        .expect("run jux fmt with absolute file");
    assert!(
        abs_run.status.success(),
        "absolute fmt failed: {}",
        String::from_utf8_lossy(&abs_run.stderr)
    );
    let abs_bytes = fs::read(&abs_file).expect("read absolute formatted file");

    assert_eq!(rel_bytes, abs_bytes);
    assert_eq!(
        rel_bytes,
        expected.as_bytes(),
        "nearest jux.toml (6 spaces) must beat outer jux.toml while root .editorconfig (CRLF) still applies"
    );
}

#[test]
fn relative_config_inner_editorconfig_root_truncates_outer() {
    let (_tmp, repo) = setup_repo_with_root_config();
    let module = repo.join("module");
    let abs_file = module.join("src/App.java");

    // Inner `.editorconfig` has `root = true` and sets indent_size = 2 without end_of_line.
    // This must truncate outer `.editorconfig` (CRLF + 4 spaces), while outer `jux.toml`
    // (import-order) still applies.
    fs::write(
        module.join(".editorconfig"),
        "root = true\n\n[*.java]\nindent_style = space\nindent_size = 2\n",
    )
    .expect("write module .editorconfig");

    let expected = "\
import java.util.List;

import com.acme.Foo;

import static java.lang.Math.max;

class App {
  void f() {
    int x = max(1, 2);
  }
}
";

    fs::write(&abs_file, RELATIVE_CONFIG_INPUT).expect("write App.java");
    let rel_run = Command::new(JUX_BIN)
        .args(["fmt", "src/App.java"])
        .current_dir(&module)
        .output()
        .expect("run jux fmt with relative file");
    assert!(
        rel_run.status.success(),
        "relative fmt failed: {}",
        String::from_utf8_lossy(&rel_run.stderr)
    );
    let rel_bytes = fs::read(&abs_file).expect("read relative formatted file");

    fs::write(&abs_file, RELATIVE_CONFIG_INPUT).expect("restore App.java");
    let abs_run = Command::new(JUX_BIN)
        .args(["fmt"])
        .arg(&abs_file)
        .current_dir(&module)
        .output()
        .expect("run jux fmt with absolute file");
    assert!(
        abs_run.status.success(),
        "absolute fmt failed: {}",
        String::from_utf8_lossy(&abs_run.stderr)
    );
    let abs_bytes = fs::read(&abs_file).expect("read absolute formatted file");

    assert_eq!(rel_bytes, abs_bytes);
    assert_eq!(
        rel_bytes,
        expected.as_bytes(),
        "inner .editorconfig root=true must truncate outer .editorconfig (no CRLF, 2 spaces) while preserving outer jux.toml"
    );
}

#[test]
fn fmt_rejects_workspace_fmt_with_same_hint_as_manifest_validation() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let java = root.join("App.java");
    let messy = "class App{int x=1;}\n";
    fs::write(&java, messy).expect("write App.java");
    fs::write(
        root.join("jux.toml"),
        "[workspace]\nmembers = [\"app\"]\n\n[workspace.fmt]\nline-width = 80\n",
    )
    .expect("write workspace fmt config");

    let run = |args: &[&str]| {
        Command::new(JUX_BIN)
            .args(args)
            .current_dir(root)
            .output()
            .expect("run jux fmt")
    };

    for args in [
        vec!["fmt", "--check"],
        vec!["fmt", "--check", "App.java"],
        vec!["fmt", "--diff"],
    ] {
        let out = run(args.as_slice());
        assert_eq!(
            out.status.code(),
            Some(2),
            "workspace.fmt must be rejected for {args:?}; stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("workspace.fmt: unknown manifest key"),
            "missing unknown-key diagnostic for {args:?}: {stderr}"
        );
        assert!(
            stderr.contains("hint: use top-level [fmt] or .editorconfig"),
            "missing workspace.fmt hint for {args:?}: {stderr}"
        );
    }

    // Explicit `--config` files go through the same validation.
    let explicit = root.join("format.toml");
    fs::write(&explicit, "[workspace.fmt]\nline-width = 80\n").expect("write explicit config");
    let out = Command::new(JUX_BIN)
        .args(["fmt", "--check", "--config"])
        .arg(&explicit)
        .arg(&java)
        .current_dir(root)
        .output()
        .expect("run jux fmt --config");
    assert_eq!(
        out.status.code(),
        Some(2),
        "explicit workspace.fmt config must exit 2; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("workspace.fmt: unknown manifest key"),
        "{stderr}"
    );
    assert!(
        stderr.contains("hint: use top-level [fmt] or .editorconfig"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&java).expect("read App.java"), messy);
}

#[test]
fn fmt_check_validates_config_when_directory_has_no_java_files() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    fs::write(root.join("jux.toml"), "[workspace.fmt]\nline-width = 80\n").expect("write config");

    let out = Command::new(JUX_BIN)
        .args(["fmt", "--check"])
        .current_dir(root)
        .output()
        .expect("run jux fmt --check");
    assert_eq!(
        out.status.code(),
        Some(2),
        "invalid config must fail even without Java files; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("workspace.fmt: unknown manifest key"),
        "{stderr}"
    );
    assert!(
        stderr.contains("hint: use top-level [fmt] or .editorconfig"),
        "{stderr}"
    );
}

#[test]
fn fmt_rejects_unknown_fmt_keys_with_kebab_case_suggestion() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let java = root.join("App.java");
    fs::write(&java, "class App{int x=1;}\n").expect("write App.java");
    fs::write(root.join("jux.toml"), "[fmt]\nline_width = 88\n").expect("write unknown fmt config");

    let out = Command::new(JUX_BIN)
        .args(["fmt", "--check", "App.java"])
        .current_dir(root)
        .output()
        .expect("run jux fmt --check");
    assert_eq!(
        out.status.code(),
        Some(2),
        "unknown fmt key must exit 2; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unknown formatting option `line_width`"),
        "{stderr}"
    );
    assert!(stderr.contains("did you mean `line-width`?"), "{stderr}");

    let explicit = root.join("format.toml");
    fs::write(&explicit, "[fmt]\nindent_width = 2\n").expect("write explicit config");
    let out = Command::new(JUX_BIN)
        .args(["fmt", "--check", "--config"])
        .arg(&explicit)
        .arg(&java)
        .current_dir(root)
        .output()
        .expect("run jux fmt --config");
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("did you mean `indent-width`?"), "{stderr}");
}

#[test]
fn fmt_accepts_all_documented_fmt_options() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let java = root.join("App.java");
    let messy = "class App{int x=1;}\n";
    fs::write(&java, messy).expect("write App.java");
    fs::write(
        root.join("jux.toml"),
        "[other]\nvalue = 42\n\n[fmt]\nstyle = \"standard\"\nline-width = 88\nindent-width = 3\ncontinuation-indent-width = 5\nindent-style = \"tabs\"\nline-ending = \"lf\"\nimport-order = [\"java\", \"*\", \"static\"]\n",
    )
    .expect("write supported fmt config");

    let out = Command::new(JUX_BIN)
        .args(["fmt", "--check", "App.java"])
        .current_dir(root)
        .output()
        .expect("run jux fmt --check");
    assert_eq!(
        out.status.code(),
        Some(1),
        "supported fmt options must not be rejected; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("error:"),
        "supported config must not report config errors: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(&java).expect("read App.java"),
        messy,
        "check mode must remain read-only even with a valid config"
    );
}

#[test]
fn cli_trace_chrome_emits_valid_perfetto_json() {
    let tmp = TempDir::new().expect("tempdir");
    let file = tmp.path().join("Hello.java");
    fs::write(&file, GOLDEN_JAVA).expect("write fixture");
    let trace_path = tmp.path().join("trace.json");

    let output = Command::new(JUX_BIN)
        .args(["fmt", "--check"])
        .arg(&file)
        .env("JUX_TRACE_CHROME", &trace_path)
        .output()
        .expect("run jux fmt --check with tracing");
    assert_eq!(
        output.status.code(),
        Some(0),
        "traced fmt run failed; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let bytes = fs::read(&trace_path).expect("read trace file");
    let document: serde_json::Value =
        serde_json::from_slice(&bytes).expect("trace must be valid JSON");
    let events = document
        .get("traceEvents")
        .and_then(serde_json::Value::as_array)
        .expect("traceEvents array");
    assert!(
        !events.is_empty(),
        "trace must contain at least one event: {document:?}"
    );
    assert!(
        events.iter().any(|event| {
            event.get("ph").and_then(serde_json::Value::as_str) == Some("X")
                && event.get("ts").is_some_and(serde_json::Value::is_u64)
                && event.get("dur").is_some_and(serde_json::Value::is_u64)
        }),
        "expected a complete event with numeric ts/dur: {document:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| event.get("name").and_then(serde_json::Value::as_str) == Some("fmt")),
        "expected the fmt phase span: {document:?}"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "keep the fixture and its end-to-end assertions together"
)]
fn fmt_paths_are_cwd_relative_and_keep_outside_prefixes() {
    let temp = TempDir::new().expect("tempdir");
    let root = dunce::canonicalize(temp.path()).expect("canonical temp path");
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    let scratch = root.join("src/Scratch.java");
    let messy = "class Scratch{void f(){int x=1;}}\n";
    fs::write(&scratch, messy).expect("write Scratch.java");

    let abs = scratch.to_string_lossy().into_owned();
    let run_in = |cwd: &std::path::Path, args: &[String]| {
        Command::new(JUX_BIN)
            .current_dir(cwd)
            .args(args)
            .output()
            .expect("run jux fmt")
    };

    let check_invocations = [
        vec!["fmt".to_owned(), "--check".to_owned()],
        vec![
            "fmt".to_owned(),
            "--check".to_owned(),
            "./src/Scratch.java".to_owned(),
        ],
        vec!["fmt".to_owned(), "--check".to_owned(), abs.clone()],
    ];
    for args in &check_invocations {
        let output = run_in(&root, args);
        assert_eq!(
            output.status.code(),
            Some(1),
            "expected unformatted file for {args:?}; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim_end(),
            "Would reformat: src/Scratch.java",
            "unexpected display path for {args:?}"
        );
    }

    let diff_invocations = [
        vec!["fmt".to_owned(), "--diff".to_owned()],
        vec![
            "fmt".to_owned(),
            "--diff".to_owned(),
            "./src/Scratch.java".to_owned(),
        ],
        vec!["fmt".to_owned(), "--diff".to_owned(), abs.clone()],
    ];
    for args in &diff_invocations {
        let output = run_in(&root, args);
        assert_eq!(
            output.status.code(),
            Some(1),
            "expected diff exit code for {args:?}; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("--- a/src/Scratch.java"),
            "expected relative header for {args:?}: {stdout}"
        );
        assert!(
            stdout.contains("+++ b/src/Scratch.java"),
            "expected relative header for {args:?}: {stdout}"
        );
        assert!(!stdout.contains("a/./"), "unexpected a/./ header: {stdout}");
        assert!(!stdout.contains("b/./"), "unexpected b/./ header: {stdout}");
    }
    assert_eq!(
        fs::read_to_string(&scratch).expect("unmodified Scratch.java"),
        messy
    );

    let work = root.join("work");
    fs::create_dir_all(&work).expect("mkdir work");
    let absolute_outside = run_in(
        &work,
        &["fmt".to_owned(), "--check".to_owned(), abs.clone()],
    );
    assert_eq!(
        String::from_utf8_lossy(&absolute_outside.stdout).trim_end(),
        format!("Would reformat: {}", abs.replace('\\', "/"))
    );
    let relative_outside = run_in(
        &work,
        &[
            "fmt".to_owned(),
            "--check".to_owned(),
            "../src/Scratch.java".to_owned(),
        ],
    );
    assert_eq!(
        String::from_utf8_lossy(&relative_outside.stdout).trim_end(),
        "Would reformat: ../src/Scratch.java"
    );
    let normalized_abs = abs.replace('\\', "/");
    let header_abs = normalized_abs.trim_start_matches('/');
    let absolute_diff = run_in(&work, &["fmt".to_owned(), "--diff".to_owned(), abs.clone()]);
    assert_eq!(absolute_diff.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&absolute_diff.stdout);
    assert!(
        stdout.contains(&format!("--- a/{header_abs}")),
        "outside-cwd diff must keep the normalized prefix without a doubled slash: {stdout}"
    );
    assert!(
        stdout.contains(&format!("+++ b/{header_abs}")),
        "outside-cwd diff must keep the normalized prefix without a doubled slash: {stdout}"
    );
    assert!(
        !stdout.contains("--- a//") && !stdout.contains("+++ b//"),
        "outside-cwd diff headers must not contain doubled slashes: {stdout}"
    );
    let relative_diff = run_in(
        &work,
        &[
            "fmt".to_owned(),
            "--diff".to_owned(),
            "../src/Scratch.java".to_owned(),
        ],
    );
    assert_eq!(relative_diff.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&relative_diff.stdout);
    assert!(
        stdout.contains("--- a/../src/Scratch.java"),
        "relative outside-cwd diff must keep parent components: {stdout}"
    );
    assert!(
        stdout.contains("+++ b/../src/Scratch.java"),
        "relative outside-cwd diff must keep parent components: {stdout}"
    );
}
