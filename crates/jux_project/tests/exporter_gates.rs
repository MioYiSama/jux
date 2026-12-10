//! Integration gates exercise the real build tools, not fixture exporters.

use std::fs;
use std::path::Path;
use std::sync::Mutex;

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
        "plugins { id 'java' }\ndependencies { implementation project(':lib') }\ntasks.compileJava.classpath = files('a.jar', project(':lib').layout.buildDirectory.dir('classes/java/main'), 'b.jar')\ntasks.register('printGateClasspath') { doLast { tasks.compileJava.classpath.files.each { println 'GATE_PATH=' + it.absolutePath } } }\n",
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
    let lib_root = temp
        .path()
        .canonicalize()
        .expect("real fixture directory")
        .join("lib");
    let oracle: Vec<_> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("GATE_PATH="))
        .map(|path| {
            let path = Path::new(path);
            if path.starts_with(&lib_root) || path.starts_with(temp.path().join("lib")) {
                "lib".to_owned()
            } else {
                path.file_name()
                    .expect("classpath filename")
                    .to_string_lossy()
                    .into_owned()
            }
        })
        .collect();
    let actual: Vec<_> = root
        .ordered_classpath
        .iter()
        .map(|entry| match entry {
            SearchPathEntry::ExternalJar {
                logical_filename, ..
            } => logical_filename.clone(),
            SearchPathEntry::ModuleOutput { module_id, .. } => {
                module_id.trim_start_matches(':').to_owned()
            }
            _ => panic!("unexpected search path entry"),
        })
        .collect();
    assert_eq!(
        oracle,
        ["a.jar", "lib", "b.jar"],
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
