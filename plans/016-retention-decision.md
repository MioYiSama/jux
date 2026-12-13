# Local cache inventory experiment

Inventory: GO
Deletion: BLOCKED

Proceed only to design a read-only inventory. Reproduce with `cargo test --locked -p jux_cache --test prune_dry_run`. The fixture uses a disposable cache, not a user's home. Two scans returned identical reports; independent path, kind, modification-time and byte-digest snapshots stayed unchanged. Link targets and installed JDKs were excluded. Disappearing and renamed entries produced partial reports with no candidates.

Sample dry run on Unix, with an injected clock of 100 and a strict age threshold of 10:

```text
category          files    logical bytes
build/v2             26              405
build/v1              1                3
build/unknown         1                3
cas                   1                3
locks                10                4
staging               1                5
metadata              1                4
runtime               1                2
modulepath            1                3
jdk-index             1                3
unknown               2                6
total                46              441
hypothetical: 1 snapshot, 46 logical bytes; retained: 395 logical bytes
```

Each complete fixture snapshot has 5 payload bytes, a 32-byte digest and a 9-byte marker. One of nine snapshots lacks its marker. File sizes count directory entries, not reclaimable blocks: the hard-linked alias counts twice, and sparse files and reflinks can also mislead. The scanner does not read contents or establish integrity. Non-Unix platforms conservatively retain everything when link counts are unavailable.

An explicit last-use ledger would record reads that mtime misses, but adds writes, coordination, and crash recovery; batching reduces write amplification at the cost of stale evidence. Wall clocks can move backwards. Retain future timestamps, missing history, ties at the threshold, incomplete entries, shared files, unknown ownership, busy entries, pins, legacy formats and all JARs. The experiment injects idle, reference and last-use facts that the product does not yet maintain. A persistent lock file is not a live lease.

Deletion needs a complete set of offline roots and references, trustworthy access history, a writer/reader lease protocol, and atomic revalidation against renames and link substitutions. A metadata-only traversal cannot prove those conditions. No deletion command or automatic pruning is authorized.
