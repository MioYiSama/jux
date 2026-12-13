use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

/// Quotes one token for a `java` or `javac` argument file.
pub fn format_argfile_token(arg: &str) -> String {
    let mut token = String::with_capacity(arg.len() + 2);
    token.push('"');
    for c in arg.chars() {
        match c {
            '\\' => token.push_str("\\\\"),
            '"' => token.push_str("\\\""),
            '\n' => token.push_str("\\n"),
            '\r' => token.push_str("\\r"),
            '\t' => token.push_str("\\t"),
            '\x0c' => token.push_str("\\f"),
            _ => token.push(c),
        }
    }
    token.push('"');
    token
}

/// Writes one quoted UTF-8 argument per line.
///
/// # Errors
/// Returns a filesystem error or rejects arguments containing NUL.
pub fn write_argfile(path: &Path, args: &[String]) -> io::Result<()> {
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "NUL in JVM argument",
        ));
    }
    let mut file = BufWriter::new(File::create(path)?);
    for arg in args {
        writeln!(file, "{}", format_argfile_token(arg))?;
    }
    file.flush()
}
