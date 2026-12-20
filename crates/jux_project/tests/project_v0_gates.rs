//! Compare heterogeneous project-v0 slots with a real Java compilation.

use std::{
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use jux_base::{PlatformApiError, ReleaseTarget};
use jux_classfile::cache::PhysicalArchiveCache;
use jux_project::{
    discover,
    explain::{ConstantValue, ExplainError, ExplainOptions, Origin, explain_symbol},
    model::ProjectModel,
};
use serde_json::json;
use zip::{ZipWriter, write::SimpleFileOptions};

fn tool(name: &str) -> PathBuf {
    let name = format!("{name}{}", env::consts::EXE_SUFFIX);
    env::var_os("JAVA_HOME").map_or_else(
        || PathBuf::from(&name),
        |home| Path::new(&home).join("bin").join(&name),
    )
}

fn run(command: &mut Command) -> Output {
    let output = command.output().expect("run Java tool");
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn compile_class(root: &Path, output: &Path, name: &str, value: i32) {
    let src = root.join(format!("{name}.java"));
    fs::write(
        &src,
        format!(
            "package probe; public class {name} {{ public static final int VALUE = {value}; }}"
        ),
    )
    .expect("write probe");
    fs::create_dir_all(output).expect("create class output");
    run(Command::new(tool("javac"))
        .args(["--release", "8", "-d"])
        .arg(output)
        .arg(src));
}

fn jar(path: &Path, classes: &Path, names: &[&str]) {
    let mut zip = ZipWriter::new(fs::File::create(path).expect("create JAR"));
    for name in names {
        let entry = format!("probe/{name}.class");
        zip.start_file(&entry, SimpleFileOptions::default())
            .expect("class entry");
        zip.write_all(&fs::read(classes.join(entry)).expect("classfile"))
            .expect("write class");
    }
    zip.finish().expect("central directory");
}

fn create_unexported_module(root: &Path) {
    let classes = root.join("classes");
    fs::create_dir(&classes).expect("create output");
    fs::write(root.join("module-info.java"), "module hidden.module { }")
        .expect("module descriptor");
    fs::write(
        root.join("Secret.java"),
        "package hidden; public class Secret {} ",
    )
    .expect("class source");
    run(Command::new(tool("javac"))
        .arg("-d")
        .arg(&classes)
        .arg(root.join("module-info.java"))
        .arg(root.join("Secret.java")));
    let archive = root.join("hidden.jar");
    run(Command::new(tool("jar"))
        .arg("--create")
        .arg("--file")
        .arg(&archive)
        .arg("-C")
        .arg(&classes)
        .arg("."));
    fs::write(root.join("Use.java"), "class Use { hidden.Secret value; }").expect("consumer");
    let denied = Command::new(tool("javac"))
        .args(["-XDrawDiagnostics", "--module-path"])
        .arg(&archive)
        .args(["--add-modules", "hidden.module"])
        .arg(root.join("Use.java"))
        .output()
        .expect("run javac");
    assert!(
        !denied.status.success(),
        "non-exported package must be rejected"
    );
    let diagnostic = String::from_utf8_lossy(&denied.stderr);
    assert!(
        diagnostic.contains("compiler.err.package.not.visible")
            && diagnostic.contains("hidden")
            && diagnostic.contains("hidden.module"),
        "unexpected diagnostic: {diagnostic}"
    );
    run(Command::new(tool("javac"))
        .args(["--module-path"])
        .arg(&archive)
        .args([
            "--add-modules",
            "hidden.module",
            "--add-exports",
            "hidden.module/hidden=ALL-UNNAMED",
            "-d",
        ])
        .arg(root)
        .arg(root.join("Use.java")));
}

#[test]
fn application_modules_report_visibility_gap() {
    let temp = tempfile::tempdir().expect("temporary project");
    let root = temp.path();
    create_unexported_module(root);
    let mut model = discover::detached(root, None).expect("detached view");
    let entry = json!({"kind":"external_jar","jar":"hidden.jar","logical_filename":"hidden.jar","scope":"compile"});
    model.modules[0].ordered_modulepath =
        serde_json::from_value(json!([entry.clone(), entry.clone()])).expect("module path");
    model.completeness.add_gap(jux_project::model::ModelGap {
        kind: jux_project::model::ModelGapKind::DynamicSources,
        module_id: None,
        source: None,
        detail: "existing gap".into(),
    });
    let original = model.completeness.clone();
    let cache = PhysicalArchiveCache::new();
    let options = ExplainOptions::default();
    let result = explain_symbol(&model, "hidden.Secret", &options, &cache).expect("explain class");
    assert!(matches!(
        result.winner.as_ref().map(|c| &c.origin),
        Some(Origin::ExternalJar {
            role: jux_project::explain::SearchRole::Modulepath,
            slot: 0,
            ..
        })
    ));
    assert_eq!(result.shadowed.len(), 1);
    assert!(result.invisibility.is_none());
    let serialized = serde_json::to_value(&result).expect("serialize");
    assert_eq!(serialized["completeness"]["status"], "partial");
    let gaps = serialized["completeness"]["gaps"].as_array().expect("gaps");
    assert_eq!(gaps.len(), original.gaps.len() + 1);
    assert_eq!(
        gaps.last().expect("gap")["kind"],
        "unresolved_build_configuration"
    );
    let detail = gaps.last().expect("gap")["detail"]
        .as_str()
        .expect("detail");
    assert!(
        detail.contains("module path")
            && detail.contains("resolution")
            && detail.contains("readability")
            && detail.contains("exports")
    );
    assert_eq!(model.completeness, original);
    let repeated = explain_symbol(&model, "hidden.Secret", &options, &cache).expect("repeat");
    assert_eq!(repeated.completeness, result.completeness);
    let missing = explain_symbol(&model, "hidden.Missing", &options, &cache).expect("missing");
    assert!(missing.winner.is_none());
    assert_eq!(missing.completeness, result.completeness);
    drop((result, repeated, missing));

    model.modules[0].ordered_upgrade_modulepath =
        std::mem::take(&mut model.modules[0].ordered_modulepath);
    let upgrade = explain_symbol(&model, "hidden.Secret", &options, &cache).expect("upgrade");
    assert!(matches!(
        upgrade.winner.as_ref().map(|c| &c.origin),
        Some(Origin::ExternalJar {
            role: jux_project::explain::SearchRole::UpgradeModulepath,
            slot: 0,
            ..
        })
    ));
    assert!(
        upgrade
            .completeness
            .gaps
            .last()
            .expect("gap")
            .detail
            .contains("upgrade module path")
    );
    drop(upgrade);
    model.modules[0].ordered_classpath =
        std::mem::take(&mut model.modules[0].ordered_upgrade_modulepath);
    let classpath = explain_symbol(&model, "hidden.Secret", &options, &cache).expect("classpath");
    assert!(matches!(
        classpath.completeness,
        std::borrow::Cow::Borrowed(_)
    ));
    assert_eq!(*classpath.completeness, original);
}

#[test]
fn explain_rejects_wrong_binary_name() {
    let temp = tempfile::tempdir().expect("temporary project");
    let root = temp.path();
    let bad = root.join("bad");
    let good = root.join("good");
    compile_class(root, &bad, "Bar", 1);
    fs::copy(bad.join("probe/Bar.class"), bad.join("probe/Foo.class")).expect("misname class");
    compile_class(root, &good, "Foo", 2);
    let archive = root.join("bad.jar");
    jar(&archive, &bad, &["Foo"]);
    let mut model = discover::detached(root, None).expect("detached view");
    let good_slot =
        json!({"kind":"module_output","module_id":"good","classes_dir":"good","scope":"compile"});
    for (bad_slot, location) in [
        (
            json!({"kind":"module_output","module_id":"bad","classes_dir":"bad","scope":"compile"}),
            "bad",
        ),
        (
            json!({"kind":"external_jar","jar":"bad.jar","logical_filename":"bad.jar","scope":"compile"}),
            "bad.jar",
        ),
    ] {
        for slots in [
            vec![bad_slot.clone(), good_slot.clone()],
            vec![good_slot.clone(), bad_slot.clone()],
        ] {
            model.modules[0].ordered_classpath =
                serde_json::from_value(json!(slots)).expect("search slots");
            for query in ["probe.Foo", "probe.Foo#VALUE"] {
                let error = explain_symbol(
                    &model,
                    query,
                    &ExplainOptions::default(),
                    &PhysicalArchiveCache::new(),
                )
                .expect_err("wrong binary name must fail");
                let message = error.to_string();
                assert!(
                    message.contains("probe/Foo")
                        && message.contains("probe/Bar")
                        && message.contains(location),
                    "{message}"
                );
            }
        }
    }
    model.modules[0].ordered_classpath =
        serde_json::from_value(json!([good_slot.clone(), good_slot])).expect("search slots");
    let result = explain_symbol(
        &model,
        "probe.Foo#VALUE",
        &ExplainOptions::default(),
        &PhysicalArchiveCache::new(),
    )
    .expect("matching classes resolve");
    assert_eq!(result.winner.expect("winner").name, "probe/Foo");
    assert_eq!(result.shadowed[0].name, "probe/Foo");

    let source = root.join("Outer.java");
    fs::write(
        &source,
        "package probe; public class Outer { public static class Inner {} }",
    )
    .expect("nested source");
    run(Command::new(tool("javac"))
        .args(["--release", "8", "-d"])
        .arg(&good)
        .arg(source));
    let result = explain_symbol(
        &model,
        "probe.Outer.Inner",
        &ExplainOptions::default(),
        &PhysicalArchiveCache::new(),
    )
    .expect("nested class resolves");
    assert_eq!(
        result.winner.expect("nested winner").name,
        "probe/Outer$Inner"
    );
}

#[test]
fn source_target_order_and_offline_lookup() {
    let temp = tempfile::tempdir().expect("temporary project");
    let root = temp.path();
    let classes = root.join("classes");
    compile_class(root, &classes, "X", 11);
    let home = env::var("JAVA_HOME").expect("JDK 21 JAVA_HOME");
    let mut model = discover::detached(root, Some(&home)).expect("JDK project");
    model.modules[0].ordered_classpath = serde_json::from_value(json!([{
        "kind": "module_output", "module_id": "standalone", "classes_dir": classes, "scope": "compile"
    }])).expect("local classpath");
    let cache = PhysicalArchiveCache::new();
    let java_17 = ReleaseTarget::try_new(17).expect("Java 17");
    let java_25 = ReleaseTarget::try_new(25).expect("Java 25");
    let options = ExplainOptions {
        source_target: Some((java_25, java_17)),
        ..ExplainOptions::default()
    };
    assert!(matches!(
        explain_symbol(&model, "probe.X", &options, &cache),
        Err(ExplainError::Mode(
            PlatformApiError::SourceExceedsTarget { .. }
        ))
    ));
    for jdk in model.jdks.values_mut() {
        jdk.home = None;
    }
    let offline = ExplainOptions {
        source_target: Some((java_25, java_25)),
        ..ExplainOptions::default()
    };
    let result =
        explain_symbol(&model, "probe.X", &offline, &cache).expect("offline local class lookup");
    assert!(result.winner.is_some());
}

#[test]
fn heterogeneous_classpath_survives_json_and_matches_javac() {
    let temp = tempfile::tempdir().expect("temporary project");
    let root = temp.path();
    let a = root.join("a.jar");
    let b = root.join("b.jar");
    let middle = root.join("middle");
    let staging = root.join("staging");
    compile_class(root, &staging, "X", 11);
    jar(&a, &staging, &["X"]);
    compile_class(root, &middle, "X", 22);
    compile_class(root, &middle, "Y", 33);
    compile_class(root, &staging, "Y", 44);
    jar(&b, &staging, &["Y"]);

    let mut model = discover::detached(root, None).expect("detached view");
    model.schema_version = jux_project::model::SCHEMA_VERSION_V0;
    let ordered = json!([
        {"kind":"external_jar","jar":"a.jar","logical_filename":"original-a.jar","scope":"compile"},
        {"kind":"module_output","module_id":"middle","classes_dir":"middle","scope":"compile"},
        {"kind":"external_jar","jar":"b.jar","logical_filename":"original-b.jar","scope":"compile"},
        {"kind":"external_jar","jar":"a.jar","logical_filename":"original-a.jar","scope":"compile"}
    ]);
    let module = &mut model.modules[0];
    module.ordered_classpath = serde_json::from_value(ordered.clone()).expect("search slots");
    module.ordered_processor_path =
        serde_json::from_value(json!([ordered[2].clone()])).expect("processor slot");
    let serialized = serde_json::to_string(&model).expect("serialize v0");
    let view = ProjectModel::from_json_str(&serialized).expect("round trip v0");
    assert_eq!(model, view);

    let cache = PhysicalArchiveCache::new();
    let x = explain_symbol(&view, "probe.X#VALUE", &ExplainOptions::default(), &cache)
        .expect("explain probe X");
    let y = explain_symbol(&view, "probe/Y#VALUE", &ExplainOptions::default(), &cache)
        .expect("explain probe Y");
    let x_winner = x.winner.expect("X resolved");
    let y_winner = y.winner.expect("Y resolved");
    assert!(
        matches!(x_winner.origin, Origin::ExternalJar { slot: 0, ref logical_filename, .. } if logical_filename == "original-a.jar")
    );
    assert!(
        matches!(x.shadowed.as_slice(), [directory, duplicate] if matches!(directory.origin, Origin::ModuleOutput { slot: 1, .. }) && matches!(duplicate.origin, Origin::ExternalJar { slot: 3, .. }))
    );
    assert!(matches!(
        y_winner.origin,
        Origin::ModuleOutput { slot: 1, .. }
    ));
    assert!(
        matches!(y.shadowed.as_slice(), [candidate] if matches!(candidate.origin, Origin::ExternalJar { slot: 2, .. }))
    );
    let x_value = x_winner
        .members
        .first()
        .and_then(|member| member.constant_value.as_ref());
    let y_value = y_winner
        .members
        .first()
        .and_then(|member| member.constant_value.as_ref());
    let (Some(ConstantValue::Integer(x)), Some(ConstantValue::Integer(y))) = (x_value, y_value)
    else {
        panic!("expected inlinable constants")
    };

    let main = root.join("Use.java");
    fs::write(&main, "class Use { public static void main(String[] a) { System.out.printf(\"%d,%d\", probe.X.VALUE, probe.Y.VALUE); } }").expect("write consumer");
    let cp = env::join_paths([&a, &middle, &b, &a]).expect("javac classpath");
    run(Command::new(tool("javac"))
        .args(["--release", "8", "-classpath"])
        .arg(cp)
        .arg("-d")
        .arg(root)
        .arg(main));
    let actual = run(Command::new(tool("java"))
        .arg("-classpath")
        .arg(root)
        .arg("Use"));
    assert_eq!(actual.stdout, format!("{x},{y}").as_bytes());
    assert_eq!((*x, *y), (11, 33));
}
