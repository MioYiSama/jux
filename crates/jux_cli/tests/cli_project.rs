//! End-to-end metadata / explain contracts through the shipped binary.

use std::{
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::{Value, json};
use zip::{ZipWriter, write::SimpleFileOptions};

const JUX: &str = env!("CARGO_BIN_EXE_jux");

fn output(command: &mut Command, code: i32) -> Output {
    let output = command.output().expect("spawn command");
    assert_eq!(
        output.status.code(),
        Some(code),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn json_output(command: &mut Command, code: i32) -> Value {
    serde_json::from_slice(&output(command, code).stdout).expect("structured stdout")
}

#[test]
fn metadata_is_offline_versioned_and_round_trips_atomically() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let jdk = root.join("no-bin-jdk");
    fs::create_dir(&jdk).expect("unexecutable JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("release metadata");
    fs::write(root.join("pom.xml"), r"<project><artifactId>probe</artifactId><dependencies><dependency><groupId>x</groupId><artifactId>y</artifactId><version>1</version></dependency></dependencies></project>").expect("write POM");
    let model = json_output(
        Command::new(JUX)
            .current_dir(root)
            .env("PATH", &jdk)
            .args(["metadata", "--format-version", "0", "--jdk"])
            .arg(&jdk),
        0,
    );
    assert_eq!(model["schema_version"], 0);
    assert_eq!(model["completeness"]["status"], "partial");
    assert_eq!(
        model["completeness"]["gaps"][0]["kind"],
        "external_dependencies"
    );
    let path = root.join("jux-project.json");
    let _ = output(
        Command::new(JUX)
            .current_dir(root)
            .args(["metadata", "--jdk"])
            .arg(&jdk)
            .args(["--output", "jux-project.json"]),
        0,
    );
    assert_eq!(
        json_output(
            Command::new(JUX)
                .current_dir(root)
                .args(["metadata", "--project"])
                .arg(&path),
            0
        ),
        model
    );
    let error = output(
        Command::new(JUX).args(["metadata", "--format-version", "1"]),
        2,
    );
    assert!(String::from_utf8_lossy(&error.stderr).contains("unsupported format version 1"));
    fs::write(&path, r#"{"schema_version":1}"#).expect("wrong protocol version");
    let error = output(
        Command::new(JUX).args(["metadata", "--project"]).arg(&path),
        2,
    );
    assert!(String::from_utf8_lossy(&error.stderr).contains("unsupported schema_version 1"));
}

#[test]
fn explain_reports_mr_layers_shadowing_and_exit_codes() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let javac = java_tool("javac");
    let jar = root.join("versions.jar");
    let out = root.join("classes");
    let mut archive = ZipWriter::new(fs::File::create(&jar).expect("jar fixture"));
    let options = SimpleFileOptions::default();
    archive
        .start_file("META-INF/MANIFEST.MF", options)
        .expect("manifest entry");
    archive
        .write_all(b"Manifest-Version: 1.0\r\nMulti-Release: true\r\n\r\n")
        .expect("manifest content");
    let source = root.join("X.java");
    for (release, entry) in [
        (8, "probe/X.class"),
        (17, "META-INF/versions/17/probe/X.class"),
    ] {
        fs::write(
            &source,
            format!(
                "package probe; public class X {{ public static final int VALUE = {release}; }}"
            ),
        )
        .expect("Java fixture");
        let _ = output(
            Command::new(&javac)
                .args(["--release", &release.to_string(), "-d"])
                .arg(&out)
                .arg(&source),
            0,
        );
        archive.start_file(entry, options).expect("class entry");
        archive
            .write_all(&fs::read(out.join("probe/X.class")).expect("classfile"))
            .expect("add class");
    }
    archive.finish().expect("finish JAR");
    let cp = env::join_paths([&jar, &out]).expect("classpath");
    for release in [8, 17] {
        let response = json_output(
            Command::new(JUX)
                .current_dir(root)
                .args(["explain", "probe.X#VALUE", "--classpath"])
                .arg(&cp)
                .args(["--release", &release.to_string(), "--format", "json"]),
            0,
        );
        let selected = if release == 8 { Value::Null } else { json!(17) };
        assert_eq!(response["winner"]["origin"]["version"], selected);
        assert_eq!(
            response["winner"]["members"][0]["constant_value"]["value"],
            release
        );
        assert_eq!(response["shadowed"][0]["origin"]["slot"], 1);
    }
    let response = json_output(
        Command::new(JUX)
            .current_dir(root)
            .args(["explain", "probe.X#missing", "--classpath"])
            .arg(&cp)
            .args(["--release", "17", "--format", "json"]),
        1,
    );
    assert_eq!(response["invisibility"]["kind"], "not_found");
    assert_eq!(response["winner"]["origin"]["version"], 17);
    let error = output(
        Command::new(JUX)
            .current_dir(root)
            .args(["explain", "probe.X#", "--release", "17"]),
        2,
    );
    assert!(String::from_utf8_lossy(&error.stderr).contains("invalid class or member query"));
}

fn java_tool(name: &str) -> PathBuf {
    let name = format!("{name}{}", env::consts::EXE_SUFFIX);
    env::var_os("JAVA_HOME").map_or_else(
        || PathBuf::from(&name),
        |home| Path::new(&home).join("bin").join(&name),
    )
}
