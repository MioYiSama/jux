//! Phase 0 contract verification spikes for `jux`.
//!
//! This crate hosts two narrow, self-contained prototypes designed to lock down
//! the four core invariants from `docs/architecture/00-core-contracts.md`
//! before building the full Java parser or build system:
//!
//! - [`spike_a`]: Salsa incremental early-cutoff (`file_decl_shape` vs
//!   `file_source_map` separation) and snapshot consistency under declaration
//!   index drift.
//! - [`spike_b`]: Strictly ordered heterogeneous `CompilationView` JSON
//!   round-trip, `ActionKey` + `PublicAbiFingerprint` (including `ConstantValue`
//!   propagation), conservative `CachePolicy` for unknown APTs, and JEP 247
//!   platform API views validated against real `javac`.

pub mod spike_a;
pub mod spike_b;
