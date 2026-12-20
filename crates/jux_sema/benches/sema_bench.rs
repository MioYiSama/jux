//! Incremental semantic check latency and allocation benchmarks.

use std::sync::Arc;

use divan::{AllocProfiler, Bencher, black_box};
use jux_base::FileId;
use jux_sema::{AnalysisHost, CompilationView};

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

const A: &str = concat!(
    "class A { int first() { return 1; } ",
    "public static long second(String x) { return 0L; } ",
    "public static int second(int x) { return x; } }",
);
const B: &str = "class B { int caller() { return A.second(42); } }";

type Fixture = (AnalysisHost, FileId);

fn main() {
    divan::main();
}

fn warm_workspace() -> (AnalysisHost, FileId, FileId) {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let a = host.add_file(module, "A.java".into(), Arc::from(A));
    let b = host.add_file(module, "B.java".into(), Arc::from(B));
    {
        let snapshot = host.snapshot();
        let session = snapshot.session();
        black_box(session.check_file(a));
        black_box(session.check_file(b));
    }
    (host, a, b)
}

fn setup_initial() -> Fixture {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let _a = host.add_file(module, "A.java".into(), Arc::from(A));
    let b = host.add_file(module, "B.java".into(), Arc::from(B));
    (host, b)
}

fn setup_body_edit() -> Fixture {
    let (mut host, a, b) = warm_workspace();
    host.update_file(a, Arc::from(A.replace("return 1;", "return 2;")));
    (host, b)
}

fn setup_signature_edit() -> Fixture {
    let (mut host, a, b) = warm_workspace();
    host.update_file(a, Arc::from(A.replace("int second", "long second")));
    (host, b)
}

fn check_caller(host: &AnalysisHost, b: FileId) {
    let snapshot = host.snapshot();
    let session = snapshot.session();
    black_box(session.check_file(b));
}

#[divan::bench]
fn check_caller_initial(bencher: Bencher<'_, '_>) {
    bencher
        .with_inputs(setup_initial)
        .bench_local_values(|(host, b)| check_caller(&host, b));
}

#[divan::bench]
fn check_caller_after_body_edit(bencher: Bencher<'_, '_>) {
    bencher
        .with_inputs(setup_body_edit)
        .bench_local_values(|(host, b)| check_caller(&host, b));
}

#[divan::bench]
fn check_caller_after_signature_edit(bencher: Bencher<'_, '_>) {
    bencher
        .with_inputs(setup_signature_edit)
        .bench_local_values(|(host, b)| check_caller(&host, b));
}
