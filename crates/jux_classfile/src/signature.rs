//! Structured JVMS generic signatures, retaining the original spelling.
use crate::classfile::ClassfileError;
use std::borrow::Cow;

/// A generic signature and its parsed components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature<'a> {
    /// The exact JVMS signature text.
    pub raw: Cow<'a, str>,
    /// Parsed signature shape.
    pub kind: SignatureKind,
}
/// A class, method, or field signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureKind {
    /// Class type parameters and superclass/interfaces.
    Class {
        /// Declared type parameters.
        parameters: Vec<TypeParameter>,
        /// Superclass and interfaces.
        supertypes: Vec<TypeSignature>,
    },
    /// Method signature.
    Method {
        /// Declared type parameters.
        parameters: Vec<TypeParameter>,
        /// Parameter types.
        arguments: Vec<TypeSignature>,
        /// Return type; absent for void.
        result: Option<TypeSignature>,
        /// Throws signatures.
        throws: Vec<TypeSignature>,
    },
    /// Field or record component type.
    Field(TypeSignature),
}
/// A formal generic type parameter and its bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeParameter {
    /// Parameter name.
    pub name: String,
    /// Optional class bound.
    pub class_bound: Option<TypeSignature>,
    /// Interface bounds.
    pub interface_bounds: Vec<TypeSignature>,
}
/// A JVM generic type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeSignature {
    /// Primitive type descriptor character.
    Base(char),
    /// Type variable name.
    Variable(String),
    /// Array element type.
    Array(Box<TypeSignature>),
    /// Class type, including nested suffixes.
    Class(Vec<ClassPart>),
}
/// A class type's package/name or nested-class suffix and arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassPart {
    /// JVM identifier, including package on the first component.
    pub name: String,
    /// Generic type arguments.
    pub arguments: Vec<TypeArgument>,
}
/// A type argument and its variance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeArgument {
    /// Unbounded wildcard.
    Any,
    /// Exact type.
    Exact(TypeSignature),
    /// Upper bound.
    Extends(TypeSignature),
    /// Lower bound.
    Super(TypeSignature),
}
impl Signature<'_> {
    /// Returns the original signature text.
    pub fn as_str(&self) -> &str {
        &self.raw
    }
}
impl<'a> Signature<'a> {
    pub(crate) fn parse(
        raw: Cow<'a, str>,
        context: SignatureContext,
    ) -> Result<Self, ClassfileError> {
        let mut p = Parser {
            s: raw.as_bytes(),
            i: 0,
            depth: 0,
        };
        let parameters = if p.peek() == Some(b'<') {
            p.parameters()?
        } else {
            Vec::new()
        };
        let kind = match context {
            SignatureContext::Method => {
                p.take(b'(')?;
                let mut arguments = Vec::new();
                while p.peek() != Some(b')') {
                    arguments.push(p.ty(true)?);
                }
                p.take(b')')?;
                let result = if p.peek() == Some(b'V') {
                    p.i += 1;
                    None
                } else {
                    Some(p.ty(true)?)
                };
                let mut throws = Vec::new();
                while p.peek() == Some(b'^') {
                    p.i += 1;
                    let t = p.ty(false)?;
                    if !matches!(t, TypeSignature::Class(_) | TypeSignature::Variable(_)) {
                        return Err(ClassfileError::Malformed("invalid throws signature"));
                    }
                    throws.push(t);
                }
                SignatureKind::Method {
                    parameters,
                    arguments,
                    result,
                    throws,
                }
            }
            SignatureContext::Class => {
                let mut supertypes = Vec::new();
                while p.peek().is_some() {
                    let t = p.ty(false)?;
                    if !matches!(t, TypeSignature::Class(_)) {
                        return Err(ClassfileError::Malformed("invalid superclass signature"));
                    }
                    supertypes.push(t);
                }
                if supertypes.is_empty() {
                    return Err(ClassfileError::Malformed("empty class signature"));
                }
                SignatureKind::Class {
                    parameters,
                    supertypes,
                }
            }
            SignatureContext::Field => {
                if !parameters.is_empty() {
                    return Err(ClassfileError::Malformed("invalid field signature"));
                }
                SignatureKind::Field(p.ty(false)?)
            }
        };
        if p.peek().is_some() {
            return Err(ClassfileError::Malformed("trailing signature data"));
        }
        Ok(Self { raw, kind })
    }
}
#[derive(Clone, Copy)]
pub(crate) enum SignatureContext {
    Class,
    Method,
    Field,
}
struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    depth: u8,
}
impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn take(&mut self, c: u8) -> Result<(), ClassfileError> {
        if self.peek() != Some(c) {
            return Err(ClassfileError::Malformed("invalid generic signature"));
        }
        self.i += 1;
        Ok(())
    }
    fn ident(&mut self, stops: &[u8]) -> Result<String, ClassfileError> {
        let start = self.i;
        while let Some(c) = self.peek() {
            if stops.contains(&c) {
                break;
            }
            self.i += 1;
        }
        if start == self.i {
            return Err(ClassfileError::Malformed("empty signature identifier"));
        }
        std::str::from_utf8(&self.s[start..self.i])
            .map(str::to_owned)
            .map_err(|_| ClassfileError::Malformed("invalid signature text"))
    }
    fn parameters(&mut self) -> Result<Vec<TypeParameter>, ClassfileError> {
        self.take(b'<')?;
        let mut out = Vec::new();
        while self.peek() != Some(b'>') {
            let name = self.ident(b":")?;
            self.take(b':')?;
            let class_bound = if self.peek() == Some(b':') {
                None
            } else {
                Some(self.ty(false)?)
            };
            let mut interface_bounds = Vec::new();
            while self.peek() == Some(b':') {
                self.i += 1;
                interface_bounds.push(self.ty(false)?);
            }
            out.push(TypeParameter {
                name,
                class_bound,
                interface_bounds,
            });
        }
        if out.is_empty() {
            return Err(ClassfileError::Malformed("empty type parameters"));
        }
        self.i += 1;
        Ok(out)
    }
    fn ty(&mut self, base: bool) -> Result<TypeSignature, ClassfileError> {
        if self.depth >= 64 {
            return Err(ClassfileError::Malformed("signature nesting too deep"));
        }
        self.depth += 1;
        let t = self.ty_inner(base);
        self.depth -= 1;
        t
    }
    fn ty_inner(&mut self, base: bool) -> Result<TypeSignature, ClassfileError> {
        let c = self
            .peek()
            .ok_or(ClassfileError::Malformed("truncated signature"))?;
        self.i += 1;
        match c {
            b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z' if base => {
                Ok(TypeSignature::Base(char::from(c)))
            }
            b'[' => Ok(TypeSignature::Array(Box::new(self.ty(true)?))),
            b'T' => {
                let n = self.ident(b";")?;
                self.take(b';')?;
                Ok(TypeSignature::Variable(n))
            }
            b'L' => {
                let mut parts = Vec::new();
                loop {
                    let name = self.ident(b"<.;")?;
                    let mut arguments = Vec::new();
                    if self.peek() == Some(b'<') {
                        self.i += 1;
                        while self.peek() != Some(b'>') {
                            let arg = match self.peek() {
                                Some(b'*') => {
                                    self.i += 1;
                                    TypeArgument::Any
                                }
                                Some(b'+') => {
                                    self.i += 1;
                                    TypeArgument::Extends(self.ty(false)?)
                                }
                                Some(b'-') => {
                                    self.i += 1;
                                    TypeArgument::Super(self.ty(false)?)
                                }
                                _ => TypeArgument::Exact(self.ty(false)?),
                            };
                            arguments.push(arg);
                        }
                        if arguments.is_empty() {
                            return Err(ClassfileError::Malformed("empty type arguments"));
                        }
                        self.i += 1;
                    }
                    parts.push(ClassPart { name, arguments });
                    match self.peek() {
                        Some(b'.') => self.i += 1,
                        Some(b';') => {
                            self.i += 1;
                            break;
                        }
                        _ => return Err(ClassfileError::Malformed("invalid class signature")),
                    }
                }
                Ok(TypeSignature::Class(parts))
            }
            _ => Err(ClassfileError::Malformed("invalid signature type")),
        }
    }
}
