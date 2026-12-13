#![no_main]

use jux_maven::{GradleModule, MavenVersion, RawPom, VersionConstraint};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let _ = RawPom::parse(text);
    let _ = GradleModule::parse(text.as_bytes());
    if let Some((left, right)) = text.split_once('\n') {
        if let (Ok(left), Ok(right)) = (left.parse::<MavenVersion>(), right.parse::<MavenVersion>())
        {
            let _ = left.cmp(&right);
        }
    }
    let _ = text.parse::<VersionConstraint>();
});
