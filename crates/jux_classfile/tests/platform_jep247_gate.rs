//! Compare platform views with the compiler belonging to the same JDK.

use std::path::{Path, PathBuf};
use std::process::Command;

use jux_base::{PlatformApiMode, ReleaseTarget, SpecChannel};
use jux_classfile::cache::PhysicalArchiveCache;
use jux_classfile::classfile::decode_class;
use jux_classfile::platform::{PlatformCatalog, PlatformError, PlatformLookup};

fn tool_name(tool: &str) -> String {
    format!("{tool}{}", std::env::consts::EXE_SUFFIX)
}

fn java_tool() -> String {
    format!("bin/{}", tool_name("javac"))
}

#[expect(
    clippy::print_stderr,
    reason = "explicit skip diagnostic when a gate prerequisite JDK is absent"
)]
fn resolve_java_home(test_name: &str) -> Option<PathBuf> {
    let Some(raw) = std::env::var_os("JAVA_HOME") else {
        eprintln!("SKIP {test_name}: JAVA_HOME is not set; JEP 247 platform gate needs a JDK");
        return None;
    };
    let home = PathBuf::from(raw);
    let javac = home.join("bin").join(tool_name("javac"));
    let java = home.join("bin").join(tool_name("java"));
    match (javac.is_file(), java.is_file()) {
        (true, true) => Some(home),
        (true, false) => panic!(
            "{test_name}: incomplete JDK at {}: found {} but missing {}",
            home.display(),
            javac.display(),
            java.display()
        ),
        (false, true) => panic!(
            "{test_name}: incomplete JDK at {}: found {} but missing {}",
            home.display(),
            java.display(),
            javac.display()
        ),
        (false, false) => panic!(
            "{test_name}: incomplete JDK at {}: missing both {} and {}",
            home.display(),
            javac.display(),
            java.display()
        ),
    }
}

fn host_release(home: &Path) -> Option<u16> {
    let release_file = std::fs::read_to_string(home.join("release")).ok()?;
    release_file
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION=\""))
        .and_then(|line| line.split(['.', '"']).next())
        .and_then(|major| major.parse::<u16>().ok())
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
    let Some(home) = resolve_java_home("invalid_source_target_modes_are_rejected") else {
        return;
    };
    let version = host_release(&home).unwrap_or_else(|| {
        panic!(
            "JDK at {} has no parseable JAVA_VERSION in release metadata",
            home.display()
        )
    });
    let host = ReleaseTarget::try_new(version).expect("supported host JDK release");
    let earlier = (version > 7)
        .then(|| ReleaseTarget::try_new(version - 1).expect("valid earlier JDK release"));
    let later = ReleaseTarget::try_new(version + 1).expect("valid later JDK release");
    let cache = PhysicalArchiveCache::new();
    let catalog = PlatformCatalog::new(&home, version, &cache).expect("open host JDK platform");
    let mut invalid_modes = vec![
        PlatformApiMode::HistoricalRelease(host),
        PlatformApiMode::SourceTargetOnly {
            source: later,
            target: host,
        },
        PlatformApiMode::SourceTargetOnly {
            source: host,
            target: later,
        },
        PlatformApiMode::ExplicitBootClasspath,
    ];
    if let Some(earlier) = earlier {
        invalid_modes.push(PlatformApiMode::CurrentRelease(earlier));
    }
    for mode in invalid_modes {
        assert!(
            matches!(
                catalog.lookup_class(mode, "java/lang/String", &[]),
                Err(PlatformError::InvalidMode)
            ),
            "expected {mode:?} to be rejected on host JDK {version}"
        );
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
#[expect(
    clippy::print_stderr,
    reason = "explicit skip diagnostic when the host JDK is outside the gate range"
)]
fn release_views_match_javac() {
    let Some(home) = resolve_java_home("release_views_match_javac") else {
        return;
    };
    let version = host_release(&home).unwrap_or_else(|| {
        panic!(
            "JDK at {} has no parseable JAVA_VERSION in release metadata",
            home.display()
        )
    });
    if !(9..=25).contains(&version) {
        eprintln!(
            "SKIP release_views_match_javac: host JDK {version} is outside the supported 9..=25 gate range"
        );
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
