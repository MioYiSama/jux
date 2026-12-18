//! Checks class-file limits that can be established from source constants.

use super::Check;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use rustc_hash::{FxHashMap, FxHashSet};

// JVMS 4.4.7: the length of a CONSTANT_Utf8 payload is a u2.
const UTF8_LIMIT: usize = 65_535;

fn modified_utf8_len(text: &str) -> usize {
    text.chars()
        .map(|ch| match ch {
            '\u{1}'..='\u{7f}' => 1,
            '\0' | '\u{80}'..='\u{7ff}' => 2,
            '\u{800}'..='\u{ffff}' => 3,
            _ => 6,
        })
        .sum()
}

fn string_literal_len(text: &str) -> Option<usize> {
    let text = text.strip_prefix('"')?.strip_suffix('"')?;
    let mut chars = text.chars().peekable();
    let mut length = 0usize;
    while let Some(ch) = chars.next() {
        let ch = if ch == '\\' {
            match chars.next()? {
                'b' => '\u{8}',
                't' => '\t',
                'n' => '\n',
                'f' => '\u{c}',
                'r' => '\r',
                '"' => '"',
                '\'' => '\'',
                '\\' => '\\',
                's' => ' ',
                digit @ '0'..='7' => {
                    let mut value = digit.to_digit(8)?;
                    let max_extra = if value <= 3 { 2 } else { 1 };
                    for _ in 0..max_extra {
                        let Some(next) = chars.peek().and_then(|c| c.to_digit(8)) else {
                            break;
                        };
                        chars.next();
                        value = value * 8 + next;
                    }
                    char::from_u32(value)?
                }
                _ => return None,
            }
        } else {
            ch
        };
        length = length.saturating_add(modified_utf8_len(ch.encode_utf8(&mut [0; 4])));
    }
    Some(length)
}

fn constant_length(expr: &SyntaxNode, constants: &FxHashMap<String, usize>) -> Option<usize> {
    let mut pending = vec![expr.clone()];
    let mut length = 0usize;
    while let Some(node) = pending.pop() {
        match node.kind() {
            K::LiteralExpr => {
                let t = node.first_token()?;
                length = length.saturating_add(string_literal_len(t.text())?);
            }
            K::NameExpr => {
                length = length.saturating_add(*constants.get(node.first_token()?.text())?);
            }
            K::ParenExpr => pending.push(node.children().next()?),
            K::BinaryExpr if node.child_tokens().any(|t| t.kind() == K::Plus) => {
                pending.extend(node.children());
            }
            _ => return None,
        }
    }
    Some(length)
}

fn is_string_field(field: &SyntaxNode) -> bool {
    field.children().any(|node| {
        node.kind() == K::ClassType
            && matches!(node.to_full_string().trim(), "String" | "java.lang.String")
    })
}

fn is_final_field(field: &SyntaxNode, owner: &SyntaxNode) -> bool {
    matches!(owner.kind(), K::InterfaceDecl | K::AnnotationDecl)
        || field.children().any(|node| {
            node.kind() == K::Modifiers && node.child_tokens().any(|t| t.kind() == K::FinalKw)
        })
}

// Only straight-line initializers are counted: javac removes unreachable code.
fn straight_line(node: &SyntaxNode, method: &SyntaxNode) -> bool {
    node.ancestors()
        .skip(1)
        .take_while(|n| n != method)
        .all(|n| {
            matches!(
                n.kind(),
                K::Block
                    | K::LocalVarDeclStmt
                    | K::VarDeclarator
                    | K::ExprStmt
                    | K::AssignExpr
                    | K::NewArrayExpr
            )
        })
}

fn emitted_argument_literal(token: &jux_syntax::SyntaxToken) -> bool {
    let mut node = token.parent();
    if node.kind() != K::LiteralExpr
        || node
            .parent()
            .is_none_or(|parent| parent.kind() != K::ArgList)
    {
        return false;
    }
    loop {
        let Some(parent) = node.parent() else {
            return false;
        };
        match parent.kind() {
            K::MethodDecl | K::ConstructorDecl => return true,
            K::ArgList | K::CallExpr | K::ExprStmt | K::Block => node = parent,
            _ => return false,
        }
    }
}

fn int_push_size(value: usize) -> usize {
    match value {
        0..=5 => 1,
        128..=32767 => 3,
        _ => 2,
    }
}

fn local_int_array_size(init: &SyntaxNode) -> usize {
    let Some(var) = init.parent().filter(|n| n.kind() == K::VarDeclarator) else {
        return 0;
    };
    let Some(decl) = var.parent().filter(|n| n.kind() == K::LocalVarDeclStmt) else {
        return 0;
    };
    let Some(ty) = decl.children().find(|n| n.kind() == K::ArrayType) else {
        return 0;
    };
    if ty.descendants().filter(|n| n.kind() == K::ArrayDim).count() != 1
        || !ty
            .descendants()
            .any(|n| n.kind() == K::PrimitiveType && n.child_tokens().any(|t| t.kind() == K::IntKw))
    {
        return 0;
    }
    init.children()
        .enumerate()
        .map(|(index, expr)| {
            let Some(token) = expr
                .first_token()
                .filter(|t| expr.kind() == K::LiteralExpr && t.kind() == K::IntLiteral)
            else {
                return 0;
            };
            if token.text().starts_with('0') {
                return 0;
            }
            let Ok(value) = token.text().parse::<usize>() else {
                return 0;
            };
            if value == 0 || value > 2_147_483_647 {
                return 0;
            }
            // dup, index, value, iastore. Each nonzero initializer requires a store.
            2 + int_push_size(index) + int_push_size(value)
        })
        .sum()
}

#[derive(Default)]
struct PoolConstants {
    doubles: FxHashSet<u64>,
    longs: FxHashSet<u64>,
    ints: FxHashSet<u32>,
    assigned_fields: FxHashSet<String>,
}

fn array_constants(init: &SyntaxNode, constants: &mut PoolConstants) {
    let Some(array) = init.parent().filter(|n| n.kind() == K::NewArrayExpr) else {
        return;
    };
    if array.children().filter(|n| n.kind() == K::ArrayDim).count() != 1 {
        return;
    }
    let Some(kind) = array
        .children()
        .find(|n| n.kind() == K::PrimitiveType)
        .and_then(|n| n.child_tokens().next().map(|t| t.kind()))
    else {
        return;
    };
    for expr in init.children().filter(|n| n.kind() == K::LiteralExpr) {
        let Some(token) = expr.first_token() else {
            continue;
        };
        let text = token.text();
        match kind {
            K::DoubleKw if token.kind() == K::FloatLiteral => {
                if let Ok(value) = text.trim_end_matches(['d', 'D']).parse::<f64>()
                    && value.is_finite()
                    && value.to_bits() != 0
                    && value.to_bits() != 1.0f64.to_bits()
                {
                    constants.doubles.insert(value.to_bits());
                }
            }
            K::LongKw if token.kind() == K::IntLiteral && !text.starts_with('0') => {
                if let Ok(value) = text.trim_end_matches(['l', 'L']).parse::<u64>()
                    && (2..=9_223_372_036_854_775_807).contains(&value)
                {
                    constants.longs.insert(value);
                }
            }
            K::IntKw if token.kind() == K::IntLiteral && !text.starts_with('0') => {
                if let Ok(value) = text.parse::<u32>()
                    && (32_768..=2_147_483_647).contains(&value)
                {
                    constants.ints.insert(value);
                }
            }
            _ => {}
        }
    }
}

fn descriptor_type(ty: &str) -> Option<String> {
    let ty = ty.trim();
    if let Some(element) = ty.strip_suffix("[]") {
        return Some(format!("[{}", descriptor_type(element)?));
    }
    let primitive = match ty {
        "void" => "V",
        "boolean" => "Z",
        "byte" => "B",
        "char" => "C",
        "short" => "S",
        "int" => "I",
        "long" => "J",
        "float" => "F",
        "double" => "D",
        _ => "",
    };
    if !primitive.is_empty() {
        return Some(primitive.to_owned());
    }
    let class = ty;
    if !class.contains('.') || class.contains(['<', '>', '?', ' ']) {
        return None;
    }
    Some(format!("L{};", class.replace('.', "/")))
}

fn method_descriptor(method: &jux_stub::MethodDeclShape) -> Option<String> {
    let mut descriptor = String::from("(");
    for param in &method.params {
        if param.varargs {
            descriptor.push('[');
        }
        descriptor.push_str(&descriptor_type(&param.ty)?);
    }
    descriptor.push(')');
    descriptor.push_str(&descriptor_type(if method.constructor {
        "void"
    } else {
        &method.return_type
    })?);
    Some(descriptor)
}

fn binary_member_descriptor(class: &jux_stub::TypeDeclShape, member: &str) -> Option<String> {
    if member.contains('(') {
        class
            .methods
            .iter()
            .find(|method| {
                let params = method
                    .params
                    .iter()
                    .map(|p| p.ty.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{}({params})", method.name) == member
            })
            .and_then(method_descriptor)
    } else {
        class
            .fields
            .iter()
            .find(|field| field.name == member)
            .and_then(|field| descriptor_type(&field.ty))
    }
}

impl Check<'_> {
    pub(super) fn integer_limit(&mut self, node: &SyntaxNode) {
        let Some(token) = node
            .first_token()
            .filter(|t| t.kind() == K::IntLiteral && t.text().len() >= 10)
        else {
            return;
        };
        let spelling = token.text();
        let long = spelling.ends_with(['L', 'l']);
        let digits = spelling.trim_end_matches(['L', 'l']);
        let (radix, digits) = if digits.starts_with("0x") || digits.starts_with("0X") {
            (16, &digits[2..])
        } else if digits.starts_with("0b") || digits.starts_with("0B") {
            (2, &digits[2..])
        } else if digits.starts_with('0') {
            (8, digits)
        } else {
            (10, digits)
        };
        let minus = node.parent().is_some_and(|p| {
            p.kind() == K::PrefixExpr && p.first_token().is_some_and(|t| t.kind() == K::Minus)
        });
        let limit = match (radix == 10, long) {
            (true, false) => i32::MAX as u64 + u64::from(minus),
            (true, true) => i64::MAX as u64 + u64::from(minus),
            (false, true) => u64::MAX,
            (false, false) => u64::from(u32::MAX),
        };
        let number = digits.chars().filter(|c| *c != '_').try_fold(0u64, |n, c| {
            n.checked_mul(u64::from(radix))?
                .checked_add(u64::from(c.to_digit(radix)?))
        });
        if number.is_none_or(|n| n > limit) {
            self.emit(
                "semantic/integer-too-large",
                "integer literal is too large for its type",
                token.text_range(),
            );
        }
    }

    pub(super) fn limits(&mut self, root: &SyntaxNode) {
        for owner in root.descendants().filter(|node| {
            matches!(
                node.kind(),
                K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl | K::AnnotationDecl
            )
        }) {
            self.limit_class(&owner);
        }
    }

    fn limit_class(&mut self, owner: &SyntaxNode) {
        if let Some(name) = owner.child_tokens().find(|t| t.kind() == K::Ident)
            && modified_utf8_len(name.text()) > UTF8_LIMIT
        {
            self.emit(
                "semantic/jvm-utf8-limit",
                "class name exceeds the JVM modified UTF-8 limit",
                name.text_range(),
            );
        }
        let Some(body) = owner
            .children()
            .find(|node| matches!(node.kind(), K::ClassBody | K::EnumBody | K::AnnotationBody))
        else {
            return;
        };
        let mut constants = FxHashMap::default();
        let mut pool = PoolConstants::default();
        let mut names = FxHashSet::default();
        let mut fields = FxHashSet::default();
        for field in body.children().filter(|n| n.kind() == K::FieldDecl) {
            if field.children().any(|n| {
                n.kind() == K::Modifiers && n.child_tokens().any(|t| t.kind() == K::StaticKw)
            }) {
                for var in field.children().filter(|n| n.kind() == K::VarDeclarator) {
                    if let Some(name) = var.child_tokens().find(|t| t.kind() == K::Ident) {
                        fields.insert(name.text().to_owned());
                    }
                }
            }
        }
        let mut has_constructor = false;
        let mut has_code = false;
        for member in body.children() {
            if member.kind() == K::ConstructorDecl {
                has_constructor = true;
            }
            if member.kind() == K::MethodDecl {
                has_code |= member
                    .children()
                    .any(|n| matches!(n.kind(), K::Block | K::LazyBlock));
                if let Some(name) = member.child_tokens().find(|t| t.kind() == K::Ident) {
                    names.insert(name.text().to_owned());
                }
                self.limit_method(&member, &fields, &mut pool);
                if let Some(name) = member.child_tokens().find(|t| t.kind() == K::Ident)
                    && modified_utf8_len(name.text()) > UTF8_LIMIT
                {
                    self.emit(
                        "semantic/jvm-utf8-limit",
                        "method name exceeds the JVM modified UTF-8 limit",
                        name.text_range(),
                    );
                }
            } else if member.kind() == K::FieldDecl {
                for var in member.children().filter(|n| n.kind() == K::VarDeclarator) {
                    if let Some(name) = var.child_tokens().find(|t| t.kind() == K::Ident) {
                        names.insert(name.text().to_owned());
                    }
                }
                self.limit_fields(&member, owner, &mut constants);
            }
        }
        let default_constructor = owner.kind() == K::ClassDecl
            && !has_constructor
            && !owner.children().any(|n| n.kind() == K::ExtendsClause)
            && owner
                .child_tokens()
                .find(|t| t.kind() == K::Ident)
                .is_some_and(|t| t.text() != "Object");
        if has_code || default_constructor {
            names.insert("Code".to_owned());
        }
        // Each assigned field adds a Fieldref and a NameAndType. A default
        // constructor also requires its name, descriptor, superclass name and
        // class, and the superclass constructor's NameAndType and Methodref.
        let constructor_slots = if default_constructor { 6 } else { 0 };
        let slots = (pool.doubles.len() + pool.longs.len()).saturating_mul(2)
            + pool.ints.len()
            + names.len()
            + 1
            + constructor_slots
            + pool.assigned_fields.len() * 2;
        // Resolve emitted references only near the u2 limit; ordinary classes
        // need no extra body attribution to establish this lower bound.
        let extra = if slots > 60_000 {
            self.linkage_constants(owner, &mut names)
        } else {
            0
        };
        if slots + extra >= usize::from(u16::MAX) {
            self.emit(
                "semantic/jvm-pool-limit",
                "class constant pool exceeds the JVM limit",
                owner
                    .first_token()
                    .map_or(owner.text_range(), |t| t.text_range()),
            );
        }
    }

    fn argument_constants(owner: &SyntaxNode, names: &mut FxHashSet<String>) -> FxHashSet<String> {
        let mut string_constants = FxHashSet::default();
        for t in owner
            .descendants_with_tokens()
            .filter_map(jux_syntax::SyntaxElement::into_token)
        {
            if t.kind() == K::StringLiteral
                && !t.text().contains('\\')
                && emitted_argument_literal(&t)
            {
                string_constants.insert(t.text().to_owned());
                names.insert(t.text().trim_matches('"').to_owned());
            }
        }
        string_constants
    }
    fn linkage_constants(&self, owner: &SyntaxNode, names: &mut FxHashSet<String>) -> usize {
        let db = self.db;
        let map = jux_db::file_source_map(db, self.file);
        let mut symbols = FxHashSet::default();
        let mut classes = FxHashSet::default();
        let mut signatures = FxHashSet::default();
        let before = names.len();
        let mut descriptors = FxHashSet::default();
        let string_constants = Self::argument_constants(owner, names);
        let shape = jux_db::file_decl_shape(db, self.file);
        if let Some(index) = map
            .type_spans
            .iter()
            .position(|s| s.declaration_range == owner.text_range())
        {
            let ty = &shape.types[index];
            if shape.package.is_none() && ty.parent.is_none() {
                names.insert(ty.name.clone());
            }
            let options = &self.file.view(db).config(db).compiler_options;
            let debug = options
                .iter()
                .rev()
                .find(|option| option.as_str() == "-g" || option.starts_with("-g:"));
            let enabled = |part: &str| {
                debug.is_none_or(|option| {
                    option == "-g"
                        || option
                            .strip_prefix("-g:")
                            .is_some_and(|parts| parts.split(',').any(|item| item == part))
                })
            };
            if enabled("source") {
                names.insert("SourceFile".to_owned());
                if let Some(file_name) = self
                    .file
                    .path(db)
                    .file_name()
                    .and_then(|name| name.to_str())
                {
                    names.insert(file_name.to_owned());
                }
            }
            if enabled("lines") && ty.methods.iter().any(|method| method.body.is_some()) {
                names.insert("LineNumberTable".to_owned());
            }
            for field in &ty.fields {
                if let Some(descriptor) = descriptor_type(&field.ty)
                    && !descriptor.contains('L')
                    && descriptor.len() > 1
                {
                    descriptors.insert(descriptor);
                }
            }
            for method in &ty.methods {
                if let Some(descriptor) = method_descriptor(method)
                    && !descriptor.contains('L')
                    && descriptor != "()V"
                {
                    descriptors.insert(descriptor);
                }
            }
        }
        for (i, anchor) in map.body_anchors.iter().enumerate() {
            if map.type_spans[anchor.owner as usize].declaration_range != owner.text_range() {
                continue;
            }
            let id = jux_hir::BodyId::new(db, self.file, super::ordinal(i));
            for (_, symbol) in &jux_types::infer_body(db, id).resolved_symbols {
                if let jux_hir::Symbol::Bytecode(bytecode) = symbol
                    && let Some(member) = bytecode.signature(db)
                {
                    classes.insert(bytecode.class_name(db));
                    symbols.insert(*symbol);
                    signatures.insert(member.clone());
                    names.insert(member.split('(').next().unwrap_or(member).to_owned());
                    if let Some(class) = jux_hir::bytecode_class_data(
                        db,
                        self.file.view(db),
                        bytecode.class_name(db),
                    ) && let Some(descriptor) = binary_member_descriptor(&class, member)
                        && descriptor.contains('L')
                        && !descriptors.iter().any(|other| {
                            other.contains('L')
                                && other.starts_with('(') == descriptor.starts_with('(')
                        })
                    {
                        descriptors.insert(descriptor);
                    }
                }
            }
        }
        descriptors.retain(|descriptor| !names.contains(descriptor));
        // Class and its UTF8 name; Fieldref / Methodref; NameAndType; member names.
        classes.len() * 2 + symbols.len() + signatures.len() + names.len() - before
            + string_constants.len()
            + descriptors.len()
    }

    fn limit_method(
        &mut self,
        method: &SyntaxNode,
        fields: &FxHashSet<String>,
        pool: &mut PoolConstants,
    ) {
        let shadows: FxHashSet<String> = method
            .descendants()
            .filter(|n| matches!(n.kind(), K::Param | K::VarDeclarator))
            .filter_map(|n| {
                n.child_tokens()
                    .find(|t| t.kind() == K::Ident)
                    .map(|t| t.text().to_owned())
            })
            .collect();
        let mut minimum = 0usize;
        for init in method.descendants().filter(|n| n.kind() == K::ArrayInit) {
            if !straight_line(&init, method) {
                continue;
            }
            minimum = minimum.saturating_add(local_int_array_size(&init));
            array_constants(&init, pool);
            if let Some(array) = init.parent().filter(|n| n.kind() == K::NewArrayExpr)
                && let Some(assign) = array.parent().filter(|n| n.kind() == K::AssignExpr)
                && let Some(lhs) = assign.children().next().filter(|n| n.kind() == K::NameExpr)
                && let Some(name) = lhs.first_token()
                && fields.contains(name.text())
                && !shadows.contains(name.text())
            {
                pool.assigned_fields.insert(name.text().to_owned());
            }
        }
        if minimum > usize::from(u16::MAX) {
            let range = method
                .child_tokens()
                .find(|t| t.kind() == K::Ident)
                .map_or(method.text_range(), |t| t.text_range());
            self.emit(
                "semantic/jvm-code-limit",
                "method code exceeds the JVM limit",
                range,
            );
        }
    }

    fn limit_fields(
        &mut self,
        field: &SyntaxNode,
        owner: &SyntaxNode,
        constants: &mut FxHashMap<String, usize>,
    ) {
        let string_field = is_string_field(field);
        let final_field = is_final_field(field, owner);
        for var in field
            .children()
            .filter(|node| node.kind() == K::VarDeclarator)
        {
            let Some(name) = var.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            if modified_utf8_len(name.text()) > UTF8_LIMIT {
                self.emit(
                    "semantic/jvm-utf8-limit",
                    "field name exceeds the JVM modified UTF-8 limit",
                    owner
                        .first_token()
                        .map_or(owner.text_range(), |t| t.text_range()),
                );
            }
            if !string_field || var.children().any(|node| node.kind() == K::ArrayDim) {
                continue;
            }
            let Some(expr) = var.children().next() else {
                continue;
            };
            let Some(length) = constant_length(&expr, constants) else {
                continue;
            };
            if length > UTF8_LIMIT {
                self.emit(
                    "semantic/jvm-string-limit",
                    "string constant exceeds the JVM modified UTF-8 limit",
                    expr.text_range(),
                );
            }
            if final_field {
                constants.insert(name.text().to_owned(), length);
            }
        }
    }
}
