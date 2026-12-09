//! Lexical token kinds for Java 8–25 LTS source code.

/// The lexical kind of a token emitted by `jux_lexer`.
///
/// Contextual keywords (such as `var`, `record`, `sealed`, `permits`, `yield`,
/// `when`, `module`, `open`, `requires`, `exports`, `opens`, `uses`, `provides`,
/// `to`, `with`, `transitive`, and `value`) are emitted as [`TokenKind::Ident`]
/// and promoted by `jux_syntax` according to grammatical context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
#[non_exhaustive]
pub enum TokenKind {
    // -------------------------------------------------------------------------
    // Trivia
    // -------------------------------------------------------------------------
    /// Horizontal whitespace (`' '`, `'\t'`, `'\x0C'`).
    Whitespace = 0,
    /// Line terminator (`\r\n`, `\n`, or `\r`).
    Newline,
    /// Traditional single-line comment (`// ...`, excluding the line terminator).
    LineComment,
    /// JEP 467 Markdown documentation comment line (`/// ...`, excluding the line terminator).
    MarkdownDocComment,
    /// Traditional delimited block comment (`/* ... */`, including `/**/`).
    BlockComment,
    /// Classic Javadoc block comment (`/** ... */`).
    DocComment,

    // -------------------------------------------------------------------------
    // Identifiers & Literals
    // -------------------------------------------------------------------------
    /// Identifier (including contextual keywords).
    Ident,
    /// Integer literal (decimal, hex, octal, binary; optional `l`/`L` suffix).
    IntLiteral,
    /// Floating-point literal (decimal or hex float; optional `f`/`F`/`d`/`D` suffix).
    FloatLiteral,
    /// Character literal (`'...'`).
    CharLiteral,
    /// Standard single-line string literal (`"..."`).
    StringLiteral,
    /// Java 15+ text block literal (`"""..."""`).
    TextBlockLiteral,

    // -------------------------------------------------------------------------
    // Reserved Keywords (JLS §3.9)
    // -------------------------------------------------------------------------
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
    /// `const` (reserved, unused)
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
    /// `false` (boolean literal)
    FalseKw,
    /// `final`
    FinalKw,
    /// `finally`
    FinallyKw,
    /// `float`
    FloatKw,
    /// `for`
    ForKw,
    /// `goto` (reserved, unused)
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
    /// `null` (null literal)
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
    /// `true` (boolean literal)
    TrueKw,
    /// `try`
    TryKw,
    /// `void`
    VoidKw,
    /// `volatile`
    VolatileKw,
    /// `while`
    WhileKw,
    /// `_` (reserved keyword since Java 9; unnamed variable/pattern in JEP 456)
    UnderscoreKw,

    // -------------------------------------------------------------------------
    // Separators & Punctuation
    // -------------------------------------------------------------------------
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

    // -------------------------------------------------------------------------
    // Operators
    // -------------------------------------------------------------------------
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

    // -------------------------------------------------------------------------
    // Error / Unknown
    // -------------------------------------------------------------------------
    /// Unrecognized character or invalid lexical unit.
    Error,
}

impl TokenKind {
    /// Looks up whether `ident` is a reserved Java keyword or boolean/null literal.
    ///
    /// Contextual keywords (`var`, `record`, `sealed`, `permits`, `yield`,
    /// `when`, `module`, etc.) return `None` here so they remain [`TokenKind::Ident`].
    #[inline]
    pub fn from_keyword(ident: &str) -> Option<Self> {
        // Length pre-filter avoids unnecessary comparisons on hot identifier paths.
        let kind = match ident {
            "_" => Self::UnderscoreKw,
            "do" => Self::DoKw,
            "if" => Self::IfKw,
            "for" => Self::ForKw,
            "int" => Self::IntKw,
            "new" => Self::NewKw,
            "try" => Self::TryKw,
            "byte" => Self::ByteKw,
            "case" => Self::CaseKw,
            "char" => Self::CharKw,
            "else" => Self::ElseKw,
            "enum" => Self::EnumKw,
            "goto" => Self::GotoKw,
            "long" => Self::LongKw,
            "null" => Self::NullKw,
            "this" => Self::ThisKw,
            "true" => Self::TrueKw,
            "void" => Self::VoidKw,
            "break" => Self::BreakKw,
            "catch" => Self::CatchKw,
            "class" => Self::ClassKw,
            "const" => Self::ConstKw,
            "false" => Self::FalseKw,
            "final" => Self::FinalKw,
            "float" => Self::FloatKw,
            "short" => Self::ShortKw,
            "super" => Self::SuperKw,
            "throw" => Self::ThrowKw,
            "while" => Self::WhileKw,
            "assert" => Self::AssertKw,
            "double" => Self::DoubleKw,
            "import" => Self::ImportKw,
            "native" => Self::NativeKw,
            "public" => Self::PublicKw,
            "return" => Self::ReturnKw,
            "static" => Self::StaticKw,
            "switch" => Self::SwitchKw,
            "throws" => Self::ThrowsKw,
            "boolean" => Self::BooleanKw,
            "default" => Self::DefaultKw,
            "extends" => Self::ExtendsKw,
            "finally" => Self::FinallyKw,
            "package" => Self::PackageKw,
            "private" => Self::PrivateKw,
            "abstract" => Self::AbstractKw,
            "continue" => Self::ContinueKw,
            "strictfp" => Self::StrictfpKw,
            "volatile" => Self::VolatileKw,
            "interface" => Self::InterfaceKw,
            "protected" => Self::ProtectedKw,
            "transient" => Self::TransientKw,
            "implements" => Self::ImplementsKw,
            "instanceof" => Self::InstanceofKw,
            "synchronized" => Self::SynchronizedKw,
            _ => return None,
        };
        Some(kind)
    }

    /// Returns `true` if this token is lexical trivia (whitespace, newline, or comment).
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

    /// Returns `true` if this token is horizontal whitespace.
    #[inline]
    pub const fn is_whitespace(self) -> bool {
        matches!(self, Self::Whitespace)
    }

    /// Returns `true` if this token is a line terminator.
    #[inline]
    pub const fn is_newline(self) -> bool {
        matches!(self, Self::Newline)
    }

    /// Returns `true` if this token is any kind of comment.
    #[inline]
    pub const fn is_comment(self) -> bool {
        matches!(
            self,
            Self::LineComment | Self::MarkdownDocComment | Self::BlockComment | Self::DocComment
        )
    }

    /// Returns `true` if this token is a literal (`int`, `float`, `char`, `string`,
    /// text block, `true`, `false`, or `null`).
    #[inline]
    pub const fn is_literal(self) -> bool {
        matches!(
            self,
            Self::IntLiteral
                | Self::FloatLiteral
                | Self::CharLiteral
                | Self::StringLiteral
                | Self::TextBlockLiteral
                | Self::TrueKw
                | Self::FalseKw
                | Self::NullKw
        )
    }

    /// Returns `true` if this token is a reserved keyword (excluding `true`/`false`/`null`).
    #[inline]
    pub const fn is_keyword(self) -> bool {
        matches!(
            self,
            Self::AbstractKw
                | Self::AssertKw
                | Self::BooleanKw
                | Self::BreakKw
                | Self::ByteKw
                | Self::CaseKw
                | Self::CatchKw
                | Self::CharKw
                | Self::ClassKw
                | Self::ConstKw
                | Self::ContinueKw
                | Self::DefaultKw
                | Self::DoKw
                | Self::DoubleKw
                | Self::ElseKw
                | Self::EnumKw
                | Self::ExtendsKw
                | Self::FinalKw
                | Self::FinallyKw
                | Self::FloatKw
                | Self::ForKw
                | Self::GotoKw
                | Self::IfKw
                | Self::ImplementsKw
                | Self::ImportKw
                | Self::InstanceofKw
                | Self::IntKw
                | Self::InterfaceKw
                | Self::LongKw
                | Self::NativeKw
                | Self::NewKw
                | Self::PackageKw
                | Self::PrivateKw
                | Self::ProtectedKw
                | Self::PublicKw
                | Self::ReturnKw
                | Self::ShortKw
                | Self::StaticKw
                | Self::StrictfpKw
                | Self::SuperKw
                | Self::SwitchKw
                | Self::SynchronizedKw
                | Self::ThisKw
                | Self::ThrowKw
                | Self::ThrowsKw
                | Self::TransientKw
                | Self::TryKw
                | Self::VoidKw
                | Self::VolatileKw
                | Self::WhileKw
                | Self::UnderscoreKw
        )
    }
}
