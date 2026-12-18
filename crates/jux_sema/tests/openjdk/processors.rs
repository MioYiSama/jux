//! Isolate the Java annotation processors from the Rust analysis. Only the
//! processor API's messages and generated sources cross this boundary. A Java
//! type or syntax error from the processor host is never a Jux diagnostic.
use jux_base::{Utf8Offset, Utf8Range};
use jux_diagnostics::{Diagnostic, FileSpan};
use jux_sema::{CompilationView, FileSemanticReport};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Default)]
pub(super) struct Processing {
    pub(super) sources: Vec<PathBuf>,
    messages: Vec<(String, String)>,
    _directory: Option<tempfile::TempDir>,
}

fn sources(dir: &Path, result: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("processor output directory") {
        let entry = entry.expect("processor output file");
        let kind = entry.file_type().expect("processor output type");
        let path = entry.path();
        if kind.is_dir() {
            sources(&path, result);
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "java") {
            result.push(path);
        }
    }
}

// The report directory also contains outputs from this and later rounds.
// Only already-built classes belong on the processor's input class path.
fn input_path(
    config: &CompilationView,
    previous: &super::PreviousSources,
    scratch: &Path,
) -> std::ffi::OsString {
    let mut paths = Vec::new();
    for (i, dir) in config.classpath.iter().enumerate() {
        if dir.extension().is_none_or(|ext| ext != "d") {
            paths.push(dir.clone());
            continue;
        }
        let root = scratch.join(format!("inputs-{i}"));
        for (base, pkg, ty) in previous.types.keys().filter(|(base, _, _)| base == dir) {
            let package = pkg.as_deref().unwrap_or_default().replace('.', "/");
            let target = root.join(&package);
            if let Ok(items) = fs::read_dir(base.join(&package)) {
                for item in items.flatten() {
                    let path = item.path();
                    if path.extension().is_some_and(|e| e == "class")
                        && path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
                            s == ty || s.strip_prefix(ty).is_some_and(|t| t.starts_with('$'))
                        })
                    {
                        fs::create_dir_all(&target).expect("processor input directory");
                        let dest = target.join(item.file_name());
                        if !dest.exists() {
                            fs::copy(&path, dest).expect("stage prior class");
                        }
                    }
                }
            }
        }
        paths.push(root);
    }
    env::join_paths(paths).expect("processor classpath")
}
pub(super) fn run(
    config: &CompilationView,
    files: &[&Path],
    options: &[&str],
    previous: &super::PreviousSources,
) -> Processing {
    let Some(processors) = options
        .windows(2)
        .find(|w| w[0] == "-processor")
        .map(|w| w[1])
    else {
        return Processing::default();
    };
    // Versioned processing-only actions can assert the processing environment
    // directly (including by throwing) even without diagnostic-mode output.
    let versioned = options.contains(&"-proc:only")
        && options.iter().any(|o| matches!(*o, "-source" | "--source"));
    if !versioned && !options.contains(&"-XDrawDiagnostics") {
        return Processing::default();
    }
    let temp = tempfile::tempdir().expect("isolated processor host");
    let mut cmd = Command::new(
        config
            .jdk_home
            .as_ref()
            .expect("processor JDK")
            .join("bin/javac"),
    );
    cmd.current_dir(temp.path())
        .args([
            "-J-XX:ActiveProcessorCount=2",
            "-proc:only",
            "-XDrawDiagnostics",
            "-processor",
            processors,
        ])
        .arg("-classpath")
        .arg(input_path(config, previous, temp.path()))
        .arg("-processorpath")
        .arg(env::join_paths(&config.classpath).expect("processor search path"))
        .arg("-d")
        .arg(temp.path())
        .arg("-s")
        .arg(temp.path());
    for flag in &config.compiler_options {
        if flag.starts_with("-A")
            || flag.starts_with("-Xlint:")
            || flag == "-XDaccessInternalAPI"
            || flag == "--enable-preview"
        {
            cmd.arg(flag);
        }
        if flag.starts_with("--add-exports=") {
            cmd.arg(format!("-J{flag}"));
        }
    }
    for w in options.windows(2) {
        if matches!(w[0], "--release" | "--source" | "-source") {
            cmd.arg(w[0]).arg(config.source_level.to_string());
        }
    }
    let output = cmd.args(files).output().expect("run annotation processors");
    let stderr = String::from_utf8(output.stderr).expect("processor diagnostics");
    assert!(
        matches!(output.status.code(), Some(0 | 1)),
        "processor host failed for {files:?}: {stderr}"
    );
    let mut generated = Vec::new();
    sources(temp.path(), &mut generated);
    generated.sort();
    let fatal = options.contains(&"-Werror");
    let messages = stderr
        .lines()
        .filter_map(|line| {
            let (location, event) = line.split_once("compiler.")?;
            let key = event.split(':').next()?;
            (matches!(key, "err.proc.messager" | "err.proc.processor.not.found")
                || fatal
                    && matches!(
                        key,
                        "warn.proc.messager" | "warn.proc.file.create.last.round"
                    ))
            .then(|| (location.trim().to_owned(), event.to_owned()))
        })
        .collect();
    Processing {
        sources: generated,
        messages,
        _directory: Some(temp),
    }
}

impl Processing {
    pub(super) fn attach(&self, inputs: &mut [(&Path, &str, FileSemanticReport)]) {
        for (location, event) in &self.messages {
            let (index, offset) = if location == "-" {
                (0, Utf8Offset::ZERO)
            } else {
                let mut fields = location.split(':');
                let file = fields.next().expect("processor diagnostic file");
                let line: usize = fields
                    .next()
                    .expect("processor diagnostic line")
                    .parse()
                    .expect("line number");
                let index = inputs
                    .iter()
                    .position(|(p, _, _)| p.file_name().is_some_and(|f| f == file))
                    .expect("processor message on a compilation input");
                let start = inputs[index]
                    .1
                    .split_inclusive('\n')
                    .take(line - 1)
                    .map(str::len)
                    .sum();
                (
                    index,
                    Utf8Offset::try_from_usize(start).expect("source offset"),
                )
            };
            let report = &mut inputs[index].2;
            report.diagnostics.push(Diagnostic::error(
                "processor/message",
                event,
                FileSpan::new(report.file_id, Utf8Range::empty(offset)),
            ));
        }
    }
}
