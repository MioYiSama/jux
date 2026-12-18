//! Switch-label binding restrictions on colon-style fallthrough.

use jux_syntax::{SyntaxKind as K, SyntaxNode};

use super::Check;

impl Check<'_> {
    pub(super) fn switch_fallthrough(&mut self, root: &SyntaxNode) {
        let config = self.file.view(self.db).config(self.db);
        let legacy_null_pattern = config.source_level.feature() == 17
            && config
                .compiler_options
                .iter()
                .any(|option| option == "--enable-preview");
        for block in root.descendants().filter(|n| n.kind() == K::SwitchBlock) {
            let is_expression = block.parent().is_some_and(|n| n.kind() == K::SwitchExpr);
            let mut previous_completes = false;
            let mut style = None;
            for group in block.children() {
                if !matches!(group.kind(), K::SwitchGroup | K::SwitchRule) {
                    continue;
                }
                if style.is_some_and(|previous| previous != group.kind()) {
                    self.emit(
                        "semantic/mixed-switch-label-styles",
                        "switch rules and statement groups cannot be mixed",
                        group.text_range(),
                    );
                    style = Some(group.kind());
                } else if style.is_none() {
                    style = Some(group.kind());
                }
                if group.kind() == K::SwitchGroup {
                    let trailing_empty = block.children().skip_while(|n| *n != group).all(|n| {
                        n.kind() == K::SwitchGroup
                            && n.children().all(|child| child.kind() == K::SwitchLabel)
                    });
                    self.colon_group(
                        &group,
                        previous_completes,
                        trailing_empty,
                        legacy_null_pattern,
                    );
                    previous_completes = completes_normally(&group);
                } else {
                    previous_completes = false;
                    if let Some(label) = group.children().find(|n| n.kind() == K::SwitchLabel) {
                        self.multiple_elements(&label, legacy_null_pattern);
                    }
                    if is_expression
                        && let Some(body) = group.children().find(|n| n.kind() == K::Block)
                        && definitely_completes(&body)
                    {
                        self.emit(
                            "semantic/switch-rule-completes",
                            "a switch expression rule cannot complete normally",
                            body.text_range(),
                        );
                    }
                }
            }
            if is_expression && previous_completes {
                self.emit(
                    "semantic/switch-expression-completes",
                    "a switch expression cannot complete without a value",
                    block.text_range(),
                );
            }
        }
    }

    fn colon_group(
        &mut self,
        group: &SyntaxNode,
        previous_completes: bool,
        trailing_empty: bool,
        legacy_null_pattern: bool,
    ) {
        let mut labels = group
            .children()
            .filter(|n| n.kind() == K::SwitchLabel)
            .peekable();
        let mut first = true;
        let mut previous_null = false;
        while let Some(label) = labels.next() {
            let binds = binds_variable(&label);
            let null = is_null_label(&label);
            if binds
                && !trailing_empty
                && (!first || previous_completes)
                && !(legacy_null_pattern && previous_null)
            {
                self.emit(
                    "semantic/fallthrough-to-pattern",
                    "cannot fall through to a label that declares a pattern variable",
                    label.text_range(),
                );
            }
            if binds
                && !trailing_empty
                && labels.peek().is_some()
                && !(legacy_null_pattern && labels.peek().is_some_and(is_null_label))
            {
                self.emit(
                    "semantic/fallthrough-from-pattern",
                    "cannot fall through from a label that declares a pattern variable",
                    label.text_range(),
                );
            }
            self.multiple_elements(&label, legacy_null_pattern);
            previous_null = null;
            first = false;
        }
    }

    fn multiple_elements(&mut self, label: &SyntaxNode, legacy_null_pattern: bool) {
        let mut elements = label
            .children()
            .filter(|n| n.kind() == K::CaseLabelElem)
            .peekable();
        let Some(first) = elements.next() else { return };
        let Some(second) = elements.next() else {
            return;
        };
        if legacy_null_pattern
            && elements.peek().is_none()
            && ((is_null_element(&first) && is_pattern_element(&second))
                || (is_pattern_element(&first) && is_null_element(&second)))
        {
            return;
        }
        let first_is_pattern = is_pattern_element(&first);
        for elem in std::iter::once(first)
            .chain(std::iter::once(second))
            .chain(elements)
        {
            if is_pattern_element(&elem) != first_is_pattern {
                self.emit(
                    "semantic/mixed-case-elements",
                    "patterns cannot be combined with constant case labels",
                    elem.text_range(),
                );
            }
            if binds_variable(&elem) {
                self.emit(
                    "semantic/multiple-pattern-bindings",
                    "a pattern variable cannot be declared by a multi-element label",
                    elem.text_range(),
                );
            }
        }
    }
}

fn is_null_element(node: &SyntaxNode) -> bool {
    node.to_full_string().trim() == "null"
}

fn is_null_label(label: &SyntaxNode) -> bool {
    let mut elements = label.children().filter(|n| n.kind() == K::CaseLabelElem);
    elements
        .next()
        .is_some_and(|element| is_null_element(&element))
        && elements.next().is_none()
}

fn is_pattern_element(node: &SyntaxNode) -> bool {
    node.children().any(|n| {
        matches!(
            n.kind(),
            K::TypePattern | K::RecordPattern | K::UnnamedPattern
        )
    })
}

fn binds_variable(node: &SyntaxNode) -> bool {
    node.descendants()
        .filter(|n| n.kind() == K::TypePattern)
        .any(|p| p.child_tokens().any(|t| t.kind() == K::Ident))
}

fn completes_normally(group: &SyntaxNode) -> bool {
    group
        .children()
        .filter(|n| n.kind() != K::SwitchLabel)
        .last()
        .is_none_or(|n| definitely_completes(&n))
}

fn definitely_completes(node: &SyntaxNode) -> bool {
    match node.kind() {
        K::EmptyStmt | K::ExprStmt | K::LocalVarDeclStmt => true,
        K::Block => node
            .children()
            .last()
            .is_none_or(|n| definitely_completes(&n)),
        _ => false,
    }
}
