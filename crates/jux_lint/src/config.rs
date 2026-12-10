//! Lint rule selection and configuration parsing.

use crate::rule::{LintPreset, RuleLevel, RuleMeta, rules};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

/// Per-rule severity and optional numeric threshold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RuleSetting {
    /// Severity shorthand.
    Level(RuleLevel),
    /// Severity and optional maximum.
    Options {
        /// Severity of diagnostics.
        level: RuleLevel,
        /// Maximum permitted value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<usize>,
    },
}

impl RuleSetting {
    pub(crate) fn level(&self) -> RuleLevel {
        match self {
            Self::Level(level) | Self::Options { level, .. } => *level,
        }
    }
    pub(crate) fn max(&self) -> Option<usize> {
        match self {
            Self::Level(_) => None,
            Self::Options { max, .. } => *max,
        }
    }
}

/// Configuration for rule selection and severity.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LintConfig {
    /// Initial preset.
    pub preset: LintPreset,
    /// Categories or rule codes to enable in addition to the preset.
    pub select: Vec<String>,
    /// Categories or rule codes to disable.
    pub ignore: Vec<String>,
    /// Explicit rule overrides, applied after selection and ignores.
    pub rules: BTreeMap<String, RuleSetting>,
}

/// A configuration could not be parsed or refers to an unknown rule.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Invalid TOML or malformed values.
    #[error("invalid lint configuration: {0}")]
    Toml(#[from] toml::de::Error),
    /// An unknown category or rule identifier.
    #[error("unknown lint rule or category: {0}")]
    UnknownRule(String),
    /// An invalid threshold.
    #[error("invalid threshold for lint rule: {0}")]
    InvalidThreshold(String),
}

impl LintConfig {
    /// Parses either a lint table or a complete `jux.toml` document.
    ///
    /// # Errors
    /// Returns an error for malformed TOML, invalid settings, or unknown selectors.
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let value: toml::Value = toml::from_str(text)?;
        let section = value
            .get("lint")
            .or_else(|| value.get("workspace").and_then(|w| w.get("lint")));
        let cfg: Self = match section {
            Some(section) => section.clone().try_into()?,
            None if value.get("preset").is_some()
                || value.get("select").is_some()
                || value.get("ignore").is_some()
                || value.get("rules").is_some() =>
            {
                value.try_into()?
            }
            None => Self::default(),
        };
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validates selectors and thresholds.
    ///
    /// # Errors
    /// Returns an error when a selector is unknown or a threshold is zero.
    pub fn validate(&self) -> Result<(), ConfigError> {
        for selector in self.select.iter().chain(&self.ignore) {
            if !rules().iter().any(|r| matches_selector(selector, r)) {
                return Err(ConfigError::UnknownRule(selector.clone()));
            }
        }
        for (code, setting) in &self.rules {
            if !rules().iter().any(|r| r.code == code) {
                return Err(ConfigError::UnknownRule(code.clone()));
            }
            if setting.max() == Some(0) {
                return Err(ConfigError::InvalidThreshold(code.clone()));
            }
        }
        Ok(())
    }

    pub(crate) fn level(&self, meta: &RuleMeta) -> RuleLevel {
        let mut enabled = meta.min_preset.is_some_and(|p| self.preset >= p);
        if self.select.iter().any(|s| matches_selector(s, meta)) {
            enabled = true;
        }
        if self.ignore.iter().any(|s| matches_selector(s, meta)) {
            enabled = false;
        }
        self.rules.get(meta.code).map_or(
            if enabled {
                meta.default_level
            } else {
                RuleLevel::Allow
            },
            RuleSetting::level,
        )
    }
}
fn matches_selector(selector: &str, meta: &RuleMeta) -> bool {
    selector == meta.code
        || meta
            .code
            .split_once('/')
            .is_some_and(|(category, _)| selector == category)
}
