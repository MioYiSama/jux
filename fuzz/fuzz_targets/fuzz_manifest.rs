#![no_main]

use jux_manifest::{Lockfile, Manifest, ScriptHeader};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let _ = Manifest::from_toml(text);
    let _ = Lockfile::from_toml(text);
    let _ = ScriptHeader::parse(text);
});
