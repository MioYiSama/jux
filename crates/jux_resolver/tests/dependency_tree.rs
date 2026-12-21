//! Dependency tree rendering from locked package edges.

use std::fs;
use std::path::Path;

use jux_manifest::{LoadedWorkspace, LockModule, LockPackage, Lockfile, ResolutionProfile};
use jux_resolver::{DependencyTreeNode, TreeScope, locked_dependency_tree};

const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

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

fn reference(id: &str) -> String {
    format!("pkg:{id}@{DIGEST}")
}

fn classified_reference(id: &str, classifier: &str) -> String {
    format!("pkg:{id}:{classifier}@{DIGEST}")
}

fn node(label: &str) -> DependencyTreeNode {
    DependencyTreeNode {
        label: label.to_owned(),
        shared: false,
        children: Vec::new(),
    }
}

fn shared(label: &str) -> DependencyTreeNode {
    DependencyTreeNode {
        label: label.to_owned(),
        shared: true,
        children: Vec::new(),
    }
}

#[test]
fn tree_uses_lock_edges_and_hides_raw_reference_selectors() {
    let temp = tempfile::tempdir().expect("temporary directory");
    write_file(
        temp.path(),
        "jux.toml",
        "[package]\ngroup = 'com.example'\nname = 'hello'\n[dependencies]\n'com.google.code.gson:gson' = '2.15.0'\n",
    );
    let workspace = LoadedWorkspace::load(temp.path()).expect("load workspace");
    let gson = "com.google.code.gson:gson:2.15.0";
    let error_prone = "com.google.errorprone:error_prone_annotations:2.50.0";
    let lock = Lockfile {
        package: vec![package(gson, &[error_prone]), package(error_prone, &[])],
        module: vec![LockModule {
            id: "com.example:hello".into(),
            compile: vec![reference(gson), reference(error_prone)],
            ..LockModule::default()
        }],
        ..Lockfile::default()
    };
    let tree = locked_dependency_tree(&workspace, &lock, "com.example:hello", TreeScope::Compile)
        .expect("build tree");
    assert_eq!(
        tree,
        DependencyTreeNode {
            label: "com.example:hello".into(),
            shared: false,
            children: vec![DependencyTreeNode {
                label: gson.into(),
                shared: false,
                children: vec![node(error_prone)],
            }],
        }
    );
}

#[test]
fn tree_marks_shared_subtrees_and_cycles() {
    let temp = tempfile::tempdir().expect("temporary directory");
    write_file(
        temp.path(),
        "jux.toml",
        "[package]\ngroup = 'g'\nname = 'app'\n[dependencies]\n'g:first' = '1'\n'g:second' = '1'\n",
    );
    let workspace = LoadedWorkspace::load(temp.path()).expect("load workspace");
    let lock = Lockfile {
        package: vec![
            package("g:first:1", &["g:shared:1"]),
            package("g:second:1", &["g:shared:1"]),
            package("g:shared:1", &[]),
        ],
        module: vec![LockModule {
            id: "g:app".into(),
            compile: vec![
                reference("g:first:1"),
                reference("g:second:1"),
                reference("g:shared:1"),
            ],
            ..LockModule::default()
        }],
        ..Lockfile::default()
    };
    let tree = locked_dependency_tree(&workspace, &lock, "g:app", TreeScope::Compile)
        .expect("build shared tree");
    assert_eq!(
        tree.children,
        vec![
            DependencyTreeNode {
                label: "g:first:1".into(),
                shared: false,
                children: vec![node("g:shared:1")],
            },
            DependencyTreeNode {
                label: "g:second:1".into(),
                shared: false,
                children: vec![shared("g:shared:1")],
            },
        ]
    );

    write_file(
        temp.path(),
        "jux.toml",
        "[package]\ngroup = 'g'\nname = 'cycle'\n[dependencies]\n'g:a' = '1'\n",
    );
    let workspace = LoadedWorkspace::load(temp.path()).expect("load cycle workspace");
    let cycle = Lockfile {
        package: vec![package("g:a:1", &["g:b:1"]), package("g:b:1", &["g:a:1"])],
        module: vec![LockModule {
            id: "g:cycle".into(),
            compile: vec![reference("g:a:1"), reference("g:b:1")],
            ..LockModule::default()
        }],
        ..Lockfile::default()
    };
    let tree = locked_dependency_tree(&workspace, &cycle, "g:cycle", TreeScope::Compile)
        .expect("build cycle tree");
    assert_eq!(
        tree.children,
        vec![DependencyTreeNode {
            label: "g:a:1".into(),
            shared: false,
            children: vec![DependencyTreeNode {
                label: "g:b:1".into(),
                shared: false,
                children: vec![shared("g:a:1")],
            }],
        }]
    );
}

#[test]
fn tree_respects_all_scopes_and_profile_visibility() {
    let temp = tempfile::tempdir().expect("temporary directory");
    write_file(
        temp.path(),
        "jux.toml",
        "[package]\ngroup = 'g'\nname = 'app'\n[dependencies]\n'g:compile' = '1'\n[provided-dependencies]\n'g:provided' = '1'\n[runtime-dependencies]\n'g:runtime' = '1'\n[test-dependencies]\n'g:test' = '1'\n[annotation-processors]\n'g:processor' = '1'\n",
    );
    let workspace = LoadedWorkspace::load(temp.path()).expect("load workspace");
    let packages = vec![
        package("g:compile:1", &[]),
        package("g:provided:1", &[]),
        package("g:runtime:1", &[]),
        package("g:test:1", &[]),
        package("g:processor:1", &[]),
    ];
    let make_lock = |resolver, module: LockModule| Lockfile {
        resolver,
        package: packages.clone(),
        module: vec![module],
        ..Lockfile::default()
    };
    let module = LockModule {
        id: "g:app".into(),
        compile: vec![reference("g:compile:1"), reference("g:provided:1")],
        runtime: vec![reference("g:compile:1"), reference("g:runtime:1")],
        test_compile: vec![
            reference("g:compile:1"),
            reference("g:provided:1"),
            reference("g:test:1"),
        ],
        test_runtime: vec![
            reference("g:compile:1"),
            reference("g:runtime:1"),
            reference("g:test:1"),
        ],
        processor: vec![reference("g:processor:1")],
    };
    let lock = make_lock(ResolutionProfile::PubGrub, module.clone());
    let labels = |scope| {
        let tree = locked_dependency_tree(&workspace, &lock, "g:app", scope).expect("build tree");
        tree.children
            .into_iter()
            .map(|child| child.label)
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(TreeScope::Compile), ["g:compile:1", "g:provided:1"]);
    assert_eq!(labels(TreeScope::Runtime), ["g:compile:1", "g:runtime:1"]);
    assert_eq!(
        labels(TreeScope::TestCompile),
        ["g:compile:1", "g:provided:1", "g:test:1"]
    );
    assert_eq!(
        labels(TreeScope::TestRuntime),
        ["g:compile:1", "g:runtime:1", "g:test:1"]
    );
    assert_eq!(labels(TreeScope::Processor), ["g:processor:1"]);

    let mut compat_module = module;
    compat_module.test_compile.push(reference("g:runtime:1"));
    let compat = make_lock(ResolutionProfile::MavenCompat, compat_module);
    let test_compile = locked_dependency_tree(&workspace, &compat, "g:app", TreeScope::TestCompile)
        .expect("build compat tree");
    assert_eq!(
        test_compile
            .children
            .iter()
            .map(|child| child.label.as_str())
            .collect::<Vec<_>>(),
        ["g:compile:1", "g:provided:1", "g:runtime:1", "g:test:1"]
    );
    assert_eq!(
        locked_dependency_tree(&workspace, &compat, "g:app", TreeScope::TestRuntime)
            .expect("build compat runtime tree")
            .children
            .iter()
            .map(|child| child.label.as_str())
            .collect::<Vec<_>>(),
        ["g:compile:1", "g:runtime:1", "g:test:1"]
    );
}

#[test]
fn tree_filters_package_edges_to_the_selected_scope_entries() {
    let temp = tempfile::tempdir().expect("temporary directory");
    write_file(
        temp.path(),
        "jux.toml",
        "[package]\ngroup = 'g'\nname = 'app'\n[dependencies]\n'g:root' = '1'\n",
    );
    let workspace = LoadedWorkspace::load(temp.path()).expect("load workspace");
    let filtered = Lockfile {
        package: vec![
            package("g:root:1", &["g:transitive:1"]),
            package("g:transitive:1", &[]),
        ],
        module: vec![LockModule {
            id: "g:app".into(),
            compile: vec![reference("g:root:1")],
            runtime: vec![reference("g:root:1"), reference("g:transitive:1")],
            ..LockModule::default()
        }],
        ..Lockfile::default()
    };
    let compile = locked_dependency_tree(&workspace, &filtered, "g:app", TreeScope::Compile)
        .expect("build compile tree");
    assert_eq!(
        compile.children,
        vec![node("g:root:1")],
        "compile tree must not include runtime-only locked entries"
    );
    let runtime = locked_dependency_tree(&workspace, &filtered, "g:app", TreeScope::Runtime)
        .expect("build runtime tree");
    assert_eq!(
        runtime.children,
        vec![DependencyTreeNode {
            label: "g:root:1".into(),
            shared: false,
            children: vec![node("g:transitive:1")],
        }]
    );
}

#[test]
fn tree_handles_classifiers_and_module_paths() {
    let temp = tempfile::tempdir().expect("temporary directory");
    write_file(
        temp.path(),
        "jux.toml",
        "[workspace]\nmembers = ['app', 'lib']\n",
    );
    write_file(
        temp.path(),
        "app/jux.toml",
        "[package]\ngroup = 'com.example'\nname = 'app'\n[dependencies]\n'com.example:lib' = { path = '../lib' }\n'org.classified:artifact' = { version = '1.0', classifier = 'linux' }\n",
    );
    write_file(
        temp.path(),
        "lib/jux.toml",
        "[package]\ngroup = 'com.example'\nname = 'lib'\n[dependencies]\n'g:leaf' = '1'\n",
    );
    let workspace = LoadedWorkspace::load(temp.path()).expect("load workspace");
    let leaf = "g:leaf:1";
    let classified = "org.classified:artifact:1.0";
    let lock = Lockfile {
        package: vec![package(leaf, &[]), package(classified, &[])],
        module: vec![
            LockModule {
                id: "com.example:app".into(),
                compile: vec![
                    "module:com.example:lib".into(),
                    reference(leaf),
                    classified_reference(classified, "linux"),
                    classified_reference(classified, "linux"),
                ],
                ..LockModule::default()
            },
            LockModule {
                id: "com.example:lib".into(),
                compile: vec![reference(leaf)],
                ..LockModule::default()
            },
        ],
        ..Lockfile::default()
    };
    let tree = locked_dependency_tree(&workspace, &lock, "com.example:app", TreeScope::Compile)
        .expect("build module tree");
    assert_eq!(
        tree,
        DependencyTreeNode {
            label: "com.example:app".into(),
            shared: false,
            children: vec![
                DependencyTreeNode {
                    label: "com.example:lib".into(),
                    shared: false,
                    children: vec![node(leaf)],
                },
                node("org.classified:artifact:1.0:linux"),
            ],
        }
    );
}

#[test]
fn empty_tree_keeps_only_the_module_root() {
    let temp = tempfile::tempdir().expect("temporary directory");
    write_file(
        temp.path(),
        "jux.toml",
        "[package]\ngroup = 'com.example'\nname = 'empty'\n",
    );
    let workspace = LoadedWorkspace::load(temp.path()).expect("load workspace");
    let lock = Lockfile {
        module: vec![LockModule {
            id: "com.example:empty".into(),
            ..LockModule::default()
        }],
        ..Lockfile::default()
    };
    let tree = locked_dependency_tree(&workspace, &lock, "com.example:empty", TreeScope::Compile)
        .expect("build empty tree");
    assert_eq!(
        tree,
        DependencyTreeNode {
            label: "com.example:empty".into(),
            shared: false,
            children: Vec::new(),
        }
    );
}
