//! Run the upstream harness for tests that need more than independent source
//! checks. Replay its actual Java inputs in Jux, never its shell commands.
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use super::{AnalysisHost, CompilationView, Manifest, actions, compilation_view};

pub(super) fn source(id: &str) -> &str {
    id.split_once('#').map_or(id, |(file, _)| file)
}

pub(super) struct Reports {
    work: PathBuf,
    home: PathBuf,
    _temporary: Option<tempfile::TempDir>,
}

impl Reports {
    pub(super) fn prepare(root: &Path, manifest: &Manifest) -> Self {
        let version = manifest.release;
        let home = PathBuf::from(env::var_os("JAVA_HOME").expect("set JAVA_HOME to the GA JDK"))
            .canonicalize()
            .expect("resolve JAVA_HOME");
        let release = fs::read_to_string(home.join("release")).expect("JDK release file");
        let expected = format!("JAVA_VERSION=\"{version}\"");
        assert!(
            release.lines().any(|l| l == expected),
            "expected JDK {version} GA in {}",
            home.display()
        );
        let key = format!("JUX_LANGTOOLS_{version}_WORK");
        let (work, temporary) = if let Some(dir) = env::var_os(&key) {
            (PathBuf::from(dir), None)
        } else {
            let temp = tempfile::tempdir().expect("create isolated jtreg directory");
            let work = temp.path().join("work");
            let jar = env::var_os("JUX_JTREG_JAR")
                .unwrap_or_else(|| panic!("set JUX_JTREG_JAR or {key} to replay an existing run"));
            let files: BTreeSet<_> = manifest.jtreg.iter().map(|id| source(id)).collect();
            let list = temp.path().join("tests");
            let mut targets = String::new();
            for file in files {
                use std::fmt::Write;
                writeln!(targets, "\"{}\"", root.join(file).display())
                    .expect("write test selector");
            }
            fs::write(&list, targets).expect("write jtreg test list");
            let status = Command::new(home.join("bin/java"))
                .arg("-jar")
                .arg(jar)
                .arg(format!("-jdk:{}", home.display()))
                .args([
                    "-ignore:run",
                    "-agentvm",
                    "-conc:4",
                    "-timeoutFactor:6",
                    "-vmoption:-XX:ActiveProcessorCount=2",
                    "-verbose:summary",
                ])
                .arg(format!("-w:{}", work.display()))
                .arg(format!("-r:{}", temp.path().join("report").display()))
                .arg(format!("@{}", list.display()))
                .status()
                .expect("launch jtreg");
            // Exit 2 means individual failures. Validate every ID and failure
            // below, including the tests OpenJDK marks @ignore.
            assert!(
                matches!(status.code(), Some(0 | 2)),
                "jtreg infrastructure failure: {status}"
            );
            (work, Some(temp))
        };
        let work = work.join("tools/javac");
        let mut actual = BTreeSet::new();
        collect_reports(&work, &work, &mut actual);
        let expected: BTreeSet<_> = manifest.jtreg.iter().map(|id| report_path(id)).collect();
        assert_eq!(expected.len(), manifest.jtreg.len(), "duplicate jtreg ID");
        let delta: Vec<_> = actual.symmetric_difference(&expected).collect();
        assert!(
            delta.is_empty(),
            "missing or unexpected jtreg results: {delta:?}"
        );
        Self {
            work,
            home,
            _temporary: temporary,
        }
    }

    fn upstream_status(&self, id: &str, path: &Path, header: &str) -> Option<String> {
        let prop = |name: &str| {
            header
                .lines()
                .find_map(|l| l.strip_prefix(name))
                .unwrap_or_else(|| panic!("{id} lacks {name}"))
        };
        assert_eq!(
            prop("test=").replace("\\#", "#"),
            format!("tools/javac/{id}")
        );
        assert_eq!(Path::new(prop("$file=")), path, "{id}: wrong checkout");
        assert_eq!(
            Path::new(prop("testJDK="))
                .canonicalize()
                .expect("jtreg JDK"),
            self.home,
            "{id}: wrong JDK"
        );
        let status = prop("execStatus=");
        if status.starts_with("Passed.") {
            None
        } else {
            assert!(
                status.starts_with("Failed.")
                    && prop("keywords=").split_whitespace().any(|w| w == "ignore"),
                "{id}: {status}"
            );
            Some(status.to_owned())
        }
    }

    pub(super) fn check(&self, root: &Path, id: &str, version: u16) -> Outcome {
        let path = root.join(source(id));
        let text = fs::read_to_string(self.work.join(report_path(id))).expect("read .jtr");
        let (header, sections) = text
            .split_once("\n#section:")
            .expect("incomplete jtreg report");
        let upstream = self.upstream_status(id, &path, header);
        let mut result = Outcome {
            upstream,
            actions: 0,
            java7: 0,
            differences: BTreeMap::new(),
        };
        let mut previous = PreviousSources::default();
        for section in sections.split("\n#section:") {
            if let Some(clean) = section.strip_prefix("clean\n") {
                if let Some(command) = clean
                    .lines()
                    .find_map(|l| l.strip_prefix("command: clean "))
                {
                    previous.clean(command.split_whitespace());
                }
                continue;
            }
            let Some(section) = section.strip_prefix("compile\n") else {
                continue;
            };
            let command = section
                .lines()
                .find_map(|l| l.strip_prefix("command: compile "))
                .expect("jtreg compile command");
            let reason = section
                .lines()
                .find_map(|l| l.strip_prefix("reason: User specified action: run "))
                .and_then(|s| s.split_whitespace().next())
                .unwrap_or("compile");
            let mut words = vec![reason];
            words.extend(command.split_whitespace());
            let dir = path.parent().expect("source directory");
            let files: Vec<_> = words
                .iter()
                .copied()
                .filter(|s| actions::java_operand(s))
                .map(Path::new)
                .collect();
            // Library build steps are shared by unrelated tests on a worker.
            // Their binaries, not copies of their sources, are on the test path.
            if files.is_empty()
                || (!section.contains("reason: User specified action: run compile")
                    && !files.iter().any(|p| p.parent() == Some(dir))
                    && !section.lines().any(|l| {
                        l.trim().strip_prefix("-d ").is_some_and(|d| {
                            d.split_whitespace().next().is_some_and(|p| {
                                Path::new(p).extension().is_some_and(|ext| ext == "d")
                            })
                        })
                    }))
            {
                continue;
            }
            let key = format!("{} {}", result.actions + 1, reason);
            result.actions += 1;
            let (config, sourcepath) = environment(id, version, section, &words);
            result.java7 += usize::from(config.source_level == jux_base::ReleaseTarget::JAVA_7);
            if let Some(errors) = replay(config, &path, &files, &words, &previous, &sourcepath) {
                result.differences.insert(key, errors);
            }
            if !reason.split('/').any(|word| word == "fail") && !words.contains(&"-proc:only") {
                let output = section
                    .lines()
                    .filter_map(|line| {
                        line.trim()
                            .strip_prefix("-d ")
                            .and_then(|s| s.split_whitespace().next())
                    })
                    .next_back()
                    .map(Path::new);
                previous.record(&files, output, words.contains(&"-XDforcePreview"));
            }
        }
        assert!(result.actions != 0, "{id}: no test Java inputs");
        result
    }
}

#[path = "processors.rs"]
mod processors;

// Track successful outputs at the time of each action, rather than consulting
// the work directory after later actions have overwritten or cleaned it.
#[derive(Default)]
struct PreviousSources {
    files: BTreeMap<(PathBuf, PathBuf), (String, jux_stub::FileDeclShape, jux_stub::DeclSourceMap)>,
    types: BTreeMap<(PathBuf, Option<String>, String), PathBuf>,
}

impl PreviousSources {
    fn record(&mut self, files: &[&Path], output: Option<&Path>, force_preview: bool) {
        for &path in files {
            let Ok(text) = fs::read_to_string(path) else {
                continue;
            };
            let syntax = jux_syntax::parse(&text, jux_syntax::ParseMode::Full).syntax();
            let (shape, spans, _) = jux_stub::extract(&syntax, &text);
            let dir = output
                .unwrap_or_else(|| path.parent().unwrap_or(Path::new(".")))
                .to_path_buf();
            for ty in shape.types.iter().filter(|ty| ty.parent.is_none()) {
                self.types.insert(
                    (dir.clone(), shape.package.clone(), ty.name.clone()),
                    path.to_path_buf(),
                );
            }
            if !force_preview {
                self.files
                    .insert((dir, path.to_path_buf()), (text, shape, spans));
            }
        }
    }

    fn clean<'a>(&mut self, names: impl Iterator<Item = &'a str>) {
        for name in names {
            self.types.retain(|(_, package, ty), _| {
                let full = package
                    .as_ref()
                    .map_or_else(|| ty.clone(), |p| format!("{p}.{ty}"));
                !(name == "*" && package.is_none()
                    || name
                        .strip_suffix(".*")
                        .is_some_and(|p| package.as_deref() == Some(p))
                    || full == name)
            });
        }
    }
}

fn dependencies(
    host: &mut AnalysisHost,
    module: jux_db::CompilationViewInput,
    previous: &PreviousSources,
    files: &[&Path],
    classpath: &[PathBuf],
) {
    let mut occupied = BTreeSet::new();
    for path in files {
        if let Ok(text) = fs::read_to_string(path) {
            let syntax = jux_syntax::parse(&text, jux_syntax::ParseMode::Chameleon).syntax();
            let (shape, _, _) = jux_stub::extract(&syntax, &text);
            occupied.extend(
                shape
                    .types
                    .into_iter()
                    .filter(|ty| ty.parent.is_none())
                    .map(|ty| (shape.package.clone(), ty.name)),
            );
        }
    }
    for dir in classpath {
        for ((_, path), (text, shape, spans)) in previous
            .files
            .range((dir.clone(), PathBuf::new())..)
            .take_while(|((root, _), _)| root == dir)
        {
            if files.contains(&path.as_path()) {
                continue;
            }
            let mut removed = Vec::new();
            let mut retained = false;
            for (index, ty) in shape
                .types
                .iter()
                .enumerate()
                .filter(|(_, ty)| ty.parent.is_none())
            {
                let key = (shape.package.clone(), ty.name.clone());
                if occupied.contains(&key)
                    || previous
                        .types
                        .get(&(dir.clone(), key.0.clone(), key.1.clone()))
                        != Some(path)
                {
                    removed.push(spans.type_spans[index].declaration_range);
                } else {
                    occupied.insert(key);
                    retained = true;
                }
            }
            if !retained
                || shape.types.iter().any(|ty| {
                    ty.parent.is_none()
                        && !previous.types.contains_key(&(
                            dir.clone(),
                            shape.package.clone(),
                            ty.name.clone(),
                        ))
                })
            {
                continue;
            }
            let mut attached = text.clone();
            for range in removed.into_iter().rev() {
                attached.replace_range(range.start().as_usize()..range.end().as_usize(), "");
            }
            host.add_file(module, path.clone(), attached.into());
        }
    }
}

fn source_references(text: &str, names: &mut BTreeSet<String>) {
    use jux_syntax::SyntaxKind as K;
    let syntax = jux_syntax::parse(text, jux_syntax::ParseMode::Full).syntax();
    let (shape, _, _) = jux_stub::extract(&syntax, text);

    for node in syntax.descendants() {
        let qualified = node.kind() == K::QualifiedName && shape.module.is_some();
        if qualified {
            names.insert(node.to_full_string().trim().to_owned());
            continue;
        }
        if !(node.kind() == K::NameExpr
            && node
                .parent()
                .is_some_and(|p| p.kind() == K::FieldAccessExpr)
            || node.kind() == K::ClassType
                && (shape.imports.iter().any(|i| i.wildcard && !i.is_static)
                    || node.parent().is_some_and(|p| {
                        matches!(p.kind(), K::ExtendsClause | K::ImplementsClause)
                    })))
        {
            continue;
        }
        let Some(token) = node.first_token() else {
            continue;
        };
        let ident = token.text();
        if token.kind() == K::Ident
            && ident.chars().next().is_some_and(char::is_uppercase)
            && !shape.types.iter().any(|ty| ty.name == ident)
            && !shape
                .imports
                .iter()
                .any(|i| i.path.rsplit('.').next() == Some(ident))
        {
            for import in shape.imports.iter().filter(|i| i.wildcard && !i.is_static) {
                names.insert(format!("{}.{ident}", import.path));
            }
            names.insert(
                shape
                    .package
                    .as_ref()
                    .map_or_else(|| ident.to_owned(), |package| format!("{package}.{ident}")),
            );
        }
    }
}

// javac may complete declarations from its source path without compiling
// those sources as roots (notably during -proc:only). Match binary names,
// not every .java file in a directory shared by unrelated tests.
fn implicit_sources(
    roots: &[PathBuf],
    files: &[&Path],
    previous: &PreviousSources,
    classpath: &[PathBuf],
) -> BTreeMap<PathBuf, String> {
    let mut sources = BTreeMap::new();
    if roots.is_empty() {
        return sources;
    }
    let mut names = BTreeSet::new();
    for file in files {
        if let Ok(text) = fs::read_to_string(file) {
            source_references(&text, &mut names);
        }
    }
    let mut seen = BTreeSet::new();
    while let Some(name) = names.pop_first() {
        if !seen.insert(name.clone()) {
            continue;
        }
        if !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '$'))
            || name.starts_with('.')
        {
            continue;
        }
        let (package, simple) = name
            .rsplit_once('.')
            .map_or((None, name.as_str()), |(p, n)| (Some(p.to_owned()), n));
        if classpath.iter().any(|dir| {
            previous
                .types
                .contains_key(&(dir.clone(), package.clone(), simple.to_owned()))
        }) {
            continue;
        }
        let relative = format!("{}.java", name.replace('.', "/"));
        if let Some(path) = roots
            .iter()
            .map(|p| p.join(&relative))
            .find(|p| p.is_file())
            && !files.contains(&path.as_path())
            && !sources.contains_key(&path)
            && let Ok(source) = fs::read_to_string(&path)
        {
            source_references(&source, &mut names);
            sources.insert(path, source);
        }
    }

    sources
}

fn replay(
    config: CompilationView,
    path: &Path,
    files: &[&Path],
    words: &[&str],
    previous: &PreviousSources,
    sourcepath: &[PathBuf],
) -> Option<Vec<String>> {
    let mut host = AnalysisHost::default();
    let implicit = implicit_sources(sourcepath, files, previous, &config.classpath);
    let processing = processors::run(&config, files, words, previous);
    let files: Vec<_> = files
        .iter()
        .copied()
        .chain(processing.sources.iter().map(PathBuf::as_path))
        .collect();
    let classpath = config.classpath.clone();
    let java7 = config.source_level == jux_base::ReleaseTarget::JAVA_7;
    let module = host.add_module(config);
    let mut occupied = files.clone();
    occupied.extend(implicit.keys().map(PathBuf::as_path));
    dependencies(&mut host, module, previous, &occupied, &classpath);
    for (path, text) in implicit {
        host.add_file(module, path, text.into());
    }
    let ids: Vec<_> = files
        .iter()
        .map(|p| {
            let bytes = fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            let text: Arc<str> = if words
                .windows(2)
                .any(|w| w[0] == "-encoding" && w[1].eq_ignore_ascii_case("iso-8859-1"))
            {
                bytes.into_iter().map(char::from).collect::<String>().into()
            } else {
                String::from_utf8(bytes)
                    .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
                    .into()
            };
            host.add_file(module, p.to_path_buf(), text)
        })
        .collect();
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let mut inputs: Vec<_> = files
        .into_iter()
        .zip(ids)
        .map(|(p, file)| (p, session.text(file), session.check_file(file)))
        .collect();
    if java7 {
        for (path, text, report) in &inputs {
            assert_eq!(
                report.parse.syntax().to_full_string(),
                *text,
                "{}",
                path.display()
            );
        }
    }
    processing.attach(&mut inputs);
    let fail = words[0].split('/').any(|w| w == "fail");
    if super::compare_case(path, &inputs, fail, words) {
        return None;
    }
    Some(
        inputs
            .iter()
            .flat_map(|(p, text, report)| {
                report
                    .diagnostics
                    .iter()
                    .filter(|d| d.severity == super::Severity::Error)
                    .map(move |d| {
                        let offset = d.primary_span.range.start().as_usize();
                        let line = text[..offset].bytes().filter(|b| *b == b'\n').count() + 1;
                        format!(
                            "{}:{line}:{}",
                            p.file_name().expect("Java name").to_string_lossy(),
                            d.code.as_str()
                        )
                    })
            })
            .collect(),
    )
}

pub(super) struct Outcome {
    pub(super) upstream: Option<String>,
    pub(super) actions: usize,
    java7: usize,
    pub(super) differences: BTreeMap<String, Vec<String>>,
}

fn report_path(id: &str) -> PathBuf {
    let name = id
        .strip_suffix(".java")
        .map_or_else(|| id.replace(".java#", "_"), str::to_owned);
    PathBuf::from(format!("{name}.jtr"))
}

fn collect_reports(root: &Path, dir: &Path, out: &mut BTreeSet<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("report entry").path();
        if path.is_dir() {
            collect_reports(root, &path, out);
        } else if path.extension().is_some_and(|ext| ext == "jtr") {
            out.insert(
                path.strip_prefix(root)
                    .expect("under jtreg work")
                    .to_path_buf(),
            );
        }
    }
}

fn environment(
    id: &str,
    version: u16,
    section: &str,
    words: &[&str],
) -> (CompilationView, Vec<PathBuf>) {
    let mut roots = Vec::new();
    let mut config = compilation_view(id, version, words);
    // The environment carries normalized values, including flags whose
    // operands are separate words in the command line.
    config
        .compiler_options
        .retain(|s| !matches!(s.as_str(), "--patch-module" | "--add-exports"));
    if section.contains("--enable-preview") && !words.contains(&"--enable-preview") {
        config.compiler_options.push("--enable-preview".into());
    }
    let (_, env) = section
        .split_once("javac compilation environment\n")
        .unwrap_or_else(|| panic!("{id}: no javac environment"));
    let mut field = "";
    for line in env
        .lines()
        .take_while(|line| !line.is_empty() && !line.starts_with("----------"))
    {
        let mut value = line.trim();
        if let Some((key, tail)) = value.split_once(':')
            && !key.contains('/')
        {
            field = key;
            value = tail.trim();
        }
        match field {
            "source path" => roots.push(PathBuf::from(value)),
            "class path" => config.classpath.push(value.into()),
            "patch" => {
                if let Some((module, roots)) = value.split_once(char::is_whitespace) {
                    config
                        .compiler_options
                        .push(format!("--patch-module={module}={}", roots.trim()));
                }
            }
            "add modules" => config
                .extra_add_modules
                .extend(value.split_whitespace().map(str::to_owned)),
            "add exports" => {
                let (from, to) = value
                    .split_once(char::is_whitespace)
                    .expect("module export");
                config
                    .compiler_options
                    .push(format!("--add-exports={from}={}", to.trim()));
            }
            _ => {}
        }
    }
    // The reported environment is jtreg's default; explicit javac options
    // replace it for this invocation.
    for (index, word) in words.iter().enumerate() {
        let value = if matches!(*word, "-sourcepath" | "--source-path") {
            words.get(index + 1).copied()
        } else {
            word.strip_prefix("--source-path=")
        };
        if let Some(value) = value {
            roots = env::split_paths(value).collect();
        }
        let classpath = if matches!(*word, "-classpath" | "-cp" | "--class-path") {
            words.get(index + 1).copied()
        } else {
            word.strip_prefix("--class-path=")
        };
        if let Some(value) = classpath {
            config.classpath = env::split_paths(value).collect();
        }
    }
    (config, roots)
}

pub(super) fn run(root: &Path, manifest: &Manifest) -> usize {
    let reports = Reports::prepare(root, manifest);
    let version = manifest.release;
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let chunk_size = manifest.jtreg.len().div_ceil(workers).max(1);
    let mut upstream = BTreeMap::new();
    let mut differences = BTreeMap::new();
    let mut files = BTreeSet::new();
    let mut actions = 0;
    let mut java7 = 0;
    std::thread::scope(|scope| {
        let jobs: Vec<_> = manifest
            .jtreg
            .chunks(chunk_size)
            .map(|chunk| {
                let reports = &reports;
                std::thread::Builder::new()
                    .stack_size(16 * 1024 * 1024)
                    .spawn_scoped(scope, move || {
                        chunk
                            .iter()
                            .map(|id| (id, reports.check(root, id, version)))
                            .collect::<Vec<_>>()
                    })
                    .expect("spawn jtreg replay worker")
            })
            .collect();
        for job in jobs {
            for (id, outcome) in job.join().expect("jtreg replay worker panicked") {
                files.insert(source(id));
                if let Some(error) = outcome.upstream {
                    upstream.insert(id.clone(), error);
                }
                if !outcome.differences.is_empty() {
                    differences.insert(id.clone(), outcome.differences);
                }
                actions += outcome.actions;
                java7 += outcome.java7;
            }
        }
    });
    assert_eq!(
        upstream, manifest.upstream_failures,
        "upstream @ignore results changed"
    );
    #[expect(clippy::print_stdout, reason = "opt-in conformance report")]
    {
        println!(
            "JDK {version}: jtreg {} passed, {} upstream failures; Jux {} semantic actions, including {java7} Java 7 actions, {} test IDs differ from javac",
            manifest.jtreg.len() - upstream.len(),
            upstream.len(),
            actions,
            differences.len()
        );
    }
    assert!(differences.is_empty(), "Jux differences: {differences:#?}");
    files.len()
}

#[test]
fn multi_header_tests_require_a_separate_result_for_every_id() {
    let dir = tempfile::tempdir().expect("test reports");
    let root = dir.path();
    let driver = root.join("Test.java");
    fs::write(&driver, "class Test { Missing missing; }").expect("test source");
    let report = |id: &str, action: &str| {
        format!(
            "$file={}\ntest=tools/javac/Test.java\\#{id}\ntestJDK={}\nexecStatus=Passed. Compilation successful\n\n#section:compile\ncommand: compile {}\nreason: User specified action: run {action} Test.java\njavac compilation environment\n  class path: {}\n\nresult: Passed. Compilation successful\n\ntest result: Passed. Compilation successful\n",
            driver.display(),
            root.display(),
            driver.display(),
            root.display()
        )
    };
    let reports = Reports {
        work: root.to_owned(),
        home: root.canonicalize().expect("test home"),
        _temporary: None,
    };
    fs::write(root.join("Test_id0.jtr"), report("id0", "compile/fail")).expect("negative report");
    fs::write(root.join("Test_id1.jtr"), report("id1", "compile")).expect("positive report");
    let negative = reports.check(root, "Test.java#id0", 21);
    let positive = reports.check(root, "Test.java#id1", 21);
    assert_eq!(negative.differences, BTreeMap::new());
    assert_eq!(
        positive.differences["1 compile"],
        ["Test.java:1:semantic/unresolved-type"]
    );
}
