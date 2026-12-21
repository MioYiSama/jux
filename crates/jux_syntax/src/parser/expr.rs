//! Pratt expression parser, bounded memoized cast/lambda/generic disambiguation,
//! and Java 16–25 pattern parsing (type patterns, record patterns, primitive patterns,
//! unnamed `_` patterns).

use crate::kind::SyntaxKind;
use crate::parser::{CompletedMarker, Parser};

/// Binding power for prefix unary operators and casts.
const PREFIX_BP: u8 = 25;

/// Binding power for postfix operators (member access, call, index, `::`, `++`/`--`).
const POSTFIX_BP: u8 = 27;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LambdaPolicy {
    Allow,
    Disallow,
}

impl Parser<'_> {
    /// Parses a full Java expression, recording `msg` if no expression starts here.
    pub(super) fn parse_expr_or_error(&mut self, msg: &str) -> Option<CompletedMarker> {
        let res = self.parse_expr();
        if res.is_none() {
            self.error(msg);
        }
        res
    }

    /// Parses a Java `case` label constant expression or `when` guard (never treats
    /// the switch rule `->` as a lambda expression).
    pub(super) fn parse_case_expr(&mut self) -> Option<CompletedMarker> {
        self.parse_expr_bp(4, LambdaPolicy::Disallow)
    }

    /// Parses a full Java expression (including lambdas, assignments, ternaries,
    /// binary/unary/postfix operations, switches, and object/array creations).
    pub(super) fn parse_expr(&mut self) -> Option<CompletedMarker> {
        self.parse_expr_bp(1, LambdaPolicy::Allow)
    }

    fn parse_expr_bp(&mut self, min_bp: u8, lambda: LambdaPolicy) -> Option<CompletedMarker> {
        self.with_depth(None, |p| {
            // 1. Lambda expression (allowed at top level, assignment RHS, and ternary `:` branch;
            //    disallowed in `case` constant expressions and `when` guards).
            if lambda == LambdaPolicy::Allow && min_bp <= 3 && p.at_lambda_start() {
                return Some(p.parse_lambda_expr());
            }

            let mut lhs = p.parse_prefix_or_primary(lambda)?;

            loop {
                // 2. Postfix operators (`.`, `(`, `[`, `::`, `++`, `--`).
                if POSTFIX_BP >= min_bp && p.at_postfix_op() {
                    lhs = p.parse_postfix(lhs);
                    continue;
                }

                // 3. Ternary conditional `cond ? then_expr : else_expr` (right-assoc, bp 4/3).
                if p.at(SyntaxKind::Question) && 4 >= min_bp {
                    let m = lhs.precede(p);
                    p.bump(); // `?`
                    p.parse_expr_or_error("expected expression after `?`");
                    p.expect(SyntaxKind::Colon);
                    if p.parse_expr_bp(3, lambda).is_none() {
                        p.error("expected expression after `:`");
                    }
                    lhs = m.complete(p, SyntaxKind::TernaryExpr);
                    continue;
                }

                // 4. `instanceof` (relational precedence, bp 17/18).
                if p.at(SyntaxKind::InstanceofKw) && 17 >= min_bp {
                    let m = lhs.precede(p);
                    p.bump(); // `instanceof`
                    if p.at_parenthesized_pattern() {
                        let mut parens = 0;
                        while p.eat(SyntaxKind::LParen) {
                            parens += 1;
                        }
                        p.parse_pattern();
                        while parens > 0 {
                            if p.at(SyntaxKind::AmpAmp) {
                                let guard = p.start();
                                p.bump();
                                if p.parse_expr().is_none() {
                                    p.error("expected guard expression after &&");
                                }
                                guard.complete(p, SyntaxKind::Guard);
                            }
                            p.expect(SyntaxKind::RParen);
                            parens -= 1;
                        }
                    } else if p.at_pattern_start() {
                        p.parse_pattern();
                    } else if p.parse_instanceof_type().is_none() {
                        p.error("expected type or pattern after `instanceof`");
                    }
                    lhs = m.complete(p, SyntaxKind::InstanceofExpr);
                    continue;
                }

                // 5. Binary & assignment infix operators.
                let Some(op) = p.peek_infix_op() else {
                    break;
                };
                if op.l_bp < min_bp {
                    break;
                }

                if op.is_assign
                    && !matches!(
                        lhs.kind(p),
                        SyntaxKind::NameExpr
                            | SyntaxKind::FieldAccessExpr
                            | SyntaxKind::ArrayAccessExpr
                            | SyntaxKind::ParenExpr
                    )
                {
                    p.error("expected variable on left side of assignment");
                }
                let m = lhs.precede(p);
                p.bump_compound(op.kind, op.n_tokens);
                if p.parse_expr_bp(op.r_bp, lambda).is_none() {
                    p.error("expected right-hand operand");
                }
                let node_kind = if op.is_assign {
                    SyntaxKind::AssignExpr
                } else {
                    SyntaxKind::BinaryExpr
                };
                lhs = m.complete(p, node_kind);
            }

            Some(lhs)
        })
    }

    fn parse_prefix_or_primary(&mut self, lambda: LambdaPolicy) -> Option<CompletedMarker> {
        // Prefix unary operators: `+`, `-`, `~`, `!`, `++`, `--`.
        if matches!(
            self.current(),
            SyntaxKind::Plus
                | SyntaxKind::Minus
                | SyntaxKind::Tilde
                | SyntaxKind::Bang
                | SyntaxKind::PlusPlus
                | SyntaxKind::MinusMinus
        ) {
            let m = self.start();
            self.bump();
            if self.parse_expr_bp(PREFIX_BP, lambda).is_none() {
                self.error("expected operand");
            }
            return Some(m.complete(self, SyntaxKind::PrefixExpr));
        }

        // Cast `(Type) expr` or `(A & B) expr` (must be checked before parenthesized expr).
        if self.at(SyntaxKind::LParen) && self.at_cast_start() {
            return Some(self.parse_cast_expr(lambda));
        }

        self.parse_primary_expr()
    }

    fn parse_primary_expr(&mut self) -> Option<CompletedMarker> {
        match self.current() {
            SyntaxKind::IntLiteral
            | SyntaxKind::FloatLiteral
            | SyntaxKind::CharLiteral
            | SyntaxKind::StringLiteral
            | SyntaxKind::TextBlockLiteral
            | SyntaxKind::TrueKw
            | SyntaxKind::FalseKw
            | SyntaxKind::NullKw => {
                let m = self.start();
                self.bump();
                Some(m.complete(self, SyntaxKind::LiteralExpr))
            }
            SyntaxKind::ThisKw => {
                let m = self.start();
                self.bump();
                Some(m.complete(self, SyntaxKind::ThisExpr))
            }
            SyntaxKind::SuperKw => {
                let m = self.start();
                self.bump();
                Some(m.complete(self, SyntaxKind::SuperExpr))
            }
            SyntaxKind::SwitchKw => Some(self.parse_switch_expr()),
            SyntaxKind::NewKw => Some(self.parse_new_expr(None)),
            SyntaxKind::LParen => {
                let m = self.start();
                self.bump(); // `(`
                self.parse_expr_or_error("expected expression inside parentheses");
                self.expect(SyntaxKind::RParen);
                Some(m.complete(self, SyntaxKind::ParenExpr))
            }
            SyntaxKind::LBrace => Some(self.parse_array_init()),
            // Primitive / `void` class literal (`int.class`, `int[].class`, `void.class`)
            // or primitive array constructor reference (`int[]::new`).
            k if k.is_primitive_type() || k == SyntaxKind::VoidKw => {
                Some(self.parse_primitive_type_expr())
            }
            SyntaxKind::At
                if self
                    .scan_type(self.pos(), 0)
                    .is_some_and(|end| self.kind_at(end) == SyntaxKind::ColonColon) =>
            {
                let m = self.start();
                self.parse_type();
                self.parse_method_ref_tail();
                Some(m.complete(self, SyntaxKind::MethodRefExpr))
            }
            SyntaxKind::Ident => Some(self.parse_ident_primary_expr()),
            SyntaxKind::UnderscoreKw => {
                let m = self.start();
                self.bump();
                Some(m.complete(self, SyntaxKind::NameExpr))
            }
            _ => None,
        }
    }

    /// Parses `int.class`, `int[].class`, `void.class`, or `int[]::new`.
    fn parse_primitive_type_expr(&mut self) -> CompletedMarker {
        let m = self.start();
        self.parse_type();
        if self.at(SyntaxKind::Dot) && self.nth(1) == SyntaxKind::ClassKw {
            self.bump(); // `.`
            self.bump(); // `class`
            m.complete(self, SyntaxKind::ClassLiteralExpr)
        } else if self.at(SyntaxKind::ColonColon) {
            self.parse_method_ref_tail();
            m.complete(self, SyntaxKind::MethodRefExpr)
        } else {
            self.error("expected `.class` or `::` after primitive type");
            m.complete(self, SyntaxKind::Error)
        }
    }

    /// Parses an identifier-led primary expression:
    /// - Generic type method ref (`List<String>::size`, `Map<K, V>::new`)
    /// - Array type class literal / method ref (`String[].class`, `String[]::new`)
    /// - Simple `NameExpr` (further extended by postfix `.`, `(`, `[`, `::`)
    fn parse_ident_primary_expr(&mut self) -> CompletedMarker {
        // Check for generic type followed by `::` (e.g. `List<String>::size`, `Outer<A>.Inner<B>::new`).
        if self.at_generic_type_before_method_ref() {
            let m = self.start();
            self.parse_type();
            self.parse_method_ref_tail();
            return m.complete(self, SyntaxKind::MethodRefExpr);
        }

        // Check for array type followed by `.class` or `::` (e.g. `String[].class`, `Foo[][]::new`).
        if self.at_array_type_before_class_or_ref() {
            let m = self.start();
            self.parse_type();
            if self.at(SyntaxKind::Dot) && self.nth(1) == SyntaxKind::ClassKw {
                self.bump();
                self.bump();
                return m.complete(self, SyntaxKind::ClassLiteralExpr);
            }
            if self.at(SyntaxKind::ColonColon) {
                self.parse_method_ref_tail();
                return m.complete(self, SyntaxKind::MethodRefExpr);
            }
            return m.complete(self, SyntaxKind::Error);
        }

        let m = self.start();
        self.bump();
        m.complete(self, SyntaxKind::NameExpr)
    }

    fn at_generic_type_before_method_ref(&mut self) -> bool {
        // Fast check: only run lookahead if `<` appears right after ident or dotted ident.
        let mut idx = self.pos();
        let mut saw_lt = false;
        loop {
            if self.kind_at(idx) != SyntaxKind::Ident {
                return false;
            }
            idx += 1;
            if self.kind_at(idx) == SyntaxKind::Lt {
                let Some(after) = self.probe_type_arg_list(idx) else {
                    return false;
                };
                saw_lt = true;
                idx = after;
            }
            if self.kind_at(idx) == SyntaxKind::Dot && self.kind_at(idx + 1) == SyntaxKind::Ident {
                idx += 1;
                continue;
            }
            break;
        }
        if !saw_lt {
            return false;
        }
        while self.kind_at(idx) == SyntaxKind::LBracket
            && self.kind_at(idx + 1) == SyntaxKind::RBracket
        {
            idx += 2;
        }
        self.kind_at(idx) == SyntaxKind::ColonColon
    }

    fn at_array_type_before_class_or_ref(&self) -> bool {
        let Some(after_ty) = self.scan_type(self.pos(), 0) else {
            return false;
        };
        // Must have at least one `[]` dimension (otherwise postfix handles `Foo.class` / `Foo::bar`).
        if after_ty < self.pos() + 3 || self.kind_at(after_ty - 1) != SyntaxKind::RBracket {
            return false;
        }
        self.kind_at(after_ty) == SyntaxKind::ColonColon
            || (self.kind_at(after_ty) == SyntaxKind::Dot
                && self.kind_at(after_ty + 1) == SyntaxKind::ClassKw)
    }

    fn at_postfix_op(&self) -> bool {
        matches!(
            self.current(),
            SyntaxKind::Dot
                | SyntaxKind::LParen
                | SyntaxKind::LBracket
                | SyntaxKind::ColonColon
                | SyntaxKind::PlusPlus
                | SyntaxKind::MinusMinus
        )
    }

    fn parse_postfix(&mut self, lhs: CompletedMarker) -> CompletedMarker {
        match self.current() {
            SyntaxKind::Dot => {
                if matches!(
                    self.nth(1),
                    SyntaxKind::StringLiteral | SyntaxKind::TextBlockLiteral
                ) {
                    let m = lhs.precede(self);
                    self.bump();
                    self.bump();
                    return m.complete(self, SyntaxKind::TemplateExpr);
                }
                // `expr.class`
                if self.nth(1) == SyntaxKind::ClassKw {
                    let m = lhs.precede(self);
                    self.bump(); // `.`
                    self.bump(); // `class`
                    return m.complete(self, SyntaxKind::ClassLiteralExpr);
                }
                // `Type.this`
                if self.nth(1) == SyntaxKind::ThisKw {
                    let m = lhs.precede(self);
                    self.bump(); // `.`
                    self.bump(); // `this`
                    return m.complete(self, SyntaxKind::ThisExpr);
                }
                // `Type.super`
                if self.nth(1) == SyntaxKind::SuperKw {
                    let m = lhs.precede(self);
                    self.bump(); // `.`
                    self.bump(); // `super`
                    return m.complete(self, SyntaxKind::SuperExpr);
                }
                // `expr.new [<T>] Inner(args) [{ body }]`
                if self.nth(1) == SyntaxKind::NewKw {
                    let m = lhs.precede(self);
                    self.bump(); // `.`
                    return self.parse_new_expr(Some(m));
                }
                // `expr.<T, U>method(args)` or `expr.<T>super(args)` (JEP 513 qualified super)
                if self.nth(1) == SyntaxKind::Lt {
                    let m = lhs.precede(self);
                    self.bump(); // `.`
                    self.parse_type_arg_list();
                    if self.at_ident() || self.at(SyntaxKind::SuperKw) {
                        self.bump();
                    } else {
                        self.error("expected method name after explicit type arguments");
                    }
                    if self.at(SyntaxKind::LParen) {
                        self.parse_arg_list();
                    } else {
                        self.error("expected `(` after method name with type arguments");
                    }
                    return m.complete(self, SyntaxKind::CallExpr);
                }
                // `expr.field` (if followed by `(` next postfix iteration wraps as `CallExpr`!)
                let m = lhs.precede(self);
                self.bump(); // `.`
                if self.at_ident() {
                    self.bump();
                } else {
                    self.error("expected member name after `.`");
                }
                m.complete(self, SyntaxKind::FieldAccessExpr)
            }
            SyntaxKind::LParen => {
                let m = lhs.precede(self);
                self.parse_arg_list();
                m.complete(self, SyntaxKind::CallExpr)
            }
            SyntaxKind::LBracket => {
                let m = lhs.precede(self);
                self.bump(); // `[`
                if !self.at(SyntaxKind::RBracket) {
                    self.parse_expr();
                }
                self.expect(SyntaxKind::RBracket);
                m.complete(self, SyntaxKind::ArrayAccessExpr)
            }
            SyntaxKind::ColonColon => {
                let m = lhs.precede(self);
                self.parse_method_ref_tail();
                m.complete(self, SyntaxKind::MethodRefExpr)
            }
            SyntaxKind::PlusPlus | SyntaxKind::MinusMinus => {
                let m = lhs.precede(self);
                self.bump();
                m.complete(self, SyntaxKind::PostfixExpr)
            }
            _ => lhs,
        }
    }

    fn parse_method_ref_tail(&mut self) {
        self.expect(SyntaxKind::ColonColon);
        if self.at(SyntaxKind::Lt) {
            self.parse_type_arg_list();
        }
        if self.at_ident() || self.at(SyntaxKind::NewKw) {
            self.bump();
        } else {
            self.error("expected method name or `new` after `::`");
        }
    }

    pub(super) fn parse_arg_list(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::LParen);
        while !self.is_eof() && !self.at(SyntaxKind::RParen) {
            let start = self.pos();
            if self.parse_expr().is_none() {
                self.error_and_bump("expected argument expression");
            }
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            if self.pos() == start {
                break;
            }
        }
        self.expect(SyntaxKind::RParen);
        m.complete(self, SyntaxKind::ArgList);
    }

    fn parse_new_expr(&mut self, outer: Option<crate::parser::Marker>) -> CompletedMarker {
        let qualified = outer.is_some();
        let m = outer.unwrap_or_else(|| self.start());
        self.expect(SyntaxKind::NewKw);

        // Optional explicit constructor type arguments: `new <String> Foo()`.
        if self.at(SyntaxKind::Lt) {
            self.parse_type_arg_list();
        }

        // Optional type-use annotations before creator type (`new @NonNull Foo()`).
        // `parse_class_type` / primitive type handles leading annotations cleanly.
        let is_primitive = {
            let after_anns = self.skip_annotations_from(self.pos());
            self.kind_at(after_anns).is_primitive_type()
        };

        if is_primitive {
            let tm = self.start();
            while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
                self.parse_annotation();
            }
            self.bump();
            tm.complete(self, SyntaxKind::PrimitiveType);
            return self.parse_new_array_rest(m);
        }

        if qualified {
            let ty = self.start();
            self.parse_class_type_segment();
            ty.complete(self, SyntaxKind::ClassType);
        } else {
            let ty = self.parse_class_type();
            self.expect_type(ty, "new");
        }

        // Check for array creation: `new String[10][]` or `new String @Ann []{...}`.
        let next_after_anns = self.skip_annotations_from(self.pos());
        if self.kind_at(next_after_anns) == SyntaxKind::LBracket {
            return self.parse_new_array_rest(m);
        }

        // Object / anonymous class creation: `new Foo<Bar>(args) [{ body }]`.
        if self.at(SyntaxKind::LParen) {
            self.parse_arg_list();
        } else {
            self.error("expected `(` or `[` in `new` expression");
        }
        if self.at(SyntaxKind::LBrace) {
            self.parse_anonymous_class_body();
        }
        m.complete(self, SyntaxKind::NewExpr)
    }

    fn parse_new_array_rest(&mut self, m: crate::parser::Marker) -> CompletedMarker {
        loop {
            let next_after_anns = self.skip_annotations_from(self.pos());
            if self.kind_at(next_after_anns) != SyntaxKind::LBracket {
                break;
            }
            let dm = self.start();
            while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
                self.parse_annotation();
            }
            self.expect(SyntaxKind::LBracket);
            if !self.at(SyntaxKind::RBracket) {
                self.parse_expr();
            }
            self.expect(SyntaxKind::RBracket);
            dm.complete(self, SyntaxKind::ArrayDim);
        }
        if self.at(SyntaxKind::LBrace) {
            self.parse_array_init();
        }
        m.complete(self, SyntaxKind::NewArrayExpr)
    }

    // JLS 10.6 and 9.7.1 allow a trailing comma even without an element list.
    pub(super) fn eat_empty_list_comma(&mut self) {
        if self.at(SyntaxKind::Comma) && self.nth(1) == SyntaxKind::RBrace {
            self.bump();
        }
    }

    pub(super) fn parse_array_init(&mut self) -> CompletedMarker {
        self.with_depth_or_else(
            |p| p.recover_balanced_group(SyntaxKind::LBrace, SyntaxKind::RBrace),
            |p| {
                let m = p.start();
                p.expect(SyntaxKind::LBrace);
                p.eat_empty_list_comma();
                while !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                    let start = p.pos();
                    if p.at(SyntaxKind::LBrace) {
                        p.parse_array_init();
                    } else if p.parse_expr().is_none() {
                        p.error_and_bump("expected array element expression");
                    }
                    if !p.eat(SyntaxKind::Comma) {
                        break;
                    }
                    if p.pos() == start {
                        break;
                    }
                }
                p.expect(SyntaxKind::RBrace);
                m.complete(p, SyntaxKind::ArrayInit)
            },
        )
    }

    fn parse_switch_expr(&mut self) -> CompletedMarker {
        let m = self.start();
        self.expect(SyntaxKind::SwitchKw);
        self.expect(SyntaxKind::LParen);
        self.parse_expr_or_error("expected switch selector expression");
        self.expect(SyntaxKind::RParen);
        self.parse_switch_block();
        m.complete(self, SyntaxKind::SwitchExpr)
    }

    // =========================================================================
    // Lambda Expressions (Memoized Lookahead)
    // =========================================================================

    fn at_lambda_start(&mut self) -> bool {
        let pos = self.pos();
        // Single untyped parameter: `x -> ...` or `_ -> ...`.
        if matches!(self.current(), SyntaxKind::Ident | SyntaxKind::UnderscoreKw)
            && self.nth(1) == SyntaxKind::Arrow
        {
            return true;
        }
        if !self.at(SyntaxKind::LParen) {
            return false;
        }
        if let Some(&cached) = self.lambda_cache.get(&pos) {
            return cached;
        }
        let after = self.skip_balanced_parens(pos);
        let is_lambda = self.kind_at(after) == SyntaxKind::Arrow;
        self.lambda_cache.insert(pos, is_lambda);
        is_lambda
    }

    fn parse_lambda_expr(&mut self) -> CompletedMarker {
        let m = self.start();
        if matches!(self.current(), SyntaxKind::Ident | SyntaxKind::UnderscoreKw) {
            let pm = self.start();
            self.bump();
            pm.complete(self, SyntaxKind::LambdaParam);
        } else {
            self.parse_lambda_param_list();
        }
        self.expect(SyntaxKind::Arrow);
        if self.at(SyntaxKind::LBrace) {
            self.parse_block();
        } else {
            self.parse_expr_or_error("expected lambda body");
        }
        m.complete(self, SyntaxKind::LambdaExpr)
    }

    fn parse_lambda_param_list(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::LParen);
        while !self.is_eof() && !self.at(SyntaxKind::RParen) {
            let start = self.pos();
            let pm = self.start();
            // Untyped parameter: `x` or `_` followed by `,` or `)`.
            if matches!(self.current(), SyntaxKind::Ident | SyntaxKind::UnderscoreKw)
                && matches!(self.nth(1), SyntaxKind::Comma | SyntaxKind::RParen)
            {
                self.bump();
            } else {
                // Typed or `var` lambda parameter: `[final | @Ann]* (Type | var) [@Ann ...] name`.
                self.parse_modifiers();
                self.parse_type_or_var();
                while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
                    self.parse_annotation();
                }
                self.eat(SyntaxKind::DotDotDot);
                if self.at_ident() || self.at(SyntaxKind::UnderscoreKw) {
                    self.bump();
                } else {
                    self.error("expected lambda parameter name");
                }
                while self.at_array_dim() {
                    self.parse_array_dim();
                }
            }
            pm.complete(self, SyntaxKind::LambdaParam);
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            if self.pos() == start {
                break;
            }
        }
        self.expect(SyntaxKind::RParen);
        m.complete(self, SyntaxKind::LambdaParamList);
    }

    // =========================================================================
    // Cast Disambiguation (JLS §15.16 + Memoized Lookahead)
    // =========================================================================

    fn at_cast_start(&mut self) -> bool {
        let pos = self.pos();
        if self.kind_at(pos) != SyntaxKind::LParen {
            return false;
        }
        if let Some(&cached) = self.cast_cache.get(&pos) {
            return cached;
        }
        let result = self.compute_at_cast_start(pos);
        self.cast_cache.insert(pos, result);
        result
    }

    fn compute_at_cast_start(&self, pos: usize) -> bool {
        let inner_start = pos + 1;
        let first_after_anns = self.skip_annotations_from(inner_start);
        let is_primitive = self.kind_at(first_after_anns).is_primitive_type();

        let Some(mut idx) = self.scan_type(inner_start, 0) else {
            return false;
        };

        // Optional intersection bounds in cast: `(Foo & Bar & Baz) x`.
        let mut is_intersection = false;
        while self.kind_at(idx) == SyntaxKind::Amp {
            is_intersection = true;
            idx += 1;
            let Some(next) = self.scan_type(idx, 0) else {
                return false;
            };
            idx = next;
        }

        if self.kind_at(idx) != SyntaxKind::RParen {
            return false;
        }

        let after = self.kind_at(idx + 1);
        // Never treat `(...) ->` as a cast; it's a lambda!
        if after == SyntaxKind::Arrow {
            return false;
        }

        if is_primitive && !is_intersection {
            // Primitive cast can be followed by ANY unary expression (including `+`, `-`, `++`, `--`).
            matches!(
                after,
                SyntaxKind::Plus
                    | SyntaxKind::Minus
                    | SyntaxKind::Tilde
                    | SyntaxKind::Bang
                    | SyntaxKind::PlusPlus
                    | SyntaxKind::MinusMinus
                    | SyntaxKind::LParen
                    | SyntaxKind::Ident
                    | SyntaxKind::UnderscoreKw
                    | SyntaxKind::ThisKw
                    | SyntaxKind::SuperKw
                    | SyntaxKind::NewKw
                    | SyntaxKind::SwitchKw
                    | SyntaxKind::IntLiteral
                    | SyntaxKind::FloatLiteral
                    | SyntaxKind::CharLiteral
                    | SyntaxKind::StringLiteral
                    | SyntaxKind::TextBlockLiteral
                    | SyntaxKind::TrueKw
                    | SyntaxKind::FalseKw
                    | SyntaxKind::NullKw
            )
        } else {
            // Reference / intersection cast (JLS §15.16): cannot be followed by `+`/`-`/`++`/`--`
            // (so `(x) - y` parses as subtraction, not cast of `-y`!).
            matches!(
                after,
                SyntaxKind::Tilde
                    | SyntaxKind::Bang
                    | SyntaxKind::LParen
                    | SyntaxKind::Ident
                    | SyntaxKind::UnderscoreKw
                    | SyntaxKind::ThisKw
                    | SyntaxKind::SuperKw
                    | SyntaxKind::NewKw
                    | SyntaxKind::SwitchKw
                    | SyntaxKind::IntLiteral
                    | SyntaxKind::FloatLiteral
                    | SyntaxKind::CharLiteral
                    | SyntaxKind::StringLiteral
                    | SyntaxKind::TextBlockLiteral
                    | SyntaxKind::TrueKw
                    | SyntaxKind::FalseKw
                    | SyntaxKind::NullKw
            )
        }
    }

    fn parse_cast_expr(&mut self, lambda: LambdaPolicy) -> CompletedMarker {
        let m = self.start();
        self.expect(SyntaxKind::LParen);
        if let Some(first_ty) = self.parse_type()
            && self.at(SyntaxKind::Amp)
        {
            let im = first_ty.precede(self);
            while self.eat(SyntaxKind::Amp) {
                self.parse_reference_type();
            }
            im.complete(self, SyntaxKind::IntersectionType);
        }
        self.expect(SyntaxKind::RParen);
        // Right operand of a cast can be a lambda (`(Runnable) () -> {}`) or unary expr.
        if lambda == LambdaPolicy::Allow && self.at_lambda_start() {
            self.parse_lambda_expr();
        } else if self.parse_expr_bp(PREFIX_BP, lambda).is_none() {
            self.error("expected cast operand");
        }
        m.complete(self, SyntaxKind::CastExpr)
    }

    // =========================================================================
    // Pattern Parsing (Java 16–25: Type, Record, Primitive, Unnamed `_`)
    // =========================================================================

    /// Checks whether the current position starts a Java pattern (used after
    /// `instanceof` and inside `switch` `case` labels).
    pub(super) fn at_pattern_start(&self) -> bool {
        let pos = self.pos();
        // Unnamed pattern `_`.
        if self.kind_at(pos) == SyntaxKind::UnderscoreKw {
            return true;
        }
        let mut idx = pos;
        let mut saw_mod = false;
        while self.kind_at(idx) == SyntaxKind::FinalKw
            || (self.kind_at(idx) == SyntaxKind::At
                && self.kind_at(idx + 1) != SyntaxKind::InterfaceKw)
        {
            saw_mod = true;
            if self.kind_at(idx) == SyntaxKind::At {
                idx = self.skip_annotations_from(idx);
            } else {
                idx += 1;
            }
        }

        // `var name` / `var _`
        if self.kind_at(idx) == SyntaxKind::Ident
            && self.text_at(idx) == "var"
            && matches!(
                self.kind_at(idx + 1),
                SyntaxKind::Ident | SyntaxKind::UnderscoreKw
            )
        {
            return true;
        }

        let Some(after_ty) = self.scan_type(idx, 0) else {
            return false;
        };

        // Type pattern: `Type name` or `Type _` (excluding contextual `when` guard keyword
        // in case labels like `case Foo when ...`? Wait: a constant expression cannot have `when`
        // unless it's a pattern, and `when` is never a pattern variable before `->` unless followed by `when`).
        if matches!(
            self.kind_at(after_ty),
            SyntaxKind::Ident | SyntaxKind::UnderscoreKw
        ) {
            return true;
        }

        // Record pattern: `Point(int x, int y)` or `Box<String>(var s)`.
        // Make sure it's not a constant expression call in `case` (Java `case` constant expressions
        // cannot be method calls, so `Type(...)` in `case` or `instanceof` is ALWAYS a record pattern!).
        if self.kind_at(after_ty) == SyntaxKind::LParen && !saw_mod {
            // Confirm `Type` isn't a primitive type (primitives cannot be record patterns).
            let first = self.skip_annotations_from(idx);
            if !self.kind_at(first).is_primitive_type() {
                return true;
            }
        }

        false
    }

    pub(super) fn parse_pattern(&mut self) {
        self.with_depth((), |p| {
            if p.at(SyntaxKind::UnderscoreKw) {
                let m = p.start();
                p.bump();
                m.complete(p, SyntaxKind::UnnamedPattern);
                return;
            }

            let m = p.start();
            let has_mod = p.parse_modifiers();
            if p.parse_type_or_var().is_none() {
                p.error("expected pattern type");
                m.complete(p, SyntaxKind::Error);
                return;
            }

            if !has_mod && p.at(SyntaxKind::LParen) {
                // Record deconstruction pattern: `Point(int x, int y)`
                let lm = p.start();
                p.bump(); // `(`
                while !p.is_eof() && !p.at(SyntaxKind::RParen) {
                    let start = p.pos();
                    p.parse_pattern();
                    if !p.eat(SyntaxKind::Comma) {
                        break;
                    }
                    if p.at(SyntaxKind::RParen) {
                        let missing = p.start();
                        p.error("expected pattern after comma");
                        missing.complete(p, SyntaxKind::Error);
                        break;
                    }
                    if p.pos() == start {
                        p.error_and_bump("expected nested pattern");
                        break;
                    }
                }
                p.expect(SyntaxKind::RParen);
                lm.complete(p, SyntaxKind::RecordPatternList);
                // Java 19 preview had optional record pattern variable name; Java 21 removed it.
                m.complete(p, SyntaxKind::RecordPattern);
            } else {
                // Type pattern: `[final | @Ann]* (Type | var) (Ident | _)`.
                if p.at_ident() || p.at(SyntaxKind::UnderscoreKw) {
                    p.bump();
                } else {
                    p.error("expected pattern variable name");
                }
                m.complete(p, SyntaxKind::TypePattern);
            }
        });
    }

    // =========================================================================
    // Pratt Infix Binding Power Table (including adjacent `>`/`=` re-gluing)
    // =========================================================================

    fn peek_infix_op(&self) -> Option<InfixOp> {
        let pos = self.pos();
        match self.current() {
            // Assignment (right-associative: l_bp = 2, r_bp = 1)
            SyntaxKind::Eq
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
            | SyntaxKind::UshrEq => Some(InfixOp::assign(self.current(), 1)),

            // Right-angle operators re-glued from atomic `>` / `=` tokens when adjacent.
            SyntaxKind::Gt => {
                let adj1 = self.is_adjacent(pos, pos + 1);
                let adj2 = adj1 && self.is_adjacent(pos + 1, pos + 2);
                let adj3 = adj2 && self.is_adjacent(pos + 2, pos + 3);
                if adj3
                    && self.nth(1) == SyntaxKind::Gt
                    && self.nth(2) == SyntaxKind::Gt
                    && self.nth(3) == SyntaxKind::Eq
                {
                    Some(InfixOp::assign(SyntaxKind::UshrEq, 4))
                } else if adj2 && self.nth(1) == SyntaxKind::Gt && self.nth(2) == SyntaxKind::Eq {
                    Some(InfixOp::assign(SyntaxKind::ShrEq, 3))
                } else if adj2 && self.nth(1) == SyntaxKind::Gt && self.nth(2) == SyntaxKind::Gt {
                    Some(InfixOp::binary(SyntaxKind::Ushr, 3, 19, 20))
                } else if adj1 && self.nth(1) == SyntaxKind::Gt {
                    Some(InfixOp::binary(SyntaxKind::Shr, 2, 19, 20))
                } else if adj1 && self.nth(1) == SyntaxKind::Eq {
                    Some(InfixOp::binary(SyntaxKind::GtEq, 2, 17, 18))
                } else {
                    Some(InfixOp::binary(SyntaxKind::Gt, 1, 17, 18))
                }
            }

            // Logical OR
            SyntaxKind::PipePipe => Some(InfixOp::binary(SyntaxKind::PipePipe, 1, 5, 6)),
            // Logical AND
            SyntaxKind::AmpAmp => Some(InfixOp::binary(SyntaxKind::AmpAmp, 1, 7, 8)),
            // Bitwise OR
            SyntaxKind::Pipe => Some(InfixOp::binary(SyntaxKind::Pipe, 1, 9, 10)),
            // Bitwise XOR
            SyntaxKind::Caret => Some(InfixOp::binary(SyntaxKind::Caret, 1, 11, 12)),
            // Bitwise AND
            SyntaxKind::Amp => Some(InfixOp::binary(SyntaxKind::Amp, 1, 13, 14)),
            // Equality
            SyntaxKind::EqEq | SyntaxKind::BangEq => {
                Some(InfixOp::binary(self.current(), 1, 15, 16))
            }
            // Relational
            SyntaxKind::Lt | SyntaxKind::LtEq | SyntaxKind::GtEq => {
                Some(InfixOp::binary(self.current(), 1, 17, 18))
            }
            // Shift
            SyntaxKind::Shl | SyntaxKind::Shr | SyntaxKind::Ushr => {
                Some(InfixOp::binary(self.current(), 1, 19, 20))
            }
            // Additive
            SyntaxKind::Plus | SyntaxKind::Minus => {
                Some(InfixOp::binary(self.current(), 1, 21, 22))
            }
            // Multiplicative
            SyntaxKind::Star | SyntaxKind::Slash | SyntaxKind::Percent => {
                Some(InfixOp::binary(self.current(), 1, 23, 24))
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct InfixOp {
    kind: SyntaxKind,
    n_tokens: u8,
    l_bp: u8,
    r_bp: u8,
    is_assign: bool,
}

impl InfixOp {
    #[inline]
    const fn binary(kind: SyntaxKind, n_tokens: u8, l_bp: u8, r_bp: u8) -> Self {
        Self {
            kind,
            n_tokens,
            l_bp,
            r_bp,
            is_assign: false,
        }
    }

    #[inline]
    const fn assign(kind: SyntaxKind, n_tokens: u8) -> Self {
        Self {
            kind,
            n_tokens,
            l_bp: 2,
            r_bp: 1,
            is_assign: true,
        }
    }
}
