//! Switch rule local scopes and local-class scope in switch groups.

use std::collections::HashSet;

use jux_syntax::{SyntaxKind as K, SyntaxNode};

use super::Check;

impl Check<'_> {
    pub(super) fn switch_scopes(&mut self, root: &SyntaxNode) {
        for block in root.descendants().filter(|n| n.kind() == K::SwitchBlock) {
            self.check_switch_scope(root, &block);
        }
    }

    fn check_switch_scope(&mut self, root: &SyntaxNode, block: &SyntaxNode) {
        let groups: Vec<_> = block
            .children()
            .filter(|n| matches!(n.kind(), K::SwitchRule | K::SwitchGroup))
            .collect();
        let locals: Vec<_> = groups
            .iter()
            .map(|g| local_names(g, K::LocalVarDeclStmt))
            .collect();
        let classes: Vec<_> = groups.iter().map(local_classes).collect();
        for (index, group) in groups.iter().enumerate() {
            if group.kind() == K::SwitchRule {
                for reference in group.descendants().filter(|n| {
                    n.kind() == K::NameExpr
                        && in_group(n, group)
                        && n.ancestors().take_while(|a| a != group).all(|a| {
                            !matches!(
                                a.kind(),
                                K::SwitchLabel | K::ClassBody | K::LambdaExpr | K::MethodDecl
                            )
                        })
                }) {
                    let text = reference.to_full_string();
                    let name = text.trim();
                    if !locals[index].contains(name)
                        && locals
                            .iter()
                            .enumerate()
                            .any(|(other, names)| other != index && names.contains(name))
                        && !visible_outside(root, block, name)
                    {
                        self.emit(
                            "semantic/switch-local-out-of-scope",
                            "local variable from another switch rule is not in scope",
                            reference.text_range(),
                        );
                    }
                }
            }
            for new in group
                .descendants()
                .filter(|n| n.kind() == K::NewExpr && in_group(n, group))
            {
                let Some(ty) = new.children().find(|n| n.kind() == K::ClassType) else {
                    continue;
                };
                let text = ty.to_full_string();
                let name = text.trim();
                if !classes[index].contains(name)
                    && classes
                        .iter()
                        .enumerate()
                        .any(|(other, names)| other != index && names.contains(name))
                    && !other_type(root, name)
                    && !jux_db::file_decl_shape(self.db, self.file)
                        .imports
                        .iter()
                        .any(|i| {
                            !i.is_static && (i.wildcard || i.path.rsplit('.').next() == Some(name))
                        })
                {
                    self.emit(
                        "semantic/switch-local-class-out-of-scope",
                        "a local class declared in another switch group is not in scope",
                        ty.text_range(),
                    );
                }
            }
        }
    }
}

fn in_group(node: &SyntaxNode, group: &SyntaxNode) -> bool {
    node.ancestors()
        .skip(1)
        .find(|n| matches!(n.kind(), K::SwitchGroup | K::SwitchRule))
        .is_some_and(|n| n == *group)
}

fn local_names(group: &SyntaxNode, kind: K) -> HashSet<String> {
    group
        .descendants()
        .filter(|n| n.kind() == kind && in_group(n, group))
        .flat_map(|n| {
            n.children()
                .filter(|c| c.kind() == K::VarDeclarator)
                .collect::<Vec<_>>()
        })
        .filter_map(|n| {
            n.child_tokens()
                .find(|t| t.kind() == K::Ident)
                .map(|t| t.text().to_owned())
        })
        .collect()
}

fn local_classes(group: &SyntaxNode) -> HashSet<String> {
    group
        .descendants()
        .filter(|n| n.kind() == K::LocalTypeDeclStmt && in_group(n, group))
        .flat_map(|n| {
            n.children()
                .filter(|c| {
                    matches!(
                        c.kind(),
                        K::ClassDecl | K::RecordDecl | K::EnumDecl | K::InterfaceDecl
                    )
                })
                .collect::<Vec<_>>()
        })
        .filter_map(|n| {
            n.child_tokens()
                .find(|t| t.kind() == K::Ident)
                .map(|t| t.text().to_owned())
        })
        .collect()
}

fn visible_outside(root: &SyntaxNode, block: &SyntaxNode, name: &str) -> bool {
    if root
        .descendants()
        .filter(|n| n.kind() == K::FieldDecl)
        .any(|field| {
            field
                .children()
                .filter(|n| n.kind() == K::VarDeclarator)
                .any(|n| {
                    n.child_tokens()
                        .any(|t| t.kind() == K::Ident && t.text() == name)
                })
        })
    {
        return true;
    }
    for ancestor in block.ancestors().skip(1) {
        if ancestor.kind() == K::Block
            && ancestor.children().any(|stmt| {
                stmt.kind() == K::LocalVarDeclStmt
                    && stmt.text_range().start() < block.text_range().start()
                    && stmt
                        .children()
                        .filter(|n| n.kind() == K::VarDeclarator)
                        .any(|n| {
                            n.child_tokens()
                                .any(|t| t.kind() == K::Ident && t.text() == name)
                        })
            })
        {
            return true;
        }
        if matches!(ancestor.kind(), K::MethodDecl | K::ConstructorDecl) {
            return ancestor
                .children()
                .filter(|n| n.kind() == K::ParamList)
                .flat_map(|n| n.children().collect::<Vec<_>>())
                .any(|n| {
                    n.child_tokens()
                        .any(|t| t.kind() == K::Ident && t.text() == name)
                });
        }
    }
    false
}

fn other_type(root: &SyntaxNode, name: &str) -> bool {
    root.descendants()
        .filter(|n| {
            matches!(
                n.kind(),
                K::ClassDecl | K::RecordDecl | K::EnumDecl | K::InterfaceDecl
            )
        })
        .filter(|n| n.parent().is_none_or(|p| p.kind() != K::LocalTypeDeclStmt))
        .any(|n| {
            n.child_tokens()
                .any(|t| t.kind() == K::Ident && t.text() == name)
        })
}
