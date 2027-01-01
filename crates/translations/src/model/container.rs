use crate::Error::{self, Corrupt, ResourceLimit, Unsupported};
use std::{collections::HashMap, sync::Arc};

const INT8: usize = 16641;
const FLOAT: usize = 1028;
const TEXT: usize = 257;

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .ok_or(Corrupt("truncated model"))?;
        self.0 = rest;
        Ok(head)
    }
    fn size(&mut self) -> Result<usize, Error> {
        usize::try_from(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
            .map_err(|_| ResourceLimit("model field"))
    }
}

struct Entry<'a> {
    ty: usize,
    shape: Vec<usize>,
    bytes: &'a [u8],
}
pub(super) struct Container<'a> {
    owner: &'a Arc<super::Weights>,
    entries: HashMap<&'a str, Entry<'a>>,
    pub parameters: usize,
    pub offset: usize,
    pub ints: usize,
    pub floats: usize,
}

impl<'a> Container<'a> {
    pub fn parse(input: &'a Arc<super::Weights>) -> Result<Self, Error> {
        let mut read = Reader(input);
        if read.size()? != 1 {
            return Err(Unsupported("container version"));
        }
        let count = read.size()?;
        if !(1..=1024).contains(&count) {
            return Err(ResourceLimit("entry count"));
        }
        let mut headers = Vec::with_capacity(count);
        for _ in 0..count {
            let (len, ty, rank, size) = (read.size()?, read.size()?, read.size()?, read.size()?);
            if !(2..=256).contains(&len) || !(1..=2).contains(&rank) {
                return Err(Corrupt("weight name length or rank"));
            }
            headers.push((len, ty, rank, size));
        }
        let mut names = Vec::with_capacity(count);
        for &(len, ..) in &headers {
            let name = std::ffi::CStr::from_bytes_with_nul(read.take(len)?)
                .ok()
                .and_then(|n| n.to_str().ok())
                .ok_or(Corrupt("weight name"))?;
            names.push(name);
        }
        let mut shapes = Vec::with_capacity(count);
        for &(_, _, rank, _) in &headers {
            let mut shape = Vec::with_capacity(rank);
            for _ in 0..rank {
                let dim = i32::from_le_bytes(read.take(4)?.try_into().unwrap());
                if dim <= 0 {
                    return Err(Corrupt("weight dimension"));
                }
                shape.push(dim as usize);
            }
            shapes.push(shape);
        }
        let pad = read.size()?;
        read.take(pad)?;
        let offset = input.len() - read.0.len();
        let mut this = Self {
            owner: input,
            entries: HashMap::with_capacity(count),
            parameters: 0,
            offset,
            ints: 0,
            floats: 0,
        };
        for ((name, shape), (_, ty, _, size)) in names.into_iter().zip(shapes).zip(headers) {
            let elements = shape
                .iter()
                .try_fold(1usize, |p, &d| p.checked_mul(d))
                .ok_or(Corrupt("weight dimensions"))?;
            let useful = match ty {
                INT8 => {
                    this.ints += 1;
                    elements.checked_add(4)
                }
                FLOAT => {
                    this.floats += 1;
                    elements.checked_mul(4)
                }
                TEXT if name == "special:model.yml" && size == elements && size <= 16384 => {
                    Some(elements)
                }
                _ => return Err(Unsupported("weight type or config length")),
            }
            .ok_or(Corrupt("weight size"))?;
            if useful > size || size - useful > 255 {
                return Err(Corrupt("weight length"));
            }
            if ty != TEXT {
                this.parameters = this
                    .parameters
                    .checked_add(elements)
                    .ok_or(Corrupt("parameter count"))?;
            }
            let bytes = &read.take(size)?[..useful];
            if this
                .entries
                .insert(name, Entry { ty, shape, bytes })
                .is_some()
            {
                return Err(Corrupt("duplicate weight"));
            }
        }
        if !read.0.is_empty() {
            return Err(Corrupt("trailing model bytes"));
        }
        Ok(this)
    }

    pub fn config(&mut self) -> Result<&'a str, Error> {
        let e = self
            .entries
            .remove("special:model.yml")
            .ok_or(Corrupt("missing config"))?;
        if e.ty != TEXT || e.shape.len() != 1 {
            return Err(Corrupt("config type"));
        }
        std::ffi::CStr::from_bytes_with_nul(e.bytes)
            .ok()
            .and_then(|s| s.to_str().ok())
            .ok_or(Corrupt("model config"))
    }
    fn weight(&mut self, name: &str, k: usize, n: usize, ty: usize) -> Result<&'a [u8], Error> {
        let e = self.entries.remove(name).ok_or(Corrupt("missing weight"))?;
        if e.shape != [k, n] || e.ty != ty {
            return Err(Corrupt("weight shape or type"));
        }
        Ok(e.bytes)
    }
    pub fn matrix(&mut self, name: &str, k: usize, n: usize) -> Result<super::Matrix, Error> {
        let raw = self.weight(name, k, n, INT8)?;
        let scale = positive(f32::from_le_bytes(raw[k * n..].try_into().unwrap()))?;
        let start = raw.as_ptr().addr() - self.owner.as_ptr().addr();
        let data = super::Storage::Model(Arc::clone(self.owner), start..start + k * n);
        Ok(super::Matrix { data, k, n, scale })
    }
    pub fn floats(&mut self, name: &str, n: usize) -> Result<Box<[f32]>, Error> {
        let raw = self.weight(name, 1, n, FLOAT)?;
        let data: Box<[_]> = raw
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect();
        if !data.iter().all(|v| v.is_finite()) {
            return Err(Corrupt("non-finite weight"));
        }
        Ok(data)
    }
    pub fn alpha(&mut self, name: &str) -> Result<f32, Error> {
        let key = format!("{name}_QuantMultA");
        match self.entries.get(key.as_str()).map(|e| e.ty) {
            Some(INT8) => {
                let m = self.matrix(&key, 1, 1)?;
                positive(m.data[0] as f32 * m.scale.recip())
            }
            Some(FLOAT) => positive(self.floats(&key, 1)?[0]),
            Some(_) => Err(Corrupt("weight shape or type")),
            None => Err(Corrupt("missing weight")),
        }
    }
    pub fn finish(self) -> Result<(), Error> {
        if !self.entries.is_empty() {
            return Err(Unsupported("unbound weights"));
        }
        Ok(())
    }
}
fn positive(x: f32) -> Result<f32, Error> {
    if !x.is_finite() || x <= 0. || !x.recip().is_finite() {
        return Err(Corrupt("quantization multiplier"));
    }
    Ok(x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Weights::Owned;
    fn tiny() -> Vec<u8> {
        let mut b = Vec::new();
        for n in [1u64, 1, 2, INT8 as u64, 2, 5] {
            b.extend(n.to_le_bytes())
        }
        b.extend(b"W\0");
        for n in [1i32, 1, 0, 0] {
            b.extend(n.to_le_bytes())
        }
        b.push(120);
        b.extend(3f32.to_le_bytes());
        b
    }
    #[test]
    fn truncated_or_invalid() {
        let b = tiny();
        assert_eq!(
            Container::parse(&Arc::new(Owned(b.clone())))
                .unwrap()
                .matrix("W", 1, 1)
                .unwrap()
                .scale,
            3.
        );
        for n in 0..b.len() {
            assert!(Container::parse(&Arc::new(Owned(b[..n].to_vec()))).is_err())
        }
        for i in [0, 8, 16, 24, 32, 40, 49, 50, 54, 58] {
            let mut bad = b.clone();
            bad[i..i + 8].fill(255);
            assert!(Container::parse(&Arc::new(Owned(bad))).is_err());
        }
        for x in [0., -1., f32::NAN, f32::INFINITY] {
            let mut bad = b.clone();
            bad[b.len() - 4..].copy_from_slice(&x.to_le_bytes());
            assert!(
                Container::parse(&Arc::new(Owned(bad)))
                    .unwrap()
                    .matrix("W", 1, 1)
                    .is_err()
            );
        }
    }
}
