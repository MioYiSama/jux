//! XML bounds for untrusted Maven metadata.

use jux_maven::{MavenError, RawPom};

const MAX_XML_DEPTH: usize = 128;
const MAX_XML_NODES: usize = 100_000;

fn nested_xml(depth: usize) -> String {
    let mut xml = String::from("<project><artifactId>a</artifactId>");
    for _ in 1..depth {
        xml.push_str("<a>");
    }
    for _ in 1..depth {
        xml.push_str("</a>");
    }
    xml.push_str("</project>");
    xml
}

fn sibling_xml(count: usize) -> String {
    let mut xml = String::with_capacity(64 + count * 4);
    xml.push_str("<project><artifactId>a</artifactId>");
    for _ in 0..count {
        xml.push_str("<a/>");
    }
    xml.push_str("</project>");
    xml
}

#[test]
fn xml_nesting_limit_is_enforced_at_boundary() {
    let artifact = RawPom::parse(&nested_xml(MAX_XML_DEPTH)).expect("depth at limit parses");
    assert_eq!(artifact.artifact, "a");
    let error =
        RawPom::parse(&nested_xml(MAX_XML_DEPTH + 1)).expect_err("nesting over limit must fail");
    assert!(
        matches!(&error, MavenError::Invalid(message) if message.contains("nesting limit")),
        "unexpected error: {error:?}"
    );
}

#[test]
fn xml_node_limit_is_enforced_at_boundary() {
    let artifact =
        RawPom::parse(&sibling_xml(MAX_XML_NODES - 2)).expect("node count at limit parses");
    assert_eq!(artifact.artifact, "a");
    let error = RawPom::parse(&sibling_xml(MAX_XML_NODES - 1))
        .expect_err("node count over limit must fail");
    assert!(
        matches!(&error, MavenError::Invalid(message) if message.contains("node limit")),
        "unexpected error: {error:?}"
    );
}

#[test]
fn valid_complex_and_malformed_xml_remain_distinct() {
    let valid = "<project xmlns=\"http://maven.apache.org/POM/4.0.0\"><artifactId>a</artifactId><properties><demo><![CDATA[1.0]]></demo></properties></project>";
    assert_eq!(
        RawPom::parse(valid).expect("complex XML parses").artifact,
        "a"
    );
    for malformed in [
        "<project><artifactId>a</artifactId>",
        "<project></project></project>",
        "<project><artifactId>a</artifactId></project",
        "<project><artifactId>a&bogus;</artifactId></project>",
    ] {
        let error = RawPom::parse(malformed).expect_err("malformed XML must fail");
        assert!(
            matches!(error, MavenError::Invalid(_)),
            "unexpected error for {malformed}: {error:?}"
        );
    }
}
