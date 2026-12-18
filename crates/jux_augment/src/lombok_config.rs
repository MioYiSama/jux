//! Hierarchical Lombok configuration.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;

/// Effective configuration, after applying entries in source order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LombokConfig {
    values: HashMap<String, Vec<String>>,
}

impl LombokConfig {
    /// Parses a merged configuration, including list additions and removals.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut config = Self::default();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if let Some(key) = line.strip_prefix("clear ") {
                config.values.remove(&key.trim().to_ascii_lowercase());
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim_end();
            let (key, op) = if let Some(key) = key.strip_suffix('+') {
                (key, '+')
            } else if let Some(key) = key.strip_suffix('-') {
                (key, '-')
            } else {
                (key, '=')
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match op {
                '+' => {
                    let entries = config.values.entry(key).or_default();
                    if !entries.iter().any(|entry| entry == value) {
                        entries.push(value.to_owned());
                    }
                }
                '-' => {
                    if let Some(entries) = config.values.get_mut(&key) {
                        entries.retain(|entry| entry != value);
                    }
                }
                _ => {
                    config.values.insert(key, vec![value.to_owned()]);
                }
            }
        }
        config
    }

    /// Returns the last effective value of a key.
    #[must_use]
    pub fn value(&self, key: &str) -> Option<&str> {
        self.values
            .get(&key.to_ascii_lowercase())?
            .last()
            .map(String::as_str)
    }

    /// Returns all effective values of a list key.
    #[must_use]
    pub fn values(&self, key: &str) -> &[String] {
        self.values
            .get(&key.to_ascii_lowercase())
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn flag(&self, key: &str, default: bool) -> bool {
        self.value(key)
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    }
}

/// Loads and merges configuration files from the source file's directory upward.
///
/// # Errors
/// Returns an I/O error when an existing configuration file cannot be read.
pub fn load_config(path: &Path) -> io::Result<String> {
    let mut layers = Vec::new();
    let directory = if path.is_dir() {
        Some(path)
    } else {
        path.parent()
    };
    for dir in directory.into_iter().flat_map(Path::ancestors) {
        match fs::read_to_string(dir.join("lombok.config")) {
            Ok(text) => {
                let stop = LombokConfig::parse(&text).flag("config.stopBubbling", false);
                layers.push(text);
                if stop {
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    layers.reverse();
    let mut merged = layers.join("\n");
    if merged.is_empty() && !layers.is_empty() {
        merged.push('\n');
    }
    Ok(merged)
}
