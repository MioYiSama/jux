# `jux.lock` v1 Specification

`jux.lock` is a deterministic, cross-platform lockfile, with v1 frozen in jux 1.0. It pins:

- Dependency package versions, artifact checksums, and sources;
- **Ordered** search paths for each Workspace module across compile, runtime, test, and annotation processor roles;
- Cross-platform (Linux/macOS/Windows x x86_64/aarch64) module path differences and platform-specific artifacts;
- The canonical manifest hash used to detect whether the lockfile is stale.

Application projects and Workspace roots should commit a single `jux.lock`.

## Top-Level Structure

```toml
version = 1
resolver = "pubgrub"                         # "pubgrub" | "maven-compat"
manifest-hash = "sha256:<64 lowercase hex>"  # jux-manifest-canonical-v2

[[package]]
...
[[module]]
...
# Present only when platform-sensitive and that platform's paths differ from baseline:
# [[platform."macos-aarch64"]]
# id = "..."
```

| Field | Type | Description |
| :--- | :--- | :--- |
| `version` | Integer | Must be `1`. Any other value is rejected immediately: `version: unsupported lockfile version <n>`. |
| `resolver` | String | Resolver that produced the graph: `pubgrub` or `maven-compat`. |
| `manifest-hash` | String | `sha256:` + 64 lowercase hex digits, using `jux-manifest-canonical-v2` (see below). Invalid format fails with `manifest-hash: expected sha256:<64 lowercase hex>`. |
| `[[package]]` | Array of tables | External package records. May be omitted or empty. |
| `[[module]]` | Array of tables | Search-path records for each Workspace module. May be omitted or empty. |
| `[platform.<os-arch>]` | Table | Written only when a platform's module paths differ from baseline; values are arrays of `LockModule`, serialized in TOML as `[[platform."macos-aarch64"]]` (array of tables). |

**Strictness**: Unknown keys are rejected at every level (`deny_unknown_fields`). Misspelling a field or writing an unfrozen field in v1 fails parsing; this is part of the frozen contract. Missing optional fields in older lockfiles fall back to defaults for compatibility.

**Sorting**: When saved, `[[package]]` is sorted lexicographically by `(group, artifact, version, id)`, and `[[module]]` and each platform's module list are sorted by `id`. However, all ordered path lists inside each module are **never reordered**.

## `[[package]]`

| Field | Type | Required | Description |
| :--- | :--- | :--- | :--- |
| `id` | String | Yes | Stable package identifier, typically `group:artifact:version`. |
| `group` | String | Yes | Maven group. |
| `artifact` | String | Yes | Maven artifact. |
| `version` | String | Yes | Selected version. |
| `source` | String | Yes | Repository URL (e.g., `https://repo.maven.apache.org/maven2`) or local source `system:<path>`. |
| `repository_id` | String | No | Repository ID used for credential lookup. |
| `artifacts` | Array of tables | No (default `[]`) | Concrete download/verification entries (`LockArtifact`). |
| `dependencies` | Array of strings | No | Ordered list of direct dependency `id` values. |

### `LockArtifact`

| Field | Type | Required | Description |
| :--- | :--- | :--- | :--- |
| `ext` | String | Yes | File extension, e.g., `jar`, `pom`. |
| `classifier` | String | No | Maven classifier (e.g., `sources`, `osx-aarch_64`). |
| `logical_filename` | String | No | Original logical filename (preserves automatic module names and tool-visible names when the physical CAS path differs). |
| `source` | String | No | Repository URL or `system:<path>` overriding `[[package]].source`. |
| `repository_id` | String | No | Credential repository ID for this artifact's source. |
| `url` | String | No | Gradle variant file URL (relative to the component identified by `coordinate`); when restoring an entry with `url`, both `coordinate` and `logical_filename` must also be present. |
| `coordinate` | String | No | Target coordinate owning the Gradle variant file (`group:artifact:version`, used when different from the package coordinate). |
| `os` | String | No | Platform restriction: `linux`, `macos`, or `windows`. |
| `arch` | String | No | Platform restriction: `x86_64` or `aarch64` (see mapping table for Maven architecture aliases). |
| `sha256` | String | Yes | 64 lowercase hex SHA-256 digits. Canonical serialization omits the prefix; the parser also accepts legacy `sha256:` prefixes and normalizes them to unprefixed lowercase hex. Invalid values fail. |
| `size` | Integer | Yes | File size in bytes. |
| `optional` | Boolean | No (default `false`) | Whether this is an optional downloadable file (e.g., `sources`). |

When serialized, optional fields with value `None` and `optional = false` are omitted.

## `[[module]]` and Path Reference Syntax

`LockModule` stores the ordered dependency references for a module in each scope:

| Field | Description |
| :--- | :--- |
| `id` | Workspace module ID. |
| `compile` | Ordered compile classpath / modulepath references (expanded by role). |
| `runtime` | Runtime path. |
| `test_compile` | Test compile path. |
| `test_runtime` | Test runtime path. |
| `processor` | Annotation processor path. |

Reference syntax (matched in order):

- `module:<id>`: references another module in the same Workspace;
- `pkg:<id>`: references an external package, where `<id>` is the full `[[package]].id` (typically `group:artifact:version`);
- `pkg:<id>:<classifier>`: references an external artifact with a classifier (the classifier is appended after the full package id, separated by `:`);
- Artifact selection suffix (after `@`):
  - Current frozen format: `@v1:<digest>:<hex-ext>:<hex-filename>`, where `<digest>` is a 64-character lowercase SHA-256 digest, and `<hex-ext>` and `<hex-filename>` are lowercase hex encodings of the extension and logical filename respectively;
  - Legacy compatibility: `@<digest>` (64-character lowercase hex digest, matched by digest).

Example:

```toml
[[module]]
id = "com.example:app"
compile = [
  "pkg:org.slf4j:slf4j-api:2.0.16@v1:<64hex>:<hex-ext>:<hex-filename>",
  "module:com.example:common",
]
runtime = []
test_compile = ["pkg:org.junit.jupiter:junit-jupiter-api:5.11.4@v1:<64hex>:<hex-ext>:<hex-filename>"]
test_runtime = []
processor = []
```

- Resolving a reference matches `[[package]].artifacts` by digest and verifies the CAS contents; both the digest and file must exist and match.
- List order is the exact order seen by the compiler and runtime. `[[module]]` entries may be sorted by `id`, but path list order inside a module must never be reordered.

## Multi-Platform Matrix and Fallback

The six frozen platform keys:

```text
linux-x86_64
linux-aarch64
macos-x86_64
macos-aarch64
windows-x86_64
windows-aarch64
```

- **Baseline**: Fixed to `linux-x86_64`. Resolution first computes the baseline module paths and artifacts. Only if resolution encounters platform-sensitive conditions (POMs containing `${os.detected.*}`, or profiles activated by OS/architecture) does it solve the remaining five platforms individually. When completely insensitive, only the baseline is emitted and all platforms share the same `[[module]]` entries and artifacts without `os`/`arch`.
- **Platform diffs**: When platform-sensitive, the other five platforms are solved separately; `[platform.<key>]` is written only when that platform's `LockModule` list differs from baseline.
- **Artifact sharing**: When platform-sensitive, an artifact available on all six platforms omits `os`/`arch`; an artifact available only on a subset of platforms is split into entries tagged with `os` and `arch` (`os` uses `linux` / `macos` / `windows`; `arch` uses `x86_64` / `aarch64`).
- **Unknown-platform fallback**: If `platform` is non-empty when reading but the current `os-arch` key is absent, the reader falls back to baseline `[[module]]`. Baseline must therefore remain valid for any unlisted platform (frozen in v1 for compatibility).
- When `platform` is omitted, all platforms share the single `[[module]]` list.

### Platform Key and Maven Naming Mapping

Mapping between the six lockfile platform keys and Maven `os.detected.*` properties:

| Lockfile key | Lockfile `os` / `arch` | Maven `os.detected.name` | Maven `os.detected.arch` | Maven `os.detected.classifier` |
| :--- | :--- | :--- | :--- | :--- |
| `linux-x86_64` | `linux` / `x86_64` | `linux` | `x86_64` | `linux-x86_64` |
| `linux-aarch64` | `linux` / `aarch64` | `linux` | `aarch_64` | `linux-aarch_64` |
| `macos-x86_64` | `macos` / `x86_64` | `osx` | `x86_64` | `osx-x86_64` |
| `macos-aarch64` | `macos` / `aarch64` | `osx` | `aarch_64` | `osx-aarch_64` |
| `windows-x86_64` | `windows` / `x86_64` | `windows` | `x86_64` | `windows-x86_64` |
| `windows-aarch64` | `windows` / `aarch64` | `windows` | `aarch_64` | `windows-aarch_64` |

Additional rules:

- The Maven property `os.detected.name` normalizes `macos` to `osx`. `os.detected.arch` normalizes `x86_64`/`amd64` to `x86_64`, `aarch64`/`arm64` to `aarch_64`, and `x86`/`i686` to `x86_32`. OS/architecture profile activation also accepts aliases such as `amd64` and `arm64`.
- The Maven architecture `x86_32`, which is outside the six-platform matrix, does not appear in lockfile `os`/`arch` fields or platform keys; it only appears in interpolated POM properties.
- The lockfile `classifier` field stores the original classifier declared by the Maven dependency (such as `osx-aarch_64` for native artifacts). Common classifier names match `os.detected.classifier` in the table above, but they are not synthesized—they come from POM or Gradle metadata.

## `manifest-hash` and `jux-manifest-canonical-v2`

The format of `manifest-hash` is fixed to `sha256:<64 lowercase hex>`, using the algorithm identifier `jux-manifest-canonical-v2`. Within v1, neither the domain string nor the digest input order may change; any change must bump the lockfile `version`.

Inputs included in the digest:

- The root manifest's `resolver` name (`pubgrub` / `maven-compat`);
- Root manifest `[[repositories]]` fields: `id`, `url`, `releases`, `snapshots`;
- Shared `[workspace.dependencies]` declarations;
- The ordered module list: module relative path (`/`-separated), module ID, `package.group` / `name` / `version`, module-local `repositories`, `compile.release`, `compile.target`;
- All six dependency tables: `dependencies`, `provided-dependencies`, `runtime-dependencies`, `test-dependencies`, `annotation-processors`, `boms`; for each entry: `version`, `classifier`, `ext`, `exclusions`, `optional`, `workspace`, `path` (entries with `workspace = true` are expanded to their full declaration on the module before hashing).

**Excluded from the digest** (changing these does not invalidate the lockfile):

- `package.description`, `package.license`, `package.main`;
- `compile.source`, `compile.encoding`, `compile.parameters`, `compile.args`;
- `toolchain`, `sources`, `test`, `tasks`, `fmt`, `lint`;
- `cache` and `extra-inputs` on dependency entries;
- The `workspace.members` / `workspace.exclude` pattern lists themselves (they affect the digest only through the expanded module set);
- The `[workspace.boms]` table itself (not hashed directly; it affects the digest only through BOM declarations inherited via `workspace = true` into a module's `boms` table);
- Lockfile-internal fields such as `package.source`, `repository_id`, and `url`.

Freshness behavior: commands such as `jux lock`, `sync`, and `build` compare `manifest-hash` in the lockfile against the value computed from the current manifest; a mismatch marks the lockfile as stale. Non-`--locked` resolution flows re-solve and write back a new lockfile; commands requiring a fresh lockfile (such as `--locked` and `jux tree`) fail with `` jux.lock is absent or stale; run `jux lock` ``. `--offline` does not silently use a stale lockfile.

## Source Replay, Verification, and Credentials

- **Artifact source**: If `artifact.source` is present, it overrides `[[package]].source`; otherwise the package-level `source` is used.
- **`repository_id` selection**: If an artifact has a `source` override, only `artifact.repository_id` is used. Otherwise, `artifact.repository_id` is checked first, falling back to `package.repository_id`. If both are absent, the runtime uses `locked` as a temporary repository ID for credential lookup; regenerating the lockfile to record the exact `repository_id` is recommended.
- **`system:` source**: When `source` starts with `system:`, the local path is read directly and ingested into the CAS without network access.
- **Verification**: Downloading or restoring an artifact verifies its SHA-256 against the CAS; verification failure rejects the artifact. `optional` is boolean metadata on an artifact (`false` is omitted when serialized), for example for artifacts tied to optional dependencies. During `jux sync`, every artifact visible to the current host (including `optional = true`) is downloaded and verified; `jux build --offline` requires artifacts actually needed by resolution to already be cached.
- **Offline**: Under `--offline`, any artifact missing from the CAS fails immediately.
- **Credentials**: Lockfiles never store credentials. At runtime, credentials are resolved by `repository_id` from `JUX_REPO_<ID>_TOKEN` / `JUX_REPO_<ID>_USERNAME` + `JUX_REPO_<ID>_PASSWORD`, `$JUX_CONFIG_HOME/credentials.toml` (`0600`), or the read-only fallback `~/.m2/settings.xml`.

## Forward Compatibility Policy

- Lockfile `version` must be `1`; reading `version = 2` or any other value fails immediately. Any future incompatible change must bump `version`.
- Unknown keys are rejected at every level in v1; do not manually add fields to a v1 lockfile.
- Older lockfiles (missing optional fields, or artifact digests with a `sha256:` prefix) can still be read and are normalized when saved.
- Lockfiles should be generated by `jux lock` / `jux sync` rather than edited by hand; run `jux lock` to refresh them.

## Complete Example

```toml
version = 1
resolver = "maven-compat"
manifest-hash = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

[[package]]
id = "org.slf4j:slf4j-api:2.0.16"
group = "org.slf4j"
artifact = "slf4j-api"
version = "2.0.16"
source = "https://repo.maven.apache.org/maven2"
repository_id = "central"
artifacts = [
  { ext = "jar", sha256 = "0242793aee6dfc6c9e06f6b26e9c4f6a0d2a4f5e0a6a8e7db8c2a1f0e9d8c7b6", size = 69412 },
  { ext = "jar", classifier = "sources", optional = true, sha256 = "8b1e210000000000000000000000000000000000000000000000000000000000", size = 84102 },
]
dependencies = []

[[package]]
id = "io.netty:netty-transport-native-epoll:4.1.115.Final"
group = "io.netty"
artifact = "netty-transport-native-epoll"
version = "4.1.115.Final"
source = "https://repo.maven.apache.org/maven2"
artifacts = [
  { ext = "jar", sha256 = "a12bc90000000000000000000000000000000000000000000000000000000000", size = 148204 },
  { ext = "jar", classifier = "linux-x86_64", os = "linux", arch = "x86_64", sha256 = "77de100000000000000000000000000000000000000000000000000000000000", size = 41288 },
  { ext = "jar", classifier = "osx-aarch_64", os = "macos", arch = "aarch64", sha256 = "31fe900000000000000000000000000000000000000000000000000000000000", size = 40912 },
]
dependencies = [
  "io.netty:netty-common:4.1.115.Final",
  "io.netty:netty-transport:4.1.115.Final",
]

[[module]]
id = "com.example:app"
compile = [
  "pkg:org.slf4j:slf4j-api:2.0.16@v1:0242793aee6dfc6c9e06f6b26e9c4f6a0d2a4f5e0a6a8e7db8c2a1f0e9d8c7b6:6a6172:736c66346a2d6170692d322e302e31362e6a6172",
]
runtime = []
test_compile = []
test_runtime = []
processor = []
```

> Digests and hex segments in the example above are for format illustration only; actual values are generated by `jux lock`. The value of the `platform` table is an array of `LockModule`, serialized in TOML as `[[platform."macos-aarch64"]]` (array of tables).
