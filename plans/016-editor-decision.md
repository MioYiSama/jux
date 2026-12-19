# Read-only editor experiment decision

## Request contract

A private single writer owns the analysis host and document overlays. Each request captures a snapshot, the workspace and environment epochs, document identity, open generation and version. The worker calls `try_analyze`, returns plain values or cancellation, and drops the snapshot before delivery. The owner publishes only if the epochs and document identity, generation and version still match; any document change conservatively invalidates all pending replies. Close/reopen cannot revive a reply even if the client reuses a version number. The environment is fixed in this experiment; incrementing its separate epoch simulates invalidation, not a real reload policy. Cancellation is represented but an in-flight cancellation budget and race are not measured here.

Input positions are zero-based UTF-16 and invalid positions (including a surrogate interior) and unknown documents are rejected. Source destinations and diagnostic ranges are converted using their destination revision's index. Binary destinations retain class and signature metadata, not invented source positions, but binary navigation was not exercised. This is a partial detached model: local read-only queries are permitted, with no global edits or claim of completeness. The experiment does not remove a closed file from the analysis host; a production adapter must define closed-file and disk refresh semantics.

## Parity

For the tested two-file detached fixture with equivalent compiler settings, an isolated saved copy checked by `jux check --format json --preset minimal` matched the overlay session's sorted `(filename, code, severity, UTF-8 start, UTF-8 end)` compiler diagnostics, including a nonempty `type/incompatible-assignment` error. The test also compares UTF-16 coordinates. The original workspace bytes remained unchanged. This is not complete CLI or LSP parity: configured lint behavior, fixes, other projects and toolchains, and binary navigation were not covered.

## Measurements

One debug-profile run on Darwin arm64, Temurin 21.0.13.1 and Gradle 9.9.4 measured worker analysis (not end-to-end transport latency): cold diagnostics 2.872542 ms, repeated diagnostics 1.162542 ms. These single samples are illustrative, not benchmarks or percentiles. Cumulative `InferBody` executions were 0 initially, 1 after cold and repeated requests, 1 immediately before and after the preceding body edit, and 1 immediately before versus 2 after the public signature edit. The body-edit observation concerns the caller request; it does not measure checking the edited file itself.

## Decision

**No-go for adding transport now.** The tested boundary rejected every deliberately delayed stale reply and resolved the exact source identifier both before and after the body edit; zero stale replies and exact tested targets are prerequisites for any future go, not sufficient proof of product readiness. Resolve environment refresh and closed-file handling, cancellation budgets, complete configured lint parity, binary navigation, real editor integration and native platform validation first. Broader workload and end-to-end latency measurements are also needed.
