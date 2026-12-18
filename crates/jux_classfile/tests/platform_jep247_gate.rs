//! Compare platform views with the compiler belonging to the same JDK.

use std::path::{Path, PathBuf};
use std::process::Command;

use jux_base::{PlatformApiMode, ReleaseTarget, SpecChannel};
use jux_classfile::cache::PhysicalArchiveCache;
use jux_classfile::classfile::decode_class;
use jux_classfile::platform::{PlatformCatalog, PlatformError, PlatformLookup};

fn java_tool() -> String {
    format!("bin/javac{}", std::env::consts::EXE_SUFFIX)
}

fn java_home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME")?);
    home.join(java_tool()).is_file().then_some(home)
}

fn javac(home: &Path, directory: &Path, args: &[String], source: &str) -> bool {
    let file = directory.join("Probe.java");
    std::fs::write(&file, source).expect("write Java probe");
    Command::new(home.join(java_tool()))
        .args(args)
        .arg("-d")
        .arg(directory)
        .arg(&file)
        .output()
        .expect("run javac")
        .status
        .success()
}

fn assert_current_image_without_signatures(home: &Path, directory: &Path, target: ReleaseTarget) {
    let isolated_home = directory.join("without-ct-sym");
    std::fs::create_dir_all(isolated_home.join("lib")).expect("create isolated JDK directory");
    let modules = isolated_home.join("lib/modules");
    if std::fs::hard_link(home.join("lib/modules"), &modules).is_err() {
        std::fs::copy(home.join("lib/modules"), &modules).expect("copy host image");
    }
    let cache = PhysicalArchiveCache::new();
    let isolated = PlatformCatalog::new(&isolated_home, target.feature(), &cache)
        .expect("open image without ct.sym");
    assert!(matches!(
        isolated
            .lookup_class(
                PlatformApiMode::CurrentRelease(target),
                "java/lang/Object",
                &[]
            )
            .expect("lookup without ct.sym"),
        PlatformLookup::Found(_)
    ));
}

#[test]
fn invalid_source_target_modes_are_rejected() {
    let home = java_home().expect("JAVA_HOME must identify a JDK with javac");
    let cache = PhysicalArchiveCache::new();
    let catalog = PlatformCatalog::new(&home, 21, &cache).expect("open JDK 21 platform");
    let java_17 = ReleaseTarget::try_new(17).expect("Java 17");
    let java_21 = ReleaseTarget::try_new(21).expect("Java 21");
    let java_25 = ReleaseTarget::try_new(25).expect("Java 25");
    for (source, target) in [(java_25, java_25), (java_17, java_25), (java_21, java_17)] {
        assert!(matches!(
            catalog.lookup_class(
                PlatformApiMode::SourceTargetOnly { source, target },
                "java/lang/String",
                &[]
            ),
            Err(PlatformError::InvalidMode)
        ));
    }
}

fn assert_directory(
    catalog: &PlatformCatalog<'_>,
    mode: PlatformApiMode,
    name: &str,
    visible: bool,
) {
    let package = name
        .rsplit_once('/')
        .expect("qualified probe")
        .0
        .replace('/', ".");
    let entries = catalog
        .list_package_classes(mode, &package, &[])
        .expect("enumerate platform package");
    assert_eq!(
        entries.iter().any(|e| e.internal_name == name),
        visible,
        "directory visibility for {name} in {mode:?}"
    );
}

const PROBES: &[(&str, Option<&str>, &str)] = &[
    (
        "javax/annotation/processing/ProcessingEnvironment",
        None,
        "class Probe { javax.annotation.processing.ProcessingEnvironment env; }",
    ),
    (
        "java/util/List",
        Some("of"),
        "class Probe { Object x = java.util.List.of(); }",
    ),
    (
        "java/util/SequencedCollection",
        None,
        "class Probe { java.util.SequencedCollection<?> x; }",
    ),
    (
        "jdk/internal/misc/Unsafe",
        None,
        "class Probe { jdk.internal.misc.Unsafe x; }",
    ),
    (
        "jdk/incubator/vector/IntVector",
        None,
        "class Probe { jdk.incubator.vector.IntVector x; }",
    ),
];
#[test]
fn release_views_match_javac() {
    let Some(home) = java_home() else {
        return;
    };
    let release_file =
        std::fs::read_to_string(home.join("release")).expect("read JDK release metadata");
    let version = release_file
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION=\""))
        .and_then(|line| line.split(['.', '"']).next())
        .expect("JDK version")
        .parse::<u16>()
        .expect("numeric JDK feature version");
    if !(9..=25).contains(&version) {
        return;
    }
    let temp = tempfile::tempdir().expect("temporary probes");
    let cache = PhysicalArchiveCache::new();
    let catalog = PlatformCatalog::new(&home, version, &cache).expect("open host platform");
    let target = ReleaseTarget::try_new(version).expect("valid host release");
    assert_current_image_without_signatures(&home, temp.path(), target);
    // JDK 17 is the last LTS javac that supports --release 7. Compare
    // a Java 7 API and a Java 8 addition in the same historical view.
    if version == 17 {
        let mode = PlatformApiMode::HistoricalRelease(ReleaseTarget::JAVA_7);
        let args = ["--release".to_owned(), "7".to_owned()];
        for (name, visible) in [
            ("java/nio/file/Path", true),
            ("java/util/stream/Stream", false),
        ] {
            let source = format!("class Probe {{ {} field; }}", name.replace('/', "."));
            assert_eq!(
                javac(&home, temp.path(), &args, &source),
                visible,
                "javac --release 7: {name}"
            );
            assert_directory(&catalog, mode, name, visible);
            assert_eq!(
                matches!(
                    catalog
                        .lookup_class(mode, name, &[])
                        .expect("Java 7 platform class"),
                    PlatformLookup::Found(_)
                ),
                visible,
                "--release 7: {name}"
            );
        }
    }
    let modes = [
        (
            PlatformApiMode::HistoricalRelease(ReleaseTarget::JAVA_8),
            vec!["--release".into(), "8".into()],
        ),
        (
            PlatformApiMode::CurrentRelease(target),
            vec!["--release".into(), version.to_string()],
        ),
        (
            PlatformApiMode::SourceTargetOnly {
                source: ReleaseTarget::JAVA_8,
                target: ReleaseTarget::JAVA_8,
            },
            vec!["-source".into(), "8".into(), "-target".into(), "8".into()],
        ),
    ];

    for (mode, args) in modes {
        assert!(
            javac(&home, temp.path(), &args, "class Probe {}"),
            "compiler must accept the control for {mode}"
        );

        if !matches!(mode, PlatformApiMode::HistoricalRelease(_)) {
            let descriptor = catalog
                .read_module_descriptor(mode, "java.base")
                .expect("module query")
                .expect("java.base");
            assert_eq!(descriptor.name, "java.base");
        }
        for &(name, member, source) in PROBES {
            let compiler = javac(&home, temp.path(), &args, source);
            assert_directory(&catalog, mode, name, member.is_some() || compiler);
            let visible = match catalog
                .lookup_class(mode, name, &[])
                .expect("lookup platform class")
            {
                PlatformLookup::Found(class) => {
                    let decoded = decode_class(&class.bytes, &SpecChannel::Stable)
                        .expect("decode platform class");
                    member.is_none_or(|member| {
                        decoded
                            .methods
                            .iter()
                            .any(|method| method.name == member && method.access_flags & 1 != 0)
                    })
                }
                PlatformLookup::Missing(_) => false,
            };
            assert_eq!(
                visible, compiler,
                "javac disagreement for {name} in {mode:?}"
            );
        }
    }
}
