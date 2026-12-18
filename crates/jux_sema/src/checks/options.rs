//! Diagnostics controlled by the compilation environment, not by source spelling.

use super::{Check, K, SyntaxNode};
use jux_base::Utf8Range;
use jux_diagnostics::{Diagnostic, FileSpan, Severity};

impl Check<'_> {
    pub(super) fn lint(
        &mut self,
        category: &'static str,
        code: &'static str,
        message: impl Into<String>,
        range: Utf8Range,
    ) {
        let flags = &self.file.view(self.db).config(self.db).compiler_options;
        let mut enabled = category == "default";
        let mut fatal = false;
        for flag in flags {
            match flag.as_str() {
                "-Werror" => fatal = true,
                "-deprecation" if category == "deprecation" => enabled = true,
                "-nowarn" => enabled = false,
                "-Xlint"
                    if !matches!(category, "warnOnAccessToMembers")
                        && !category.starts_with("find=") =>
                {
                    enabled = true;
                }
                _ if flag.strip_prefix("-XD") == Some(category) => enabled = true,
                _ if !category.starts_with("find=") && category != "warnOnAccessToMembers" => {
                    if let Some(set) = flag.strip_prefix("-Xlint:") {
                        for item in set.split(',') {
                            if item == "all" || item == category {
                                enabled = true;
                            }
                            if item == "none" || item.strip_prefix('-') == Some(category) {
                                enabled = false;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if enabled {
            let level = if fatal {
                Severity::Error
            } else {
                Severity::Warning
            };
            self.diagnostics.push(Diagnostic::new(
                code,
                level,
                message,
                FileSpan::new(self.file.file_id(self.db), range),
            ));
        }
    }

    pub(super) fn feature_span(node: &SyntaxNode) -> Utf8Range {
        // The first declaration outside an explicit type introduces a compact unit.
        let subject = if node.kind() == K::CompactCompilationUnit {
            node.children()
                .find(|n| matches!(n.kind(), K::FieldDecl | K::MethodDecl | K::InitializerBlock))
        } else {
            None
        };
        subject
            .as_ref()
            .unwrap_or(node)
            .first_token()
            .map_or(node.text_range(), |t| t.text_range())
    }

    fn completion_failures(&mut self, root: &SyntaxNode, symbol: &str, inline_concat: bool) {
        for site in root.descendants() {
            let requested = match site.kind() {
                K::BinaryExpr
                    if inline_concat
                        && symbol == "java.lang.StringBuilder"
                        && site.child_tokens().any(|t| t.kind() == K::Plus) =>
                {
                    site.children().any(|n| {
                        n.kind() == K::LiteralExpr
                            && n.first_token()
                                .is_some_and(|t| t.kind() == K::StringLiteral)
                    }) && site.children().any(|n| n.kind() != K::LiteralExpr)
                }
                K::ClassType => {
                    let written = site.to_full_string();
                    // javac synthesizes missing marker interfaces during bootstrap.
                    // Merely declaring an implementation need not complete them.
                    let name = written.trim();
                    (name == symbol || symbol.strip_prefix("java.lang.") == Some(name))
                        && jux_hir::resolve_class_at(self.db, self.file, &site).is_none()
                        && !site.parent().is_some_and(|n| {
                            n.kind() == K::ImplementsClause
                                && matches!(symbol, "java.io.Serializable" | "java.lang.Cloneable")
                        })
                }
                _ => false,
            };
            if requested {
                self.emit(
                    "semantic/class-completion-failed",
                    format!("class completion disabled for {symbol}"),
                    site.text_range(),
                );
            }
        }
    }
    pub(super) fn compiler_settings(&mut self, root: &SyntaxNode) {
        let config = self.file.view(self.db).config(self.db);
        let options = &config.compiler_options;
        if options.is_empty() {
            return;
        }
        if config.release.feature() == 14 && !options.iter().any(|s| s == "--enable-preview") {
            for call in root.descendants().filter(|n| n.kind() == K::CallExpr) {
                if let Some(select) = call.children().find(|n| n.kind() == K::FieldAccessExpr)
                    && let Some(method) = select.child_tokens().find(|t| t.kind() == K::Ident)
                    && matches!(
                        method.text(),
                        "stripIndent" | "translateEscapes" | "formatted"
                    )
                    && select
                        .children()
                        .next()
                        .and_then(|n| n.first_token())
                        .is_some_and(|t| matches!(t.kind(), K::StringLiteral | K::TextBlockLiteral))
                {
                    self.emit(
                        "semantic/preview-disabled",
                        format!("String.{} is a preview API in Java 14", method.text()),
                        method.text_range(),
                    );
                }
            }
        }
        let span = Self::feature_span(root);
        for flag in options {
            if let Some(symbol) = flag.strip_prefix("-XDfailcomplete=") {
                self.completion_failures(
                    root,
                    symbol,
                    options.iter().any(|s| s == "-XDstringConcat=inline")
                        || config.release.feature() < 9,
                );
            }
            if let Some(plugin) = flag.strip_prefix("-Xplugin:")
                && !plugin.starts_with('-')
                && config.processor_path.is_empty()
                && config.classpath.is_empty()
                && config.complete
            {
                self.emit(
                    "semantic/missing-plugin",
                    format!("no compiler plugin {plugin} on the processor path"),
                    span,
                );
            }
        }
        for path in &config.modulepath {
            if !path.exists() {
                self.lint(
                    "path",
                    "semantic/missing-module-path",
                    format!("module path {} does not exist", path.display()),
                    span,
                );
            }
        }
    }
}
