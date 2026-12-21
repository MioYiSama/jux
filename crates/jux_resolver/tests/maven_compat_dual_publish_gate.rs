//! Integration gate against Maven's dependency plugin and conflicting Gradle metadata.
use std::{fs, path::Path, process::Command};

use jux_base::Sha256Digest;
use jux_cache::{CasStore, JuxDirs};
use jux_manifest::{LoadedWorkspace, Lockfile};
use jux_maven::{Dependency as MavenDependency, Repository, RepositoryClient};
use jux_resolver::{Dependency, ModuleRequest, ResolutionProfile, ResolvedEntry, resolve_module};

fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    format!("file:///{}", path.trim_start_matches('/'))
}

fn publish(repo: &Path, group: &str, name: &str, version: &str, dependencies: &str) {
    let dir = repo.join(group.replace('.', "/")).join(name).join(version);
    fs::create_dir_all(&dir).expect("create local artifact directory");
    let pom = format!(
        "<project><modelVersion>4.0.0</modelVersion><groupId>{group}</groupId><artifactId>{name}</artifactId><version>{version}</version><dependencies>{dependencies}</dependencies></project>"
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
fn edge(group: &str, name: &str, version: &str, extra: &str) -> String {
    format!(
        "<dependency><groupId>{group}</groupId><artifactId>{name}</artifactId><version>{version}</version>{extra}</dependency>"
    )
}
fn dep(group: &str, name: &str, version: &str, scope: &str) -> Dependency {
    Dependency::External(MavenDependency {
        group: group.into(),
        artifact: name.into(),
        version: Some(version.into()),
        scope: Some(scope.into()),
        ..MavenDependency::default()
    })
}
fn names(entries: &[ResolvedEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| match entry {
            ResolvedEntry::ExternalJar {
                logical_filename, ..
            } => logical_filename.clone(),
            ResolvedEntry::ModuleOutput { module_id } => panic!("unexpected module {module_id}"),
        })
        .collect()
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the gate keeps the shared fixture and both resolver comparisons together"
)]
fn maven_compat_uses_pom_and_matches_maven_classpath_order() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    let group = format!(
        "jux.gate.{}",
        temp.path()
            .file_name()
            .expect("fixture directory name")
            .to_string_lossy()
            .trim_start_matches('.')
    );
    for (name, version) in [
        ("common", "1"),
        ("common", "2"),
        ("excluded", "1"),
        ("api-only", "1"),
        ("runtime-only", "1"),
        ("managed", "1"),
        ("managed", "2"),
        ("provided-child", "1"),
        ("runtime-child", "1"),
        ("test-only", "1"),
    ] {
        publish(&repo, &group, name, version, "");
    }
    let exclusions = format!(
        "<exclusions><exclusion><groupId>{group}</groupId><artifactId>excluded</artifactId></exclusion></exclusions>"
    );
    publish(
        &repo,
        &group,
        "first",
        "1",
        &format!(
            "{}{}{}",
            edge(&group, "common", "1", ""),
            edge(&group, "managed", "1", ""),
            edge(&group, "excluded", "1", "")
        ),
    );
    publish(
        &repo,
        &group,
        "second",
        "1",
        &edge(&group, "common", "2", ""),
    );
    publish(
        &repo,
        &group,
        "tool",
        "1",
        &edge(&group, "runtime-child", "1", ""),
    );
    publish(
        &repo,
        &group,
        "provided",
        "1",
        &edge(&group, "provided-child", "1", ""),
    );
    let system_jar = temp.path().join("system-1.jar");
    fs::write(&system_jar, "system jar").expect("write system jar");
    let module = r#"{"formatVersion":"1.1","variants":[{"name":"apiElements","attributes":{"org.gradle.usage":"java-api"},"dependencies":[{"group":"gate","module":"api-only","version":{"requires":"1"}}]},{"name":"runtimeElements","attributes":{"org.gradle.usage":"java-runtime"},"dependencies":[{"group":"gate","module":"runtime-only","version":{"requires":"1"}}]}]}"#;
    let module = module.replace(r#""gate""#, &format!(r#""{group}""#));
    let module_path = repo
        .join(group.replace('.', "/"))
        .join("first/1/first-1.module");
    fs::write(&module_path, "not valid Gradle metadata").expect("write poisoned Gradle metadata");
    let bom_dir = repo.join(group.replace('.', "/")).join("bom/1");
    fs::create_dir_all(&bom_dir).expect("create BOM directory");
    fs::write(bom_dir.join("bom-1.pom"), format!("<project><modelVersion>4.0.0</modelVersion><groupId>{group}</groupId><artifactId>bom</artifactId><version>1</version><packaging>pom</packaging><dependencyManagement><dependencies>{}</dependencies></dependencyManagement></project>", edge(&group, "managed", "2", ""))).expect("write BOM");
    let project = format!(
        "<project><modelVersion>4.0.0</modelVersion><groupId>{group}</groupId><artifactId>root</artifactId><version>1</version><repositories><repository><id>fixture</id><url>{}</url></repository></repositories><dependencyManagement><dependencies>{}</dependencies></dependencyManagement><dependencies>{}{}{}{}{}{}</dependencies></project>",
        file_url(&repo),
        edge(&group, "bom", "1", "<type>pom</type><scope>import</scope>"),
        edge(&group, "first", "1", &exclusions),
        edge(&group, "second", "1", ""),
        edge(&group, "tool", "1", "<scope>runtime</scope>"),
        edge(&group, "provided", "1", "<scope>provided</scope>"),
        edge(&group, "test-only", "1", "<scope>test</scope>"),
        edge(
            &group,
            "system",
            "1",
            &format!(
                "<scope>system</scope><systemPath>{}</systemPath>",
                system_jar.display()
            )
        )
    );
    let pom = temp.path().join("pom.xml");
    fs::write(&pom, project).expect("write root POM");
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
    let Dependency::External(mut first) = dep(&group, "first", "1", "compile") else {
        unreachable!("fixture dependency is external")
    };
    first.exclusions.push(jux_maven::ExclusionPattern {
        group: group.clone(),
        artifact: "excluded".into(),
    });
    let bom = jux_maven::ArtifactCoord {
        group: group.clone(),
        artifact: "bom".into(),
        version: "1".into(),
    };
    let management = jux_maven::EffectivePomResolver::new(&client)
        .resolve(&bom)
        .expect("resolve imported BOM")
        .dependency_management;
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![
            Dependency::External(first),
            dep(&group, "second", "1", "compile"),
            dep(&group, "tool", "1", "runtime"),
            dep(&group, "provided", "1", "provided"),
            dep(&group, "test-only", "1", "test"),
        ],
        management,
        ..ModuleRequest::default()
    };
    let mut maven_request = request.clone();
    let Dependency::External(mut system) = dep(&group, "system", "1", "system") else {
        unreachable!("fixture dependency is external")
    };
    system.system_path = Some(system_jar.to_string_lossy().into_owned());
    maven_request
        .dependencies
        .push(Dependency::External(system));
    let maven = resolve_module(&client, ResolutionProfile::MavenCompat, &maven_request)
        .expect("resolve Maven graph");
    for (scope, actual) in [
        ("compile", &maven.graph.compile),
        ("runtime", &maven.graph.runtime),
        ("test", &maven.graph.test_runtime),
    ] {
        let out = temp.path().join(format!("{scope}.classpath"));
        let status = Command::new(if cfg!(windows) { "mvn.cmd" } else { "mvn" })
            .args(["--batch-mode", "-f"])
            .arg(&pom)
            .arg(format!("-DincludeScope={scope}"))
            .arg(format!("-Dmdep.outputFile={}", out.display()))
            .arg("org.apache.maven.plugins:maven-dependency-plugin:3.6.1:build-classpath")
            .status()
            .expect("run Maven dependency plugin");
        assert!(status.success(), "Maven failed for {scope}");
        let classpath = fs::read_to_string(out).expect("read Maven classpath");
        let expected: Vec<_> = std::env::split_paths(classpath.trim())
            .map(|p| {
                p.file_name()
                    .expect("classpath filename")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names(actual), expected, "Maven {scope} path differs");
        if scope == "test" {
            assert_eq!(
                names(&maven.graph.test_compile),
                expected,
                "Maven test compile path differs"
            );
        }
    }
    assert!(!names(&maven.graph.runtime).contains(&"provided-1.jar".into()));
    let lock = Lockfile {
        manifest_hash: format!("sha256:{}", "a".repeat(64)),
        resolver: ResolutionProfile::MavenCompat,
        package: maven.packages.clone(),
        module: vec![maven.module.clone()],
        ..Lockfile::default()
    };
    let lock = Lockfile::from_toml(&lock.to_toml().expect("serialize lock")).expect("reload lock");
    let restored = jux_resolver::restore_locked_module(
        &lock,
        "root",
        &CasStore::new(temp.path().join("cache/cas")),
    )
    .expect("restore Maven graph");
    assert_eq!(
        names(&restored.test_compile),
        names(&maven.graph.test_compile)
    );
    assert_eq!(
        names(&restored.test_runtime),
        names(&maven.graph.test_runtime)
    );
    fs::write(&module_path, module).expect("publish valid Gradle metadata");
    let pubgrub = resolve_module(&client, ResolutionProfile::PubGrub, &request)
        .expect("resolve Gradle variants");
    assert!(names(&pubgrub.graph.compile).contains(&"api-only-1.jar".into()));
    assert!(!names(&pubgrub.graph.compile).contains(&"runtime-only-1.jar".into()));
    assert!(names(&pubgrub.graph.runtime).contains(&"runtime-only-1.jar".into()));
    assert!(!names(&pubgrub.graph.runtime).contains(&"api-only-1.jar".into()));
}

#[test]
fn bom_identity_direct_variants() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    let group = "identity.fixture";
    for version in ["1", "2", "3"] {
        publish(&repo, group, "item", version, "");
        for classifier in ["special", "tests"] {
            let bytes = format!("{version}-{classifier}");
            let path = repo.join(format!(
                "identity/fixture/item/{version}/item-{version}-{classifier}.jar"
            ));
            fs::write(&path, &bytes).expect("write classified artifact");
            fs::write(
                format!("{}.sha256", path.display()),
                Sha256Digest::hash(bytes.as_bytes()).to_string(),
            )
            .expect("write checksum");
        }
    }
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
    let managed = [
        MavenDependency {
            group: group.into(),
            artifact: "item".into(),
            version: Some("1".into()),
            ..MavenDependency::default()
        },
        MavenDependency {
            group: group.into(),
            artifact: "item".into(),
            version: Some("2".into()),
            classifier: Some("special".into()),
            ..MavenDependency::default()
        },
        MavenDependency {
            group: group.into(),
            artifact: "item".into(),
            version: Some("3".into()),
            kind: Some("test-jar".into()),
            ..MavenDependency::default()
        },
    ];
    for reverse in [false, true] {
        let mut management = managed.to_vec();
        if reverse {
            management.reverse();
        }
        for (kind, classifier, expected) in [
            (None, None, "item-1.jar"),
            (Some("jar"), None, "item-1.jar"),
            (None, Some("special"), "item-2-special.jar"),
            (Some("test-jar"), None, "item-3-tests.jar"),
        ] {
            let dep = MavenDependency {
                group: group.into(),
                artifact: "item".into(),
                kind: kind.map(str::to_owned),
                classifier: classifier.map(str::to_owned),
                ..MavenDependency::default()
            };
            let request = ModuleRequest {
                id: "root".into(),
                dependencies: vec![Dependency::External(dep)],
                management: management.clone(),
                ..ModuleRequest::default()
            };
            let resolution = resolve_module(&client, ResolutionProfile::MavenCompat, &request)
                .expect("resolve managed variant");
            assert_eq!(
                names(&resolution.graph.runtime),
                [expected],
                "kind {kind:?}, classifier {classifier:?}, reverse {reverse}"
            );
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the gate compares the same BOM fixture across resolvers and Maven"
)]
fn bom_identity_workspace_and_maven() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    let group = "identity.workspace";
    for version in ["1", "2", "3"] {
        publish(&repo, group, "item", version, "");
        for classifier in ["special", "tests", "other"] {
            let bytes = format!("{version}-{classifier}");
            let path = repo.join(format!(
                "identity/workspace/item/{version}/item-{version}-{classifier}.jar"
            ));
            fs::write(&path, &bytes).expect("write classified jar");
            fs::write(
                format!("{}.sha256", path.display()),
                Sha256Digest::hash(bytes.as_bytes()).to_string(),
            )
            .expect("write checksum");
        }
    }
    publish(
        &repo,
        group,
        "parent",
        "1",
        &edge(group, "item", "1", "<type>test-jar</type>"),
    );
    publish(
        &repo,
        group,
        "other-parent",
        "1",
        &edge(group, "item", "2", "<classifier>other</classifier>"),
    );
    let rows = [
        edge(group, "item", "1", ""),
        edge(group, "item", "2", "<classifier>special</classifier>"),
        edge(group, "item", "3", "<type>test-jar</type>"),
    ];
    for (bom, reverse) in [("bom-a", false), ("bom-b", true)] {
        let dir = repo.join(format!("identity/workspace/{bom}/1"));
        fs::create_dir_all(&dir).expect("create BOM directory");
        let mut ordered = rows.clone();
        if reverse {
            ordered.reverse();
        }
        fs::write(dir.join(format!("{bom}-1.pom")), format!("<project><modelVersion>4.0.0</modelVersion><groupId>{group}</groupId><artifactId>{bom}</artifactId><version>1</version><packaging>pom</packaging><dependencyManagement><dependencies>{}</dependencies></dependencyManagement></project>", ordered.join(""))).expect("write BOM");
    }
    for (bom, variant, extra, expected) in [
        ("bom-a", "plain", "", "item-1.jar"),
        ("bom-b", "plain", "", "item-1.jar"),
        (
            "bom-a",
            "classified",
            "classifier='special'",
            "item-2-special.jar",
        ),
        (
            "bom-b",
            "classified",
            "classifier='special'",
            "item-2-special.jar",
        ),
        ("bom-a", "test", "ext='test-jar'", "item-3-tests.jar"),
        ("bom-b", "test", "ext='test-jar'", "item-3-tests.jar"),
        ("bom-a", "explicit", "version='2'", "item-2.jar"),
        ("bom-a", "missing", "classifier='unmatched'", ""),
    ] {
        let project = temp.path().join(format!("{bom}-{variant}"));
        fs::create_dir(&project).expect("create project");
        fs::write(project.join("jux.toml"), format!("[package]\nname='app'\n[workspace]\nresolver='maven-compat'\n[dependencies]\n'{group}:item'={{ {extra} }}\n[boms]\n'{group}:{bom}'='1'\n[[repositories]]\nid='fixture'\nurl='{}'\n", file_url(&repo))).expect("write manifest");
        let workspace = LoadedWorkspace::load(&project).expect("load workspace");
        let dirs = JuxDirs::from_root(project.join("home")).expect("isolated cache");
        let lock = jux_resolver::resolve_workspace(&workspace, &dirs);
        if variant == "missing" {
            assert!(lock.is_err(), "unmatched classifier borrowed a version");
            continue;
        }
        let lock = lock.expect("resolve workspace");
        let lock =
            Lockfile::from_toml(&lock.to_toml().expect("serialize lock")).expect("reload lock");
        let graph = jux_resolver::restore_locked_module(
            &lock,
            &workspace.modules[0].id,
            &CasStore::new(dirs.cas_dir()),
        )
        .expect("restore lock");
        assert_eq!(names(&graph.runtime), [expected], "{bom} {variant}");
        if bom == "bom-a" && matches!(variant, "classified" | "test") {
            let extra_xml = if variant == "classified" {
                "<classifier>special</classifier>"
            } else {
                "<type>test-jar</type>"
            };
            let pom = project.join("pom.xml");
            fs::write(&pom, format!("<project><modelVersion>4.0.0</modelVersion><groupId>{group}</groupId><artifactId>root</artifactId><version>1</version><repositories><repository><id>fixture</id><url>{}</url></repository></repositories><dependencyManagement><dependencies>{}</dependencies></dependencyManagement><dependencies><dependency><groupId>{group}</groupId><artifactId>item</artifactId>{extra_xml}</dependency></dependencies></project>", file_url(&repo), edge(group, bom, "1", "<type>pom</type><scope>import</scope>"))).expect("write Maven project");
            let out = project.join("classpath");
            let status = Command::new(if cfg!(windows) { "mvn.cmd" } else { "mvn" })
                .args(["--batch-mode", "-f"])
                .arg(&pom)
                .arg(format!(
                    "-Dmaven.repo.local={}",
                    temp.path().join("m2").display()
                ))
                .arg(format!("-Dmdep.outputFile={}", out.display()))
                .arg("org.apache.maven.plugins:maven-dependency-plugin:3.6.1:build-classpath")
                .status()
                .expect("run Maven");
            assert!(status.success(), "Maven failed for {variant}");
            let classpath = fs::read_to_string(out).expect("read Maven classpath");
            let expected_maven: Vec<_> = std::env::split_paths(classpath.trim())
                .map(|path| {
                    path.file_name()
                        .expect("classpath filename")
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            assert_eq!(
                names(&graph.runtime),
                expected_maven,
                "Maven {variant} classpath"
            );
        }
    }
    let client = RepositoryClient::new(
        vec![Repository {
            id: "fixture".into(),
            url: file_url(&repo),
            releases: true,
            snapshots: false,
        }],
        temp.path().join("direct-cache"),
    )
    .expect("create client");
    let management = jux_maven::EffectivePomResolver::new(&client)
        .resolve(&jux_maven::ArtifactCoord {
            group: group.into(),
            artifact: "bom-a".into(),
            version: "1".into(),
        })
        .expect("resolve BOM")
        .dependency_management;
    for profile in [ResolutionProfile::MavenCompat, ResolutionProfile::PubGrub] {
        let request = ModuleRequest {
            id: "root".into(),
            dependencies: vec![dep(group, "parent", "1", "compile")],
            processors: vec![Dependency::External(MavenDependency {
                group: group.into(),
                artifact: "item".into(),
                kind: Some("test-jar".into()),
                ..MavenDependency::default()
            })],
            management: management.clone(),
            ..ModuleRequest::default()
        };
        let resolved = resolve_module(&client, profile, &request)
            .expect("resolve managed transitive and processor");
        assert_eq!(
            names(&resolved.graph.runtime),
            ["parent-1.jar", "item-3-tests.jar"]
        );
        assert_eq!(names(&resolved.graph.processor), ["item-3-tests.jar"]);
        let other = ModuleRequest {
            id: "root".into(),
            dependencies: vec![dep(group, "other-parent", "1", "compile")],
            management: management.clone(),
            ..ModuleRequest::default()
        };
        let resolved =
            resolve_module(&client, profile, &other).expect("resolve unrelated classifier");
        assert_eq!(
            names(&resolved.graph.runtime),
            ["other-parent-1.jar", "item-2-other.jar"]
        );
        let classified = ModuleRequest {
            id: "root".into(),
            dependencies: vec![Dependency::External(MavenDependency {
                group: group.into(),
                artifact: "item".into(),
                classifier: Some("special".into()),
                ..MavenDependency::default()
            })],
            management: management.clone(),
            ..ModuleRequest::default()
        };
        let resolved =
            resolve_module(&client, profile, &classified).expect("resolve classified variant");
        assert_eq!(names(&resolved.graph.runtime), ["item-2-special.jar"]);
    }
}

#[test]
fn one_lock_restores_all_supported_native_classifier_targets_offline() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    let group = "matrix.fixture";
    let dependency = edge(
        group,
        "native",
        "1",
        "<classifier>${os.detected.classifier}</classifier>",
    );
    publish(&repo, group, "platform", "1", &dependency);
    publish(&repo, group, "native", "1", "");
    let native = repo.join("matrix/fixture/native/1");
    let targets = [
        ("linux", "x86_64", "linux-x86_64"),
        ("linux", "aarch64", "linux-aarch_64"),
        ("macos", "x86_64", "osx-x86_64"),
        ("macos", "aarch64", "osx-aarch_64"),
        ("windows", "x86_64", "windows-x86_64"),
        ("windows", "aarch64", "windows-aarch_64"),
    ];
    for (_, _, classifier) in targets {
        let filename = format!("native-1-{classifier}.jar");
        fs::write(native.join(&filename), classifier).expect("write target artifact");
        fs::write(
            native.join(format!("{filename}.sha256")),
            Sha256Digest::hash(classifier.as_bytes()).to_string(),
        )
        .expect("write checksum");
    }
    publish(&repo, group, "shim", "1", "");
    fs::write(repo.join("matrix/fixture/platform/1/platform-1.pom"), format!(
        "<project><groupId>{group}</groupId><artifactId>platform</artifactId><version>1</version><dependencies>{dependency}</dependencies><profiles><profile><id>win-arm</id><activation><os><family>windows</family><arch>arm64</arch></os></activation><dependencies>{}</dependencies></profile></profiles></project>",
        edge(group, "shim", "1", "")
    )).expect("write platform POM");
    let project = temp.path().join("app");
    fs::create_dir(&project).expect("create project");
    fs::write(project.join("jux.toml"), format!("[package]\nname='app'\n[dependencies]\n'{group}:platform'='1'\n[[repositories]]\nid='fixture'\nurl='{}'\n", file_url(&repo))).expect("write project manifest");
    let workspace = LoadedWorkspace::load(&project).expect("load manifest");
    let dirs = JuxDirs::from_root(temp.path().join("home")).expect("isolated cache");
    let lock = jux_resolver::resolve_workspace(&workspace, &dirs).expect("resolve target matrix");
    let text = lock.to_toml().expect("serialize lock");
    let lock = Lockfile::from_toml(&text).expect("reload lock");
    fs::remove_dir_all(repo).expect("make original repository unavailable");
    let cas = CasStore::new(dirs.cas_dir());
    for (os, arch, classifier) in targets {
        let graph = jux_resolver::restore_locked_module_for_target(
            &lock,
            &workspace.modules[0].id,
            &cas,
            os,
            arch,
        )
        .expect("restore without repository");
        let mut expected = vec![
            "platform-1.jar".to_owned(),
            format!("native-1-{classifier}.jar"),
        ];
        if (os, arch) == ("windows", "aarch64") {
            expected.push("shim-1.jar".into());
        }
        assert_eq!(names(&graph.runtime), expected);
    }
}

#[test]
fn combined_os_profile_lock() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    let group = "matrix.fixture";
    publish(&repo, group, "platform", "1", "");
    publish(&repo, group, "shim", "1", "");
    fs::write(repo.join("matrix/fixture/platform/1/platform-1.pom"), format!(
        "<project><groupId>{group}</groupId><artifactId>platform</artifactId><version>1</version><profiles><profile><id>linux</id><activation><os><family>unix</family><name>Linux</name></os></activation><dependencies>{}</dependencies></profile></profiles></project>",
        edge(group, "shim", "1", "")
    )).expect("write platform POM");
    let project = temp.path().join("app");
    fs::create_dir(&project).expect("create project");
    fs::write(project.join("jux.toml"), format!("[package]\nname='app'\n[dependencies]\n'{group}:platform'='1'\n[[repositories]]\nid='fixture'\nurl='{}'\n", file_url(&repo))).expect("write project manifest");
    let workspace = LoadedWorkspace::load(&project).expect("load manifest");
    let dirs = JuxDirs::from_root(temp.path().join("home")).expect("isolated cache");
    let lock = jux_resolver::resolve_workspace(&workspace, &dirs).expect("resolve target matrix");
    let text = lock.to_toml().expect("serialize lock");
    let lock = Lockfile::from_toml(&text).expect("reload lock");
    fs::remove_dir_all(repo).expect("make original repository unavailable");
    let cas = CasStore::new(dirs.cas_dir());
    for (os, arch, expected) in [
        ("linux", "x86_64", vec!["platform-1.jar", "shim-1.jar"]),
        ("linux", "aarch64", vec!["platform-1.jar", "shim-1.jar"]),
        ("macos", "x86_64", vec!["platform-1.jar"]),
        ("macos", "aarch64", vec!["platform-1.jar"]),
        ("windows", "x86_64", vec!["platform-1.jar"]),
        ("windows", "aarch64", vec!["platform-1.jar"]),
    ] {
        let graph = jux_resolver::restore_locked_module_for_target(
            &lock,
            &workspace.modules[0].id,
            &cas,
            os,
            arch,
        )
        .expect("restore without repository");
        assert_eq!(names(&graph.runtime), expected, "target {os}/{arch}");
    }
}

#[test]
fn pubgrub_path_exclusions_leave_other_paths_to_the_same_artifact_intact() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    let group = "exclusion.fixture";
    publish(&repo, group, "leaf", "1", "");
    publish(&repo, group, "shared", "1", &edge(group, "leaf", "1", ""));
    publish(&repo, group, "left", "1", &edge(group, "shared", "1", ""));
    publish(&repo, group, "right", "1", &edge(group, "shared", "1", ""));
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
    let Dependency::External(mut left) = dep(group, "left", "1", "compile") else {
        unreachable!("external dependency fixture")
    };
    left.exclusions.push(jux_maven::ExclusionPattern {
        group: group.into(),
        artifact: "leaf".into(),
    });
    let mut request = ModuleRequest {
        dependencies: vec![Dependency::External(left)],
        ..ModuleRequest::default()
    };
    let resolve = |request: &ModuleRequest| {
        resolve_module(&client, ResolutionProfile::PubGrub, request)
            .expect("resolution")
            .graph
            .compile
    };
    assert_eq!(names(&resolve(&request)), ["left-1.jar", "shared-1.jar"]);
    request
        .dependencies
        .push(dep(group, "right", "1", "compile"));
    assert_eq!(
        names(&resolve(&request)),
        ["left-1.jar", "right-1.jar", "shared-1.jar", "leaf-1.jar"]
    );
}

#[test]
fn gradle_constraints_apply_to_other_branches_without_installing_artifacts() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let repo = temp.path().join("repo");
    let group = "gradle.fixture";
    for name in ["platform", "alternate", "selected"] {
        publish(&repo, group, name, "1", "");
    }
    publish(
        &repo,
        group,
        "consumer",
        "1",
        &edge(group, "selected", "1", ""),
    );
    let variant = |name, constraints, capabilities| {
        let path = repo
            .join("gradle/fixture")
            .join(name)
            .join("1")
            .join(format!("{name}-1.module"));
        fs::write(path, format!(r#"{{"formatVersion":"1.1","variants":[{{"name":"apiElements","attributes":{{"org.gradle.usage":"java-api"}},"dependencyConstraints":{constraints},"capabilities":{capabilities}}}]}}"#)).expect("write Gradle variant");
    };
    let capability = r#"[{"group":"gradle.fixture","name":"logging","version":"1"}]"#;
    variant(
        "platform",
        r#"[{"group":"gradle.fixture","module":"selected","version":{"strictly":"2"}}]"#,
        capability,
    );
    variant("alternate", "[]", capability);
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
    let mut request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![dep(group, "platform", "1", "compile")],
        ..ModuleRequest::default()
    };
    let solve =
        |request: &ModuleRequest| resolve_module(&client, ResolutionProfile::PubGrub, request);
    let graph = solve(&request)
        .expect("a constraint alone does not pull its target")
        .graph;
    assert_eq!(names(&graph.compile), ["platform-1.jar"]);
    request
        .dependencies
        .push(dep(group, "consumer", "1", "compile"));
    let error = solve(&request)
        .expect_err("conflicting version must fail")
        .to_string();
    assert!(
        error.contains("version constraint for gradle.fixture:selected"),
        "{error}"
    );
    request.dependencies.pop();
    request
        .dependencies
        .push(dep(group, "alternate", "1", "compile"));
    let error = solve(&request)
        .expect_err("conflicting capability must fail")
        .to_string();
    assert!(
        error.contains("capability gradle.fixture:logging"),
        "{error}"
    );
}

fn artifact_identity_fixture(root: &Path) -> (LoadedWorkspace, Lockfile) {
    let a = root.join("repo-a");
    let b = root.join("repo-b");
    let group = "artifact.identity.fixture";
    publish(&a, group, "item", "1", "");
    let b_dir = b.join("artifact/identity/fixture/item/1");
    fs::create_dir_all(&b_dir).expect("create second repository");
    for (name, bytes) in [
        ("item-1.zip", b"zip bytes".as_slice()),
        ("item-1-special.jar", b"classified bytes".as_slice()),
    ] {
        let path = b_dir.join(name);
        fs::write(&path, bytes).expect("write artifact");
        fs::write(
            format!("{}.sha256", path.display()),
            Sha256Digest::hash(bytes).to_string(),
        )
        .expect("write checksum");
    }
    let project = root.join("project");
    fs::create_dir(&project).expect("create workspace");
    fs::write(project.join("jux.toml"), format!("[workspace]\nmembers=['jar', 'zip', 'classified']\n[[repositories]]\nid='a'\nurl='{}'\n[[repositories]]\nid='b'\nurl='{}'\n", file_url(&a), file_url(&b))).expect("write workspace");
    for (module, extra) in [
        ("jar", ""),
        ("zip", ", ext='zip'"),
        ("classified", ", classifier='special'"),
    ] {
        let dir = project.join(module);
        fs::create_dir(&dir).expect("create module");
        fs::write(dir.join("jux.toml"), format!("[package]\nname='{module}'\n[dependencies]\n'{group}:item'={{ version='1'{extra} }}\n")).expect("write module");
    }
    let workspace = LoadedWorkspace::load(&project).expect("load workspace");
    let dirs = JuxDirs::from_root(root.join("resolve-home")).expect("isolated cache");
    let lock = jux_resolver::resolve_workspace(&workspace, &dirs).expect("resolve workspace");
    let lock = Lockfile::from_toml(&lock.to_toml().expect("serialize lock")).expect("reload lock");
    (workspace, lock)
}

#[test]
fn artifact_identity_extensions_restore_selected_files() {
    let temp = tempfile::tempdir().expect("fixture");
    let (_, lock) = artifact_identity_fixture(temp.path());
    let dirs = JuxDirs::from_root(temp.path().join("resolve-home")).expect("cache");
    let cas = CasStore::new(dirs.cas_dir());
    for (module, filename) in [
        ("jar", "item-1.jar"),
        ("zip", "item-1.zip"),
        ("classified", "item-1-special.jar"),
    ] {
        let graph =
            jux_resolver::restore_locked_module(&lock, module, &cas).expect("restore module");
        assert_eq!(names(&graph.compile), [filename], "{module}");
        assert_eq!(names(&graph.runtime), [filename], "{module}");
    }
}

#[test]
fn artifact_identity_origin_replays_from_each_repository() {
    let temp = tempfile::tempdir().expect("fixture");
    let (workspace, lock) = artifact_identity_fixture(temp.path());
    let repositories = jux_resolver::configured_repositories(&workspace);
    let dirs = JuxDirs::from_root(temp.path().join("cold-home")).expect("isolated cold cache");
    jux_resolver::ensure_locked_artifacts(&lock, &dirs, false, &repositories)
        .expect("replay both repositories");
    jux_resolver::ensure_locked_artifacts(&lock, &dirs, true, &repositories)
        .expect("replay offline");
    let cas = CasStore::new(dirs.cas_dir());
    for (module, filename, bytes) in [
        ("jar", "item-1.jar", b"jar item 1".as_slice()),
        ("zip", "item-1.zip", b"zip bytes".as_slice()),
        (
            "classified",
            "item-1-special.jar",
            b"classified bytes".as_slice(),
        ),
    ] {
        let graph =
            jux_resolver::restore_locked_module(&lock, module, &cas).expect("restore cold fill");
        assert_eq!(names(&graph.runtime), [filename], "{module}");
        match &graph.runtime[0] {
            ResolvedEntry::ExternalJar { digest, .. } => {
                assert_eq!(*digest, Sha256Digest::hash(bytes));
            }
            ResolvedEntry::ModuleOutput { .. } => panic!("expected artifact"),
        }
    }
    let classified = temp
        .path()
        .join("repo-b/artifact/identity/fixture/item/1/item-1-special.jar");
    fs::write(&classified, b"tampered").expect("corrupt classified artifact");
    let corrupt = JuxDirs::from_root(temp.path().join("corrupt-home")).expect("empty cache");
    assert!(
        jux_resolver::ensure_locked_artifacts(&lock, &corrupt, false, &repositories).is_err(),
        "checksum mismatch must fail"
    );
    fs::remove_file(classified).expect("remove classified artifact");
    let empty = JuxDirs::from_root(temp.path().join("missing-home")).expect("empty cache");
    assert!(
        jux_resolver::ensure_locked_artifacts(&lock, &empty, false, &repositories).is_err(),
        "missing artifact must fail"
    );
}

fn variant_fixture(root: &Path) -> (RepositoryClient, &'static str) {
    let repo = root.join("repo");
    let group = "demo";
    let version = "1.0.0";
    publish(&repo, group, "lib", version, "");
    let dir = repo.join("demo/lib").join(version);
    let write_variant = |name: &str, bytes: &[u8]| -> String {
        fs::write(dir.join(name), bytes).expect("write variant artifact");
        let digest = Sha256Digest::hash(bytes).to_string();
        fs::write(dir.join(format!("{name}.sha256")), &digest).expect("write checksum");
        digest
    };
    let android = write_variant("lib-android-1.0.0.jar", b"android");
    let sources = write_variant("lib-sources-1.0.0.jar", b"sources");
    let test_fixtures = write_variant("lib-test-fixtures-1.0.0.jar", b"test-fixtures");
    let jdk21 = write_variant("lib-jdk21-1.0.0.jar", b"jdk21");
    let jre = write_variant("lib-jre-1.0.0.jar", b"jre");
    write_variant("lib-1.0.0-linux-x86_64.jar", b"linux-x86_64");
    let module = format!(
        r#"{{"formatVersion":"1.1","variants":[
{{"name":"androidApiElements","attributes":{{"org.gradle.usage":"java-api","org.gradle.jvm.environment":"android"}},"files":[{{"name":"lib-android-1.0.0.jar","url":"lib-android-1.0.0.jar","sha256":"{android}"}}]}},
{{"name":"sourcesElements","attributes":{{"org.gradle.usage":"java-runtime","org.gradle.category":"documentation"}},"files":[{{"name":"lib-sources-1.0.0.jar","url":"lib-sources-1.0.0.jar","sha256":"{sources}"}}]}},
{{"name":"testFixturesApiElements","attributes":{{"org.gradle.usage":"java-api","org.gradle.category":"library"}},"capabilities":[{{"group":"demo","name":"lib-test-fixtures","version":"1.0.0"}}],"files":[{{"name":"lib-test-fixtures-1.0.0.jar","url":"lib-test-fixtures-1.0.0.jar","sha256":"{test_fixtures}"}}]}},
{{"name":"jdk21ApiElements","attributes":{{"org.gradle.usage":"java-api","org.gradle.category":"library","org.gradle.jvm.environment":"standard-jvm","org.gradle.jvm.version":21}},"files":[{{"name":"lib-jdk21-1.0.0.jar","url":"lib-jdk21-1.0.0.jar","sha256":"{jdk21}"}}]}},
{{"name":"jreApiElements","attributes":{{"org.gradle.usage":"java-api","org.gradle.category":"library","org.gradle.jvm.environment":"standard-jvm","org.gradle.jvm.version":"11"}},"files":[{{"name":"lib-jre-1.0.0.jar","url":"lib-jre-1.0.0.jar","sha256":"{jre}"}}]}}
]}}"#
    );
    fs::write(dir.join("lib-1.0.0.module"), module).expect("write Gradle metadata");
    let client = RepositoryClient::new(
        vec![Repository {
            id: "fixture".into(),
            url: file_url(&repo),
            releases: true,
            snapshots: false,
        }],
        root.join("cache"),
    )
    .expect("create client");
    (client, group)
}

#[test]
fn pubgrub_disambiguates_android_docs_test_fixtures_and_jvm_version_variants() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let (client, group) = variant_fixture(temp.path());
    let resolve = |target_release: Option<u16>| {
        let request = ModuleRequest {
            id: "root".into(),
            dependencies: vec![dep(group, "lib", "1.0.0", "compile")],
            target_release,
            ..ModuleRequest::default()
        };
        resolve_module(&client, ResolutionProfile::PubGrub, &request)
            .expect("resolve Gradle variants")
            .graph
    };
    let release17 = resolve(Some(17));
    assert_eq!(names(&release17.compile), ["lib-jre-1.0.0.jar"]);
    assert_eq!(
        names(&release17.runtime),
        ["lib-1.0.0.jar"],
        "documentation-only runtime variant must fall back to the POM"
    );
    let release21 = resolve(Some(21));
    assert_eq!(names(&release21.compile), ["lib-jdk21-1.0.0.jar"]);
    let unspecified = resolve(None);
    assert_eq!(names(&unspecified.compile), ["lib-jre-1.0.0.jar"]);
    for (index, (compile, expected)) in [
        ("[compile]\nrelease='17'", "lib-jre-1.0.0.jar"),
        ("[compile]\ntarget='21'", "lib-jdk21-1.0.0.jar"),
    ]
    .into_iter()
    .enumerate()
    {
        let project = temp.path().join(format!("project-{index}"));
        fs::create_dir(&project).expect("create project");
        fs::write(
            project.join("jux.toml"),
            format!(
                "[package]\nname='app'\n{compile}\n[dependencies]\n'demo:lib'='1.0.0'\n[[repositories]]\nid='fixture'\nurl='{}'\n",
                file_url(&temp.path().join("repo"))
            ),
        )
        .expect("write manifest");
        let workspace = LoadedWorkspace::load(&project).expect("load workspace");
        let dirs =
            JuxDirs::from_root(temp.path().join(format!("home-{index}"))).expect("isolated cache");
        let lock = jux_resolver::resolve_workspace(&workspace, &dirs).expect("resolve workspace");
        let lock =
            Lockfile::from_toml(&lock.to_toml().expect("serialize lock")).expect("reload lock");
        let graph = jux_resolver::restore_locked_module(
            &lock,
            &workspace.modules[0].id,
            &CasStore::new(dirs.cas_dir()),
        )
        .expect("restore lock");
        assert_eq!(names(&graph.compile), [expected], "manifest {compile}");
    }
}

#[test]
fn pubgrub_preserves_explicit_classifier_over_default_gradle_variant_files() {
    let temp = tempfile::tempdir().expect("create fixture directory");
    let (client, group) = variant_fixture(temp.path());
    let request = ModuleRequest {
        id: "root".into(),
        dependencies: vec![Dependency::External(MavenDependency {
            group: group.into(),
            artifact: "lib".into(),
            version: Some("1.0.0".into()),
            scope: Some("compile".into()),
            classifier: Some("linux-x86_64".into()),
            ..MavenDependency::default()
        })],
        target_release: Some(17),
        ..ModuleRequest::default()
    };
    let resolved = resolve_module(&client, ResolutionProfile::PubGrub, &request)
        .expect("resolve classified artifact");
    assert_eq!(
        names(&resolved.graph.compile),
        ["lib-1.0.0-linux-x86_64.jar"]
    );
}
