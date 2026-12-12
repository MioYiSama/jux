//! Isolated measurement of physical archive snapshots retained by explain.

use std::{env, fs, io::Write, path::Path, process::Command, time::Instant};

use jux_base::ReleaseTarget;
use jux_classfile::cache::PhysicalArchiveCache;
use jux_project::{
    discover,
    explain::{ConstantValue, ExplainOptions, Origin, explain_symbol},
    model::{DependencyScope, ProjectModel, SearchPathEntry},
};
use serde_json::json;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const PADDING_BYTES: usize = 256 * 1024;

fn prepare(root: &Path, sizes: &[usize]) {
    let source = root.join("X.java");
    let classes = root.join("classes");
    fs::create_dir_all(&classes).expect("create class directory");
    for (release, value) in [(8, 8), (11, 11)] {
        fs::write(
            &source,
            format!("package probe; public class X {{ public static final int VALUE = {value}; }}"),
        )
        .expect("write source");
        let javac = env::var_os("JAVA_HOME").map_or_else(
            || "javac".into(),
            |home| std::path::PathBuf::from(home).join("bin/javac"),
        );
        let status = Command::new(javac)
            .args(["--release", &release.to_string(), "-d"])
            .arg(&classes)
            .arg(&source)
            .status()
            .expect("run javac");
        assert!(status.success(), "javac release {release} failed");
        fs::copy(
            classes.join("probe/X.class"),
            root.join(format!("X{release}.class")),
        )
        .expect("save class");
    }
    let base = fs::read(root.join("X8.class")).expect("base class");
    let versioned = fs::read(root.join("X11.class")).expect("versioned class");
    let padding = vec![0u8; PADDING_BYTES];
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for &size in sizes {
        let dir = root.join(size.to_string());
        fs::create_dir_all(&dir).expect("create input directory");
        for index in 0..size {
            let mut zip = ZipWriter::new(
                fs::File::create(dir.join(format!("{index}.jar"))).expect("create jar"),
            );
            zip.start_file("padding", options).expect("padding entry");
            zip.write_all(&padding).expect("write padding");
            if index == 0 || index + 1 == size {
                for (name, bytes) in [
                    (
                        "META-INF/MANIFEST.MF",
                        b"Manifest-Version: 1.0\r\nMulti-Release: true\r\n\r\n".as_slice(),
                    ),
                    ("probe/X.class", base.as_slice()),
                    ("META-INF/versions/11/probe/X.class", versioned.as_slice()),
                ] {
                    zip.start_file(name, options).expect("probe entry");
                    zip.write_all(bytes).expect("write probe");
                }
            }
            zip.finish().expect("finish jar");
        }
    }
}

#[test]
#[ignore = "manual isolated archive retention measurement"]
fn archive_retention() {
    let external = env::var_os("JUX_PROBE_DIR");
    let temporary = external
        .is_none()
        .then(|| tempfile::tempdir().expect("temporary inputs"));
    let root = external.as_deref().map_or_else(
        || temporary.as_ref().expect("temporary directory").path(),
        Path::new,
    );
    if env::var_os("JUX_PROBE_PREPARE").is_some() {
        assert!(external.is_some(), "preparation requires JUX_PROBE_DIR");
        prepare(root, &[1, 8, 32]);
        return;
    }
    let size = if external.is_some() {
        env::var("JUX_PROBE_JARS")
            .expect("JUX_PROBE_JARS")
            .parse::<usize>()
            .expect("numeric archive count")
    } else {
        prepare(root, &[2]);
        2
    };
    let mut model = discover::detached(root, None).expect("detached model");
    for jdk in model.jdks.values_mut() {
        jdk.home = None;
        jdk.feature = None;
    }
    let paths: Vec<_> = (0..size)
        .map(|index| root.join(size.to_string()).join(format!("{index}.jar")))
        .collect();
    let bytes: u64 = paths
        .iter()
        .map(|path| fs::metadata(path).expect("jar metadata").len())
        .sum();
    model.modules[0].ordered_classpath = paths
        .iter()
        .map(|path| SearchPathEntry::ExternalJar {
            jar: path.clone(),
            logical_filename: path
                .file_name()
                .expect("filename")
                .to_string_lossy()
                .into_owned(),
            sha256: None,
            sources_jar: None,
            scope: DependencyScope::Compile,
            coordinates: None,
        })
        .collect();
    let cache = PhysicalArchiveCache::new();
    for operation in [
        ("first_miss", "probe/Missing", 8, false),
        ("reused_hit", "probe/X#VALUE", 8, false),
        ("reused_release", "probe/X#VALUE", 11, false),
        ("repeated_path", "probe/X#VALUE", 11, true),
    ] {
        measure(&mut model, &cache, size, bytes, operation);
    }
}

fn measure(
    model: &mut ProjectModel,
    cache: &PhysicalArchiveCache,
    size: usize,
    bytes: u64,
    (label, query, release, duplicate): (&str, &str, u16, bool),
) {
    if duplicate && size > 0 {
        let first = model.modules[0].ordered_classpath[0].clone();
        model.modules[0].ordered_classpath.push(first);
    }
    let options = ExplainOptions {
        release: Some(ReleaseTarget::try_new(release).expect("release")),
        ..Default::default()
    };
    let start = Instant::now();
    let result = explain_symbol(model, query, &options, cache).expect("explain");
    let nanos = start.elapsed().as_nanos();
    let hits = usize::from(result.winner.is_some()) + result.shadowed.len();
    let expected = if query.contains("Missing") || size == 0 {
        0
    } else {
        usize::min(size, 2) + usize::from(duplicate)
    };
    assert_eq!(hits, expected, "{label} hit count");
    if let Some(winner) = &result.winner {
        assert!(
            matches!(winner.origin, Origin::ExternalJar { slot: 0, version, .. } if version == (release == 11).then_some(11)),
            "{label} winner and MR layer"
        );
        assert_eq!(
            winner.members[0].constant_value,
            Some(ConstantValue::Integer(i32::from(release)))
        );
        let expected_slots: Vec<_> = (if size > 1 { vec![size - 1] } else { vec![] })
            .into_iter()
            .chain(duplicate.then_some(size))
            .collect();
        let slots: Vec<_> = result
            .shadowed
            .iter()
            .map(|candidate| match candidate.origin {
                Origin::ExternalJar { slot, .. } => slot,
                _ => panic!("unexpected origin"),
            })
            .collect();
        assert_eq!(slots, expected_slots, "{label} shadowed slots");
    } else {
        assert!(result.invisibility.is_some(), "{label} missing result");
    }
    writeln!(
        std::io::stdout().lock(),
        "{}",
        json!({"operation":label,"archives":size + usize::from(duplicate && size > 0),"distinct_paths":size,"file_bytes":bytes,"query_ns":nanos,"hits":hits,"shadowed":result.shadowed.len(),"os":env::consts::OS,"memory_unit":"bytes"})
    ).expect("write measurement");
}
