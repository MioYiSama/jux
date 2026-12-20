//! Declaration extraction, stub pack serialization, and index lookup benchmarks.

use divan::{AllocProfiler, Bencher, black_box};
use jux_base::{Digest, FileId, SpecChannel};
use jux_stub::{FileDeclShape, StubIndex, StubStore, extract};
use jux_syntax::{Parse, ParseMode, parse};
use std::fmt::Write as _;

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

const FILES: usize = 40;
const CLASSES_PER_FILE: usize = 25;

fn main() {
    divan::main();
}

fn sources() -> Vec<String> {
    let mut sources = Vec::with_capacity(FILES);
    for file in 0..FILES {
        let mut src = format!("package com.acme.b{file};\n");
        for offset in 0..CLASSES_PER_FILE {
            let class = file * CLASSES_PER_FILE + offset;
            let _ = write!(
                src,
                r#"
@Deprecated
public class Type{class:04} extends Base{offset} implements Runnable {{
    private final String name = "type-{class}";
    public String value{class:04}(int count) {{ return name + count; }}
    @Override public void run() {{}}
}}
"#
            );
        }
        sources.push(src);
    }
    sources
}

struct Fixture {
    parses: Vec<Parse>,
    sources: Vec<String>,
    shapes: Vec<(Digest, FileDeclShape)>,
    index: StubIndex,
}

fn fixture() -> Fixture {
    let sources = sources();
    let mut parses = Vec::with_capacity(FILES);
    let mut shapes = Vec::with_capacity(FILES);
    let mut index = StubIndex::new();
    for (file, source) in sources.iter().enumerate() {
        let tree = parse(source, ParseMode::Full);
        let (shape, _, _) = extract(&tree.syntax(), source);
        let file_id = FileId::new(u32::try_from(file).expect("fixture file count fits in u32"));
        index.insert_file(file_id, &shape);
        shapes.push((Digest::hash(source.as_bytes()), shape));
        parses.push(tree);
    }
    Fixture {
        parses,
        sources,
        shapes,
        index,
    }
}

#[divan::bench]
fn decl_shape_extraction(bencher: Bencher<'_, '_>) {
    let fixture = fixture();
    bencher.bench_local(|| {
        for (tree, source) in fixture.parses.iter().zip(&fixture.sources) {
            let (shape, _, _) = extract(black_box(&tree.syntax()), black_box(source.as_str()));
            black_box(shape);
        }
    });
}

#[divan::bench]
fn index_short_name_lookup(bencher: Bencher<'_, '_>) {
    let fixture = fixture();
    bencher.bench_local(|| {
        black_box(
            fixture
                .index
                .short_names
                .contains_key(black_box("Type0500")),
        );
    });
}

#[divan::bench]
fn index_fqn_lookup(bencher: Bencher<'_, '_>) {
    let fixture = fixture();
    bencher.bench_local(|| {
        black_box(
            fixture
                .index
                .fqns
                .contains_key(black_box("com.acme.b20.Type0500")),
        );
    });
}

#[divan::bench]
fn index_supertype_lookup(bencher: Bencher<'_, '_>) {
    let fixture = fixture();
    bencher.bench_local(|| {
        black_box(fixture.index.supertypes.contains_key(black_box("Base5")));
    });
}

#[divan::bench]
fn pack_serialization(bencher: Bencher<'_, '_>) {
    let fixture = fixture();
    bencher.bench_local(|| {
        let mut bytes = 0;
        for (_, shape) in &fixture.shapes {
            let encoded = rkyv::to_bytes::<rkyv::rancor::Error>(black_box(shape))
                .expect("stub shape serializes");
            bytes += encoded.len();
        }
        black_box(bytes);
    });
}

#[divan::bench]
fn pack_validation_load(bencher: Bencher<'_, '_>) {
    let directory = tempfile::tempdir().expect("create stub bench directory");
    let store = StubStore::new(directory.path().join("stubs"));
    let fixture = fixture();
    let entries: Vec<(Digest, &FileDeclShape)> = fixture
        .shapes
        .iter()
        .map(|(digest, shape)| (*digest, shape))
        .collect();
    let key = store
        .save_pack(&SpecChannel::Stable, &entries)
        .expect("publish stub pack");
    bencher.bench_local(|| {
        black_box(
            store
                .load_pack(black_box(key), &SpecChannel::Stable)
                .is_some(),
        );
    });
}

#[divan::bench]
fn pack_lookup(bencher: Bencher<'_, '_>) {
    let directory = tempfile::tempdir().expect("create stub bench directory");
    let store = StubStore::new(directory.path().join("stubs"));
    let fixture = fixture();
    let entries: Vec<(Digest, &FileDeclShape)> = fixture
        .shapes
        .iter()
        .map(|(digest, shape)| (*digest, shape))
        .collect();
    let key = store
        .save_pack(&SpecChannel::Stable, &entries)
        .expect("publish stub pack");
    let pack = store
        .load_pack(key, &SpecChannel::Stable)
        .expect("valid stub pack");
    let target = entries[0].0;
    bencher.bench_local(|| {
        black_box(pack.get(black_box(target)));
    });
}
