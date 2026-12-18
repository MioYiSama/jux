//! Statement, block, Chameleon `LAZY_BLOCK`, switch, try-with-resources, and JEP 513
//! flexible constructor body parsing.

use crate::kind::SyntaxKind;
use crate::parser::decl::BodyContext;
use crate::parser::{CompletedMarker, ParseMode, Parser};

impl Parser<'_> {
    /// Parses a method, constructor, or initializer body: a Chameleon
    /// [`SyntaxKind::LazyBlock`] in [`ParseMode::Chameleon`], or a full
    /// [`SyntaxKind::Block`] in [`ParseMode::Full`].
    pub(super) fn parse_method_or_init_block(&mut self) {
        if self.mode() == ParseMode::Chameleon {
            self.parse_lazy_block();
        } else {
            self.parse_block();
        }
    }

    /// Parses a standalone `{ ... }` block (used when inflating a `LazyBlock` or
    /// performing block-level incremental reparsing).
    pub(super) fn parse_standalone_block(&mut self) {
        self.parse_block();
        while !self.is_eof() {
            let start = self.pos();
            self.error_and_bump("unexpected token after block");
            if self.pos() == start {
                self.bump();
            }
        }
    }

    fn parse_lazy_block(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::LBrace);
        self.bump_lazy_block_interior();
        self.expect(SyntaxKind::RBrace);
        m.complete(self, SyntaxKind::LazyBlock);
    }

    /// Parses a full `{ stmt* }` block.
    pub(super) fn parse_block(&mut self) {
        self.with_depth((), |p| {
            let m = p.start();
            p.expect(SyntaxKind::LBrace);
            while !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                let start = p.pos();
                p.parse_block_stmt();
                if p.pos() == start && !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                    p.error_and_bump("unexpected token in block");
                }
            }
            p.expect(SyntaxKind::RBrace);
            m.complete(p, SyntaxKind::Block);
        });
    }

    /// Parses a statement inside a block (including local variable and local type declarations).
    pub(super) fn parse_block_stmt(&mut self) {
        self.with_depth((), |p| {
            // 1. Local class / interface / enum / record declaration.
            if p.at_local_type_decl() {
                let m = p.start();
                p.parse_type_decl(None);
                m.complete(p, SyntaxKind::LocalTypeDeclStmt);
                return;
            }

            // 2. Contextual `yield expr;` (must be checked before local variable decl).
            if p.at_yield_stmt() {
                p.parse_yield_stmt();
                return;
            }

            // 3. Labeled statement: `label: stmt`.
            if p.at_ident() && p.nth(1) == SyntaxKind::Colon {
                p.parse_labeled_stmt();
                return;
            }

            // 4. Local variable declaration (`final var x = 1;`, `List<String> xs = ...;`).
            if p.at_local_var_decl() {
                p.parse_local_var_decl_stmt();
                return;
            }

            // 5. General statement (including JEP 513 explicit constructor invocations).
            p.parse_stmt();
        });
    }

    /// Parses a statement (outside block-only local declarations, e.g. `if` branch).
    pub(super) fn parse_stmt(&mut self) {
        self.with_depth((), |p| match p.current() {
            SyntaxKind::LBrace => p.parse_block(),
            SyntaxKind::Semi => {
                let m = p.start();
                p.bump();
                m.complete(p, SyntaxKind::EmptyStmt);
            }
            SyntaxKind::IfKw => p.parse_if_stmt(),
            SyntaxKind::ForKw => p.parse_for_stmt(),
            SyntaxKind::WhileKw => p.parse_while_stmt(),
            SyntaxKind::DoKw => p.parse_do_while_stmt(),
            SyntaxKind::SwitchKw => p.parse_switch_stmt(),
            SyntaxKind::TryKw => p.parse_try_stmt(),
            SyntaxKind::SynchronizedKw => p.parse_synchronized_stmt(),
            SyntaxKind::ReturnKw => p.parse_return_stmt(),
            SyntaxKind::ThrowKw => p.parse_throw_stmt(),
            SyntaxKind::BreakKw => p.parse_break_or_continue_stmt(SyntaxKind::BreakStmt),
            SyntaxKind::ContinueKw => p.parse_break_or_continue_stmt(SyntaxKind::ContinueStmt),
            SyntaxKind::AssertKw => p.parse_assert_stmt(),
            SyntaxKind::Ident if p.nth(1) == SyntaxKind::Colon => p.parse_labeled_stmt(),
            SyntaxKind::Ident if p.at_yield_stmt() => p.parse_yield_stmt(),
            _ if p.at_explicit_ctor_invocation() => p.parse_explicit_ctor_invocation(),
            _ => p.parse_expr_stmt(),
        });
    }

    fn at_local_type_decl(&self) -> bool {
        let mut idx = self.pos();
        while self.at_modifier_at(idx) {
            if self.kind_at(idx) == SyntaxKind::At {
                idx = self.skip_annotations_from(idx);
            } else if self.at_non_sealed_at(idx) {
                idx += 3;
            } else {
                idx += 1;
            }
        }
        self.at_type_decl_kw_at(idx)
    }

    /// Checks whether current position starts a contextual `yield expr;` statement
    /// rather than an identifier expression like `yield = 1;` or `yield++;`.
    fn at_yield_stmt(&self) -> bool {
        if !self.at_contextual_kw("yield") {
            return false;
        }
        // Empty or comma-separated argument lists cannot be parenthesized yield values.
        if self.nth(1) == SyntaxKind::LParen && self.yield_invocation_only() {
            return false;
        }
        // `yield` followed by assignment, postfix, member access, colon, or `;` is NOT a yield stmt.
        let next = self.nth(1);
        if matches!(
            next,
            SyntaxKind::Semi
                | SyntaxKind::Colon
                | SyntaxKind::Eq
                | SyntaxKind::PlusEq
                | SyntaxKind::MinusEq
                | SyntaxKind::StarEq
                | SyntaxKind::SlashEq
                | SyntaxKind::PercentEq
                | SyntaxKind::AmpEq
                | SyntaxKind::PipeEq
                | SyntaxKind::CaretEq
                | SyntaxKind::ShlEq
                | SyntaxKind::ShrEq
                | SyntaxKind::UshrEq
                | SyntaxKind::Dot
                | SyntaxKind::LBracket
                | SyntaxKind::RBrace
                | SyntaxKind::RParen
                | SyntaxKind::Comma
                | SyntaxKind::Eof
        ) {
            return false;
        }
        // `yield++;` / `yield--;` is postfix on variable `yield`, whereas `yield ++x;` is yield!
        if matches!(next, SyntaxKind::PlusPlus | SyntaxKind::MinusMinus)
            && matches!(
                self.nth(2),
                SyntaxKind::Semi | SyntaxKind::RBrace | SyntaxKind::Eof
            )
        {
            return false;
        }
        true
    }

    fn yield_invocation_only(&self) -> bool {
        let mut index = self.pos() + 2;
        let empty = self.kind_at(index) == SyntaxKind::RParen;
        let mut comma = false;
        let mut depth = 0usize;
        loop {
            match self.kind_at(index) {
                SyntaxKind::Eof => return false,
                SyntaxKind::Comma if depth == 0 => comma = true,
                SyntaxKind::RParen if depth == 0 => {
                    return self.kind_at(index + 1) != SyntaxKind::Arrow && (empty || comma);
                }
                SyntaxKind::Lt if depth == 0 => {
                    if let Some(end) = self.scan_type_arg_list(index, 0) {
                        index = end;
                        continue;
                    }
                }
                SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
                SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            index += 1;
        }
    }

    fn at_local_var_decl(&self) -> bool {
        self.at_var_decl_at(self.pos(), VarDeclTerminator::Stmt)
    }

    fn at_var_decl_at(&self, start: usize, term: VarDeclTerminator) -> bool {
        let mut idx = start;
        let mut saw_modifier = false;
        while self.kind_at(idx) == SyntaxKind::FinalKw
            || (self.kind_at(idx) == SyntaxKind::At
                && self.kind_at(idx + 1) != SyntaxKind::InterfaceKw)
        {
            saw_modifier = true;
            if self.kind_at(idx) == SyntaxKind::At {
                idx = self.skip_annotations_from(idx);
            } else {
                idx += 1;
            }
        }

        // `var x = ...` or `var _ = ...`
        let after_ty = if self.kind_at(idx) == SyntaxKind::Ident
            && self.text_at(idx) == "var"
            && matches!(
                self.kind_at(idx + 1),
                SyntaxKind::Ident | SyntaxKind::UnderscoreKw
            ) {
            idx + 1
        } else {
            let Some(end) = self.scan_type(idx, 0) else {
                return false;
            };
            end
        };

        if !matches!(
            self.kind_at(after_ty),
            SyntaxKind::Ident | SyntaxKind::UnderscoreKw
        ) {
            return false;
        }

        // Skip optional C-style array brackets after declarator name (`int a[] = ...`).
        let mut after_name = after_ty + 1;
        loop {
            let dim = self.skip_annotations_from(after_name);
            if self.kind_at(dim) != SyntaxKind::LBracket
                || self.kind_at(dim + 1) != SyntaxKind::RBracket
            {
                break;
            }
            after_name = dim + 2;
        }

        match term {
            VarDeclTerminator::Stmt => {
                saw_modifier
                    || matches!(
                        self.kind_at(after_name),
                        SyntaxKind::Eq | SyntaxKind::Semi | SyntaxKind::Comma
                    )
            }
            VarDeclTerminator::EnhancedFor => self.kind_at(after_name) == SyntaxKind::Colon,
            VarDeclTerminator::Resource => self.kind_at(after_name) == SyntaxKind::Eq,
        }
    }

    fn at_explicit_ctor_invocation(&self) -> bool {
        // `this(...)`, `super(...)`, `<T>this(...)`, `<T>super(...)`
        if matches!(self.current(), SyntaxKind::ThisKw | SyntaxKind::SuperKw)
            && self.nth(1) == SyntaxKind::LParen
        {
            return true;
        }
        if self.at(SyntaxKind::Lt)
            && let Some(after) = self.scan_type_arg_list(self.pos(), 0)
            && matches!(
                self.kind_at(after),
                SyntaxKind::ThisKw | SyntaxKind::SuperKw
            )
            && self.kind_at(after + 1) == SyntaxKind::LParen
        {
            return true;
        }
        false
    }

    fn parse_explicit_ctor_invocation(&mut self) {
        let m = self.start();
        if self.at(SyntaxKind::Lt) {
            self.parse_type_arg_list();
        }
        if matches!(self.current(), SyntaxKind::ThisKw | SyntaxKind::SuperKw) {
            self.bump();
        }
        self.parse_arg_list();
        self.expect(SyntaxKind::Semi);
        m.complete(self, SyntaxKind::ExplicitCtorInvocation);
    }

    fn parse_local_var_decl_stmt(&mut self) {
        let m = self.start();
        self.parse_modifiers();
        if self.parse_type_or_var().is_none() {
            self.error("expected local variable type");
        }
        self.parse_var_declarator();
        while self.eat(SyntaxKind::Comma) {
            self.parse_var_declarator();
        }
        if !self.eat(SyntaxKind::Semi) {
            self.error("expected `;` after local variable declaration");
        }
        m.complete(self, SyntaxKind::LocalVarDeclStmt);
    }

    fn parse_if_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::IfKw);
        self.expect(SyntaxKind::LParen);
        self.parse_expr_or_error("expected condition expression");
        self.expect(SyntaxKind::RParen);
        self.parse_stmt();
        if self.eat(SyntaxKind::ElseKw) {
            self.parse_stmt();
        }
        m.complete(self, SyntaxKind::IfStmt);
    }

    fn parse_for_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::ForKw);
        self.expect(SyntaxKind::LParen);

        if self.at_var_decl_at(self.pos(), VarDeclTerminator::EnhancedFor) {
            self.parse_modifiers();
            self.parse_type_or_var();
            if self.at_ident() || self.at(SyntaxKind::UnderscoreKw) {
                self.bump();
            } else {
                self.error("expected loop variable name");
            }
            while self.at_array_dim() {
                self.parse_array_dim();
            }
            self.expect(SyntaxKind::Colon);
            self.parse_expr_or_error("expected iterable expression");
            self.expect(SyntaxKind::RParen);
            self.parse_stmt();
            m.complete(self, SyntaxKind::EnhancedForStmt);
            return;
        }

        // Classic `for (init; cond; update) body`.
        if !self.at(SyntaxKind::Semi) {
            let init_m = self.start();
            if self.at_local_var_decl() {
                self.parse_modifiers();
                self.parse_type_or_var();
                self.parse_var_declarator();
                while self.eat(SyntaxKind::Comma) {
                    self.parse_var_declarator();
                }
            } else {
                self.parse_statement_expr();
                while self.eat(SyntaxKind::Comma) {
                    self.parse_statement_expr();
                }
            }
            init_m.complete(self, SyntaxKind::ForInit);
        }
        self.expect(SyntaxKind::Semi);

        if !self.at(SyntaxKind::Semi) && !self.at(SyntaxKind::RParen) {
            self.parse_expr();
        }
        self.expect(SyntaxKind::Semi);

        if !self.at(SyntaxKind::RParen) {
            let upd_m = self.start();
            self.parse_statement_expr();
            while self.eat(SyntaxKind::Comma) {
                self.parse_statement_expr();
            }
            upd_m.complete(self, SyntaxKind::ForUpdate);
        }
        self.expect(SyntaxKind::RParen);
        self.parse_stmt();
        m.complete(self, SyntaxKind::ForStmt);
    }

    fn parse_while_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::WhileKw);
        self.expect(SyntaxKind::LParen);
        self.parse_expr_or_error("expected condition expression");
        self.expect(SyntaxKind::RParen);
        self.parse_stmt();
        m.complete(self, SyntaxKind::WhileStmt);
    }

    fn parse_do_while_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::DoKw);
        self.parse_stmt();
        self.expect(SyntaxKind::WhileKw);
        self.expect(SyntaxKind::LParen);
        self.parse_expr_or_error("expected condition expression");
        self.expect(SyntaxKind::RParen);
        self.expect(SyntaxKind::Semi);
        m.complete(self, SyntaxKind::DoWhileStmt);
    }

    fn parse_switch_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::SwitchKw);
        self.expect(SyntaxKind::LParen);
        self.parse_expr_or_error("expected switch selector expression");
        self.expect(SyntaxKind::RParen);
        self.parse_switch_block();
        m.complete(self, SyntaxKind::SwitchStmt);
    }

    pub(super) fn parse_switch_block(&mut self) {
        self.with_depth((), |p| {
            let m = p.start();
            p.expect(SyntaxKind::LBrace);
            while !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                let start = p.pos();
                if p.at(SyntaxKind::CaseKw) || p.at(SyntaxKind::DefaultKw) {
                    p.parse_switch_group_or_rule();
                } else {
                    p.error_and_bump("expected `case` or `default` in switch block");
                }
                if p.pos() == start && !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                    p.bump();
                }
            }
            p.expect(SyntaxKind::RBrace);
            m.complete(p, SyntaxKind::SwitchBlock);
        });
    }

    fn parse_switch_group_or_rule(&mut self) {
        let m = self.start();
        self.parse_switch_label();

        if self.eat(SyntaxKind::Arrow) {
            // Arrow switch rule (`case ... -> block | throw ...; | expr;`).
            if self.at(SyntaxKind::LBrace) {
                self.parse_block();
            } else if self.at(SyntaxKind::ThrowKw) {
                self.parse_throw_stmt();
            } else {
                self.parse_expr_or_error("expected switch rule body");
                self.expect(SyntaxKind::Semi);
            }
            m.complete(self, SyntaxKind::SwitchRule);
        } else {
            // Classic colon switch group (`case ...: (case ...:)* stmt*`).
            self.expect(SyntaxKind::Colon);
            while self.at(SyntaxKind::CaseKw) || self.at(SyntaxKind::DefaultKw) {
                // Only merge adjacent colon labels into the same group if the next label
                // is also colon-terminated, not an arrow rule.
                if self.is_arrow_switch_label_ahead() {
                    break;
                }
                self.parse_switch_label();
                self.expect(SyntaxKind::Colon);
            }
            while !self.is_eof()
                && !self.at(SyntaxKind::RBrace)
                && !self.at(SyntaxKind::CaseKw)
                && !self.at(SyntaxKind::DefaultKw)
            {
                let start = self.pos();
                self.parse_block_stmt();
                if self.pos() == start {
                    self.error_and_bump("unexpected token in switch group");
                }
            }
            m.complete(self, SyntaxKind::SwitchGroup);
        }
    }

    fn is_arrow_switch_label_ahead(&self) -> bool {
        let mut idx = self.pos();
        let mut paren = 0u32;
        let mut brace = 0u32;
        while idx < self.tokens.len() {
            match self.kind_at(idx) {
                SyntaxKind::LParen => paren += 1,
                SyntaxKind::RParen => paren = paren.saturating_sub(1),
                SyntaxKind::LBrace => brace += 1,
                SyntaxKind::RBrace => {
                    if brace == 0 {
                        return false;
                    }
                    brace -= 1;
                }
                SyntaxKind::Arrow if paren == 0 && brace == 0 => return true,
                SyntaxKind::Colon | SyntaxKind::Semi if paren == 0 && brace == 0 => return false,
                _ => {}
            }
            idx += 1;
        }
        false
    }

    // JEP 406/420 allowed case (Type binding && guard). Do not mistake
    // parenthesized constants for patterns on newer source levels.
    pub(super) fn at_parenthesized_pattern(&self) -> bool {
        if !self.at(SyntaxKind::LParen) {
            return false;
        }
        let mut i = self.pos() + 1;
        while self.kind_at(i) == SyntaxKind::LParen {
            i += 1;
        }
        self.scan_type(i, 0)
            .is_some_and(|j| self.kind_at(j) == SyntaxKind::Ident)
    }
    fn parse_switch_label(&mut self) {
        let m = self.start();
        if self.eat(SyntaxKind::DefaultKw) {
            m.complete(self, SyntaxKind::SwitchLabel);
            return;
        }
        self.expect(SyntaxKind::CaseKw);
        loop {
            let start = self.pos();
            let em = self.start();
            if self.at(SyntaxKind::DefaultKw) {
                // Java 21+: `case null, default -> ...`
                self.bump();
            } else if self.at_pattern_start() || self.at_parenthesized_pattern() {
                let mut parens = 0;
                while self.eat(SyntaxKind::LParen) {
                    parens += 1;
                }
                self.parse_pattern();
                loop {
                    if self.at(SyntaxKind::AmpAmp) {
                        let guard = self.start();
                        self.bump();
                        if self.parse_case_expr().is_none() {
                            self.error("expected guard expression after &&");
                        }
                        guard.complete(self, SyntaxKind::Guard);
                    }
                    if parens == 0 {
                        break;
                    }
                    self.expect(SyntaxKind::RParen);
                    parens -= 1;
                }
            } else if self.parse_case_expr().is_none() {
                self.error("expected case label expression or pattern");
            }
            em.complete(self, SyntaxKind::CaseLabelElem);

            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            if self.pos() == start {
                break;
            }
        }

        // Java 21+ pattern guard: `when <expr>` (use `parse_case_expr` so `when (cond) ->`
        // does not misparse the switch rule `->` as a lambda!).
        if self.at_contextual_kw("when") {
            let gm = self.start();
            self.bump_remap(SyntaxKind::WhenKw);
            if self.parse_case_expr().is_none() {
                self.error("expected guard expression after `when`");
            }
            gm.complete(self, SyntaxKind::Guard);
        }

        m.complete(self, SyntaxKind::SwitchLabel);
    }

    fn parse_try_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::TryKw);

        if self.at(SyntaxKind::LParen) {
            self.parse_resource_spec();
        }

        self.parse_block();

        while self.at(SyntaxKind::CatchKw) {
            self.parse_catch_clause();
        }

        if self.at(SyntaxKind::FinallyKw) {
            let fm = self.start();
            self.bump();
            self.parse_block();
            fm.complete(self, SyntaxKind::FinallyClause);
        }

        m.complete(self, SyntaxKind::TryStmt);
    }

    fn parse_resource_spec(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::LParen);
        while !self.is_eof() && !self.at(SyntaxKind::RParen) {
            let start = self.pos();
            if self.at(SyntaxKind::Semi) {
                self.error_and_bump("expected resource in try-with-resources");
                continue;
            }
            let rm = self.start();
            if self.at_var_decl_at(self.pos(), VarDeclTerminator::Resource) {
                self.parse_modifiers();
                self.parse_type_or_var();
                self.parse_var_declarator();
            } else {
                // Java 9+ effectively-final variable or field reference resource.
                self.parse_expr();
            }
            rm.complete(self, SyntaxKind::Resource);

            if !self.eat(SyntaxKind::Semi) {
                break;
            }
            if self.at(SyntaxKind::RParen) {
                // Optional trailing semicolon in try-with-resources.
                break;
            }
            if self.pos() == start {
                self.error_and_bump("expected resource in try-with-resources");
                break;
            }
        }
        self.expect(SyntaxKind::RParen);
        m.complete(self, SyntaxKind::ResourceSpec);
    }

    fn parse_catch_clause(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::CatchKw);
        self.expect(SyntaxKind::LParen);

        let pm = self.start();
        self.parse_modifiers();
        if let Some(first_ty) = self.parse_class_type()
            && self.at(SyntaxKind::Pipe)
        {
            let um = first_ty.precede(self);
            while self.eat(SyntaxKind::Pipe) {
                self.parse_class_type();
            }
            um.complete(self, SyntaxKind::UnionType);
        }
        if self.at_ident() || self.at(SyntaxKind::UnderscoreKw) {
            self.bump();
        } else {
            self.error("expected catch parameter name");
        }
        pm.complete(self, SyntaxKind::CatchParam);

        self.expect(SyntaxKind::RParen);
        self.parse_block();
        m.complete(self, SyntaxKind::CatchClause);
    }

    fn parse_synchronized_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::SynchronizedKw);
        self.expect(SyntaxKind::LParen);
        self.parse_expr_or_error("expected monitor expression");
        self.expect(SyntaxKind::RParen);
        self.parse_block();
        m.complete(self, SyntaxKind::SynchronizedStmt);
    }

    fn parse_return_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::ReturnKw);
        if !self.at(SyntaxKind::Semi) && !self.at(SyntaxKind::RBrace) && !self.is_eof() {
            self.parse_expr_or_error("expected return expression");
        }
        self.expect(SyntaxKind::Semi);
        m.complete(self, SyntaxKind::ReturnStmt);
    }

    fn parse_throw_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::ThrowKw);
        self.parse_expr_or_error("expected throwable expression");
        self.expect(SyntaxKind::Semi);
        m.complete(self, SyntaxKind::ThrowStmt);
    }

    fn parse_break_or_continue_stmt(&mut self, kind: SyntaxKind) {
        let m = self.start();
        self.bump(); // `break` or `continue`
        if self.at_ident() {
            self.bump();
        }
        self.expect(SyntaxKind::Semi);
        m.complete(self, kind);
    }

    fn parse_yield_stmt(&mut self) {
        let m = self.start();
        self.bump_remap(SyntaxKind::YieldKw);
        self.parse_expr_or_error("expected yield expression");
        self.expect(SyntaxKind::Semi);
        m.complete(self, SyntaxKind::YieldStmt);
    }

    fn parse_assert_stmt(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::AssertKw);
        self.parse_expr_or_error("expected assertion condition");
        if self.eat(SyntaxKind::Colon) {
            self.parse_expr_or_error("expected assertion detail expression");
        }
        self.expect(SyntaxKind::Semi);
        m.complete(self, SyntaxKind::AssertStmt);
    }

    fn parse_labeled_stmt(&mut self) {
        let m = self.start();
        self.bump(); // label ident
        self.expect(SyntaxKind::Colon);
        self.parse_stmt();
        m.complete(self, SyntaxKind::LabeledStmt);
    }

    fn parse_statement_expr(&mut self) -> Option<CompletedMarker> {
        let first = self.current();
        let expr = self.parse_expr()?;
        let valid = matches!(
            expr.kind(self),
            SyntaxKind::AssignExpr
                | SyntaxKind::PostfixExpr
                | SyntaxKind::CallExpr
                | SyntaxKind::TemplateExpr
                | SyntaxKind::NewExpr
        ) || (expr.kind(self) == SyntaxKind::PrefixExpr
            && matches!(first, SyntaxKind::PlusPlus | SyntaxKind::MinusMinus));
        if !valid {
            self.error("expected statement expression");
        }
        Some(expr)
    }

    fn parse_expr_stmt(&mut self) {
        let m = self.start();
        if self.parse_statement_expr().is_none() {
            self.error("expected statement");
            if !self.at_stmt_recovery() {
                self.bump();
            }
            m.complete(self, SyntaxKind::Error);
            return;
        }
        if !self.eat(SyntaxKind::Semi) {
            self.error_after_previous("expected `;` after expression");
        }
        m.complete(self, SyntaxKind::ExprStmt);
    }

    /// Parses an anonymous class body (used by `new Foo() { ... }`).
    pub(super) fn parse_anonymous_class_body(&mut self) {
        self.parse_class_body(BodyContext::Class);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarDeclTerminator {
    Stmt,
    EnhancedFor,
    Resource,
}
