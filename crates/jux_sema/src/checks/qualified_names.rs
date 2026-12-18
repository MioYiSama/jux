//! Restrictions on qualified and anonymous class creation.

use super::{Check, has};
use jux_augment::class_members;
use jux_hir::resolve_class_at;
use jux_stub::TypeKind;
use jux_syntax::{SyntaxKind as K, SyntaxNode};

impl Check<'_> {
    pub(super) fn qualified_names(&mut self, root: &SyntaxNode) {
        for reference in root.descendants().filter(|n| n.kind() == K::MethodRefExpr) {
            self.private_interface_reference(&reference);
        }
        for creation in root.descendants().filter(|n| n.kind() == K::NewExpr) {
            let Some(ty) = creation.children().find(|n| n.kind() == K::ClassType) else {
                continue;
            };
            let Some(class) = resolve_class_at(self.db, self.file, &ty) else {
                continue;
            };
            let declaration = class_members(self.db, class);
            let anonymous = creation.children().any(|n| n.kind() == K::ClassBody);
            let interface = matches!(declaration.kind, TypeKind::Interface | TypeKind::Annotation);
            let final_class =
                has(&declaration.modifiers, "final") || declaration.kind == TypeKind::Record;
            let static_class = has(&declaration.modifiers, "static");
            if anonymous && !interface && !static_class {
                self.anonymous_captured_enclosing_type(&creation, class);
            }
            if anonymous && final_class {
                self.emit(
                    "type/anonymous-final-class",
                    "an anonymous class cannot extend a final class",
                    ty.text_range(),
                );
            }
            if !anonymous || !interface {
                continue;
            }
            if let Some(args) = creation.children().find(|n| n.kind() == K::TypeArgList) {
                self.emit(
                    "type/anonymous-interface-type-arguments",
                    "an anonymous implementation of an interface cannot have constructor type arguments",
                    args.text_range(),
                );
            }
            if let Some(args) = creation.children().find(|n| n.kind() == K::ArgList)
                && args.children().next().is_some()
            {
                self.emit(
                    "type/anonymous-interface-arguments",
                    "an anonymous implementation of an interface cannot have constructor arguments",
                    args.text_range(),
                );
            }
            if let Some(receiver) = creation.children().next()
                && receiver.kind() != K::ClassType
                && receiver.kind() != K::TypeArgList
            {
                self.emit(
                    "type/qualified-interface-creation",
                    "an anonymous implementation of an interface cannot have an enclosing instance",
                    receiver.text_range(),
                );
            }
        }
    }

    fn private_interface_reference(&mut self, reference: &SyntaxNode) {
        let Some(selector) = reference.child_tokens().find(|t| t.kind() == K::Ident) else {
            return;
        };
        let Some(mut receiver) = reference.children().next() else {
            return;
        };
        while receiver.kind() == K::ParenExpr {
            let Some(inner) = receiver.children().next() else {
                return;
            };
            receiver = inner;
        }
        if receiver.kind() != K::NewExpr {
            return;
        }
        let Some(body) = receiver.children().find(|n| n.kind() == K::ClassBody) else {
            return;
        };
        if body.children().any(|n| {
            n.kind() == K::MethodDecl
                && n.child_tokens()
                    .any(|t| t.kind() == K::Ident && t.text() == selector.text())
        }) {
            return;
        }
        let Some(ty) = receiver.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let Some(class) = resolve_class_at(self.db, self.file, &ty) else {
            return;
        };
        let decl = class_members(self.db, class);
        if decl.kind != TypeKind::Interface || !decl.extends.is_empty() {
            return;
        }
        let mut methods = decl.methods.iter().filter(|m| m.name == selector.text());
        let Some(first) = methods.next() else { return };
        if has(&first.modifiers, "private") && methods.all(|m| has(&m.modifiers, "private")) {
            self.emit(
                "type/unresolved-method-reference",
                "private interface methods are not inherited by anonymous implementations",
                reference.text_range(),
            );
        }
    }

    fn anonymous_captured_enclosing_type(
        &mut self,
        creation: &SyntaxNode,
        class: jux_hir::ClassId,
    ) {
        let Some(receiver) = creation
            .children()
            .next()
            .filter(|n| n.kind() == K::NameExpr)
        else {
            return;
        };
        let Some(name) = receiver.first_token() else {
            return;
        };
        let Some(method) = creation
            .ancestors()
            .find(|n| matches!(n.kind(), K::MethodDecl | K::ConstructorDecl | K::ClassDecl))
        else {
            return;
        };
        if !matches!(method.kind(), K::MethodDecl | K::ConstructorDecl) {
            return;
        }
        let Some(params) = method.children().find(|n| n.kind() == K::ParamList) else {
            return;
        };
        let Some(param) = params.children().find(|n| {
            n.kind() == K::Param
                && n.child_tokens()
                    .any(|t| t.kind() == K::Ident && t.text() == name.text())
        }) else {
            return;
        };
        let Some(owner_type) = param.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let Some(segment) = owner_type
            .children()
            .filter(|n| n.kind() == K::ClassTypeSegment)
            .last()
        else {
            return;
        };
        let captured = segment
            .children()
            .find(|n| n.kind() == K::TypeArgList)
            .is_some_and(|args| args.children().any(|n| n.kind() == K::WildcardType));
        if !captured {
            return;
        }
        let Some(owner) = resolve_class_at(self.db, self.file, &owner_type) else {
            return;
        };
        let decl = class_members(self.db, class);
        if class.file(self.db) == owner.file(self.db) && decl.parent == Some(owner.index(self.db)) {
            self.emit(
                "type/non-denotable-enclosing-type",
                "the captured enclosing type of an anonymous class is not denotable",
                receiver.text_range(),
            );
        }
    }
}
