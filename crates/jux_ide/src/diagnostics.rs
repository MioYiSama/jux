//! Progressive diagnostics sharing the batch checker's rule pipeline.
use crate::{Context, ReadinessStage};
use jux_diagnostics::Diagnostic;
use jux_lint::LintEngine;

/// Reports syntax findings immediately and replaces them with full checks once mounted.
pub fn diagnostics(
    ctx: &Context<'_>,
    stage: ReadinessStage,
    engine: &LintEngine,
) -> Vec<Diagnostic> {
    let text = ctx.session.text(ctx.file);
    if stage == ReadinessStage::SyntaxReady {
        let parse = jux_syntax::parse(text, jux_syntax::ParseMode::Full);
        let mut result: Vec<_> = parse
            .errors()
            .iter()
            .map(|e| e.to_diagnostic(ctx.file))
            .collect();
        result.extend(engine.lint_parsed(ctx.file, text, &parse));
        result
    } else {
        jux_lint::check_file_diagnostics(&ctx.session.check_file(ctx.file), text, engine)
    }
}
