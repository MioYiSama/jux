use std::{path::PathBuf, sync::Arc};

use crate::{AugmentedClass, LombokConfig, augmented_class, builtin};
use jux_base::{CompilationView, Digest, FileId};
use jux_db::{CompilationViewInput, RootDatabase, SourceFile};
use jux_hir::{ClassId, resolve_class};
use jux_stub::{FieldDeclShape, MethodDeclShape, ParamShape, TypeDeclShape, TypeKind};
use salsa::Setter as _;

fn database(source: &str, lombok_config: &str) -> (RootDatabase, SourceFile) {
    let mut db = RootDatabase::new(None);
    let view = CompilationViewInput::new(
        &db,
        CompilationView {
            lombok: true,
            ..CompilationView::default()
        },
        Vec::new(),
        Vec::new(),
    );
    let text: Arc<str> = Arc::from(source);
    let file = SourceFile::new(
        &db,
        FileId::new(0),
        view,
        PathBuf::from("Test.java"),
        Arc::clone(&text),
        Digest::hash(text.as_bytes()),
        lombok_config.to_owned(),
    );
    view.set_files(&mut db).to(vec![file]);
    (db, file)
}

fn class_id(db: &RootDatabase, file: SourceFile, name: &str) -> ClassId {
    resolve_class(db, file, name).unwrap_or_else(|| panic!("expected class named {name}"))
}

fn find_method<'a>(declaration: &'a TypeDeclShape, name: &str) -> &'a MethodDeclShape {
    declaration
        .methods
        .iter()
        .find(|method| method.name == name)
        .unwrap_or_else(|| panic!("expected method named {name}"))
}

fn method_names(declaration: &TypeDeclShape) -> Vec<&str> {
    declaration
        .methods
        .iter()
        .map(|method| method.name.as_str())
        .collect()
}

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

#[test]
fn enum_builtin_synthesis_adds_values_value_of_and_private_constructor() {
    let (db, file) = database("enum Color { RED, GREEN }", "");
    let class = class_id(&db, file, "Color");
    let declaration = &augmented_class(&db, class).declaration;
    assert_eq!(declaration.extends, ["java.lang.Enum<Color>"]);

    let values = find_method(declaration, "values");
    assert_eq!(values.return_type, "Color[]");
    assert_eq!(values.modifiers, "public static");
    assert_eq!(values.params.len(), 0);

    let value_of = find_method(declaration, "valueOf");
    assert_eq!(value_of.return_type, "Color");
    assert_eq!(value_of.modifiers, "public static");
    assert_eq!(value_of.params.len(), 1);
    assert_eq!(value_of.params[0].name, "name");
    assert_eq!(value_of.params[0].ty, "String");

    let constructors: Vec<_> = declaration
        .methods
        .iter()
        .filter(|method| method.constructor)
        .collect();
    assert_eq!(constructors.len(), 1);
    assert_eq!(constructors[0].modifiers, "private");
    assert_eq!(constructors[0].params.len(), 0);
}

#[test]
fn data_with_fluent_chained_accessors_and_prefix_annotation() {
    let (db, file) = database(
        "@Data @Accessors(fluent = true, chain = true, prefix = {\"m_\"}) \
         class Person { private String m_name; private boolean m_active; }",
        "",
    );
    let class = class_id(&db, file, "Person");
    let declaration = &augmented_class(&db, class).declaration;

    let getter = find_method(declaration, "name");
    assert_eq!(getter.return_type, "String");
    assert_eq!(getter.modifiers, "public");
    assert_eq!(getter.params.len(), 0);

    let setter = declaration
        .methods
        .iter()
        .find(|method| method.name == "name" && method.params.len() == 1)
        .expect("fluent chained setter");
    assert_eq!(setter.return_type, "Person");
    assert_eq!(setter.params[0].name, "m_name");
    assert_eq!(setter.params[0].ty, "String");

    let active = find_method(declaration, "active");
    assert_eq!(active.return_type, "boolean");
    assert_eq!(active.params.len(), 0);

    let names = method_names(declaration);
    assert!(names.contains(&"active"));
    assert!(
        !names
            .iter()
            .any(|name| name.starts_with("get") || name.starts_with("set"))
    );
}

#[test]
fn lombok_config_controls_accessor_prefix_and_boolean_is_prefix() {
    let (db, file) = database(
        "@Data class ConfigBacked { private String m_title; private boolean m_ready; }",
        "lombok.accessors.prefix += m_\nlombok.getter.noIsPrefix = true\n",
    );
    let class = class_id(&db, file, "ConfigBacked");
    let declaration = &augmented_class(&db, class).declaration;

    let getter = find_method(declaration, "getTitle");
    assert_eq!(getter.return_type, "String");
    let setter = find_method(declaration, "setTitle");
    assert_eq!(setter.return_type, "void");
    assert_eq!(setter.params[0].name, "m_title");
    assert_eq!(setter.params[0].ty, "String");

    let ready = find_method(declaration, "getReady");
    assert_eq!(ready.return_type, "boolean");
    assert_eq!(ready.modifiers, "public");
    assert!(
        !method_names(declaration).contains(&"isReady"),
        "noIsPrefix must replace the default is prefix with get"
    );
}

#[test]
fn prefix_does_not_drop_unmatched_field() {
    let (db, file) = database(
        "@Data class Prefixed { private String name; private String m_title; }",
        "lombok.accessors.prefix += m_\n",
    );
    let class = class_id(&db, file, "Prefixed");
    let declaration = &augmented_class(&db, class).declaration;
    let names = method_names(declaration);

    for expected in ["getName", "setName", "getTitle", "setTitle"] {
        assert_eq!(
            names.iter().filter(|name| **name == expected).count(),
            1,
            "expected one {expected}: {names:?}"
        );
    }
    assert_eq!(find_method(declaration, "getName").return_type, "String");
    assert_eq!(find_method(declaration, "setName").params[0].name, "name");
    assert_eq!(
        find_method(declaration, "setTitle").params[0].name,
        "m_title"
    );
}

#[test]
fn accessors_array_prefix_keeps_unmatched_fields() {
    let (db, file) = database(
        "@Data @Accessors(prefix = {\"m_\", \"f_\"}) \
         class Multi { private String plain; private String m_value; private String f_label; }",
        "",
    );
    let class = class_id(&db, file, "Multi");
    let declaration = &augmented_class(&db, class).declaration;
    let names = method_names(declaration);

    for expected in [
        "getPlain", "setPlain", "getValue", "setValue", "getLabel", "setLabel",
    ] {
        assert_eq!(
            names.iter().filter(|name| **name == expected).count(),
            1,
            "expected one {expected}: {names:?}"
        );
    }
    assert!(!names.contains(&"getMValue"));
    assert!(!names.contains(&"getFLabel"));
}

#[test]
fn synthetic_members_dedup_equivalent_param_types() {
    let (db, file) = database(
        "@Data class Normalized { private java.lang.String name; \
         public String getName() { return name; } \
         public void setName(String value) { name = value; } \
         public void setName(int value) { } }",
        "",
    );
    let class = class_id(&db, file, "Normalized");
    let augmented = augmented_class(&db, class);
    let declaration = &augmented.declaration;
    assert_eq!(augmented.method_origins.len(), declaration.methods.len());
    assert_eq!(
        declaration
            .methods
            .iter()
            .filter(|method| method.name == "getName")
            .count(),
        1
    );
    assert_eq!(
        declaration
            .methods
            .iter()
            .filter(|method| method.name == "setName")
            .count(),
        2,
        "the synthetic setter must dedup with setName(String) but keep setName(int)"
    );
    assert!(
        declaration
            .methods
            .iter()
            .any(|method| method.name == "setName" && method.params[0].ty == "int"),
        "genuinely distinct overload must remain"
    );
}

#[test]
fn synthetic_constructor_dedup_normalizes_parameter_types() {
    let (db, file) = database(
        "@AllArgsConstructor class CtorDedup { private java.lang.String name; \
         public CtorDedup(String name) { this.name = name; } }",
        "",
    );
    let class = class_id(&db, file, "CtorDedup");
    let declaration = &augmented_class(&db, class).declaration;
    assert_eq!(
        declaration
            .methods
            .iter()
            .filter(|method| method.constructor)
            .count(),
        1
    );
}

#[test]
fn value_makes_class_final_fields_private_final_and_omits_can_equal() {
    let (db, file) = database("@Value public class Point { int x; String name; }", "");
    let class = class_id(&db, file, "Point");
    let declaration = &augmented_class(&db, class).declaration;

    assert!(
        declaration
            .modifiers
            .split_whitespace()
            .any(|m| m == "final")
    );
    assert!(
        declaration
            .fields
            .iter()
            .all(|field| field.modifiers == "private final")
    );
    let names = method_names(declaration);
    for expected in ["getX", "getName", "equals", "hashCode", "toString"] {
        assert!(names.contains(&expected), "missing {expected}");
    }
    assert!(!names.contains(&"canEqual"));
    assert!(!names.contains(&"setX"));
    assert!(!names.contains(&"setName"));

    let constructor = declaration
        .methods
        .iter()
        .find(|method| method.constructor)
        .expect("all-args constructor");
    assert_eq!(constructor.modifiers, "public");
    assert_eq!(
        constructor
            .params
            .iter()
            .map(|param| (param.name.as_str(), param.ty.as_str()))
            .collect::<Vec<_>>(),
        [("x", "int"), ("name", "String")]
    );
}

#[test]
fn explicit_constructor_annotations_include_required_non_null_and_all_fields() {
    let (db, file) = database(
        "@NoArgsConstructor @RequiredArgsConstructor(staticName = \"of\") \
         @AllArgsConstructor(access = AccessLevel.PROTECTED) \
         class Account { @NonNull String owner; final int id; int balance; }",
        "",
    );
    let class = class_id(&db, file, "Account");
    let declaration = &augmented_class(&db, class).declaration;

    let no_args = declaration
        .methods
        .iter()
        .find(|method| method.constructor && method.params.is_empty())
        .expect("no-args constructor");
    assert_eq!(no_args.modifiers, "public");

    let required = declaration
        .methods
        .iter()
        .find(|method| method.constructor && method.params.len() == 2)
        .expect("required-args constructor");
    assert_eq!(required.modifiers, "private");
    assert_eq!(
        required
            .params
            .iter()
            .map(|param| (param.name.as_str(), param.ty.as_str()))
            .collect::<Vec<_>>(),
        [("owner", "String"), ("id", "int")]
    );

    let factory = find_method(declaration, "of");
    assert_eq!(factory.modifiers, "public static");
    assert_eq!(factory.return_type, "Account");
    assert_eq!(factory.params.len(), 2);

    let all = declaration
        .methods
        .iter()
        .find(|method| method.constructor && method.params.len() == 3)
        .expect("all-args constructor");
    assert_eq!(all.modifiers, "protected");
    assert_eq!(
        all.params
            .iter()
            .map(|param| (param.name.as_str(), param.ty.as_str()))
            .collect::<Vec<_>>(),
        [("owner", "String"), ("id", "int"), ("balance", "int")]
    );
}

#[test]
fn builder_with_singular_list_and_map_synthesizes_fluent_nested_builder() {
    let (db, file) = database(
        "@Builder(toBuilder = true, setterPrefix = \"with\") class Shipment { \
         private String id; \
         @Singular private List<String> tags; \
         @Singular private Map<String, Integer> weights; }",
        "",
    );
    let class = class_id(&db, file, "Shipment");
    let augmented = augmented_class(&db, class);
    let declaration = &augmented.declaration;
    let builder = augmented
        .nested_types
        .iter()
        .find(|nested| nested.declaration.name == "ShipmentBuilder")
        .expect("ShipmentBuilder nested type");
    let nested = &builder.declaration;
    assert_eq!(nested.modifiers, "public static");
    assert_eq!(nested.kind, TypeKind::Class);
    assert_eq!(nested.type_params.len(), 0);
    assert_eq!(
        nested
            .fields
            .iter()
            .map(|field| (field.name.as_str(), field.ty.as_str()))
            .collect::<Vec<_>>(),
        [
            ("id", "String"),
            ("tags", "List<String>"),
            ("weights", "Map<String,Integer>")
        ]
    );

    let id = find_method(nested, "withId");
    assert_eq!(id.return_type, "ShipmentBuilder");
    assert_eq!(
        (id.params[0].name.as_str(), id.params[0].ty.as_str()),
        ("id", "String")
    );

    let tag = find_method(nested, "withTag");
    assert_eq!(tag.return_type, "ShipmentBuilder");
    assert_eq!(
        (tag.params[0].name.as_str(), tag.params[0].ty.as_str()),
        ("tag", "String")
    );
    let tags = find_method(nested, "withTags");
    assert_eq!(
        (tags.params[0].name.as_str(), tags.params[0].ty.as_str()),
        ("tags", "List<String>")
    );
    assert_eq!(find_method(nested, "clearTags").params.len(), 0);

    let weight = find_method(nested, "withWeight");
    assert_eq!(
        weight
            .params
            .iter()
            .map(|param| (param.name.as_str(), param.ty.as_str()))
            .collect::<Vec<_>>(),
        [("weight", "String"), ("value", "Integer")]
    );
    let weights = find_method(nested, "withWeights");
    assert_eq!(
        (
            weights.params[0].name.as_str(),
            weights.params[0].ty.as_str()
        ),
        ("weights", "Map<String,Integer>")
    );
    assert_eq!(find_method(nested, "clearWeights").params.len(), 0);

    let build = find_method(nested, "build");
    assert_eq!(build.return_type, "Shipment");
    assert_eq!(build.params.len(), 0);

    let factory = find_method(declaration, "builder");
    assert_eq!(factory.modifiers, "public static");
    assert_eq!(factory.return_type, "ShipmentBuilder");
    let to_builder = find_method(declaration, "toBuilder");
    assert_eq!(to_builder.modifiers, "public");
    assert_eq!(to_builder.return_type, "ShipmentBuilder");
}

#[test]
fn super_builder_collects_inherited_parent_fields_through_root_database() {
    let (db, file) = database(
        "@SuperBuilder class Parent { private String parentField; } \n\
         @SuperBuilder class Child extends Parent { private int childField; }",
        "",
    );
    let parent = class_id(&db, file, "Parent");
    let child = class_id(&db, file, "Child");
    assert_ne!(parent, child);

    let parent_augmented = augmented_class(&db, parent);
    let parent_builder = parent_augmented
        .nested_types
        .iter()
        .find(|nested| nested.declaration.name == "ParentBuilder")
        .expect("ParentBuilder nested type");
    assert_eq!(parent_builder.declaration.type_params, ["C", "B"]);
    assert_eq!(
        parent_builder
            .declaration
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        ["parentField"]
    );

    let child_augmented = augmented_class(&db, child);
    let child_builder = child_augmented
        .nested_types
        .iter()
        .find(|nested| nested.declaration.name == "ChildBuilder")
        .expect("ChildBuilder nested type");
    assert_eq!(child_builder.declaration.type_params, ["C", "B"]);
    assert_eq!(
        child_builder
            .declaration
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        ["parentField", "childField"]
    );
    let names = method_names(&child_builder.declaration);
    assert!(names.contains(&"parentField"));
    assert!(names.contains(&"childField"));
    let build = find_method(&child_builder.declaration, "build");
    assert_eq!(build.return_type, "Child");
    assert_eq!(build.params.len(), 0);
}

#[test]
fn slf4j_logger_field_respects_config_and_defaults() {
    let (db, file) = database(
        "@Slf4j class Service {}",
        "lombok.log.fieldName = logger\nlombok.log.fieldIsStatic = false\n",
    );
    let class = class_id(&db, file, "Service");
    let declaration = &augmented_class(&db, class).declaration;
    let field = declaration
        .fields
        .iter()
        .find(|field| field.name == "logger")
        .expect("configured logger field");
    assert_eq!(field.ty, "org.slf4j.Logger");
    assert_eq!(field.modifiers, "private final");

    let (default_db, default_file) = database("@Slf4j class DefaultService {}", "");
    let default_class = class_id(&default_db, default_file, "DefaultService");
    let default_declaration = &augmented_class(&default_db, default_class).declaration;
    let default_field = default_declaration
        .fields
        .iter()
        .find(|field| field.name == "log")
        .expect("default log field");
    assert_eq!(default_field.ty, "org.slf4j.Logger");
    assert_eq!(default_field.modifiers, "private static final");
}

#[test]
fn utility_class_makes_members_static_and_constructor_private() {
    let (db, file) = database(
        "@UtilityClass class Utils { int value; int add(int a, int b) { return a + b; } }",
        "",
    );
    let class = class_id(&db, file, "Utils");
    let declaration = &augmented_class(&db, class).declaration;

    assert!(
        declaration
            .modifiers
            .split_whitespace()
            .any(|m| m == "final")
    );
    let field = declaration
        .fields
        .iter()
        .find(|field| field.name == "value")
        .expect("utility field");
    assert_eq!(field.modifiers, "static");

    let add = find_method(declaration, "add");
    assert_eq!(add.modifiers, "static");
    assert_eq!(add.params.len(), 2);

    let constructor = declaration
        .methods
        .iter()
        .find(|method| method.constructor)
        .expect("private utility constructor");
    assert_eq!(constructor.modifiers, "private");
    assert_eq!(constructor.params.len(), 0);
}

#[test]
fn field_name_constants_as_enum_lists_eligible_fields() {
    let (db, file) = database(
        "@FieldNameConstants(asEnum = true) class Config { \
         private String host; private int port; private static int shared; }",
        "",
    );
    let class = class_id(&db, file, "Config");
    let augmented = augmented_class(&db, class);
    let nested = augmented
        .nested_types
        .iter()
        .find(|nested| nested.declaration.name == "Fields")
        .expect("Fields nested type");
    assert_eq!(nested.declaration.kind, TypeKind::Enum);
    assert_eq!(nested.declaration.modifiers, "public static final");
    assert_eq!(nested.declaration.enum_constants, ["host", "port"]);
    assert_eq!(nested.declaration.fields.len(), 0);
}

#[test]
fn generic_builder_and_static_constructor_preserve_type_parameters() {
    let (db, file) = database(
        "@Builder(toBuilder = true) @Value(staticConstructor = \"of\") \
         class Response<T extends java.io.Serializable> { private T value; }",
        "",
    );
    let class = class_id(&db, file, "Response");
    let augmented = augmented_class(&db, class);
    let declaration = &augmented.declaration;
    let builder = augmented
        .nested_types
        .iter()
        .find(|nested| nested.declaration.name == "ResponseBuilder")
        .expect("ResponseBuilder nested type");
    let nested = &builder.declaration;
    assert_eq!(nested.type_params, ["T extends java.io.Serializable"]);

    let value = find_method(nested, "value");
    assert_eq!(value.return_type, "ResponseBuilder<T>");
    assert_eq!(value.params[0].ty, "T");
    let build = find_method(nested, "build");
    assert_eq!(build.return_type, "Response<T>");

    let factory = find_method(declaration, "builder");
    assert_eq!(factory.modifiers, "public static");
    assert_eq!(factory.type_params, ["T extends java.io.Serializable"]);
    assert_eq!(factory.return_type, "ResponseBuilder<T>");

    let to_builder = find_method(declaration, "toBuilder");
    assert_eq!(to_builder.modifiers, "public");
    assert_eq!(to_builder.type_params.len(), 0);
    assert_eq!(to_builder.return_type, "ResponseBuilder<T>");

    let of = find_method(declaration, "of");
    assert_eq!(of.modifiers, "public static");
    assert_eq!(of.type_params, ["T extends java.io.Serializable"]);
    assert_eq!(of.return_type, "Response<T>");
    assert_eq!(
        (of.params[0].name.as_str(), of.params[0].ty.as_str()),
        ("value", "T")
    );
}

#[test]
fn singular_splits_nested_generic_arguments_at_top_level() {
    let (db, file) = database(
        "@Builder class Container { \
         @Singular private List<Map<String, List<Integer>>> nested; \
         @Singular private Map<String, Pair<Integer, Long>> pairs; \
         @Singular private List<? extends Number> numbers; }",
        "",
    );
    let class = class_id(&db, file, "Container");
    let augmented = augmented_class(&db, class);
    let nested = &augmented
        .nested_types
        .iter()
        .find(|nested| nested.declaration.name == "ContainerBuilder")
        .expect("ContainerBuilder nested type")
        .declaration;

    let nested_method = find_method(nested, "nested");
    assert_eq!(nested_method.return_type, "ContainerBuilder");
    assert_eq!(
        nested_method
            .params
            .iter()
            .map(|param| (param.name.as_str(), param.ty.as_str()))
            .collect::<Vec<_>>(),
        [("nested", "Map<String,List<Integer>>")]
    );

    let pair = find_method(nested, "pair");
    assert_eq!(
        pair.params
            .iter()
            .map(|param| (param.name.as_str(), param.ty.as_str()))
            .collect::<Vec<_>>(),
        [("pair", "String"), ("value", "Pair<Integer,Long>")]
    );

    let number = find_method(nested, "number");
    assert_eq!(
        number
            .params
            .iter()
            .map(|param| (param.name.as_str(), param.ty.as_str()))
            .collect::<Vec<_>>(),
        [("number", "Number")]
    );
}

#[test]
fn accessors_array_prefix_and_generic_chain_preserve_type() {
    let (db, file) = database(
        "@Data @With @Accessors(prefix = {\"m_\", \"f_\"}, fluent = true, chain = true) \
         class Box<T> { private T m_value; private String f_label; }",
        "",
    );
    let class = class_id(&db, file, "Box");
    let declaration = &augmented_class(&db, class).declaration;

    let getter = find_method(declaration, "value");
    assert_eq!(getter.return_type, "T");
    assert_eq!(getter.params.len(), 0);
    let setter = declaration
        .methods
        .iter()
        .find(|method| method.name == "value" && method.params.len() == 1)
        .expect("fluent chained setter");
    assert_eq!(setter.return_type, "Box<T>");
    assert_eq!(setter.params[0].name, "m_value");
    assert_eq!(setter.params[0].ty, "T");

    assert_eq!(find_method(declaration, "label").return_type, "String");
    let label_chain = declaration
        .methods
        .iter()
        .find(|method| method.name == "label" && method.params.len() == 1)
        .expect("second prefix chained setter");
    assert_eq!(label_chain.return_type, "Box<T>");
    assert_eq!(label_chain.params[0].name, "f_label");

    let with = find_method(declaration, "withValue");
    assert_eq!(with.return_type, "Box<T>");
    assert_eq!(with.params[0].ty, "T");
}
