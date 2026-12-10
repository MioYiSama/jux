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
