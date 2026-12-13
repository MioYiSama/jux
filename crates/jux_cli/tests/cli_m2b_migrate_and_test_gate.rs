//! Compare actual invocation counts with Maven Surefire, including parameterized tests.

use std::env;
use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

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

fn maven_counts(root: &Path) -> io::Result<(usize, usize)> {
    let path = root.join("app/target/surefire-reports/TEST-gate.InvocationTest.xml");
    let text = fs::read_to_string(path)?;
    Ok((
        text.matches("<testcase ").count(),
        text.matches("<failure ").count(),
    ))
}

fn maven(root: &Path) -> Command {
    let mut command = Command::new(if cfg!(windows) { "mvn.cmd" } else { "mvn" });
    command.current_dir(root).args(["-B", "-ntp", "test"]);
    command
}

fn jux(root: &Path) -> Command {
    let mut command = Command::new(JUX);
    command
        .current_dir(root)
        .env("JUX_HOME", root.join("tool-home"))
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
    output(&mut maven(root), 1);
    let (tests, failures) = maven_counts(root)?;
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
    output(&mut maven(root), 0);
    let (tests, failures) = maven_counts(root)?;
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
    output(&mut maven(root), 1);
    let (tests, failures) = maven_counts(root)?;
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
