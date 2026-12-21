//! Parallel Java linting with deterministic diagnostics and optional atomic fixes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use ignore::{WalkBuilder, WalkState};
use jux_base::{FileId, LineIndex};
use jux_diagnostics::{
    Diagnostic, OutputFormat, RenderOptions, RuleDescriptor, Severity, SourceFileView,
    SourceLookup, render_diagnostic, render_diagnostics_checkstyle_xml, render_diagnostics_json,
    render_diagnostics_sarif,
};
use jux_lint::{FixPolicy, LintConfig, LintEngine, LintPreset, LintSession, RuleTier};

use crate::file_io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReportKind {
    Lint,
    Check,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum Format {
    Tty,
    Json,
    Sarif,
    Checkstyle,
}

impl From<Format> for OutputFormat {
    fn from(format: Format) -> Self {
        match format {
            Format::Tty => Self::Tty,
            Format::Json => Self::Json,
            Format::Sarif => Self::Sarif,
            Format::Checkstyle => Self::CheckstyleXml,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum Color {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum Preset {
    Minimal,
    Recommended,
    Strict,
}

impl From<Preset> for LintPreset {
    fn from(preset: Preset) -> Self {
        match preset {
            Preset::Minimal => Self::Minimal,
            Preset::Recommended => Self::Recommended,
            Preset::Strict => Self::Strict,
        }
    }
}

#[derive(Debug, Args)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one clap field per public CLI flag; fix policy is normalized before running lint"
)]
pub(crate) struct LintArgs {
    /// Files or directories to check (defaults to the current directory).
    #[arg(value_name = "PATH")]
    pub(crate) paths: Vec<PathBuf>,
    /// Apply safe fixes, then report remaining diagnostics.
    #[arg(long)]
    pub(crate) fix: bool,
    /// Also apply fixes that may change program behavior.
    #[arg(long, requires = "fix")]
    pub(crate) unsafe_fixes: bool,
    /// Diagnostic output format.
    #[arg(long, value_enum, default_value = "tty")]
    pub(crate) format: Format,
    /// Override the active lint preset.
    #[arg(long, value_enum)]
    pub(crate) preset: Option<Preset>,
    /// Enable a comma-separated set of rules or categories.
    #[arg(long, value_delimiter = ',')]
    pub(crate) select: Vec<String>,
    /// Disable a comma-separated set of rules or categories.
    #[arg(long, value_delimiter = ',')]
    pub(crate) ignore: Vec<String>,
    /// Exit with status 1 if any warnings remain.
    #[arg(long)]
    pub(crate) deny_warnings: bool,
    /// Load lint configuration from this file instead of looking for jux.toml.
    #[arg(long, value_name = "PATH")]
    pub(crate) config: Option<PathBuf>,
    /// Check stdin as this file; with --fix, write corrected source to stdout.
    #[arg(long, value_name = "PATH", conflicts_with = "paths")]
    pub(crate) stdin_filename: Option<PathBuf>,
    /// Color mode for TTY diagnostics.
    #[arg(long, value_enum, default_value = "auto")]
    pub(crate) color: Color,
    /// Number of workers (0 = automatic).
    #[arg(long, default_value_t = 0)]
    pub(crate) threads: usize,
    /// List the available rules and exit.
    #[arg(long)]
    pub(crate) list_rules: bool,
}

const LOCAL_FILE: FileId = FileId::new(0);

#[derive(Debug)]
pub(crate) struct CheckedFile {
    pub(crate) original_id: Option<FileId>,
    pub(crate) path: PathBuf,
    pub(crate) source: String,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Default)]
struct Batch {
    checked_count: usize,
    applied_fixes: usize,
    checked: Vec<CheckedFile>,
    errors: Vec<String>,
}

fn is_java(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "java")
}

impl LintArgs {
    pub(crate) fn configuration(&self, mut config: LintConfig) -> Result<LintConfig> {
        if let Some(preset) = self.preset {
            config.preset = preset.into();
        }
        if !self.select.is_empty() {
            config.select.clone_from(&self.select);
        }
        if !self.ignore.is_empty() {
            config.ignore.clone_from(&self.ignore);
            config.rules.retain(|code, _| {
                !self.ignore.iter().any(|selector| {
                    selector == code
                        || code
                            .split_once('/')
                            .is_some_and(|(category, _)| selector == category)
                })
            });
        }
        config.validate()?;
        Ok(config)
    }

    fn engine(&self, config: LintConfig) -> Result<LintEngine> {
        Ok(LintEngine::new(&self.configuration(config)?))
    }

    pub(crate) fn fix_policy(&self) -> Option<FixPolicy> {
        self.fix.then_some(if self.unsafe_fixes {
            FixPolicy::IncludeUnsafe
        } else {
            FixPolicy::SafeOnly
        })
    }
}

pub(crate) struct EngineResolver<'a> {
    args: &'a LintArgs,
    explicit: Option<Arc<LintEngine>>,
    fallback: Option<Arc<LintEngine>>,
    cache: HashMap<PathBuf, Arc<LintEngine>>,
}

impl<'a> EngineResolver<'a> {
    pub(crate) fn new(args: &'a LintArgs) -> Self {
        Self {
            args,
            explicit: None,
            fallback: None,
            cache: HashMap::new(),
        }
    }

    fn initialize(&mut self) -> Result<()> {
        if self.fallback.is_none() {
            let explicit = self
                .args
                .config
                .as_deref()
                .map(|path| {
                    let text = read_config(path)
                        .with_context(|| format!("cannot read {}", path.display()))?;
                    let config = LintConfig::from_toml(&text)
                        .with_context(|| format!("invalid config file {}", path.display()))?;
                    Ok::<_, anyhow::Error>(Arc::new(self.args.engine(config)?))
                })
                .transpose()?;
            let fallback = Arc::new(self.args.engine(LintConfig::default())?);
            self.explicit = explicit;
            self.fallback = Some(fallback);
        }
        Ok(())
    }

    fn fork(&self) -> Self {
        Self {
            args: self.args,
            explicit: self.explicit.clone(),
            fallback: self.fallback.clone(),
            cache: HashMap::new(),
        }
    }

    pub(crate) fn resolve(&mut self, path: &Path) -> Result<Arc<LintEngine>> {
        self.initialize()?;
        if let Some(engine) = &self.explicit {
            return Ok(Arc::clone(engine));
        }
        let path = std::path::absolute(path)?;
        let parent = path
            .parent()
            .context("Java source must have a parent directory")?;
        resolve_engine(
            self.args,
            parent,
            &mut self.cache,
            self.fallback.as_ref().expect("resolver initialized"),
        )
    }
}

#[cfg(test)]
thread_local! {
    static CONFIG_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn read_config(path: &Path) -> io::Result<String> {
    #[cfg(test)]
    CONFIG_READS.with(|count| count.set(count.get() + 1));
    fs::read_to_string(path)
}

struct Worker<'a> {
    args: &'a LintArgs,
    resolver: EngineResolver<'a>,
    session: LintSession,
}

impl<'a> Worker<'a> {
    fn new(resolver: EngineResolver<'a>) -> Self {
        Self {
            args: resolver.args,
            resolver,
            session: LintSession::new(),
        }
    }

    fn check(&mut self, path: &Path) -> Result<(Option<CheckedFile>, usize)> {
        let source = fs::read_to_string(path).context("failed to read Java source")?;
        let (fixed, diagnostics, applied_fixes) = self.analyze(path, &source)?;
        let source = if let Some(fixed) = fixed {
            if fixed != source {
                file_io::replace_source_safely(path, source.as_bytes(), fixed.as_bytes())
                    .context("failed to write fixes")?;
            }
            fixed
        } else {
            source
        };
        Ok((
            (!diagnostics.is_empty()).then(|| CheckedFile {
                original_id: None,
                path: path.to_path_buf(),
                source,
                diagnostics,
            }),
            applied_fixes,
        ))
    }

    fn analyze(
        &mut self,
        path: &Path,
        source: &str,
    ) -> Result<(Option<String>, Vec<Diagnostic>, usize)> {
        u32::try_from(source.len()).context("Java source is larger than 4 GiB")?;
        let engine = self.resolver.resolve(path)?;
        let active = engine.as_ref();
        Ok(if let Some(policy) = self.args.fix_policy() {
            let result = active.fix(&mut self.session, LOCAL_FILE, source, policy);
            (
                Some(result.source),
                result.diagnostics,
                result.applied_fixes,
            )
        } else {
            (None, active.lint(&mut self.session, LOCAL_FILE, source), 0)
        })
    }
}

fn resolve_engine(
    args: &LintArgs,
    dir: &Path,
    cache: &mut HashMap<PathBuf, Arc<LintEngine>>,
    fallback: &Arc<LintEngine>,
) -> Result<Arc<LintEngine>> {
    let mut visited = Vec::new();
    let mut engine = None;
    for ancestor in dir.ancestors() {
        if let Some(cached) = cache.get(ancestor) {
            engine = Some(Arc::clone(cached));
            break;
        }
        visited.push(ancestor);
        let path = ancestor.join("jux.toml");
        match read_config(&path) {
            Ok(text) => {
                let config = parse_ancestor_config(&text)
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                if let Some(config) = config {
                    engine = Some(Arc::new(args.engine(config)?));
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        }
    }
    let engine = engine.unwrap_or_else(|| Arc::clone(fallback));
    for visited in visited {
        cache.insert(visited.to_path_buf(), Arc::clone(&engine));
    }
    Ok(engine)
}

#[cfg(test)]
mod config_cache_tests {
    use super::*;

    fn args(config: Option<PathBuf>) -> LintArgs {
        LintArgs {
            paths: Vec::new(),
            fix: false,
            unsafe_fixes: false,
            format: Format::Json,
            preset: None,
            select: Vec::new(),
            ignore: Vec::new(),
            deny_warnings: false,
            config,
            stdin_filename: None,
            color: Color::Never,
            threads: 1,
            list_rules: false,
        }
    }

    #[test]
    fn config_cache_siblings_override_and_explicit() {
        const RULE: &str = "suspicious/lowercase-long-suffix";
        let temp = tempfile::TempDir::new().expect("temporary directory");
        let root = temp.path();
        let dir = root.join("sub");
        let child = dir.join("child");
        fs::create_dir_all(&child).expect("directories");
        let enabled = format!("[lint]\npreset = 'minimal'\n[lint.rules]\n'{RULE}' = 'error'\n");
        fs::write(root.join("jux.toml"), &enabled).expect("ancestor config");
        fs::write(
            child.join("jux.toml"),
            format!("[lint]\npreset = 'minimal'\n[lint.rules]\n'{RULE}' = 'allow'\n"),
        )
        .expect("child config");
        let lint_args = args(None);
        let source = "class Example { long n = 12l; }\n";
        let mut counts = Vec::new();
        for siblings in [1, 32] {
            CONFIG_READS.with(|count| count.set(0));
            let mut resolver = EngineResolver::new(&lint_args);
            for i in 0..siblings {
                let engine = resolver
                    .resolve(&dir.join(format!("{i}.java")))
                    .expect("resolve");
                let mut session = LintSession::new();
                assert_eq!(engine.lint(&mut session, LOCAL_FILE, source).len(), 1);
                let fixed = engine.fix(&mut session, LOCAL_FILE, source, FixPolicy::SafeOnly);
                assert_eq!(fixed.source, "class Example { long n = 12L; }\n");
            }
            counts.push(CONFIG_READS.with(std::cell::Cell::get));
            let override_engine = resolver
                .resolve(&child.join("C.java"))
                .expect("child resolve");
            assert_eq!(
                override_engine.lint(&mut LintSession::new(), LOCAL_FILE, source),
                []
            );
            assert_eq!(
                CONFIG_READS.with(std::cell::Cell::get),
                counts.last().copied().expect("count") + 1
            );
        }
        assert_eq!(counts, [2, 2]);
        let explicit_path = root.join("explicit.toml");
        fs::write(&explicit_path, enabled).expect("explicit config");
        let explicit_args = args(Some(explicit_path));
        let mut resolver = EngineResolver::new(&explicit_args);
        CONFIG_READS.with(|count| count.set(0));
        for path in [dir.join("A.java"), child.join("C.java")] {
            let engine = resolver.resolve(&path).expect("explicit resolve");
            assert_eq!(
                engine
                    .lint(&mut LintSession::new(), LOCAL_FILE, source)
                    .len(),
                1
            );
        }
        assert_eq!(CONFIG_READS.with(std::cell::Cell::get), 1);
    }
}

pub(crate) fn parse_ancestor_config(text: &str) -> Result<Option<LintConfig>> {
    let mut doc: toml::Table = toml::from_str(text)?;
    let lint = doc
        .remove("lint")
        .or_else(|| doc.get_mut("workspace")?.as_table_mut()?.remove("lint"));
    lint.map(toml::Value::try_into)
        .transpose()
        .map_err(Into::into)
}

fn lint_stdin(args: &LintArgs, worker: &mut Worker<'_>, path: &Path) -> Result<ExitCode> {
    let mut source = String::new();
    io::stdin()
        .read_to_string(&mut source)
        .context("failed to read Java source from stdin")?;
    let (fixed, diagnostics, applied_fixes) = worker.analyze(path, &source)?;
    let file = CheckedFile {
        original_id: None,
        path: path.to_owned(),
        source: fixed.unwrap_or(source),
        diagnostics,
    };
    if args.fix {
        io::stdout().lock().write_all(file.source.as_bytes())?;
    }
    report(
        args,
        vec![file],
        1,
        args.fix,
        ReportKind::Lint,
        applied_fixes,
    )
}

pub(crate) fn run(args: &LintArgs) -> Result<ExitCode> {
    let _span = jux_base::trace::span("cli", "lint");
    if args.list_rules {
        let mut output = io::stdout().lock();
        for rule in jux_lint::rules() {
            writeln!(output, "{}\t{}", rule.code, rule.summary)?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut resolver = EngineResolver::new(args);
    resolver.initialize()?;
    let mut worker = Worker::new(resolver.fork());

    if let Some(path) = &args.stdin_filename {
        return lint_stdin(args, &mut worker, path);
    }

    let default = [PathBuf::from(".")];
    let paths = if args.paths.is_empty() {
        &default[..]
    } else {
        &args.paths
    };
    let (files, dirs) = targets(paths, args.fix)?;
    let seen = (paths.len() > 1).then(|| Mutex::new(HashSet::new()));
    let mut batch = Batch::default();
    for path in files {
        collect_file(&path, &mut worker, seen.as_ref(), &mut batch);
    }
    let batch = Mutex::new(batch);
    if let Some((first, rest)) = dirs.split_first() {
        let mut walker = WalkBuilder::new(first);
        for dir in rest {
            walker.add(dir);
        }
        walker
            .require_git(false)
            .add_custom_ignore_filename(".juxignore");
        if args.threads > 0 {
            walker.threads(args.threads);
        }
        walker.build_parallel().run(|| {
            let mut worker = Worker::new(resolver.fork());
            let batch = &batch;
            let seen = seen.as_ref();
            Box::new(move |entry| {
                let mut result = Batch::default();
                match entry {
                    Ok(entry)
                        if entry.file_type().is_some_and(|ty| ty.is_file())
                            && is_java(entry.path()) =>
                    {
                        collect_file(entry.path(), &mut worker, seen, &mut result);
                    }
                    Ok(_) => (),
                    Err(error) => result.errors.push(error.to_string()),
                }
                if result.checked_count > 0 || result.applied_fixes > 0 || !result.errors.is_empty()
                {
                    let mut batch = batch.lock().expect("lint batch lock poisoned");
                    batch.checked_count += result.checked_count;
                    batch.applied_fixes += result.applied_fixes;
                    batch.checked.append(&mut result.checked);
                    batch.errors.append(&mut result.errors);
                }
                WalkState::Continue
            })
        });
    }
    let Batch {
        checked,
        checked_count,
        applied_fixes,
        mut errors,
    } = batch.into_inner().expect("lint batch lock poisoned");
    let code = report(
        args,
        checked,
        checked_count,
        false,
        ReportKind::Lint,
        applied_fixes,
    )?;
    if !errors.is_empty() {
        errors.sort_unstable();
        bail!("{}", errors.join("\n"));
    }
    Ok(code)
}

pub(crate) fn targets(paths: &[PathBuf], fix: bool) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for path in paths {
        let link = fs::symlink_metadata(path)
            .with_context(|| format!("cannot inspect {}", path.display()))?;
        let metadata = if link.is_symlink() {
            if fix {
                bail!("refusing to write via symbolic link: {}", path.display());
            }
            fs::metadata(path)
                .with_context(|| format!("cannot read symbolic link target {}", path.display()))?
        } else {
            link
        };
        if metadata.is_dir() {
            dirs.push(path.clone());
        } else if metadata.is_file() && is_java(path) {
            files.push(path.clone());
        } else {
            bail!(
                "expected a Java source file or directory: {}",
                path.display()
            );
        }
    }
    Ok((files, dirs))
}

fn collect_file(
    path: &Path,
    worker: &mut Worker<'_>,
    seen: Option<&Mutex<HashSet<PathBuf>>>,
    batch: &mut Batch,
) {
    let result = (|| {
        if let Some(seen) = seen {
            let identity = path.canonicalize()?;
            if !seen
                .lock()
                .expect("lint path lock poisoned")
                .insert(identity)
            {
                return Ok(None);
            }
        }
        worker.check(path).map(Some)
    })();
    match result {
        Ok(Some((checked, applied_fixes))) => {
            batch.checked_count += 1;
            batch.applied_fixes += applied_fixes;
            if let Some(checked) = checked {
                batch.checked.push(checked);
            }
        }
        Ok(None) => (),
        Err(error) => batch.errors.push(format!("{}: {error:#}", path.display())),
    }
}

#[derive(Default)]
struct Sources(Vec<(String, String, LineIndex)>);

impl SourceLookup for Sources {
    fn source(&self, file: FileId) -> Option<SourceFileView<'_>> {
        self.0
            .get(file.as_usize())
            .map(|(path, text, index)| SourceFileView::new(path, text, index))
    }
}

pub(crate) fn report(
    args: &LintArgs,
    mut checked: Vec<CheckedFile>,
    checked_count: usize,
    stderr: bool,
    kind: ReportKind,
    applied_fixes: usize,
) -> Result<ExitCode> {
    checked.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let cwd = matches!(args.format, Format::Tty)
        .then(std::env::current_dir)
        .transpose()
        .context("failed to resolve the current directory")?;
    let mut diagnostics = Vec::new();
    let mut sources = Sources::default();
    let mut ids = HashMap::new();
    for (index, file) in checked.iter().enumerate() {
        if let Some(original) = file.original_id {
            ids.insert(original, FileId::new(u32::try_from(index)?));
        }
    }
    for file in checked {
        let id = FileId::new(u32::try_from(sources.0.len())?);
        let index = LineIndex::try_new(&file.source)?;
        let path = match &cwd {
            Some(cwd) => file_io::display_path(&file.path, cwd),
            None => file.path.to_string_lossy().into_owned(),
        };
        sources.0.push((path, file.source, index));
        let remap = |original| {
            if file.original_id.is_none() {
                id
            } else {
                ids.get(&original).copied().unwrap_or(FileId::new(u32::MAX))
            }
        };
        for mut diagnostic in file.diagnostics {
            diagnostic.primary_span.file_id = remap(diagnostic.primary_span.file_id);
            for related in &mut diagnostic.related {
                related.span.file_id = remap(related.span.file_id);
            }
            for fix in &mut diagnostic.fixes {
                for edit in &mut fix.edits {
                    edit.file_id = remap(edit.file_id);
                }
            }
            diagnostics.push(diagnostic);
        }
    }

    let color = match args.color {
        Color::Never => false,
        Color::Always => true,
        Color::Auto if stderr => io::stderr().is_terminal(),
        Color::Auto => io::stdout().is_terminal(),
    };
    if stderr {
        render(
            args.format.into(),
            &diagnostics,
            &sources,
            checked_count,
            color,
            kind,
            &mut io::stderr().lock(),
        )?;
    } else {
        render(
            args.format.into(),
            &diagnostics,
            &sources,
            checked_count,
            color,
            kind,
            &mut io::stdout().lock(),
        )?;
    }
    if matches!(args.format, Format::Tty) && args.fix {
        writeln!(
            io::stderr().lock(),
            "Applied {applied_fixes} fixes; {} diagnostics remaining",
            diagnostics.len()
        )?;
    }
    Ok(ExitCode::from(u8::from(diagnostics.iter().any(|d| {
        d.severity == Severity::Error || (args.deny_warnings && d.severity == Severity::Warning)
    }))))
}

fn render(
    format: OutputFormat,
    diagnostics: &[Diagnostic],
    sources: &Sources,
    checked_count: usize,
    color: bool,
    kind: ReportKind,
    out: &mut impl Write,
) -> io::Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let text = match format {
        OutputFormat::Tty => {
            let options = if color {
                RenderOptions::ansi()
            } else {
                RenderOptions::plain()
            };
            for diagnostic in diagnostics {
                writeln!(out, "{}", render_diagnostic(diagnostic, sources, options))?;
            }
            return Ok(());
        }
        OutputFormat::Json => render_diagnostics_json(diagnostics, sources, version, checked_count),
        OutputFormat::Sarif => {
            let rules: Vec<_> = jux_lint::rules()
                .iter()
                .filter(|rule| kind == ReportKind::Check || rule.tier == RuleTier::Syntax)
                .map(|rule| RuleDescriptor {
                    code: rule.code,
                    summary: rule.summary,
                })
                .collect();
            render_diagnostics_sarif(diagnostics, sources, &rules, version)
        }
        OutputFormat::CheckstyleXml => render_diagnostics_checkstyle_xml(diagnostics, sources),
    };
    writeln!(out, "{}", text.trim_end())
}
