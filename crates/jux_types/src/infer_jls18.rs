//! Constraint reduction, incorporation, and resolution for generic invocations.

use crate::relation::Context;
use crate::ty::{Bound, Ty};
use std::collections::HashMap;

fn parameter_name(declaration: &str) -> &str {
    declaration.split_whitespace().next().unwrap_or(declaration)
}
fn boxed(ty: &Ty) -> Ty {
    if let Ty::Primitive(name) = ty {
        let wrapper = match name.as_str() {
            "boolean" => "Boolean",
            "byte" => "Byte",
            "short" => "Short",
            "char" => "Character",
            "int" => "Integer",
            "long" => "Long",
            "float" => "Float",
            "double" => "Double",
            _ => return ty.clone(),
        };
        Ty::Named(wrapper.to_owned(), Vec::new())
    } else {
        ty.clone()
    }
}

#[derive(Default)]
struct Bounds {
    lower: Vec<Ty>,
    upper: Vec<Ty>,
    equal: Vec<Ty>,
}
#[derive(Clone, Copy)]
enum Direction {
    Lower,
    Upper,
    Equal,
}

fn reduce(
    formal: &Ty,
    actual: &Ty,
    direction: Direction,
    bounds: &mut HashMap<String, Bounds>,
    cx: &Context<'_>,
) {
    match (formal, actual) {
        (_, Ty::Wildcard(None)) if matches!(direction, Direction::Upper) => {}
        (f, Ty::Wildcard(Some((Bound::Extends, a)))) if matches!(direction, Direction::Upper) => {
            reduce(f, a, Direction::Upper, bounds, cx);
        }
        (Ty::Wildcard(Some((Bound::Super, f))), Ty::Wildcard(Some((Bound::Super, a))))
            if matches!(direction, Direction::Upper) =>
        {
            reduce(f, a, Direction::Lower, bounds, cx);
        }
        (f, Ty::Wildcard(Some((Bound::Super, a)))) if matches!(direction, Direction::Upper) => {
            reduce(f, a, Direction::Lower, bounds, cx);
        }
        (Ty::Named(name, args), _) if args.is_empty() && bounds.contains_key(name) => {
            let Some(entry) = bounds.get_mut(name) else {
                return;
            };
            if matches!(actual, Ty::Error | Ty::Null) {
                return;
            }
            match direction {
                Direction::Lower => &mut entry.lower,
                Direction::Upper => &mut entry.upper,
                Direction::Equal => &mut entry.equal,
            }
            .push(boxed(actual));
        }
        (Ty::Array(f), Ty::Array(a)) => reduce(f, a, direction, bounds, cx),
        (Ty::Named(f, fs), Ty::Named(a, actuals))
            if cx.same_class(f, a) && fs.len() == actuals.len() =>
        {
            for (index, (f, a)) in fs.iter().zip(actuals).enumerate() {
                if matches!(direction, Direction::Lower)
                    && let Ty::Wildcard(Some((Bound::Extends, formal_bound))) = f
                    && matches!(a, Ty::Wildcard(None | Some((Bound::Super, _))))
                {
                    let upper = cx
                        .capture_upper(actual, index)
                        .unwrap_or_else(|| Ty::parse("Object"));
                    reduce(formal_bound, &upper, Direction::Lower, bounds, cx);
                    continue;
                }
                let nested =
                    if matches!(direction, Direction::Upper) && matches!(a, Ty::Wildcard(_)) {
                        Direction::Upper
                    } else {
                        Direction::Equal
                    };
                reduce(f, a, nested, bounds, cx);
            }
        }
        (Ty::Named(_, _), Ty::Named(a, actuals))
            if !actuals.is_empty() && matches!(direction, Direction::Upper) =>
        {
            if let Some(base) = cx.project(formal, a) {
                reduce(&base, actual, direction, bounds, cx);
            }
        }
        (Ty::Named(f, fs), Ty::Named(_, _))
            if !fs.is_empty() && matches!(direction, Direction::Lower) =>
        {
            if let Some(base) = cx.project(actual, f) {
                reduce(formal, &base, direction, bounds, cx);
            }
        }
        (Ty::Wildcard(Some((Bound::Extends, f))), Ty::Wildcard(Some((Bound::Extends, a)))) => {
            reduce(f, a, Direction::Lower, bounds, cx);
        }
        (Ty::Wildcard(Some((Bound::Super, f))), Ty::Wildcard(Some((Bound::Super, a)))) => {
            reduce(f, a, Direction::Upper, bounds, cx);
        }
        (Ty::Wildcard(Some((Bound::Extends, f))), a) => reduce(f, a, Direction::Lower, bounds, cx),
        (Ty::Wildcard(Some((Bound::Super, f))), a) => reduce(f, a, Direction::Upper, bounds, cx),
        _ => {}
    }
}

/// Substitutes resolved type parameters throughout a type.
pub(crate) fn substitute(ty: &Ty, bindings: &HashMap<String, Ty>) -> Ty {
    fn resolve(ty: &Ty, bindings: &HashMap<String, Ty>, visiting: &mut Vec<String>) -> Ty {
        match ty {
            Ty::Named(name, args) if args.is_empty() => {
                if visiting.contains(name) {
                    return ty.clone();
                }
                if let Some(value) = bindings.get(name) {
                    visiting.push(name.clone());
                    let result = resolve(value, bindings, visiting);
                    visiting.pop();
                    result
                } else {
                    ty.clone()
                }
            }
            Ty::Named(name, args) => Ty::Named(
                name.clone(),
                args.iter()
                    .map(|arg| resolve(arg, bindings, visiting))
                    .collect(),
            ),
            Ty::Array(element) => Ty::Array(Box::new(resolve(element, bindings, visiting))),
            Ty::Wildcard(Some((kind, bound))) => {
                Ty::Wildcard(Some((*kind, Box::new(resolve(bound, bindings, visiting)))))
            }
            _ => ty.clone(),
        }
    }
    resolve(ty, bindings, &mut Vec::new())
}

fn bounds_of(declaration: &str) -> Vec<Ty> {
    let Some((_, text)) = declaration.split_once(" extends ") else {
        return vec![Ty::parse("Object")];
    };
    let mut depth = 0usize;
    let mut start = 0;
    let mut result = Vec::new();
    for (i, ch) in text.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            '&' if depth == 0 => {
                result.push(Ty::parse(&text[start..i]));
                start = i + 1;
            }
            _ => {}
        }
    }
    result.push(Ty::parse(&text[start..]));
    result
}
fn contains_variable(ty: &Ty, bounds: &HashMap<String, Bounds>) -> bool {
    match ty {
        Ty::Named(name, args) => {
            (args.is_empty() && bounds.contains_key(name))
                || args.iter().any(|arg| contains_variable(arg, bounds))
        }
        Ty::Array(element) | Ty::Wildcard(Some((_, element))) => contains_variable(element, bounds),
        _ => false,
    }
}
pub(crate) fn lub(a: &Ty, b: &Ty, cx: &Context<'_>) -> Ty {
    if cx.strict(a, b) {
        return b.clone();
    }
    if cx.strict(b, a) {
        return a.clone();
    }
    if let (Ty::Array(left), Ty::Array(right)) = (a, b)
        && !matches!(left.as_ref(), Ty::Primitive(_))
        && !matches!(right.as_ref(), Ty::Primitive(_))
    {
        return Ty::Array(Box::new(lub(left, right, cx)));
    }
    let number = Ty::parse("Number");
    if cx.strict(a, &number) && cx.strict(b, &number) {
        return number;
    }
    cx.common_parent
        .as_ref()
        .and_then(|parent| parent(a, b))
        .filter(|parent| cx.strict(a, parent) && cx.strict(b, parent))
        .unwrap_or_else(|| Ty::parse("Object"))
}

/// Infers type parameters from invocation constraints and declared upper bounds.
pub(crate) fn infer_with(
    type_params: &[String],
    formal: &[Ty],
    actual: &[Ty],
    cx: &Context<'_>,
) -> Option<HashMap<String, Ty>> {
    solve(type_params, formal, actual, cx, &[])
}

pub(crate) fn infer_target(
    type_params: &[String],
    formal: &[Ty],
    actual: &[Ty],
    cx: &Context<'_>,
    result: &Ty,
    target: &Ty,
) -> Option<HashMap<String, Ty>> {
    solve(type_params, formal, actual, cx, &[(result, target)])
}

pub(crate) fn infer_with_upper_constraints(
    type_params: &[String],
    formal: &[Ty],
    actual: &[Ty],
    constraints: &[(&Ty, &Ty)],
    cx: &Context<'_>,
) -> Option<HashMap<String, Ty>> {
    solve(type_params, formal, actual, cx, constraints)
}

pub(crate) fn infer_upper_constraints(
    type_params: &[String],
    constraints: &[(&Ty, &Ty)],
    cx: &Context<'_>,
) -> Option<HashMap<String, Ty>> {
    solve(type_params, &[], &[], cx, constraints)
}

fn incorporate(type_params: &[String], bounds: &mut HashMap<String, Bounds>) {
    // A bound such as T extends U propagates T's lower constraints to U.
    for _ in 0..type_params.len() {
        let mut propagated = Vec::new();
        for param in type_params {
            let Some(entry) = bounds.get(parameter_name(param)) else {
                continue;
            };
            for upper in bounds_of(param) {
                if let Ty::Named(name, args) = upper
                    && args.is_empty()
                    && bounds.contains_key(&name)
                {
                    propagated.extend(
                        entry
                            .lower
                            .iter()
                            .chain(&entry.equal)
                            .map(|value| (name.clone(), value.clone())),
                    );
                }
            }
        }
        let mut changed = false;
        for (name, value) in propagated {
            if let Some(entry) = bounds.get_mut(&name)
                && !entry.lower.contains(&value)
            {
                entry.lower.push(value);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

fn complete_bindings(
    type_params: &[String],
    bounds: &HashMap<String, Bounds>,
    bindings: &mut HashMap<String, Ty>,
) {
    // Resolve unconstrained variables from their non-recursive upper bounds.
    for _ in 0..=type_params.len() {
        for param in type_params {
            let name = parameter_name(param);
            if bindings.contains_key(name) {
                continue;
            }
            let upper = bounds_of(param)
                .into_iter()
                .map(|b| substitute(&b, bindings))
                .find(|b| !contains_variable(b, bounds));
            if let Some(upper) = upper {
                bindings.insert(name.to_owned(), upper);
            }
        }
    }
    for param in type_params {
        // A recursive upper bound without an input is still an inference variable
        // during applicability. Invocation typing may resolve it from the target.
        let name = parameter_name(param);
        bindings
            .entry(name.to_owned())
            .or_insert_with(|| Ty::parse(name));
    }
}
fn reduce_projected_bounds(
    type_params: &[String],
    bounds: &mut HashMap<String, Bounds>,
    cx: &Context<'_>,
) -> bool {
    fn incompatible_equality(formal: &Ty, actual: &Ty, bounds: &HashMap<String, Bounds>) -> bool {
        match (formal, actual) {
            (Ty::Named(name, args), Ty::Wildcard(_)) if args.is_empty() => {
                bounds.contains_key(name)
            }
            (Ty::Named(_, formals), Ty::Named(_, actuals)) => formals
                .iter()
                .zip(actuals)
                .any(|(formal, actual)| incompatible_equality(formal, actual, bounds)),
            (Ty::Array(formal), Ty::Array(actual)) => incompatible_equality(formal, actual, bounds),
            // A wildcard in a declared bound imposes containment, not equality.
            _ => false,
        }
    }
    for param in type_params {
        let variable = parameter_name(param);
        for upper in bounds_of(param) {
            let Ty::Named(name, args) = &upper else {
                continue;
            };
            if args.is_empty() {
                continue;
            }
            let projections: Vec<_> = bounds
                .get(variable)
                .expect("all variables have a bound set")
                .lower
                .iter()
                .chain(&bounds[variable].equal)
                .chain(&bounds[variable].upper)
                .filter_map(|ty| {
                    if matches!(ty,Ty::Named(n,params) if cx.same_class(n,name)&&!params.is_empty())
                    {
                        Some(ty.clone())
                    } else {
                        cx.project(ty, name)
                    }
                })
                .collect();
            for base in projections {
                if incompatible_equality(&upper, &base, bounds) {
                    return false;
                }
                reduce(&upper, &base, Direction::Lower, bounds, cx);
            }
        }
    }
    true
}

// Capture conversion is applied to the invocation argument's outermost
// parameterization, not recursively to wildcards nested inside its arguments.
fn nested_wildcard_equality(
    formal: &Ty,
    actual: &Ty,
    bounds: &HashMap<String, Bounds>,
    depth: usize,
    cx: &Context<'_>,
) -> bool {
    match (formal, actual) {
        (Ty::Named(name, args), Ty::Wildcard(_)) if args.is_empty() => {
            depth > 1 && bounds.contains_key(name)
        }
        (Ty::Named(f, fs), Ty::Named(a, actuals)) if cx.same_class(f, a) => fs
            .iter()
            .zip(actuals)
            .any(|(f, a)| nested_wildcard_equality(f, a, bounds, depth + 1, cx)),
        (Ty::Named(name, args), Ty::Named(..)) if !args.is_empty() => cx
            .project(actual, name)
            .is_some_and(|base| nested_wildcard_equality(formal, &base, bounds, depth, cx)),
        (Ty::Array(f), Ty::Array(a)) => nested_wildcard_equality(f, a, bounds, depth, cx),
        _ => false,
    }
}

fn initial_bounds(params: &[String]) -> HashMap<String, Bounds> {
    params
        .iter()
        .map(|p| (parameter_name(p).to_owned(), Bounds::default()))
        .collect()
}
// JLS 7 §15.12.2.7–8. Resolve input constraints before considering the
// assignment target. Declared bounds validate these choices; unlike JLS 18,
// they do not propagate a later argument back into an already inferred one.
fn infer_java7(
    params: &[String],
    mut bounds: HashMap<String, Bounds>,
    cx: &Context<'_>,
    is_interface: &dyn Fn(&Ty) -> bool,
    targets: &[(&Ty, &Ty)],
) -> Option<HashMap<String, Ty>> {
    let mut fixed = HashMap::new();
    for (name, entry) in &bounds {
        if let Some(value) = entry.equal.first() {
            if entry
                .equal
                .iter()
                .skip(1)
                .any(|other| matches!(value, Ty::Wildcard(_)) || !cx.same_type(value, other))
                || matches!(value, Ty::Wildcard(_)) && !entry.lower.is_empty()
            {
                return None;
            }
            fixed.insert(name.clone(), value.clone());
        } else if let Some(value) = entry
            .lower
            .iter()
            .map(|ty| match ty {
                Ty::Wildcard(Some((Bound::Extends, b))) => b.as_ref().clone(),
                Ty::Wildcard(_) => Ty::parse("Object"),
                _ => ty.clone(),
            })
            .reduce(|a, b| lub(&a, &b, cx))
        {
            fixed.insert(name.clone(), value);
        }
    }
    for &(result, target) in targets {
        let result = substitute(result, &fixed);
        reduce(&result, target, Direction::Upper, &mut bounds, cx);
    }
    for param in params {
        let name = parameter_name(param);
        if fixed.contains_key(name) {
            continue;
        }
        let entry = bounds.get(name)?;
        if let Some(equal) = entry.equal.first() {
            fixed.insert(name.to_owned(), equal.clone());
            continue;
        }
        let declared = bounds_of(param);
        let upper: Vec<_> = declared
            .iter()
            .chain(&entry.upper)
            .map(|b| substitute(b, &fixed))
            .collect();
        if let Some(ty) = upper.iter().find(|u| {
            !contains_variable(u, &bounds) && upper.iter().all(|other| cx.strict(u, other))
        }) {
            fixed.insert(name.to_owned(), ty.clone());
        } else if !entry.upper.is_empty() {
            // Unrelated interface upper bounds admit an intersection. A pair
            // of unrelated class bounds has no greatest lower bound.
            if upper.iter().any(|u| contains_variable(u, &bounds))
                || upper.iter().filter(|u| !is_interface(u)).count() > 1
            {
                return None;
            }
            fixed.insert(
                name.to_owned(),
                Ty::Named(
                    upper
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("&"),
                    Vec::new(),
                ),
            );
        }
    }
    complete_bindings(params, &bounds, &mut fixed);
    for param in params {
        let name = parameter_name(param);
        let value = fixed.get(name)?;
        for declared in bounds_of(param) {
            let bound = substitute(&declared, &fixed);
            if contains_variable(&bound, &bounds)
                && !contains_variable(value, &bounds)
                && !cx.strict(value, &bound)
            {
                return None;
            }
        }
    }
    validate_bindings(params, &bounds, &fixed, cx)?;
    Some(fixed)
}
fn solve(
    type_params: &[String],
    formal: &[Ty],
    actual: &[Ty],
    cx: &Context<'_>,
    targets: &[(&Ty, &Ty)],
) -> Option<HashMap<String, Ty>> {
    if formal.len() != actual.len() {
        return None;
    }
    let mut bounds = initial_bounds(type_params);
    for (f, a) in formal.iter().zip(actual) {
        if nested_wildcard_equality(f, a, &bounds, 0, cx) {
            return None;
        }
        reduce(f, a, Direction::Lower, &mut bounds, cx);
    }
    if let crate::relation::Inference::Java7 { is_interface } = &cx.inference {
        return infer_java7(type_params, bounds, cx, is_interface.as_ref(), targets);
    }
    for (result, target) in targets {
        reduce(result, target, Direction::Upper, &mut bounds, cx);
    }
    incorporate(type_params, &mut bounds);
    if !reduce_projected_bounds(type_params, &mut bounds, cx) {
        return None;
    }
    incorporate(type_params, &mut bounds);
    resolve_bounds(type_params, &bounds, cx)
}

fn recursive_parameter(param: &str, name: &str) -> bool {
    param.split_once(" extends ").is_some_and(|(_, upper)| {
        upper
            .split(|ch: char| !ch.is_alphanumeric() && !matches!(ch, '_' | '$'))
            .any(|word| word == name)
    })
}
fn resolve_bounds(
    type_params: &[String],
    bounds: &HashMap<String, Bounds>,
    cx: &Context<'_>,
) -> Option<HashMap<String, Ty>> {
    let mut bindings = HashMap::new();
    for param in type_params {
        let name = parameter_name(param);
        let entry = bounds.get(name)?;
        let value = if entry.equal.contains(&Ty::Error) {
            Some(Ty::Error)
        } else if let Some(first) = entry.equal.first() {
            // Capture conversion is fresh at every argument occurrence.
            // Two invariant formal occurrences cannot equate independent captures.
            if (matches!(first, Ty::Wildcard(_)) && entry.equal.len() > 1)
                || entry.equal.iter().any(|other| !cx.same_type(other, first))
            {
                return None;
            }
            Some(first.clone())
        } else if entry.lower.is_empty()
            && entry.upper.is_empty()
            && recursive_parameter(param, name)
        {
            // Leave an unconstrained recursive variable open until target typing.
            Some(Ty::parse(name))
        } else if entry.lower.is_empty()
            && !entry.upper.is_empty()
            && entry
                .upper
                .iter()
                .all(|upper| matches!(upper, Ty::Named(n, args) if n == name && args.is_empty()))
        {
            Some(Ty::parse(name))
        } else {
            entry
                .lower
                .iter()
                .cloned()
                .reduce(|a, b| lub(&a, &b, cx))
                .or_else(|| {
                    let declared = bounds_of(param);
                    entry
                        .upper
                        .iter()
                        .chain(&declared)
                        .find(|value| {
                            !contains_variable(value, bounds)
                                && entry.upper.iter().chain(&declared).all(|upper| {
                                    contains_variable(upper, bounds) || cx.strict(value, upper)
                                })
                        })
                        .cloned()
                        .or_else(|| {
                            if declared.len() < 2
                                || declared.iter().any(|bound| contains_variable(bound, bounds))
                            {
                                return None;
                            }
                            let intersection = Ty::Named(
                                declared.iter().map(ToString::to_string).collect::<Vec<_>>().join("&"),
                                Vec::new(),
                            );
                            entry.upper.iter().all(|upper| {
                                contains_variable(upper, bounds) || cx.strict(&intersection, upper)
                            }).then_some(intersection)
                        })
                        .or_else(|| {
                            let candidates = || entry.upper.iter().chain(&declared);
                            let variable = candidates().find(|ty| {
                                !contains_variable(ty, bounds) && cx.is_unbounded_variable(ty)
                            })?;
                            let other = candidates().find(|ty| {
                                matches!(ty, Ty::Named(name, args) if args.is_empty() && !name.contains('&'))
                                    && !cx.strict(variable, ty)
                            })?;
                            let intersection = Ty::Named(format!("{variable}&{other}"), Vec::new());
                            candidates()
                                .all(|upper| cx.strict(&intersection, upper))
                                .then_some(intersection)
                        })
                })
        };
        if let Some(mut value) = value {
            if entry.equal.is_empty() && !entry.lower.is_empty() {
                let declared = bounds_of(param);
                let upper_bounds = || entry.upper.iter().chain(&declared);
                if upper_bounds()
                    .any(|upper| !contains_variable(upper, bounds) && !cx.strict(&value, upper))
                    && let Some(upper) = upper_bounds().find(|candidate| {
                        !contains_variable(candidate, bounds)
                            && entry.lower.iter().all(|lower| cx.strict(lower, candidate))
                            && upper_bounds().all(|upper| {
                                contains_variable(upper, bounds) || cx.strict(candidate, upper)
                            })
                    })
                {
                    value = upper.clone();
                }
            }
            bindings.insert(name.to_owned(), value);
        }
    }
    complete_bindings(type_params, bounds, &mut bindings);
    validate_bindings(type_params, bounds, &bindings, cx)?;
    Some(bindings)
}

fn validate_bindings(
    type_params: &[String],
    bounds: &HashMap<String, Bounds>,
    bindings: &HashMap<String, Ty>,
    cx: &Context<'_>,
) -> Option<()> {
    for param in type_params {
        let value = bindings.get(parameter_name(param))?;
        let entry = bounds.get(parameter_name(param))?;
        if matches!(value,Ty::Named(n,args) if args.is_empty()&&n==parameter_name(param)) {
            continue;
        }
        if entry.lower.iter().any(|lower| {
            if matches!(value,Ty::Wildcard(None)) && matches!(lower,Ty::Named(n,_) if matches!(n.as_str(),"Object"|"java.lang.Object")) && entry.equal.len()==1 {return false;}
            let lower = substitute(lower, bindings);
            !contains_variable(&lower, bounds)
                && !cx.same_type(&lower, value)
                && !cx.is_assignable(&lower, value)
        }) || entry.upper.iter().any(|upper| {
            let upper = substitute(upper, bindings);
            !contains_variable(&upper, bounds) && !cx.contained_subtype(value, &upper)
        }) {
            return None;
        }
        for upper in bounds_of(param) {
            let upper = substitute(&upper, bindings);
            if !contains_variable(&upper, bounds) && !cx.is_assignable(value, &upper) {
                return None;
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_raw_enum_against_parameterized_comparator_bound() {
        let cx = Context::new(|_, _| false, |_, _| None);
        assert!(
            infer_with(
                &["T".to_owned()],
                &[Ty::parse("T[]"), Ty::parse("Comparator<? super T>")],
                &[Ty::parse("Enum[]"), Ty::parse("Comparator<Enum<?>>")],
                &cx,
            )
            .is_none()
        );
    }
    #[test]
    fn rejects_nested_super_containment_with_incompatible_bounds() {
        let cx = Context::new(|_, _| false, |_, _| None);
        assert!(
            infer_with(
                &["T".to_owned()],
                &[Ty::parse("T"), Ty::parse("List<? super List<T>>")],
                &[
                    Ty::parse("String"),
                    Ty::parse("List<? super List<? extends Number>>")
                ],
                &cx,
            )
            .is_none()
        );
    }
    #[test]
    fn captured_upper_bound_does_not_satisfy_invariant_parameterization() {
        let cx = Context::new(|_, _| false, |_, _| None);
        assert!(
            infer_with(
                &[
                    "A".to_owned(),
                    "B".to_owned(),
                    "C extends Foo<A, B>".to_owned()
                ],
                &[Ty::parse("Class<C>")],
                &[Ty::parse("Class<? extends Foo<?, ?>>")],
                &cx,
            )
            .is_none()
        );
    }
    #[test]
    fn self_referential_super_constraint_remains_symbolic() {
        let cx = Context::new(|_, _| false, |_, _| None);
        let bindings = infer_with(
            &["B".to_owned()],
            &[
                Ty::parse("List<? super B>"),
                Ty::parse("Collection<? super B>"),
            ],
            &[
                Ty::parse("List<? super B>"),
                Ty::parse("Collection<? super B>"),
            ],
            &cx,
        )
        .expect("the enclosing type variable satisfies itself");
        assert_eq!(bindings["B"], Ty::parse("B"));
    }
    #[test]
    fn infers_nested_arguments_and_rejects_conflicting_equalities() {
        let cx = Context::new(|_, _| false, |_, _| None);
        let vars = vec!["T".to_owned()];
        let result = infer_with(
            &vars,
            &[Ty::parse("List<T>"), Ty::parse("T")],
            &[Ty::parse("List<Integer>"), Ty::parse("int")],
            &cx,
        )
        .expect("compatible arguments");
        assert_eq!(result["T"], Ty::parse("Integer"));
        assert!(
            infer_with(
                &vars,
                &[Ty::parse("List<T>"), Ty::parse("List<T>")],
                &[Ty::parse("List<Integer>"), Ty::parse("List<String>")],
                &cx
            )
            .is_none()
        );
    }
    #[test]
    fn target_respects_declared_upper_bound_and_preserves_wildcard_capture() {
        let cx = Context::new(|_, _| false, |_, _| None);
        let vars = vec!["T extends Number".to_owned()];
        let result = infer_target(&vars, &[], &[], &cx, &Ty::parse("T"), &Ty::parse("Object"))
            .expect("Number satisfies the target and declaration");
        assert_eq!(result["T"], Ty::parse("Number"));
        let result = infer_with(
            &["T".to_owned()],
            &[Ty::parse("List<T>")],
            &[Ty::parse("List<? extends Number>")],
            &cx,
        )
        .expect("wildcard capture is retained");
        assert_eq!(result["T"], Ty::parse("? extends Number"));
    }
    #[test]
    fn infers_extends_constraints_from_capture_upper_bounds() {
        let cx = Context::new(|_, _| false, |_, _| None);
        for actual in ["List<?>", "List<? super Number>"] {
            let result = infer_with(
                &["T".to_owned()],
                &[Ty::parse("List<? extends T>")],
                &[Ty::parse(actual)],
                &cx,
            )
            .expect("capture has Object as its upper bound");
            assert_eq!(result["T"], Ty::parse("Object"));
            assert!(
                infer_with(
                    &["T extends Number".to_owned()],
                    &[Ty::parse("List<? extends T>")],
                    &[Ty::parse(actual)],
                    &cx,
                )
                .is_none()
            );
        }
        let cx = cx.with_capture_bound(|_, _| Some(Ty::parse("Number")));
        let result = infer_with(
            &["T extends Number".to_owned()],
            &[Ty::parse("List<? extends T>")],
            &[Ty::parse("List<?>")],
            &cx,
        )
        .expect("the declared capture upper bound constrains T");
        assert_eq!(result["T"], Ty::parse("Number"));
    }
    #[test]
    fn substitution_terminates_on_recursive_bindings() {
        let bindings = HashMap::from([
            ("T".to_owned(), Ty::parse("List<U>")),
            ("U".to_owned(), Ty::parse("T")),
        ]);
        assert_eq!(substitute(&Ty::parse("T"), &bindings), Ty::parse("List<T>"));
    }
    #[test]
    fn method_reference_constraints_combine_argument_and_result_bounds() {
        let mut cx = Context::new(
            |a, b| matches!((a, b), ("Lit" | "Lam", "Term")),
            |_, _| None,
        );
        cx.common_parent = Some(Box::new(|a, b| {
            (matches!(a, Ty::Named(name, _) if name == "Lit" || name == "Lam")
                && matches!(b, Ty::Named(name, _) if name == "Lit" || name == "Lam"))
            .then(|| Ty::parse("Term"))
        }));
        let t = Ty::parse("T");
        let term = Ty::parse("Term");
        let result = infer_with_upper_constraints(
            &["T".to_owned()],
            &[t.clone(), t.clone()],
            &[Ty::parse("Lit"), Ty::parse("Lam")],
            &[(&t, &term)],
            &cx,
        )
        .expect("both inputs and the constructor result share Term");
        assert_eq!(result["T"], term);
        assert!(
            infer_with_upper_constraints(
                &["T".to_owned()],
                std::slice::from_ref(&t),
                &[Ty::parse("String")],
                &[(&t, &term)],
                &cx,
            )
            .is_none()
        );
    }
    #[test]
    fn propagates_dependent_bounds() {
        let cx = Context::new(|_, _| false, |_, _| None);
        let vars = vec!["T extends U".to_owned(), "U extends Number".to_owned()];
        let result = infer_with(&vars, &[Ty::parse("T")], &[Ty::parse("Integer")], &cx)
            .expect("dependent bound");
        assert_eq!(result["U"], Ty::parse("Integer"));
        assert!(infer_with(&vars, &[Ty::parse("T")], &[Ty::parse("String")], &cx).is_none());
    }
}
