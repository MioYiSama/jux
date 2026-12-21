//! Unix new-file permissions for CLI and lockfile safe-write paths.
#![cfg(unix)]

use std::{env, fs, io, os::unix::fs::PermissionsExt, path::Path, process::Command};

use jux_manifest::Lockfile;

const JUX: &str = env!("CARGO_BIN_EXE_jux");

fn sh_with_umask(umask: &str, root: &Path, home: &Path) -> Command {
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(format!(
            "umask {umask}; exec \"$0\" metadata --output model.json"
        ))
        .arg(JUX)
        .current_dir(root)
        .env("JUX_HOME", home)
        .env_remove("JUX_CACHE")
        .env_remove("JUX_CACHE_DIR")
        .env_remove("JUX_JDK");
    command
}

fn mode(path: &Path) -> io::Result<u32> {
    Ok(fs::metadata(path)?.permissions().mode() & 0o777)
}

#[test]
fn cli_created_file_uses_umask_and_preserves_existing_mode() -> io::Result<()> {
    let work = tempfile::tempdir()?;
    let root = work.path();
    let home = root.join("jux-home");
    fs::create_dir(&home)?;
    fs::write(root.join("jux.toml"), "[package]\nname = 'app'\n")?;

    let result = sh_with_umask("022", root, &home).output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(mode(&root.join("model.json"))?, 0o644);

    fs::remove_file(root.join("model.json"))?;
    let result = sh_with_umask("027", root, &home).output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(mode(&root.join("model.json"))?, 0o640);

    fs::set_permissions(root.join("model.json"), fs::Permissions::from_mode(0o600))?;
    let result = sh_with_umask("022", root, &home).output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(mode(&root.join("model.json"))?, 0o600);
    Ok(())
}

#[test]
fn lockfile_save_uses_umask_for_new_files_and_preserves_existing_mode() -> io::Result<()> {
    let work = tempfile::tempdir()?;
    let path = work.path().join("jux.lock");
    let lock = Lockfile::default();

    let probe = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o666))
        .tempfile_in(work.path())?;
    let expected = probe.as_file().metadata()?.permissions().mode() & 0o777;
    drop(probe);

    lock.save(&path)
        .expect("save new lockfile with umask-derived mode");
    assert_eq!(mode(&path)?, expected);

    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    lock.save(&path).expect("replace lockfile with custom mode");
    assert_eq!(mode(&path)?, 0o600);
    Ok(())
}
