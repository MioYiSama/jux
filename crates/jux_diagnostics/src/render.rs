//! TTY terminal renderer for [`Diagnostic`]s using Unicode display column widths.

use std::fmt;

use jux_base::{FileId, LineIndex, Utf8Offset, Utf8Range};
use unicode_width::UnicodeWidthStr;

use crate::diagnostic::{Diagnostic, FileSpan, Severity};

/// Default number of columns per horizontal tab stop when expanding `\t`.
const DEFAULT_TAB_WIDTH: u32 = 4;

/// Maximum number of lines printed verbatim for a single multi-line span before
/// eliding interior lines.
const MAX_MULTILINE_SPAN_LINES: u32 = 5;

/// Fixed display column width of an escaped control scalar formatted as `\xNN`.
const CONTROL_ESCAPE_WIDTH: usize = 4;

/// ANSI styling mode for TTY diagnostic rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ColorMode {
    /// Emit plain text without ANSI escape sequences.
    #[default]
    Never,
    /// Emit standard ANSI SGR escape sequences for terminal colors.
    Ansi,
}

/// Configuration options for TTY diagnostic rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RenderOptions {
    /// Whether to emit ANSI color escape codes.
    pub color: ColorMode,
    /// Tab stop width used when expanding `\t` characters for display alignment.
    pub tab_width: u32,
}

impl RenderOptions {
    /// Creates plain-text rendering options without ANSI colors.
    #[inline]
    pub const fn plain() -> Self {
        Self {
            color: ColorMode::Never,
            tab_width: DEFAULT_TAB_WIDTH,
        }
    }

    /// Creates ANSI-colored rendering options.
    #[inline]
    pub const fn ansi() -> Self {
        Self {
            color: ColorMode::Ansi,
            tab_width: DEFAULT_TAB_WIDTH,
        }
    }

    /// Overrides the tab stop width (clamped to at least 1).
    #[inline]
    #[must_use]
    pub const fn with_tab_width(mut self, tab_width: u32) -> Self {
        self.tab_width = if tab_width == 0 { 1 } else { tab_width };
        self
    }
}

impl Default for RenderOptions {
    #[inline]
    fn default() -> Self {
        Self::plain()
    }
}

/// Borrowed view of a source file needed for rendering diagnostics.
#[derive(Debug, Clone, Copy)]
pub struct SourceFileView<'a> {
    /// Display path of the source file (for example `"src/Main.java"`).
    pub path: &'a str,
    /// Full UTF-8 source text.
    pub text: &'a str,
    /// Precomputed [`LineIndex`] for `text`.
    pub line_index: &'a LineIndex,
}

impl<'a> SourceFileView<'a> {
    /// Creates a new `SourceFileView`.
    #[inline]
    pub const fn new(path: &'a str, text: &'a str, line_index: &'a LineIndex) -> Self {
        Self {
            path,
            text,
            line_index,
        }
    }
}

/// Lookup table mapping [`FileId`]s to [`SourceFileView`]s during rendering.
pub trait SourceLookup {
    /// Returns the source file view for `file_id`, if available.
    fn source(&self, file_id: FileId) -> Option<SourceFileView<'_>>;
}

/// Convenience [`SourceLookup`] adapter for rendering diagnostics from a single
/// source file.
#[derive(Debug, Clone, Copy)]
pub struct SingleFileSource<'a> {
    file_id: FileId,
    view: SourceFileView<'a>,
}

impl<'a> SingleFileSource<'a> {
    /// Creates a single-file lookup table.
    #[inline]
    pub const fn new(
        file_id: FileId,
        path: &'a str,
        text: &'a str,
        line_index: &'a LineIndex,
    ) -> Self {
        Self {
            file_id,
            view: SourceFileView::new(path, text, line_index),
        }
    }
}

impl SourceLookup for SingleFileSource<'_> {
    fn source(&self, file_id: FileId) -> Option<SourceFileView<'_>> {
        (file_id == self.file_id).then_some(self.view)
    }
}

/// Renders a single [`Diagnostic`] into a formatted TTY string.
#[expect(
    clippy::missing_panics_doc,
    reason = "fmt::Write implementation for String is infallible"
)]
pub fn render_diagnostic(
    diagnostic: &Diagnostic,
    sources: &dyn SourceLookup,
    options: RenderOptions,
) -> String {
    let mut out = String::new();
    write_diagnostic(&mut out, diagnostic, sources, options)
        .expect("writing to String cannot fail");
    out
}

/// Writes a formatted TTY representation of `diagnostic` into `out`.
///
/// # Errors
///
/// Returns `fmt::Error` if writing to `out` fails.
pub fn write_diagnostic(
    out: &mut impl fmt::Write,
    diagnostic: &Diagnostic,
    sources: &dyn SourceLookup,
    options: RenderOptions,
) -> fmt::Result {
    let palette = Palette::for_mode(options.color);
    let tab_width = options.tab_width.max(1);

    // Header: `error[code]: message`
    writeln!(
        out,
        "{}{}[{}]{}: {}{}{}",
        palette.severity(diagnostic.severity),
        diagnostic.severity.as_str(),
        SingleLineText(diagnostic.code.as_str()),
        palette.reset,
        palette.bold,
        SingleLineText(&diagnostic.message),
        palette.reset,
    )?;

    // Primary snippet
    let gutter_width = compute_gutter_width(diagnostic, sources);
    write_span_block(
        out,
        diagnostic.primary_span,
        diagnostic.primary_label.as_deref(),
        '^',
        palette.severity(diagnostic.severity),
        palette,
        gutter_width,
        tab_width,
        sources,
    )?;

    // Related spans
    for related in &diagnostic.related {
        write_span_block(
            out,
            related.span,
            Some(related.message.as_str()),
            '-',
            palette.blue,
            palette,
            gutter_width,
            tab_width,
            sources,
        )?;
    }

    // Notes
    for note in &diagnostic.notes {
        writeln!(
            out,
            "{:>gutter_width$} {}= {}note{}: {}",
            "",
            palette.blue,
            palette.bold,
            palette.reset,
            SingleLineText(note),
        )?;
    }

    // Fixes (help lines)
    for fix in &diagnostic.fixes {
        writeln!(
            out,
            "{:>gutter_width$} {}= {}help{}: {}",
            "",
            palette.blue,
            palette.green_bold,
            palette.reset,
            SingleLineText(&fix.title),
        )?;
    }

    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper threading renderer styling and layout state"
)]
fn write_span_block(
    out: &mut impl fmt::Write,
    file_span: FileSpan,
    label: Option<&str>,
    underline_char: char,
    underline_color: &'static str,
    palette: Palette,
    gutter_width: usize,
    tab_width: u32,
    sources: &dyn SourceLookup,
) -> fmt::Result {
    let Some(source) = sources.source(file_span.file_id) else {
        writeln!(
            out,
            "{:>gutter_width$}{}-->{} {} (bytes {})",
            "", palette.blue, palette.reset, file_span.file_id, file_span.range,
        )?;
        return Ok(());
    };

    let Some((start_line, end_line, clamped_start, clamped_end)) =
        resolve_span_lines(source, file_span.range)
    else {
        writeln!(
            out,
            "{:>gutter_width$}{}-->{} {} (invalid range {})",
            "",
            palette.blue,
            palette.reset,
            SingleLineText(source.path),
            file_span.range,
        )?;
        return Ok(());
    };

    let start_line_range = source
        .line_index
        .line_range(start_line)
        .expect("resolved start_line must exist in line_index");
    let start_prefix = source
        .text
        .get(start_line_range.start().as_usize()..clamped_start.as_usize())
        .unwrap_or("");
    let one_based_char_col = start_prefix.chars().count() + 1;

    writeln!(
        out,
        "{:>gutter_width$}{}-->{} {}:{}:{}",
        "",
        palette.blue,
        palette.reset,
        SingleLineText(source.path),
        start_line + 1,
        one_based_char_col,
    )?;
    writeln!(
        out,
        "{:>gutter_width$} {}|{}",
        "", palette.blue, palette.reset,
    )?;

    if start_line == end_line {
        write_single_line_span(
            out,
            source,
            start_line,
            clamped_start,
            clamped_end,
            label,
            underline_char,
            underline_color,
            palette,
            gutter_width,
            tab_width,
        )?;
    } else {
        write_multi_line_span(
            out,
            source,
            start_line,
            end_line,
            clamped_start,
            clamped_end,
            label,
            underline_char,
            underline_color,
            palette,
            gutter_width,
            tab_width,
        )?;
    }

    writeln!(
        out,
        "{:>gutter_width$} {}|{}",
        "", palette.blue, palette.reset,
    )?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal single-line snippet renderer"
)]
fn write_single_line_span(
    out: &mut impl fmt::Write,
    source: SourceFileView<'_>,
    line: u32,
    start: Utf8Offset,
    end: Utf8Offset,
    label: Option<&str>,
    underline_char: char,
    underline_color: &'static str,
    palette: Palette,
    gutter_width: usize,
    tab_width: u32,
) -> fmt::Result {
    let line_range = source
        .line_index
        .line_range(line)
        .expect("line must exist in line_index");
    let line_text = line_range.slice(source.text).unwrap_or("");

    writeln!(
        out,
        "{}{:>gutter_width$} |{} {}",
        palette.blue,
        line + 1,
        palette.reset,
        SnippetLine::new(line_text, tab_width),
    )?;

    let rel_start = start
        .as_usize()
        .saturating_sub(line_range.start().as_usize())
        .min(line_text.len());
    let rel_end = end
        .as_usize()
        .saturating_sub(line_range.start().as_usize())
        .min(line_text.len());

    let start_col = display_width_prefix(line_text, rel_start, tab_width);
    let end_col = display_width_prefix(line_text, rel_end, tab_width);
    let caret_len = end_col.saturating_sub(start_col).max(1);

    write!(
        out,
        "{:>gutter_width$} {}|{} {:start_col$}{underline_color}",
        "", palette.blue, palette.reset, "",
    )?;
    for _ in 0..caret_len {
        out.write_char(underline_char)?;
    }
    if let Some(label_text) = label {
        write!(out, " {}", SingleLineText(label_text))?;
    }
    writeln!(out, "{}", palette.reset)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal multi-line snippet renderer"
)]
fn write_multi_line_span(
    out: &mut impl fmt::Write,
    source: SourceFileView<'_>,
    start_line: u32,
    end_line: u32,
    start: Utf8Offset,
    end: Utf8Offset,
    label: Option<&str>,
    underline_char: char,
    underline_color: &'static str,
    palette: Palette,
    gutter_width: usize,
    tab_width: u32,
) -> fmt::Result {
    let total_lines = end_line - start_line + 1;
    let elide_middle = total_lines > MAX_MULTILINE_SPAN_LINES;

    for line in start_line..=end_line {
        if elide_middle && line > start_line + 1 && line < end_line - 1 {
            if line == start_line + 2 {
                writeln!(
                    out,
                    "{}{:>gutter_width$} |{} ...",
                    palette.blue, "...", palette.reset,
                )?;
            }
            continue;
        }

        let line_range = source
            .line_index
            .line_range(line)
            .expect("line must exist in line_index");
        let line_text = line_range.slice(source.text).unwrap_or("");

        writeln!(
            out,
            "{}{:>gutter_width$} |{} {}",
            palette.blue,
            line + 1,
            palette.reset,
            SnippetLine::new(line_text, tab_width),
        )?;

        let (start_col, end_col) = if line == start_line {
            let rel_start = start
                .as_usize()
                .saturating_sub(line_range.start().as_usize())
                .min(line_text.len());
            let sc = display_width_prefix(line_text, rel_start, tab_width);
            let ec = display_width_prefix(line_text, line_text.len(), tab_width);
            (sc, ec)
        } else if line == end_line {
            let rel_end = end
                .as_usize()
                .saturating_sub(line_range.start().as_usize())
                .min(line_text.len());
            let leading_bytes = line_text.len() - line_text.trim_start_matches([' ', '\t']).len();
            let start_col = if leading_bytes < rel_end {
                display_width_prefix(line_text, leading_bytes, tab_width)
            } else {
                0
            };
            let ec = display_width_prefix(line_text, rel_end, tab_width);
            (start_col, ec)
        } else {
            let ec = display_width_prefix(line_text, line_text.len(), tab_width);
            (0, ec)
        };

        let caret_len = end_col.saturating_sub(start_col).max(1);
        write!(
            out,
            "{:>gutter_width$} {}|{} {:start_col$}{underline_color}",
            "", palette.blue, palette.reset, "",
        )?;
        for _ in 0..caret_len {
            out.write_char(underline_char)?;
        }
        if line == end_line
            && let Some(label_text) = label
        {
            write!(out, " {}", SingleLineText(label_text))?;
        }
        writeln!(out, "{}", palette.reset)?;
    }

    Ok(())
}

fn resolve_span_lines(
    source: SourceFileView<'_>,
    range: Utf8Range,
) -> Option<(u32, u32, Utf8Offset, Utf8Offset)> {
    let start = range.start();
    let end = range.end();
    let start_lc = source.line_index.line_col(start)?;
    let end_lc = source.line_index.line_col(end)?;

    // If a non-empty multi-line span ends exactly at column 0 of a later line
    // (i.e. right after the previous line's newline), clamp its visual end to
    // the end of the previous line.
    if end > start && end_lc.line > start_lc.line && end_lc.col == 0 {
        let prev_line = end_lc.line - 1;
        let prev_range = source.line_index.line_range(prev_line)?;
        return Some((start_lc.line, prev_line, start, prev_range.end()));
    }

    Some((start_lc.line, end_lc.line, start, end))
}

fn compute_gutter_width(diagnostic: &Diagnostic, sources: &dyn SourceLookup) -> usize {
    let mut max_line: u32 = 1;
    let spans = std::iter::once(diagnostic.primary_span)
        .chain(diagnostic.related.iter().map(|rel| rel.span));

    for file_span in spans {
        if let Some(source) = sources.source(file_span.file_id)
            && let Some((_start_line, end_line, _, _)) = resolve_span_lines(source, file_span.range)
        {
            max_line = max_line.max(end_line + 1);
        }
    }

    decimal_digits(max_line)
}

fn decimal_digits(mut n: u32) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

fn control_width(ch: char, col: usize, tab_width: usize) -> usize {
    if ch == '\t' {
        tab_width - (col % tab_width)
    } else {
        CONTROL_ESCAPE_WIDTH
    }
}

struct SnippetLine<'a> {
    line: &'a str,
    tab_width: u32,
}

impl<'a> SnippetLine<'a> {
    const fn new(line: &'a str, tab_width: u32) -> Self {
        Self { line, tab_width }
    }
}

impl fmt::Display for SnippetLine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_snippet_line(f, self.line, self.tab_width)
    }
}

struct SingleLineText<'a>(&'a str);

impl fmt::Display for SingleLineText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_escaped_single_line(f, self.0)
    }
}

fn write_control_escape(out: &mut impl fmt::Write, ch: char) -> fmt::Result {
    debug_assert!(
        ch.is_control() && u32::from(ch) <= 0xFF,
        "only Unicode Cc control scalars (<= U+009F) may be formatted as \\xNN: {ch:?}"
    );
    write!(out, "\\x{:02X}", u32::from(ch))
}

fn write_escaped_single_line(out: &mut impl fmt::Write, text: &str) -> fmt::Result {
    if !text.chars().any(char::is_control) {
        return out.write_str(text);
    }

    let mut run_start = 0;
    for (byte_idx, ch) in text.char_indices() {
        if ch.is_control() {
            if run_start < byte_idx {
                out.write_str(&text[run_start..byte_idx])?;
            }
            write_control_escape(out, ch)?;
            run_start = byte_idx + ch.len_utf8();
        }
    }
    if run_start < text.len() {
        out.write_str(&text[run_start..])?;
    }
    Ok(())
}

fn write_snippet_line(out: &mut impl fmt::Write, line: &str, tab_width: u32) -> fmt::Result {
    if !line.chars().any(char::is_control) {
        return out.write_str(line);
    }

    let effective_tab = tab_width.max(1) as usize;
    let mut col: usize = 0;
    let mut run_start = 0;
    for (byte_idx, ch) in line.char_indices().filter(|(_, ch)| ch.is_control()) {
        let run = &line[run_start..byte_idx];
        out.write_str(run)?;
        col += run.width();
        let width = control_width(ch, col, effective_tab);
        if ch == '\t' {
            for _ in 0..width {
                out.write_char(' ')?;
            }
        } else {
            write_control_escape(out, ch)?;
        }
        col += width;
        run_start = byte_idx + ch.len_utf8();
    }
    if run_start < line.len() {
        out.write_str(&line[run_start..])?;
    }
    Ok(())
}

fn display_width_prefix(line: &str, byte_offset: usize, tab_width: u32) -> usize {
    let prefix = line.get(..byte_offset).unwrap_or(line);
    let effective_tab = tab_width.max(1) as usize;
    let mut col: usize = 0;
    let mut run_start = 0;
    for (byte_idx, ch) in prefix.char_indices().filter(|(_, ch)| ch.is_control()) {
        col += prefix[run_start..byte_idx].width();
        col += control_width(ch, col, effective_tab);
        run_start = byte_idx + ch.len_utf8();
    }
    col + prefix[run_start..].width()
}

#[derive(Debug, Clone, Copy)]
struct Palette {
    reset: &'static str,
    bold: &'static str,
    red_bold: &'static str,
    yellow_bold: &'static str,
    cyan_bold: &'static str,
    green_bold: &'static str,
    blue: &'static str,
}

impl Palette {
    const PLAIN: Self = Self {
        reset: "",
        bold: "",
        red_bold: "",
        yellow_bold: "",
        cyan_bold: "",
        green_bold: "",
        blue: "",
    };

    const ANSI: Self = Self {
        reset: "\x1b[0m",
        bold: "\x1b[1m",
        red_bold: "\x1b[1;31m",
        yellow_bold: "\x1b[1;33m",
        cyan_bold: "\x1b[1;36m",
        green_bold: "\x1b[1;32m",
        blue: "\x1b[1;34m",
    };

    const fn for_mode(mode: ColorMode) -> Self {
        match mode {
            ColorMode::Never => Self::PLAIN,
            ColorMode::Ansi => Self::ANSI,
        }
    }

    const fn severity(self, severity: Severity) -> &'static str {
        match severity {
            Severity::Error => self.red_bold,
            Severity::Warning => self.yellow_bold,
            Severity::Info => self.cyan_bold,
            Severity::Hint => self.green_bold,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_catch_render(source: &str) -> String {
        let catch = source.find("catch").expect("catch clause");
        let start = catch + source[catch..].find('{').expect("catch block start");
        let end = start + source[start..].find('}').expect("catch block end") + 1;
        let range = Utf8Range::new(
            Utf8Offset::new(u32::try_from(start).expect("fixture fits")),
            Utf8Offset::new(u32::try_from(end).expect("fixture fits")),
        );
        let index = LineIndex::new(source);
        let diagnostic = Diagnostic::warning(
            "style/empty-catch",
            "empty catch block",
            FileSpan::new(FileId::new(0), range),
        );
        let sources = SingleFileSource::new(FileId::new(0), "src/Scratch.java", source, &index);
        render_diagnostic(&diagnostic, &sources, RenderOptions::plain())
    }

    fn assert_end_line_caret(rendered: &str, expected_indent_columns: usize) {
        let lines: Vec<_> = rendered.lines().collect();
        let end_line = lines
            .iter()
            .position(|line| line.starts_with("5 |"))
            .expect("closing brace line");
        let underline = lines[end_line + 1];
        let after_gutter = underline.split_once("| ").expect("underline gutter").1;
        let spaces = after_gutter
            .bytes()
            .take_while(|byte| *byte == b' ')
            .count();
        assert_eq!(
            spaces, expected_indent_columns,
            "underline must start at the closing brace indent: {rendered}"
        );
        assert_eq!(
            after_gutter.trim_start_matches(' '),
            "^",
            "closing brace must have exactly one caret: {rendered}"
        );
    }

    #[test]
    fn multiline_end_line_caret_aligns_with_eight_space_indent() {
        let source = concat!(
            "class Scratch {\n",
            "    void f() {\n",
            "        try {\n",
            "        } catch (Exception e) {\n",
            "        }\n",
            "    }\n",
            "}\n",
        );
        assert_end_line_caret(&empty_catch_render(source), 8);
    }

    #[test]
    fn multiline_end_line_caret_expands_tab_indent() {
        let source = concat!(
            "class Scratch {\n",
            "    void f() {\n",
            "        try {\n",
            "\t} catch (Exception e) {\n",
            "\t}\n",
            "        }\n",
            "}\n",
        );
        // The catch line's leading tab is intentionally before the brace; the
        // closing line also starts with one tab, which expands to four columns.
        assert_end_line_caret(&empty_catch_render(source), 4);
    }

    #[test]
    fn multiline_end_line_caret_ignores_crlf_terminator() {
        let source = concat!(
            "class Scratch {\r\n",
            "    void f() {\r\n",
            "        try {\r\n",
            "        } catch (Exception e) {\r\n",
            "        }\r\n",
            "    }\r\n",
            "}\r\n",
        );
        assert_end_line_caret(&empty_catch_render(source), 8);
    }
}
