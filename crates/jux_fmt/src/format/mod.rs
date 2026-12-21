//! Java 8–25 CST to Wadler–Lindig [`Doc`] builder.

mod decl;
mod expr;
mod stmt;
mod ty;

use jux_base::{Utf8Offset, Utf8Range};
use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, SyntaxTrivia};

use crate::comments::{CommentsTracker, ProtectedRegion};
use crate::doc::{Doc, DocBuilder};
use crate::options::FormatOptions;

/// Result of emitting a `@formatter:off` protected span within a sibling list.
#[derive(Debug, Clone, Copy)]
pub(super) struct ProtectedEmitResult<'a> {
    /// Rendered document for leading comments before the span, the verbatim span itself,
    /// and any trailing comments strictly after the span.
    pub(super) doc: Doc<'a>,
    /// Index of the next unprocessed sibling in `items`.
    pub(super) next_idx: usize,
    /// Last sibling completely covered by the emitted span, or `None` when the region
    /// ended strictly before `items[idx]`'s first token.
    pub(super) last_covered_idx: Option<usize>,
    /// Exclusive UTF-8 byte end of the emitted verbatim slice.
    pub(super) emitted_end: Utf8Offset,
    /// Separator to insert before `items[next_idx]` when `last_covered_idx` is `None`.
    pub(super) trailing_sep_for_same_item: Option<Doc<'a>>,
}

/// Shared context passed through CST formatting functions.
pub(crate) struct FormatContext<'a, 'src> {
    /// Full original UTF-8 source text.
    pub(super) src: &'src str,
    /// Arena-backed [`Doc`] builder.
    pub(super) b: DocBuilder<'a>,
    /// Effective formatting options.
    pub(super) options: &'a FormatOptions,
    /// Full-fidelity comment tracker for this file.
    pub(crate) comments: CommentsTracker,
}

impl<'a, 'src> FormatContext<'a, 'src> {
    /// Creates a new formatting context for `root`.
    pub(crate) fn new(
        src: &'src str,
        root: &SyntaxNode,
        b: DocBuilder<'a>,
        options: &'a FormatOptions,
    ) -> Self {
        Self {
            src,
            b,
            options,
            comments: CommentsTracker::collect(root),
        }
    }

    /// Formats a root [`SyntaxNode`] (`CompilationUnit`, `CompactCompilationUnit`, or `ModuleCompilationUnit`).
    pub(crate) fn format_root(&mut self, root: &SyntaxNode) -> Doc<'a> {
        let doc = decl::format_source_file(self, root);
        // Handle trailing EOF comments if any remain unformatted on the trailing Eof token.
        let mut parts = Vec::new();
        if !doc.is_empty() {
            parts.push(doc);
        }
        if let Some(eof_tok) = root.child_tokens().find(|t| t.kind() == SyntaxKind::Eof) {
            let eof_comments = self.format_leading_comments_for_eof(&eof_tok, !parts.is_empty());
            if !eof_comments.is_empty() {
                parts.push(eof_comments);
            }
        }
        // Always ensure non-empty formatted files end with a single newline.
        let combined = self.b.concat(parts);
        if combined.is_empty() {
            self.b.empty()
        } else {
            self.b.concat([combined, self.b.hard_line()])
        }
    }

    /// Dispatches any composite [`SyntaxNode`] to its syntax-specific formatter.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive CST SyntaxKind dispatch table across all Java 8-25 node kinds"
    )]
    pub(super) fn format_node(&mut self, node: &SyntaxNode) -> Doc<'a> {
        // Error recovery node: preserve raw bytes verbatim while accounting for all comments.
        if node.kind() == SyntaxKind::Error {
            return self.format_error_node(node);
        }

        // If this node's non-trivia range is completely contained inside a `@formatter:off`
        // region, emit its trimmed source verbatim and account for all enclosed comments.
        let text_range = node.text_range();
        if !text_range.is_empty() && self.is_entirely_protected(text_range) {
            return self.format_verbatim_node(node);
        }

        // If an unformatted protected region starts inside a `Block` and covers its closing
        // `}`, emit the block verbatim so `stmt::format_block` cannot emit a duplicate `}`.
        if node.kind() == SyntaxKind::Block
            && !self.comments.unclosed_start().is_some_and(|start| {
                node.full_range().start() <= start && start < node.full_range().end()
            })
            && self.block_close_covered_by_protected(node)
        {
            return self.format_verbatim_node(node);
        }

        match node.kind() {
            // Compilation units & module declarations
            SyntaxKind::CompilationUnit
            | SyntaxKind::CompactCompilationUnit
            | SyntaxKind::ModuleCompilationUnit => decl::format_source_file(self, node),
            SyntaxKind::PackageDecl => decl::format_package_decl(self, node),
            SyntaxKind::ImportDecl => decl::format_import_decl(self, node),
            SyntaxKind::ModuleDecl => decl::format_module_decl(self, node),
            SyntaxKind::ModuleBody => decl::format_module_body(self, node),
            SyntaxKind::RequiresDirective
            | SyntaxKind::ExportsDirective
            | SyntaxKind::OpensDirective
            | SyntaxKind::UsesDirective
            | SyntaxKind::ProvidesDirective => decl::format_module_directive(self, node),

            // Type & member declarations
            SyntaxKind::ClassDecl
            | SyntaxKind::InterfaceDecl
            | SyntaxKind::AnnotationDecl
            | SyntaxKind::EnumDecl
            | SyntaxKind::RecordDecl => decl::format_type_decl(self, node),
            SyntaxKind::ExtendsClause
            | SyntaxKind::ImplementsClause
            | SyntaxKind::PermitsClause
            | SyntaxKind::ThrowsClause => decl::format_type_list_clause(self, node),
            SyntaxKind::ClassBody => decl::format_class_body(self, node),
            SyntaxKind::EnumBody => decl::format_enum_body(self, node),
            SyntaxKind::EnumConstant => decl::format_enum_constant(self, node),
            SyntaxKind::AnnotationBody => decl::format_annotation_body(self, node),
            SyntaxKind::AnnotationElemDecl => decl::format_annotation_elem_decl(self, node),
            SyntaxKind::DefaultValue => decl::format_default_value(self, node),
            SyntaxKind::RecordHeader => decl::format_record_header(self, node),
            SyntaxKind::RecordComponent => decl::format_record_component(self, node),
            SyntaxKind::FieldDecl => decl::format_field_decl(self, node),
            SyntaxKind::VarDeclarator => decl::format_var_declarator(self, node),
            SyntaxKind::MethodDecl => decl::format_method_decl(self, node),
            SyntaxKind::ConstructorDecl => decl::format_constructor_decl(self, node),
            SyntaxKind::CompactConstructorDecl => decl::format_compact_constructor_decl(self, node),
            SyntaxKind::InitializerBlock => decl::format_initializer_block(self, node),
            SyntaxKind::EmptyDecl => decl::format_empty_decl(self, node),

            // Modifiers, annotations, generics, parameters
            SyntaxKind::Modifiers => {
                decl::format_modifiers(self, node, decl::ModifierLayout::Inline)
            }
            SyntaxKind::Annotation => decl::format_annotation(self, node),
            SyntaxKind::AnnotationArgList => decl::format_annotation_arg_list(self, node),
            SyntaxKind::AnnotationElemPair => decl::format_annotation_elem_pair(self, node),
            SyntaxKind::AnnotationArrayInit => decl::format_annotation_array_init(self, node),
            SyntaxKind::ParamList => decl::format_param_list(self, node),
            SyntaxKind::Param => decl::format_param(self, node),
            SyntaxKind::ReceiverParam => decl::format_receiver_param(self, node),

            // Types & qualified names
            SyntaxKind::QualifiedName => ty::format_qualified_name(self, node),
            SyntaxKind::TypeParamList => ty::format_type_param_list(self, node),
            SyntaxKind::TypeParam => ty::format_type_param(self, node),
            SyntaxKind::TypeBound => ty::format_type_bound(self, node),
            SyntaxKind::TypeArgList => ty::format_type_arg_list(self, node),
            SyntaxKind::WildcardType => ty::format_wildcard_type(self, node),
            SyntaxKind::PrimitiveType => ty::format_primitive_type(self, node),
            SyntaxKind::ClassType => ty::format_class_type(self, node),
            SyntaxKind::ClassTypeSegment => ty::format_class_type_segment(self, node),
            SyntaxKind::ArrayType => ty::format_array_type(self, node),
            SyntaxKind::ArrayDim => ty::format_array_dim(self, node),
            SyntaxKind::IntersectionType => ty::format_intersection_type(self, node),
            SyntaxKind::UnionType => ty::format_union_type(self, node),
            SyntaxKind::VarType => ty::format_var_type(self, node),

            // Statements & patterns
            SyntaxKind::Block => stmt::format_block(self, node),
            SyntaxKind::LocalVarDeclStmt => stmt::format_local_var_decl_stmt(self, node),
            SyntaxKind::LocalTypeDeclStmt => stmt::format_local_type_decl_stmt(self, node),
            SyntaxKind::IfStmt => stmt::format_if_stmt(self, node),
            SyntaxKind::ForStmt => stmt::format_for_stmt(self, node),
            SyntaxKind::ForInit => stmt::format_for_init(self, node),
            SyntaxKind::ForUpdate => stmt::format_for_update(self, node),
            SyntaxKind::EnhancedForStmt => stmt::format_enhanced_for_stmt(self, node),
            SyntaxKind::WhileStmt => stmt::format_while_stmt(self, node),
            SyntaxKind::DoWhileStmt => stmt::format_do_while_stmt(self, node),
            SyntaxKind::SwitchStmt => stmt::format_switch_stmt(self, node),
            SyntaxKind::SwitchBlock => stmt::format_switch_block(self, node),
            SyntaxKind::SwitchGroup => stmt::format_switch_group(self, node),
            SyntaxKind::SwitchRule => stmt::format_switch_rule(self, node),
            SyntaxKind::SwitchLabel => stmt::format_switch_label(self, node),
            SyntaxKind::CaseLabelElem => stmt::format_case_label_elem(self, node),
            SyntaxKind::TryStmt => stmt::format_try_stmt(self, node),
            SyntaxKind::ResourceSpec => stmt::format_resource_spec(self, node),
            SyntaxKind::Resource => stmt::format_resource(self, node),
            SyntaxKind::CatchClause => stmt::format_catch_clause(self, node),
            SyntaxKind::CatchParam => stmt::format_catch_param(self, node),
            SyntaxKind::FinallyClause => stmt::format_finally_clause(self, node),
            SyntaxKind::SynchronizedStmt => stmt::format_synchronized_stmt(self, node),
            SyntaxKind::ReturnStmt => stmt::format_return_stmt(self, node),
            SyntaxKind::ThrowStmt => stmt::format_throw_stmt(self, node),
            SyntaxKind::BreakStmt | SyntaxKind::ContinueStmt => {
                stmt::format_break_or_continue_stmt(self, node)
            }
            SyntaxKind::YieldStmt => stmt::format_yield_stmt(self, node),
            SyntaxKind::AssertStmt => stmt::format_assert_stmt(self, node),
            SyntaxKind::LabeledStmt => stmt::format_labeled_stmt(self, node),
            SyntaxKind::ExprStmt => stmt::format_expr_stmt(self, node),
            SyntaxKind::EmptyStmt => stmt::format_empty_stmt(self, node),
            SyntaxKind::ExplicitCtorInvocation => stmt::format_explicit_ctor_invocation(self, node),
            SyntaxKind::TypePattern => stmt::format_type_pattern(self, node),
            SyntaxKind::RecordPattern => stmt::format_record_pattern(self, node),
            SyntaxKind::RecordPatternList => stmt::format_record_pattern_list(self, node),
            SyntaxKind::UnnamedPattern => stmt::format_unnamed_pattern(self, node),
            SyntaxKind::Guard => stmt::format_guard(self, node),

            // Expressions
            SyntaxKind::AssignExpr => expr::format_assign_expr(self, node),
            SyntaxKind::TernaryExpr => expr::format_ternary_expr(self, node),
            SyntaxKind::BinaryExpr => expr::format_binary_expr(self, node),
            SyntaxKind::InstanceofExpr => expr::format_instanceof_expr(self, node),
            SyntaxKind::PrefixExpr => expr::format_prefix_expr(self, node),
            SyntaxKind::PostfixExpr => expr::format_postfix_expr(self, node),
            SyntaxKind::CastExpr => expr::format_cast_expr(self, node),
            SyntaxKind::ParenExpr => expr::format_paren_expr(self, node),
            SyntaxKind::LiteralExpr => expr::format_literal_expr(self, node),
            SyntaxKind::NameExpr => expr::format_name_expr(self, node),
            SyntaxKind::ThisExpr | SyntaxKind::SuperExpr => {
                expr::format_this_or_super_expr(self, node)
            }
            SyntaxKind::FieldAccessExpr => expr::format_field_access_expr(self, node),
            SyntaxKind::CallExpr => expr::format_call_expr(self, node),
            SyntaxKind::ArgList => expr::format_arg_list(self, node),
            SyntaxKind::ArrayAccessExpr => expr::format_array_access_expr(self, node),
            SyntaxKind::NewExpr => expr::format_new_expr(self, node),
            SyntaxKind::NewArrayExpr => expr::format_new_array_expr(self, node),
            SyntaxKind::ArrayInit => expr::format_array_init(self, node),
            SyntaxKind::ClassLiteralExpr => expr::format_class_literal_expr(self, node),
            SyntaxKind::MethodRefExpr => expr::format_method_ref_expr(self, node),
            SyntaxKind::LambdaExpr => expr::format_lambda_expr(self, node),
            SyntaxKind::LambdaParamList => expr::format_lambda_param_list(self, node),
            SyntaxKind::LambdaParam => expr::format_lambda_param(self, node),
            SyntaxKind::SwitchExpr => expr::format_switch_expr(self, node),

            // LazyBlock or any unexpected node kind: preserve verbatim.
            SyntaxKind::LazyBlock | _ => self.format_verbatim_node(node),
        }
    }

    /// Formats a leaf [`SyntaxToken`] together with any unformatted leading and trailing comments.
    pub(super) fn token(&mut self, tok: &SyntaxToken) -> Doc<'a> {
        let leading = self.format_leading_comments(tok);
        let body = if tok.kind() == SyntaxKind::TextBlockLiteral {
            self.b.text_block(self.slice(tok.text_range()))
        } else {
            self.b.text(self.slice(tok.text_range()))
        };
        let trailing = self.format_trailing_comments(tok);
        self.b.concat([leading, body, trailing])
    }

    /// Formats a leaf [`SyntaxToken`] without emitting its leading comments (caller already handled them).
    pub(super) fn token_without_leading(&mut self, tok: &SyntaxToken) -> Doc<'a> {
        let body = if tok.kind() == SyntaxKind::TextBlockLiteral {
            self.b.text_block(self.slice(tok.text_range()))
        } else {
            self.b.text(self.slice(tok.text_range()))
        };
        let trailing = self.format_trailing_comments(tok);
        self.b.concat([body, trailing])
    }

    /// Formats an element (either node or token).
    pub(super) fn element(&mut self, elem: &SyntaxElement) -> Doc<'a> {
        match elem {
            SyntaxElement::Node(n) => self.format_node(n),
            SyntaxElement::Token(t) => self.token(t),
        }
    }

    /// Borrows the exact source slice for `range` with lifetime `'a` (copied into arena if needed).
    #[inline]
    pub(super) fn slice(&self, range: Utf8Range) -> &'a str {
        let s = range.slice(self.src).unwrap_or("");
        self.b.arena().alloc_str(s)
    }

    /// Formats an `ERROR` subtree verbatim, formatting outer leading/trailing comments
    /// cleanly while preserving every interior byte and comment untouched.
    pub(super) fn format_error_node(&mut self, node: &SyntaxNode) -> Doc<'a> {
        self.format_verbatim_node(node)
    }

    /// Formats a node verbatim by preserving its `text_range()` bytes exactly and
    /// accounting for all comments inside it.
    pub(super) fn format_verbatim_node(&mut self, node: &SyntaxNode) -> Doc<'a> {
        let leading = node
            .first_token()
            .map_or(Doc::Empty, |t| self.format_leading_comments(&t));
        let text_range = node.text_range();
        self.comments.mark_range_formatted(text_range);
        let body = self.b.verbatim(self.slice(text_range));
        let trailing = node
            .last_token()
            .map_or(Doc::Empty, |t| self.format_trailing_comments(&t));
        self.b.concat([leading, body, trailing])
    }

    /// Checks whether `range` lies strictly inside a `@formatter:off` protected zone.
    pub(super) fn is_entirely_protected(&self, range: Utf8Range) -> bool {
        self.comments
            .protected_regions()
            .iter()
            .any(|r| r.range.start() <= range.start() && range.end() <= r.range.end())
    }

    fn has_non_whitespace_in(&self, start: Utf8Offset, end: Utf8Offset) -> bool {
        if end <= start {
            return false;
        }
        Utf8Range::new(start, end)
            .slice(self.src)
            .is_some_and(|s| !s.trim().is_empty())
    }

    fn block_close_covered_by_protected(&self, node: &SyntaxNode) -> bool {
        let Some(rbrace) = node
            .child_tokens()
            .filter(|t| t.kind() == SyntaxKind::RBrace)
            .last()
        else {
            return false;
        };
        let block_start = node.full_range().start();
        let rbrace_end = rbrace.text_range().end();
        self.comments.protected_regions().iter().any(|r| {
            r.range.start() >= block_start
                && r.range.start() < rbrace_end
                && r.range.end() >= rbrace_end
                && self.comments.is_unformatted(r.range.start())
        })
    }

    /// Returns the first unformatted `@formatter:off` protected region that must be
    /// owned by the sibling list containing `node`:
    /// - any unformatted region starting in `node`'s leading trivia, OR
    /// - any unformatted region starting inside `node` (or its trailing trivia) whose
    ///   protected content extends past `node.text_range().end()` into non-whitespace
    ///   outside `node`, so `node` alone cannot own the cross-boundary span.
    pub(super) fn list_protected_region(&self, node: &SyntaxNode) -> Option<ProtectedRegion> {
        let full = node.full_range();
        let text = node.text_range();
        self.comments.protected_regions().iter().copied().find(|r| {
            let start = r.range.start();
            if start < full.start() || start >= full.end() || !self.comments.is_unformatted(start) {
                return false;
            }
            if self.comments.unclosed_start() == Some(start) && start >= text.start() {
                return false;
            }
            start < text.start() || self.has_non_whitespace_in(text.end(), r.range.end())
        })
    }

    /// Emits a `@formatter:off` protected span starting at or lifted to `items[idx]`,
    /// advancing only past siblings whose tokens are completely covered by the emitted
    /// byte range.
    ///
    /// When the protected region ends in the middle of an intersecting sibling, the
    /// emitted byte span is conservatively expanded to that sibling's `text_range().end()`
    /// so no half-formatted expression or dropped suffix can occur. Leading comments
    /// before the emitted span and trailing comments after it are preserved via the
    /// normal comment tracker.
    pub(super) fn emit_protected_list_span(
        &mut self,
        items: &[SyntaxNode],
        idx: usize,
        region: ProtectedRegion,
    ) -> ProtectedEmitResult<'a> {
        let item = &items[idx];
        let item_text = item.text_range();
        let started_in_leading = region.range.start() < item_text.start();
        let standalone_start = started_in_leading
            .then(|| self.standalone_line_start(region.range.start()))
            .flatten();
        let emit_start = if started_in_leading {
            standalone_start.unwrap_or(region.range.start())
        } else {
            item_text.start()
        };

        if self.comments.unclosed_start() == Some(region.range.start()) {
            let before = item.first_token().map_or(Doc::Empty, |tok| {
                self.format_leading_comments_before(&tok, emit_start, true)
            });
            let tail = self.emit_unclosed_eof(region.range.start());
            return ProtectedEmitResult {
                doc: self.b.concat([before, tail]),
                next_idx: items.len(),
                last_covered_idx: Some(items.len() - 1),
                emitted_end: region.range.end(),
                trailing_sep_for_same_item: None,
            };
        }

        // Comment-only protected zone completely before `item`'s first token:
        // emit the protected comments without skipping `item`.
        if started_in_leading && region.range.end() <= item_text.start() {
            let first_tok = item.first_token();
            let before = first_tok.as_ref().map_or(Doc::Empty, |tok| {
                self.format_leading_comments_before(tok, emit_start, true)
            });
            let emit_end = region.range.end();
            let span = Utf8Range::new(emit_start, emit_end);
            self.comments.mark_range_formatted(span);
            let raw = self.slice(span);
            let protected = if standalone_start.is_some() {
                self.b.verbatim_line(raw)
            } else {
                self.b.verbatim(raw)
            };
            let sep = first_tok.as_ref().map_or_else(
                || self.b.hard_line(),
                |tok| self.separator_after_protected_in_leading_trivia(tok, emit_end, raw),
            );
            return ProtectedEmitResult {
                doc: self.b.concat([before, protected]),
                next_idx: idx,
                last_covered_idx: None,
                emitted_end: emit_end,
                trailing_sep_for_same_item: Some(sep),
            };
        }

        // Expand `emit_end` to a fixed point so every partially overlapped sibling is
        // copied through its token end and any chained protected region starting within
        // the covered span or the final covered sibling's trailing trivia is absorbed.
        let mut emit_end = region.range.end().max(item_text.end());
        let mut end_idx = idx;
        loop {
            let prev_end = emit_end;

            while end_idx + 1 < items.len() && items[end_idx + 1].text_range().start() < emit_end {
                end_idx += 1;
            }

            let last_text_end = items[end_idx].text_range().end();
            if emit_end < last_text_end {
                emit_end = last_text_end;
            }

            let absorb_limit = emit_end.max(items[end_idx].full_range().end());
            for other in self.comments.protected_regions() {
                if other.range.start() >= emit_start
                    && other.range.start() < absorb_limit
                    && other.range.end() > emit_end
                {
                    emit_end = other.range.end();
                }
            }

            if emit_end == prev_end {
                break;
            }
        }

        let mut parts = Vec::new();
        if let Some(tok) = item.first_token() {
            let before = self.format_leading_comments_before(&tok, emit_start, true);
            if !before.is_empty() {
                parts.push(before);
            }
        }

        let span = Utf8Range::new(emit_start, emit_end);
        parts.push(self.emit_copied_protected_span(span, standalone_start.is_some()));

        if let Some(last_tok) = items[end_idx].last_token() {
            let after = self.format_trailing_comments(&last_tok);
            if !after.is_empty() {
                parts.push(after);
            }
        }

        ProtectedEmitResult {
            doc: self.b.concat(parts),
            next_idx: end_idx + 1,
            last_covered_idx: Some(end_idx),
            emitted_end: emit_end,
            trailing_sep_for_same_item: None,
        }
    }

    fn emit_copied_protected_span(&mut self, span: Utf8Range, line_started: bool) -> Doc<'a> {
        let reaches_unclosed_eof = self.comments.unclosed_start().is_some_and(|start| {
            span.start() <= start
                && start < span.end()
                && self
                    .comments
                    .protected_regions()
                    .last()
                    .is_some_and(|region| {
                        region.range.start() == start && region.range.end() == span.end()
                    })
        });
        self.comments.mark_range_formatted(span);
        let raw = self.slice(span);
        if reaches_unclosed_eof {
            if line_started {
                Doc::VerbatimEofLine(raw)
            } else {
                Doc::VerbatimEof(raw)
            }
        } else {
            let trimmed = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw);
            if line_started {
                self.b.verbatim_line(trimmed)
            } else {
                self.b.verbatim(trimmed)
            }
        }
    }

    /// Returns the start of the source line containing `offset` when only horizontal
    /// whitespace precedes `offset` on that line, so a standalone protected marker can
    /// keep its original indentation instead of the formatter's indent.
    fn standalone_line_start(&self, offset: Utf8Offset) -> Option<Utf8Offset> {
        let prefix = self.src.get(..offset.as_usize())?;
        let line_prefix = match prefix.rfind(['\n', '\r']) {
            Some(idx) => &prefix[idx + 1..],
            None => prefix,
        };
        if line_prefix.bytes().all(|b| b == b' ' || b == b'\t') {
            Utf8Offset::try_from_usize(offset.as_usize() - line_prefix.len()).ok()
        } else {
            None
        }
    }

    fn separator_after_protected_in_leading_trivia(
        &self,
        tok: &SyntaxToken,
        protected_end: Utf8Offset,
        raw_protected: &str,
    ) -> Doc<'a> {
        let mut newlines = 0usize;
        for piece in tok.leading_trivia() {
            if piece.range().start() < protected_end {
                continue;
            }
            match piece.kind() {
                SyntaxKind::Newline => {
                    newlines += 1;
                }
                SyntaxKind::Whitespace => {}
                _ => break,
            }
        }
        if newlines >= 2 {
            self.b.empty_line()
        } else if newlines >= 1 || !raw_protected.ends_with("*/") {
            self.b.hard_line()
        } else {
            self.b.space()
        }
    }

    /// Emits all unformatted leading comments on `tok` whose byte start is `< limit`.
    pub(super) fn format_leading_comments_before(
        &mut self,
        tok: &SyntaxToken,
        limit: Utf8Offset,
        include_trailing_break: bool,
    ) -> Doc<'a> {
        let trivia = tok.leading_trivia();
        let filtered: Vec<SyntaxTrivia> = trivia
            .into_iter()
            .take_while(|p| p.range().start() < limit)
            .collect();
        self.format_leading_trivia_slice(&filtered, !include_trailing_break)
    }

    fn emit_unclosed_eof(&mut self, start: Utf8Offset) -> Doc<'a> {
        let end = self
            .comments
            .protected_regions()
            .last()
            .expect("unclosed region exists")
            .range
            .end();
        let standalone_start = self.standalone_line_start(start);
        let emit_start = standalone_start.unwrap_or(start);
        let span = Utf8Range::new(emit_start, end);
        self.comments.mark_range_formatted(span);
        let raw = self.slice(span);
        if standalone_start.is_some() {
            Doc::VerbatimEofLine(raw)
        } else {
            Doc::VerbatimEof(raw)
        }
    }

    /// Formats all unformatted leading comments on `tok`.
    pub(super) fn format_leading_comments(&mut self, tok: &SyntaxToken) -> Doc<'a> {
        let trivia = tok.leading_trivia();
        self.format_leading_trivia_slice(&trivia, false)
    }

    /// Formats dangling comments attached to a closing delimiter (`}`, `)`, `]`) inside
    /// an otherwise empty container.
    pub(super) fn format_dangling_comments(&mut self, close_tok: &SyntaxToken) -> Doc<'a> {
        let trivia = close_tok.leading_trivia();
        self.format_leading_trivia_slice(&trivia, true)
    }

    fn format_leading_comments_for_eof(
        &mut self,
        eof_tok: &SyntaxToken,
        preceded_by_code: bool,
    ) -> Doc<'a> {
        let trivia = eof_tok.leading_trivia();
        let mut parts = Vec::new();
        let mut saw_any = false;
        let mut newlines = 0usize;

        for piece in &trivia {
            match piece.kind() {
                SyntaxKind::Newline => newlines += 1,
                SyntaxKind::Whitespace => {}
                k if k.is_comment() => {
                    if !self.comments.is_unformatted(piece.range().start()) {
                        newlines = 0;
                        continue;
                    }
                    if !saw_any {
                        if preceded_by_code {
                            if newlines >= 2 {
                                parts.push(self.b.empty_line());
                            } else {
                                parts.push(self.b.hard_line());
                            }
                        }
                    } else if newlines >= 2 {
                        parts.push(self.b.empty_line());
                    } else {
                        parts.push(self.b.hard_line());
                    }
                    if self.comments.unclosed_start() == Some(piece.range().start()) {
                        parts.push(self.emit_unclosed_eof(piece.range().start()));
                        break;
                    }
                    self.comments.mark_formatted(piece.range().start());
                    parts.push(self.format_comment_piece(piece));
                    saw_any = true;
                    newlines = 0;
                }
                _ => {}
            }
        }
        self.b.concat(parts)
    }

    fn format_leading_trivia_slice(
        &mut self,
        trivia: &[SyntaxTrivia],
        is_dangling: bool,
    ) -> Doc<'a> {
        let mut parts = Vec::new();
        let mut saw_comment = false;
        let mut newlines_since_last = 0usize;
        let mut last_was_line_comment = false;

        for piece in trivia {
            match piece.kind() {
                SyntaxKind::Newline => {
                    newlines_since_last += 1;
                }
                SyntaxKind::Whitespace => {}
                k if k.is_comment() => {
                    if !self.comments.is_unformatted(piece.range().start()) {
                        newlines_since_last = 0;
                        continue;
                    }
                    if !saw_comment {
                        // Leading trivia follows the previous token's terminating newline
                        // (or starts the file). Do not turn it into trailing trivia.
                        parts.push(Doc::LineStart);
                    } else if newlines_since_last >= 2 {
                        parts.push(self.b.empty_line());
                    } else if newlines_since_last >= 1 || last_was_line_comment {
                        parts.push(self.b.hard_line());
                    } else {
                        parts.push(self.b.space());
                    }

                    if self.comments.unclosed_start() == Some(piece.range().start()) {
                        parts.push(self.emit_unclosed_eof(piece.range().start()));
                        return self.b.concat(parts);
                    }
                    self.comments.mark_formatted(piece.range().start());
                    parts.push(self.format_comment_piece(piece));
                    saw_comment = true;
                    last_was_line_comment =
                        matches!(k, SyntaxKind::LineComment | SyntaxKind::MarkdownDocComment);
                    newlines_since_last = 0;
                }
                _ => {}
            }
        }

        if !saw_comment {
            return self.b.empty();
        }

        if !is_dangling {
            if newlines_since_last >= 2 {
                parts.push(self.b.empty_line());
            } else if newlines_since_last >= 1 || last_was_line_comment {
                parts.push(self.b.hard_line());
            } else {
                // Inline block comment immediately before token on the same line: `/* hint */ x`
                parts.push(self.b.space());
            }
        }

        self.b.concat(parts)
    }

    /// Formats all unformatted trailing same-line comments on `tok`.
    pub(super) fn format_trailing_comments(&mut self, tok: &SyntaxToken) -> Doc<'a> {
        let trivia = tok.trailing_trivia();
        let mut parts = Vec::new();
        for piece in &trivia {
            if !piece.kind().is_comment() || !self.comments.is_unformatted(piece.range().start()) {
                continue;
            }
            if self.comments.unclosed_start() == Some(piece.range().start()) {
                parts.push(self.b.space());
                parts.push(self.emit_unclosed_eof(piece.range().start()));
                break;
            }
            self.comments.mark_formatted(piece.range().start());
            let comment_doc = self.format_comment_piece(piece);
            match piece.kind() {
                SyntaxKind::LineComment | SyntaxKind::MarkdownDocComment => {
                    // Defer to end of line and force enclosing group to break so the
                    // comment stays attached to the end of its line and always ends
                    // with a real line terminator before any subsequent source text.
                    let suffix = self.b.concat([self.b.space(), comment_doc]);
                    parts.push(self.b.line_comment_suffix(suffix));
                    parts.push(self.b.expand_parent());
                }
                _ => {
                    // Block comments may be followed by more code, even when they span lines.
                    // Emit them in place so that code cannot overtake the comment.
                    parts.push(self.b.space());
                    parts.push(comment_doc);
                }
            }
        }
        self.b.concat(parts)
    }

    /// Formats a single comment trivia piece (line, markdown doc, block, or Javadoc).
    pub(super) fn format_comment_piece(&self, piece: &SyntaxTrivia) -> Doc<'a> {
        let raw = piece.text();
        match piece.kind() {
            SyntaxKind::LineComment | SyntaxKind::MarkdownDocComment => {
                let trimmed = raw.trim_end_matches([' ', '\t']);
                self.b.alloc_text(trimmed)
            }
            SyntaxKind::DocComment | SyntaxKind::BlockComment => {
                if !raw.contains('\n') && !raw.contains('\r') {
                    return self.b.alloc_text(raw);
                }
                self.format_multiline_block_comment(raw, piece.kind() == SyntaxKind::DocComment)
            }
            _ => self.b.alloc_text(raw),
        }
    }

    fn format_multiline_block_comment(&self, raw: &str, is_doc: bool) -> Doc<'a> {
        let lines: Vec<&str> = raw
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .collect();
        if lines.len() <= 1 {
            return self.b.alloc_text(raw);
        }

        // Check whether all non-empty continuation lines use the standard `*` margin style.
        let star_aligned = is_doc
            || lines[1..]
                .iter()
                .all(|l| l.trim().is_empty() || l.trim_start().starts_with('*'));

        let mut parts = Vec::with_capacity(lines.len() * 2);
        parts.push(self.b.alloc_text(lines[0].trim_end_matches([' ', '\t'])));

        if star_aligned {
            // Javadoc continuation lines conventionally start with an indented `*`.
            // That star margin includes the comment's source base indentation; remove it
            // from non-`*` lines so `<pre>` indentation survives unchanged relative to the
            // formatted comment indentation.
            let base_indent = if is_doc {
                lines[1..]
                    .iter()
                    .filter(|l| !l.trim().is_empty() && l.trim_start().starts_with('*'))
                    .map(|l| l.bytes().take_while(|&b| b == b' ' || b == b'\t').count())
                    .min()
                    .map_or(0, |indent| indent.saturating_sub(1))
            } else {
                0
            };
            for line in &lines[1..] {
                parts.push(self.b.hard_line());
                if line.trim().is_empty() {
                    // Empty line inside Javadoc/star-block comment.
                    continue;
                }
                let trimmed_start = line.trim_start_matches([' ', '\t']);
                if trimmed_start.starts_with('*') {
                    let trimmed = trimmed_start.trim_end_matches([' ', '\t']);
                    let mut aligned = String::with_capacity(trimmed.len() + 1);
                    aligned.push(' ');
                    aligned.push_str(trimmed);
                    parts.push(self.b.alloc_text(&aligned));
                } else {
                    // Legal non-`*` continuation line (for example `<pre>` content):
                    // strip only the comment's source base indentation and keep the rest
                    // of the line verbatim.
                    let leading = line
                        .bytes()
                        .take_while(|&b| b == b' ' || b == b'\t')
                        .count();
                    let preserved = &line[base_indent.min(leading)..];
                    parts.push(self.b.alloc_text(preserved));
                }
            }
        } else {
            // Preserve relative indentation of non-star multiline block comments.
            let min_indent = lines[1..]
                .iter()
                .filter(|l| !l.trim().is_empty())
                .map(|l| l.bytes().take_while(|&b| b == b' ' || b == b'\t').count())
                .min()
                .unwrap_or(0);
            for line in &lines[1..] {
                parts.push(self.b.hard_line());
                let trimmed_end = line.trim_end_matches([' ', '\t']);
                if trimmed_end.trim().is_empty() {
                    continue;
                }
                let stripped = if trimmed_end.len() >= min_indent {
                    &trimmed_end[min_indent..]
                } else {
                    trimmed_end.trim_start_matches([' ', '\t'])
                };
                parts.push(self.b.alloc_text(stripped));
            }
        }

        self.b.concat(parts)
    }

    /// Formats a list of child nodes/tokens inside a container (block, class body,
    /// compilation unit, etc.) with full `@formatter:off` protection and blank-line
    /// preservation.
    pub(super) fn format_statement_like_list(
        &mut self,
        items: &[SyntaxNode],
        blank_line_between: impl Fn(&SyntaxNode, &SyntaxNode) -> bool,
    ) -> Doc<'a> {
        self.format_statement_like_list_with_end(items, blank_line_between)
            .0
    }

    /// Formats a statement/member list and also returns the furthest exclusive UTF-8 byte
    /// offset covered by any emitted `@formatter:off` verbatim span, so braced containers
    /// can suppress emitting a closing delimiter that was already copied verbatim.
    pub(super) fn format_statement_like_list_with_end(
        &mut self,
        items: &[SyntaxNode],
        blank_line_between: impl Fn(&SyntaxNode, &SyntaxNode) -> bool,
    ) -> (Doc<'a>, Option<Utf8Offset>) {
        let mut parts = Vec::new();
        let mut prev_node: Option<&SyntaxNode> = None;
        let mut last_protected_end: Option<Utf8Offset> = None;
        let mut max_protected_end: Option<Utf8Offset> = None;
        let mut pending_sep: Option<Doc<'a>> = None;
        let mut idx = 0usize;

        while idx < items.len() {
            let item = &items[idx];

            if let Some(sep) = pending_sep.take() {
                parts.push(sep);
            } else if let Some(prev) = prev_node {
                let want_blank = blank_line_between(prev, item)
                    || has_blank_line_between_after(prev, item, last_protected_end);
                if want_blank {
                    parts.push(self.b.empty_line());
                } else {
                    parts.push(self.b.hard_line());
                }
            }

            if let Some(region) = self.list_protected_region(item) {
                let emitted = self.emit_protected_list_span(items, idx, region);
                parts.push(emitted.doc);
                last_protected_end = Some(emitted.emitted_end);
                max_protected_end = Some(
                    max_protected_end.map_or(emitted.emitted_end, |m| m.max(emitted.emitted_end)),
                );
                if let Some(last_idx) = emitted.last_covered_idx {
                    prev_node = Some(&items[last_idx]);
                } else {
                    prev_node = None;
                    pending_sep = emitted.trailing_sep_for_same_item;
                }
                idx = emitted.next_idx;
                continue;
            }

            // Keep contiguous runs of `Error` recovery nodes together verbatim so
            // multi-token syntax garbage (e.g. `@@@`) is preserved byte-for-byte.
            if item.kind() == SyntaxKind::Error {
                let mut end_idx = idx;
                while end_idx + 1 < items.len()
                    && items[end_idx + 1].kind() == SyntaxKind::Error
                    && self.list_protected_region(&items[end_idx + 1]).is_none()
                {
                    end_idx += 1;
                }
                let first_err = &items[idx];
                let last_err = &items[end_idx];
                let leading = first_err
                    .first_token()
                    .map_or(Doc::Empty, |t| self.format_leading_comments(&t));
                let span =
                    Utf8Range::new(first_err.text_range().start(), last_err.text_range().end());
                self.comments.mark_range_formatted(span);
                let body = self.b.verbatim(self.slice(span));
                let trailing = last_err
                    .last_token()
                    .map_or(Doc::Empty, |t| self.format_trailing_comments(&t));
                parts.push(self.b.concat([leading, body, trailing]));
                prev_node = Some(last_err);
                last_protected_end = None;
                idx = end_idx + 1;
                continue;
            }

            parts.push(self.format_node(item));
            prev_node = Some(item);
            last_protected_end = None;
            idx += 1;
        }

        (self.b.concat(parts), max_protected_end)
    }

    /// Formats a delimited comma-separated list `(a, b, c)` or `<A, B>` cleanly with
    /// Wadler–Lindig wrapping and dangling comment preservation.
    pub(super) fn format_delimited_comma_list(
        &mut self,
        node: &SyntaxNode,
        open_kind: SyntaxKind,
        close_kind: SyntaxKind,
        allow_trailing_comma: bool,
    ) -> Doc<'a> {
        self.format_delimited_list(
            node,
            open_kind,
            close_kind,
            allow_trailing_comma,
            CommaListStyle::DetachedClose,
        )
    }

    /// Formats `(arg1, arg2, ...)` invocation argument lists.
    ///
    /// When the list breaks, the closing `)` stays on the final argument's line unless
    /// a leading comment on `)` or a trailing line comment on the final argument forces
    /// it onto its own line. Direct binary arguments align their operator continuations
    /// with the argument indentation rather than nesting another continuation level.
    pub(super) fn format_call_arg_list(&mut self, node: &SyntaxNode) -> Doc<'a> {
        self.format_delimited_list(
            node,
            SyntaxKind::LParen,
            SyntaxKind::RParen,
            false,
            CommaListStyle::CallArgs,
        )
    }

    fn format_delimited_list(
        &mut self,
        node: &SyntaxNode,
        open_kind: SyntaxKind,
        close_kind: SyntaxKind,
        allow_trailing_comma: bool,
        style: CommaListStyle,
    ) -> Doc<'a> {
        let children: Vec<SyntaxElement> = node.children_with_tokens().collect();
        let mut open_tok: Option<SyntaxToken> = None;
        let mut close_tok: Option<SyntaxToken> = None;
        let mut items: Vec<(Vec<SyntaxElement>, Option<SyntaxToken>)> = Vec::new();
        let mut current_elems: Vec<SyntaxElement> = Vec::new();

        for elem in children {
            match &elem {
                SyntaxElement::Token(t) if t.kind() == open_kind && open_tok.is_none() => {
                    open_tok = Some(t.clone());
                }
                SyntaxElement::Token(t) if t.kind() == close_kind => {
                    close_tok = Some(t.clone());
                }
                SyntaxElement::Token(t) if t.kind() == SyntaxKind::Comma => {
                    items.push((std::mem::take(&mut current_elems), Some(t.clone())));
                }
                _ => current_elems.push(elem),
            }
        }
        if !current_elems.is_empty() {
            items.push((current_elems, None));
        }

        let open_doc = open_tok.as_ref().map_or(Doc::Empty, |t| self.token(t));
        let is_call_args = matches!(style, CommaListStyle::CallArgs);

        if items.is_empty() {
            if let Some(close) = close_tok {
                if self.comments.has_unformatted_leading_comments(&close) {
                    let dangling = self.format_dangling_comments(&close);
                    let close_doc = self.token_without_leading(&close);
                    return self.b.concat([
                        open_doc,
                        self.b.indent(self.b.concat([self.b.hard_line(), dangling])),
                        self.b.hard_line(),
                        close_doc,
                    ]);
                }
                let close_doc = self.token(&close);
                return self.b.concat([open_doc, close_doc]);
            }
            return open_doc;
        }

        let mut item_docs = Vec::with_capacity(items.len() * 2);
        let total = items.len();
        for (idx, (elems, comma_tok)) in items.into_iter().enumerate() {
            if idx > 0 {
                item_docs.push(self.b.soft_line_or_space());
            }
            if elems.len() == 1
                && let SyntaxElement::Node(n) = &elems[0]
                && n.kind() == SyntaxKind::BinaryExpr
            {
                item_docs.push(expr::format_binary_expr_aligned(self, n));
            } else {
                for e in &elems {
                    item_docs.push(self.element(e));
                }
            }
            if let Some(comma) = comma_tok {
                let is_trailing_comma = idx + 1 == total;
                if !is_trailing_comma || allow_trailing_comma {
                    item_docs.push(self.token(&comma));
                } else {
                    // Preserve any comments attached to a dropped trailing comma without emitting `,`.
                    let leading = self.format_leading_comments(&comma);
                    let trailing = self.format_trailing_comments(&comma);
                    item_docs.push(self.b.concat([leading, trailing]));
                }
            }
        }

        let close_has_leading = close_tok
            .as_ref()
            .is_some_and(|close| self.comments.has_unformatted_leading_comments(close));
        let close_doc = if let Some(close) = close_tok {
            if close_has_leading {
                let dangling = self.format_dangling_comments(&close);
                item_docs.push(self.b.hard_line());
                item_docs.push(dangling);
                self.token_without_leading(&close)
            } else {
                self.token(&close)
            }
        } else {
            self.b.empty()
        };

        let inner = self
            .b
            .concat([self.b.soft_line(), self.b.concat(item_docs)]);
        if is_call_args && !close_has_leading {
            // `)` hugs the final argument. A trailing line comment on that argument
            // makes the printer insert the line break before `)` at the group indent.
            self.b.group(
                self.b
                    .concat([open_doc, self.b.continuation_indent(inner), close_doc]),
            )
        } else {
            self.b.group(self.b.concat([
                open_doc,
                self.b.continuation_indent(inner),
                self.b.soft_line(),
                close_doc,
            ]))
        }
    }
}

/// Closing-delimiter layout for delimited comma lists.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CommaListStyle {
    /// Closing delimiter moves onto its own line when the list breaks.
    DetachedClose,
    /// Method/constructor invocation arguments: attach `)` to the final argument.
    CallArgs,
}

/// Returns `true` if at least one blank line separates `prev` and `curr` after `after`
/// (or from the start when `after` is `None`) before any leading comments on `curr`.
///
/// Because the CST attaches the first line terminator after a token as `trailing_trivia`
/// and any subsequent blank lines as `leading_trivia` on the next token, a single blank
/// line between adjacent tokens contributes one newline to each side of the boundary.
pub(super) fn has_blank_line_between_after(
    prev: &SyntaxNode,
    curr: &SyntaxNode,
    after: Option<Utf8Offset>,
) -> bool {
    let (Some(prev_last), Some(curr_first)) = (prev.last_token(), curr.first_token()) else {
        return false;
    };
    has_blank_line_between_tokens_after(&prev_last, &curr_first, after)
}

pub(super) fn has_blank_line_between_tokens_after(
    prev_last: &SyntaxToken,
    curr_first: &SyntaxToken,
    after: Option<Utf8Offset>,
) -> bool {
    let mut leading_newlines = 0usize;
    for piece in curr_first.leading_trivia() {
        if let Some(limit) = after
            && piece.range().start() < limit
        {
            continue;
        }
        match piece.kind() {
            SyntaxKind::Newline => {
                leading_newlines += 1;
                if leading_newlines >= 2 {
                    return true;
                }
            }
            SyntaxKind::Whitespace => {}
            _ => break,
        }
    }

    if leading_newlines == 0 {
        return false;
    }

    if prev_last.full_range().end() != curr_first.full_range().start() {
        return false;
    }

    for piece in prev_last.trailing_trivia().into_iter().rev() {
        if let Some(limit) = after
            && piece.range().start() < limit
        {
            continue;
        }
        match piece.kind() {
            SyntaxKind::Newline => return true,
            SyntaxKind::Whitespace => {}
            _ => return false,
        }
    }

    false
}
