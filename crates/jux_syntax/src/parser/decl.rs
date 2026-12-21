//! Declarations: compilation units (ordinary, modular, JEP 512 compact), packages,
//! imports (including JEP 511 `import module`), modules, classes, interfaces, enums,
//! annotations, records, fields, methods, constructors, and annotations.

use crate::kind::SyntaxKind;
use crate::parser::Parser;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BodyContext {
    Class,
    Record,
    CompactSourceFile,
}

impl Parser<'_> {
    /// Entry point for parsing an entire Java compilation unit.
    pub(super) fn parse_source_file(&mut self) {
        let root = self.start();
        let mut root_kind = SyntaxKind::CompilationUnit;

        // 1. Optional `package` declaration (may carry leading package annotations).
        if self.at_package_decl() {
            self.parse_package_decl();
        }

        // 2. Zero or more `import` declarations (including `import static` and JEP 511 `import module`).
        while self.at(SyntaxKind::ImportKw) || self.at(SyntaxKind::Semi) {
            if self.at(SyntaxKind::Semi) {
                self.parse_empty_decl();
            } else {
                self.parse_import_decl();
            }
        }

        // 3. Modular compilation unit (`[annotations] [open] module foo.bar { ... }`).
        if self.at_module_decl() {
            self.parse_module_decl();
            root_kind = SyntaxKind::ModuleCompilationUnit;
            while !self.is_eof() {
                let start = self.pos();
                if self.at(SyntaxKind::Semi) {
                    self.parse_empty_decl();
                } else {
                    self.error_and_bump("unexpected token after module declaration");
                }
                if self.pos() == start {
                    self.bump();
                }
            }
            root.complete(self, root_kind);
            return;
        }

        // 4. Top-level type declarations or JEP 512 compact source file members.
        while !self.is_eof() {
            let start_pos = self.pos();
            if self.at(SyntaxKind::Semi) {
                self.parse_empty_decl();
            } else if self.at(SyntaxKind::ImportKw) {
                // Recover gracefully if an import appears out of order.
                self.parse_import_decl();
            } else if self.at_top_level_type_decl() {
                self.parse_type_decl(None);
            } else if self.at_compact_member_start() {
                root_kind = SyntaxKind::CompactCompilationUnit;
                self.parse_member_decl(BodyContext::CompactSourceFile);
            } else {
                self.error_and_bump("expected top-level declaration");
            }

            if self.pos() == start_pos && !self.is_eof() {
                self.error_and_bump("unexpected token in compilation unit");
            }
        }

        root.complete(self, root_kind);
    }

    fn at_package_decl(&self) -> bool {
        let idx = self.skip_annotations_from(self.pos());
        self.kind_at(idx) == SyntaxKind::PackageKw
    }

    fn at_module_decl(&self) -> bool {
        let mut idx = self.skip_annotations_from(self.pos());
        if self.kind_at(idx) == SyntaxKind::Ident && self.text_at(idx) == "open" {
            idx += 1;
        }
        self.kind_at(idx) == SyntaxKind::Ident
            && self.text_at(idx) == "module"
            && self.kind_at(idx + 1) == SyntaxKind::Ident
    }

    fn at_top_level_type_decl(&self) -> bool {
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

    /// Detects JEP 512 compact source file top-level members (fields, methods, initializers).
    fn at_compact_member_start(&self) -> bool {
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
        if self.kind_at(idx) == SyntaxKind::LBrace {
            return true;
        }
        if self.kind_at(idx) == SyntaxKind::Lt {
            // Generic top-level method `<T> void foo() {}`.
            return true;
        }
        if self.kind_at(idx).is_primitive_type() || self.kind_at(idx) == SyntaxKind::VoidKw {
            return true;
        }
        // Reference type followed by identifier (`String greeting = ...;` or `List<String> items()`).
        if let Some(after_ty) = self.scan_type(idx, 0)
            && self.kind_at(after_ty) == SyntaxKind::Ident
        {
            return true;
        }
        false
    }

    fn parse_package_decl(&mut self) {
        let m = self.start();
        if self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_modifiers();
        }
        self.expect(SyntaxKind::PackageKw);
        self.parse_qualified_name();
        self.expect(SyntaxKind::Semi);
        m.complete(self, SyntaxKind::PackageDecl);
    }

    fn parse_import_decl(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::ImportKw);
        if self.at(SyntaxKind::StaticKw) {
            self.bump();
        } else if self.at_contextual_kw("module") && self.nth(1) == SyntaxKind::Ident {
            // JEP 511 module import: `import module java.base;`
            self.bump_remap(SyntaxKind::ModuleKw);
        }
        self.parse_qualified_name();
        if self.at(SyntaxKind::Dot) && self.nth(1) == SyntaxKind::Star {
            self.bump(); // `.`
            self.bump(); // `*`
        }
        self.expect(SyntaxKind::Semi);
        m.complete(self, SyntaxKind::ImportDecl);
    }

    fn parse_module_decl(&mut self) {
        let m = self.start();
        if self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_modifiers();
        }
        self.eat_contextual_kw("open", SyntaxKind::OpenKw);
        if !self.eat_contextual_kw("module", SyntaxKind::ModuleKw) {
            self.error("expected `module`");
        }
        self.parse_qualified_name();
        self.parse_module_body();
        m.complete(self, SyntaxKind::ModuleDecl);
    }

    fn parse_module_body(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::LBrace);
        while !self.is_eof() && !self.at(SyntaxKind::RBrace) {
            let start = self.pos();
            if self.at_contextual_kw("requires") {
                self.parse_requires_directive();
            } else if self.at_contextual_kw("exports") {
                self.parse_exports_or_opens_directive(
                    SyntaxKind::ExportsKw,
                    SyntaxKind::ExportsDirective,
                );
            } else if self.at_contextual_kw("opens") {
                self.parse_exports_or_opens_directive(
                    SyntaxKind::OpensKw,
                    SyntaxKind::OpensDirective,
                );
            } else if self.at_contextual_kw("uses") {
                let dm = self.start();
                self.bump_remap(SyntaxKind::UsesKw);
                self.parse_qualified_name();
                self.expect(SyntaxKind::Semi);
                dm.complete(self, SyntaxKind::UsesDirective);
            } else if self.at_contextual_kw("provides") {
                let dm = self.start();
                self.bump_remap(SyntaxKind::ProvidesKw);
                self.parse_qualified_name();
                if !self.eat_contextual_kw("with", SyntaxKind::WithKw) {
                    self.error("expected `with` in provides directive");
                }
                self.parse_qualified_name();
                while self.eat(SyntaxKind::Comma) {
                    self.parse_qualified_name();
                }
                self.expect(SyntaxKind::Semi);
                dm.complete(self, SyntaxKind::ProvidesDirective);
            } else if self.at(SyntaxKind::Semi) {
                self.parse_empty_decl();
            } else {
                self.error_and_bump("expected module directive");
            }
            if self.pos() == start && !self.is_eof() {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
        m.complete(self, SyntaxKind::ModuleBody);
    }

    fn parse_requires_directive(&mut self) {
        let m = self.start();
        self.bump_remap(SyntaxKind::RequiresKw);
        loop {
            if self.eat_contextual_kw("transitive", SyntaxKind::TransitiveKw) {
                continue;
            }
            if self.eat(SyntaxKind::StaticKw) {
                continue;
            }
            break;
        }
        self.parse_qualified_name();
        self.expect(SyntaxKind::Semi);
        m.complete(self, SyntaxKind::RequiresDirective);
    }

    fn parse_exports_or_opens_directive(&mut self, kw_kind: SyntaxKind, node_kind: SyntaxKind) {
        let m = self.start();
        self.bump_remap(kw_kind);
        self.parse_qualified_name();
        if self.eat_contextual_kw("to", SyntaxKind::ToKw) {
            self.parse_qualified_name();
            while self.eat(SyntaxKind::Comma) {
                self.parse_qualified_name();
            }
        }
        self.expect(SyntaxKind::Semi);
        m.complete(self, node_kind);
    }

    pub(super) fn parse_empty_decl(&mut self) {
        let m = self.start();
        self.bump(); // `;`
        m.complete(self, SyntaxKind::EmptyDecl);
    }

    // =========================================================================
    // Modifiers & Annotations
    // =========================================================================

    /// Parses a sequence of modifier keywords and annotations into a [`SyntaxKind::Modifiers`] node.
    ///
    /// Returns `true` if at least one modifier or annotation was parsed.
    pub(super) fn parse_modifiers(&mut self) -> bool {
        if !self.at_modifier() {
            return false;
        }
        let m = self.start();
        while self.at_modifier() {
            if self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
                self.parse_annotation();
            } else if self.at_non_sealed() {
                self.bump_compound(SyntaxKind::NonSealedKw, 3);
            } else if self.at_contextual_kw("sealed") {
                self.bump_remap(SyntaxKind::SealedKw);
            } else if self.at_contextual_kw("value") {
                self.bump_remap(SyntaxKind::ValueKw);
            } else {
                self.bump();
            }
        }
        m.complete(self, SyntaxKind::Modifiers);
        true
    }

    /// Parses `@Ann`, `@pkg.Ann(val)`, or `@Ann(k1 = v1, k2 = {a, b})`.
    pub(super) fn parse_annotation(&mut self) {
        self.with_depth_or_else(Self::recover_exhausted_annotation, |p| {
            let m = p.start();
            p.expect(SyntaxKind::At);
            p.parse_qualified_name();
            if p.at(SyntaxKind::LParen) {
                p.parse_annotation_arg_list();
            }
            m.complete(p, SyntaxKind::Annotation);
        });
    }

    fn recover_exhausted_annotation(&mut self) {
        let m = self.start();
        if !self.eat(SyntaxKind::At) && !self.is_eof() {
            self.bump();
        }
        if self.at_ident() {
            self.bump();
            while self.at(SyntaxKind::Dot) && self.nth(1) == SyntaxKind::Ident {
                self.bump();
                self.bump();
            }
        }
        if self.at(SyntaxKind::LParen) {
            self.consume_balanced_group(SyntaxKind::LParen, SyntaxKind::RParen);
        }
        m.complete(self, SyntaxKind::Error);
    }

    fn parse_annotation_arg_list(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::LParen);
        while !self.is_eof() && !self.at(SyntaxKind::RParen) {
            let start = self.pos();
            if self.at_ident() && self.nth(1) == SyntaxKind::Eq {
                let pm = self.start();
                self.bump(); // key
                self.bump(); // `=`
                let before_val = self.pos();
                self.parse_annotation_elem_value();
                if self.pos() == before_val
                    && !self.is_eof()
                    && !matches!(self.current(), SyntaxKind::Comma | SyntaxKind::RParen)
                {
                    self.error_and_bump("expected annotation element value");
                }
                pm.complete(self, SyntaxKind::AnnotationElemPair);
            } else {
                self.parse_annotation_elem_value();
                if self.pos() == start
                    && !self.is_eof()
                    && !matches!(self.current(), SyntaxKind::Comma | SyntaxKind::RParen)
                {
                    self.error_and_bump("expected annotation argument");
                }
            }
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            if self.at(SyntaxKind::RParen) {
                self.error("expected annotation argument after comma");
                break;
            }
            if self.pos() == start {
                break;
            }
        }
        self.expect(SyntaxKind::RParen);
        m.complete(self, SyntaxKind::AnnotationArgList);
    }

    pub(super) fn parse_annotation_elem_value(&mut self) {
        if self.at(SyntaxKind::At) {
            self.parse_annotation();
        } else if self.at(SyntaxKind::LBrace) {
            self.parse_annotation_array_init();
        } else {
            self.parse_expr_or_error("expected annotation element value");
        }
    }

    fn parse_annotation_array_init(&mut self) {
        self.with_depth_or_else(
            |p| {
                p.recover_balanced_group(SyntaxKind::LBrace, SyntaxKind::RBrace);
            },
            |p| {
                let m = p.start();
                p.expect(SyntaxKind::LBrace);
                p.eat_empty_list_comma();
                while !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                    let start = p.pos();
                    p.parse_annotation_elem_value();
                    if p.pos() == start
                        && !p.is_eof()
                        && !matches!(p.current(), SyntaxKind::Comma | SyntaxKind::RBrace)
                    {
                        p.error_and_bump("expected annotation element value");
                    }
                    if !p.eat(SyntaxKind::Comma) {
                        break;
                    }
                    if p.pos() == start {
                        break;
                    }
                }
                p.expect(SyntaxKind::RBrace);
                m.complete(p, SyntaxKind::AnnotationArrayInit);
            },
        );
    }

    // =========================================================================
    // Type Declarations
    // =========================================================================

    /// Parses a class, interface, `@interface`, enum, or record declaration.
    ///
    /// If `outer_marker` is `Some(m)`, modifiers were already parsed inside `m`.
    pub(super) fn parse_type_decl(&mut self, outer_marker: Option<crate::parser::Marker>) {
        let m = if let Some(existing) = outer_marker {
            existing
        } else {
            let m = self.start();
            self.parse_modifiers();
            m
        };

        match self.current() {
            SyntaxKind::ClassKw => self.parse_class_decl_rest(m),
            SyntaxKind::InterfaceKw => self.parse_interface_decl_rest(m),
            SyntaxKind::At if self.nth(1) == SyntaxKind::InterfaceKw => {
                self.parse_annotation_decl_rest(m);
            }
            SyntaxKind::EnumKw => self.parse_enum_decl_rest(m),
            SyntaxKind::Ident if self.at_contextual_kw("record") => {
                self.parse_record_decl_rest(m);
            }
            _ => {
                self.error("expected type declaration");
                if !self.is_eof() && !self.at(SyntaxKind::RBrace) {
                    self.bump();
                }
                m.complete(self, SyntaxKind::Error);
            }
        }
    }

    fn parse_class_decl_rest(&mut self, m: crate::parser::Marker) {
        self.expect(SyntaxKind::ClassKw);
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected class name");
        }
        if self.at(SyntaxKind::Lt) {
            self.parse_type_param_list();
        }
        if self.at(SyntaxKind::ExtendsKw) {
            let em = self.start();
            self.bump();
            let superclass = self.parse_class_type();
            self.expect_type(superclass, "extends");
            em.complete(self, SyntaxKind::ExtendsClause);
        }
        if self.at(SyntaxKind::ImplementsKw) {
            self.parse_implements_clause();
        }
        if self.at_contextual_kw("permits") {
            self.parse_permits_clause();
        }
        self.parse_class_body(BodyContext::Class);
        m.complete(self, SyntaxKind::ClassDecl);
    }

    fn parse_interface_decl_rest(&mut self, m: crate::parser::Marker) {
        self.expect(SyntaxKind::InterfaceKw);
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected interface name");
        }
        if self.at(SyntaxKind::Lt) {
            self.parse_type_param_list();
        }
        if self.at(SyntaxKind::ExtendsKw) {
            let em = self.start();
            self.bump();
            let superinterface = self.parse_class_type();
            self.expect_type(superinterface, "extends");
            while self.eat(SyntaxKind::Comma) {
                let superinterface = self.parse_class_type();
                self.expect_type(superinterface, "`,` in extends clause");
            }
            em.complete(self, SyntaxKind::ExtendsClause);
        }
        if self.at_contextual_kw("permits") {
            self.parse_permits_clause();
        }
        self.parse_class_body(BodyContext::Class);
        m.complete(self, SyntaxKind::InterfaceDecl);
    }

    fn parse_annotation_decl_rest(&mut self, m: crate::parser::Marker) {
        self.expect(SyntaxKind::At);
        self.expect(SyntaxKind::InterfaceKw);
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected annotation type name");
        }
        self.parse_annotation_body();
        m.complete(self, SyntaxKind::AnnotationDecl);
    }

    fn parse_enum_decl_rest(&mut self, m: crate::parser::Marker) {
        self.expect(SyntaxKind::EnumKw);
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected enum name");
        }
        if self.at(SyntaxKind::ImplementsKw) {
            self.parse_implements_clause();
        }
        self.parse_enum_body();
        m.complete(self, SyntaxKind::EnumDecl);
    }

    fn parse_record_decl_rest(&mut self, m: crate::parser::Marker) {
        self.bump_remap(SyntaxKind::RecordKw);
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected record name");
        }
        if self.at(SyntaxKind::Lt) {
            self.parse_type_param_list();
        }
        self.parse_record_header();
        if self.at(SyntaxKind::ImplementsKw) {
            self.parse_implements_clause();
        }
        self.parse_class_body(BodyContext::Record);
        m.complete(self, SyntaxKind::RecordDecl);
    }

    fn parse_implements_clause(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::ImplementsKw);
        let interface = self.parse_class_type();
        self.expect_type(interface, "implements");
        while self.eat(SyntaxKind::Comma) {
            let interface = self.parse_class_type();
            self.expect_type(interface, "`,` in implements clause");
        }
        m.complete(self, SyntaxKind::ImplementsClause);
    }

    fn parse_permits_clause(&mut self) {
        let m = self.start();
        self.bump_remap(SyntaxKind::PermitsKw);
        let permitted = self.parse_class_type();
        self.expect_type(permitted, "permits");
        while self.eat(SyntaxKind::Comma) {
            let permitted = self.parse_class_type();
            self.expect_type(permitted, "`,` in permits clause");
        }
        m.complete(self, SyntaxKind::PermitsClause);
    }

    fn parse_record_header(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::LParen);
        while !self.is_eof() && !self.at(SyntaxKind::RParen) {
            let start = self.pos();
            self.parse_record_component();
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            if self.pos() == start {
                self.error_and_bump("expected record component");
                break;
            }
        }
        self.expect(SyntaxKind::RParen);
        m.complete(self, SyntaxKind::RecordHeader);
    }

    fn parse_record_component(&mut self) {
        let m = self.start();
        if self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_modifiers();
        }
        if self.parse_type().is_none() {
            self.error("expected record component type");
        }
        // Optional varargs on last record component: `String @Ann ... args`.
        while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_annotation();
        }
        self.eat(SyntaxKind::DotDotDot);
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected record component name");
        }
        m.complete(self, SyntaxKind::RecordComponent);
    }

    // =========================================================================
    // Class / Enum / Annotation Bodies & Members
    // =========================================================================

    pub(super) fn parse_class_body(&mut self, ctx: BodyContext) {
        self.with_depth((), |p| {
            let m = p.start();
            p.expect(SyntaxKind::LBrace);
            while !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                let start = p.pos();
                p.parse_member_decl(ctx);
                if p.pos() == start && !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                    p.error_and_bump("unexpected token in class body");
                }
            }
            p.expect(SyntaxKind::RBrace);
            m.complete(p, SyntaxKind::ClassBody);
        });
    }

    fn parse_enum_body(&mut self) {
        self.with_depth((), |p| {
            let m = p.start();
            p.expect(SyntaxKind::LBrace);

            // Enum constants and their trailing comma are independently optional.
            if p.at(SyntaxKind::Comma) && matches!(p.nth(1), SyntaxKind::Semi | SyntaxKind::RBrace)
            {
                p.bump();
            }
            while !p.is_eof() && !p.at(SyntaxKind::RBrace) && !p.at(SyntaxKind::Semi) {
                let start = p.pos();
                p.parse_enum_constant();
                if p.eat(SyntaxKind::Comma) {
                    continue;
                }
                if p.pos() == start || p.at(SyntaxKind::RBrace) || p.at(SyntaxKind::Semi) {
                    break;
                }
                p.error_after_previous("expected `,`, `;`, or `}` after enum constant");
                if !p.at_ident() && !p.at(SyntaxKind::At) {
                    break;
                }
            }

            if p.eat(SyntaxKind::Semi) {
                while !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                    let start = p.pos();
                    p.parse_member_decl(BodyContext::Class);
                    if p.pos() == start && !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                        p.error_and_bump("unexpected token in enum body");
                    }
                }
            }

            p.expect(SyntaxKind::RBrace);
            m.complete(p, SyntaxKind::EnumBody);
        });
    }

    fn parse_enum_constant(&mut self) {
        let m = self.start();
        if self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_modifiers();
        }
        if self.at_ident() {
            self.bump();
        } else {
            self.error("expected enum constant name");
        }
        if self.at(SyntaxKind::LParen) {
            self.parse_arg_list();
        }
        if self.at(SyntaxKind::LBrace) {
            self.parse_class_body(BodyContext::Class);
        }
        m.complete(self, SyntaxKind::EnumConstant);
    }

    fn parse_annotation_body(&mut self) {
        self.with_depth((), |p| {
            let m = p.start();
            p.expect(SyntaxKind::LBrace);
            while !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                let start = p.pos();
                if p.at(SyntaxKind::Semi) {
                    p.parse_empty_decl();
                    continue;
                }
                let member = p.start();
                p.parse_modifiers();
                if p.at_type_decl_kw() {
                    p.parse_type_decl(Some(member));
                } else {
                    if p.parse_type().is_none() {
                        p.error("expected annotation element type");
                        p.recover_member();
                        member.complete(p, SyntaxKind::Error);
                        continue;
                    }
                    if p.at_ident() {
                        p.bump();
                    } else {
                        p.error("expected annotation element name");
                    }
                    if p.at(SyntaxKind::LParen) {
                        p.bump();
                        p.expect(SyntaxKind::RParen);
                        while p.at_array_dim() {
                            p.parse_array_dim();
                        }
                        if p.at(SyntaxKind::DefaultKw) {
                            let dm = p.start();
                            p.bump();
                            p.parse_annotation_elem_value();
                            dm.complete(p, SyntaxKind::DefaultValue);
                        }
                        p.expect(SyntaxKind::Semi);
                        member.complete(p, SyntaxKind::AnnotationElemDecl);
                    } else {
                        // Constant field inside `@interface`.
                        p.parse_field_declarators_after_first_name();
                        p.expect(SyntaxKind::Semi);
                        member.complete(p, SyntaxKind::FieldDecl);
                    }
                }
                if p.pos() == start && !p.is_eof() && !p.at(SyntaxKind::RBrace) {
                    p.error_and_bump("unexpected token in annotation body");
                }
            }
            p.expect(SyntaxKind::RBrace);
            m.complete(p, SyntaxKind::AnnotationBody);
        });
    }

    pub(super) fn parse_member_decl(&mut self, ctx: BodyContext) {
        if self.at(SyntaxKind::Semi) {
            self.parse_empty_decl();
            return;
        }

        let m = self.start();
        let has_modifiers = self.parse_modifiers();

        // 1. Initializer block: `{ ... }` or `static { ... }`.
        if self.at(SyntaxKind::LBrace) {
            self.parse_method_or_init_block();
            m.complete(self, SyntaxKind::InitializerBlock);
            return;
        }

        // 2. Nested type declaration (`class`, `interface`, `@interface`, `enum`, `record`).
        if self.at_type_decl_kw() {
            self.parse_type_decl(Some(m));
            return;
        }

        // 3. Optional generic `<TypeParamList>` on constructor or method.
        let has_type_params = if self.at(SyntaxKind::Lt) {
            self.parse_type_param_list();
            true
        } else {
            false
        };

        // 4. Compact record constructor: `[Modifiers] Name { ... }` (only inside `record`).
        if ctx == BodyContext::Record
            && !has_type_params
            && self.at_ident()
            && self.nth(1) == SyntaxKind::LBrace
        {
            self.bump(); // constructor name
            self.parse_method_or_init_block();
            m.complete(self, SyntaxKind::CompactConstructorDecl);
            return;
        }

        // 5. Regular constructor: `[Modifiers] [<T>] Name(...) [throws ...] { ... }`.
        if self.at_ident() && self.nth(1) == SyntaxKind::LParen {
            self.bump(); // constructor name
            self.parse_param_list();
            if self.at(SyntaxKind::ThrowsKw) {
                self.parse_throws_clause();
            }
            if self.at(SyntaxKind::LBrace) {
                self.parse_method_or_init_block();
            } else {
                self.error("expected constructor body");
            }
            m.complete(self, SyntaxKind::ConstructorDecl);
            return;
        }

        // 6. Field or Method declaration: starts with `Type`.
        let is_void = self.kind_at(self.skip_annotations_from(self.pos())) == SyntaxKind::VoidKw;
        if self.parse_type().is_none() {
            if has_modifiers || has_type_params {
                self.error("expected member declaration");
                self.recover_member();
                m.complete(self, SyntaxKind::Error);
            } else {
                self.error("expected member declaration");
                if !self.is_eof() && !self.at(SyntaxKind::RBrace) {
                    self.bump();
                }
                m.complete(self, SyntaxKind::Error);
            }
            return;
        }

        if !self.at_ident() {
            self.error("expected member name");
            self.recover_member();
            m.complete(self, SyntaxKind::Error);
            return;
        }

        // Peek ahead: `(` after name => MethodDecl; otherwise => FieldDecl.
        if self.nth(1) == SyntaxKind::LParen {
            self.bump(); // method name
            self.parse_param_list();
            // Legacy trailing array dimensions on return type: `int foo()[]`.
            if is_void && self.at_array_dim() {
                self.error("void cannot be an array element type");
            }
            while self.at_array_dim() {
                self.parse_array_dim();
            }
            if self.at(SyntaxKind::ThrowsKw) {
                self.parse_throws_clause();
            }
            if self.at(SyntaxKind::LBrace) {
                self.parse_method_or_init_block();
            } else if !self.eat(SyntaxKind::Semi) {
                self.error("expected method body or `;`");
            }
            m.complete(self, SyntaxKind::MethodDecl);
        } else {
            if is_void {
                self.error("field type cannot be void");
            }
            self.parse_var_declarator();
            while self.eat(SyntaxKind::Comma) {
                self.parse_var_declarator();
            }
            if !self.eat(SyntaxKind::Semi) {
                self.error_after_previous("expected `;` after field declaration");
            }
            m.complete(self, SyntaxKind::FieldDecl);
        }
    }

    fn parse_field_declarators_after_first_name(&mut self) {
        while self.at_array_dim() {
            self.parse_array_dim();
        }
        if self.eat(SyntaxKind::Eq) {
            self.parse_var_initializer();
        }
        while self.eat(SyntaxKind::Comma) {
            self.parse_var_declarator();
        }
    }

    pub(super) fn parse_var_declarator(&mut self) {
        let m = self.start();
        if self.at_ident() || self.at(SyntaxKind::UnderscoreKw) {
            self.bump();
        } else {
            self.error("expected variable name");
        }
        while self.at_array_dim() {
            self.parse_array_dim();
        }
        if self.eat(SyntaxKind::Eq) {
            self.parse_var_initializer();
        }
        m.complete(self, SyntaxKind::VarDeclarator);
    }

    pub(super) fn parse_var_initializer(&mut self) {
        if self.at(SyntaxKind::LBrace) {
            self.parse_array_init();
        } else {
            self.parse_expr_or_error("expected initializer expression");
        }
    }

    pub(super) fn parse_param_list(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::LParen);
        while !self.is_eof() && !self.at(SyntaxKind::RParen) {
            let start = self.pos();
            self.parse_param();
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            if self.pos() == start {
                self.error_and_bump("expected parameter");
                break;
            }
        }
        self.expect(SyntaxKind::RParen);
        m.complete(self, SyntaxKind::ParamList);
    }

    fn parse_param(&mut self) {
        let m = self.start();
        self.parse_modifiers();
        if self.kind_at(self.skip_annotations_from(self.pos())) == SyntaxKind::VoidKw {
            self.error("parameter type cannot be void");
        }
        if self.parse_type().is_none() {
            self.error("expected parameter type");
            // Leave braces to the enclosing declaration/body parser so a malformed
            // parameter list such as `void bad( { int y = 2; }` cannot swallow a lone
            // `{` or `}` and desynchronize the surrounding block/class body.
            if !self.is_eof()
                && !matches!(
                    self.current(),
                    SyntaxKind::RParen
                        | SyntaxKind::Comma
                        | SyntaxKind::LBrace
                        | SyntaxKind::RBrace
                )
            {
                self.bump();
            }
            m.complete(self, SyntaxKind::Error);
            return;
        }

        // Varargs: `String @Ann ... args`.
        while self.at(SyntaxKind::At) && self.nth(1) != SyntaxKind::InterfaceKw {
            self.parse_annotation();
        }
        let is_varargs = self.eat(SyntaxKind::DotDotDot);

        // Explicit receiver parameter (JLS §8.4.1): `this` or `Outer.this`.
        if !is_varargs && self.at(SyntaxKind::ThisKw) {
            self.bump();
            m.complete(self, SyntaxKind::ReceiverParam);
            return;
        }
        if !is_varargs && self.at_ident() && self.nth(1) == SyntaxKind::Dot {
            self.bump(); // outer name
            while self.at(SyntaxKind::Dot) {
                self.bump();
                if self.eat(SyntaxKind::ThisKw) {
                    m.complete(self, SyntaxKind::ReceiverParam);
                    return;
                }
                if self.at_ident() {
                    self.bump();
                } else {
                    break;
                }
            }
            m.complete(self, SyntaxKind::ReceiverParam);
            return;
        }

        if self.at_ident() || self.at(SyntaxKind::UnderscoreKw) {
            self.bump();
        } else {
            self.error("expected parameter name");
        }
        while self.at_array_dim() {
            self.parse_array_dim();
        }
        m.complete(self, SyntaxKind::Param);
    }

    fn parse_throws_clause(&mut self) {
        let m = self.start();
        self.expect(SyntaxKind::ThrowsKw);
        let exception = self.parse_class_type();
        self.expect_type(exception, "throws");
        while self.eat(SyntaxKind::Comma) {
            let exception = self.parse_class_type();
            self.expect_type(exception, "`,` in throws clause");
        }
        m.complete(self, SyntaxKind::ThrowsClause);
    }

    /// Consumes tokens until a clean class-member synchronization point is reached.
    fn recover_member(&mut self) {
        while !self.at_member_recovery() {
            self.bump();
        }
        // Consume a stray terminating `;` so the next member starts cleanly.
        self.eat(SyntaxKind::Semi);
    }
}
