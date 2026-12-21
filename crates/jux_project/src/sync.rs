//! Explicit integration with the project's build tool.

use std::path::Path;

use crate::model::{
    BuildSystemKind, CompletenessStatus, ModelGap, ModelGapKind, ProjectError, ProjectModel,
};

/// An error while discovering a project or invoking its build tool.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Static discovery or its subsequent audit failed.
    #[error(transparent)]
    Project(#[from] ProjectError),
    /// An exporter could not start, or its output could not be read.
    #[error("build tool I/O: {0}")]
    Io(#[from] std::io::Error),
    /// An exporter produced invalid output.
    #[error("invalid build tool output: {0}")]
    Output(#[from] serde_json::Error),
    /// The build tool did not produce a usable model.
    #[error("{0}")]
    Tool(String),
}

/// Runs the selected build tool explicitly and audits its exported model.
///
/// # Errors
/// Returns an error when discovery, tool invocation, or export fails.
pub fn sync(path: &Path, jdk: Option<&str>) -> Result<ProjectModel, SyncError> {
    let mut model = crate::discover::discover_build(path, jdk)?;
    match model.build_system {
        BuildSystemKind::Jux => return crate::native::sync(&model.workspace_root, jdk),
        BuildSystemKind::Maven => crate::maven_export::export(&mut model)?,
        BuildSystemKind::Gradle => crate::gradle_export::export(&mut model)?,
        BuildSystemKind::Detached => return Ok(model),
    }
    crate::completeness::audit_static_gaps(&mut model)?;
    model.validate()?;
    Ok(model)
}

pub(crate) fn gap(model: &mut ProjectModel, module_id: Option<String>, detail: String) {
    model.completeness.status = CompletenessStatus::Partial;
    model.completeness.gaps.push(ModelGap {
        kind: ModelGapKind::UnresolvedBuildConfiguration,
        module_id,
        source: None,
        detail,
    });
}

pub(crate) fn clear_static_resolution_gaps(model: &mut ProjectModel) {
    model.completeness.gaps.retain(|gap| {
        !matches!(
            gap.kind,
            ModelGapKind::ExternalDependencies
                | ModelGapKind::UnresolvedBuildConfiguration
                | ModelGapKind::DynamicSources
        )
    });
    if model.completeness.gaps.is_empty() {
        model.completeness.status = CompletenessStatus::Complete;
    }
}

pub(crate) fn external_jars(
    module: &mut crate::model::ModuleModel,
) -> impl Iterator<Item = (&Path, &mut Option<std::path::PathBuf>)> {
    let main = [
        &mut module.ordered_classpath,
        &mut module.ordered_modulepath,
        &mut module.ordered_upgrade_modulepath,
        &mut module.ordered_processor_path,
        &mut module.language_level.boot_classpath,
    ];
    let test = module
        .test_compilation
        .iter_mut()
        .flat_map(|test| {
            [
                test.ordered_classpath.as_mut(),
                test.ordered_modulepath.as_mut(),
                test.ordered_upgrade_modulepath.as_mut(),
                test.ordered_processor_path.as_mut(),
                test.language_level
                    .as_mut()
                    .map(|level| &mut level.boot_classpath),
            ]
        })
        .flatten();
    main.into_iter()
        .chain(test)
        .flatten()
        .filter_map(|entry| match entry {
            crate::model::SearchPathEntry::ExternalJar {
                jar, sources_jar, ..
            } => Some((jar.as_path(), sources_jar)),
            crate::model::SearchPathEntry::ModuleOutput { .. } => None,
        })
}

pub(crate) fn search_entry(
    path: &Path,
    root: &Path,
    owner: Option<&str>,
) -> (crate::model::SearchPathEntry, Option<String>) {
    use crate::model::{DependencyScope, SearchPathEntry, UNOWNED_CLASS_DIRECTORY_MODULE_ID};
    let key = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let jar = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"));
    if key.is_dir() || (!jar && owner.is_some() && !key.is_file()) {
        return (
            SearchPathEntry::ModuleOutput {
                module_id: owner
                    .unwrap_or(UNOWNED_CLASS_DIRECTORY_MODULE_ID)
                    .to_owned(),
                classes_dir: path.to_path_buf(),
                scope: DependencyScope::Compile,
            },
            owner.is_none().then(|| {
                format!(
                    "directory {} has no representable project ownership",
                    path.display()
                )
            }),
        );
    }
    let gap = (!jar && !key.is_file()).then(|| {
        format!(
            "search path {} has unconfirmed physical kind",
            path.display()
        )
    });
    (
        SearchPathEntry::ExternalJar {
            jar: path.to_path_buf(),
            logical_filename: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            sha256: None,
            sources_jar: None,
            scope: DependencyScope::Compile,
            coordinates: None,
        },
        gap,
    )
}

pub(crate) fn executable(root: &Path, wrapper: &str, fallback: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    let wrapper = format!(
        "{wrapper}.{}",
        if wrapper == "gradlew" { "bat" } else { "cmd" }
    );
    #[cfg(windows)]
    let fallback = if fallback == "gradle" {
        "gradle.bat"
    } else {
        "mvn.cmd"
    };
    let candidate = root.join(wrapper);
    if candidate.is_file() {
        candidate
    } else {
        fallback.into()
    }
}

pub(crate) fn java_home(command: &mut std::process::Command, model: &ProjectModel) {
    if let Some(home) = model
        .modules
        .first()
        .and_then(|m| model.jdks.get(&m.jdk))
        .and_then(|jdk| jdk.home.as_ref())
    {
        command.env("JAVA_HOME", home);
    }
}
