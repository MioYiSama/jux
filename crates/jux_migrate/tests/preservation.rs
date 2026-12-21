//! Preservation and import-order migration behavior.

use std::path::Path;

use jux_fmt::{FormatOptions, ImportGroup};
use jux_migrate::migrate;
use toml::Value;

#[test]
fn preserves_comments_and_workspace_lint_while_mapping_custom_order() {
    let xml = r#"<module name="Checker"><module name="TreeWalker">
      <module name="CustomImportOrder"><property name="customImportOrderRules" value="STATIC, STANDARD_JAVA_PACKAGE, THIRD_PARTY_PACKAGE"/></module>
      <module name="EmptyCatchBlock"/>
    </module></module>"#;
    let existing = "# team settings\n[workspace.lint] # policy\npreset = \"strict\" # do not discard\n\n[other] # keep order\nvalue = 42\n";
    let report = migrate(xml, None, Some(existing)).expect("valid configuration");
    assert!(report.config.contains("# team settings"));
    assert!(report.config.contains("[workspace.lint] # policy"));
    assert!(
        report
            .config
            .contains("preset = \"strict\" # do not discard")
    );
    assert!(report.config.contains("[other] # keep order"));
    let parsed: Value = toml::from_str(&report.config).expect("valid TOML");
    assert!(parsed.get("lint").is_none());
    assert_eq!(
        parsed["workspace"]["lint"]["preset"].as_str(),
        Some("strict")
    );
    assert_eq!(
        parsed["workspace"]["lint"]["rules"]["suspicious/empty-catch-block"].as_str(),
        Some("error")
    );
    let opts = FormatOptions::from_jux_toml_str(&report.config, Path::new("jux.toml"))
        .expect("valid formatter options");
    assert_eq!(
        opts.import_order,
        vec![
            ImportGroup::Static,
            ImportGroup::Prefix("java".into()),
            ImportGroup::Prefix("javax".into()),
            ImportGroup::Wildcard,
            ImportGroup::Module
        ]
    );
    assert!(
        report
            .unmapped_modules
            .iter()
            .any(|name| name == "CustomImportOrder")
    );
    assert!(
        report.config.contains("[workspace.lint.rules]"),
        "{}",
        report.config
    );
    assert!(!report.config.contains("rules = {"), "{}", report.config);
}

#[test]
fn writes_multiline_lint_rules_table_and_preserves_existing_comments() {
    let xml = r#"<module name="Checker"><module name="TreeWalker"><module name="UnusedImports"/></module></module>"#;
    let existing = "# keep heading\n[lint] # keep lint header\npreset = \"strict\" # keep preset\n\n[other]\nvalue = 42 # keep value\n";
    let report = migrate(xml, None, Some(existing)).expect("valid configuration");
    for expected in [
        "# keep heading",
        "[lint] # keep lint header",
        "preset = \"strict\" # keep preset",
        "[other]",
        "value = 42 # keep value",
    ] {
        assert!(
            report.config.contains(expected),
            "missing {expected:?}: {}",
            report.config
        );
    }
    let header = report
        .config
        .lines()
        .position(|line| line == "[lint.rules]")
        .expect("multi-line rules table header");
    let rule = report
        .config
        .lines()
        .position(|line| line == "\"style/unused-import\" = \"error\"")
        .expect("rule on its own line");
    assert!(header < rule, "{}", report.config);
    assert!(!report.config.contains("rules = {"), "{}", report.config);
    let parsed: Value = toml::from_str(&report.config).expect("valid TOML");
    assert_eq!(parsed["lint"]["preset"].as_str(), Some("strict"));
    assert_eq!(
        parsed["lint"]["rules"]["style/unused-import"].as_str(),
        Some("error")
    );
    assert_eq!(parsed["other"]["value"].as_integer(), Some(42));
}

#[test]
fn extends_inline_lint_without_creating_a_standard_table() {
    let xml = r#"<module name="Checker"><module name="TreeWalker"><module name="UnusedImports"/></module></module>"#;
    let existing = "[workspace]\nlint = { preset = \"strict\" } # retained\n";
    let report = migrate(xml, None, Some(existing)).expect("valid inline lint table");
    assert!(report.config.contains("# retained"));
    let parsed: Value = toml::from_str(&report.config).expect("valid TOML");
    assert_eq!(
        parsed["workspace"]["lint"]["preset"].as_str(),
        Some("strict")
    );
    assert_eq!(
        parsed["workspace"]["lint"]["rules"]["style/unused-import"].as_str(),
        Some("error")
    );
}

#[test]
fn merges_into_inline_lint_rules_without_shadowing_existing_rules() {
    let xml = r#"<module name="Checker"><module name="TreeWalker"><module name="EmptyCatchBlock"/><module name="AvoidStarImport"/></module></module>"#;
    let existing = "[workspace]\nlint = { preset = \"strict\", rules = { \"suspicious/empty-catch-block\" = \"allow\" } } # retained\n";
    let report = migrate(xml, None, Some(existing)).expect("valid inline table");
    let parsed: Value = toml::from_str(&report.config).expect("valid TOML");
    assert_eq!(
        parsed["workspace"]["lint"]["rules"]["suspicious/empty-catch-block"].as_str(),
        Some("allow")
    );
    assert_eq!(
        parsed["workspace"]["lint"]["rules"]["restriction/avoid-star-import"].as_str(),
        Some("error")
    );
    assert!(report.config.contains("# retained"));
}
