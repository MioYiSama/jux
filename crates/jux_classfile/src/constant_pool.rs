//! Checked, lazily decoded classfile constant pool.
use crate::classfile::{ClassfileError, Reader};
use std::borrow::Cow;

#[derive(Debug, Clone)]
enum Entry<'a> {
    Empty,
    Utf8(&'a [u8]),
    Integer(u32),
    Float(u32),
    Long(u64),
    Double(u64),
    Ref(u8, u16),
    Pair(u8, u16, u16),
    Handle(u8, u16),
}

/// A constant pool whose strings borrow the original classfile where possible.
#[derive(Debug, Clone)]
pub struct LazyConstantPool<'a> {
    entries: Vec<Entry<'a>>,
}
impl<'a> LazyConstantPool<'a> {
    pub(crate) fn read(r: &mut Reader<'a>) -> Result<Self, ClassfileError> {
        let count = r.u16()?;
        if count == 0 {
            return Err(ClassfileError::Malformed("zero constant pool count"));
        }
        let mut entries = Vec::with_capacity(usize::from(count));
        entries.push(Entry::Empty);
        while entries.len() < usize::from(count) {
            let tag = r.u8()?;
            let e = match tag {
                1 => {
                    let n = usize::from(r.u16()?);
                    Entry::Utf8(r.take(n)?)
                }
                3 => Entry::Integer(r.u32()?),
                4 => Entry::Float(r.u32()?),
                5 => Entry::Long(r.u64()?),
                6 => Entry::Double(r.u64()?),
                7 | 8 | 16 | 19 | 20 => Entry::Ref(tag, r.u16()?),
                9..=12 | 17 | 18 => Entry::Pair(tag, r.u16()?, r.u16()?),
                15 => Entry::Handle(r.u8()?, r.u16()?),
                _ => return Err(ClassfileError::Malformed("invalid constant pool tag")),
            };
            let wide = matches!(e, Entry::Long(_) | Entry::Double(_));
            entries.push(e);
            if wide {
                if entries.len() >= usize::from(count) {
                    return Err(ClassfileError::Malformed("invalid wide constant pool slot"));
                }
                entries.push(Entry::Empty);
            }
        }
        let pool = Self { entries };
        for entry in &pool.entries {
            match entry {
                Entry::Ref(_, index) => {
                    if !matches!(pool.entry(*index)?, Entry::Utf8(_)) {
                        return Err(ClassfileError::Malformed("invalid constant pool reference"));
                    }
                }
                Entry::Pair(tag, first, second) => {
                    let valid = match tag {
                        9..=11 => {
                            matches!(pool.entry(*first)?, Entry::Ref(7, _))
                                && matches!(pool.entry(*second)?, Entry::Pair(12, _, _))
                        }
                        12 => {
                            matches!(pool.entry(*first)?, Entry::Utf8(_))
                                && matches!(pool.entry(*second)?, Entry::Utf8(_))
                        }
                        17 | 18 => matches!(pool.entry(*second)?, Entry::Pair(12, _, _)),
                        _ => false,
                    };
                    if !valid {
                        return Err(ClassfileError::Malformed("invalid constant pool reference"));
                    }
                }
                Entry::Handle(kind, index) => {
                    let valid = match kind {
                        1..=4 => matches!(pool.entry(*index)?, Entry::Pair(9, _, _)),
                        5 | 8 => matches!(pool.entry(*index)?, Entry::Pair(10, _, _)),
                        6 | 7 => matches!(pool.entry(*index)?, Entry::Pair(10 | 11, _, _)),
                        9 => matches!(pool.entry(*index)?, Entry::Pair(11, _, _)),
                        _ => false,
                    };
                    if !valid {
                        return Err(ClassfileError::Malformed("invalid method handle"));
                    }
                }
                _ => {}
            }
        }
        Ok(pool)
    }
    fn entry(&self, i: u16) -> Result<&Entry<'a>, ClassfileError> {
        self.entries
            .get(usize::from(i))
            .filter(|e| !matches!(e, Entry::Empty))
            .ok_or(ClassfileError::Malformed("invalid constant pool index"))
    }
    /// Decodes a `CONSTANT_Utf8` entry using modified UTF-8.
    ///
    /// # Errors
    /// Returns an error for an invalid index, entry type, or string encoding.
    pub fn utf8(&self, i: u16) -> Result<Cow<'a, str>, ClassfileError> {
        let Entry::Utf8(b) = self.entry(i)? else {
            return Err(ClassfileError::Malformed("expected UTF-8 constant"));
        };
        match decode_mutf8(b)? {
            crate::attributes::ConstantValue::String(value) => Ok(value),
            crate::attributes::ConstantValue::StringUtf16(_) => Err(ClassfileError::Malformed(
                "invalid modified UTF-8 surrogate",
            )),
            _ => unreachable!("modified UTF-8 decoder only produces strings"),
        }
    }
    fn string_constant(
        &self,
        i: u16,
    ) -> Result<crate::attributes::ConstantValue<'a>, ClassfileError> {
        let Entry::Utf8(b) = self.entry(i)? else {
            return Err(ClassfileError::Malformed("expected UTF-8 constant"));
        };
        decode_mutf8(b)
    }
    pub(crate) fn named(&self, i: u16, tag: u8) -> Result<Cow<'a, str>, ClassfileError> {
        match self.entry(i)? {
            Entry::Ref(t, n) if *t == tag => self.utf8(*n),
            _ => Err(ClassfileError::Malformed("unexpected constant pool type")),
        }
    }
    pub(crate) fn name_and_type(
        &self,
        i: u16,
    ) -> Result<(Cow<'a, str>, Cow<'a, str>), ClassfileError> {
        match self.entry(i)? {
            Entry::Pair(12, n, d) => Ok((self.utf8(*n)?, self.utf8(*d)?)),
            _ => Err(ClassfileError::Malformed("expected name and type")),
        }
    }
    pub(crate) fn constant(
        &self,
        i: u16,
    ) -> Result<crate::attributes::ConstantValue<'a>, ClassfileError> {
        use crate::attributes::ConstantValue;
        Ok(match self.entry(i)? {
            Entry::Integer(n) => ConstantValue::Integer(i32::from_be_bytes(n.to_be_bytes())),
            Entry::Float(n) => ConstantValue::FloatBits(*n),
            Entry::Long(n) => ConstantValue::Long(i64::from_be_bytes(n.to_be_bytes())),
            Entry::Double(n) => ConstantValue::DoubleBits(*n),
            Entry::Ref(8, n) => self.string_constant(*n)?,
            _ => return Err(ClassfileError::Malformed("invalid constant value")),
        })
    }
    pub(crate) fn annotation_constant(
        &self,
        i: u16,
    ) -> Result<crate::attributes::ConstantValue<'a>, ClassfileError> {
        if matches!(self.entry(i)?, Entry::Utf8(_)) {
            return self.string_constant(i);
        }
        if matches!(self.entry(i)?, Entry::Ref(8, _)) {
            return Err(ClassfileError::Malformed("invalid annotation constant"));
        }
        self.constant(i)
    }
}
fn decode_mutf8(raw: &[u8]) -> Result<crate::attributes::ConstantValue<'_>, ClassfileError> {
    use crate::attributes::ConstantValue;
    if !raw.iter().any(|&byte| byte == 0 || byte >= 0xf0)
        && let Ok(s) = std::str::from_utf8(raw)
    {
        return Ok(ConstantValue::String(Cow::Borrowed(s)));
    }
    let mut units = Vec::with_capacity(raw.len());
    let mut offset = 0;
    while let Some(&lead) = raw.get(offset) {
        let continuation = |index| match raw.get(index).copied() {
            Some(byte) if byte & 0xc0 == 0x80 => Ok(u16::from(byte & 63)),
            _ => Err(ClassfileError::Malformed(
                "invalid modified UTF-8 continuation",
            )),
        };
        let (unit, width) = match lead {
            1..=0x7f => (u16::from(lead), 1),
            0xc0..=0xdf => {
                let value = (u16::from(lead & 31) << 6) | continuation(offset + 1)?;
                if value < 0x80 && value != 0 {
                    return Err(ClassfileError::Malformed("overlong modified UTF-8"));
                }
                (value, 2)
            }
            0xe0..=0xef => {
                let value = (u16::from(lead & 15) << 12)
                    | (continuation(offset + 1)? << 6)
                    | continuation(offset + 2)?;
                if value < 0x800 {
                    return Err(ClassfileError::Malformed("overlong modified UTF-8"));
                }
                (value, 3)
            }
            _ => return Err(ClassfileError::Malformed("invalid modified UTF-8")),
        };
        units.push(unit);
        offset += width;
    }
    Ok(match String::from_utf16(&units) {
        Ok(value) => ConstantValue::String(Cow::Owned(value)),
        Err(_) => ConstantValue::StringUtf16(units),
    })
}
