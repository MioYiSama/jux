//! Execute a Maven application without using or modifying the current workspace.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Parser};
use jux_cache::JuxDirs;
use jux_classfile::zip_index::JarArchive;
use jux_jdk::JdkManager;
use jux_maven::{Repository, RepositoryClient};
use jux_resolver::{ResolutionProfile, ResolvedEntry};

use crate::{build_cmd, run_cmd};

#[derive(Debug, Args)]
pub(crate) struct XArgs {
    /// JDK selection or path.
    #[arg(long)]
    jdk: Option<String>,
    /// Override the JAR's Main-Class.
    #[arg(long)]
    main: Option<String>,
    /// Dependency resolution mode: pubgrub or maven-compat.
    #[arg(long, default_value = "pubgrub")]
    resolver: ResolutionProfile,
    /// Use cached dependencies only.
    #[arg(long)]
    offline: bool,
    /// Use this Maven repository instead of Central, as ID=URL (repeatable).
    #[arg(long, value_name = "ID=URL", value_parser = repository)]
    repository: Vec<Repository>,
    /// Maven coordinate: `group:artifact[:version]`.
    coordinate: String,
    /// Arguments passed to the application.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<OsString>,
}

#[derive(Parser)]
#[command(name = "juxx", version, about = "Run a Maven application")]
struct Alias {
    #[command(flatten)]
    args: XArgs,
}

fn repository(value: &str) -> Result<Repository, String> {
    let (id, url) = value
        .split_once('=')
        .filter(|(id, url)| !id.is_empty() && !url.is_empty())
        .ok_or_else(|| "expected ID=URL".to_owned())?;
    Ok(Repository {
        id: id.into(),
        url: url.into(),
        releases: true,
        snapshots: true,
    })
}

pub(crate) fn argv0(args: impl Iterator<Item = OsString>) -> ExitCode {
    let alias = Alias::parse_from(std::iter::once(OsString::from("juxx")).chain(args));
    crate::finish(run(&alias.args))
}

pub(crate) fn run(args: &XArgs) -> Result<ExitCode> {
    let dirs = JuxDirs::discover()?;
    let repos = if args.repository.is_empty() {
        vec![Repository {
            id: "central".into(),
            url: "https://repo.maven.apache.org/maven2".into(),
            releases: true,
            snapshots: false,
        }]
    } else {
        args.repository.clone()
    };
    let client = RepositoryClient::new(repos, dirs.cache_dir().to_path_buf())?;
    let client = if args.offline {
        client.offline()
    } else {
        client
    };
    let paths: Vec<PathBuf> =
        jux_resolver::resolve_execution(&client, args.resolver, &args.coordinate)?
            .into_iter()
            .filter_map(|entry| match entry {
                ResolvedEntry::ExternalJar { path, .. } => Some(path),
                ResolvedEntry::ModuleOutput { .. } => None,
            })
            .collect();
    let main = if let Some(main) = &args.main {
        main.clone()
    } else {
        JarArchive::open(paths.first().context("no executable JAR was resolved")?)?
            .manifest()
            .main_class
            .clone()
            .context("the root JAR has no Main-Class; specify --main")?
    };
    run_cmd::valid_main(&main)?;
    let isolation = tempfile::tempdir()?;
    let explicit = args
        .jdk
        .as_ref()
        .map(|spec| {
            if spec.contains(['/', '\\']) {
                std::path::absolute(spec).map(|path| path.to_string_lossy().into_owned())
            } else {
                Ok(spec.clone())
            }
        })
        .transpose()?;
    let jdk = build_cmd::execution_jdk(
        &JdkManager::discover()?,
        isolation.path(),
        explicit.as_deref(),
        args.offline,
    )?;
    run_cmd::launch_java(
        &jdk,
        &["-classpath".into(), run_cmd::paths_arg(&paths)?, main],
        &args.args,
    )
}
