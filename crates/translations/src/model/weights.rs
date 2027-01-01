use super::{config::Config, container::Container};
use crate::Error;

use std::{
    ops::{Deref, Range},
    sync::Arc,
};

/// Each matrix borrows a validated range of the model's one shared backing store.
/// Shortlist projections instead own just the selected contiguous rows.
pub(crate) enum Storage {
    Model(Arc<super::Weights>, Range<usize>),
    Selected(Vec<i8>),
}
impl Deref for Storage {
    type Target = [i8];
    fn deref(&self) -> &[i8] {
        match self {
            Self::Selected(v) => v,
            Self::Model(bytes, range) => {
                let data = &bytes[range.clone()];
                // SAFETY: i8 and u8 have size/alignment 1, all bit patterns are
                // valid. The immutable slice cannot outlive the shared storage.
                unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), data.len()) }
            }
        }
    }
}
impl From<Vec<i8>> for Storage {
    fn from(data: Vec<i8>) -> Self {
        Self::Selected(data)
    }
}
pub(crate) struct Matrix {
    pub data: Storage,
    pub k: usize,
    pub n: usize,
    pub scale: f32,
}

pub(crate) struct Linear {
    pub w: Matrix,
    pub alpha: f32,
    pub bias: Option<Vec<f32>>,
}
pub(crate) struct Norm {
    pub gamma: Box<[f32]>,
    pub beta: Box<[f32]>,
}
pub(crate) struct Attention {
    pub q: Linear,
    pub k: Linear,
    pub v: Linear,
    pub o: Linear,
    pub norm: Norm,
}
pub(crate) struct Ffn {
    pub up: Linear,
    pub down: Linear,
    pub norm: Norm,
}
pub(crate) struct Encoder {
    pub att: Attention,
    pub ffn: Ffn,
}
pub(crate) struct Decoder {
    pub gate: Linear,
    pub cell: Linear,
    pub norm: Norm,
    pub att: Attention,
    pub ffn: Ffn,
}
pub(crate) struct Network {
    pub output_scale: f32,
    pub output_lookup: Option<[i8; 256]>,
    pub src: Option<Matrix>,
    pub tgt: Matrix,
    pub alpha: f32,
    pub bias: Box<[f32]>,
    pub encoder: Vec<Encoder>,
    pub decoder: Vec<Decoder>,
}

impl Container<'_> {
    fn linear(&mut self, prefix: &str, suffix: &str, k: usize, n: usize) -> Result<Linear, Error> {
        let key = format!("{prefix}_W{suffix}");
        let w = self.matrix(&key, k, n)?;
        let alpha = self.alpha(&key)?;
        let bias = if suffix.is_empty() {
            None
        } else {
            Some(self.floats(&format!("{prefix}_b{suffix}"), n)?.into_vec())
        };
        if !(alpha * w.scale).is_normal() || !(alpha * w.scale).recip().is_finite() {
            return Err(Error::Corrupt("combined multiplier"));
        }
        Ok(Linear { w, bias, alpha })
    }
    fn norm(&mut self, prefix: &str, d: usize) -> Result<Norm, Error> {
        Ok(Norm {
            gamma: self.floats(&format!("{prefix}_ln_scale"), d)?,
            beta: self.floats(&format!("{prefix}_ln_bias"), d)?,
        })
    }
    fn attention(&mut self, prefix: &str, d: usize) -> Result<Attention, Error> {
        Ok(Attention {
            q: self.linear(prefix, "q", d, d)?,
            k: self.linear(prefix, "k", d, d)?,
            v: self.linear(prefix, "v", d, d)?,
            o: self.linear(prefix, "o", d, d)?,
            norm: self.norm(&format!("{prefix}_Wo"), d)?,
        })
    }
    fn ffn(&mut self, prefix: &str, d: usize, f: usize) -> Result<Ffn, Error> {
        Ok(Ffn {
            up: self.linear(prefix, "1", d, f)?,
            down: self.linear(prefix, "2", f, d)?,
            norm: self.norm(&format!("{prefix}_ffn"), d)?,
        })
    }
    pub fn bind(mut self, cfg: &Config) -> Result<Network, Error> {
        let (d, f) = (cfg.dim, cfg.ffn);
        let mut encoder = Vec::new();
        for i in 1..=6 {
            encoder.push(Encoder {
                att: self.attention(&format!("encoder_l{i}_self"), d)?,
                ffn: self.ffn(&format!("encoder_l{i}_ffn"), d, f)?,
            });
        }
        let mut decoder = Vec::new();
        for i in 1..=cfg.layers {
            let rnn = format!("decoder_l{i}_rnn");
            decoder.push(Decoder {
                gate: self.linear(&rnn, "f", d, d)?,
                cell: self.linear(&rnn, "", d, d)?,
                norm: self.norm(&format!("{rnn}_ffn"), d)?,
                att: self.attention(&format!("decoder_l{i}_context"), d)?,
                ffn: self.ffn(&format!("decoder_l{i}_ffn"), d, f)?,
            });
        }
        let (src, key) = if cfg.tied_embeddings {
            // Additional training-time scalar in the tied-embedding exports.
            self.alpha("none")?;
            (None, "Wemb")
        } else {
            (
                Some(self.matrix("encoder_Wemb", cfg.src, d)?),
                "decoder_Wemb",
            )
        };
        let tgt = self.matrix(key, cfg.tgt, d)?;
        let alpha = self.alpha(key)?;
        let bias = self.floats("decoder_ff_logit_out_b", cfg.tgt)?;
        self.finish()?;
        let inverse = tgt.scale.recip();
        // Keep this scan branchless so LLVM auto-vectorizes it (NEON UMAXV);
        // symmetric INT8 embeddings rarely contain -128, so an early-exit branch
        // degrades into a 25x slower scalar loop on mobile CPUs.
        let max = tgt.data.iter().map(|q| q.unsigned_abs()).max().unwrap_or(0);
        let output_scale = 127. / (max as f32 * inverse);
        if !output_scale.is_normal() || !(alpha * output_scale).is_normal() {
            return Err(Error::Corrupt("output scale"));
        }
        let output_lookup = std::array::from_fn(|i| {
            (i as i8 as f32 * inverse * output_scale).round_ties_even() as i8
        });
        // The output scale must still be recomputed from the full table.
        // Skip remapping only if every signed value in this table's range
        // survives the round trip, including -128 when it is present.
        let output_lookup = (!identity_on_range(&output_lookup, max)).then_some(output_lookup);
        Ok(Network {
            output_lookup,
            output_scale,
            src,
            tgt,
            alpha,
            bias,
            encoder,
            decoder,
        })
    }
}

fn identity_on_range(table: &[i8; 256], max: u8) -> bool {
    table.iter().enumerate().all(|(i, &value)| {
        let raw = i as i8;
        raw.unsigned_abs() > max || value == raw
    })
}

#[test]
fn output_identity_includes_the_negative_endpoint() {
    let mut table = std::array::from_fn(|i| i as i8);
    table[128] = -127;
    assert!(identity_on_range(&table, 127));
    assert!(!identity_on_range(&table, 128));
    table[3] = 4;
    assert!(!identity_on_range(&table, 127));
}
