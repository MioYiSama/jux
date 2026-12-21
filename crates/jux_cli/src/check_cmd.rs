//! Project-aware semantic checking and deterministic diagnostic output.

use std::collections::HashSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use clap::Args;
use ignore::{WalkBuilder, WalkState};
use jux_base::{FileId, PlatformApiMode, ReleaseTarget, SpecChannel, Utf8Offset, Utf8Range};
use jux_cache::JuxDirs;
use jux_diagnostics::{Diagnostic, FileSpan};
use jux_fmt::{FormatOptions, FormatSession};
use jux_lint::LintEngine;
use jux_project::model::{CompletenessStatus, ModuleModel, ProjectModel};
use jux_project::{discover, sync};
use jux_sema::{AnalysisHost, CompilationView};

use crate::file_io;
use crate::lint_cmd::{self, CheckedFile, LintArgs};

#[derive(Debug, Args)]
pub(crate) struct CheckArgs {
    #[command(flatten)]
    lint: LintArgs,
    /// Read a project model from JSON.
    #[arg(long, conflicts_with = "sync")]
    project: Option<PathBuf>,
    /// Select a compilation module.
    #[arg(long)]
    module: Option<String>,
    /// Select a JDK installation or home.
    #[arg(long)]
    jdk: Option<String>,
    /// Compile against a specific platform release.
    #[arg(long, conflicts_with_all = ["source", "target"])]
    release: Option<ReleaseTarget>,
    /// Source language level.
    #[arg(long, requires = "target")]
    source: Option<ReleaseTarget>,
    /// Target bytecode level.
    #[arg(long, requires = "source")]
    target: Option<ReleaseTarget>,
    /// Additional platform modules.
    #[arg(long, value_delimiter = ',')]
    add_modules: Vec<String>,
    /// Standalone classpath in the platform path-list syntax.
    #[arg(long, conflicts_with_all = ["project", "module", "sync"])]
    classpath: Option<OsString>,
    /// Export the project model using its build tool.
    #[arg(long)]
    sync: bool,
    /// Enable an experimental specification profile and build.
    #[arg(long, value_name = "PROFILE:BUILD")]
    experimental_channel: Option<String>,
    /// Also check formatting, or format after applying fixes.
    #[arg(long)]
    fmt: bool,
}

struct InputFile {
    path: PathBuf,
    id: FileId,
    engine: Arc<LintEngine>,
    original: Option<Arc<str>>,
}

use jux_project::workspace_layout::{ModuleOwners, paths};

fn compilation_view(
    args: &CheckArgs,
    model: &ProjectModel,
    module: &ModuleModel,
) -> Result<CompilationView> {
    let mut adjusted = module.clone();
    if args.source.is_some() {
        adjusted.language_level.release = None;
    } else if args.release.is_some() {
        adjusted.language_level.release = args.release;
    }
    if args.source.is_some() {
        adjusted.language_level.source = args.source;
    }
    if args.target.is_some() {
        adjusted.language_level.target = args.target;
    }
    let mut view = jux_project::workspace_layout::compilation_view(model, &adjusted)?;
    if let Some(channel) = &args.experimental_channel {
        let (profile, build) = channel
            .split_once(':')
            .context("--experimental-channel expects PROFILE:BUILD")?;
        view.spec_channel = SpecChannel::experimental(profile, build)?;
    }
    view.extra_add_modules
        .extend(args.add_modules.iter().cloned());
    if let Some(classpath) = &args.classpath {
        view.classpath = env::split_paths(classpath).collect();
        if matches!(view.mode, PlatformApiMode::ExplicitBootClasspath) {
            let mut boot = paths(&module.language_level.boot_classpath);
            boot.append(&mut view.classpath);
            view.classpath = boot;
        }
        let cli_paths_lombok = view
            .classpath
            .iter()
            .chain(&view.processor_path)
            .any(|path| {
                path.file_name().is_some_and(|name| {
                    name.to_string_lossy()
                        .to_ascii_lowercase()
                        .contains("lombok")
                })
            });
        let boot_lombok = matches!(view.mode, PlatformApiMode::ExplicitBootClasspath)
            && jux_project::workspace_layout::entries_have_lombok(
                &module.language_level.boot_classpath,
            );
        view.lombok =
            jux_project::workspace_layout::entries_have_lombok(&module.ordered_processor_path)
                || boot_lombok
                || cli_paths_lombok;
    }
    Ok(view)
}

fn worker_count(threads: usize) -> usize {
    if threads == 0 {
        std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
    } else {
        threads
    }
}

fn path_exists(path: &Path) -> Result<bool> {
    match fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => {
            Err(anyhow::Error::new(error).context(format!("cannot inspect {}", path.display())))
        }
    }
}

fn path_is_file(path: &Path) -> Result<bool> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => {
            Err(anyhow::Error::new(error).context(format!("cannot inspect {}", path.display())))
        }
    }
}

fn walk_error(error: ignore::Error) -> anyhow::Error {
    use ignore::Error as WalkError;
    match error {
        WalkError::Partial(mut errors) if errors.len() == 1 => walk_error(errors.remove(0)),
        WalkError::WithPath { path, err } => {
            walk_error(*err).context(format!("cannot read {}", path.display()))
        }
        WalkError::WithLineNumber { err, .. } | WalkError::WithDepth { err, .. } => {
            walk_error(*err)
        }
        WalkError::Io(error) => anyhow::Error::new(error),
        other => anyhow::Error::msg(other.to_string()),
    }
}

fn walk_java_sources(roots: &[PathBuf], threads: usize, out: &mut Vec<PathBuf>) -> Result<()> {
    let Some((first, rest)) = roots.split_first() else {
        return Ok(());
    };
    let mut walker = WalkBuilder::new(first);
    for root in rest {
        walker.add(root);
    }
    walker
        .require_git(false)
        .add_custom_ignore_filename(".juxignore");
    walker.threads(worker_count(threads));
    let found = Mutex::new(Vec::<PathBuf>::new());
    let errors = Mutex::new(Vec::<(String, anyhow::Error)>::new());
    walker.build_parallel().run(|| {
        let found = &found;
        let errors = &errors;
        Box::new(move |entry| {
            match entry {
                Ok(entry)
                    if entry.file_type().is_some_and(|kind| kind.is_file())
                        && entry.path().extension().is_some_and(|ext| ext == "java") =>
                {
                    found
                        .lock()
                        .expect("check walk lock poisoned")
                        .push(entry.path().to_owned());
                }
                Ok(_) => {}
                Err(error) => {
                    let error = walk_error(error);
                    let sort_key = format!("{error:#}");
                    errors
                        .lock()
                        .expect("check walk error lock poisoned")
                        .push((sort_key, error));
                }
            }
            WalkState::Continue
        })
    });
    let mut errors = errors.into_inner().expect("check walk error lock poisoned");
    errors.sort_by_cached_key(|(sort_key, _)| sort_key.clone());
    if let Some((_, error)) = errors.into_iter().next() {
        return Err(error);
    }
    out.extend(found.into_inner().expect("check walk lock poisoned"));
    Ok(())
}

fn analyze(snapshot: &jux_sema::AnalysisSnapshot, file: &InputFile) -> CheckedFile {
    let session = snapshot.session();
    let source = session.text(file.id);
    let diagnostics = jux_lint::check_session_diagnostics(
        &session,
        file.id,
        &file.engine,
        jux_lint::UsageScope::Project,
    );
    CheckedFile {
        original_id: Some(file.id),
        path: file.path.clone(),
        source: source.to_owned(),
        diagnostics,
    }
}

fn normalize_path(path: &Path) -> Result<(PathBuf, PathBuf)> {
    let absolute =
        std::path::absolute(path).with_context(|| format!("cannot resolve {}", path.display()))?;
    let mut ancestor = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        match dunce::canonicalize(ancestor) {
            Ok(existing) => {
                let mut normalized = existing.clone();
                for component in missing.iter().rev() {
                    normalized.push(component);
                }
                return Ok((normalized, existing));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let name = ancestor
                    .file_name()
                    .context("missing path has no normal component")?;
                missing.push(name.to_os_string());
                ancestor = ancestor
                    .parent()
                    .context("missing path has no existing ancestor")?;
            }
            Err(error) => {
                return Err(anyhow::Error::new(error)
                    .context(format!("cannot inspect {}", ancestor.display())));
            }
        }
    }
}

fn apply_script_header(
    args: &CheckArgs,
    model: &mut ProjectModel,
    owners: &ModuleOwners,
    script: Option<&jux_manifest::ScriptHeader>,
) -> Result<Option<usize>> {
    let Some(header) = script else {
        return Ok(None);
    };
    let path = args
        .lint
        .stdin_filename
        .as_ref()
        .or(args.lint.paths.first())
        .context("script has no input path")?;
    let identity = normalize_path(path)?.0;
    let index = owners.owner(model, &identity, args.module.as_deref())?;
    if let Some(release) = &header.release {
        model.modules[index].language_level.release = Some(release.parse()?);
    } else if header.preview {
        let feature = model
            .jdks
            .get(&model.modules[index].jdk)
            .and_then(|jdk| jdk.feature);
        model.modules[index].language_level.release = feature;
    }
    Ok(Some(index))
}

pub(crate) fn run(args: &CheckArgs) -> Result<ExitCode> {
    if args.lint.list_rules {
        return lint_cmd::run(&args.lint);
    }
    let _span = jux_base::trace::span("cli", "check");
    let stdin_source = if args.lint.stdin_filename.is_some() {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        Some(text)
    } else {
        None
    };
    let script_path = if let Some(path) = &args.lint.stdin_filename {
        Some(path.as_path())
    } else {
        match args.lint.paths.as_slice() {
            [path] if path_is_file(path)? => Some(path.as_path()),
            _ => None,
        }
    };
    let disk_source = script_path
        .filter(|_| stdin_source.is_none())
        .map(|path| {
            fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
        })
        .transpose()?;
    let script_source = stdin_source.as_deref().or(disk_source.as_deref());
    let script = match script_source.zip(script_path) {
        Some((source, path)) => crate::run_cmd::parse_script_header(source, path)?,
        None => None,
    };
    let requested_jdk = script.as_ref().and_then(|header| {
        header
            .java
            .as_ref()
            .map(|version| match header.vendor.as_deref() {
                Some(vendor) if vendor != "any" && !version.starts_with(vendor) => {
                    format!("{vendor}-{version}")
                }
                _ => version.clone(),
            })
    });
    let jdk = args.jdk.as_deref().or(requested_jdk.as_deref());
    let discovery = args
        .lint
        .paths
        .first()
        .or(args.lint.stdin_filename.as_ref())
        .map_or(Path::new("."), PathBuf::as_path);
    let (_, discovery_ancestor) = normalize_path(discovery)?;
    let discovery = if path_exists(discovery)? {
        discovery
    } else {
        &discovery_ancestor
    };
    let mut model = if args.sync && script.is_none() {
        sync::sync(discovery, jdk)?
    } else if args.classpath.is_some() || (script.is_some() && args.project.is_none()) {
        discover::detached(discovery, jdk)?
    } else {
        discover::discover(discovery, args.project.as_deref(), jdk)?
    };
    let owners = ModuleOwners::new(&model)?;
    let script_owner = apply_script_header(args, &mut model, &owners, script.as_ref())?;
    let script_missing = script
        .as_ref()
        .is_some_and(|header| !header.dependencies.is_empty() || !header.boms.is_empty())
        && !args.sync
        && args.classpath.is_none();
    if !(args.lint.fix && args.lint.stdin_filename.is_some())
        && (script_missing || model.completeness.status == CompletenessStatus::Partial)
    {
        let detail = if script_missing {
            "script dependencies are unavailable without --sync or --classpath"
        } else if let Some(gap) = model.completeness.gaps.first() {
            gap.detail.as_str()
        } else {
            "compilation information is incomplete"
        };
        writeln!(io::stderr().lock(), "note: partial project model: {detail}")?;
    }
    let (mut host, views) =
        create_host(args, &model, script.as_ref(), script_source, script_owner)?;
    let files = register_files(
        args,
        &model,
        &owners,
        &views,
        &mut host,
        stdin_source.as_deref(),
    )?;
    execute(args, host, files)
}

struct ModuleViews {
    main: jux_sema::CompilationViewInput,
    test: Option<jux_sema::CompilationViewInput>,
    roots: Vec<(PathBuf, bool)>,
    missing_test_graph: bool,
}

impl ModuleViews {
    fn is_test(&self, path: &Path) -> bool {
        self.roots
            .iter()
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())
            .is_some_and(|(_, test)| *test)
    }

    fn for_path(&self, path: &Path) -> (jux_sema::CompilationViewInput, bool) {
        if self.is_test(path) {
            (self.test.unwrap_or(self.main), self.missing_test_graph)
        } else {
            (self.main, false)
        }
    }
}

fn create_host(
    args: &CheckArgs,
    model: &ProjectModel,
    script: Option<&jux_manifest::ScriptHeader>,
    script_source: Option<&str>,
    script_owner: Option<usize>,
) -> Result<(AnalysisHost, Vec<ModuleViews>)> {
    let dirs = JuxDirs::discover()?;
    let script_graph = if args.sync {
        if let (Some(header), Some(source)) = (script, script_source) {
            let root = dirs
                .build_cache_dir()
                .join("check-scripts")
                .join(jux_base::Digest::hash(source.as_bytes()).to_hex());
            fs::create_dir_all(&root)
                .with_context(|| format!("cannot create {}", root.display()))?;
            let lock = root.with_extension("lock");
            let _guard = jux_cache::FileLockGuard::acquire(&lock)
                .with_context(|| format!("cannot lock {}", lock.display()))?;
            Some(crate::run_cmd::script_dependencies(
                &root,
                &dirs,
                &crate::pkg_cmd::LockOptions::default(),
                header,
            )?)
        } else {
            None
        }
    } else {
        None
    };
    let mut host = AnalysisHost::new(Some(dirs.stubs_cache_dir()));
    let mut views = Vec::new();
    for (index, module) in model.modules.iter().enumerate() {
        let mut view = compilation_view(args, model, module)?;
        if let Some(graph) = script_graph
            .as_ref()
            .filter(|_| script_owner == Some(index))
        {
            view.classpath
                .extend(graph.compile.iter().filter_map(|entry| match entry {
                    jux_resolver::ResolvedEntry::ExternalJar { path, .. } => Some(path.clone()),
                    jux_resolver::ResolvedEntry::ModuleOutput { .. } => None,
                }));
            view.processor_path
                .extend(graph.processor.iter().filter_map(|entry| match entry {
                    jux_resolver::ResolvedEntry::ExternalJar { path, .. } => Some(path.clone()),
                    jux_resolver::ResolvedEntry::ModuleOutput { .. } => None,
                }));
            view.lombok |= graph.compile.iter().chain(&graph.processor).any(|entry| {
                matches!(entry, jux_resolver::ResolvedEntry::ExternalJar { logical_filename, .. } if logical_filename.to_ascii_lowercase().contains("lombok"))
            });
            view.complete = view.host_release.is_some();
        }
        if script_owner == Some(index) && script.is_some_and(|header| header.preview) {
            if view
                .host_release
                .is_some_and(|host| host != view.release || host != view.source_level)
            {
                bail!("preview requires the selected JDK's own release");
            }
            if args.experimental_channel.is_none() {
                view.spec_channel =
                    SpecChannel::experimental("preview", format!("jdk-{}", view.release))?;
            }
            if !view
                .compiler_options
                .iter()
                .any(|option| option == "--enable-preview")
            {
                view.compiler_options.push("--enable-preview".into());
            }
        }
        views.push(add_module_views(
            &mut host,
            args,
            model,
            module,
            view,
            script_graph
                .as_ref()
                .filter(|_| script_owner == Some(index)),
        )?);
    }
    Ok((host, views))
}

fn add_module_views(
    host: &mut AnalysisHost,
    args: &CheckArgs,
    model: &ProjectModel,
    module: &ModuleModel,
    view: CompilationView,
    script_graph: Option<&jux_resolver::ResolvedGraph>,
) -> Result<ModuleViews> {
    let layout = jux_project::workspace_layout::module_layout(
        model,
        module,
        view,
        if args.classpath.is_some() {
            jux_project::workspace_layout::ClasspathMode::CliOverride
        } else {
            jux_project::workspace_layout::ClasspathMode::FromModel
        },
    )?;
    let mut missing_test_graph = false;
    let test = if let Some(mut test) = layout.test {
        if let Some(graph) = script_graph {
            if args.classpath.is_none() {
                test.classpath
                    .extend(graph.compile.iter().filter_map(|entry| match entry {
                        jux_resolver::ResolvedEntry::ExternalJar { path, .. } => Some(path.clone()),
                        jux_resolver::ResolvedEntry::ModuleOutput { .. } => None,
                    }));
            }
            test.lombok |= graph.compile.iter().chain(&graph.processor).any(|entry| {
                matches!(entry, jux_resolver::ResolvedEntry::ExternalJar { logical_filename, .. } if logical_filename.to_ascii_lowercase().contains("lombok"))
            });
        }
        missing_test_graph = !test.complete
            && module
                .test_compilation
                .as_ref()
                .and_then(|test| test.ordered_classpath.as_ref())
                .is_none();
        Some(host.add_module(test))
    } else {
        None
    };
    let main = host.add_module(layout.main);
    Ok(ModuleViews {
        main,
        test,
        roots: layout.roots,
        missing_test_graph,
    })
}

struct SourceRoots {
    /// Existing module source-root roots for all modules (reference context).
    context: Vec<PathBuf>,
    /// Roots/direct files belonging to the selected scope.
    selected_dirs: Vec<PathBuf>,
    selected_files: Vec<PathBuf>,
    /// True when no explicit/stdin selection applies.
    select_entire_context: bool,
    /// True when stdin mode disables disk selection.
    stdin_selected: bool,
}

fn collect_source_roots(args: &CheckArgs, model: &ProjectModel) -> Result<SourceRoots> {
    let matching: Vec<&ModuleModel> = model
        .modules
        .iter()
        .filter(|m| args.module.as_ref().is_none_or(|id| &m.id == id))
        .collect();
    if matching.is_empty() {
        bail!("no matching project module");
    }
    let mut context = Vec::new();
    for module in &model.modules {
        for root in &module.source_roots {
            let path = model.workspace_root.join(&root.path);
            if path_exists(&path)? {
                context.push(path);
            }
        }
    }
    if args.lint.stdin_filename.is_some() {
        return Ok(SourceRoots {
            context,
            selected_dirs: Vec::new(),
            selected_files: Vec::new(),
            select_entire_context: false,
            stdin_selected: true,
        });
    }
    if args.lint.paths.is_empty() {
        let mut selected_dirs = Vec::new();
        for module in &matching {
            for root in &module.source_roots {
                let path = model.workspace_root.join(&root.path);
                if path_exists(&path)? {
                    selected_dirs.push(path);
                }
            }
        }
        return Ok(SourceRoots {
            context,
            selected_dirs,
            selected_files: Vec::new(),
            select_entire_context: true,
            stdin_selected: false,
        });
    }
    let (selected_files, selected_dirs) = lint_cmd::targets(&args.lint.paths, args.lint.fix)?;
    Ok(SourceRoots {
        context,
        selected_dirs,
        selected_files,
        select_entire_context: false,
        stdin_selected: false,
    })
}

fn collect_sources(args: &CheckArgs, source: &SourceRoots) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut walk_roots = source.context.clone();
    let mut seen_roots: HashSet<PathBuf> = walk_roots.iter().cloned().collect();
    for root in &source.selected_dirs {
        if seen_roots.insert(root.clone()) {
            walk_roots.push(root.clone());
        }
    }
    let mut raw = Vec::new();
    walk_java_sources(&walk_roots, args.lint.threads, &mut raw)?;
    raw.extend(source.selected_files.iter().cloned());
    raw.sort();
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for path in raw {
        let (absolute, _) = normalize_path(&path)?;
        if seen.insert(absolute.clone()) {
            files.push((path, absolute));
        }
    }
    Ok(files)
}

fn read_sources(files: &[(PathBuf, PathBuf)], threads: usize) -> Vec<io::Result<String>> {
    let workers = worker_count(threads).min(files.len().max(1));
    let cursor = AtomicUsize::new(0);
    let mut results: Vec<Option<io::Result<String>>> = (0..files.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let cursor = &cursor;
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                loop {
                    let index = cursor.fetch_add(1, Ordering::Relaxed);
                    let Some((path, _)) = files.get(index) else {
                        break;
                    };
                    local.push((index, fs::read_to_string(path)));
                }
                local
            }));
        }
        for handle in handles {
            for (index, result) in handle.join().expect("check reader panicked") {
                results[index] = Some(result);
            }
        }
    });
    results
        .into_iter()
        .map(|result| result.expect("read result recorded"))
        .collect()
}

struct Files {
    inputs: Vec<InputFile>,
    other_files: Vec<(PathBuf, FileId)>,
}

fn register_files(
    args: &CheckArgs,
    model: &ProjectModel,
    owners: &ModuleOwners,
    views: &[ModuleViews],
    host: &mut AnalysisHost,
    stdin_source: Option<&str>,
) -> Result<Files> {
    let source = collect_source_roots(args, model)?;
    let mut files = collect_sources(args, &source)?;
    let selected_file_set: HashSet<PathBuf> = source
        .selected_files
        .iter()
        .map(|p| normalize_path(p).map(|(abs, _)| abs))
        .collect::<Result<_>>()?;
    let selected_dir_set: Vec<PathBuf> = source
        .selected_dirs
        .iter()
        .map(|p| normalize_path(p).map(|(abs, _)| abs))
        .collect::<Result<_>>()?;
    let is_selected = |absolute: &Path| -> bool {
        if source.stdin_selected {
            false
        } else if source.select_entire_context {
            selected_dir_set.iter().any(|dir| absolute.starts_with(dir))
        } else {
            selected_file_set.contains(absolute)
                || selected_dir_set.iter().any(|dir| absolute.starts_with(dir))
        }
    };
    let stdin_identity = args
        .lint
        .stdin_filename
        .as_ref()
        .map(|path| -> Result<_> {
            let identity = normalize_path(path)?.0;
            let owner = owners.owner(model, &identity, args.module.as_deref())?;
            Ok((identity, owner))
        })
        .transpose()?;
    if let Some((identity, _)) = &stdin_identity {
        files.retain(|(_, absolute)| absolute != identity);
    }
    let read_results = read_sources(&files, args.lint.threads);
    let mut inputs = Vec::new();
    let mut other_files = Vec::new();
    let mut missing = vec![false; views.len()];
    let mut resolver = lint_cmd::EngineResolver::new(&args.lint);
    for ((path, absolute), result) in files.iter().zip(read_results) {
        let text = result.with_context(|| format!("cannot read {}", path.display()))?;
        u32::try_from(text.len()).context("Java source is larger than 4 GiB")?;
        let text: Arc<str> = Arc::from(text);
        let is_selected = is_selected(absolute);
        let selector = if is_selected {
            args.module.as_deref()
        } else {
            None
        };
        let index = owners.owner(model, absolute, selector)?;
        let original = (is_selected && args.lint.fix).then(|| Arc::clone(&text));
        let (view, missing_graph) = views[index].for_path(absolute);
        missing[index] |= is_selected && missing_graph;
        let id = host.try_add_file(view, path.clone(), text)?;
        if is_selected {
            inputs.push(InputFile {
                engine: resolver.resolve(path)?,
                path: path.clone(),
                id,
                original,
            });
        } else {
            other_files.push((path.clone(), id));
        }
    }
    if let Some(path) = &args.lint.stdin_filename {
        let text = stdin_source.context("stdin source was not read")?;
        u32::try_from(text.len()).context("Java source is larger than 4 GiB")?;
        let (identity, module_index) = stdin_identity
            .as_ref()
            .context("stdin identity was not resolved")?;
        let (view, missing_graph) = views[*module_index].for_path(identity);
        missing[*module_index] |= missing_graph;
        let id = host.try_add_file(view, path.clone(), Arc::from(text))?;
        inputs.push(InputFile {
            engine: resolver.resolve(path)?,
            path: path.clone(),
            id,
            original: None,
        });
    }
    if !(args.lint.fix && source.stdin_selected) {
        for (module, missing) in model.modules.iter().zip(missing) {
            if missing {
                writeln!(
                    io::stderr().lock(),
                    "note: partial test compilation for {}: test graph unavailable; run jux sync",
                    module.id
                )?;
            }
        }
    }
    Ok(Files {
        inputs,
        other_files,
    })
}

fn execute(args: &CheckArgs, mut host: AnalysisHost, files: Files) -> Result<ExitCode> {
    let Files {
        inputs,
        other_files,
    } = files;
    let mut checked = Vec::with_capacity(inputs.len());
    let mut applied_fixes = 0;

    if let Some(policy) = args.lint.fix_policy() {
        for input in &inputs {
            let result = input.engine.fix_with_sema(&mut host, input.id, policy);
            let mut source = result.source;
            if args.fmt {
                let options = FormatOptions::resolve_for_path(&input.path)?;
                source = FormatSession::new().format(&source, &options).output;
                host.update_file(input.id, Arc::from(source.as_str()));
            }
            if args.lint.stdin_filename.is_some() {
                io::stdout().lock().write_all(source.as_bytes())?;
            } else {
                publish_source(
                    &input.path,
                    input
                        .original
                        .as_deref()
                        .context("missing original source")?,
                    &source,
                )?;
            }
            applied_fixes += result.applied_fixes;
        }
        let snapshot = host.snapshot();
        checked.extend(inputs.iter().map(|input| analyze(&snapshot, input)));
    } else {
        let snapshot = host.snapshot();
        let count = worker_count(args.lint.threads);
        let workers = count.min(inputs.len());
        let format = args.fmt;
        let cursor = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let failure = Mutex::new(None::<anyhow::Error>);
        let mut collected: Vec<(usize, CheckedFile)> = Vec::with_capacity(inputs.len());
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let snapshot = &snapshot;
                let inputs = &inputs;
                let cursor = &cursor;
                let failed = &failed;
                let failure = &failure;
                handles.push(scope.spawn(move || {
                    let mut local = Vec::new();
                    let mut formatter = format.then(FormatSession::new);
                    loop {
                        if failed.load(Ordering::Relaxed) {
                            break;
                        }
                        let index = cursor.fetch_add(1, Ordering::Relaxed);
                        let Some(input) = inputs.get(index) else {
                            break;
                        };
                        let mut file = analyze(snapshot, input);
                        if let Some(formatter) = formatter.as_mut()
                            && let Err(error) = check_format(formatter, &mut file)
                        {
                            failed.store(true, Ordering::Relaxed);
                            let mut slot = failure.lock().expect("check failure lock poisoned");
                            slot.get_or_insert(error);
                            break;
                        }
                        local.push((index, file));
                    }
                    local
                }));
            }
            for handle in handles {
                collected.extend(handle.join().expect("check worker panicked"));
            }
        });
        if let Some(error) = failure.into_inner().expect("check failure lock poisoned") {
            return Err(error);
        }
        collected.sort_by_key(|(index, _)| *index);
        checked = collected.into_iter().map(|(_, file)| file).collect();
    }
    include_references(&host, &mut checked, other_files);
    lint_cmd::report(
        &args.lint,
        checked,
        inputs.len(),
        args.lint.fix && args.lint.stdin_filename.is_some(),
        lint_cmd::ReportKind::Check,
        applied_fixes,
    )
}

fn publish_source(path: &Path, original: &str, source: &str) -> Result<()> {
    if original != source {
        file_io::replace_source_safely(path, original.as_bytes(), source.as_bytes())
            .with_context(|| format!("failed to write {}", path.display()))?;
    }
    Ok(())
}

fn check_format(formatter: &mut FormatSession, file: &mut CheckedFile) -> Result<()> {
    let options = FormatOptions::resolve_for_path(&file.path)?;
    let outcome = formatter.format(&file.source, &options);
    if !outcome.changed {
        return Ok(());
    }
    let offset = file
        .source
        .char_indices()
        .zip(outcome.output.chars())
        .take_while(|((_, a), b)| a == b)
        .last()
        .map_or(0, |((i, c), _)| i + c.len_utf8());
    let span = FileSpan::new(
        file.original_id
            .expect("checked semantic file has a source id"),
        Utf8Range::empty(Utf8Offset::new(u32::try_from(offset)?)),
    );
    let diagnostic = Diagnostic::error(
        "format/not-formatted",
        "formatting differs; run jux check --fmt --fix",
        span,
    );
    let index = file
        .diagnostics
        .partition_point(|d| (d.primary_span.range, &d.code) < (span.range, &diagnostic.code));
    file.diagnostics.insert(index, diagnostic);
    Ok(())
}

fn include_references(
    host: &AnalysisHost,
    checked: &mut Vec<CheckedFile>,
    other_files: Vec<(PathBuf, FileId)>,
) {
    let referenced: HashSet<_> = checked
        .iter()
        .flat_map(|file| &file.diagnostics)
        .flat_map(|diagnostic| {
            std::iter::once(diagnostic.primary_span.file_id)
                .chain(
                    diagnostic
                        .related
                        .iter()
                        .map(|related| related.span.file_id),
                )
                .chain(
                    diagnostic
                        .fixes
                        .iter()
                        .flat_map(|fix| fix.edits.iter().map(|edit| edit.file_id)),
                )
        })
        .collect();
    if !other_files.is_empty() && !referenced.is_empty() {
        let snapshot = host.snapshot();
        let session = snapshot.session();
        checked.extend(
            other_files
                .into_iter()
                .filter(|(_, id)| referenced.contains(id))
                .map(|(path, id)| CheckedFile {
                    original_id: Some(id),
                    path,
                    source: session.text(id).to_owned(),
                    diagnostics: Vec::new(),
                }),
        );
    }
}

#[cfg(test)]
mod source_revision_tests {
    use super::*;

    #[test]
    fn source_revision_unchanged_proposal_keeps_newer_disk_content() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Test.java");
        fs::write(&path, "newer")?;
        publish_source(&path, "original", "original")?;
        assert_eq!(fs::read_to_string(&path)?, "newer");
        Ok(())
    }

    #[test]
    fn source_revision_changed_proposal_rejects_conflict() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Test.java");
        fs::write(&path, "新しい")?;
        let error =
            publish_source(&path, "元の", "修正").expect_err("changed source must conflict");
        assert!(format!("{error:#}").contains(&path.display().to_string()));
        let message = format!("{error:#}");
        assert!(message.contains("source changed"));
        assert!(!message.contains("元の"));
        assert!(!message.contains("修正"));
        assert!(!message.contains("新しい"));
        assert_eq!(fs::read_to_string(&path)?, "新しい");
        Ok(())
    }
}

#[cfg(test)]
mod classpath_override_lombok_tests {
    use clap::Parser;
    use jux_project::model::ProjectModel;
    use serde_json::json;

    use super::*;

    #[derive(Parser)]
    struct CheckCli {
        #[command(flatten)]
        args: CheckArgs,
    }

    fn model(boot_logical: &str, classpath_logical: &str, release: Option<u16>) -> ProjectModel {
        serde_json::from_value(json!({
            "schema_version": 1,
            "workspace_root": ".",
            "build_system": "jux",
            "completeness": {"status": "complete", "gaps": []},
            "jdks": {"default": {"home": null, "feature": 21}},
            "modules": [{
                "id": "app",
                "name": "app",
                "root": ".",
                "jdk": "default",
                "language_level": {
                    "release": release,
                    "source": null,
                    "target": null,
                    "compiler_options": [],
                    "extra_add_modules": [],
                    "boot_classpath": [{
                        "kind": "external_jar",
                        "jar": "cas/sha256/ab/deadbeef.jar",
                        "logical_filename": boot_logical,
                        "scope": "compile"
                    }]
                },
                "source_roots": [],
                "output_dirs": {"main": "target/classes", "test": "target/test-classes"},
                "ordered_classpath": [{
                    "kind": "external_jar",
                    "jar": "cas/sha256/ab/deadbeef.jar",
                    "logical_filename": classpath_logical,
                    "scope": "compile"
                }],
                "ordered_modulepath": [],
                "ordered_upgrade_modulepath": [],
                "ordered_processor_path": []
            }]
        }))
        .expect("model fixture")
    }

    fn args() -> CheckArgs {
        CheckCli::parse_from(["jux", "--classpath", "cli.jar"]).args
    }

    #[test]
    fn override_keeps_explicit_boot_lombok_and_excludes_replaced_model_classpath() {
        let args = args();
        let boot_lombok = model("lombok-1.18.34.jar", "guava-33.0-jre.jar", None);
        let view = compilation_view(&args, &boot_lombok, &boot_lombok.modules[0])
            .expect("boot lombok view");
        assert!(view.lombok);

        let replaced = model("guava-33.0-jre.jar", "lombok-1.18.34.jar", None);
        let view = compilation_view(&args, &replaced, &replaced.modules[0])
            .expect("replaced classpath view");
        assert!(!view.lombok);

        let release_only = model("lombok-1.18.34.jar", "guava-33.0-jre.jar", Some(21));
        let view =
            compilation_view(&args, &release_only, &release_only.modules[0]).expect("release view");
        assert!(!view.lombok);
    }
}
