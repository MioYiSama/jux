//! Type, type parameter, type argument, and bounded memoized `<...>` lookahead parsing.

use crate::kind::SyntaxKind;
use crate::parser::{CompletedMarker, MAX_LOOKAHEAD_DEPTH, Parser};

impl Parser<'_> {
    /// Parses a Java type (primitive, `void`, `var`, class/interface type with optional
    /// type arguments and type-use annotations, and trailing array dimensions).
    pub(super) fn parse_type(&mut self) -> Option<CompletedMarker> {
        self.parse_type_inner(TypeOptions::STANDARD)
    }

    /// Parses a type allowing `var` (e.g. local variable, enhanced `for`, lambda, pattern).
    pub(super) fn parse_type_or_var(&mut self) -> Option<CompletedMarker> {
        self.parse_type_inner(TypeOptions::ALLOW_VAR)
    }

    /// Parses a reference type (class/interface type + optional array dimensions, or primitive array).
    ///
    /// Bare primitives and `void` are rejected with a targeted diagnostic; primitive array
    /// types such as `int[]` remain valid reference types.
    pub(super) fn parse_reference_type(&mut self) -> Option<CompletedMarker> {
        self.parse_type_inner(TypeOptions::REFERENCE)
    }

    /// Parses the type operand of an `instanceof` test.
    ///
    /// Bare primitive types are accepted here (their use is gated semantically by the
    /// primitive patterns language feature); `void` is still rejected.
    pub(super) fn parse_instanceof_type(&mut self) -> Option<CompletedMarker> {
        self.parse_type_inner(TypeOptions::INSTANCEOF)
    }

    fn parse_type_inner(&mut self, opts: TypeOptions) -> Option<CompletedMarker> {
        self.with_depth(None, |p| {
            let after_annotations = p.skip_annotations_from(p.pos());
            let is_void = p.kind_at(after_annotations) == SyntaxKind::VoidKw;
            let primitive_base = p.current().is_primitive_type()
                || p.at(SyntaxKind::VoidKw)
                || (p.at(SyntaxKind::At)
                    && (p.kind_at(after_annotations).is_primitive_type()
                        || p.kind_at(after_annotations) == SyntaxKind::VoidKw));
            let base = if primitive_base {
                if p.current().is_primitive_type() || p.at(SyntaxKind::VoidKw) {
                    let m = p.start();
                    p.bump();
                    m.complete(p, SyntaxKind::PrimitiveType)
                } else {
                    p.parse_annotated_primitive_type()
                }
            } else if opts.allow_var && p.at_contextual_kw("var") && p.nth(1) != SyntaxKind::Dot {
                let m = p.start();
                p.bump_remap(SyntaxKind::VarKw);
                m.complete(p, SyntaxKind::VarType)
            } else if p.at(SyntaxKind::At) || p.at_ident() {
                p.parse_class_type()?
            } else {
                return None;
            };

            // Trailing array dimensions: `T[][]` or `T @Ann [] @Ann2 []`.
            if p.at_array_dim() {
                if is_void {
                    p.error("void cannot be an array element type");
                }
                let m = base.precede(p);
                while p.at_array_dim() {
                    p.parse_array_dim();
                }
                Some(m.complete(p, SyntaxKind::ArrayType))
            } else {
                if !opts.allow_void && is_void {
                    p.error("void is not a valid reference type");
                } else if !opts.allow_primitive && primitive_base {
                    p.error("primitive type is not a valid reference type");
                }
                Some(base)
            }
        })
    }

    fn parse_annotated_primitive_type(&mut self) -> CompletedMarker {
        let m = self.start();
        while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_annotation();
        }
        self.bump();
        m.complete(self, SyntaxKind::PrimitiveType)
    }

    /// Parses a qualified class/interface type (`@A Outer<T>.@B Inner<U>`).
    pub(super) fn parse_class_type(&mut self) -> Option<CompletedMarker> {
        if !self.at(SyntaxKind::At) && !self.at_ident() {
            return None;
        }
        let m = self.start();
        self.parse_class_type_segment();

        while self.at(SyntaxKind::Dot) {
            // Stop before `.class`, `.this`, `.super`, `.new`, `.*`.
            if matches!(
                self.nth(1),
                SyntaxKind::ClassKw
                    | SyntaxKind::ThisKw
                    | SyntaxKind::SuperKw
                    | SyntaxKind::NewKw
                    | SyntaxKind::Star
            ) {
                break;
            }
            // Only continue if followed by `@Ann` or `Ident`.
            if self.nth(1) != SyntaxKind::At && self.nth(1) != SyntaxKind::Ident {
                break;
            }
            self.bump(); // `.`
            self.parse_class_type_segment();
        }

        Some(m.complete(self, SyntaxKind::ClassType))
    }

    pub(super) fn parse_class_type_segment(&mut self) {
        let m = self.start();
        while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_annotation();
        }
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected type name");
        }
        if self.at(SyntaxKind::Lt) {
            self.parse_type_arg_list();
        }
        m.complete(self, SyntaxKind::ClassTypeSegment);
    }

    /// Parses `<TypeArg, ...>` or diamond `<>`.
    pub(super) fn parse_type_arg_list(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::Lt);

        if !self.at(SyntaxKind::Gt) {
            loop {
                let start_pos = self.pos();
                self.parse_type_arg();
                if !self.eat(SyntaxKind::Comma) {
                    break;
                }
                if self.at(SyntaxKind::Gt) || self.is_eof() {
                    break;
                }
                if self.pos() == start_pos {
                    self.error_and_bump("expected type argument");
                    break;
                }
            }
        }

        self.expect(SyntaxKind::Gt);
        m.complete(self, SyntaxKind::TypeArgList);
    }

    fn parse_type_arg(&mut self) {
        if self.at_wildcard_start() {
            let m = self.start();
            while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
                self.parse_annotation();
            }
            self.expect(SyntaxKind::Question);
            if self.eat(SyntaxKind::ExtendsKw) || self.eat(SyntaxKind::SuperKw) {
                let bound = self.parse_reference_type();
                self.expect_type(bound, "wildcard bound");
            }
            m.complete(self, SyntaxKind::WildcardType);
        } else if self.parse_reference_type().is_none() {
            self.error("expected type argument");
        }
    }

    fn at_wildcard_start(&self) -> bool {
        let idx = self.skip_annotations_from(self.pos);
        self.kind_at(idx) == SyntaxKind::Question
    }

    /// Parses `<T extends A & B, U>` type parameter list on declarations and generic methods.
    pub(super) fn parse_type_param_list(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::Lt);

        if !self.at(SyntaxKind::Gt) {
            loop {
                let start_pos = self.pos();
                self.parse_type_param();
                if !self.eat(SyntaxKind::Comma) {
                    break;
                }
                if self.at(SyntaxKind::Gt) || self.is_eof() {
                    break;
                }
                if self.pos() == start_pos {
                    self.error_and_bump("expected type parameter");
                    break;
                }
            }
        }

        self.expect(SyntaxKind::Gt);
        m.complete(self, SyntaxKind::TypeParamList);
    }

    fn parse_type_param(&mut self) {
        let m = self.start();
        while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_annotation();
        }
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected type parameter name");
        }
        if self.at(SyntaxKind::ExtendsKw) {
            let bm = self.start();
            self.bump(); // `extends`
            let bound = self.parse_reference_type();
            self.expect_type(bound, "type parameter extends");
            while self.eat(SyntaxKind::Amp) {
                let bound = self.parse_reference_type();
                self.expect_type(bound, "type bound `&`");
            }
            bm.complete(self, SyntaxKind::TypeBound);
        }
        m.complete(self, SyntaxKind::TypeParam);
    }

    /// Returns `true` if the current position starts a type-annotated or bare `[]` dimension.
    #[inline]
    pub(super) fn at_array_dim(&self) -> bool {
        let idx = self.skip_annotations_from(self.pos);
        self.kind_at(idx) == SyntaxKind::LBracket && self.kind_at(idx + 1) == SyntaxKind::RBracket
    }

    /// Parses a single `[@Ann] []` array dimension.
    pub(super) fn parse_array_dim(&mut self) {
        let m = self.start();
        while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_annotation();
        }
        self.expect(SyntaxKind::LBracket);
        self.expect(SyntaxKind::RBracket);
        m.complete(self, SyntaxKind::ArrayDim);
    }

    /// Parses a dot-separated qualified name (`a.b.c`).
    pub(super) fn parse_qualified_name(&mut self) {
        let m = self.start();
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected identifier");
        }
        while self.at(SyntaxKind::Dot) && self.nth(1) == SyntaxKind::Ident {
            self.bump(); // `.`
            self.bump(); // ident
        }
        m.complete(self, SyntaxKind::QualifiedName);
    }

    // =========================================================================
    // Bounded Memoized Lookahead Helpers (O(N) worst-case guarantee)
    // =========================================================================

    /// Skips past any consecutive annotations starting at `idx`, returning the index
    /// of the first token after the annotations.
    pub(super) fn skip_annotations_from(&self, mut idx: usize) -> usize {
        let mut guard = 0usize;
        while self.kind_at(idx) == SyntaxKind::At
            && self.kind_at(idx + 1) != SyntaxKind::InterfaceKw
            && guard < 64
        {
            guard += 1;
            idx += 1; // `@`
            if self.kind_at(idx) != SyntaxKind::Ident {
                break;
            }
            idx += 1;
            while self.kind_at(idx) == SyntaxKind::Dot && self.kind_at(idx + 1) == SyntaxKind::Ident
            {
                idx += 2;
            }
            if self.kind_at(idx) == SyntaxKind::LParen {
                idx = self.skip_balanced_parens(idx);
            }
        }
        idx
    }

    /// Skips a balanced `(...)` group starting at `idx` (`kind_at(idx) == LParen`),
    /// returning the index immediately after the matching `)`.
    pub(super) fn skip_balanced_parens(&self, mut idx: usize) -> usize {
        if self.kind_at(idx) != SyntaxKind::LParen {
            return idx;
        }
        let mut depth = 0u32;
        while idx < self.tokens.len() {
            match self.kind_at(idx) {
                SyntaxKind::LParen => depth += 1,
                SyntaxKind::RParen => {
                    depth = depth.saturating_sub(1);
                    idx += 1;
                    if depth == 0 {
                        return idx;
                    }
                    continue;
                }
                _ => {}
            }
            idx += 1;
        }
        idx
    }

    /// Speculatively checks (with memoization) whether `<` at `idx` is a syntactically
    /// valid generic type argument list `<...>` and returns the token index after `>`
    /// if valid.
    pub(super) fn probe_type_arg_list(&mut self, idx: usize) -> Option<usize> {
        if self.kind_at(idx) != SyntaxKind::Lt {
            return None;
        }
        if let Some(&cached) = self.generic_arg_cache.get(&idx)
            && !cached
        {
            return None;
        }
        let end = self.scan_type_arg_list(idx, 0);
        self.generic_arg_cache.insert(idx, end.is_some());
        end
    }

    /// Scans `< TypeArg (, TypeArg)* >` or `<>` without emitting events, bounded by
    /// [`MAX_LOOKAHEAD_DEPTH`].
    pub(super) fn scan_type_arg_list(&self, mut idx: usize, depth: u16) -> Option<usize> {
        if depth >= MAX_LOOKAHEAD_DEPTH || self.kind_at(idx) != SyntaxKind::Lt {
            return None;
        }
        idx += 1; // `<`
        if self.kind_at(idx) == SyntaxKind::Gt {
            return Some(idx + 1); // diamond `<>`
        }
        loop {
            idx = self.scan_type_arg(idx, depth + 1)?;
            if self.kind_at(idx) == SyntaxKind::Comma {
                idx += 1;
                continue;
            }
            if self.kind_at(idx) == SyntaxKind::Gt {
                return Some(idx + 1);
            }
            return None;
        }
    }

    fn scan_type_arg(&self, mut idx: usize, depth: u16) -> Option<usize> {
        if depth >= MAX_LOOKAHEAD_DEPTH {
            return None;
        }
        idx = self.skip_annotations_from(idx);
        if self.kind_at(idx) == SyntaxKind::Question {
            idx += 1;
            if matches!(
                self.kind_at(idx),
                SyntaxKind::ExtendsKw | SyntaxKind::SuperKw
            ) {
                idx += 1;
                return self.scan_type(idx, depth + 1);
            }
            return Some(idx);
        }
        self.scan_type(idx, depth + 1)
    }

    /// Scans a Java type (primitive, `var`, or reference type + array dims) starting at `idx`,
    /// returning the token index immediately after the type.
    pub(super) fn scan_type(&self, mut idx: usize, depth: u16) -> Option<usize> {
        if depth >= MAX_LOOKAHEAD_DEPTH {
            return None;
        }
        idx = self.skip_annotations_from(idx);
        if self.kind_at(idx).is_primitive_type() || self.kind_at(idx) == SyntaxKind::VoidKw {
            idx += 1;
        } else if self.kind_at(idx) == SyntaxKind::Ident {
            idx = self.scan_class_type(idx, depth + 1)?;
        } else {
            return None;
        }

        // Trailing array dims `[@Ann []]*`.
        loop {
            let next = self.skip_annotations_from(idx);
            if self.kind_at(next) == SyntaxKind::LBracket
                && self.kind_at(next + 1) == SyntaxKind::RBracket
            {
                idx = next + 2;
            } else {
                break;
            }
        }
        Some(idx)
    }

    fn scan_class_type(&self, mut idx: usize, depth: u16) -> Option<usize> {
        if depth >= MAX_LOOKAHEAD_DEPTH {
            return None;
        }
        loop {
            idx = self.skip_annotations_from(idx);
            if self.kind_at(idx) != SyntaxKind::Ident {
                return None;
            }
            idx += 1;
            if self.kind_at(idx) == SyntaxKind::Lt {
                idx = self.scan_type_arg_list(idx, depth + 1)?;
            }
            if self.kind_at(idx) == SyntaxKind::Dot
                && (self.kind_at(idx + 1) == SyntaxKind::Ident
                    || self.kind_at(idx + 1) == SyntaxKind::At)
            {
                idx += 1;
                continue;
            }
            break;
        }
        Some(idx)
    }
}

#[derive(Debug, Clone, Copy)]
struct TypeOptions {
    allow_var: bool,
    allow_primitive: bool,
    allow_void: bool,
}

impl TypeOptions {
    const STANDARD: Self = Self {
        allow_var: false,
        allow_primitive: true,
        allow_void: true,
    };
    const ALLOW_VAR: Self = Self {
        allow_var: true,
        allow_primitive: true,
        allow_void: true,
    };
    const REFERENCE: Self = Self {
        allow_var: false,
        allow_primitive: false,
        allow_void: false,
    };
    const INSTANCEOF: Self = Self {
        allow_var: false,
        allow_primitive: true,
        allow_void: false,
    };
}
