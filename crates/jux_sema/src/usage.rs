//! Conservative method-usage analysis for strict unused-method checks.

use std::collections::HashSet;

use jux_base::{FileId, Utf8Range};
use jux_stub::{MethodDeclShape, TypeDeclShape, TypeKind};
use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

use crate::{AnalysisSession, NavigationTarget};

/// Declaration name ranges reached by resolved or conservatively possible uses.
#[derive(Default)]
pub(crate) struct MethodUses {
    resolved: HashSet<(FileId, Utf8Range)>,
    unresolved: Vec<UnresolvedSite>,
}

struct UnresolvedSite {
    file: FileId,
    package: Option<String>,
    name: String,
    arity: Option<usize>,
}

struct Candidate {
    name: String,
    package: Option<String>,
    range: Utf8Range,
    private: bool,
    arity: Arity,
}

#[derive(Clone, Copy)]
enum Arity {
    Exact(usize),
    AtLeast(usize),
}

impl Arity {
    fn accepts(self, actual: Option<usize>) -> bool {
        let Some(actual) = actual else {
            return true;
        };
        match self {
            Self::Exact(parameters) => actual == parameters,
            Self::AtLeast(parameters) => actual >= parameters,
        }
    }
}

impl MethodUses {
    fn scan(session: &AnalysisSession<'_>, files: impl IntoIterator<Item = FileId>) -> Self {
        let mut uses = Self::default();
        for file in files {
            let parse = session.parse(file);
            let root = parse.syntax();
            let package = session.decl_shape(file).package.clone();
            for node in root.descendants() {
                match node.kind() {
                    SyntaxKind::CallExpr => {
                        uses.record_call(session, file, &node, package.as_deref());
                    }
                    SyntaxKind::MethodRefExpr => {
                        uses.record_reference(session, file, &node, package.as_deref());
                    }
                    _ => {}
                }
            }
        }
        uses
    }

    fn record_call(
        &mut self,
        session: &AnalysisSession<'_>,
        file: FileId,
        node: &SyntaxNode,
        package: Option<&str>,
    ) {
        let Some((name, arity)) = call_site(node) else {
            return;
        };
        match session.symbol_at(file, name.text_range().start()) {
            Some(resolution) => {
                if let NavigationTarget::Source {
                    file: target_file,
                    range,
                } = resolution.target
                {
                    self.resolved.insert((target_file, range));
                }
            }
            None => self.unresolved.push(UnresolvedSite {
                file,
                package: package.map(str::to_owned),
                name: name.text().to_owned(),
                arity,
            }),
        }
    }

    fn record_reference(
        &mut self,
        session: &AnalysisSession<'_>,
        file: FileId,
        node: &SyntaxNode,
        package: Option<&str>,
    ) {
        let Some((name, colon_range)) = method_ref_site(node) else {
            return;
        };
        if let Some(resolution) = session.symbol_at(file, name.text_range().start()) {
            if let NavigationTarget::Source {
                file: target_file,
                range,
            } = resolution.target
            {
                self.resolved.insert((target_file, range));
            }
            return;
        }
        if self.mark_reference_target(session, file, node, &name, colon_range) {
            return;
        }
        self.unresolved.push(UnresolvedSite {
            file,
            package: package.map(str::to_owned),
            name: name.text().to_owned(),
            arity: None,
        });
    }

    fn mark_reference_target(
        &mut self,
        session: &AnalysisSession<'_>,
        file: FileId,
        node: &SyntaxNode,
        name: &SyntaxToken,
        colon_range: Utf8Range,
    ) -> bool {
        let mut identifiers = Vec::new();
        let mut saw_this = false;
        for token in node
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .take_while(|token| token.text_range().end() <= colon_range.start())
        {
            match token.kind() {
                SyntaxKind::Lt => break,
                SyntaxKind::ThisKw => saw_this = true,
                SyntaxKind::Ident => identifiers.push(token),
                SyntaxKind::SuperKw
                | SyntaxKind::LBracket
                | SyntaxKind::RBracket
                | SyntaxKind::At => return false,
                _ => {}
            }
        }
        let type_index = if saw_this && identifiers.is_empty() {
            enclosing_type(session, file, node.text_range())
        } else {
            let Some(receiver_name) = identifiers.last() else {
                return false;
            };
            receiver_type(session, file, receiver_name)
        };
        let Some((target_file, target_index)) = type_index else {
            return false;
        };
        self.mark_methods(session, target_file, target_index, name.text())
    }

    fn mark_methods(
        &mut self,
        session: &AnalysisSession<'_>,
        file: FileId,
        type_index: usize,
        name: &str,
    ) -> bool {
        let shape = session.decl_shape(file);
        let map = session.source_map(file);
        let Some(class) = shape.types.get(type_index) else {
            return false;
        };
        let Some(spans) = map.method_spans.get(type_index) else {
            return false;
        };
        let mut marked = false;
        for (method, span) in class.methods.iter().zip(spans) {
            if !method.constructor && method.name == name {
                self.resolved.insert((file, span.name_range));
                marked = true;
            }
        }
        marked
    }

    fn is_used(&self, file: FileId, candidate: &Candidate) -> bool {
        if self.resolved.contains(&(file, candidate.range)) {
            return true;
        }
        self.unresolved.iter().any(|site| {
            let scope = if candidate.private {
                site.file == file
            } else {
                site.package == candidate.package
            };
            scope && site.name == candidate.name && candidate.arity.accepts(site.arity)
        })
    }
}

fn call_site(node: &SyntaxNode) -> Option<(SyntaxToken, Option<usize>)> {
    let name = if let Some(token) = node
        .child_tokens()
        .find(|token| token.kind() == SyntaxKind::Ident)
    {
        token
    } else {
        let callee = node.children().next()?;
        match callee.kind() {
            SyntaxKind::FieldAccessExpr => callee
                .child_tokens()
                .filter(|token| token.kind() == SyntaxKind::Ident)
                .last()?,
            SyntaxKind::NameExpr => callee
                .child_tokens()
                .find(|token| token.kind() == SyntaxKind::Ident)?,
            _ => return None,
        }
    };
    let args = node
        .children()
        .find(|child| child.kind() == SyntaxKind::ArgList)?;
    let mut arity = Some(0usize);
    for child in args.children() {
        if is_expression(child.kind()) {
            if let Some(count) = arity.as_mut() {
                *count += 1;
            }
        } else {
            arity = None;
            break;
        }
    }
    Some((name, arity))
}

fn method_ref_site(node: &SyntaxNode) -> Option<(SyntaxToken, Utf8Range)> {
    let colon = node
        .child_tokens()
        .find(|token| token.kind() == SyntaxKind::ColonColon)?;
    let name = node
        .child_tokens()
        .filter(|token| {
            token.kind() == SyntaxKind::Ident
                && token.text_range().start() >= colon.text_range().end()
        })
        .last()?;
    Some((name, colon.text_range()))
}

fn receiver_type(
    session: &AnalysisSession<'_>,
    file: FileId,
    receiver: &SyntaxToken,
) -> Option<(FileId, usize)> {
    let target = session
        .goto_definition(file, receiver.text_range().start())
        .into_iter()
        .find_map(|target| match target {
            NavigationTarget::Source { file, range } => Some((file, range)),
            NavigationTarget::Binary { .. } => None,
        })?;
    let map = session.source_map(target.0);
    let (index, _) = map
        .type_spans
        .iter()
        .enumerate()
        .find(|(_, span)| span.name_range == target.1)?;
    Some((target.0, index))
}

fn enclosing_type(
    session: &AnalysisSession<'_>,
    file: FileId,
    range: Utf8Range,
) -> Option<(FileId, usize)> {
    let map = session.source_map(file);
    let (index, _) = map
        .type_spans
        .iter()
        .enumerate()
        .filter(|(_, span)| span.declaration_range.contains_range(range))
        .min_by_key(|(_, span)| span.declaration_range.len())?;
    Some((file, index))
}

fn is_expression(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::AssignExpr
            | SyntaxKind::TernaryExpr
            | SyntaxKind::BinaryExpr
            | SyntaxKind::InstanceofExpr
            | SyntaxKind::PrefixExpr
            | SyntaxKind::PostfixExpr
            | SyntaxKind::CastExpr
            | SyntaxKind::ParenExpr
            | SyntaxKind::LiteralExpr
            | SyntaxKind::NameExpr
            | SyntaxKind::ThisExpr
            | SyntaxKind::SuperExpr
            | SyntaxKind::FieldAccessExpr
            | SyntaxKind::CallExpr
            | SyntaxKind::ArrayAccessExpr
            | SyntaxKind::NewExpr
            | SyntaxKind::NewArrayExpr
            | SyntaxKind::ArrayInit
            | SyntaxKind::ClassLiteralExpr
            | SyntaxKind::MethodRefExpr
            | SyntaxKind::LambdaExpr
            | SyntaxKind::TemplateExpr
            | SyntaxKind::SwitchExpr
    )
}

fn has_modifier(method: &MethodDeclShape, modifier: &str) -> bool {
    method
        .modifiers
        .split_whitespace()
        .any(|flag| flag == modifier)
}

fn is_entry_main(method: &MethodDeclShape) -> bool {
    if method.name != "main" || !has_modifier(method, "static") || method.return_type != "void" {
        return false;
    }
    let [parameter] = method.params.as_slice() else {
        return false;
    };
    let ty = parameter.ty.trim();
    ty == "String[]"
        || ty.ends_with(".String[]")
        || (parameter.varargs && (ty == "String" || ty.ends_with(".String")))
}

fn is_serialization_hook(method: &MethodDeclShape) -> bool {
    match method.name.as_str() {
        "readObject" | "writeObject" => method.params.len() == 1 && method.return_type == "void",
        "readObjectNoData" | "readResolve" | "writeReplace" => method.params.is_empty(),
        _ => false,
    }
}

fn overrides_object(method: &MethodDeclShape) -> bool {
    match method.name.as_str() {
        "equals" | "wait" => !method.params.is_empty(),
        "hashCode" | "toString" | "clone" | "finalize" | "getClass" | "notify" | "notifyAll" => {
            method.params.is_empty()
        }
        _ => false,
    }
}

struct Scope<'a> {
    file: FileId,
    project: bool,
    complete: bool,
    package: &'a Option<String>,
}

fn is_eligible(
    session: &AnalysisSession<'_>,
    class: &TypeDeclShape,
    method: &MethodDeclShape,
    range: Utf8Range,
    scope: &Scope<'_>,
) -> Option<Candidate> {
    if method.constructor || method.body.is_none() || method.name.is_empty() {
        return None;
    }
    if has_modifier(method, "public") || has_modifier(method, "protected") {
        return None;
    }
    let private = has_modifier(method, "private");
    if !private && overrides_object(method) {
        return None;
    }
    if class.kind == TypeKind::Annotation
        || (class.kind == TypeKind::Interface && !private)
        || !method.annotations.is_empty()
        || is_entry_main(method)
        || is_serialization_hook(method)
    {
        return None;
    }
    if !private {
        if !(scope.project && scope.complete) {
            return None;
        }
        let safe = match session.override_family(scope.file, range) {
            Some(family) => family.iter().all(|&(member_file, member_range)| {
                member_file == scope.file && member_range == range
            }),
            None => class.extends.is_empty() && class.implements.is_empty(),
        };
        if !safe {
            return None;
        }
    }
    let arity = match method.params.last() {
        Some(last) if last.varargs => Arity::AtLeast(method.params.len().saturating_sub(1)),
        _ => Arity::Exact(method.params.len()),
    };
    Some(Candidate {
        name: method.name.clone(),
        package: scope.package.clone(),
        range,
        private,
        arity,
    })
}

/// Returns the declaration-name ranges of unused methods declared in `file`.
///
/// Private methods are checked against the whole file including nested types.
/// Package-visible methods are checked across all registered sources in the
/// same package when `project` is true and the file's compilation view is
/// complete; detached or incomplete views only report private methods.
/// Constructors, bodyless, public, protected, interface, annotation-annotated,
/// entry-point, serialization-hook, override-family and uncertain-hierarchy
/// methods are never reported.
#[must_use]
pub fn unused_methods(
    session: &AnalysisSession<'_>,
    file: FileId,
    project: bool,
) -> Vec<Utf8Range> {
    let shape = session.decl_shape(file);
    let map = session.source_map(file);
    let package = shape.package.clone();
    let complete = session.view(file).complete;
    let scope = Scope {
        file,
        project,
        complete,
        package: &package,
    };
    let mut candidates = Vec::new();
    for (type_index, class) in shape.types.iter().enumerate() {
        let Some(spans) = map.method_spans.get(type_index) else {
            continue;
        };
        for (method, span) in class.methods.iter().zip(spans) {
            if let Some(candidate) = is_eligible(session, class, method, span.name_range, &scope) {
                candidates.push(candidate);
            }
        }
    }
    if candidates.is_empty() {
        return Vec::new();
    }
    let local;
    let uses = if project {
        project_uses(session)
    } else {
        local = MethodUses::scan(session, std::iter::once(file));
        &local
    };
    let mut unused: Vec<_> = candidates
        .iter()
        .filter(|candidate| !uses.is_used(file, candidate))
        .map(|candidate| candidate.range)
        .collect();
    unused.sort();
    unused.dedup();
    unused
}

fn project_uses<'a>(session: &'a AnalysisSession<'_>) -> &'a MethodUses {
    if let Some(uses) = session.method_uses.get() {
        return uses;
    }
    let scanned = MethodUses::scan(session, session.files());
    if session.method_uses.set(scanned).is_err() {
        debug_assert!(session.method_uses.get().is_some());
    }
    session
        .method_uses
        .get()
        .expect("method usage cache initialized")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use jux_base::{FileId, Utf8Range};

    use super::unused_methods;
    use crate::{AnalysisHost, CompilationView};

    fn host(files: &[(&str, &str)], complete: bool) -> (AnalysisHost, Vec<FileId>) {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            complete,
            ..CompilationView::default()
        });
        let ids = files
            .iter()
            .map(|(path, source)| host.add_file(module, (*path).into(), Arc::from(*source)))
            .collect();
        (host, ids)
    }

    fn names<'a>(source: &'a str, ranges: &[Utf8Range]) -> Vec<&'a str> {
        ranges
            .iter()
            .map(|range| {
                range
                    .slice(source)
                    .expect("declaration range is valid UTF-8")
            })
            .collect()
    }

    fn collect<'a>(
        files: &[(&'a str, &'a str)],
        target: usize,
        complete: bool,
        project: bool,
    ) -> Vec<&'a str> {
        let (host, ids) = host(files, complete);
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let ranges = unused_methods(&session, ids[target], project);
        names(files[target].1, &ranges)
    }

    #[test]
    fn usage_reports_unused_private_and_package_methods_only() {
        let source = r"
            abstract class App {
                private void unusedPrivate() {}
                private void usedPrivate() {}
                void usedPackage() {}
                void unusedPackage() {}
                protected void protectedMethod() {}
                public void publicMethod() {}
                abstract void noBody();
                static void main(String[] args) {}
                @Deprecated void annotated() {}
                private void readObject(java.io.ObjectInputStream in) {}
                private void writeReplace() {}
                App() {
                    usedPrivate();
                    usedPackage();
                    new Nested().inner();
                    usedPrivate();
                }
                static class Nested {
                    private void inner() {}
                    void nestedUnusedPackage() {}
                }
            }
        ";
        let unused = collect(&[("App.java", source)], 0, true, true);
        assert_eq!(
            unused,
            ["unusedPrivate", "unusedPackage", "nestedUnusedPackage"]
        );
        let (host, ids) = host(&[("App.java", source)], true);
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let ranges = unused_methods(&session, ids[0], true);
        for range in ranges {
            assert!(
                range.slice(source).is_some_and(|name| !name.contains(' ')),
                "diagnostic must anchor the name, not the line"
            );
        }
    }

    #[test]
    fn usage_requires_project_and_complete_view_for_package_methods() {
        let files = [(
            "App.java",
            "class App { private void priv() {} void pkg() {} }",
        )];
        assert_eq!(collect(&files, 0, true, false), ["priv"]);
        assert_eq!(collect(&files, 0, false, true), ["priv"]);
        assert_eq!(collect(&files, 0, false, false), ["priv"]);
        assert_eq!(collect(&files, 0, true, true), ["priv", "pkg"]);
    }

    #[test]
    fn usage_counts_calls_from_other_files_tests_and_method_references() {
        let app = r"
            package p;
            public class App {
                void calledFromOther() {}
                void calledFromTest() {}
                void calledFromMethodRef() {}
                static void staticReferenced() {}
                void trulyUnused() {}
                void overload(int x) {}
                void overload(int x, int y) {}
                void vararg(int... values) {}
                void unusedVararg(int... values) {}
            }
        ";
        let other = r"
            package p;
            class Other {
                void run(App app) {
                    app.calledFromOther();
                    app.overload(1);
                    app.vararg(1, 2);
                }
            }
        ";
        let test = r"
            package p;
            class AppTest {
                void test(App app) {
                    app.calledFromTest();
                    app.calledFromMethodRef();
                }
                Runnable reference = App::staticReferenced;
            }
        ";
        let mut host = AnalysisHost::default();
        let main = host.add_module(CompilationView {
            complete: true,
            ..CompilationView::default()
        });
        let test_module = host.add_module(CompilationView {
            complete: true,
            ..CompilationView::default()
        });
        let app_file = host.add_file(main, "App.java".into(), Arc::from(app));
        host.add_file(main, "Other.java".into(), Arc::from(other));
        host.add_file(test_module, "AppTest.java".into(), Arc::from(test));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let ranges = unused_methods(&session, app_file, true);
        let unused = names(app, &ranges);
        assert_eq!(unused, ["trulyUnused", "overload", "unusedVararg"]);
        let second_overload = app.find("overload(int x, int y)").expect("overload");
        assert!(
            ranges
                .iter()
                .any(|range| range.start().as_usize() == second_overload),
            "{ranges:?}"
        );
        let first_overload = app.find("overload(int x)").expect("overload");
        assert!(
            !ranges
                .iter()
                .any(|range| range.start().as_usize() == first_overload),
            "{ranges:?}"
        );
    }

    #[test]
    fn usage_handles_unresolved_calls_by_name_and_feasible_arity() {
        let source = r"
            package p;
            class App {
                void helper(int a) {}
                void helper(int a, int b) {}
                void vararg(int a, int... rest) {}
                void zero(String... values) {}
                App() { caller(null); }
                private void caller(Missing m) {
                    m.helper(1);
                    m.vararg(1, 2, 3);
                    m.zero();
                }
            }
        ";
        let (host, ids) = host(&[("App.java", source)], true);
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let ranges = unused_methods(&session, ids[0], true);
        assert_eq!(names(source, &ranges), ["helper"]);
        let second_helper = source.find("helper(int a, int b)").expect("helper");
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].start().as_usize(), second_helper);
    }

    #[test]
    fn usage_does_not_count_same_named_method_on_another_type() {
        let source = r"
            package p;
            class A {
                void work() {}
            }
            class B {
                void work() {}
                static void use() { Runnable r = B::work; }
                B() { use(); }
            }
        ";
        let (host, ids) = host(&[("Types.java", source)], true);
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let ranges = unused_methods(&session, ids[0], true);
        assert_eq!(names(source, &ranges), ["work"]);
        let a_work = source.find("void work() {}").expect("A work") + "void ".len();
        assert_eq!(ranges[0].start().as_usize(), a_work);
    }

    #[test]
    fn usage_skips_known_and_uncertain_overrides() {
        let base = "package p; class Base { void known() {} void overridden() {} }";
        let child = "package p; class Child extends Base { void known() {} void overridden() {} void own() {} }";
        let unknown = "package p; class Unknown extends Missing { void maybe() {} private void privateOwn() {} }";
        let (host, ids) = host(
            &[
                ("Base.java", base),
                ("Child.java", child),
                ("Unknown.java", unknown),
            ],
            true,
        );
        let snapshot = host.snapshot();
        let session = snapshot.session();
        assert_eq!(unused_methods(&session, ids[0], true), []);
        assert_eq!(
            names(child, &unused_methods(&session, ids[1], true)),
            ["own"]
        );
        assert_eq!(
            names(unknown, &unused_methods(&session, ids[2], true)),
            ["privateOwn"]
        );
    }

    #[test]
    fn usage_cache_is_lazy_shared_and_revision_bound() {
        let app = "package p; class App { private void hidden() {} void pkg() {} }";
        let empty_use = "package p; class Use {}";
        let calling_use = "package p; class Use { void call(App a) { a.pkg(); } }";
        let (mut host, ids) = host(&[("App.java", app), ("Use.java", empty_use)], true);
        {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            assert!(session.method_uses.get().is_none());
            assert_eq!(unused_methods(&session, ids[1], true), []);
            assert!(session.method_uses.get().is_none());
            assert_eq!(
                names(app, &unused_methods(&session, ids[0], false)),
                ["hidden"]
            );
            assert!(session.method_uses.get().is_none());
            assert_eq!(
                names(app, &unused_methods(&session, ids[0], true)),
                ["hidden", "pkg"]
            );
            let first = session.method_uses.get().expect("project scan initialized");
            assert!(std::ptr::eq(
                first,
                session.method_uses.get().expect("cached scan")
            ));
            let cloned = snapshot.clone();
            let cloned_session = cloned.session();
            assert!(std::ptr::eq(
                session.method_uses,
                cloned_session.method_uses
            ));
            assert!(cloned_session.method_uses.get().is_some());
        }
        host.update_file(ids[1], Arc::from(calling_use));
        {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            assert!(session.method_uses.get().is_none());
            assert_eq!(
                names(app, &unused_methods(&session, ids[0], true)),
                ["hidden"]
            );
        }
        host.update_file(ids[1], Arc::from(empty_use));
        {
            let snapshot = host.snapshot();
            let session = snapshot.session();
            assert_eq!(
                names(app, &unused_methods(&session, ids[0], true)),
                ["hidden", "pkg"]
            );
        }
    }
}
