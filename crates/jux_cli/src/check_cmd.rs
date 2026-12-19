//! Project-aware semantic checking and deterministic diagnostic output.

use std::collections::HashSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use clap::Args;
use ignore::WalkBuilder;
use jux_base::{FileId, PlatformApiMode, ReleaseTarget, SpecChannel, Utf8Offset, Utf8Range};
use jux_cache::JuxDirs;
use jux_diagnostics::{Diagnostic, FileSpan};
use jux_fmt::{FormatOptions, FormatSession};
use jux_lint::LintEngine;
use jux_project::model::{
    BuildSystemKind, CompletenessStatus, ModuleModel, ProjectModel, SearchPathEntry, SourceRootKind,
};
use jux_project::{discover, sync};
use jux_sema::{AnalysisHost, CompilationView, SourceVisibility};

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

fn paths(entries: &[SearchPathEntry]) -> Vec<PathBuf> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            SearchPathEntry::ExternalJar { jar, .. } => Some(jar.clone()),
            SearchPathEntry::ModuleOutput { classes_dir, .. } => Some(classes_dir.clone()),
            _ => None,
        })
        .collect()
}

fn compilation_view(
    args: &CheckArgs,
    model: &ProjectModel,
    module: &ModuleModel,
) -> Result<CompilationView> {
    let jdk = model
        .jdks
        .get(&module.jdk)
        .context("module references an unknown JDK")?;
    let mut view = CompilationView::default();
    view.module_id.clone_from(&module.id);
    view.jdk_home.clone_from(&jdk.home);
    view.host_release = jdk.feature;
    let release = if args.source.is_some() {
        None
    } else {
        args.release.or(module.language_level.release)
    };
    let target = release
        .or(args.target)
        .or(module.language_level.target)
        .or(args.source)
        .or(module.language_level.source)
        .or(jdk.feature)
        .unwrap_or(ReleaseTarget::MAX_STABLE);
    let source = args
        .source
        .or(release)
        .or(module.language_level.source)
        .unwrap_or(target);
    view.source_level = source;
    view.release = target;
    view.mode = if let Some(release) = release {
        if let Some(host) = jdk.feature {
            PlatformApiMode::for_release(host, release)?
        } else {
            PlatformApiMode::CurrentRelease(release)
        }
    } else {
        let mode = PlatformApiMode::for_source_target(source, target)?;
        if let Some(host_jdk) = jdk.feature.filter(|&host| target > host) {
            return Err(
                jux_base::PlatformApiError::ReleaseExceedsHostJdk { host_jdk, target }.into(),
            );
        }
        if module.language_level.boot_classpath.is_empty() {
            mode
        } else {
            PlatformApiMode::ExplicitBootClasspath
        }
    };
    view.spec_channel = if let Some(channel) = &args.experimental_channel {
        let (profile, build) = channel
            .split_once(':')
            .context("--experimental-channel expects PROFILE:BUILD")?;
        SpecChannel::experimental(profile, build)?
    } else {
        SpecChannel::Stable
    };
    view.extra_add_modules
        .clone_from(&module.language_level.extra_add_modules);
    view.extra_add_modules
        .extend(args.add_modules.iter().cloned());
    view.classpath = args.classpath.as_ref().map_or_else(
        || paths(&module.ordered_classpath),
        |value| env::split_paths(value).collect(),
    );
    if matches!(view.mode, PlatformApiMode::ExplicitBootClasspath) {
        let mut boot = paths(&module.language_level.boot_classpath);
        boot.append(&mut view.classpath);
        view.classpath = boot;
    }
    view.modulepath = paths(&module.ordered_modulepath);
    view.upgrade_modulepath = paths(&module.ordered_upgrade_modulepath);
    view.processor_path = paths(&module.ordered_processor_path);
    view.lombok = view.classpath.iter().chain(&view.processor_path).any(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains("lombok"))
    });
    view.complete = model.completeness.status == CompletenessStatus::Complete
        && model.build_system != BuildSystemKind::Detached;
    view.dependencies = module
        .ordered_classpath
        .iter()
        .chain(&module.ordered_modulepath)
        .filter_map(|entry| match entry {
            SearchPathEntry::ModuleOutput { module_id, .. } => Some(module_id.clone()),
            _ => None,
        })
        .collect();
    Ok(view)
}

fn collect(paths: &[PathBuf], fix: bool, threads: usize) -> Result<Vec<PathBuf>> {
    let (mut files, dirs) = lint_cmd::targets(paths, fix)?;
    if let Some((first, rest)) = dirs.split_first() {
        let mut walk = WalkBuilder::new(first);
        for dir in rest {
            walk.add(dir);
        }
        walk.require_git(false)
            .add_custom_ignore_filename(".juxignore");
        if threads > 0 {
            walk.threads(threads);
        }
        for entry in walk.build() {
            let entry = entry?;
            if entry.file_type().is_some_and(|kind| kind.is_file())
                && entry.path().extension().is_some_and(|ext| ext == "java")
            {
                files.push(entry.into_path());
            }
        }
    }
    files.sort();
    let mut seen = HashSet::new();
    files.retain(|path| seen.insert(fs::canonicalize(path).unwrap_or_else(|_| path.clone())));
    Ok(files)
}

fn analyze(snapshot: &jux_sema::AnalysisSnapshot, file: &InputFile) -> CheckedFile {
    let session = snapshot.session();
    let source = session.text(file.id);
    let report = session.check_file(file.id);
    let mut diagnostics: Vec<Diagnostic> = report
        .diagnostics
        .iter()
        .filter(|d| {
            !jux_lint::rules().iter().any(|rule| {
                rule.code == d.code.as_str() && rule.tier == jux_lint::RuleTier::Semantic
            })
        })
        .cloned()
        .collect();
    diagnostics.extend(file.engine.lint_with_semantic(&report, source, file.id));
    diagnostics.extend(jux_lint::lint_semantic(
        &report,
        source,
        file.engine.config(),
    ));
    diagnostics
        .sort_by(|a, b| (a.primary_span.range, &a.code).cmp(&(b.primary_span.range, &b.code)));
    CheckedFile {
        original_id: Some(file.id),
        path: file.path.clone(),
        source: source.to_owned(),
        diagnostics,
    }
}

fn normalize_path(path: &Path) -> Result<(PathBuf, PathBuf)> {
    let absolute = std::path::absolute(path)?;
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
            Err(error) => return Err(error.into()),
        }
    }
}

struct ModuleOwners {
    roots: Vec<(PathBuf, (u8, usize), usize)>,
}

impl ModuleOwners {
    fn new(model: &ProjectModel) -> Result<Self> {
        let mut roots = Vec::new();
        for (index, module) in model.modules.iter().enumerate() {
            for (kind, root) in module
                .source_roots
                .iter()
                .map(|root| (1, &root.path))
                .chain(std::iter::once((0, &module.root)))
            {
                let root = normalize_path(&model.workspace_root.join(root))?.0;
                let score = (kind, root.components().count());
                roots.push((root, score, index));
            }
        }
        Ok(Self { roots })
    }

    fn owner(&self, model: &ProjectModel, path: &Path, selected: Option<&str>) -> Result<usize> {
        let mut best: Option<((u8, usize), usize)> = None;
        let mut ambiguous = false;
        for (root, score, index) in &self.roots {
            if path.starts_with(root) {
                match best {
                    Some((previous, other)) if previous == *score && other != *index => {
                        ambiguous = true;
                    }
                    Some((previous, _)) if previous >= *score => {}
                    _ => {
                        best = Some((*score, *index));
                        ambiguous = false;
                    }
                }
            }
        }
        if ambiguous {
            bail!("{} belongs to multiple project modules", path.display());
        }
        let index = match best {
            Some((_, index)) => index,
            None if model.modules.len() == 1 => 0,
            None => bail!("{} has no unambiguous project module", path.display()),
        };
        if selected.is_some_and(|id| model.modules[index].id != id) {
            bail!("{} does not belong to the selected module", path.display());
        }
        Ok(index)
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
    let stdin_source = if args.lint.stdin_filename.is_some() {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        Some(text)
    } else {
        None
    };
    let script_source = if let Some(source) = &stdin_source {
        Some(source.clone())
    } else if args.lint.paths.len() == 1 && args.lint.paths[0].is_file() {
        Some(fs::read_to_string(&args.lint.paths[0])?)
    } else {
        None
    };
    let script = script_source
        .as_deref()
        .map(jux_manifest::ScriptHeader::parse)
        .transpose()?
        .flatten();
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
    let discovery = if discovery.exists() {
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
        && (script_missing
            || model.completeness.status == CompletenessStatus::Partial
            || model.build_system == BuildSystemKind::Detached)
    {
        let detail = if script_missing {
            "script dependencies are unavailable without --sync or --classpath"
        } else if let Some(gap) = model.completeness.gaps.first() {
            gap.detail.as_str()
        } else {
            "external dependencies may be unavailable in the detached project"
        };
        writeln!(io::stderr().lock(), "note: partial project model: {detail}")?;
    }
    let (mut host, views) = create_host(
        args,
        &model,
        script.as_ref(),
        script_source.as_deref(),
        script_owner,
    )?;
    let selected = selected_files(args, &model)?;
    let files = register_files(
        args,
        &model,
        &owners,
        selected,
        &views,
        &mut host,
        stdin_source.as_deref(),
    )?;
    execute(args, host, files)
}

fn selected_files(args: &CheckArgs, model: &ProjectModel) -> Result<Vec<PathBuf>> {
    let modules: Vec<_> = model
        .modules
        .iter()
        .filter(|m| args.module.as_ref().is_none_or(|id| &m.id == id))
        .collect();
    if modules.is_empty() {
        bail!("no matching project module");
    }
    select_paths(args, model, &modules)
}

struct ModuleViews {
    main: jux_sema::CompilationViewInput,
    test: Option<jux_sema::CompilationViewInput>,
    roots: Vec<(PathBuf, bool)>,
}

impl ModuleViews {
    fn for_path(&self, path: &Path) -> jux_sema::CompilationViewInput {
        let test = self
            .roots
            .iter()
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())
            .is_some_and(|(_, test)| *test);
        if test {
            self.test.unwrap_or(self.main)
        } else {
            self.main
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
            fs::create_dir_all(&root)?;
            let _guard = jux_cache::FileLockGuard::acquire(root.with_extension("lock"))?;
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
    mut view: CompilationView,
    script_graph: Option<&jux_resolver::ResolvedGraph>,
) -> Result<ModuleViews> {
    let native = model.build_system == BuildSystemKind::Jux;
    let has_test = native
        && (module.test_compilation.is_some()
            || module
                .source_roots
                .iter()
                .any(|root| root.kind == SourceRootKind::Test));
    let mut roots = Vec::new();
    if has_test {
        let generated_test = module.test_compilation.as_ref().map_or_else(
            || vec![module.root.join("target/jux/generated-sources/apt/test")],
            |test| test.generated_roots.clone(),
        );
        for root in &module.source_roots {
            let is_test = root.kind == SourceRootKind::Test
                || (root.kind == SourceRootKind::Generated && generated_test.contains(&root.path));
            let path = normalize_path(&model.workspace_root.join(&root.path))?.0;
            if roots
                .iter()
                .any(|(other, role)| *other == path && *role != is_test)
            {
                bail!(
                    "ambiguous overlapping main and test source root {}",
                    path.display()
                );
            }
            roots.push((path, is_test));
        }
    }
    let test_graph = module
        .test_compilation
        .as_ref()
        .and_then(|test| test.ordered_classpath.as_ref());
    if native && test_graph.is_some() {
        view.source_visibility = SourceVisibility::Direct;
    }
    let test_view = if has_test {
        let test_id = format!("{}#test", module.id);
        if model.modules.iter().any(|other| other.id == test_id) {
            bail!("internal test view id collision: {test_id}");
        }
        let mut test = view.clone();
        test.module_id = test_id;
        test.modulepath.clear();
        test.upgrade_modulepath.clear();
        if args.classpath.is_none() {
            test.classpath = test_graph.map_or_else(Vec::new, |graph| paths(graph));
            if matches!(test.mode, PlatformApiMode::ExplicitBootClasspath) {
                let mut boot = paths(&module.language_level.boot_classpath);
                boot.append(&mut test.classpath);
                test.classpath = boot;
            }
            if let Some(graph) = script_graph {
                test.classpath
                    .extend(graph.compile.iter().filter_map(|entry| match entry {
                        jux_resolver::ResolvedEntry::ExternalJar { path, .. } => Some(path.clone()),
                        jux_resolver::ResolvedEntry::ModuleOutput { .. } => None,
                    }));
            }
        }
        if let Some(graph) = test_graph {
            test.dependencies = graph
                .iter()
                .filter_map(|entry| match entry {
                    SearchPathEntry::ModuleOutput { module_id, .. } => Some(module_id.clone()),
                    _ => None,
                })
                .collect();
            test.source_visibility = SourceVisibility::Direct;
        } else {
            test.dependencies = vec![module.id.clone()];
            test.source_visibility = SourceVisibility::Transitive;
            test.complete = false;
            writeln!(
                io::stderr().lock(),
                "note: partial test compilation for {}: test graph unavailable; run jux sync",
                module.id
            )?;
        }
        test.lombok = test.classpath.iter().chain(&test.processor_path).any(|path| {
            path.file_name().is_some_and(|name| name.to_string_lossy().to_ascii_lowercase().contains("lombok"))
        }) || script_graph.is_some_and(|graph| graph.compile.iter().chain(&graph.processor).any(|entry| {
            matches!(entry, jux_resolver::ResolvedEntry::ExternalJar { logical_filename, .. } if logical_filename.to_ascii_lowercase().contains("lombok"))
        }));
        Some(host.add_module(test))
    } else {
        None
    };
    let main = host.add_module(view);
    Ok(ModuleViews {
        main,
        test: test_view,
        roots,
    })
}

fn select_paths(
    args: &CheckArgs,
    model: &ProjectModel,
    modules: &[&ModuleModel],
) -> Result<Vec<PathBuf>> {
    let roots: Vec<PathBuf> = modules
        .iter()
        .flat_map(|m| {
            m.source_roots
                .iter()
                .map(|r| model.workspace_root.join(&r.path))
        })
        .filter(|p| p.exists())
        .collect();
    let selected = if args.lint.stdin_filename.is_some() {
        Vec::new()
    } else if args.lint.paths.is_empty() {
        collect(&roots, args.lint.fix, args.lint.threads)?
    } else {
        collect(&args.lint.paths, args.lint.fix, args.lint.threads)?
    };
    Ok(selected)
}

struct Files {
    inputs: Vec<InputFile>,
    other_files: Vec<(PathBuf, FileId)>,
}

fn register_files(
    args: &CheckArgs,
    model: &ProjectModel,
    owners: &ModuleOwners,
    selected: Vec<PathBuf>,
    views: &[ModuleViews],
    host: &mut AnalysisHost,
    stdin_source: Option<&str>,
) -> Result<Files> {
    let mut all_roots: Vec<_> = model
        .modules
        .iter()
        .flat_map(|m| {
            m.source_roots
                .iter()
                .map(|r| model.workspace_root.join(&r.path))
        })
        .filter(|p| p.exists())
        .collect();
    let selected_ids: HashSet<_> = selected
        .iter()
        .map(|p| normalize_path(p).map(|(path, _)| path))
        .collect::<Result<_>>()?;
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
    all_roots.extend(selected);
    let all = if all_roots.is_empty() {
        Vec::new()
    } else {
        collect(&all_roots, false, args.lint.threads)?
    };
    let mut inputs = Vec::new();
    let mut other_files = Vec::new();
    let mut resolver = lint_cmd::EngineResolver::new(&args.lint);
    for path in all {
        let absolute = normalize_path(&path)?.0;
        if stdin_identity
            .as_ref()
            .is_some_and(|(identity, _)| identity == &absolute)
        {
            continue;
        }
        let is_selected = selected_ids.contains(&absolute);
        let selector = if is_selected {
            args.module.as_deref()
        } else {
            None
        };
        let index = owners.owner(model, &absolute, selector)?;
        let text =
            fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        u32::try_from(text.len()).context("Java source is larger than 4 GiB")?;
        let text: Arc<str> = Arc::from(text);
        let original = (is_selected && args.lint.fix).then(|| Arc::clone(&text));
        let id = host.try_add_file(views[index].for_path(&absolute), path.clone(), text)?;
        if is_selected {
            inputs.push(InputFile {
                engine: resolver.resolve(&path)?,
                path,
                id,
                original,
            });
        } else {
            other_files.push((path, id));
        }
    }
    if let Some(path) = &args.lint.stdin_filename {
        let text = stdin_source.context("stdin source was not read")?;
        u32::try_from(text.len()).context("Java source is larger than 4 GiB")?;
        let (identity, module_index) = stdin_identity
            .as_ref()
            .context("stdin identity was not resolved")?;
        let id = host.try_add_file(
            views[*module_index].for_path(identity),
            path.clone(),
            Arc::from(text),
        )?;
        inputs.push(InputFile {
            engine: resolver.resolve(path)?,
            path: path.clone(),
            id,
            original: None,
        });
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
        }
        let snapshot = host.snapshot();
        checked.extend(inputs.iter().map(|input| analyze(&snapshot, input)));
    } else {
        let snapshot = host.snapshot();
        let count = if args.lint.threads == 0 {
            std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
        } else {
            args.lint.threads
        };
        let results = Mutex::new(Vec::with_capacity(inputs.len()));
        std::thread::scope(|scope| {
            for chunk in inputs.chunks(inputs.len().div_ceil(count).max(1)) {
                let snapshot = &snapshot;
                let results = &results;
                scope.spawn(move || {
                    let mut local = Vec::with_capacity(chunk.len());
                    for input in chunk {
                        local.push(analyze(snapshot, input));
                    }
                    results
                        .lock()
                        .expect("check result lock poisoned")
                        .extend(local);
                });
            }
        });
        checked = results.into_inner().expect("check result lock poisoned");
        if args.fmt {
            let mut formatter = FormatSession::new();
            for file in &mut checked {
                check_format(&mut formatter, file)?;
            }
        }
    }
    include_references(&host, &mut checked, other_files);
    lint_cmd::report(
        &args.lint,
        checked,
        inputs.len(),
        args.lint.fix && args.lint.stdin_filename.is_some(),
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
