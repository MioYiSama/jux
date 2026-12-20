//! Workload and ABI invalidation contracts exercised against a real JDK.
use jux_build::{BuildPlan, CachePolicy, ModulePlan, PathEntry, build};
use jux_cache::JuxDirs;
use jux_jdk::InstalledJdk;
use std::{
    fs::{self, File, FileTimes},
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

fn jdk() -> InstalledJdk {
    let exe = if cfg!(windows) { "javac.exe" } else { "javac" };
    let home = std::env::var_os("JAVA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.join("bin").join(exe).is_file())
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|p| p.join(exe))
                .find(|p| p.is_file())
                .and_then(|p| fs::canonicalize(p).ok())
                .and_then(|p| p.parent()?.parent().map(Path::to_path_buf))
        })
        .expect("a JDK with javac is required");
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
        id: "test".into(),
        vendor: "test".into(),
        version,
        channel: "ga".into(),
        home,
        adopted: true,
    }
}
fn write_old(path: &Path, text: &str, tick: u64) {
    fs::write(path, text).expect("write source");
    File::options()
        .write(true)
        .open(path)
        .expect("open source")
        .set_times(
            FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000 + tick)),
        )
        .expect("set timestamp");
}
fn module(id: &str, root: &Path, classpath: Vec<PathEntry>) -> ModulePlan {
    ModulePlan {
        id: id.into(),
        root: root.into(),
        sources: vec!["src".into()],
        resources: vec![],
        classpath,
        modulepath: vec![],
        processor_path: vec![],
        options: vec![],
        cache_policy: CachePolicy::CacheablePure,
        declared_inputs: vec![],
        test: false,
    }
}
#[test]
fn hot_build_avoids_io_and_abi_controls_downstream_recompilation() {
    let tmp = tempfile::tempdir().expect("workspace");
    let root = tmp.path();
    let upstream = root.join("up");
    let downstream = root.join("down");
    fs::create_dir_all(upstream.join("src")).expect("upstream source");
    fs::create_dir_all(downstream.join("src")).expect("downstream source");
    let source = upstream.join("src/Library.java");
    write_old(
        &source,
        "public class Library { public static final int VALUE=1; public int f(){return 1;} }",
        1,
    );
    write_old(
        &downstream.join("src/Client.java"),
        "public class Client { int x=Library.VALUE; }",
        1,
    );
    let plan = BuildPlan {
        modules: vec![
            module("up", &upstream, vec![]),
            module(
                "down",
                &downstream,
                vec![PathEntry::Module { id: "up".into() }],
            ),
        ],
    };
    let jdk = jdk();
    let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
    assert_eq!(
        build(&plan, &jdk, None, &dirs)
            .expect("cold build")
            .stats
            .javac_modules_invoked,
        2
    );
    let hot = build(&plan, &jdk, None, &dirs).expect("hot build");
    assert_eq!(hot.stats.javac_modules_invoked, 0);
    assert_eq!(hot.stats.bytes_read, 0);
    write_old(
        &source,
        "public class Library { public static final int VALUE=1; public int f(){return 2;} }",
        2,
    );
    assert_eq!(
        build(&plan, &jdk, None, &dirs)
            .expect("body change")
            .stats
            .javac_modules_invoked,
        1
    );
    write_old(
        &source,
        "public class Library { public static final int VALUE=2; public int f(){return 2;} }",
        3,
    );
    assert_eq!(
        build(&plan, &jdk, None, &dirs)
            .expect("constant change")
            .stats
            .javac_modules_invoked,
        2
    );
}

#[test]
fn same_stat_input_constant() {
    for replace in [false, true] {
        let tmp = tempfile::tempdir().expect("workspace");
        let root = tmp.path();
        let upstream = root.join("up");
        let downstream = root.join("down");
        fs::create_dir_all(upstream.join("src")).expect("upstream source");
        fs::create_dir_all(downstream.join("src")).expect("downstream source");
        let source = upstream.join("src/Library.java");
        let first = "public class Library { public static final int VALUE=1; }";
        let second = "public class Library { public static final int VALUE=2; }";
        write_old(&source, first, 1);
        write_old(
            &downstream.join("src/Client.java"),
            "public class Client { int x=Library.VALUE; }",
            1,
        );
        let plan = BuildPlan {
            modules: vec![
                module("up", &upstream, vec![]),
                module(
                    "down",
                    &downstream,
                    vec![PathEntry::Module { id: "up".into() }],
                ),
            ],
        };
        let jdk = jdk();
        let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
        assert_eq!(
            build(&plan, &jdk, None, &dirs)
                .expect("cold")
                .stats
                .javac_modules_invoked,
            2
        );
        write_old(&source, first, 1);
        let unchanged = build(&plan, &jdk, None, &dirs).expect("identical rewrite");
        assert_eq!(unchanged.stats.javac_modules_invoked, 0);
        assert!(unchanged.stats.bytes_read > 0, "changed stamp must rehash");
        let hot = build(&plan, &jdk, None, &dirs).expect("hot after rewrite");
        assert_eq!(
            (hot.stats.javac_modules_invoked, hot.stats.bytes_read),
            (0, 0)
        );
        let before = fs::metadata(&source).expect("before metadata");
        if replace {
            let replacement = upstream.join("src/replacement");
            write_old(&replacement, second, 1);
            fs::rename(replacement, &source).expect("replace source");
        } else {
            write_old(&source, second, 1);
        }
        let after = fs::metadata(&source).expect("after metadata");
        assert_eq!(
            (before.len(), before.modified().expect("before mtime")),
            (after.len(), after.modified().expect("after mtime"))
        );
        let changed = build(&plan, &jdk, None, &dirs).expect("changed build");
        assert_eq!(
            changed.stats.javac_modules_invoked, 2,
            "constant edit must rebuild both modules"
        );
        assert!(changed.stats.bytes_read > 0, "real edit must read content");
        let hot = build(&plan, &jdk, None, &dirs).expect("hot after constant edit");
        assert_eq!(
            (hot.stats.javac_modules_invoked, hot.stats.bytes_read),
            (0, 0)
        );
        let class = fs::read(downstream.join("target/classes/Client.class")).expect("client class");
        let clean_dirs = JuxDirs::from_root(root.join("clean-home")).expect("clean dirs");
        fs::remove_dir_all(upstream.join("target")).expect("remove upstream target");
        fs::remove_dir_all(downstream.join("target")).expect("remove downstream target");
        assert_eq!(
            build(&plan, &jdk, None, &clean_dirs)
                .expect("clean build")
                .stats
                .javac_modules_invoked,
            2
        );
        assert_eq!(
            class,
            fs::read(downstream.join("target/classes/Client.class")).expect("clean class")
        );
        let hot = build(&plan, &jdk, None, &clean_dirs).expect("hot");
        assert_eq!(
            (hot.stats.javac_modules_invoked, hot.stats.bytes_read),
            (0, 0)
        );
    }
}

#[test]
fn missing_stamp_and_legacy_state_are_not_trusted() {
    let tmp = tempfile::tempdir().expect("workspace");
    let root = tmp.path();
    fs::create_dir_all(root.join("src")).expect("source directory");
    let source = root.join("src/A.java");
    write_old(&source, "public class A {}", 1);
    let plan = BuildPlan {
        modules: vec![module("app", root, vec![])],
    };
    let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
    let jdk = jdk();
    build(&plan, &jdk, None, &dirs).expect("cold build");
    let id = format!("{}-main", blake3::hash(b"app").to_hex());
    let state_path = root.join("target/jux/state").join(format!("{id}.rkyv"));
    let mut name = fs::canonicalize(root)
        .expect("canonical root")
        .to_string_lossy()
        .into_owned();
    name.push('\0');
    name.push_str(&id);
    let digest = jux_base::Digest::hash(name.as_bytes());
    let namespace = jux_cache::rkyv_cache::CacheNamespace::new(*b"BLDSTAT2", digest);
    let read_state = || {
        let bytes = jux_cache::rkyv_cache::read(&state_path, namespace, |bytes| {
            rkyv::from_bytes::<Vec<u8>, rkyv::rancor::Error>(bytes)
        })
        .expect("read state")
        .expect("state exists");
        serde_json::from_slice::<serde_json::Value>(&bytes).expect("state json")
    };
    let write = |state: &serde_json::Value, namespace| {
        let json = serde_json::to_vec(state).expect("serialize state");
        let archive = rkyv::to_bytes::<rkyv::rancor::Error>(&json).expect("archive state");
        jux_cache::rkyv_cache::write(&state_path, namespace, &archive).expect("write state");
    };
    let mut state = read_state();
    for file in state["files"].as_object_mut().expect("files").values_mut() {
        file["stamp"] = serde_json::Value::Null;
    }
    write(&state, namespace);
    let missing = build(&plan, &jdk, None, &dirs).expect("missing source stamp");
    assert!(
        missing.stats.bytes_read > 0,
        "missing source stamp must rehash"
    );
    assert_eq!(missing.stats.javac_modules_invoked, 0);
    let hot = build(&plan, &jdk, None, &dirs).expect("hot after rehash");
    assert_eq!(
        (hot.stats.javac_modules_invoked, hot.stats.bytes_read),
        (0, 0)
    );
    let class = root.join("target/classes/A.class");
    let original = fs::read(&class).expect("original class");
    let damage = || {
        let modified = fs::metadata(&class)
            .expect("class metadata")
            .modified()
            .expect("mtime");
        let mut bytes = original.clone();
        bytes[0] ^= 1;
        fs::write(&class, bytes).expect("damage class");
        File::options()
            .write(true)
            .open(&class)
            .expect("open class")
            .set_times(FileTimes::new().set_modified(modified))
            .expect("restore mtime");
    };
    damage();
    let mut state = read_state();
    state["output_metadata"].as_array_mut().expect("outputs")[0]["stamp"] = serde_json::Value::Null;
    write(&state, namespace);
    build(&plan, &jdk, None, &dirs).expect("missing output stamp");
    assert_eq!(fs::read(&class).expect("restored class"), original);
    let state = read_state();
    damage();
    let legacy = jux_cache::rkyv_cache::CacheNamespace::new(*b"BLDSTAT1", digest);
    write(&state, legacy);
    let rebuilt = build(&plan, &jdk, None, &dirs).expect("legacy state");
    assert!(
        rebuilt.stats.bytes_read > 0,
        "legacy state must not reuse fingerprints"
    );
    assert_eq!(fs::read(&class).expect("restored legacy class"), original);
}

#[test]
fn automatic_module_name_is_preserved_through_cas_for_compile_and_run() {
    let tmp = tempfile::tempdir().expect("workspace");
    let root = tmp.path();
    let jdk = jdk();
    let bin = |name: &str| {
        jdk.home.join("bin").join(if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        })
    };
    let libsrc = root.join("libsrc/p");
    let libclasses = root.join("libclasses");
    fs::create_dir_all(&libsrc).expect("lib source");
    fs::create_dir_all(&libclasses).expect("lib classes");
    let source = libsrc.join("Library.java");
    fs::write(
        &source,
        "package p; public class Library { public static String value() { return \"ok\"; } }",
    )
    .expect("library source");
    assert!(
        std::process::Command::new(bin("javac"))
            .arg("-d")
            .arg(&libclasses)
            .arg(&source)
            .status()
            .expect("javac")
            .success()
    );
    let original = root.join("acme.lib-1.0.jar");
    assert!(
        std::process::Command::new(bin("jar"))
            .arg("cf")
            .arg(&original)
            .arg("-C")
            .arg(&libclasses)
            .arg(".")
            .status()
            .expect("jar")
            .success()
    );
    let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
    let cas = jux_cache::CasStore::new(dirs.cas_dir());
    let digest = cas
        .put_jar_bytes(&fs::read(&original).expect("jar bytes"), None)
        .expect("CAS jar");
    let entry = PathEntry::Jar {
        path: cas.jar_path(digest),
        digest: digest.to_string(),
        logical_filename: "acme.lib-1.0.jar".into(),
    };
    let project = root.join("project");
    fs::create_dir_all(project.join("src/app")).expect("project source");
    fs::write(
        project.join("src/module-info.java"),
        "module app { requires acme.lib; }",
    )
    .expect("module descriptor");
    fs::write(project.join("src/app/Main.java"), "package app; public class Main { public static void main(String[] a) { System.out.print(p.Library.value()); } }").expect("main");
    let mut target = module("app", &project, vec![]);
    target.modulepath.push(entry.clone());
    let result = build(
        &BuildPlan {
            modules: vec![target],
        },
        &jdk,
        None,
        &dirs,
    )
    .expect("modular build");
    let mut paths = vec![result.outputs["app"].clone()];
    paths.extend(
        jux_build::runtime_paths(&[entry], &result.outputs, &dirs, true).expect("module path"),
    );
    let output = std::process::Command::new(bin("java"))
        .arg("--module-path")
        .arg(std::env::join_paths(paths).expect("join module path"))
        .args(["--module", "app/app.Main"])
        .output()
        .expect("run module");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"ok");
}

#[test]
fn sibling_scaling_reports_the_scan_without_recompiling_or_rehashing() {
    let jdk = jdk();
    let tmp = tempfile::tempdir().expect("workspace");
    let root = tmp.path();
    let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
    let mut modules = Vec::new();
    for i in 0..20 {
        let dir = root.join(format!("m{i}"));
        fs::create_dir_all(dir.join("src")).expect("source directory");
        write_old(&dir.join("src/A.java"), "class A {}", i + 10);
        modules.push(module(&format!("m{i}"), &dir, vec![]));
    }
    let small = BuildPlan {
        modules: modules[..2].to_vec(),
    };
    build(&small, &jdk, None, &dirs).expect("cold small workspace");
    let small_hot = build(&small, &jdk, None, &dirs).expect("hot small workspace");
    let large = BuildPlan { modules };
    build(&large, &jdk, None, &dirs).expect("cold extended workspace");
    let large_hot = build(&large, &jdk, None, &dirs).expect("hot extended workspace");
    assert_eq!(small_hot.stats.javac_modules_invoked, 0);
    assert_eq!(large_hot.stats.javac_modules_invoked, 0);
    assert_eq!(small_hot.stats.bytes_read, 0);
    assert_eq!(large_hot.stats.bytes_read, 0);
    assert!(
        large_hot.stats.enumerated_paths > small_hot.stats.enumerated_paths,
        "reported enumeration must include unrelated sibling scans"
    );
}

#[test]
fn changing_jar_order_invalidates_inlined_classpath_winner() {
    let tmp = tempfile::tempdir().expect("workspace");
    let root = tmp.path();
    let dirs = JuxDirs::from_root(root.join("home")).expect("dirs");
    let jdk = jdk();
    let tool = |name: &str| {
        jdk.home
            .join("bin")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    };
    let library = |value: i32| {
        let source = root.join("Library.java");
        fs::write(
            &source,
            format!("public class Library {{ public static final int VALUE = {value}; }}"),
        )
        .expect("library");
        let name = format!("library-{value}.jar");
        let path = root.join(&name);
        assert!(
            std::process::Command::new(tool("javac"))
                .arg("-d")
                .arg(root)
                .arg(&source)
                .status()
                .expect("compile library")
                .success()
        );
        assert!(
            std::process::Command::new(tool("jar"))
                .arg("cf")
                .arg(&path)
                .arg("-C")
                .arg(root)
                .arg("Library.class")
                .status()
                .expect("package library")
                .success()
        );
        let digest = jux_base::Sha256Digest::hash(&fs::read(&path).expect("jar bytes")).to_hex();
        PathEntry::Jar {
            path,
            digest,
            logical_filename: name,
        }
    };
    let mut plan = BuildPlan {
        modules: vec![module("app", root, vec![library(11), library(22)])],
    };
    fs::create_dir(root.join("src")).expect("source directory");
    fs::write(root.join("src/Client.java"),"class Client { public static void main(String[] args) { System.out.print(Library.VALUE); } }").expect("client");
    for (expected, invocations) in [("11", 1), ("22", 1), ("11", 0)] {
        let result = build(&plan, &jdk, None, &dirs).expect("build consumer");
        assert_eq!(result.stats.javac_modules_invoked, invocations);
        let output = std::process::Command::new(tool("java"))
            .arg("-cp")
            .arg(&result.outputs["app"])
            .arg("Client")
            .output()
            .expect("run consumer without libraries");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, expected.as_bytes());
        plan.modules[0].classpath.reverse();
    }
}
