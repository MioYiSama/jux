//! Integration tests for project manifests, workspaces, and lockfiles.
use jux_manifest::{
    LoadedWorkspace, LockArtifact, LockModule, LockPackage, Lockfile, Manifest, ResolutionProfile,
    ScriptHeader, has_project_or_workspace_manifest,
};
use std::fs;

#[test]
fn declaration_order_defaults_and_toolchain_aliases() {
    let manifest = Manifest::from_toml(
        r#"
        toolchain = "temurin-21"
        [dependencies]
        "z:z" = "1"
        "a:a" = { version = "2", classifier = "tests", exclusions = ["x:y"] }
        [fmt]
        style = "google"
        [lint.rules]
        "x/y" = "warn"
    "#,
    )
    .expect("test setup or parsing should succeed");
    assert_eq!(
        manifest
            .dependencies
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["z:z", "a:a"]
    );
    assert_eq!(
        manifest
            .toolchain
            .expect("test setup or parsing should succeed")
            .java
            .as_deref(),
        Some("temurin-21")
    );
    assert_eq!(manifest.compile.encoding, "UTF-8");
    assert_eq!(manifest.sources.test_resources, ["src/test/resources"]);
    let manifest = Manifest::from_toml("[toolchain]\njdk = '21'\n")
        .expect("test setup or parsing should succeed");
    assert_eq!(
        manifest
            .toolchain
            .expect("test setup or parsing should succeed")
            .java
            .as_deref(),
        Some("21")
    );
    assert!(
        !has_project_or_workspace_manifest("[fmt]\nstyle='google'")
            .expect("test setup or parsing should succeed")
    );
    assert!(
        has_project_or_workspace_manifest("[workspace]\nmembers=[]")
            .expect("test setup or parsing should succeed")
    );
}

#[test]
fn repository_credentials_are_rejected_in_all_forms() {
    for text in [
        "[[repositories]]\nid='a'\nurl='https://user:secret@example.com'",
        "repositories = [{id='a', url='https://example.com', token='secret'}]",
    ] {
        let error = Manifest::from_toml(text)
            .expect_err("invalid input should be rejected")
            .to_string();
        assert!(error.contains("credentials"), "{error}");
    }
    assert!(
        Manifest::from_toml("[[repositories]]\nid='a'\nurl='https://example.com/path@x'").is_ok()
    );
}

#[test]
fn lock_sorting_does_not_reorder_search_paths() {
    let lock = Lockfile {
        resolver: ResolutionProfile::MavenCompat,
        manifest_hash: "sha256:abc".into(),
        package: vec![
            LockPackage {
                id: "z".into(),
                group: "z".into(),
                artifact: "a".into(),
                version: "1".into(),
                artifacts: vec![LockArtifact {
                    ext: "jar".into(),
                    sha256: "abc".into(),
                    size: 1,
                    ..Default::default()
                }],
                ..Default::default()
            },
            LockPackage {
                id: "a".into(),
                group: "a".into(),
                artifact: "a".into(),
                version: "1".into(),
                ..Default::default()
            },
        ],
        module: vec![
            LockModule {
                id: "b".into(),
                compile: vec!["pkg:z".into(), "module:a".into(), "pkg:a".into()],
                ..Default::default()
            },
            LockModule {
                id: "a".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let text = lock
        .to_toml()
        .expect("test setup or parsing should succeed");
    let parsed = Lockfile::from_toml(&text).expect("test setup or parsing should succeed");
    assert_eq!(parsed.package[0].id, "a");
    assert_eq!(parsed.module[0].id, "a");
    assert_eq!(parsed.module[1].compile, ["pkg:z", "module:a", "pkg:a"]);
    assert_eq!(parsed.resolver, ResolutionProfile::MavenCompat);
    assert!(Lockfile::from_toml(&text.replace("version = 1", "version = 2")).is_err());
}

#[test]
fn lock_artifact_origin_round_trips_and_old_locks_load() {
    let mut lock = Lockfile {
        package: vec![LockPackage {
            id: "g:a:1".into(),
            artifacts: vec![LockArtifact {
                ext: "jar".into(),
                sha256: "abc".into(),
                source: Some("https://example.com/repo".into()),
                repository_id: Some("alternate".into()),
                ..LockArtifact::default()
            }],
            ..LockPackage::default()
        }],
        ..Lockfile::default()
    };
    let text = lock.to_toml().expect("serialize origin");
    assert_eq!(Lockfile::from_toml(&text).expect("reload origin"), lock);
    lock.package[0].artifacts[0].source = None;
    lock.package[0].artifacts[0].repository_id = None;
    let old = lock.to_toml().expect("serialize legacy artifact");
    assert_eq!(
        Lockfile::from_toml(&old).expect("load legacy artifact"),
        lock
    );
}

#[test]
fn script_header_parsing_and_credentials() {
    let source = "/// jux\n/// java = '29'\n/// dependencies = [\n///   'g:a:1',\n/// ]\n///\nvoid main() {}\n";
    let header = ScriptHeader::parse(source)
        .expect("test setup or parsing should succeed")
        .expect("test setup or parsing should succeed");
    assert_eq!(header.dependencies, ["g:a:1"]);
    assert_eq!(header.java.as_deref(), Some("29"));
    assert!(
        ScriptHeader::parse("void main() {}\n")
            .expect("test setup or parsing should succeed")
            .is_none()
    );
    assert!(ScriptHeader::parse("/// jux\n/// java='29'\nvoid main() {}\n").is_err());
    assert!(
        ScriptHeader::parse(
            "/// jux\n/// repositories=[{id='x',url='https://u:p@example.com'}]\n///\n"
        )
        .is_err()
    );
}

#[test]
fn in_memory_manifest_uses_the_supplied_root() {
    let dir = tempfile::tempdir().expect("test setup or parsing should succeed");
    let manifest = Manifest::from_toml("[package]\nname='script'\n[dependencies]\n'g:a'='1'\n")
        .expect("test setup or parsing should succeed");
    let workspace = LoadedWorkspace::from_manifest(dir.path(), manifest)
        .expect("test setup or parsing should succeed");
    assert_eq!(
        workspace.root,
        fs::canonicalize(dir.path()).expect("test setup or parsing should succeed")
    );
    assert_eq!(workspace.modules[0].id, "script");
    assert_eq!(
        workspace.modules[0].manifest.dependencies["g:a"]
            .version
            .as_deref(),
        Some("1")
    );
}

#[test]
fn workspace_inheritance_graph_and_hash_normalization() {
    let dir = tempfile::tempdir().expect("test setup or parsing should succeed");
    let root = dir.path();
    fs::create_dir_all(root.join("modules/a")).expect("test setup or parsing should succeed");
    fs::create_dir_all(root.join("modules/b")).expect("test setup or parsing should succeed");
    let workspace = "[workspace]\nmembers=['modules/*']\n[workspace.toolchain]\njava='21'\n[workspace.dependencies]\n'g:b'={path='modules/b'}\n";
    fs::write(root.join("jux.toml"), workspace).expect("test setup or parsing should succeed");
    fs::write(root.join("modules/a/jux.toml"), "toolchain={workspace=true}\n[package]\ngroup='g'\nname='a'\n[dependencies]\n'g:b'={workspace=true}\n").expect("test setup or parsing should succeed");
    fs::write(
        root.join("modules/b/jux.toml"),
        "[package]\ngroup='g'\nname='b'\n",
    )
    .expect("test setup or parsing should succeed");
    let loaded = LoadedWorkspace::load(&root.join("modules/a"))
        .expect("test setup or parsing should succeed");
    assert_eq!(
        loaded
            .modules
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["g:a", "g:b"]
    );
    assert_eq!(
        loaded
            .topological_order()
            .expect("test setup or parsing should succeed"),
        [1, 0]
    );
    assert_eq!(
        loaded.modules[0]
            .manifest
            .toolchain
            .as_ref()
            .expect("test setup or parsing should succeed")
            .java
            .as_deref(),
        Some("21")
    );
    let first = loaded.manifest_hash();
    fs::write(root.join("jux.toml"), format!("# comment\n{workspace}\n"))
        .expect("test setup or parsing should succeed");
    assert_eq!(
        first,
        LoadedWorkspace::load(root)
            .expect("test setup or parsing should succeed")
            .manifest_hash()
    );
    fs::write(
        root.join("modules/b/jux.toml"),
        "[package]\ngroup='g'\nname='b'\n[dependencies]\n'g:a'={path='../a'}\n",
    )
    .expect("test setup or parsing should succeed");
    let error = LoadedWorkspace::load(root)
        .expect_err("invalid input should be rejected")
        .to_string();
    assert!(error.contains("g:a -> g:b -> g:a"), "{error}");
}
