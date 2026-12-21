use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, IsTerminal as _, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use crate::file_io::display_path;
use anyhow::{Context as _, Result};
use clap::{Args, ValueEnum};
use jux_base::ReleaseTarget;
use jux_classfile::{cache::PhysicalArchiveCache, classfile::AccessTarget};
use jux_project::{
    discover,
    explain::{
        Candidate, ExplainOptions, Explanation, InvisibilityReason, Origin, SearchRole,
        explain_symbol,
    },
    model::{DependencyScope, SearchPathEntry, UNOWNED_CLASS_DIRECTORY_MODULE_ID},
    sync,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    Tty,
    Json,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Color {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Args)]
pub(crate) struct ExplainArgs {
    /// Fully qualified class name, optionally followed by #member.
    query: String,
    /// File or directory from which to discover the project.
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Read this project model instead of discovering one.
    #[arg(long, conflicts_with = "sync")]
    project: Option<PathBuf>,
    /// Compilation module ID.
    #[arg(long, value_name = "ID")]
    module: Option<String>,
    /// Resolve against this Java API release.
    #[arg(long, conflicts_with_all = ["source", "target"])]
    release: Option<ReleaseTarget>,
    /// Override the source level without changing the host platform APIs.
    #[arg(long, requires = "target")]
    source: Option<ReleaseTarget>,
    /// Override the bytecode target and MR-JAR layer.
    #[arg(long, requires = "source")]
    target: Option<ReleaseTarget>,
    /// Add named system modules, separated by commas.
    #[arg(long, value_delimiter = ',')]
    add_modules: Vec<String>,
    /// Select an installed JDK or point at a JDK home.
    #[arg(long, value_name = "SPEC_OR_PATH")]
    jdk: Option<String>,
    /// Use a standalone classpath in the host path-list syntax (`:` or `;`).
    #[arg(long, value_name = "ENTRIES", conflicts_with_all = ["project", "module", "sync"])]
    classpath: Option<OsString>,
    /// Run the project build tool to export its compilation view.
    #[arg(long)]
    sync: bool,
    /// Select human-readable or structured output.
    #[arg(long, value_enum, default_value = "tty")]
    format: Format,
    /// Color policy for human-readable output.
    #[arg(long, value_enum, default_value = "auto")]
    color: Color,
}

pub(crate) fn run(args: &ExplainArgs) -> Result<ExitCode> {
    let mut model = if args.sync {
        sync::sync(&args.path, args.jdk.as_deref())?
    } else if args.classpath.is_some() {
        discover::detached(&args.path, args.jdk.as_deref())?
    } else {
        discover::discover(&args.path, args.project.as_deref(), args.jdk.as_deref())?
    };
    if let Some(classpath) = &args.classpath {
        let cwd = env::current_dir()?;
        let module = &mut model.modules[0];
        module.ordered_classpath = env::split_paths(classpath)
            .map(|entry| path_entry(&cwd, &entry))
            .collect::<Result<_>>()?;
    }
    let options = ExplainOptions {
        module: args.module.as_deref(),
        location: Some(&args.path),
        release: args.release,
        source_target: args.source.zip(args.target),
        add_modules: &args.add_modules,
    };
    let cache = PhysicalArchiveCache::new();
    let explanation = explain_symbol(&model, &args.query, &options, &cache)?;
    let stdout = io::stdout();
    let color = match args.color {
        Color::Auto => stdout.is_terminal() && env::var_os("NO_COLOR").is_none(),
        Color::Always => true,
        Color::Never => false,
    };
    let mut output = stdout.lock();
    let visible = explanation.invisibility.is_none();
    match args.format {
        Format::Tty => render(&mut output, explanation, color, &env::current_dir()?)?,
        Format::Json => {
            serde_json::to_writer_pretty(&mut output, &explanation)?;
            output.write_all(b"\n")?;
        }
    }
    Ok(if visible {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn path_entry(cwd: &Path, entry: &Path) -> Result<SearchPathEntry> {
    let path = cwd.join(entry);
    if path.is_dir() {
        return Ok(SearchPathEntry::ModuleOutput {
            module_id: UNOWNED_CLASS_DIRECTORY_MODULE_ID.into(),
            classes_dir: path,
            scope: DependencyScope::Compile,
        });
    }
    let logical_filename = path
        .file_name()
        .with_context(|| format!("invalid classpath entry {}", path.display()))?
        .to_string_lossy()
        .into_owned();
    Ok(SearchPathEntry::ExternalJar {
        jar: path,
        logical_filename,
        sha256: None,
        sources_jar: None,
        scope: DependencyScope::Compile,
        coordinates: None,
    })
}

fn origin_path(path: &Path, cwd: &Path) -> PathBuf {
    // Explicit classpaths may use a symlinked spelling of the cwd (e.g. /var on macOS).
    if path.is_absolute()
        && !path.starts_with(cwd)
        && let Ok(resolved) = dunce::canonicalize(path)
        && resolved.starts_with(cwd)
    {
        return display_path(&resolved, cwd).into();
    }
    display_path(path, cwd).into()
}

fn render(
    out: &mut impl Write,
    mut result: Explanation<'_>,
    color: bool,
    cwd: &Path,
) -> io::Result<()> {
    for candidate in result.winner.iter_mut().chain(&mut result.shadowed) {
        let path = match &mut candidate.origin {
            Origin::Platform { archive, .. } | Origin::ExternalJar { archive, .. } => archive,
            Origin::ModuleOutput { directory, .. } => directory,
        };
        *path = origin_path(path, cwd);
    }
    if let Some(
        InvisibilityReason::MrJarVersionAboveRelease { archive, .. }
        | InvisibilityReason::MrJarManifestDisabled { archive },
    ) = &mut result.invisibility
    {
        *archive = origin_path(archive, cwd);
    }
    writeln!(
        out,
        "{} — module {}, target Java {}",
        result.query, result.module, result.target_release
    )?;
    if let Some(mode) = result.platform_mode {
        writeln!(out, "Platform: {mode}")?;
    } else {
        writeln!(out, "Platform: no JDK selected")?;
    }
    if let Some(winner) = &result.winner {
        let heading = if result.invisibility.is_none() {
            "Found"
        } else {
            "Class"
        };
        label(out, heading, "32", color)?;
        writeln!(out, ": {}", winner.origin)?;
        if unverified_module_candidate(winner) {
            writeln!(
                out,
                "  Physical candidate only; module visibility is not verified"
            )?;
        }
        write_candidate(out, winner)?;
    }
    if let Some(reason) = &result.invisibility {
        label(out, "Not visible", "31", color)?;
        writeln!(out, ": {reason}")?;
    }
    if !result.shadowed.is_empty() {
        label(out, "Shadowed", "33", color)?;
        writeln!(out, ":")?;
        for candidate in &result.shadowed {
            write!(out, "  {}", candidate.origin)?;
            if unverified_module_candidate(candidate) {
                write!(
                    out,
                    " — physical candidate only; module visibility is not verified"
                )?;
            }
            writeln!(out)?;
        }
    }
    if !result.completeness.gaps.is_empty() {
        label(out, "Partial project model", "33", color)?;
        writeln!(out, ":")?;
        for gap in &result.completeness.gaps {
            write!(out, "  - {}", gap.detail)?;
            if let Some(source) = &gap.source {
                write!(out, " ({})", display_path(source, cwd))?;
            }
            writeln!(out)?;
        }
    }
    Ok(())
}

fn unverified_module_candidate(candidate: &Candidate) -> bool {
    matches!(
        candidate.origin,
        Origin::ExternalJar {
            role: SearchRole::Modulepath | SearchRole::UpgradeModulepath,
            ..
        } | Origin::ModuleOutput {
            role: SearchRole::Modulepath | SearchRole::UpgradeModulepath,
            ..
        }
    )
}

fn label(out: &mut impl Write, text: &str, ansi: &str, color: bool) -> io::Result<()> {
    if color {
        write!(out, "\x1b[1;{ansi}m{text}\x1b[0m")
    } else {
        write!(out, "{text}")
    }
}

fn write_flags(out: &mut impl Write, target: AccessTarget, flags: u16) -> io::Result<()> {
    let modifiers = target.modifiers(flags);
    if modifiers.is_empty() {
        write!(out, "flags {flags:#06x}")
    } else {
        write!(out, "{modifiers} (flags {flags:#06x})")
    }
}

fn write_candidate(out: &mut impl Write, winner: &Candidate) -> io::Result<()> {
    let is_ct_sym_stub = matches!(
        &winner.origin,
        Origin::Platform { archive, .. }
            if archive.file_name().is_some_and(|name| name == OsStr::new("ct.sym"))
    );
    let classfile = if is_ct_sym_stub {
        "host JDK ct.sym stub classfile"
    } else {
        "classfile"
    };
    write!(
        out,
        "  {} — {classfile} {}.{}, ",
        winner.name, winner.major, winner.minor
    )?;
    write_flags(out, AccessTarget::Class, winner.access_flags)?;
    writeln!(out)?;
    if let Some(signature) = &winner.signature {
        writeln!(out, "  Signature: {signature}")?;
    }
    for member in &winner.members {
        write!(out, "  #{} {} — ", member.name, member.descriptor)?;
        let target = if member.descriptor.starts_with('(') {
            AccessTarget::Method
        } else {
            AccessTarget::Field
        };
        write_flags(out, target, member.access_flags)?;
        if let Some(signature) = &member.signature {
            write!(out, ", signature {signature}")?;
        }
        if let Some(value) = &member.constant_value {
            write!(out, ", constant {value:?}")?;
        }
        writeln!(out)?;
    }
    Ok(())
}
