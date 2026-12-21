//! Lint rule selection and configuration parsing.

use crate::rule::{LintPreset, RuleLevel, RuleMeta, rules};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

/// Per-rule severity and optional numeric threshold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

#[derive(Deserialize)]
#[serde(untagged)]
enum RuleSettingDe {
    Level(RuleLevel),
    Options(RuleOptions),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleOptions {
    level: RuleLevel,
    #[serde(default)]
    max: Option<usize>,
}

impl<'de> Deserialize<'de> for RuleSetting {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Ok(match RuleSettingDe::deserialize(deserializer)? {
            RuleSettingDe::Level(level) => Self::Level(level),
            RuleSettingDe::Options(RuleOptions { level, max }) => Self::Options { level, max },
        })
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_settings_accept_tables_and_strings() {
        let config = LintConfig::from_toml(
            "[lint.rules]\n'correctness/self-comparison' = { level = 'warn', max = 2 }\n'suspicious/lowercase-long-suffix' = 'error'\n",
        )
        .expect("valid rule settings");
        let comparison = &config.rules["correctness/self-comparison"];
        assert_eq!(comparison.level(), RuleLevel::Warn);
        assert_eq!(comparison.max(), Some(2));
        let suffix = &config.rules["suspicious/lowercase-long-suffix"];
        assert_eq!(suffix.level(), RuleLevel::Error);
        assert_eq!(suffix.max(), None);
    }

    #[test]
    fn rule_settings_reject_unknown_and_missing_keys() {
        for rules in [
            "'correctness/self-comparison' = { level = 'warn', max_value = 2 }",
            "'correctness/self-comparison' = { level = 'warn', typo = 1 }",
            "'correctness/self-comparison' = { max = 2 }",
        ] {
            let text = format!("[lint.rules]\n{rules}\n");
            let error = LintConfig::from_toml(&text).expect_err("malformed rule setting must fail");
            assert!(matches!(error, ConfigError::Toml(_)), "{text}: {error}");
        }
    }
}
