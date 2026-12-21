//! Structural type interning and reusable type operations.

use std::collections::HashMap;

use crate::body_check::Nullness;
use crate::ty::{Bound, Ty};

/// A compact handle into the particular interner that created it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeId(u32);
impl TypeId {
    /// The error-recovery type, present in every interner.
    pub const ERROR: Self = Self(0);
}

/// Identity and value semantics of a declared class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClassFlavor {
    /// An ordinary identity class.
    Identity,
    /// A value class.
    Value,
    /// An abstract class compatible with identity and value subclasses.
    AbstractValueCompatible,
    /// An interface.
    Interface,
}

/// The bound of a wildcard type argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WildcardBound {
    /// An unbounded wildcard.
    Unbounded,
    /// An upper-bounded wildcard.
    Extends(TypeId),
    /// A lower-bounded wildcard.
    Super(TypeId),
}

/// Structural representation of a Java type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TypeKind {
    /// A primitive type, named by its Java keyword.
    Primitive(String),
    /// An instantiated class or interface.
    Declared {
        /// Qualified or in-scope name of the declaration.
        name: String,
        /// Type arguments, in declaration order.
        args: Vec<TypeId>,
        /// Nullability of this reference.
        nullness: Nullness,
        /// Identity or value semantics.
        flavor: ClassFlavor,
    },
    /// An array reference and its component type.
    Array {
        /// Array component.
        element: TypeId,
        /// Nullability of the array reference.
        nullness: Nullness,
    },
    /// A type variable and its declared upper bound.
    TypeVar {
        /// Name of the type parameter.
        name: String,
        /// Effective upper bound.
        upper: TypeId,
        /// Nullability of this occurrence.
        nullness: Nullness,
    },
    /// A fresh capture variable with upper and lower bounds.
    Captured {
        /// Capture identity, distinct for each capture conversion.
        capture: u32,
        /// Effective upper bound.
        upper: TypeId,
        /// Effective lower bound.
        lower: TypeId,
    },
    /// A wildcard type argument.
    Wildcard(WildcardBound),
    /// An intersection of reference types.
    Intersection(Vec<TypeId>),
    /// A union of alternatives, such as a multi-catch type.
    Union(Vec<TypeId>),
    /// The type of the null literal.
    Null,
    /// The return type of a void method.
    Void,
    /// An erroneous or unresolved type, suppressing cascading errors.
    Error,
}

/// An arena that deduplicates equal structural types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeInterner {
    types: Vec<TypeKind>,
    index: HashMap<TypeKind, TypeId>,
    next_capture: u32,
}
impl Default for TypeInterner {
    fn default() -> Self {
        let mut index = HashMap::new();
        index.insert(TypeKind::Error, TypeId::ERROR);
        Self {
            types: vec![TypeKind::Error],
            index,
            next_capture: 0,
        }
    }
}
impl TypeInterner {
    /// Creates an interner containing the universal error type.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a canonical handle for a structural type.
    ///
    /// # Panics
    /// Panics if this arena contains more types than a 32-bit handle can represent.
    pub fn intern(&mut self, kind: TypeKind) -> TypeId {
        if let Some(id) = self.index.get(&kind) {
            return *id;
        }
        let id = TypeId(
            u32::try_from(self.types.len())
                .expect("type interner exhausted its 32-bit handle space"),
        );
        self.types.push(kind.clone());
        self.index.insert(kind, id);
        id
    }

    /// Returns the structural type associated with a handle from this arena.
    #[must_use]
    pub fn kind(&self, id: TypeId) -> Option<&TypeKind> {
        self.types.get(id.0 as usize)
    }

    /// Parses a source type and interns all of its nested components.
    ///
    /// Unrecognized class names remain declared names until name resolution supplies a symbol.
    ///
    /// # Panics
    /// Panics if this arena exhausts its 32-bit handle space.
    pub fn parse(&mut self, text: &str, nullness: Nullness) -> TypeId {
        self.intern_ty(&Ty::parse(text), nullness)
    }
    fn intern_ty(&mut self, ty: &Ty, nullness: Nullness) -> TypeId {
        let kind = match ty {
            Ty::Primitive(name) => TypeKind::Primitive(name.clone()),
            Ty::Named(name, args) => {
                let args = args
                    .iter()
                    .map(|ty| self.intern_ty(ty, Nullness::Unspecified))
                    .collect();
                TypeKind::Declared {
                    name: name.clone(),
                    args,
                    nullness,
                    flavor: ClassFlavor::Identity,
                }
            }
            Ty::Array(element) => TypeKind::Array {
                element: self.intern_ty(element, Nullness::Unspecified),
                nullness,
            },
            Ty::Wildcard(None) => TypeKind::Wildcard(WildcardBound::Unbounded),
            Ty::Wildcard(Some((bound, ty))) => {
                let id = self.intern_ty(ty, Nullness::Unspecified);
                TypeKind::Wildcard(match bound {
                    Bound::Extends => WildcardBound::Extends(id),
                    Bound::Super => WildcardBound::Super(id),
                })
            }
            Ty::Null => TypeKind::Null,
            Ty::Void => TypeKind::Void,
            Ty::Error => TypeKind::Error,
        };
        self.intern(kind)
    }

    /// Erases type arguments, type variables, wildcards, and intersection bounds.
    ///
    /// # Panics
    /// Panics if this arena exhausts its 32-bit handle space.
    pub fn erasure(&mut self, id: TypeId) -> TypeId {
        match self.kind(id).cloned() {
            Some(TypeKind::Declared {
                name,
                nullness,
                flavor,
                ..
            }) => self.intern(TypeKind::Declared {
                name,
                args: Vec::new(),
                nullness,
                flavor,
            }),
            Some(TypeKind::Array { element, nullness }) => {
                let element = self.erasure(element);
                self.intern(TypeKind::Array { element, nullness })
            }
            Some(
                TypeKind::TypeVar { upper, .. }
                | TypeKind::Captured { upper, .. }
                | TypeKind::Wildcard(WildcardBound::Extends(upper)),
            ) => self.erasure(upper),
            Some(TypeKind::Wildcard(WildcardBound::Unbounded | WildcardBound::Super(_))) => {
                self.object()
            }
            Some(TypeKind::Intersection(types)) => match types.first() {
                Some(first) => self.erasure(*first),
                None => self.object(),
            },
            Some(_) => id,
            None => TypeId::ERROR,
        }
    }
    fn object(&mut self) -> TypeId {
        self.parse("java.lang.Object", Nullness::Unspecified)
    }

    /// Applies capture conversion to a declared type's wildcard arguments.
    ///
    /// Each wildcard gets a fresh identity. Parameter bounds, when known, are supplied
    /// in declaration order; missing bounds default to `Object`.
    ///
    /// # Panics
    /// Panics if the type or capture handle space is exhausted.
    pub fn capture(&mut self, id: TypeId, parameter_bounds: &[TypeId]) -> TypeId {
        let Some(TypeKind::Declared {
            name,
            args,
            nullness,
            flavor,
        }) = self.kind(id).cloned()
        else {
            return id;
        };
        let mut converted = Vec::with_capacity(args.len());
        for (index, arg) in args.iter().enumerate() {
            let Some(TypeKind::Wildcard(bound)) = self.kind(*arg).cloned() else {
                converted.push(*arg);
                continue;
            };
            let upper = parameter_bounds
                .get(index)
                .copied()
                .unwrap_or_else(|| self.object());
            let null = self.intern(TypeKind::Null);
            let (upper, lower) = match bound {
                WildcardBound::Unbounded => (upper, null),
                WildcardBound::Extends(limit) => (self.glb(upper, limit), null),
                WildcardBound::Super(limit) => (upper, limit),
            };
            let capture = self.next_capture;
            self.next_capture = self
                .next_capture
                .checked_add(1)
                .expect("type interner exhausted its capture handle space");
            converted.push(self.intern(TypeKind::Captured {
                capture,
                upper,
                lower,
            }));
        }
        self.intern(TypeKind::Declared {
            name,
            args: converted,
            nullness,
            flavor,
        })
    }

    /// Computes a structural greatest lower bound as an intersection.
    ///
    /// # Panics
    /// Panics if this arena exhausts its 32-bit handle space.
    pub fn glb(&mut self, left: TypeId, right: TypeId) -> TypeId {
        if left == TypeId::ERROR || right == TypeId::ERROR {
            return TypeId::ERROR;
        }
        if left == right {
            return left;
        }
        let mut bounds = Vec::new();
        for id in [left, right] {
            match self.kind(id) {
                Some(TypeKind::Intersection(items)) => {
                    for item in items {
                        if !bounds.contains(item) {
                            bounds.push(*item);
                        }
                    }
                }
                Some(_) => {
                    if !bounds.contains(&id) {
                        bounds.push(id);
                    }
                }
                None => return TypeId::ERROR,
            }
        }
        if bounds.len() > 1 {
            bounds.retain(|id| !matches!(self.kind(*id), Some(TypeKind::Declared { name, args, .. }) if (name == "Object" || name == "java.lang.Object") && args.is_empty()));
        }
        if let [single] = bounds.as_slice() {
            *single
        } else {
            self.intern(TypeKind::Intersection(bounds))
        }
    }

    /// Computes a least upper bound using a source hierarchy subtype predicate.
    ///
    /// The predicate receives declaration names; incomparable reference types fall
    /// back to `java.lang.Object` when their common supertypes are not available.
    ///
    /// # Panics
    /// Panics if this arena exhausts its 32-bit handle space.
    pub fn lub(
        &mut self,
        left: TypeId,
        right: TypeId,
        is_subtype: impl Fn(&str, &str) -> bool,
    ) -> TypeId {
        self.lub_inner(left, right, &is_subtype)
    }
    fn wildcard_upper(&mut self, id: TypeId) -> TypeId {
        match self.kind(id).cloned() {
            Some(TypeKind::Wildcard(WildcardBound::Extends(upper))) => upper,
            Some(TypeKind::Wildcard(WildcardBound::Unbounded | WildcardBound::Super(_))) => {
                self.object()
            }
            _ => id,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive structural pair matching keeps the recursive LUB cases together"
    )]
    fn lub_inner(
        &mut self,
        left: TypeId,
        right: TypeId,
        is_subtype: &dyn Fn(&str, &str) -> bool,
    ) -> TypeId {
        if left == TypeId::ERROR || right == TypeId::ERROR {
            return TypeId::ERROR;
        }
        if left == right {
            return left;
        }
        let (Some(a), Some(b)) = (self.kind(left).cloned(), self.kind(right).cloned()) else {
            return TypeId::ERROR;
        };
        match (a, b) {
            (
                TypeKind::Null,
                TypeKind::Declared {
                    name, args, flavor, ..
                },
            )
            | (
                TypeKind::Declared {
                    name, args, flavor, ..
                },
                TypeKind::Null,
            ) => self.intern(TypeKind::Declared {
                name,
                args,
                flavor,
                nullness: Nullness::Nullable,
            }),
            (TypeKind::Null, TypeKind::Array { element, .. })
            | (TypeKind::Array { element, .. }, TypeKind::Null) => self.intern(TypeKind::Array {
                element,
                nullness: Nullness::Nullable,
            }),
            (
                TypeKind::Declared {
                    name: a,
                    args: aa,
                    nullness: an,
                    flavor: af,
                },
                TypeKind::Declared {
                    name: b,
                    args: ba,
                    nullness: bn,
                    flavor: bf,
                },
            ) => {
                let nullness = join_nullness(an, bn);
                if a == b && aa == ba {
                    return self.intern(TypeKind::Declared {
                        name: a,
                        args: aa,
                        nullness,
                        flavor: af,
                    });
                }
                if a == b {
                    let mut args = Vec::new();
                    if aa.len() == ba.len() && !aa.is_empty() {
                        for (x, y) in aa.into_iter().zip(ba) {
                            if x == y {
                                args.push(x);
                                continue;
                            }
                            let left = self.wildcard_upper(x);
                            let right = self.wildcard_upper(y);
                            let upper = self.lub_inner(left, right, is_subtype);
                            let wildcard = if matches!(
                                self.kind(upper),
                                Some(TypeKind::Declared { name, .. })
                                    if name == "Object" || name == "java.lang.Object"
                            ) {
                                WildcardBound::Unbounded
                            } else {
                                WildcardBound::Extends(upper)
                            };
                            args.push(self.intern(TypeKind::Wildcard(wildcard)));
                        }
                    }
                    return self.intern(TypeKind::Declared {
                        name: a,
                        args,
                        nullness,
                        flavor: af,
                    });
                }
                if is_subtype(&a, &b) {
                    return self.intern(TypeKind::Declared {
                        name: b,
                        args: ba,
                        nullness,
                        flavor: bf,
                    });
                }
                if a != b && is_subtype(&b, &a) {
                    return self.intern(TypeKind::Declared {
                        name: a,
                        args: aa,
                        nullness,
                        flavor: af,
                    });
                }
                self.intern(TypeKind::Declared {
                    name: "java.lang.Object".into(),
                    args: Vec::new(),
                    nullness,
                    flavor: ClassFlavor::Identity,
                })
            }
            (
                TypeKind::Array {
                    element: a,
                    nullness: an,
                },
                TypeKind::Array {
                    element: b,
                    nullness: bn,
                },
            ) => {
                if matches!(self.kind(a), Some(TypeKind::Primitive(_)))
                    || matches!(self.kind(b), Some(TypeKind::Primitive(_)))
                {
                    return self.object();
                }
                let element = self.lub_inner(a, b, is_subtype);
                self.intern(TypeKind::Array {
                    element,
                    nullness: join_nullness(an, bn),
                })
            }
            _ => self.object(),
        }
    }
}
fn join_nullness(left: Nullness, right: Nullness) -> Nullness {
    if left == right {
        left
    } else if left == Nullness::Nullable || right == Nullness::Nullable {
        Nullness::Nullable
    } else {
        Nullness::Unspecified
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interning_erasure_and_capture_preserve_structure() {
        let mut types = TypeInterner::new();
        let id = types.parse("List<? extends String>", Nullness::NonNull);
        assert_eq!(id, types.parse("List<? extends String>", Nullness::NonNull));
        let erased = types.erasure(id);
        assert_eq!(erased, types.parse("List", Nullness::NonNull));
        let capture1 = types.capture(id, &[]);
        let capture2 = types.capture(id, &[]);
        assert_ne!(capture1, capture2);
        let Some(TypeKind::Declared { args, .. }) = types.kind(capture1) else {
            panic!("captured list must stay declared");
        };
        assert!(matches!(
            types.kind(args[0]),
            Some(TypeKind::Captured { .. })
        ));
    }
    #[test]
    fn lub_preserves_wildcard_upper_bounds() {
        let mut types = TypeInterner::new();
        let box_string = types.parse("Box<String>", Nullness::NonNull);
        let box_char_seq = types.parse("Box<? extends CharSequence>", Nullness::NonNull);
        assert_eq!(
            types.lub(box_string, box_char_seq, |sub, sup| {
                sub == "String" && sup == "CharSequence"
            }),
            box_char_seq
        );
        let box_number = types.parse("Box<? extends Number>", Nullness::NonNull);
        let box_integer = types.parse("Box<? extends Integer>", Nullness::NonNull);
        assert_eq!(
            types.lub(box_number, box_integer, |sub, sup| {
                sub == "Integer" && sup == "Number"
            }),
            box_number
        );
        let box_double = types.parse("Box<Integer>", Nullness::NonNull);
        let box_generic = types.parse("Box<?>", Nullness::NonNull);
        assert_eq!(types.lub(box_string, box_double, |_, _| false), box_generic);
    }

    #[test]
    fn lub_uses_hierarchy_and_preserves_nullable() {
        let mut types = TypeInterner::new();
        let child = types.parse("Child", Nullness::NonNull);
        let parent = types.parse("Parent", Nullness::Nullable);
        assert_eq!(
            types.lub(child, parent, |a, b| a == "Child" && b == "Parent"),
            parent
        );
        let null = types.intern(TypeKind::Null);
        let result = types.lub(child, null, |_, _| false);
        assert_eq!(result, types.parse("Child", Nullness::Nullable));
    }
}
