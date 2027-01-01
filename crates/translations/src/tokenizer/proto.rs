//! Minimal reader for the non-recursive subset of SentencePiece ModelProto.
//! Unknown fields are consumed by wire type without allocating their contents.
use crate::Error;

pub(super) struct Fields<'a>(pub &'a [u8]);

#[derive(Clone, Copy)]
pub(super) enum Value<'a> {
    UInt(u64),
    Bytes(&'a [u8]),
    Fixed32([u8; 4]),
    Fixed64,
}

impl<'a> Fields<'a> {
    fn number(&mut self) -> Result<u64, Error> {
        let mut number = 0;
        for shift in (0..=63).step_by(7) {
            let (&b, rest) = self.0.split_first().ok_or(Error::Corrupt("SPM varint"))?;
            self.0 = rest;
            if shift == 63 && b > 1 {
                return Err(Error::Corrupt("SPM varint overflow"));
            }
            number |= ((b & 127) as u64) << shift;
            if b < 128 {
                return Ok(number);
            }
        }
        Err(Error::Corrupt("SPM varint"))
    }

    pub(super) fn next(&mut self) -> Result<Option<(u32, Value<'a>)>, Error> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let key = self.number()?;
        if !(8..=u32::MAX as u64).contains(&key) {
            return Err(Error::Corrupt("SPM field key"));
        }
        let value = match key & 7 {
            0 => Value::UInt(self.number()?),
            1 => {
                self.0 = self.0.get(8..).ok_or(Error::Corrupt("SPM fixed64"))?;
                Value::Fixed64
            }
            2 => {
                let size =
                    usize::try_from(self.number()?).map_err(|_| Error::Corrupt("SPM length"))?;
                let (b, rest) = self
                    .0
                    .split_at_checked(size)
                    .ok_or(Error::Corrupt("SPM length"))?;
                self.0 = rest;
                Value::Bytes(b)
            }
            5 => {
                let (b, rest) = self
                    .0
                    .split_first_chunk()
                    .ok_or(Error::Corrupt("SPM fixed32"))?;
                self.0 = rest;
                Value::Fixed32(*b)
            }
            _ => return Err(Error::Corrupt("SPM wire type")),
        };
        Ok(Some(((key >> 3) as u32, value)))
    }
}

impl<'a> Value<'a> {
    pub(super) fn uint(self) -> Result<u64, Error> {
        match self {
            Self::UInt(v) => Ok(v),
            _ => Err(Error::Corrupt("SPM integer")),
        }
    }
    pub(super) fn bytes(self) -> Result<&'a [u8], Error> {
        match self {
            Self::Bytes(b) => Ok(b),
            _ => Err(Error::Corrupt("SPM bytes")),
        }
    }
    pub(super) fn text(self) -> Result<&'a str, Error> {
        std::str::from_utf8(self.bytes()?).map_err(|_| Error::Corrupt("SPM UTF-8"))
    }
    pub(super) fn score(self) -> Result<f32, Error> {
        match self {
            Self::Fixed32(b) => Ok(f32::from_le_bytes(b)),
            _ => Err(Error::Corrupt("SPM score")),
        }
    }
}
