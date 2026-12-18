//! Source signatures, subsignatures and declaration-site erasure (JLS 8.4.2, 8.4.8.3).

use super::members::{Hierarchy, Owner, param_name};
use crate::ty::Ty;
use jux_db::SourceDatabase;
use jux_hir::ClassId;
use jux_stub::MethodDeclShape;

/// A method signature viewed from a particular class. Callers group by name and arity.
#[derive(Debug, PartialEq, Eq)]
pub struct MethodSignature {
    bounds: Vec<Vec<Ty>>,
    parameters: Vec<Ty>,
    erasure: Vec<Ty>,
    result: String,
}

fn normalize(ty: &mut Ty, variables: &[String]) {
    match ty {
        Ty::Named(n, args) => {
            if args.is_empty()
                && let Some(index) = variables.iter().position(|p| param_name(p) == n)
            {
                // A Java identifier cannot start with '#'. Alpha-renaming keeps method
                // parameters distinct from same-named class variables on the receiver.
                *n = format!("#{index}");
            } else if n.starts_with("java.lang.") && !n[10..].contains('.') {
                n.drain(..10);
            }
            for arg in args {
                normalize(arg, variables);
            }
        }
        Ty::Array(t) | Ty::Wildcard(Some((_, t))) => normalize(t, variables),
        _ => {}
    }
}

fn erase(ty: &Ty, method: &[String], class: &[String]) -> Ty {
    let Ty::Named(name, _) = ty else {
        return match ty {
            Ty::Array(element) => Ty::Array(Box::new(erase(element, method, class))),
            _ => ty.clone(),
        };
    };
    let mut raw = name.as_str();
    // Invalid cycles are diagnosed on the type parameters. Erasure must still terminate.
    for _ in 0..method.len() + class.len() {
        let Some(param) = method.iter().chain(class).find(|p| param_name(p) == raw) else {
            break;
        };
        raw = param
            .split_once(" extends ")
            .and_then(|(_, s)| s.split(['<', '&', ' ']).next())
            .unwrap_or("Object");
    }
    let mut result = Ty::parse(raw);
    normalize(&mut result, &[]);
    result
}

impl MethodSignature {
    /// Projects `method` declared by `owner` into the type-parameter scope of `class`.
    #[must_use]
    pub fn in_class(
        db: &dyn SourceDatabase,
        class: ClassId,
        owner: ClassId,
        method: &MethodDeclShape,
    ) -> Option<Self> {
        let root = Owner::source(db, class);
        if class == owner {
            return Some(Self::from_owner(&root, method, false));
        }
        let tree = Hierarchy::new(db, class.file(db), root);
        let parent = tree.owners.iter().find(|o| o.class() == Some(owner))?;
        Some(Self::from_owner(parent, method, parent.is_raw()))
    }

    fn from_owner(owner: &Owner<'_>, method: &MethodDeclShape, raw: bool) -> Self {
        let vars = &method.type_params;
        let class = &owner.shape().type_params;
        let project = |mut ty: Ty| {
            normalize(&mut ty, vars);
            owner.replace_params(&mut ty, Some(method));
            normalize(&mut ty, &[]);
            ty
        };
        let mut parameters = Vec::with_capacity(method.params.len());
        let mut erasure = Vec::with_capacity(method.params.len());
        for p in &method.params {
            let mut ty = Ty::parse(&p.ty);
            if p.varargs {
                ty = Ty::Array(Box::new(ty));
            }
            let erased = erase(&ty, vars, class);
            parameters.push(if raw { erased.clone() } else { project(ty) });
            erasure.push(erased);
        }
        let bounds = if raw {
            Vec::new()
        } else {
            vars.iter()
                .map(|p| {
                    let text = p.split_once(" extends ").map_or("Object", |(_, s)| s);
                    text.split('&').map(|b| project(Ty::parse(b))).collect()
                })
                .collect()
        };
        let result = if raw {
            erase(&Ty::parse(&method.return_type), vars, class)
        } else {
            owner.apply(&method.return_type, Some(method))
        };
        Self {
            parameters,
            erasure,
            bounds,
            result: result.to_string(),
        }
    }

    /// Whether this signature can override or hide the other, including raw migration.
    #[must_use]
    pub fn subsignature_of(&self, base: &Self) -> bool {
        if self.parameters == base.parameters
            && self.bounds.len() == base.bounds.len()
            && self
                .bounds
                .iter()
                .zip(&base.bounds)
                .all(|(a, b)| a.len() == b.len() && a.iter().all(|bound| b.contains(bound)))
        {
            return true;
        }
        if !self.bounds.is_empty() || self.parameters.len() != base.parameters.len() {
            return false;
        }
        self.parameters
            .iter()
            .zip(&base.parameters)
            .all(|(left, right)| *left == base.erase_member(right))
    }

    fn erase_member(&self, ty: &Ty) -> Ty {
        match ty {
            Ty::Array(element) => Ty::Array(Box::new(self.erase_member(element))),
            Ty::Named(n, _) => {
                let mut key = n;
                for _ in 0..self.bounds.len() {
                    let Some(index) = key.strip_prefix('#').and_then(|v| v.parse::<usize>().ok())
                    else {
                        break;
                    };
                    let Some(Ty::Named(next, _)) = self.bounds.get(index).and_then(|b| b.first())
                    else {
                        break;
                    };
                    key = next;
                }
                Ty::Named(key.clone(), Vec::new())
            }
            _ => ty.clone(),
        }
    }

    /// Whether the declarations require the same erased parameter descriptor.
    #[must_use]
    pub fn same_erasure(&self, other: &Self) -> bool {
        self.erasure == other.erasure
    }

    /// Return type after adapting the receiver's type arguments.
    #[must_use]
    pub fn return_type(&self) -> &str {
        &self.result
    }
}
