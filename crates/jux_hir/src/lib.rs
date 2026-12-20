//! Position-independent Java symbols, name lookup and method-local HIR.

mod body;
#[expect(
    clippy::needless_pass_by_value,
    reason = "Salsa bytecode memo keys must own their strings"
)]
mod bytecode;
mod nameres;
#[allow(missing_docs)] // Salsa's interned handles expose generated accessors.
mod symbol;

pub use body::{
    BodyHir, BodySourceMap, ExprId, LocalId, PatId, StmtId, TypeRefId, expanded_file,
    lower_body_hir,
};
pub use bytecode::{
    bytecode_class_data, bytecode_class_lookup, method_descriptor, module_import_candidates,
    platform_supertype_exists,
};
pub use nameres::{
    ImportFact, binary_declaration, declaration_diagnostics, header_type, import_usage,
    package_exists, resolve_class, resolve_class_at, resolve_in_class,
};
pub use symbol::{
    BodyId, BytecodeId, ClassId, EnumConstantId, FieldId, MethodId, Symbol, TypeParamId,
};
