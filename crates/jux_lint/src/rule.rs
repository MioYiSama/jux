//! Stable rule descriptions and default policies.

use serde::{Deserialize, Serialize};

/// Broad class of a lint rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RuleCategory {
    /// Definite correctness problems.
    Correctness,
    /// Likely mistakes.
    Suspicious,
    /// Code style.
    Style,
    /// Complexity limits.
    Complexity,
    /// Opt-in restrictions.
    Restriction,
    /// Null-safety findings.
    Nullness,
    /// Value-class identity findings.
    Valhalla,
}

/// Analysis needed to evaluate a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleTier {
    /// Syntax-only rule.
    Syntax,
    /// Rule requiring semantic analysis.
    Semantic,
}

/// Built-in rule selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum LintPreset {
    /// Definite correctness rules only.
    Minimal,
    /// Common high-confidence rules.
    #[default]
    Recommended,
    /// Additional style and complexity rules.
    Strict,
}

/// Configured severity of a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleLevel {
    /// Disable the rule.
    Allow,
    /// Report informational diagnostics.
    Info,
    /// Report warnings.
    Warn,
    /// Report errors.
    Error,
}

/// Public metadata for a lint rule.
#[derive(Debug, Clone, Copy)]
pub struct RuleMeta {
    /// Analysis tier required by the rule.
    pub tier: RuleTier,
    /// Stable rule identifier.
    pub code: &'static str,
    /// Rule category.
    pub category: RuleCategory,
    /// Default severity when enabled.
    pub default_level: RuleLevel,
    /// First preset containing the rule, or none for opt-in rules.
    pub min_preset: Option<LintPreset>,
    /// Short human-readable description.
    pub summary: &'static str,
    /// Equivalent Checkstyle module names.
    pub checkstyle_aliases: &'static [&'static str],
    /// Equivalent javac suppression names.
    pub javac_lint_aliases: &'static [&'static str],
}

macro_rules! rule {
    ($code:literal, $category:ident, $level:ident, $preset:expr, $summary:literal, [$($check:literal),*], [$($javac:literal),*]) => {
        RuleMeta { tier: RuleTier::Syntax, code: $code, category: RuleCategory::$category, default_level: RuleLevel::$level, min_preset: $preset, summary: $summary, checkstyle_aliases: &[$($check),*], javac_lint_aliases: &[$($javac),*] }
    };
}
macro_rules! semantic_rule {
    ($code:literal, $category:ident, $level:ident, $preset:expr, $summary:literal) => {
        semantic_rule!($code, $category, $level, $preset, $summary, [])
    };
    ($code:literal, $category:ident, $level:ident, $preset:expr, $summary:literal, [$($check:literal),*]) => {
        RuleMeta {
            tier: RuleTier::Semantic,
            code: $code,
            category: RuleCategory::$category,
            default_level: RuleLevel::$level,
            min_preset: $preset,
            summary: $summary,
            checkstyle_aliases: &[$($check),*],
            javac_lint_aliases: &[],
        }
    };
}
use LintPreset::{Minimal, Recommended, Strict};
static RULES: &[RuleMeta] = &[
    semantic_rule!(
        "style/unused-import",
        Style,
        Warn,
        Some(Recommended),
        "Unused import",
        ["UnusedImports"]
    ),
    semantic_rule!(
        "style/unused-local",
        Style,
        Warn,
        Some(Strict),
        "Unused local variable"
    ),
    semantic_rule!(
        "style/unused-method",
        Style,
        Warn,
        Some(Strict),
        "Unused private or package-private method"
    ),
    semantic_rule!(
        "nullness/nullable-dereference",
        Nullness,
        Error,
        Some(Recommended),
        "Nullable dereference"
    ),
    semantic_rule!(
        "nullness/nullable-assignment",
        Nullness,
        Error,
        Some(Recommended),
        "Nullable assignment"
    ),
    semantic_rule!(
        "nullness/redundant-null-check",
        Nullness,
        Warn,
        Some(Strict),
        "Redundant null check"
    ),
    semantic_rule!(
        "correctness/unclosed-resource",
        Correctness,
        Warn,
        Some(Recommended),
        "Unclosed resource"
    ),
    semantic_rule!(
        "correctness/incompatible-collection-arg",
        Correctness,
        Warn,
        Some(Recommended),
        "Incompatible collection argument"
    ),
    semantic_rule!(
        "correctness/optional-get-without-is-present",
        Correctness,
        Warn,
        Some(Recommended),
        "Optional access without presence check"
    ),
    semantic_rule!(
        "correctness/ignored-return-value",
        Correctness,
        Warn,
        Some(Recommended),
        "Ignored return value"
    ),
    semantic_rule!(
        "correctness/equals-hashcode-mismatch",
        Correctness,
        Warn,
        Some(Recommended),
        "Equals and hashCode mismatch"
    ),
    semantic_rule!(
        "suspicious/reference-equality",
        Suspicious,
        Warn,
        Some(Recommended),
        "Reference equality on value types"
    ),
    semantic_rule!(
        "valhalla/identity-lock-on-value-class",
        Valhalla,
        Error,
        Some(Recommended),
        "Identity lock on value class"
    ),
    semantic_rule!(
        "valhalla/identity-sensitive-value-class",
        Valhalla,
        Error,
        Some(Recommended),
        "Identity-sensitive operation on value class"
    ),
    rule!(
        "correctness/self-assignment",
        Correctness,
        Error,
        Some(Minimal),
        "Assignment to itself",
        [],
        []
    ),
    rule!(
        "correctness/self-comparison",
        Correctness,
        Error,
        Some(Minimal),
        "Comparison with itself",
        [],
        []
    ),
    rule!(
        "correctness/float-nan-comparison",
        Correctness,
        Error,
        Some(Minimal),
        "Comparison with NaN",
        [],
        []
    ),
    rule!(
        "correctness/return-in-finally",
        Correctness,
        Error,
        Some(Minimal),
        "Return in finally",
        [],
        ["finally"]
    ),
    rule!(
        "correctness/throw-in-finally",
        Correctness,
        Error,
        Some(Minimal),
        "Throw in finally",
        [],
        ["finally"]
    ),
    rule!(
        "correctness/jump-in-finally",
        Correctness,
        Error,
        Some(Minimal),
        "Jump in finally",
        [],
        ["finally"]
    ),
    rule!(
        "correctness/division-by-zero-literal",
        Correctness,
        Error,
        Some(Minimal),
        "Division by zero literal",
        [],
        ["divzero"]
    ),
    rule!(
        "correctness/string-literal-equality",
        Correctness,
        Error,
        Some(Minimal),
        "Reference equality with string literal",
        ["StringLiteralEquality"],
        []
    ),
    rule!(
        "correctness/duplicate-branch-condition",
        Correctness,
        Error,
        Some(Minimal),
        "Repeated branch condition",
        [],
        []
    ),
    rule!(
        "correctness/impossible-shift-amount",
        Correctness,
        Error,
        Some(Minimal),
        "Out-of-range shift amount",
        [],
        []
    ),
    rule!(
        "correctness/instantiating-boxed-primitive",
        Correctness,
        Error,
        Some(Minimal),
        "Boxed primitive constructor",
        [],
        ["removal"]
    ),
    rule!(
        "suspicious/empty-catch-block",
        Suspicious,
        Warn,
        Some(Recommended),
        "Empty catch block",
        ["EmptyCatchBlock"],
        ["empty"]
    ),
    rule!(
        "suspicious/switch-fallthrough",
        Suspicious,
        Warn,
        Some(Recommended),
        "Switch fallthrough",
        ["FallThrough"],
        ["fallthrough"]
    ),
    rule!(
        "suspicious/missing-switch-default",
        Suspicious,
        Warn,
        Some(Recommended),
        "Missing switch default",
        ["MissingSwitchDefault"],
        []
    ),
    rule!(
        "suspicious/default-not-last",
        Suspicious,
        Warn,
        Some(Recommended),
        "Default branch is not last",
        ["DefaultComesLast"],
        []
    ),
    rule!(
        "suspicious/missing-control-braces",
        Suspicious,
        Warn,
        Some(Recommended),
        "Control statement lacks braces",
        ["NeedBraces"],
        []
    ),
    rule!(
        "suspicious/confusing-octal-literal",
        Suspicious,
        Warn,
        Some(Recommended),
        "Confusing octal literal",
        ["AvoidOctalLiterals"],
        []
    ),
    rule!(
        "suspicious/lowercase-long-suffix",
        Suspicious,
        Warn,
        Some(Recommended),
        "Lowercase long suffix",
        ["UpperEll"],
        []
    ),
    rule!(
        "suspicious/assignment-in-condition",
        Suspicious,
        Warn,
        Some(Recommended),
        "Assignment in condition",
        ["InnerAssignment"],
        []
    ),
    rule!(
        "suspicious/empty-control-body",
        Suspicious,
        Warn,
        Some(Recommended),
        "Empty control body",
        ["EmptyStatement"],
        ["empty"]
    ),
    rule!(
        "suspicious/equals-without-hashcode",
        Suspicious,
        Warn,
        Some(Recommended),
        "Equals without hashCode",
        ["EqualsHashCode"],
        []
    ),
    rule!(
        "suspicious/finalize-declaration",
        Suspicious,
        Warn,
        Some(Recommended),
        "Finalize declaration",
        ["NoFinalizer"],
        []
    ),
    rule!(
        "suspicious/double-brace-initialization",
        Suspicious,
        Warn,
        Some(Recommended),
        "Double brace initialization",
        ["AvoidDoubleBraceInitialization"],
        []
    ),
    rule!(
        "style/duplicate-import",
        Style,
        Warn,
        Some(Recommended),
        "Duplicate import",
        ["RedundantImport"],
        []
    ),
    rule!(
        "style/java-lang-import",
        Style,
        Warn,
        Some(Recommended),
        "Redundant java.lang import",
        ["RedundantImport"],
        []
    ),
    rule!(
        "style/same-package-import",
        Style,
        Warn,
        Some(Recommended),
        "Import from same package",
        ["RedundantImport"],
        []
    ),
    rule!(
        "style/redundant-modifier",
        Style,
        Warn,
        Some(Recommended),
        "Redundant modifier",
        ["RedundantModifier"],
        []
    ),
    rule!(
        "style/modifier-order",
        Style,
        Warn,
        Some(Recommended),
        "Modifier order",
        ["ModifierOrder"],
        []
    ),
    rule!(
        "style/c-style-array-declarator",
        Style,
        Warn,
        Some(Recommended),
        "C-style array declarator",
        ["ArrayTypeStyle"],
        []
    ),
    rule!(
        "style/unnecessary-semicolon",
        Style,
        Warn,
        Some(Recommended),
        "Unnecessary semicolon",
        [
            "UnnecessarySemicolonAfterOuterTypeDeclaration",
            "UnnecessarySemicolonInTryWithResources"
        ],
        []
    ),
    rule!(
        "style/explicit-diamond-type-args",
        Style,
        Warn,
        Some(Recommended),
        "Explicit diamond type arguments",
        [],
        []
    ),
    rule!(
        "style/redundant-boolean-literal",
        Style,
        Warn,
        Some(Recommended),
        "Redundant boolean literal",
        ["SimplifyBooleanExpression", "SimplifyBooleanReturn"],
        []
    ),
    rule!(
        "style/multiple-variable-declarations",
        Style,
        Warn,
        Some(Strict),
        "Multiple variable declarations",
        ["MultipleVariableDeclarations"],
        []
    ),
    rule!(
        "style/one-top-level-type",
        Style,
        Warn,
        Some(Strict),
        "Multiple top-level types",
        ["OneTopLevelClass"],
        []
    ),
    rule!(
        "style/type-naming-convention",
        Style,
        Warn,
        Some(Strict),
        "Type naming convention",
        ["TypeName"],
        []
    ),
    rule!(
        "style/member-and-local-naming-convention",
        Style,
        Warn,
        Some(Strict),
        "Member and local naming convention",
        [
            "MemberName",
            "LocalVariableName",
            "MethodName",
            "ParameterName"
        ],
        []
    ),
    rule!(
        "complexity/cyclomatic-complexity",
        Complexity,
        Warn,
        Some(Strict),
        "Cyclomatic complexity",
        ["CyclomaticComplexity"],
        []
    ),
    rule!(
        "complexity/too-many-parameters",
        Complexity,
        Warn,
        Some(Strict),
        "Too many parameters",
        ["ParameterNumber"],
        []
    ),
    rule!(
        "complexity/deep-nesting",
        Complexity,
        Warn,
        Some(Strict),
        "Excessive nesting",
        ["NestedIfDepth", "NestedForDepth", "NestedTryDepth"],
        []
    ),
    rule!(
        "complexity/method-too-long",
        Complexity,
        Warn,
        Some(Strict),
        "Method too long",
        ["MethodLength"],
        []
    ),
    rule!(
        "restriction/avoid-star-import",
        Restriction,
        Warn,
        None,
        "Wildcard import",
        ["AvoidStarImport"],
        []
    ),
    rule!(
        "restriction/no-system-print",
        Restriction,
        Warn,
        None,
        "System output",
        [],
        []
    ),
];

/// Returns the complete registry in stable order.
pub fn rules() -> &'static [RuleMeta] {
    RULES
}
