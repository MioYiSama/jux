//! Java compilation views from experimental project files and external build tools.

pub mod completeness;
pub mod discover;
pub mod explain;
pub mod model;
pub mod sync;

mod gradle_export;
mod maven_export;
mod native;
