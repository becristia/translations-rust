//! SentencePiece Unigram vocabulary and UTF-8 text processing.
mod codec;
mod proto;
pub(crate) mod rewrap;
mod split;
#[cfg(test)]
mod tests;

use crate::Error;
use proto::Fields;
#[cfg(test)]
use split::segments;
pub(crate) use split::{Segment, join, segments_cancellable};

const MAX_VOCAB_BYTES: usize = 8 * 1024 * 1024;
const MAX_PIECES: usize = 65_536;
const MAX_SYMBOL_BYTES: usize = 256;
pub(crate) const MAX_TEXT_BYTES: usize = 1 << 20;
pub(crate) const MAX_SEGMENTS: usize = 4096;
pub(crate) const MAX_SOURCE_TOKENS: usize = 128;
pub(crate) const MAX_PIVOT_TOKENS: usize = 160;
const CONTENT: usize = MAX_SOURCE_TOKENS - 1;

/// Scores and string ends are stored in ID order. A single pool avoids a
/// separate allocation per string, especially for the two-vocabulary model.
pub(crate) struct Vocab {
    text: String,
    pieces: Vec<Piece>,
    sorted: Vec<u32>,
    users: Vec<u32>,
    byte_ids: Option<Box<[u32; 256]>>,
    normalization: Mapping,
    unk_surface: String,
    unk_score: f32,
    max_score: f32,
    pub(crate) eos: u32,
    pub(crate) unk: u32,
}

struct Piece {
    end: u32,
    score: f32,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Normal,
    Unknown,
    Control,
    User,
    Unused,
    Byte(u8),
}

struct Mapping {
    units: Vec<u32>,
    replacements: String,
}

impl Mapping {
    fn parse(spec: &[u8]) -> Result<Self, Error> {
        let mut fields = Fields(spec);
        let mut blob = None;
        let mut name = "";
        while let Some((n, v)) = fields.next()? {
            match n {
                1 => name = v.text()?,
                2 => blob = Some(v.bytes()?),
                3..=5 if v.uint()? != 1 => return Err(Error::Unsupported("SPM whitespace")),
                7 | 8 if v.uint()? != 0 => return Err(Error::Unsupported("SPM case")),
                _ => {}
            }
        }
        // Both exports carry the actual rules in precompiled_charsmap.
        if !matches!(name, "nmt_nfkc" | "user_defined") {
            return Err(Error::Unsupported("SPM normalizer"));
        }
        let err = Error::Corrupt("SPM charsmap");
        let Some((size, data)) = blob.and_then(|b| b.split_first_chunk::<4>()) else {
            return Err(err);
        };
        let len = u32::from_le_bytes(*size) as usize;
        if len == 0 || !len.is_multiple_of(1024) || len >= data.len() {
            return Err(err);
        }
        let (units, values) = data.split_at(len);
        let units = units
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect();
        let replacements = std::str::from_utf8(values)
            .map_err(|_| Error::Corrupt("SPM charsmap UTF-8"))?
            .to_owned();
        Ok(Self {
            units,
            replacements,
        })
    }

    // Darts double-array trie: the high bit distinguishes value units.
    // An internal node's displaced base is XOR-ed with the next input byte.
    fn base(index: usize, unit: u32) -> usize {
        let shift = if unit & 0x200 == 0 { 0 } else { 8 };
        index ^ ((unit >> 10) as usize) << shift
    }

    fn validate(&self) -> Result<(), Error> {
        if !self.replacements.ends_with('\0')
            || self
                .replacements
                .split('\0')
                .any(|s| s.len() > MAX_SYMBOL_BYTES)
            || self.units[0] & 0x8000_01ff != 0
        {
            return Err(Error::Corrupt("SPM charsmap root or values"));
        }
        for (i, &unit) in self.units.iter().enumerate() {
            if unit >> 31 != 0 {
                let at = (unit & 0x7fff_ffff) as usize;
                if at >= self.replacements.len()
                    || (at > 0 && self.replacements.as_bytes()[at - 1] != 0)
                {
                    return Err(Error::Corrupt("SPM charsmap value offset"));
                }
            } else {
                let base = Self::base(i, unit);
                if base | 255 >= self.units.len()
                    || (unit & 0x100 != 0 && self.units[base] >> 31 == 0)
                {
                    return Err(Error::Corrupt("SPM charsmap node"));
                }
            }
        }
        Ok(())
    }
}

impl Vocab {
    pub(crate) fn len(&self) -> usize {
        self.pieces.len()
    }

    pub(crate) fn parse(bytes: Vec<u8>) -> Result<Self, Error> {
        if bytes.len() > MAX_VOCAB_BYTES {
            return Err(Error::ResourceLimit("SPM bytes"));
        }
        let mut fields = Fields(&bytes);
        let mut text = String::new();
        let mut pieces = Vec::new();
        let mut trainer = None;
        let mut normalizer = None;
        while let Some((n, v)) = fields.next()? {
            match n {
                1 => {
                    if pieces.len() >= MAX_PIECES {
                        return Err(Error::ResourceLimit("SPM vocabulary size"));
                    }
                    pieces.push(Piece::parse(v.bytes()?, &mut text)?);
                }
                2 if trainer.is_none() => trainer = Some(v.bytes()?),
                3 if normalizer.is_none() => normalizer = Some(v.bytes()?),
                2 | 3 => return Err(Error::Corrupt("duplicate SPM configuration")),
                5 => return Err(Error::Unsupported("SPM denormalizer")),
                _ => {}
            }
        }
        let mut fields = Fields(trainer.ok_or(Error::Corrupt("SPM TrainerSpec"))?);
        let (mut unk, mut eos) = (0, 2);
        let (mut unk_name, mut eos_name) = ("<unk>", "</s>");
        let mut unk_surface = " ⁇ ";
        let mut fallback = false;
        while let Some((n, v)) = fields.next()? {
            match n {
                3 if v.uint()? != 1 => return Err(Error::Unsupported("SPM model type")),
                4 if v.uint()? != pieces.len() as u64 => {
                    return Err(Error::Corrupt("SPM vocab_size"));
                }
                24 if v.uint()? != 0 => return Err(Error::Unsupported("SPM whitespace suffix")),
                35 => {
                    fallback = match v.uint()? {
                        0 => false,
                        1 => true,
                        _ => return Err(Error::Corrupt("SPM byte_fallback")),
                    }
                }
                40 => unk = v.uint()?,
                42 => eos = v.uint()?,
                44 => {
                    unk_surface = v.text()?;
                    if unk_surface.len() > MAX_SYMBOL_BYTES {
                        return Err(Error::ResourceLimit("SPM unk_surface"));
                    }
                }
                45 => unk_name = v.text()?,
                47 => eos_name = v.text()?,
                _ => {}
            }
        }
        if eos >= pieces.len() as u64 || unk >= pieces.len() as u64 || unk == eos {
            return Err(Error::Corrupt("SPM EOS/UNK IDs"));
        }
        let normalization =
            Mapping::parse(normalizer.ok_or(Error::Corrupt("SPM NormalizerSpec"))?)?;
        let mut vocab = Self {
            text,
            pieces,
            normalization,
            sorted: Vec::new(),
            users: Vec::new(),
            byte_ids: fallback.then(|| Box::new([u32::MAX; 256])),
            unk_surface: unk_surface.to_owned(),
            unk_score: f32::MAX,
            max_score: f32::MIN_POSITIVE,
            eos: eos as u32,
            unk: unk as u32,
        };
        vocab.index(unk_name, eos_name)?;
        Ok(vocab)
    }

    fn symbol(&self, id: u32) -> &str {
        let i = id as usize;
        let start = if i == 0 { 0 } else { self.pieces[i - 1].end };
        &self.text[start as usize..self.pieces[i].end as usize]
    }

    fn index(&mut self, unk_name: &str, eos_name: &str) -> Result<(), Error> {
        self.normalization.validate()?;
        if self.unk_surface.contains('\0') {
            return Err(Error::Corrupt("SPM unk_surface"));
        }
        if self.pieces[self.eos as usize].kind != Kind::Control
            || self.pieces[self.unk as usize].kind != Kind::Unknown
            || self.symbol(self.unk) != unk_name
            || self.symbol(self.eos) != eos_name
        {
            return Err(Error::Corrupt("SPM EOS/UNK pieces"));
        }

        let mut ids: Vec<u32> = (0..self.len() as u32).collect();
        ids.sort_unstable_by_key(|&id| self.symbol(id));
        if ids
            .windows(2)
            .any(|w| self.symbol(w[0]) == self.symbol(w[1]))
        {
            return Err(Error::Corrupt("duplicate SPM piece"));
        }
        self.sorted.reserve_exact(ids.len());
        for id in ids {
            let piece = &self.pieces[id as usize];
            if !piece.score.is_finite() {
                return Err(Error::Corrupt("SPM piece score"));
            }
            match piece.kind {
                Kind::Byte(b) => {
                    let ids = self
                        .byte_ids
                        .as_mut()
                        .ok_or(Error::Corrupt("unexpected SPM byte"))?;
                    ids[b as usize] = id;
                }
                Kind::Unknown if id != self.unk => return Err(Error::Corrupt("duplicate SPM UNK")),
                Kind::User => {
                    if self.users.len() == 64 {
                        return Err(Error::ResourceLimit("SPM user symbols"));
                    }
                    self.users.push(id);
                    self.sorted.push(id);
                }
                Kind::Normal => {
                    self.unk_score = self.unk_score.min(piece.score);
                    self.max_score = self.max_score.max(piece.score);
                    self.sorted.push(id);
                }
                _ => {}
            }
        }
        if self
            .byte_ids
            .as_ref()
            .is_some_and(|ids| ids.contains(&u32::MAX))
        {
            return Err(Error::Corrupt("incomplete SPM byte fallback"));
        }
        if self.sorted.len() == self.users.len() {
            return Err(Error::Corrupt("SPM has no regular pieces"));
        }
        self.unk_score -= 10.0;
        Ok(())
    }
}

impl Piece {
    fn parse(bytes: &[u8], text: &mut String) -> Result<Self, Error> {
        let mut fields = Fields(bytes);
        let (mut symbol, mut score, mut tag) = ("", 0.0_f32, 1);
        while let Some((n, v)) = fields.next()? {
            match n {
                1 => symbol = v.text()?,
                2 => score = v.score()?,
                3 => tag = v.uint()?,
                _ => {}
            }
        }
        if symbol.is_empty() || symbol.contains('\0') {
            return Err(Error::Corrupt("SPM piece"));
        }
        if symbol.len() > MAX_SYMBOL_BYTES {
            return Err(Error::ResourceLimit("SPM piece length"));
        }
        let kind = match tag {
            1 => Kind::Normal,
            2 => Kind::Unknown,
            3 => Kind::Control,
            4 => Kind::User,
            5 => Kind::Unused,
            6 => {
                let Some(hex) = symbol.strip_prefix("<0x").and_then(|s| s.strip_suffix('>')) else {
                    return Err(Error::Corrupt("SPM byte name"));
                };
                if hex.len() != 2
                    || !hex
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
                {
                    return Err(Error::Corrupt("SPM byte name"));
                }
                Kind::Byte(u8::from_str_radix(hex, 16).map_err(|_| Error::Corrupt("SPM byte ID"))?)
            }
            _ => return Err(Error::Unsupported("SPM piece type")),
        };
        text.push_str(symbol);
        Ok(Self {
            end: text.len() as u32,
            score,
            kind,
        })
    }
}
