//! Static audit of build features not necessarily represented by an exported view.

use std::{fs, path::Path};

use crate::{
    discover::{XmlNode, parse_xml},
    model::{BuildSystemKind, ModelGap, ModelGapKind, ModuleModel, ProjectError, ProjectModel},
};

/// Adds gaps for dynamic source configuration that cannot be reliably inferred.
///
/// This audit is suitable for both static discovery and exported build views. Existing
/// gaps are preserved, and repeating the audit does not duplicate diagnostics.
///
/// # Errors
/// Returns an error when a build file exists but cannot be read or parsed.
pub fn audit_static_gaps(model: &mut ProjectModel) -> Result<(), ProjectError> {
    for module in &model.modules {
        let names: &[&str] = match model.build_system {
            BuildSystemKind::Maven => &["pom.xml"],
            BuildSystemKind::Gradle => &["build.gradle", "build.gradle.kts"],
            BuildSystemKind::Jux | BuildSystemKind::Detached => &[],
        };
        let root = model.workspace_root.join(&module.root);
        for name in names {
            let path = root.join(name);
            let text = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let covered = |source: &str| {
                let requested = root.join(source.replace("${project.basedir}", "."));
                !source.replace("${project.basedir}", "").contains('$')
                    && requested.is_dir()
                    && module.source_roots.iter().any(|source| {
                        let reported = model.workspace_root.join(&source.path);
                        reported == requested || same_directory(&reported, &requested)
                    })
            };
            let gaps = if model.build_system == BuildSystemKind::Maven {
                maven_gaps(&parse_xml(&text)?, &covered)
            } else {
                gradle_gaps(&text, &covered)
            };
            for detail in gaps {
                model.completeness.add_gap(ModelGap {
                    kind: ModelGapKind::DynamicSources,
                    module_id: Some(module.id.clone()),
                    source: Some(path.clone()),
                    detail,
                });
            }
            audit_generated_dirs(
                model.workspace_root.as_path(),
                module,
                &path,
                &mut model.completeness,
            );
        }
    }
    Ok(())
}

fn same_directory(a: &Path, b: &Path) -> bool {
    a.canonicalize()
        .is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

fn audit_generated_dirs(
    workspace: &Path,
    module: &ModuleModel,
    build_file: &Path,
    completeness: &mut crate::model::ModelCompleteness,
) {
    for source in &module.source_roots {
        let path = workspace.join(&source.path);
        let generated = path.components().any(|component| {
            let name = component.as_os_str();
            name == "generated" || name == "generated-sources" || name == "generated-test-sources"
        });
        if generated && !path.is_dir() {
            completeness.add_gap(ModelGap {
                kind: ModelGapKind::DynamicSources,
                module_id: Some(module.id.clone()),
                source: Some(build_file.to_path_buf()),
                detail: format!(
                    "generated source root {} does not exist yet",
                    path.display()
                ),
            });
        }
    }
}

const MAVEN_GENERATORS: &[&str] = &[
    "build-helper-maven-plugin",
    "protobuf-maven-plugin",
    "antlr4-maven-plugin",
    "openapi-generator-maven-plugin",
    "jaxb2-maven-plugin",
    "avro-maven-plugin",
    "exec-maven-plugin",
];

fn maven_gaps(document: &XmlNode, covered: &impl Fn(&str) -> bool) -> Vec<String> {
    let mut gaps = Vec::new();
    let mut nodes = vec![document];
    while let Some(node) = nodes.pop() {
        if node.name != "plugin" {
            nodes.extend(node.children.iter().rev());
            continue;
        }
        let Some(plugin) = node.value("artifactId") else {
            continue;
        };
        if !MAVEN_GENERATORS.contains(&plugin) {
            continue;
        }
        let mut roots = node
            .child("executions")
            .into_iter()
            .flat_map(|executions| &executions.children)
            .filter_map(|execution| {
                execution
                    .child("configuration")
                    .and_then(|configuration| configuration.child("sources"))
            })
            .flat_map(|sources| &sources.children)
            .filter(|source| source.name == "source")
            .map(|source| source.text.trim())
            .peekable();
        if plugin == "build-helper-maven-plugin" && roots.peek().is_some() {
            for source in roots.filter(|source| !covered(source)) {
                gaps.push(format!(
                    "{plugin} source root {source:?} is not both exported and present"
                ));
            }
        } else {
            gaps.push(format!(
                "{plugin} may add source roots that were not exported"
            ));
        }
    }
    gaps
}

fn gradle_gaps(text: &str, covered: &impl Fn(&str) -> bool) -> Vec<String> {
    let mut gaps = Vec::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//") && !line.starts_with("/*") && !line.starts_with('*'))
    {
        let words = line.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_');
        for feature in words.filter(|word| {
            matches!(
                *word,
                "protobuf" | "openapiGenerator" | "antlr" | "generatedSource"
            )
        }) {
            gaps.push(format!(
                "Gradle feature {feature} may add source roots that were not exported"
            ));
        }
        let Some((_, suffix)) = line.split_once("srcDir") else {
            continue;
        };
        let suffix = suffix.strip_prefix('s').unwrap_or(suffix).trim_start();
        if !suffix.starts_with(['(', '=', '\'', '"']) {
            continue;
        }
        let argument = suffix.trim_start_matches(['=', '(', ' ']);
        let literal = argument
            .strip_prefix(['\'', '"'])
            .and_then(|value| value.split_once(['\'', '"']))
            .filter(|(_, tail)| {
                tail.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, ')' | ';' | '}'))
                    .is_empty()
            });
        if let Some((source, _)) = literal {
            if !covered(source) {
                gaps.push(format!(
                    "Gradle source root {source:?} is not both exported and present"
                ));
            }
        } else {
            gaps.push(format!(
                "Gradle source-root expression could not be verified: {line}"
            ));
        }
    }
    gaps.sort_unstable();
    gaps.dedup();
    gaps
}
