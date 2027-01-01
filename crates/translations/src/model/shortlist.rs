use crate::Error;

const MAGIC: u64 = 0xf11a_48d5_0134_17f5;
const HEADER_SIZE: usize = 6 * 8;

pub(crate) struct Shortlist {
    pub first: usize,
    pub best: usize,
    pub offsets: Vec<usize>,
    pub ids: Vec<u32>,
}

// Marian hashMem starts at firstNum and covers whole little-endian u64s.
// An odd trailing u32 (e.g. da-en) is still checked as an ID below.
fn update(seed: u64, payload: &[u8]) -> u64 {
    payload.as_chunks::<8>().0.iter().fold(seed, |seed, &word| {
        seed ^ u64::from_le_bytes(word)
            .wrapping_add(0x9e37_79b9)
            .wrapping_add(seed << 6)
            .wrapping_add(seed >> 2)
    })
}

impl Shortlist {
    pub(crate) fn parse(bytes: &[u8], source: usize, target: usize) -> Result<Self, Error> {
        Self::read(bytes, bytes.len(), source, target)
    }

    pub(super) fn read(
        mut file: impl std::io::Read,
        size: usize,
        source: usize,
        target: usize,
    ) -> Result<Self, Error> {
        let io = |e: std::io::Error| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                Error::Corrupt("shortlist length")
            } else {
                Error::Io("shortlist", e)
            }
        };
        if size < HEADER_SIZE {
            return Err(Error::Corrupt("shortlist header"));
        }
        let mut header = [0; HEADER_SIZE];
        file.read_exact(&mut header).map_err(io)?;
        let [magic, expected, first, best, count, len] = header
            .as_chunks::<8>()
            .0
            .first_chunk::<6>()
            .unwrap()
            .map(u64::from_le_bytes);
        if magic != MAGIC {
            return Err(Error::Corrupt("shortlist magic"));
        }
        if first > target as u64 || best > target as u64 {
            return Err(Error::Corrupt("shortlist first/best"));
        }
        if count.checked_sub(1) != Some(source as u64) {
            return Err(Error::Corrupt("shortlist offset count"));
        }
        let offset_bytes = usize::try_from(count)
            .ok()
            .and_then(|n| n.checked_mul(8))
            .ok_or(Error::Corrupt("shortlist offset size"))?;
        if len
            .checked_mul(4)
            .and_then(|n| n.checked_add((HEADER_SIZE + offset_bytes) as u64))
            != Some(size as u64)
        {
            return Err(Error::Corrupt("shortlist length"));
        }

        // Both boundaries are aligned to u64. Only the final ID may occupy
        // a half word. Hash complete words exactly as Marian does.
        let mut hash = update(0, &header[16..]);
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(32 * 1024)
            .map_err(|_| Error::ResourceLimit("shortlist buffer"))?;
        buffer.resize(32 * 1024, 0);
        let mut rows = Vec::new();
        rows.try_reserve_exact(count as usize)
            .map_err(|_| Error::ResourceLimit("shortlist offsets"))?;
        let mut previous = 0;
        let mut invalid = None;
        for at in (0..offset_bytes).step_by(buffer.len()) {
            let n = (offset_bytes - at).min(buffer.len());
            let block = &mut buffer[..n];
            file.read_exact(block).map_err(io)?;
            hash = update(hash, block);
            for &word in block.as_chunks::<8>().0 {
                let offset = u64::from_le_bytes(word);
                if offset > len || offset < previous || offset - previous > best {
                    invalid = Some("shortlist row bounds");
                }
                rows.push(offset as usize);
                previous = offset;
            }
        }
        if rows.first() != Some(&0) || previous != len {
            invalid = Some("shortlist endpoints");
        }

        let mut words = Vec::new();
        words
            .try_reserve_exact(len as usize)
            .map_err(|_| Error::ResourceLimit("shortlist target IDs"))?;
        for at in (0..len as usize * 4).step_by(buffer.len()) {
            let n = (len as usize * 4 - at).min(buffer.len());
            let block = &mut buffer[..n];
            file.read_exact(block).map_err(io)?;
            hash = update(hash, block);
            for &word in block.as_chunks::<4>().0 {
                let id = u32::from_le_bytes(word);
                if id as usize >= target {
                    invalid = Some("shortlist target ID");
                }
                words.push(id);
            }
        }
        loop {
            match file.read(&mut buffer[..1]) {
                Ok(0) => break,
                Ok(_) => return Err(Error::Corrupt("shortlist length")),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(io(e)),
            }
        }
        if hash != expected {
            return Err(Error::Corrupt("shortlist checksum"));
        }
        if let Some(reason) = invalid {
            return Err(Error::Corrupt(reason));
        }
        Ok(Self {
            first: first as usize,
            best: best as usize,
            offsets: rows,
            ids: words,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        [MAGIC, 0xd873_5265_d85b_f1b8, 2, 2, 4, 3, 0, 2, 2, 3]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .chain([1, 3, 0].into_iter().flat_map(u32::to_le_bytes))
            .collect()
    }

    #[test]
    fn regression_interrupted_trailing_byte_probe() {
        struct InterruptedOnce<'a>(&'a [u8], bool);
        impl std::io::Read for InterruptedOnce<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if buf.len() == 1 && !self.1 {
                    self.1 = true;
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                self.0.read(buf)
            }
        }
        let mut data = sample();
        let len = data.len();
        Shortlist::read(InterruptedOnce(&data, false), len, 3, 4).unwrap();
        data.push(0);
        assert!(matches!(
            Shortlist::read(InterruptedOnce(&data, false), len, 3, 4),
            Err(Error::Corrupt("shortlist length"))
        ));
    }

    #[test]
    fn accepts_empty_row_and_odd_id_count() {
        let bytes = sample();
        let table = Shortlist::parse(&bytes, 3, 4).unwrap();
        assert_eq!((table.first, table.best), (2, 2));
        assert_eq!(table.offsets, [0, 2, 2, 3]);
        assert_eq!(table.ids, [1, 3, 0]);
    }

    #[test]
    fn rejects_truncation_trailing_data_and_checksum_mismatch() {
        let mut bytes = sample();
        for n in 0..bytes.len() {
            assert!(Shortlist::parse(&bytes[..n], 3, 4).is_err());
        }
        bytes.push(1);
        assert!(Shortlist::parse(&bytes, 3, 4).is_err());
        bytes.pop();
        bytes[HEADER_SIZE + 32] ^= 1;
        assert!(matches!(
            Shortlist::parse(&bytes, 3, 4),
            Err(Error::Corrupt("shortlist checksum"))
        ));
    }

    #[test]
    fn checks_bounds_even_with_valid_checksum() {
        for (word, value) in [
            (0, 0),
            (2, 5),
            (3, 1),
            (4, u64::MAX),
            (5, u64::MAX),
            (6, 1),
            (8, 1),
            (8, 4),
            (9, 2),
            (10, 4),
        ] {
            let mut bytes = sample();
            bytes[word * 8..][..8].copy_from_slice(&value.to_le_bytes());
            let expected = update(0, &bytes[16..]);
            bytes[8..16].copy_from_slice(&expected.to_le_bytes());
            assert!(Shortlist::parse(&bytes, 3, 4).is_err(), "word {word}");
        }
        let mut bytes = sample();
        *bytes.last_mut().unwrap() = 1;
        assert!(matches!(
            Shortlist::parse(&bytes, 3, 4),
            Err(Error::Corrupt("shortlist target ID"))
        ));
    }
}
