use crate::{
    Error,
    model::Inner,
    tokenizer::{self, Segment},
};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct Batch {
    pub rows: Vec<(usize, usize)>,
    pub width: usize,
}

pub(crate) struct Plan {
    pub inputs: Vec<Vec<Segment>>,
    pub batches: Vec<Batch>,
}

impl Plan {
    pub fn new(model: &Inner, texts: &[&str], cancelled: &AtomicBool) -> Result<Self, Error> {
        if texts.len() > 4096 {
            return Err(Error::ResourceLimit("batch inputs"));
        }
        let mut bytes = 0;
        let mut inputs = Vec::with_capacity(texts.len());
        let mut total = 0;
        for (i, text) in texts.iter().enumerate() {
            if cancelled.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let indexed = |source| Error::Batch {
                index: i,
                source: Box::new(source),
            };
            bytes += text.len();
            if bytes > 1 << 20 {
                return Err(indexed(Error::ResourceLimit("request bytes")));
            }
            let input = tokenizer::segments_cancellable(text, &model.source, cancelled)
                .map_err(|e| super::indexed(i, e))?;
            if total + input.len() > 4096 {
                return Err(indexed(Error::ResourceLimit("segments")));
            }
            total += input.len();
            inputs.push(input);
        }
        Ok(Self::from_inputs(inputs))
    }

    pub(super) fn from_inputs(inputs: Vec<Vec<Segment>>) -> Self {
        let mut lengths = Vec::new();
        for (i, input) in inputs.iter().enumerate() {
            for (j, segment) in input.iter().enumerate() {
                lengths.push((segment.ids.len(), i, j))
            }
        }
        Self {
            inputs,
            batches: group(lengths),
        }
    }
}

// Ties use input/segment order. width - actual length is masked padding,
// never fed through the encoder when rows are evaluated independently.
fn group(mut lengths: Vec<(usize, usize, usize)>) -> Vec<Batch> {
    lengths.sort_unstable();
    let mut groups = Vec::new();
    let mut rows = Vec::new();
    let mut width = 0;
    for (n, i, j) in lengths {
        if (rows.len() + 1) * n > 1024 {
            groups.push(Batch {
                rows: std::mem::take(&mut rows),
                width,
            });
        }
        width = n;
        rows.push((i, j));
    }
    if !rows.is_empty() {
        groups.push(Batch { rows, width })
    }
    groups
}

#[derive(Default)]
pub(crate) struct Candidates {
    pub ids: Vec<u32>,
    // Inverse maps target IDs to columns. u32::MAX denotes a masked target.
    pub columns: Vec<u32>,
    visited: Vec<u64>,
    selected: Vec<u64>,
}

// Returns true only when this ID was not already present.
fn insert(bits: &mut [u64], id: usize) -> bool {
    let mask = 1_u64 << (id % 64);
    let block = &mut bits[id / 64];
    let fresh = *block & mask == 0;
    *block |= mask;
    fresh
}
impl Candidates {
    pub(super) fn storage_bytes(&self) -> usize {
        (self.ids.capacity() + self.columns.capacity()) * 4
            + (self.visited.capacity() + self.selected.capacity()) * 8
    }

    pub fn fill(&mut self, model: &Inner, plan: &Plan, batch: &Batch) {
        let lex = &model.shortlist;
        let info = &model.info;
        self.visited.resize(info.source_vocab.div_ceil(64), 0);
        self.visited.fill(0);
        self.selected.resize(info.target_vocab.div_ceil(64), 0);
        self.selected.fill(0);
        for i in 0..lex.first {
            insert(&mut self.selected, i);
        }
        for &(i, j) in &batch.rows {
            for &word in &plan.inputs[i][j].ids {
                let s = word as usize;
                if !insert(&mut self.visited, s) {
                    continue;
                }
                if info.shared {
                    insert(&mut self.selected, s);
                }
                for &id in &lex.ids[lex.offsets[s]..lex.offsets[s + 1]] {
                    insert(&mut self.selected, id as usize);
                }
            }
        }
        self.finish(lex.first, info.target_vocab);
    }
    fn finish(&mut self, first: usize, vocab: usize) {
        let mut count: u32 = self.selected.iter().map(|b| b.count_ones()).sum();
        for id in first..vocab {
            if count.is_multiple_of(8) {
                break;
            }
            count += u32::from(insert(&mut self.selected, id));
        }
        // A session never changes vocabularies. Only the last batch's
        // entries need clearing in the inverse map.
        self.columns.resize(vocab, u32::MAX);
        for &id in &self.ids {
            self.columns[id as usize] = u32::MAX;
        }
        self.ids.clear();
        self.ids.reserve(count as usize);
        for (block, &bits) in self.selected.iter().enumerate() {
            let mut word = bits;
            while word != 0 {
                let id = 64 * block + word.trailing_zeros() as usize;
                self.columns[id] = self.ids.len() as u32;
                self.ids.push(id as u32);
                word &= word - 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn candidate_order_padding_and_reuse() {
        let mut c = Candidates {
            selected: vec![0; 1000],
            ..Default::default()
        };
        for id in [0, 1, 63999, 64, 63, 64, 3] {
            insert(&mut c.selected, id);
        }
        c.finish(2, 64000);
        assert_eq!(c.ids, [0, 1, 2, 3, 4, 63, 64, 63999]);
        c.selected.fill(0);
        c.selected[0] = 0xff;
        c.finish(2, 64000);
        assert_eq!(c.ids, [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(c.columns[..8], c.ids);
        assert!(c.columns[8..].iter().all(|&v| v == u32::MAX));
    }
    #[test]
    fn exact_budget_and_restore() {
        let batches = group((0..9).map(|i| (128, i, 0)).collect());
        assert_eq!(
            batches.iter().map(|b| b.rows.len()).collect::<Vec<_>>(),
            [8, 1]
        );
        let batch = group(vec![(8, 0, 0), (3, 1, 0), (2, 2, 0), (3, 1, 1)]);
        assert_eq!(batch[0].width, 8);
        assert_eq!(batch[0].rows, [(2, 0), (1, 0), (1, 1), (0, 0)]);
        assert!(group(vec![]).is_empty());
        for n in [31usize, 32, 33, 97] {
            let groups = group((0..n).rev().map(|i| (32, i, 0)).collect());
            assert_eq!(groups.len(), n.div_ceil(32));
            assert!(groups.iter().all(|b| b.width == 32 && b.rows.len() <= 32));
            assert!(
                groups
                    .iter()
                    .flat_map(|b| b.rows.iter().map(|r| r.0))
                    .eq(0..n)
            );
        }
    }
}

#[test]
#[ignore = "requires the pinned en-zh set"]
fn separate_source_ids_are_not_target_candidates() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../references/models/en-zh");
    let model = crate::Model::from_dir(path).unwrap();
    let p = Plan::new(&model.0, &["Hello, world."], &AtomicBool::new(false)).unwrap();
    let mut c = Candidates::default();
    c.fill(&model.0, &p, &p.batches[0]);
    assert!(
        p.inputs[0][0]
            .ids
            .iter()
            .any(|&id| c.columns[id as usize] == u32::MAX)
    );
    for (i, &id) in c.ids.iter().enumerate() {
        assert_eq!(c.columns[id as usize], i as u32)
    }
}
