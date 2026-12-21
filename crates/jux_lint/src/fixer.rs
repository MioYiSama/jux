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
    /// Number of code fixes adopted by the final revision.
    pub applied_fixes: usize,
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

fn no_worse_counts(candidate: (usize, usize), baseline: (usize, usize)) -> bool {
    candidate.0 <= baseline.0 && candidate.1 <= baseline.1
}

fn improves_parse(errors: usize, best_errors: usize) -> bool {
    errors < best_errors
}

fn break_after_full_candidate<E, M>(first_candidate: bool, _metric: M, accepted: &[E]) -> bool {
    first_candidate && accepted.len() > 1
}

fn stop_at_zero_errors<E>(_first_candidate: bool, errors: usize, _accepted: &[E]) -> bool {
    errors == 0
}

#[expect(
    clippy::too_many_arguments,
    reason = "selection keeps its policy closures beside the candidate data"
)]
fn select_best<E, T, M: Copy>(
    baseline: M,
    initial: Option<(T, M, usize)>,
    candidates: impl IntoIterator<Item = (Vec<E>, usize)>,
    mut can_extend: impl FnMut(&[E], &[E]) -> bool,
    mut evaluate: impl FnMut(&[E]) -> Option<(T, M)>,
    no_worse: impl Fn(M, M) -> bool,
    improves: impl Fn(M, M) -> bool,
    should_break: impl Fn(bool, M, &[E]) -> bool,
) -> Option<(T, usize)> {
    let mut accepted: Vec<E> = Vec::new();
    let (mut best, mut best_metric) = match initial {
        Some((value, metric, groups)) => (Some((value, groups)), Some(metric)),
        None => (None, None),
    };
    let mut applied_fixes = 0usize;
    if let Some(metric) = best_metric
        && should_break(true, metric, &accepted)
    {
        return best;
    }
    for (edits, groups) in candidates {
        let old_len = accepted.len();
        if old_len != 0 && !can_extend(&accepted, &edits) {
            continue;
        }
        accepted.extend(edits);
        let Some((value, metric)) = evaluate(&accepted) else {
            accepted.truncate(old_len);
            continue;
        };
        if !no_worse(metric, baseline) {
            accepted.truncate(old_len);
            continue;
        }
        applied_fixes += groups;
        if best_metric.is_none_or(|best| improves(metric, best)) {
            best_metric = Some(metric);
            best = Some((value, applied_fixes));
            if should_break(old_len == 0, metric, &accepted) {
                break;
            }
        }
    }
    best
}

fn semantic_diagnostics(
    engine: &LintEngine,
    host: &jux_sema::AnalysisHost,
    file: FileId,
) -> (String, Vec<Diagnostic>) {
    let snapshot = host.snapshot();
    let session = snapshot.session();
    let source = session.text(file).to_owned();
    let diagnostics =
        crate::check_session_diagnostics(&session, file, engine, crate::UsageScope::File);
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
        let mut applied_fixes = 0;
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
            let full_groups = selected.len();
            let best = select_best(
                baseline,
                None,
                std::iter::once((all, full_groups))
                    .chain(selected.into_iter().map(|edits| (edits, 1))),
                |accepted, edits| {
                    !edits
                        .iter()
                        .any(|edit| accepted.iter().any(|other| conflicts(edit, other)))
                },
                |accepted| {
                    let next = apply_text_edits(&source, accepted).ok()?;
                    if next == source {
                        return None;
                    }
                    host.update_file(file_id, std::sync::Arc::from(next.as_str()));
                    let result = semantic_diagnostics(self, host, file_id);
                    let counts = error_counts(&result.1);
                    Some((result, counts))
                },
                no_worse_counts,
                improves_counts,
                break_after_full_candidate,
            );
            if let Some(((next, remaining), fixes)) = best {
                let changed = next != source;
                host.update_file(file_id, std::sync::Arc::from(next.as_str()));
                source = next;
                diagnostics = remaining;
                if changed {
                    applied_fixes += fixes;
                }
            } else {
                host.update_file(file_id, std::sync::Arc::from(source.as_str()));
                break;
            }
        }
        FixResult {
            source,
            diagnostics,
            applied_fixes,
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
        let mut applied_fixes = 0;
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
                    applied_fixes,
                };
            }
            let full_groups = selected.len();
            let baseline = parsed.errors().len();
            let initial = candidate(&source, &all, baseline, session).map(|value| {
                let errors = value.1.errors().len();
                (value, errors, full_groups)
            });
            let next = select_best(
                baseline,
                initial,
                selected.into_iter().map(|edits| (edits, 1)),
                |_, _| true,
                |accepted| {
                    candidate(&source, accepted, baseline, session).map(|value| {
                        let errors = value.1.errors().len();
                        (value, errors)
                    })
                },
                |errors, baseline| errors <= baseline,
                improves_parse,
                stop_at_zero_errors,
            );
            let Some(((next, next_parsed), fixes)) = next else {
                return FixResult {
                    source,
                    diagnostics,
                    applied_fixes,
                };
            };
            if next == source {
                return FixResult {
                    source,
                    diagnostics,
                    applied_fixes,
                };
            }
            source = next;
            parsed = next_parsed;
            applied_fixes += fixes;
        }
        let diagnostics = self.lint_parsed(file_id, &source, &parsed);
        FixResult {
            source,
            diagnostics,
            applied_fixes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Metric = (usize, usize);

    #[test]
    fn selection_keeps_first_strictly_best_counts() {
        let metrics = [(0usize, 1usize), (1, 1), (0, 1)];
        let mut next_metric = metrics.into_iter();
        let best = select_best(
            (1, 1),
            None::<(usize, Metric, usize)>,
            [(vec![1], 1), (vec![2], 1), (vec![3], 1)],
            |_, _| true,
            |accepted| {
                let metric = next_metric.next().expect("metric per candidate");
                Some((*accepted.last().expect("accepted edit"), metric))
            },
            no_worse_counts,
            improves_counts,
            |_, _, _| false,
        );
        assert_eq!(best, Some((1, 1)));
    }

    #[test]
    fn selection_truncates_rejected_candidates() {
        let metrics = [
            Some((0usize, 0usize)),
            Some((0, 2)),
            None,
            Some((0, 1)),
            Some((0, 0)),
        ];
        let mut next_metric = metrics.into_iter();
        let mut seen = Vec::new();
        let best = select_best(
            (1, 1),
            None::<(usize, Metric, usize)>,
            [
                (vec![1], 1),
                (vec![2], 1),
                (vec![3], 1),
                (vec![4], 1),
                (vec![5], 1),
            ],
            |_, _| true,
            |accepted| {
                seen.push(accepted.to_vec());
                let metric = next_metric.next().expect("metric per candidate")?;
                Some((*accepted.last().expect("accepted edit"), metric))
            },
            no_worse_counts,
            improves_counts,
            |_, _, _| false,
        );
        assert_eq!(best, Some((1, 1)));
        assert_eq!(
            seen,
            [vec![1], vec![1, 2], vec![1, 3], vec![1, 4], vec![1, 4, 5],]
        );
    }

    #[test]
    fn selection_counts_groups_once_and_snapshots_only_improvements() {
        let metrics = [
            Some((1usize, 0usize)),
            Some((1, 0)),
            Some((0, 2)),
            Some((0, 1)),
            Some((0, 0)),
            Some((1, 1)),
        ];
        let mut next_metric = metrics.into_iter();
        let best = select_best(
            (1, 1),
            None::<(usize, Metric, usize)>,
            [
                (vec![1, 2], 1),
                (vec![3], 1),
                (vec![4], 1),
                (vec![5, 6], 2),
                (vec![7], 1),
                (vec![8], 3),
            ],
            |_, _| true,
            |accepted| {
                let metric = next_metric.next().expect("metric per candidate")?;
                Some((*accepted.last().expect("accepted edit"), metric))
            },
            no_worse_counts,
            improves_counts,
            |_, _, _| false,
        );
        assert_eq!(best, Some((7, 5)));
    }

    #[test]
    fn selection_breaks_after_accepted_full_candidate() {
        let mut seen = Vec::new();
        let best = select_best(
            (1, 1),
            None::<(usize, Metric, usize)>,
            [(vec![1, 2], 1), (vec![3, 4], 1)],
            |_, _| true,
            |accepted| {
                seen.push(accepted.to_vec());
                Some((accepted[0], (0, 0)))
            },
            no_worse_counts,
            improves_counts,
            break_after_full_candidate,
        );
        assert_eq!(best, Some((1, 1)));
        assert_eq!(seen, [vec![1, 2]]);

        let mut seen = Vec::new();
        let best = select_best(
            (1, 1),
            None::<(usize, Metric, usize)>,
            [(vec![1], 1), (vec![2], 1)],
            |_, _| true,
            |accepted| {
                seen.push(accepted.to_vec());
                Some((accepted[0], (0, 0)))
            },
            no_worse_counts,
            improves_counts,
            break_after_full_candidate,
        );
        assert_eq!(best, Some((1, 1)));
        assert_eq!(seen, [vec![1], vec![1, 2]]);
    }

    #[test]
    fn selection_respects_initial_parse_candidate() {
        let best = select_best(
            0usize,
            Some((99usize, 0usize, 7usize)),
            [(vec![1], 1), (vec![2], 1)],
            |_, _| true,
            |accepted| Some((*accepted.last().expect("accepted edit"), 0usize)),
            |errors, baseline| errors <= baseline,
            improves_parse,
            |_, _, _| false,
        );
        assert_eq!(best, Some((99, 7)));

        let mut errors = [1usize, 0, 1].into_iter();
        let best = select_best(
            1usize,
            None::<(usize, usize, usize)>,
            [(vec![1], 1), (vec![2], 1), (vec![3], 1)],
            |_, _| true,
            |accepted| {
                Some((
                    *accepted.last().expect("accepted edit"),
                    errors.next().expect("errors per candidate"),
                ))
            },
            |errors, baseline| errors <= baseline,
            improves_parse,
            |_, _, _| false,
        );
        assert_eq!(best, Some((2, 2)));
    }

    #[test]
    fn syntax_selection_stops_evaluating_after_zero_errors() {
        let mut evaluations = 0;
        let best = select_best(
            0usize,
            Some((0usize, 0usize, 4usize)),
            [(vec![1], 1), (vec![2], 1)],
            |_, _| true,
            |accepted| {
                evaluations += 1;
                Some((*accepted.last().expect("accepted edit"), 0usize))
            },
            |errors, baseline| errors <= baseline,
            improves_parse,
            stop_at_zero_errors,
        );
        assert_eq!(best, Some((0, 4)));
        assert_eq!(evaluations, 0);

        let mut evaluations = 0;
        let best = select_best(
            1usize,
            Some((0usize, 1usize, 5usize)),
            [(vec![1], 1), (vec![2], 1), (vec![3], 1)],
            |_, _| true,
            |accepted| {
                evaluations += 1;
                Some((
                    *accepted.last().expect("accepted edit"),
                    usize::from(evaluations > 1),
                ))
            },
            |errors, baseline| errors <= baseline,
            improves_parse,
            stop_at_zero_errors,
        );
        assert_eq!(best, Some((1, 1)));
        assert_eq!(evaluations, 1);
    }

    #[test]
    fn fix_reports_applied_code_fixes_and_stops_when_clean() {
        let config = crate::LintConfig::from_toml(
            "[lint]\npreset = 'minimal'\n[lint.rules]\n'suspicious/lowercase-long-suffix' = 'warn'\n",
        )
        .expect("lint config");
        let engine = LintEngine::new(&config);
        let mut session = LintSession::new();
        let first = engine.fix(
            &mut session,
            FileId::new(0),
            "class X { long a = 1l, b = 2l; }\n",
            FixPolicy::SafeOnly,
        );
        assert_eq!(first.source, "class X { long a = 1L, b = 2L; }\n");
        assert_eq!(first.applied_fixes, 2);
        let second = engine.fix(
            &mut session,
            FileId::new(0),
            &first.source,
            FixPolicy::SafeOnly,
        );
        assert_eq!(second.source, first.source);
        assert_eq!(second.applied_fixes, 0);
    }
}
