//! Files consumed by the compiler and restored into mutable build directories.

use std::fs;
use std::io;

use jux_base::{Digest, Sha256Digest};
use jux_cache::{BuildStore, CasStore, materialize_modulepath_jar, rkyv_cache};
use rkyv::rancor::Error;

#[test]
fn logical_filename_survives_cas_and_rejects_an_unrelated_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let cas = CasStore::new(temp.path().join("cas"));
    let data = b"test artifact";
    let digest = Sha256Digest::hash(data);
    assert!(!cas.has_verified_jar(digest)?);
    assert_eq!(cas.put_jar_bytes(data, Some(digest))?, digest);
    assert!(cas.has_verified_jar(digest)?);
    assert!(!cas.path(digest).exists());
    let original = "library-core-1.0.jar";
    let staged = temp.path().join("modules");
    let path = materialize_modulepath_jar(&cas.jar_path(digest), &staged, digest, original)?;
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some(original)
    );
    assert_eq!(fs::read(&path)?, data);
    assert_eq!(
        materialize_modulepath_jar(&cas.jar_path(digest), &staged, digest, original)?,
        path
    );
    fs::write(path.with_file_name("other.jar"), b"different bytes")?;
    for invalid in ["other.jar", "../other.jar", "bad\\name.jar", "x:stream.jar"] {
        assert!(
            materialize_modulepath_jar(&cas.jar_path(digest), &staged, digest, invalid).is_err(),
            "{invalid}"
        );
    }
    Ok(())
}

#[test]
fn restoring_writable_outputs_does_not_change_the_snapshot() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    let file = "classes/example/Foo.class";
    fs::create_dir_all(source.join("classes/example"))?;
    fs::write(source.join(file), b"original")?;
    let key = Digest::hash(b"action");
    let store = BuildStore::new(temp.path().join("build"));
    let first = temp.path().join("first");
    assert!(!store.restore(key, &first)?);
    store.save(key, &source)?;
    assert!(store.restore(key, &first)?);
    fs::write(first.join(file), b"mutated")?;
    let second = temp.path().join("second");
    assert!(store.restore(key, &second)?);
    assert_eq!(fs::read(second.join(file))?, b"original");
    Ok(())
}

#[test]
fn checked_cache_evicts_schema_mismatch_and_malformed_archives() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("state");
    let namespace = Digest::hash(b"input");
    let current = rkyv_cache::CacheNamespace::new(*b"testing1", namespace);
    let wrong = rkyv_cache::CacheNamespace::new(*b"testing2", namespace);
    let data = String::from("non-inline data from an archive");
    let archive = rkyv::to_bytes::<Error>(&data).map_err(io::Error::other)?;
    let read = |ns| rkyv_cache::read(&file, ns, rkyv::from_bytes::<String, Error>);
    rkyv_cache::write(&file, current, &archive)?;
    assert_eq!(read(current)?, Some(data));
    assert_eq!(read(wrong)?, None);
    assert!(!file.exists());
    rkyv_cache::write(&file, current, &[0xff])?;
    assert_eq!(
        read(current)?,
        None,
        "valid envelope cannot bypass bytecheck"
    );
    assert!(!file.exists());
    rkyv_cache::write(&file, current, &archive)?;
    let mut bytes = fs::read(&file)?;
    bytes[51] ^= 1;
    fs::write(&file, bytes)?;
    assert_eq!(read(current)?, None, "invalid payload digest must evict");
    assert!(!file.exists());
    Ok(())
}
