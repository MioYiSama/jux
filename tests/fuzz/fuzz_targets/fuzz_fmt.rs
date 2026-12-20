#![no_main]

use jux_fmt::{FormatOptions, FormatSession};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    if text.len() > 16 * 1024 {
        return;
    }
    let options = FormatOptions::default();
    let mut session = FormatSession::new();
    let first = session.format(text, &options);
    let second = session.format(&first.output, &options);
    assert_eq!(first.output, second.output, "formatter must be idempotent");
});
