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

    let mut perms = fs::metadata(&file).expect("metadata").permissions();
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("restore writable");
    }
    #[cfg(not(unix))]
    {
        let mut restore = fs::metadata(&file).expect("metadata").permissions();
        restore.set_readonly(false);
        fs::set_permissions(&file, restore).expect("restore writable");
    }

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
