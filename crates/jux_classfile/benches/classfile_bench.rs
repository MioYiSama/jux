//! Binary view microbenchmarks. Set `JAVA_HOME` to a JDK 21 or 25 installation.

use std::{env, fs::File, io::Write as _, path::PathBuf};

use divan::{AllocProfiler, Bencher, black_box};
use jux_base::{ReleaseTarget, SpecChannel};
use jux_classfile::{
    abi::compute_class_public_abi, classfile::decode_class, ct_sym::CtSymArchive,
    jimage::JimageArchive, zip_index::JarArchive,
};
use zip::{ZipWriter, write::SimpleFileOptions};

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

fn main() {
    divan::main();
}

fn java_lib() -> PathBuf {
    PathBuf::from(env::var_os("JAVA_HOME").expect("set JAVA_HOME to JDK 21 or 25")).join("lib")
}

#[divan::bench]
fn jimage_directory_index(bencher: Bencher<'_, '_>) {
    let path = java_lib().join("modules");
    bencher.bench_local(|| JimageArchive::open(black_box(&path)).expect("index runtime image"));
}

#[divan::bench(args = ["jimage", "ct_sym", "mr_jar"])]
fn single_class_on_demand_decode(bencher: Bencher<'_, '_>, backend: &str) {
    let lib = java_lib();
    let class = "java/util/List";
    match backend {
        "jimage" => {
            let image = JimageArchive::open(&lib.join("modules")).expect("runtime image");
            bencher.bench_local(|| {
                let bytes = image
                    .read_class("java.base", black_box(class))
                    .expect("read from image")
                    .expect("List in image");
                black_box(decode_class(&bytes, &SpecChannel::Stable).expect("decode class"));
            });
        }
        "ct_sym" => {
            let archive = CtSymArchive::open(&lib.join("ct.sym")).expect("signature archive");
            bencher.bench_local(|| {
                let signatures = archive
                    .lookup(8, black_box(class))
                    .expect("read from signature archive");
                black_box(
                    decode_class(&signatures[0].1, &SpecChannel::Stable).expect("decode signature"),
                );
            });
        }
        _ => {
            let image = JimageArchive::open(&lib.join("modules")).expect("runtime image");
            let bytes = image
                .read_class("java.base", class)
                .expect("read from image")
                .expect("List in image");
            let dir = tempfile::tempdir().expect("temporary bench fixture");
            let path = dir.path().join("sample.jar");
            let mut zip = ZipWriter::new(File::create(&path).expect("create MR-JAR"));
            zip.start_file("META-INF/MANIFEST.MF", SimpleFileOptions::default())
                .expect("manifest entry");
            zip.write_all(b"Manifest-Version: 1.0\r\nMulti-Release: true\r\n\r\n")
                .expect("manifest contents");
            zip.start_file(
                format!("META-INF/versions/17/{class}.class"),
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .expect("class entry");
            zip.write_all(&bytes).expect("class contents");
            zip.finish().expect("write directory");
            let jar = JarArchive::open(&path).expect("open MR-JAR");
            bencher.bench_local(|| {
                let entry = jar
                    .select(black_box(class), ReleaseTarget::JAVA_17)
                    .entry
                    .expect("selected version");
                let bytes = jar.read_entry(entry).expect("read class from JAR");
                black_box(decode_class(&bytes, &SpecChannel::Stable).expect("decode class"));
            });
        }
    }
}

#[divan::bench]
fn full_signature_decode(bencher: Bencher<'_, '_>) {
    let image = JimageArchive::open(&java_lib().join("modules")).expect("runtime image");
    let samples: Vec<_> = [
        "java/util/List",
        "java/util/HashMap",
        "java/lang/Record",
        "java/lang/Class",
        "java/util/stream/Stream",
    ]
    .iter()
    .map(|name| {
        image
            .read_class("java.base", name)
            .expect("read from image")
            .expect("standard library class")
    })
    .collect();
    bencher.bench_local(|| {
        for bytes in black_box(&samples) {
            black_box(compute_class_public_abi(bytes, &SpecChannel::Stable).expect("compute ABI"));
        }
    });
}
