use super::{CONTENT, Error, Kind, MAX_SEGMENTS, MAX_SYMBOL_BYTES, MAX_TEXT_BYTES, Mapping, Vocab};
use std::sync::atomic::{AtomicBool, Ordering};

const SPACE: char = '▁';

/// A token owns exactly the part of the source between these two boundaries.
/// Several normalized bytes can have the same boundary.
#[derive(Debug, PartialEq)]
pub(super) struct Token {
    pub id: u32,
    pub start: u32,
    pub end: u32,
}

impl Mapping {
    fn prefix<'a>(&'a self, input: &'a str) -> Result<(&'a str, usize), Error> {
        let mut base = Self::base(0, self.units[0]);
        let mut best = None;
        for (i, byte) in input.bytes().enumerate() {
            let node = base ^ byte as usize;
            // Every possible XOR and leaf offset was checked while loading.
            let unit = self.units[node];
            if unit & 0x8000_00ff != byte as u32 {
                break;
            }
            if i >= MAX_SYMBOL_BYTES {
                return Err(Error::Corrupt("SPM charsmap depth"));
            }
            base = Self::base(node, unit);
            if unit & 0x100 != 0 {
                best = Some(((self.units[base] & 0x7fff_ffff) as usize, i + 1));
            }
        }
        if let Some((at, consumed)) = best {
            if !input.is_char_boundary(consumed) {
                return Err(Error::Corrupt("SPM charsmap UTF-8 boundary"));
            }
            let (replacement, _) = self.replacements[at..]
                .split_once('\0')
                .ok_or(Error::Corrupt("SPM charsmap terminator"))?;
            return Ok((replacement, consumed));
        }
        let size = input
            .chars()
            .next()
            .ok_or(Error::Corrupt("empty SPM prefix"))?
            .len_utf8();
        Ok((&input[..size], size))
    }
}

#[derive(Clone, Copy)]
struct Path {
    score: f32,
    id: u32,
    prev: u32,
}

impl Path {
    fn update(&mut self, score: f64, id: u32, prev: usize) -> Result<(), Error> {
        if !(score as f32).is_finite() {
            return Err(Error::Corrupt("SPM path score"));
        }
        if score > f64::from(self.score) {
            *self = Path {
                score: score as f32,
                id,
                prev: prev as u32,
            };
        }
        Ok(())
    }
}

impl Vocab {
    #[cfg(test)]
    pub(super) fn normalize(&self, text: &str) -> Result<(String, Vec<u32>), Error> {
        self.normalize_cancellable(text, &AtomicBool::new(false))
    }

    pub(super) fn normalize_cancellable(
        &self,
        text: &str,
        cancelled: &AtomicBool,
    ) -> Result<(String, Vec<u32>), Error> {
        let mut output = String::new();
        output
            .try_reserve_exact(text.len())
            .map_err(|_| Error::ResourceLimit("normalized sentence bytes"))?;
        let mut origins = Vec::new();
        origins
            .try_reserve_exact(text.len() + 1)
            .map_err(|_| Error::ResourceLimit("normalized sentence origins"))?;
        let mut cursor = 0;
        let mut first = true;
        let mut previous_space = true;
        let mut steps = 0usize;
        while cursor < text.len() {
            steps += 1;
            if steps.is_multiple_of(4096) && cancelled.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let rest = &text[cursor..];
            let user = self
                .users
                .iter()
                .map(|&id| self.symbol(id))
                .filter(|s| rest.starts_with(*s))
                .max_by_key(|s| s.len());
            let (piece, consumed) = match user {
                Some(name) => (name, name.len()),
                None => self.normalization.prefix(rest)?,
            };
            if first && piece == " " {
                cursor += consumed;
                continue;
            }
            if first {
                output.push(SPACE);
                first = false;
            }
            let piece = if previous_space {
                piece.trim_start_matches(' ')
            } else {
                piece
            };
            if !piece.is_empty() {
                if output.len().saturating_add(piece.len() * 3)
                    > MAX_TEXT_BYTES + 3 * MAX_SYMBOL_BYTES
                    && output.len()
                        + piece
                            .chars()
                            .map(|c| if c == ' ' { 3 } else { c.len_utf8() })
                            .sum::<usize>()
                        > MAX_TEXT_BYTES
                {
                    return Err(Error::ResourceLimit("normalized sentence bytes"));
                }
                output.extend(piece.chars().map(|c| if c == ' ' { SPACE } else { c }));
                previous_space = piece.ends_with(' ');
            }
            if output.len() > MAX_TEXT_BYTES {
                return Err(Error::ResourceLimit("normalized sentence bytes"));
            }
            if origins.capacity() < output.len() + 1 {
                origins
                    .try_reserve(output.len() + 1 - origins.len())
                    .map_err(|_| Error::ResourceLimit("normalized sentence origins"))?;
            }
            origins.resize(output.len(), cursor as u32);
            cursor += consumed;
        }
        while output.ends_with(SPACE) {
            output.pop();
            cursor = origins[output.len()] as usize;
            origins.truncate(output.len());
        }
        origins.push(cursor as u32);
        Ok((output, origins))
    }

    fn best_path(&self, normalized: &str, cancelled: &AtomicBool) -> Result<Vec<Path>, Error> {
        let len = normalized
            .len()
            .checked_add(1)
            .ok_or(Error::ResourceLimit("SPM lattice"))?;
        let mut paths = Vec::new();
        paths
            .try_reserve_exact(len)
            .map_err(|_| Error::ResourceLimit("SPM lattice"))?;
        paths.resize(
            len,
            Path {
                score: f32::NEG_INFINITY,
                id: 0,
                prev: 0,
            },
        );
        paths[0].score = 0.0;
        for (step, (start, ch)) in normalized.char_indices().enumerate() {
            if step.is_multiple_of(4096) && cancelled.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let mut choices = self.sorted.as_slice();
            let score = paths[start].score;
            let mut single = false;
            // Descend through equal-prefix runs in the sorted ID index. After
            // visiting a terminal, remove it before consulting the next byte.
            for (pos, byte) in normalized[start..].bytes().enumerate() {
                let at = |&id: &u32| self.symbol(id).as_bytes()[pos];
                choices = &choices[choices.partition_point(|id| at(id) < byte)..];
                choices = &choices[..choices.partition_point(|id| at(id) == byte)];
                let Some((&id, longer)) = choices.split_first() else {
                    break;
                };
                let len = pos + 1;
                if self.symbol(id).len() == len {
                    let piece = &self.pieces[id as usize];
                    // The native ternary promotes BOTH branches to double via
                    // the user-symbol bonus. Round only after comparing paths.
                    let weight = if piece.kind == Kind::User {
                        f64::from(len as f32 * self.max_score) - 0.1
                    } else {
                        f64::from(piece.score)
                    };
                    paths[start + len].update(f64::from(score) + weight, id, start)?;
                    single |= len == ch.len_utf8();
                    choices = longer;
                    if choices.is_empty() {
                        break;
                    }
                }
            }
            if !single {
                paths[start + ch.len_utf8()].update(
                    f64::from(score + self.unk_score),
                    self.unk,
                    start,
                )?;
            }
        }
        Ok(paths)
    }

    #[cfg(test)]
    pub(super) fn encode(&self, text: &str) -> Result<Vec<Token>, Error> {
        self.encode_cancellable(text, &AtomicBool::new(false))
    }

    pub(super) fn encode_cancellable(
        &self,
        text: &str,
        cancelled: &AtomicBool,
    ) -> Result<Vec<Token>, Error> {
        let (normalized, origins) = self.normalize_cancellable(text, cancelled)?;
        let paths = self.best_path(&normalized, cancelled)?;
        let mut out: Vec<Token> = Vec::new();
        let mut cursor = normalized.len();
        while cursor != 0 {
            let path = paths[cursor];
            let prev = path.prev as usize;
            let start = origins[prev];
            let end = origins[cursor];
            if path.id == self.unk
                && let Some(ids) = &self.byte_ids
            {
                // Walking backwards: only the last byte owns the source span.
                for (i, &b) in normalized.as_bytes()[prev..cursor].iter().rev().enumerate() {
                    out.try_reserve(1)
                        .map_err(|_| Error::ResourceLimit("SPM tokens"))?;
                    out.push(Token {
                        id: ids[b as usize],
                        start,
                        end: if i == 0 { end } else { start },
                    });
                }
            } else if path.id == self.unk
                && let Some(last) = out.last_mut()
                && last.id == self.unk
            {
                last.start = start;
            } else {
                out.try_reserve(1)
                    .map_err(|_| Error::ResourceLimit("SPM tokens"))?;
                out.push(Token {
                    id: path.id,
                    start,
                    end,
                });
            }
            if out.len() > MAX_SEGMENTS * CONTENT {
                return Err(Error::ResourceLimit("SPM token count"));
            }
            cursor = prev;
        }
        out.reverse();
        Ok(out)
    }

    pub(crate) fn decode(&self, ids: &[u32]) -> Result<String, Error> {
        let mut output = String::new();
        let mut bytes = Vec::new();
        for &id in ids {
            let piece = self
                .pieces
                .get(id as usize)
                .ok_or(Error::Corrupt("target token ID"))?;
            if let Kind::Byte(b) = piece.kind {
                bytes.push(b);
                continue;
            }
            flush_bytes(&mut output, &bytes);
            bytes.clear();
            match piece.kind {
                Kind::Control => {}
                Kind::Unknown => output.push_str(&self.unk_surface),
                _ => {
                    let mut symbol = self.symbol(id);
                    if output.is_empty()
                        && let Some(rest) = symbol.strip_prefix(SPACE)
                    {
                        symbol = rest;
                    }
                    output.extend(symbol.chars().map(|c| if c == SPACE { ' ' } else { c }));
                }
            }
        }
        flush_bytes(&mut output, &bytes);
        Ok(output)
    }
}

// SentencePiece emits one replacement per invalid byte, including an
// incomplete multi-byte sequence cut by the generation limit.
fn flush_bytes(output: &mut String, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        match std::str::from_utf8(bytes) {
            Ok(s) => {
                output.push_str(s);
                break;
            }
            Err(e) => {
                let n = e.valid_up_to();
                if let Ok(valid) = std::str::from_utf8(&bytes[..n]) {
                    output.push_str(valid);
                }
                output.push(char::REPLACEMENT_CHARACTER);
                bytes = &bytes[n + 1..];
            }
        }
    }
}
