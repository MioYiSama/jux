//! Parser throughput and allocation benchmarks for full and Chameleon parses.

use std::fmt::Write as _;

use divan::{AllocProfiler, Bencher, black_box};
use jux_syntax::{ParseMode, parse};

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

fn main() {
    divan::main();
}

fn fixture() -> String {
    let mut src = String::with_capacity(16 * 1024);
    src.push_str(
        r"package com.acme.bench;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Optional;

/**
 * Synthetic order service used to measure parser throughput and heap allocations.
 * It exercises imports, fields, constructors, loops, switch expressions and generics.
 */
public final class OrderService {
    private final List<String> audit = new ArrayList<>();
    private final Map<String, Integer> totals;
    private int processed;

    public OrderService(Map<String, Integer> totals) {
        this.totals = totals;
    }
",
    );
    for i in 0..17 {
        writeln!(
            src,
            r#"
    /** Processes synthetic order batch {i} and records audit details. */
    public Optional<String> processOrder{i}(String orderId, List<String> items, int priority) {{
        if (orderId == null || orderId.isEmpty()) {{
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
        totals.merge(orderId, subtotal, Integer::sum);
        return Optional.of(switch (priority) {{
            case 0 -> "low:" + orderId;
            case 1 -> "normal:" + orderId;
            default -> "high:" + orderId + ":" + subtotal;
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

#[divan::bench(args = ["full", "chameleon"])]
fn parse_class(bencher: Bencher<'_, '_>, mode: &str) {
    let src = fixture();
    let mode = match mode {
        "full" => ParseMode::Full,
        _ => ParseMode::Chameleon,
    };
    bencher.bench_local(|| black_box(parse(black_box(src.as_str()), mode)));
}
