//! Declaration checks and language-level restrictions for the current compilation view.

mod access_context;
mod annotation_decl;
mod annotation_use;
mod annotation_values;
mod classfile_validation;
mod compiler_lints;
mod conversions;
mod declaration_legality;
mod enums;
mod flow;
mod generics;
mod import_lookup;
mod interface_methods;
mod limits;
mod options;
mod overrides;
mod qualified_names;
mod switch_rules;
mod varargs;

use jux_augment::class_members;
use jux_base::Utf8Range;
use jux_db::{SourceDatabase, SourceFile, file_decl_shape, file_source_map};
use jux_diagnostics::{Diagnostic, FileSpan, Severity};
use jux_hir::{ClassId, bytecode_class_data};
use jux_stub::{MethodDeclShape, TypeDeclShape, TypeKind};
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use rustc_hash::FxHashSet;

// A package-private member lost when a subclass crosses a package
// boundary does not reappear in a further subclass in the original package.
fn package_inherited(db: &dyn SourceDatabase, mut class: ClassId, ancestor: ClassId) -> bool {
    let package = &file_decl_shape(db, ancestor.file(db)).package;
    let mut seen = FxHashSet::default();
    while class != ancestor && seen.insert(class) {
        if file_decl_shape(db, class.file(db)).package != *package {
            return false;
        }
        let Some(base) = class_members(db, class)
            .extends
            .first()
            .and_then(|ty| jux_hir::header_type(db, class, ty.split('<').next()?))
        else {
            return false;
        };
        class = base;
    }
    class == ancestor
}
fn has(flags: &str, word: &str) -> bool {
    flags.split_ascii_whitespace().any(|w| w == word)
}
fn simple(ty: &str) -> &str {
    ty.split('<')
        .next()
        .unwrap_or(ty)
        .rsplit('.')
        .next()
        .unwrap_or(ty)
        .trim()
}
fn ordinal(i: usize) -> u32 {
    u32::try_from(i).expect("ordinal is bounded by the file byte length")
}

struct Check<'a> {
    db: &'a dyn SourceDatabase,
    file: SourceFile,
    diagnostics: &'a mut Vec<Diagnostic>,
}

impl Check<'_> {
    fn emit(&mut self, code: &'static str, message: impl Into<String>, range: Utf8Range) {
        self.diagnostics.push(Diagnostic::error(
            code,
            message,
            FileSpan::new(self.file.file_id(self.db), range),
        ));
    }

    fn import_semicolons(&mut self, root: &SyntaxNode, level: u16) {
        if level < 21 {
            return;
        }
        let Some(last) = root.children().filter(|n| n.kind() == K::ImportDecl).last() else {
            return;
        };
        for item in root
            .children()
            .take_while(|n| n.text_range().start() < last.text_range().start())
            .filter(|n| n.kind() == K::EmptyDecl)
        {
            self.emit(
                "semantic/extraneous-semicolon",
                "extraneous semicolon before import declaration",
                item.text_range(),
            );
        }
    }
    fn java8_declaration(node: &SyntaxNode) -> bool {
        match node.kind() {
            K::MethodDecl => {
                node.parent()
                    .and_then(|body| body.parent())
                    .is_some_and(|owner| owner.kind() == K::InterfaceDecl)
                    && node
                        .children()
                        .filter(|n| n.kind() == K::Modifiers)
                        .any(|m| {
                            m.child_tokens()
                                .any(|t| matches!(t.kind(), K::DefaultKw | K::StaticKw))
                        })
            }
            K::Annotation => node.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    K::ClassTypeSegment
                        | K::PrimitiveType
                        | K::ArrayDim
                        | K::TypeParam
                        | K::WildcardType
                )
            }),
            _ => false,
        }
    }
    fn minimum_level(&mut self, node: &SyntaxNode, level: u16, preview: bool) -> u16 {
        match node.kind() {
            K::LambdaExpr | K::MethodRefExpr | K::ReceiverParam | K::IntersectionType => 8,
            _ if level < 8 && Self::java8_declaration(node) => 8,
            K::ModuleDecl => 9,
            K::VarType => 10,
            K::YieldStmt if level < 14 && !node.ancestors().any(|p| p.kind() == K::SwitchExpr) => {
                level
            }
            K::TemplateExpr if !((21..=22).contains(&level) && preview) => {
                self.emit(
                    "semantic/preview-disabled",
                    "string templates require Java 21 or 22 with preview enabled",
                    node.text_range(),
                );
                level
            }
            K::SwitchExpr | K::SwitchRule | K::YieldStmt => 14,
            K::RecordDecl => 16,
            K::PermitsClause => 17,
            K::TypePattern if node.parent().is_some_and(|p| p.kind() == K::InstanceofExpr) => 16,
            K::CaseLabelElem
                if node.first_token().is_some_and(|t| t.kind() == K::LParen)
                    && node
                        .children()
                        .any(|n| matches!(n.kind(), K::TypePattern | K::RecordPattern))
                    && !(preview && (17..=20).contains(&level)) =>
            {
                self.emit(
                    "semantic/preview-disabled",
                    "parenthesized patterns require Java 17–20 preview",
                    node.text_range(),
                );
                level
            }
            K::TypePattern if preview && (17..21).contains(&level) => level,
            K::RecordPattern | K::Guard
                if preview
                    && (19..=20).contains(&level)
                    && node.first_token().is_none_or(|t| t.kind() != K::AmpAmp) =>
            {
                level
            }
            K::Guard
                if preview
                    && (17..=18).contains(&level)
                    && node.first_token().is_some_and(|t| t.kind() == K::AmpAmp) =>
            {
                level
            }
            K::Guard if node.first_token().is_some_and(|t| t.kind() == K::AmpAmp) => {
                self.emit(
                    "semantic/unsupported-feature",
                    "guarded patterns using && require Java 17 or 18 preview",
                    node.text_range(),
                );
                level
            }
            K::TypePattern | K::RecordPattern | K::Guard => 21,
            K::UnnamedPattern if level == 21 && preview => level,
            K::UnnamedPattern => 22,
            K::CompactCompilationUnit if level >= 21 && preview => level,
            K::CompactCompilationUnit => 25,
            K::ImportDecl if node.child_tokens().any(|t| t.text() == "module") => 25,
            K::ExplicitCtorInvocation
                if node
                    .parent()
                    .and_then(|parent| parent.children().next())
                    .is_some_and(|first| first != *node) =>
            {
                25
            }
            K::LiteralExpr
                if node
                    .first_token()
                    .is_some_and(|t| t.kind() == K::TextBlockLiteral) =>
            {
                15
            }
            _ => 7,
        }
    }

    fn syntax_features(&mut self, root: &SyntaxNode) {
        let db = self.db;
        let config = self.file.view(db).config(db);
        let level = config.source_level.feature();
        let preview = config
            .compiler_options
            .iter()
            .any(|s| s == "--enable-preview");
        self.import_semicolons(root, level);
        let mut types = FxHashSet::default();
        if config.complete || level < 10 {
            for node in root.descendants().filter(|n| {
                matches!(
                    n.kind(),
                    K::TypeParam | K::ClassDecl | K::RecordDecl | K::EnumDecl | K::InterfaceDecl
                )
            }) {
                if let Some(t) = node.child_tokens().find(|t| t.kind() == K::Ident) {
                    types.insert(t.text().to_owned());
                }
            }
        }
        for node in root.descendants() {
            if node.kind() == K::VarType && level < 10 && types.contains("var") {
                continue;
            }
            let minimum = self.minimum_level(&node, level, preview);
            if minimum > level {
                self.emit(
                    "semantic/unsupported-feature",
                    format!("this language feature requires Java {minimum} or later"),
                    Self::feature_span(&node),
                );
            }
            match node.kind() {
                K::LiteralExpr => self.integer_limit(&node),
                K::Param | K::ReceiverParam => self.parameter_modifiers(&node),
                K::TypeParamList => self.type_parameters(&node),
                K::ExtendsClause | K::ImplementsClause => self.distinct_interfaces(&node),
                K::ClassLiteralExpr | K::ClassType => self.type_variable_qualifier(&node),
                K::NewArrayExpr | K::ArrayType => self.array_dimensions(&node),
                _ => {}
            }
            if config.complete && node.kind() == K::ClassType {
                self.check_type(&node, &mut types);
            }
        }
    }

    fn check_type(&mut self, node: &SyntaxNode, known: &mut FxHashSet<String>) {
        let db = self.db;
        let file = self.file;
        let shape = file_decl_shape(db, file);
        let view = file.view(db);
        let config = view.config(db);
        let mut segments = node
            .children()
            .filter(|n| n.kind() == K::ClassTypeSegment)
            .filter_map(|n| n.child_tokens().find(|t| t.kind() == K::Ident));
        let Some(first) = segments.next() else { return };
        let mut name = first.text().to_owned();
        if known.contains(&name) {
            return;
        }
        for part in segments {
            name.push('.');
            name.push_str(part.text());
        }
        if self.qualified_creation_type(node, &name)
            || !known.insert(name.clone())
            || jux_hir::resolve_class_at(db, file, node).is_some()
        {
            return;
        }
        let binary = |path: &str| bytecode_class_data(db, view, path).is_some();
        if (name.contains('.') && jux_hir::binary_declaration(db, view, &name).is_some())
            || (shape.package.is_none() && binary(&name))
        {
            return;
        }
        if let Some(package) = &shape.package
            && binary(&format!("{package}.{name}"))
        {
            return;
        }
        if shape.imports.iter().any(|import| {
            if import.is_module {
                return !jux_hir::module_import_candidates(db, view, &import.path, &name)
                    .is_empty();
            }
            if import.wildcard {
                return jux_hir::binary_declaration(db, view, &format!("{}.{name}", import.path))
                    .is_some_and(|(_, ty)| {
                        !has(&ty.modifiers, "private")
                            && (!import.is_static || has(&ty.modifiers, "static"))
                    });
            }
            // An explicit import already has its own primary diagnostic.
            import.path.rsplit('.').next() == Some(first.text())
        }) {
            return;
        }
        if binary(&format!("java.lang.{name}"))
            || (name.contains('.') && binary(&format!("java.lang.{}", name.replace('.', "$"))))
        {
            return;
        }
        if self.inherited_binary_type(node, &name).is_some() {
            return;
        }
        if shape.kind == jux_stub::CompilationUnitKind::Compact
            && !jux_hir::module_import_candidates(db, view, "java.base", &name).is_empty()
        {
            return;
        }
        if config.jdk_home.is_none()
            && matches!(
                name.as_str(),
                "Object"
                    | "String"
                    | "Integer"
                    | "Number"
                    | "Boolean"
                    | "Long"
                    | "Character"
                    | "Byte"
                    | "Short"
                    | "Double"
                    | "Float"
                    | "Void"
                    | "Enum"
                    | "Exception"
                    | "RuntimeException"
                    | "Throwable"
                    | "Error"
                    | "AutoCloseable"
                    | "Class"
                    | "Runnable"
                    | "Comparable"
                    | "Iterable"
                    | "CharSequence"
                    | "StringBuilder"
            )
        {
            return;
        }
        self.emit(
            "semantic/unresolved-type",
            format!("cannot resolve type {name}"),
            first.text_range(),
        );
    }

    fn check_permits(&mut self, class: ClassId, ty: &TypeDeclShape, range: Utf8Range) {
        let db = self.db;
        for name in &ty.permits {
            let Some(permitted) = jux_hir::resolve_in_class(db, class, name) else {
                continue;
            };
            let declaration = class_members(db, permitted);
            let direct = || declaration.extends.iter().chain(&declaration.implements);
            if direct().all(|parent| {
                jux_hir::header_type(db, permitted, parent.split('<').next().unwrap_or(parent))
                    .is_some()
            }) && !direct().any(|parent| {
                jux_hir::header_type(db, permitted, parent.split('<').next().unwrap_or(parent))
                    == Some(class)
            }) {
                self.emit(
                    "semantic/invalid-permitted-subtype",
                    format!(
                        "{} is not a direct subtype of {}",
                        declaration.name, ty.name
                    ),
                    range,
                );
            }
        }
    }

    fn object_hierarchy(&mut self, ty: &TypeDeclShape, range: Utf8Range) {
        let db = self.db;
        if ty.name == "Object"
            && file_decl_shape(db, self.file).package.as_deref() == Some("java.lang")
        {
            if !ty.extends.is_empty() || !ty.implements.is_empty() {
                self.emit(
                    "semantic/cyclic-inheritance",
                    "java.lang.Object is the root of every reference type",
                    range,
                );
            }
            for method in &ty.methods {
                if method.constructor
                    && let Some(body) = method.body
                {
                    let body_id = jux_hir::BodyId::new(db, self.file, body);
                    let syntax = &jux_hir::lower_body_hir(db, body_id).root;
                    if let Some(call) = syntax.children().find(|n| {
                        n.kind() == K::ExplicitCtorInvocation
                            && n.child_tokens().any(|t| t.kind() == K::SuperKw)
                    }) {
                        let base = file_source_map(db, self.file).body_anchors[body as usize].base;
                        self.emit(
                            "semantic/no-superclass",
                            "java.lang.Object has no superclass constructor",
                            crate::absolute(call.text_range(), base),
                        );
                    }
                }
            }
        }
    }
    fn hierarchy(&mut self, class: ClassId, ty: &TypeDeclShape, range: Utf8Range) -> Vec<ClassId> {
        let db = self.db;
        self.check_permits(class, ty, range);
        self.object_hierarchy(ty, range);
        let mut parents = Vec::new();
        let mut stack = vec![class];
        let mut visited = FxHashSet::default();
        while let Some(current) = stack.pop() {
            if !visited.insert(current) {
                continue;
            }
            let declaration = class_members(db, current);
            for name in declaration.extends.iter().chain(&declaration.implements) {
                let Some(parent) =
                    jux_hir::header_type(db, current, name.split('<').next().unwrap_or(name))
                else {
                    continue;
                };
                if parent == class {
                    self.emit(
                        "semantic/cyclic-inheritance",
                        format!("cyclic inheritance involving {}", ty.name),
                        range,
                    );
                    return parents;
                }
                let base = class_members(db, parent);
                if current == class {
                    if has(&base.modifiers, "final") || base.kind == TypeKind::Record {
                        self.emit(
                            "semantic/extends-final",
                            format!("cannot inherit from final class {}", base.name),
                            range,
                        );
                    }
                    if has(&base.modifiers, "sealed") {
                        let permitted = if base.permits.is_empty() {
                            current.file(db) == parent.file(db)
                        } else {
                            base.permits
                                .iter()
                                .any(|p| jux_hir::resolve_in_class(db, parent, p) == Some(class))
                        };
                        // An unresolved permits entry may name this class in an incomplete view.
                        let unresolved = base
                            .permits
                            .iter()
                            .any(|p| jux_hir::resolve_in_class(db, parent, p).is_none());
                        if !permitted && !unresolved {
                            self.emit(
                                "semantic/not-permitted",
                                format!("{} is not permitted to extend {}", ty.name, base.name),
                                range,
                            );
                        }
                        if !has(&ty.modifiers, "final")
                            && !has(&ty.modifiers, "sealed")
                            && !has(&ty.modifiers, "non-sealed")
                            && !matches!(ty.kind, TypeKind::Record | TypeKind::Enum)
                        {
                            self.emit(
                                "semantic/sealed-subclass-modifier",
                                format!("{} must be final, sealed, or non-sealed", ty.name),
                                range,
                            );
                        }
                    }
                }
                if !visited.contains(&parent) {
                    parents.push(parent);
                    stack.push(parent);
                }
            }
        }
        parents
    }

    fn members(&mut self, class: ClassId, ty: &TypeDeclShape, parents: &[ClassId]) -> bool {
        let db = self.db;
        let i = class.index(db) as usize;
        let map = file_source_map(db, self.file);
        let inherited = || {
            parents.iter().flat_map(|p| {
                let owner = class_members(db, *p);
                owner
                    .methods
                    .iter()
                    .filter(move |m| {
                        !(m.constructor
                            || has(&m.modifiers, "private")
                            || (owner.kind == TypeKind::Interface && has(&m.modifiers, "static")))
                            && (owner.kind == TypeKind::Interface
                                || has(&m.modifiers, "public")
                                || has(&m.modifiers, "protected")
                                || package_inherited(db, class, *p)
                                || (file_decl_shape(db, class.file(db)).package
                                    == file_decl_shape(db, p.file(db)).package
                                    && declares_override(db, class, *p, ty, m)))
                    })
                    .map(move |m| (*p, m))
            })
        };
        self.check_overrides(class, ty, inherited());
        let mut eq = false;
        let mut hash = false;
        for m in ty.methods.iter().chain(inherited().map(|(_, m)| m)) {
            eq |= m.name == "equals" && m.params.len() == 1 && simple(&m.params[0].ty) == "Object";
            hash |= m.name == "hashCode" && m.params.is_empty();
        }
        if eq != hash
            && let Some((_, span)) = ty.methods.iter().zip(&map.method_spans[i]).find(|(m, _)| {
                if eq {
                    m.name == "equals"
                } else {
                    m.name == "hashCode"
                }
            })
        {
            self.diagnostics.push(Diagnostic::new(
                "correctness/equals-hashcode-mismatch",
                Severity::Warning,
                "override equals and hashCode together",
                FileSpan::new(self.file.file_id(db), span.name_range),
            ));
        }
        eq && hash
    }
}

fn declares_override(
    db: &dyn SourceDatabase,
    class: ClassId,
    owner: ClassId,
    ty: &TypeDeclShape,
    base: &MethodDeclShape,
) -> bool {
    ty.methods.iter().any(|local| {
        local.name == base.name
            && !local.constructor
            && local.params.len() == base.params.len()
            && jux_types::MethodSignature::in_class(db, class, class, local)
                .zip(jux_types::MethodSignature::in_class(db, class, owner, base))
                .is_some_and(|(a, b)| a.subsignature_of(&b))
    })
}
fn access(m: &MethodDeclShape, interface: bool) -> u8 {
    if has(&m.modifiers, "private") {
        0
    } else if has(&m.modifiers, "public") || interface {
        3
    } else if has(&m.modifiers, "protected") {
        2
    } else {
        1
    }
}
fn incompatible_return(
    db: &dyn SourceDatabase,
    owner: ClassId,
    class: ClassId,
    base: &str,
    derived: &str,
) -> bool {
    let base = base.trim();
    let derived = derived.trim();
    let primitive = |name: &str| {
        matches!(
            name,
            "void" | "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
        )
    };
    if base == derived {
        return false;
    }
    if primitive(base) || primitive(derived) {
        return true;
    }
    if matches!(
        (simple(base), simple(derived)),
        ("Number", "String" | "Boolean" | "Character")
            | (
                "Integer"
                    | "Double"
                    | "Long"
                    | "Short"
                    | "Float"
                    | "Byte"
                    | "String"
                    | "Boolean"
                    | "Character",
                "Number"
            )
            | (
                "String" | "Number" | "Integer" | "Boolean" | "Character",
                "Object"
            )
    ) {
        return true;
    }
    if base.contains(['<', '[']) || derived.contains(['<', '[']) {
        return base.contains('<')
            && derived.contains('<')
            && conversions::conflicting_returns(db, class, derived, base);
    }
    let builtin = |ty: &str| {
        matches!(
            ty.trim_start_matches("java.lang."),
            "String"
                | "Integer"
                | "Double"
                | "Long"
                | "Boolean"
                | "Character"
                | "Byte"
                | "Short"
                | "Float"
        )
    };
    if builtin(base) && builtin(derived) {
        return simple(base) != simple(derived);
    }
    let Some(target) = jux_hir::resolve_in_class(db, owner, base) else {
        return false;
    };
    let Some(source) = jux_hir::resolve_in_class(db, class, derived) else {
        return false;
    };
    let mut visited = FxHashSet::default();
    let mut pending = vec![source];
    while let Some(current) = pending.pop() {
        if current == target {
            return false;
        }
        if !visited.insert(current) {
            continue;
        }
        let declaration = class_members(db, current);
        for name in declaration.extends.iter().chain(&declaration.implements) {
            let Some(parent) =
                jux_hir::header_type(db, current, name.split('<').next().unwrap_or(name))
            else {
                return false;
            };
            pending.push(parent);
        }
    }
    true
}

pub(super) fn processing_only(db: &dyn SourceDatabase, file: SourceFile) -> bool {
    file.view(db)
        .config(db)
        .compiler_options
        .iter()
        .any(|s| s == "-proc:only")
}

pub(super) fn declarations(
    db: &dyn SourceDatabase,
    file: SourceFile,
    root: &SyntaxNode,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Utf8Range> {
    let mut check = Check {
        db,
        file,
        diagnostics,
    };
    check.syntax_features(root);
    check.classfile_validation(root);
    check.compiler_settings(root);
    // -proc:only enters declarations and attributes annotations but does not
    // run the attribution and flow phases for method implementations.
    if processing_only(db, file) {
        check.generic_declarations(root);
        check.annotation_declarations(root);
        check.annotation_uses(root);
        check.import_lookup(root);
        return Vec::new();
    }
    check.generic_declarations(root);
    check.switch_rules(root);
    check.access_context(root);
    check.compiler_lints(root);
    check.conversions(root);
    check.interface_methods(root);
    check.import_lookup(root);
    check.declaration_legality(root);
    check.qualified_names(root);
    check.limits(root);
    check.varargs(root);
    check.annotation_declarations(root);
    check.annotation_uses(root);
    check.enum_rules(root);
    let map = file_source_map(db, file);
    let mut satisfied = Vec::new();
    for (i, span) in map.type_spans.iter().enumerate() {
        let class = ClassId::new(db, file, ordinal(i));
        let ty = class_members(db, class);
        let parents = check.hierarchy(class, ty, span.name_range);
        if check.members(class, ty, &parents) {
            satisfied.push(span.full_range);
        }
        check.initialization(class, ty);
        check.exceptions(ty);
    }
    satisfied
}
