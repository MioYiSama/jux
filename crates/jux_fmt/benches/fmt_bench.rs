//! Formatter throughput and allocation benchmarks for cold and reused sessions.

use std::fmt::Write as _;

use divan::{AllocProfiler, Bencher, black_box};
use jux_fmt::{FormatOptions, FormatSession};

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

/// Number of files formatted per benchmark iteration, matching one batch wave.
const ITERATIONS: usize = 10;

fn main() {
    divan::main();
}

fn fixture() -> String {
    let mut src = String::with_capacity(12 * 1024);
    src.push_str(
        r"package com.acme.bench;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Optional;

/**
 * Synthetic invoice service used to measure formatter throughput and arena reuse.
 * The body intentionally mixes wrapped calls, comments and control flow.
 */
public final class InvoiceService {
    // Retained audit trail for synthetic invoices.
    private final List<String> audit = new ArrayList<>();
    private final Map<String, Integer> totals;
    private int processed;

    public InvoiceService(Map<String, Integer> totals) {
        this.totals = totals;
    }
",
    );
    for i in 0..10 {
        writeln!(
            src,
            r#"
    /** Computes a formatted invoice summary for synthetic batch {i}. */
    public Optional<String> summarize{i}(String invoiceId, List<String> items, int priority) {{
        if (invoiceId == null || invoiceId.isEmpty()) {{
            return Optional.empty();
        }}
        int subtotal = 0;
        for (String item : items) {{
            if (item != null && !item.isBlank()) {{
                subtotal += item.length() * (priority + {i});
                audit.add(item);
            }}
        }}
        processed++;
        totals.merge(invoiceId, subtotal, Integer::sum);
        return Optional.of(switch (priority) {{
            case 0 -> "low:" + invoiceId;
            case 1 -> "normal:" + invoiceId;
            default -> "high:" + invoiceId + ":" + subtotal;
        }});
    }}
"#
        )
        .expect("write synthetic Java fixture");
    }
    src.push_str(
        r"
    public int processedCount() {
        return processed;
    }

    public List<String> auditTrail() {
        return List.copyOf(audit);
    }
}
",
    );
    src
}

#[divan::bench(args = ["cold", "reused"])]
fn format_batch(bencher: Bencher<'_, '_>, mode: &str) {
    let src = fixture();
    let options = FormatOptions::default();
    if mode == "cold" {
        bencher.bench_local(|| {
            for _ in 0..ITERATIONS {
                let mut session = FormatSession::new();
                black_box(session.format(black_box(src.as_str()), &options));
            }
        });
        return;
    }
    let mut session = FormatSession::new();
    bencher.bench_local(|| {
        for _ in 0..ITERATIONS {
            black_box(session.format(black_box(src.as_str()), &options));
        }
    });
}
