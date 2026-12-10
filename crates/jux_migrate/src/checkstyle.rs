use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use toml::Value;
use toml::map::Map;

use crate::MigrationError;

#[derive(Default)]
pub(crate) struct Module {
    pub name: String,
    pub properties: Map<String, Value>,
    pub children: Vec<Self>,
}

fn attribute(event: &BytesStart<'_>, name: &str) -> Result<Option<String>, MigrationError> {
    for attr in event.attributes() {
        let attr = attr.map_err(|err| MigrationError::Xml(err.to_string()))?;
        if attr.key.as_ref() == name {
            return attr
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map(|value| Some(value.into_owned()))
                .map_err(|err| MigrationError::Xml(err.to_string()));
        }
    }
    Ok(None)
}

pub(crate) fn parse(input: &str) -> Result<Module, MigrationError> {
    let mut reader = Reader::from_str(input);
    let mut stack: Vec<Module> = Vec::new();
    let mut root = None;
    loop {
        match &reader
            .read_event()
            .map_err(|err| MigrationError::Xml(err.to_string()))?
        {
            Event::Start(e) if e.name().as_ref() == "module" => {
                let name = attribute(e, "name")?
                    .ok_or_else(|| MigrationError::Xml("module missing name".into()))?;
                stack.push(Module {
                    name,
                    ..Module::default()
                });
            }
            Event::Empty(e) if e.name().as_ref() == "module" => {
                let name = attribute(e, "name")?
                    .ok_or_else(|| MigrationError::Xml("module missing name".into()))?;
                let module = Module {
                    name,
                    ..Module::default()
                };
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(module);
                } else if root.replace(module).is_some() {
                    return Err(MigrationError::Xml("multiple root modules".into()));
                }
            }
            Event::Empty(e) | Event::Start(e) if e.name().as_ref() == "property" => {
                let name = attribute(e, "name")?
                    .ok_or_else(|| MigrationError::Xml("property missing name".into()))?;
                let value = attribute(e, "value")?
                    .ok_or_else(|| MigrationError::Xml("property missing value".into()))?;
                let parent = stack
                    .last_mut()
                    .ok_or_else(|| MigrationError::Xml("property outside module".into()))?;
                parent.properties.insert(name, Value::String(value));
            }
            Event::End(e) if e.name().as_ref() == "module" => {
                let module = stack
                    .pop()
                    .ok_or_else(|| MigrationError::Xml("unexpected module end".into()))?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(module);
                } else if root.replace(module).is_some() {
                    return Err(MigrationError::Xml("multiple root modules".into()));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(MigrationError::Xml("unclosed module".into()));
    }
    root.ok_or_else(|| MigrationError::Xml("missing root module".into()))
}
