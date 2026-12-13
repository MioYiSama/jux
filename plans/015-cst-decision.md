# Declaration index CST experiment

Decision: GO

Recommend Chameleon for further design review only for the tested subset: simple method declarations and overloads with primitive or simple named types, a qualified call with an integer literal, body-only edits, and identifier mapping. This does not authorize a production switch or establish Java semantic correctness.

Reproduce from the repository root:

```sh
cargo test --locked -p jux_spikes --test spike_a_cst cutoff_ -- --nocapture
cargo test --locked -p jux_spikes --test spike_a_cst
cargo test --locked -p jux_spikes --test spike_a
```

| Parse mode | Body-only caller executions | Position-coupled control executions | Signature-change caller executions |
|---|---:|---:|---:|
| Full | 0 | 1 | 1 |
| Chameleon | 0 | 1 | 1 |

Both modes preserve the tested declaration shapes and exact source text, map names through UTF-8 trivia, shift the second method's identifier by 500 lines, and either retain the old snapshot's original name and range or cancel it during insertion. The new revision resolves the shifted ordinal and range. Chameleon uses lazy method blocks; the caller block is inflated for the experiment.

The resolver deliberately covers only the fixture's single integer-literal argument, not Java overload resolution, scopes, generics, annotations, malformed code, or arbitrary types. This experiment measures query execution counts rather than latency, does not assess incremental parser reuse, and does not establish the full engine's concurrency or performance contracts. The minimal-parser Spike A remains a differential control.
