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
        ("src/", "src/Exact.java", "runs.txt"),
        ("./src", "src/Exact.java", "runs.txt"),
        ("./src/", "src/Nested.java", "runs.txt"),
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
fn cached_task_reports_once_without_executing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project)?;
    let input = project.join("Input.java");
    fs::write(&input, "input")?;
    fs::write(
        project.join("jux.toml"),
        "[package]\nname='fixture'\n[tasks.generate]\nrun='echo ran >> runs.txt'\ninputs=['Input.java']\noutputs=['runs.txt']\n",
    )?;

    let first = invoke(root, &project, &[])?;
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&first.stderr), "");
    assert_eq!(String::from_utf8_lossy(&first.stdout), "");
    assert_eq!(count_runs(&project)?, 1);

    let cached = invoke(root, &project, &[])?;
    assert!(
        cached.status.success(),
        "{}",
        String::from_utf8_lossy(&cached.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&cached.stderr),
        "generate: up-to-date (cached)\n"
    );
    assert_eq!(count_runs(&project)?, 1, "cached task must not execute");

    fs::write(&input, "changed")?;
    let changed = invoke(root, &project, &[])?;
    assert!(
        changed.status.success(),
        "{}",
        String::from_utf8_lossy(&changed.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&changed.stderr), "");
    assert_eq!(count_runs(&project)?, 2);

    fs::remove_file(project.join("runs.txt"))?;
    let missing = invoke(root, &project, &[])?;
    assert!(
        missing.status.success(),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&missing.stderr), "");
    assert_eq!(count_runs(&project)?, 1);

    let no_cache = invoke(root, &project, &["--no-cache"])?;
    assert!(
        no_cache.status.success(),
        "{}",
        String::from_utf8_lossy(&no_cache.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&no_cache.stderr), "");
    assert_eq!(count_runs(&project)?, 2);
    Ok(())
}

#[test]
fn cached_dependencies_report_once_in_execution_order() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project)?;
    fs::write(project.join("Input.java"), "input")?;
    fs::write(
        project.join("jux.toml"),
        r"[package]
name = 'fixture'

[tasks.prep]
run = 'echo prep >> runs.txt && echo prep > prep.txt'
inputs = ['Input.java']
outputs = ['prep.txt']

[tasks.first]
depends = ['prep']
run = 'echo first >> runs.txt && echo first > first.txt'
inputs = ['Input.java']
outputs = ['first.txt']

[tasks.second]
depends = ['prep']
run = 'echo second >> runs.txt && echo second > second.txt'
inputs = ['Input.java']
outputs = ['second.txt']

[tasks.generate]
depends = ['first', 'second']
run = 'echo generate >> runs.txt && echo generate > generate.txt'
inputs = ['Input.java']
outputs = ['generate.txt']
",
    )?;

    let first = invoke(root, &project, &[])?;
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&first.stderr), "");
    assert_eq!(count_runs(&project)?, 4);

    let cached = invoke(root, &project, &[])?;
    assert!(
        cached.status.success(),
        "{}",
        String::from_utf8_lossy(&cached.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&cached.stderr),
        "prep: up-to-date (cached)\nfirst: up-to-date (cached)\nsecond: up-to-date (cached)\ngenerate: up-to-date (cached)\n"
    );
    assert_eq!(count_runs(&project)?, 4, "cached dependencies must not run");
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
    for pattern in [absolute.as_str(), "../outside.java", ".//tmp"] {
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

#[test]
fn invalid_empty_and_dot_task_patterns_fail() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project)?;
    fs::write(project.join("Input.java"), "input")?;
    for pattern in ["", ".", "./"] {
        fs::write(
            project.join("jux.toml"),
            format!(
                "[package]\nname='fixture'\n[tasks.generate]\nrun='echo ran >> runs.txt'\ninputs=['{pattern}']\noutputs=['runs.txt']\n"
            ),
        )?;
        let output = invoke(root, &project, &[])?;
        assert!(!output.status.success(), "accepted inputs={pattern:?}");
        assert!(
            !project.join("runs.txt").exists(),
            "executed for inputs={pattern:?}"
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn task_globs_skip_symlinks_without_reading_outside() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    for pattern in [
        "src/*.java",
        "src",
        "src/*/X.java",
        "src/link_dir/leak.java",
        "src/link_dir/sub",
        "src/link_dir/sub/*.java",
        "src/link_dir/**",
    ] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let project = root.join("project");
        let outside = root.join("outside");
        fs::create_dir_all(project.join("src"))?;
        fs::create_dir_all(outside.join("sub"))?;
        fs::create_dir_all(project.join("src/nested"))?;
        fs::write(project.join("src/Main.java"), "main")?;
        fs::write(project.join("src/nested/X.java"), "x")?;
        fs::write(outside.join("leak.java"), "leak")?;
        fs::write(outside.join("sub/Secret.java"), "secret")?;
        symlink(&outside, project.join("src/link_dir"))?;
        symlink(outside.join("leak.java"), project.join("src/leak.java"))?;
        symlink(
            outside.join("leak.java"),
            project.join("src/nested/leak.java"),
        )?;
        fs::write(
            project.join("jux.toml"),
            format!(
                "[package]\nname='fixture'\n[tasks.generate]\nrun='echo ran >> runs.txt'\ninputs=['{pattern}']\noutputs=['runs.txt']\n"
            ),
        )?;
        run_task(root, &project, &[])?;
        run_task(root, &project, &[])?;
        assert_eq!(count_runs(&project)?, 1, "cached: {pattern}");
        fs::write(outside.join("leak.java"), "changed")?;
        run_task(root, &project, &[])?;
        assert_eq!(
            count_runs(&project)?,
            1,
            "outside change ignored: {pattern}"
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn task_rejects_symlinked_state_directory() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    let outside = root.join("outside");
    fs::create_dir(&project)?;
    fs::create_dir(&outside)?;
    fs::write(project.join("Main.java"), "input")?;
    fs::write(
        project.join("jux.toml"),
        "[package]\nname='fixture'\n[tasks.generate]\nrun='echo ran >> runs.txt'\ninputs=['Main.java']\noutputs=['runs.txt']\n",
    )?;
    fs::create_dir_all(project.join("target/jux"))?;
    symlink(&outside, project.join("target/jux/state"))?;
    let output = invoke(root, &project, &[])?;
    assert!(!output.status.success(), "accepted symlinked state dir");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("symlink in managed output path"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!project.join("runs.txt").exists());
    assert_eq!(fs::read_dir(&outside)?.count(), 0);
    Ok(())
}

#[cfg(unix)]
#[test]
fn task_rejects_symlinked_cache_file() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    let outside = root.join("outside");
    fs::create_dir(&project)?;
    fs::create_dir(&outside)?;
    fs::write(project.join("Main.java"), "input")?;
    fs::write(
        project.join("jux.toml"),
        "[package]\nname='fixture'\n[tasks.generate]\nrun='echo ran >> runs.txt'\ninputs=['Main.java']\noutputs=['runs.txt']\n",
    )?;
    run_task(root, &project, &[])?;
    assert_eq!(count_runs(&project)?, 1);
    let state = project.join("target/jux/state");
    let entries: Vec<_> = fs::read_dir(&state)?.collect::<io::Result<_>>()?;
    assert_eq!(entries.len(), 1, "expected one task cache file");
    let cache_path = entries[0].path();
    fs::remove_file(&cache_path)?;
    let secret = outside.join("secret.txt");
    fs::write(&secret, "sentinel")?;
    symlink(&secret, &cache_path)?;
    let output = invoke(root, &project, &[])?;
    assert!(!output.status.success(), "accepted symlinked cache file");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("symlink in task state path"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_to_string(&secret)?, "sentinel");
    assert_eq!(count_runs(&project)?, 1, "command must not run again");
    Ok(())
}

#[cfg(unix)]
#[test]
fn task_rejects_state_symlink_created_by_command() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("project");
    let outside = root.join("outside");
    fs::create_dir(&project)?;
    fs::create_dir(&outside)?;
    fs::write(project.join("Main.java"), "input")?;
    let outside_quoted = outside.to_string_lossy().replace('\'', "'\\''");
    fs::write(
        project.join("jux.toml"),
        format!(
            "[package]\nname='fixture'\n[tasks.generate]\nrun=\"mkdir -p target/jux && rm -rf target/jux/state && ln -s '{outside_quoted}' target/jux/state && echo ran >> runs.txt\"\ninputs=['Main.java']\noutputs=['runs.txt']\n"
        ),
    )?;
    let output = invoke(root, &project, &[])?;
    assert!(!output.status.success(), "accepted state symlink from task");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("symlink in managed output path"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_dir(&outside)?.count(), 0);
    Ok(())
}
