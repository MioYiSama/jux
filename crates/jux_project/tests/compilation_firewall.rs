//! Regression tests for the Layer 2 compilation firewall.

/// Crates from Layer 3 and above that `jux_project` must never depend on.
const FORBIDDEN_DEPENDENCIES: &[&str] = &[
    "jux_sema",
    "jux_db",
    "jux_hir",
    "jux_types",
    "jux_lsp",
    "jux_fmt",
    "jux_lint",
];

fn declares_dependency(manifest: &str, name: &str) -> bool {
    manifest.lines().any(|line| {
        let line = line.trim();
        let Some(rest) = line.strip_prefix(name) else {
            return false;
        };
        let rest = rest.trim_start();
        rest.starts_with('.') || rest.starts_with('=')
    })
}

#[test]
fn project_manifest_does_not_cross_the_compilation_firewall() {
    let manifest = include_str!("../Cargo.toml");
    for dependency in FORBIDDEN_DEPENDENCIES {
        assert!(
            !declares_dependency(manifest, dependency),
            "jux_project must not depend on {dependency}"
        );
    }
}
