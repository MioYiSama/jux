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
