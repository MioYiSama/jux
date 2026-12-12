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
