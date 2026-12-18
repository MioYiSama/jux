//! Unified [`SyntaxKind`] enumeration for Java 8–25 tokens and CST nodes.

use jux_lexer::TokenKind;

/// The kind of any token or composite node in `jux_syntax`'s Red-Green CST.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
#[non_exhaustive]
pub enum SyntaxKind {
    // =========================================================================
    // Trivia Tokens
    // =========================================================================
    /// Horizontal whitespace (`' '`, `'\t'`, `'\x0C'`).
    Whitespace = 0,
    /// Line terminator (`\r\n`, `\n`, or `\r`).
    Newline,
    /// Traditional single-line comment (`// ...`).
    LineComment,
    /// JEP 467 Markdown documentation comment (`/// ...`).
    MarkdownDocComment,
    /// Traditional delimited block comment (`/* ... */`).
    BlockComment,
    /// Classic Javadoc block comment (`/** ... */`).
    DocComment,

    // =========================================================================
    // Identifiers & Literals
    // =========================================================================
    /// Identifier.
    Ident,
    /// Integer literal.
    IntLiteral,
    /// Floating-point literal.
    FloatLiteral,
    /// Character literal.
    CharLiteral,
    /// Single-line string literal.
    StringLiteral,
    /// Multi-line text block literal (`"""..."""`).
    TextBlockLiteral,

    // =========================================================================
    // Reserved Keywords
    // =========================================================================
    /// `abstract`
    AbstractKw,
    /// `assert`
    AssertKw,
    /// `boolean`
    BooleanKw,
    /// `break`
    BreakKw,
    /// `byte`
    ByteKw,
    /// `case`
    CaseKw,
    /// `catch`
    CatchKw,
    /// `char`
    CharKw,
    /// `class`
    ClassKw,
    /// `const`
    ConstKw,
    /// `continue`
    ContinueKw,
    /// `default`
    DefaultKw,
    /// `do`
    DoKw,
    /// `double`
    DoubleKw,
    /// `else`
    ElseKw,
    /// `enum`
    EnumKw,
    /// `extends`
    ExtendsKw,
    /// `false`
    FalseKw,
    /// `final`
    FinalKw,
    /// `finally`
    FinallyKw,
    /// `float`
    FloatKw,
    /// `for`
    ForKw,
    /// `goto`
    GotoKw,
    /// `if`
    IfKw,
    /// `implements`
    ImplementsKw,
    /// `import`
    ImportKw,
    /// `instanceof`
    InstanceofKw,
    /// `int`
    IntKw,
    /// `interface`
    InterfaceKw,
    /// `long`
    LongKw,
    /// `native`
    NativeKw,
    /// `new`
    NewKw,
    /// `null`
    NullKw,
    /// `package`
    PackageKw,
    /// `private`
    PrivateKw,
    /// `protected`
    ProtectedKw,
    /// `public`
    PublicKw,
    /// `return`
    ReturnKw,
    /// `short`
    ShortKw,
    /// `static`
    StaticKw,
    /// `strictfp`
    StrictfpKw,
    /// `super`
    SuperKw,
    /// `switch`
    SwitchKw,
    /// `synchronized`
    SynchronizedKw,
    /// `this`
    ThisKw,
    /// `throw`
    ThrowKw,
    /// `throws`
    ThrowsKw,
    /// `transient`
    TransientKw,
    /// `true`
    TrueKw,
    /// `try`
    TryKw,
    /// `void`
    VoidKw,
    /// `volatile`
    VolatileKw,
    /// `while`
    WhileKw,
    /// `_`
    UnderscoreKw,

    // =========================================================================
    // Contextual Keywords (upgraded from `Ident` by the parser)
    // =========================================================================
    /// `var`
    VarKw,
    /// `yield`
    YieldKw,
    /// `record`
    RecordKw,
    /// `sealed`
    SealedKw,
    /// `non-sealed` (composed of `non`, `-`, `sealed` with no trivia)
    NonSealedKw,
    /// `permits`
    PermitsKw,
    /// `when`
    WhenKw,
    /// `module`
    ModuleKw,
    /// `open`
    OpenKw,
    /// `requires`
    RequiresKw,
    /// `exports`
    ExportsKw,
    /// `opens`
    OpensKw,
    /// `uses`
    UsesKw,
    /// `provides`
    ProvidesKw,
    /// `to`
    ToKw,
    /// `with`
    WithKw,
    /// `transitive`
    TransitiveKw,
    /// `value`
    ValueKw,

    // =========================================================================
    // Punctuation & Operators
    // =========================================================================
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    /// `;`
    Semi,
    /// `,`
    Comma,
    /// `.`
    Dot,
    /// `...`
    DotDotDot,
    /// `@`
    At,
    /// `::`
    ColonColon,
    /// `=`
    Eq,
    /// `>`
    Gt,
    /// `<`
    Lt,
    /// `!`
    Bang,
    /// `~`
    Tilde,
    /// `?`
    Question,
    /// `:`
    Colon,
    /// `->`
    Arrow,
    /// `==`
    EqEq,
    /// `>=`
    GtEq,
    /// `<=`
    LtEq,
    /// `!=`
    BangEq,
    /// `&&`
    AmpAmp,
    /// `||`
    PipePipe,
    /// `++`
    PlusPlus,
    /// `--`
    MinusMinus,
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `*`
    Star,
    /// `/`
    Slash,
    /// `&`
    Amp,
    /// `|`
    Pipe,
    /// `^`
    Caret,
    /// `%`
    Percent,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// `>>>`
    Ushr,
    /// `+=`
    PlusEq,
    /// `-=`
    MinusEq,
    /// `*=`
    StarEq,
    /// `/=`
    SlashEq,
    /// `&=`
    AmpEq,
    /// `|=`
    PipeEq,
    /// `^=`
    CaretEq,
    /// `%=`
    PercentEq,
    /// `<<=`
    ShlEq,
    /// `>>=`
    ShrEq,
    /// `>>>=`
    UshrEq,

    // =========================================================================
    // Special & Error Tokens
    // =========================================================================
    /// Unrecognized lexical token.
    ErrorToken,
    /// Unparsed interior text of a Chameleon [`SyntaxKind::LazyBlock`].
    LazyBlockContent,
    /// End-of-file token (empty text, carries trailing file trivia as leading trivia).
    Eof,

    // =========================================================================
    // Composite CST Nodes: Compilation Units & Top-Level Declarations
    // =========================================================================
    /// Ordinary Java compilation unit (`package`, `import`, type declarations).
    CompilationUnit,
    /// JEP 512 compact source file (implicit unnamed class with top-level members).
    CompactCompilationUnit,
    /// Modular compilation unit (`module-info.java`).
    ModuleCompilationUnit,
    /// `package a.b.c;`
    PackageDecl,
    /// `import [static | module] a.b.*;`
    ImportDecl,
    /// `[open] module a.b { ... }`
    ModuleDecl,
    /// `{ directive* }` inside a module declaration.
    ModuleBody,
    /// `requires [transitive] [static] m;`
    RequiresDirective,
    /// `exports p [to m1, m2];`
    ExportsDirective,
    /// `opens p [to m1, m2];`
    OpensDirective,
    /// `uses svc;`
    UsesDirective,
    /// `provides svc with impl1, impl2;`
    ProvidesDirective,
    /// Qualified dot-separated name (`a.b.c`).
    QualifiedName,

    // =========================================================================
    // Composite CST Nodes: Type & Member Declarations
    // =========================================================================
    /// `class Foo ... { ... }`
    ClassDecl,
    /// `interface Foo ... { ... }`
    InterfaceDecl,
    /// `@interface Foo { ... }`
    AnnotationDecl,
    /// `enum Foo ... { ... }`
    EnumDecl,
    /// `record Foo(...) ... { ... }`
    RecordDecl,
    /// `extends ...`
    ExtendsClause,
    /// `implements ...`
    ImplementsClause,
    /// `permits ...`
    PermitsClause,
    /// `{ member* }`
    ClassBody,
    /// `{ constant*, ;? member* }`
    EnumBody,
    /// Single enum constant entry.
    EnumConstant,
    /// `{ annotation_elem* }`
    AnnotationBody,
    /// Element declaration inside `@interface`.
    AnnotationElemDecl,
    /// `default expr` inside an annotation element declaration.
    DefaultValue,
    /// `(RecordComponent, ...)` header on a `record`.
    RecordHeader,
    /// Single component inside a record header.
    RecordComponent,
    /// Field declaration (`int a = 1, b = 2;`).
    FieldDecl,
    /// Single variable declarator (`x[] = expr`).
    VarDeclarator,
    /// Method declaration.
    MethodDecl,
    /// Constructor declaration.
    ConstructorDecl,
    /// Compact record constructor (`public Point { ... }`).
    CompactConstructorDecl,
    /// Static or instance initializer block (`[static] { ... }`).
    InitializerBlock,
    /// `throws Ex1, Ex2`
    ThrowsClause,
    /// Stray `;` at top-level or member level.
    EmptyDecl,

    // =========================================================================
    // Composite CST Nodes: Modifiers, Annotations, Generics & Parameters
    // =========================================================================
    /// Sequence of modifier keywords and annotations.
    Modifiers,
    /// `@Ann` or `@Ann(...)`
    Annotation,
    /// `(...)` argument list on an annotation.
    AnnotationArgList,
    /// `key = value` inside an annotation argument list.
    AnnotationElemPair,
    /// `{ val1, val2 }` element value array initializer.
    AnnotationArrayInit,
    /// `<T extends A & B, U>`
    TypeParamList,
    /// `T extends A & B`
    TypeParam,
    /// `extends A & B`
    TypeBound,
    /// `<A, ? extends B>` or `<>`
    TypeArgList,
    /// `? [extends T | super T]`
    WildcardType,
    /// `(Param, ...)`
    ParamList,
    /// Formal parameter (including varargs).
    Param,
    /// Explicit receiver parameter (`Foo.this` / `Outer.Inner.this`).
    ReceiverParam,
    /// `(expr, ...)` invocation argument list.
    ArgList,

    // =========================================================================
    // Composite CST Nodes: Types
    // =========================================================================
    /// Primitive type or `void`.
    PrimitiveType,
    /// Class or interface reference type (`Outer<A>.Inner<B>`).
    ClassType,
    /// Single segment of a reference type (`@Ann Foo<Bar>`).
    ClassTypeSegment,
    /// Array type (`T[][]`).
    ArrayType,
    /// Single array dimension (`@Ann []` or `[expr]`).
    ArrayDim,
    /// Intersection type (`A & B & C`).
    IntersectionType,
    /// Multi-catch union type (`Ex1 | Ex2`).
    UnionType,
    /// Local variable type inference `var`.
    VarType,

    // =========================================================================
    // Composite CST Nodes: Statements
    // =========================================================================
    /// Parsed block `{ stmt* }`.
    Block,
    /// Unparsed Chameleon lazy block `{ <raw> }` (inflated on demand).
    LazyBlock,
    /// Local variable declaration statement (`final var x = 1;`).
    LocalVarDeclStmt,
    /// Local type declaration statement (`class Local {}`).
    LocalTypeDeclStmt,
    /// `if (cond) then [else alt]`
    IfStmt,
    /// Classic `for (init; cond; update) body`.
    ForStmt,
    /// Initializer portion of a classic `for` loop.
    ForInit,
    /// Update portion of a classic `for` loop.
    ForUpdate,
    /// Enhanced `for (Type x : iterable) body`.
    EnhancedForStmt,
    /// `while (cond) body`
    WhileStmt,
    /// `do body while (cond);`
    DoWhileStmt,
    /// `switch (expr) { ... }` statement.
    SwitchStmt,
    /// `{ switch_group* | switch_rule* }`
    SwitchBlock,
    /// Classic `case ...: stmt*` group.
    SwitchGroup,
    /// Arrow `case ... -> expr_or_block_or_throw` rule.
    SwitchRule,
    /// `case ...` or `default` label.
    SwitchLabel,
    /// Single element inside a `case` label (expression, pattern, `null`, `default`).
    CaseLabelElem,
    /// `try [(resources)] { ... } catch* [finally]`
    TryStmt,
    /// `(resource; ...)` in try-with-resources.
    ResourceSpec,
    /// Single resource declaration or expression reference.
    Resource,
    /// `catch (Ex e) { ... }`
    CatchClause,
    /// Catch parameter declaration.
    CatchParam,
    /// `finally { ... }`
    FinallyClause,
    /// `synchronized (expr) { ... }`
    SynchronizedStmt,
    /// `return [expr];`
    ReturnStmt,
    /// `throw expr;`
    ThrowStmt,
    /// `break [label];`
    BreakStmt,
    /// `continue [label];`
    ContinueStmt,
    /// `yield expr;`
    YieldStmt,
    /// `assert cond [: msg];`
    AssertStmt,
    /// `label: stmt`
    LabeledStmt,
    /// `expr;`
    ExprStmt,
    /// `;`
    EmptyStmt,
    /// `[expr.] [<T>] (this | super)(args);`
    ExplicitCtorInvocation,

    // =========================================================================
    // Composite CST Nodes: Patterns
    // =========================================================================
    /// Type pattern (`final String s` or `var x` or `int i`).
    TypePattern,
    /// Record deconstruction pattern (`Point(int x, int y)`).
    RecordPattern,
    /// `(pattern, ...)` list inside a record pattern.
    RecordPatternList,
    /// Unnamed pattern (`_`).
    UnnamedPattern,
    /// Switch `when expr` guard clause.
    Guard,

    // =========================================================================
    // Composite CST Nodes: Expressions
    // =========================================================================
    /// Assignment expression (`a = b`, `a += b`).
    AssignExpr,
    /// Conditional ternary expression (`a ? b : c`).
    TernaryExpr,
    /// Binary infix expression (`a + b`, `a && b`, etc.).
    BinaryExpr,
    /// `expr instanceof (Type | Pattern)`
    InstanceofExpr,
    /// Prefix unary expression (`!x`, `-x`, `++x`, `~x`).
    PrefixExpr,
    /// Postfix unary expression (`x++`, `x--`).
    PostfixExpr,
    /// Type cast expression (`(Type) expr`, `(A & B) expr`).
    CastExpr,
    /// Parenthesized expression (`(expr)`).
    ParenExpr,
    /// Literal expression (`1`, `"hi"`, `true`, `null`, text block).
    LiteralExpr,
    /// Simple identifier reference expression (`foo`).
    NameExpr,
    /// `[Type.]this` expression.
    ThisExpr,
    /// `[Type.]super` expression.
    SuperExpr,
    /// Member field access (`expr.field`).
    FieldAccessExpr,
    /// Method invocation (`foo(a)` or `expr.<T>bar(a)`).
    CallExpr,
    /// Array indexing (`arr[i]`).
    ArrayAccessExpr,
    /// Object / anonymous class instantiation (`[expr.]new [<T>] Foo<U>(args) [{ body }]`).
    NewExpr,
    /// Array creation (`new int[10][]` or `new int[]{1, 2}`).
    NewArrayExpr,
    /// Array initializer (`{ a, b, }`).
    ArrayInit,
    /// Class literal (`String.class`, `int[].class`, `void.class`).
    ClassLiteralExpr,
    /// Method or constructor reference (`Type::method`, `Type::new`, `expr::method`).
    MethodRefExpr,
    /// Preview string template expression (`processor."text"`).
    TemplateExpr,
    /// Lambda expression (`x -> x + 1`, `(a, b) -> { ... }`).
    LambdaExpr,
    /// `(params)` on a lambda expression.
    LambdaParamList,
    /// Single lambda parameter.
    LambdaParam,
    /// Switch expression (`switch (x) { ... }`).
    SwitchExpr,

    // =========================================================================
    // Error Recovery Node
    // =========================================================================
    /// Syntax error recovery node wrapping unexpected or malformed tokens.
    Error,
}

impl SyntaxKind {
    /// Converts a lexer [`TokenKind`] into its corresponding [`SyntaxKind`].
    #[inline]
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive 1-to-1 enum mapping from TokenKind to SyntaxKind"
    )]
    pub const fn from_token_kind(kind: TokenKind) -> Self {
        match kind {
            TokenKind::Whitespace => Self::Whitespace,
            TokenKind::Newline => Self::Newline,
            TokenKind::LineComment => Self::LineComment,
            TokenKind::MarkdownDocComment => Self::MarkdownDocComment,
            TokenKind::BlockComment => Self::BlockComment,
            TokenKind::DocComment => Self::DocComment,
            TokenKind::Ident => Self::Ident,
            TokenKind::IntLiteral => Self::IntLiteral,
            TokenKind::FloatLiteral => Self::FloatLiteral,
            TokenKind::CharLiteral => Self::CharLiteral,
            TokenKind::StringLiteral => Self::StringLiteral,
            TokenKind::TextBlockLiteral => Self::TextBlockLiteral,
            TokenKind::AbstractKw => Self::AbstractKw,
            TokenKind::AssertKw => Self::AssertKw,
            TokenKind::BooleanKw => Self::BooleanKw,
            TokenKind::BreakKw => Self::BreakKw,
            TokenKind::ByteKw => Self::ByteKw,
            TokenKind::CaseKw => Self::CaseKw,
            TokenKind::CatchKw => Self::CatchKw,
            TokenKind::CharKw => Self::CharKw,
            TokenKind::ClassKw => Self::ClassKw,
            TokenKind::ConstKw => Self::ConstKw,
            TokenKind::ContinueKw => Self::ContinueKw,
            TokenKind::DefaultKw => Self::DefaultKw,
            TokenKind::DoKw => Self::DoKw,
            TokenKind::DoubleKw => Self::DoubleKw,
            TokenKind::ElseKw => Self::ElseKw,
            TokenKind::EnumKw => Self::EnumKw,
            TokenKind::ExtendsKw => Self::ExtendsKw,
            TokenKind::FalseKw => Self::FalseKw,
            TokenKind::FinalKw => Self::FinalKw,
            TokenKind::FinallyKw => Self::FinallyKw,
            TokenKind::FloatKw => Self::FloatKw,
            TokenKind::ForKw => Self::ForKw,
            TokenKind::GotoKw => Self::GotoKw,
            TokenKind::IfKw => Self::IfKw,
            TokenKind::ImplementsKw => Self::ImplementsKw,
            TokenKind::ImportKw => Self::ImportKw,
            TokenKind::InstanceofKw => Self::InstanceofKw,
            TokenKind::IntKw => Self::IntKw,
            TokenKind::InterfaceKw => Self::InterfaceKw,
            TokenKind::LongKw => Self::LongKw,
            TokenKind::NativeKw => Self::NativeKw,
            TokenKind::NewKw => Self::NewKw,
            TokenKind::NullKw => Self::NullKw,
            TokenKind::PackageKw => Self::PackageKw,
            TokenKind::PrivateKw => Self::PrivateKw,
            TokenKind::ProtectedKw => Self::ProtectedKw,
            TokenKind::PublicKw => Self::PublicKw,
            TokenKind::ReturnKw => Self::ReturnKw,
            TokenKind::ShortKw => Self::ShortKw,
            TokenKind::StaticKw => Self::StaticKw,
            TokenKind::StrictfpKw => Self::StrictfpKw,
            TokenKind::SuperKw => Self::SuperKw,
            TokenKind::SwitchKw => Self::SwitchKw,
            TokenKind::SynchronizedKw => Self::SynchronizedKw,
            TokenKind::ThisKw => Self::ThisKw,
            TokenKind::ThrowKw => Self::ThrowKw,
            TokenKind::ThrowsKw => Self::ThrowsKw,
            TokenKind::TransientKw => Self::TransientKw,
            TokenKind::TrueKw => Self::TrueKw,
            TokenKind::TryKw => Self::TryKw,
            TokenKind::VoidKw => Self::VoidKw,
            TokenKind::VolatileKw => Self::VolatileKw,
            TokenKind::WhileKw => Self::WhileKw,
            TokenKind::UnderscoreKw => Self::UnderscoreKw,
            TokenKind::LParen => Self::LParen,
            TokenKind::RParen => Self::RParen,
            TokenKind::LBrace => Self::LBrace,
            TokenKind::RBrace => Self::RBrace,
            TokenKind::LBracket => Self::LBracket,
            TokenKind::RBracket => Self::RBracket,
            TokenKind::Semi => Self::Semi,
            TokenKind::Comma => Self::Comma,
            TokenKind::Dot => Self::Dot,
            TokenKind::DotDotDot => Self::DotDotDot,
            TokenKind::At => Self::At,
            TokenKind::ColonColon => Self::ColonColon,
            TokenKind::Eq => Self::Eq,
            TokenKind::Gt => Self::Gt,
            TokenKind::Lt => Self::Lt,
            TokenKind::Bang => Self::Bang,
            TokenKind::Tilde => Self::Tilde,
            TokenKind::Question => Self::Question,
            TokenKind::Colon => Self::Colon,
            TokenKind::Arrow => Self::Arrow,
            TokenKind::EqEq => Self::EqEq,
            TokenKind::GtEq => Self::GtEq,
            TokenKind::LtEq => Self::LtEq,
            TokenKind::BangEq => Self::BangEq,
            TokenKind::AmpAmp => Self::AmpAmp,
            TokenKind::PipePipe => Self::PipePipe,
            TokenKind::PlusPlus => Self::PlusPlus,
            TokenKind::MinusMinus => Self::MinusMinus,
            TokenKind::Plus => Self::Plus,
            TokenKind::Minus => Self::Minus,
            TokenKind::Star => Self::Star,
            TokenKind::Slash => Self::Slash,
            TokenKind::Amp => Self::Amp,
            TokenKind::Pipe => Self::Pipe,
            TokenKind::Caret => Self::Caret,
            TokenKind::Percent => Self::Percent,
            TokenKind::Shl => Self::Shl,
            TokenKind::Shr => Self::Shr,
            TokenKind::Ushr => Self::Ushr,
            TokenKind::PlusEq => Self::PlusEq,
            TokenKind::MinusEq => Self::MinusEq,
            TokenKind::StarEq => Self::StarEq,
            TokenKind::SlashEq => Self::SlashEq,
            TokenKind::AmpEq => Self::AmpEq,
            TokenKind::PipeEq => Self::PipeEq,
            TokenKind::CaretEq => Self::CaretEq,
            TokenKind::PercentEq => Self::PercentEq,
            TokenKind::ShlEq => Self::ShlEq,
            TokenKind::ShrEq => Self::ShrEq,
            TokenKind::UshrEq => Self::UshrEq,
            _ => Self::ErrorToken,
        }
    }

    /// Returns `true` if this kind represents lexical trivia.
    #[inline]
    pub const fn is_trivia(self) -> bool {
        matches!(
            self,
            Self::Whitespace
                | Self::Newline
                | Self::LineComment
                | Self::MarkdownDocComment
                | Self::BlockComment
                | Self::DocComment
        )
    }

    /// Returns `true` if this kind is a comment trivia piece.
    #[inline]
    pub const fn is_comment(self) -> bool {
        matches!(
            self,
            Self::LineComment | Self::MarkdownDocComment | Self::BlockComment | Self::DocComment
        )
    }

    /// Returns `true` if this kind is a composite node rather than a token.
    #[inline]
    pub const fn is_node(self) -> bool {
        (self as u16) >= (Self::CompilationUnit as u16)
    }

    /// Returns `true` if this kind is a token rather than a composite node.
    #[inline]
    pub const fn is_token(self) -> bool {
        !self.is_node()
    }

    /// Returns `true` if this kind is a primitive type keyword (excluding `void`).
    #[inline]
    pub const fn is_primitive_type(self) -> bool {
        matches!(
            self,
            Self::BooleanKw
                | Self::ByteKw
                | Self::ShortKw
                | Self::IntKw
                | Self::LongKw
                | Self::CharKw
                | Self::FloatKw
                | Self::DoubleKw
        )
    }
}

impl From<TokenKind> for SyntaxKind {
    #[inline]
    fn from(kind: TokenKind) -> Self {
        Self::from_token_kind(kind)
    }
}
