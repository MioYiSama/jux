//! Exercise isolated script and thin-JAR execution with a local Maven repository.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use jux_base::Sha256Digest;
use zip::{ZipWriter, write::SimpleFileOptions};

const JUX: &str = env!("CARGO_BIN_EXE_jux");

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
