//! Locked dependency trees built from real default-profile resolution edges.

use std::fs;
use std::path::Path;

use jux_base::Sha256Digest;
use jux_manifest::{LoadedWorkspace, Lockfile};
use jux_maven::{Dependency as MavenDependency, Repository, RepositoryClient};
use jux_resolver::{
    Dependency, ModuleRequest, ResolutionProfile, TreeScope, locked_dependency_tree, resolve_module,
};

const GROUP: &str = "tree.fixture";

fn write_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
    fs::write(path, content).expect("write fixture");
}

fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    format!("file:///{}", path.trim_start_matches('/'))
}

fn publish(repo: &Path, name: &str, version: &str, dependencies: &str) {
    let dir = repo.join(GROUP.replace('.', "/")).join(name).join(version);
    fs::create_dir_all(&dir).expect("create artifact directory");
    let pom = format!(
        "<project><modelVersion>4.0.0</modelVersion><groupId>{GROUP}</groupId><artifactId>{name}</artifactId><version>{version}</version><dependencies>{dependencies}</dependencies></project>"
    );
    fs::write(dir.join(format!("{name}-{version}.pom")), pom).expect("write POM");
    let bytes = format!("jar {name} {version}");
    let jar = dir.join(format!("{name}-{version}.jar"));
    fs::write(&jar, &bytes).expect("write artifact");
    fs::write(
        format!("{}.sha256", jar.display()),
        Sha256Digest::hash(bytes.as_bytes()).to_string(),
    )
    .expect("write artifact checksum");
}

fn publish_classified(repo: &Path, name: &str, version: &str, classifier: &str) {
    let dir = repo.join(GROUP.replace('.', "/")).join(name).join(version);
    fs::create_dir_all(&dir).expect("create classified artifact directory");
    let bytes = format!("jar {name} {version} {classifier}");
    let jar = dir.join(format!("{name}-{version}-{classifier}.jar"));
    fs::write(&jar, &bytes).expect("write classified artifact");
    fs::write(
        format!("{}.sha256", jar.display()),
        Sha256Digest::hash(bytes.as_bytes()).to_string(),
    )
    .expect("write classified artifact checksum");
}

fn edge(name: &str, version: &str, extra: &str) -> String {
    format!(
        "<dependency><groupId>{GROUP}</groupId><artifactId>{name}</artifactId><version>{version}</version>{extra}</dependency>"
    )
}

#[test]
fn default_profile_lock_edges_preserve_classifier_identities_in_tree() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let repo = temp.path().join("repo");
    publish(&repo, "item", "1", "");
    publish(&repo, "item", "2", "");
    publish_classified(&repo, "item", "2", "special");
    publish(
        &repo,
        "parent",
        "1",
        &format!(
            "{}{}",
            edge("item", "1", ""),
            edge("item", "2", "<classifier>special</classifier>")
        ),
    );
    let client = RepositoryClient::new(
        vec![Repository {
            id: "fixture".into(),
            url: file_url(&repo),
            releases: true,
            snapshots: false,
        }],
        temp.path().join("cache"),
    )
    .expect("create client");
    let request = ModuleRequest {
        id: "com.example:hello".into(),
        dependencies: vec![Dependency::External(MavenDependency {
            group: GROUP.into(),
            artifact: "parent".into(),
            version: Some("1".into()),
            scope: Some("compile".into()),
            ..MavenDependency::default()
        })],
        ..ModuleRequest::default()
    };
    let resolution = resolve_module(&client, ResolutionProfile::PubGrub, &request)
        .expect("resolve default profile graph");
    let parent_id = format!("{GROUP}:parent:1");
    let parent = resolution
        .packages
        .iter()
        .find(|package| package.id == parent_id)
        .expect("parent package record");
    assert_eq!(
        parent.dependencies,
        vec![format!("{GROUP}:item:1"), format!("{GROUP}:item:2")]
    );
    write_file(
        temp.path(),
        "jux.toml",
        &format!(
            "[package]\ngroup = 'com.example'\nname = 'hello'\n[dependencies]\n'{GROUP}:parent' = '1'\n"
        ),
    );
    let workspace = LoadedWorkspace::load(temp.path()).expect("load workspace");
    let lock = Lockfile {
        package: resolution.packages,
        module: vec![resolution.module],
        ..Lockfile::default()
    };
    let tree = locked_dependency_tree(&workspace, &lock, "com.example:hello", TreeScope::Compile)
        .expect("build tree");
    assert_eq!(tree.label, "com.example:hello");
    let children = &tree.children;
    assert_eq!(children.len(), 1, "children: {children:?}");
    assert_eq!(children[0].label, parent_id);
    assert_eq!(
        children[0]
            .children
            .iter()
            .map(|child| child.label.clone())
            .collect::<Vec<_>>(),
        vec![format!("{GROUP}:item:1"), format!("{GROUP}:item:2:special")]
    );
}
