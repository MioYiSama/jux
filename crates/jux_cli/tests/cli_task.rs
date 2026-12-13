//! Exercise task glob traversal and caching within an isolated project.

use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

#[test]
fn task_globs_stay_local() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project)?;
    fs::write(root.join("sibling.java"), "sibling")?;
    fs::write(project.join("Main.java"), "input")?;
    fs::write(
        project.join("jux.toml"),
        "[package]\nname='fixture'\n[tasks.generate]\nrun='echo ran >> runs.txt'\ninputs=['*.java']\noutputs=['runs.txt']\n",
    )?;
    run_task(root, &project, &[])?;
    assert_eq!(count_runs(&project)?, 1);
    Ok(())
}

fn invoke(root: &Path, project: &Path, extra: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_jux"))
        .args(["task", "generate"])
        .args(extra)
        .current_dir(project)
        .env("JUX_HOME", root.join("tool-home"))
        .env("HOME", root)
        .env("USERPROFILE", root)
        .output()
}

fn run_task(root: &Path, project: &Path, extra: &[&str]) -> io::Result<()> {
    let output = invoke(root, project, extra)?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn count_runs(project: &Path) -> io::Result<usize> {
    Ok(fs::read_to_string(project.join("runs.txt"))?
        .lines()
        .count())
}

#[test]
fn task_cache_boundaries() -> io::Result<()> {
    for (pattern, input, output) in [
        ("?.java", "A.java", "runs.txt"),
        ("**/*.java", "Root.java", "runs.txt"),
        ("**/*.java", "src/Nested.java", "runs.txt"),
        ("src/pre*.java", "src/prefix.java", "runs.txt"),
        ("src/**/*.java", "src/Nested.java", "runs.txt"),
        ("src/**/*.java", "src/deep/Nested.java", "runs.txt"),
        ("src/Exact.java", "src/Exact.java", "runs.txt"),
        ("src", "src/Exact.java", "runs.txt"),
        ("?.java", "A.java", "*.txt"),
    ] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let project = root.join("project");
        fs::create_dir(&project)?;
        let input_path = project.join(input);
        fs::create_dir_all(input_path.parent().expect("input has a parent"))?;
        fs::write(&input_path, "initial")?;
        let sibling = root.join("sibling.java");
        fs::write(&sibling, "initial")?;
        fs::write(
            project.join("jux.toml"),
            format!(
                "[package]\nname='fixture'\n[tasks.generate]\nrun='echo ran >> runs.txt'\ninputs=['{pattern}']\noutputs=['{output}']\n"
            ),
        )?;
        run_task(root, &project, &[])?;
        run_task(root, &project, &[])?;
        assert_eq!(count_runs(&project)?, 1, "cached: {pattern}");
        fs::write(&sibling, "changed")?;
        run_task(root, &project, &[])?;
        assert_eq!(count_runs(&project)?, 1, "sibling: {pattern}");
        fs::write(&input_path, "changed")?;
        run_task(root, &project, &[])?;
        assert_eq!(count_runs(&project)?, 2, "input: {pattern}");
        fs::remove_file(project.join("runs.txt"))?;
        run_task(root, &project, &[])?;
        assert_eq!(count_runs(&project)?, 1, "missing output: {pattern}");
        run_task(root, &project, &["--no-cache"])?;
        assert_eq!(count_runs(&project)?, 2, "no cache: {pattern}");
    }
    Ok(())
}

#[test]
fn missing_output_never_caches() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project)?;
    fs::write(project.join("Input.java"), "input")?;
    fs::write(
        project.join("jux.toml"),
        "[package]\nname='fixture'\n[tasks.generate]\nrun='echo ran >> runs.txt'\ninputs=['Input.java']\noutputs=['missing.txt']\n",
    )?;
    run_task(root, &project, &[])?;
    run_task(root, &project, &[])?;
    assert_eq!(count_runs(&project)?, 2);
    Ok(())
}

#[test]
fn escaping_patterns_fail_before_execution() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project)?;
    let absolute = root
        .join("outside.java")
        .to_string_lossy()
        .replace('\\', "/");
    for pattern in [absolute.as_str(), "../outside.java"] {
        for field in ["inputs", "outputs"] {
            let (inputs, outputs) = if field == "inputs" {
                (pattern, "runs.txt")
            } else {
                ("Input.java", pattern)
            };
            fs::write(
                project.join("jux.toml"),
                format!(
                    "[package]\nname='fixture'\n[tasks.generate]\nrun='echo ran >> runs.txt'\ninputs=['{inputs}']\noutputs=['{outputs}']\n"
                ),
            )?;
            let output = invoke(root, &project, &[])?;
            assert!(!output.status.success(), "accepted {field}={pattern}");
            assert!(
                !project.join("runs.txt").exists(),
                "executed for {field}={pattern}"
            );
        }
    }
    Ok(())
}
