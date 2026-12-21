//! Debounced project discovery and off-thread construction of complete replacement hosts.
use crate::{Module, ServerConfig, WorkspaceLayout, WorkspaceLoader, protocol::normalize};
use crossbeam_channel::{Receiver, Sender, unbounded};
use jux_base::FileId;
use jux_sema::{AnalysisHost, CompilationView, CompilationViewInput};
use notify::{RecursiveMode, Watcher};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

pub(crate) fn build_file(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some(
            "jux.toml"
                | "jux.lock"
                | "jux-project.json"
                | "pom.xml"
                | "build.gradle"
                | "build.gradle.kts"
                | "settings.gradle"
                | "settings.gradle.kts"
                | ".java-version"
                | ".sdkmanrc"
                | "lombok.config"
        )
    )
}

pub(crate) fn java_source_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "java")
}

pub(crate) struct Project {
    pub(crate) host: AnalysisHost,
    pub(crate) files: HashMap<PathBuf, FileId>,
    pub(crate) archives: Arc<HashMap<PathBuf, PathBuf>>,
    pub(crate) gaps: Arc<Vec<String>>,
    pub(crate) warnings: Vec<String>,
    roots: Vec<(PathBuf, CompilationViewInput)>,
    fallback: CompilationViewInput,
    external: CompilationViewInput,
    external_root: PathBuf,
}
fn external_source_view(mut view: CompilationView) -> CompilationView {
    view.module_id = "jux-lsp-sources".into();
    view.complete = false;
    view.dependencies.clear();
    view
}
impl Project {
    pub(crate) fn empty(cache: &Path) -> Self {
        let mut host = AnalysisHost::default();
        let fallback = host.add_module(CompilationView::default());
        let external = host.add_module(external_source_view(CompilationView::default()));
        Self {
            host,
            files: HashMap::new(),
            archives: Arc::default(),
            gaps: Arc::default(),
            warnings: Vec::new(),
            roots: Vec::new(),
            fallback,
            external,
            external_root: normalize(&cache.join("lsp-sources")),
        }
    }
    fn mount(layout: WorkspaceLayout, cache: &Path, strict: bool) -> Result<Self, String> {
        let mut host = AnalysisHost::new(Some(cache.join("stubs")));
        let mut files = HashMap::new();
        let mut warnings = Vec::new();
        let mut roots = Vec::new();
        let mut first = None;
        let mut external_view = CompilationView::default();
        let mut gaps = layout.gaps;
        for Module {
            view,
            roots: paths,
            files: sources,
        } in layout.modules
        {
            if !view.complete && gaps.is_empty() {
                gaps.push(format!("partial project model: {}", view.module_id));
            }
            if first.is_none() {
                external_view = view.clone();
            }
            let module = host.add_module(view);
            first.get_or_insert(module);
            roots.extend(paths.iter().map(|p| (normalize(p), module)));
            for source in sources {
                let path = normalize(&source);
                let text = match fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(error) if strict && error.kind() == std::io::ErrorKind::NotFound => {
                        return Err(format!("{}: {error}", path.display()));
                    }
                    Err(error) => {
                        warnings.push(format!("cannot read {}: {error}", path.display()));
                        continue;
                    }
                };
                match host.try_add_file(module, path.clone(), text.into()) {
                    Ok(id) => {
                        files.insert(path, id);
                    }
                    Err(error) => {
                        warnings.push(format!("cannot read {}: {error}", path.display()));
                    }
                }
            }
        }
        let fallback = first.unwrap_or_else(|| host.add_module(CompilationView::default()));
        let external = host.add_module(external_source_view(external_view));
        drop(host.snapshot());
        Ok(Self {
            host,
            files,
            archives: Arc::new(layout.archives),
            gaps: Arc::new(gaps),
            warnings,
            roots,
            fallback,
            external,
            external_root: normalize(&cache.join("lsp-sources")),
        })
    }
    pub(crate) fn overlay(&mut self, path: &Path, text: Arc<str>) -> FileId {
        if let Some(&file) = self.files.get(path) {
            self.host.update_file(file, text);
            return file;
        }
        let module = if path.starts_with(&self.external_root) {
            self.external
        } else {
            self.roots
                .iter()
                .filter(|(root, _)| path.starts_with(root))
                .max_by_key(|(root, _)| root.components().count())
                .map_or(self.fallback, |(_, m)| *m)
        };
        let file = self.host.add_file(module, path.to_owned(), text);
        self.files.insert(path.to_owned(), file);
        file
    }
    pub(crate) fn sync_disk_java(&mut self, raw_path: &Path, open_docs: &HashSet<PathBuf>) -> bool {
        let path = normalize(raw_path);
        if open_docs.contains(&path) {
            return false;
        }
        if path.is_file() {
            if !java_source_file(&path) && !self.files.contains_key(&path) {
                return false;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                return false;
            };
            if u32::try_from(text.len()).is_err() {
                return false;
            }
            if let Some(&id) = self.files.get(&path) {
                let unchanged = {
                    let snapshot = self.host.snapshot();
                    snapshot.session().text(id) == text.as_str()
                };
                if unchanged {
                    return false;
                }
                self.host.update_file(id, text.into());
                return true;
            }
            let Some((_, module)) = self
                .roots
                .iter()
                .filter(|(root, _)| path.starts_with(root))
                .max_by_key(|(root, _)| root.components().count())
            else {
                return false;
            };
            let Ok(id) = self.host.try_add_file(*module, path.clone(), text.into()) else {
                return false;
            };
            self.files.insert(path, id);
            return true;
        }
        if let Some(id) = self.files.remove(&path) {
            self.host.remove_file(id);
            return true;
        }
        if java_source_file(&path) {
            return false;
        }
        let removed: Vec<_> = self
            .files
            .keys()
            .filter(|existing| {
                existing.starts_with(&path) && !open_docs.contains(*existing) && !existing.is_file()
            })
            .cloned()
            .collect();
        let mut changed = false;
        for existing in removed {
            if let Some(id) = self.files.remove(&existing) {
                self.host.remove_file(id);
                changed = true;
            }
        }
        changed
    }
}

pub(crate) struct Loaded {
    pub(crate) sequence: u64,
    pub(crate) project: Result<Project, String>,
}
pub(crate) enum WatchEvent {
    BuildFile,
    JavaFiles(Vec<PathBuf>),
}
pub(crate) struct Reload {
    triggers: Sender<(u64, bool)>,
    pub(crate) changes: Receiver<WatchEvent>,
    pub(crate) loaded: Receiver<Loaded>,
    pub(crate) sequence: u64,
    watch_error: Option<String>,
    _watch: Option<notify::RecommendedWatcher>,
}
impl Reload {
    pub(crate) fn new(config: &ServerConfig, loader: Arc<dyn WorkspaceLoader>) -> Self {
        let (events, changes) = unbounded::<WatchEvent>();
        let cache = normalize(&config.cache);
        let (watch, watch_error) =
            match notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                if event.kind.is_access() {
                    return;
                }
                // Server cache writes (including materialized external sources) are
                // internal bookkeeping even when the cache lives inside the workspace.
                let paths: Vec<_> = event
                    .paths
                    .into_iter()
                    .filter(|path| !normalize(path).starts_with(&cache))
                    .collect();
                if paths.is_empty() {
                    return;
                }
                if paths.iter().any(|path| build_file(path)) {
                    let _ = events.send(WatchEvent::BuildFile);
                }
                let java: Vec<_> = paths
                    .into_iter()
                    .filter(|path| java_source_file(path) || !path.exists())
                    .collect();
                if !java.is_empty() {
                    let _ = events.send(WatchEvent::JavaFiles(java));
                }
            })
            .and_then(|mut w| {
                w.watch(&config.root, RecursiveMode::Recursive)?;
                Ok(w)
            }) {
                Ok(watch) => (Some(watch), None),
                Err(error) => (
                    None,
                    Some(format!("cannot watch {}: {error}", config.root.display())),
                ),
            };
        let changes = if watch.is_some() {
            changes
        } else {
            crossbeam_channel::never()
        };
        let (triggers, requests) = unbounded::<(u64, bool)>();
        let (tx, results) = unbounded();
        let config = config.clone();
        thread::spawn(move || {
            while let Ok((mut sequence, mut sync)) = requests.recv() {
                if sequence > 1 && !sync {
                    while let Ok((next, explicit)) =
                        requests.recv_timeout(Duration::from_millis(200))
                    {
                        sequence = next;
                        sync |= explicit;
                        if sync {
                            break;
                        }
                    }
                }
                let result = if sync || config.auto_sync {
                    loader.sync(&config.root)
                } else {
                    loader.discover(&config.root)
                };
                let project = result.and_then(|layout| Project::mount(layout, &config.cache, sync));
                if tx.send(Loaded { sequence, project }).is_err() {
                    break;
                }
            }
        });
        Self {
            triggers,
            changes,
            loaded: results,
            sequence: 0,
            watch_error,
            _watch: watch,
        }
    }
    pub(crate) fn watch_error(&self) -> Option<&str> {
        self.watch_error.as_deref()
    }
    pub(crate) fn request(&mut self, sync: bool) {
        self.sequence += 1;
        let _ = self.triggers.send((self.sequence, sync));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_source_overlays_use_dedicated_module() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let root = dir.path().join("workspace");
        fs::create_dir_all(&root).expect("workspace root");
        let source = root.join("A.java");
        fs::write(&source, "class A {}").expect("workspace source");
        let cache = dir.path().join("cache");
        let layout = WorkspaceLayout {
            modules: vec![Module {
                view: CompilationView {
                    module_id: "app".into(),
                    complete: true,
                    ..CompilationView::default()
                },
                roots: vec![root],
                files: vec![source.clone()],
            }],
            archives: HashMap::new(),
            gaps: Vec::new(),
        };
        let mut project = Project::mount(layout, &cache, false).expect("project mounts");
        assert!(project.warnings.is_empty(), "{:?}", project.warnings);
        let workspace = project.files[&normalize(&source)];
        let external = cache.join("lsp-sources/stubs/digest/Ext.java");
        fs::create_dir_all(external.parent().expect("external parent"))
            .expect("external cache directory");
        fs::write(&external, "class Ext {}").expect("external source");
        let external_path = normalize(&external);
        let external = project.overlay(&external_path, Arc::from("class Ext {}"));
        let snapshot = project.host.snapshot();
        let session = snapshot.session();
        assert_eq!(session.view(workspace).module_id, "app");
        assert_eq!(session.view(external).module_id, "jux-lsp-sources");
    }
}
