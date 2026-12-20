//! Synchronous Java language server with a single writer and cancellable query workers.
mod actions;
mod allocator;
mod completion;
mod main_loop;
mod navigation;
mod position;
mod presentation;
mod protocol;
mod scheduler;
mod toctou;
mod watcher;

use jux_sema::CompilationView;
use lsp_server::Connection;
use protocol::{RequestContext, Result, failed, invalid, path, uri};
use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Where the single editor session is established.
#[derive(Clone, Copy, Debug)]
pub enum TransportMode {
    /// Standard input and output, with logs reserved for stderr.
    Stdio,
    /// Accept a single editor.
    TcpListen(SocketAddr),
    /// Connect to a waiting editor.
    TcpConnect(SocketAddr),
}

/// Session settings supplied by the launcher.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Initial project directory.
    pub root: PathBuf,
    /// Disposable cache directory.
    pub cache: PathBuf,
    /// Explicit permission to execute external build tools on reload.
    pub auto_sync: bool,
    /// JSON-RPC connection mode.
    pub transport: TransportMode,
}

/// Resolved compilation inputs; never depends on a build-tool runtime.
#[derive(Debug, Default)]
pub struct WorkspaceLayout {
    /// Compiler views, including isolated test views.
    pub modules: Vec<Module>,
    /// Source archives keyed by binary path or JDK home.
    pub archives: HashMap<PathBuf, PathBuf>,
    /// Reasons global edits are unsafe, empty for complete models.
    pub gaps: Vec<String>,
}

/// Ownership and search paths for one set of sources.
#[derive(Debug, Default)]
pub struct Module {
    /// Compiler options and module edges.
    pub view: CompilationView,
    /// Roots used to assign newly created editor buffers.
    pub roots: Vec<PathBuf>,
    /// Existing source files in deterministic order.
    pub files: Vec<PathBuf>,
}

/// Synchronous boundary between the editor and project discovery.
pub trait WorkspaceLoader: Send + Sync + 'static {
    /// Discovers inputs without running the project's build scripts.
    /// # Errors
    /// Returns an actionable discovery error for the editor.
    fn discover(&self, root: &Path) -> std::result::Result<WorkspaceLayout, String>;
    /// Explicitly refreshes generated inputs and the external build model.
    /// # Errors
    /// Returns an actionable sync error for the editor.
    fn sync(&self, root: &Path) -> std::result::Result<WorkspaceLayout, String> {
        self.discover(root)
    }
    /// Effective lint policy for the source.
    fn lint(&self, _path: &Path) -> jux_lint::LintEngine {
        jux_lint::LintEngine::new(&jux_lint::LintConfig::default())
    }
    /// Effective formatter settings for the source.
    fn format(&self, _path: &Path) -> jux_fmt::FormatOptions {
        jux_fmt::FormatOptions::default()
    }
}

/// Starts the requested transport and joins its I/O threads on shutdown.
/// # Errors
/// Returns a transport or protocol error.
pub fn run_server(config: ServerConfig, loader: Arc<dyn WorkspaceLoader>) -> io::Result<()> {
    allocator::tune();
    let (connection, threads) = match config.transport {
        TransportMode::Stdio => Connection::stdio(),
        TransportMode::TcpListen(addr) => Connection::listen(addr)?,
        TransportMode::TcpConnect(addr) => Connection::connect(addr)?,
    };
    serve(connection, config, loader)?;
    threads.join()
}

/// Serves one session, including an in-memory `Connection::memory` endpoint.
/// # Errors
/// Returns an error on malformed initialization or unexpected disconnect.
pub fn serve(
    connection: Connection,
    config: ServerConfig,
    loader: Arc<dyn WorkspaceLoader>,
) -> io::Result<()> {
    main_loop::run(connection, config, loader)
}
