use super::*;
use crate::hash::Hash;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

pub const MAX_CATALOG: usize = 4 << 20;
pub type ContentKey = [u8; 32];
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ModelKey {
    pub direction: Direction,
    pub version: Arc<str>,
    pub content: ContentKey,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Architecture {
    Tiny,
    BaseMemory,
    Base,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channel {
    Unmarked,
    Release,
    Android,
    Desktop,
    Nightly,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileSpec {
    pub role: u8,
    pub bytes: u64,
    pub digest: [u8; 32],
    pub name: Arc<str>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Descriptor {
    pub key: ModelKey,
    pub architecture: Architecture,
    pub channel: Channel,
    pub tier: Tier,
    pub approved: bool,
    pub files: Vec<FileSpec>,
}
impl Descriptor {
    pub fn file_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }
    /// Structural memory estimate derived from verified catalog metadata.
    /// Hosts can override individual content keys with device-calibrated costs.
    pub fn estimated_cost(&self, mapped: bool) -> Cost {
        let weights = self.files.first().map_or(0, |f| f.bytes);
        let shortlist = self.files.get(1).map_or(0, |f| f.bytes);
        let vocab = self
            .files
            .get(2..)
            .into_iter()
            .flatten()
            .fold(0u64, |acc, f| acc.saturating_add(f.bytes));
        let session = match self.architecture {
            Architecture::Tiny => 3 << 20,
            Architecture::BaseMemory => 5 << 20,
            Architecture::Base => 8 << 20,
        };
        let scratch = vocab.max(4 << 20);
        if mapped {
            let resident = shortlist
                .saturating_add(vocab.saturating_mul(2))
                .saturating_add(4 << 20);
            Cost {
                resident,
                loading: resident.saturating_add(scratch),
                session,
                mapped_allowance: weights,
            }
        } else {
            let resident = weights
                .saturating_add(shortlist)
                .saturating_add(vocab.saturating_mul(2))
                .saturating_add(3 << 20);
            Cost {
                resident,
                loading: resident.saturating_add(scratch),
                session,
                mapped_allowance: 0,
            }
        }
    }
    pub fn package(&self) -> String {
        format!(
            "{}-{}--{}",
            self.key.direction.0, self.key.direction.1, self.key.version
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Health {
    Missing,
    Verified,
    Corrupt,
}

/// One host-controlled immutable directory per physical content ID. Reinstallation
/// must use a fresh generation. A clone of the installation remains alive during I/O.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    pub content: ContentKey,
    pub generation: u64,
    pub directory: PathBuf,
    pub health: Health,
}
impl Installation {
    pub fn verified(content: ContentKey, generation: u64, directory: impl Into<PathBuf>) -> Self {
        Self {
            content,
            generation,
            directory: directory.into(),
            health: Health::Verified,
        }
    }
}
pub struct Inventory<'a> {
    pub catalog: &'a [u8],
    pub installed: Vec<Installation>,
}
#[derive(Debug)]
pub struct Catalog {
    pub(super) revision: u64,
    pub(super) models: BTreeMap<ModelKey, Arc<Descriptor>>,
    pub(super) orders: BTreeMap<(Direction, Tier), Vec<ModelKey>>,
}
fn bad() -> Box<Error> {
    error(Code::InvalidCatalog, Stage::Resolve)
}
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (v, t) = self.0.split_at_checked(n).ok_or_else(bad)?;
        self.0 = t;
        Ok(v)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().unwrap())
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn short(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn word(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn long(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn string(&mut self) -> Result<Arc<str>> {
        let n = self.byte()?;
        let s = std::str::from_utf8(self.take(n as usize)?).map_err(|_| bad())?;
        if s.is_empty()
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.+".contains(&b))
            || s == "."
            || s == ".."
        {
            return Err(bad());
        }
        Ok(s.into())
    }
    fn pair(&mut self) -> Result<Direction> {
        let (s, t) = (self.string()?, self.string()?);
        if s == t || normalize(&s).ok() != Some(&s) || normalize(&t).ok() != Some(&t) {
            return Err(bad());
        }
        Ok((s, t))
    }
    fn choice<T: Copy>(&mut self, list: &[T]) -> Result<T> {
        list.get(self.byte()? as usize).copied().ok_or_else(bad)
    }
    fn model(&mut self) -> Result<Descriptor> {
        use Architecture::*;
        use Channel::*;
        let key = ModelKey {
            direction: self.pair()?,
            version: self.string()?,
            content: self.array()?,
        };
        let architecture = self.choice(&[Tiny, BaseMemory, Base])?;
        let channel = self.choice(&[Unmarked, Release, Android, Desktop, Nightly])?;
        let tier = self.choice(&[Tier::Fast, Tier::Balanced, Tier::Quality])?;
        let approved = self.choice(&[false, true])?;
        let start = self.0;
        let roles: &[u8] = match self.byte()? {
            3 => &[0, 1, 2],
            4 => &[0, 1, 3, 4],
            _ => return Err(bad()),
        };
        let mut files = Vec::new();
        for &role in roles {
            let r = self.byte()?;
            let bytes = self.long()?;
            if r != role || bytes == 0 || bytes > ([96, 32, 8, 8, 8][role as usize] << 20) {
                return Err(bad());
            }
            files.push(FileSpec {
                role,
                bytes,
                digest: self.array()?,
                name: Arc::from(""),
            });
        }
        let mut hash = Hash::new();
        hash.update(&start[..start.len() - self.0.len()]);
        if hash.finish() != key.content {
            return Err(bad());
        }
        let mut identifier = None;
        for file in &mut files {
            file.name = self.string()?;
            let (prefix, suffix) = [
                ("model.", ".intgemm.alphas.bin"),
                ("lex.50.50.", ".s2t.bin"),
                ("vocab.", ".spm"),
                ("srcvocab.", ".spm"),
                ("trgvocab.", ".spm"),
            ][file.role as usize];
            let id = file
                .name
                .strip_prefix(prefix)
                .and_then(|n| n.strip_suffix(suffix))
                .ok_or_else(bad)?;
            if id.is_empty() || identifier.is_some_and(|old| old != id) {
                return Err(bad());
            }
            identifier = Some(id);
        }
        Ok(Descriptor {
            key,
            architecture,
            channel,
            tier,
            approved,
            files,
        })
    }
}
impl Catalog {
    pub fn models(&self) -> impl Iterator<Item = &Descriptor> {
        self.models.values().map(AsRef::as_ref)
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if !(56..=MAX_CATALOG).contains(&bytes.len()) {
            return Err(bad());
        }
        let mut r = Reader(bytes);
        if r.take(4)? != b"TRIN"
            || r.short()? != 1
            || r.short()? > 1
            || r.word()? as usize != bytes.len()
        {
            return Err(bad());
        }
        let count = r.word()?;
        if count > 16384 || count as usize > (bytes.len() - 56) / 6 {
            return Err(bad());
        }
        let revision = r.long()?;
        let checksum = r.take(32)?;
        let mut hash = Hash::new();
        hash.update(&bytes[..24]);
        hash.update(r.0);
        if hash.finish() != checksum {
            return Err(bad());
        }
        let mut models = BTreeMap::new();
        let mut ids = BTreeMap::new();
        let mut versions = BTreeSet::new();
        let mut raw = BTreeMap::new();
        let mut directions = BTreeMap::<_, usize>::new();
        let mut physical = BTreeMap::new();
        for _ in 0..count {
            let kind = r.short()?;
            let n = r.word()? as usize;
            if n > 65536 {
                return Err(bad());
            }
            let mut rec = Reader(r.take(n)?);
            match kind {
                1 => {
                    let id = rec.word()?;
                    let m = rec.model()?;
                    let key = m.key.clone();
                    if ids.insert(id, key.clone()).is_some()
                        || !versions.insert((key.direction.clone(), key.version.clone()))
                    {
                        return Err(bad());
                    }
                    if physical
                        .insert(key.content, m.architecture)
                        .is_some_and(|old| old != m.architecture)
                    {
                        return Err(bad());
                    }
                    *directions.entry(key.direction.clone()).or_default() += 1;
                    models.insert(key, Arc::new(m));
                }
                2 => {
                    let dir = rec.pair()?;
                    let tier =
                        rec.choice(&[Tier::Auto, Tier::Fast, Tier::Balanced, Tier::Quality])?;
                    let size = rec.short()? as usize;
                    if size == 0 || size > 128 || rec.0.len() != size * 4 {
                        return Err(bad());
                    }
                    let mut order = Vec::with_capacity(size);
                    for _ in 0..size {
                        order.push(rec.word()?)
                    }
                    if raw.insert((dir, tier), order).is_some() {
                        return Err(bad());
                    }
                }
                0x8000.. => continue,
                _ => return Err(bad()),
            }
            if !rec.0.is_empty() {
                return Err(bad());
            }
        }
        if !r.0.is_empty() || models.is_empty() || raw.len() != 4 * directions.len() {
            return Err(bad());
        }
        let mut orders = BTreeMap::new();
        for ((dir, tier), order) in raw {
            if directions.get(&dir) != Some(&order.len()) {
                return Err(bad());
            }
            let mut seen = BTreeSet::new();
            let mut keys = Vec::new();
            for id in order {
                let key = ids.get(&id).ok_or_else(bad)?;
                if key.direction != dir || !seen.insert(id) {
                    return Err(bad());
                }
                keys.push(key.clone());
            }
            // Explicit tiers cannot prefer a different tier over an available one.
            let ranks: &[Tier] = match tier {
                Tier::Auto => &[],
                Tier::Fast => &[Tier::Fast, Tier::Balanced, Tier::Quality],
                Tier::Balanced => &[Tier::Balanced, Tier::Fast, Tier::Quality],
                Tier::Quality => &[Tier::Quality, Tier::Balanced, Tier::Fast],
            };
            if !keys
                .iter()
                .map(|k| ranks.iter().position(|&t| t == models[k].tier))
                .is_sorted()
            {
                return Err(bad());
            }
            orders.insert((dir, tier), keys);
        }
        Ok(Self {
            revision,
            models,
            orders,
        })
    }
}
pub(super) struct Snapshot {
    pub catalog: Catalog,
    pub installed: BTreeMap<ContentKey, Arc<Installation>>,
    pub epoch: BTreeMap<ModelKey, u64>,
}
impl Snapshot {
    pub fn new(inv: Inventory<'_>) -> Result<Self> {
        let catalog = Catalog::parse(inv.catalog)?;
        let mut installed = BTreeMap::new();
        let physical: BTreeSet<_> = catalog.models.keys().map(|k| k.content).collect();
        // Local installs can outlive their catalog entries. Keep validation
        // bounded and independent of the new catalog's physical model count.
        if inv.installed.len() > 16384 {
            return Err(bad());
        }
        let mut seen = BTreeSet::new();
        for i in inv.installed {
            if !seen.insert(i.content)
                || (i.health == Health::Verified
                    && (!i.directory.is_absolute()
                        || i.directory.as_os_str().as_encoded_bytes().contains(&0)))
            {
                return Err(bad());
            }
            if physical.contains(&i.content) {
                installed.insert(i.content, Arc::new(i));
            }
        }
        Ok(Self {
            catalog,
            installed,
            epoch: BTreeMap::new(),
        })
    }
    pub fn health(&self, k: &ContentKey) -> Health {
        self.installed.get(k).map_or(Health::Missing, |i| i.health)
    }
}
