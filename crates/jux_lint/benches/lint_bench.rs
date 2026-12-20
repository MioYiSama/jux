//! Syntax lint latency and allocation benchmarks for default and all-rule runs.

use divan::{AllocProfiler, Bencher, black_box};
use jux_base::FileId;
use jux_lint::{LintConfig, LintEngine, LintPreset, LintSession, rules};
use std::fmt::Write as _;

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

fn main() {
    divan::main();
}

fn fixture() -> String {
    let mut src = String::with_capacity(32 * 1024);
    src.push_str(
        r"package com.acme.bench;

import java.util.ArrayList;
import java.util.List;

/**
 * Synthetic service containing common lint findings for benchmark coverage.
 */
public class LintTarget {
    private final List<String> items = new ArrayList<>();
    private String label;
",
    );
    for i in 0..12 {
        let _ = write!(
            src,
            r#"
    public boolean process{i}(String input, List<String> values) {{
        if (input == "") {{
            return false;
        }}
        if (input == null) {{
            return true;
        }}
        try {{
            for (String value : values) {{
                if (value != null) {{
                    items.add(value.trim());
                }}
            }}
        }} catch (Exception e) {{
            System.out.println(e);
        }}
        String joined = "" + input + label + {i};
        if (joined.length() > 10) {{
            return true;
        }}
        return false;
    }}
"#,
        );
    }
    src.push_str("}\n");
    src
}

#[divan::bench(args = ["recommended", "all"])]
fn lint_class(bencher: Bencher<'_, '_>, mode: &str) {
    let src = fixture();
    let config = match mode {
        "all" => LintConfig {
            preset: LintPreset::Strict,
            select: rules().iter().map(|rule| rule.code.to_owned()).collect(),
            ..LintConfig::default()
        },
        _ => LintConfig::default(),
    };
    let engine = LintEngine::new(&config);
    let file = FileId::new(0);
    bencher.bench_local(|| {
        let mut session = LintSession::new();
        black_box(engine.lint(&mut session, file, black_box(src.as_str())));
    });
}
