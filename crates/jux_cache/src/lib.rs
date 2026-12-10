//! Cross-process coordination and atomic filesystem cache primitives.

mod cas;
mod link;
mod lock;
mod paths;
mod staging;

pub use cas::CasStore;
pub use link::materialize_executable_link;
pub use lock::{FileLockGuard, with_single_flight};
pub use paths::JuxDirs;
pub use staging::StagingDir;
