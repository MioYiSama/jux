//! Checkstyle and `EditorConfig` migration round trips.

use std::path::Path;

use jux_fmt::{FormatOptions, IndentStyle, LineEnding};
use jux_migrate::migrate;
use toml::Value;

#[test]
fn merges_sources_and_round_trips_formatter_settings() {
    let xml = r#"<?xml version="1.0"?>
<!DOCTYPE module SYSTEM "https://checkstyle.org/dtds/configuration_1_3.dtd">
<module name="Checker">
  <module name="LineLength"><property name="max" value="120"/></module>
  <module name="TreeWalker">
    <module name="EmptyCatchBlock"><property name="severity" value="warning"/></module>
    <module name="UnusedImports"/>
    <module name="WhitespaceAround"/>
  </module>
</module>"#;
    let editor = "root = true\n[*.java]\nindent_style = tab\nindent_size = 3\nend_of_line = crlf\nmax_line_length = 90\n[*.xml]\nindent_size = 7\n";
    let existing = "[fmt]\nline-width = 88\n# existing rule settings\n[lint.rules]\n\"suspicious/empty-catch-block\" = \"allow\" # keep allow\n[other]\nvalue = 42\n";
    let report = migrate(xml, Some(editor), Some(existing)).expect("valid input");
    assert!(report.config.contains("# existing rule settings"));
    assert!(
        report
            .config
            .contains("\"suspicious/empty-catch-block\" = \"allow\" # keep allow")
    );
    let opts = FormatOptions::from_jux_toml_str(&report.config, Path::new("jux.toml"))
        .expect("formatter can read result");
    assert_eq!(opts.line_width, 88);
    assert_eq!(opts.indent_width, 3);
    assert_eq!(opts.indent_style, IndentStyle::Tabs);
    assert_eq!(opts.line_ending, LineEnding::Crlf);
    let config: Value = toml::from_str(&report.config).expect("TOML round trip");
    assert_eq!(config["other"]["value"].as_integer(), Some(42));
    assert_eq!(
        config["lint"]["rules"]["suspicious/empty-catch-block"].as_str(),
        Some("allow")
    );
    assert_eq!(
        config["lint"]["rules"]["style/unused-import"].as_str(),
        Some("error")
    );
    assert!(
        !report
            .unmapped_modules
            .iter()
            .any(|name| name == "UnusedImports")
    );
    assert!(
        report
            .covered_by_fmt
            .iter()
            .any(|name| name == "WhitespaceAround")
    );
}

#[test]
fn maps_unused_imports_alias_and_severity() {
    let cases = [
        ("UnusedImports", "error", "error"),
        ("UnusedImportsCheck", "warning", "warn"),
        ("UnusedImports", "info", "info"),
        ("UnusedImports", "ignore", "allow"),
    ];
    for (module, severity, level) in cases {
        let xml = format!(
            r#"<module name="Checker"><module name="TreeWalker"><module name="{module}"><property name="severity" value="{severity}"/></module></module></module>"#
        );
        let report = migrate(&xml, None, None).expect("valid Checkstyle XML");
        assert!(
            report.unmapped_modules.is_empty(),
            "{module} severity {severity}: {:?}",
            report.unmapped_modules
        );
        assert!(
            report.covered_by_fmt.is_empty(),
            "{module}: {:?}",
            report.covered_by_fmt
        );
        assert!(report.config.contains("[lint.rules]"), "{}", report.config);
        assert!(!report.config.contains("rules = {"), "{}", report.config);
        let config: Value = toml::from_str(&report.config).expect("valid TOML");
        assert_eq!(
            config["lint"]["rules"]["style/unused-import"].as_str(),
            Some(level),
            "{module} severity {severity}"
        );
    }
}

#[test]
fn reports_unsupported_options_and_refuses_external_entities() {
    let xml = r#"<module name="Checker"><module name="LineLength"><property name="max" value="100"/><property name="ignorePattern" value="^import"/></module><module name="JavadocMethod"/></module>"#;
    let report = migrate(xml, None, None).expect("valid XML");
    assert!(
        report
            .unmapped_modules
            .iter()
            .any(|name| name == "LineLength")
    );
    assert!(
        report
            .unmapped_modules
            .iter()
            .any(|name| name == "JavadocMethod")
    );
    let malicious = r#"<!DOCTYPE module [<!ENTITY secret SYSTEM "file:///etc/passwd">]><module name="&secret;"/>"#;
    assert!(migrate(malicious, None, None).is_err());
    assert!(
        migrate(
            "<module name=\"Checker\"><module name=\"Broken\"></module>",
            None,
            None
        )
        .is_err()
    );
}

fn assert_classified_only(list: &[String], other: &[String], module: &str) {
    assert!(
        list.iter().any(|name| name == module),
        "expected {module} in {list:?}"
    );
    assert!(
        !other.iter().any(|name| name == module),
        "{module} must not appear in both classifications: {other:?}"
    );
}

#[test]
fn complete_checkstyle_format_modules_are_covered_by_fmt() {
    let xml = r#"<module name="Checker">
  <module name="LineLength"><property name="max" value="120"/></module>
  <module name="Indentation">
    <property name="basicOffset" value="2"/>
    <property name="lineWrappingIndentation" value="4"/>
  </module>
  <module name="FileTabCharacter"/>
</module>"#;
    let report = migrate(xml, None, None).expect("valid Checkstyle XML");
    let config: Value = toml::from_str(&report.config).expect("valid TOML");
    assert_eq!(config["fmt"]["line-width"].as_integer(), Some(120));
    assert_eq!(config["fmt"]["indent-width"].as_integer(), Some(2));
    assert_eq!(
        config["fmt"]["continuation-indent-width"].as_integer(),
        Some(4)
    );
    assert_eq!(config["fmt"]["indent-style"].as_str(), Some("spaces"));
    for module in ["LineLength", "Indentation", "FileTabCharacter"] {
        assert_classified_only(&report.covered_by_fmt, &report.unmapped_modules, module);
    }
}

#[test]
fn default_checkstyle_format_module_options_are_complete() {
    let xml = r#"<module name="Checker">
  <module name="LineLength"/>
  <module name="Indentation"/>
  <module name="FileTabCharacter"/>
</module>"#;
    let report = migrate(xml, None, None).expect("valid Checkstyle XML");
    let config: Value = toml::from_str(&report.config).expect("valid TOML");
    assert_eq!(config["fmt"]["line-width"].as_integer(), Some(80));
    assert_eq!(config["fmt"]["indent-width"].as_integer(), Some(4));
    assert_eq!(
        config["fmt"]["continuation-indent-width"].as_integer(),
        Some(4)
    );
    for module in ["LineLength", "Indentation", "FileTabCharacter"] {
        assert_classified_only(&report.covered_by_fmt, &report.unmapped_modules, module);
    }
}

#[test]
fn invalid_or_unknown_checkstyle_format_options_are_unmapped() {
    let cases = [
        (
            "LineLength",
            r#"<module name="LineLength"><property name="max" value="abc"/></module>"#,
        ),
        (
            "LineLength",
            r#"<module name="LineLength"><property name="max" value="120"/><property name="ignorePattern" value="^import"/></module>"#,
        ),
        (
            "Indentation",
            r#"<module name="Indentation"><property name="basicOffset" value="0"/></module>"#,
        ),
        (
            "Indentation",
            r#"<module name="Indentation"><property name="forceStrictCondition" value="true"/></module>"#,
        ),
        (
            "FileTabCharacter",
            r#"<module name="FileTabCharacter"><property name="unknownOption" value="value"/></module>"#,
        ),
        (
            "LineLength",
            r#"<module name="LineLength"><property name="max" value="120"/><property name="severity" value="bogus"/></module>"#,
        ),
        (
            "Indentation",
            r#"<module name="Indentation"><property name="basicOffset" value="2"/><property name="severity" value="bogus"/></module>"#,
        ),
    ];
    for (module, body) in cases {
        let xml = format!(r#"<module name="Checker">{body}</module>"#);
        let report = migrate(&xml, None, None).expect("valid Checkstyle XML");
        assert_classified_only(&report.unmapped_modules, &report.covered_by_fmt, module);
    }
}
