//! Integration gates exercise the real build tools, not fixture exporters.

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use jux_classfile::cache::PhysicalArchiveCache;
use jux_project::explain::{ExplainOptions, explain_symbol};
use jux_project::model::{CompletenessStatus, ModelGapKind, SearchPathEntry};
use jux_project::sync::sync;

// Even --no-daemon builds share Gradle's single-use daemon registry in GRADLE_USER_HOME.
static GRADLE_GATE: Mutex<()> = Mutex::new(());

fn put(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().expect("fixture file has parent"))
        .expect("create fixture directory");
    fs::write(path, text).expect("write fixture");
}

#[test]
fn gradle_sync_reads_release_arguments() {
    let _gradle = GRADLE_GATE.lock().expect("Gradle gate lock poisoned");
    for (configuration, expected) in [
        (
            "tasks.compileJava.options.compilerArgs.addAll(['--release', '8'])",
            Some(8),
        ),
        (
            "tasks.compileJava.options.compilerArgs.add('--release=17')",
            Some(17),
        ),
        (
            "tasks.compileJava.options.compilerArgumentProviders.add({ ['--release', '8'] } as CommandLineArgumentProvider)",
            Some(8),
        ),
        ("tasks.compileJava.options.release = 17", Some(17)),
        ("", None),
    ] {
        let temp = tempfile::tempdir().expect("temporary project");
        put(
            temp.path(),
            "settings.gradle",
            "rootProject.name = 'gate'\n",
        );
        put(
            temp.path(),
            "build.gradle",
            &format!("plugins {{ id 'java' }}\n{configuration}\n"),
        );
        put(
            temp.path(),
            "src/main/java/Gate.java",
            "public class Gate {}\n",
        );
        let model = sync(temp.path(), None).expect("real Gradle export succeeds");
        let root = model
            .modules
            .iter()
            .find(|module| module.id == ":")
            .expect("root Java module");
        assert_eq!(
            root.language_level
                .release
                .map(jux_base::ReleaseTarget::feature),
            expected,
            "{configuration}"
        );
        assert_eq!(
            model.completeness.status,
            CompletenessStatus::Complete,
            "{configuration}: {:?}",
            model.completeness.gaps
        );
        assert!(
            !temp
                .path()
                .join("build/classes/java/main/Gate.class")
                .exists(),
            "export must not compile"
        );
        if let Some(release) = expected {
            let probe = temp.path().join("Probe.java");
            fs::write(&probe, "class Probe { java.lang.Record value; }\n").expect("write probe");
            let javac = std::process::Command::new(
                Path::new(&std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"))
                    .join("bin/javac"),
            )
            .args(["--release", &release.to_string(), "-d"])
            .arg(temp.path())
            .arg(&probe)
            .output()
            .expect("run javac");
            let cache = PhysicalArchiveCache::new();
            let explanation = explain_symbol(
                &model,
                "java.lang.Record",
                &ExplainOptions::default(),
                &cache,
            )
            .expect("explain platform class");
            assert_eq!(
                explanation.winner.is_some(),
                javac.status.success(),
                "release {release}"
            );
            assert_eq!(
                javac.status.success(),
                release >= 16,
                "javac oracle release {release}"
            );
        }
    }
}

#[test]
fn gradle_sync_preserves_dynamic_source_gap() {
    let _gradle = GRADLE_GATE.lock().expect("Gradle gate lock poisoned");
    for dynamic in [false, true] {
        let temp = tempfile::tempdir().expect("temporary project");
        put(
            temp.path(),
            "settings.gradle",
            "rootProject.name = 'gate'\n",
        );
        let mut build = String::from("plugins { id 'java' }\n");
        if dynamic {
            build.push_str("sourceSets.main.java.srcDir(layout.buildDirectory.dir('generated/source/example'))\n");
        }
        put(temp.path(), "build.gradle", &build);
        put(
            temp.path(),
            "src/main/java/Gate.java",
            "public class Gate {}\n",
        );
        let static_model =
            jux_project::discover::discover(temp.path(), None, None).expect("static discovery");
        if dynamic {
            assert!(
                static_model
                    .completeness
                    .gaps
                    .iter()
                    .any(|g| g.kind == ModelGapKind::DynamicSources)
            );
        }
        let model = sync(temp.path(), None).expect("real Gradle export succeeds");
        assert_eq!(
            model.completeness.status,
            if dynamic {
                CompletenessStatus::Partial
            } else {
                CompletenessStatus::Complete
            },
            "Gradle dynamic={dynamic}: {:?}",
            model.completeness.gaps
        );
        if dynamic {
            assert!(
                model
                    .completeness
                    .gaps
                    .iter()
                    .any(|g| g.kind == ModelGapKind::DynamicSources)
            );
        }
        assert!(
            !temp
                .path()
                .join("build/classes/java/main/Gate.class")
                .exists(),
            "export must not compile"
        );
    }
}

#[test]
fn exported_slots_keep_physical_identity() {
    let _gradle = GRADLE_GATE.lock().expect("Gradle gate lock poisoned");
    let temp = tempfile::tempdir().expect("temporary project");
    put(
        temp.path(),
        "settings.gradle",
        "rootProject.name = 'gate'\ninclude 'lib'\n",
    );
    put(
        temp.path(),
        "build.gradle",
        "plugins { id 'java' }\ntasks.compileJava.classpath = files('a.jar', 'prebuilt', 'directory.jar', project(':lib').layout.buildDirectory.dir('classes/extra'), 'lib/build/libs/lib.jar', 'lib/target/lib-third-party.jar', 'unknown')\n",
    );
    put(
        temp.path(),
        "lib/build.gradle",
        "plugins { id 'java' }\nsourceSets.main.output.classesDirs.from(layout.buildDirectory.dir('classes/extra'))\n",
    );
    for file in [
        "a.jar",
        "lib/build/libs/lib.jar",
        "lib/target/lib-third-party.jar",
    ] {
        put(temp.path(), file, "");
    }
    fs::create_dir(temp.path().join("prebuilt")).expect("create prebuilt directory");
    fs::create_dir(temp.path().join("directory.jar")).expect("create directory with jar suffix");
    let model = sync(temp.path(), None).expect("real Gradle export succeeds");
    let root = model
        .modules
        .iter()
        .find(|module| module.id == ":")
        .expect("root Java module");
    let actual: Vec<_> = root
        .ordered_classpath
        .iter()
        .map(|entry| match entry {
            SearchPathEntry::ModuleOutput { classes_dir, .. } => (classes_dir.clone(), true),
            SearchPathEntry::ExternalJar { jar, .. } => (jar.clone(), false),
            other => panic!("unexpected search slot: {other:?}"),
        })
        .collect();
    // Gradle reports paths relative to its resolved project directory. Resolve only
    // the existing fixture root so even ungenerated slot names remain comparable.
    let project_root = dunce::canonicalize(temp.path()).expect("canonical fixture root");
    let expected: Vec<_> = [
        ("a.jar", false),
        ("prebuilt", true),
        ("directory.jar", true),
        ("lib/build/classes/extra", true),
        ("lib/build/libs/lib.jar", false),
        ("lib/target/lib-third-party.jar", false),
        ("unknown", false),
    ]
    .into_iter()
    .map(|(p, dir)| (project_root.join(p), dir))
    .collect();
    assert_eq!(actual, expected, "physical kind and ordered paths");
    assert_eq!(model.completeness.status, CompletenessStatus::Partial);
    assert!(
        model
            .completeness
            .gaps
            .iter()
            .any(|gap| gap.detail.contains("unconfirmed physical kind"))
    );
}

#[test]
fn gradle_sync_attaches_only_published_sources() {
    let _gradle = GRADLE_GATE.lock().expect("Gradle gate lock poisoned");
    let temp = tempfile::tempdir().expect("temporary project");
    let root = temp.path();
    put(root, "settings.gradle", "rootProject.name = 'gate'\n");
    put(
        root,
        "build.gradle",
        "plugins { id 'java' }\nrepositories { maven { url = uri('repo') } }\n\
         dependencies { implementation 'gate:lib:1'; testImplementation 'gate:other:1' }\n",
    );
    put(root, "src/main/java/App.java", "class App {}\n");
    put(root, "src/test/java/AppTest.java", "class AppTest {}\n");
    for name in ["lib", "other"] {
        let base = format!("repo/gate/{name}/1/{name}-1");
        put(
            root,
            &format!("{base}.pom"),
            &format!(
                "<project><modelVersion>4.0.0</modelVersion><groupId>gate</groupId><artifactId>{name}</artifactId><version>1</version></project>"
            ),
        );
        let jar = fs::File::create(root.join(format!("{base}.jar"))).expect("binary jar");
        zip::ZipWriter::new(jar).finish().expect("finish jar");
    }
    let source = root.join("repo/gate/lib/1/lib-1-sources.jar");
    let mut jar = zip::ZipWriter::new(fs::File::create(&source).expect("source jar"));
    jar.start_file("gate/Lib.java", zip::write::SimpleFileOptions::default())
        .expect("source entry");
    std::io::Write::write_all(&mut jar, b"package gate; public class Lib {}")
        .expect("write source");
    jar.finish().expect("finish source jar");
    let model = sync(root, None).expect("real Gradle export succeeds");
    let module = &model.modules[0];
    let archives = jux_project::workspace_layout::source_archives(&model);
    let test = module.test_compilation.as_ref().expect("test compilation");
    let entries = test.ordered_classpath.as_ref().expect("test classpath");
    let paths = jux_project::workspace_layout::paths(entries);
    let binary = |name: &str| {
        paths
            .iter()
            .find(|p| p.ends_with(name))
            .expect("dependency")
    };
    assert_eq!(
        fs::read(&archives[binary("lib-1.jar")]).expect("attached sources"),
        fs::read(source).expect("published sources")
    );
    assert!(!archives.contains_key(binary("other-1.jar")));
    assert!(!paths.iter().any(|p| p.ends_with("lib-1-sources.jar")));
}

#[test]
fn gradle_sync_keeps_interleaved_project_and_file_dependencies() {
    let _gradle = GRADLE_GATE.lock().expect("Gradle gate lock poisoned");
    let temp = tempfile::tempdir().expect("temporary project");
    put(
        temp.path(),
        "settings.gradle",
        "rootProject.name = 'gate'\ninclude 'lib'\n",
    );
    put(
        temp.path(),
        "build.gradle",
        "plugins { id 'java' }\ndependencies { implementation project(':lib') }\ntasks.compileJava.classpath = files('a.jar', project(':lib').layout.buildDirectory.dir('classes/java/main'), 'b.jar')\ntasks.register('printGateClasspath') { doLast { tasks.compileJava.classpath.files.each { println 'GATE_PATH=' + project.relativePath(it) } } }\n",
    );
    put(temp.path(), "lib/build.gradle", "plugins { id 'java' }\n");
    put(temp.path(), "a.jar", "");
    put(temp.path(), "b.jar", "");
    let model = sync(temp.path(), None).expect("real Gradle export succeeds");
    let root = model
        .modules
        .iter()
        .find(|module| module.id == ":")
        .expect("root Java module");
    let command = if cfg!(windows) {
        "gradle.bat"
    } else {
        "gradle"
    };
    let output = std::process::Command::new(command)
        .current_dir(temp.path())
        .args(["--no-daemon", "--console=plain", "-q", "printGateClasspath"])
        .output()
        .expect("run Gradle compiler-view oracle");
    assert!(
        output.status.success(),
        "Gradle oracle: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let oracle: Vec<_> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("GATE_PATH="))
        .map(std::path::PathBuf::from)
        .collect();
    let fixture_root = dunce::canonicalize(temp.path()).expect("canonical fixture root");
    let actual: Vec<_> = root
        .ordered_classpath
        .iter()
        .map(|entry| {
            let path = match entry {
                SearchPathEntry::ExternalJar { jar, .. } => jar,
                SearchPathEntry::ModuleOutput { classes_dir, .. } => classes_dir,
                _ => panic!("unexpected search path entry"),
            };
            path.strip_prefix(&fixture_root)
                .expect("fixture path")
                .to_path_buf()
        })
        .collect();
    assert_eq!(
        oracle,
        ["a.jar", "lib/build/classes/java/main", "b.jar"].map(std::path::PathBuf::from),
        "oracle must exercise mixed slots"
    );
    assert_eq!(
        actual, oracle,
        "export must preserve JavaCompile classpath order"
    );
}

#[test]
fn maven_sync_preserves_dynamic_source_gap() {
    for dynamic in [false, true] {
        let temp = tempfile::tempdir().expect("temporary project");
        let extra = if dynamic {
            "<plugin><groupId>org.codehaus.mojo</groupId><artifactId>build-helper-maven-plugin</artifactId><version>3.6.0</version></plugin>"
        } else {
            ""
        };
        let pom = format!(
            r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>test</groupId><artifactId>gate</artifactId><version>1</version><build><plugins><plugin><groupId>org.apache.maven.plugins</groupId><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version><configuration><release>17</release></configuration></plugin>{extra}</plugins></build></project>"#
        );
        put(temp.path(), "pom.xml", &pom);
        put(
            temp.path(),
            "src/main/java/Gate.java",
            "public class Gate {}\n",
        );
        let static_model =
            jux_project::discover::discover(temp.path(), None, None).expect("static discovery");
        if dynamic {
            assert!(
                static_model
                    .completeness
                    .gaps
                    .iter()
                    .any(|g| g.kind == ModelGapKind::DynamicSources)
            );
        }
        let model = sync(temp.path(), None).expect("real Maven export succeeds");
        assert_eq!(
            model.completeness.status,
            if dynamic {
                CompletenessStatus::Partial
            } else {
                CompletenessStatus::Complete
            },
            "Maven dynamic={dynamic}: {:?}",
            model.completeness.gaps
        );
        if dynamic {
            assert!(
                model
                    .completeness
                    .gaps
                    .iter()
                    .any(|g| g.kind == ModelGapKind::DynamicSources)
            );
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one real Maven export exercises main/test release levels, scopes, and generated roots"
)]
fn maven_sync_exports_main_and_test_compilation_views() {
    let temp = tempfile::tempdir().expect("temporary project");
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>test</groupId><artifactId>gate</artifactId><version>1</version><properties><maven.compiler.release>17</maven.compiler.release><maven.compiler.testRelease>21</maven.compiler.testRelease><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties><dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter-api</artifactId><version>5.14.4</version><scope>test</scope></dependency></dependencies><build><plugins><plugin><groupId>org.apache.maven.plugins</groupId><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin></plugins></build></project>"#;
    put(temp.path(), "pom.xml", pom);
    put(
        temp.path(),
        "src/main/java/Main.java",
        "public class Main {}\n",
    );
    put(
        temp.path(),
        "src/test/java/MainTest.java",
        "import org.junit.jupiter.api.Test;\npublic class MainTest { @Test void ok() {} }\n",
    );
    let model = sync(temp.path(), None).expect("real Maven export succeeds");
    assert_eq!(
        model.completeness.status,
        CompletenessStatus::Complete,
        "Maven export gaps: {:?}",
        model.completeness.gaps
    );
    let module = &model.modules[0];
    assert_eq!(
        module
            .language_level
            .release
            .map(jux_base::ReleaseTarget::feature),
        Some(17)
    );
    assert!(
        module
            .language_level
            .compiler_options
            .iter()
            .any(|option| option == "-encoding" || option.eq_ignore_ascii_case("UTF-8"))
    );
    let test = module.test_compilation.as_ref().expect("Maven test view");
    assert_eq!(
        test.language_level
            .as_ref()
            .and_then(|level| level.release)
            .map(jux_base::ReleaseTarget::feature),
        Some(21)
    );
    let test_classpath = test.ordered_classpath.as_ref().expect("test classpath");
    assert!(
        test_classpath.iter().any(|entry| matches!(
            entry,
            SearchPathEntry::ModuleOutput { module_id, classes_dir, .. }
                if module_id == "gate" && *classes_dir == module.output_dirs.main
        )),
        "test classpath must map own main output: {test_classpath:?}"
    );
    assert!(
        test_classpath.iter().any(|entry| matches!(
            entry,
            SearchPathEntry::ExternalJar { logical_filename, scope, .. }
                if logical_filename.starts_with("junit-jupiter-api")
                    && *scope == jux_project::model::DependencyScope::Test
        )),
        "test classpath must include JUnit as test scope: {test_classpath:?}"
    );
    assert!(
        !test_classpath.iter().any(|entry| match entry {
            SearchPathEntry::ModuleOutput { classes_dir, .. } => {
                *classes_dir == module.output_dirs.test
            }
            SearchPathEntry::ExternalJar { jar, .. } => *jar == module.output_dirs.test,
            _ => false,
        }),
        "own test output must be filtered: {test_classpath:?}"
    );
    assert_eq!(test.ordered_modulepath.as_ref().map(Vec::len), Some(0));
    assert_eq!(
        test.ordered_upgrade_modulepath.as_ref().map(Vec::len),
        Some(0)
    );
    assert!(
        test.ordered_processor_path.is_none()
            || test
                .ordered_processor_path
                .as_ref()
                .is_some_and(Vec::is_empty)
    );
    let generated = test
        .generated_roots
        .iter()
        .map(|root| {
            jux_project::workspace_layout::normalize_path(root).expect("normalize generated root")
        })
        .collect::<Vec<_>>();
    assert!(
        generated
            .iter()
            .any(|root| root.ends_with("target/generated-test-sources/test-annotations")),
        "expected Maven default APT test root: {generated:?}"
    );
    for root in &generated {
        assert!(
            module.source_roots.iter().any(|source| {
                source.kind == jux_project::model::SourceRootKind::Generated
                    && jux_project::workspace_layout::normalize_path(&source.path)
                        .is_ok_and(|path| path == *root)
            }),
            "generated root {root:?} missing from source_roots"
        );
    }
    assert!(
        module.source_roots.iter().any(|source| source.kind
            == jux_project::model::SourceRootKind::Generated
            && source
                .path
                .ends_with("target/generated-sources/annotations")),
        "main generated source root missing: {:?}",
        module.source_roots
    );
}

#[test]
fn maven_sync_exports_modular_test_patch_options() {
    let temp = tempfile::tempdir().expect("temporary project");
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>test</groupId><artifactId>gate</artifactId><version>1</version><properties><maven.compiler.release>17</maven.compiler.release><maven.compiler.testRelease>21</maven.compiler.testRelease><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties><build><plugins><plugin><groupId>org.apache.maven.plugins</groupId><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version><configuration><compilerArgs><arg>--add-modules</arg><arg>java.sql</arg></compilerArgs></configuration></plugin></plugins></build></project>"#;
    put(temp.path(), "pom.xml", pom);
    put(
        temp.path(),
        "src/main/java/module-info.java",
        "module demo.main { exports demo; }\n",
    );
    put(
        temp.path(),
        "src/main/java/demo/Main.java",
        "package demo; public class Main {}\n",
    );
    put(
        temp.path(),
        "src/test/java/demo/MainTest.java",
        "package demo; public class MainTest {}\n",
    );
    let model = sync(temp.path(), None).expect("real Maven export succeeds");
    assert_eq!(
        model.completeness.status,
        CompletenessStatus::Complete,
        "Maven export gaps: {:?}",
        model.completeness.gaps
    );
    let module = &model.modules[0];
    assert_eq!(
        module
            .language_level
            .release
            .map(jux_base::ReleaseTarget::feature),
        Some(17)
    );
    assert_eq!(
        module.language_level.extra_add_modules,
        ["java.sql".to_owned()]
    );
    assert!(
        module.ordered_classpath.iter().any(|entry| matches!(
            entry,
            SearchPathEntry::ModuleOutput { module_id, classes_dir, .. }
                if module_id == "gate" && *classes_dir == module.output_dirs.main
        )),
        "main classpath: {:?}",
        module.ordered_classpath
    );
    assert_eq!(module.ordered_modulepath.len(), 0);
    let test = module.test_compilation.as_ref().expect("Maven test view");
    let level = test
        .language_level
        .as_ref()
        .expect("modular test language level");
    assert_eq!(
        level.release.map(jux_base::ReleaseTarget::feature),
        Some(21)
    );
    assert_eq!(level.extra_add_modules, ["java.sql".to_owned()]);
    let has_pair = |options: &[String], flag: &str| {
        options
            .iter()
            .any(|option| option == flag || option.starts_with(&format!("{flag}=")))
    };
    assert!(
        has_pair(&level.compiler_options, "--patch-module"),
        "test compiler options: {:?}",
        level.compiler_options
    );
    assert!(
        has_pair(&level.compiler_options, "--add-reads"),
        "test compiler options: {:?}",
        level.compiler_options
    );
    assert!(
        test.ordered_classpath.as_ref().is_some_and(Vec::is_empty),
        "modular Maven test classpath should filter own test output: {:?}",
        test.ordered_classpath
    );
    assert!(
        test.ordered_modulepath
            .iter()
            .flatten()
            .any(|entry| matches!(
                entry,
                SearchPathEntry::ModuleOutput { module_id, classes_dir, .. }
                    if module_id == "gate" && *classes_dir == module.output_dirs.main
            )),
        "test module path: {:?}",
        test.ordered_modulepath
    );
    assert_eq!(
        test.ordered_upgrade_modulepath.as_ref().map(Vec::len),
        Some(0)
    );
    assert!(
        test.generated_roots
            .iter()
            .any(|root| root.ends_with("target/generated-test-sources/test-annotations")),
        "generated roots: {:?}",
        test.generated_roots
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one real Gradle export exercises test compilation, generated roots, and project outputs"
)]
fn gradle_sync_exports_test_compilation_and_project_outputs() {
    let _gradle = GRADLE_GATE.lock().expect("Gradle gate lock poisoned");
    let temp = tempfile::tempdir().expect("temporary project");
    put(
        temp.path(),
        "settings.gradle",
        "rootProject.name = 'gate'\ninclude 'lib'\n",
    );
    put(
        temp.path(),
        "build.gradle",
        "plugins { id 'java' }\ndependencies { implementation project(':lib') }\ntasks.compileJava { options.release = 17 }\ntasks.compileTestJava {\n  options.release = 21\n  options.compilerArgs.addAll(['--enable-preview', '-parameters', '--add-modules', 'java.sql'])\n}\n",
    );
    put(
        temp.path(),
        "lib/build.gradle",
        "plugins { id 'java-library' }\ntasks.compileJava { options.release = 17 }\n",
    );
    put(
        temp.path(),
        "lib/src/main/java/Lib.java",
        "public class Lib {}\n",
    );
    put(
        temp.path(),
        "src/main/java/Gate.java",
        "public class Gate {}\n",
    );
    put(
        temp.path(),
        "src/test/java/GateTest.java",
        "public class GateTest {}\n",
    );
    let model = sync(temp.path(), None).expect("real Gradle export succeeds");
    assert_eq!(
        model.completeness.status,
        CompletenessStatus::Complete,
        "Gradle export gaps: {:?}",
        model.completeness.gaps
    );
    assert!(
        !temp
            .path()
            .join("build/classes/java/main/Gate.class")
            .exists()
            && !temp
                .path()
                .join("build/classes/java/test/GateTest.class")
                .exists(),
        "export must not compile"
    );
    let root = model
        .modules
        .iter()
        .find(|module| module.id == ":")
        .expect("root Java module");
    let lib = model
        .modules
        .iter()
        .find(|module| module.id == ":lib")
        .expect("lib Java module");
    assert_eq!(
        root.language_level
            .release
            .map(jux_base::ReleaseTarget::feature),
        Some(17)
    );
    assert!(
        root.ordered_classpath.iter().any(|entry| matches!(
            entry,
            SearchPathEntry::ModuleOutput { module_id, classes_dir, .. }
                if module_id == ":lib" && *classes_dir == lib.output_dirs.main
        )),
        "main classpath must map project dependency to lib output: {:?}",
        root.ordered_classpath
    );
    let test = root.test_compilation.as_ref().expect("Gradle test view");
    assert_eq!(
        test.language_level
            .as_ref()
            .and_then(|level| level.release)
            .map(jux_base::ReleaseTarget::feature),
        Some(21)
    );
    let level = test.language_level.as_ref().expect("test language level");
    assert_eq!(level.extra_add_modules, ["java.sql".to_owned()]);
    assert!(
        level
            .compiler_options
            .iter()
            .any(|option| option == "--enable-preview")
            && level
                .compiler_options
                .iter()
                .any(|option| option == "-parameters"),
        "test compiler options: {:?}",
        level.compiler_options
    );
    assert!(
        test.ordered_processor_path.is_some(),
        "Gradle test processor path must be authoritative even when empty"
    );
    let test_classpath = test.ordered_classpath.as_ref().expect("test classpath");
    assert!(
        test_classpath.iter().any(|entry| matches!(
            entry,
            SearchPathEntry::ModuleOutput { module_id, classes_dir, .. }
                if module_id == ":" && *classes_dir == root.output_dirs.main
        )),
        "test classpath must include own main output: {test_classpath:?}"
    );
    assert!(
        test_classpath.iter().any(|entry| matches!(
            entry,
            SearchPathEntry::ModuleOutput { module_id, classes_dir, .. }
                if module_id == ":lib" && *classes_dir == lib.output_dirs.main
        )),
        "test classpath must include lib output: {test_classpath:?}"
    );
    assert!(
        !test_classpath.iter().any(|entry| match entry {
            SearchPathEntry::ModuleOutput { classes_dir, .. } => {
                *classes_dir == root.output_dirs.test
            }
            SearchPathEntry::ExternalJar { jar, .. } => *jar == root.output_dirs.test,
            _ => false,
        }),
        "own test output must be filtered: {test_classpath:?}"
    );
    let test_generated = test
        .generated_roots
        .iter()
        .map(|root| {
            jux_project::workspace_layout::normalize_path(root).expect("normalize test root")
        })
        .collect::<Vec<_>>();
    assert!(
        test_generated
            .iter()
            .any(|root| root.ends_with("build/generated/sources/annotationProcessor/java/test")),
        "test generated roots: {test_generated:?}"
    );
    for generated in &test_generated {
        assert!(
            root.source_roots.iter().any(|source| {
                source.kind == jux_project::model::SourceRootKind::Generated
                    && jux_project::workspace_layout::normalize_path(&source.path)
                        .is_ok_and(|path| path == *generated)
            }),
            "generated test root {generated:?} missing from source_roots"
        );
    }
    assert!(
        root.source_roots.iter().any(|source| {
            source.kind == jux_project::model::SourceRootKind::Generated
                && source
                    .path
                    .ends_with("build/generated/sources/annotationProcessor/java/main")
        }),
        "main generated root missing: {:?}",
        root.source_roots
    );
}
