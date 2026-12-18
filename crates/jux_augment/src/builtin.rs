use jux_stub::{FieldDeclShape, MethodDeclShape, ParamShape, TypeKind};

use crate::{AugmentedClass, SyntheticOrigin, TriggerDecl};

fn origin(trigger_decl: TriggerDecl) -> SyntheticOrigin {
    SyntheticOrigin {
        trigger_decl,
        annotation_idx: None,
    }
}

fn method(
    name: &str,
    return_type: &str,
    params: Vec<ParamShape>,
    modifiers: &str,
) -> MethodDeclShape {
    MethodDeclShape {
        name: name.to_owned(),
        return_type: return_type.to_owned(),
        params,
        modifiers: modifiers.to_owned(),
        ..Default::default()
    }
}

fn param(name: &str, ty: &str) -> ParamShape {
    ParamShape {
        name: name.to_owned(),
        ty: ty.to_owned(),
        ..Default::default()
    }
}

fn component_param(field: &FieldDeclShape) -> ParamShape {
    let varargs = field.modifiers == "varargs";
    let ty = if varargs {
        field.ty.strip_suffix("[]").unwrap_or(&field.ty)
    } else {
        &field.ty
    };
    ParamShape {
        varargs,
        ..param(&field.name, ty)
    }
}

pub(crate) fn augment(class: &mut AugmentedClass) {
    match class.declaration.kind {
        TypeKind::Record => {
            let components = class.declaration.components.clone();
            for (index, component) in components.iter().enumerate() {
                let anchor = origin(TriggerDecl::Component(crate::origin_index(index)));
                class.add_field(
                    FieldDeclShape {
                        name: component.name.clone(),
                        ty: component.ty.clone(),
                        modifiers: "private final".into(),
                        annotations: component.annotations.clone(),
                        ..Default::default()
                    },
                    anchor,
                );
                class.add_method(
                    method(&component.name, &component.ty, Vec::new(), "public"),
                    anchor,
                );
            }
            let params: Vec<_> = components.iter().map(component_param).collect();
            let name = class.declaration.name.clone();
            class.add_method(
                MethodDeclShape {
                    name,
                    params,
                    modifiers: "public".into(),
                    constructor: true,
                    ..Default::default()
                },
                origin(TriggerDecl::Type),
            );
            class.add_method(
                method(
                    "equals",
                    "boolean",
                    vec![param("o", "Object")],
                    "public final",
                ),
                origin(TriggerDecl::Type),
            );
            class.add_method(
                method("hashCode", "int", Vec::new(), "public final"),
                origin(TriggerDecl::Type),
            );
            class.add_method(
                method("toString", "String", Vec::new(), "public final"),
                origin(TriggerDecl::Type),
            );
        }
        TypeKind::Enum => {
            let name = class.declaration.name.clone();
            if class.declaration.extends.is_empty() {
                class
                    .declaration
                    .extends
                    .push(format!("java.lang.Enum<{name}>"));
            }
            class.add_method(
                method("values", &format!("{name}[]"), Vec::new(), "public static"),
                origin(TriggerDecl::Type),
            );
            class.add_method(
                method(
                    "valueOf",
                    &name,
                    vec![param("name", "String")],
                    "public static",
                ),
                origin(TriggerDecl::Type),
            );
            if !class.declaration.methods.iter().any(|m| m.constructor) {
                class.add_method(
                    MethodDeclShape {
                        name,
                        modifiers: "private".into(),
                        constructor: true,
                        ..Default::default()
                    },
                    origin(TriggerDecl::Type),
                );
            }
        }
        TypeKind::Compact
            if !class
                .declaration
                .modifiers
                .split_whitespace()
                .any(|m| m == "final") =>
        {
            class.declaration.modifiers.push_str(" final");
        }
        _ => {}
    }
}
