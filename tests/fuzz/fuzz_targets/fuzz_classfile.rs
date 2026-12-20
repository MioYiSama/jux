#![no_main]

use std::{borrow::Cow, sync::LazyLock};

use jux_base::SpecChannel;
use jux_classfile::{classfile::decode_class, jimage::JimageArchive, zip_index::ZipIndex};
use libfuzzer_sys::fuzz_target;

const JIMAGE_MAGIC: u32 = 0xcafe_dada;
const JIMAGE_HEADER: usize = 28;
const MAX_JIMAGE_BYTES: usize = 64 * 1024;

static JIMAGE_SCRATCH: LazyLock<tempfile::NamedTempFile> =
    LazyLock::new(|| tempfile::NamedTempFile::new().expect("create jimage fuzz scratch file"));

fn has_jimage_magic(data: &[u8]) -> bool {
    let Some(bytes) = data.get(..4) else {
        return false;
    };
    let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    magic == JIMAGE_MAGIC || magic.swap_bytes() == JIMAGE_MAGIC
}

fn synthetic_jimage(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 8 {
        return None;
    }
    let max_table = data.len() / 8;
    let table_len = (usize::from(data[0]) % 8 + 1).min(max_table).max(1);
    let remaining = data.len().checked_sub(table_len * 8)?;
    let locations = remaining / 3;
    let strings = remaining / 3;
    let mut image = Vec::with_capacity(JIMAGE_HEADER + data.len());
    image.extend_from_slice(&JIMAGE_MAGIC.to_le_bytes());
    image.extend_from_slice(&0x0001_0000_u32.to_le_bytes());
    image.extend_from_slice(&0_u32.to_le_bytes());
    image.extend_from_slice(&0_u32.to_le_bytes());
    image.extend_from_slice(&u32::try_from(table_len).ok()?.to_le_bytes());
    image.extend_from_slice(&u32::try_from(locations).ok()?.to_le_bytes());
    image.extend_from_slice(&u32::try_from(strings).ok()?.to_le_bytes());
    image.extend_from_slice(data);
    Some(image)
}

fn fuzz_jimage(data: &[u8]) {
    if data.len() > MAX_JIMAGE_BYTES {
        return;
    }
    let bytes: Cow<'_, [u8]> = if has_jimage_magic(data) {
        Cow::Borrowed(data)
    } else {
        match synthetic_jimage(data) {
            Some(image) => Cow::Owned(image),
            None => return,
        }
    };
    let path = JIMAGE_SCRATCH.path();
    if std::fs::write(path, bytes.as_ref()).is_err() {
        return;
    }
    let Ok(image) = JimageArchive::open(path) else {
        return;
    };
    let _ = image.has_descendant_package("java");
    let _ = image.modules_for_package("java.lang");
    let _ = image.all_module_names();
    if let Ok(classes) = image.classes_in_package("") {
        for (module, class) in classes.iter().take(4) {
            let _ = image.read_class(module, class);
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let _ = decode_class(data, &SpecChannel::Stable);
    if let Ok(index) = ZipIndex::parse(data) {
        for (entry, _) in index.entries().take(4) {
            let _ = index.read_entry(data, entry);
        }
    }
    fuzz_jimage(data);
});
