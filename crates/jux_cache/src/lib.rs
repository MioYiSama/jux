//! Cross-process coordination and atomic filesystem cache primitives.

mod argfile;
mod build_store;
mod cas;
mod link;
mod lock;
mod modulepath;
mod paths;
mod staging;

pub mod rkyv_cache;

pub use argfile::{format_argfile_token, write_argfile};
pub use build_store::BuildStore;
pub use cas::CasStore;
pub use link::materialize_executable_link;
pub use lock::{FileLockGuard, with_single_flight};
pub use modulepath::materialize_modulepath_jar;
pub use paths::{JuxDirs, io_error_with_path};
pub use staging::StagingDir;
