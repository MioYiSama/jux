//! Exercise isolated script and thin-JAR execution with a local Maven repository.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use jux_base::Sha256Digest;
use zip::{ZipWriter, write::SimpleFileOptions};

const JUX: &str = env!("CARGO_BIN_EXE_jux");

#[test]
fn credentials_cli_error_is_redacted() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let config = root.join("config");
    fs::create_dir(&config)?;
    let path = config.join("credentials.toml");
    let marker = format!("private_marker_{}", std::process::id());
    fs::write(&path, format!("[fixture]\ntoken = \"{marker}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    let output = Command::new(JUX)
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("USERPROFILE", root.join("profile"))
        .env("JUX_CONFIG_HOME", &config)
        .env("JUX_HOME", root.join("jux"))
        .env_remove("JUX_CACHE")
        .env_remove("JUX_CACHE_DIR")
        .args(["x", "--offline", "example.fixture:demo:1"])
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty(), "unexpected stdout");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&format!("invalid credentials: {}", path.display())),
        "missing safe context"
    );
    assert!(!stderr.contains(&marker), "credentials leaked in stderr");
    Ok(())
}

#[test]
fn clean_rejects_member_inside_managed_output() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let child = root.join("target/jux/child");
    fs::create_dir_all(&child)?;
    fs::write(
        root.join("jux.toml"),
        "[package]\nname = 'root'\n[workspace]\nmembers = ['target/jux/child']\n",
    )?;
    fs::write(child.join("jux.toml"), "[package]\nname = 'child'\n")?;
    fs::write(child.join("sentinel"), "keep")?;
    let output = Command::new(JUX).current_dir(root).arg("clean").output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(
            &fs::canonicalize(root.join("target/jux"))?
                .display()
                .to_string()
        )
    );
    assert!(stderr.contains(&fs::canonicalize(&child)?.display().to_string()));
    assert!(child.join("sentinel").exists());
    Ok(())
}

#[test]
fn clean_rejects_later_invalid_target_before_removal() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir_all(root.join("target/classes"))?;
    fs::create_dir(root.join("child"))?;
    fs::write(
        root.join("jux.toml"),
        "[package]\nname = 'root'\n[workspace]\nmembers = ['child']\n",
    )?;
    fs::write(root.join("child/jux.toml"), "[package]\nname = 'child'\n")?;
    fs::write(root.join("child/target"), "not a directory")?;
    fs::write(root.join("target/classes/sentinel"), "keep")?;
    let output = Command::new(JUX).current_dir(root).arg("clean").output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(root.join("target/classes/sentinel").exists());
    Ok(())
}

#[test]
fn clean_removes_only_managed_directories_and_is_idempotent() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(
        root.join("jux.toml"),
        "[package]\nname = 'root'\n[workspace]\nmembers = ['child']\n",
    )?;
    fs::create_dir_all(root.join("child/target/classes"))?;
    fs::write(root.join("child/jux.toml"), "[package]\nname = 'child'\n")?;
    for name in ["classes", "test-classes", "jux", "classes-old", "keep"] {
        fs::create_dir_all(root.join("target").join(name))?;
    }
    for _ in 0..2 {
        run(Command::new(JUX).current_dir(root).arg("clean"));
    }
    for name in ["classes", "test-classes", "jux"] {
        assert!(!root.join("target").join(name).exists());
    }
    for name in ["classes-old", "keep"] {
        assert!(root.join("target").join(name).exists());
    }
    assert!(!root.join("child/target/classes").exists());
    Ok(())
}

#[test]
fn clean_keeps_top_level_jars_and_reports_them_sorted() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'root'\n")?;
    let target = root.join("target");
    fs::create_dir_all(target.join("classes"))?;
    fs::create_dir_all(target.join("jux"))?;
    fs::create_dir_all(target.join("directory.jar"))?;
    for name in ["c.jar", "a.JAR", "b.Jar", "notes.txt"] {
        fs::write(target.join(name), "artifact")?;
    }
    fs::write(target.join("classes/nested.jar"), "nested")?;
    fs::write(target.join("jux/nested.jar"), "nested")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = root.join("outside.jar");
        fs::write(&outside, "outside")?;
        symlink(&outside, target.join("link.jar"))?;
    }
    let canonical_target = fs::canonicalize(&target)?;
    let expected = [
        format!("kept JAR: {}", canonical_target.join("a.JAR").display()),
        format!("kept JAR: {}", canonical_target.join("b.Jar").display()),
        format!("kept JAR: {}", canonical_target.join("c.jar").display()),
    ];
    for _ in 0..2 {
        let output = Command::new(JUX).current_dir(root).arg("clean").output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let lines: Vec<_> = String::from_utf8_lossy(&output.stderr)
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(lines, expected.to_vec());
        for name in ["a.JAR", "b.Jar", "c.jar", "notes.txt"] {
            assert!(target.join(name).is_file(), "{name} must be kept");
        }
        assert!(target.join("directory.jar").is_dir());
        assert!(!target.join("classes").exists());
        assert!(!target.join("jux").exists());
        #[cfg(unix)]
        assert!(
            fs::symlink_metadata(target.join("link.jar"))?
                .file_type()
                .is_symlink()
        );
    }
    #[cfg(unix)]
    assert!(root.join("outside.jar").is_file());
    fs::remove_dir_all(&target)?;
    let output = Command::new(JUX).current_dir(root).arg("clean").output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stderr.len(), 0);
    Ok(())
}

#[test]
fn init_generates_formatted_binary_and_library_projects() -> io::Result<()> {
    for lib in [false, true] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let command = || {
            let mut command = Command::new(JUX);
            command
                .current_dir(root)
                .env("JUX_HOME", root.join("home"))
                .env("HOME", root)
                .env("USERPROFILE", root)
                .env_remove("JUX_CONFIG_HOME")
                .env_remove("JUX_CACHE")
                .env_remove("JUX_CACHE_DIR");
            command
        };
        let mut init = command();
        init.args(["init", "--group", "com.example", "--name", "demo"]);
        if lib {
            init.arg("--lib");
        }
        run(&mut init);

        let source = root.join(if lib {
            "src/main/java/com/example/Demo.java"
        } else {
            "src/main/java/com/example/App.java"
        });
        let content = fs::read_to_string(&source)?;
        assert!(content.contains("package com.example;"), "{content}");
        if lib {
            assert!(content.contains("class Demo"), "{content}");
            assert!(content.contains("private Demo() {}"), "{content}");
        } else {
            assert!(content.contains("class App"), "{content}");
            assert!(
                content.contains("public static void main(String[] args)"),
                "{content}"
            );
            assert!(content.contains("Hello from demo!"), "{content}");
        }
        let manifest = fs::read_to_string(root.join("jux.toml"))?;
        assert!(!manifest.contains("[fmt]"), "{manifest}");
        assert!(!root.join("jux.lock").exists());

        for flag in ["--check", "--diff"] {
            let output = command().args(["fmt", flag]).output()?;
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{flag}: {stderr}");
            assert!(
                output.stdout.is_empty(),
                "{flag}: {}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(stderr.is_empty(), "{flag}: {stderr}");
        }
        assert_eq!(fs::read_to_string(root.join("jux.toml"))?, manifest);
        assert!(!root.join("jux.lock").exists());
    }
    Ok(())
}

#[test]
fn clean_rejects_declared_input_overlaps_across_modules() -> io::Result<()> {
    for (section, input, existing) in [
        (
            "[sources]\nmain = ['target/classes/input']",
            "target/classes/input",
            "target/classes/input",
        ),
        (
            "[sources]\nresources = ['../target/classes/input']",
            "../target/classes/input",
            "target/classes/input",
        ),
        (
            "[sources]\ntest = ['../target/classes/input']",
            "../target/classes/input",
            "target/classes/input",
        ),
        (
            "[sources]\ntest-resources = ['../target/classes/input']",
            "../target/classes/input",
            "target/classes/input",
        ),
        (
            "[annotation-processors]\n'example:processor' = { version = '1', extra-inputs = ['../target/classes/input'] }",
            "../target/classes/input",
            "target/classes/input",
        ),
        ("[sources]\nmain = ['..']", "..", ""),
    ] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir_all(root.join(existing))?;
        fs::create_dir_all(root.join("target/classes"))?;
        fs::create_dir_all(root.join("child/target/jux"))?;
        fs::write(root.join("target/classes/sentinel"), "keep")?;
        fs::write(root.join("child/target/jux/sentinel"), "keep")?;
        let same_module = !input.starts_with("..");
        let root_extra = if same_module { section } else { "" };
        let child_extra = if same_module { "" } else { section };
        fs::write(
            root.join("jux.toml"),
            format!("[package]\nname = 'root'\n[workspace]\nmembers = ['child']\n{root_extra}\n"),
        )?;
        fs::write(
            root.join("child/jux.toml"),
            format!("[package]\nname = 'child'\n{child_extra}\n"),
        )?;
        let output = Command::new(JUX).current_dir(root).arg("clean").output()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{section}: {stderr}");
        let destination = fs::canonicalize(root.join("target/classes"))?;
        let input_path = fs::canonicalize(root.join(existing))?;
        assert!(
            stderr.contains(&destination.display().to_string()),
            "{stderr}"
        );
        assert!(
            stderr.contains(&input_path.display().to_string()),
            "{stderr}"
        );
        assert!(root.join("target/classes/sentinel").exists(), "{section}");
        assert!(root.join("child/target/jux/sentinel").exists(), "{section}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn clean_rejects_symlink_destinations_and_resolves_input_aliases() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'root'\n")?;
    fs::create_dir_all(root.join("target/classes"))?;
    fs::write(root.join("target/classes/sentinel"), "keep")?;
    fs::create_dir(root.join("outside"))?;
    symlink(root.join("outside"), root.join("target/jux"))?;
    let output = Command::new(JUX).current_dir(root).arg("clean").output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(root.join("target/classes/sentinel").exists());
    fs::remove_file(root.join("target/jux"))?;
    symlink(root.join("target/classes"), root.join("alias"))?;
    fs::write(
        root.join("jux.toml"),
        "[package]\nname = 'root'\n[sources]\nmain = ['alias']\n",
    )?;
    let output = Command::new(JUX).current_dir(root).arg("clean").output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(
            &fs::canonicalize(root.join("target/classes"))?
                .display()
                .to_string()
        )
    );
    assert!(root.join("target/classes/sentinel").exists());
    Ok(())
}

fn run(command: &mut Command) -> Output {
    let out = command.output().expect("launch command");
    assert!(
        out.status.success(),
        "{command:?}: {}\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    out
}

fn javac() -> PathBuf {
    let name = format!("javac{}", env::consts::EXE_SUFFIX);
    env::var_os("JAVA_HOME").map_or_else(
        || PathBuf::from(&name),
        |home| Path::new(&home).join("bin").join(&name),
    )
}

fn java() -> PathBuf {
    let name = format!("java{}", env::consts::EXE_SUFFIX);
    env::var_os("JAVA_HOME").map_or_else(
        || PathBuf::from(&name),
        |home| Path::new(&home).join("bin").join(&name),
    )
}

fn put(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::write(path, bytes)?;
    fs::write(
        path.with_file_name(format!(
            "{}.sha256",
            path.file_name().expect("filename").to_string_lossy()
        )),
        Sha256Digest::hash(bytes).to_hex(),
    )
}

fn publish(
    repo: &Path,
    artifact: &str,
    body: &str,
    classes: &[(&str, &[u8])],
    main: Option<&str>,
) -> io::Result<PathBuf> {
    let dir = repo.join("local").join(artifact).join("1.0");
    fs::create_dir_all(&dir)?;
    put(&dir.join(format!("{artifact}-1.0.pom")), format!("<project><modelVersion>4.0.0</modelVersion><groupId>local</groupId><artifactId>{artifact}</artifactId><version>1.0</version>{body}</project>").as_bytes())?;
    let archive = io::Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(archive);
    if let Some(main) = main {
        zip.start_file("META-INF/MANIFEST.MF", SimpleFileOptions::default())?;
        write!(zip, "Manifest-Version: 1.0\r\nMain-Class: {main}\r\n\r\n")?;
    }
    for &(file, bytes) in classes {
        zip.start_file(file, SimpleFileOptions::default())?;
        zip.write_all(bytes)?;
    }
    let path = dir.join(format!("{artifact}-1.0.jar"));
    put(&path, &zip.finish()?.into_inner())?;
    Ok(path)
}

fn file_url(path: &Path) -> String {
    // tempfile paths can contain spaces or other URL-significant characters.
    let path = path.to_string_lossy().replace('\\', "/");
    let mut url = String::from(if path.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/:_.-~".contains(&byte) {
            url.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            write!(url, "%{byte:02X}").expect("write URL");
        }
    }
    url
}

fn publish_tool(root: &Path, repo: &Path) -> io::Result<()> {
    let classes = root.join("classes");
    fs::create_dir(&classes)?;
    let dependency = root.join("Word.java");
    fs::write(
        &dependency,
        "package lib; public class Word { public static String get() { return \"dependency\"; } }",
    )?;
    run(Command::new(javac())
        .args(["--release", "17", "-d"])
        .arg(&classes)
        .arg(&dependency));
    let word = fs::read(classes.join("lib/Word.class"))?;
    let lib = publish(repo, "word", "", &[("lib/Word.class", &word)], None)?;
    let source = root.join("Tool.java");
    fs::write(
        &source,
        "package cli; public class Tool { public static void main(String[] args) { System.out.println(lib.Word.get() + \":\" + args[0]); } }",
    )?;
    run(Command::new(javac())
        .args(["--release", "17", "-classpath"])
        .arg(lib)
        .arg("-d")
        .arg(&classes)
        .arg(&source));
    let tool = fs::read(classes.join("cli/Tool.class"))?;
    publish(
        repo,
        "tool",
        "<dependencies><dependency><groupId>local</groupId><artifactId>word</artifactId><version>1.0</version></dependency></dependencies>",
        &[("cli/Tool.class", &tool)],
        Some("cli.Tool"),
    )?;
    fs::write(
        repo.join("local/tool/maven-metadata.xml"),
        "<metadata><versioning><release>1.0</release><versions><version>1.0</version></versions></versioning></metadata>",
    )
}

#[test]
fn versionless_x_refreshes_release() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let repo = root.join("repo");
    let caller = root.join("caller");
    fs::create_dir(&caller)?;
    publish_tool(root, &repo)?;
    let repository = format!("fixture={}", file_url(&repo));
    let command = || {
        let mut command = Command::new(JUX);
        command
            .current_dir(&caller)
            .env("JUX_HOME", root.join("home"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env_remove("JUX_CONFIG_HOME")
            .env_remove("JUX_CACHE")
            .env_remove("JUX_CACHE_DIR")
            .env_remove("JUX_JDK");
        command
    };
    let first = run(command().args(["x", "--repository", &repository, "local:tool", "arg"]));
    assert_eq!(
        String::from_utf8_lossy(&first.stdout).trim(),
        "dependency:arg"
    );
    let source = root.join("Tool.java");
    fs::write(
        &source,
        "package cli; public class Tool { public static void main(String[] args) { System.out.println(\"new\"); } }",
    )?;
    run(Command::new(javac())
        .args(["--release", "17", "-d"])
        .arg(root.join("classes"))
        .arg(&source));
    let tool = fs::read(root.join("classes/cli/Tool.class"))?;
    let staging = root.join("staging");
    let jar = publish(
        &staging,
        "tool",
        "",
        &[("cli/Tool.class", &tool)],
        Some("cli.Tool"),
    )?;
    let version = repo.join("local/tool/2.0");
    fs::create_dir_all(&version)?;
    put(&version.join("tool-2.0.jar"), &fs::read(jar)?)?;
    put(&version.join("tool-2.0.pom"), b"<project><modelVersion>4.0.0</modelVersion><groupId>local</groupId><artifactId>tool</artifactId><version>2.0</version></project>")?;
    fs::write(
        repo.join("local/tool/maven-metadata.xml"),
        "<metadata><versioning><release>2.0</release><versions><version>1.0</version><version>2.0</version></versions></versioning></metadata>",
    )?;
    let second = run(command().args(["x", "--repository", &repository, "local:tool", "arg"]));
    assert_eq!(String::from_utf8_lossy(&second.stdout).trim(), "new");
    let pinned = run(command().args(["x", "--repository", &repository, "local:tool:1.0", "arg"]));
    assert_eq!(
        String::from_utf8_lossy(&pinned.stdout).trim(),
        "dependency:arg"
    );
    fs::remove_dir_all(repo)?;
    let offline = run(command().args([
        "x",
        "--offline",
        "--repository",
        &repository,
        "local:tool",
        "arg",
    ]));
    assert_eq!(String::from_utf8_lossy(&offline.stdout).trim(), "new");
    Ok(())
}

#[test]
fn thin_jar_and_script_find_transitive_class_without_writing_project_files() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let repo = root.join("maven repo");
    let caller = root.join("caller");
    fs::create_dir(&caller)?;
    publish_tool(root, &repo)?;
    let repository = format!("fixture={}", file_url(&repo));
    let tool_home = root.join("jux home #");
    let command = |exe: &Path| {
        let mut command = Command::new(exe);
        command
            .current_dir(&caller)
            .env("JUX_HOME", &tool_home)
            .env("JUX_JAVACD_IDLE_SECONDS", "2")
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env_remove("JUX_CONFIG_HOME")
            .env_remove("JUX_CACHE")
            .env_remove("JUX_CACHE_DIR")
            .env_remove("JUX_JDK");
        command
    };
    let output = run(command(Path::new(JUX)).args([
        "x",
        "--repository",
        &repository,
        "local:tool",
        "# a b",
    ]));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "dependency:# a b"
    );
    run(command(Path::new(JUX)).args(["jdk", "setup-proxies"]));
    let juxx = tool_home
        .join("bin")
        .join(format!("juxx{}", env::consts::EXE_SUFFIX));
    let output = run(command(&juxx).args([
        "--repository",
        &repository,
        "--resolver",
        "maven-compat",
        "local:tool:1.0",
        "alias",
    ]));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "dependency:alias"
    );
    fs::write(
        caller.join("Script.java"),
        format!(
            "/// jux\n/// dependencies = [\"local:tool:1.0\"]\n/// [[repositories]]\n/// id = \"fixture\"\n/// url = \"{}\"\n///\nclass Script {{ public static void main(String[] args) {{ System.out.println(lib.Word.get() + \":\" + args[0]); }} }}",
            file_url(&repo)
        ),
    )?;
    for option in ["--no-daemon", "--offline"] {
        let output = run(command(Path::new(JUX)).args(["run", option, "Script.java", "script"]));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "dependency:script"
        );
    }
    compact_source(&caller, &repo, command(Path::new(JUX)))?;
    assert!(!caller.join("jux.toml").exists());
    assert!(!caller.join("jux.lock").exists());
    assert!(!caller.join("target").exists());
    Ok(())
}

#[test]
fn run_double_dash_selects_project_mode_and_without_separator_launches_script() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir_all(project.join("src/main/java/example"))?;
    fs::write(
        project.join("jux.toml"),
        "[package]\ngroup = \"example\"\nname = \"app\"\nversion = \"0.1.0\"\nmain = \"example.App\"\n",
    )?;
    fs::write(
        project.join("src/main/java/example/App.java"),
        "package example; public class App { public static void main(String[] args) { System.out.println(String.join(\",\", args)); } }",
    )?;
    fs::write(
        project.join("Script.java"),
        "class Script { public static void main(String[] args) { System.out.println(\"script:\" + args[0]); } }",
    )?;
    let tool_home = root.join("home");
    let run_jux = |args: &[&str]| -> Output {
        run(Command::new(JUX)
            .current_dir(&project)
            .env("JUX_HOME", &tool_home)
            .env("JUX_JAVACD_IDLE_SECONDS", "2")
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env_remove("JUX_CONFIG_HOME")
            .env_remove("JUX_CACHE")
            .env_remove("JUX_CACHE_DIR")
            .env_remove("JUX_JDK")
            .args(args))
    };
    let output = run_jux(&["run", "--no-daemon", "--offline", "--", "App.java"]);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "App.java",
        "leading `--` must run the project with App.java as a program argument"
    );
    let output = run_jux(&["run", "--no-daemon", "--offline", "--", "--help"]);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "--help",
        "help-like arguments after `--` must reach project main"
    );
    let output = run_jux(&[
        "run",
        "--no-daemon",
        "--offline",
        "--main",
        "example.App",
        "--",
        "App.java",
    ]);
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "App.java");
    let output = run_jux(&[
        "run",
        "--no-daemon",
        "--offline",
        "Script.java",
        "script-arg",
    ]);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "script:script-arg",
        "a .java path without a leading `--` must remain script mode"
    );
    Ok(())
}

fn compact_source(caller: &Path, repo: &Path, mut command: Command) -> io::Result<()> {
    let version = run(Command::new(javac()).arg("-version"));
    let feature = String::from_utf8_lossy(&version.stdout)
        .split_whitespace()
        .nth(1)
        .and_then(|version| version.split('.').next())
        .and_then(|feature| feature.parse::<u16>().ok());
    if feature.is_some_and(|feature| feature >= 25) {
        fs::write(
            caller.join("Compact.java"),
            format!(
                "/// jux\n/// args = [\"-Dexample=a # b\"]\n/// dependencies = [\"local:word:1.0\"]\n/// [[repositories]]\n/// id = \"fixture\"\n/// url = \"{}\"\n///\nvoid main(String[] args) {{ System.out.println(lib.Word.get() + \":\" + System.getProperty(\"example\") + \":\" + args[0]); }}",
                file_url(repo)
            ),
        )?;
        let output = run(command.args(["run", "Compact.java", "compact"]));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "dependency:a # b:compact"
        );
    }
    Ok(())
}

#[test]
fn empty_classpath_ignores_ambient_inputs() -> io::Result<()> {
    for option in ["--no-daemon", "--offline"] {
        for ambient_source in [false, true] {
            let temp = tempfile::tempdir()?;
            let root = temp.path();
            let project = root.join("project");
            let sources = project.join("src/main/java");
            let ambient = root.join("ambient");
            fs::create_dir_all(&sources)?;
            fs::create_dir(&ambient)?;
            fs::write(project.join("jux.toml"), "[package]\nname='isolation'\n")?;
            let helper = root.join("AmbientHelper.java");
            fs::write(
                &helper,
                "package ambientfixture; public class AmbientHelper {}",
            )?;
            run(Command::new(javac()).arg("-d").arg(&ambient).arg(&helper));
            fs::write(
                sources.join("Example.java"),
                "import ambientfixture.AmbientHelper; class Example { AmbientHelper value; }",
            )?;
            if ambient_source {
                fs::create_dir(project.join("ambientfixture"))?;
                fs::copy(&helper, project.join("ambientfixture/AmbientHelper.java"))?;
            }
            let mut command = Command::new(JUX);
            command
                .current_dir(&project)
                .env("JUX_HOME", root.join("home"))
                .env("JUX_CACHE_DIR", root.join("cache"))
                .env("JUX_JAVACD_IDLE_SECONDS", "2")
                .env_remove("JUX_NO_DAEMON")
                .env_remove("JUX_JDK")
                .args(["build", option]);
            if ambient_source {
                command.env_remove("CLASSPATH");
            } else {
                command.env("CLASSPATH", &ambient);
            }
            let output = command.output()?;
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                output.status.code(),
                Some(2),
                "{option}, ambient_source={ambient_source}: {stderr}"
            );
            assert!(stderr.contains("AmbientHelper"), "{stderr}");
        }
    }
    Ok(())
}

#[test]
fn empty_classpath_warm_parity() -> io::Result<()> {
    for option in ["--no-daemon", "--offline"] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let project = root.join("project");
        let sources = project.join("src/main/java");
        let ambient = root.join("ambient");
        fs::create_dir_all(&sources)?;
        fs::create_dir(&ambient)?;
        fs::write(project.join("jux.toml"), "[package]\nname='warm'\n")?;
        let helper = root.join("AmbientHelper.java");
        fs::write(
            &helper,
            "package ambientfixture; public class AmbientHelper {}",
        )?;
        run(Command::new(javac()).arg("-d").arg(&ambient).arg(&helper));
        let source = sources.join("Example.java");
        fs::write(&source, "class Example {}")?;
        let command = |project: &Path, home: &str, cache: &str| {
            let mut command = Command::new(JUX);
            command
                .current_dir(project)
                .env("JUX_HOME", root.join(home))
                .env("JUX_CACHE_DIR", root.join(cache))
                .env("JUX_JAVACD_IDLE_SECONDS", "2")
                .env_remove("JUX_NO_DAEMON")
                .env_remove("JUX_JDK");
            command
        };
        run(command(&project, "home", "cache")
            .env_remove("CLASSPATH")
            .args(["build", option]));
        let warm = run(command(&project, "home", "cache")
            .env("CLASSPATH", &ambient)
            .args(["build", option, "--stats-json"]));
        let stats: serde_json::Value = serde_json::from_slice(&warm.stdout)?;
        assert_eq!(stats["javac_modules_invoked"], 0, "{stats}");
        let invalid = "import ambientfixture.AmbientHelper; class Example { AmbientHelper value; }";
        fs::write(&source, invalid)?;
        let clean = root.join("clean");
        fs::create_dir_all(clean.join("src/main/java"))?;
        fs::write(clean.join("jux.toml"), "[package]\nname='warm'\n")?;
        fs::write(clean.join("src/main/java/Example.java"), invalid)?;
        for (project, home, cache) in [
            (&project, "home", "cache"),
            (&clean, "clean-home", "clean-cache"),
        ] {
            let output = command(project, home, cache)
                .env("CLASSPATH", &ambient)
                .args(["build", option])
                .output()?;
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(2), "{stderr}");
            assert!(stderr.contains("AmbientHelper"), "{stderr}");
        }

        let workspace = root.join("workspace");
        let app = workspace.join("app");
        let lib = workspace.join("lib");
        fs::create_dir_all(app.join("src/main/java"))?;
        fs::create_dir_all(lib.join("src/main/java"))?;
        fs::write(
            workspace.join("jux.toml"),
            "[workspace]\nmembers=['app','lib']\n",
        )?;
        fs::write(
            app.join("jux.toml"),
            "[package]\ngroup='g'\nname='app'\n[dependencies]\n'g:lib'={path='../lib'}\n",
        )?;
        fs::write(lib.join("jux.toml"), "[package]\ngroup='g'\nname='lib'\n")?;
        fs::write(
            lib.join("src/main/java/Choice.java"),
            "package choice; public class Choice { public static final int VALUE = 7; }",
        )?;
        fs::write(
            app.join("src/main/java/Main.java"),
            "class Main { public static void main(String[] args) { System.out.print(choice.Choice.VALUE); } }",
        )?;
        let conflict = root.join("Choice.java");
        fs::write(
            &conflict,
            "package choice; public class Choice { public static final int VALUE = 9; }",
        )?;
        run(Command::new(javac()).arg("-d").arg(&ambient).arg(&conflict));
        run(command(&app, "workspace-home", "workspace-cache")
            .env("CLASSPATH", &ambient)
            .args(["build", option]));
        let java = javac().with_file_name(format!("java{}", env::consts::EXE_SUFFIX));
        let output = run(Command::new(java)
            .arg("-cp")
            .arg(app.join("target/classes"))
            .arg("Main"));
        assert_eq!(output.stdout, b"7");
    }
    Ok(())
}

#[test]
fn native_lifecycle_init_add_remove_pack_preserves_comments_and_produces_deterministic_jar()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project)?;
    let command = || {
        let mut command = Command::new(JUX);
        command
            .current_dir(&project)
            .env("JUX_HOME", root.join("home"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("JUX_JAVACD_IDLE_SECONDS", "2")
            .env_remove("JUX_CONFIG_HOME")
            .env_remove("JUX_CACHE")
            .env_remove("JUX_CACHE_DIR")
            .env_remove("JUX_JDK")
            .env_remove("JUX_NO_DAEMON");
        command
    };

    run(command().args(["init", "--group", "com.example", "--name", "demo"]));
    let manifest_path = project.join("jux.toml");
    let generated = fs::read_to_string(&manifest_path)?;
    let manifest =
        jux_manifest::Manifest::load(&manifest_path).expect("strict manifest validation");
    let package = manifest.package.as_ref().expect("package metadata");
    assert_eq!(package.group.as_deref(), Some("com.example"));
    assert_eq!(package.name.as_deref(), Some("demo"));
    assert_eq!(package.version.as_deref(), Some("0.1.0"));
    assert_eq!(package.main.as_deref(), Some("com.example.App"));
    let release = manifest
        .compile
        .release
        .as_deref()
        .expect("compile release");
    assert!(matches!(release, "17" | "21" | "25"), "{release}");
    assert!(project.join("src/main/java/com/example/App.java").is_file());
    let gitignore = fs::read_to_string(project.join(".gitignore"))?;
    assert!(
        gitignore.lines().any(|line| line.trim() == "/target/"),
        "{gitignore:?}"
    );

    let output = command()
        .args(["init", "--group", "com.example", "--name", "demo"])
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("already exists"));
    assert_eq!(fs::read_to_string(&manifest_path)?, generated);

    fs::write(
        &manifest_path,
        format!("{generated}[dependencies]\n# keep this comment\n"),
    )?;

    let output = command()
        .args(["add", "demo:missing", "--offline", "--no-sync"])
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("version"), "{stderr}");

    run(command().args(["add", "demo:dep:1.0.0", "--no-sync"]));
    let added = fs::read_to_string(&manifest_path)?;
    assert!(added.contains("# keep this comment"), "{added}");
    let manifest = jux_manifest::Manifest::load(&manifest_path).expect("strict manifest after add");
    let dependency = manifest.dependencies.get("demo:dep").expect("demo:dep");
    assert_eq!(dependency.version.as_deref(), Some("1.0.0"));

    run(command().args(["remove", "demo:dep", "--no-sync"]));
    let removed = fs::read_to_string(&manifest_path)?;
    assert!(removed.contains("# keep this comment"), "{removed}");
    assert!(!removed.contains("demo:dep"), "{removed}");
    let manifest =
        jux_manifest::Manifest::load(&manifest_path).expect("strict manifest after remove");
    assert!(manifest.dependencies.is_empty());

    run(command().args(["lock", "--offline"]));
    assert!(project.join("jux.lock").is_file());

    run(command().args(["pack", "--locked", "--offline"]));
    let jar = project.join("target/demo-0.1.0.jar");
    assert!(jar.is_file());
    let first = Sha256Digest::hash(&fs::read(&jar)?).to_hex();

    let output = run(Command::new(java())
        .current_dir(&project)
        .arg("-jar")
        .arg(&jar));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "Hello from demo!"
    );

    run(command().args(["pack", "--locked", "--offline"]));
    let second = Sha256Digest::hash(&fs::read(&jar)?).to_hex();
    assert_eq!(first, second, "jux pack must be byte-identical across runs");
    Ok(())
}

#[test]
fn add_without_version_selects_highest_stable_release() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project)?;
    let repo = root.join("repo");
    let metadata = repo.join("local/dep");
    fs::create_dir_all(&metadata)?;
    fs::write(
        metadata.join("maven-metadata.xml"),
        "<metadata><versioning><versions><version>1.0.0</version><version>1.2.0</version><version>1.4.0-jre</version><version>2.0.0-RC1</version><version>2.1.0-SNAPSHOT</version></versions></versioning></metadata>",
    )?;
    fs::write(
        project.join("jux.toml"),
        format!(
            "[package]\ngroup = \"com.example\"\nname = \"demo\"\nversion = \"0.1.0\"\n\n[[repositories]]\nid = \"fixture\"\nurl = \"{}\"\nreleases = true\nsnapshots = false\n",
            file_url(&repo)
        ),
    )?;
    let mut command = Command::new(JUX);
    command
        .current_dir(&project)
        .env("JUX_HOME", root.join("home"))
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env_remove("JUX_CONFIG_HOME")
        .env_remove("JUX_CACHE")
        .env_remove("JUX_CACHE_DIR")
        .env_remove("JUX_JDK")
        .args(["add", "local:dep", "--no-sync"]);
    run(&mut command);
    let manifest = jux_manifest::Manifest::load(&project.join("jux.toml"))
        .expect("strict manifest validation");
    assert_eq!(
        manifest
            .dependencies
            .get("local:dep")
            .and_then(|dependency| dependency.version.as_deref()),
        Some("1.4.0-jre")
    );
    Ok(())
}

#[test]
fn compiler_diagnostics_underline_the_token_after_cjk_and_emoji() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join("jux.toml"), "[package]\nname='diagnostic'\n")?;
    let source_dir = root.join("src/main/java");
    fs::create_dir_all(&source_dir)?;
    let prefix = "class Example { void example() { String s = \"中文🚀\"; ";
    fs::write(
        source_dir.join("Example.java"),
        format!("{prefix}Missing type; }} }}\n"),
    )?;
    for option in ["--offline", "--no-daemon"] {
        let output = Command::new(JUX)
            .current_dir(root)
            .env("JUX_HOME", root.join("tool-home"))
            .env("JUX_JAVACD_IDLE_SECONDS", "2")
            .env_remove("JUX_NO_DAEMON")
            .env_remove("JUX_JDK")
            .args(["build", option])
            .output()?;
        assert_eq!(output.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut lines = stderr.lines();
        let line = lines
            .by_ref()
            .find(|line| line.contains("Missing type;"))
            .expect("rendered diagnostic source line");
        assert!(line.contains(prefix), "{stderr}");
        let underline = lines
            .next()
            .and_then(|line| line.split_once('|').map(|(_, text)| text))
            .expect("diagnostic underline");
        let expected_column = 1 + prefix
            .chars()
            .map(|c| {
                usize::from(if matches!(c, '中' | '文' | '🚀') {
                    2_u8
                } else {
                    1
                })
            })
            .sum::<usize>();
        assert_eq!(underline.find('^'), Some(expected_column), "{stderr}");
        assert_eq!(
            underline[expected_column..]
                .chars()
                .take_while(|&c| c == '^')
                .count(),
            "Missing".len(),
            "{stderr}"
        );
    }
    Ok(())
}
