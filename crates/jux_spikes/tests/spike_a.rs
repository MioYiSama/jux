//! Spike A contract test suite: Salsa `DeclShape` vs `DeclSourceMap`
//! separation, early cutoff, snapshot consistency, and anti-vacuous red tests.

use std::fmt::Write as _;
use std::sync::{Arc, Barrier};
use std::thread;

use jux_base::FileId;
use jux_spikes::spike_a::{
    DeclIdx, SourceFile, SpikeADb, WorkspaceFiles, broken_infer_body_coupled, file_source_map,
    goto_definition, infer_body, resolve_decl_location,
};
use salsa::Setter as _;

const INITIAL_FILE_A: &str = concat!(
    "class A {\n",
    "    public int first() {\n",
    "        return 1;\n",
    "    }\n",
    "\n",
    "    public String second(int x) {\n",
    "        return \"ok\";\n",
    "    }\n",
    "}\n",
);

const INITIAL_FILE_B: &str = concat!(
    "class B {\n",
    "    public void caller() {\n",
    "        A.second(42);\n",
    "    }\n",
    "}\n",
);

fn file_a_with_500_inserted_lines_in_first() -> String {
    let mut padding = String::new();
    for i in 0..500 {
        let _ = writeln!(padding, "        int pad{i} = {i};");
    }
    format!(
        "class A {{\n    public int first() {{\n{padding}        return 1;\n    }}\n\n    public String second(int x) {{\n        return \"ok\";\n    }}\n}}\n"
    )
}

#[test]
fn case1_early_cutoff_and_updated_location() {
    let mut db = SpikeADb::new();
    let file_a = SourceFile::new(&db, FileId::new(1), INITIAL_FILE_A.to_owned());
    let file_b = SourceFile::new(&db, FileId::new(2), INITIAL_FILE_B.to_owned());
    let ws = WorkspaceFiles::new(&db, file_a, file_b);

    // Warm up queries.
    let initial_loc = goto_definition(&db, ws).expect("initial goto resolves `second`");
    assert_eq!(initial_loc.file_id, FileId::new(1));
    assert_eq!(initial_loc.target_name, "second");
    assert_eq!(initial_loc.line_col.line, 5);
    assert_eq!(db.infer_body_runs(), 1);

    // Insert 500 lines inside `first()`'s body in File A.
    let edited_a = file_a_with_500_inserted_lines_in_first();
    file_a.set_text(&mut db).to(edited_a);

    // Contract 3 Case 1:
    // 1. File B `infer_body` MUST recompute 0 times (Salsa early cutoff via position-free `DeclShape`).
    // 2. Presentation-layer `goto_definition` MUST land on `second` at line + 500.
    let runs_before = db.infer_body_runs();
    let updated_loc = goto_definition(&db, ws).expect("updated goto resolves `second`");
    let runs_after = db.infer_body_runs();

    assert_eq!(
        runs_after - runs_before,
        0,
        "body-only edit in File A must not recompute File B's infer_body"
    );
    assert_eq!(updated_loc.target_name, "second");
    assert_eq!(
        updated_loc.line_col.line,
        initial_loc.line_col.line + 500,
        "goto_definition for method 2 must shift by +500 lines"
    );
}

#[test]
fn case2_snapshot_consistency_across_decl_index_shift() {
    let mut db = SpikeADb::new();
    let file_a = SourceFile::new(&db, FileId::new(1), INITIAL_FILE_A.to_owned());
    let file_b = SourceFile::new(&db, FileId::new(2), INITIAL_FILE_B.to_owned());
    let ws = WorkspaceFiles::new(&db, file_a, file_b);

    // Prime initial revision so `second` is DeclIdx(1) at line 5.
    let initial_infer = infer_body(&db, ws);
    let initial_call = initial_infer
        .resolved_call
        .as_ref()
        .expect("initial call resolves");
    assert_eq!(initial_call.target_decl, DeclIdx::from_raw(1));

    // Take an immutable snapshot for an in-flight worker request.
    let snapshot = db.clone();
    let worker_got_idx = Arc::new(Barrier::new(2));
    let worker_barrier = Arc::clone(&worker_got_idx);

    let worker = thread::spawn(move || {
        // Worker obtains DeclIdx(1) from the old snapshot.
        let snap_infer = infer_body(&snapshot, ws);
        let old_decl = snap_infer
            .resolved_call
            .as_ref()
            .expect("snapshot call resolves")
            .target_decl;
        assert_eq!(old_decl, DeclIdx::from_raw(1));

        // Signal main thread that worker now holds old_decl and will proceed to
        // map it while main thread inserts a new declaration at the head of File A.
        worker_barrier.wait();

        salsa::Cancelled::catch(|| resolve_decl_location(&snapshot, file_a, old_decl))
    });

    // Wait until worker holds old DeclIdx(1), then insert a new declaration at
    // the top of File A (shifting `second` from DeclIdx(1) -> DeclIdx(2)).
    worker_got_idx.wait();
    let shifted_file_a = concat!(
        "class A {\n",
        "    public void insertedAtHead() {}\n",
        "\n",
        "    public int first() {\n",
        "        return 1;\n",
        "    }\n",
        "\n",
        "    public String second(int x) {\n",
        "        return \"ok\";\n",
        "    }\n",
        "}\n",
    );
    file_a.set_text(&mut db).to(shifted_file_a.to_owned());

    let worker_outcome = worker
        .join()
        .expect("worker thread did not panic unexpectedly");
    match worker_outcome {
        // Cancelled by Salsa when writer mutated the DB: strictly safe!
        Err(_cancelled) => {}
        // Or completed against its own old snapshot's DeclSourceMap: MUST still resolve to `second`!
        Ok(Some(loc)) => {
            assert_eq!(
                loc.target_name, "second",
                "old snapshot must never apply old DeclIdx(1) to the new DeclSourceMap"
            );
            assert_eq!(loc.line_col.line, 5);
        }
        Ok(None) => panic!("old snapshot unexpectedly returned None for valid DeclIdx(1)"),
    }

    // On the new revision, `infer_body` recomputes to DeclIdx(2) and jumps cleanly to `second`.
    let new_infer = infer_body(&db, ws);
    let new_call = new_infer.resolved_call.as_ref().expect("new call resolves");
    assert_eq!(new_call.target_decl, DeclIdx::from_raw(2));

    let new_loc = goto_definition(&db, ws).expect("new goto resolves `second`");
    assert_eq!(new_loc.target_name, "second");
    assert_eq!(new_loc.line_col.line, 7);
}

#[test]
fn case3_public_signature_change_invalidates_downstream() {
    let mut db = SpikeADb::new();
    let file_a = SourceFile::new(&db, FileId::new(1), INITIAL_FILE_A.to_owned());
    let file_b = SourceFile::new(&db, FileId::new(2), INITIAL_FILE_B.to_owned());
    let ws = WorkspaceFiles::new(&db, file_a, file_b);

    let initial = infer_body(&db, ws)
        .resolved_call
        .as_ref()
        .expect("initial call");
    assert_eq!(initial.return_type, "String");
    let runs_before = db.infer_body_runs();

    // Change method 2's public return type from `String` to `long`.
    let edited_sig =
        INITIAL_FILE_A.replace("public String second(int x)", "public long second(int x)");
    file_a.set_text(&mut db).to(edited_sig);

    let updated = infer_body(&db, ws)
        .resolved_call
        .as_ref()
        .expect("updated call");
    let runs_after = db.infer_body_runs();

    assert!(
        runs_after - runs_before >= 1,
        "changing public signature of method 2 MUST invalidate and recompute File B's infer_body"
    );
    assert_eq!(updated.return_type, "long");
}

#[test]
fn self_check_red_when_span_leaks_into_decl_shape_or_old_idx_hits_new_map() {
    let mut db = SpikeADb::new();
    let file_a = SourceFile::new(&db, FileId::new(1), INITIAL_FILE_A.to_owned());
    let file_b = SourceFile::new(&db, FileId::new(2), INITIAL_FILE_B.to_owned());
    let ws = WorkspaceFiles::new(&db, file_a, file_b);

    // 1. Anti-vacuous red check for early cutoff:
    // Prime BOTH the separated query and the deliberately broken span-coupled query.
    let _ = infer_body(&db, ws);
    let _ = broken_infer_body_coupled(&db, ws);
    let clean_runs_before = db.infer_body_runs();
    let broken_runs_before = db.broken_infer_body_runs();

    file_a
        .set_text(&mut db)
        .to(file_a_with_500_inserted_lines_in_first());

    let _ = infer_body(&db, ws);
    let _ = broken_infer_body_coupled(&db, ws);

    assert_eq!(
        db.infer_body_runs() - clean_runs_before,
        0,
        "separated DeclShape maintains 0 recomputations"
    );
    assert!(
        db.broken_infer_body_runs() - broken_runs_before >= 1,
        "SELF-CHECK RED: leaking Utf8Range into DeclShape MUST break early cutoff and force recomputation"
    );

    // 2. Anti-vacuous red check for snapshot drift:
    // Demonstrate that applying old DeclIdx(1) (`second`) to the new DeclSourceMap after
    // inserting a method at the head genuinely lands on the WRONG method (`first`).
    let old_idx = DeclIdx::from_raw(1);
    let shifted_file_a = concat!(
        "class A {\n",
        "    public void insertedAtHead() {}\n",
        "    public int first() { return 1; }\n",
        "    public String second(int x) { return \"ok\"; }\n",
        "}\n",
    );
    file_a.set_text(&mut db).to(shifted_file_a.to_owned());

    let new_map = file_source_map(&db, file_a);
    let drifted_span = new_map
        .name_span(old_idx)
        .expect("index 1 exists in new map");
    let drifted_name = drifted_span.slice(shifted_file_a).expect("valid slice");
    assert_ne!(
        drifted_name, "second",
        "SELF-CHECK RED: applying stale DeclIdx(1) to the new DeclSourceMap MUST mis-target `{drifted_name}` instead of `second`"
    );
    assert_eq!(drifted_name, "first");
}
