//! Three-phase Java method invocation overload selection.

use crate::infer_jls18;
use crate::relation::Context;
use crate::ty::Ty;
use std::collections::HashMap;

/// The signature relevant to an invocation candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    /// Formal parameter types, with the final varargs parameter represented as an array.
    pub(crate) params: Vec<Ty>,
    /// Method type parameter declarations.
    pub(crate) type_params: Vec<String>,
    /// Whether the final formal parameter accepts variable arity.
    pub(crate) varargs: bool,
}
/// An invocation argument, including expressions whose type depends on their target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Argument {
    /// An expression with an independently known type.
    Typed(Ty),
    /// A lambda with its syntactic parameter count and value compatibility.
    Lambda { arity: usize, returns_value: bool },
    /// A lambda classified by the shape of its body.
    ShapedLambda {
        arity: usize,
        void_compatible: bool,
        value_compatible: bool,
        explicitly_typed: bool,
        hint: Option<Ty>,
        result_hint: Option<Ty>,
    },
    /// An exact method reference with a non-generic fixed-arity declaration.
    ExactMethodReference { params: Vec<Ty>, result: Ty },
    /// A method reference whose target type is inferred during selection.
    MethodReference,
}
/// Result of overload selection; the index refers to the input candidate slice.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Resolution {
    /// Exactly one most-specific method exists.
    Unique(usize, HashMap<String, Ty>),
    /// Multiple incomparable methods are applicable.
    Ambiguous,
    /// No method is applicable.
    None,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Strict,
    Loose,
    Varargs,
}

fn applicable(
    candidate: &Candidate,
    args: &[Argument],
    phase: Phase,
    cx: &Context<'_>,
) -> Option<(Vec<Ty>, HashMap<String, Ty>)> {
    let params = &candidate.params;
    let expanded = if phase == Phase::Varargs {
        if !candidate.varargs || params.is_empty() || args.len() < params.len() - 1 {
            return None;
        }
        let Ty::Array(component) = params.last()? else {
            return None;
        };
        let mut expanded = params[..params.len() - 1].to_vec();
        expanded.resize(args.len(), (**component).clone());
        expanded
    } else {
        if params.len() != args.len() {
            return None;
        }
        params.clone()
    };
    // Poly expressions are checked after their target has been instantiated.
    let actual: Vec<_> = args
        .iter()
        .map(|arg| match arg {
            Argument::Typed(ty) => ty.clone(),
            _ => Ty::Error,
        })
        .collect();
    let bindings = infer_jls18::infer_with(&candidate.type_params, &expanded, &actual, cx)?;
    let formals: Vec<_> = expanded
        .iter()
        .map(|ty| infer_jls18::substitute(ty, &bindings))
        .collect();
    let valid = args.iter().zip(&formals).zip(&expanded).all(|((arg, formal), original)| {
        let inference_variable = matches!(original, Ty::Named(name, parameters) if parameters.is_empty()
            && candidate.type_params.iter().any(|p| p.split_whitespace().next() == Some(name.as_str()))
            && !expanded.iter().zip(&actual).any(|(other,ty)|other==original && !matches!(ty,Ty::Null|Ty::Error)));
        match arg {
            Argument::Typed(ty) => {
                if phase == Phase::Strict {
                    cx.strict(ty, formal)
                } else {
                    cx.is_assignable(ty, formal)
                }
            }
            Argument::Lambda { arity, returns_value } => {
                cx.functional(formal).map_or(inference_variable, |(params, result)| {
                    params.len() == *arity && (*returns_value || result == Ty::Void)
                })
            }
            Argument::ShapedLambda { arity, void_compatible, value_compatible, hint, .. } => {
                cx.functional(formal).map_or(inference_variable, |(params, result)| {
                    params.len() == *arity && if result == Ty::Void {
                        *void_compatible
                    } else {
                        *value_compatible && hint.as_ref().is_none_or(|value| *value!=Ty::Void && cx.is_assignable(value,&result))
                    }
                })
            }
            Argument::MethodReference => inference_variable || cx.functional(formal).is_some(),
            Argument::ExactMethodReference{params,result} => inference_variable || cx.functional(formal).is_some_and(|(inputs,output)|inputs.len()==params.len() && (*result!=Ty::Void || output==Ty::Void)),
        }
    });
    if !valid {
        return None;
    }
    let mut formals = formals;
    if phase == Phase::Varargs
        && args.len() < params.len()
        && let Some(Ty::Array(component)) = params.last()
    {
        formals.push(infer_jls18::substitute(component, &bindings));
    }
    Some((formals, bindings))
}
fn more_specific(a: &[Ty], b: &[Ty], args: &[Argument], cx: &Context<'_>) -> bool {
    let mut strict = false;
    for (index, (x, y)) in a.iter().zip(b).enumerate() {
        if cx.strict(x, y) {
            strict |= !cx.strict(y, x);
            continue;
        }
        // Structural specificity applies to explicitly typed lambdas
        // (JLS 15.12.2.5), including zero-parameter lambdas.
        if let Some(arg) = args.get(index)
            && !cx.strict(y, x)
            && let (Some((xp, xr, xb)), Some((yp, yr, yb))) =
                (cx.functional_details(x), cx.functional_details(y))
            && xp.len() == yp.len()
            && xp.iter().zip(&yp).all(|(a, b)| cx.same_type(a, b))
            && xb.len() == yb.len()
            && xb.iter().zip(&yb).all(|(a, b)| {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| cx.same_type(a, b))
            })
            && let Some(result_hint) = match arg {
                Argument::ShapedLambda {
                    explicitly_typed: true,
                    value_compatible: true,
                    result_hint,
                    ..
                } => Some(result_hint.as_ref()),
                Argument::ExactMethodReference { params, result }
                    if xp.len() == params.len()
                        && xp.iter().zip(params).all(|(a, p)| cx.is_assignable(a, p)) =>
                {
                    Some(Some(result))
                }
                _ => None,
            }
        {
            let result_order = match (&xr, &yr) {
                (_, Ty::Void) => Some(xr != Ty::Void),
                (Ty::Named(..) | Ty::Array(_), Ty::Named(..) | Ty::Array(_))
                    if cx.strict(&xr, &yr) =>
                {
                    Some(!cx.strict(&yr, &xr))
                }
                (Ty::Primitive(_), Ty::Primitive(_)) if xr == yr => Some(false),
                (Ty::Primitive(_), Ty::Named(..) | Ty::Array(_))
                    if matches!(result_hint, Some(Ty::Primitive(_))) =>
                {
                    Some(true)
                }
                (Ty::Named(..) | Ty::Array(_), Ty::Primitive(_))
                    if matches!(result_hint, Some(Ty::Named(..) | Ty::Array(_))) =>
                {
                    Some(true)
                }
                _ => None,
            };
            if let Some(result_strict) = result_order {
                strict |= result_strict;
                continue;
            }
        }
        return false;
    }
    strict
}

fn mentions_descriptor_variable(ty: &Ty) -> bool {
    match ty {
        Ty::Named(name, args) => {
            name.starts_with('#') || args.iter().any(mentions_descriptor_variable)
        }
        Ty::Array(inner) | Ty::Wildcard(Some((_, inner))) => mentions_descriptor_variable(inner),
        _ => false,
    }
}

fn more_specific_than_generic(
    specific: &[Ty],
    generic: &Candidate,
    args: &[Argument],
    cx: &Context<'_>,
) -> bool {
    if generic.type_params.is_empty() || specific.len() != generic.params.len() {
        return false;
    }
    let mut formals = Vec::new();
    let mut actuals = Vec::new();
    for ((specific, generic), arg) in specific.iter().zip(&generic.params).zip(args) {
        if !matches!(
            arg,
            Argument::ExactMethodReference { .. }
                | Argument::ShapedLambda {
                    explicitly_typed: true,
                    ..
                }
        ) {
            continue;
        }
        let (Some((sp, sr, _)), Some((gp, gr, _))) = (
            cx.functional_details(specific),
            cx.functional_details(generic),
        ) else {
            continue;
        };
        if sp.len() != gp.len() {
            return false;
        }
        formals.extend(gp);
        actuals.extend(sp);
        formals.push(gr);
        actuals.push(sr);
    }
    if formals.is_empty() {
        return false;
    }
    let Some(bindings) = infer_jls18::infer_with(&generic.type_params, &formals, &actuals, cx)
    else {
        return false;
    };
    if bindings.values().any(mentions_descriptor_variable) {
        return false;
    }
    let inferred: Vec<_> = generic
        .params
        .iter()
        .map(|p| infer_jls18::substitute(p, &bindings))
        .collect();
    more_specific(specific, &inferred, args, cx)
}

fn unbounded_variable(ty: &Ty, candidate: &Candidate) -> bool {
    matches!(ty, Ty::Named(name, args) if args.is_empty()
        && candidate.type_params.iter().any(|param| param.trim() == name))
}

fn structurally_more_specific(a: &Candidate, b: &Candidate) -> bool {
    a.params.len() == b.params.len()
        && a.params.iter().zip(&b.params).all(|(a_ty, b_ty)| {
            a_ty == b_ty || (unbounded_variable(b_ty, b) && !unbounded_variable(a_ty, a))
        })
        && a.params
            .iter()
            .zip(&b.params)
            .any(|(a_ty, b_ty)| unbounded_variable(b_ty, b) && !unbounded_variable(a_ty, a))
}
/// Selects an applicable, maximally specific overload using the source type context.
pub(crate) fn resolve_with(
    candidates: &[Candidate],
    args: &[Argument],
    cx: &Context<'_>,
) -> Resolution {
    for phase in [Phase::Strict, Phase::Loose, Phase::Varargs] {
        let mut applicable: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter_map(|(index, candidate)| {
                applicable(candidate, args, phase, cx).map(|params| (index, params))
            })
            .collect();
        if applicable.is_empty() {
            continue;
        }
        let mut maximal = applicable
            .iter()
            .enumerate()
            .filter(|(_, (index, (params, _)))| {
                !applicable.iter().any(|(other, (other_params, _))| {
                    other != index
                        && ((!(!candidates[*index].type_params.is_empty()
                            && candidates[*index].params != *params
                            && args.iter().any(|arg| {
                                matches!(
                                    arg,
                                    Argument::ExactMethodReference { .. }
                                        | Argument::ShapedLambda { .. }
                                )
                            }))
                            && more_specific(other_params, params, args, cx))
                            || more_specific_than_generic(
                                other_params,
                                &candidates[*index],
                                args,
                                cx,
                            )
                            || structurally_more_specific(&candidates[*other], &candidates[*index])
                            || (!candidates[*index].type_params.is_empty()
                                && candidates[*other].type_params.is_empty()
                                && other_params == params
                                && !params.iter().any(|ty| matches!(ty, Ty::Error))))
                })
            });
        let Some((position, _)) = maximal.next() else {
            return Resolution::None;
        };
        return if maximal.next().is_some() {
            Resolution::Ambiguous
        } else {
            let (index, (_, bindings)) = applicable.swap_remove(position);
            Resolution::Unique(index, bindings)
        };
    }
    Resolution::None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn method(param: &str, varargs: bool) -> Candidate {
        Candidate {
            params: vec![Ty::parse(param)],
            type_params: Vec::new(),
            varargs,
        }
    }
    #[test]
    fn parameterized_formal_beats_bare_type_variable_after_inference() {
        let cx = Context::new(|_, _| false, |_, _| None);
        let methods = [
            Candidate {
                params: vec![Ty::parse("U")],
                type_params: vec!["U".to_owned()],
                varargs: false,
            },
            Candidate {
                params: vec![Ty::parse("C<U>")],
                type_params: vec!["U".to_owned()],
                varargs: false,
            },
        ];
        assert_eq!(
            resolve_with(&methods, &[Argument::Typed(Ty::parse("C<String>"))], &cx),
            Resolution::Unique(1, HashMap::from([("U".to_owned(), Ty::parse("String"))]))
        );
    }
    #[test]
    fn ordinary_signature_wins_equal_instantiated_generic_signature() {
        let cx = Context::new(|_, _| false, |_, _| None);
        let methods = [
            Candidate {
                params: vec![Ty::parse("T")],
                type_params: vec!["T".to_owned()],
                varargs: false,
            },
            method("String", false),
        ];
        assert_eq!(
            resolve_with(&methods, &[Argument::Typed(Ty::parse("String"))], &cx),
            Resolution::Unique(1, HashMap::new())
        );
    }
    #[test]
    fn strict_widening_precedes_boxing_and_varargs() {
        let cx = Context::new(|_, _| false, |_, _| None);
        let methods = [
            method("Integer", false),
            method("long", false),
            method("int[]", true),
        ];
        assert_eq!(
            resolve_with(&methods, &[Argument::Typed(Ty::parse("int"))], &cx),
            Resolution::Unique(1, HashMap::new())
        );
        assert_eq!(
            resolve_with(
                &methods,
                &[
                    Argument::Typed(Ty::parse("int")),
                    Argument::Typed(Ty::parse("int"))
                ],
                &cx
            ),
            Resolution::Unique(2, HashMap::new())
        );
    }
    #[test]
    fn empty_varargs_uses_element_specificity() {
        let cx = Context::new(|_, _| false, |_, _| None);
        let methods = [method("Object[]", true), method("String[]", true)];
        assert_eq!(
            resolve_with(&methods, &[], &cx),
            Resolution::Unique(1, HashMap::new())
        );
    }
    #[test]
    fn lambda_arity_filters_overloads() {
        let cx = Context::new(
            |_, _| false,
            |name, _| match name {
                "Action" => Some((vec![], Ty::Void)),
                "Function" => Some((vec![Ty::parse("String")], Ty::parse("String"))),
                _ => None,
            },
        );
        let methods = [method("Action", false), method("Function", false)];
        assert_eq!(
            resolve_with(
                &methods,
                &[Argument::Lambda {
                    arity: 1,
                    returns_value: true
                }],
                &cx
            ),
            Resolution::Unique(1, HashMap::new())
        );
    }
    #[test]
    fn explicit_lambda_prefers_more_specific_result_type() {
        let cx = Context::new(
            |_, _| false,
            |name, _| match name {
                "Objects" => Some((vec![], Ty::parse("Object"))),
                "Strings" => Some((vec![], Ty::parse("String"))),
                "Ints" => Some((vec![], Ty::parse("int"))),
                "Integers" => Some((vec![], Ty::parse("Integer"))),
                _ => None,
            },
        );
        let lambda = |hint| Argument::ShapedLambda {
            arity: 0,
            void_compatible: false,
            value_compatible: true,
            explicitly_typed: true,
            hint: None,
            result_hint: hint,
        };
        assert_eq!(
            resolve_with(
                &[method("Objects", false), method("Strings", false)],
                &[lambda(None)],
                &cx
            ),
            Resolution::Unique(1, HashMap::new())
        );
        assert_eq!(
            resolve_with(
                &[method("Integers", false), method("Ints", false)],
                &[lambda(Some(Ty::parse("int")))],
                &cx
            ),
            Resolution::Unique(1, HashMap::new())
        );
        assert_eq!(
            resolve_with(
                &[method("Integers", false), method("Ints", false)],
                &[lambda(Some(Ty::parse("Integer")))],
                &cx
            ),
            Resolution::Unique(0, HashMap::new())
        );
    }
    #[test]
    fn implicitly_typed_lambda_does_not_order_unrelated_interfaces() {
        let cx = Context::new(
            |_, _| false,
            |name, _| match name {
                "Objects" => Some((vec![Ty::parse("String")], Ty::parse("Object"))),
                "Strings" => Some((vec![Ty::parse("String")], Ty::parse("String"))),
                _ => None,
            },
        );
        let methods = [method("Objects", false), method("Strings", false)];
        let mut arg = Argument::ShapedLambda {
            arity: 1,
            void_compatible: false,
            value_compatible: true,
            explicitly_typed: false,
            hint: None,
            result_hint: None,
        };
        assert_eq!(
            resolve_with(&methods, &[arg.clone()], &cx),
            Resolution::Ambiguous
        );
        if let Argument::ShapedLambda {
            explicitly_typed, ..
        } = &mut arg
        {
            *explicitly_typed = true;
        }
        assert_eq!(
            resolve_with(&methods, &[arg], &cx),
            Resolution::Unique(1, HashMap::new())
        );
    }
    #[test]
    fn generic_function_descriptors_require_matching_bounds() {
        let descriptor = |name: &str, _: &[Ty]| match name {
            "Objects" => Some((
                vec![Ty::Named("#0".into(), vec![])],
                Ty::parse("Object"),
                vec![vec![Ty::parse("Number")]],
            )),
            "Strings" => Some((
                vec![Ty::Named("#0".into(), vec![])],
                Ty::parse("String"),
                vec![vec![Ty::parse("Number")]],
            )),
            "Other" => Some((
                vec![Ty::Named("#0".into(), vec![])],
                Ty::parse("String"),
                vec![vec![Ty::parse("CharSequence")]],
            )),
            _ => None,
        };
        let cx = Context::new(
            |_, _| false,
            |name, args| descriptor(name, args).map(|(p, r, _)| (p, r)),
        )
        .with_functional_details(descriptor);
        let argument = Argument::ExactMethodReference {
            params: vec![Ty::parse("Object")],
            result: Ty::parse("String"),
        };
        assert_eq!(
            resolve_with(
                &[method("Objects", false), method("Strings", false)],
                std::slice::from_ref(&argument),
                &cx
            ),
            Resolution::Unique(1, HashMap::new())
        );
        assert_eq!(
            resolve_with(
                &[method("Objects", false), method("Other", false)],
                &[argument],
                &cx
            ),
            Resolution::Ambiguous
        );
    }
    #[test]
    fn source_hierarchy_selects_more_specific_overload() {
        let cx = Context::new(|a, b| a == "Child" && b == "Parent", |_, _| None);
        let methods = [method("Parent", false), method("Child", false)];
        assert_eq!(
            resolve_with(&methods, &[Argument::Typed(Ty::parse("Child"))], &cx),
            Resolution::Unique(1, HashMap::new())
        );
    }
}
