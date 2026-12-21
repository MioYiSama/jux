//! Workspace path confinement for loaded, discovered, and Maven-discovered models.

use std::fs;
use std::path::Path;

use jux_project::discover::discover;
use jux_project::model::{
    BuildSystemKind, JdkDescriptor, ModelCompleteness, ModuleModel, ModuleOutputs, ProjectModel,
    SCHEMA_VERSION_V1, SourceRoot, SourceRootKind,
};

fn model_json(root: &Path, source: &Path, output: &Path) -> String {
    let model = ProjectModel {
        schema_version: SCHEMA_VERSION_V1,
        workspace_root: root.to_path_buf(),
        build_system: BuildSystemKind::Jux,
        completeness: ModelCompleteness::default(),
        jdks: [("default".into(), JdkDescriptor::default())]
            .into_iter()
            .collect(),
        modules: vec![ModuleModel {
            id: "app".into(),
            name: "app".into(),
            root: Path::new(".").into(),
            jdk: "default".into(),
            source_roots: vec![SourceRoot {
                path: source.to_path_buf(),
                kind: SourceRootKind::Main,
            }],
            output_dirs: ModuleOutputs {
                main: output.to_path_buf(),
                test: Path::new("target/test-classes").into(),
            },
            ..ModuleModel::default()
        }],
    };
    serde_json::to_string(&model).expect("serialize model")
}

#[test]
fn loaded_model_rejects_source_and_output_paths_outside_workspace() {
    let temp = tempfile::tempdir().expect("workspace parent");
    let root = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).expect("workspace root");
    fs::create_dir_all(&outside).expect("outside directory");

    let error = ProjectModel::from_json_str(&model_json(
        &root,
        Path::new("../outside"),
        Path::new("target/classes"),
    ))
    .expect_err("escaping source path must be rejected")
    .to_string();
    assert!(error.contains("escapes workspace root"), "{error}");

    let error = ProjectModel::from_json_str(&model_json(&root, Path::new("src"), &outside))
        .expect_err("escaping absolute output path must be rejected")
        .to_string();
    assert!(error.contains("escapes workspace root"), "{error}");

    ProjectModel::from_json_str(&model_json(
        &root,
        Path::new("src"),
        Path::new("target/classes"),
    ))
    .expect("in-workspace relative paths are valid");
}

#[cfg(unix)]
#[test]
fn symlink_source_root_escaping_workspace_is_rejected() {
    let temp = tempfile::tempdir().expect("workspace parent");
    let root = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).expect("workspace root");
    fs::create_dir_all(&outside).expect("outside directory");
    std::os::unix::fs::symlink(&outside, root.join("linked")).expect("symlink");

    let error = ProjectModel::from_json_str(&model_json(
        &root,
        Path::new("linked"),
        Path::new("target/classes"),
    ))
    .expect_err("symlink escaping the workspace must be rejected")
    .to_string();
    assert!(error.contains("escapes workspace root"), "{error}");
}

#[test]
fn native_discovery_rejects_escaping_sources_but_allows_workspace_relative_paths() {
    let temp = tempfile::tempdir().expect("workspace parent");
    let root = temp.path().join("root");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).expect("workspace root");
    fs::create_dir_all(&outside).expect("outside directory");

    fs::write(
        root.join("jux.toml"),
        "[package]\nname = 'p'\n[sources]\nmain = ['../outside']\n",
    )
    .expect("manifest");
    let error = discover(&root, None, None)
        .expect_err("escaping source path must be rejected")
        .to_string();
    assert!(error.contains("escapes workspace root"), "{error}");

    fs::write(root.join("jux.toml"), "[workspace]\nmembers = ['child']\n")
        .expect("workspace manifest");
    fs::create_dir_all(root.join("child")).expect("child module");
    fs::create_dir_all(root.join("shared/src")).expect("shared sources");
    fs::write(
        root.join("child/jux.toml"),
        "[package]\nname = 'child'\n[sources]\nmain = ['../shared/src']\n",
    )
    .expect("child manifest");
    let model = discover(&root, None, None).expect("workspace-relative source path is valid");
    let child = model
        .modules
        .iter()
        .find(|module| module.id == "child" || module.name == "child")
        .expect("child module");
    let expected =
        jux_project::workspace_layout::normalize_path(&root.join("shared/src")).expect("normalize");
    assert!(
        child
            .source_roots
            .iter()
            .any(|source| source.kind == SourceRootKind::Main && source.path == expected)
    );

    fs::write(
        root.join("child/jux.toml"),
        "[package]\nname = 'child'\n[sources]\nmain = ['../../outside']\n",
    )
    .expect("updated child manifest");
    let error = discover(&root, None, None)
        .expect_err("source path escaping the workspace must be rejected")
        .to_string();
    assert!(error.contains("escapes workspace root"), "{error}");
}

#[test]
fn maven_discovery_rejects_module_and_source_directory_escapes() {
    let temp = tempfile::tempdir().expect("workspace parent");
    let root = temp.path().join("root");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).expect("workspace root");
    fs::create_dir_all(&outside).expect("outside directory");

    fs::write(
        root.join("pom.xml"),
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging><modules><module>../outside</module></modules></project>",
    )
    .expect("root POM");
    fs::write(
        outside.join("pom.xml"),
        "<project><modelVersion>4.0.0</modelVersion><parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent><artifactId>outside</artifactId></project>",
    )
    .expect("outside POM");
    let error = discover(&root, None, None)
        .expect_err("escaping Maven module must be rejected")
        .to_string();
    assert!(error.contains("escapes workspace root"), "{error}");

    fs::write(
        root.join("pom.xml"),
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>root</artifactId><version>1</version><build><sourceDirectory>../outside</sourceDirectory></build></project>",
    )
    .expect("escaping source POM");
    let error = discover(&root, None, None)
        .expect_err("escaping Maven sourceDirectory must be rejected")
        .to_string();
    assert!(error.contains("escapes workspace root"), "{error}");
}

#[cfg(unix)]
#[test]
fn dangling_symlink_leaf_is_rejected() {
    let temp = tempfile::tempdir().expect("workspace parent");
    let root = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).expect("workspace root");
    fs::create_dir_all(&outside).expect("outside directory");
    std::os::unix::fs::symlink(outside.join("missing"), root.join("leaf")).expect("symlink");

    ProjectModel::from_json_str(&model_json(
        &root,
        Path::new("leaf"),
        Path::new("target/classes"),
    ))
    .expect_err("dangling leaf symlink must be rejected");
}

#[cfg(unix)]
#[test]
fn dangling_symlink_ancestor_is_rejected() {
    let temp = tempfile::tempdir().expect("workspace parent");
    let root = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).expect("workspace root");
    fs::create_dir_all(&outside).expect("outside directory");
    std::os::unix::fs::symlink(outside.join("missing"), root.join("ancestor")).expect("symlink");

    ProjectModel::from_json_str(&model_json(
        &root,
        Path::new("ancestor/src/main/java"),
        Path::new("target/classes"),
    ))
    .expect_err("dangling ancestor symlink must be rejected");
}

#[test]
fn missing_source_and_output_tails_are_allowed() {
    let temp = tempfile::tempdir().expect("workspace parent");
    let root = temp.path().join("workspace");
    fs::create_dir_all(&root).expect("workspace root");

    ProjectModel::from_json_str(&model_json(
        &root,
        Path::new("missing/src/main/java"),
        Path::new("target/missing/classes"),
    ))
    .expect("missing path tails inside the workspace are valid");
}
