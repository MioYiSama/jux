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
        let scope = if stage == ReadinessStage::GlobalIndexReady {
            jux_lint::UsageScope::Project
        } else {
            jux_lint::UsageScope::File
        };
        jux_lint::check_session_diagnostics(ctx.session, ctx.file, engine, scope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jux_lint::{LintConfig, LintPreset};
    use jux_sema::{AnalysisHost, CompilationView};
    use std::{collections::HashMap, path::Path, sync::Arc};

    fn diagnostics_at(
        host: &AnalysisHost,
        file: jux_base::FileId,
        stage: ReadinessStage,
        engine: &LintEngine,
    ) -> Vec<Diagnostic> {
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file,
            index: None,
            archives: &archives,
            cache: Path::new("."),
        };
        diagnostics(&ctx, stage, engine)
    }

    fn with_code<'a>(diagnostics: &'a [Diagnostic], code: &str) -> Vec<&'a Diagnostic> {
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.as_str() == code)
            .collect()
    }

    #[test]
    fn strict_unused_diagnostics_follow_readiness_stage_and_calls() {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            complete: true,
            ..CompilationView::default()
        });
        let source = "package p;\nclass A {\n  public void run() { int unused = 0; }\n  private void hidden() {}\n  void packageVisible() {}\n}\n";
        let file = host.add_file(module, "/workspace/src/p/A.java".into(), Arc::from(source));
        let caller = host.add_file(
            module,
            "/workspace/src/p/Main.java".into(),
            Arc::from("package p;\nclass Main { void run(A a) { a.packageVisible(); } }\n"),
        );
        let config = LintConfig {
            preset: LintPreset::Strict,
            ..LintConfig::default()
        };
        let engine = LintEngine::new(&config);

        let syntax = diagnostics_at(&host, file, ReadinessStage::SyntaxReady, &engine);
        assert_eq!(with_code(&syntax, "style/unused-local").len(), 0);
        assert_eq!(with_code(&syntax, "style/unused-method").len(), 0);

        let local = diagnostics_at(&host, file, ReadinessStage::LocalSemanticReady, &engine);
        assert_eq!(with_code(&local, "style/unused-local").len(), 1);
        let local_methods = with_code(&local, "style/unused-method");
        assert_eq!(local_methods.len(), 1, "{local:?}");
        assert_eq!(
            &source[local_methods[0].primary_span.range.to_usize_range()],
            "hidden"
        );

        let global = diagnostics_at(&host, file, ReadinessStage::GlobalIndexReady, &engine);
        assert_eq!(with_code(&global, "style/unused-local").len(), 1);
        let global_methods = with_code(&global, "style/unused-method");
        assert_eq!(global_methods.len(), 1, "{global:?}");
        assert_eq!(
            &source[global_methods[0].primary_span.range.to_usize_range()],
            "hidden"
        );

        host.update_file(caller, Arc::from("package p;\nclass Main {}\n"));
        let unused = diagnostics_at(&host, file, ReadinessStage::GlobalIndexReady, &engine);
        let mut calls: Vec<_> = with_code(&unused, "style/unused-method")
            .into_iter()
            .map(|diagnostic| &source[diagnostic.primary_span.range.to_usize_range()])
            .collect();
        calls.sort_unstable();
        assert_eq!(calls, ["hidden", "packageVisible"]);

        let local = diagnostics_at(&host, file, ReadinessStage::LocalSemanticReady, &engine);
        assert_eq!(with_code(&local, "style/unused-method").len(), 1);

        host.update_file(
            caller,
            Arc::from("package p;\nclass Main { void run(A a) { a.packageVisible(); } }\n"),
        );
        let global = diagnostics_at(&host, file, ReadinessStage::GlobalIndexReady, &engine);
        assert_eq!(with_code(&global, "style/unused-method").len(), 1);
    }

    #[test]
    fn strict_unused_diagnostics_require_strict_enablement() {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            complete: true,
            ..CompilationView::default()
        });
        let source = "class A { public void run() { int unused = 0; } }";
        let file = host.add_file(module, "/workspace/A.java".into(), Arc::from(source));
        let engine = LintEngine::new(&LintConfig::default());
        let diagnostics = diagnostics_at(&host, file, ReadinessStage::GlobalIndexReady, &engine);
        assert_eq!(with_code(&diagnostics, "style/unused-local").len(), 0);
        assert_eq!(with_code(&diagnostics, "style/unused-method").len(), 0);

        let mut config = LintConfig::default();
        config.select.push("style/unused-local".to_owned());
        let selected = LintEngine::new(&config);
        let diagnostics = diagnostics_at(&host, file, ReadinessStage::GlobalIndexReady, &selected);
        assert_eq!(with_code(&diagnostics, "style/unused-local").len(), 1);
        assert_eq!(with_code(&diagnostics, "style/unused-method").len(), 0);
    }
}
