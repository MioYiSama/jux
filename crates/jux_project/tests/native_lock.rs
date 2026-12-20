//! Offline native project models are derived from a fresh lockfile.

use std::fs;

use jux_manifest::{LoadedWorkspace, LockModule, Lockfile};
use jux_project::{
    discover::discover,
    model::{CompletenessStatus, ModelGapKind},
};

#[test]
fn fresh_empty_lock_is_complete_and_manifest_change_invalidates_it() {
    let dir = tempfile::tempdir().expect("workspace");
    let root = dir.path();
    fs::write(root.join("jux.toml"), "[package]\nname = 'example'\n").expect("manifest");
    let jdk = root.join("jdk");
    fs::create_dir(&jdk).expect("JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("JDK release");
    let workspace = LoadedWorkspace::load(root).expect("load workspace");
    let lock = Lockfile {
        manifest_hash: format!("sha256:{}", workspace.manifest_hash()),
        module: workspace
            .modules
            .iter()
            .map(|module| LockModule {
                id: module.id.clone(),
                ..LockModule::default()
            })
            .collect(),
        ..Lockfile::default()
    };
    lock.save(&root.join("jux.lock")).expect("save lock");
    let jdk = Some(jdk.to_str().expect("UTF-8 path"));
    let model = discover(root, None, jdk).expect("offline model");
    assert_eq!(model.completeness.status, CompletenessStatus::Complete);
    fs::write(root.join("jux.toml"), "[package]\nname = 'changed'\n").expect("change manifest");
    let model = discover(root, None, jdk).expect("stale model");
    assert!(
        model.modules[0]
            .test_compilation
            .as_ref()
            .expect("native test role")
            .ordered_classpath
            .is_none()
    );
    assert!(
        model
            .completeness
            .gaps
            .iter()
            .any(|gap| gap.kind == ModelGapKind::ExternalDependencies)
    );
}

#[test]
fn fresh_lock_restores_interleaved_module_outputs_in_order() {
    let dir = tempfile::tempdir().expect("workspace");
    let canonical_root = dunce::canonicalize(dir.path()).expect("workspace path");
    let root = canonical_root.as_path();
    fs::write(
        root.join("jux.toml"),
        "[workspace]\nmembers = ['app', 'lib1', 'lib2']\n",
    )
    .expect("workspace manifest");
    for name in ["app", "lib1", "lib2"] {
        fs::create_dir(root.join(name)).expect("module directory");
        fs::write(
            root.join(name).join("jux.toml"),
            format!("[package]\nname = '{name}'\n"),
        )
        .expect("module manifest");
    }
    let jdk = root.join("jdk");
    fs::create_dir(&jdk).expect("JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("JDK release");
    let workspace = LoadedWorkspace::load(root).expect("load workspace");
    let lock = Lockfile {
        manifest_hash: format!("sha256:{}", workspace.manifest_hash()),
        module: workspace
            .modules
            .iter()
            .map(|module| LockModule {
                id: module.id.clone(),
                compile: if module.id == "app" {
                    vec!["module:lib2".into(), "module:lib1".into()]
                } else {
                    Vec::new()
                },
                test_compile: if module.id == "app" {
                    vec![
                        "module:lib1#test".into(),
                        "module:lib2".into(),
                        "module:lib1#test".into(),
                    ]
                } else {
                    Vec::new()
                },
                ..LockModule::default()
            })
            .collect(),
        ..Lockfile::default()
    };
    lock.save(&root.join("jux.lock")).expect("save lock");
    let model =
        discover(root, None, Some(jdk.to_str().expect("UTF-8 path"))).expect("offline model");
    let app = model
        .modules
        .iter()
        .find(|module| module.id == "app")
        .expect("app module");
    let ids: Vec<_> = app
        .ordered_classpath
        .iter()
        .map(|entry| match entry {
            jux_project::model::SearchPathEntry::ModuleOutput { module_id, .. } => {
                module_id.as_str()
            }
            _ => panic!("expected workspace module output"),
        })
        .collect();
    assert_eq!(ids, ["lib2", "lib1"]);
    assert_native_role(root, &model);
}

fn assert_native_role(root: &std::path::Path, model: &jux_project::model::ProjectModel) {
    let app = model
        .modules
        .iter()
        .find(|module| module.id == "app")
        .expect("app module");
    let test = app.test_compilation.as_ref().expect("native test role");
    assert_eq!(
        test.generated_roots,
        [root.join("app/target/jux/generated-sources/apt/test")]
    );
    let entries = test
        .ordered_classpath
        .as_ref()
        .expect("restored test graph");
    let outputs: Vec<_> = entries
        .iter()
        .map(|entry| match entry {
            jux_project::model::SearchPathEntry::ModuleOutput {
                module_id,
                classes_dir,
                ..
            } => (module_id.as_str(), classes_dir.as_path()),
            _ => panic!("expected module output"),
        })
        .collect();
    assert_eq!(
        outputs,
        [
            ("app", root.join("app/target/classes").as_path()),
            ("lib1#test", root.join("lib1/target/test-classes").as_path()),
            ("lib2", root.join("lib2/target/classes").as_path()),
            ("lib1#test", root.join("lib1/target/test-classes").as_path()),
        ]
    );
    let json = serde_json::to_string(model).expect("serialize model");
    let roundtrip = jux_project::model::ProjectModel::from_json_str(&json).expect("round trip");
    assert_eq!(&roundtrip, model);
    let mut legacy: serde_json::Value = serde_json::from_str(&json).expect("JSON value");
    for module in legacy["modules"].as_array_mut().expect("modules") {
        module
            .as_object_mut()
            .expect("module")
            .remove("test_compilation");
    }
    let old =
        jux_project::model::ProjectModel::from_json_str(&legacy.to_string()).expect("legacy model");
    assert!(
        old.modules
            .iter()
            .all(|module| module.test_compilation.is_none())
    );
}
