use std::str::FromStr;

use crate::{JdkError, Result};

/// A vendor, version and release-channel constraint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolchainRequest {
    /// Requested vendor, if specified.
    pub vendor: Option<String>,
    /// Version prefix.
    pub version: String,
    /// Whether early-access releases are requested.
    pub early_access: bool,
}

impl FromStr for ToolchainRequest {
    type Err = JdkError;

    fn from_str(input: &str) -> Result<Self> {
        let input = input.trim();
        let input = input.strip_prefix('+').unwrap_or(input);
        let aliases = [
            ("temurin", "temurin"),
            ("corretto", "corretto"),
            ("zulu", "zulu"),
            ("graalvm", "graalvm"),
            ("openjdk", "openjdk"),
        ];
        let mut vendor = None;
        let mut version = input;
        for (name, canonical) in aliases {
            if let Some(rest) = input
                .strip_prefix(name)
                .and_then(|s| s.strip_prefix('-').or_else(|| s.strip_prefix('@')))
            {
                vendor = Some(canonical.to_owned());
                version = rest;
                break;
            }
        }
        for (suffix, canonical) in [
            ("-tem", "temurin"),
            ("-amzn", "corretto"),
            ("-zulu", "zulu"),
            ("-graal", "graalvm"),
            ("-open", "openjdk"),
        ] {
            if let Some(rest) = version.strip_suffix(suffix) {
                vendor = Some(canonical.to_owned());
                version = rest;
                break;
            }
        }
        // Java 8 release files and .java-version sometimes use the legacy 1.8 prefix.
        version = normalize_version(version);
        let (comparison, early_access) = version
            .strip_suffix("-ea")
            .map_or((version, version.contains("-ea+")), |base| (base, true));
        let numeric = comparison.split_once("-ea+").map_or_else(
            || valid_version(comparison),
            |(base, build)| valid_version(base) && digits(build),
        );
        if !numeric {
            return Err(JdkError::Invalid(format!(
                "invalid JDK specification: {input}"
            )));
        }
        Ok(Self {
            vendor,
            version: comparison.to_owned(),
            early_access,
        })
    }
}

impl ToolchainRequest {
    pub(crate) fn matches(&self, vendor: &str, version: &str, channel: &str) -> bool {
        self.vendor
            .as_deref()
            .is_none_or(|v| v.eq_ignore_ascii_case(vendor))
            && self.early_access == channel.eq_ignore_ascii_case("ea")
            && normalize_version(version)
                .strip_prefix(self.version.as_str())
                .is_some_and(|rest| {
                    rest.is_empty()
                        || rest.starts_with('.')
                        || rest.starts_with('+')
                        || rest.starts_with('_')
                        || rest.starts_with('-')
                })
    }
}

fn digits(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_version(version: &str) -> bool {
    let (base, build) = version
        .split_once('+')
        .map_or((version, None), |(base, build)| (base, Some(build)));
    base.split(['.', '_']).all(digits) && build.is_none_or(digits)
}

fn normalize_version(version: &str) -> &str {
    if version == "1.8" || version.starts_with("1.8.") || version.starts_with("1.8_") {
        &version[2..]
    } else {
        version
    }
}

pub(crate) fn version_key(version: &str) -> Vec<u64> {
    normalize_version(version)
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|s| s.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::ToolchainRequest;

    #[test]
    fn recognizes_legacy_multi_component_and_ea_requests() {
        for (input, vendor, version, channel) in [
            ("+1.8", "temurin", "8.0.492+9", "ga"),
            ("8", "temurin", "1.8.0_392", "ga"),
            ("corretto@21.0.5", "corretto", "21.0.5.10.1", "ga"),
            ("21.0.5-tem", "temurin", "21.0.5+11", "ga"),
            ("openjdk-28-ea+27", "openjdk", "28-ea+27", "ea"),
            ("28-ea-open", "openjdk", "28-ea+27", "ea"),
        ] {
            let request: ToolchainRequest = input.parse().expect("valid toolchain request");
            assert!(request.matches(vendor, version, channel), "{input}");
            assert!(
                !request.matches(vendor, version, if channel == "ga" { "ea" } else { "ga" }),
                "{input}"
            );
        }
        for input in ["+", "++21", "21..5", "21+", "21-ea+bad"] {
            assert!(input.parse::<ToolchainRequest>().is_err(), "{input}");
        }
        let request: ToolchainRequest = "openjdk-28-ea+27".parse().expect("exact EA request");
        assert!(!request.matches("openjdk", "28-ea+28", "ea"));
    }
}
