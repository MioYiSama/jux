# Workspace refresh decision

## Contract

A single writer owns the project model, path-keyed disk contents and unsaved overlays. A refresh event carries changed paths and an event generation; the writer resolves impacts, constructs a new immutable environment and replays overlays last, remapping file IDs by path. Publish only if the event still matches the latest generation; workers use read-only snapshots and results are accepted only for their matching generation. Keep old snapshots immutable or cancel and drain their workers before replacement. Never modify bytes in a mapped archive; atomically replace a closed temporary file instead.

Build-system notifications, archive and configuration changes must trigger rediscovery. Use content identity or authoritative notifications, not timestamps alone; a same-stamp disk notification must still be considered. Detect classpath ordering as well as archive contents, and account for inherited Lombok configuration including creation and removal. An unknown impact set requires a full rebuild. A failed reload must be reported as stale or partial, not silently presented as a current successful generation. Overlay ownership remains with the writer, independent of any host lifetime. JDK replacement requires a fresh physical archive cache and a new environment; it is not exercised by this experiment.

## Measurements

On Darwin 27.2.0, arm64, Temurin 21.0.13.1+2, the focused test compared a cold oracle with both policies for five alternating same-path archive replacements, classpath reordering, and child configuration creation/removal with a new sibling. Each also includes initialization and an extra archive reset before reordering. The experiment measures construction plus synchronous semantic observation, not user-visible latency; times vary and are not budgets.

| Independent modules | Policy | Host constructions | Files registered | `InferBody` executions | Elapsed |
|---:|---|---:|---:|---:|---:|
| 1 | full | 11 | 35 | 33 | 44.6 ms |
| 1 | selective | 12 | 25 | 23 | 31.6 ms |
| 16 | full | 11 | 200 | 198 | 115.3 ms |
| 16 | selective | 27 | 40 | 38 | 81.9 ms |

Selective construction counts include initial construction of each independent host, so they are not directly equivalent to whole-workspace generations. Registration and inference counts are actual work; elapsed time includes both rebuild and observation. The test does not separately measure cancellation or worker-draining costs, and no concurrent workload is simulated. The existing cutoff/cancellation gate covers the current snapshot behavior, not its cost.

## Decision

Prefer whole-host replacement initially. Both synthetic cases saved registrations and inference, but these timings are not a representative editor workload or sufficient evidence of an end-to-end latency benefit. Group replacement adds dependency-closure maintenance, more hosts, cross-group visibility constraints, and publication coordination. Revisit it only with representative end-to-end measurements including cancellation, worker draining and re-registration.

This experiment replaces entire connected groups and preserves unrelated hosts. It does not change archive inputs in a live database or demonstrate fine-grained per-query invalidation; in particular, the binary lookup query does not depend on a physical archive identity input. Results therefore do not justify selective Salsa invalidation.

## Open questions

- How should notification debounce and failed reload status be exposed to editor clients?
- How will build model changes identify all consumers and archive-sharing groups, including unknown impacts?
- How costly are cancellation, draining, overlay replay and re-registration in real workspaces?
- Review same-stamp disk notifications, JDK replacement, and native Windows archive replacement separately; this test does not establish their correctness.
