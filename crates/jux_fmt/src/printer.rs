//! Explicit-stack Wadler–Lindig linear layout printer.

use unicode_width::UnicodeWidthStr;

use crate::doc::Doc;
use crate::options::{FormatOptions, IndentStyle};
use crate::text_block::reindent_text_block;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrintMode {
    Flat,
    Break,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Indent {
    block_levels: usize,
    continuation_levels: usize,
}

impl Indent {
    const fn inc_block(self) -> Self {
        Self {
            block_levels: self.block_levels + 1,
            continuation_levels: self.continuation_levels,
        }
    }

    const fn inc_continuation(self) -> Self {
        Self {
            block_levels: self.block_levels,
            continuation_levels: self.continuation_levels + 1,
        }
    }

    const fn columns(self, options: &FormatOptions) -> usize {
        self.block_levels * options.indent_width
            + self.continuation_levels * options.continuation_indent_width
    }

    fn write_to(self, buf: &mut String, options: &FormatOptions) {
        match options.indent_style {
            IndentStyle::Spaces => {
                let cols = self.columns(options);
                for _ in 0..cols {
                    buf.push(' ');
                }
            }
            IndentStyle::Tabs => {
                let tabs = self.block_levels + self.continuation_levels * 2;
                for _ in 0..tabs {
                    buf.push('\t');
                }
            }
        }
    }

    fn to_string(self, options: &FormatOptions) -> String {
        let mut s = String::new();
        self.write_to(&mut s, options);
        s
    }
}

#[derive(Debug, Clone, Copy)]
struct Cmd<'a> {
    indent: Indent,
    mode: PrintMode,
    doc: Doc<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineSuffixKind {
    /// Self-terminated suffix (e.g. a `/* ... */` block comment) that does not
    /// swallow subsequent same-line tokens when flushed mid-line.
    Inline,
    /// Line-terminating comment (`//` or `///`) that requires a real line break
    /// before any subsequent same-line content.
    LineComment,
}

#[derive(Debug, Clone, Copy)]
struct PendingLineSuffix<'a> {
    cmd: Cmd<'a>,
    kind: LineSuffixKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingLineComment {
    None,
    Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextAfterFlush {
    Eof,
    LineBreak,
    SameLineContent,
}

/// Renders a [`Doc`] tree into a UTF-8 [`String`] using the Wadler–Lindig algorithm.
#[expect(
    clippy::too_many_lines,
    reason = "explicit-stack Wadler-Lindig state machine dispatches all Doc primitives in one loop"
)]
pub(crate) fn print(root: Doc<'_>, options: &FormatOptions, line_ending: &str) -> String {
    let mut out = String::with_capacity(1024);
    let mut stack: Vec<Cmd<'_>> = Vec::with_capacity(128);
    let mut line_suffixes: Vec<PendingLineSuffix<'_>> = Vec::new();
    let mut col: usize = 0;

    stack.push(Cmd {
        indent: Indent::default(),
        mode: PrintMode::Break,
        doc: root,
    });

    while let Some(cmd) = stack.pop() {
        // A trailing // belongs to its token, not to the next layout break.
        // Wait through separators so an existing newline is not doubled; use
        // the following token's indentation when the layout supplies no break.
        if !line_suffixes.is_empty()
            && (matches!(cmd.doc, Doc::Text(s) if !s.trim_matches([' ', '\t']).is_empty())
                || matches!(cmd.doc, Doc::TextBlock(_)))
            && pending_line_comment_state(&line_suffixes) == PendingLineComment::Active
        {
            trim_duplicate_space_before_suffix(&mut out, &mut col, &line_suffixes);
            stack.push(cmd);
            stack.push(Cmd {
                doc: Doc::HardLine,
                ..cmd
            });
            flush_line_suffixes(&mut stack, &mut line_suffixes);
            continue;
        }
        match cmd.doc {
            Doc::Empty | Doc::ExpandParent | Doc::Verbatim("") => {}
            Doc::Text(s) => {
                out.push_str(s);
                col += display_width(s);
            }
            Doc::Concat(parts) => {
                for &part in parts.iter().rev() {
                    if !part.is_empty() {
                        stack.push(Cmd {
                            indent: cmd.indent,
                            mode: cmd.mode,
                            doc: part,
                        });
                    }
                }
            }
            Doc::Indent(inner) => {
                stack.push(Cmd {
                    indent: cmd.indent.inc_block(),
                    mode: cmd.mode,
                    doc: *inner,
                });
            }
            Doc::ContinuationIndent(inner) => {
                stack.push(Cmd {
                    indent: cmd.indent.inc_continuation(),
                    mode: cmd.mode,
                    doc: *inner,
                });
            }
            Doc::Group {
                content,
                should_expand,
            } => {
                let pending_comment = pending_line_comment_state(&line_suffixes);
                let next_mode = if !should_expand
                    && fits(
                        Cmd {
                            indent: cmd.indent,
                            mode: PrintMode::Flat,
                            doc: *content,
                        },
                        &stack,
                        options.line_width.saturating_sub(col),
                        pending_comment,
                    ) {
                    PrintMode::Flat
                } else {
                    PrintMode::Break
                };
                stack.push(Cmd {
                    indent: cmd.indent,
                    mode: next_mode,
                    doc: *content,
                });
            }
            Doc::SoftLine => match cmd.mode {
                PrintMode::Flat => {}
                PrintMode::Break => {
                    if line_suffixes.is_empty() {
                        trim_trailing_horizontal_spaces(&mut out);
                        out.push_str(line_ending);
                        cmd.indent.write_to(&mut out, options);
                        col = cmd.indent.columns(options);
                    } else {
                        // Push this SoftLine back, then flush line suffixes before the break.
                        trim_duplicate_space_before_suffix(&mut out, &mut col, &line_suffixes);
                        stack.push(cmd);
                        flush_line_suffixes(&mut stack, &mut line_suffixes);
                    }
                }
            },
            Doc::SoftLineOrSpace => match cmd.mode {
                PrintMode::Flat => {
                    out.push(' ');
                    col += 1;
                }
                PrintMode::Break => {
                    if line_suffixes.is_empty() {
                        trim_trailing_horizontal_spaces(&mut out);
                        out.push_str(line_ending);
                        cmd.indent.write_to(&mut out, options);
                        col = cmd.indent.columns(options);
                    } else {
                        trim_duplicate_space_before_suffix(&mut out, &mut col, &line_suffixes);
                        stack.push(cmd);
                        flush_line_suffixes(&mut stack, &mut line_suffixes);
                    }
                }
            },
            Doc::LineStart
                if line_suffixes.is_empty() && {
                    let before_indent = out.trim_end_matches([' ', '\t']);
                    before_indent.is_empty() || before_indent.ends_with(['\n', '\r'])
                } => {}
            Doc::HardLine | Doc::LineStart => {
                if line_suffixes.is_empty() {
                    trim_trailing_horizontal_spaces(&mut out);
                    out.push_str(line_ending);
                    cmd.indent.write_to(&mut out, options);
                    col = cmd.indent.columns(options);
                } else {
                    trim_duplicate_space_before_suffix(&mut out, &mut col, &line_suffixes);
                    stack.push(cmd);
                    flush_line_suffixes(&mut stack, &mut line_suffixes);
                }
            }
            Doc::EmptyLine => {
                if line_suffixes.is_empty() {
                    trim_trailing_horizontal_spaces(&mut out);
                    out.push_str(line_ending);
                    out.push_str(line_ending);
                    cmd.indent.write_to(&mut out, options);
                    col = cmd.indent.columns(options);
                } else {
                    trim_duplicate_space_before_suffix(&mut out, &mut col, &line_suffixes);
                    stack.push(cmd);
                    flush_line_suffixes(&mut stack, &mut line_suffixes);
                }
            }
            Doc::IfBreak { broken, flat } => {
                let chosen = match cmd.mode {
                    PrintMode::Flat => *flat,
                    PrintMode::Break => *broken,
                };
                stack.push(Cmd {
                    indent: cmd.indent,
                    mode: cmd.mode,
                    doc: chosen,
                });
            }
            Doc::Fill(parts) => {
                handle_fill(
                    parts,
                    cmd.indent,
                    options,
                    col,
                    &mut stack,
                    pending_line_comment_state(&line_suffixes),
                );
            }
            Doc::BestFitting(variants) => {
                if let Some((&last, init)) = variants.split_last() {
                    let remaining = options.line_width.saturating_sub(col);
                    let pending_comment = pending_line_comment_state(&line_suffixes);
                    let mut chosen = last;
                    for &variant in init {
                        let candidate = Cmd {
                            indent: cmd.indent,
                            mode: PrintMode::Flat,
                            doc: variant,
                        };
                        if fits(candidate, &stack, remaining, pending_comment) {
                            chosen = variant;
                            break;
                        }
                    }
                    stack.push(Cmd {
                        indent: cmd.indent,
                        mode: cmd.mode,
                        doc: chosen,
                    });
                }
            }
            Doc::LineSuffix(content) => {
                line_suffixes.push(PendingLineSuffix {
                    cmd: Cmd {
                        indent: cmd.indent,
                        mode: cmd.mode,
                        doc: *content,
                    },
                    kind: LineSuffixKind::Inline,
                });
            }
            Doc::LineCommentSuffix(content) => {
                line_suffixes.push(PendingLineSuffix {
                    cmd: Cmd {
                        indent: cmd.indent,
                        mode: cmd.mode,
                        doc: *content,
                    },
                    kind: LineSuffixKind::LineComment,
                });
            }
            Doc::LineSuffixBoundary => {
                if !line_suffixes.is_empty() {
                    let needs_break = line_suffixes
                        .last()
                        .is_some_and(|s| s.kind == LineSuffixKind::LineComment)
                        && matches!(
                            classify_next_on_stack(&stack),
                            NextAfterFlush::SameLineContent
                        );
                    trim_duplicate_space_before_suffix(&mut out, &mut col, &line_suffixes);
                    if needs_break {
                        stack.push(Cmd {
                            indent: cmd.indent,
                            mode: PrintMode::Break,
                            doc: Doc::HardLine,
                        });
                    }
                    flush_line_suffixes(&mut stack, &mut line_suffixes);
                }
            }
            Doc::VerbatimEof(raw) | Doc::VerbatimEofLine(raw) => {
                if line_suffixes.is_empty() {
                    if matches!(cmd.doc, Doc::VerbatimEofLine(_)) {
                        trim_pending_indent_before_verbatim(&mut out, &mut col);
                    }
                    out.push_str(raw);
                    return out;
                }
                trim_duplicate_space_before_suffix(&mut out, &mut col, &line_suffixes);
                stack.push(cmd);
                if line_suffixes
                    .last()
                    .is_some_and(|s| s.kind == LineSuffixKind::LineComment)
                {
                    stack.push(Cmd {
                        doc: Doc::HardLine,
                        ..cmd
                    });
                }
                flush_line_suffixes(&mut stack, &mut line_suffixes);
            }
            Doc::Verbatim(raw) | Doc::VerbatimLine(raw) => {
                if line_suffixes.is_empty() {
                    if matches!(cmd.doc, Doc::VerbatimLine(_)) {
                        trim_pending_indent_before_verbatim(&mut out, &mut col);
                    }
                    out.push_str(raw);
                    if let Some(last_line) = raw.rsplit(['\n', '\r']).next() {
                        if raw.contains('\n') || raw.contains('\r') {
                            col = display_width(last_line);
                        } else {
                            col += display_width(last_line);
                        }
                    }
                } else {
                    let needs_break = line_suffixes
                        .last()
                        .is_some_and(|s| s.kind == LineSuffixKind::LineComment)
                        && !raw.starts_with(['\n', '\r']);
                    trim_duplicate_space_before_suffix(&mut out, &mut col, &line_suffixes);
                    stack.push(cmd);
                    if needs_break {
                        stack.push(Cmd {
                            indent: cmd.indent,
                            mode: PrintMode::Break,
                            doc: Doc::HardLine,
                        });
                    }
                    flush_line_suffixes(&mut stack, &mut line_suffixes);
                }
            }
            Doc::TextBlock(raw) => {
                let target_indent = cmd.indent.inc_continuation().to_string(options);
                let formatted = reindent_text_block(raw, &target_indent, line_ending);
                if let Some(last_line) = formatted.rsplit('\n').next() {
                    col = display_width(last_line);
                }
                out.push_str(&formatted);
            }
        }

        // Flush any remaining line suffixes when the main stack drains at EOF.
        if stack.is_empty() && !line_suffixes.is_empty() {
            trim_duplicate_space_before_suffix(&mut out, &mut col, &line_suffixes);
            flush_line_suffixes(&mut stack, &mut line_suffixes);
        }
    }

    trim_trailing_horizontal_spaces(&mut out);
    out
}

#[expect(
    clippy::too_many_lines,
    reason = "Wadler-Lindig Fill layout handles single, pair, and trailing-separator cases"
)]
fn handle_fill<'a>(
    parts: &'a [Doc<'a>],
    indent: Indent,
    options: &FormatOptions,
    col: usize,
    stack: &mut Vec<Cmd<'a>>,
    pending_comment: PendingLineComment,
) {
    let Some((&content, rest)) = parts.split_first() else {
        return;
    };
    let remaining = options.line_width.saturating_sub(col);

    let Some((&whitespace, rest_after_ws)) = rest.split_first() else {
        // Single remaining content element.
        let mode = if !content.will_break()
            && fits(
                Cmd {
                    indent,
                    mode: PrintMode::Flat,
                    doc: content,
                },
                &[],
                remaining,
                pending_comment,
            ) {
            PrintMode::Flat
        } else {
            PrintMode::Break
        };
        stack.push(Cmd {
            indent,
            mode,
            doc: content,
        });
        return;
    };

    let content_flat = Cmd {
        indent,
        mode: PrintMode::Flat,
        doc: content,
    };
    let ws_flat = Cmd {
        indent,
        mode: PrintMode::Flat,
        doc: whitespace,
    };

    let content_fits = !content.will_break() && fits(content_flat, &[], remaining, pending_comment);

    if let Some((&next_content, _)) = rest_after_ws.split_first() {
        let next_flat = Cmd {
            indent,
            mode: PrintMode::Flat,
            doc: next_content,
        };
        // Check whether `content + whitespace + next_content` fits flat on this line.
        let pair_fits = content_fits
            && !whitespace.will_break()
            && !next_content.will_break()
            && fits_sequence(&[content_flat, ws_flat, next_flat], remaining);

        if pair_fits {
            stack.push(Cmd {
                indent,
                mode: PrintMode::Break,
                doc: Doc::Fill(rest_after_ws),
            });
            stack.push(ws_flat);
            stack.push(content_flat);
        } else if content_fits {
            stack.push(Cmd {
                indent,
                mode: PrintMode::Break,
                doc: Doc::Fill(rest_after_ws),
            });
            stack.push(Cmd {
                indent,
                mode: PrintMode::Break,
                doc: whitespace,
            });
            stack.push(content_flat);
        } else {
            stack.push(Cmd {
                indent,
                mode: PrintMode::Break,
                doc: Doc::Fill(rest_after_ws),
            });
            stack.push(Cmd {
                indent,
                mode: PrintMode::Break,
                doc: whitespace,
            });
            stack.push(Cmd {
                indent,
                mode: PrintMode::Break,
                doc: content,
            });
        }
    } else {
        // Trailing separator with no next content.
        let ws_mode = if content_fits && !whitespace.will_break() {
            PrintMode::Flat
        } else {
            PrintMode::Break
        };
        stack.push(Cmd {
            indent,
            mode: ws_mode,
            doc: whitespace,
        });
        stack.push(Cmd {
            indent,
            mode: if content_fits {
                PrintMode::Flat
            } else {
                PrintMode::Break
            },
            doc: content,
        });
    }
}

fn pending_line_comment_state(suffixes: &[PendingLineSuffix<'_>]) -> PendingLineComment {
    if suffixes
        .iter()
        .any(|s| s.kind == LineSuffixKind::LineComment)
    {
        PendingLineComment::Active
    } else {
        PendingLineComment::None
    }
}

fn flush_line_suffixes<'a>(stack: &mut Vec<Cmd<'a>>, suffixes: &mut Vec<PendingLineSuffix<'a>>) {
    while let Some(mut suffix) = suffixes.pop() {
        let preceded_by_line_comment = suffixes
            .last()
            .is_some_and(|prev| prev.kind == LineSuffixKind::LineComment);
        if preceded_by_line_comment {
            suffix.cmd.doc = strip_leading_space(suffix.cmd.doc);
        }
        stack.push(suffix.cmd);
        if preceded_by_line_comment {
            stack.push(Cmd {
                indent: suffix.cmd.indent,
                mode: PrintMode::Break,
                doc: Doc::HardLine,
            });
        }
    }
}

fn strip_leading_space(doc: Doc<'_>) -> Doc<'_> {
    match doc {
        Doc::Text(s) => s.strip_prefix(' ').map_or(doc, |rest| {
            if rest.is_empty() {
                Doc::Empty
            } else {
                Doc::Text(rest)
            }
        }),
        Doc::Concat([Doc::Text(" "), rest @ ..]) => match rest {
            [] => Doc::Empty,
            [single] => *single,
            _ => Doc::Concat(rest),
        },
        _ => doc,
    }
}

fn doc_starts_with_horizontal_space(mut doc: Doc<'_>) -> bool {
    loop {
        match doc {
            Doc::Text(s) | Doc::Verbatim(s) => {
                return s.starts_with(' ') || s.starts_with('\t');
            }
            Doc::Concat(parts) | Doc::Fill(parts) => {
                let Some(&first) = parts.iter().find(|p| !p.is_empty()) else {
                    return false;
                };
                doc = first;
            }
            Doc::Indent(inner)
            | Doc::ContinuationIndent(inner)
            | Doc::Group { content: inner, .. }
            | Doc::LineSuffix(inner)
            | Doc::LineCommentSuffix(inner) => {
                doc = *inner;
            }
            _ => return false,
        }
    }
}

/// Removes the formatter's pending indentation when the current output line is
/// whitespace-only, so a verbatim slice can supply its original indentation.
fn trim_pending_indent_before_verbatim(out: &mut String, col: &mut usize) {
    let line_start = out.rfind(['\n', '\r']).map_or(0, |idx| idx + 1);
    if out[line_start..].bytes().all(|b| b == b' ' || b == b'\t') {
        out.truncate(line_start);
        *col = 0;
    }
}

fn trim_duplicate_space_before_suffix(
    out: &mut String,
    col: &mut usize,
    suffixes: &[PendingLineSuffix<'_>],
) {
    let Some(first) = suffixes.first() else {
        return;
    };
    if !doc_starts_with_horizontal_space(first.cmd.doc) {
        return;
    }
    let line_start = out.rfind('\n').map_or(0, |idx| idx + 1);
    let current_line = &out[line_start..];
    if current_line.trim_start_matches([' ', '\t']).is_empty() {
        return;
    }
    let trimmed = trim_trailing_horizontal_spaces(out);
    *col = col.saturating_sub(trimmed);
}

fn classify_next_on_stack(outer_stack: &[Cmd<'_>]) -> NextAfterFlush {
    let mut local: Vec<Cmd<'_>> = Vec::with_capacity(8);
    let mut outer_idx = outer_stack.len();

    while let Some(cmd) = local.pop().or_else(|| {
        if outer_idx > 0 {
            outer_idx -= 1;
            Some(outer_stack[outer_idx])
        } else {
            None
        }
    }) {
        match cmd.doc {
            Doc::Empty
            | Doc::ExpandParent
            | Doc::LineSuffixBoundary
            | Doc::Text("")
            | Doc::Verbatim("") => {}
            Doc::HardLine | Doc::LineStart | Doc::EmptyLine => return NextAfterFlush::LineBreak,
            Doc::SoftLine => {
                if cmd.mode == PrintMode::Break {
                    return NextAfterFlush::LineBreak;
                }
            }
            Doc::SoftLineOrSpace => {
                return match cmd.mode {
                    PrintMode::Break => NextAfterFlush::LineBreak,
                    PrintMode::Flat => NextAfterFlush::SameLineContent,
                };
            }
            Doc::Verbatim(s)
            | Doc::VerbatimLine(s)
            | Doc::VerbatimEof(s)
            | Doc::VerbatimEofLine(s) => {
                if s.starts_with(['\n', '\r']) {
                    return NextAfterFlush::LineBreak;
                }
                return NextAfterFlush::SameLineContent;
            }
            Doc::Concat(parts) => {
                for &part in parts.iter().rev() {
                    if !part.is_empty() {
                        local.push(Cmd {
                            indent: cmd.indent,
                            mode: cmd.mode,
                            doc: part,
                        });
                    }
                }
            }
            Doc::Indent(inner) => {
                local.push(Cmd {
                    indent: cmd.indent.inc_block(),
                    mode: cmd.mode,
                    doc: *inner,
                });
            }
            Doc::ContinuationIndent(inner) => {
                local.push(Cmd {
                    indent: cmd.indent.inc_continuation(),
                    mode: cmd.mode,
                    doc: *inner,
                });
            }
            Doc::IfBreak { broken, flat } => {
                let chosen = match cmd.mode {
                    PrintMode::Flat => *flat,
                    PrintMode::Break => *broken,
                };
                local.push(Cmd {
                    indent: cmd.indent,
                    mode: cmd.mode,
                    doc: chosen,
                });
            }
            Doc::Group {
                content,
                should_expand,
            } if should_expand || content.will_break() => {
                local.push(Cmd {
                    indent: cmd.indent,
                    mode: PrintMode::Break,
                    doc: *content,
                });
            }
            Doc::Text(_)
            | Doc::Group { .. }
            | Doc::Fill(_)
            | Doc::BestFitting(_)
            | Doc::LineSuffix(_)
            | Doc::LineCommentSuffix(_)
            | Doc::TextBlock(_) => return NextAfterFlush::SameLineContent,
        }
    }

    NextAfterFlush::Eof
}

/// Checks whether `first` followed by the remaining `outer_stack` fits within
/// `remaining` columns before hitting a newline.
#[expect(
    clippy::too_many_lines,
    reason = "fits() mirrors every Doc variant over the explicit command stack"
)]
fn fits(
    first: Cmd<'_>,
    outer_stack: &[Cmd<'_>],
    mut remaining: usize,
    mut pending_line_comment: PendingLineComment,
) -> bool {
    let mut local: Vec<Cmd<'_>> = Vec::with_capacity(32);
    local.push(first);
    let mut outer_idx = outer_stack.len();

    while let Some(cmd) = local.pop().or_else(|| {
        if outer_idx > 0 {
            outer_idx -= 1;
            Some(outer_stack[outer_idx])
        } else {
            None
        }
    }) {
        match cmd.doc {
            Doc::Empty | Doc::LineSuffix(_) => {}
            Doc::LineSuffixBoundary => {
                if pending_line_comment == PendingLineComment::Active {
                    return cmd.mode == PrintMode::Break;
                }
            }
            Doc::ExpandParent => {
                if cmd.mode == PrintMode::Flat {
                    return false;
                }
            }
            Doc::LineCommentSuffix(_) => {
                if cmd.mode == PrintMode::Flat {
                    return false;
                }
                pending_line_comment = PendingLineComment::Active;
            }
            Doc::Text(s) => {
                let w = display_width(s);
                if w > remaining {
                    return false;
                }
                remaining -= w;
            }
            Doc::Concat(parts) => {
                for &part in parts.iter().rev() {
                    if !part.is_empty() {
                        local.push(Cmd {
                            indent: cmd.indent,
                            mode: cmd.mode,
                            doc: part,
                        });
                    }
                }
            }
            Doc::Indent(inner) => {
                local.push(Cmd {
                    indent: cmd.indent.inc_block(),
                    mode: cmd.mode,
                    doc: *inner,
                });
            }
            Doc::ContinuationIndent(inner) => {
                local.push(Cmd {
                    indent: cmd.indent.inc_continuation(),
                    mode: cmd.mode,
                    doc: *inner,
                });
            }
            Doc::Group {
                content,
                should_expand,
            } => {
                if should_expand && cmd.mode == PrintMode::Flat {
                    return false;
                }
                local.push(Cmd {
                    indent: cmd.indent,
                    mode: if should_expand {
                        PrintMode::Break
                    } else {
                        cmd.mode
                    },
                    doc: *content,
                });
            }
            Doc::SoftLine => {
                if cmd.mode == PrintMode::Break {
                    return true;
                }
            }
            Doc::SoftLineOrSpace => match cmd.mode {
                PrintMode::Flat => {
                    if remaining == 0 {
                        return false;
                    }
                    remaining -= 1;
                }
                PrintMode::Break => return true,
            },
            Doc::HardLine | Doc::LineStart | Doc::EmptyLine | Doc::TextBlock(_) => {
                return cmd.mode == PrintMode::Break;
            }
            Doc::IfBreak { broken, flat } => {
                let chosen = match cmd.mode {
                    PrintMode::Flat => *flat,
                    PrintMode::Break => *broken,
                };
                local.push(Cmd {
                    indent: cmd.indent,
                    mode: cmd.mode,
                    doc: chosen,
                });
            }
            Doc::Fill(parts) => {
                for &part in parts.iter().rev() {
                    local.push(Cmd {
                        indent: cmd.indent,
                        mode: cmd.mode,
                        doc: part,
                    });
                }
            }
            Doc::BestFitting(variants) => {
                if let Some(&first_var) = variants.first() {
                    local.push(Cmd {
                        indent: cmd.indent,
                        mode: cmd.mode,
                        doc: first_var,
                    });
                }
            }
            Doc::Verbatim(s)
            | Doc::VerbatimLine(s)
            | Doc::VerbatimEof(s)
            | Doc::VerbatimEofLine(s) => {
                if s.is_empty() {
                    continue;
                }
                if pending_line_comment == PendingLineComment::Active {
                    return cmd.mode == PrintMode::Break;
                }
                if let Some(first_line) = s.split(['\n', '\r']).next() {
                    let w = display_width(first_line);
                    if w > remaining {
                        return false;
                    }
                    if s.contains('\n') || s.contains('\r') {
                        return cmd.mode == PrintMode::Break;
                    }
                    remaining -= w;
                }
            }
        }
    }

    true
}

fn fits_sequence(cmds: &[Cmd<'_>], mut remaining: usize) -> bool {
    let mut local: Vec<Cmd<'_>> = cmds.iter().rev().copied().collect();
    while let Some(cmd) = local.pop() {
        match cmd.doc {
            Doc::Empty | Doc::LineSuffix(_) | Doc::LineSuffixBoundary | Doc::SoftLine => {}
            Doc::ExpandParent
            | Doc::HardLine
            | Doc::LineStart
            | Doc::EmptyLine
            | Doc::TextBlock(_)
            | Doc::LineCommentSuffix(_) => {
                return false;
            }
            Doc::Text(s) => {
                let w = display_width(s);
                if w > remaining {
                    return false;
                }
                remaining -= w;
            }
            Doc::Concat(parts) | Doc::Fill(parts) => {
                for &part in parts.iter().rev() {
                    if !part.is_empty() {
                        local.push(Cmd {
                            indent: cmd.indent,
                            mode: PrintMode::Flat,
                            doc: part,
                        });
                    }
                }
            }
            Doc::Indent(inner)
            | Doc::ContinuationIndent(inner)
            | Doc::Group { content: inner, .. } => {
                local.push(Cmd {
                    indent: cmd.indent,
                    mode: PrintMode::Flat,
                    doc: *inner,
                });
            }
            Doc::SoftLineOrSpace => {
                if remaining == 0 {
                    return false;
                }
                remaining -= 1;
            }
            Doc::IfBreak { flat, .. } => {
                local.push(Cmd {
                    indent: cmd.indent,
                    mode: PrintMode::Flat,
                    doc: *flat,
                });
            }
            Doc::BestFitting(variants) => {
                if let Some(&first) = variants.first() {
                    local.push(Cmd {
                        indent: cmd.indent,
                        mode: PrintMode::Flat,
                        doc: first,
                    });
                }
            }
            Doc::Verbatim(s)
            | Doc::VerbatimLine(s)
            | Doc::VerbatimEof(s)
            | Doc::VerbatimEofLine(s) => {
                if s.contains('\n') || s.contains('\r') {
                    return false;
                }
                let w = display_width(s);
                if w > remaining {
                    return false;
                }
                remaining -= w;
            }
        }
    }
    true
}

#[inline]
fn display_width(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        UnicodeWidthStr::width(s)
    }
}

fn trim_trailing_horizontal_spaces(out: &mut String) -> usize {
    let mut removed = 0;
    while out.ends_with(' ') || out.ends_with('\t') {
        out.pop();
        removed += 1;
    }
    removed
}

#[cfg(test)]
mod tests {
    use bumpalo::Bump;

    use super::*;
    use crate::doc::DocBuilder;

    #[test]
    fn fill_packs_items_greedily_per_line() {
        let arena = Bump::new();
        let b = DocBuilder::new(&arena);
        let doc = b.fill([
            b.text("alpha,"),
            b.soft_line_or_space(),
            b.text("beta,"),
            b.soft_line_or_space(),
            b.text("gamma,"),
            b.soft_line_or_space(),
            b.text("delta"),
        ]);
        let opts = FormatOptions {
            line_width: 14,
            ..FormatOptions::default()
        };
        let out = print(doc, &opts, "\n");
        assert_eq!(out, "alpha, beta,\ngamma, delta");
    }

    #[test]
    fn best_fitting_selects_first_variant_that_fits() {
        let arena = Bump::new();
        let b = DocBuilder::new(&arena);
        let doc = b.best_fitting([
            b.text("this_is_a_very_long_single_line_variant"),
            b.concat([
                b.text("short_line_1"),
                b.hard_line(),
                b.text("short_line_2"),
            ]),
        ]);
        let mut opts = FormatOptions {
            line_width: 20,
            ..FormatOptions::default()
        };
        let out = print(doc, &opts, "\n");
        assert_eq!(out, "short_line_1\nshort_line_2");

        opts.line_width = 80;
        let out_wide = print(doc, &opts, "\n");
        assert_eq!(out_wide, "this_is_a_very_long_single_line_variant");
    }

    #[test]
    fn line_suffix_flushes_trailing_comment_before_newline() {
        let arena = Bump::new();
        let b = DocBuilder::new(&arena);
        let doc = b.group(b.concat([
            b.text("foo("),
            b.indent(b.concat([
                b.soft_line(),
                b.text("a,"),
                b.line_suffix(b.text(" // first")),
                b.expand_parent(),
                b.soft_line_or_space(),
                b.text("b"),
            ])),
            b.soft_line(),
            b.text(")"),
        ]));
        let opts = FormatOptions::default();
        let out = print(doc, &opts, "\n");
        assert_eq!(out, "foo(\n  a, // first\n  b\n)");
    }

    #[test]
    fn line_comment_suffix_flushed_before_verbatim_terminates_line_and_restores_indent() {
        let arena = Bump::new();
        let b = DocBuilder::new(&arena);
        let doc = b.indent(b.concat([
            b.hard_line(),
            b.text("return"),
            b.line_comment_suffix(b.concat([b.space(), b.text("// @formatter:off")])),
            b.expand_parent(),
            b.space(),
            b.verbatim("(   1   )"),
            b.text(";"),
        ]));
        let opts = FormatOptions::default();

        assert_eq!(
            print(doc, &opts, "\n"),
            "\n  return // @formatter:off\n  (   1   );"
        );
        assert_eq!(
            print(doc, &opts, "\r\n"),
            "\r\n  return // @formatter:off\r\n  (   1   );"
        );
    }

    #[test]
    fn line_comment_suffix_before_verbatim_starting_with_newline_does_not_double_break() {
        let arena = Bump::new();
        let b = DocBuilder::new(&arena);
        let doc = b.concat([
            b.text("return"),
            b.line_comment_suffix(b.text(" // off")),
            b.verbatim("\n(   1   );"),
        ]);
        let opts = FormatOptions::default();
        assert_eq!(print(doc, &opts, "\n"), "return // off\n(   1   );");
    }

    #[test]
    fn inline_line_suffix_before_verbatim_and_boundary_does_not_inject_newline() {
        let arena = Bump::new();
        let b = DocBuilder::new(&arena);
        let opts = FormatOptions::default();

        let with_verbatim = b.concat([
            b.text("return"),
            b.line_suffix(b.text(" /* note */")),
            b.space(),
            b.verbatim("(   1   )"),
        ]);
        assert_eq!(
            print(with_verbatim, &opts, "\n"),
            "return /* note */(   1   )"
        );

        let with_boundary = b.concat([
            b.text("a"),
            b.line_suffix(b.text(" /* note */")),
            b.line_suffix_boundary(),
            b.text(" b"),
        ]);
        assert_eq!(print(with_boundary, &opts, "\n"), "a /* note */ b");
    }

    #[test]
    fn line_comment_suffix_with_existing_hard_line_or_eof_does_not_duplicate_newline() {
        let arena = Bump::new();
        let b = DocBuilder::new(&arena);
        let opts = FormatOptions::default();

        // Explicit boundary immediately before an existing HardLine: strictly one newline.
        let before_hard_line = b.indent(b.concat([
            b.hard_line(),
            b.text("a"),
            b.line_comment_suffix(b.text(" // note")),
            b.line_suffix_boundary(),
            b.hard_line(),
            b.text("b"),
        ]));
        assert_eq!(print(before_hard_line, &opts, "\n"), "\n  a // note\n  b");

        // Boundary at EOF: no trailing newline synthesized.
        let boundary_at_eof = b.concat([
            b.text("a"),
            b.line_comment_suffix(b.text(" // eof")),
            b.line_suffix_boundary(),
        ]);
        assert_eq!(print(boundary_at_eof, &opts, "\n"), "a // eof");

        // Plain pending comment at EOF: no trailing newline synthesized.
        let plain_eof = b.concat([b.text("a"), b.line_comment_suffix(b.text(" // eof"))]);
        assert_eq!(print(plain_eof, &opts, "\n"), "a // eof");
    }

    #[test]
    fn boundary_and_verbatim_without_pending_suffix_emit_no_extra_newline() {
        let arena = Bump::new();
        let b = DocBuilder::new(&arena);
        let opts = FormatOptions::default();

        let boundary_only = b.concat([b.text("a"), b.line_suffix_boundary(), b.text("b")]);
        assert_eq!(print(boundary_only, &opts, "\n"), "ab");

        let verbatim_only = b.concat([b.text("return "), b.verbatim("(   1   )"), b.text(";")]);
        assert_eq!(print(verbatim_only, &opts, "\n"), "return (   1   );");
    }

    #[test]
    fn line_comment_suffix_boundary_before_same_line_text_and_fits_semantics() {
        let arena = Bump::new();
        let b = DocBuilder::new(&arena);
        let opts = FormatOptions {
            line_width: 20,
            ..FormatOptions::default()
        };

        // Explicit boundary before same-line text emits one newline and restores indent.
        let boundary_before_text = b.indent(b.concat([
            b.hard_line(),
            b.text("a"),
            b.line_comment_suffix(b.text(" // c")),
            b.line_suffix_boundary(),
            b.text("b"),
        ]));
        assert_eq!(print(boundary_before_text, &opts, "\n"), "\n  a // c\n  b");

        // will_break distinguishes line-terminating comment suffixes from single-line suffixes.
        assert!(b.line_comment_suffix(b.text(" // c")).will_break());
        assert!(!b.line_suffix(b.text(" /* c */")).will_break());

        // Group containing LineCommentSuffix breaks even without explicit ExpandParent.
        let group_with_comment = b.group(b.concat([
            b.text("f("),
            b.indent(b.concat([
                b.soft_line(),
                b.text("a,"),
                b.line_comment_suffix(b.text(" // c")),
                b.soft_line_or_space(),
                b.text("b"),
            ])),
            b.soft_line(),
            b.text(")"),
        ]));
        assert_eq!(
            print(group_with_comment, &opts, "\n"),
            "f(\n  a, // c\n  b\n)"
        );

        // Group before a LineCommentSuffix + LineSuffixBoundary stays flat even if the
        // text after the boundary exceeds line_width, because fits() knows a break follows.
        let group_before_boundary = b.concat([
            b.group(b.concat([
                b.text("f("),
                b.soft_line(),
                b.text("a"),
                b.soft_line(),
                b.text(")"),
            ])),
            b.line_comment_suffix(b.text(" // c")),
            b.line_suffix_boundary(),
            b.text("this_next_line_token_exceeds_twenty_columns"),
        ]);
        assert_eq!(
            print(group_before_boundary, &opts, "\n"),
            "f(a) // c\nthis_next_line_token_exceeds_twenty_columns"
        );

        // Two pending line-comment suffixes flushed together never merge into one comment.
        let two_pending = b.indent(b.concat([
            b.hard_line(),
            b.text("x"),
            b.line_comment_suffix(b.concat([b.space(), b.text("// first")])),
            b.line_comment_suffix(b.concat([b.space(), b.text("// second")])),
            b.hard_line(),
            b.text("y"),
        ]));
        assert_eq!(
            print(two_pending, &opts, "\n"),
            "\n  x // first\n  // second\n  y"
        );
    }
}
