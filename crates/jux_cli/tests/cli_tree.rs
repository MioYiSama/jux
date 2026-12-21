//! End-to-end dependency tree output.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use jux_manifest::{LoadedWorkspace, LockModule, LockPackage, Lockfile};
use tempfile::TempDir;

const JUX: &str = env!("CARGO_BIN_EXE_jux");
const DIGEST: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn write_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
    fs::write(path, content).expect("write fixture");
}

fn package(id: &str, dependencies: &[&str]) -> LockPackage {
    let mut parts = id.splitn(3, ':');
    let group = parts.next().expect("group");
    let artifact = parts.next().expect("artifact");
    let version = parts.next().expect("version");
    LockPackage {
        id: id.to_owned(),
        group: group.to_owned(),
        artifact: artifact.to_owned(),
        version: version.to_owned(),
        dependencies: dependencies.iter().map(|id| (*id).to_owned()).collect(),
        ..LockPackage::default()
    }
}

fn entry(id: &str) -> String {
    format!("pkg:{id}@v1:{DIGEST}:6a6172:782e6a6172")
}

fn classified_entry(id: &str, classifier: &str) -> String {
    format!("pkg:{id}:{classifier}@v1:{DIGEST}:6a6172:782e6a6172")
}

fn save_lock(root: &Path, packages: Vec<LockPackage>, modules: Vec<LockModule>) {
    let workspace = LoadedWorkspace::load(root).expect("load workspace");
    let lock = Lockfile {
        manifest_hash: format!("sha256:{}", workspace.manifest_hash()),
        package: packages,
        module: modules,
        ..Lockfile::default()
    };
    lock.save(&root.join("jux.lock")).expect("save lock");
}

fn run_tree(root: &Path, args: &[&str]) -> Output {
    Command::new(JUX)
        .current_dir(root)
        .env("JUX_HOME", root.join("jux-home"))
        .env("HOME", root)
        .env("USERPROFILE", root)
        .args(["tree"])
        .args(args)
        .output()
        .expect("run jux tree")
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn tree_renders_nested_runtime_dependencies_and_hides_raw_entries() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    write_file(
        root,
        "jux.toml",
        "[package]\ngroup = 'com.example'\nname = 'hello'\n[runtime-dependencies]\n'com.google.code.gson:gson' = '2.15.0'\n",
    );
    let gson = "com.google.code.gson:gson:2.15.0";
    let error_prone = "com.google.errorprone:error_prone_annotations:2.50.0";
    save_lock(
        root,
        vec![package(gson, &[error_prone]), package(error_prone, &[])],
        vec![LockModule {
            id: "com.example:hello".into(),
            compile: Vec::new(),
            runtime: vec![entry(gson), entry(error_prone)],
            ..LockModule::default()
        }],
    );

    let output = run_tree(root, &["--scope", "runtime"]);
    assert_eq!(
        stdout(&output),
        "com.example:hello\n└── com.google.code.gson:gson:2.15.0\n    └── com.google.errorprone:error_prone_annotations:2.50.0\n"
    );

    let compile = run_tree(root, &["--scope", "compile"]);
    assert_eq!(stdout(&compile), "com.example:hello\n");
    assert!(!stdout(&compile).contains("pkg:"));
}

#[test]
fn tree_renders_module_paths_classifiers_and_shared_markers() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    write_file(root, "jux.toml", "[workspace]\nmembers = ['app', 'lib']\n");
    write_file(
        root,
        "app/jux.toml",
        "[package]\ngroup = 'com.example'\nname = 'app'\n[dependencies]\n'com.example:lib' = { path = '../lib' }\n'org.classified:artifact' = { version = '1.0', classifier = 'linux' }\n",
    );
    write_file(
        root,
        "lib/jux.toml",
        "[package]\ngroup = 'com.example'\nname = 'lib'\n[dependencies]\n'com.google.code.gson:gson' = '2.15.0'\n",
    );
    let lib = "com.example:lib";
    let gson = "com.google.code.gson:gson:2.15.0";
    let error_prone = "com.google.errorprone:error_prone_annotations:2.50.0";
    let classified = "org.classified:artifact:1.0";
    save_lock(
        root,
        vec![
            package(gson, &[error_prone]),
            package(error_prone, &[]),
            package(classified, &[]),
        ],
        vec![
            LockModule {
                id: "com.example:app".into(),
                compile: vec![
                    format!("module:{lib}"),
                    entry(gson),
                    entry(error_prone),
                    classified_entry(classified, "linux"),
                ],
                ..LockModule::default()
            },
            LockModule {
                id: lib.into(),
                compile: vec![entry(gson), entry(error_prone)],
                ..LockModule::default()
            },
        ],
    );

    let app = run_tree(root, &["-p", "com.example:app"]);
    assert_eq!(
        stdout(&app),
        "com.example:app\n├── com.example:lib\n│   └── com.google.code.gson:gson:2.15.0\n│       └── com.google.errorprone:error_prone_annotations:2.50.0\n└── org.classified:artifact:1.0:linux\n"
    );

    let library = run_tree(root, &["-p", "lib"]);
    assert_eq!(
        stdout(&library),
        "com.example:lib\n└── com.google.code.gson:gson:2.15.0\n    └── com.google.errorprone:error_prone_annotations:2.50.0\n"
    );
}

#[test]
fn tree_marks_shared_subtrees_across_branches() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    write_file(
        root,
        "jux.toml",
        "[package]\ngroup = 'g'\nname = 'app'\n[dependencies]\n'g:first' = '1'\n'g:second' = '1'\n",
    );
    save_lock(
        root,
        vec![
            package("g:first:1", &["g:shared:1"]),
            package("g:second:1", &["g:shared:1"]),
            package("g:shared:1", &[]),
        ],
        vec![LockModule {
            id: "g:app".into(),
            compile: vec![entry("g:first:1"), entry("g:second:1"), entry("g:shared:1")],
            ..LockModule::default()
        }],
    );
    let output = run_tree(root, &[]);
    assert_eq!(
        stdout(&output),
        "g:app\n├── g:first:1\n│   └── g:shared:1\n└── g:second:1\n    └── g:shared:1 (*)\n"
    );
}
