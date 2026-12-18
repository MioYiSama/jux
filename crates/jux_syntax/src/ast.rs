//! Zero-cost strongly typed AST views over [`SyntaxNode`].
//!
//! Every AST node wraps a [`SyntaxNode`] and casts via [`AstNode::cast`] in O(1)
//! without allocating or copying subtrees.

use crate::kind::SyntaxKind;
use crate::red::{SyntaxNode, SyntaxToken};

/// Trait implemented by all strongly typed AST node wrappers.
pub trait AstNode: Sized {
    /// Returns `true` if a [`SyntaxNode`] of `kind` can be wrapped by `Self`.
    fn can_cast(kind: SyntaxKind) -> bool;

    /// Attempts to wrap `syntax` as `Self`, returning `None` if the kind does not match.
    fn cast(syntax: SyntaxNode) -> Option<Self>;

    /// Borrows the underlying untyped [`SyntaxNode`].
    fn syntax(&self) -> &SyntaxNode;
}

/// Helper to iterate direct child AST nodes of type `N`.
pub fn children<N: AstNode>(parent: &SyntaxNode) -> impl Iterator<Item = N> {
    parent.children().filter_map(N::cast)
}

/// Helper to find the first direct child AST node of type `N`.
pub fn child<N: AstNode>(parent: &SyntaxNode) -> Option<N> {
    parent.children().find_map(N::cast)
}

/// Helper to find the first direct child token matching `kind`.
pub fn token(parent: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxToken> {
    parent.child_tokens().find(|t| t.kind() == kind)
}

macro_rules! ast_node {
    ($(#[$meta:meta])* $name:ident, $kind:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct $name {
            syntax: SyntaxNode,
        }

        impl AstNode for $name {
            #[inline]
            fn can_cast(kind: SyntaxKind) -> bool {
                kind == SyntaxKind::$kind
            }

            #[inline]
            fn cast(syntax: SyntaxNode) -> Option<Self> {
                if Self::can_cast(syntax.kind()) {
                    Some(Self { syntax })
                } else {
                    None
                }
            }

            #[inline]
            fn syntax(&self) -> &SyntaxNode {
                &self.syntax
            }
        }
    };
}

// =============================================================================
// Root SourceFile & Compilation Unit Nodes
// =============================================================================

/// Root AST node of a parsed Java source file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SourceFile {
    /// Ordinary Java compilation unit (`package`, `import`, type declarations).
    CompilationUnit(CompilationUnit),
    /// JEP 512 compact source file (implicit unnamed class with top-level members).
    CompactCompilationUnit(CompactCompilationUnit),
    /// Modular compilation unit (`module-info.java`).
    ModuleCompilationUnit(ModuleCompilationUnit),
}

impl AstNode for SourceFile {
    fn can_cast(kind: SyntaxKind) -> bool {
        matches!(
            kind,
            SyntaxKind::CompilationUnit
                | SyntaxKind::CompactCompilationUnit
                | SyntaxKind::ModuleCompilationUnit
        )
    }

    fn cast(syntax: SyntaxNode) -> Option<Self> {
        match syntax.kind() {
            SyntaxKind::CompilationUnit => Some(Self::CompilationUnit(CompilationUnit { syntax })),
            SyntaxKind::CompactCompilationUnit => {
                Some(Self::CompactCompilationUnit(CompactCompilationUnit {
                    syntax,
                }))
            }
            SyntaxKind::ModuleCompilationUnit => {
                Some(Self::ModuleCompilationUnit(ModuleCompilationUnit {
                    syntax,
                }))
            }
            _ => None,
        }
    }

    fn syntax(&self) -> &SyntaxNode {
        match self {
            Self::CompilationUnit(it) => it.syntax(),
            Self::CompactCompilationUnit(it) => it.syntax(),
            Self::ModuleCompilationUnit(it) => it.syntax(),
        }
    }
}

ast_node!(
    /// Ordinary Java compilation unit (`package`, `import`, type declarations).
    CompilationUnit,
    CompilationUnit
);

impl CompilationUnit {
    /// Returns the optional `package` declaration.
    pub fn package_decl(&self) -> Option<PackageDecl> {
        child(&self.syntax)
    }

    /// Iterates over all `import` declarations.
    pub fn imports(&self) -> impl Iterator<Item = ImportDecl> {
        children(&self.syntax)
    }

    /// Iterates over all top-level type declarations.
    pub fn type_decls(&self) -> impl Iterator<Item = TypeDecl> {
        children(&self.syntax)
    }
}

ast_node!(
    /// JEP 512 compact source file (implicit unnamed class with top-level members).
    CompactCompilationUnit,
    CompactCompilationUnit
);

impl CompactCompilationUnit {
    /// Iterates over all `import` declarations.
    pub fn imports(&self) -> impl Iterator<Item = ImportDecl> {
        children(&self.syntax)
    }

    /// Iterates over all top-level members (fields, methods, initializers, nested types).
    pub fn members(&self) -> impl Iterator<Item = MemberDecl> {
        children(&self.syntax)
    }
}

ast_node!(
    /// Modular compilation unit (`module-info.java`).
    ModuleCompilationUnit,
    ModuleCompilationUnit
);

impl ModuleCompilationUnit {
    /// Iterates over all `import` declarations.
    pub fn imports(&self) -> impl Iterator<Item = ImportDecl> {
        children(&self.syntax)
    }

    /// Returns the `module` declaration.
    pub fn module_decl(&self) -> Option<ModuleDecl> {
        child(&self.syntax)
    }
}

ast_node!(
    /// `package a.b.c;` declaration.
    PackageDecl,
    PackageDecl
);

impl PackageDecl {
    /// Returns the package [`QualifiedName`].
    pub fn name(&self) -> Option<QualifiedName> {
        child(&self.syntax)
    }
}

ast_node!(
    /// `import [static | module] a.b.*;` declaration.
    ImportDecl,
    ImportDecl
);

impl ImportDecl {
    /// Returns `true` if this is an `import static` declaration.
    pub fn is_static(&self) -> bool {
        token(&self.syntax, SyntaxKind::StaticKw).is_some()
    }

    /// Returns `true` if this is a JEP 511 `import module` declaration.
    pub fn is_module(&self) -> bool {
        token(&self.syntax, SyntaxKind::ModuleKw).is_some()
    }

    /// Returns `true` if this is a wildcard `.*` import.
    pub fn is_wildcard(&self) -> bool {
        token(&self.syntax, SyntaxKind::Star).is_some()
    }

    /// Returns the imported [`QualifiedName`].
    pub fn path(&self) -> Option<QualifiedName> {
        child(&self.syntax)
    }
}

ast_node!(
    /// `[open] module a.b { ... }` declaration.
    ModuleDecl,
    ModuleDecl
);

impl ModuleDecl {
    /// Returns `true` if this is an `open module`.
    pub fn is_open(&self) -> bool {
        token(&self.syntax, SyntaxKind::OpenKw).is_some()
    }

    /// Returns the module [`QualifiedName`].
    pub fn name(&self) -> Option<QualifiedName> {
        child(&self.syntax)
    }
}

ast_node!(
    /// Dot-separated qualified name (`java.util.List`).
    QualifiedName,
    QualifiedName
);

// =============================================================================
// Type & Member Declarations
// =============================================================================

/// Any Java type declaration (`class`, `interface`, `@interface`, `enum`, `record`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TypeDecl {
    /// `class` declaration.
    Class(ClassDecl),
    /// `interface` declaration.
    Interface(InterfaceDecl),
    /// `@interface` annotation type declaration.
    Annotation(AnnotationDecl),
    /// `enum` declaration.
    Enum(EnumDecl),
    /// `record` declaration.
    Record(RecordDecl),
}

impl TypeDecl {
    /// Returns the declared type identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        match self {
            Self::Class(it) => it.name(),
            Self::Interface(it) => it.name(),
            Self::Annotation(it) => it.name(),
            Self::Enum(it) => it.name(),
            Self::Record(it) => it.name(),
        }
    }

    /// Returns the optional [`Modifiers`] node.
    pub fn modifiers(&self) -> Option<Modifiers> {
        child(self.syntax())
    }
}

impl AstNode for TypeDecl {
    fn can_cast(kind: SyntaxKind) -> bool {
        matches!(
            kind,
            SyntaxKind::ClassDecl
                | SyntaxKind::InterfaceDecl
                | SyntaxKind::AnnotationDecl
                | SyntaxKind::EnumDecl
                | SyntaxKind::RecordDecl
        )
    }

    fn cast(syntax: SyntaxNode) -> Option<Self> {
        match syntax.kind() {
            SyntaxKind::ClassDecl => Some(Self::Class(ClassDecl { syntax })),
            SyntaxKind::InterfaceDecl => Some(Self::Interface(InterfaceDecl { syntax })),
            SyntaxKind::AnnotationDecl => Some(Self::Annotation(AnnotationDecl { syntax })),
            SyntaxKind::EnumDecl => Some(Self::Enum(EnumDecl { syntax })),
            SyntaxKind::RecordDecl => Some(Self::Record(RecordDecl { syntax })),
            _ => None,
        }
    }

    fn syntax(&self) -> &SyntaxNode {
        match self {
            Self::Class(it) => it.syntax(),
            Self::Interface(it) => it.syntax(),
            Self::Annotation(it) => it.syntax(),
            Self::Enum(it) => it.syntax(),
            Self::Record(it) => it.syntax(),
        }
    }
}

ast_node!(
    /// `class` declaration.
    ClassDecl,
    ClassDecl
);

impl ClassDecl {
    /// Returns the optional [`Modifiers`].
    pub fn modifiers(&self) -> Option<Modifiers> {
        child(&self.syntax)
    }

    /// Returns the class name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }

    /// Returns the optional [`TypeParamList`].
    pub fn type_params(&self) -> Option<TypeParamList> {
        child(&self.syntax)
    }

    /// Returns the [`ClassBody`].
    pub fn body(&self) -> Option<ClassBody> {
        child(&self.syntax)
    }
}

ast_node!(
    /// `interface` declaration.
    InterfaceDecl,
    InterfaceDecl
);

impl InterfaceDecl {
    /// Returns the optional [`Modifiers`].
    pub fn modifiers(&self) -> Option<Modifiers> {
        child(&self.syntax)
    }

    /// Returns the interface name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }

    /// Returns the optional [`TypeParamList`].
    pub fn type_params(&self) -> Option<TypeParamList> {
        child(&self.syntax)
    }

    /// Returns the [`ClassBody`].
    pub fn body(&self) -> Option<ClassBody> {
        child(&self.syntax)
    }
}

ast_node!(
    /// `@interface` annotation type declaration.
    AnnotationDecl,
    AnnotationDecl
);

impl AnnotationDecl {
    /// Returns the optional [`Modifiers`].
    pub fn modifiers(&self) -> Option<Modifiers> {
        child(&self.syntax)
    }

    /// Returns the annotation type name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }
}

ast_node!(
    /// `enum` declaration.
    EnumDecl,
    EnumDecl
);

impl EnumDecl {
    /// Returns the optional [`Modifiers`].
    pub fn modifiers(&self) -> Option<Modifiers> {
        child(&self.syntax)
    }

    /// Returns the enum name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }
}

ast_node!(
    /// `record` declaration.
    RecordDecl,
    RecordDecl
);

impl RecordDecl {
    /// Returns the optional [`Modifiers`].
    pub fn modifiers(&self) -> Option<Modifiers> {
        child(&self.syntax)
    }

    /// Returns the record name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }

    /// Returns the optional [`TypeParamList`].
    pub fn type_params(&self) -> Option<TypeParamList> {
        child(&self.syntax)
    }

    /// Returns the [`RecordHeader`].
    pub fn header(&self) -> Option<RecordHeader> {
        child(&self.syntax)
    }

    /// Returns the [`ClassBody`].
    pub fn body(&self) -> Option<ClassBody> {
        child(&self.syntax)
    }
}

ast_node!(
    /// `{ member* }` body of a class, interface, or record.
    ClassBody,
    ClassBody
);

impl ClassBody {
    /// Iterates over all member declarations in this body.
    pub fn members(&self) -> impl Iterator<Item = MemberDecl> {
        children(&self.syntax)
    }
}

ast_node!(
    /// `(RecordComponent, ...)` header of a `record`.
    RecordHeader,
    RecordHeader
);

impl RecordHeader {
    /// Iterates over all [`RecordComponent`]s.
    pub fn components(&self) -> impl Iterator<Item = RecordComponent> {
        children(&self.syntax)
    }
}

ast_node!(
    /// Single component inside a [`RecordHeader`].
    RecordComponent,
    RecordComponent
);

impl RecordComponent {
    /// Returns the component name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }
}

/// Any declaration that can appear inside a [`ClassBody`] or [`CompactCompilationUnit`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MemberDecl {
    /// Field declaration.
    Field(FieldDecl),
    /// Method declaration.
    Method(MethodDecl),
    /// Constructor declaration.
    Constructor(ConstructorDecl),
    /// Compact record constructor declaration.
    CompactConstructor(CompactConstructorDecl),
    /// Static or instance initializer block.
    Initializer(InitializerBlock),
    /// Nested type declaration.
    Type(TypeDecl),
    /// Empty `;` declaration.
    Empty(EmptyDecl),
}

impl AstNode for MemberDecl {
    fn can_cast(kind: SyntaxKind) -> bool {
        matches!(
            kind,
            SyntaxKind::FieldDecl
                | SyntaxKind::MethodDecl
                | SyntaxKind::ConstructorDecl
                | SyntaxKind::CompactConstructorDecl
                | SyntaxKind::InitializerBlock
                | SyntaxKind::EmptyDecl
        ) || TypeDecl::can_cast(kind)
    }

    fn cast(syntax: SyntaxNode) -> Option<Self> {
        match syntax.kind() {
            SyntaxKind::FieldDecl => Some(Self::Field(FieldDecl { syntax })),
            SyntaxKind::MethodDecl => Some(Self::Method(MethodDecl { syntax })),
            SyntaxKind::ConstructorDecl => Some(Self::Constructor(ConstructorDecl { syntax })),
            SyntaxKind::CompactConstructorDecl => {
                Some(Self::CompactConstructor(CompactConstructorDecl { syntax }))
            }
            SyntaxKind::InitializerBlock => Some(Self::Initializer(InitializerBlock { syntax })),
            SyntaxKind::EmptyDecl => Some(Self::Empty(EmptyDecl { syntax })),
            _ => TypeDecl::cast(syntax).map(Self::Type),
        }
    }

    fn syntax(&self) -> &SyntaxNode {
        match self {
            Self::Field(it) => it.syntax(),
            Self::Method(it) => it.syntax(),
            Self::Constructor(it) => it.syntax(),
            Self::CompactConstructor(it) => it.syntax(),
            Self::Initializer(it) => it.syntax(),
            Self::Type(it) => it.syntax(),
            Self::Empty(it) => it.syntax(),
        }
    }
}

ast_node!(
    /// Field declaration.
    FieldDecl,
    FieldDecl
);

impl FieldDecl {
    /// Returns the optional [`Modifiers`].
    pub fn modifiers(&self) -> Option<Modifiers> {
        child(&self.syntax)
    }

    /// Iterates over all [`VarDeclarator`]s in this field declaration.
    pub fn declarators(&self) -> impl Iterator<Item = VarDeclarator> {
        children(&self.syntax)
    }
}

ast_node!(
    /// Single variable declarator (`x = 1`).
    VarDeclarator,
    VarDeclarator
);

impl VarDeclarator {
    /// Returns the variable name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
            .or_else(|| token(&self.syntax, SyntaxKind::UnderscoreKw))
    }
}

ast_node!(
    /// Method declaration.
    MethodDecl,
    MethodDecl
);

impl MethodDecl {
    /// Returns the optional [`Modifiers`].
    pub fn modifiers(&self) -> Option<Modifiers> {
        child(&self.syntax)
    }

    /// Returns the optional [`TypeParamList`].
    pub fn type_params(&self) -> Option<TypeParamList> {
        child(&self.syntax)
    }

    /// Returns the method name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }

    /// Returns the [`ParamList`].
    pub fn params(&self) -> Option<ParamList> {
        child(&self.syntax)
    }

    /// Returns the method body as either a parsed [`Block`] or a Chameleon [`LazyBlock`].
    pub fn body(&self) -> Option<BlockOrLazy> {
        child(&self.syntax)
    }
}

ast_node!(
    /// Constructor declaration.
    ConstructorDecl,
    ConstructorDecl
);

impl ConstructorDecl {
    /// Returns the optional [`Modifiers`].
    pub fn modifiers(&self) -> Option<Modifiers> {
        child(&self.syntax)
    }

    /// Returns the constructor name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }

    /// Returns the [`ParamList`].
    pub fn params(&self) -> Option<ParamList> {
        child(&self.syntax)
    }

    /// Returns the constructor body as either a parsed [`Block`] or a Chameleon [`LazyBlock`].
    pub fn body(&self) -> Option<BlockOrLazy> {
        child(&self.syntax)
    }
}

ast_node!(
    /// Compact record constructor (`public Point { ... }`).
    CompactConstructorDecl,
    CompactConstructorDecl
);

impl CompactConstructorDecl {
    /// Returns the constructor name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }

    /// Returns the constructor body as either a parsed [`Block`] or a Chameleon [`LazyBlock`].
    pub fn body(&self) -> Option<BlockOrLazy> {
        child(&self.syntax)
    }
}

ast_node!(
    /// Static or instance initializer block.
    InitializerBlock,
    InitializerBlock
);

impl InitializerBlock {
    /// Returns the initializer body as either a parsed [`Block`] or a Chameleon [`LazyBlock`].
    pub fn body(&self) -> Option<BlockOrLazy> {
        child(&self.syntax)
    }
}

ast_node!(
    /// Empty `;` declaration.
    EmptyDecl,
    EmptyDecl
);

// =============================================================================
// Modifiers, Generics, Parameters & Blocks
// =============================================================================

ast_node!(
    /// Modifier keywords and annotations attached to a declaration.
    Modifiers,
    Modifiers
);

impl Modifiers {
    /// Iterates over all [`Annotation`] nodes in this modifier list.
    pub fn annotations(&self) -> impl Iterator<Item = Annotation> {
        children(&self.syntax)
    }
}

ast_node!(
    /// `@Annotation(...)` node.
    Annotation,
    Annotation
);

impl Annotation {
    /// Returns the annotation's [`QualifiedName`].
    pub fn name(&self) -> Option<QualifiedName> {
        child(&self.syntax)
    }
}

ast_node!(
    /// `<T extends A & B, U>` type parameter list.
    TypeParamList,
    TypeParamList
);

impl TypeParamList {
    /// Iterates over all [`TypeParam`]s.
    pub fn params(&self) -> impl Iterator<Item = TypeParam> {
        children(&self.syntax)
    }
}

ast_node!(
    /// Single generic type parameter (`T extends A & B`).
    TypeParam,
    TypeParam
);

impl TypeParam {
    /// Returns the type parameter name token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
    }
}

ast_node!(
    /// `(Param, ...)` formal parameter list.
    ParamList,
    ParamList
);

impl ParamList {
    /// Iterates over all regular [`Param`]s (excluding any explicit receiver parameter).
    pub fn params(&self) -> impl Iterator<Item = Param> {
        children(&self.syntax)
    }
}

ast_node!(
    /// Formal parameter declaration.
    Param,
    Param
);

impl Param {
    /// Returns the parameter name identifier token.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.syntax, SyntaxKind::Ident)
            .or_else(|| token(&self.syntax, SyntaxKind::UnderscoreKw))
    }

    /// Returns `true` if this is a varargs (`...`) parameter.
    pub fn is_varargs(&self) -> bool {
        token(&self.syntax, SyntaxKind::DotDotDot).is_some()
    }
}

ast_node!(
    /// Fully parsed `{ stmt* }` block.
    Block,
    Block
);

ast_node!(
    /// Deferred Chameleon `{ ... }` block (expandable via [`crate::inflate_lazy_block`]).
    LazyBlock,
    LazyBlock
);

/// Either a fully parsed [`Block`] or a Chameleon [`LazyBlock`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockOrLazy {
    /// Eagerly parsed block.
    Block(Block),
    /// Deferred Chameleon lazy block.
    Lazy(LazyBlock),
}

// Each variant preserves its concrete wrapper while sharing the AstNode interface.
macro_rules! ast_family {
    ($(#[$meta:meta])* $family:ident { $($variant:ident),+ $(,)? } $(existing { $($existing:ident),+ $(,)? })?) => {
        $(ast_node!(#[doc = concat!("Typed view of ", stringify!($variant), ".")] $variant, $variant);)+
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum $family { $(#[doc = concat!("A ", stringify!($variant), " node.")] $variant($variant),)+ $($(#[doc = concat!("A ", stringify!($existing), " node.")] $existing($existing),)+)? }
        impl AstNode for $family {
            fn can_cast(kind: SyntaxKind) -> bool { matches!(kind, $(SyntaxKind::$variant)|+ $( $(| SyntaxKind::$existing)+ )?) }
            fn cast(syntax: SyntaxNode) -> Option<Self> {
                match syntax.kind() { $(SyntaxKind::$variant => Some(Self::$variant($variant { syntax })),)+ $($(SyntaxKind::$existing => Some(Self::$existing($existing { syntax })),)+)? _ => None }
            }
            fn syntax(&self) -> &SyntaxNode { match self { $(Self::$variant(node) => node.syntax(),)+ $($(Self::$existing(node) => node.syntax(),)+)? } }
        }
    };
}

ast_family!(
    /// A Java type syntax node.
    Type {
        PrimitiveType,
        ClassType,
        ArrayType,
        WildcardType,
        IntersectionType,
        UnionType,
        VarType
    }
);
ast_family!(
    /// A Java expression.
    Expr {
        AssignExpr,
        TernaryExpr,
        BinaryExpr,
        InstanceofExpr,
        PrefixExpr,
        PostfixExpr,
        CastExpr,
        ParenExpr,
        LiteralExpr,
        NameExpr,
        ThisExpr,
        SuperExpr,
        FieldAccessExpr,
        CallExpr,
        ArrayAccessExpr,
        NewExpr,
        NewArrayExpr,
        ArrayInit,
        ClassLiteralExpr,
        MethodRefExpr,
        TemplateExpr,
        LambdaExpr,
        SwitchExpr
    }
);
ast_family!(/// A Java statement.
    Stmt { LocalVarDeclStmt, LocalTypeDeclStmt, IfStmt, ForStmt, EnhancedForStmt, WhileStmt, DoWhileStmt, SwitchStmt, TryStmt, SynchronizedStmt, ReturnStmt, ThrowStmt, BreakStmt, ContinueStmt, YieldStmt, AssertStmt, LabeledStmt, ExprStmt, EmptyStmt, ExplicitCtorInvocation } existing { Block, LazyBlock });
ast_family!(
    /// A Java pattern or guard.
    Pat {
        TypePattern,
        RecordPattern,
        UnnamedPattern,
        Guard
    }
);

macro_rules! extra_nodes {
    ($($name:ident),+ $(,)?) => { $(ast_node!(#[doc = concat!("Typed view of ", stringify!($name), ".")] $name, $name);)+ };
}
extra_nodes!(
    ClassTypeSegment,
    TypeArgList,
    TypeBound,
    ArrayDim,
    ExtendsClause,
    ImplementsClause,
    PermitsClause,
    ThrowsClause,
    EnumBody,
    EnumConstant,
    AnnotationBody,
    AnnotationElemDecl,
    AnnotationArgList,
    AnnotationElemPair,
    AnnotationArrayInit,
    DefaultValue,
    ReceiverParam,
    RequiresDirective,
    ExportsDirective,
    OpensDirective,
    UsesDirective,
    ProvidesDirective,
    ArgList,
    ForInit,
    ForUpdate,
    SwitchBlock,
    SwitchGroup,
    SwitchRule,
    SwitchLabel,
    CaseLabelElem,
    ResourceSpec,
    Resource,
    CatchClause,
    CatchParam,
    FinallyClause,
    RecordPatternList,
    LambdaParamList,
    LambdaParam
);

impl AstNode for BlockOrLazy {
    fn can_cast(kind: SyntaxKind) -> bool {
        matches!(kind, SyntaxKind::Block | SyntaxKind::LazyBlock)
    }

    fn cast(syntax: SyntaxNode) -> Option<Self> {
        match syntax.kind() {
            SyntaxKind::Block => Some(Self::Block(Block { syntax })),
            SyntaxKind::LazyBlock => Some(Self::Lazy(LazyBlock { syntax })),
            _ => None,
        }
    }

    fn syntax(&self) -> &SyntaxNode {
        match self {
            Self::Block(it) => it.syntax(),
            Self::Lazy(it) => it.syntax(),
        }
    }
}
