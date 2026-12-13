//! Regression coverage for stale classes after source and nested-class removal.
use jux_build::{BuildPlan, CachePolicy, ModulePlan, build};
use jux_cache::JuxDirs;
use jux_jdk::InstalledJdk;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn jdk() -> InstalledJdk {
    let name = if cfg!(windows) { "javac.exe" } else { "javac" };
    let home = std::env::var_os("JAVA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.join("bin").join(name).is_file())
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|p| p.join(name))
                .find(|p| p.is_file())
                .and_then(|p| fs::canonicalize(p).ok())
                .and_then(|p| p.parent()?.parent().map(Path::to_path_buf))
        })
        .expect("a JDK with javac is required for this gate");
    let java = home
        .join("bin")
        .join(if cfg!(windows) { "java.exe" } else { "java" });
    let output = std::process::Command::new(java)
        .arg("-version")
        .output()
        .expect("java version");
    let text = String::from_utf8_lossy(&output.stderr);
    let version = text
        .split('"')
        .nth(1)
        .expect("quoted Java version")
        .to_owned();
    InstalledJdk {
        id: "test-jdk".into(),
        vendor: "test".into(),
        version,
        channel: "ga".into(),
        home,
        adopted: true,
    }
}
fn plan(root: &Path) -> BuildPlan {
    BuildPlan {
        modules: vec![ModulePlan {
            id: "app".into(),
            root: root.to_path_buf(),
            sources: vec!["src".into()],
            resources: vec![],
            classpath: vec![],
            modulepath: vec![],
            processor_path: vec![],
            options: vec![],
            cache_policy: CachePolicy::CacheablePure,
            declared_inputs: vec![],
            test: false,
        }],
    }
}
#[test]
fn removes_deleted_sources_and_nested_classes_and_fails_on_deleted_reference() {
    let dir = tempfile::tempdir().expect("workspace");
    let root = dir.path();
    fs::create_dir(root.join("src")).expect("source directory");
    let a = root.join("src/A.java");
    let b = root.join("src/B.java");
    fs::write(&a, "class A { static class Inner {} }").expect("A");
    fs::write(&b, "class B {} ").expect("B");
    let dirs = JuxDirs::from_root(root.join("jux-home")).expect("dirs");
    let jdk = jdk();
    let plan = plan(root);
    build(&plan, &jdk, None, &dirs).expect("first build");
    assert!(root.join("target/classes/A$Inner.class").exists());
    fs::write(&a, "class A {} ").expect("replace A");
    fs::remove_file(&b).expect("remove B");
    build(&plan, &jdk, None, &dirs).expect("incremental build");
    assert!(!root.join("target/classes/A$Inner.class").exists());
    assert!(!root.join("target/classes/B.class").exists());
    fs::write(&a, "class A { B missing; }").expect("reference deleted class");
    assert!(
        build(&plan, &jdk, None, &dirs).is_err(),
        "deleted B must not resolve from old output"
    );
    assert!(
        !root.join("target/classes/A.class").exists(),
        "failed compilation must not retain stale output"
    );
}

#[test]
fn unknown_processor_is_reexecuted_and_stopped_generation_is_pruned() {
    let dir = tempfile::tempdir().expect("workspace");
    let root = dir.path();
    let jdk = jdk();
    let processor = root.join("processor");
    fs::create_dir_all(&processor).expect("processor directory");
    let source = processor.join("Generate.java");
    fs::write(&source, r#"import java.io.*; import java.nio.file.*; import java.util.*; import javax.annotation.processing.*; import javax.lang.model.*; import javax.lang.model.element.*;
@SupportedAnnotationTypes("*") public class Generate extends AbstractProcessor {
  boolean done; public SourceVersion getSupportedSourceVersion(){ return SourceVersion.latestSupported(); }
  public boolean process(Set<? extends TypeElement> a, RoundEnvironment r) {
    if (!done) { done=true; try { if (Files.readString(Path.of("processor.txt")).trim().equals("yes")) {
      try (Writer w=processingEnv.getFiler().createSourceFile("GeneratedHelper").openWriter()) { w.write("public class GeneratedHelper {} "); }
    }} catch(IOException e) { throw new RuntimeException(e); } } return false;
  }
}"#).expect("processor source");
    let bin = |name: &str| {
        jdk.home.join("bin").join(if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        })
    };
    assert!(
        std::process::Command::new(bin("javac"))
            .arg("-d")
            .arg(&processor)
            .arg(&source)
            .status()
            .expect("javac")
            .success()
    );
    let jar = root.join("processor.jar");
    assert!(
        std::process::Command::new(bin("jar"))
            .arg("cf")
            .arg(&jar)
            .arg("-C")
            .arg(&processor)
            .arg("Generate.class")
            .status()
            .expect("jar")
            .success()
    );
    fs::create_dir(root.join("src")).expect("source directory");
    fs::write(root.join("src/A.java"), "class A {}").expect("source");
    fs::write(root.join("processor.txt"), "yes").expect("config");
    let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
    let mut plan = plan(root);
    plan.modules[0]
        .processor_path
        .push(jux_build::PathEntry::Jar {
            path: jar,
            digest: "fixture".into(),
            logical_filename: "processor.jar".into(),
        });
    plan.modules[0].cache_policy = CachePolicy::UncacheableByDefault;
    plan.modules[0].options = vec!["-processor".into(), "Generate".into()];
    build(&plan, &jdk, None, &dirs).expect("generated build");
    assert!(root.join("target/classes/GeneratedHelper.class").exists());
    assert!(
        root.join("target/jux/generated-sources/apt/main/GeneratedHelper.java")
            .exists()
    );
    fs::write(root.join("processor.txt"), "no").expect("change config");
    assert_eq!(
        build(&plan, &jdk, None, &dirs)
            .expect("rebuild")
            .stats
            .javac_modules_invoked,
        1
    );
    assert!(!root.join("target/classes/GeneratedHelper.class").exists());
    assert!(
        !root
            .join("target/jux/generated-sources/apt/main/GeneratedHelper.java")
            .exists()
    );
}
