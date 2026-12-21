use std::collections::HashSet;

use jux_db::{SourceDatabase, file_decl_shape};
use jux_hir::{ClassId, resolve_class};
use jux_stub::{FieldDeclShape, MethodDeclShape, ParamShape, TypeDeclShape, TypeKind};

use crate::{AugmentedClass, LombokConfig, SyntheticOrigin, SyntheticType, TriggerDecl};

fn annotation<'a>(annotations: &'a [String], name: &str) -> Option<(usize, &'a str)> {
    annotations.iter().enumerate().find_map(|(index, text)| {
        let head = text
            .trim()
            .trim_start_matches('@')
            .split(['(', ' ', '\t'])
            .next()?;
        (head.rsplit('.').next() == Some(name)).then_some((index, text.as_str()))
    })
}

struct TopLevelCommaSplit<'a> {
    input: &'a str,
    offset: usize,
    depth: usize,
    quote: Option<char>,
    escaped: bool,
    angle: bool,
    finished: bool,
}

impl<'a> TopLevelCommaSplit<'a> {
    const fn new(input: &'a str, angle: bool) -> Self {
        Self {
            input,
            offset: 0,
            depth: 0,
            quote: None,
            escaped: false,
            angle,
            finished: false,
        }
    }
}

impl<'a> Iterator for TopLevelCommaSplit<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        let start = self.offset;
        for (relative, ch) in self.input[self.offset..].char_indices() {
            if let Some(delimiter) = self.quote {
                if self.escaped {
                    self.escaped = false;
                } else if ch == '\\' {
                    self.escaped = true;
                } else if ch == delimiter {
                    self.quote = None;
                }
                continue;
            }
            match (self.angle, ch) {
                (_, '"' | '\'') => self.quote = Some(ch),
                (true, '<') | (false, '(' | '{' | '[') => self.depth += 1,
                (true, '>') | (false, ')' | '}' | ']') => {
                    self.depth = self.depth.saturating_sub(1);
                }
                (_, ',') if self.depth == 0 => {
                    let end = self.offset + relative;
                    self.offset = end + ch.len_utf8();
                    return Some(&self.input[start..end]);
                }
                _ => {}
            }
        }
        self.offset = self.input.len();
        self.finished = true;
        Some(&self.input[start..])
    }
}

fn split_top_level_type_args(input: &str) -> impl Iterator<Item = &str> {
    TopLevelCommaSplit::new(input, true)
}

fn split_top_level_annotation_args(input: &str) -> impl Iterator<Item = &str> {
    TopLevelCommaSplit::new(input, false)
}

fn argument<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let args = text.split_once('(')?.1.rsplit_once(')')?.0;
    for arg in split_top_level_annotation_args(args) {
        if let Some((key, value)) = arg.split_once('=') {
            if key.trim() == name {
                return Some(value.trim().trim_matches('"'));
            }
        } else if name == "value" {
            return Some(arg.trim().trim_matches('"'));
        }
    }
    None
}

fn access(text: &str, default: &str) -> Option<String> {
    let value = argument(text, "value").or_else(|| argument(text, "access"));
    match value.and_then(|s| s.rsplit('.').next()) {
        Some("NONE") => None,
        Some("PRIVATE") => Some("private".into()),
        Some("PROTECTED") => Some("protected".into()),
        Some("PACKAGE" | "MODULE") => Some(String::new()),
        Some("PUBLIC") => Some("public".into()),
        _ => Some(default.into()),
    }
}

fn bool_arg(text: &str, name: &str, default: bool) -> bool {
    argument(text, name)
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn has_modifier(modifiers: &str, name: &str) -> bool {
    modifiers.split_whitespace().any(|m| m == name)
}
fn add_modifier(modifiers: &mut String, name: &str) {
    if !has_modifier(modifiers, name) {
        if !modifiers.is_empty() {
            modifiers.push(' ');
        }
        modifiers.push_str(name);
    }
}
fn capitalize(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
fn param(field: &FieldDeclShape) -> ParamShape {
    ParamShape {
        name: field.name.clone(),
        ty: field.ty.clone(),
        annotations: field.annotations.clone(),
        ..Default::default()
    }
}
fn method(name: &str, ty: &str, params: Vec<ParamShape>, modifiers: &str) -> MethodDeclShape {
    MethodDeclShape {
        name: name.into(),
        return_type: ty.into(),
        params,
        modifiers: modifiers.into(),
        ..Default::default()
    }
}
fn type_origin(index: usize) -> SyntheticOrigin {
    SyntheticOrigin {
        trigger_decl: TriggerDecl::Type,
        annotation_idx: Some(crate::origin_index(index)),
    }
}
fn field_origin(index: usize, annotation_idx: Option<usize>) -> SyntheticOrigin {
    SyntheticOrigin {
        trigger_decl: TriggerDecl::Field(crate::origin_index(index)),
        annotation_idx: annotation_idx.map(crate::origin_index),
    }
}
fn configured_name<'a>(field: &'a str, prefixes: &[String]) -> Option<&'a str> {
    if prefixes.is_empty() {
        return Some(field);
    }
    for prefix in prefixes {
        let Some(rest) = field.strip_prefix(prefix) else {
            continue;
        };
        if rest.is_empty() {
            return None;
        }
        if prefix.chars().last().is_some_and(char::is_alphabetic)
            && rest.chars().next().is_some_and(char::is_lowercase)
        {
            continue;
        }
        return Some(rest);
    }
    Some(field)
}
fn accessor_prefixes(text: &str) -> Option<Vec<String>> {
    let args = text.split_once('(')?.1.rsplit_once(')')?.0;
    let position = args.find("prefix")?;
    let rest = args[position + "prefix".len()..]
        .trim_start()
        .strip_prefix('=')?
        .trim_start();
    let value = if let Some(rest) = rest.strip_prefix('{') {
        rest.split_once('}')?.0
    } else {
        rest.split(',').next()?
    };
    Some(
        value
            .split(',')
            .map(|part| part.trim().trim_matches('"').to_owned())
            .collect(),
    )
}
fn decapitalize(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(chars).collect()
    })
}
fn param_ident(param: &str) -> &str {
    let head = param
        .split_once(" extends ")
        .map_or(param, |(head, _)| head)
        .trim_end();
    let start = head
        .char_indices()
        .rev()
        .find(|(_, ch)| !(ch.is_alphanumeric() || *ch == '_' || *ch == '$'))
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    &head[start..]
}
fn parameterized_type(raw_name: &str, type_params: &[String]) -> String {
    if type_params.is_empty() {
        return raw_name.to_owned();
    }
    let names: Vec<_> = type_params.iter().map(|param| param_ident(param)).collect();
    format!("{raw_name}<{}>", names.join(", "))
}
fn singular_element_type(raw: &str) -> &str {
    let raw = raw.trim();
    let Some(rest) = raw.strip_prefix('?') else {
        return raw;
    };
    rest.trim_start()
        .strip_prefix("extends ")
        .map_or("Object", str::trim)
}

fn constructor(
    class: &mut AugmentedClass,
    fields: &[FieldDeclShape],
    text: &str,
    anchor: SyntheticOrigin,
    default_access: &str,
) {
    let Some(visibility) = access(text, default_access) else {
        return;
    };
    let params: Vec<_> = fields.iter().map(param).collect();
    let name = class.declaration.name.clone();
    let static_name = argument(text, "staticName")
        .or_else(|| argument(text, "staticConstructor"))
        .filter(|s| !s.is_empty());
    class.add_method(
        MethodDeclShape {
            name: name.clone(),
            params: params.clone(),
            modifiers: if static_name.is_some() {
                "private".into()
            } else {
                visibility.clone()
            },
            constructor: true,
            ..Default::default()
        },
        anchor,
    );
    if let Some(static_name) = static_name {
        let type_params = class.declaration.type_params.clone();
        let mut factory = method(
            static_name,
            &parameterized_type(&name, &type_params),
            params,
            &format!("{visibility} static"),
        );
        factory.type_params = type_params;
        class.add_method(factory, anchor);
    }
}

fn singular_name(name: &str) -> String {
    if let Some(stem) = name.strip_suffix("ies") {
        format!("{stem}y")
    } else if let Some(stem) = name.strip_suffix('s') {
        stem.to_owned()
    } else {
        name.to_owned()
    }
}

fn add_field_methods(
    nested: &mut TypeDeclShape,
    field: &FieldDeclShape,
    field_name: &str,
    prefix: &str,
    return_builder: &str,
) {
    let Some((_, singular)) = annotation(&field.annotations, "Singular") else {
        nested.methods.push(method(
            field_name,
            return_builder,
            vec![param(field)],
            "public",
        ));
        return;
    };
    let singular_name = argument(singular, "value")
        .filter(|s| !s.is_empty())
        .map_or_else(|| singular_name(&field.name), str::to_owned);
    let generic = field
        .ty
        .split_once('<')
        .and_then(|(_, tail)| tail.rsplit_once('>'))
        .map_or("Object", |(inner, _)| inner);
    let mut types = split_top_level_type_args(generic).map(str::trim);
    let element = singular_element_type(types.next().unwrap_or("Object"));
    let mut params = vec![ParamShape {
        name: singular_name.clone(),
        ty: element.into(),
        ..Default::default()
    }];
    if let Some(value) = types.next() {
        params.push(ParamShape {
            name: "value".into(),
            ty: singular_element_type(value).into(),
            ..Default::default()
        });
    }
    let singular_name = if prefix.is_empty() {
        singular_name
    } else {
        format!("{prefix}{}", capitalize(&singular_name))
    };
    nested
        .methods
        .push(method(&singular_name, return_builder, params, "public"));
    nested.methods.push(method(
        field_name,
        return_builder,
        vec![param(field)],
        "public",
    ));
    nested.methods.push(method(
        &format!("clear{}", capitalize(&field.name)),
        return_builder,
        Vec::new(),
        "public",
    ));
}

fn builder(
    class: &mut AugmentedClass,
    fields: &[FieldDeclShape],
    text: &str,
    anchor: SyntheticOrigin,
    result_type: &str,
    super_builder: bool,
    type_params: &[String],
) {
    let name = argument(text, "builderClassName")
        .filter(|s| !s.is_empty())
        .map_or_else(
            || format!("{}Builder", class.declaration.name),
            str::to_owned,
        );
    let mut nested = TypeDeclShape {
        name: name.clone(),
        modifiers: "public static".into(),
        kind: TypeKind::Class,
        ..Default::default()
    };
    let parameterized_builder = parameterized_type(&name, type_params);
    let return_builder = if super_builder {
        nested.type_params = vec!["C".into(), "B".into()];
        "B".to_owned()
    } else {
        nested.type_params = type_params.to_vec();
        parameterized_builder.clone()
    };
    let prefix = argument(text, "setterPrefix").unwrap_or("");
    for field in fields {
        let field_name = if prefix.is_empty() {
            field.name.clone()
        } else {
            format!("{prefix}{}", capitalize(&field.name))
        };
        nested.fields.push(FieldDeclShape {
            name: field.name.clone(),
            ty: field.ty.clone(),
            modifiers: "private".into(),
            ..Default::default()
        });
        add_field_methods(&mut nested, field, &field_name, prefix, &return_builder);
    }
    let build_name = argument(text, "buildMethodName")
        .filter(|s| !s.is_empty())
        .unwrap_or("build");
    nested
        .methods
        .push(method(build_name, result_type, Vec::new(), "public"));
    let factory = argument(text, "builderMethodName").unwrap_or("builder");
    if !factory.is_empty() {
        let mut factory_method = method(
            factory,
            if super_builder {
                &name
            } else {
                &parameterized_builder
            },
            Vec::new(),
            "public static",
        );
        if !super_builder {
            factory_method.type_params = type_params.to_vec();
        }
        class.add_method(factory_method, anchor);
    }
    if bool_arg(text, "toBuilder", false) {
        class.add_method(
            method(
                "toBuilder",
                if super_builder {
                    &name
                } else {
                    &parameterized_builder
                },
                Vec::new(),
                "public",
            ),
            anchor,
        );
    }
    class.nested_types.push(SyntheticType {
        declaration: nested,
        origin: anchor,
    });
}

fn inherited_fields(db: &dyn SourceDatabase, class: ClassId) -> Vec<FieldDeclShape> {
    let mut fields = Vec::new();
    let mut seen = HashSet::new();
    let mut current = class;
    while seen.insert(current) {
        let file = current.file(db);
        let shape = file_decl_shape(db, file);
        let Some(decl) = shape.types.get(current.index(db) as usize) else {
            break;
        };
        fields.push(
            decl.fields
                .iter()
                .filter(|f| !has_modifier(&f.modifiers, "static"))
                .cloned()
                .collect::<Vec<_>>(),
        );
        let Some(parent) = decl
            .extends
            .first()
            .and_then(|name| resolve_class(db, file, name.split('<').next().unwrap_or(name)))
        else {
            break;
        };
        current = parent;
    }
    fields.into_iter().rev().flatten().collect()
}

pub(crate) fn augment(
    db: &dyn SourceDatabase,
    id: ClassId,
    config: &LombokConfig,
    class: &mut AugmentedClass,
) {
    let original = class.declaration.clone();
    let eligible: Vec<_> = original
        .fields
        .iter()
        .filter(|f| !has_modifier(&f.modifiers, "static") && !f.name.starts_with('$'))
        .cloned()
        .collect();
    accessors(config, class, &original);
    constructors_and_values(class, &original, &eligible);
    extra_fields(config, class, &original, &eligible);
    builders(db, id, class, &original, eligible);
}

#[expect(
    clippy::too_many_lines,
    reason = "accessor policies share per-field name, visibility and prefix resolution"
)]
fn accessors(config: &LombokConfig, class: &mut AugmentedClass, original: &TypeDeclShape) {
    let annotations = &original.annotations;
    let data = annotation(annotations, "Data");
    let value = annotation(annotations, "Value");
    let utility = annotation(annotations, "UtilityClass");
    let self_type = parameterized_type(&original.name, &original.type_params);
    let accessors = annotation(annotations, "Accessors").map_or("", |(_, text)| text);
    let fluent = bool_arg(
        accessors,
        "fluent",
        config.flag("lombok.accessors.fluent", false),
    );
    let chain = bool_arg(
        accessors,
        "chain",
        config.flag("lombok.accessors.chain", fluent),
    );
    let make_final = bool_arg(
        accessors,
        "makeFinal",
        config.flag("lombok.accessors.makeFinal", false),
    );
    let default_private = value.is_some()
        || config.flag("lombok.fieldDefaults.defaultPrivate", false)
        || annotation(annotations, "FieldDefaults")
            .and_then(|(_, t)| argument(t, "level"))
            .is_some_and(|s| s.ends_with("PRIVATE"));
    let default_final = value.is_some()
        || config.flag("lombok.fieldDefaults.defaultFinal", false)
        || annotation(annotations, "FieldDefaults")
            .is_some_and(|(_, t)| bool_arg(t, "makeFinal", false));

    if value.is_some() || utility.is_some() {
        add_modifier(&mut class.declaration.modifiers, "final");
    }
    for (index, field) in original.fields.iter().enumerate() {
        let target = &mut class.declaration.fields[index];
        if default_private
            && !["private", "protected", "public"]
                .iter()
                .any(|m| has_modifier(&target.modifiers, m))
            && annotation(&field.annotations, "PackagePrivate").is_none()
        {
            add_modifier(&mut target.modifiers, "private");
        }
        if default_final && annotation(&field.annotations, "NonFinal").is_none() {
            add_modifier(&mut target.modifiers, "final");
        }
        if utility.is_some() {
            add_modifier(&mut target.modifiers, "static");
        }
        if has_modifier(&field.modifiers, "static") || field.name.starts_with('$') {
            continue;
        }
        let field_accessors =
            annotation(&field.annotations, "Accessors").map_or(accessors, |(_, t)| t);
        let prefixes = accessor_prefixes(field_accessors);
        let Some(base) = configured_name(
            &field.name,
            prefixes
                .as_deref()
                .unwrap_or_else(|| config.values("lombok.accessors.prefix")),
        ) else {
            continue;
        };
        let base = decapitalize(base);
        let fluent = bool_arg(field_accessors, "fluent", fluent);
        let chain = bool_arg(field_accessors, "chain", chain);
        let getter = annotation(&field.annotations, "Getter")
            .map(|(i, t)| (field_origin(index, Some(i)), t))
            .or_else(|| {
                annotation(annotations, "Getter")
                    .or(data)
                    .or(value)
                    .map(|(i, t)| (type_origin(i), t))
            });
        let setter = annotation(&field.annotations, "Setter")
            .map(|(i, t)| (field_origin(index, Some(i)), t))
            .or_else(|| {
                annotation(annotations, "Setter")
                    .or(data)
                    .map(|(i, t)| (type_origin(i), t))
            });
        let with = annotation(&field.annotations, "With")
            .map(|(i, t)| (field_origin(index, Some(i)), t))
            .or_else(|| annotation(annotations, "With").map(|(i, t)| (type_origin(i), t)));
        let boolean_base = if field.ty == "boolean"
            && base.starts_with("is")
            && base.chars().nth(2).is_some_and(char::is_uppercase)
        {
            &base[2..]
        } else {
            &base
        };
        let cap = capitalize(boolean_base);
        if let Some((anchor, text)) = getter
            && let Some(mut visibility) = access(text, "public")
        {
            if make_final {
                add_modifier(&mut visibility, "final");
            }
            let boolean = field.ty == "boolean" && !config.flag("lombok.getter.noIsPrefix", false);
            let getter_name = if fluent
                || boolean
                    && base.starts_with("is")
                    && base.chars().nth(2).is_some_and(char::is_uppercase)
            {
                base.clone()
            } else {
                format!("{}{cap}", if boolean { "is" } else { "get" })
            };
            class.add_accessor(
                index,
                method(&getter_name, &field.ty, Vec::new(), &visibility),
                anchor,
            );
        }
        if let Some((anchor, text)) = setter
            && !has_modifier(&class.declaration.fields[index].modifiers, "final")
            && let Some(mut visibility) = access(text, "public")
        {
            if make_final {
                add_modifier(&mut visibility, "final");
            }
            let name = if fluent {
                base.clone()
            } else {
                format!("set{cap}")
            };
            class.add_accessor(
                index,
                method(
                    &name,
                    if chain { &self_type } else { "void" },
                    vec![param(field)],
                    &visibility,
                ),
                anchor,
            );
        }
        if let Some((anchor, text)) = with
            && let Some(visibility) = access(text, "public")
        {
            class.add_accessor(
                index,
                method(
                    &format!("with{cap}"),
                    &self_type,
                    vec![param(field)],
                    &visibility,
                ),
                anchor,
            );
        }
    }
    if utility.is_some() {
        for method in &mut class.declaration.methods {
            if !method.constructor {
                add_modifier(&mut method.modifiers, "static");
            }
        }
        if let Some((index, text)) = utility {
            constructor(class, &[], text, type_origin(index), "private");
        }
    }
}

fn constructors_and_values(
    class: &mut AugmentedClass,
    original: &TypeDeclShape,
    eligible: &[FieldDeclShape],
) {
    let annotations = &original.annotations;
    let data = annotation(annotations, "Data");
    let value = annotation(annotations, "Value");
    for (annotation_name, kind) in [
        ("NoArgsConstructor", 0),
        ("RequiredArgsConstructor", 1),
        ("AllArgsConstructor", 2),
    ] {
        if let Some((index, text)) = annotation(annotations, annotation_name) {
            let fields: Vec<_> = eligible
                .iter()
                .filter(|f| {
                    kind == 2
                        || (kind == 1
                            && f.body.is_none()
                            && f.constant.is_none()
                            && (has_modifier(&f.modifiers, "final")
                                || annotation(&f.annotations, "NonNull").is_some()))
                })
                .cloned()
                .collect();
            constructor(class, &fields, text, type_origin(index), "public");
        }
    }
    if let Some((index, text)) = data.or(value)
        && !original.methods.iter().any(|m| m.constructor)
    {
        let fields: Vec<_> = eligible
            .iter()
            .filter(|f| {
                f.body.is_none()
                    && f.constant.is_none()
                    && (value.is_some()
                        || has_modifier(&f.modifiers, "final")
                        || annotation(&f.annotations, "NonNull").is_some())
            })
            .cloned()
            .collect();
        constructor(class, &fields, text, type_origin(index), "public");
    }
    if let Some((index, _)) = annotation(annotations, "ToString").or(data).or(value) {
        class.add_method(
            method("toString", "String", Vec::new(), "public"),
            type_origin(index),
        );
    }
    if let Some((index, _)) = annotation(annotations, "EqualsAndHashCode")
        .or(data)
        .or(value)
    {
        let anchor = type_origin(index);
        class.add_method(
            method(
                "equals",
                "boolean",
                vec![ParamShape {
                    name: "o".into(),
                    ty: "Object".into(),
                    ..Default::default()
                }],
                "public",
            ),
            anchor,
        );
        class.add_method(method("hashCode", "int", Vec::new(), "public"), anchor);
        if value.is_none() {
            class.add_method(
                method(
                    "canEqual",
                    "boolean",
                    vec![ParamShape {
                        name: "other".into(),
                        ty: "Object".into(),
                        ..Default::default()
                    }],
                    "protected",
                ),
                anchor,
            );
        }
    }
}

fn extra_fields(
    config: &LombokConfig,
    class: &mut AugmentedClass,
    original: &TypeDeclShape,
    eligible: &[FieldDeclShape],
) {
    let annotations = &original.annotations;
    for (name, ty) in [
        ("Slf4j", "org.slf4j.Logger"),
        ("Log4j2", "org.apache.logging.log4j.Logger"),
        ("Log", "java.util.logging.Logger"),
        ("CommonsLog", "org.apache.commons.logging.Log"),
    ] {
        if let Some((index, _)) = annotation(annotations, name) {
            let modifiers = if config.flag("lombok.log.fieldIsStatic", true) {
                "private static final"
            } else {
                "private final"
            };
            class.add_field(
                FieldDeclShape {
                    name: config.value("lombok.log.fieldName").unwrap_or("log").into(),
                    ty: ty.into(),
                    modifiers: modifiers.into(),
                    ..Default::default()
                },
                type_origin(index),
            );
        }
    }
    if let Some((index, text)) = annotation(annotations, "FieldNameConstants") {
        let name = argument(text, "innerTypeName").unwrap_or("Fields");
        let mut nested = TypeDeclShape {
            name: name.into(),
            modifiers: "public static final".into(),
            kind: if bool_arg(text, "asEnum", false) {
                TypeKind::Enum
            } else {
                TypeKind::Class
            },
            ..Default::default()
        };
        for field in eligible {
            let name = if config.flag("lombok.fieldNameConstants.uppercase", false) {
                field.name.to_ascii_uppercase()
            } else {
                field.name.clone()
            };
            if nested.kind == TypeKind::Enum {
                nested.enum_constants.push(name);
            } else {
                nested.fields.push(FieldDeclShape {
                    name,
                    ty: "String".into(),
                    modifiers: "public static final".into(),
                    constant: Some(field.name.clone()),
                    ..Default::default()
                });
            }
        }
        class.nested_types.push(SyntheticType {
            declaration: nested,
            origin: type_origin(index),
        });
    }
}

fn builders(
    db: &dyn SourceDatabase,
    id: ClassId,
    class: &mut AugmentedClass,
    original: &TypeDeclShape,
    eligible: Vec<FieldDeclShape>,
) {
    let annotations = &original.annotations;
    if let Some((index, text)) =
        annotation(annotations, "Builder").or_else(|| annotation(annotations, "SuperBuilder"))
    {
        let super_builder = annotation(annotations, "SuperBuilder").is_some();
        let fields = if super_builder {
            inherited_fields(db, id)
        } else {
            eligible
        };
        let result_type = if super_builder {
            original.name.clone()
        } else {
            parameterized_type(&original.name, &original.type_params)
        };
        builder(
            class,
            &fields,
            text,
            type_origin(index),
            &result_type,
            super_builder,
            &original.type_params,
        );
    }
    for (method_index, original_method) in original.methods.iter().enumerate() {
        if let Some((index, text)) = annotation(&original_method.annotations, "Builder") {
            let fields: Vec<_> = original_method
                .params
                .iter()
                .map(|p| FieldDeclShape {
                    name: p.name.clone(),
                    ty: p.ty.clone(),
                    annotations: p.annotations.clone(),
                    ..Default::default()
                })
                .collect();
            let result = if original_method.constructor {
                parameterized_type(&original.name, &original.type_params)
            } else {
                original_method.return_type.clone()
            };
            let type_params = if original_method.constructor {
                &original.type_params
            } else {
                &original_method.type_params
            };
            builder(
                class,
                &fields,
                text,
                SyntheticOrigin {
                    trigger_decl: TriggerDecl::Method(crate::origin_index(method_index)),
                    annotation_idx: Some(crate::origin_index(index)),
                },
                &result,
                false,
                type_params,
            );
        }
    }
}
