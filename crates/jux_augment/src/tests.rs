use crate::{AugmentedClass, LombokConfig, builtin};
use jux_stub::{FieldDeclShape, MethodDeclShape, ParamShape, TypeDeclShape, TypeKind};

#[test]
fn record_synthesis_suppresses_explicit_accessor_and_constructor() {
    let component = FieldDeclShape {
        name: "x".into(),
        ty: "int".into(),
        ..Default::default()
    };
    let declaration = TypeDeclShape {
        name: "Point".into(),
        kind: TypeKind::Record,
        components: vec![component],
        methods: vec![
            MethodDeclShape {
                name: "x".into(),
                return_type: "int".into(),
                ..Default::default()
            },
            MethodDeclShape {
                name: "Point".into(),
                constructor: true,
                params: vec![ParamShape {
                    name: "x".into(),
                    ty: "int".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut class = AugmentedClass {
        field_origins: Vec::new(),
        method_origins: vec![None; declaration.methods.len()],
        declaration,
        accessors: Vec::new(),
        nested_types: Vec::new(),
    };
    builtin::augment(&mut class);
    assert_eq!(
        class
            .declaration
            .methods
            .iter()
            .filter(|m| m.name == "x")
            .count(),
        1
    );
    assert_eq!(
        class
            .declaration
            .methods
            .iter()
            .filter(|m| m.constructor)
            .count(),
        1
    );
    assert_eq!(class.declaration.fields[0].modifiers, "private final");
    assert!(class.field_origins[0].is_some());
}

#[test]
fn config_applies_list_operations_in_order() {
    let config = LombokConfig::parse(
        "lombok.accessors.prefix += m\nlombok.accessors.prefix += _\nlombok.accessors.prefix -= m\nlombok.accessors.chain = true\n",
    );
    assert_eq!(config.values("lombok.accessors.prefix"), ["_"]);
    assert_eq!(config.value("lombok.accessors.chain"), Some("true"));
}
