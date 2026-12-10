//! JEP 238 selection compared with constants inlined by javac.

use jux_base::ReleaseTarget;
use jux_classfile::zip_index::JarArchive;
use std::{fs, io::Write, path::Path, process::Command, sync::Arc, thread};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn run(command: &mut Command) -> String {
    let output = command.output().expect("start Java tool");
    assert!(
        output.status.success(),
        "command {command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("tool output UTF-8")
}

fn java_tool(name: &str) -> std::path::PathBuf {
    std::env::var_os("JAVA_HOME").map_or_else(
        || name.into(),
        |home| Path::new(&home).join("bin").join(name),
    )
}

fn make_jar(dir: &Path, multi_release: bool) -> std::path::PathBuf {
    let jar = dir.join(if multi_release {
        "multi.jar"
    } else {
        "plain.jar"
    });
    let mut zip = ZipWriter::new(fs::File::create(&jar).expect("create jar"));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("META-INF/MANIFEST.MF", options)
        .expect("manifest entry");
    let flag = if multi_release {
        "Multi-Release: tr\r\n ue\r\n"
    } else {
        ""
    };
    write!(
        zip,
        "Manifest-Version: 1.0\r\n{flag}Automatic-Module-Name: sample.mod\r\n\r\n"
    )
    .expect("manifest");
    for release in [8, 9, 17, 21] {
        let source = dir.join(format!("src{release}/probe"));
        let output = dir.join(format!("classes{release}"));
        fs::create_dir_all(&source).expect("source directory");
        fs::write(
            source.join("X.java"),
            format!(
                "package probe; public class X {{ public static final int VALUE = {release}; }}"
            ),
        )
        .expect("source");
        run(Command::new(java_tool("javac"))
            .arg("--release")
            .arg(release.to_string())
            .arg("-d")
            .arg(&output)
            .arg(source.join("X.java")));
        let name = if release == 8 {
            "probe/X.class".to_owned()
        } else {
            format!("META-INF/versions/{release}/probe/X.class")
        };
        zip.start_file(name, options).expect("class entry");
        zip.write_all(&fs::read(output.join("probe/X.class")).expect("compiled class"))
            .expect("class bytes");
    }
    zip.finish().expect("finish jar");
    jar
}

#[test]
fn javac_agrees_with_multi_release_and_disabled_manifest_concurrently() {
    let temp = tempfile::tempdir().expect("temporary directory");
    for enabled in [true, false] {
        let jar_path = make_jar(temp.path(), enabled);
        let archive = Arc::new(JarArchive::open(&jar_path).expect("open jar"));
        assert_eq!(archive.manifest().multi_release, enabled);
        assert_eq!(
            archive.manifest().automatic_module_name.as_deref(),
            Some("sample.mod")
        );
        for release in [8, 17] {
            let target = ReleaseTarget::try_new(release).expect("release");
            let expected = if enabled && release == 17 { 17 } else { 8 };
            let selection = archive.select("probe/X", target);
            assert_eq!(
                selection.version,
                if expected == 8 { None } else { Some(expected) }
            );
            assert_eq!(selection.versions, [9, 17, 21]);
            let entry = selection.entry.expect("selected class");
            let extracted = temp
                .path()
                .join(format!("selected{enabled}{release}.class"));
            fs::write(&extracted, archive.read_entry(entry).expect("read class"))
                .expect("write class");
            let javap = run(Command::new(java_tool("javap"))
                .arg("-constants")
                .arg(&extracted));
            assert!(javap.contains(&format!("VALUE = {expected};")), "{javap}");
            let client = temp.path().join("Client.java");
            let out = temp.path().join(format!("client{enabled}{release}"));
            fs::create_dir_all(&out).expect("client output");
            fs::write(&client,"public class Client { public static void main(String[] args) { System.out.print(probe.X.VALUE); } }").expect("client source");
            run(Command::new(java_tool("javac"))
                .arg("--release")
                .arg(release.to_string())
                .arg("-cp")
                .arg(&jar_path)
                .arg("-d")
                .arg(&out)
                .arg(&client));
            assert_eq!(
                run(Command::new(java_tool("java"))
                    .arg("-cp")
                    .arg(&out)
                    .arg("Client")),
                expected.to_string()
            );
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    let archive = Arc::clone(&archive);
                    thread::spawn(move || {
                        (0..100)
                            .map(|_| {
                                archive
                                    .read_entry(entry)
                                    .expect("concurrent read")
                                    .into_owned()
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            let expected_bytes = archive.read_entry(entry).expect("reference class");
            for worker in workers {
                for bytes in worker.join().expect("worker") {
                    assert_eq!(bytes.as_slice(), expected_bytes.as_ref());
                }
            }
        }
        fs::write(&jar_path, b"changed").expect("replace original");
        assert!(
            archive
                .read_entry(
                    archive
                        .select("probe/X", ReleaseTarget::JAVA_8)
                        .entry
                        .expect("entry")
                )
                .is_ok(),
            "archive snapshot survives file mutation"
        );
    }
}
