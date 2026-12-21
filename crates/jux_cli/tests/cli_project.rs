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
fn missing_selected_jdk_never_falls_back() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let jdk = root.join("host-jdk");
    fs::create_dir(&jdk).expect("host JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("release metadata");
    fs::write(
        root.join("pom.xml"),
        "<project><artifactId>probe</artifactId></project>",
    )
    .expect("POM fixture");
    let home = root.join("jux-home");
    fs::create_dir(&home).expect("isolated Jux home");
    let command = || {
        let mut command = Command::new(JUX);
        command
            .current_dir(root)
            .env("JUX_HOME", &home)
            .env("JAVA_HOME", &jdk)
            .env("PATH", &jdk)
            .env_remove("JUX_JDK")
            .env_remove("JUX_CACHE")
            .env_remove("JUX_CACHE_DIR")
            .env_remove("JUX_JDK_INDEX_URL");
        command
    };
    for (file, contents) in [
        ("jux.toml", "[toolchain]\njdk = \"17\"\n"),
        ("jux.toml", "[workspace.toolchain]\njava = \"17\"\n"),
        (".java-version", "17\n"),
        (".sdkmanrc", "java=17\n"),
        ("jux-home/config.toml", "default_jdk = \"17\"\n"),
    ] {
        fs::write(root.join(file), contents).expect("pin fixture");
        let result = output(command().args(["metadata", "--output", "model.json"]), 2);
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("17"),
            "{file}"
        );
        assert!(!root.join("model.json").exists(), "{file}");
        fs::remove_file(root.join(file)).expect("remove pin");
    }
    let result = output(
        command()
            .env("JUX_JDK", "17")
            .args(["metadata", "--output", "model.json"]),
        2,
    );
    assert!(String::from_utf8_lossy(&result.stderr).contains("17"));
    assert!(!root.join("model.json").exists());

    let model = json_output(command().arg("metadata"), 0);
    assert_eq!(model["jdks"]["default"]["feature"], 21);
    let model = json_output(command().env_remove("JAVA_HOME").arg("metadata"), 0);
    assert!(
        model["completeness"]["gaps"]
            .as_array()
            .expect("gaps")
            .iter()
            .any(|gap| gap["kind"] == "missing_jdk")
    );
    let model = json_output(
        command()
            .env("JUX_JDK", "17")
            .args(["metadata", "--jdk"])
            .arg(&jdk),
        0,
    );
    assert_eq!(model["jdks"]["default"]["feature"], 21);

    install_fixture(root, &home);
    let model = json_output(command().env("JUX_JDK", "17").arg("metadata"), 0);
    assert_eq!(model["jdks"]["default"]["feature"], 17);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let wrapper = root.join("mvnw");
        fs::write(&wrapper, "#!/bin/sh\n: > build-started\n").expect("build wrapper");
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))
            .expect("executable wrapper");
        let result = output(
            command()
                .env("JUX_JDK", "18")
                .args(["metadata", "--sync", "--output", "model.json"]),
            2,
        );
        assert!(String::from_utf8_lossy(&result.stderr).contains("18"));
        assert!(!root.join("build-started").exists());
        assert!(!root.join("model.json").exists());
    }
}

fn install_fixture(root: &Path, home: &Path) {
    let installed = root.join("installed-jdk");
    fs::create_dir_all(installed.join("bin")).expect("installed JDK bin");
    fs::write(
        installed
            .join("bin")
            .join(format!("java{}", env::consts::EXE_SUFFIX)),
        "",
    )
    .expect("installed java");
    fs::write(installed.join("release"), "JAVA_VERSION=\"17\"\n").expect("installed release");
    let metadata = home.join("jdks/test-jdk");
    fs::create_dir_all(&metadata).expect("installation record");
    fs::write(
        metadata.join(".jux-jdk-meta.json"),
        serde_json::to_vec(&json!({
            "id": "test-jdk", "vendor": "temurin", "version": "17", "channel": "ga",
            "home": installed, "adopted": true
        }))
        .expect("installation JSON"),
    )
    .expect("installation metadata");
}

#[test]
fn metadata_is_offline_versioned_and_round_trips_atomically() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let jdk = root.join("no-bin-jdk");
    fs::create_dir(&jdk).expect("unexecutable JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("release metadata");
    fs::write(root.join("pom.xml"), r"<project><artifactId>probe</artifactId><dependencies><dependency><groupId>x</groupId><artifactId>y</artifactId><version>1</version></dependency></dependencies></project>").expect("write POM");
    let v1 = json_output(
        Command::new(JUX)
            .current_dir(root)
            .env("PATH", &jdk)
            .args(["metadata", "--jdk"])
            .arg(&jdk),
        0,
    );
    assert_eq!(v1["schema_version"], 1);
    assert_eq!(v1["completeness"]["status"], "partial");
    assert_eq!(
        v1["completeness"]["gaps"][0]["kind"],
        "external_dependencies"
    );
    let v0 = json_output(
        Command::new(JUX)
            .current_dir(root)
            .env("PATH", &jdk)
            .args(["metadata", "--format-version", "0", "--jdk"])
            .arg(&jdk),
        0,
    );
    assert_eq!(v0["schema_version"], 0);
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
        v1
    );
    let _ = output(
        Command::new(JUX)
            .current_dir(root)
            .args(["metadata", "--format-version", "0", "--jdk"])
            .arg(&jdk)
            .args(["--output", "jux-project-v0.json"]),
        0,
    );
    assert_eq!(
        json_output(
            Command::new(JUX)
                .current_dir(root)
                .args(["metadata", "--format-version", "0", "--project"])
                .arg(root.join("jux-project-v0.json")),
            0
        ),
        v0
    );
    let error = output(
        Command::new(JUX).args(["metadata", "--format-version", "2"]),
        2,
    );
    let stderr = String::from_utf8_lossy(&error.stderr);
    assert!(stderr.contains("unsupported format version 2"), "{stderr}");
    assert!(stderr.contains('0') && stderr.contains('1'), "{stderr}");
    fs::write(&path, r#"{"schema_version":2}"#).expect("wrong protocol version");
    let error = output(
        Command::new(JUX).args(["metadata", "--project"]).arg(&path),
        2,
    );
    assert!(String::from_utf8_lossy(&error.stderr).contains("unsupported schema_version 2"));
}

#[test]
fn source_target_cannot_exceed_host() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let home = env::var_os("JAVA_HOME").expect("JDK 21 JAVA_HOME");
    let source = work.path().join("Probe.java");
    fs::write(&source, "class Probe {}\n").expect("write Java probe");
    let host = host_jdk_feature();
    let higher = (host + 1).to_string();
    for (source_level, target_level) in
        [(higher.as_str(), higher.as_str()), ("17", higher.as_str())]
    {
        let javac = Command::new(java_tool("javac"))
            .args(["-source", source_level, "-target", target_level, "-d"])
            .arg(work.path())
            .arg(&source)
            .output()
            .expect("run JDK 21 javac");
        assert!(
            !javac.status.success(),
            "javac accepted {source_level}/{target_level}"
        );
        let error = output(
            Command::new(JUX)
                .current_dir(work.path())
                .args(["explain", "java.lang.String", "--jdk"])
                .arg(&home)
                .args(["--source", source_level, "--target", target_level]),
            2,
        );
        let stderr = String::from_utf8_lossy(&error.stderr);
        assert!(
            stderr.contains(&host.to_string()) && stderr.contains(&higher),
            "{stderr}"
        );
    }
    for args in [
        &["--source", "21", "--target", "21"][..],
        &["--source", "8", "--target", "8"],
        &["--release", "8"],
    ] {
        let _ = output(
            Command::new(JUX)
                .current_dir(work.path())
                .args(["explain", "java.lang.String", "--jdk"])
                .arg(&home)
                .args(args),
            0,
        );
    }
}

fn multi_release_fixture(root: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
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
                "package probe; public final class X {{ public static final int VALUE = {release}; public static void run() {{}} }}"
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
    (jar, out)
}

#[test]
fn explain_reports_mr_layers_shadowing_and_exit_codes() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let (jar, out) = multi_release_fixture(root);
    let cp = env::join_paths([&jar, &out]).expect("classpath");
    let tty = output(
        Command::new(JUX)
            .current_dir(root)
            .args(["explain", "probe.X#run", "--classpath"])
            .arg(&cp)
            .args(["--release", "17", "--color", "never"]),
        0,
    );
    let tty = String::from_utf8_lossy(&tty.stdout);
    assert!(
        tty.contains("classpath[0] versions.jar") && tty.contains("classpath[1] classes"),
        "{tty}"
    );
    assert!(
        tty.contains("public final (flags 0x0031)") && tty.contains("public static (flags 0x0009)"),
        "{tty}"
    );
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
    fs::copy(out.join("probe/X.class"), out.join("probe/Wrong.class")).expect("misnamed class");
    let error = output(
        Command::new(JUX)
            .current_dir(root)
            .args(["explain", "probe.Wrong#VALUE", "--classpath"])
            .arg(&out)
            .args(["--release", "17", "--format", "json"]),
        2,
    );
    let message = String::from_utf8_lossy(&error.stderr);
    assert!(
        message.contains("probe/Wrong")
            && message.contains("probe/X")
            && message.contains("classes"),
        "{message}"
    );
    let error = output(
        Command::new(JUX)
            .current_dir(root)
            .args(["explain", "probe.X#", "--release", "17"]),
        2,
    );
    assert!(String::from_utf8_lossy(&error.stderr).contains("invalid class or member query"));
}

#[test]
fn explain_preserves_java_string_units_in_json() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let source = root.join("Strings.java");
    fs::write(&source, r#"public class Strings { public static final String HIGH = "\uD800"; public static final String LOW = "\uDC00"; public static final String REPLACEMENT = "\uFFFD"; public static final String PAIR = "\uD83D\uDE00"; public static final String TEXT = "hello"; }"#).expect("Java fixture");
    let _ = output(
        Command::new(java_tool("javac"))
            .args(["--release", "8", "-d"])
            .arg(root)
            .arg(source),
        0,
    );
    for (field, expected) in [
        ("HIGH", json!({"kind":"string_utf16", "value":[55296]})),
        ("LOW", json!({"kind":"string_utf16", "value":[56320]})),
        ("REPLACEMENT", json!({"kind":"string", "value":"�"})),
        ("PAIR", json!({"kind":"string", "value":"😀"})),
        ("TEXT", json!({"kind":"string", "value":"hello"})),
    ] {
        let response = json_output(
            Command::new(JUX)
                .current_dir(root)
                .args(["explain", &format!("Strings#{field}"), "--classpath"])
                .arg(root)
                .args(["--release", "8", "--format", "json"]),
            0,
        );
        assert_eq!(response["winner"]["members"][0]["constant_value"], expected);
    }
}

#[test]
fn explain_module_candidates_are_not_claimed_visible() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let classes = root.join("classes");
    fs::create_dir(&classes).expect("classes");
    fs::write(
        root.join("Secret.java"),
        "package hidden; public class Secret {}",
    )
    .expect("source");
    output(
        Command::new(java_tool("javac"))
            .arg("-d")
            .arg(&classes)
            .arg(root.join("Secret.java")),
        0,
    );
    let mut model = jux_project::discover::detached(root, None).expect("model");
    // Legacy v0 models may carry dangling module-path candidates; v1 validates them.
    model.schema_version = jux_project::model::SCHEMA_VERSION_V0;
    model.modules[0].ordered_modulepath = serde_json::from_value(json!([
        {"kind":"module_output","module_id":"hidden","classes_dir":"classes","scope":"compile"},
        {"kind":"module_output","module_id":"hidden","classes_dir":"classes","scope":"compile"}
    ]))
    .expect("module path");
    let project = root.join("project.json");
    fs::write(&project, serde_json::to_vec(&model).expect("model JSON")).expect("write model");
    let response = json_output(
        Command::new(JUX)
            .current_dir(root)
            .args(["explain", "hidden.Secret", "--project"])
            .arg(&project)
            .args(["--format", "json"]),
        0,
    );
    assert_eq!(response["winner"]["origin"]["role"], "modulepath");
    assert_eq!(response["completeness"]["status"], "partial");
    assert!(
        response["completeness"]["gaps"]
            .as_array()
            .expect("gaps")
            .iter()
            .any(|gap| gap["detail"]
                .as_str()
                .is_some_and(|s| s.contains("module path") && s.contains("exports")))
    );
    let tty = output(
        Command::new(JUX)
            .current_dir(root)
            .args(["explain", "hidden.Secret", "--project"])
            .arg(&project)
            .args(["--color", "never"]),
        0,
    );
    let tty = String::from_utf8(tty.stdout).expect("TTY UTF-8");
    assert!(tty.contains("Physical candidate only; module visibility is not verified"));
    assert!(tty.contains("physical candidate only; module visibility is not verified"));
    assert!(tty.contains("Partial project model"));
    let missing = json_output(
        Command::new(JUX)
            .current_dir(root)
            .args(["explain", "hidden.Missing", "--project"])
            .arg(&project)
            .args(["--format", "json"]),
        1,
    );
    assert_eq!(missing["completeness"]["status"], "partial");
}

#[test]
fn explain_uses_built_selected_module_output_and_detached_classpath_stays_empty() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let project = root.join("demo");
    fs::create_dir(&project).expect("project directory");
    let home = root.join("home");
    let command = || project_command(&project, &home, root);
    output(
        command().args(["init", "--group", "com.example", "--name", "demo"]),
        0,
    );
    let unbuilt = json_output(
        command().args(["explain", "com.example.App", "--format", "json"]),
        1,
    );
    assert!(unbuilt["winner"].is_null(), "{unbuilt}");
    assert_eq!(unbuilt["invisibility"]["kind"], "not_found");

    output(command().args(["build", "--no-daemon"]), 0);
    let output_dir = project.join("target/classes");
    let class = json_output(
        command().args(["explain", "com.example.App", "--format", "json"]),
        0,
    );
    assert_module_origin(
        &class["winner"]["origin"],
        "com.example:demo",
        &output_dir,
        0,
    );
    let member = json_output(
        command().args(["explain", "com.example.App#main", "--format", "json"]),
        0,
    );
    assert_module_origin(
        &member["winner"]["origin"],
        "com.example:demo",
        &output_dir,
        0,
    );
    assert!(
        member["winner"]["members"]
            .as_array()
            .expect("members")
            .iter()
            .any(|entry| entry["name"] == "main"),
        "{member}"
    );

    let empty = root.join("empty-classpath");
    fs::create_dir(&empty).expect("empty classpath directory");
    let detached = json_output(
        command()
            .args(["explain", "com.example.App", "--classpath"])
            .arg(&empty)
            .args(["--format", "json"]),
        1,
    );
    assert!(detached["winner"].is_null(), "{detached}");
    assert_eq!(detached["invisibility"]["kind"], "not_found");
}

#[test]
fn explain_orders_selected_module_output_before_same_name_dependency() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let app = root.join("app");
    let lib = root.join("lib");
    for (module, manifest) in [
        (
            &app,
            "[package]\ngroup='g'\nname='app'\n[dependencies]\n'g:lib'={path='../lib'}\n",
        ),
        (&lib, "[package]\ngroup='g'\nname='lib'\n"),
    ] {
        fs::create_dir_all(module.join("src/main/java/com/example")).expect("module sources");
        fs::write(module.join("jux.toml"), manifest).expect("module manifest");
    }
    fs::write(
        root.join("jux.toml"),
        "[workspace]\nmembers = ['app', 'lib']\n",
    )
    .expect("workspace manifest");
    fs::write(
        app.join("src/main/java/com/example/App.java"),
        "package com.example; public class App { public static void main(String[] args) {} }\n",
    )
    .expect("app source");
    fs::write(
        lib.join("src/main/java/com/example/App.java"),
        "package com.example; public class App { public static final int VALUE = 7; }\n",
    )
    .expect("lib source");

    let home = root.join("home");
    let command = || project_command(&app, &home, root);
    output(command().args(["build", "--no-daemon"]), 0);

    let selected = json_output(
        command().args(["explain", "com.example.App", "--format", "json"]),
        0,
    );
    assert_module_origin(
        &selected["winner"]["origin"],
        "g:app",
        &app.join("target/classes"),
        0,
    );
    let shadowed = selected["shadowed"].as_array().expect("shadowed");
    assert_eq!(shadowed.len(), 1, "{selected}");
    assert_module_origin(
        &shadowed[0]["origin"],
        "g:lib",
        &lib.join("target/classes"),
        1,
    );

    let lib_only = json_output(
        command().args([
            "explain",
            "com.example.App",
            "--module",
            "g:lib",
            "--format",
            "json",
        ]),
        0,
    );
    assert_module_origin(
        &lib_only["winner"]["origin"],
        "g:lib",
        &lib.join("target/classes"),
        0,
    );
    assert_eq!(
        lib_only["shadowed"].as_array().expect("shadowed").len(),
        0,
        "{lib_only}"
    );
}

#[test]
fn explain_labels_ct_sym_stubs_only_for_historical_platform_classes() {
    let work = tempfile::tempdir().expect("temporary workspace");
    let root = work.path();
    let jdk =
        PathBuf::from(env::var_os("JAVA_HOME").expect("JAVA_HOME required for JDK platform tests"));
    let host = host_jdk_feature();
    let home = root.join("home");
    let command = |query: &str| {
        let mut command = project_command(root, &home, root);
        command
            .args(["explain", query, "--jdk"])
            .arg(&jdk)
            .args(["--color", "never"]);
        command
    };

    if host > 17 {
        let historical = output(command("java.sql.Connection").args(["--release", "17"]), 0);
        let stdout = String::from_utf8(historical.stdout).expect("UTF-8 explain output");
        assert!(stdout.contains("--release 17 (ct.sym)"), "{stdout}");
        let stub_major = host + 44;
        assert!(
            stdout.contains(&format!("host JDK ct.sym stub classfile {stub_major}.0")),
            "{stdout}"
        );
    }

    let host_arg = host.to_string();
    let current = output(
        command("java.sql.Connection").args(["--release", host_arg.as_str()]),
        0,
    );
    let stdout = String::from_utf8(current.stdout).expect("UTF-8 host platform output");
    assert!(stdout.contains("(host jimage)"), "{stdout}");
    assert!(stdout.contains("java/sql/Connection"), "{stdout}");
    assert!(!stdout.contains("stub classfile"), "{stdout}");

    let source = root.join("Ordinary.java");
    fs::write(&source, "package probe; public class Ordinary {}\n").expect("Java fixture");
    let classes = root.join("classes");
    output(
        Command::new(java_tool("javac"))
            .args(["--release", "17", "-d"])
            .arg(&classes)
            .arg(&source),
        0,
    );
    let ordinary = output(
        command("probe.Ordinary")
            .arg("--classpath")
            .arg(&classes)
            .args(["--release", "17"]),
        0,
    );
    let stdout = String::from_utf8(ordinary.stdout).expect("UTF-8 ordinary class output");
    assert!(stdout.contains("probe/Ordinary — classfile "), "{stdout}");
    assert!(!stdout.contains("stub classfile"), "{stdout}");
}

fn project_command(cwd: &Path, home: &Path, root: &Path) -> Command {
    let mut command = Command::new(JUX);
    command
        .current_dir(cwd)
        .env("JUX_HOME", home)
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env("JUX_JAVACD_IDLE_SECONDS", "2")
        .env_remove("JUX_CONFIG_HOME")
        .env_remove("JUX_CACHE")
        .env_remove("JUX_CACHE_DIR")
        .env_remove("JUX_JDK")
        .env_remove("CLASSPATH");
    command
}

fn assert_module_origin(origin: &Value, module: &str, directory: &Path, slot: u64) {
    assert_eq!(origin["kind"], "module_output", "{origin}");
    assert_eq!(origin["role"], "classpath", "{origin}");
    assert_eq!(origin["module"], module, "{origin}");
    assert_eq!(origin["slot"], slot, "{origin}");
    let actual = PathBuf::from(origin["directory"].as_str().expect("origin directory"));
    let expected = jux_project::workspace_layout::normalize_path(directory)
        .expect("normalize expected output directory");
    assert_eq!(actual, expected, "{origin}");
}

fn host_jdk_feature() -> u16 {
    let home = env::var_os("JAVA_HOME").expect("JAVA_HOME required for JDK platform tests");
    let release = fs::read_to_string(Path::new(&home).join("release")).expect("JDK release file");
    let version = release
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION="))
        .map(|value| value.trim().trim_matches('"'))
        .expect("JAVA_VERSION in JDK release file");
    let normalized = version.strip_prefix("1.").unwrap_or(version);
    normalized
        .split(['.', '_', '-', '+'])
        .next()
        .and_then(|major| major.parse().ok())
        .expect("numeric JDK feature version")
}

fn java_tool(name: &str) -> PathBuf {
    let name = format!("{name}{}", env::consts::EXE_SUFFIX);
    env::var_os("JAVA_HOME").map_or_else(
        || PathBuf::from(&name),
        |home| Path::new(&home).join("bin").join(&name),
    )
}
