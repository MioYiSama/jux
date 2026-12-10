//! Single-file Java syntax linting, suppression, and guarded automatic fixes.

mod config;
mod context;
mod engine;
mod fixer;
mod rule;
mod rules;
mod suppression;

pub use config::{ConfigError, LintConfig, RuleSetting};
pub use engine::{LintEngine, LintSession};
pub use fixer::{FixPolicy, FixResult};
pub use rule::{LintPreset, RuleCategory, RuleLevel, RuleMeta, rules};
