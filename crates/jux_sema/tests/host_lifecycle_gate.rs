//! Host removal detaches VFS state and unknown identities never panic.

use std::{fs, sync::Arc};

use jux_base::FileId;
use jux_sema::{AnalysisHost, CompilationView};

#[test]
fn remove_file_detaches_vfs_overlay_without_panic() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("Editor.java");
    fs::write(&path, "class Disk {}").expect("disk source");
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let file = host.add_file(module, path.clone(), Arc::from("class Overlay {}"));
    assert_eq!(
        host.snapshot().session().text(file),
        "class Overlay {}",
        "overlay must be visible before removal"
    );
    host.remove_file(file);
    {
        let snapshot = host.snapshot();
        assert!(
            !snapshot.session().files().any(|id| id == file),
            "removed file must disappear from snapshots"
        );
    }
    host.set_disk_or_overlay(file)
        .expect("removed id is a safe no-op");
    {
        let snapshot = host.snapshot();
        assert!(
            !snapshot.session().files().any(|id| id == file),
            "closing a removed id must not restore stale state"
        );
    }
    let restored = host.add_file(module, path, Arc::from("class Fresh {}"));
    assert_eq!(
        host.snapshot().session().text(restored),
        "class Fresh {}",
        "re-registering the same path must not resurrect stale bytes"
    );
}

#[test]
fn set_disk_or_overlay_unknown_id_is_safe() {
    let mut host = AnalysisHost::default();
    let unknown = FileId::new(42);
    host.remove_file(unknown);
    host.remove_file(unknown);
    host.set_disk_or_overlay(unknown)
        .expect("unknown id is a safe no-op");
    assert!(!host.snapshot().session().files().any(|id| id == unknown));
}

#[test]
fn snapshot_observes_only_its_revision_across_add_and_update() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let a = host.add_file(module, "A.java".into(), Arc::from("class A {}"));
    {
        let old = host.snapshot();
        assert_eq!(old.session().files().collect::<Vec<_>>(), [a]);
        assert_eq!(old.session().text(a), "class A {}");
    }

    let b = host.add_file(module, "B.java".into(), Arc::from("class B {}"));
    host.update_file(a, Arc::from("class A { int x; }"));

    let fresh = host.snapshot();
    let mut fresh_files: Vec<_> = fresh.session().files().collect();
    fresh_files.sort();
    assert_eq!(fresh_files, [a, b]);
    assert_eq!(fresh.session().text(a), "class A { int x; }");
    assert_eq!(fresh.session().text(b), "class B {}");
}

#[test]
fn snapshot_observed_before_removal_retains_the_removed_file() {
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView::default());
    let a = host.add_file(module, "A.java".into(), Arc::from("class A {}"));
    let b = host.add_file(module, "B.java".into(), Arc::from("class B {}"));
    {
        let old = host.snapshot();
        let mut old_files: Vec<_> = old.session().files().collect();
        old_files.sort();
        assert_eq!(old_files, [a, b]);
        assert_eq!(old.session().text(b), "class B {}");
    }

    host.remove_file(b);

    assert_eq!(host.snapshot().session().files().collect::<Vec<_>>(), [a]);
}
