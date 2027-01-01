//! CPU primitives over validated model shapes and session-owned buffers.
//! Projection inputs and results are row-major, INT8 weights column-major.
//! Embedding tables instead store one contiguous row per token.
use crate::model::{Linear, Matrix, Norm};

#[cfg(all(
    target_arch = "aarch64",
    target_endian = "little",
    not(feature = "scalar")
))]
mod aarch64;

mod positions;
pub(crate) use positions::positions;

#[cfg(feature = "diagnostics")]
mod bench;
#[cfg(feature = "diagnostics")]
pub use bench::benchmark;

#[cfg(test)]
mod tests;

fn quantize(x: &[f32], alpha: f32, out: &mut [i8]) {
    debug_assert_eq!(x.len(), out.len());
    for (&v, q) in x.iter().zip(out) {
        // Rust's float-to-int cast saturates after ties-to-even rounding.
        *q = (v * alpha).round_ties_even() as i8;
    }
}

fn dot_i8(x: &[i8], y: &[i8]) -> i32 {
    debug_assert_eq!(x.len(), y.len());
    // Largest supported K is 2048, so the worst-case sum is 2^25.
    x.iter()
        .zip(y)
        .map(|(&a, &b)| i32::from(a) * i32::from(b))
        .sum()
}

pub(crate) fn linear(x: &[f32], layer: &Linear, scratch: &mut Vec<i8>, out: &mut [f32]) {
    #[cfg(all(
        target_arch = "aarch64",
        target_endian = "little",
        not(feature = "scalar")
    ))]
    if aarch64::project(x, layer, scratch, out) {
        return;
    }
    portable_linear(x, layer, scratch, out);
}

fn portable_linear(x: &[f32], layer: &Linear, scratch: &mut Vec<i8>, out: &mut [f32]) {
    let w = &layer.w;
    debug_assert_eq!(x.len() % w.k, 0);
    debug_assert_eq!(out.len(), x.len() / w.k * w.n);
    scratch.resize(x.len(), 0);
    quantize(x, layer.alpha, scratch);
    let factor = (layer.alpha * w.scale).recip();
    for (src, dst) in scratch.chunks_exact(w.k).zip(out.chunks_exact_mut(w.n)) {
        for (v, col) in dst.iter_mut().zip(w.data.chunks_exact(w.k)) {
            *v = dot_i8(src, col) as f32 * factor;
        }
        // Keep separate rounding before bias, as in Ruy on ARM.
        if let Some(bias) = &layer.bias {
            for (v, &b) in dst.iter_mut().zip(bias.iter()) {
                *v += b;
            }
        }
    }
}

pub(crate) fn embed(id: Option<usize>, table: &Matrix, position: &[f32], out: &mut [f32]) {
    let dim = table.n;
    debug_assert_eq!(out.len(), dim);
    debug_assert_eq!(position.len(), dim);
    let Some(id) = id else {
        // First decoder step uses the zero embedding.
        out.copy_from_slice(position);
        return;
    };
    let row = &table.data[id * dim..][..dim];
    let inverse = table.scale.recip();
    let gain = (dim as f32).sqrt();
    for ((v, &q), &p) in out.iter_mut().zip(row).zip(position) {
        *v = (q as f32 * inverse) * gain + p;
    }
}

pub(crate) fn relu(x: &mut [f32]) {
    for v in x {
        *v = v.max(0.);
    }
}

// Rust implementation of the Cephes approximation used by the Marian NEON
// path (browsermt/simd_utils d0793d8, neon_mathfun.h and simd_utils_constants.h).
// Unlike the upstream C SIMD routine, this evaluates a single lane, uses
// floor directly, and expresses the polynomial as a Horner fold. See notices.
#[inline]
fn neon_exp(x: f32) -> f32 {
    // x = k * ln(2) + r. Split ln(2) to preserve low bits of the remainder.
    let x = x.clamp(-88.376_26, 88.376_26);
    let k = x.mul_add(std::f32::consts::LOG2_E, 0.5).floor();
    let r = k.mul_add(2.121_944_4e-4, k.mul_add(-0.693_359_4, x));
    let p = [
        1.398_199_9e-3,
        8.333_452e-3,
        4.166_579_6e-2,
        1.666_666_6e-1,
        0.5,
    ]
    .into_iter()
    .fold(1.987_569_1e-4f32, |y, c| y.mul_add(r, c));
    // The input clamp bounds k to [-127, 127]. Flush the lowest bin to zero.
    let power = f32::from_bits(((k as i32 + 127) as u32) << 23);
    (p.mul_add(r * r, r) + 1.) * power
}

pub(crate) fn sigmoid(x: &mut [f32]) {
    // The supported SSRU sizes always use Marian's four-lane path.
    for v in x {
        let e = neon_exp(*v);
        *v = e / (1. + e);
    }
}

// 2^(j/128), generated at compile time. The degree-16 Taylor series on
// [0, ln(2)] has a truncation error below one f64 ULP.
const fn exp2_fractions() -> [f64; 128] {
    let mut table = [1.; 128];
    let mut j = 0;
    while j < table.len() {
        let x = j as f64 * (std::f64::consts::LN_2 / 128.);
        let mut n = 16;
        while n > 0 {
            table[j] = 1. + x * table[j] / n as f64;
            n -= 1;
        }
        j += 1;
    }
    table
}

/// Scalar Marian softmax on macOS ARM64 uses expf. Match its f32 rounding
/// with a quadratic on [-ln(2)/256, ln(2)/256] instead of the host libm.
#[inline]
fn softmax_exp(x: f32) -> f32 {
    if !x.is_finite() || x <= -104. {
        return 0.; // Also handles masked positions (-infinity) and overflowed scores.
    }
    debug_assert!(x <= 0.);
    const POWERS: [f64; 128] = exp2_fractions();
    const SCALE: f64 = 128. * std::f64::consts::LOG2_E;
    let x = f64::from(x);
    let k = (x * SCALE).round_ties_even();
    let r = x.mul_add(SCALE, -k) * (std::f64::consts::LN_2 / 128.);
    let k = k as i32;
    let power = f64::from_bits(((1023 + (k >> 7)) as u64) << 52);
    let factor = power * POWERS[(k & 127) as usize];
    // The linear coefficient is fitted to the rounding intervals of ARM64
    // expf. Check changes with scalar_softmax_exp_matches_macos_arm64.
    let polynomial = r.mul_add(0.5, 1.000_000_916_080_3).mul_add(r, 1.);
    (factor * polynomial) as f32
}

/// At least one source position in each attention row is valid (source EOS).
pub(crate) fn softmax(row: &mut [f32]) {
    let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    // Both backends reproduce the native branch on the *padded* row length.
    let sum = if row.len().is_multiple_of(4) {
        let mut lanes = [0.; 4];
        for block in row.as_chunks_mut::<4>().0 {
            for (v, total) in block.iter_mut().zip(&mut lanes) {
                *v = neon_exp(*v - max);
                *total += *v;
            }
        }
        lanes.into_iter().sum::<f32>()
    } else {
        let mut sum = 0.;
        for x in row.iter_mut() {
            *x = softmax_exp(*x - max);
            sum += *x;
        }
        sum
    };
    for x in row {
        *x /= sum;
    }
}

/// One element of Q Kᵀ for a head.
#[inline]
pub(crate) fn dot(x: &[f32], y: &[f32]) -> f32 {
    debug_assert_eq!(x.len(), y.len());
    x.iter()
        .zip(y)
        .fold(0., |total, (&a, &b)| a.mul_add(b, total))
}

/// Accumulate a scaled row of V into one head's attention result.
#[inline]
pub(crate) fn axpy(a: f32, x: &[f32], y: &mut [f32]) {
    debug_assert_eq!(x.len(), y.len());
    for (&x, y) in x.iter().zip(y) {
        *y = x.mul_add(a, *y);
    }
}

// Reproduce the two distinct ARM64 reduction orders used by the reference
// LayerNorm. Changing the order can cross a half-integer at the next projection.
// All supported dimensions are multiples of 16.
fn moments(row: &[f32]) -> (f32, f32) {
    debug_assert!(row.len().is_multiple_of(16));
    let mut lanes = [0f32; 16];
    for block in row.as_chunks::<16>().0 {
        for j in 0..16 {
            lanes[j] += block[j];
        }
    }
    let sum: [f32; 4] =
        std::array::from_fn(|i| lanes[i] + lanes[4 + i] + lanes[8 + i] + lanes[12 + i]);
    let inv_dim = (row.len() as f32).recip();
    let mean = ((sum[0] + sum[1]) + (sum[2] + sum[3])) * inv_dim;
    lanes.fill(0.);
    for block in row.as_chunks::<16>().0 {
        for j in 0..16 {
            let diff = block[j] - mean;
            lanes[j] = diff.mul_add(diff, lanes[j]);
        }
    }
    let sq: [f32; 4] =
        std::array::from_fn(|i| (lanes[i] + lanes[4 + i]) + (lanes[8 + i] + lanes[12 + i]));
    let sum_sq = (sq[0] + sq[1]) + (sq[2] + sq[3]);
    (mean, sum_sq.mul_add(inv_dim, 1e-6).sqrt().recip())
}

/// Add a residual, then apply a separately parameterized LayerNorm to each row.
pub(crate) fn residual_norm(x: &mut [f32], residual: &[f32], norm: &Norm) {
    debug_assert_eq!(x.len(), residual.len());
    debug_assert_eq!(norm.gamma.len(), norm.beta.len());
    debug_assert_eq!(x.len() % norm.gamma.len(), 0);
    for (v, &r) in x.iter_mut().zip(residual) {
        *v += r;
    }
    for row in x.chunks_exact_mut(norm.gamma.len()) {
        let (mean, scale) = moments(row);
        // Round the combined scale before the FMA. Adding the zero bias
        // preserves the reference's treatment of negative zero in beta.
        for ((v, &gamma), &beta) in row.iter_mut().zip(&norm.gamma).zip(&norm.beta) {
            *v = (*v - mean).mul_add(gamma * scale, beta + 0.);
        }
    }
}
