//! Read-only inventory experiment over disposable cache fixtures.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jux_base::{Digest, Sha256Digest};
use jux_cache::{BuildStore, CasStore, JuxDirs};

#[derive(Debug, Default, PartialEq, Eq)]
struct Inventory {
    categories: BTreeMap<String, (u64, u64)>,
    files: Vec<PathBuf>,
    candidates: BTreeMap<String, u64>,
    partial: bool,
}

#[derive(Default)]
struct Policy {
    now: u64,
    age: u64,
    last_use: BTreeMap<String, u64>,
    idle: BTreeSet<String>,
    pinned: BTreeSet<String>,
    busy: BTreeSet<String>,
}

#[derive(Default)]
struct BuildEntry {
    bytes: u64,
    marker: bool,
    digest: bool,
    payload_files: u64,
    unsafe_entry: bool,
}

fn inventory(
    dirs: &JuxDirs,
    policy: &Policy,
    mut hook: impl FnMut(&Path),
) -> io::Result<Inventory> {
    let mut report = Inventory::default();
    let root = dirs.cache_dir();
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(report),
        Err(error) => return Err(error),
        Ok(metadata) if !metadata.is_dir() || metadata.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "linked or non-directory cache root",
            ));
        }
        Ok(_) => {}
    }
    let mut builds = BTreeMap::new();
    walk(root, root, &mut report, &mut builds, &mut hook)?;
    report.files.sort();
    if !report.partial {
        for (key, entry) in builds {
            if entry.marker
                && entry.digest
                && entry.payload_files > 0
                && !entry.unsafe_entry
                && policy.idle.contains(&key)
                && !policy.pinned.contains(&key)
                && !policy.busy.contains(&key)
                && policy
                    .last_use
                    .get(&key)
                    .and_then(|last| policy.now.checked_sub(*last))
                    .is_some_and(|age| age > policy.age)
            {
                report.candidates.insert(key, entry.bytes);
            }
        }
    }
    Ok(report)
}

fn build_key<'a>(parts: &[&'a str]) -> Option<&'a str> {
    let ["build", "v2", shard, key, ..] = parts else {
        return None;
    };
    (shard.len() == 2
        && key.len() == 64
        && key.starts_with(shard)
        && key
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    .then_some(*key)
}

fn category(parts: &[&str]) -> &'static str {
    match parts {
        ["build", "v2", _, name]
            if Path::new(name).extension().is_some_and(|ext| ext == "lock") =>
        {
            "locks"
        }
        ["build", "v2", _, name, ..] if name.starts_with(".snapshot-") => "staging",
        ["build", "v2", ..] if build_key(parts).is_some() => "build/v2",
        ["build", "v1", ..] => "build/v1",
        ["build", ..] => "build/unknown",
        ["cas", ..] => "cas",
        ["metadata", ..] => "metadata",
        ["runtime", ..] => "runtime",
        ["modulepath", ..] => "modulepath",
        ["jdk-index", ..] => "jdk-index",
        _ => "unknown",
    }
}

fn add(value: &mut u64, amount: u64) -> io::Result<()> {
    *value = value
        .checked_add(amount)
        .ok_or_else(|| io::Error::other("inventory overflow"))?;
    Ok(())
}

fn walk(
    root: &Path,
    dir: &Path,
    report: &mut Inventory,
    builds: &mut BTreeMap<String, BuildEntry>,
    hook: &mut impl FnMut(&Path),
) -> io::Result<()> {
    let Ok(entries) = fs::read_dir(dir) else {
        report.partial = true;
        return Ok(());
    };
    let mut paths = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => paths.push(entry.path()),
            Err(_) => report.partial = true,
        }
    }
    paths.sort();
    for path in paths {
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        hook(relative);
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            report.partial = true;
            continue;
        };
        if metadata.is_dir() {
            walk(root, &path, report, builds, hook)?;
            continue;
        }
        let parts: Vec<_> = relative
            .iter()
            .map(|part| part.to_str().unwrap_or(""))
            .collect();
        if let Some(key) = build_key(&parts) {
            let entry = builds.entry(key.to_owned()).or_default();
            if !metadata.is_file() {
                entry.unsafe_entry = true;
                continue;
            }
            add(&mut entry.bytes, metadata.len())?;
            match &parts[4..] {
                [".complete"] if metadata.len() == 9 => entry.marker = true,
                ["digest"] if metadata.len() == 32 => entry.digest = true,
                ["tree", _, ..] => add(&mut entry.payload_files, 1)?,
                _ => entry.unsafe_entry = true,
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                entry.unsafe_entry |= metadata.nlink() != 1;
            }
            #[cfg(not(unix))]
            {
                entry.unsafe_entry = true;
            }
        }
        if metadata.is_file() {
            let totals = report
                .categories
                .entry(category(&parts).into())
                .or_default();
            add(&mut totals.0, 1)?;
            add(&mut totals.1, metadata.len())?;
            report.files.push(relative.to_path_buf());
        }
    }
    Ok(())
}

fn scan(dirs: &JuxDirs, policy: &Policy) -> io::Result<Inventory> {
    inventory(dirs, policy, |_| {})
}

fn seed_build(dirs: &JuxDirs, root: &Path, name: &str) -> io::Result<String> {
    let source = root.join(format!("source-{name}"));
    fs::create_dir_all(&source)?;
    fs::write(source.join("class"), b"build")?;
    let key = Digest::hash(name.as_bytes());
    let store = BuildStore::new(dirs.build_cache_dir());
    store.save(key, &source)?;
    assert!(store.restore(key, &root.join(format!("restore-{name}")))?);
    Ok(key.to_hex())
}

fn build_path(dirs: &JuxDirs, key: &str) -> PathBuf {
    dirs.build_cache_dir().join("v2").join(&key[..2]).join(key)
}

fn put(root: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    let path = root.join(name);
    fs::create_dir_all(path.parent().expect("fixture file has parent"))?;
    fs::write(path, data)
}

#[derive(Debug, PartialEq, Eq)]
struct SnapshotEntry {
    path: PathBuf,
    kind: &'static str,
    modified: SystemTime,
    digest: Option<Sha256Digest>,
}

fn snapshot(root: &Path) -> io::Result<Vec<SnapshotEntry>> {
    fn visit(root: &Path, path: &Path, entries: &mut Vec<SnapshotEntry>) -> io::Result<()> {
        let metadata = fs::symlink_metadata(path)?;
        let kind = if metadata.file_type().is_symlink() {
            "link"
        } else if metadata.is_dir() {
            "dir"
        } else {
            "file"
        };
        entries.push(SnapshotEntry {
            path: path
                .strip_prefix(root)
                .map_err(io::Error::other)?
                .to_path_buf(),
            kind,
            modified: metadata.modified()?,
            digest: if kind == "file" {
                Some(Sha256Digest::hash(&fs::read(path)?))
            } else {
                None
            },
        });
        if kind == "dir" {
            for entry in fs::read_dir(path)? {
                visit(root, &entry?.path(), entries)?;
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    visit(root, root, &mut entries)?;
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

#[test]
fn inventory_missing_and_empty() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dirs = JuxDirs::from_root(temp.path())?;
    assert_eq!(scan(&dirs, &Policy::default())?, Inventory::default());
    fs::create_dir_all(dirs.cache_dir())?;
    assert_eq!(scan(&dirs, &Policy::default())?, Inventory::default());
    Ok(())
}

#[test]
fn inventory_mixed_and_policy() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dirs = JuxDirs::from_root(temp.path())?;
    CasStore::new(dirs.cas_dir()).put_jar_bytes(b"jar", None)?;
    let mut keys = BTreeMap::new();
    for name in [
        "candidate",
        "boundary",
        "future",
        "missing",
        "pinned",
        "busy",
        "unknown-owner",
        "shared",
        "incomplete",
    ] {
        keys.insert(name, seed_build(&dirs, temp.path(), name)?);
    }
    fs::remove_file(build_path(&dirs, &keys["incomplete"]).join(".complete"))?;
    fs::hard_link(
        build_path(&dirs, &keys["shared"]).join("tree/class"),
        dirs.cache_dir().join("shared-alias"),
    )?;
    for (path, data) in [
        ("metadata/item", b"meta".as_slice()),
        ("runtime/item", b"rt"),
        ("modulepath/item", b"mod"),
        ("jdk-index/item", b"idx"),
        ("build/v1/item", b"old"),
        ("build/v3/item", b"new"),
        ("build/v2/aa/orphan.lock", b"lock"),
        ("build/v2/aa/.snapshot-pending/item", b"stage"),
        ("invalid", b"?"),
    ] {
        put(dirs.cache_dir(), path, data)?;
    }
    fs::create_dir_all(dirs.jdks_dir())?;
    fs::write(dirs.jdks_dir().join("installed"), b"excluded")?;
    let sentinel = temp.path().join("sentinel");
    fs::write(&sentinel, b"outside")?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&sentinel, dirs.cache_dir().join("external-link"))?;
        std::os::unix::fs::symlink(temp.path(), dirs.cache_dir().join("external-dir"))?;
    }
    let mut policy = Policy {
        now: 100,
        age: 10,
        ..Policy::default()
    };
    for (name, key) in &keys {
        if *name != "unknown-owner" {
            policy.idle.insert(key.clone());
        }
        if *name != "missing" {
            policy.last_use.insert(
                key.clone(),
                match *name {
                    "boundary" => 90,
                    "future" => 101,
                    _ => 1,
                },
            );
        }
    }
    policy.pinned.insert(keys["pinned"].clone());
    policy.busy.insert(keys["busy"].clone());
    let before = snapshot(temp.path())?;
    let first = scan(&dirs, &policy)?;
    let second = scan(&dirs, &policy)?;
    assert_eq!(first, second);
    assert_eq!(before, snapshot(temp.path())?);
    assert_eq!(fs::read(&sentinel)?, b"outside");
    assert_eq!(
        first.categories,
        BTreeMap::from([
            ("cas".into(), (1, 3)),
            ("build/v2".into(), (26, 9 * (5 + 32) + 8 * 9)),
            ("build/v1".into(), (1, 3)),
            ("build/unknown".into(), (1, 3)),
            ("locks".into(), (10, 4)),
            ("staging".into(), (1, 5)),
            ("metadata".into(), (1, 4)),
            ("runtime".into(), (1, 2)),
            ("modulepath".into(), (1, 3)),
            ("jdk-index".into(), (1, 3)),
            ("unknown".into(), (2, 6)),
        ])
    );
    #[cfg(unix)]
    assert_eq!(
        first.candidates,
        BTreeMap::from([(keys["candidate"].clone(), 46)])
    );
    #[cfg(not(unix))]
    assert!(first.candidates.is_empty());
    Ok(())
}

#[test]
fn inventory_races_are_partial_and_retain_everything() -> io::Result<()> {
    for rename in [false, true] {
        let temp = tempfile::tempdir()?;
        let dirs = JuxDirs::from_root(temp.path())?;
        let key = seed_build(&dirs, temp.path(), "candidate")?;
        let mut policy = Policy {
            now: 100,
            age: 10,
            ..Policy::default()
        };
        policy.idle.insert(key.clone());
        policy.last_use.insert(key, 1);
        put(dirs.cache_dir(), "z-race", b"race")?;
        let race = dirs.cache_dir().join("z-race");
        let mut fired = false;
        let report = inventory(&dirs, &policy, |path| {
            if path == Path::new("z-race") && !fired {
                if rename {
                    fs::rename(&race, temp.path().join("renamed")).expect("rename fixture");
                } else {
                    fs::remove_file(&race).expect("remove fixture");
                }
                fired = true;
            }
        })?;
        assert!(fired && report.partial);
        assert!(report.candidates.is_empty());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn inventory_rejects_linked_root() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dirs = JuxDirs::from_root(temp.path())?;
    std::os::unix::fs::symlink(temp.path(), dirs.cache_dir())?;
    assert_eq!(
        scan(&dirs, &Policy::default())
            .expect_err("linked root must fail")
            .kind(),
        io::ErrorKind::InvalidInput
    );
    Ok(())
}
