//! Language-server command and synchronous project adapter.

use std::collections::HashSet;
use std::fs;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Result;
use clap::Args;
use ignore::WalkBuilder;
use jux_lsp::{Module, ServerConfig, TransportMode, WorkspaceLayout, WorkspaceLoader};
use jux_project::model::ProjectModel;
use jux_project::workspace_layout::{self, ModuleOwners};

#[derive(Debug, Args)]
pub(crate) struct LspArgs {
    /// Use standard input and output (the default).
    #[arg(long, conflicts_with_all = ["listen", "connect"])]
    stdio: bool,
    /// Listen for an editor on this TCP address.
    #[arg(long, conflicts_with = "connect")]
    listen: Option<SocketAddr>,
    /// Connect to an editor on this TCP address.
    #[arg(long)]
    connect: Option<SocketAddr>,
    /// Use an explicit JSON project model.
    #[arg(long)]
    project: Option<PathBuf>,
    /// Select a JDK installation or home.
    #[arg(long)]
    jdk: Option<String>,
    /// Synchronize the build tool during initialization.
    #[arg(long)]
    auto_sync: bool,
}

struct CliWorkspaceLoader {
    project: Option<PathBuf>,
    jdk: Option<String>,
}

impl CliWorkspaceLoader {
    fn layout(model: &ProjectModel) -> Result<WorkspaceLayout, String> {
        let owners = ModuleOwners::new(model).map_err(|error| error.to_string())?;
        let layouts: Vec<_> = model
            .modules
            .iter()
            .map(|module| {
                let view = workspace_layout::compilation_view(model, module)?;
                workspace_layout::module_layout(
                    model,
                    module,
                    view,
                    workspace_layout::ClasspathMode::FromModel,
                )
            })
            .collect::<Result<_, _>>()
            .map_err(|error| error.to_string())?;
        let mut modules = Vec::new();
        for (index, layout) in layouts.iter().enumerate() {
            for is_test in [false, true] {
                let view = if is_test {
                    layout.test.as_ref()
                } else {
                    Some(&layout.main)
                };
                let Some(view) = view else { continue };
                let roots: Vec<_> = layout
                    .roots
                    .iter()
                    .filter(|(_, test)| *test == is_test)
                    .map(|(root, _)| root.clone())
                    .collect();
                let mut files = Vec::new();
                let mut seen = HashSet::new();
                for root in &roots {
                    if !root.exists() {
                        continue;
                    }
                    let mut walk = WalkBuilder::new(root);
                    walk.require_git(false)
                        .add_custom_ignore_filename(".juxignore");
                    for entry in walk.build() {
                        let entry = entry.map_err(|error| error.to_string())?;
                        if !entry.file_type().is_some_and(|kind| kind.is_file())
                            || entry.path().extension().is_none_or(|ext| ext != "java")
                        {
                            continue;
                        }
                        let path = workspace_layout::normalize_path(entry.path())
                            .map_err(|error| error.to_string())?;
                        let owner = owners
                            .owner(model, &path, None)
                            .map_err(|error| error.to_string())?;
                        let test = layout
                            .roots
                            .iter()
                            .filter(|(root, _)| path.starts_with(root))
                            .max_by_key(|(root, _)| root.components().count())
                            .is_some_and(|(_, test)| *test);
                        if owner == index && test == is_test && seen.insert(path.clone()) {
                            files.push(path);
                        }
                    }
                }
                files.sort();
                modules.push(Module {
                    view: view.clone(),
                    roots,
                    files,
                });
            }
        }
        let mut gaps: Vec<_> = model
            .completeness
            .gaps
            .iter()
            .map(|gap| gap.detail.clone())
            .collect();
        if model.build_system == jux_project::model::BuildSystemKind::Detached && gaps.is_empty() {
            gaps.push("external dependencies may be unavailable in the detached project".into());
        }
        for (index, layout) in layouts.iter().enumerate() {
            if layout.test.is_some()
                && model.modules[index]
                    .test_compilation
                    .as_ref()
                    .and_then(|test| test.ordered_classpath.as_ref())
                    .is_none()
            {
                gaps.push(format!(
                    "test graph unavailable for {}; run jux sync",
                    model.modules[index].id
                ));
            }
        }
        Ok(WorkspaceLayout {
            modules,
            archives: workspace_layout::source_archives(model),
            gaps,
        })
    }
}

impl WorkspaceLoader for CliWorkspaceLoader {
    fn discover(&self, root: &Path) -> Result<WorkspaceLayout, String> {
        let model =
            jux_project::discover::discover(root, self.project.as_deref(), self.jdk.as_deref())
                .map_err(|error| error.to_string())?;
        Self::layout(&model)
    }

    fn sync(&self, root: &Path) -> Result<WorkspaceLayout, String> {
        let root = if let Some(project) = &self.project {
            ProjectModel::read(project)
                .map_err(|error| error.to_string())?
                .workspace_root
        } else {
            root.to_path_buf()
        };
        let model = jux_project::sync::sync(&root, self.jdk.as_deref())
            .map_err(|error| error.to_string())?;
        Self::layout(&model)
    }

    fn lint(&self, path: &Path) -> jux_lint::LintEngine {
        if let Some(parent) = path.parent() {
            for ancestor in parent.ancestors() {
                let config = ancestor.join("jux.toml");
                match fs::read_to_string(&config) {
                    Ok(text) => match crate::lint_cmd::parse_ancestor_config(&text) {
                        Ok(Some(config)) => return jux_lint::LintEngine::new(&config),
                        Ok(None) => {}
                        Err(error) => {
                            let _ = writeln!(
                                std::io::stderr().lock(),
                                "invalid lint config {}: {error:#}",
                                config.display()
                            );
                            break;
                        }
                    },
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        let _ = writeln!(
                            std::io::stderr().lock(),
                            "cannot read {}: {error}",
                            config.display()
                        );
                        break;
                    }
                }
            }
        }
        jux_lint::LintEngine::new(&jux_lint::LintConfig::default())
    }

    fn format(&self, path: &Path) -> jux_fmt::FormatOptions {
        jux_fmt::FormatOptions::resolve_for_path(path).unwrap_or_else(|error| {
            let _ = writeln!(
                std::io::stderr().lock(),
                "cannot load format configuration for {}: {error}",
                path.display()
            );
            jux_fmt::FormatOptions::default()
        })
    }
}

pub(crate) fn run(args: &LspArgs) -> Result<ExitCode> {
    let _span = jux_base::trace::span("cli", "lsp");
    let root = std::env::current_dir()?;
    let cache = jux_cache::JuxDirs::discover()?.cache_dir().to_owned();
    let transport = if let Some(address) = args.listen {
        TransportMode::TcpListen(address)
    } else if let Some(address) = args.connect {
        TransportMode::TcpConnect(address)
    } else {
        TransportMode::Stdio
    };
    let config = ServerConfig {
        root,
        cache,
        auto_sync: args.auto_sync,
        transport,
    };
    let loader = CliWorkspaceLoader {
        project: args.project.clone(),
        jdk: args.jdk.clone(),
    };
    jux_lsp::run_server(config, Arc::new(loader))?;
    Ok(ExitCode::SUCCESS)
}
