#![no_main]

use jux_base::SpecChannel;
use jux_classfile::{classfile::decode_class, zip_index::ZipIndex};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = decode_class(data, &SpecChannel::Stable);
    if let Ok(index) = ZipIndex::parse(data) {
        for (entry, _) in index.entries().take(4) {
            let _ = index.read_entry(data, entry);
        }
    }
});
