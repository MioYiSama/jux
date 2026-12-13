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
fn snapshot_damage_repairs_each_tree_change() -> io::Result<()> {
    for damage in 0..4 {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("source");
        fs::create_dir_all(source.join("classes/nested/empty"))?;
        fs::write(source.join("classes/nested/A.class"), b"original")?;
        fs::write(source.join("classes/resource.txt"), b"resource")?;
        let root = temp.path().join("cache");
        let store = BuildStore::new(&root);
        let key = Digest::hash(b"damage");
        store.save(key, &source)?;
        let namespace = fs::read_dir(&root)?.next().expect("namespace")?.path();
        let shard = fs::read_dir(namespace)?.next().expect("shard")?.path();
        let snapshot = fs::read_dir(shard)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .find(|path| path.is_dir())
            .expect("snapshot");
        let tree = snapshot.join("tree");
        match damage {
            0 => fs::write(tree.join("classes/nested/A.class"), b"Original")?,
            1 => fs::remove_file(tree.join("classes/resource.txt"))?,
            2 => fs::write(tree.join("classes/extra.class"), b"extra")?,
            _ => fs::remove_dir(tree.join("classes/nested/empty"))?,
        }
        let dest = temp.path().join("dest");
        assert!(!store.restore(key, &dest)?, "damage {damage}");
        assert!(!dest.exists() || fs::read_dir(&dest)?.next().is_none());
        store.save(key, &source)?;
        assert!(store.restore(key, &dest)?);
        assert_eq!(fs::read(dest.join("classes/nested/A.class"))?, b"original");
        assert_eq!(fs::read(dest.join("classes/resource.txt"))?, b"resource");
        assert!(dest.join("classes/nested/empty").is_dir());
        assert!(!dest.join("classes/extra.class").exists());
    }
    Ok(())
}

#[test]
fn snapshot_damage_metadata_and_nonempty_destination() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    fs::create_dir(&source)?;
    fs::write(source.join("A.class"), b"class")?;
    let root = temp.path().join("cache");
    let store = BuildStore::new(&root);
    let key = Digest::hash(b"metadata");
    let hex = key.to_hex();
    let snapshot = root.join("v2").join(&hex[..2]).join(hex);
    let dest = temp.path().join("dest");
    for damage in 0..5 {
        store.save(key, &source)?;
        match damage {
            0 => fs::write(snapshot.join("digest"), b"short")?,
            1 => fs::write(snapshot.join("digest"), [0u8; 32])?,
            2 => fs::remove_file(snapshot.join(".complete"))?,
            3 => fs::write(snapshot.join(".complete"), b"incomplete")?,
            _ => fs::remove_dir_all(snapshot.join("tree"))?,
        }
        assert!(!store.restore(key, &dest)?);
        assert!(!dest.exists());
        store.save(key, &source)?;
        assert!(store.restore(key, &dest)?);
        assert_eq!(fs::read(dest.join("A.class"))?, b"class");
        fs::remove_dir_all(&dest)?;
    }
    fs::create_dir(&dest)?;
    fs::write(dest.join("owned"), b"keep")?;
    assert_eq!(
        store
            .restore(key, &dest)
            .expect_err("nonempty destination must be rejected")
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(dest.join("owned"))?, b"keep");
    Ok(())
}

#[cfg(unix)]
#[test]
fn snapshot_damage_symlink_substitution_is_repaired_without_following_it() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    fs::create_dir(&source)?;
    fs::write(source.join("A.class"), b"class")?;
    let root = temp.path().join("cache");
    let store = BuildStore::new(&root);
    let key = Digest::hash(b"symlink");
    let hex = key.to_hex();
    let snapshot = root.join("v2").join(&hex[..2]).join(hex);
    let outside = temp.path().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("keep"), b"safe")?;
    let dest = temp.path().join("dest");
    for target in [
        snapshot.join("tree/A.class"),
        snapshot.join("tree"),
        snapshot.clone(),
    ] {
        store.save(key, &source)?;
        if target.is_dir() {
            fs::remove_dir_all(&target)?;
        } else {
            fs::remove_file(&target)?;
        }
        symlink(&outside, &target)?;
        assert!(!store.restore(key, &dest)?);
        store.save(key, &source)?;
        assert!(store.restore(key, &dest)?);
        assert_eq!(fs::read(dest.join("A.class"))?, b"class");
        assert_eq!(fs::read(outside.join("keep"))?, b"safe");
        fs::remove_dir_all(&dest)?;
    }
    Ok(())
}

#[test]
fn snapshot_damage_concurrent_publishers_and_reader() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    fs::create_dir(&source)?;
    fs::write(source.join("A.class"), vec![42; 128 * 1024])?;
    let store = BuildStore::new(temp.path().join("cache"));
    let key = Digest::hash(b"concurrent");
    std::thread::scope(|scope| -> io::Result<()> {
        let mut workers = Vec::new();
        for _ in 0..2 {
            workers.push(scope.spawn(|| store.save(key, &source)));
        }
        let reader = scope.spawn(|| -> io::Result<()> {
            for i in 0..20 {
                let dest = temp.path().join(format!("read-{i}"));
                if store.restore(key, &dest)? {
                    assert_eq!(fs::read(dest.join("A.class"))?, vec![42; 128 * 1024]);
                } else {
                    assert!(!dest.exists());
                }
            }
            Ok(())
        });
        for worker in workers {
            worker.join().expect("publisher panic")?;
        }
        reader.join().expect("reader panic")?;
        Ok(())
    })?;
    let dest = temp.path().join("final");
    assert!(store.restore(key, &dest)?);
    assert_eq!(fs::read(dest.join("A.class"))?, vec![42; 128 * 1024]);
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
