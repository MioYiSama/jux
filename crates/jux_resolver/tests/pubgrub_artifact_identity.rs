//! Resolver artifact identity includes Maven kind and classifier.

use std::{fs, path::Path};

use jux_base::Sha256Digest;
use jux_maven::{Dependency as MavenDependency, Repository, RepositoryClient};
use jux_resolver::{Dependency, ModuleRequest, ResolutionProfile, ResolvedEntry, resolve_module};

const GROUP: &str = "identity.fixture";

fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    format!("file:///{}", path.trim_start_matches('/'))
}

fn publish(repo: &Path, name: &str, version: &str, dependencies: &str) {
    let dir = repo.join(GROUP.replace('.', "/")).join(name).join(version);
    fs::create_dir_all(&dir).expect("create local artifact directory");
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

fn dep(name: &str, version: &str, extra: impl FnOnce(&mut MavenDependency)) -> Dependency {
    let mut dependency = MavenDependency {
        group: GROUP.into(),
        artifact: name.into(),
        version: Some(version.into()),
        scope: Some("compile".into()),
        ..MavenDependency::default()
    };
    extra(&mut dependency);
    Dependency::External(dependency)
}

fn client(root: &Path, repo: &Path) -> RepositoryClient {
    RepositoryClient::new(
        vec![Repository {
            id: "fixture".into(),
            url: file_url(repo),
            releases: true,
            snapshots: false,
        }],
        root.join("cache"),
    )
    .expect("create client")
}

fn names(entries: &[ResolvedEntry]) -> Vec<String> {
    let mut names: Vec<_> = entries
        .iter()
        .map(|entry| match entry {
            ResolvedEntry::ExternalJar {
                logical_filename, ..
            } => logical_filename.clone(),
            ResolvedEntry::ModuleOutput { module_id } => panic!("unexpected module {module_id}"),
        })
        .collect();
    names.sort();
    names
}

fn item_fixture(root: &Path) -> RepositoryClient {
    let repo = root.join("repo");
    for version in ["1", "2", "3"] {
        publish(&repo, "item", version, "");
    }
    publish_classified(&repo, "item", "2", "special");
    publish_classified(&repo, "item", "3", "tests");
    client(root, &repo)
}

#[test]
fn pubgrub_resolves_distinct_classifier_versions() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let client = item_fixture(temp.path());
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![
            dep("item", "1", |_| {}),
            dep("item", "2", |dependency| {
                dependency.classifier = Some("special".into());
            }),
        ],
        ..ModuleRequest::default()
    };
    for profile in [ResolutionProfile::PubGrub, ResolutionProfile::MavenCompat] {
        let resolution =
            resolve_module(&client, profile, &request).expect("resolve distinct classifiers");
        assert_eq!(
            names(&resolution.graph.compile),
            ["item-1.jar", "item-2-special.jar"],
            "{profile:?}"
        );
    }
}

#[test]
fn pubgrub_resolves_distinct_kind_versions() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let client = item_fixture(temp.path());
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![
            dep("item", "1", |_| {}),
            dep("item", "3", |dependency| {
                dependency.kind = Some("test-jar".into());
            }),
        ],
        ..ModuleRequest::default()
    };
    for profile in [ResolutionProfile::PubGrub, ResolutionProfile::MavenCompat] {
        let resolution =
            resolve_module(&client, profile, &request).expect("resolve distinct kinds");
        assert_eq!(
            names(&resolution.graph.compile),
            ["item-1.jar", "item-3-tests.jar"],
            "{profile:?}"
        );
    }
}

#[test]
fn pubgrub_same_identity_conflict_still_errors() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let client = item_fixture(temp.path());
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![dep("item", "1", |_| {}), dep("item", "2", |_| {})],
        ..ModuleRequest::default()
    };
    let error = resolve_module(&client, ResolutionProfile::PubGrub, &request)
        .expect_err("same artifact identity must unify versions")
        .to_string();
    assert!(
        error.contains("adjust dependency or BOM version constraints"),
        "{error}"
    );
}

#[test]
fn pubgrub_managed_constraints_stay_scoped_by_identity() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    for version in ["1", "2", "3"] {
        publish(&repo, "item", version, "");
    }
    publish_classified(&repo, "item", "2", "special");
    publish_classified(&repo, "item", "3", "tests");
    publish(&repo, "parent-default", "1", &edge("item", "9", ""));
    publish(
        &repo,
        "parent-special",
        "1",
        &edge("item", "9", "<classifier>special</classifier>"),
    );
    publish(
        &repo,
        "parent-test",
        "1",
        &edge("item", "9", "<type>test-jar</type>"),
    );
    let client = client(temp.path(), &repo);
    let management = vec![
        MavenDependency {
            group: GROUP.into(),
            artifact: "item".into(),
            version: Some("1".into()),
            ..MavenDependency::default()
        },
        MavenDependency {
            group: GROUP.into(),
            artifact: "item".into(),
            version: Some("2".into()),
            classifier: Some("special".into()),
            ..MavenDependency::default()
        },
        MavenDependency {
            group: GROUP.into(),
            artifact: "item".into(),
            version: Some("3".into()),
            kind: Some("test-jar".into()),
            ..MavenDependency::default()
        },
    ];
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![
            dep("parent-default", "1", |_| {}),
            dep("parent-special", "1", |_| {}),
            dep("parent-test", "1", |_| {}),
        ],
        management,
        ..ModuleRequest::default()
    };
    for profile in [ResolutionProfile::PubGrub, ResolutionProfile::MavenCompat] {
        let resolution =
            resolve_module(&client, profile, &request).expect("resolve managed identities");
        assert_eq!(
            names(&resolution.graph.compile),
            [
                "item-1.jar",
                "item-2-special.jar",
                "item-3-tests.jar",
                "parent-default-1.jar",
                "parent-special-1.jar",
                "parent-test-1.jar",
            ],
            "{profile:?}"
        );
    }
}

#[test]
fn pubgrub_gradle_constraints_stay_scoped_by_identity() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    publish(&repo, "item", "1", "");
    publish(&repo, "item", "3", "");
    publish_classified(&repo, "item", "3", "tests");
    publish(&repo, "platform", "1", "");
    let module = format!(
        r#"{{"formatVersion":"1.1","variants":[{{"name":"apiElements","attributes":{{"org.gradle.usage":"java-api"}},"dependencyConstraints":[{{"group":"{GROUP}","module":"item","version":{{"requires":"2"}}}}]}}]}}"#
    );
    fs::write(
        repo.join("identity/fixture/platform/1/platform-1.module"),
        module,
    )
    .expect("write Gradle metadata");
    let client = client(temp.path(), &repo);
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![
            dep("platform", "1", |_| {}),
            dep("item", "3", |dependency| {
                dependency.kind = Some("test-jar".into());
            }),
        ],
        ..ModuleRequest::default()
    };
    let resolution = resolve_module(&client, ResolutionProfile::PubGrub, &request)
        .expect("constraint must not apply to a different artifact identity");
    assert_eq!(
        names(&resolution.graph.compile),
        ["item-3-tests.jar", "platform-1.jar"]
    );
}

#[test]
fn pubgrub_unifies_compatible_transitive_versions() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    publish(&repo, "error-prone", "2.50.0", "");
    publish(&repo, "error-prone", "2.52.0", "");
    publish(&repo, "gson", "2.15.0", &edge("error-prone", "2.50.0", ""));
    publish(
        &repo,
        "guava",
        "33.8.0-jre",
        &edge("error-prone", "2.52.0", ""),
    );
    let client = client(temp.path(), &repo);
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![
            dep("gson", "2.15.0", |_| {}),
            dep("guava", "33.8.0-jre", |_| {}),
        ],
        ..ModuleRequest::default()
    };
    let resolution = resolve_module(&client, ResolutionProfile::PubGrub, &request)
        .expect("compatible transitive versions must unify");
    assert_eq!(
        names(&resolution.graph.compile),
        [
            "error-prone-2.52.0.jar",
            "gson-2.15.0.jar",
            "guava-33.8.0-jre.jar",
        ]
    );
}

#[test]
fn pubgrub_unifies_compatible_qualified_transitive_versions() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    publish(&repo, "leaf", "4.1.115.Final", "");
    publish(&repo, "leaf", "4.1.116.Final", "");
    publish(&repo, "left", "1", &edge("leaf", "4.1.115.Final", ""));
    publish(&repo, "right", "1", &edge("leaf", "4.1.116.Final", ""));
    let client = client(temp.path(), &repo);
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![dep("left", "1", |_| {}), dep("right", "1", |_| {})],
        ..ModuleRequest::default()
    };
    let resolution = resolve_module(&client, ResolutionProfile::PubGrub, &request)
        .expect("qualified compatible versions must unify");
    assert_eq!(
        names(&resolution.graph.compile),
        ["leaf-4.1.116.Final.jar", "left-1.jar", "right-1.jar"]
    );
}

#[test]
fn pubgrub_rejects_incompatible_transitive_majors() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    publish(&repo, "leaf", "1.0.0", "");
    publish(&repo, "leaf", "2.0.0", "");
    publish(&repo, "left", "1", &edge("leaf", "1.0.0", ""));
    publish(&repo, "right", "1", &edge("leaf", "2.0.0", ""));
    let client = client(temp.path(), &repo);
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![dep("left", "1", |_| {}), dep("right", "1", |_| {})],
        ..ModuleRequest::default()
    };
    let error = resolve_module(&client, ResolutionProfile::PubGrub, &request)
        .expect_err("incompatible major versions must still conflict")
        .to_string();
    assert!(
        error.contains("adjust dependency or BOM version constraints"),
        "{error}"
    );
}
