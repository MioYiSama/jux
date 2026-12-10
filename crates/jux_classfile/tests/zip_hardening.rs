//! Adversarial ZIP directory and entry handling.

use jux_classfile::{
    mmap::{ImmutableFileRole, ImmutableMmap},
    zip_index::{JarArchive, ZipIndex},
};
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

#[test]
fn trusted_mapping_can_back_an_archive_and_empty_files_are_safe() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("immutable.jar");
    std::fs::write(&path, archive(CompressionMethod::Stored, b"mapped")).expect("write archive");
    // SAFETY: this test exclusively owns the file and does not mutate it until the
    // archive and mapping have been dropped.
    let backing = unsafe { ImmutableMmap::map_immutable(&path, ImmutableFileRole::CasJar) }
        .expect("map archive");
    let archive = JarArchive::from_backing(backing).expect("index mapped archive");
    assert_eq!(
        archive.read_entry(0).expect("read mapped entry").as_ref(),
        b"mapped"
    );
    drop(archive);
    std::fs::write(&path, []).expect("truncate after mapping dropped");
    // SAFETY: the empty file remains unchanged until the backing is dropped.
    let empty = unsafe { ImmutableMmap::map_immutable(&path, ImmutableFileRole::CasJar) }
        .expect("empty mapping");
    assert_eq!(empty.as_bytes(), b"");
}

fn archive(method: CompressionMethod, contents: &[u8]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        "sample.class",
        SimpleFileOptions::default().compression_method(method),
    )
    .expect("entry");
    zip.write_all(contents).expect("contents");
    zip.finish().expect("finish").into_inner()
}
fn central(bytes: &[u8]) -> usize {
    bytes
        .windows(4)
        .position(|b| b == b"PK\x01\x02")
        .expect("central header")
}
fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}
fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn push16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend(value.to_le_bytes());
}
fn push32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend(value.to_le_bytes());
}
fn push64(bytes: &mut Vec<u8>, value: u64) {
    bytes.extend(value.to_le_bytes());
}

#[test]
fn rejects_bad_sizes_crc_and_local_headers_without_panicking() {
    let original = archive(CompressionMethod::Deflated, b"class payload");
    let c = central(&original);
    for mutation in 0..6 {
        let mut bytes = original.clone();
        match mutation {
            0 => put32(&mut bytes, c + 24, u32::MAX - 1),
            1 => put32(&mut bytes, c + 20, u32::MAX - 1),
            2 => put32(&mut bytes, c + 16, 0),
            3 => put16(&mut bytes, 8, 0),
            4 => bytes[30] ^= 1,
            5 => put16(&mut bytes, c + 10, 99),
            _ => unreachable!(),
        }
        let index = ZipIndex::parse(&bytes).expect("central directory remains parseable");
        assert!(index.read_entry(&bytes, 0).is_err(), "mutation {mutation}");
    }
    let index = ZipIndex::parse(&original).expect("valid archive");
    assert!(index.read_entry(&original, 1).is_err());
    for end in 0..original.len() {
        assert!(
            ZipIndex::parse(&original[..end]).is_err(),
            "truncated at {end}"
        );
    }
}

#[test]
fn stored_entries_borrow_and_deflate_is_bounded_by_declared_size() {
    let original = archive(CompressionMethod::Stored, b"payload");
    let index = ZipIndex::parse(&original).expect("archive");
    assert!(matches!(
        index.read_entry(&original, 0).expect("stored"),
        std::borrow::Cow::Borrowed(b"payload")
    ));
    let mut inflated = archive(CompressionMethod::Deflated, &vec![b'x'; 100_000]);
    let c = central(&inflated);
    put32(&mut inflated, c + 24, 12);
    let index = ZipIndex::parse(&inflated).expect("directory");
    assert!(index.read_entry(&inflated, 0).is_err());
}

#[test]
fn reads_zip64_sizes_and_end_records() {
    let ordinary = archive(CompressionMethod::Stored, b"zip64");
    let c = central(&ordinary);
    let e = ordinary
        .windows(4)
        .rposition(|b| b == b"PK\x05\x06")
        .expect("eocd");
    let mut bytes = ordinary[..e].to_vec();
    let old_extra = usize::from(u16::from_le_bytes([bytes[c + 30], bytes[c + 31]]));
    let name_len = usize::from(u16::from_le_bytes([bytes[c + 28], bytes[c + 29]]));
    let insert_at = c + 46 + name_len + old_extra;
    let mut extra = Vec::new();
    push16(&mut extra, 1);
    push16(&mut extra, 24);
    push64(&mut extra, 5);
    push64(&mut extra, 5);
    push64(&mut extra, 0);
    bytes.splice(insert_at..insert_at, extra);
    put16(
        &mut bytes,
        c + 30,
        u16::try_from(old_extra + 28).expect("extra size"),
    );
    put32(&mut bytes, c + 20, u32::MAX);
    put32(&mut bytes, c + 24, u32::MAX);
    put32(&mut bytes, c + 42, u32::MAX);
    let directory_size = bytes.len() - c;
    let z64 = bytes.len();
    push32(&mut bytes, 0x0606_4b50);
    push64(&mut bytes, 44);
    push16(&mut bytes, 45);
    push16(&mut bytes, 45);
    push32(&mut bytes, 0);
    push32(&mut bytes, 0);
    push64(&mut bytes, 1);
    push64(&mut bytes, 1);
    push64(&mut bytes, u64::try_from(directory_size).expect("size"));
    push64(&mut bytes, u64::try_from(c).expect("offset"));
    push32(&mut bytes, 0x0706_4b50);
    push32(&mut bytes, 0);
    push64(&mut bytes, u64::try_from(z64).expect("offset"));
    push32(&mut bytes, 1);
    push32(&mut bytes, 0x0605_4b50);
    push16(&mut bytes, 0);
    push16(&mut bytes, 0);
    push16(&mut bytes, u16::MAX);
    push16(&mut bytes, u16::MAX);
    push32(&mut bytes, u32::MAX);
    push32(&mut bytes, u32::MAX);
    push16(&mut bytes, 0);
    let index = ZipIndex::parse(&bytes).expect("ZIP64 archive");
    assert_eq!(
        index.read_entry(&bytes, 0).expect("ZIP64 entry").as_ref(),
        b"zip64"
    );
    bytes[z64 + 24] = 2;
    assert!(
        ZipIndex::parse(&bytes).is_err(),
        "multi-disk ZIP64 rejected"
    );
}
