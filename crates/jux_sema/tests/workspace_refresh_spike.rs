//! Cold-oracle and publication experiments for external workspace changes.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use jux_base::{FileId, Utf8Offset};
use jux_sema::{NavigationTarget, QueryEventKind};

use jux_sema::{AnalysisHost, CompilationView};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    archive: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create fixture directory");
        let archive = dir.path().join("library.jar");
        Self { dir, archive }
    }

    fn library(&self, parameter: &str) {
        let root = self.dir.path().join("build");
        fs::create_dir_all(&root).expect("create build directory");
        let source = root.join("Library.java");
        fs::write(
            &source,
            format!(
                "package lib; public class Library {{ public void call({parameter} value) {{}} }}"
            ),
        )
        .expect("write library");
        run(
            "javac",
            &[
                "-proc:none",
                "-d",
                root.to_str().expect("UTF-8 path"),
                source.to_str().expect("UTF-8 path"),
            ],
        );
        let next = self.dir.path().join("next.jar");
        run(
            "jar",
            &[
                "--create",
                "--file",
                next.to_str().expect("UTF-8 path"),
                "-C",
                root.to_str().expect("UTF-8 path"),
                "lib",
            ],
        );
        fs::rename(next, &self.archive).expect("publish replacement archive");
    }
}

fn run(program: &str, args: &[&str]) {
    let output = Command::new(program)
        .args(args)
        .output()
        .expect("run Java tool");
    assert!(
        output.status.success(),
        "{program}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn host_for(path: &Path, archive: &Path, text: &str) -> (AnalysisHost, jux_base::FileId) {
    let mut host = AnalysisHost::default();
    let provider = host.add_module(CompilationView {
        module_id: "provider".into(),
        ..CompilationView::default()
    });
    host.try_add_file(
        provider,
        path.join("Provider.java"),
        Arc::from("class Provider {}"),
    )
    .expect("register provider");
    let consumer = host.add_module(CompilationView {
        module_id: "consumer".into(),
        dependencies: vec!["provider".into()],
        classpath: vec![archive.to_owned()],
        complete: true,
        lombok: true,
        ..CompilationView::default()
    });
    let file = host
        .try_add_file(consumer, path.join("Consumer.java"), Arc::from(text))
        .expect("register consumer");
    (host, file)
}

#[test]
fn cold_oracle_binary_revisions_change_diagnostics() {
    let fixture = Fixture::new();
    let text = "import lib.Library; class Consumer { void f(Library x) { x.call(1); } }";
    fixture.library("int");
    let (first, first_file) = host_for(fixture.dir.path(), &fixture.archive, text);
    let first_codes: Vec<_> = first
        .snapshot()
        .session()
        .check_file(first_file)
        .diagnostics
        .iter()
        .map(|d| d.code.as_str().to_owned())
        .collect();
    fixture.library("String");
    let (second, second_file) = host_for(fixture.dir.path(), &fixture.archive, text);
    let second_codes: Vec<_> = second
        .snapshot()
        .session()
        .check_file(second_file)
        .diagnostics
        .iter()
        .map(|d| d.code.as_str().to_owned())
        .collect();
    assert!(
        !first_codes.contains(&"type/no-applicable-overload".into()),
        "{first_codes:?}"
    );
    assert!(
        second_codes.contains(&"type/no-applicable-overload".into()),
        "{second_codes:?}"
    );
}

#[test]
fn cold_oracle_lombok_config_changes_generated_field() {
    let fixture = Fixture::new();
    let config = fixture.dir.path().join("lombok.config");
    let text = "@lombok.extern.slf4j.Slf4j class Consumer {}";
    fs::write(
        &config,
        "config.stopBubbling = true\nlombok.log.fieldName = firstLogger\n",
    )
    .expect("write config");
    let (first, first_file) = host_for(fixture.dir.path(), &fixture.archive, text);
    let first_snapshot = first.snapshot();
    let first_session = first_snapshot.session();
    let first_class = first_session.class(first_file, "Consumer").expect("class");
    assert!(
        first_class
            .declaration
            .fields
            .iter()
            .any(|f| f.name == "firstLogger")
    );
    fs::write(
        &config,
        "config.stopBubbling = true\nlombok.log.fieldName = secondLogger\n",
    )
    .expect("replace config");
    let (second, second_file) = host_for(fixture.dir.path(), &fixture.archive, text);
    let second_snapshot = second.snapshot();
    let second_session = second_snapshot.session();
    let second_class = second_session
        .class(second_file, "Consumer")
        .expect("class");
    assert!(
        second_class
            .declaration
            .fields
            .iter()
            .any(|f| f.name == "secondLogger")
    );
    assert!(
        !second_class
            .declaration
            .fields
            .iter()
            .any(|f| f.name == "firstLogger")
    );
}

#[derive(Clone)]
struct Source {
    path: PathBuf,
    disk: String,
    overlay: Option<String>,
}

#[derive(Clone)]
struct Module {
    name: String,
    dependencies: Vec<String>,
    archives: Vec<PathBuf>,
    sources: Vec<Source>,
}

struct Environment {
    modules: Vec<Module>,
}

impl Environment {
    // A path can affect every module that consumes it, including through source edges.
    fn affected(&self, paths: &[PathBuf]) -> BTreeSet<usize> {
        let mut affected = BTreeSet::new();
        for (index, module) in self.modules.iter().enumerate() {
            if module.archives.iter().any(|path| paths.contains(path))
                || module.sources.iter().any(|source| {
                    paths.contains(&source.path)
                        || paths.iter().any(|path| {
                            path.file_name().is_some_and(|name| name == "lombok.config")
                                && source
                                    .path
                                    .starts_with(path.parent().expect("config parent"))
                        })
                })
            {
                affected.insert(index);
            }
        }
        loop {
            let before = affected.len();
            for (index, module) in self.modules.iter().enumerate() {
                for (other_index, other) in self.modules.iter().enumerate() {
                    let linked = module.dependencies.contains(&other.name)
                        || other.dependencies.contains(&module.name)
                        || module
                            .archives
                            .iter()
                            .any(|path| other.archives.contains(path));
                    if linked && (affected.contains(&index) || affected.contains(&other_index)) {
                        affected.insert(index);
                        affected.insert(other_index);
                    }
                }
            }
            if affected.len() == before {
                return affected;
            }
        }
    }
}

struct Group {
    modules: BTreeSet<usize>,
    host: AnalysisHost,
    files: BTreeMap<PathBuf, FileId>,
}

impl Group {
    fn build(environment: &Environment, modules: BTreeSet<usize>) -> Self {
        let mut host = AnalysisHost::default();
        let mut files = BTreeMap::new();
        for &index in &modules {
            let module = &environment.modules[index];
            let view = host.add_module(CompilationView {
                module_id: module.name.clone(),
                dependencies: module.dependencies.clone(),
                classpath: module.archives.clone(),
                complete: true,
                lombok: true,
                ..CompilationView::default()
            });
            for source in &module.sources {
                let id = host
                    .try_add_file(view, source.path.clone(), Arc::from(source.disk.as_str()))
                    .expect("register disk source");
                files.insert(source.path.clone(), id);
            }
        }
        for &index in &modules {
            for source in &environment.modules[index].sources {
                if let Some(overlay) = &source.overlay {
                    host.update_file(files[&source.path], Arc::from(overlay.as_str()));
                }
            }
        }
        Self {
            modules,
            host,
            files,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Observation {
    diagnostics: Vec<String>,
    members: Vec<String>,
    definitions: Vec<String>,
}

fn observe(group: &Group) -> (BTreeMap<PathBuf, Observation>, usize) {
    let snapshot = group.host.snapshot();
    let session = snapshot.session();
    let mut result = BTreeMap::new();
    let before = session.executions(QueryEventKind::InferBody);
    for (path, &file) in &group.files {
        let report = session.check_file(file);
        let mut diagnostics: Vec<_> = report
            .diagnostics
            .iter()
            .map(|d| {
                format!(
                    "{}:{:?}:{}:{:?}",
                    d.code.as_str(),
                    d.severity,
                    d.message,
                    d.primary_span.range
                )
            })
            .collect();
        diagnostics.sort();
        let class_name = path
            .file_stem()
            .expect("source filename")
            .to_str()
            .expect("UTF-8 source filename");
        let mut members = Vec::new();
        if let Some(class) = session.class(file, class_name) {
            members.extend(
                class
                    .declaration
                    .fields
                    .iter()
                    .map(|f| format!("field {}:{}", f.name, f.ty)),
            );
            members.extend(
                class
                    .declaration
                    .methods
                    .iter()
                    .map(|m| format!("method {}:{}", m.name, m.return_type)),
            );
        }
        members.sort();
        let text = session.text(file);
        let mut definitions = Vec::new();
        if let Some(index) = text.find("value()") {
            let offset = Utf8Offset::try_from_usize(index).expect("small fixture");
            for target in session.goto_definition(file, offset) {
                match target {
                    NavigationTarget::Source { file, range } => {
                        let target_path = group
                            .files
                            .iter()
                            .find_map(|(path, &id)| (id == file).then_some(path))
                            .expect("target belongs to group");
                        definitions.push(format!(
                            "{}:{}",
                            target_path.display(),
                            range
                                .slice(session.text(file))
                                .expect("valid definition range")
                        ));
                    }
                    NavigationTarget::Binary {
                        class_name,
                        signature,
                    } => definitions.push(format!("{class_name}:{signature:?}")),
                }
            }
        }
        result.insert(
            path.clone(),
            Observation {
                diagnostics,
                members,
                definitions,
            },
        );
    }
    (
        result,
        session.executions(QueryEventKind::InferBody) - before,
    )
}

#[derive(Default)]
struct Metrics {
    builds: usize,
    files: usize,
    inference: usize,
    elapsed: Duration,
}

struct Policy {
    selective: bool,
    groups: Vec<Group>,
    generation: usize,
    metrics: Metrics,
}

impl Policy {
    fn new(environment: &Environment, selective: bool) -> Self {
        let mut policy = Self {
            selective,
            groups: Vec::new(),
            generation: 0,
            metrics: Metrics::default(),
        };
        policy.refresh(environment, None);
        policy
    }

    fn refresh(&mut self, environment: &Environment, changed: Option<&[PathBuf]>) {
        self.refresh_at(environment, changed, self.generation + 1);
    }

    fn refresh_at(
        &mut self,
        environment: &Environment,
        changed: Option<&[PathBuf]>,
        event_generation: usize,
    ) {
        if event_generation <= self.generation || changed.is_some_and(<[PathBuf]>::is_empty) {
            return;
        }
        let start = Instant::now();
        let all: BTreeSet<_> = (0..environment.modules.len()).collect();
        let affected = changed
            .and_then(|paths| {
                let mut affected = BTreeSet::new();
                for path in paths {
                    let impact = environment.affected(std::slice::from_ref(path));
                    if impact.is_empty() {
                        return None;
                    }
                    affected.extend(impact);
                }
                Some(affected)
            })
            .unwrap_or_else(|| all.clone());
        let mut rebuild = if self.selective {
            affected
        } else {
            all.clone()
        };
        // A changed graph can split an old group; never discard its untouched members.
        loop {
            let before = rebuild.len();
            for group in &self.groups {
                if !group.modules.is_disjoint(&rebuild) {
                    rebuild.extend(&group.modules);
                }
            }
            if rebuild.len() == before {
                break;
            }
        }
        self.groups
            .retain(|group| group.modules.is_disjoint(&rebuild));
        let mut remaining = rebuild;
        while let Some(&index) = remaining.first() {
            let modules = if self.selective {
                let seeds: Vec<_> = environment.modules[index]
                    .sources
                    .iter()
                    .map(|s| s.path.clone())
                    .chain(environment.modules[index].archives.iter().cloned())
                    .collect();
                environment
                    .affected(&seeds)
                    .intersection(&remaining)
                    .copied()
                    .collect()
            } else {
                remaining.clone()
            };
            assert!(!modules.is_empty(), "every group must contain its seed");
            for index in &modules {
                remaining.remove(index);
            }
            let group = Group::build(environment, modules);
            self.metrics.builds += 1;
            self.metrics.files += group.files.len();
            self.groups.push(group);
        }
        self.generation = event_generation;
        self.metrics.elapsed += start.elapsed();
    }

    fn observe(&mut self) -> BTreeMap<PathBuf, Observation> {
        let start = Instant::now();
        let mut observations = BTreeMap::new();
        for group in &self.groups {
            let (result, inference) = observe(group);
            observations.extend(result);
            self.metrics.inference += inference;
        }
        self.metrics.elapsed += start.elapsed();
        observations
    }
}

fn compare(environment: &Environment, full: &mut Policy, selective: &mut Policy) {
    let all = (0..environment.modules.len()).collect();
    let oracle = observe(&Group::build(environment, all)).0;
    assert_eq!(
        full.observe(),
        oracle,
        "full rebuild differs from cold oracle"
    );
    assert_eq!(
        selective.observe(),
        oracle,
        "selective replacement differs from cold oracle"
    );
}

fn config_events(
    environment: &mut Environment,
    full: &mut Policy,
    selective: &mut Policy,
    provider_dir: &Path,
) {
    let child_config = provider_dir.join("lombok.config");
    fs::write(
        &child_config,
        "config.stopBubbling = true\nlombok.log.fieldName = childLogger\n",
    )
    .expect("create child config");
    for policy in [&mut *full, &mut *selective] {
        policy.refresh(environment, Some(std::slice::from_ref(&child_config)));
    }
    compare(environment, full, selective);
    let sibling = Source {
        path: provider_dir.join("Sibling.java"),
        disk: "@lombok.extern.slf4j.Slf4j class Sibling {}".into(),
        overlay: None,
    };
    fs::write(&sibling.path, &sibling.disk).expect("write sibling");
    let sibling_path = sibling.path.clone();
    environment.modules[0].sources.push(sibling);
    for policy in [&mut *full, &mut *selective] {
        policy.refresh(environment, Some(std::slice::from_ref(&sibling_path)));
    }
    compare(environment, full, selective);
    fs::remove_file(&child_config).expect("remove child config");
    for policy in [&mut *full, &mut *selective] {
        policy.refresh(environment, Some(std::slice::from_ref(&child_config)));
    }
    compare(environment, full, selective);
}

fn verify_unchanged_and_stale_events(
    environment: &Environment,
    full: &mut Policy,
    selective: &mut Policy,
    archive: &PathBuf,
) {
    let generation = selective.generation;
    full.refresh(environment, Some(&[]));
    selective.refresh(environment, Some(&[]));
    assert_eq!(
        selective.generation, generation,
        "unchanged event published a generation"
    );
    let builds = selective.metrics.builds;
    selective.refresh_at(environment, Some(std::slice::from_ref(archive)), generation);
    assert_eq!(
        selective.metrics.builds, builds,
        "stale event rebuilt hosts"
    );
}

#[test]
fn publication_policies_match_cold_oracles() {
    for independent in [1, 16] {
        let fixture = Fixture::new();
        fixture.library("int");
        let second_archive = fixture.dir.path().join("other.jar");
        fixture.library("String");
        fs::copy(&fixture.archive, &second_archive).expect("copy alternate archive");
        fixture.library("int");
        let root = fixture.dir.path();
        let provider_dir = root.join("src");
        fs::create_dir_all(&provider_dir).expect("create source directory");
        let parent_config = root.join("lombok.config");
        fs::write(
            &parent_config,
            "config.stopBubbling = true\nlombok.log.fieldName = parentLogger\n",
        )
        .expect("parent config");
        let source = |path: PathBuf, text: &str| Source {
            path,
            disk: text.into(),
            overlay: None,
        };
        let mut environment = Environment { modules: vec![
            Module { name: "provider".into(), dependencies: vec![], archives: vec![], sources: vec![source(provider_dir.join("Provider.java"), "@lombok.extern.slf4j.Slf4j class Provider { static int value() { return 1; } }")] },
            Module { name: "consumer".into(), dependencies: vec!["provider".into()], archives: vec![fixture.archive.clone(), second_archive.clone()], sources: vec![Source { path: provider_dir.join("Consumer.java"), disk: "class Consumer {}".into(), overlay: Some("import lib.Library; class Consumer { int f(Library x) { x.call(1); return Provider.value(); } }".into()) }] },
        ] };
        for index in 0..independent {
            environment.modules.push(Module {
                name: format!("independent{index}"),
                dependencies: vec![],
                archives: vec![],
                sources: vec![source(
                    root.join(format!("Independent{index}.java")),
                    &format!("class Independent{index} {{ int value() {{ return {index}; }} }}"),
                )],
            });
        }
        for module in &environment.modules {
            for source in &module.sources {
                fs::write(&source.path, &source.disk).expect("write disk source");
            }
        }
        let mut full = Policy::new(&environment, false);
        let mut selective = Policy::new(&environment, true);
        compare(&environment, &mut full, &mut selective);
        verify_unchanged_and_stale_events(
            &environment,
            &mut full,
            &mut selective,
            &fixture.archive,
        );
        for change in 0..5 {
            fixture.library(if change % 2 == 0 { "String" } else { "int" });
            let changed = [fixture.archive.clone()];
            full.refresh(&environment, Some(&changed));
            selective.refresh(&environment, Some(&changed));
            compare(&environment, &mut full, &mut selective);
        }
        fixture.library("int");
        let changed = [fixture.archive.clone()];
        full.refresh(&environment, Some(&changed));
        selective.refresh(&environment, Some(&changed));
        compare(&environment, &mut full, &mut selective);
        let before_order = full.observe();
        environment.modules[1].archives.reverse();
        full.refresh(&environment, Some(&changed));
        selective.refresh(&environment, Some(&changed));
        compare(&environment, &mut full, &mut selective);
        assert_ne!(
            before_order,
            full.observe(),
            "classpath order must change observable results"
        );
        config_events(&mut environment, &mut full, &mut selective, &provider_dir);
        assert!(
            selective.metrics.files < full.metrics.files,
            "selective policy must preserve independent groups"
        );
        writeln!(
            std::io::stdout().lock(),
            "independent={independent} full: builds={} files={} inference={} elapsed={:?}; selective: builds={} files={} inference={} elapsed={:?}",
            full.metrics.builds,
            full.metrics.files,
            full.metrics.inference,
            full.metrics.elapsed,
            selective.metrics.builds,
            selective.metrics.files,
            selective.metrics.inference,
            selective.metrics.elapsed
        ).expect("write metrics");
    }
}
