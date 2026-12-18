//! Body-local control flow and definite assignment.

use std::collections::{HashMap, VecDeque};

use jux_diagnostics::Severity;
use jux_syntax::{SyntaxKind, SyntaxNode};

use super::{Checker, expression, name};

mod scope;

type NodeId = usize;
type VarId = usize;

#[derive(Clone)]
enum Action {
    None,
    Declare(VarId),
    Initialize(VarId),
    Read(VarId, SyntaxNode),
    Write(VarId, SyntaxNode),
    Statement(SyntaxNode),
    Capture(VarId, SyntaxNode, bool),
}

struct Node {
    action: Action,
    next: Vec<NodeId>,
}

struct Variable {
    name: String,
    is_final: bool,
    is_parameter: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Facts {
    assigned: Vec<bool>,
    unassigned: Vec<bool>,
}

struct Target {
    label: Option<String>,
    break_to: NodeId,
    continue_to: Option<NodeId>,
    finally_depth: usize,
    switch: bool,
    yield_condition: Option<(NodeId, NodeId)>,
}

struct BodyCfg<'a> {
    nodes: Vec<Node>,
    variables: Vec<Variable>,
    scopes: Vec<HashMap<String, VarId>>,
    targets: Vec<Target>,
    returns_through_finally: Vec<Vec<(NodeId, Option<NodeId>, usize)>>,
    catch_targets: Vec<(NodeId, usize)>,
    reach_edges: HashMap<NodeId, [NodeId; 2]>,
    exhaustive_switches: &'a std::collections::HashSet<jux_base::Utf8Range>,
}

impl<'a> BodyCfg<'a> {
    fn new(exhaustive_switches: &'a std::collections::HashSet<jux_base::Utf8Range>) -> Self {
        Self {
            nodes: vec![Node {
                action: Action::None,
                next: Vec::new(),
            }],
            variables: Vec::new(),
            scopes: vec![HashMap::new()],
            targets: Vec::new(),
            returns_through_finally: Vec::new(),
            catch_targets: Vec::new(),
            reach_edges: HashMap::new(),
            exhaustive_switches,
        }
    }

    fn node(&mut self, action: Action) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(Node {
            action,
            next: Vec::new(),
        });
        id
    }

    fn edge(&mut self, from: NodeId, to: NodeId) {
        self.nodes[from].next.push(to);
    }

    fn step(&mut self, from: NodeId, action: Action) -> NodeId {
        let next = self.node(action);
        self.edge(from, next);
        next
    }

    fn lookup(&self, key: &str) -> Option<VarId> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(key).copied())
    }

    fn declare(&mut self, key: String, is_final: bool) -> VarId {
        let id = self.variables.len();
        self.variables.push(Variable {
            name: key.clone(),
            is_final,
            is_parameter: false,
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(key, id);
        }
        id
    }

    fn local(&mut self, node: &SyntaxNode, mut at: NodeId) -> NodeId {
        let is_final = node
            .children()
            .find(|n| n.kind() == SyntaxKind::Modifiers)
            .is_some_and(|n| n.child_tokens().any(|t| t.kind() == SyntaxKind::FinalKw));
        for decl in node
            .children()
            .filter(|n| n.kind() == SyntaxKind::VarDeclarator)
        {
            let Some(token) = decl.child_tokens().find(|t| t.kind() == SyntaxKind::Ident) else {
                continue;
            };
            let var = self.declare(token.text().to_owned(), is_final);
            at = self.step(at, Action::Declare(var));
            let initializer = decl.children().find(expression);
            if let Some(init) = initializer {
                at = self.expr(&init, at);
                at = self.step(at, Action::Write(var, decl));
            }
        }
        at
    }

    fn expr(&mut self, node: &SyntaxNode, mut at: NodeId) -> NodeId {
        match node.kind() {
            SyntaxKind::LambdaExpr | SyntaxKind::LocalTypeDeclStmt => self.capture(node, at),
            SyntaxKind::CallExpr => {
                for (index, child) in node.children().enumerate() {
                    if index == 0 && child.kind() == SyntaxKind::NameExpr {
                        continue;
                    }
                    at = self.expr(&child, at);
                }
                at
            }
            SyntaxKind::SwitchExpr => self.switch_stmt(node, at),
            SyntaxKind::NameExpr => {
                if let Some(id) = self.lookup(&name(node)) {
                    at = self.step(at, Action::Read(id, node.clone()));
                }
                at
            }
            SyntaxKind::AssignExpr => {
                let children: Vec<_> = node.children().filter(expression).collect();
                let Some(lhs) = children.first() else {
                    return at;
                };
                let direct = lhs.kind() == SyntaxKind::NameExpr;
                let id = direct.then(|| self.lookup(&name(lhs))).flatten();
                let simple = node.child_tokens().any(|t| t.kind() == SyntaxKind::Eq);
                if !direct || !simple {
                    at = self.expr(lhs, at);
                }
                for child in children.iter().skip(1) {
                    at = self.expr(child, at);
                }
                if let Some(id) = id {
                    at = self.step(at, Action::Write(id, lhs.clone()));
                }
                at
            }
            SyntaxKind::PrefixExpr | SyntaxKind::PostfixExpr => {
                for child in node.children().filter(expression) {
                    at = self.expr(&child, at);
                    if node
                        .child_tokens()
                        .any(|t| matches!(t.kind(), SyntaxKind::PlusPlus | SyntaxKind::MinusMinus))
                        && child.kind() == SyntaxKind::NameExpr
                        && let Some(id) = self.lookup(&name(&child))
                    {
                        at = self.step(at, Action::Write(id, child));
                    }
                }
                at
            }
            SyntaxKind::TernaryExpr => {
                let children: Vec<_> = node.children().filter(expression).collect();
                if children.len() != 3 {
                    return at;
                }
                let (yes, no) = self.condition(&children[0], at);
                let left = self.expr(&children[1], yes);
                let right = self.expr(&children[2], no);
                let join = self.node(Action::None);
                self.edge(left, join);
                self.edge(right, join);
                join
            }
            SyntaxKind::BinaryExpr => {
                let (yes, no) = self.binary(node, at);
                if yes == no {
                    return yes;
                }
                let end = self.node(Action::None);
                self.edge(yes, end);
                self.edge(no, end);
                end
            }
            SyntaxKind::NewExpr => {
                for child in node.children() {
                    if child.kind() == SyntaxKind::ClassBody {
                        at = self.capture(&child, at);
                    } else if child.kind() != SyntaxKind::Block {
                        at = self.expr(&child, at);
                    }
                }
                at
            }
            _ => {
                for child in node.children() {
                    at = self.expr(&child, at);
                }
                at
            }
        }
    }

    fn capture(&mut self, node: &SyntaxNode, mut at: NodeId) -> NodeId {
        use SyntaxKind as K;
        // A declaration inside the nested body can shadow an outer local. Without
        // full nested-body name resolution, prefer suppressing an ambiguous capture.
        let shadowed: Vec<String> = node
            .descendants()
            .filter(|n| {
                matches!(
                    n.kind(),
                    K::LambdaParam | K::Param | K::CatchParam | K::VarDeclarator
                )
            })
            .filter_map(|n| {
                n.child_tokens()
                    .filter(|t| t.kind() == K::Ident)
                    .last()
                    .map(|t| t.text().to_owned())
            })
            .collect();
        for reference in node.descendants().filter(|n| n.kind() == K::NameExpr) {
            let key = name(&reference);
            if shadowed.contains(&key) {
                continue;
            }
            let Some(id) = self.lookup(&key) else {
                continue;
            };
            let parent = reference.parent();
            if parent.as_ref().is_some_and(|p| {
                p.kind() == K::CallExpr
                    && p.children()
                        .next()
                        .is_some_and(|n| n.text_range() == reference.text_range())
            }) {
                continue;
            }
            let write = parent.as_ref().is_some_and(|p| {
                (p.kind() == K::AssignExpr
                    && p.children()
                        .find(expression)
                        .is_some_and(|lhs| lhs.text_range() == reference.text_range()))
                    || (matches!(p.kind(), K::PrefixExpr | K::PostfixExpr)
                        && p.child_tokens()
                            .any(|t| matches!(t.kind(), K::PlusPlus | K::MinusMinus)))
            });
            at = self.step(at, Action::Capture(id, reference, write));
        }
        at
    }

    fn binary(&mut self, node: &SyntaxNode, at: NodeId) -> (NodeId, NodeId) {
        use SyntaxKind as K;
        let mut spine = Vec::new();
        let mut first = node.clone();
        while first.kind() == K::BinaryExpr {
            let mut operands = first.children().filter(expression);
            let (Some(lhs), Some(rhs)) = (operands.next(), operands.next()) else {
                return (at, at);
            };
            let op = first.child_tokens().next().map(|t| t.kind());
            spine.push((op, rhs));
            first = lhs;
        }
        let (mut yes, mut no) = self.condition(&first, at);
        for (op, right) in spine.into_iter().rev() {
            match op {
                Some(K::AmpAmp) => {
                    let (right_yes, right_no) = self.condition(&right, yes);
                    let join = self.node(Action::None);
                    self.edge(no, join);
                    self.edge(right_no, join);
                    yes = right_yes;
                    no = join;
                }
                Some(K::PipePipe) => {
                    let (right_yes, right_no) = self.condition(&right, no);
                    let join = self.node(Action::None);
                    self.edge(yes, join);
                    self.edge(right_yes, join);
                    yes = join;
                    no = right_no;
                }
                _ => {
                    let input = if yes == no {
                        yes
                    } else {
                        let join = self.node(Action::None);
                        self.edge(yes, join);
                        self.edge(no, join);
                        join
                    };
                    yes = self.expr(&right, input);
                    no = yes;
                }
            }
        }
        (yes, no)
    }

    fn condition(&mut self, node: &SyntaxNode, at: NodeId) -> (NodeId, NodeId) {
        use SyntaxKind as K;
        if node.kind() == K::ParenExpr
            && let Some(inner) = node.children().find(expression)
        {
            return self.condition(&inner, at);
        }
        if node.kind() == K::PrefixExpr
            && node.child_tokens().any(|t| t.kind() == K::Bang)
            && let Some(inner) = node.children().find(expression)
        {
            let (yes, no) = self.condition(&inner, at);
            return (no, yes);
        }
        if let Some(value) = constant_boolean(node) {
            return if value {
                (at, self.node(Action::None))
            } else {
                (self.node(Action::None), at)
            };
        }
        if node.kind() == K::TernaryExpr {
            let children: Vec<_> = node.children().filter(expression).collect();
            if let [condition, then_expr, else_expr] = children.as_slice() {
                let (then_start, else_start) = self.condition(condition, at);
                let (then_yes, then_no) = self.condition(then_expr, then_start);
                let (else_yes, else_no) = self.condition(else_expr, else_start);
                let yes = self.node(Action::None);
                let no = self.node(Action::None);
                self.edge(then_yes, yes);
                self.edge(else_yes, yes);
                self.edge(then_no, no);
                self.edge(else_no, no);
                return (yes, no);
            }
        }
        if node.kind() == K::BinaryExpr {
            return self.binary(node, at);
        }
        if node.kind() == K::SwitchExpr {
            let yes = self.node(Action::None);
            let no = self.node(Action::None);
            self.build_switch(node, at, Some((yes, no)));
            return (yes, no);
        }
        let end = self.expr(node, at);
        (end, end)
    }

    fn block(&mut self, node: &SyntaxNode, mut at: NodeId) -> NodeId {
        self.scopes.push(HashMap::new());
        for child in node.children() {
            at = self.stmt(&child, at, None);
        }
        self.scopes.pop();
        at
    }

    fn reachable_nodes(&self) -> Vec<bool> {
        let mut seen = vec![false; self.nodes.len()];
        let mut queue = vec![0];
        while let Some(id) = queue.pop() {
            if std::mem::replace(&mut seen[id], true) {
                continue;
            }
            queue.extend(&self.nodes[id].next);
            if let Some(edges) = self.reach_edges.get(&id) {
                queue.extend(edges);
            }
        }
        seen
    }
    fn resource(&mut self, node: &SyntaxNode, at: NodeId) -> NodeId {
        use SyntaxKind as K;
        if node.children().any(|n| n.kind() == K::VarDeclarator) {
            self.local(node, at)
        } else if let Some(expr) = node.children().find(expression) {
            if expr.kind() == K::NameExpr
                && let Some(id) = self.lookup(&name(&expr))
            {
                self.step(at, Action::Capture(id, expr, false))
            } else {
                self.expr(&expr, at)
            }
        } else {
            at
        }
    }
    fn if_stmt(&mut self, node: &SyntaxNode, at: NodeId) -> NodeId {
        let Some(cond) = node.children().find(expression) else {
            return at;
        };
        let (yes_start, no_start) = self.condition(&cond, at);
        // JLS 14.22 treats both arms as reachable even when only one contributes DA facts.
        if yes_start != no_start {
            self.reach_edges.insert(at, [yes_start, no_start]);
        }
        let mut branches = node.children().filter(|n| !expression(n));
        let yes = branches
            .next()
            .map_or(yes_start, |n| self.stmt(&n, yes_start, None));
        let no = branches
            .next()
            .map_or(no_start, |n| self.stmt(&n, no_start, None));
        let join = self.node(Action::None);
        self.edge(yes, join);
        self.edge(no, join);
        join
    }
    fn stmt(&mut self, node: &SyntaxNode, mut at: NodeId, label: Option<String>) -> NodeId {
        use SyntaxKind as K;
        if node.kind() == K::Block {
            return self.block(node, at);
        }
        if expression(node) {
            return self.expr(node, at);
        }
        if node.kind() == K::LocalTypeDeclStmt {
            return self.capture(node, at);
        }
        if node.kind() == K::SwitchLabel {
            return at;
        }
        if matches!(
            node.kind(),
            K::LocalVarDeclStmt
                | K::ExprStmt
                | K::ReturnStmt
                | K::ThrowStmt
                | K::BreakStmt
                | K::ContinueStmt
                | K::IfStmt
                | K::WhileStmt
                | K::DoWhileStmt
                | K::ForStmt
                | K::EnhancedForStmt
                | K::TryStmt
                | K::SwitchStmt
                | K::SynchronizedStmt
                | K::AssertStmt
                | K::EmptyStmt
        ) {
            at = self.step(at, Action::Statement(node.clone()));
        }
        match node.kind() {
            K::LocalVarDeclStmt => self.local(node, at),
            K::Resource => self.resource(node, at),
            K::IfStmt => self.if_stmt(node, at),
            K::WhileStmt | K::DoWhileStmt | K::ForStmt | K::EnhancedForStmt => {
                self.loop_stmt(node, at, label)
            }
            K::LabeledStmt => {
                let label = node
                    .child_tokens()
                    .find(|t| t.kind() == K::Ident)
                    .map(|t| t.text().to_owned());
                let exit = self.node(Action::None);
                self.targets.push(Target {
                    label: label.clone(),
                    break_to: exit,
                    continue_to: None,
                    finally_depth: self.returns_through_finally.len(),
                    switch: false,
                    yield_condition: None,
                });
                for child in node.children() {
                    at = self.stmt(&child, at, label.clone());
                }
                self.targets.pop();
                self.edge(at, exit);
                exit
            }
            K::BreakStmt | K::ContinueStmt | K::YieldStmt | K::ReturnStmt | K::ThrowStmt => {
                self.abrupt(node, at)
            }
            K::TryStmt => self.try_stmt(node, at),
            K::SwitchStmt => self.switch_stmt(node, at),
            K::AssertStmt => {
                let mut expressions = node.children().filter(expression);
                if let Some(condition) = expressions.next() {
                    let (success, failure) = self.condition(&condition, at);
                    if let Some(detail) = expressions.next() {
                        self.expr(&detail, failure);
                    }
                    let end = self.node(Action::None);
                    self.edge(at, end);
                    self.edge(success, end);
                    end
                } else {
                    at
                }
            }
            _ => {
                for child in node.children() {
                    at = self.stmt(&child, at, None);
                }
                at
            }
        }
    }

    fn abrupt(&mut self, node: &SyntaxNode, mut at: NodeId) -> NodeId {
        use SyntaxKind as K;
        if node.kind() == K::YieldStmt
            && let Some((Some((yes, no)), depth)) = self
                .targets
                .iter()
                .rev()
                .find(|target| target.switch)
                .map(|target| (target.yield_condition, target.finally_depth))
            && let Some(value) = node.children().find(expression)
        {
            let (when_true, when_false) = self.condition(&value, at);
            self.route_abrupt(when_true, Some(yes), depth);
            self.route_abrupt(when_false, Some(no), depth);
            return self.node(Action::None);
        }
        for child in node.children().filter(expression) {
            at = self.expr(&child, at);
        }
        let target = match node.kind() {
            K::ThrowStmt => self.catch_targets.last().copied(),
            K::ReturnStmt => None,
            _ => {
                let label = node
                    .child_tokens()
                    .find(|t| t.kind() == K::Ident)
                    .map(|t| t.text().to_owned());
                self.targets
                    .iter()
                    .rev()
                    .find(|t| match node.kind() {
                        K::YieldStmt => t.switch,
                        K::ContinueStmt => {
                            t.continue_to.is_some() && (label.is_none() || t.label == label)
                        }
                        _ => label
                            .as_ref()
                            .map_or(t.switch || t.continue_to.is_some(), |l| {
                                t.label.as_ref() == Some(l)
                            }),
                    })
                    .and_then(|t| {
                        let destination = if node.kind() == K::ContinueStmt {
                            t.continue_to
                        } else {
                            Some(t.break_to)
                        };
                        destination.map(|id| (id, t.finally_depth))
                    })
            }
        };
        // Outside a switch, a contextual yield followed by parentheses is
        // a method call in older source levels, not an abrupt jump.
        if node.kind() == K::YieldStmt && target.is_none() {
            return at;
        }
        let depth = target.map_or(0, |(_, depth)| depth);
        self.route_abrupt(at, target.map(|(id, _)| id), depth);
        self.node(Action::None)
    }

    fn route_abrupt(&mut self, at: NodeId, target: Option<NodeId>, depth: usize) {
        if self.returns_through_finally.len() > depth {
            if let Some(pending) = self.returns_through_finally.last_mut() {
                pending.push((at, target, depth));
            }
        } else if let Some(destination) = target {
            self.edge(at, destination);
        }
    }

    fn loop_stmt(&mut self, node: &SyntaxNode, mut at: NodeId, label: Option<String>) -> NodeId {
        use SyntaxKind as K;
        self.scopes.push(HashMap::new());
        let children: Vec<_> = node.children().collect();
        if let Some(init) = children.iter().find(|n| n.kind() == K::ForInit) {
            if init.children().any(|n| n.kind() == K::VarDeclarator) {
                at = self.local(init, at);
            } else {
                at = self.expr(init, at);
            }
        }
        if node.kind() == K::EnhancedForStmt {
            if let Some(iter) = children.iter().find(|n| expression(n)) {
                at = self.expr(iter, at);
            }
            if let Some(token) = node.child_tokens().find(|t| t.kind() == K::Ident) {
                let id = self.declare(token.text().to_owned(), false);
                at = self.step(at, Action::Declare(id));
                at = self.step(at, Action::Write(id, node.clone()));
            }
        }
        let head = self.node(Action::None);
        self.edge(at, head);
        let cond = children.iter().find(|n| expression(n));
        let (body_start, false_exit) =
            if node.kind() == K::DoWhileStmt || node.kind() == K::EnhancedForStmt {
                (head, head)
            } else if let Some(cond) = cond {
                self.condition(cond, head)
            } else {
                (head, self.node(Action::None))
            };
        let exit = self.node(Action::None);
        let update = self.node(Action::None);
        if node.kind() != K::DoWhileStmt {
            self.edge(false_exit, exit);
        }
        self.targets.push(Target {
            label,
            break_to: exit,
            continue_to: Some(update),
            finally_depth: self.returns_through_finally.len(),
            switch: false,
            yield_condition: None,
        });
        let body = children.iter().rev().find(|n| {
            !expression(n)
                && !matches!(
                    n.kind(),
                    K::ForInit
                        | K::ForUpdate
                        | K::Modifiers
                        | K::PrimitiveType
                        | K::ClassType
                        | K::ArrayType
                        | K::VarType
                )
        });
        if body_start != false_exit
            && cond.is_some_and(|n| {
                n.kind() == K::BinaryExpr
                    && n.descendants()
                        .any(|c| matches!(c.kind(), K::AssignExpr | K::NameExpr | K::CallExpr))
            })
        {
            self.reach_edges.insert(head, [body_start, false_exit]);
        }
        let end = body.map_or(body_start, |n| self.stmt(n, body_start, None));

        self.targets.pop();
        self.edge(end, update);
        let mut back = update;
        if let Some(upd) = children.iter().find(|n| n.kind() == K::ForUpdate) {
            back = self.expr(upd, back);
        }
        if node.kind() == K::DoWhileStmt {
            let (yes, no) = cond.map_or((back, back), |cond| self.condition(cond, back));
            self.edge(no, exit);
            self.edge(yes, head);
        } else {
            self.edge(back, head);
        }
        self.scopes.pop();
        exit
    }

    fn try_stmt(&mut self, node: &SyntaxNode, mut at: NodeId) -> NodeId {
        use SyntaxKind as K;
        self.scopes.push(HashMap::new());
        if let Some(resources) = node.children().find(|n| n.kind() == K::ResourceSpec) {
            for resource in resources.children() {
                at = self.stmt(&resource, at, None);
            }
        }
        let finally = node
            .children()
            .find(|n| n.kind() == K::FinallyClause)
            .and_then(|n| n.children().find(|child| child.kind() == K::Block));
        if finally.is_some() {
            self.returns_through_finally.push(Vec::new());
        }
        let join = self.node(Action::None);
        let catch_entry = if node.children().any(|n| n.kind() == K::CatchClause) {
            let entry = self.node(Action::None);
            self.edge(at, entry);
            self.catch_targets
                .push((entry, self.returns_through_finally.len()));
            Some(entry)
        } else {
            None
        };
        if let Some(body) = node.children().find(|n| n.kind() == K::Block) {
            let first = self.nodes.len();
            let end = self.block(&body, at);
            self.edge(end, join);
            if let Some(entry) = catch_entry {
                for id in first..self.nodes.len() {
                    if matches!(self.nodes[id].action, Action::Write(..)) {
                        self.edge(id, entry);
                    }
                }
            }
        }
        if catch_entry.is_some() {
            self.catch_targets.pop();
        }
        for catch in node.children().filter(|n| n.kind() == K::CatchClause) {
            self.scopes.push(HashMap::new());
            let mut catch_at = catch_entry.unwrap_or(at);
            if let Some(param) = catch.children().find(|n| n.kind() == K::CatchParam)
                && let Some(token) = param.child_tokens().find(|t| t.kind() == K::Ident)
            {
                let is_final = param.children().any(|n| {
                    n.kind() == K::UnionType
                        || (n.kind() == K::Modifiers
                            && n.child_tokens().any(|t| t.kind() == K::FinalKw))
                });
                let id = self.declare(token.text().to_owned(), is_final);
                self.variables[id].is_parameter = true;
                catch_at = self.step(catch_at, Action::Declare(id));
                catch_at = self.step(catch_at, Action::Initialize(id));
            }
            if let Some(body) = catch.children().find(|n| n.kind() == K::Block) {
                let end = self.block(&body, catch_at);
                self.edge(end, join);
            }
            self.scopes.pop();
        }
        let end = if let Some(finally) = finally {
            let returns = self.returns_through_finally.pop().unwrap_or_default();
            let end = self.block(&finally, join);
            for (from, target, depth) in returns {
                let return_end = self.block(&finally, from);
                if self.returns_through_finally.len() > depth {
                    if let Some(outer) = self.returns_through_finally.last_mut() {
                        outer.push((return_end, target, depth));
                    }
                } else if let Some(target) = target {
                    self.edge(return_end, target);
                }
            }
            end
        } else {
            join
        };
        self.scopes.pop();
        end
    }

    fn switch_stmt(&mut self, node: &SyntaxNode, at: NodeId) -> NodeId {
        self.build_switch(node, at, None)
    }

    fn build_switch(
        &mut self,
        node: &SyntaxNode,
        mut at: NodeId,
        yield_condition: Option<(NodeId, NodeId)>,
    ) -> NodeId {
        use SyntaxKind as K;
        if let Some(selector) = node.children().find(expression) {
            at = self.expr(&selector, at);
        }
        let exit = self.node(Action::None);
        self.targets.push(Target {
            label: None,
            break_to: exit,
            continue_to: None,
            finally_depth: self.returns_through_finally.len(),
            switch: true,
            yield_condition,
        });
        let Some(block) = node.children().find(|n| n.kind() == K::SwitchBlock) else {
            self.targets.pop();
            return at;
        };
        let mut fallthrough = None;
        let mut default = false;
        self.scopes.push(HashMap::new());
        for group in block
            .children()
            .filter(|n| matches!(n.kind(), K::SwitchGroup | K::SwitchRule))
        {
            default |= group
                .children()
                .filter(|n| n.kind() == K::SwitchLabel)
                .any(|n| n.to_full_string().contains("default"));
            let start = self.node(Action::None);
            self.edge(at, start);
            if let Some(prev) = fallthrough {
                self.edge(prev, start);
            }
            let mut end = start;
            for label in group.children().filter(|n| n.kind() == K::SwitchLabel) {
                for element in label.children() {
                    for expr in element.children().filter(expression) {
                        end = self.expr(&expr, end);
                    }
                }
            }
            for child in group.children().filter(|n| n.kind() != K::SwitchLabel) {
                if group.kind() == K::SwitchRule
                    && let Some((yes, no)) = yield_condition
                    && expression(&child)
                {
                    let (when_true, when_false) = self.condition(&child, end);
                    self.edge(when_true, yes);
                    self.edge(when_false, no);
                    end = self.node(Action::None);
                } else {
                    end = self.stmt(&child, end, None);
                }
            }
            if group.kind() == K::SwitchRule {
                self.edge(end, exit);
                fallthrough = None;
            } else {
                fallthrough = Some(end);
            }
        }
        if let Some(end) = fallthrough {
            self.edge(end, exit);
        }
        if !default
            && node.kind() == K::SwitchStmt
            && !self.exhaustive_switches.contains(&node.text_range())
        {
            self.edge(at, exit);
        }
        self.scopes.pop();
        self.targets.pop();
        exit
    }

    fn solve(&self) -> Vec<Option<Facts>> {
        let n = self.variables.len();
        let mut input = vec![None; self.nodes.len()];
        input[0] = Some(Facts {
            assigned: vec![false; n],
            unassigned: vec![true; n],
        });
        let mut queue = VecDeque::from([0]);
        while let Some(id) = queue.pop_front() {
            let Some(mut out) = input[id].clone() else {
                continue;
            };
            match &self.nodes[id].action {
                Action::Declare(v) => {
                    out.assigned[*v] = false;
                    out.unassigned[*v] = true;
                }
                Action::Write(v, _) | Action::Initialize(v) => {
                    out.assigned[*v] = true;
                    out.unassigned[*v] = false;
                }
                _ => {}
            }
            for &next in &self.nodes[id].next {
                let changed = if let Some(existing) = &mut input[next] {
                    let mut changed = false;
                    for i in 0..n {
                        let a = existing.assigned[i] & out.assigned[i];
                        let u = existing.unassigned[i] & out.unassigned[i];
                        changed |= a != existing.assigned[i] || u != existing.unassigned[i];
                        existing.assigned[i] = a;
                        existing.unassigned[i] = u;
                    }
                    changed
                } else {
                    input[next] = Some(out.clone());
                    true
                };
                if changed {
                    queue.push_back(next);
                }
            }
        }
        input
    }
}

fn constant_boolean(node: &SyntaxNode) -> Option<bool> {
    use SyntaxKind as K;
    match node.kind() {
        K::LiteralExpr => match name(node).as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        K::ParenExpr => constant_boolean(&node.children().find(expression)?),
        K::PrefixExpr if node.child_tokens().any(|token| token.kind() == K::Bang) => {
            Some(!constant_boolean(&node.children().find(expression)?)?)
        }
        K::BinaryExpr => {
            let mut children = node.children().filter(expression);
            let left = children.next()?;
            let right = children.next()?;
            let mut tokens = node.child_tokens();
            let op = tokens.next()?.kind();
            if let (Some(left), Some(right)) = (constant_boolean(&left), constant_boolean(&right)) {
                return match op {
                    K::Amp | K::AmpAmp => Some(left & right),
                    K::Pipe | K::PipePipe => Some(left | right),
                    K::Caret | K::BangEq => Some(left ^ right),
                    K::EqEq => Some(left == right),
                    _ => None,
                };
            }
            let left = constant_integral(&left)?.value();
            let right = constant_integral(&right)?.value();
            match op {
                K::EqEq => Some(left == right),
                K::BangEq => Some(left != right),
                K::Lt => Some(left < right),
                K::LtEq => Some(left <= right),
                K::Gt => match tokens.next().map(|token| token.kind()) {
                    Some(K::Eq) => Some(left >= right),
                    None => Some(left > right),
                    _ => None,
                },
                K::GtEq => Some(left >= right),
                _ => None,
            }
        }
        K::TernaryExpr => {
            let mut children = node.children().filter(expression);
            let condition = constant_boolean(&children.next()?)?;
            let yes = constant_boolean(&children.next()?)?;
            let no = constant_boolean(&children.next()?)?;
            Some(if condition { yes } else { no })
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum IntegralConstant {
    Int(i32),
    Long(i64),
}

impl IntegralConstant {
    fn value(self) -> i64 {
        match self {
            Self::Int(value) => i64::from(value),
            Self::Long(value) => value,
        }
    }
}

fn integral_literal(node: &SyntaxNode) -> Option<IntegralConstant> {
    use IntegralConstant::{Int, Long};
    let text = name(node).replace('_', "");
    let (digits, long) = match text.strip_suffix(['l', 'L']) {
        Some(digits) => (digits, true),
        None => (text.as_str(), false),
    };
    let (digits, radix, decimal) = if let Some(digits) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (digits, 16, false)
    } else if let Some(digits) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        (digits, 2, false)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (&digits[1..], 8, false)
    } else {
        (digits, 10, true)
    };
    let value = u64::from_str_radix(digits, radix).ok()?;
    if long {
        let value = value.cast_signed();
        (!decimal || value >= 0).then_some(Long(value))
    } else {
        let value = u32::try_from(value).ok()?.cast_signed();
        (!decimal || value >= 0).then_some(Int(value))
    }
}

pub(super) fn int_constant(node: &SyntaxNode) -> Option<i32> {
    match constant_integral(node)? {
        IntegralConstant::Int(n) => Some(n),
        IntegralConstant::Long(_) => None,
    }
}

fn constant_integral(node: &SyntaxNode) -> Option<IntegralConstant> {
    use IntegralConstant::{Int, Long};
    use SyntaxKind as K;
    match node.kind() {
        K::LiteralExpr if node.first_token()?.kind() == K::IntLiteral => integral_literal(node),
        K::LiteralExpr if node.first_token()?.kind() == K::CharLiteral => {
            let token = node.first_token()?;
            let c = token.text().strip_prefix('\'')?.strip_suffix('\'')?;
            let value = if let Some(escape) = c.strip_prefix('\\') {
                match escape {
                    "n" => 10,
                    "r" => 13,
                    "t" => 9,
                    "b" => 8,
                    "f" => 12,
                    "s" => 32,
                    "'" | "\"" | "\\" => i32::from(escape.as_bytes()[0]),
                    _ => i32::from_str_radix(escape, 8).ok()?,
                }
            } else {
                i32::try_from(u32::from(c.chars().next()?)).ok()?
            };
            Some(Int(value))
        }
        K::ParenExpr => constant_integral(&node.children().find(expression)?),
        K::PrefixExpr => {
            let value = constant_integral(&node.children().find(expression)?)?;
            match (node.child_tokens().next()?.kind(), value) {
                (K::Plus, value) => Some(value),
                (K::Minus, Int(value)) => Some(Int(value.wrapping_neg())),
                (K::Minus, Long(value)) => Some(Long(value.wrapping_neg())),
                (K::Tilde, Int(value)) => Some(Int(!value)),
                (K::Tilde, Long(value)) => Some(Long(!value)),
                _ => None,
            }
        }
        K::BinaryExpr => {
            let mut children = node.children().filter(expression);
            let left = constant_integral(&children.next()?)?;
            let right = constant_integral(&children.next()?)?;
            let mut tokens = node.child_tokens();
            let mut op = tokens.next()?.kind();
            if op == K::Gt {
                op = match (
                    tokens.next().map(|token| token.kind()),
                    tokens.next().map(|token| token.kind()),
                ) {
                    (Some(K::Gt), None) => K::Shr,
                    (Some(K::Gt), Some(K::Gt)) => K::Ushr,
                    _ => return None,
                };
            } else if tokens.next().is_some() {
                return None;
            }
            if matches!(op, K::Shl | K::Shr | K::Ushr) {
                // JLS 15.19 masks the distance to five or six low bits.
                let shift = u32::try_from(right.value() & 63).expect("masked shift distance");
                return match left {
                    Int(value) => Some(Int(match op {
                        K::Shl => value.wrapping_shl(shift),
                        K::Shr => value.wrapping_shr(shift),
                        K::Ushr => value.cast_unsigned().wrapping_shr(shift).cast_signed(),
                        _ => unreachable!(),
                    })),
                    Long(value) => Some(Long(match op {
                        K::Shl => value.wrapping_shl(shift),
                        K::Shr => value.wrapping_shr(shift),
                        K::Ushr => value.cast_unsigned().wrapping_shr(shift).cast_signed(),
                        _ => unreachable!(),
                    })),
                };
            }
            let (a, b) = (left.value(), right.value());
            let value = match op {
                K::Plus => a.wrapping_add(b),
                K::Minus => a.wrapping_sub(b),
                K::Star => a.wrapping_mul(b),
                K::Slash if b != 0 => a.wrapping_div(b),
                K::Percent if b != 0 => a.wrapping_rem(b),
                K::Amp => a & b,
                K::Pipe => a | b,
                K::Caret => a ^ b,
                _ => return None,
            };
            if matches!((left, right), (Int(_), Int(_))) {
                // JLS 4.2.2: int arithmetic retains the low 32 bits on overflow.
                let low = value.cast_unsigned() & u64::from(u32::MAX);
                Some(Int(u32::try_from(low).expect("low 32 bits").cast_signed()))
            } else {
                Some(Long(value))
            }
        }
        _ => None,
    }
}

fn effective_finality(cfg: &BodyCfg<'_>, facts: &[Option<Facts>]) -> Vec<bool> {
    let mut effectively_final = vec![true; cfg.variables.len()];
    for (node, input) in cfg.nodes.iter().zip(facts) {
        match (&node.action, input) {
            (Action::Write(id, _), Some(input)) if !input.unassigned[*id] => {
                effectively_final[*id] = false;
            }
            (Action::Capture(id, _, true), Some(_)) => effectively_final[*id] = false,
            _ => {}
        }
    }
    effectively_final
}

fn diagnostic_site(action: &Action) -> Option<(u8, jux_base::Utf8Range)> {
    match action {
        Action::Read(_, syntax) => Some((0, syntax.text_range())),
        Action::Write(_, syntax) => Some((1, syntax.text_range())),
        Action::Statement(syntax) => Some((2, syntax.text_range())),
        Action::Capture(_, syntax, _) => Some((3, syntax.text_range())),
        _ => None,
    }
}

#[salsa::tracked(returns(ref))]
fn final_parameters(
    db: &dyn jux_db::SourceDatabase,
    id: jux_hir::BodyId,
) -> std::collections::HashSet<String> {
    let file = id.file(db);
    let anchors = &jux_db::file_source_map(db, file).body_anchors;
    let Some(anchor) = anchors.get(id.index(db) as usize) else {
        return std::collections::HashSet::new();
    };
    let skeleton = jux_db::parse_skeleton(db, file).syntax();
    let Some(body) = skeleton.descendants().find(|node| {
        node.kind() == SyntaxKind::LazyBlock && node.full_range().start() == anchor.base
    }) else {
        return std::collections::HashSet::new();
    };
    let Some(decl) = body.parent() else {
        return std::collections::HashSet::new();
    };
    decl.descendants()
        .filter(|node| node.kind() == SyntaxKind::Param)
        .filter(|node| {
            node.children().any(|n| {
                n.kind() == SyntaxKind::Modifiers
                    && n.child_tokens().any(|t| t.kind() == SyntaxKind::FinalKw)
            })
        })
        .filter_map(|node| {
            node.child_tokens()
                .filter(|t| t.kind() == SyntaxKind::Ident)
                .last()
                .map(|t| t.text().to_owned())
        })
        .collect()
}

pub(super) fn analyze(checker: &mut Checker<'_>, root: &SyntaxNode) {
    let exhaustive_switches = std::mem::take(&mut checker.exhaustive_switches);
    let mut cfg = BodyCfg::new(&exhaustive_switches);
    let hir = jux_hir::lower_body_hir(checker.db, checker.body);
    let shape = jux_augment::class_members(checker.db, checker.class);
    let mut entry = 0;
    let method = hir
        .method
        .and_then(|index| shape.methods.get(index as usize));
    let params = method.map_or_else(Vec::new, |method| {
        method.params.iter().map(|p| p.name.clone()).collect()
    });
    let finals = method
        .filter(|m| !m.params.is_empty())
        .map(|_| final_parameters(checker.db, checker.body));
    for param in &params {
        let id = cfg.declare(param.clone(), finals.is_some_and(|set| set.contains(param)));
        cfg.variables[id].is_parameter = true;
        entry = cfg.step(entry, Action::Declare(id));
        entry = cfg.step(entry, Action::Initialize(id));
    }
    let void_return = method.map(|method| method.constructor || method.return_type == "void");
    scope::analyze(checker, root, params.into_iter(), void_return);
    let exit = cfg.stmt(root, entry, None);
    let facts = cfg.solve();
    let reachable = cfg.reachable_nodes();
    if void_return == Some(false) && reachable[exit] {
        checker.report(
            "type/missing-return",
            "method can complete without returning a value",
            root,
            Severity::Error,
        );
    }
    report_diagnostics(checker, &cfg, facts, &reachable);
    lambda_reachability(checker, root, &exhaustive_switches);
}

fn lambda_reachability(
    checker: &mut Checker<'_>,
    root: &SyntaxNode,
    exhaustive_switches: &std::collections::HashSet<jux_base::Utf8Range>,
) {
    let mut reported = std::collections::HashSet::new();
    for lambda in root
        .descendants()
        .filter(|node| node.kind() == SyntaxKind::LambdaExpr)
    {
        let Some(body) = lambda
            .children()
            .find(|node| node.kind() == SyntaxKind::Block)
        else {
            continue;
        };
        let mut cfg = BodyCfg::new(exhaustive_switches);
        cfg.stmt(&body, 0, None);
        let reachable = cfg.reachable_nodes();
        for (node, reachable) in cfg.nodes.iter().zip(reachable) {
            if let Action::Statement(syntax) = &node.action
                && !reachable
                && reported.insert(syntax.text_range())
            {
                checker.report(
                    "type/unreachable-statement",
                    "unreachable statement",
                    syntax,
                    Severity::Error,
                );
            }
        }
    }
}

fn report_diagnostics(
    checker: &mut Checker<'_>,
    cfg: &BodyCfg<'_>,
    facts: Vec<Option<Facts>>,
    reachable: &[bool],
) {
    let require_final = checker.pre_java8();
    let effectively_final = effective_finality(cfg, &facts);
    let reachable_statements: std::collections::HashSet<_> = cfg
        .nodes
        .iter()
        .zip(reachable)
        .filter_map(|(node, reachable)| match (&node.action, reachable) {
            (Action::Statement(syntax), true) => Some(syntax.text_range()),
            _ => None,
        })
        .collect();
    let mut reported = std::collections::HashSet::new();
    for (node, input) in cfg.nodes.iter().zip(facts) {
        let key = diagnostic_site(&node.action);
        if key.is_some_and(|key| reported.contains(&key)) {
            continue;
        }
        let is_error = match (&node.action, &input) {
            (Action::Read(id, _), Some(facts)) => !facts.assigned[*id],
            (Action::Write(id, _), facts) => {
                let var = &cfg.variables[*id];
                var.is_final
                    && (var.is_parameter
                        || facts.as_ref().is_some_and(|facts| !facts.unassigned[*id]))
            }
            (Action::Capture(id, _, write), Some(facts)) => {
                (!*write && !facts.assigned[*id])
                    || !effectively_final[*id]
                    || require_final && !cfg.variables[*id].is_final
            }
            (Action::Statement(syntax), None) => {
                !reachable_statements.contains(&syntax.text_range())
            }
            _ => false,
        };
        if !is_error {
            continue;
        }
        if let Some(key) = key {
            reported.insert(key);
        }
        match (&node.action, input) {
            (Action::Read(id, syntax), Some(facts)) if !facts.assigned[*id] => checker.report(
                "type/unassigned-variable",
                format!(
                    "variable {} might not have been initialized",
                    cfg.variables[*id].name
                ),
                syntax,
                Severity::Error,
            ),
            (Action::Write(id, syntax), facts)
                if cfg.variables[*id].is_final
                    && (cfg.variables[*id].is_parameter
                        || facts.as_ref().is_some_and(|facts| !facts.unassigned[*id])) =>
            {
                checker.report(
                    "type/reassigned-final",
                    format!(
                        "final variable {} might already have been assigned",
                        cfg.variables[*id].name
                    ),
                    syntax,
                    Severity::Error,
                );
            }
            (Action::Capture(id, syntax, write), Some(facts)) => {
                let name = &cfg.variables[*id].name;
                let (code, message) = if !*write && !facts.assigned[*id] {
                    (
                        "type/unassigned-variable",
                        format!("variable {name} might not have been initialized"),
                    )
                } else if require_final && !cfg.variables[*id].is_final {
                    (
                        "type/capture-requires-final",
                        format!(
                            "variable {name} must be declared final when captured before Java 8"
                        ),
                    )
                } else {
                    (
                        "type/not-effectively-final",
                        format!("variable {name} is not effectively final"),
                    )
                };
                checker.report(code, message, syntax, Severity::Error);
            }
            (Action::Statement(syntax), None) => checker.report(
                "type/unreachable-statement",
                "unreachable statement",
                syntax,
                Severity::Error,
            ),
            _ => {}
        }
    }
}
