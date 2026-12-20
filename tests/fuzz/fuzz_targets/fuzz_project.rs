#![no_main]

use jux_manifest::Lockfile;
use jux_project::model::ProjectModel;
use libfuzzer_sys::fuzz_target;
use serde_json::{Value, json};

fn exercise_model(text: &str) {
    let _ = ProjectModel::from_json_str(text);
    let Ok(mut value) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if !value.is_object() {
        return;
    }
    for version in [0, 1] {
        if let Some(object) = value.as_object_mut() {
            object.insert("schema_version".to_owned(), json!(version));
        }
        if let Ok(encoded) = serde_json::to_string(&value) {
            let _ = ProjectModel::from_json_str(&encoded);
        }
    }
}

fuzz_target!(|text: &str| {
    exercise_model(text);
    let _ = Lockfile::from_toml(text);
});
