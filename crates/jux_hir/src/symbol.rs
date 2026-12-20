//! All intern keys are owned values or permanent input handles. They contain
//! no revision-borrowing tracked handles; slots are never reclaimed or reused.

use jux_db::{CompilationViewInput, SourceFile};

macro_rules! ordinal {
    ($name:ident, $parent:ident: $ty:ty, $doc:literal) => {
        #[doc = $doc]
        // SAFETY: keys contain no borrowed data and reclamation is disabled.
        #[salsa::interned(unsafe(no_lifetime), revisions = usize::MAX, debug)]
        pub struct $name {
            #[returns(copy)]
            pub $parent: $ty,
            #[returns(copy)]
            pub index: u32,
        }
    };
}

ordinal!(ClassId,file:SourceFile,"Class ordinal within a source file.");
ordinal!(BodyId,file:SourceFile,"Executable body ordinal within a source file.");
ordinal!(MethodId,class:ClassId,"Method ordinal in the declared and synthesized member table.");
ordinal!(FieldId,class:ClassId,"Field ordinal in the declared and synthesized member table.");
ordinal!(EnumConstantId,class:ClassId,"Enum constant ordinal in declaration order.");
ordinal!(TypeParamId,owner:Symbol,"Type parameter on a class or generic method.");

/// A binary type or member interpreted through a specific compilation view.
// SAFETY: immutable owned strings and a permanent input, with no slot reuse.
#[salsa::interned(unsafe(no_lifetime), revisions = usize::MAX, debug)]
pub struct BytecodeId {
    #[returns(copy)]
    pub view: CompilationViewInput,
    #[returns(deref)]
    pub class_name: String,
    pub signature: Option<String>,
}

/// Navigation-independent handle. Synthetic members use the same ordinal
/// space as declared members so callers do not need a separate lookup API.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Symbol {
    /// Source declaration.
    Class(ClassId),
    /// Declared or generated method.
    Method(MethodId),
    /// Declared or generated field.
    Field(FieldId),
    /// Declared enum constant.
    EnumConstant(EnumConstantId),
    /// Generic type variable.
    TypeParameter(TypeParamId),
    /// Signature from a class file.
    Bytecode(BytecodeId),
}
