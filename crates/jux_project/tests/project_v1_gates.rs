//! Frozen v1 project-model JSON, validation, and external test-view gates.

use std::fs;
use std::path::{Path, PathBuf};

use jux_base::{ReleaseTarget, SourceVisibility};
use jux_project::model::{
    BuildSystemKind, CompletenessStatus, DependencyScope, JdkDescriptor, LanguageLevel,
    ModelCompleteness, ModuleModel, ModuleOutputs, ProjectModel, SCHEMA_VERSION_V0,
    SCHEMA_VERSION_V1, SearchPathEntry, SourceRoot, SourceRootKind, TestCompilation,
    UNOWNED_CLASS_DIRECTORY_MODULE_ID,
};
use jux_project::workspace_layout::{ClasspathMode, compilation_view, module_layout};
use serde_json::json;

fn java(feature: u16) -> ReleaseTarget {
    ReleaseTarget::try_new(feature).expect("supported Java release")
}

fn normalized(path: &Path) -> PathBuf {
    jux_project::workspace_layout::normalize_path(path).expect("normalized path")
}

fn main_module(root: &Path, id: &str, outputs: &str) -> ModuleModel {
    let root = normalized(root);
    let output = normalized(&root.join(outputs));
    ModuleModel {
        id: id.into(),
        name: id.into(),
        root: root.clone(),
        jdk: "default".into(),
        language_level: LanguageLevel {
            release: Some(java(17)),
            compiler_options: vec!["--add-modules".into(), "java.sql".into()],
            extra_add_modules: vec!["java.sql".into()],
            ..LanguageLevel::default()
        },
        source_roots: vec![
            SourceRoot {
                path: normalized(&root.join("src/main/java")),
                kind: SourceRootKind::Main,
            },
            SourceRoot {
                path: normalized(&root.join("src/test/java")),
                kind: SourceRootKind::Test,
            },
            SourceRoot {
                path: normalized(&root.join("target/generated-sources/annotations")),
                kind: SourceRootKind::Generated,
            },
            SourceRoot {
                path: normalized(&root.join("target/generated-test-sources/test-annotations")),
                kind: SourceRootKind::Generated,
            },
        ],
        output_dirs: ModuleOutputs {
            main: output.clone(),
            test: normalized(&root.join("target/test-classes")),
        },
        ordered_classpath: vec![SearchPathEntry::ExternalJar {
            jar: normalized(&root.join("libs/compile.jar")),
            logical_filename: "compile.jar".into(),
            sha256: None,
            sources_jar: None,
            scope: DependencyScope::Compile,
            coordinates: Some("g:compile:1".into()),
        }],
        ..ModuleModel::default()
    }
}

fn valid_model(root: &Path, build_system: BuildSystemKind) -> ProjectModel {
    let module = main_module(root, "app", "target/classes");
    let main_output = module.output_dirs.main.clone();
    let test_output = module.output_dirs.test.clone();
    let test_jar = normalized(&root.join("libs/test.jar"));
    let mut module = module;
    module.test_compilation = Some(TestCompilation {
        generated_roots: vec![normalized(
            &module
                .root
                .join("target/generated-test-sources/test-annotations"),
        )],
        language_level: Some(LanguageLevel {
            release: Some(java(21)),
            compiler_options: vec![
                "--add-modules".into(),
                "java.sql".into(),
                "--patch-module".into(),
                format!("demo.main={}", main_output.display()),
                "--add-reads".into(),
                "demo.main=ALL-UNNAMED".into(),
                "-encoding".into(),
                "UTF-8".into(),
            ],
            extra_add_modules: vec!["java.sql".into()],
            ..LanguageLevel::default()
        }),
        ordered_classpath: Some(vec![
            SearchPathEntry::ModuleOutput {
                module_id: "app".into(),
                classes_dir: main_output.clone(),
                scope: DependencyScope::Compile,
            },
            SearchPathEntry::ExternalJar {
                jar: test_jar,
                logical_filename: "test.jar".into(),
                sha256: None,
                sources_jar: None,
                scope: DependencyScope::Test,
                coordinates: Some("g:test:1".into()),
            },
        ]),
        ordered_modulepath: Some(vec![SearchPathEntry::ModuleOutput {
            module_id: "app".into(),
            classes_dir: main_output,
            scope: DependencyScope::Compile,
        }]),
        ordered_upgrade_modulepath: Some(vec![]),
        ordered_processor_path: Some(vec![]),
    });
    module.output_dirs.test = test_output;
    ProjectModel {
        schema_version: SCHEMA_VERSION_V1,
        workspace_root: normalized(root),
        build_system,
        completeness: ModelCompleteness::default(),
        jdks: [(
            "default".into(),
            JdkDescriptor {
                home: None,
                feature: Some(java(21)),
            },
        )]
        .into_iter()
        .collect(),
        modules: vec![module],
    }
}

#[test]
fn v1_projection_shape_defaults_and_round_trip() {
    let temp = tempfile::tempdir().expect("temporary workspace");
    let root = temp.path();
    let model = valid_model(root, BuildSystemKind::Maven);
    model.validate().expect("valid v1 model");

    let value = serde_json::to_value(&model).expect("v1 serialization");
    assert_eq!(value["schema_version"], 1);
    assert_eq!(
        value["modules"][0]["language_level"]["compiler_options"],
        json!(["--add-modules", "java.sql"])
    );
    let test = &value["modules"][0]["test_compilation"];
    assert!(test.get("language_level").is_some());
    assert!(test["ordered_classpath"].is_array());
    assert_eq!(test["ordered_modulepath"].as_array().map(Vec::len), Some(1));
    assert_eq!(test["ordered_upgrade_modulepath"], json!([]));
    assert_eq!(test["ordered_processor_path"], json!([]));

    let mut inherited = model.clone();
    let test = inherited.modules[0]
        .test_compilation
        .as_mut()
        .expect("test view");
    test.language_level = None;
    test.ordered_classpath = None;
    test.ordered_modulepath = None;
    test.ordered_upgrade_modulepath = None;
    test.ordered_processor_path = None;
    let value = serde_json::to_value(&inherited).expect("defaulted v1 serialization");
    let test = &value["modules"][0]["test_compilation"];
    assert!(test.get("language_level").is_none());
    for key in [
        "ordered_classpath",
        "ordered_modulepath",
        "ordered_upgrade_modulepath",
        "ordered_processor_path",
    ] {
        assert!(test.get(key).is_some(), "{key} must serialize as null");
        assert!(test[key].is_null(), "{key} must be null");
    }
    let round_trip =
        ProjectModel::from_json_str(&value.to_string()).expect("defaulted v1 round trip");
    assert_eq!(round_trip, inherited);

    let mut bytes = Vec::new();
    model.write_json_versioned(&mut bytes, 1).expect("v1 write");
    let v1 = String::from_utf8(bytes).expect("utf8");
    assert_eq!(ProjectModel::from_json_str(&v1).expect("v1 read"), model);
    let mut bytes = Vec::new();
    model.write_json_versioned(&mut bytes, 0).expect("v0 write");
    let v0 = String::from_utf8(bytes).expect("utf8");
    let projected: serde_json::Value = serde_json::from_str(&v0).expect("v0 JSON");
    assert_eq!(projected["schema_version"], SCHEMA_VERSION_V0);
    assert!(
        projected["modules"][0]["language_level"]
            .get("compiler_options")
            .is_none()
    );
    let projected_test = &projected["modules"][0]["test_compilation"];
    assert!(
        projected_test.is_null(),
        "external v0 projection omits test views: {projected_test}"
    );
    let legacy = ProjectModel::from_json_str(&v0).expect("legacy v0 JSON remains readable");
    assert_eq!(legacy.schema_version, SCHEMA_VERSION_V0);
    assert!(legacy.modules[0].test_compilation.is_none());

    let native_projection = valid_model(root, BuildSystemKind::Jux)
        .to_json_v0_pretty()
        .expect("native v0 projection");
    let native_projection: serde_json::Value =
        serde_json::from_str(&native_projection).expect("native projection JSON");
    assert!(
        native_projection["modules"][0]["language_level"]
            .get("compiler_options")
            .is_none()
    );
    let projected_test = &native_projection["modules"][0]["test_compilation"];
    assert_eq!(
        projected_test
            .as_object()
            .expect("native v0 test object")
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec!["generated_roots".to_owned(), "ordered_classpath".to_owned()]
    );
    let legacy_native = ProjectModel::from_json_str(
        &valid_model(root, BuildSystemKind::Jux)
            .to_json_v0_pretty()
            .expect("native v0 JSON"),
    )
    .expect("legacy native v0 JSON remains readable");
    assert!(legacy_native.modules[0].test_compilation.is_some());
    let error = model
        .write_json_versioned(Vec::new(), 2)
        .expect_err("format version 2 is unsupported")
        .to_string();
    assert!(error.contains("unsupported format version 2"), "{error}");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture exercises v1 round-trip, layout isolation, and non-native fallbacks"
)]
fn v1_validation_covers_module_outputs_test_views_and_relative_paths() {
    let temp = tempfile::tempdir().expect("temporary workspace");
    let root = temp.path();
    let base = valid_model(root, BuildSystemKind::Maven);
    base.validate().expect("base model valid");

    let mut model = base.clone();
    model.modules[0]
        .ordered_classpath
        .push(SearchPathEntry::ModuleOutput {
            module_id: "missing".into(),
            classes_dir: normalized(&root.join("target/classes")),
            scope: DependencyScope::Compile,
        });
    let error = model.validate().expect_err("unknown classpath module");
    assert!(
        error.to_string().contains("unknown classpath module"),
        "{error}"
    );

    let mut model = base.clone();
    model.modules[0]
        .ordered_modulepath
        .push(SearchPathEntry::ModuleOutput {
            module_id: "missing".into(),
            classes_dir: normalized(&root.join("target/classes")),
            scope: DependencyScope::Compile,
        });
    let error = model.validate().expect_err("unknown module path module");
    assert!(
        error.to_string().contains("unknown module path module"),
        "{error}"
    );

    let mut model = base.clone();
    model.modules[0]
        .ordered_upgrade_modulepath
        .push(SearchPathEntry::ModuleOutput {
            module_id: "missing".into(),
            classes_dir: normalized(&root.join("target/classes")),
            scope: DependencyScope::Compile,
        });
    let error = model.validate().expect_err("unknown upgrade module");
    assert!(
        error
            .to_string()
            .contains("unknown upgrade module path module"),
        "{error}"
    );

    let mut model = base.clone();
    model.modules[0]
        .ordered_processor_path
        .push(SearchPathEntry::ModuleOutput {
            module_id: "missing".into(),
            classes_dir: normalized(&root.join("target/classes")),
            scope: DependencyScope::Compile,
        });
    let error = model.validate().expect_err("unknown processor module");
    assert!(
        error.to_string().contains("unknown processor path module"),
        "{error}"
    );

    let mut model = base.clone();
    model.modules[0]
        .ordered_classpath
        .push(SearchPathEntry::ModuleOutput {
            module_id: "app".into(),
            classes_dir: normalized(&root.join("elsewhere")),
            scope: DependencyScope::Compile,
        });
    let error = model.validate().expect_err("wrong output dir");
    assert!(
        error.to_string().contains("invalid output directory"),
        "{error}"
    );

    let mut model = base.clone();
    model.modules[0]
        .test_compilation
        .as_mut()
        .expect("test view")
        .ordered_classpath
        .as_mut()
        .expect("test classpath")
        .push(SearchPathEntry::ModuleOutput {
            module_id: "app#test".into(),
            classes_dir: normalized(&root.join("target/test-classes")),
            scope: DependencyScope::Test,
        });
    let error = model.validate().expect_err("self test output");
    assert!(
        error
            .to_string()
            .contains("self reference in test classpath"),
        "{error}"
    );

    let mut model = base.clone();
    model.modules[0].id = "app#test".into();
    let error = model.validate().expect_err("reserved suffix");
    assert!(
        error.to_string().contains("reserved #test suffix"),
        "{error}"
    );

    let mut model = base.clone();
    model.modules[0]
        .test_compilation
        .as_mut()
        .expect("test view")
        .generated_roots = vec![normalized(&root.join("missing/generated"))];
    let error = model.validate().expect_err("generated root mismatch");
    assert!(
        error.to_string().contains("unknown generated test root"),
        "{error}"
    );

    let mut relative = base.clone();
    relative.workspace_root = normalized(root);
    let module = &mut relative.modules[0];
    module.root = ".".into();
    module.source_roots[3] = SourceRoot {
        path: "target/generated-test-sources/test-annotations".into(),
        kind: SourceRootKind::Generated,
    };
    module.output_dirs.main = "target/classes".into();
    module.output_dirs.test = "target/test-classes".into();
    module.ordered_classpath = vec![SearchPathEntry::ModuleOutput {
        module_id: "app".into(),
        classes_dir: "target/classes".into(),
        scope: DependencyScope::Compile,
    }];
    let test = module.test_compilation.as_mut().expect("test view");
    test.generated_roots = vec![PathBuf::from(
        "target/generated-test-sources/test-annotations",
    )];
    test.ordered_classpath = Some(vec![SearchPathEntry::ModuleOutput {
        module_id: "app".into(),
        classes_dir: "target/classes".into(),
        scope: DependencyScope::Compile,
    }]);
    test.ordered_modulepath = Some(vec![SearchPathEntry::ModuleOutput {
        module_id: "app".into(),
        classes_dir: "target/classes".into(),
        scope: DependencyScope::Compile,
    }]);
    relative
        .validate()
        .expect("relative paths resolve against workspace_root");
}

#[test]
fn external_test_view_is_isolated_and_unsynced_models_stay_partial() {
    let temp = tempfile::tempdir().expect("temporary workspace");
    let root = temp.path();
    let model = valid_model(root, BuildSystemKind::Maven);
    let main = compilation_view(&model, &model.modules[0]).expect("main view");
    assert_eq!(
        main.compiler_options,
        vec!["--add-modules".to_owned(), "java.sql".to_owned()]
    );
    let layout = module_layout(
        &model,
        &model.modules[0],
        main.clone(),
        ClasspathMode::FromModel,
    )
    .expect("layout");
    assert_eq!(layout.main.source_visibility, SourceVisibility::Direct);
    let test = layout.test.expect("test view");
    assert_eq!(test.module_id, "app#test");
    assert_eq!(test.release, java(21));
    assert_eq!(test.compiler_options[0], "--add-modules");
    assert!(
        test.compiler_options
            .iter()
            .any(|option| option == "--patch-module")
    );
    assert_eq!(test.classpath.len(), 2);
    assert_eq!(test.modulepath.len(), 1);
    assert_eq!(test.upgrade_modulepath.len(), 0);
    assert_eq!(test.processor_path.len(), 0);
    let test_roots: Vec<_> = layout
        .roots
        .iter()
        .filter_map(|(path, test)| test.then_some(path.clone()))
        .collect();
    assert_eq!(test_roots.len(), 2, "test and generated test root");
    assert!(
        !layout
            .roots
            .iter()
            .any(|(path, test)| !*test && test_roots.contains(path))
    );

    let mut unsynced = model.clone();
    unsynced.modules[0].test_compilation = None;
    let main = compilation_view(&unsynced, &unsynced.modules[0]).expect("unsynced main view");
    let layout = module_layout(
        &unsynced,
        &unsynced.modules[0],
        main,
        ClasspathMode::FromModel,
    )
    .expect("unsynced layout");
    assert_eq!(layout.main.source_visibility, SourceVisibility::Transitive);
    let test = layout
        .test
        .expect("separated test roots still produce a test view");
    assert_eq!(test.classpath.len(), 0);
    assert_eq!(test.modulepath.len(), 0);
    assert_eq!(test.source_visibility, SourceVisibility::Transitive);
    assert!(!test.complete);
    assert_eq!(layout.roots.iter().filter(|(_, test)| *test).count(), 1);

    let mut non_native_generated = model.clone();
    non_native_generated.modules[0].test_compilation = None;
    let main = compilation_view(&non_native_generated, &non_native_generated.modules[0])
        .expect("non-native main");
    let layout = module_layout(
        &non_native_generated,
        &non_native_generated.modules[0],
        main,
        ClasspathMode::FromModel,
    )
    .expect("non-native layout");
    assert!(
        !layout
            .roots
            .iter()
            .any(|(path, test)| *test && path.ends_with("apt/test")),
        "native APT fallback must not leak to external builds"
    );
}

#[test]
fn v1_json_reading_accepts_relative_paths_and_legacy_fields() {
    let temp = tempfile::tempdir().expect("temporary workspace");
    let root = temp.path();
    let valid = valid_model(root, BuildSystemKind::Maven);
    let mut value = serde_json::to_value(&valid).expect("JSON value");
    let module = &mut value["modules"][0];
    module["root"] = json!(".");
    module["output_dirs"]["main"] = json!("target/classes");
    module["output_dirs"]["test"] = json!("target/test-classes");
    for source in module["source_roots"].as_array_mut().expect("roots") {
        let path = source["path"].as_str().expect("path");
        source["path"] = json!(
            path.strip_prefix(&format!("{}/", root.display()))
                .unwrap_or(path)
        );
    }
    let classes = json!({
        "kind": "module_output",
        "module_id": "app",
        "classes_dir": "target/classes",
        "scope": "compile"
    });
    module["ordered_classpath"] = json!([classes.clone()]);
    let test = &mut module["test_compilation"];
    test["generated_roots"] = json!(["target/generated-test-sources/test-annotations"]);
    test["ordered_classpath"] = json!([classes.clone()]);
    test["ordered_modulepath"] = json!([classes]);
    let model = ProjectModel::from_json_str(&value.to_string()).expect("relative v1 JSON");
    assert_eq!(model.schema_version, SCHEMA_VERSION_V1);

    let mut legacy = value;
    legacy["schema_version"] = json!(0);
    let module = &mut legacy["modules"][0];
    let test = &mut module["test_compilation"];
    let test = test.as_object_mut().expect("test object");
    for key in [
        "language_level",
        "ordered_modulepath",
        "ordered_upgrade_modulepath",
        "ordered_processor_path",
    ] {
        test.remove(key);
    }
    test.insert("ordered_classpath".into(), json!(null));
    let legacy_model = ProjectModel::from_json_str(&legacy.to_string()).expect("legacy v0 JSON");
    assert_eq!(legacy_model.schema_version, SCHEMA_VERSION_V0);
    assert!(
        legacy_model.modules[0]
            .test_compilation
            .as_ref()
            .is_some_and(|test| test.ordered_modulepath.is_none())
    );
    let serialized = serde_json::to_value(&legacy_model).expect("reserialize");
    assert_eq!(serialized["modules"][0]["ordered_modulepath"], json!([]));
    assert!(
        serialized["modules"][0]["test_compilation"]
            .get("ordered_modulepath")
            .is_some_and(serde_json::Value::is_null)
    );
}

#[test]
fn lombok_detection_uses_logical_artifact_names_main_and_test_views() {
    let temp = tempfile::tempdir().expect("temporary workspace");
    let mut model = valid_model(temp.path(), BuildSystemKind::Jux);
    let cas_jar = normalized(&temp.path().join("cas/sha256/ab/deadbeef.jar"));
    assert!(
        !cas_jar.to_string_lossy().contains("lombok"),
        "fixture path must not contain the logical artifact name"
    );
    let jar_entry = |logical_filename: &str| SearchPathEntry::ExternalJar {
        jar: cas_jar.clone(),
        logical_filename: logical_filename.into(),
        sha256: None,
        sources_jar: None,
        scope: DependencyScope::Compile,
        coordinates: Some("org.projectlombok:lombok:1.18.34".into()),
    };

    model.modules[0].ordered_processor_path = vec![jar_entry("lombok-1.18.34.jar")];
    if let Some(test) = model.modules[0].test_compilation.as_mut() {
        test.ordered_processor_path = None;
    }
    let main = compilation_view(&model, &model.modules[0]).expect("main view");
    assert!(main.lombok);
    let layout =
        module_layout(&model, &model.modules[0], main, ClasspathMode::FromModel).expect("layout");
    assert!(layout.test.expect("test view").lombok);

    model.modules[0].ordered_processor_path = vec![jar_entry("guava-33.0-jre.jar")];
    let main = compilation_view(&model, &model.modules[0]).expect("main view");
    assert!(!main.lombok);
    let layout = module_layout(
        &model,
        &model.modules[0],
        main.clone(),
        ClasspathMode::FromModel,
    )
    .expect("layout");
    assert!(!layout.test.expect("test view").lombok);

    let mut cli_main = main;
    cli_main
        .classpath
        .push(PathBuf::from("/cli/libs/lombok.jar"));
    let layout = module_layout(
        &model,
        &model.modules[0],
        cli_main,
        ClasspathMode::CliOverride,
    )
    .expect("CLI override layout");
    assert!(layout.test.expect("test view").lombok);
}

#[test]
fn lombok_detection_uses_effective_boot_classpath_logical_names() {
    let temp = tempfile::tempdir().expect("temporary workspace");
    let mut model = valid_model(temp.path(), BuildSystemKind::Jux);
    let cas_jar = normalized(&temp.path().join("cas/sha256/ab/deadbeef.jar"));
    let jar_entry = |logical_filename: &str| SearchPathEntry::ExternalJar {
        jar: cas_jar.clone(),
        logical_filename: logical_filename.into(),
        sha256: None,
        sources_jar: None,
        scope: DependencyScope::Compile,
        coordinates: Some("org.projectlombok:lombok:1.18.34".into()),
    };

    model.modules[0].language_level.release = None;
    model.modules[0].language_level.boot_classpath = vec![jar_entry("lombok-boot-1.18.34.jar")];
    let test_level = model.modules[0]
        .test_compilation
        .as_mut()
        .and_then(|test| test.language_level.as_mut())
        .expect("test language level");
    test_level.release = None;
    test_level.boot_classpath = vec![jar_entry("guava-33.0-jre.jar")];
    let main = compilation_view(&model, &model.modules[0]).expect("boot main view");
    assert!(main.lombok);
    let layout = module_layout(
        &model,
        &model.modules[0],
        main.clone(),
        ClasspathMode::FromModel,
    )
    .expect("boot layout");
    assert!(
        !layout.test.expect("test view").lombok,
        "FromModel uses test-specific boot classpath instead of module boot classpath"
    );
    let layout = module_layout(
        &model,
        &model.modules[0],
        main.clone(),
        ClasspathMode::CliOverride,
    )
    .expect("boot CLI override layout");
    assert!(
        layout.test.expect("test view").lombok,
        "CliOverride keeps the main view boot classpath"
    );

    model.modules[0].language_level.boot_classpath = vec![jar_entry("guava-33.0-jre.jar")];
    model.modules[0]
        .test_compilation
        .as_mut()
        .and_then(|test| test.language_level.as_mut())
        .expect("test language level")
        .boot_classpath = vec![jar_entry("lombok-boot-test-1.18.34.jar")];
    let main = compilation_view(&model, &model.modules[0]).expect("boot main view");
    assert!(!main.lombok);
    let layout = module_layout(
        &model,
        &model.modules[0],
        main.clone(),
        ClasspathMode::FromModel,
    )
    .expect("boot from-model layout");
    assert!(
        layout.test.expect("test view").lombok,
        "FromModel detects Lombok from test-specific boot classpath"
    );
    let layout = module_layout(&model, &model.modules[0], main, ClasspathMode::CliOverride)
        .expect("boot CLI override layout");
    assert!(
        !layout.test.expect("test view").lombok,
        "CliOverride ignores test-specific boot classpath when main boot is ordinary"
    );

    model.modules[0].ordered_classpath = vec![jar_entry("lombok-1.18.34.jar")];
    model.modules[0]
        .test_compilation
        .as_mut()
        .and_then(|test| test.language_level.as_mut())
        .expect("test language level")
        .boot_classpath = vec![jar_entry("guava-33.0-jre.jar")];
    let main = compilation_view(&model, &model.modules[0]).expect("override main view");
    assert!(main.lombok);
    let layout = module_layout(&model, &model.modules[0], main, ClasspathMode::CliOverride)
        .expect("overridden layout");
    assert!(
        !layout.test.expect("test view").lombok,
        "model classpath entries overridden by --classpath stay excluded"
    );
}

#[test]
fn v1_model_without_modules_still_validates_and_writes() {
    let temp = tempfile::tempdir().expect("temporary workspace");
    let root = temp.path();
    fs::create_dir_all(root.join("target")).expect("fixture dir");
    let model = ProjectModel {
        schema_version: SCHEMA_VERSION_V1,
        workspace_root: normalized(root),
        build_system: BuildSystemKind::Detached,
        completeness: ModelCompleteness {
            status: CompletenessStatus::Partial,
            gaps: vec![],
        },
        jdks: indexmap::IndexMap::default(),
        modules: vec![],
    };
    model.validate().expect("empty v1 model");
    let mut written = Vec::new();
    model.write_json_versioned(&mut written, 1).expect("write");
    let read =
        ProjectModel::from_json_str(std::str::from_utf8(&written).expect("utf8")).expect("read");
    assert_eq!(read, model);
}

#[test]
fn v1_accepts_standalone_class_directory_only_as_exact_sentinel() {
    let temp = tempfile::tempdir().expect("temporary workspace");
    let root = temp.path();
    let mut model = valid_model(root, BuildSystemKind::Gradle);
    model.modules[0]
        .ordered_classpath
        .push(SearchPathEntry::ModuleOutput {
            module_id: UNOWNED_CLASS_DIRECTORY_MODULE_ID.into(),
            classes_dir: normalized(&root.join("unowned-classes")),
            scope: DependencyScope::Compile,
        });
    let json = serde_json::to_string(&model).expect("v1 serialization");
    assert!(json.contains("\"module_id\":\"standalone\""), "{json}");
    let parsed = ProjectModel::from_json_str(&json).expect("standalone v1 model deserializes");
    parsed
        .validate()
        .expect("standalone class directory validates");

    for module_id in ["missing", "standalone#test"] {
        let mut invalid = model.clone();
        *invalid.modules[0]
            .ordered_classpath
            .last_mut()
            .expect("standalone entry") = SearchPathEntry::ModuleOutput {
            module_id: module_id.into(),
            classes_dir: normalized(&root.join("unowned-classes")),
            scope: DependencyScope::Compile,
        };
        let error = invalid
            .validate()
            .expect_err("non-sentinel module ids must be rejected");
        assert!(
            error.to_string().contains("unknown classpath module"),
            "{module_id}: {error}"
        );
    }
}
