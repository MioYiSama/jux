//! Migrate Checkstyle and `EditorConfig` settings into a jux configuration.

mod checkstyle;
mod editorconfig;
mod mapping;
mod maven;

pub use maven::{MavenMigrationFile, MavenMigrationPlan, migrate_maven_workspace};

use std::path::Path;

use thiserror::Error;
use toml::Value;
use toml::map::Map;
use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike};

/// The generated configuration and Checkstyle modules requiring attention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    /// Complete TOML document, including existing settings and comments.
    pub config: String,
    /// Modules or module options that could not be represented completely.
    pub unmapped_modules: Vec<String>,
    /// Pure formatting modules handled by the formatter.
    pub covered_by_fmt: Vec<String>,
}

/// Invalid input or an inability to construct the migrated configuration.
#[derive(Debug, Error)]
pub enum MigrationError {
    /// Invalid Checkstyle XML.
    #[error("invalid Checkstyle XML: {0}")]
    Xml(String),
    /// An input or output file could not be read.
    #[error("{path}: {source}")]
    Io {
        /// Affected file.
        path: std::path::PathBuf,
        /// Underlying filesystem error.
        #[source]
        source: std::io::Error,
    },
    /// Maven project cannot be migrated faithfully.
    #[error("invalid Maven project: {0}")]
    Maven(String),
    /// Invalid existing TOML.
    #[error("invalid existing TOML: {0}")]
    Toml(#[from] toml_edit::TomlError),
    /// Existing configuration has an incompatible table or formatter value.
    #[error("invalid existing configuration: {0}")]
    Config(String),
}

/// Migrate XML, optionally layering `EditorConfig` below the existing TOML settings.
///
/// Existing settings take precedence over both migration sources. Modules with options
/// that cannot be represented are reported even when some settings were migrated.
///
/// # Errors
/// Returns an error for malformed XML or TOML, incompatible tables, or invalid formatter settings.
pub fn migrate(
    checkstyle: &str,
    editorconfig: Option<&str>,
    existing: Option<&str>,
) -> Result<MigrationReport, MigrationError> {
    let modules = checkstyle::parse(checkstyle)?;
    let mut root: DocumentMut = existing.unwrap_or_default().parse()?;
    let mut fmt = Map::new();
    if let Some(editorconfig) = editorconfig {
        editorconfig::apply(editorconfig, &mut fmt);
    }
    let mut mapping = mapping::Mapping::new(fmt);
    mapping.visit(&modules, "error");
    merge_section(root.as_table_mut(), "fmt", mapping.fmt)?;
    if !mapping.rules.is_empty() {
        let target = if root.get("lint").is_none()
            && root
                .get("workspace")
                .and_then(Item::as_table_like)
                .is_some_and(|workspace| workspace.contains_key("lint"))
        {
            root.get_mut("workspace")
                .and_then(Item::as_table_like_mut)
                .ok_or_else(|| MigrationError::Config("workspace must be a table".into()))?
        } else {
            root.as_table_mut()
        };
        let mut lint = Map::new();
        lint.insert("rules".into(), Value::Table(mapping.rules));
        merge_section(target, "lint", lint)?;
    }
    let config = root.to_string();
    jux_fmt::FormatOptions::from_jux_toml_str(&config, Path::new("jux.toml"))
        .map_err(|err| MigrationError::Config(err.to_string()))?;
    Ok(MigrationReport {
        config,
        unmapped_modules: mapping.unmapped,
        covered_by_fmt: mapping.covered,
    })
}

fn merge_section(
    root: &mut dyn TableLike,
    name: &str,
    generated: Map<String, Value>,
) -> Result<(), MigrationError> {
    if generated.is_empty() {
        return Ok(());
    }
    if !root.contains_key(name) {
        let item = if name == "rules" {
            Item::Value(toml_edit::Value::InlineTable(InlineTable::new()))
        } else {
            Item::Table(Table::new())
        };
        root.insert(name, item);
    }
    let table = root
        .get_mut(name)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| MigrationError::Config(format!("{name} must be a table")))?;
    merge_defaults(table, generated, name)
}

fn merge_defaults(
    existing: &mut dyn TableLike,
    defaults: Map<String, Value>,
    path: &str,
) -> Result<(), MigrationError> {
    for (key, value) in defaults {
        match (key.as_str(), path, value) {
            ("rules", "lint", Value::Table(rules)) => merge_section(existing, "rules", rules)?,
            (_, _, value) if !existing.contains_key(&key) => {
                existing.insert(&key, Item::Value(edit_value(value)));
            }
            _ => {}
        }
    }
    Ok(())
}

fn edit_value(value: Value) -> toml_edit::Value {
    match value {
        Value::String(value) => toml_edit::Value::from(value),
        Value::Integer(value) => toml_edit::Value::from(value),
        Value::Float(value) => toml_edit::Value::from(value),
        Value::Boolean(value) => toml_edit::Value::from(value),
        Value::Datetime(value) => toml_edit::Value::from(value),
        Value::Array(values) => {
            let mut array = toml_edit::Array::new();
            for value in values {
                array.push(edit_value(value));
            }
            toml_edit::Value::Array(array)
        }
        Value::Table(values) => {
            let mut table = InlineTable::new();
            for (key, value) in values {
                table.insert(&key, edit_value(value));
            }
            toml_edit::Value::InlineTable(table)
        }
    }
}
