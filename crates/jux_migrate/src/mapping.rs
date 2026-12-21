use toml::Value;
use toml::map::Map;

use crate::checkstyle::Module;

pub(crate) struct Mapping {
    pub fmt: Map<String, Value>,
    pub rules: Map<String, Value>,
    pub unmapped: Vec<String>,
    pub covered: Vec<String>,
}

fn prop<'a>(module: &'a Module, key: &str) -> Option<&'a str> {
    module.properties.get(key).and_then(Value::as_str)
}

fn note(list: &mut Vec<String>, name: &str) {
    if !list.iter().any(|item| item == name) {
        list.push(name.to_owned());
    }
}

impl Mapping {
    pub(crate) fn new(fmt: Map<String, Value>) -> Self {
        Self {
            fmt,
            rules: Map::new(),
            unmapped: Vec::new(),
            covered: Vec::new(),
        }
    }

    pub(crate) fn visit(&mut self, module: &Module, inherited_severity: &str) {
        let name = module.name.rsplit('.').next().unwrap_or(&module.name);
        let name = name.strip_suffix("Check").unwrap_or(name);
        let severity = prop(module, "severity").unwrap_or(inherited_severity);
        let level = match severity {
            "error" => Some("error"),
            "warning" => Some("warn"),
            "info" => Some("info"),
            "ignore" => Some("allow"),
            _ => None,
        };
        let (mut recognized, mut complete) = self.format_module(module, name, severity);
        complete &= level.is_some();
        for rule in jux_lint::rules()
            .iter()
            .filter(|rule| rule.checkstyle_aliases.contains(&name))
        {
            recognized = true;
            if let Some(level) = level {
                complete &= self.rule(module, rule.code, level);
            }
        }
        if !recognized || !complete {
            note(&mut self.unmapped, &module.name);
        }
        for child in &module.children {
            self.visit(child, severity);
        }
    }

    fn rule(&mut self, module: &Module, code: &str, level: &str) -> bool {
        let threshold_rule = code.starts_with("complexity/");
        let mut complete = module
            .properties
            .keys()
            .all(|key| key == "severity" || (key == "max" && threshold_rule));
        let setting = if let Some(max) = prop(module, "max") {
            if threshold_rule {
                if let Ok(number) = max.parse::<i64>()
                    && number > 0
                {
                    let mut setting = Map::new();
                    setting.insert("level".into(), Value::String(level.into()));
                    setting.insert("max".into(), Value::Integer(number));
                    Value::Table(setting)
                } else {
                    return false;
                }
            } else {
                complete = false;
                Value::String(level.into())
            }
        } else {
            Value::String(level.into())
        };
        self.rules.insert(code.into(), setting);
        complete
    }

    fn format_module(&mut self, module: &Module, name: &str, severity: &str) -> (bool, bool) {
        if matches!(name, "Checker" | "TreeWalker") {
            return (true, module.properties.keys().all(|key| key == "severity"));
        }
        if severity == "ignore" {
            return (false, true);
        }
        match name {
            "LineLength" | "Indentation" | "FileTabCharacter" => {
                let complete = self.format_options(module, name);
                if complete {
                    note(&mut self.covered, &module.name);
                }
                (true, complete)
            }
            "ImportOrder" | "CustomImportOrder" => {
                if name == "ImportOrder" {
                    self.import_order(module);
                } else {
                    self.custom_import_order(module);
                }
                // Sorting, group separation, and regex matching are not all equivalent.
                (true, false)
            }
            "WhitespaceAround" | "WhitespaceAfter" | "NoWhitespaceBefore" | "NoWhitespaceAfter"
            | "LeftCurly" | "RightCurly" | "NewlineAtEndOfFile" => {
                let complete = module.properties.keys().all(|key| key == "severity");
                if complete {
                    note(&mut self.covered, &module.name);
                }
                (true, complete)
            }
            _ => (false, true),
        }
    }

    fn format_options(&mut self, module: &Module, name: &str) -> bool {
        let properties: &[(&str, &str)] = match name {
            "LineLength" => &[("max", "line-width")],
            "Indentation" => &[
                ("basicOffset", "indent-width"),
                ("lineWrappingIndentation", "continuation-indent-width"),
            ],
            _ => &[],
        };
        if name == "FileTabCharacter" {
            self.fmt
                .insert("indent-style".into(), Value::String("spaces".into()));
        }
        if name == "LineLength" && prop(module, "max").is_none() {
            self.fmt.insert("line-width".into(), Value::Integer(80));
        }
        if name == "Indentation" && prop(module, "basicOffset").is_none() {
            self.fmt.insert("indent-width".into(), Value::Integer(4));
        }
        if name == "Indentation" && prop(module, "lineWrappingIndentation").is_none() {
            self.fmt
                .insert("continuation-indent-width".into(), Value::Integer(4));
        }
        let mut complete = matches!(name, "LineLength" | "Indentation" | "FileTabCharacter");
        for (source, target) in properties {
            if let Some(value) = prop(module, source) {
                if let Ok(number) = value.parse::<i64>()
                    && number > 0
                {
                    self.fmt.insert((*target).into(), Value::Integer(number));
                } else {
                    complete = false;
                }
            }
        }
        complete
            && module
                .properties
                .keys()
                .all(|key| key == "severity" || properties.iter().any(|(source, _)| key == source))
    }

    fn import_order(&mut self, module: &Module) {
        let Some(groups) = prop(module, "groups") else {
            return;
        };
        let prefixes: Vec<&str> = groups.split(',').map(str::trim).collect();
        if !prefixes.iter().all(|prefix| {
            !prefix.is_empty()
                && prefix.split('.').all(|part| {
                    !part.is_empty()
                        && part
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
                })
        }) {
            return;
        }
        let mut order: Vec<Value> = prefixes
            .iter()
            .map(|prefix| Value::String((*prefix).into()))
            .collect();
        order.push(Value::String("*".into()));
        match prop(module, "option") {
            Some("top") => order.insert(0, Value::String("static".into())),
            Some("bottom") => order.push(Value::String("static".into())),
            _ => return,
        }
        order.push(Value::String("module".into()));
        self.fmt.insert("import-order".into(), Value::Array(order));
    }

    fn custom_import_order(&mut self, module: &Module) {
        let Some(groups) = prop(module, "customImportOrderRules") else {
            return;
        };
        // Checkstyle supports comma and legacy ### separators.
        let normalized = groups.replace("###", ",");
        let mut order = Vec::new();
        for group in normalized.split(',').map(str::trim) {
            match group {
                "STATIC" => order.push(Value::String("static".into())),
                "STANDARD_JAVA_PACKAGE" => {
                    order.push(Value::String("java".into()));
                    order.push(Value::String("javax".into()));
                }
                "THIRD_PARTY_PACKAGE" => order.push(Value::String("*".into())),
                _ => return,
            }
        }
        if !order.iter().any(|value| value.as_str() == Some("*")) {
            order.push(Value::String("*".into()));
        }
        if !order.iter().any(|value| value.as_str() == Some("static")) {
            order.push(Value::String("static".into()));
        }
        order.push(Value::String("module".into()));
        self.fmt.insert("import-order".into(), Value::Array(order));
    }
}
