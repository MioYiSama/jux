//! Formatting options, built-in style presets, and `jux.toml` / `.editorconfig` resolution.

use std::borrow::Cow;
use std::fs;
use std::path::{self, Path, PathBuf};
use std::str::FromStr;

use serde::Deserialize;
use thiserror::Error;

/// Errors that can occur when loading or parsing formatting configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Failed to read a configuration file from disk.
    #[error("failed to read config file `{path}`")]
    Io {
        /// Path of the file that failed to read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Failed to parse `jux.toml`.
    #[error("failed to parse `{path}`: {source}")]
    Toml {
        /// Path of the malformed TOML file.
        path: PathBuf,
        /// Underlying TOML parse error.
        #[source]
        source: Box<toml::de::Error>,
    },
    /// Invalid configuration value in a config file or CLI argument.
    #[error("invalid formatting option `{key}`: {message}")]
    InvalidValue {
        /// Option key name.
        key: String,
        /// Human-readable reason.
        message: String,
    },
    /// An unrecognized key appeared in the `[fmt]` table.
    #[error("unknown formatting option `{key}`: {message}")]
    UnknownOption {
        /// Offending option key name.
        key: String,
        /// Suggestion or list of accepted keys.
        message: String,
    },
    /// `[workspace.fmt]` is not supported; formatting options belong at the top level.
    #[error("workspace.fmt: unknown manifest key\nhint: use top-level [fmt] or .editorconfig")]
    WorkspaceFmtNotSupported,
}

/// Built-in Java formatting style presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum StylePreset {
    /// Google Java Style: 2-space indent, 4-space continuation indent, 100-column width,
    /// static imports first.
    #[default]
    Google,
    /// Palantir Java Format: 4-space indent, 8-space continuation indent, 120-column width,
    /// non-static imports first.
    Palantir,
    /// Standard Java convention: 4-space indent, 8-space continuation indent, 100-column width,
    /// `java` / `javax` / `jakarta` / `*` / `static` import grouping.
    Standard,
}

impl StylePreset {
    /// Builds the default [`FormatOptions`] for this style preset.
    pub fn to_options(self) -> FormatOptions {
        match self {
            Self::Google => FormatOptions {
                style: Self::Google,
                line_width: 100,
                indent_width: 2,
                continuation_indent_width: 4,
                indent_style: IndentStyle::Spaces,
                line_ending: LineEnding::Auto,
                import_order: vec![
                    ImportGroup::Static,
                    ImportGroup::Wildcard,
                    ImportGroup::Module,
                ],
            },
            Self::Palantir => FormatOptions {
                style: Self::Palantir,
                line_width: 120,
                indent_width: 4,
                continuation_indent_width: 8,
                indent_style: IndentStyle::Spaces,
                line_ending: LineEnding::Auto,
                import_order: vec![
                    ImportGroup::Wildcard,
                    ImportGroup::Static,
                    ImportGroup::Module,
                ],
            },
            Self::Standard => FormatOptions {
                style: Self::Standard,
                line_width: 100,
                indent_width: 4,
                continuation_indent_width: 8,
                indent_style: IndentStyle::Spaces,
                line_ending: LineEnding::Auto,
                import_order: vec![
                    ImportGroup::Prefix("java".to_owned()),
                    ImportGroup::Prefix("javax".to_owned()),
                    ImportGroup::Prefix("jakarta".to_owned()),
                    ImportGroup::Wildcard,
                    ImportGroup::Static,
                    ImportGroup::Module,
                ],
            },
        }
    }
}

impl FromStr for StylePreset {
    type Err = ConfigError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "google" => Ok(Self::Google),
            "palantir" => Ok(Self::Palantir),
            "standard" => Ok(Self::Standard),
            other => Err(ConfigError::InvalidValue {
                key: "style".to_owned(),
                message: format!(
                    "unknown style `{other}`, expected `google`, `palantir`, or `standard`"
                ),
            }),
        }
    }
}

/// Indentation character choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum IndentStyle {
    /// Indent with ASCII spaces.
    #[default]
    Spaces,
    /// Indent with ASCII tab characters (`\t`).
    Tabs,
}

/// Line ending style for formatted output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum LineEnding {
    /// Unix line feed (`\n`).
    Lf,
    /// Windows carriage return + line feed (`\r\n`).
    Crlf,
    /// Detect from input source (defaulting to `\n` if input has no `\r\n`).
    #[default]
    Auto,
}

impl LineEnding {
    /// Resolves this setting against `src` into the concrete newline string (`"\n"` or `"\r\n"`).
    pub fn resolve(self, src: &str) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
            Self::Auto => {
                if src.contains("\r\n") {
                    "\r\n"
                } else {
                    "\n"
                }
            }
        }
    }
}

/// A single group entry in [`FormatOptions::import_order`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ImportGroup {
    /// Non-static imports starting with this package prefix (e.g. `"java"`, `"javax"`, `"jakarta"`).
    Prefix(String),
    /// Catch-all group for non-static imports not matched by a more specific prefix (`"*"`).
    Wildcard,
    /// All `import static` declarations (`"static"`).
    Static,
    /// All JEP 511 `import module` declarations (`"module"`).
    Module,
}

impl ImportGroup {
    /// Parses a single `import-order` rule string from configuration.
    ///
    /// # Errors
    /// Returns [`ConfigError::InvalidValue`] if `spec` is empty.
    pub fn parse(spec: &str) -> Result<Self, ConfigError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::InvalidValue {
                key: "import-order".to_owned(),
                message: "empty import group entry".to_owned(),
            });
        }
        match trimmed {
            "*" => Ok(Self::Wildcard),
            "static" => Ok(Self::Static),
            "module" => Ok(Self::Module),
            prefix => Ok(Self::Prefix(prefix.trim_end_matches('.').to_owned())),
        }
    }
}

/// Complete configuration controlling Java formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatOptions {
    /// Base style preset.
    pub style: StylePreset,
    /// Target maximum line width in display columns.
    pub line_width: usize,
    /// Number of columns per block indentation level.
    pub indent_width: usize,
    /// Number of columns for wrapped continuation lines.
    pub continuation_indent_width: usize,
    /// Whether to indent with spaces or tabs.
    pub indent_style: IndentStyle,
    /// Line ending convention.
    pub line_ending: LineEnding,
    /// Ordered groups used when sorting and grouping `import` declarations.
    pub import_order: Vec<ImportGroup>,
}

impl Default for FormatOptions {
    fn default() -> Self {
        StylePreset::Google.to_options()
    }
}

impl FormatOptions {
    /// Creates [`FormatOptions`] initialized from the given [`StylePreset`].
    pub fn from_preset(preset: StylePreset) -> Self {
        preset.to_options()
    }

    /// Parses a `jux.toml` document and applies its `[fmt]` table onto a base preset.
    ///
    /// # Errors
    /// Returns [`ConfigError`] if the TOML syntax, any `[fmt]` option key or value is invalid,
    /// or `[workspace.fmt]` is present.
    pub fn from_jux_toml_str(toml_str: &str, path: &Path) -> Result<Self, ConfigError> {
        let parsed = parse_jux_toml(toml_str, path)?;
        let mut opts = Self::default();
        if let Some(fmt_cfg) = parsed.fmt {
            fmt_cfg.apply_to(&mut opts)?;
        }
        Ok(opts)
    }

    /// Resolves effective [`FormatOptions`] for `target_path` by walking ancestor
    /// directories for `.editorconfig` and `jux.toml`.
    ///
    /// Relative paths are anchored against the current working directory via
    /// [`std::path::absolute`] so ancestor configs above the current directory are
    /// discovered even when `target_path` does not yet exist on disk.
    ///
    /// Precedence (lowest to highest): preset defaults < `.editorconfig` < `jux.toml [fmt]`.
    ///
    /// # Errors
    /// Returns [`ConfigError`] if a relative `target_path` cannot be resolved to an absolute
    /// path, or if a discovered `jux.toml` or `.editorconfig` cannot be read or contains
    /// invalid settings. Unknown `[fmt]` keys and `[workspace.fmt]` in a discovered or
    /// ancestor `jux.toml` are also rejected.
    pub fn resolve_for_path(target_path: &Path) -> Result<Self, ConfigError> {
        let resolved_target: Cow<'_, Path> = if target_path.is_absolute() {
            Cow::Borrowed(target_path)
        } else {
            Cow::Owned(
                path::absolute(target_path).map_err(|source| ConfigError::Io {
                    path: target_path.to_path_buf(),
                    source,
                })?,
            )
        };

        let start_dir = if resolved_target.is_dir() {
            resolved_target.as_ref()
        } else {
            resolved_target
                .parent()
                .unwrap_or_else(|| resolved_target.as_ref())
        };

        let mut opts = Self::default();

        // 1. Discover and apply `jux.toml` preset first so `.editorconfig` can sit underneath
        //    explicit `jux.toml` overrides cleanly.
        let jux_toml_path = find_nearest_file(start_dir, "jux.toml");
        let parsed_jux_fmt = if let Some(cfg_path) = &jux_toml_path {
            let content = fs::read_to_string(cfg_path).map_err(|source| ConfigError::Io {
                path: cfg_path.clone(),
                source,
            })?;
            let root = parse_jux_toml(&content, cfg_path)?;
            validate_ancestor_manifests(cfg_path)?;
            root.fmt
        } else {
            None
        };

        if let Some(fmt_cfg) = &parsed_jux_fmt
            && let Some(style) = fmt_cfg.style
        {
            opts = style.to_options();
        }

        // 2. Apply `.editorconfig` chain (from farthest ancestor down to closest).
        let editorconfigs = collect_editorconfig_chain(start_dir)?;
        for ec in &editorconfigs {
            ec.apply_for_java(&mut opts);
        }

        // 3. Apply explicit `jux.toml [fmt]` overrides on top of `.editorconfig`.
        if let Some(fmt_cfg) = parsed_jux_fmt {
            fmt_cfg.apply_overrides_to(&mut opts)?;
        }

        Ok(opts)
    }
}

#[derive(Debug, Deserialize)]
struct JuxTomlRoot {
    fmt: Option<JuxTomlFmt>,
}

const FORMAT_OPTION_KEYS: &[&str] = &[
    "style",
    "line-width",
    "indent-width",
    "continuation-indent-width",
    "indent-style",
    "line-ending",
    "import-order",
];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct JuxTomlFmt {
    style: Option<StylePreset>,
    line_width: Option<usize>,
    indent_width: Option<usize>,
    continuation_indent_width: Option<usize>,
    indent_style: Option<IndentStyle>,
    line_ending: Option<LineEnding>,
    import_order: Option<Vec<String>>,
}

fn parse_jux_toml(toml_str: &str, path: &Path) -> Result<JuxTomlRoot, ConfigError> {
    let value: toml::Value = toml::from_str(toml_str).map_err(|source| ConfigError::Toml {
        path: path.to_path_buf(),
        source: Box::new(source),
    })?;
    validate_jux_toml(&value)?;
    value.try_into().map_err(|source| ConfigError::Toml {
        path: path.to_path_buf(),
        source: Box::new(source),
    })
}

fn validate_jux_toml(value: &toml::Value) -> Result<(), ConfigError> {
    if has_workspace_fmt(value) {
        return Err(ConfigError::WorkspaceFmtNotSupported);
    }

    let Some(fmt) = value.get("fmt").and_then(toml::Value::as_table) else {
        return Ok(());
    };
    for key in fmt.keys() {
        if FORMAT_OPTION_KEYS.contains(&key.as_str()) {
            continue;
        }
        let normalized = key.replace('_', "-").to_ascii_lowercase();
        let message = if let Some(suggestion) = FORMAT_OPTION_KEYS
            .iter()
            .copied()
            .find(|candidate| *candidate == normalized.as_str())
        {
            format!("did you mean `{suggestion}`?")
        } else {
            let expected = FORMAT_OPTION_KEYS
                .iter()
                .map(|key| format!("`{key}`"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("expected one of {expected}")
        };
        return Err(ConfigError::UnknownOption {
            key: key.clone(),
            message,
        });
    }
    Ok(())
}

fn has_workspace_fmt(value: &toml::Value) -> bool {
    value
        .get("workspace")
        .and_then(toml::Value::as_table)
        .is_some_and(|workspace| workspace.contains_key("fmt"))
}

fn validate_ancestor_manifests(nearest_manifest: &Path) -> Result<(), ConfigError> {
    let Some(mut dir) = nearest_manifest.parent().and_then(|parent| parent.parent()) else {
        return Ok(());
    };
    loop {
        let candidate = dir.join("jux.toml");
        if candidate.is_file() {
            let content = fs::read_to_string(&candidate).map_err(|source| ConfigError::Io {
                path: candidate.clone(),
                source,
            })?;
            let value: toml::Value =
                toml::from_str(&content).map_err(|source| ConfigError::Toml {
                    path: candidate.clone(),
                    source: Box::new(source),
                })?;
            if has_workspace_fmt(&value) {
                return Err(ConfigError::WorkspaceFmtNotSupported);
            }
        }
        let Some(parent) = dir.parent() else {
            return Ok(());
        };
        dir = parent;
    }
}

impl JuxTomlFmt {
    fn apply_to(self, opts: &mut FormatOptions) -> Result<(), ConfigError> {
        if let Some(style) = self.style {
            *opts = style.to_options();
        }
        self.apply_overrides_to(opts)
    }

    fn apply_overrides_to(self, opts: &mut FormatOptions) -> Result<(), ConfigError> {
        if let Some(line_width) = self.line_width {
            if line_width == 0 {
                return Err(ConfigError::InvalidValue {
                    key: "line-width".to_owned(),
                    message: "must be greater than 0".to_owned(),
                });
            }
            opts.line_width = line_width;
        }
        if let Some(indent_width) = self.indent_width {
            if indent_width == 0 {
                return Err(ConfigError::InvalidValue {
                    key: "indent-width".to_owned(),
                    message: "must be greater than 0".to_owned(),
                });
            }
            opts.indent_width = indent_width;
            if self.continuation_indent_width.is_none() {
                opts.continuation_indent_width = indent_width.saturating_mul(2);
            }
        }
        if let Some(cont_width) = self.continuation_indent_width {
            if cont_width == 0 {
                return Err(ConfigError::InvalidValue {
                    key: "continuation-indent-width".to_owned(),
                    message: "must be greater than 0".to_owned(),
                });
            }
            opts.continuation_indent_width = cont_width;
        }
        if let Some(indent_style) = self.indent_style {
            opts.indent_style = indent_style;
        }
        if let Some(line_ending) = self.line_ending {
            opts.line_ending = line_ending;
        }
        if let Some(order) = self.import_order {
            let mut groups = Vec::with_capacity(order.len());
            for entry in order {
                groups.push(ImportGroup::parse(&entry)?);
            }
            opts.import_order = groups;
        }
        Ok(())
    }
}

fn find_nearest_file(start_dir: &Path, filename: &str) -> Option<PathBuf> {
    let mut dir = Some(start_dir);
    while let Some(current) = dir {
        let candidate = current.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = current.parent();
    }
    None
}

#[derive(Debug, Default)]
struct EditorConfig {
    root: bool,
    sections: Vec<EditorConfigSection>,
}

#[derive(Debug, Default)]
struct EditorConfigSection {
    pattern: String,
    indent_style: Option<IndentStyle>,
    indent_size: Option<usize>,
    max_line_length: Option<usize>,
    end_of_line: Option<LineEnding>,
}

impl EditorConfig {
    fn parse(content: &str) -> Self {
        let mut cfg = Self::default();
        let mut current_section: Option<EditorConfigSection> = None;

        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                if let Some(sec) = current_section.take() {
                    cfg.sections.push(sec);
                }
                let pattern = line[1..line.len() - 1].trim().to_owned();
                current_section = Some(EditorConfigSection {
                    pattern,
                    ..EditorConfigSection::default()
                });
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = raw_key.trim().to_ascii_lowercase();
            let val = raw_val.trim().to_ascii_lowercase();

            if let Some(sec) = current_section.as_mut() {
                match key.as_str() {
                    "indent_style" => match val.as_str() {
                        "space" => sec.indent_style = Some(IndentStyle::Spaces),
                        "tab" => sec.indent_style = Some(IndentStyle::Tabs),
                        _ => {}
                    },
                    "indent_size" | "tab_width" => {
                        if let Ok(n) = val.parse::<usize>()
                            && n > 0
                        {
                            // `indent_size` takes precedence over `tab_width` if already set.
                            if key == "indent_size" || sec.indent_size.is_none() {
                                sec.indent_size = Some(n);
                            }
                        }
                    }
                    "max_line_length" => {
                        if let Ok(n) = val.parse::<usize>()
                            && n > 0
                        {
                            sec.max_line_length = Some(n);
                        }
                    }
                    "end_of_line" => match val.as_str() {
                        "lf" => sec.end_of_line = Some(LineEnding::Lf),
                        "crlf" => sec.end_of_line = Some(LineEnding::Crlf),
                        _ => {}
                    },
                    _ => {}
                }
            } else if key == "root" && val == "true" {
                cfg.root = true;
            }
        }
        if let Some(sec) = current_section {
            cfg.sections.push(sec);
        }
        cfg
    }

    fn apply_for_java(&self, opts: &mut FormatOptions) {
        for sec in &self.sections {
            if pattern_matches_java(&sec.pattern) {
                if let Some(style) = sec.indent_style {
                    opts.indent_style = style;
                }
                if let Some(size) = sec.indent_size {
                    opts.indent_width = size;
                    opts.continuation_indent_width = size.saturating_mul(2);
                }
                if let Some(width) = sec.max_line_length {
                    opts.line_width = width;
                }
                if let Some(eol) = sec.end_of_line {
                    opts.line_ending = eol;
                }
            }
        }
    }
}

fn pattern_matches_java(pattern: &str) -> bool {
    if pattern == "*" || pattern == "*.java" || pattern == "**.java" {
        return true;
    }
    if let Some(inner) = pattern
        .strip_prefix("*.{")
        .and_then(|s| s.strip_suffix('}'))
    {
        return inner.split(',').any(|ext| ext.trim() == "java");
    }
    false
}

fn collect_editorconfig_chain(start_dir: &Path) -> Result<Vec<EditorConfig>, ConfigError> {
    let mut chain = Vec::new();
    let mut dir = Some(start_dir);
    while let Some(current) = dir {
        let candidate = current.join(".editorconfig");
        if candidate.is_file() {
            let content = fs::read_to_string(&candidate).map_err(|source| ConfigError::Io {
                path: candidate,
                source,
            })?;
            let ec = EditorConfig::parse(&content);
            let is_root = ec.root;
            chain.push(ec);
            if is_root {
                break;
            }
        }
        dir = current.parent();
    }
    chain.reverse();
    Ok(chain)
}
