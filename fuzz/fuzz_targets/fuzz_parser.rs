#![no_main]

use jux_syntax::{ParseMode, parse};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(src) = std::str::from_utf8(data) {
        let full = parse(src, ParseMode::Full);
        assert_eq!(
            full.syntax().to_full_string(),
            src,
            "Full parser violated lossless round-trip invariant"
        );

        let cham = parse(src, ParseMode::Chameleon);
        assert_eq!(
            cham.syntax().to_full_string(),
            src,
            "Chameleon parser violated lossless round-trip invariant"
        );
    }
});
