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
    let existing = "[fmt]\nline-width = 88\n[lint.rules]\n\"suspicious/empty-catch-block\" = \"allow\"\n[other]\nvalue = 42\n";
    let report = migrate(xml, Some(editor), Some(existing)).expect("valid input");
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
    assert!(
        report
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
