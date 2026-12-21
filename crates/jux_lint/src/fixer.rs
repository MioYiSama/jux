//! Atomic, conflict-free fix selection with syntax regression protection.

use crate::engine::{LintEngine, LintSession};
use jux_base::FileId;
use jux_diagnostics::{Applicability, CodeFix, Diagnostic, TextEdit, apply_text_edits};
use jux_syntax::{Parse, ParseMode, parse_with_cache};

/// Controls which automatic fixes may be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixPolicy {
    /// Apply only semantics-preserving fixes.
    SafeOnly,
    /// Also apply fixes that may alter semantics.
    IncludeUnsafe,
}
/// Rewritten source and diagnostics remaining after fixing.
#[derive(Debug, Clone)]
pub struct FixResult {
    /// Final source text.
    pub source: String,
    /// Diagnostics on the final source.
    pub diagnostics: Vec<Diagnostic>,
}
fn conflicts(a: &TextEdit, b: &TextEdit) -> bool {
    let (a1, a2) = (a.range.start(), a.range.end());
    let (b1, b2) = (b.range.start(), b.range.end());
    if a1 == a2 || b1 == b2 {
        a1 <= b2 && b1 <= a2
    } else {
        a1 < b2 && b1 < a2
    }
}
fn eligible(fix: &CodeFix, policy: FixPolicy, file: FileId) -> bool {
    (fix.applicability == Applicability::Safe
        || (policy == FixPolicy::IncludeUnsafe && fix.applicability == Applicability::Unsafe))
        && !fix.edits.is_empty()
        && fix.edits.iter().all(|e| e.file_id == file)
}
fn candidate(
    source: &str,
    edits: &[TextEdit],
    baseline: usize,
    session: &mut LintSession,
) -> Option<(String, Parse)> {
    let result = apply_text_edits(source, edits).ok()?;
    let parsed = parse_with_cache(&result, ParseMode::Full, &mut session.cache);
    (parsed.errors().len() <= baseline).then_some((result, parsed))
}
fn error_counts(diagnostics: &[Diagnostic]) -> (usize, usize) {
    let mut syntax = 0;
    let mut semantic = 0;
    for diagnostic in diagnostics
        .iter()
        .filter(|d| d.severity == jux_diagnostics::Severity::Error)
    {
        if diagnostic.code.as_str().starts_with("syntax/") {
            syntax += 1;
        } else {
            semantic += 1;
        }
    }
    (syntax, semantic)
}

fn improves_counts(candidate: (usize, usize), best: (usize, usize)) -> bool {
    candidate.0 < best.0 || (candidate.0 == best.0 && candidate.1 < best.1)
}

fn improves_parse(errors: usize, best_errors: usize) -> bool {
    errors < best_errors
}

fn semantic_diagnostics(
    engine: &LintEngine,
    host: &jux_sema::AnalysisHost,
    file: FileId,
) -> (String, Vec<Diagnostic>) {
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let source = session.text(file).to_owned();
    let report = session.check_file(file);
    let mut diagnostics: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| {
            !crate::rule::rules().iter().any(|meta| {
                meta.tier == crate::rule::RuleTier::Semantic
                    && meta.code == diagnostic.code.as_str()
            })
        })
        .cloned()
        .collect();
    diagnostics.extend(engine.lint_with_semantic(&report, &source, file));
    diagnostics.extend(crate::tier2::lint_semantic(
        &report,
        &source,
        &engine.config,
    ));
    diagnostics
        .sort_by(|a, b| (a.primary_span.range, &a.code).cmp(&(b.primary_span.range, &b.code)));
    (source, diagnostics)
}

impl LintEngine {
    /// Applies semantic and syntax fixes, retaining only revisions without additional errors.
    ///
    /// The host is updated to the final accepted revision, with at most ten rounds.
    pub fn fix_with_sema(
        &self,
        host: &mut jux_sema::AnalysisHost,
        file_id: FileId,
        policy: FixPolicy,
    ) -> FixResult {
        let (mut source, mut diagnostics) = semantic_diagnostics(self, host, file_id);
        for _ in 0..10 {
            let baseline = error_counts(&diagnostics);
            let mut candidates: Vec<_> = diagnostics
                .iter()
                .flat_map(|d| {
                    d.fixes
                        .iter()
                        .filter(move |f| eligible(f, policy, file_id))
                        .map(move |f| (d.code.as_str(), f))
                })
                .collect();
            candidates
                .sort_by_key(|(code, fix)| (fix.edits.iter().map(|e| e.edit.range).min(), *code));
            let mut selected: Vec<Vec<TextEdit>> = Vec::new();
            let mut all = Vec::new();
            for (_, fix) in candidates {
                let edits: Vec<_> = fix.edits.iter().map(|e| e.edit.clone()).collect();
                if edits.iter().enumerate().any(|(i, edit)| {
                    all.iter()
                        .chain(edits[..i].iter())
                        .any(|other| conflicts(edit, other))
                }) {
                    continue;
                }
                all.extend(edits.iter().cloned());
                selected.push(edits);
            }
            if all.is_empty() {
                break;
            }
            let mut accepted = Vec::new();
            let mut best = None;
            let mut best_counts = baseline;
            for edits in std::iter::once(all).chain(selected) {
                let old_len = accepted.len();
                if old_len != 0
                    && edits
                        .iter()
                        .any(|edit| accepted.iter().any(|other| conflicts(edit, other)))
                {
                    continue;
                }
                accepted.extend(edits);
                let Ok(next) = apply_text_edits(&source, &accepted) else {
                    accepted.truncate(old_len);
                    continue;
                };
                if next == source {
                    accepted.truncate(old_len);
                    continue;
                }
                host.update_file(file_id, std::sync::Arc::from(next.as_str()));
                let result = semantic_diagnostics(self, host, file_id);
                let counts = error_counts(&result.1);
                let no_worse = counts.0 <= baseline.0 && counts.1 <= baseline.1;
                if no_worse {
                    if best.is_none() || improves_counts(counts, best_counts) {
                        best_counts = counts;
                        best = Some(result);
                        if old_len == 0 && accepted.len() > 1 {
                            break;
                        }
                    }
                } else {
                    accepted.truncate(old_len);
                }
            }
            if let Some((next, remaining)) = best {
                host.update_file(file_id, std::sync::Arc::from(next.as_str()));
                source = next;
                diagnostics = remaining;
            } else {
                host.update_file(file_id, std::sync::Arc::from(source.as_str()));
                break;
            }
        }
        FixResult {
            source,
            diagnostics,
        }
    }

    /// Applies compatible fixes for at most ten rounds and reports remaining diagnostics.
    pub fn fix(
        &self,
        session: &mut LintSession,
        file_id: FileId,
        source: &str,
        policy: FixPolicy,
    ) -> FixResult {
        let mut source = source.to_owned();
        let mut parsed = parse_with_cache(&source, ParseMode::Full, &mut session.cache);
        for _ in 0..10 {
            let diagnostics = self.lint_parsed(file_id, &source, &parsed);
            let mut candidates: Vec<(&str, &CodeFix)> = diagnostics
                .iter()
                .flat_map(|d| {
                    d.fixes
                        .iter()
                        .filter(move |f| eligible(f, policy, file_id))
                        .map(move |f| (d.code.as_ref(), f))
                })
                .collect();
            candidates.sort_by_key(|(code, fix)| {
                let range = fix.edits.iter().map(|e| e.edit.range).min();
                (range, *code)
            });
            let mut selected: Vec<Vec<TextEdit>> = Vec::new();
            let mut all: Vec<TextEdit> = Vec::new();
            for (_, fix) in candidates {
                let edits: Vec<TextEdit> = fix.edits.iter().map(|e| e.edit.clone()).collect();
                if edits.iter().enumerate().any(|(i, edit)| {
                    all.iter()
                        .chain(edits[..i].iter())
                        .any(|other| conflicts(edit, other))
                }) {
                    continue;
                }
                all.extend(edits.iter().cloned());
                selected.push(edits);
            }
            if all.is_empty() {
                return FixResult {
                    source,
                    diagnostics,
                };
            }
            let baseline = parsed.errors().len();
            let mut best = candidate(&source, &all, baseline, session);
            let mut best_errors = best
                .as_ref()
                .map_or(usize::MAX, |value| value.1.errors().len());
            let mut accepted = Vec::new();
            for edits in selected {
                let old_len = accepted.len();
                accepted.extend(edits);
                if let Some(next) = candidate(&source, &accepted, baseline, session) {
                    let errors = next.1.errors().len();
                    if improves_parse(errors, best_errors) {
                        best_errors = errors;
                        best = Some(next);
                    }
                } else {
                    accepted.truncate(old_len);
                }
            }
            let next = best;
            let Some((next, next_parsed)) = next else {
                return FixResult {
                    source,
                    diagnostics,
                };
            };
            if next == source {
                return FixResult {
                    source,
                    diagnostics,
                };
            }
            source = next;
            parsed = next_parsed;
        }
        let diagnostics = self.lint_parsed(file_id, &source, &parsed);
        FixResult {
            source,
            diagnostics,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_selection_keeps_first_strictly_best_counts() {
        let baseline = (1, 1);
        let mut best = None;
        let mut best_counts = baseline;
        for counts in [(0, 0), (1, 1), (0, 0)] {
            let no_worse = counts.0 <= baseline.0 && counts.1 <= baseline.1;
            if no_worse && (best.is_none() || improves_counts(counts, best_counts)) {
                best_counts = counts;
                best = Some(counts);
            }
        }
        assert_eq!(best, Some((0, 0)));
    }

    #[test]
    fn parse_selection_keeps_first_strictly_best_count() {
        let mut best_errors = usize::MAX;
        let mut chosen = None;
        for (candidate, errors) in [(0, 1), (1, 0), (2, 1)] {
            if improves_parse(errors, best_errors) {
                best_errors = errors;
                chosen = Some(candidate);
            }
        }
        assert_eq!(chosen, Some(1));
        assert_eq!(best_errors, 0);
    }
}
