//! Java type compatibility and invocation conversions.

use crate::ty::{Bound, Ty};

fn simple(name: &str) -> &str {
    name.strip_prefix("java.lang.").unwrap_or(name)
}
fn intersection_parts(text: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    text.split(move |ch| match ch {
        '<' => {
            depth += 1;
            false
        }
        '>' => {
            depth = depth.saturating_sub(1);
            false
        }
        '&' if depth == 0 => true,
        _ => false,
    })
}
fn widening(from: &str, to: &str) -> bool {
    from == to
        || match from {
            "byte" => matches!(to, "short" | "int" | "long" | "float" | "double"),
            "short" | "char" => matches!(to, "int" | "long" | "float" | "double"),
            "int" => matches!(to, "long" | "float" | "double"),
            "long" => matches!(to, "float" | "double"),
            "float" => to == "double",
            _ => false,
        }
}
fn wrapper(primitive: &str) -> Option<&'static str> {
    match primitive {
        "boolean" => Some("Boolean"),
        "byte" => Some("Byte"),
        "short" => Some("Short"),
        "char" => Some("Character"),
        "int" => Some("Integer"),
        "long" => Some("Long"),
        "float" => Some("Float"),
        "double" => Some("Double"),
        _ => None,
    }
}
pub(crate) fn unbox(name: &str) -> Option<&'static str> {
    match simple(name) {
        "Boolean" => Some("boolean"),
        "Byte" => Some("byte"),
        "Short" => Some("short"),
        "Character" => Some("char"),
        "Integer" => Some("int"),
        "Long" => Some("long"),
        "Float" => Some("float"),
        "Double" => Some("double"),
        _ => None,
    }
}
fn named_subtype(from: &str, to: &str) -> bool {
    let (from, to) = (simple(from), simple(to));
    from == to
        || to == "Object"
        || matches!(
            (from, to),
            (
                "Byte" | "Short" | "Integer" | "Long" | "Float" | "Double",
                "Number"
            ) | ("String", "CharSequence")
                | (
                    "String"
                        | "Boolean"
                        | "Byte"
                        | "Short"
                        | "Character"
                        | "Integer"
                        | "Long"
                        | "Float"
                        | "Double",
                    "Comparable" | "java.io.Serializable" | "Serializable"
                )
        )
}

struct ProjectionStep<'a> {
    from: &'a Ty,
    to: &'a Ty,
    previous: Option<&'a ProjectionStep<'a>>,
}

type Subtype<'a> = dyn Fn(&str, &str) -> bool + 'a;
type CommonParent<'a> = dyn Fn(&Ty, &Ty) -> Option<Ty> + 'a;
type Projection<'a> = dyn Fn(&Ty, &str) -> Option<Ty> + 'a;
type Functional<'a> = dyn Fn(&str, &[Ty]) -> Option<(Vec<Ty>, Ty)> + 'a;
pub(crate) type FunctionalDescriptor = (Vec<Ty>, Ty, Vec<Vec<Ty>>);
type FunctionalDetails<'a> = dyn Fn(&str, &[Ty]) -> Option<FunctionalDescriptor> + 'a;
type CaptureBound<'a> = dyn Fn(&Ty, usize) -> Option<Ty> + 'a;

pub(crate) enum Inference<'a> {
    Java7 {
        is_interface: Box<dyn Fn(&Ty) -> bool + 'a>,
    },
    Java8OrLater,
}

/// Source-dependent subtype and functional-interface information.
pub(crate) struct Context<'a> {
    pub(crate) common_parent: Option<Box<CommonParent<'a>>>,
    pub(crate) inference: Inference<'a>,
    subtype: Box<Subtype<'a>>,
    projection: Option<Box<Projection<'a>>>,
    functional: Box<Functional<'a>>,
    functional_details: Option<Box<FunctionalDetails<'a>>>,
    unbounded_variable: Box<dyn Fn(&str) -> bool + 'a>,
    capture_bound: Box<CaptureBound<'a>>,
}
impl<'a> Context<'a> {
    /// Creates a context from hierarchy and functional-interface lookups.
    pub(crate) fn new(
        subtype: impl Fn(&str, &str) -> bool + 'a,
        functional: impl Fn(&str, &[Ty]) -> Option<(Vec<Ty>, Ty)> + 'a,
    ) -> Self {
        Self {
            common_parent: None,
            inference: Inference::Java8OrLater,
            subtype: Box::new(subtype),
            projection: None,
            functional: Box::new(functional),
            functional_details: None,
            unbounded_variable: Box::new(|_| false),
            capture_bound: Box::new(|_, _| None),
        }
    }
    pub(crate) fn with_capture_bound(
        mut self,
        capture_bound: impl Fn(&Ty, usize) -> Option<Ty> + 'a,
    ) -> Self {
        self.capture_bound = Box::new(capture_bound);
        self
    }
    pub(crate) fn capture_upper(&self, ty: &Ty, index: usize) -> Option<Ty> {
        (self.capture_bound)(ty, index)
    }
    pub(crate) fn with_unbounded_variable(mut self, variable: impl Fn(&str) -> bool + 'a) -> Self {
        self.unbounded_variable = Box::new(variable);
        self
    }
    pub(crate) fn is_unbounded_variable(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Named(name, args) if args.is_empty() && (self.unbounded_variable)(name))
    }
    pub(crate) fn with_projection(
        mut self,
        project: impl Fn(&Ty, &str) -> Option<Ty> + 'a,
    ) -> Self {
        self.projection = Some(Box::new(project));
        self
    }
    pub(crate) fn project(&self, actual: &Ty, target: &str) -> Option<Ty> {
        self.projection.as_ref()?(actual, target)
    }
    /// Returns the descriptor of a functional interface.
    pub(crate) fn functional(&self, ty: &Ty) -> Option<(Vec<Ty>, Ty)> {
        let Ty::Named(name, args) = ty else {
            return None;
        };
        (self.functional)(name, args)
    }
    pub(crate) fn with_functional_details(
        mut self,
        details: impl Fn(&str, &[Ty]) -> Option<FunctionalDescriptor> + 'a,
    ) -> Self {
        self.functional_details = Some(Box::new(details));
        self
    }
    pub(crate) fn functional_details(&self, ty: &Ty) -> Option<FunctionalDescriptor> {
        let Ty::Named(name, args) = ty else {
            return None;
        };
        self.functional_details
            .as_ref()
            .and_then(|details| details(name, args))
            .or_else(|| {
                self.functional(ty)
                    .map(|(params, result)| (params, result, Vec::new()))
            })
    }
    pub(crate) fn same_class(&self, a: &str, b: &str) -> bool {
        simple(a) == simple(b) || ((self.subtype)(a, b) && (self.subtype)(b, a))
    }
    // Unchecked raw conversion is not a subtype proof for containment.
    pub(crate) fn contained_subtype(&self, from: &Ty, to: &Ty) -> bool {
        self.contained_at(None, from, to)
    }
    fn contained_at(&self, path: Option<&ProjectionStep<'_>>, from: &Ty, to: &Ty) -> bool {
        if let (Ty::Named(a, aa), Ty::Named(b, ba)) = (from, to)
            && self.same_class(a, b)
            && aa.is_empty()
            && !ba.is_empty()
        {
            return false;
        }
        self.strict_at(path, from, to)
    }
    /// Strict invocation compatibility without boxing or unboxing.
    pub(crate) fn strict(&self, from: &Ty, to: &Ty) -> bool {
        self.strict_at(None, from, to)
    }
    fn strict_at(&self, path: Option<&ProjectionStep<'_>>, from: &Ty, to: &Ty) -> bool {
        match (from, to) {
            (Ty::Error, _)
            | (_, Ty::Error)
            | (Ty::Null, Ty::Named(..) | Ty::Array(_) | Ty::Wildcard(_) | Ty::Null) => true,
            (_, Ty::Wildcard(Some((Bound::Super, bound)))) => self.strict_at(path, from, bound),
            (_, Ty::Wildcard(_)) => false,
            (Ty::Wildcard(Some((Bound::Extends, bound))), Ty::Named(..) | Ty::Array(_)) => {
                self.strict_at(path, bound, to)
            }
            (Ty::Wildcard(_), Ty::Named(..) | Ty::Array(_)) => {
                self.strict_at(path, &Ty::parse("Object"), to)
            }
            (Ty::Primitive(a), Ty::Primitive(b)) => widening(a, b),
            (_, Ty::Named(b, ba)) if ba.is_empty() && b.contains('&') => {
                intersection_parts(b).all(|p| self.strict_at(path, from, &Ty::parse(p)))
            }
            (Ty::Named(a, aa), _) if aa.is_empty() && a.contains('&') => {
                intersection_parts(a).any(|p| self.strict_at(path, &Ty::parse(p), to))
            }
            (Ty::Named(a, aa), Ty::Named(b, ba)) => {
                if !self.same_class(a, b) {
                    if !ba.is_empty()
                        && let Some(parent) = self.project(from, b)
                    {
                        // F-bounds can demand the original subtype proof again
                        // through contravariant wildcard containment (JLS 4.10).
                        let mut previous = path;
                        while let Some(step) = previous {
                            if step.from == from && step.to == to {
                                return false;
                            }
                            previous = step.previous;
                        }
                        let step = ProjectionStep {
                            from,
                            to,
                            previous: path,
                        };
                        return self.strict_at(Some(&step), &parent, to);
                    }
                    return named_subtype(a, b) || (self.subtype)(a, b);
                }
                ba.is_empty()
                    || aa.is_empty()
                    || (aa.len() == ba.len()
                        && aa.iter().zip(ba).enumerate().all(|(index, (x, y))| {
                            let upper = if matches!(x, Ty::Wildcard(None | Some((Bound::Super, _))))
                                && matches!(y, Ty::Wildcard(Some((Bound::Extends, _))))
                            {
                                (self.capture_bound)(from, index)
                            } else {
                                None
                            };
                            if let Ty::Wildcard(Some((Bound::Super, lower))) = x
                                && self.same_type(lower, y)
                                && self
                                    .capture_upper(from, index)
                                    .is_some_and(|bound| self.same_type(&bound, lower))
                            {
                                return true;
                            }
                            self.argument_contained(path, x, y, upper.as_ref())
                        }))
            }
            (Ty::Array(a), Ty::Array(b)) => match (&**a, &**b) {
                (Ty::Primitive(_), _) | (_, Ty::Primitive(_)) => a == b,
                _ => self.strict_at(path, a, b),
            },
            (Ty::Array(_), Ty::Named(name, _)) => matches!(
                simple(name),
                "Object" | "Cloneable" | "java.io.Serializable"
            ),
            _ => from == to,
        }
    }
    pub(crate) fn same_type(&self, a: &Ty, b: &Ty) -> bool {
        match (a, b) {
            (Ty::Named(a, aa), Ty::Named(b, ba)) => {
                self.same_class(a, b)
                    && aa.len() == ba.len()
                    && aa.iter().zip(ba).all(|(a, b)| self.same_type(a, b))
            }
            (Ty::Array(a), Ty::Array(b)) => self.same_type(a, b),
            (Ty::Wildcard(Some((ak, a))), Ty::Wildcard(Some((bk, b)))) => {
                ak == bk && self.same_type(a, b)
            }
            _ => a == b || matches!(a, Ty::Error) || matches!(b, Ty::Error),
        }
    }
    fn argument_contained(
        &self,
        path: Option<&ProjectionStep<'_>>,
        from: &Ty,
        to: &Ty,
        capture_upper: Option<&Ty>,
    ) -> bool {
        match to {
            Ty::Wildcard(None) => true,
            Ty::Wildcard(Some((Bound::Extends, bound)))
                if self.same_type(from, bound) && matches!(bound.as_ref(), Ty::Wildcard(_)) =>
            {
                true
            }
            Ty::Wildcard(Some((Bound::Extends, bound))) => match from {
                Ty::Wildcard(Some((Bound::Extends, inner))) => {
                    self.contained_at(path, inner, bound)
                }
                Ty::Wildcard(_) => capture_upper.map_or_else(
                    || self.strict_at(path, &Ty::parse("Object"), bound),
                    |upper| self.contained_at(path, upper, bound),
                ),
                _ => self.contained_at(path, from, bound),
            },
            Ty::Wildcard(Some((Bound::Super, bound)))
                if matches!(bound.as_ref(), Ty::Wildcard(Some((Bound::Extends, _))))
                    && self.same_type(from, to) =>
            {
                true
            }
            Ty::Wildcard(Some((Bound::Super, bound))) => match from {
                Ty::Wildcard(Some((Bound::Super, inner))) => self.contained_at(path, bound, inner),
                Ty::Wildcard(_) => false,
                _ => self.contained_at(path, bound, from),
            },
            _ => self.same_type(from, to),
        }
    }
    /// Assignment compatibility, including boxing and unboxing conversions.
    pub(crate) fn is_assignable(&self, from: &Ty, to: &Ty) -> bool {
        if self.strict(from, to) {
            return true;
        }
        match (from, to) {
            (_, Ty::Wildcard(Some((Bound::Super, bound)))) => self.is_assignable(from, bound),
            (Ty::Primitive(p), Ty::Named(name, args)) => wrapper(p).is_some_and(|w| {
                if args.is_empty() {
                    return named_subtype(w, name) || (self.subtype)(w, name);
                }
                self.project(&Ty::parse(w), name)
                    .is_some_and(|parent| self.strict(&parent, to))
            }),
            (Ty::Named(name, args), Ty::Primitive(p)) if args.is_empty() => {
                unbox(name).is_some_and(|u| widening(u, p))
                    || [
                        ("Boolean", "boolean"),
                        ("Byte", "byte"),
                        ("Short", "short"),
                        ("Character", "char"),
                        ("Integer", "int"),
                        ("Long", "long"),
                        ("Float", "float"),
                        ("Double", "double"),
                    ]
                    .iter()
                    .any(|(wrapper, primitive)| {
                        widening(primitive, p) && (self.subtype)(name, wrapper)
                    })
            }
            (Ty::Wildcard(Some((Bound::Extends, bound))), Ty::Primitive(_)) => {
                self.is_assignable(bound, to)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases_respect_invariant_type_arguments_and_raw_containment() {
        let cx = Context::new(
            |a, b| matches!((a, b), ("p.List", "List") | ("List", "p.List")),
            |_, _| None,
        );
        assert!(cx.strict(
            &Ty::parse("p.List<java.lang.String>"),
            &Ty::parse("List<String>")
        ));
        assert!(!cx.strict(&Ty::parse("p.List<String>"), &Ty::parse("List<Integer>")));
        assert!(!cx.strict(
            &Ty::parse("Comparator<Enum<?>>"),
            &Ty::parse("Comparator<? super Enum>")
        ));
    }
    #[test]
    fn captured_wildcard_writes_and_containment() {
        let cx = Context::new(|_, _| false, |_, _| None);
        assert!(cx.is_assignable(&Ty::Null, &Ty::parse("? extends Number")));
        assert!(!cx.is_assignable(&Ty::parse("Integer"), &Ty::parse("? extends Number")));
        assert!(!cx.is_assignable(&Ty::parse("Integer"), &Ty::parse("?")));
        assert!(cx.is_assignable(&Ty::parse("Integer"), &Ty::parse("? super Number")));
        assert!(!cx.is_assignable(&Ty::parse("Object"), &Ty::parse("? super Number")));
        assert!(cx.strict(
            &Ty::parse("List<? super Integer>"),
            &Ty::parse("List<? extends Object>")
        ));
        assert!(!cx.strict(
            &Ty::parse("List<? super Integer>"),
            &Ty::parse("List<? extends Number>")
        ));
    }
    #[test]
    fn unboxes_type_variables_and_captures_through_their_upper_bounds() {
        let cx = Context::new(|a, b| a == "T" && b == "Integer", |_, _| None);
        assert!(cx.is_assignable(&Ty::parse("T"), &Ty::parse("int")));
        assert!(cx.is_assignable(&Ty::parse("T"), &Ty::parse("long")));
        assert!(!cx.is_assignable(&Ty::parse("T"), &Ty::parse("short")));
        assert!(!cx.is_assignable(&Ty::parse("Number"), &Ty::parse("int")));
        assert!(cx.is_assignable(&Ty::parse("? extends Integer"), &Ty::parse("int")));
        assert!(!cx.is_assignable(&Ty::parse("? super Integer"), &Ty::parse("int")));
    }
    #[test]
    fn boxing_widens_to_parameterized_supertypes_with_type_arguments() {
        let cx = Context::new(|_, _| false, |_, _| None).with_projection(|actual, target| {
            if target != "Comparable" {
                return None;
            }
            Some(Ty::Named(target.into(), vec![actual.clone()]))
        });
        assert!(cx.is_assignable(&Ty::parse("int"), &Ty::parse("Comparable<Integer>")));
        assert!(cx.is_assignable(&Ty::parse("boolean"), &Ty::parse("Comparable<Boolean>")));
        assert!(!cx.is_assignable(&Ty::parse("int"), &Ty::parse("Comparable<Boolean>")));
    }
    #[test]
    fn conversions_respect_primitive_generic_and_source_hierarchy_rules() {
        let cx = Context::new(|a, b| a == "Child" && b == "Parent", |_, _| None);
        assert!(cx.is_assignable(&Ty::parse("int"), &Ty::parse("long")));
        assert!(!cx.is_assignable(&Ty::parse("long"), &Ty::parse("int")));
        assert!(cx.is_assignable(&Ty::parse("Child"), &Ty::parse("Parent")));
        assert!(!cx.is_assignable(&Ty::parse("List<String>"), &Ty::parse("List<Object>")));
        assert!(cx.is_assignable(
            &Ty::parse("List<String>"),
            &Ty::parse("List<? extends Object>")
        ));
    }
}
