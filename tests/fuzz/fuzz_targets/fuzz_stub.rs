#![no_main]

use jux_stub::{ArchivedFileDeclShape, FileDeclShape};
use libfuzzer_sys::fuzz_target;
use rkyv::util::AlignedVec;

fuzz_target!(|data: &[u8]| {
    if data.len() > 64 * 1024 {
        return;
    }
    let mut aligned = AlignedVec::<16>::with_capacity(data.len());
    aligned.extend_from_slice(data);
    if let Ok(archived) =
        rkyv::access::<ArchivedFileDeclShape, rkyv::rancor::Error>(aligned.as_slice())
    {
        let _ = rkyv::deserialize::<FileDeclShape, rkyv::rancor::Error>(archived);
    }
});
