//! Virtual Java and Lombok members for source declarations.

mod builtin;
mod lombok;
mod lombok_config;
#[cfg(test)]
mod tests;

use jux_db::{SourceDatabase, file_decl_shape};
use jux_hir::ClassId;
use jux_stub::TypeDeclShape;

pub use lombok_config::{LombokConfig, load_config};

/// The declaration that caused a synthetic member to be created.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TriggerDecl {
    /// The enclosing type declaration.
    Type,
    /// A field in the original declaration.
    Field(u32),
    /// A method in the original declaration.
    Method(u32),
    /// A record component in the original declaration.
    Component(u32),
}

/// Source anchor for navigation to a generated member.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyntheticOrigin {
    /// Original declaration responsible for the member.
    pub trigger_decl: TriggerDecl,
    /// Index in that declaration's annotation list, when annotation-triggered.
    pub annotation_idx: Option<u32>,
}

/// The generated nested type and the declaration responsible for it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyntheticType {
    /// Synthetic nested declaration.
    pub declaration: TypeDeclShape,
    /// Source anchor.
    pub origin: SyntheticOrigin,
}

/// Augmented members and their source anchors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AugmentedClass {
    /// Source members followed by generated members.
    pub declaration: TypeDeclShape,
    /// Field origins indexed alongside `declaration.fields`.
    pub field_origins: Vec<Option<SyntheticOrigin>>,
    /// Method origins indexed alongside `declaration.methods`.
    pub method_origins: Vec<Option<SyntheticOrigin>>,
    /// Generated accessor method index paired with its backing source field index.
    pub accessors: Vec<(usize, usize)>,
    /// Generated nested builder and constants declarations.
    pub nested_types: Vec<SyntheticType>,
}

fn origin_index(index: usize) -> u32 {
    u32::try_from(index).expect("source declaration index exceeds u32")
}

impl AugmentedClass {
    fn add_field(&mut self, field: jux_stub::FieldDeclShape, origin: SyntheticOrigin) {
        if !self
            .declaration
            .fields
            .iter()
            .any(|existing| existing.name == field.name)
        {
            self.declaration.fields.push(field);
            self.field_origins.push(Some(origin));
        }
    }

    fn add_accessor(
        &mut self,
        field: usize,
        method: jux_stub::MethodDeclShape,
        origin: SyntheticOrigin,
    ) {
        let index = self.declaration.methods.len();
        self.add_method(method, origin);
        if self.declaration.methods.len() != index {
            self.accessors.push((index, field));
        }
    }

    fn add_method(&mut self, method: jux_stub::MethodDeclShape, origin: SyntheticOrigin) {
        if !self.declaration.methods.iter().any(|existing| {
            existing.name == method.name
                && existing.constructor == method.constructor
                && existing.params.len() == method.params.len()
                && existing
                    .params
                    .iter()
                    .zip(&method.params)
                    .all(|(a, b)| a.ty == b.ty)
        }) {
            self.declaration.methods.push(method);
            self.method_origins.push(Some(origin));
        }
    }
}

/// Returns source and generated members with origin and nested-type information.
#[salsa::tracked(returns(ref))]
pub fn augmented_class(db: &dyn SourceDatabase, class: ClassId) -> AugmentedClass {
    let file = class.file(db);
    let shape = file_decl_shape(db, file);
    let declaration = shape.types[class.index(db) as usize].clone();
    let mut result = AugmentedClass {
        field_origins: vec![None; declaration.fields.len()],
        method_origins: vec![None; declaration.methods.len()],
        declaration,
        accessors: Vec::new(),
        nested_types: Vec::new(),
    };
    builtin::augment(&mut result);
    let view = file.view(db).config(db);
    let enabled = view.lombok
        || !file.lombok_config(db).is_empty()
        || view
            .classpath
            .iter()
            .chain(&view.modulepath)
            .chain(&view.processor_path)
            .any(|path| {
                path.to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("lombok")
            })
        || view
            .dependencies
            .iter()
            .any(|dependency| dependency.to_ascii_lowercase().contains("lombok"));
    if enabled {
        let config = LombokConfig::parse(file.lombok_config(db));
        lombok::augment(db, class, &config, &mut result);
    }
    result
}

/// Returns declared members followed by generated members, preserving source indices.
#[must_use]
pub fn class_members(db: &dyn SourceDatabase, class: ClassId) -> &TypeDeclShape {
    &augmented_class(db, class).declaration
}
