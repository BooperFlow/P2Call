//! Header fields that zbus doesn't know. The D-Bus specification asks for them to be ignored, so
//! they are stepped over by their signature alone, whatever they hold. Added by P2Call, see the
//! README of this copy.

use zvariant::{Endian, Signature};

use crate::{Error, Result};

/// How many containers a value can be in, at most.
const MAX_DEPTH: u8 = 64;
/// Codes above this one are unknown.
const LAST_KNOWN: u8 = 9;

/// Where the known fields start in `header`, which holds a whole header and nothing after it, or
/// `None` if there are no others among them.
pub(super) fn known_fields(
    header: &[u8],
    start: usize,
    endian: Endian,
) -> Result<Option<Vec<usize>>> {
    let mut walk = Walk { bytes: header, at: start, endian };
    let mut known = vec![];
    let mut others = false;
    while walk.at < header.len() {
        walk.align(8)?;
        let field = walk.at;
        if walk.take(1)?[0] > LAST_KNOWN {
            others = true;
        } else {
            known.push(field);
        }
        walk.variant(0)?;
    }

    Ok(others.then_some(known))
}

struct Walk<'b> {
    bytes: &'b [u8],
    at: usize,
    endian: Endian,
}

impl<'b> Walk<'b> {
    fn take(&mut self, len: usize) -> Result<&'b [u8]> {
        let end = self.at.checked_add(len).ok_or(Error::ExcessData)?;
        let taken = self.bytes.get(self.at..end).ok_or(Error::ExcessData)?;
        self.at = end;
        Ok(taken)
    }

    fn align(&mut self, to: usize) -> Result<()> {
        self.take(self.at.next_multiple_of(to) - self.at).map(|_| ())
    }

    fn number(&mut self) -> Result<usize> {
        self.align(4)?;
        let bytes = self.take(4)?.try_into().expect("4 bytes");
        Ok(match self.endian {
            Endian::Little => u32::from_le_bytes(bytes),
            Endian::Big => u32::from_be_bytes(bytes),
        } as usize)
    }

    fn variant(&mut self, depth: u8) -> Result<()> {
        if depth == MAX_DEPTH {
            return Err(Error::ExcessData);
        }
        let len = self.take(1)?[0] as usize;
        let signature = Signature::try_from(self.take(len)?).map_err(zvariant::Error::from)?;
        self.take(1)?;
        self.value(&signature, depth + 1)
    }

    fn value(&mut self, signature: &Signature, depth: u8) -> Result<()> {
        if let Signature::Variant = signature {
            return self.variant(depth);
        }
        self.align(alignment(signature))?;
        let len = match signature {
            Signature::U8 => 1,
            Signature::I16 | Signature::U16 => 2,
            Signature::Bool | Signature::I32 | Signature::U32 => 4,
            #[cfg(unix)]
            Signature::Fd => 4,
            Signature::I64 | Signature::U64 | Signature::F64 => 8,
            // A string ends with a 0, which its length leaves out.
            Signature::Str | Signature::ObjectPath => self.number()? + 1,
            Signature::Signature => self.take(1)?[0] as usize + 1,
            // The length of an array is in bytes, and leaves out the padding before its first item.
            Signature::Array(item) => {
                let len = self.number()?;
                self.align(alignment(item.signature()))?;
                len
            }
            Signature::Dict { .. } => {
                let len = self.number()?;
                self.align(8)?;
                len
            }
            Signature::Structure(fields) => {
                if depth == MAX_DEPTH {
                    return Err(Error::ExcessData);
                }
                for field in fields.iter() {
                    self.value(field, depth + 1)?;
                }
                0
            }
            _ => return Err(Error::InvalidField),
        };
        self.take(len).map(|_| ())
    }
}

fn alignment(signature: &Signature) -> usize {
    match signature {
        Signature::U8 | Signature::Signature | Signature::Variant => 1,
        Signature::I16 | Signature::U16 => 2,
        Signature::I64 | Signature::U64 | Signature::F64 | Signature::Structure(_) => 8,
        _ => 4,
    }
}
