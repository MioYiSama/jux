//! Launch native projects and Java files with inline dependency metadata.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use jux_base::{DigestHasher, SpecChannel};
use jux_build::{BuildPlan, CachePolicy, ModulePlan};
use jux_cache::{CasStore, FileLockGuard, JuxDirs};
use jux_classfile::classfile::decode_class;
use jux_jdk::{InstalledJdk, JdkManager};
use jux_manifest::{Dependency, LoadedWorkspace, Manifest, Package, ScriptHeader};
use jux_maven::ArtifactCoord;

use crate::build_cmd::{self, ExecutionOptions};
use crate::pkg_cmd;

#[derive(Debug, Args)]
pub(crate) struct RunArgs {
    #[command(flatten)]
    options: ExecutionOptions,
    /// Override the main class.
    #[arg(long)]
    main: Option<String>,
    /// Java source path followed by script arguments, or `--` followed by project arguments.
    #[arg(
        value_name = "SOURCE/ARG",
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    command: Vec<OsString>,
}

/// Classifies whether raw supercommand arguments put `--` before the first positional.
///
/// Clap consumes the delimiter before `run()` sees the parsed arguments, so the
/// script-vs-project decision must inspect the original argv. Only the `run`
/// subcommand syntax is recognized here; option values are skipped.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Invocation {
    separator_before_positionals: bool,
}

impl Invocation {
    pub(crate) fn from_raw_args(raw_args: &[OsString]) -> Self {
        let run_args = raw_args
            .get(1)
            .filter(|arg| arg.as_os_str() == "run")
            .and_then(|_| raw_args.get(2..))
            .unwrap_or(&[]);
        Self {
            separator_before_positionals: separator_before_positionals(run_args),
        }
    }
}

fn separator_before_positionals(args: &[OsString]) -> bool {
    let mut skip_value = false;
    for arg in args {
        if skip_value {
            skip_value = false;
            continue;
        }
        let Some(text) = arg.to_str() else {
            return false;
        };
        if text == "--" {
            return true;
        }
        match text {
            "--package" | "-p" | "--jdk" | "--main" => skip_value = true,
            "--locked" | "--offline" | "--no-daemon" | "-h" | "--help" | "-V" | "--version" => {}
            _ if text.starts_with("--package=")
                || text.starts_with("--jdk=")
                || text.starts_with("--main=")
                || (text.starts_with("-p") && text.len() > 2) => {}
            _ => return false,
        }
    }
    false
}

pub(crate) fn run(args: &RunArgs, invocation: Invocation) -> Result<ExitCode> {
    if let Some((first, argv)) = args.command.split_first()
        && !invocation.separator_before_positionals
        && Path::new(first)
            .extension()
            .is_some_and(|ext| ext == "java")
    {
        ensure!(
            args.options.package.is_none() && !args.options.lock.locked,
            "--package and --locked apply only to project execution"
        );
        return run_script(Path::new(first), argv, args);
    }
    let cwd = env::current_dir()?;
    let workspace = pkg_cmd::workspace()?;
    let module = match args.options.package.as_deref() {
        Some(package) => pkg_cmd::select_module(&workspace, package)?,
        None => pkg_cmd::current_module(&workspace, &cwd)?,
    };
    let mut options = args.options.clone();
    options.package = Some(module.id.clone());
    let main = args
        .main
        .as_ref()
        .or_else(|| module.manifest.package.as_ref()?.main.as_ref())
        .cloned()
        .context("specify [package].main or --main")?;
    valid_main(&main)?;
    let preview = module
        .manifest
        .toolchain
        .as_ref()
        .is_some_and(|toolchain| toolchain.preview);
    let id = module.id.clone();
    let build = build_cmd::execute(workspace, &options, build_cmd::Target::Run)?;
    let output = build.output(&id)?;
    let module_info = output.join("module-info.class");
    let modular = module_info.is_file();
    let mut paths = vec![output.to_path_buf()];
    paths.extend(build_cmd::runtime_paths(
        build.runtime(&id)?,
        &build,
        modular,
    )?);
    let mut java_args = Vec::new();
    if preview {
        java_args.push("--enable-preview".into());
    }
    if modular {
        let bytes = fs::read(module_info)?;
        let channel = spec_channel(preview, &build.jdk)?;
        let module = decode_class(&bytes, &channel)?
            .attributes
            .module
            .context("missing Module descriptor")?;
        java_args.extend([
            "--module-path".into(),
            paths_arg(&paths)?,
            "--module".into(),
            format!("{}/{main}", module.name),
        ]);
    } else {
        java_args.extend(["-classpath".into(), paths_arg(&paths)?, main]);
    }
    launch_java(&build.jdk, &java_args, &args.command)
}

pub(crate) fn parse_script_header(source: &str, path: &Path) -> Result<Option<ScriptHeader>> {
    ScriptHeader::parse(source)
        .map_err(|error| anyhow::anyhow!("invalid header in {}: {}", path.display(), error.message))
}

fn run_script(path: &Path, program_args: &[OsString], args: &RunArgs) -> Result<ExitCode> {
    let path = path
        .canonicalize()
        .with_context(|| format!("cannot open script {}", path.display()))?;
    let text = fs::read_to_string(&path)?;
    let header = parse_script_header(&text, &path)?.unwrap_or_default();
    let manager = JdkManager::discover()?;
    let cwd = path.parent().context("script path has no parent")?;
    let requested = header
        .java
        .as_ref()
        .map(|version| match header.vendor.as_deref() {
            Some(vendor) if vendor != "any" && !version.starts_with(vendor) => {
                format!("{vendor}-{version}")
            }
            _ => version.clone(),
        });
    let jdk = build_cmd::execution_jdk(
        &manager,
        cwd,
        args.options.jdk.as_deref().or(requested.as_deref()),
        args.options.lock.offline,
    )?;

    let host = if args.options.no_daemon {
        None
    } else {
        manager.resolve_daemon_host_jdk(cwd, &jdk)?
    };
    let dirs = JuxDirs::discover()?;
    let mut identity = DigestHasher::new_domain("jux.script.v1");
    identity
        .update_bytes(path.as_os_str().as_encoded_bytes())
        .update_str(&text)
        .update_bytes(jdk.home.as_os_str().as_encoded_bytes())
        .update_str(&jdk.version);
    let key = identity.finalize().to_hex();
    let root = dirs.build_cache_dir().join("scripts").join(&key);
    let _guard = FileLockGuard::acquire(root.with_extension("lock"))?;
    fs::create_dir_all(&root)?;
    let graph = script_dependencies(&root, &dirs, &args.options.lock, &header)?;
    let options = script_options(&header, &jdk, host.as_ref())?;
    let plan = BuildPlan {
        modules: vec![ModulePlan {
            id: "script".into(),
            root,
            sources: vec![path.clone()],
            resources: Vec::new(),
            classpath: graph
                .compile
                .into_iter()
                .map(build_cmd::path_entry)
                .collect(),
            modulepath: Vec::new(),
            processor_path: Vec::new(),
            options,
            cache_policy: CachePolicy::CacheablePure,
            declared_inputs: Vec::new(),
            test: false,
        }],
    };
    let build = jux_build::build(&plan, &jdk, host.as_ref(), &dirs)?;
    let classes = build
        .outputs
        .get("script")
        .context("script compilation produced no output")?;
    let main = match &args.main {
        Some(main) => main.clone(),
        None => script_main(classes, &path, &spec_channel(header.preview, &jdk)?)?,
    };
    valid_main(&main)?;
    let mut paths = vec![classes.clone()];
    let runtime: Vec<_> = graph
        .runtime
        .into_iter()
        .map(build_cmd::path_entry)
        .collect();
    paths.extend(jux_build::runtime_paths(
        &runtime,
        &build.outputs,
        &dirs,
        false,
    )?);
    let mut java_args = header.args;
    if header.preview {
        java_args.push("--enable-preview".into());
    }
    java_args.extend(["-classpath".into(), paths_arg(&paths)?, main]);
    launch_java(&jdk, &java_args, program_args)
}

fn script_options(
    header: &ScriptHeader,
    jdk: &InstalledJdk,
    host: Option<&InstalledJdk>,
) -> Result<Vec<String>> {
    let feature = jdk.feature_release()?;
    let release = header
        .release
        .as_deref()
        .map(str::parse)
        .transpose()?
        .unwrap_or(feature);
    ensure!(
        release <= feature,
        "source release {} exceeds selected JDK {}",
        release.feature(),
        feature.feature()
    );
    ensure!(
        !header.preview || release == feature,
        "preview requires the selected JDK's own release"
    );
    let mut options = vec!["-encoding".into(), "UTF-8".into()];
    if feature.feature() >= 9 || host.is_some() {
        options.extend(["--release".into(), release.feature().to_string()]);
    }
    if header.preview {
        options.push("--enable-preview".into());
    }
    Ok(options)
}

pub(crate) fn script_dependencies(
    root: &Path,
    dirs: &JuxDirs,
    options: &pkg_cmd::LockOptions,
    header: &ScriptHeader,
) -> Result<jux_resolver::ResolvedGraph> {
    if header.dependencies.is_empty() && header.boms.is_empty() {
        return Ok(jux_resolver::ResolvedGraph::default());
    }
    let mut manifest = Manifest {
        package: Some(Package {
            name: Some("script".into()),
            ..Package::default()
        }),
        repositories: header.repositories.clone(),
        ..Manifest::default()
    };
    for (coords, table) in [
        (&header.dependencies, &mut manifest.dependencies),
        (&header.boms, &mut manifest.boms),
    ] {
        for coord in coords {
            let ArtifactCoord {
                group,
                artifact,
                version,
            } = coord.parse()?;
            ensure!(
                table
                    .insert(
                        format!("{group}:{artifact}"),
                        Dependency {
                            version: Some(version),
                            ..Dependency::default()
                        }
                    )
                    .is_none(),
                "duplicate script coordinate {coord}"
            );
        }
    }
    let workspace = LoadedWorkspace::from_manifest(root, manifest)?;
    let lock = pkg_cmd::sync_lock(&workspace, dirs, options)?;
    Ok(jux_resolver::restore_locked_module(
        &lock,
        "script",
        &CasStore::new(dirs.cas_dir()),
    )?)
}

fn script_main(classes: &Path, source: &Path, channel: &SpecChannel) -> Result<String> {
    let mut candidates = Vec::new();
    find_main(classes, channel, &mut candidates)?;
    let stem = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    candidates.sort_unstable();
    candidates
        .iter()
        .find(|name| name.rsplit('.').next() == Some(stem))
        .or(match candidates.as_slice() {
            [sole] => Some(sole),
            _ => None,
        })
        .cloned()
        .context("script has no unambiguous main class; use --main")
}

fn find_main(path: &Path, channel: &SpecChannel, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            find_main(&entry.path(), channel, out)?;
        } else if entry.path().extension().is_some_and(|ext| ext == "class") {
            let bytes = fs::read(entry.path())?;
            let class = decode_class(&bytes, channel)?;
            if class.methods.iter().any(|method| {
                method.name == "main"
                    && matches!(method.descriptor.as_ref(), "([Ljava/lang/String;)V" | "()V")
                    && method.access_flags & 2 == 0
            }) {
                out.push(class.name.replace('/', "."));
            }
        }
    }
    Ok(())
}

fn spec_channel(preview: bool, jdk: &InstalledJdk) -> Result<SpecChannel> {
    if preview {
        Ok(SpecChannel::experimental("preview", &jdk.id)?)
    } else {
        Ok(SpecChannel::Stable)
    }
}

pub(crate) fn valid_main(main: &str) -> Result<()> {
    if main.split('.').any(|part| {
        let mut chars = part.chars();
        !chars
            .next()
            .is_some_and(|c| c.is_alphabetic() || matches!(c, '_' | '$'))
            || chars.any(|c| !c.is_alphanumeric() && !matches!(c, '_' | '$'))
    }) {
        bail!("invalid main class {main:?}");
    }
    Ok(())
}

pub(crate) fn paths_arg(paths: &[PathBuf]) -> Result<String> {
    env::join_paths(paths.iter().map(|path| dunce::simplified(path)))?
        .into_string()
        .map_err(|_| anyhow::anyhow!("Java search path is not valid UTF-8"))
}

pub(crate) fn launch_java(
    jdk: &InstalledJdk,
    args: &[String],
    program_args: &[OsString],
) -> Result<ExitCode> {
    let mut command = Command::new(build_cmd::java_tool(jdk, "java"));
    command.env("JAVA_HOME", &jdk.home);
    let temp = if jdk.feature_release()?.feature() >= 9 {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("java.args");
        jux_cache::write_argfile(&path, args)?;
        let mut argument = OsString::from("@");
        argument.push(path);
        command.arg(argument);
        Some(temp)
    } else {
        command.args(args);
        None
    };
    let status = command
        .args(program_args)
        .status()
        .context("cannot launch Java")?;
    drop(temp);
    Ok(ExitCode::from(
        status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1),
    ))
}
