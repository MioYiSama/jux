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
    let root = dir.path();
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
}
