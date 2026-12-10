//! Exercise real jlink-compressed runtime resources.

use std::path::PathBuf;
use std::process::Command;

use jux_classfile::jimage::JimageArchive;

#[test]
fn jlink_zip_image_matches_host_class() {
    let Some(home) = std::env::var_os("JAVA_HOME").map(PathBuf::from) else {
        return;
    };
    let jlink = home.join(format!("bin/jlink{}", std::env::consts::EXE_SUFFIX));
    if !jlink.is_file() || !home.join("jmods/java.base.jmod").is_file() {
        return;
    }
    let release = std::fs::read_to_string(home.join("release")).expect("read JDK release");
    let version: u16 = release
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION=\""))
        .and_then(|line| line.split('.').next())
        .expect("JDK version")
        .parse()
        .expect("numeric JDK version");
    let compression = if version >= 21 {
        "--compress=zip-6"
    } else {
        "--compress=2"
    };
    compare_image(&home, &jlink, compression);
    if version == 17 {
        compare_image(&home, &jlink, "--compress=1");
    }
}

fn compare_image(home: &std::path::Path, jlink: &std::path::Path, compression: &str) {
    let temp = tempfile::tempdir().expect("temporary image directory");
    let image = temp.path().join("image");
    let output = Command::new(jlink)
        .arg("--module-path")
        .arg(home.join("jmods"))
        .args(["--add-modules", "java.base", compression, "--output"])
        .arg(&image)
        .output()
        .expect("run jlink");
    assert!(
        output.status.success(),
        "jlink failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let host = JimageArchive::open(&home.join("lib/modules")).expect("open host image");
    let compressed =
        JimageArchive::open(&image.join("lib/modules")).expect("open compressed image");
    for name in ["java/lang/Object", "java/util/List"] {
        let expected = host
            .read_class("java.base", name)
            .expect("read host resource")
            .expect("host class exists");
        let actual = compressed
            .read_class("java.base", name)
            .expect("read compressed resource")
            .expect("linked class exists");
        assert_eq!(actual, expected, "compressed resource {name}");
    }
}
