#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(src) = std::str::from_utf8(data) {
        let tokens = jux_lexer::tokenize(src);
        let total: usize = tokens.iter().map(|t| t.len as usize).sum();
        assert_eq!(
            total,
            src.len(),
            "lexer violated lossless byte length invariant"
        );
    }
});
