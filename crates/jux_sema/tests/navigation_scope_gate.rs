//! Navigation resolves same-package binary classes without imports.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use jux_base::Utf8Offset;
use jux_sema::{AnalysisHost, CompilationView, NavigationTarget};

fn compile(dir: &Path, files: &[(&str, &str)]) {
    let mut paths = Vec::new();
    for (relative, source) in files {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create fixture package");
        }
        std::fs::write(&path, source).expect("write binary fixture");
        paths.push(path);
    }
    let home = std::env::var_os("JAVA_HOME").map(PathBuf::from);
    let javac = home
        .as_ref()
        .map_or_else(|| PathBuf::from("javac"), |p| p.join("bin/javac"));
    let output = Command::new(javac)
        .args(["-proc:none", "-d"])
        .arg(dir)
        .args(&paths)
        .output()
        .expect("run javac");
    assert!(
        output.status.success(),
        "javac: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn same_package_binary_type_resolves_without_import() {
    let dir = tempfile::tempdir().expect("create classpath directory");
    compile(
        dir.path(),
        &[
            ("p/Helper.java", "package p; public class Helper {}"),
            ("q/Other.java", "package q; public class Other {}"),
        ],
    );
    let mut host = AnalysisHost::default();
    let module = host.add_module(CompilationView {
        classpath: vec![dir.path().to_owned()],
        complete: true,
        ..CompilationView::default()
    });
    let text = "package p; class Use { Helper h; Other o; }";
    let file = host.add_file(module, "p/Use.java".into(), Arc::from(text));
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let helper = Utf8Offset::try_from_usize(text.find("Helper h").expect("same-package type") + 1)
        .expect("offset");
    let resolution = session
        .symbol_at(file, helper)
        .expect("same-package binary class resolves");
    assert_eq!(
        resolution.target,
        NavigationTarget::Binary {
            class_name: "p.Helper".into(),
            signature: None,
        }
    );
    let other = Utf8Offset::try_from_usize(text.find("Other o").expect("foreign-package type") + 1)
        .expect("offset");
    assert!(session.symbol_at(file, other).is_none());
}
