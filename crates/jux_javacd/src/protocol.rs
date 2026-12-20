use crate::{CompileDiagnostic, CompileJob, CompileOutcome, DiagnosticKind};
use jux_base::{LineIndex, Utf16Offset, Utf16Range};
use std::io::{self, Read, Write};
use std::path::PathBuf;
const MAGIC: u32 = 0x4a55_5844;
const LIMIT: usize = 64 * 1024 * 1024;
fn put_u32(out: &mut Vec<u8>, n: usize) -> io::Result<()> {
    out.extend_from_slice(&u32::try_from(n).map_err(io::Error::other)?.to_be_bytes());
    Ok(())
}
fn put_string(out: &mut Vec<u8>, s: &str) -> io::Result<()> {
    put_u32(out, s.len())?;
    out.extend_from_slice(s.as_bytes());
    Ok(())
}
fn u32_at(input: &mut &[u8]) -> io::Result<u32> {
    let mut b = [0; 4];
    input.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}
fn i64_at(input: &mut &[u8]) -> io::Result<i64> {
    let mut b = [0; 8];
    input.read_exact(&mut b)?;
    Ok(i64::from_be_bytes(b))
}
fn string_at(input: &mut &[u8]) -> io::Result<String> {
    let n = u32_at(input)? as usize;
    if n > input.len() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "short protocol string",
        ));
    }
    let (bytes, rest) = input.split_at(n);
    *input = rest;
    String::from_utf8(bytes.to_vec()).map_err(io::Error::other)
}
fn absolute_path(path: &str, cwd: &std::path::Path) -> String {
    let path = std::path::Path::new(path);
    (if path.is_absolute() {
        path.to_owned()
    } else {
        cwd.join(path)
    })
    .to_string_lossy()
    .into_owned()
}
fn working_dir(job: &CompileJob) -> io::Result<PathBuf> {
    match &job.cwd {
        Some(path) => std::fs::canonicalize(path),
        None => std::env::current_dir(),
    }
}
fn options(job: &CompileJob) -> io::Result<Vec<String>> {
    let cwd = working_dir(job)?;
    let mut result = Vec::with_capacity(job.options.len() + 1);
    let mut path_next = false;
    let mut list_next = false;
    for arg in &job.options {
        if path_next {
            result.push(absolute_path(arg, &cwd));
            path_next = false;
            continue;
        }
        if list_next {
            let paths =
                std::env::split_paths(arg).map(|p| if p.is_absolute() { p } else { cwd.join(p) });
            result.push(
                std::env::join_paths(paths)
                    .map_err(io::Error::other)?
                    .to_string_lossy()
                    .into_owned(),
            );
            list_next = false;
            continue;
        }
        path_next = matches!(arg.as_str(), "-d" | "-s" | "-h" | "--system");
        list_next = matches!(
            arg.as_str(),
            "-cp"
                | "-classpath"
                | "--class-path"
                | "--module-path"
                | "-p"
                | "--upgrade-module-path"
                | "-processorpath"
                | "--processor-path"
                | "--processor-module-path"
                | "-sourcepath"
                | "--source-path"
        );
        if arg.starts_with('@') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "nested argument files require direct javac",
            ));
        }
        result.push(arg.clone());
    }
    if !job
        .options
        .iter()
        .any(|s| matches!(s.as_str(), "-cp" | "-classpath" | "--class-path"))
    {
        let paths: Vec<PathBuf> = match std::env::var_os("CLASSPATH") {
            Some(value) => std::env::split_paths(&value)
                .map(|path| {
                    if path.is_absolute() {
                        path
                    } else {
                        cwd.join(path)
                    }
                })
                .collect(),
            None => vec![cwd],
        };
        result.push("-classpath".to_owned());
        result.push(
            std::env::join_paths(paths)
                .map_err(io::Error::other)?
                .to_string_lossy()
                .into_owned(),
        );
    }
    if !job.options.iter().any(|s| {
        matches!(
            s.as_str(),
            "-processorpath" | "--processor-path" | "--processor-module-path" | "-processor"
        ) || s.starts_with("-proc:")
    }) {
        result.push("-proc:none".to_owned());
    }
    Ok(result)
}
pub(crate) fn request(
    stream: &mut (impl Read + Write),
    token: &[u8; 32],
    op: u8,
    job: Option<&CompileJob>,
) -> io::Result<Vec<u8>> {
    let mut payload = Vec::new();
    if let Some(job) = job {
        let options = options(job)?;
        let cwd = working_dir(job)?;
        put_u32(&mut payload, options.len())?;
        for option in &options {
            put_string(&mut payload, option)?;
        }
        put_u32(&mut payload, job.sources.len())?;
        for source in &job.sources {
            put_string(
                &mut payload,
                &absolute_path(&source.to_string_lossy(), &cwd),
            )?;
        }
    }
    stream.write_all(token)?;
    stream.write_all(&MAGIC.to_be_bytes())?;
    stream.write_all(&[1, op])?;
    stream.write_all(
        &u32::try_from(payload.len())
            .map_err(io::Error::other)?
            .to_be_bytes(),
    )?;
    stream.write_all(&payload)?;
    stream.flush()?;
    let mut header = [0; 10];
    stream.read_exact(&mut header)?;
    if header[..4] != MAGIC.to_be_bytes() || header[4] != 1 || header[5] != op {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid daemon frame",
        ));
    }
    let len = u32::from_be_bytes([header[6], header[7], header[8], header[9]]) as usize;
    if len > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon frame too large",
        ));
    }
    let mut response = vec![0; len];
    stream.read_exact(&mut response)?;
    Ok(response)
}
pub(crate) fn outcome(data: &[u8]) -> io::Result<CompileOutcome> {
    let mut input = data;
    let mut b = [0];
    input.read_exact(&mut b)?;
    let success = b[0] != 0;
    let output = string_at(&mut input)?;
    let count = u32_at(&mut input)?;
    if count as usize > input.len() / 24 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid diagnostic count",
        ));
    }
    let mut diagnostics = Vec::new();
    let mut files: std::collections::HashMap<PathBuf, Option<LineIndex>> =
        std::collections::HashMap::new();
    for _ in 0..count {
        let path = string_at(&mut input)?;
        let kind = string_at(&mut input)?;
        let code = string_at(&mut input)?;
        let message = string_at(&mut input)?;
        let start = i64_at(&mut input)?;
        let position = i64_at(&mut input)?;
        let end = i64_at(&mut input)?;
        let path = if path.is_empty() {
            None
        } else {
            Some(PathBuf::from(path))
        };
        let range = path.as_ref().and_then(|p| {
            files
                .entry(p.clone())
                .or_insert_with(|| {
                    std::fs::read_to_string(p)
                        .ok()
                        .map(|source| LineIndex::new(&source))
                })
                .as_ref()
                .and_then(|index| {
                    let start = if start < 0 { position } else { start };
                    let end = if end < start { start } else { end };
                    let start = u32::try_from(start).ok()?;
                    let end = u32::try_from(end).ok()?;
                    index.utf16_range_to_utf8(Utf16Range::new(
                        Utf16Offset::new(start),
                        Utf16Offset::new(end),
                    ))
                })
        });
        diagnostics.push(CompileDiagnostic {
            path,
            kind: match kind.as_str() {
                "ERROR" => DiagnosticKind::Error,
                "WARNING" | "MANDATORY_WARNING" => DiagnosticKind::Warning,
                "NOTE" => DiagnosticKind::Note,
                _ => DiagnosticKind::Other,
            },
            code: format!("javac/{code}"),
            message,
            range,
        });
    }
    let count = u32_at(&mut input)?;
    if count as usize > input.len() / 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid output count",
        ));
    }
    let mut emitted_files = Vec::new();
    for _ in 0..count {
        emitted_files.push(PathBuf::from(string_at(&mut input)?));
    }
    if !input.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "trailing daemon response",
        ));
    }
    Ok(CompileOutcome {
        success,
        diagnostics,
        output,
        emitted_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn converts_supplementary_character_offsets() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Example.java");
        std::fs::write(&path, "中😀bad")?;
        let mut frame = vec![0];
        put_string(&mut frame, "")?;
        put_u32(&mut frame, 1)?;
        put_string(&mut frame, &path.to_string_lossy())?;
        put_string(&mut frame, "ERROR")?;
        put_string(&mut frame, "compiler.err.test")?;
        put_string(&mut frame, "bad")?;
        for offset in [3_i64, 3, 6] {
            frame.extend_from_slice(&offset.to_be_bytes());
        }
        put_u32(&mut frame, 0)?;
        let result = outcome(&frame)?;
        let range = result.diagnostics[0]
            .range
            .ok_or_else(|| io::Error::other("missing range"))?;
        assert_eq!(
            range,
            jux_base::Utf8Range::new(jux_base::Utf8Offset::new(7), jux_base::Utf8Offset::new(10))
        );
        Ok(())
    }

    #[test]
    fn converts_repeated_diagnostics_with_cached_line_index() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Repeated.java");
        std::fs::write(&path, "abc\n中😀bad\nxyz")?;
        let mut frame = vec![0];
        put_string(&mut frame, "")?;
        put_u32(&mut frame, 3)?;
        for (start, end) in [(4_i64, 7_i64), (7, 10), (11, 14)] {
            put_string(&mut frame, &path.to_string_lossy())?;
            put_string(&mut frame, "ERROR")?;
            put_string(&mut frame, "compiler.err.test")?;
            put_string(&mut frame, "problem")?;
            frame.extend_from_slice(&start.to_be_bytes());
            frame.extend_from_slice(&start.to_be_bytes());
            frame.extend_from_slice(&end.to_be_bytes());
        }
        put_u32(&mut frame, 0)?;
        let result = outcome(&frame)?;
        let ranges: Vec<_> = result
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.range)
            .collect();
        assert_eq!(
            ranges,
            vec![
                Some(jux_base::Utf8Range::new(
                    jux_base::Utf8Offset::new(4),
                    jux_base::Utf8Offset::new(11)
                )),
                Some(jux_base::Utf8Range::new(
                    jux_base::Utf8Offset::new(11),
                    jux_base::Utf8Offset::new(14)
                )),
                Some(jux_base::Utf8Range::new(
                    jux_base::Utf8Offset::new(15),
                    jux_base::Utf8Offset::new(18)
                )),
            ]
        );
        Ok(())
    }
}
