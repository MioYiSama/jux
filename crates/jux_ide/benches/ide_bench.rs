//! Cold IDE request latency benchmarks over a synthetic 501-file workspace.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use divan::{AllocProfiler, Bencher, black_box};
use jux_base::{FileId, Utf8Offset};
use jux_ide::completion::complete as complete_at;
use jux_ide::goto::goto_definition as goto_target;
use jux_ide::hover::hover as hover_at;
use jux_ide::references::references as find_references;
use jux_ide::{Context, Index};
use jux_sema::{AnalysisHost, AnalysisSnapshot, CompilationView};

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

const WORKSPACE_FILES: usize = 500;

fn main() {
    divan::main();
}

struct WarmWorkspace {
    snapshot: AnalysisSnapshot,
    index: Index,
    archives: HashMap<PathBuf, PathBuf>,
    cache: PathBuf,
    target: FileId,
    reference_file: FileId,
    completion_offset: Utf8Offset,
    hover_offset: Utf8Offset,
    goto_offset: Utf8Offset,
    reference_offset: Utf8Offset,
}

fn offset_of(text: &str, needle: &str, delta: usize) -> Utf8Offset {
    let start = text.find(needle).expect("fixture contains needle");
    Utf8Offset::new(u32::try_from(start + delta).expect("fixture offset fits in u32"))
}

fn warm_workspace() -> WarmWorkspace {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let mut reference_source = String::new();
    let mut reference_file = FileId::new(0);
    for index in 0..WORKSPACE_FILES {
        let source = format!(
            "package com.acme.gen;\npublic class Type{index:04} {{\n    public String value{index}(String input) {{ return input; }}\n}}\n"
        );
        let file = host.add_file(
            module,
            PathBuf::from(format!("/benchworkspace/com/acme/gen/Type{index:04}.java")),
            Arc::from(source.clone()),
        );
        if index == 250 {
            reference_file = file;
            reference_source = source;
        }
    }
    let target_source = "package com.acme.gen;\nclass App {\n    private Type0250 field;\n    String run() { return field.value250(\"x\"); }\n}\n";
    let target = host.add_file(
        module,
        PathBuf::from("/benchworkspace/com/acme/gen/App.java"),
        Arc::from(target_source),
    );
    let snapshot = host.snapshot();
    let index = {
        let session = snapshot.session();
        Index::build(&session)
    };
    WarmWorkspace {
        snapshot,
        index,
        archives: HashMap::new(),
        cache: PathBuf::from("/benchworkspace/.jux-cache"),
        target,
        reference_file,
        completion_offset: offset_of(target_source, "Type0250 ", 8),
        hover_offset: offset_of(target_source, "value250", 2),
        goto_offset: offset_of(target_source, "value250", 2),
        reference_offset: offset_of(&reference_source, "Type0250", 2),
    }
}

#[divan::bench]
fn completion_request(bencher: Bencher<'_, '_>) {
    let warm = warm_workspace();
    bencher.bench_local(|| {
        let session = warm.snapshot.session();
        let ctx = Context {
            session: &session,
            file: warm.target,
            index: Some(&warm.index),
            archives: &warm.archives,
            cache: &warm.cache,
        };
        black_box(complete_at(&ctx, warm.completion_offset));
    });
}

#[divan::bench]
fn hover_request(bencher: Bencher<'_, '_>) {
    let warm = warm_workspace();
    bencher.bench_local(|| {
        let session = warm.snapshot.session();
        let ctx = Context {
            session: &session,
            file: warm.target,
            index: Some(&warm.index),
            archives: &warm.archives,
            cache: &warm.cache,
        };
        black_box(hover_at(&ctx, warm.hover_offset));
    });
}

#[divan::bench]
fn goto_definition_request(bencher: Bencher<'_, '_>) {
    let warm = warm_workspace();
    bencher.bench_local(|| {
        let session = warm.snapshot.session();
        let ctx = Context {
            session: &session,
            file: warm.target,
            index: Some(&warm.index),
            archives: &warm.archives,
            cache: &warm.cache,
        };
        black_box(goto_target(&ctx, warm.goto_offset));
    });
}

#[divan::bench]
fn references_request(bencher: Bencher<'_, '_>) {
    let warm = warm_workspace();
    bencher.bench_local(|| {
        let session = warm.snapshot.session();
        let ctx = Context {
            session: &session,
            file: warm.reference_file,
            index: Some(&warm.index),
            archives: &warm.archives,
            cache: &warm.cache,
        };
        black_box(find_references(&ctx, warm.reference_offset, true));
    });
}
