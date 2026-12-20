//! Position-independent Java declaration shapes and their source locations.
mod extract;
mod index;
mod mmap_pack;
mod store;

pub use extract::extract;
pub use index::{
    AnnotatedTarget, ClassOrigin, IdentifierFilter, PackageMember, StubIndex, SymbolCandidate,
};
pub use mmap_pack::{StubPack, pack_key};
pub use store::StubStore;

use jux_base::{LineIndex, Utf8Offset, Utf8Range};
use rkyv::{Archive, Deserialize, Serialize};

/// Kind of declared Java type.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub enum TypeKind {
    /// Class declaration.
    #[default]
    Class,
    /// Record declaration.
    Record,
    /// Enum declaration.
    Enum,
    /// Interface declaration.
    Interface,
    /// Annotation interface.
    Annotation,
    /// Implicit compact compilation unit class.
    Compact,
}
/// Kind of compilation unit.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub enum CompilationUnitKind {
    /// Ordinary source file.
    #[default]
    Ordinary,
    /// Compact source file.
    Compact,
    /// Module descriptor.
    Module,
}
/// Import declaration without source coordinates.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct ImportDeclShape {
    /// Qualified path without wildcard suffix.
    pub path: String,
    /// Static import.
    pub is_static: bool,
    /// On-demand import.
    pub wildcard: bool,
    /// Module import.
    pub is_module: bool,
}
/// A formal parameter.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct ParamShape {
    /// Parameter name.
    pub name: String,
    /// Source type.
    pub ty: String,
    /// Declaration annotations.
    pub annotations: Vec<String>,
    /// Variable arity parameter.
    pub varargs: bool,
}
/// A JVM type-use annotation and its target path.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct TypeAnnotationShape {
    /// JVM target type tag.
    pub target_type: u8,
    /// Target-specific bytes.
    pub target: Vec<u8>,
    /// JVM type path entries.
    pub path: Vec<(u8, u8)>,
    /// Annotation text or descriptor.
    pub annotation: String,
}
/// A field or record component.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct FieldDeclShape {
    /// Field name.
    pub name: String,
    /// Source type.
    pub ty: String,
    /// Space-separated modifiers.
    pub modifiers: String,
    /// Declaration annotations.
    pub annotations: Vec<String>,
    /// Type-use annotations.
    pub type_annotations: Vec<TypeAnnotationShape>,
    /// Index of initializer body, if present.
    pub body: Option<u32>,
    /// Literal initializer, when present.
    pub constant: Option<String>,
}
/// A method, constructor, or annotation element.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct MethodDeclShape {
    /// Method name.
    pub name: String,
    /// Return type, empty for constructors.
    pub return_type: String,
    /// Formal parameters.
    pub params: Vec<ParamShape>,
    /// Space-separated modifiers.
    pub modifiers: String,
    /// Declaration annotations.
    pub annotations: Vec<String>,
    /// Type-use annotations.
    pub type_annotations: Vec<TypeAnnotationShape>,
    /// Generic parameter declarations.
    pub type_params: Vec<String>,
    /// Declared exception types.
    pub throws: Vec<String>,
    /// Index of method body.
    pub body: Option<u32>,
    /// Whether this is a constructor.
    pub constructor: bool,
    /// Annotation element default value.
    pub default_value: Option<String>,
    /// Explicit receiver parameter.
    pub receiver: Option<ParamShape>,
}
/// Type declaration and its members.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct TypeDeclShape {
    /// Simple name.
    pub name: String,
    /// Space-separated modifiers.
    pub modifiers: String,
    /// Declaration annotations.
    pub annotations: Vec<String>,
    /// Type-use annotations.
    pub type_annotations: Vec<TypeAnnotationShape>,
    /// Extended types.
    pub extends: Vec<String>,
    /// Implemented interfaces.
    pub implements: Vec<String>,
    /// Permitted subtypes.
    pub permits: Vec<String>,
    /// Fields in declaration order.
    pub fields: Vec<FieldDeclShape>,
    /// Methods in declaration order.
    pub methods: Vec<MethodDeclShape>,
    /// Record components.
    pub components: Vec<FieldDeclShape>,
    /// Enum constant names.
    pub enum_constants: Vec<String>,
    /// Declaration kind.
    pub kind: TypeKind,
    /// Generic parameter declarations.
    pub type_params: Vec<String>,
    /// Enclosing type index, if nested.
    pub parent: Option<u32>,
}
/// Position-independent declarations of a source file.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct FileDeclShape {
    /// Compilation unit kind.
    pub kind: CompilationUnitKind,
    /// Package name.
    pub package: Option<String>,
    /// Imports in source order.
    pub imports: Vec<ImportDeclShape>,
    /// Module declaration text, if any.
    pub module: Option<String>,
    /// Types in preorder.
    pub types: Vec<TypeDeclShape>,
    /// Indices of top-level types.
    pub top_level_types: Vec<u32>,
    /// Type owner of each body, in body-anchor order.
    pub body_owners: Vec<u32>,
    /// Whether declaration syntax contains error nodes.
    pub has_syntax_errors: bool,
}
/// Source locations for a declaration.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct DeclSpan {
    /// Name token range.
    pub name_range: Utf8Range,
    /// Complete declaration range including trivia.
    pub full_range: Utf8Range,
    /// Declaration range excluding surrounding trivia.
    pub declaration_range: Utf8Range,
    /// Immediately preceding documentation comment, when present.
    pub javadoc_range: Option<Utf8Range>,
}
/// Position and owner of an independently processed body.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct BodyAnchor {
    /// Full green-node start offset, including trivia.
    pub base: Utf8Offset,
    /// Enclosing type index.
    pub owner: u32,
    /// Method index, if this is a method body.
    pub method: Option<u32>,
    /// Field index, if this is an initializer.
    pub field: Option<u32>,
}
/// Presentation-only locations corresponding to a declaration shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclSourceMap {
    /// Line and character coordinate index for this source file.
    pub line_index: LineIndex,
    /// Type declaration spans.
    pub type_spans: Vec<DeclSpan>,
    /// Field spans per type.
    pub field_spans: Vec<Vec<DeclSpan>>,
    /// Method spans per type.
    pub method_spans: Vec<Vec<DeclSpan>>,
    /// Record component spans per type.
    pub component_spans: Vec<Vec<DeclSpan>>,
    /// Enum constant spans per type.
    pub enum_constant_spans: Vec<Vec<DeclSpan>>,
    /// Class type parameter spans per type.
    pub type_param_spans: Vec<Vec<DeclSpan>>,
    /// Method type parameter spans per type and method.
    pub method_type_param_spans: Vec<Vec<Vec<DeclSpan>>>,
    /// Import declaration spans.
    pub import_spans: Vec<DeclSpan>,
    /// Body positions in the same order as extracted green nodes.
    pub body_anchors: Vec<BodyAnchor>,
}
impl Default for DeclSourceMap {
    fn default() -> Self {
        Self {
            line_index: LineIndex::new(""),
            type_spans: Vec::new(),
            field_spans: Vec::new(),
            method_spans: Vec::new(),
            component_spans: Vec::new(),
            enum_constant_spans: Vec::new(),
            type_param_spans: Vec::new(),
            method_type_param_spans: Vec::new(),
            import_spans: Vec::new(),
            body_anchors: Vec::new(),
        }
    }
}
