//! Compare actual invocation counts with Maven Surefire, including parameterized tests.

use std::env;
use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::Mutex;

use serde_json::Value;

const JUX: &str = env!("CARGO_BIN_EXE_jux");

fn output(command: &mut Command, code: i32) -> Output {
    let result = command.output().expect("start test driver");
    assert_eq!(
        result.status.code(),
        Some(code),
        "{command:?}:\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

fn fixture(root: &Path, junit: &str, source: &str) -> io::Result<()> {
    let parent = r"<parent><groupId>gate</groupId><artifactId>reactor</artifactId><version>1.0</version></parent>";
    fs::create_dir_all(root.join("lib/src/main/java/gate"))?;
    fs::create_dir_all(root.join("app/src/test/java/gate"))?;
    fs::write(
        root.join("pom.xml"),
        r"<project><modelVersion>4.0.0</modelVersion>
<groupId>gate</groupId><artifactId>reactor</artifactId><version>1.0</version><packaging>pom</packaging>
<modules><module>lib</module><module>app</module></modules>
<properties><maven.compiler.release>17</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
<build><plugins><plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
<plugin><artifactId>maven-surefire-plugin</artifactId><version>3.5.2</version></plugin></plugins></build></project>",
    )?;
    fs::write(
        root.join("lib/pom.xml"),
        format!(
            "<project><modelVersion>4.0.0</modelVersion>{parent}<artifactId>lib</artifactId></project>"
        ),
    )?;
    fs::write(
        root.join("lib/src/main/java/gate/Library.java"),
        "package gate; public class Library { public static int value() { return 42; } }",
    )?;
    fs::write(
        root.join("app/pom.xml"),
        format!(
            "<project><modelVersion>4.0.0</modelVersion>{parent}<artifactId>app</artifactId><dependencies><dependency><groupId>gate</groupId><artifactId>lib</artifactId><version>1.0</version></dependency><dependency>{junit}<scope>test</scope></dependency></dependencies></project>"
        ),
    )?;
    fs::write(
        root.join("app/src/test/java/gate/InvocationTest.java"),
        source,
    )?;
    fs::write(root.join("app/external.txt"), "green")?;
    Ok(())
}

fn maven_counts(root: &Path, exit: i32) -> io::Result<(usize, usize)> {
    // Independent Maven processes can race while populating the same cold local repository.
    static MAVEN: Mutex<()> = Mutex::new(());
    let mut command = Command::new(if cfg!(windows) { "mvn.cmd" } else { "mvn" });
    command.current_dir(root).args(["-B", "-ntp", "test"]);
    let result = {
        let _guard = MAVEN.lock().expect("lock Maven repository");
        output(&mut command, exit)
    };
    let path = root.join("app/target/surefire-reports/TEST-gate.InvocationTest.xml");
    let text = fs::read_to_string(&path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "cannot read {}: {error}\n{}\n{}",
                path.display(),
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            ),
        )
    })?;
    Ok((
        text.matches("<testcase ").count(),
        text.matches("<failure ").count(),
    ))
}

fn jux(root: &Path) -> Command {
    let mut command = Command::new(JUX);
    command
        .current_dir(root)
        .env("JUX_HOME", root.join("tool-home"))
        // Legacy JUnit fixtures publish SHA-1 but no SHA-256 sidecars.
        .env("JUX_MAVEN_ALLOW_SHA1", "1")
        .env_remove("JUX_CACHE")
        .env_remove("JUX_CACHE_DIR")
        .env_remove("JUX_JDK");
    command
}

fn report(root: &Path, extras: &[&str], exit: i32) -> Value {
    let result = output(
        jux(root)
            .args(["test", "--no-daemon", "--format", "json"])
            .args(extras),
        exit,
    );
    serde_json::from_slice(&result.stdout).expect("parse jux test report")
}

fn migrate(root: &Path) -> String {
    output(jux(root).args(["migrate", "--from", "maven"]), 0);
    let workspace = jux_manifest::LoadedWorkspace::load(root).expect("load migrated workspace");
    workspace
        .modules
        .iter()
        .find(|module| module.root.ends_with("app"))
        .expect("app module")
        .id
        .clone()
}

fn pure(root: &Path) -> io::Result<()> {
    let path = root.join("app/jux.toml");
    let manifest = fs::read_to_string(&path)?;
    fs::write(path, format!("{manifest}\n[test]\npure = true\n"))
}

#[test]
fn runner_contract_missing_engine_is_launcher_error() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(
        root,
        "<groupId>org.junit.platform</groupId><artifactId>junit-platform-engine</artifactId><version>1.11.3</version>",
        "package gate; public class InvocationTest {}",
    )?;
    let package = migrate(root);
    pure(root)?;
    let result = output(
        jux(root).args(["test", "--no-daemon", "--cache", "--package", &package]),
        2,
    );
    assert!(
        root.join("app/target/test-classes/gate/InvocationTest.class")
            .is_file()
    );
    assert!(String::from_utf8_lossy(&result.stderr).contains("no JUnit engine or JUnit 4 found"));
    assert!(!root.join("tool-home/cache/build/test/v2").exists());
    Ok(())
}

#[test]
fn runner_contract_junit4_method_and_cache() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(
        root,
        "<groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version>",
        r#"package gate;
import org.junit.Test;
public class InvocationTest {
  @Test public void passing() {}
  @Test public void failing() { org.junit.Assert.fail("expected failure"); }
}"#,
    )?;
    let package = migrate(root);
    pure(root)?;
    let workspace = report(root, &[], 1);
    assert_eq!(workspace["executed_invocations"], 2);
    let control = report(root, &["--package", &package], 1);
    assert!(
        root.join("app/target/test-classes/gate/InvocationTest.class")
            .is_file()
    );
    assert_eq!(control["executed_invocations"], 2);
    let passing = report(
        root,
        &[
            "--package",
            &package,
            "--filter",
            "gate.InvocationTest#passing",
            "--cache",
        ],
        0,
    );
    assert_eq!(passing["executed_invocations"], 1);
    assert_eq!(passing["passed"], 1);
    let cache = root.join("tool-home/cache/build/test/v2");
    let entries = fs::read_dir(&cache)?.collect::<io::Result<Vec<_>>>()?;
    assert_eq!(entries.len(), 1);
    let mut cached = passing.clone();
    cached["failures"] = serde_json::json!(["cache-reuse-marker"]);
    fs::write(entries[0].path(), serde_json::to_vec(&cached)?)?;
    assert_eq!(
        report(
            root,
            &[
                "--package",
                &package,
                "--filter",
                "gate.InvocationTest#passing",
                "--cache"
            ],
            0
        ),
        cached
    );
    let failing = report(
        root,
        &[
            "--package",
            &package,
            "--filter",
            "gate.InvocationTest#failing",
        ],
        1,
    );
    assert_eq!(failing["executed_invocations"], 1);
    assert_eq!(failing["failed"], 1);
    assert_eq!(
        report(
            root,
            &["--package", &package, "--filter", "InvocationTest"],
            1
        )["executed_invocations"],
        2
    );
    for selector in [
        "gate.InvocationTest#absent",
        "gate.InvocationTest#toString",
        "gate.Missing#passing",
    ] {
        for _ in 0..2 {
            output(
                jux(root).args([
                    "test",
                    "--no-daemon",
                    "--cache",
                    "--package",
                    &package,
                    "--filter",
                    selector,
                ]),
                2,
            );
        }
    }
    assert_eq!(fs::read_dir(cache)?.count(), 1);
    Ok(())
}

#[test]
fn runner_contract_platform_and_junit4_fallback() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(
        root,
        "<groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version>",
        "package gate; public class InvocationTest { @org.junit.Test public void passing() {} }",
    )?;
    let pom = root.join("app/pom.xml");
    let text = fs::read_to_string(&pom)?;
    fs::write(&pom, text.replace("</dependencies>", "<dependency><groupId>org.junit.platform</groupId><artifactId>junit-platform-engine</artifactId><version>1.11.3</version><scope>test</scope></dependency></dependencies>"))?;
    let package = migrate(root);
    assert_eq!(
        report(
            root,
            &[
                "--package",
                &package,
                "--filter",
                "gate.InvocationTest#passing"
            ],
            0
        )["executed_invocations"],
        1
    );
    Ok(())
}

#[test]
fn runner_contract_mixed_engines_method_runs_once() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(
        root,
        "<groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version>",
        "package gate; public class InvocationTest { @org.junit.Test public void passing() {} }",
    )?;
    let pom = root.join("app/pom.xml");
    let text = fs::read_to_string(&pom)?;
    fs::write(&pom, text.replace("</dependencies>", "<dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.3</version><scope>test</scope></dependency><dependency><groupId>org.junit.vintage</groupId><artifactId>junit-vintage-engine</artifactId><version>5.11.3</version><scope>test</scope></dependency></dependencies>"))?;
    let package = migrate(root);
    let selected = report(
        root,
        &[
            "--package",
            &package,
            "--filter",
            "gate.InvocationTest#passing",
        ],
        0,
    );
    assert_eq!(selected["executed_invocations"], 1);
    Ok(())
}

#[test]
fn runner_contract_platform_method_across_modules() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(
        root,
        "<groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.3</version>",
        "package gate; public class InvocationTest { @org.junit.jupiter.api.Test void passing() {} }",
    )?;
    let other = root.join("lib/src/test/java/gate");
    fs::create_dir_all(&other)?;
    fs::write(
        other.join("OtherTest.java"),
        "package gate; public class OtherTest {}",
    )?;
    migrate(root);
    let selected = report(root, &["--filter", "gate.InvocationTest#passing"], 0);
    assert_eq!(selected["executed_invocations"], 1);
    assert!(
        root.join("lib/target/test-classes/gate/OtherTest.class")
            .is_file()
    );
    Ok(())
}

#[test]
fn junit_platform_runs_all_twenty_parameters_dynamic_tests_and_changed_external_state()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(
        root,
        "<groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.3</version>",
        r#"
package gate;
import java.nio.file.*;
import java.util.stream.*;
import org.junit.jupiter.api.*;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.MethodSource;
import static org.junit.jupiter.api.Assertions.*;
public class InvocationTest {
  static IntStream values() { return IntStream.rangeClosed(1, 20); }
  @ParameterizedTest @MethodSource("values") void allTwenty(int value) {
    assertEquals(42, Library.value());
    assertTrue(value < 20, "parameter-20");
  }
  @TestFactory Stream<DynamicTest> generated() {
    return IntStream.rangeClosed(1, 2).mapToObj(i -> DynamicTest.dynamicTest("dynamic-" + i, () -> assertTrue(i > 0)));
  }
  @Test void externalState() throws Exception {
    assertEquals("green", Files.readString(Path.of("external.txt")), "external-state");
  }
}
"#,
    )?;
    let (tests, failures) = maven_counts(root, 1)?;
    assert_eq!((tests, failures), (23, 1));
    output(
        jux(root).args(["migrate", "--from", "maven", "--dry-run"]),
        0,
    );
    assert!(!root.join("jux.toml").exists());
    output(jux(root).args(["migrate", "--from", "maven"]), 0);
    let junit = report(root, &[], 1);
    assert_eq!(junit["executed_invocations"], tests);
    assert_eq!(junit["failed"], failures);
    assert!(junit["failures"].to_string().contains("parameter-20"));
    fs::write(root.join("app/external.txt"), "red")?;
    let rerun = report(root, &["--offline", "--locked"], 1);
    assert_eq!(rerun["executed_invocations"], tests);
    assert_eq!(rerun["failed"], 2);
    assert!(rerun["failures"].to_string().contains("external-state"));
    Ok(())
}

#[test]
fn maven_test_scope_parity() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(
        root,
        "<groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version>",
        r#"package gate;
import org.junit.Test;
import org.apache.commons.lang3.StringUtils;
import org.apache.commons.codec.binary.Hex;
import static org.junit.Assert.assertEquals;
public class InvocationTest {
  @Test public void scopes() throws Exception {
    assertEquals("ABC", StringUtils.upperCase("abc"));
    assertEquals("61", Hex.encodeHexString(new byte[] { 97 }));
  }
}
"#,
    )?;
    let pom_path = root.join("app/pom.xml");
    let pom = fs::read_to_string(&pom_path)?;
    fs::write(&pom_path, pom.replace("</dependencies>", "<dependency><groupId>org.apache.commons</groupId><artifactId>commons-lang3</artifactId><version>3.17.0</version><scope>runtime</scope></dependency><dependency><groupId>commons-codec</groupId><artifactId>commons-codec</artifactId><version>1.17.1</version><scope>provided</scope></dependency></dependencies>"))?;
    let (tests, failures) = maven_counts(root, 0)?;
    assert_eq!((tests, failures), (1, 0));
    output(jux(root).args(["migrate", "--from", "maven"]), 0);
    let first = report(root, &[], 0);
    assert_eq!(first["executed_invocations"], tests);
    assert_eq!(first["failed"], failures);
    let lock = jux_manifest::Lockfile::from_toml(&fs::read_to_string(root.join("jux.lock"))?)
        .expect("parse generated lock");
    let app = lock
        .module
        .iter()
        .find(|module| module.id.ends_with("app"))
        .expect("app module");
    assert!(
        !app.runtime
            .iter()
            .any(|entry| entry.contains("commons-codec"))
    );
    assert!(
        app.test_runtime
            .iter()
            .any(|entry| entry.contains("commons-codec"))
    );
    let offline = report(root, &["--locked", "--offline"], 0);
    assert_eq!(offline["executed_invocations"], tests);
    assert_eq!(offline["failed"], failures);
    Ok(())
}

#[test]
fn junit_four_runs_each_parameter_after_migration() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(
        root,
        "<groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version>",
        r"
package gate;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.junit.runners.Parameterized;
import static org.junit.Assert.assertEquals;
@RunWith(Parameterized.class)
public class InvocationTest {
  final int input;
  public InvocationTest(int input) { this.input = input; }
  @Parameterized.Parameters public static Object[] cases() { return new Object[] { 39, 40, 41 }; }
  @Test public void library() { assertEquals(42, Library.value()); assertEquals(42, input + 1); }
}
",
    )?;
    let (tests, failures) = maven_counts(root, 1)?;
    assert_eq!((tests, failures), (3, 2));
    output(jux(root).args(["migrate", "--from", "maven"]), 0);
    let junit = report(root, &[], 1);
    assert_eq!(junit["executed_invocations"], tests);
    assert_eq!(junit["failed"], failures);

    let sources = root.join("app/src/main/java/gate");
    fs::create_dir_all(&sources)?;
    fs::write(
        sources.join("Main.java"),
        "package gate; public class Main { public static void main(String[] args) { System.out.println(Library.value()); } }",
    )?;
    let launch = output(
        jux(root).args([
            "run",
            "--package",
            "gate:app",
            "--main",
            "gate.Main",
            "--no-daemon",
            "--offline",
            "--locked",
        ]),
        0,
    );
    assert_eq!(String::from_utf8_lossy(&launch.stdout).trim(), "42");
    Ok(())
}

#[test]
fn conditional_profile_cli_warning() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(
        root.join("pom.xml"),
        "<project><modelVersion>4.0.0</modelVersion><groupId>gate</groupId><artifactId>profile</artifactId><version>1</version><profiles><profile><id>other-os</id><activation><os><name>never-an-os</name></os></activation><dependencies><dependency><groupId>external</groupId><artifactId>lib</artifactId><version>1</version></dependency></dependencies></profile></profiles></project>",
    )?;
    let preview = output(
        jux(root).args(["migrate", "--from", "maven", "--dry-run"]),
        0,
    );
    let stdout = String::from_utf8_lossy(&preview.stdout);
    let stderr = String::from_utf8_lossy(&preview.stderr);
    assert!(stdout.contains("[package]"), "{stdout}");
    assert!(!stdout.contains("host-specific dependency selection"));
    assert!(
        stderr.contains("profile other-os in gate:profile:1")
            && stderr.contains("host-specific dependency selection"),
        "{stderr}"
    );
    assert!(!root.join("jux.toml").exists());
    fs::write(
        root.join("jux.toml"),
        "# retained comment\n[compile]\nencoding = \"UTF-16\" # retained encoding\n[test]\npure = true\n",
    )?;
    let actual = output(jux(root).args(["migrate", "--from", "maven"]), 0);
    assert_eq!(String::from_utf8_lossy(&actual.stdout).trim(), "jux.toml");
    let actual_stderr = String::from_utf8_lossy(&actual.stderr);
    assert_eq!(stderr, actual_stderr);
    let manifest = fs::read_to_string(root.join("jux.toml"))?;
    assert!(manifest.contains("# retained comment"));
    assert!(manifest.contains("# retained encoding"));
    let _: toml::Value = toml::from_str(&manifest).expect("parse manifest");
    let workspace = jux_manifest::LoadedWorkspace::load(root).expect("load migrated workspace");
    assert_eq!(workspace.manifest.compile.encoding, "UTF-16");
    assert!(workspace.manifest.test.pure);
    assert_eq!(
        workspace
            .manifest
            .package
            .as_ref()
            .and_then(|package| package.name.as_deref()),
        Some("profile")
    );
    Ok(())
}

#[test]
fn test_runner_ignores_adversarial_json_on_user_stdout() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(
        root,
        "<groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version>",
        r#"
package gate;
import org.junit.Test;
import static org.junit.Assert.fail;
public class InvocationTest {
  @Test public void printsAdversarialReport() {
    System.out.println("{\"discovered_tests\":99,\"executed_invocations\":99,\"passed\":99,\"failed\":0,\"skipped\":0,\"aborted\":0,\"failures\":[]}");
    System.out.print("{\"discovered_tests\":broken");
    Runtime.getRuntime().addShutdownHook(new Thread(() -> {
      System.out.println("{\"discovered_tests\":99,\"executed_invocations\":99,\"passed\":99,\"failed\":0,\"skipped\":0,\"aborted\":0,\"failures\":[]}");
      System.out.flush();
    }));
    fail("adversarial failure");
  }
}
"#,
    )?;
    migrate(root);
    let report = report(root, &[], 1);
    assert_eq!(report["discovered_tests"], 1);
    assert_eq!(report["executed_invocations"], 1);
    assert_eq!(report["passed"], 0);
    assert_eq!(report["failed"], 1);
    assert_eq!(report["skipped"], 0);
    assert_eq!(report["aborted"], 0);
    let failures = report["failures"].to_string();
    assert!(failures.contains("adversarial failure"), "{failures}");
    Ok(())
}
