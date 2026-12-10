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

/// Renders a [`Doc`] tree into a UTF-8 [`String`] using the Wadler–Lindig algorithm.
#[expect(
    clippy::too_many_lines,
    reason = "explicit-stack Wadler-Lindig state machine dispatches all Doc primitives in one loop"
)]
pub(crate) fn print(root: Doc<'_>, options: &FormatOptions, line_ending: &str) -> String {
    let mut out = String::with_capacity(1024);
    let mut stack: Vec<Cmd<'_>> = Vec::with_capacity(128);
    let mut line_suffixes: Vec<Cmd<'_>> = Vec::new();
    let mut col: usize = 0;

    stack.push(Cmd {
        indent: Indent::default(),
        mode: PrintMode::Break,
        doc: root,
    });

    while let Some(cmd) = stack.pop() {
        match cmd.doc {
            Doc::Empty | Doc::ExpandParent => {}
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
                let next_mode = if !should_expand
                    && fits(
                        Cmd {
                            indent: cmd.indent,
                            mode: PrintMode::Flat,
                            doc: *content,
                        },
                        &stack,
                        options.line_width.saturating_sub(col),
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
                        stack.push(cmd);
                        flush_line_suffixes(&mut stack, &mut line_suffixes);
                    }
                }
            },
            Doc::HardLine => {
                if line_suffixes.is_empty() {
                    trim_trailing_horizontal_spaces(&mut out);
                    out.push_str(line_ending);
                    cmd.indent.write_to(&mut out, options);
                    col = cmd.indent.columns(options);
                } else {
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
                handle_fill(parts, cmd.indent, options, col, &mut stack);
            }
            Doc::BestFitting(variants) => {
                if let Some((&last, init)) = variants.split_last() {
                    let remaining = options.line_width.saturating_sub(col);
                    let mut chosen = last;
                    for &variant in init {
                        let candidate = Cmd {
                            indent: cmd.indent,
                            mode: PrintMode::Flat,
                            doc: variant,
                        };
                        if fits(candidate, &stack, remaining) {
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
                line_suffixes.push(Cmd {
                    indent: cmd.indent,
                    mode: cmd.mode,
                    doc: *content,
                });
            }
            Doc::LineSuffixBoundary => {
                if !line_suffixes.is_empty() {
                    flush_line_suffixes(&mut stack, &mut line_suffixes);
                }
            }
            Doc::Verbatim(raw) => {
                if !line_suffixes.is_empty() {
                    stack.push(cmd);
                    flush_line_suffixes(&mut stack, &mut line_suffixes);
                    continue;
                }
                out.push_str(raw);
                if let Some(last_line) = raw.rsplit(['\n', '\r']).next() {
                    if raw.contains('\n') || raw.contains('\r') {
                        col = display_width(last_line);
                    } else {
                        col += display_width(last_line);
                    }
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

    let content_fits = !content.will_break() && fits(content_flat, &[], remaining);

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

fn flush_line_suffixes<'a>(stack: &mut Vec<Cmd<'a>>, suffixes: &mut Vec<Cmd<'a>>) {
    for suffix in suffixes.drain(..).rev() {
        stack.push(suffix);
    }
}

/// Checks whether `first` followed by the remaining `outer_stack` fits within
/// `remaining` columns before hitting a newline.
#[expect(
    clippy::too_many_lines,
    reason = "fits() mirrors every Doc variant over the explicit command stack"
)]
fn fits(first: Cmd<'_>, outer_stack: &[Cmd<'_>], mut remaining: usize) -> bool {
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
            Doc::Empty | Doc::LineSuffix(_) | Doc::LineSuffixBoundary => {}
            Doc::ExpandParent => {
                if cmd.mode == PrintMode::Flat {
                    return false;
                }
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
            Doc::HardLine | Doc::EmptyLine | Doc::TextBlock(_) => {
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
            Doc::Verbatim(s) => {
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
            Doc::ExpandParent | Doc::HardLine | Doc::EmptyLine | Doc::TextBlock(_) => {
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
            Doc::Verbatim(s) => {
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

fn trim_trailing_horizontal_spaces(out: &mut String) {
    while out.ends_with(' ') || out.ends_with('\t') {
        out.pop();
    }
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
}
