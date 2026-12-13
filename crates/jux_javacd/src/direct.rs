use crate::{CompileDiagnostic, CompileJob, CompileOutcome, DiagnosticKind};
use jux_base::{LineIndex, Utf16Offset, Utf16Range};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

fn token_range(path: &Path, line: usize, column: usize) -> Option<jux_base::Utf8Range> {
    let source = std::fs::read_to_string(path).ok()?;
    let source_line = source.lines().nth(line.checked_sub(1)?)?;
    let target = column.checked_sub(1)?;
    let mut visual = 0;
    let mut byte = 0;
    for (index, ch) in source_line.char_indices() {
        if visual >= target {
            byte = index;
            break;
        }
        visual += if ch == '\t' {
            8 - visual % 8
        } else {
            ch.len_utf16()
        };
        byte = index + ch.len_utf8();
    }
    let suffix = source_line.get(byte..)?;
    let mut chars = suffix.chars();
    let first = chars.next();
    let token_bytes = match first {
        Some(ch) if ch.is_alphanumeric() || ch == '_' || ch == '$' => suffix
            .chars()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '$')
            .map(char::len_utf8)
            .sum(),
        Some(ch) if !ch.is_whitespace() => ch.len_utf8(),
        _ => 0,
    };
    let prefix: usize = source
        .split_inclusive('\n')
        .take(line - 1)
        .map(|s| s.encode_utf16().count())
        .sum();
    let start = prefix + source_line[..byte].encode_utf16().count();
    let end = start + suffix[..token_bytes].encode_utf16().count();
    LineIndex::new(&source).utf16_range_to_utf8(Utf16Range::new(
        Utf16Offset::new(u32::try_from(start).ok()?),
        Utf16Offset::new(u32::try_from(end).ok()?),
    ))
}

fn source_path(path: &Path, cwd: Option<&Path>, sources: &[PathBuf]) -> Option<PathBuf> {
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    let resolved = cwd.map_or_else(|| path.to_path_buf(), |cwd| cwd.join(path));
    if resolved.is_file() {
        return Some(resolved);
    }
    // -XDrawDiagnostics can report only a basename, even for an absolute input.
    let mut matching_sources = sources.iter().filter(|source| source.ends_with(path));
    let first = matching_sources.next()?;
    matching_sources.next().is_none().then(|| first.clone())
}

fn diagnostics(text: &str, cwd: Option<&Path>, sources: &[PathBuf]) -> Vec<CompileDiagnostic> {
    let mut result = Vec::new();
    for line in text.lines() {
        let Some((prefix, body)) = line.split_once(": compiler.") else {
            continue;
        };
        let mut position = prefix.rsplitn(3, ':');
        let (Some(column), Some(number), Some(path)) =
            (position.next(), position.next(), position.next())
        else {
            continue;
        };
        let (Ok(number), Ok(column)) = (
            number.trim().parse::<usize>(),
            column.trim().parse::<usize>(),
        ) else {
            continue;
        };
        let (code, message) = body.split_once(':').unwrap_or((body, ""));
        let kind = if code.starts_with("err.") {
            DiagnosticKind::Error
        } else if code.starts_with("warn.") {
            DiagnosticKind::Warning
        } else if code.starts_with("note.") {
            DiagnosticKind::Note
        } else {
            DiagnosticKind::Other
        };
        let path = source_path(Path::new(path), cwd, sources);
        let range = path
            .as_deref()
            .and_then(|path| token_range(path, number, column));
        result.push(CompileDiagnostic {
            path,
            kind,
            code: format!("javac/compiler.{code}"),
            message: message.trim().to_owned(),
            range,
        });
    }
    result
}
pub(crate) fn compile(job: &CompileJob) -> io::Result<CompileOutcome> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("compile.args");
    let mut args = job.options.clone();
    if !args.iter().any(|s| {
        matches!(
            s.as_str(),
            "-processorpath" | "--processor-path" | "--processor-module-path" | "-processor"
        ) || s.starts_with("-proc:")
            || s.starts_with("--processor-path=")
            || s.starts_with("--processor-module-path=")
    }) {
        args.push("-proc:none".to_owned());
    }
    if !args.iter().any(|s| s == "-XDrawDiagnostics") {
        args.push("-XDrawDiagnostics".to_owned());
    }
    args.extend(job.sources.iter().map(|p| p.to_string_lossy().into_owned()));
    jux_cache::write_argfile(&path, &args)?;
    let mut command = Command::new(&job.javac);
    command.arg(format!("@{}", path.display()));
    if let Some(cwd) = &job.cwd {
        command.current_dir(cwd);
    }
    let output = command.output()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    let diagnostics = diagnostics(&text, job.cwd.as_deref(), &job.sources);
    Ok(CompileOutcome {
        success: output.status.success(),
        diagnostics,
        output: text,
        emitted_files: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_column_handles_utf16_prefix_and_token() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Example.java");
        std::fs::write(&path, "中😀bad\n")?;
        let text = format!("{}:1:4: compiler.err.cant.resolve: bad\n", path.display());
        let result = diagnostics(&text, None, &[]);
        assert_eq!(
            result[0].range,
            Some(jux_base::Utf8Range::new(
                jux_base::Utf8Offset::new(7),
                jux_base::Utf8Offset::new(10)
            ))
        );
        assert_eq!(result[0].code, "javac/compiler.err.cant.resolve");
        Ok(())
    }
}
