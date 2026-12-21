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
fn manifest_detection_accepts_inline_tables() {
    for text in [
        "package = { name = 'app' }",
        "workspace = { members = ['app'] }",
        "[package]\nname = 'app'",
    ] {
        assert!(
            has_project_or_workspace_manifest(text).expect("valid TOML"),
            "{text}"
        );
    }
    for text in [
        "",
        "# only a comment\n",
        "[dependencies]",
        "workspace = {}",
        "package = 'not a table'",
    ] {
        assert!(
            !has_project_or_workspace_manifest(text).expect("valid TOML"),
            "{text}"
        );
    }
    assert!(has_project_or_workspace_manifest("package = {").is_err());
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
        manifest_hash: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .into(),
        package: vec![
            LockPackage {
                id: "z".into(),
                group: "z".into(),
                artifact: "a".into(),
                version: "1".into(),
                artifacts: vec![LockArtifact {
                    ext: "jar".into(),
                    sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                        .into(),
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
        manifest_hash: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .into(),
        package: vec![LockPackage {
            id: "g:a:1".into(),
            artifacts: vec![LockArtifact {
                ext: "jar".into(),
                sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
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

fn manifest_hash_text(text: &str) -> String {
    let dir = tempfile::tempdir().expect("test setup or parsing should succeed");
    let manifest = Manifest::from_toml(text).expect("test setup or parsing should succeed");
    LoadedWorkspace::from_manifest(dir.path(), manifest)
        .expect("test setup or parsing should succeed")
        .manifest_hash()
        .to_string()
}

#[test]
fn manifest_hash_ignores_tasks_compile_flags_and_package_metadata() {
    let base = r#"
        [package]
        group = "g"
        name = "app"
        version = "1.0.0"
        description = "original description"
        license = "MIT"
        main = "g.Main"

        [compile]
        release = "21"
        source = "17"
        target = "17"
        encoding = "UTF-8"
        parameters = false
        args = []

        [toolchain]
        java = "21"

        [sources]
        main = ["src/main/java"]

        [test]
        pure = false
        jvm-args = ["-Xmx256m"]

        [tasks.build]
        run = "echo build"

        [fmt]
        style = "google"

        [lint.rules]
        "x/y" = "warn"

        [dependencies]
        "g:lib" = "1.0"
    "#;
    let edited = r#"
        [package]
        group = "g"
        name = "app"
        version = "1.0.0"
        description = "edited description"
        license = "Apache-2.0"
        main = "g.Other"

        [compile]
        release = "21"
        source = "11"
        target = "17"
        encoding = "US-ASCII"
        parameters = true
        args = ["-g", "-Xlint"]

        [toolchain]
        java = "17"

        [sources]
        main = ["src"]

        [test]
        pure = true
        jvm-args = ["-Xss1m"]

        [tasks.build]
        run = "echo edited"

        [tasks.check]
        depends = ["build"]

        [fmt]
        style = "aosp"

        [lint.rules]
        "x/y" = "off"

        [dependencies]
        "g:lib" = "1.0"
    "#;
    let base_hash = manifest_hash_text(base);
    assert_eq!(base_hash, manifest_hash_text(edited));
    let release_changed = base.replace("release = \"21\"", "release = \"17\"");
    assert_ne!(base_hash, manifest_hash_text(&release_changed));
    let target_changed = base.replace("target = \"17\"", "target = \"11\"");
    assert_ne!(base_hash, manifest_hash_text(&target_changed));
}

#[test]
fn manifest_hash_tracks_dependency_order_versions_exclusions_and_resolver_profile() {
    let base = r#"
        [package]
        name = "app"

        [dependencies]
        "g:a" = "1"
        "g:b" = "2"
    "#;
    let base_hash = manifest_hash_text(base);
    assert_ne!(
        base_hash,
        manifest_hash_text(&base.replace("\"g:a\" = \"1\"", "\"g:a\" = \"1.1\""))
    );
    assert_ne!(
        base_hash,
        manifest_hash_text(
            r#"
            [package]
            name = "app"

            [dependencies]
            "g:b" = "2"
            "g:a" = "1"
            "#
        )
    );
    assert_ne!(
        base_hash,
        manifest_hash_text(&base.replace(
            "\"g:a\" = \"1\"",
            "\"g:a\" = { version = \"1\", exclusions = [\"x:y\"] }"
        ))
    );
    assert_ne!(
        base_hash,
        manifest_hash_text(&format!(
            "{base}\n[workspace]\nresolver = \"maven-compat\"\n"
        ))
    );
    assert_ne!(
        base_hash,
        manifest_hash_text(&format!(
            "{base}\n[[repositories]]\nid = \"fixture\"\nurl = \"https://example.com/repo\"\n"
        ))
    );
    let shared = r#"
        [package]
        name = "app"

        [workspace]
        [workspace.dependencies]
        "g:shared" = "1"

        [dependencies]
        "g:a" = "1"
        "g:b" = "2"
    "#;
    assert_ne!(
        manifest_hash_text(shared),
        manifest_hash_text(&shared.replace("\"g:shared\" = \"1\"", "\"g:shared\" = \"2\""))
    );
}

#[test]
fn accepts_documented_manifest_keys_and_keeps_fmt_and_lint_opaque() {
    Manifest::from_toml(
        r#"
        [package]
        group = "g"
        name = "app"
        version = "1.0.0"
        description = "description"
        license = "MIT"
        main = "g.Main"

        [toolchain]
        java = "21"
        vendor = "temurin"
        preview = false
        jux = ">=1.0, <2.0"
        workspace = false

        [compile]
        release = "21"
        source = "17"
        target = "17"
        encoding = "UTF-8"
        parameters = true
        args = ["-Xlint"]

        [sources]
        main = ["src/main/java"]
        resources = ["src/main/resources"]
        test = ["src/test/java"]
        test-resources = ["src/test/resources"]

        [test]
        pure = true
        env-allowlist = ["HOME"]
        jvm-args = ["-Xmx1g"]

        [tasks.build]
        depends = []
        inputs = []
        outputs = []
        run = "echo build"
        cwd = "."
        env = { KEY = "value" }

        [[repositories]]
        id = "fixture"
        url = "https://example.com/repo"
        releases = true
        snapshots = false

        [dependencies]
        "g:a" = "1.0"
        "g:b" = { version = "1", classifier = "tests", ext = "jar", exclusions = ["x:y"], optional = true, path = "modules/b", cache = "local", extra-inputs = ["x"] }

        [provided-dependencies]
        "g:p" = "1"

        [runtime-dependencies]
        "g:r" = "1"

        [test-dependencies]
        "g:t" = "1"

        [boms]
        "g:bom" = "1"

        [annotation-processors]
        "g:ap" = { version = "1", extra-inputs = ["generated"] }

        [workspace]
        members = []
        exclude = []
        resolver = "pubgrub"
        boms = {}

        [workspace.toolchain]
        java = "21"
        jux = ">=1.0, <2.0"

        [workspace.dependencies]
        "g:shared" = { version = "1", workspace = true }

        [fmt]
        style = "google"

        [lint.rules]
        "x/y" = "warn"
        "#,
    )
    .expect("documented manifest fields with opaque fmt and lint tables should parse");
}

#[test]
fn rejects_unknown_keys_across_all_sections_while_allowing_fmt_and_lint() {
    for (text, needle) in [
        ("relase = \"21\"", "relase"),
        ("[compil]\nrelease = \"21\"", "compil"),
        ("[compile]\nrelase = \"21\"", "compile.relase"),
        ("[package]\ngroup = \"g\"\nbogus = true", "package.bogus"),
        (
            "[toolchain]\njava = \"21\"\nrelase = \"21\"",
            "toolchain.relase",
        ),
        ("[sources]\ntest_resource = []", "sources.test_resource"),
        ("[test]\nenv_allowlist = []", "test.env_allowlist"),
        ("[tasks.build]\nrun = \"x\"\nbogus = 1", "tasks.build.bogus"),
        (
            "[[repositories]]\nid = \"x\"\nurl = \"https://example.com\"\nbogus = 1",
            "repositories[0].bogus",
        ),
        ("[workspace]\nmember = []", "workspace.member"),
        (
            "[workspace.toolchain]\njava = \"21\"\nrelase = \"21\"",
            "workspace.toolchain.relase",
        ),
        (
            "[workspace.dependencies]\n\"a:b\" = { version = \"1\", exlusions = [] }",
            "workspace.dependencies[\"a:b\"].exlusions",
        ),
        (
            "[workspace.boms]\n\"a:b\" = { version = \"1\", extra_inputs = [] }",
            "workspace.boms[\"a:b\"].extra_inputs",
        ),
        (
            "[dependencies]\n\"a:b\" = { version = \"1.0\", exlusions = [] }",
            "dependencies[\"a:b\"].exlusions",
        ),
        (
            "[provided-dependencies]\n\"a:b\" = { version = \"1.0\", exlusions = [] }",
            "provided-dependencies[\"a:b\"].exlusions",
        ),
        (
            "[runtime-dependencies]\n\"a:b\" = { version = \"1.0\", exlusions = [] }",
            "runtime-dependencies[\"a:b\"].exlusions",
        ),
        (
            "[test-dependencies]\n\"a:b\" = { version = \"1.0\", exlusions = [] }",
            "test-dependencies[\"a:b\"].exlusions",
        ),
        (
            "[boms]\n\"a:b\" = { version = \"1.0\", exlusions = [] }",
            "boms[\"a:b\"].exlusions",
        ),
        (
            "[annotation-processors]\n\"a:b\" = { version = \"1.0\", extra_inputs = [\"x\"] }",
            "annotation-processors[\"a:b\"].extra_inputs",
        ),
        ("fmt = \"google\"", "fmt"),
        ("lint = []", "lint"),
        ("[workspace]\nlint = []", "workspace.lint"),
    ] {
        let error = Manifest::from_toml(text)
            .expect_err("unknown manifest keys should be rejected")
            .to_string();
        assert!(
            error.contains(needle),
            "expected {needle:?} in error for {text:?}: {error}"
        );
        assert!(
            error.contains("unknown manifest key") || error.contains("must be a table"),
            "{text:?}: {error}"
        );
        assert!(
            !error.contains("hint: use top-level [fmt] or .editorconfig"),
            "unexpected fmt hint for {text:?}: {error}"
        );
    }

    for text in [
        "[workspace]\nfmt = { style = \"google\" }",
        "[workspace]\nfmt = \"google\"",
    ] {
        let error = Manifest::from_toml(text)
            .expect_err("workspace fmt should be rejected with a hint")
            .to_string();
        assert!(
            error.contains("workspace.fmt: unknown manifest key"),
            "{error}"
        );
        assert!(
            error.ends_with("\nhint: use top-level [fmt] or .editorconfig"),
            "{error}"
        );
    }

    let error = Manifest::from_toml(
        "repositories = [{ id = \"x\", url = \"https://example.com\", token = \"REDACTED\" }]",
    )
    .expect_err("repository credentials should still be rejected")
    .to_string();
    assert!(error.contains("credentials are not permitted"), "{error}");
}

#[test]
fn enforces_toolchain_jux_version_constraints() {
    let version = env!("CARGO_PKG_VERSION");
    let series = concat!(
        env!("CARGO_PKG_VERSION_MAJOR"),
        ".",
        env!("CARGO_PKG_VERSION_MINOR")
    );
    for req in ["~1.0.0", "=1.0.0", "=1.0"] {
        for table in ["toolchain", "workspace.toolchain"] {
            let text = format!("[{table}]\njux = \"{req}\"\n");
            let error = Manifest::from_toml(&text).expect_err("1.0-only constraint");
            assert!(
                error
                    .to_string()
                    .contains(&format!("{table}.jux: requires jux {req}")),
                "{error}"
            );
        }
    }
    for req in [
        "1.0",
        "1.0.0",
        ">=1.0, <2.0",
        "^1.0",
        &format!("~{version}"),
        &format!("={version}"),
        &format!("={series}"),
    ] {
        let text = format!("[toolchain]\njux = \"{req}\"\n");
        Manifest::from_toml(&text).unwrap_or_else(|error| panic!("{req}: {error}"));
        let text = format!("[workspace.toolchain]\njux = \"{req}\"\n");
        Manifest::from_toml(&text).unwrap_or_else(|error| panic!("workspace {req}: {error}"));
    }
    let error = Manifest::from_toml("[toolchain]\njux = \">=99.0\"\n")
        .expect_err("unsatisfied jux requirement should be rejected")
        .to_string();
    assert!(
        error.contains(&format!(
            "toolchain.jux: requires jux >=99.0, but running jux {version}"
        )),
        "{error}"
    );
    let error = Manifest::from_toml("[workspace.toolchain]\njux = \">=99.0\"\n")
        .expect_err("unsatisfied workspace jux requirement should be rejected")
        .to_string();
    assert!(
        error.contains("workspace.toolchain.jux: requires jux >=99.0"),
        "{error}"
    );
    let error = Manifest::from_toml("[toolchain]\njux = \"invalid\"\n")
        .expect_err("malformed jux requirement should be rejected")
        .to_string();
    assert!(error.contains("toolchain.jux"), "{error}");
    assert!(error.contains("expected"), "{error}");
}

#[test]
fn lockfile_v1_is_strict_and_validates_hashes() {
    let digest = "a".repeat(64);
    let valid =
        format!("version = 1\nresolver = \"pubgrub\"\nmanifest-hash = \"sha256:{digest}\"\n");
    let lock = Lockfile::from_toml(&valid).expect("minimal valid lockfile");
    assert_eq!(lock.version, 1);
    for (text, needle) in [
        (
            format!("version = 2\nresolver = \"pubgrub\"\nmanifest-hash = \"sha256:{digest}\"\n"),
            "version: unsupported lockfile version 2",
        ),
        (
            format!("version = 0\nresolver = \"pubgrub\"\nmanifest-hash = \"sha256:{digest}\"\n"),
            "version: unsupported lockfile version 0",
        ),
        (
            "version = 1\nresolver = \"pubgrub\"\nmanifest-hash = \"abc\"\n".into(),
            "manifest-hash",
        ),
        (
            format!(
                "version = 1\nresolver = \"pubgrub\"\nmanifest-hash = \"{}\"\n",
                "A".repeat(64)
            ),
            "manifest-hash",
        ),
        (
            format!(
                "version = 1\nresolver = \"pubgrub\"\nmanifest-hash = \"sha256:{}\"\n",
                "a".repeat(63)
            ),
            "manifest-hash",
        ),
        (format!("{valid}bogus = 1\n"), "bogus"),
        (
            format!(
                "{valid}[[package]]\nid = \"g:a:1\"\ngroup = \"g\"\nartifact = \"a\"\nversion = \"1\"\nsource = \"https://example.com\"\nbogus = 1\n"
            ),
            "bogus",
        ),
        (
            format!(
                "{valid}[[package]]\nid = \"g:a:1\"\ngroup = \"g\"\nartifact = \"a\"\nversion = \"1\"\nsource = \"https://example.com\"\nartifacts = [{{ ext = \"jar\", sha256 = \"{digest}\", size = 1, bogus = 1 }}]\n"
            ),
            "bogus",
        ),
        (
            format!("{valid}[[module]]\nid = \"app\"\nbogus = []\n"),
            "bogus",
        ),
    ] {
        let error = Lockfile::from_toml(&text)
            .expect_err("invalid lockfile must be rejected")
            .to_string();
        assert!(error.contains(needle), "expected {needle:?} in {error}");
    }
    let prefixed = format!(
        "{valid}[[package]]\nid = \"g:a:1\"\ngroup = \"g\"\nartifact = \"a\"\nversion = \"1\"\nsource = \"https://example.com\"\nartifacts = [{{ ext = \"jar\", sha256 = \"sha256:{digest}\", size = 1 }}]\n"
    );
    let lock = Lockfile::from_toml(&prefixed).expect("legacy sha256 prefix is accepted");
    assert_eq!(lock.package[0].artifacts[0].sha256, digest);
    let bad_artifact = format!(
        "{valid}[[package]]\nid = \"g:a:1\"\ngroup = \"g\"\nartifact = \"a\"\nversion = \"1\"\nsource = \"https://example.com\"\nartifacts = [{{ ext = \"jar\", sha256 = \"abc\", size = 1 }}]\n"
    );
    let error = Lockfile::from_toml(&bad_artifact)
        .expect_err("malformed artifact digest")
        .to_string();
    assert!(error.contains("invalid artifact sha256"), "{error}");
}

#[test]
fn lockfile_platform_matrix_and_unknown_platform_fallback() {
    let digest = "b".repeat(64);
    let mut lock = Lockfile {
        version: 1,
        resolver: ResolutionProfile::PubGrub,
        manifest_hash: format!("sha256:{digest}"),
        package: Vec::new(),
        module: vec![LockModule {
            id: "app".into(),
            compile: vec!["baseline".into()],
            ..LockModule::default()
        }],
        platform: std::collections::BTreeMap::new(),
    };
    for key in [
        "linux-x86_64",
        "linux-aarch64",
        "macos-x86_64",
        "macos-aarch64",
        "windows-x86_64",
        "windows-aarch64",
    ] {
        lock.platform.insert(
            key.into(),
            vec![LockModule {
                id: "app".into(),
                compile: vec![key.to_string()],
                ..LockModule::default()
            }],
        );
    }
    let text = toml::to_string(&lock).expect("serialize platform lock");
    let parsed = Lockfile::from_toml(&text).expect("parse platform lock");
    for (os, arch) in [
        ("linux", "x86_64"),
        ("linux", "aarch64"),
        ("macos", "x86_64"),
        ("macos", "aarch64"),
        ("windows", "x86_64"),
        ("windows", "aarch64"),
    ] {
        assert_eq!(
            parsed.target_modules(os, arch)[0].compile,
            [format!("{os}-{arch}")]
        );
    }
    assert_eq!(
        parsed.target_modules("freebsd", "riscv64")[0].compile,
        ["baseline"],
        "unknown platforms fall back to baseline"
    );
}

#[test]
fn workspace_lint_and_all_dependency_sections_inherit() {
    let dir = tempfile::tempdir().expect("temporary workspace");
    let root = dir.path();
    fs::create_dir_all(root.join("app")).expect("app directory");
    fs::write(
        root.join("jux.toml"),
        r#"
[workspace]
members = ["app"]
[workspace.lint]
preset = "recommended"
[workspace.lint.rules]
"suspicious/lowercase-long-suffix" = "warn"
[workspace.dependencies]
"g:d" = "1"
"g:p" = "1"
"g:r" = "1"
"g:t" = "1"
"g:ap" = "1"
[workspace.boms]
"g:bom" = "1"
"#,
    )
    .expect("workspace manifest");
    fs::write(
        root.join("app/jux.toml"),
        r#"
[package]
group = "g"
name = "app"
[dependencies]
"g:d" = { workspace = true }
[provided-dependencies]
"g:p" = { workspace = true }
[runtime-dependencies]
"g:r" = { workspace = true }
[test-dependencies]
"g:t" = { workspace = true }
[annotation-processors]
"g:ap" = { workspace = true }
[boms]
"g:bom" = { workspace = true }
"#,
    )
    .expect("module manifest");
    let loaded = LoadedWorkspace::load(root).expect("workspace loads with lint and inherited deps");
    let manifest = &loaded.modules[0].manifest;
    for (name, map) in [
        ("dependencies", &manifest.dependencies),
        ("provided-dependencies", &manifest.provided_dependencies),
        ("runtime-dependencies", &manifest.runtime_dependencies),
        ("test-dependencies", &manifest.test_dependencies),
        ("annotation-processors", &manifest.annotation_processors),
        ("boms", &manifest.boms),
    ] {
        let (key, dep) = map
            .iter()
            .next()
            .unwrap_or_else(|| panic!("{name} should inherit one dependency"));
        assert_eq!(dep.version.as_deref(), Some("1"), "{name} {key}");
        assert!(!dep.workspace, "{name} {key} must resolve inheritance");
    }
    let raw = fs::read_to_string(root.join("jux.toml")).expect("read workspace manifest");
    assert!(raw.contains("[workspace.lint]"));
}

#[test]
fn workspace_lint_is_opaque_to_manifest_but_rejects_non_table() {
    Manifest::from_toml("[workspace]\nmembers = []\n[workspace.lint]\npreset = \"recommended\"\n")
        .expect("workspace.lint table is allowed");
    let error = Manifest::from_toml("[workspace]\nlint = \"recommended\"\n")
        .expect_err("workspace.lint must be a table")
        .to_string();
    assert!(error.contains("workspace.lint"), "{error}");
    assert!(error.contains("must be a table"), "{error}");
}

#[test]
fn source_paths_must_be_relative_portable_strings() {
    for field in ["main", "resources", "test", "test-resources"] {
        for value in ["", "/abs", "C:\\src", "src\\main", "C:/src"] {
            let text = format!("[sources]\n{field} = [{value:?}]\n");
            assert!(
                Manifest::from_toml(&text).is_err(),
                "field {field} should reject {value:?}"
            );
        }
        for value in ["src/main/java", "../shared/src"] {
            let text = format!("[sources]\n{field} = [{value:?}]\n");
            Manifest::from_toml(&text)
                .unwrap_or_else(|error| panic!("field {field} should accept {value:?}: {error}"));
        }
    }
}
