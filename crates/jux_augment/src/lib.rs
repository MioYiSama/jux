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
                    .all(|(a, b)| normalized_param_type(a) == normalized_param_type(b))
        }) {
            self.declaration.methods.push(method);
            self.method_origins.push(Some(origin));
        }
    }
}

/// Strips type-use annotations, including annotation arguments, from a type spelling.
fn strip_type_annotations(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut result = String::with_capacity(text.len());
    while let Some(ch) = chars.next() {
        if ch != '@' {
            result.push(ch);
            continue;
        }
        while chars
            .peek()
            .is_some_and(|c| c.is_alphanumeric() || matches!(*c, '_' | '$' | '.'))
        {
            chars.next();
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek() == Some(&'(') {
            let mut depth = 0usize;
            let mut quote = None;
            let mut escaped = false;
            for c in chars.by_ref() {
                if let Some(delimiter) = quote {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == delimiter {
                        quote = None;
                    }
                } else if matches!(c, '\'' | '"') {
                    quote = Some(c);
                } else if c == '(' {
                    depth += 1;
                } else if c == ')' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
        }
        result.push(' ');
    }
    result
}

/// Canonicalizes a type spelling for Java overload identity.
///
/// Whitespace, annotations, simple `java.lang.` qualifiers, and varargs spelling are
/// ignored; parameter names and annotations are compared separately or not at all.
fn normalize_type(ty: &str) -> String {
    let stripped = strip_type_annotations(ty);
    let chars: Vec<char> = stripped.chars().collect();
    let mut result = String::with_capacity(stripped.len());
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let start = index;
            while index < chars.len()
                && (chars[index].is_alphanumeric() || chars[index] == '_' || chars[index] == '$')
            {
                index += 1;
            }
            while index + 1 < chars.len()
                && chars[index] == '.'
                && (chars[index + 1].is_alphabetic()
                    || chars[index + 1] == '_'
                    || chars[index + 1] == '$')
            {
                index += 1;
                while index < chars.len()
                    && (chars[index].is_alphanumeric()
                        || chars[index] == '_'
                        || chars[index] == '$')
                {
                    index += 1;
                }
            }
            let word: String = chars[start..index].iter().collect();
            if let Some(rest) = word.strip_prefix("java.lang.")
                && !rest.contains('.')
            {
                result.push_str(rest);
            } else {
                result.push_str(&word);
            }
            continue;
        }
        if ch == '.' && chars.get(index + 1) == Some(&'.') && chars.get(index + 2) == Some(&'.') {
            result.push_str("[]");
            index += 3;
            continue;
        }
        result.push(ch);
        index += 1;
    }
    result
}

fn normalized_param_type(param: &jux_stub::ParamShape) -> String {
    let mut normalized = normalize_type(&param.ty);
    if param.varargs {
        normalized.push_str("[]");
    }
    normalized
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
