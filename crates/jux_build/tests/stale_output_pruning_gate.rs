//! Regression coverage for stale classes after source and nested-class removal.
use jux_build::{BuildPlan, CachePolicy, ModulePlan, build};
use jux_cache::JuxDirs;
use jux_jdk::InstalledJdk;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

fn inventory(root: &Path) -> BTreeMap<PathBuf, jux_base::Digest> {
    fn visit(
        base: &Path,
        path: &Path,
        label: &Path,
        result: &mut BTreeMap<PathBuf, jux_base::Digest>,
    ) {
        for entry in fs::read_dir(path).expect("read output directory") {
            let entry = entry.expect("read output entry");
            let path = entry.path();
            let kind = entry.file_type().expect("output entry type");
            assert!(!kind.is_symlink(), "symlink in output: {}", path.display());
            if kind.is_dir() {
                visit(base, &path, label, result);
            } else {
                assert!(kind.is_file(), "unexpected output: {}", path.display());
                let relative = path.strip_prefix(base).expect("relative output path");
                result.insert(
                    label.join(relative),
                    jux_base::Digest::hash(&fs::read(&path).expect("read output file")),
                );
            }
        }
    }

    let mut result = BTreeMap::new();
    for label in ["target/classes", "target/jux/generated-sources/apt/main"] {
        let base = root.join(label);
        assert!(base.is_dir(), "missing output root: {}", base.display());
        assert!(
            !fs::symlink_metadata(&base)
                .expect("output metadata")
                .file_type()
                .is_symlink(),
            "output root is a symlink: {}",
            base.display()
        );
        visit(&base, &base, Path::new(label), &mut result);
    }
    result
}

#[test]
fn inventory_detects_different_outputs() {
    let left = tempfile::tempdir().expect("left tree");
    let right = tempfile::tempdir().expect("right tree");
    for root in [left.path(), right.path()] {
        fs::create_dir_all(root.join("target/classes/nested")).expect("classes");
        fs::create_dir_all(root.join("target/jux/generated-sources/apt/main"))
            .expect("generated sources");
        fs::write(root.join("target/classes/nested/A.class"), b"abc").expect("class");
        fs::write(
            root.join("target/jux/generated-sources/apt/main/A.java"),
            b"source",
        )
        .expect("source");
    }
    let expected = inventory(left.path());
    assert_eq!(expected, inventory(right.path()), "equal trees");
    let file = right.path().join("target/classes/nested/A.class");
    fs::remove_file(&file).expect("remove class");
    assert_ne!(expected, inventory(right.path()), "missing file");
    fs::write(&file, b"abc").expect("restore class");
    let extra = right.path().join("target/classes/extra.txt");
    fs::write(&extra, b"extra").expect("extra file");
    assert_ne!(expected, inventory(right.path()), "extra file");
    fs::remove_file(extra).expect("remove extra");
    fs::write(file, b"xyz").expect("change class");
    assert_ne!(
        expected,
        inventory(right.path()),
        "same-length changed file"
    );
}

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
fn fixture(root: &Path, a: &str, b: Option<&str>) -> BuildPlan {
    fs::create_dir_all(root.join("src")).expect("source directory");
    fs::create_dir_all(root.join("resources")).expect("resource directory");
    fs::write(root.join("src/A.java"), a).expect("A");
    if let Some(b) = b {
        fs::write(root.join("src/B.java"), b).expect("B");
    }
    fs::write(root.join("resources/stable.txt"), "stable resource").expect("resource");
    let mut plan = plan(root);
    plan.modules[0].resources.push("resources".into());
    plan
}

fn clean_parity_source_case(
    initial_a: &str,
    initial_b: Option<&str>,
    final_a: &str,
    final_b: Option<&str>,
    disappearing: &str,
    replay: bool,
) {
    let incremental = tempfile::tempdir().expect("incremental workspace");
    let clean = tempfile::tempdir().expect("clean workspace");
    let root = incremental.path();
    let plan = fixture(root, initial_a, initial_b);
    let clean_plan = fixture(clean.path(), final_a, final_b);
    let dirs = JuxDirs::from_root(root.join("jux-home")).expect("incremental dirs");
    let clean_dirs = JuxDirs::from_root(clean.path().join("jux-home")).expect("clean dirs");
    let jdk = jdk();
    assert_eq!(
        build(&plan, &jdk, None, &dirs)
            .expect("initial build")
            .stats
            .javac_modules_invoked,
        1
    );
    assert!(
        root.join(disappearing).is_file(),
        "initial artifact missing: {disappearing}"
    );
    fs::write(root.join("src/A.java"), final_a).expect("final A");
    if let Some(b) = final_b {
        fs::write(root.join("src/B.java"), b).expect("final B");
    } else if initial_b.is_some() {
        fs::remove_file(root.join("src/B.java")).expect("delete B");
    }
    build(&plan, &jdk, None, &dirs).expect("incremental build");
    let clean_result = build(&clean_plan, &jdk, None, &clean_dirs).expect("clean build");
    assert_eq!(
        clean_result.stats.javac_modules_invoked, 1,
        "clean twin must invoke javac"
    );
    assert_eq!(
        clean_result.stats.cache_hits, 0,
        "clean twin must not hit cache"
    );
    assert_eq!(
        inventory(root),
        inventory(clean.path()),
        "incremental differs from clean build"
    );
    if replay {
        fs::remove_dir_all(root.join("target")).expect("remove disposable target");
        let restored = build(&plan, &jdk, None, &dirs).expect("restore build");
        assert!(restored.stats.cache_hits > 0, "snapshot cache not used");
        assert_eq!(
            restored.stats.javac_modules_invoked, 0,
            "snapshot restore invoked javac"
        );
        assert_eq!(
            inventory(root),
            inventory(clean.path()),
            "restored outputs differ from clean build"
        );
    }
}

#[test]
fn same_stat_live_class() {
    let incremental = tempfile::tempdir().expect("incremental workspace");
    let clean = tempfile::tempdir().expect("clean workspace");
    let root = incremental.path();
    let plan = fixture(root, "class A {}", None);
    let clean_plan = fixture(clean.path(), "class A {}", None);
    let dirs = JuxDirs::from_root(root.join("jux-home")).expect("dirs");
    let clean_dirs = JuxDirs::from_root(clean.path().join("jux-home")).expect("clean dirs");
    let jdk = jdk();
    build(&plan, &jdk, None, &dirs).expect("initial build");
    let class = root.join("target/classes/A.class");
    let before = fs::metadata(&class).expect("class metadata");
    let mut bytes = fs::read(&class).expect("class bytes");
    bytes[0] ^= 1;
    fs::write(&class, bytes).expect("damage class");
    fs::File::options()
        .write(true)
        .open(&class)
        .expect("open class")
        .set_times(fs::FileTimes::new().set_modified(before.modified().expect("mtime")))
        .expect("restore mtime");
    let after = fs::metadata(&class).expect("damaged metadata");
    assert_eq!(
        (before.len(), before.modified().expect("before mtime")),
        (after.len(), after.modified().expect("after mtime"))
    );
    build(&plan, &jdk, None, &dirs).expect("repair build");
    build(&clean_plan, &jdk, None, &clean_dirs).expect("clean build");
    assert_eq!(inventory(root), inventory(clean.path()));
}

#[test]
fn same_stat_generated_source() {
    let incremental = tempfile::tempdir().expect("incremental workspace");
    let clean = tempfile::tempdir().expect("clean workspace");
    let root = incremental.path();
    let jdk = jdk();
    let processor = root.join("processor");
    fs::create_dir_all(&processor).expect("processor directory");
    let source = processor.join("Generate.java");
    fs::write(&source, r#"import java.io.*; import java.util.*; import javax.annotation.processing.*; import javax.lang.model.*; import javax.lang.model.element.*;
@SupportedAnnotationTypes("*") public class Generate extends AbstractProcessor {
  boolean done; public SourceVersion getSupportedSourceVersion(){ return SourceVersion.latestSupported(); }
  public boolean process(Set<? extends TypeElement> a, RoundEnvironment r) {
    if (!done) { done=true; try (Writer w=processingEnv.getFiler().createSourceFile("GeneratedHelper").openWriter()) { w.write("public class GeneratedHelper {} "); } catch(IOException e) { throw new RuntimeException(e); } } return false;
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
            .expect("compile processor")
            .success()
    );
    let jar = root.join("processor.jar");
    assert!(
        std::process::Command::new(bin("jar"))
            .args(["cf"])
            .arg(&jar)
            .arg("-C")
            .arg(&processor)
            .arg("Generate.class")
            .status()
            .expect("package processor")
            .success()
    );
    let setup = |root: &Path| {
        let mut plan = fixture(root, "class A {}", None);
        plan.modules[0]
            .processor_path
            .push(jux_build::PathEntry::Jar {
                path: jar.clone(),
                digest: "fixture".into(),
                logical_filename: "processor.jar".into(),
            });
        plan.modules[0].options = vec!["-processor".into(), "Generate".into()];
        plan.modules[0].cache_policy = CachePolicy::CacheableWithDeclaredInputs;
        plan
    };
    let plan = setup(root);
    let clean_plan = setup(clean.path());
    let dirs = JuxDirs::from_root(root.join("jux-home")).expect("dirs");
    let clean_dirs = JuxDirs::from_root(clean.path().join("jux-home")).expect("clean dirs");
    build(&plan, &jdk, None, &dirs).expect("initial build");
    let generated = root.join("target/jux/generated-sources/apt/main/GeneratedHelper.java");
    let before = fs::metadata(&generated).expect("generated metadata");
    let mut bytes = fs::read(&generated).expect("generated bytes");
    bytes[0] ^= 1;
    fs::write(&generated, bytes).expect("damage generated source");
    fs::File::options()
        .write(true)
        .open(&generated)
        .expect("open generated source")
        .set_times(fs::FileTimes::new().set_modified(before.modified().expect("mtime")))
        .expect("restore mtime");
    let after = fs::metadata(&generated).expect("damaged metadata");
    assert_eq!(
        (before.len(), before.modified().expect("before mtime")),
        (after.len(), after.modified().expect("after mtime"))
    );
    build(&plan, &jdk, None, &dirs).expect("repair build");
    build(&clean_plan, &jdk, None, &clean_dirs).expect("clean build");
    assert_eq!(inventory(root), inventory(clean.path()));
}

#[test]
fn snapshot_damage_rebuilds_cleanly() {
    let incremental = tempfile::tempdir().expect("incremental workspace");
    let clean = tempfile::tempdir().expect("clean workspace");
    let root = incremental.path();
    let plan = fixture(root, "class A { static class Inner {} }", None);
    let clean_plan = fixture(clean.path(), "class A { static class Inner {} }", None);
    let dirs = JuxDirs::from_root(root.join("jux-home")).expect("dirs");
    let clean_dirs = JuxDirs::from_root(clean.path().join("jux-home")).expect("clean dirs");
    let jdk = jdk();
    assert_eq!(
        build(&plan, &jdk, None, &dirs)
            .expect("initial build")
            .stats
            .javac_modules_invoked,
        1
    );
    let namespace = dirs.build_cache_dir().join("v2");
    let shard = fs::read_dir(namespace)
        .expect("shards")
        .next()
        .expect("shard")
        .expect("entry")
        .path();
    let snapshot = fs::read_dir(shard)
        .expect("snapshots")
        .map(|e| e.expect("entry").path())
        .find(|p| p.is_dir())
        .expect("snapshot");
    let class = snapshot.join("tree/classes/A.class");
    let mut bytes = fs::read(&class).expect("snapshot class");
    bytes[0] ^= 1;
    fs::write(class, bytes).expect("damage snapshot");
    fs::remove_dir_all(root.join("target")).expect("remove managed outputs and state");
    let rebuilt = build(&plan, &jdk, None, &dirs).expect("rebuild damaged snapshot");
    assert_eq!(rebuilt.stats.javac_modules_invoked, 1);
    let clean_result = build(&clean_plan, &jdk, None, &clean_dirs).expect("clean build");
    assert_eq!(clean_result.stats.javac_modules_invoked, 1);
    assert_eq!(inventory(root), inventory(clean.path()));
    fs::remove_dir_all(root.join("target")).expect("remove managed outputs and state");
    let restored = build(&plan, &jdk, None, &dirs).expect("restore repaired snapshot");
    assert_eq!(restored.stats.javac_modules_invoked, 0);
    assert!(restored.stats.cache_hits > 0);
    assert_eq!(inventory(root), inventory(clean.path()));
}

#[test]
fn clean_parity_deleted_source() {
    clean_parity_source_case(
        "class A {}",
        Some("class B {}"),
        "class A {}",
        None,
        "target/classes/B.class",
        true,
    );
}

#[test]
fn clean_parity_removed_inner_class() {
    clean_parity_source_case(
        "class A { static class Inner {} }",
        None,
        "class A {}",
        None,
        "target/classes/A$Inner.class",
        false,
    );
}

fn processor_plan(jdk: &InstalledJdk, root: &Path, enabled: &str) -> BuildPlan {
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
            .expect("compile processor")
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
            .expect("package processor")
            .success()
    );
    let mut plan = fixture(root, "class A {}", None);
    fs::write(root.join("processor.txt"), enabled).expect("processor config");
    plan.modules[0]
        .processor_path
        .push(jux_build::PathEntry::Jar {
            path: jar,
            digest: "fixture".into(),
            logical_filename: "processor.jar".into(),
        });
    plan.modules[0].cache_policy = CachePolicy::UncacheableByDefault;
    plan.modules[0].options = vec!["-processor".into(), "Generate".into()];
    plan
}

#[test]
fn clean_parity_stopped_apt_output() {
    let incremental = tempfile::tempdir().expect("incremental workspace");
    let clean = tempfile::tempdir().expect("clean workspace");
    let jdk = jdk();
    let root = incremental.path();
    let plan = processor_plan(&jdk, root, "yes");
    let clean_plan = processor_plan(&jdk, clean.path(), "no");
    let dirs = JuxDirs::from_root(root.join("jux-home")).expect("incremental dirs");
    let clean_dirs = JuxDirs::from_root(clean.path().join("jux-home")).expect("clean dirs");
    build(&plan, &jdk, None, &dirs).expect("initial build");
    assert!(root.join("target/classes/GeneratedHelper.class").is_file());
    assert!(
        root.join("target/jux/generated-sources/apt/main/GeneratedHelper.java")
            .is_file()
    );
    fs::write(root.join("processor.txt"), "no").expect("stop generation");
    let changed = build(&plan, &jdk, None, &dirs).expect("incremental build");
    assert_eq!(
        changed.stats.javac_modules_invoked, 1,
        "unknown processor must execute again"
    );
    let clean_result = build(&clean_plan, &jdk, None, &clean_dirs).expect("clean build");
    assert_eq!(
        clean_result.stats.javac_modules_invoked, 1,
        "clean twin must invoke javac"
    );
    assert_eq!(
        clean_result.stats.cache_hits, 0,
        "clean twin must not hit cache"
    );
    assert_eq!(
        inventory(root),
        inventory(clean.path()),
        "incremental differs from clean build"
    );
}

#[test]
fn clean_parity_deleted_reference() {
    const CLIENT: &str = "class Client { Library value; }";
    fn setup(root: &Path, with_library: bool) -> BuildPlan {
        let up = root.join("up");
        let down = root.join("down");
        let mut upstream = fixture(&up, "class Library {}", None).modules.remove(0);
        if !with_library {
            fs::remove_file(up.join("src/A.java")).expect("remove library source");
        }
        upstream.id = "up".into();
        let mut downstream = fixture(&down, CLIENT, None).modules.remove(0);
        downstream.id = "down".into();
        downstream
            .classpath
            .push(jux_build::PathEntry::Module { id: "up".into() });
        BuildPlan {
            modules: vec![upstream, downstream],
        }
    }
    fn errors(
        error: jux_build::BuildError,
        root: &Path,
    ) -> Vec<(String, PathBuf, jux_base::Utf8Range)> {
        let jux_build::BuildError::Compile {
            module,
            diagnostics,
            ..
        } = error
        else {
            panic!("expected compilation error");
        };
        assert_eq!(module, "down", "failure must belong to downstream module");
        let mut errors: Vec<_> = diagnostics
            .into_iter()
            .filter(|diagnostic| diagnostic.kind == jux_javacd::DiagnosticKind::Error)
            .map(|diagnostic| {
                let path = diagnostic.path.expect("error source path");
                let relative = path
                    .strip_prefix(root)
                    .expect("source inside fixture root")
                    .to_path_buf();
                let range = diagnostic.range.expect("error source range");
                assert_eq!(relative, Path::new("down/src/A.java"));
                let start = range.start().as_u32() as usize;
                let end = range.end().as_u32() as usize;
                assert_eq!(
                    &CLIENT[start..end],
                    "Library",
                    "error must identify the deleted reference"
                );
                (diagnostic.code, relative, range)
            })
            .collect();
        assert!(!errors.is_empty(), "compiler returned no error diagnostics");
        errors.sort();
        errors
    }
    let incremental = tempfile::tempdir().expect("incremental workspace");
    let clean = tempfile::tempdir().expect("clean workspace");
    let root = incremental.path();
    let plan = setup(root, true);
    let clean_plan = setup(clean.path(), false);
    let dirs = JuxDirs::from_root(root.join("jux-home")).expect("incremental dirs");
    let clean_dirs = JuxDirs::from_root(clean.path().join("jux-home")).expect("clean dirs");
    let jdk = jdk();
    let initial = build(&plan, &jdk, None, &dirs).expect("initial build");
    assert_eq!(initial.stats.javac_modules_invoked, 2);
    assert!(root.join("down/target/classes/Client.class").is_file());
    fs::remove_file(root.join("up/src/A.java")).expect("delete upstream source");
    let incremental_error =
        build(&plan, &jdk, None, &dirs).expect_err("incremental compilation must fail");
    let clean_error =
        build(&clean_plan, &jdk, None, &clean_dirs).expect_err("clean compilation must fail");
    assert!(
        !root.join("down/target/classes/Client.class").exists(),
        "failed compile retained stale downstream class"
    );
    assert_eq!(
        errors(incremental_error, root),
        errors(clean_error, clean.path()),
        "diagnostics differ"
    );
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
    let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
    let plan = processor_plan(&jdk, root, "yes");
    for _ in 0..2 {
        assert_eq!(
            build(&plan, &jdk, None, &dirs)
                .expect("uncached processor")
                .stats
                .javac_modules_invoked,
            1
        );
    }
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

#[test]
fn declared_processor_inputs_control_reuse_and_must_remain_readable() {
    let dir = tempfile::tempdir().expect("workspace");
    let root = dir.path();
    let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
    let jdk = jdk();
    let mut plan = processor_plan(&jdk, root, "yes");
    let config = root.join("processor.txt");
    let generated = root.join("target/classes/GeneratedHelper.class");
    plan.modules[0].cache_policy = CachePolicy::CacheableWithDeclaredInputs;
    plan.modules[0].declared_inputs = vec!["processor.txt".into(), "settings".into()];
    fs::create_dir(root.join("settings")).expect("input directory");
    let compile = |plan: &BuildPlan| {
        build(plan, &jdk, None, &dirs)
            .expect("build")
            .stats
            .javac_modules_invoked
    };
    assert_eq!(compile(&plan), 1);
    assert!(generated.is_file());
    assert_eq!(compile(&plan), 0);
    plan.modules[0].declared_inputs.reverse();
    assert_eq!(compile(&plan), 1, "ordered input list changed");
    fs::write(root.join("settings/extra"), "changed").expect("directory input");
    assert_eq!(compile(&plan), 1);
    fs::write(&config, "no").expect("disable generation");
    assert_eq!(compile(&plan), 1);
    assert!(!generated.exists());
    fs::write(&config, "yes").expect("restore config");
    assert_eq!(compile(&plan), 0, "restore previous compilation from cache");
    assert!(generated.is_file());
    fs::remove_file(config).expect("delete config");
    let error = build(&plan, &jdk, None, &dirs).expect_err("missing declared input");
    assert!(
        matches!(&error, jux_build::BuildError::Invalid(reason) if reason.contains("processor.txt")),
        "{error}"
    );
    assert!(
        !generated.exists(),
        "stale processor output must not survive"
    );
}

#[test]
fn conflicting_processor_cache_policies_are_not_executable() {
    let dir = tempfile::tempdir().expect("workspace");
    let root = dir.path();
    let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
    let jdk = jdk();
    let mut plan = fixture(root, "class A {}", None);
    plan.modules[0]
        .declared_inputs
        .push("resources/stable.txt".into());
    for policy in [
        CachePolicy::CacheablePure,
        CachePolicy::UncacheableByDefault,
        CachePolicy::OptInPureOnly,
    ] {
        plan.modules[0].cache_policy = policy;
        assert!(
            matches!(build(&plan, &jdk, None, &dirs), Err(jux_build::BuildError::Invalid(reason)) if reason.contains("declared processor inputs"))
        );
    }
    plan.modules[0].cache_policy = CachePolicy::CacheablePure;
    plan.modules[0].declared_inputs.clear();
    plan.modules[0]
        .processor_path
        .push(jux_build::PathEntry::Jar {
            path: root.join("processor.jar"),
            digest: "fixture".into(),
            logical_filename: "processor.jar".into(),
        });
    assert!(
        matches!(build(&plan, &jdk, None, &dirs), Err(jux_build::BuildError::Invalid(reason)) if reason.contains("processor path"))
    );
}
