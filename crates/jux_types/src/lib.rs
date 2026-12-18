//! Incremental Java body inference and flow-sensitive semantic diagnostics.

mod body_check;
mod infer_jls18;
mod interner;
mod overload;
mod relation;
mod ty;

pub use body_check::{
    BodyDiagnostic, BodyInferenceResult, MethodSignature, Nullness, contained_subtype, infer_body,
};
pub use interner::{ClassFlavor, TypeId, TypeInterner, TypeKind, WildcardBound};
