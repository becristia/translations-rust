//! Eager post-norm Transformer with per-layer recurrent decoder state.
mod query;
use crate::{
    Error, GenerationMode, StopReason,
    model::{Attention, Ffn, Inner, Linear, Matrix, Network},
    ops,
    tokenizer::{MAX_PIVOT_TOKENS, MAX_SOURCE_TOKENS},
};
use query::{short_encoder_scores, single_query_dot};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct Kv {
    k: Vec<f32>,
    v: Vec<f32>,
}
impl Kv {
    fn prepare(&mut self, input: &[f32], att: &Attention, scratch: &mut Vec<i8>) {
        self.k.resize(input.len(), 0.);
        self.v.resize(input.len(), 0.);
        ops::linear(input, &att.k, scratch, &mut self.k);
        ops::linear(input, &att.v, scratch, &mut self.v);
    }
}
#[derive(Default)]
struct State {
    kv: Kv,
    cell: Vec<f32>,
}

#[derive(Default)]
struct Block {
    x: Vec<f32>,
    aux: Vec<f32>,
    query: Vec<f32>,
    context: Vec<f32>,
    ff: Vec<f32>,
    scratch: Vec<i8>,
    scores: Vec<f32>,
}
impl Block {
    fn resize(&mut self, len: usize) {
        self.x.resize(len, 0.);
        self.aux.resize(len, 0.);
        self.query.resize(len, 0.);
        self.context.resize(len, 0.);
    }

    fn attention(&mut self, kv: &Kv, att: &Attention, width: usize, single_query: bool) {
        ops::linear(&self.x, &att.q, &mut self.scratch, &mut self.query);
        let d = att.q.w.k;
        let h = d / 8;
        let scale = (h as f32).sqrt().recip();
        let n = kv.k.len() / d;
        // Encoder queries reuse all keys. Transpose into the output scratch
        // before the output projection so adjacent lanes cover independent
        // keys, with the same FMA order inside every dot product.
        let transpose = !cfg!(feature = "scalar") && !single_query && n >= 16;
        if transpose {
            for (col, column) in self.aux.chunks_exact_mut(n).enumerate() {
                for (dst, key) in column.iter_mut().zip(kv.k.chunks_exact(d)) {
                    *dst = key[col];
                }
            }
        }
        self.scores.resize(width, 0.);
        let scores = &mut self.scores[..];
        for (row, (q, out)) in self
            .query
            .chunks_exact(d)
            .zip(self.context.chunks_exact_mut(d))
            .enumerate()
        {
            out.fill(0.);
            for start in (0..d).step_by(h) {
                let r = start..start + h;
                let valid = &mut scores[..n];
                if transpose {
                    valid.fill(0.);
                    let keys = &self.aux[start * n..(start + h) * n];
                    for (&a, column) in q[r.clone()].iter().zip(keys.chunks_exact(n)) {
                        ops::axpy(a, column, valid);
                    }
                    for score in valid {
                        *score *= scale;
                    }
                } else if !single_query && width < 16 {
                    short_encoder_scores(q, &kv.k, r.clone(), row, scale, scores);
                } else {
                    for (col, (key, score)) in kv.k.chunks_exact(d).zip(valid).enumerate() {
                        let (a, b) = (&q[r.clone()], &key[r.clone()]);
                        *score = if single_query {
                            single_query_dot(a, b, width, col)
                        } else {
                            ops::dot(a, b)
                        } * scale;
                    }
                }
                scores[n..].fill(f32::NEG_INFINITY);
                ops::softmax(scores);
                if single_query && width * h >= 4096 {
                    // The single-query ARM64 SGEMV reduces eight interleaved rows.
                    let mut sums = [[0.; 64]; 8];
                    for (i, (&p, v)) in scores.iter().zip(kv.v.chunks_exact(d)).enumerate() {
                        ops::axpy(p, &v[r.clone()], &mut sums[i % 8][..h]);
                    }
                    for stride in [4, 2, 1] {
                        let (low, high) = sums.split_at_mut(stride);
                        for (a, b) in low.iter_mut().zip(high) {
                            for (x, y) in a[..h].iter_mut().zip(b) {
                                *x += *y
                            }
                        }
                    }
                    out[r].copy_from_slice(&sums[0][..h]);
                } else {
                    for (&p, v) in scores.iter().zip(kv.v.chunks_exact(d)) {
                        ops::axpy(p, &v[r.clone()], &mut out[r.clone()]);
                    }
                }
            }
        }
        ops::linear(&self.context, &att.o, &mut self.scratch, &mut self.aux);
        ops::residual_norm(&mut self.aux, &self.x, &att.norm);
        std::mem::swap(&mut self.x, &mut self.aux);
    }
    fn ffn(&mut self, layer: &Ffn) {
        self.ff
            .resize(self.x.len() / layer.up.w.k * layer.up.w.n, 0.);
        ops::linear(&self.x, &layer.up, &mut self.scratch, &mut self.ff);
        ops::relu(&mut self.ff);
        ops::linear(&self.ff, &layer.down, &mut self.scratch, &mut self.aux);
        ops::residual_norm(&mut self.aux, &self.x, &layer.norm);
        std::mem::swap(&mut self.x, &mut self.aux);
    }
}

// The output quantization scale is global, even for a one-token shortlist.
// Convert via a lookup table to avoid expanding the full embedding to FP32.
// Reuse the projection backing buffers across batches, use fallible reserve
// so a full-vocab batch cannot OOM-abort, and trim transient spikes.
const MAX_RETAINED_PROJECTION_BYTES: usize = 2 << 20;

#[derive(Default)]
pub(crate) struct OutputProjection {
    data: Vec<i8>,
    bias: Vec<f32>,
}

impl OutputProjection {
    pub(crate) fn storage_bytes(&self) -> usize {
        self.data.capacity() + self.bias.capacity() * size_of::<f32>()
    }

    pub(crate) fn prepare(&mut self, net: &Network, ids: &[u32]) -> Result<Linear, Error> {
        let d = net.tgt.n;
        let total = ids
            .len()
            .checked_mul(d)
            .ok_or(Error::ResourceLimit("output projection"))?;
        self.data.clear();
        if self.data.capacity() < total {
            self.data
                .try_reserve_exact(total)
                .map_err(|_| Error::ResourceLimit("output projection"))?;
        }
        self.bias.clear();
        if self.bias.capacity() < ids.len() {
            self.bias
                .try_reserve_exact(ids.len())
                .map_err(|_| Error::ResourceLimit("output projection"))?;
        }
        for &id in ids {
            let i = id as usize;
            let row = &net.tgt.data[i * d..][..d];
            if let Some(table) = &net.output_lookup {
                self.data
                    .extend(row.iter().map(|&v| table[v as u8 as usize]));
            } else {
                self.data.extend_from_slice(row);
            }
            self.bias.push(net.bias[i]);
        }
        Ok(Linear {
            alpha: net.alpha,
            w: Matrix {
                data: std::mem::take(&mut self.data).into(),
                k: d,
                n: ids.len(),
                scale: net.output_scale,
            },
            bias: Some(std::mem::take(&mut self.bias)),
        })
    }

    pub(crate) fn reclaim(&mut self, linear: Linear) {
        if let crate::model::Storage::Selected(mut data) = linear.w.data {
            data.clear();
            if data.capacity() > MAX_RETAINED_PROJECTION_BYTES {
                data.shrink_to(MAX_RETAINED_PROJECTION_BYTES);
            }
            self.data = data;
        }
        if let Some(mut bias) = linear.bias {
            bias.clear();
            if bias.capacity() > 8192 {
                bias.shrink_to(8192);
            }
            self.bias = bias;
        }
    }
}

#[cfg(test)]
pub(crate) fn projection(net: &Network, ids: &[u32]) -> Linear {
    OutputProjection::default().prepare(net, ids).unwrap()
}

pub(crate) struct Workspace {
    positions: Vec<f32>,
    block: Block,
    self_kv: Kv,
    states: Vec<State>,
    logits: Vec<f32>,
}
pub(crate) struct Search<'a> {
    pub model: &'a Inner,
    pub projection: &'a Linear,
    pub ids: &'a [u32],
    pub width: usize,
    pub mode: GenerationMode,
    pub cancelled: &'a AtomicBool,
}
impl Search<'_> {
    pub fn check(&self) -> Result<(), Error> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}
pub(crate) trait Observe {
    fn tensor(&mut self, _step: usize, _layer: usize, _name: &str, _x: &[f32]) {}
    fn prefix(&self, _step: usize) -> Option<u32> {
        None
    }
    fn decoded(&mut self, _plan: &crate::runtime::plan::Plan, _output: &[crate::runtime::Decoded]) {
    }
    fn annotation(&mut self, _text: &str, _spans: &[std::ops::Range<usize>]) {}
    fn composed(&mut self, _faithful: impl FnOnce() -> String) {}
    fn batch(&mut self, _batch: &crate::runtime::plan::Batch, _candidates: &[u32]) {}
    fn phase(&mut self, _phase: &'static str) {}
}
impl Observe for () {
    #[cfg(feature = "test-injection")]
    fn phase(&mut self, phase: &'static str) {
        crate::injection::phase(phase)
    }
    #[cfg(feature = "test-injection")]
    fn prefix(&self, _step: usize) -> Option<u32> {
        crate::injection::token()
    }
}

// Test only the tail of this segment. Three adjacent copies must span at
// least six IDs. A run of six identical IDs is covered by period two.
fn repeated_suffix(ids: &[u32]) -> bool {
    (2..=ids.len() / 3).any(|period| {
        let tail = &ids[ids.len() - 3 * period..];
        tail[..2 * period] == tail[period..]
    })
}

impl GenerationMode {
    fn limit(self, width: usize) -> usize {
        match self {
            Self::Guarded => 3 * width,
            Self::Mozilla => 2 * width,
        }
    }

    fn stop(self, width: usize, ids: &[u32], eos: u32) -> Option<StopReason> {
        if ids.last() == Some(&eos) {
            Some(StopReason::Eos)
        } else if self == Self::Guarded && ids.len() >= 2 * width && repeated_suffix(ids) {
            Some(StopReason::Repetition)
        } else {
            None
        }
    }
}

fn ensure_positions(table: &mut Vec<f32>, rows: usize, d: usize) -> Result<(), Error> {
    let size = rows
        .checked_mul(d)
        .ok_or(Error::ResourceLimit("position table"))?;
    if size > table.len() {
        table
            .try_reserve_exact(size - table.len())
            .map_err(|_| Error::ResourceLimit("position table"))?;
        table.resize(size, 0.);
        ops::positions(d, table);
    }
    Ok(())
}

impl Workspace {
    pub(crate) fn storage_bytes(&self) -> usize {
        let b = &self.block;
        let floats = [
            &b.x,
            &b.aux,
            &b.query,
            &b.context,
            &b.ff,
            &b.scores,
            &self.positions,
            &self.self_kv.k,
            &self.self_kv.v,
            &self.logits,
        ]
        .iter()
        .map(|v| v.capacity())
        .sum::<usize>()
            + self
                .states
                .iter()
                .map(|s| s.kv.k.capacity() + s.kv.v.capacity() + s.cell.capacity())
                .sum::<usize>();
        4 * floats + b.scratch.capacity() + self.states.capacity() * size_of::<State>()
    }

    pub fn new(model: &Inner) -> Self {
        let mut positions =
            vec![0.; GenerationMode::Mozilla.limit(MAX_SOURCE_TOKENS) * model.info.dimension];
        ops::positions(model.info.dimension, &mut positions);
        Self {
            positions,
            states: (0..model.info.decoder_layers)
                .map(|_| State::default())
                .collect(),
            block: Block::default(),
            self_kv: Kv::default(),
            logits: Vec::new(),
        }
    }
    pub fn translate(
        &mut self,
        source: &[u32],
        s: &Search<'_>,
        trace: &mut impl Observe,
    ) -> Result<(Vec<u32>, StopReason), Error> {
        let net = &s.model.net;
        let tgt = s.model.target.as_ref().unwrap_or(&s.model.source);
        let d = net.tgt.n;
        if source.is_empty() || source.len() > s.width || s.width > MAX_PIVOT_TOKENS {
            return Err(Error::ResourceLimit("attention width"));
        }
        s.check()?;
        // Match Marian BeamSearch::search emptyBatchEntries: an EOS-only source
        // segment (e.g. Mozilla pivot empty English) forces immediate target EOS.
        if source[0] == s.model.source.eos {
            trace.phase("encoder");
            trace.phase("first");
            trace.phase("decode");
            return Ok((vec![tgt.eos], StopReason::Eos));
        }
        ensure_positions(&mut self.positions, s.width, d)?;
        let b = &mut self.block;
        b.resize(source.len() * d);
        for (i, (&id, row)) in source.iter().zip(b.x.chunks_exact_mut(d)).enumerate() {
            ops::embed(
                Some(id as usize),
                net.src.as_ref().unwrap_or(&net.tgt),
                &self.positions[i * d..][..d],
                row,
            );
        }
        trace.tensor(0, 0, "encoder_emb", &b.x);
        for (i, layer) in net.encoder.iter().enumerate() {
            s.check()?;
            self.self_kv.prepare(&b.x, &layer.att, &mut b.scratch);
            b.attention(&self.self_kv, &layer.att, s.width, false);
            trace.tensor(0, i + 1, "encoder_self", &b.x);
            b.ffn(&layer.ffn);
            trace.tensor(0, i + 1, "encoder", &b.x);
        }
        trace.phase("encoder");
        for (i, (state, layer)) in self.states.iter_mut().zip(&net.decoder).enumerate() {
            state.kv.prepare(&b.x, &layer.att, &mut b.scratch);
            trace.tensor(0, i + 1, "decoder_context_k", &state.kv.k);
            trace.tensor(0, i + 1, "decoder_context_v", &state.kv.v);
            state.cell.resize(d, 0.);
            state.cell.fill(0.);
        }

        b.resize(d);
        self.logits.resize(s.ids.len(), 0.);
        let mut score = 0.;
        let limit = s.mode.limit(s.width);
        let mut result = Vec::with_capacity(limit);
        let mut stop = StopReason::LengthLimit;
        for step in 0..limit {
            s.check()?;
            // Keep the old per-session footprint unless step 257 is actually needed.
            if step * d == self.positions.len() {
                ensure_positions(&mut self.positions, limit, d)?;
            }
            let prev = result.last().map(|&id| id as usize);
            ops::embed(prev, &net.tgt, &self.positions[step * d..][..d], &mut b.x);
            trace.tensor(step, 0, "decoder_emb", &b.x);
            for (i, (layer, state)) in net.decoder.iter().zip(&mut self.states).enumerate() {
                ops::linear(&b.x, &layer.gate, &mut b.scratch, &mut b.query);
                ops::linear(&b.x, &layer.cell, &mut b.scratch, &mut b.aux);
                ops::sigmoid(&mut b.query);
                for ((&f, c), v) in b.query.iter().zip(&mut state.cell).zip(&mut b.aux) {
                    *c = f * *c + (1. - f) * *v;
                    *v = c.max(0.);
                }
                trace.tensor(step, i + 1, "decoder_rnn_cell", &state.cell);
                ops::residual_norm(&mut b.aux, &b.x, &layer.norm);
                std::mem::swap(&mut b.x, &mut b.aux);
                b.attention(&state.kv, &layer.att, s.width, true);
                trace.tensor(step, i + 1, "decoder_context", &b.x);
                b.ffn(&layer.ffn);
                trace.tensor(step, i + 1, "decoder", &b.x);
            }
            ops::linear(&b.x, s.projection, &mut b.scratch, &mut self.logits);
            trace.tensor(step, 0, "logits", &self.logits);
            let (mut best, mut word) = (f32::NEG_INFINITY, tgt.unk);
            for (&id, &value) in s.ids.iter().zip(&self.logits) {
                let next = score + value;
                if !next.is_finite() {
                    return Err(Error::Corrupt("non-finite logit"));
                }
                if id != tgt.unk && next > best {
                    best = next;
                    word = id
                }
            }
            score = best;
            let chosen = trace.prefix(step).unwrap_or(word);
            if chosen as usize >= tgt.len() {
                return Err(Error::Corrupt("target token ID"));
            }
            result.push(chosen);
            if step == 0 {
                trace.phase("first")
            }
            if let Some(reason) = s.mode.stop(s.width, &result, tgt.eos) {
                stop = reason;
                break;
            }
        }
        trace.phase("decode");
        Ok((result, stop))
    }
}

#[cfg(test)]
mod tests;
