//! Little-endian AArch64 DotProd and baseline NEON projections over the
//! original INT8 columns. Single-threaded, with no staging copy or weight repacking.
use crate::model::Linear;
use std::arch::aarch64::*;

/// Return false if the shape requires the portable path.
pub(super) fn project(x: &[f32], layer: &Linear, scratch: &mut Vec<i8>, out: &mut [f32]) -> bool {
    let w = &layer.w;
    if !w.k.is_multiple_of(64) || !w.n.is_multiple_of(4) || w.k == 0 || w.n == 0 {
        return false;
    }
    let rows = x.len() / w.k;
    assert!(x.len().is_multiple_of(w.k));
    assert_eq!(w.k.checked_mul(w.n), Some(w.data.len()));
    assert_eq!(rows.checked_mul(w.n), Some(out.len()));
    if let Some(bias) = &layer.bias {
        assert_eq!(bias.len(), w.n);
    }
    scratch.resize(x.len(), 0);
    #[cfg(feature = "dotprod")]
    let dotprod = std::arch::is_aarch64_feature_detected!("dotprod");
    #[cfg(not(feature = "dotprod"))]
    let dotprod = false;
    // SAFETY: NEON (asimd) is mandatory on all AArch64 targets; DotProd is
    // checked above. Slices are disjoint and validated. w.k % 64 == 0, w.n % 4 == 0.
    unsafe {
        quantize_neon(x, layer.alpha, scratch);
        let mut row = 0;
        while row + 5 < rows {
            #[cfg(feature = "dotprod")]
            if dotprod {
                tile::<4>(&scratch[row * w.k..], layer, &mut out[row * w.n..]);
                row += 4;
                continue;
            }
            tile_neon::<4>(&scratch[row * w.k..], layer, &mut out[row * w.n..]);
            row += 4;
        }
        let src = &scratch[row * w.k..];
        let dst = &mut out[row * w.n..];
        #[cfg(feature = "dotprod")]
        if dotprod {
            match rows - row {
                5 => tile::<5>(src, layer, dst),
                4 => tile::<4>(src, layer, dst),
                3 => tile::<3>(src, layer, dst),
                2 => tile::<2>(src, layer, dst),
                1 => tile::<1>(src, layer, dst),
                _ => {}
            }
            return true;
        }
        let _ = dotprod;
        match rows - row {
            5 => tile_neon::<5>(src, layer, dst),
            4 => tile_neon::<4>(src, layer, dst),
            3 => tile_neon::<3>(src, layer, dst),
            2 => tile_neon::<2>(src, layer, dst),
            1 => tile_neon::<1>(src, layer, dst),
            _ => {}
        }
    }
    true
}

#[target_feature(enable = "neon")]
unsafe fn quantize_neon(x: &[f32], alpha: f32, out: &mut [i8]) {
    for (src, dst) in x
        .as_chunks::<16>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<16>().0)
    {
        // SAFETY: exact chunks hold 16 f32 values and 16 i8 values.
        let float32x4x4_t(a, b, c, d) = unsafe { vld1q_f32_x4(src.as_ptr()) };
        let convert = |v| vqmovn_s32(vcvtnq_s32_f32(vmulq_n_f32(v, alpha)));
        let lo = vcombine_s16(convert(a), convert(b));
        let hi = vcombine_s16(convert(c), convert(d));
        unsafe {
            vst1q_s8(
                dst.as_mut_ptr(),
                vcombine_s8(vqmovn_s16(lo), vqmovn_s16(hi)),
            )
        };
    }
}

// Baseline ARMv8.0 NEON tile for CPUs without FEAT_DotProd (e.g. Apple A11/A12,
// older ARMv8.0 Android devices). Widens each 8x8 product immediately to i32 via
// vpadalq_s16 so (-128)*(-128) = +16384 never overflows i16.
#[target_feature(enable = "neon")]
unsafe fn tile_neon<const R: usize>(x: &[i8], layer: &Linear, out: &mut [f32]) {
    let w = &layer.w;
    let k = w.k;
    let data: &[i8] = &w.data;
    let scale = (layer.alpha * w.scale).recip();
    for c in (0..w.n).step_by(4) {
        let mut sums = [[vdupq_n_s32(0); 4]; R];
        for step in (0..k).step_by(64) {
            for p in 0..4 {
                let i = step + p * 16;
                // SAFETY: c+3 < w.n and i+16 <= k.
                let cols: [_; 4] = std::array::from_fn(|j| unsafe {
                    vld1q_s8(data.as_ptr().add((c + j) * k + i))
                });
                for (r, row) in sums.iter_mut().enumerate() {
                    // SAFETY: r < R complete source rows; i+16 <= k.
                    let a = unsafe { vld1q_s8(x.as_ptr().add(r * k + i)) };
                    let a_lo = vget_low_s8(a);
                    for (s, b) in row.iter_mut().zip(cols) {
                        let lo = vmull_s8(a_lo, vget_low_s8(b));
                        let hi = vmull_high_s8(a, b);
                        *s = vpadalq_s16(*s, lo);
                        *s = vpadalq_s16(*s, hi);
                    }
                }
            }
        }
        for (r, [a, b, c0, d]) in sums.into_iter().enumerate() {
            let acc = vpaddq_s32(vpaddq_s32(a, b), vpaddq_s32(c0, d));
            let mut y = vmulq_n_f32(vcvtq_f32_s32(acc), scale);
            if let Some(bias) = &layer.bias {
                // SAFETY: c+4 <= n floats in the validated bias and each dst row.
                y = vaddq_f32(y, unsafe { vld1q_f32(bias.as_ptr().add(c)) });
            }
            unsafe { vst1q_f32(out.as_mut_ptr().add(r * w.n + c), y) };
        }
    }
}

// Caller guarantees R complete rows in x and out. Consume four columns at a
// time. Reuse each weight vector across all R source positions before moving on.
#[cfg(feature = "dotprod")]
#[target_feature(enable = "dotprod")]
unsafe fn tile<const R: usize>(x: &[i8], layer: &Linear, out: &mut [f32]) {
    let w = &layer.w;
    let k = w.k;
    let data: &[i8] = &w.data;
    let scale = (layer.alpha * w.scale).recip();
    for c in (0..w.n).step_by(4) {
        let mut sums = [[vdupq_n_s32(0); 4]; R];
        // Four DotProd groups per iteration. k is a multiple of 64.
        for step in (0..k).step_by(64) {
            for p in 0..4 {
                let i = step + p * 16;
                // SAFETY: c+3 < w.n and i+16 <= k. Each vld1q reads 16 i8.
                let cols: [_; 4] = std::array::from_fn(|j| unsafe {
                    vld1q_s8(data.as_ptr().add((c + j) * k + i))
                });
                for (r, row) in sums.iter_mut().enumerate() {
                    // SAFETY: r < R complete source rows; i+16 <= k.
                    let a = unsafe { vld1q_s8(x.as_ptr().add(r * k + i)) };
                    for (s, b) in row.iter_mut().zip(cols) {
                        *s = vdotq_s32(*s, a, b);
                    }
                }
            }
        }
        for (r, [a, b, c0, d]) in sums.into_iter().enumerate() {
            let acc = vpaddq_s32(vpaddq_s32(a, b), vpaddq_s32(c0, d));
            let mut y = vmulq_n_f32(vcvtq_f32_s32(acc), scale);
            if let Some(bias) = &layer.bias {
                // SAFETY: c+4 <= n floats in the validated bias and each dst row.
                y = vaddq_f32(y, unsafe { vld1q_f32(bias.as_ptr().add(c)) });
            }
            unsafe { vst1q_f32(out.as_mut_ptr().add(r * w.n + c), y) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{project, quantize_neon, tile_neon};
    use crate::model::{Linear, Matrix};
    use crate::ops::portable_linear;

    #[test]
    fn projections_match_portable_for_complete_and_partial_tiles() {
        for (k, n) in [
            (64, 4),
            (256, 12),
            (384, 232),
            (512, 8),
            (1536, 8),
            (2048, 8),
        ] {
            let mut layer = Linear {
                alpha: 8.,
                w: Matrix {
                    k,
                    n,
                    scale: 19.7,
                    data: (0..k * n)
                        .map(|i| if i < k { -128 } else { (i * 37) as i8 })
                        .collect::<Vec<_>>()
                        .into(),
                },
                bias: None,
            };
            for bias in [false, true] {
                if bias {
                    layer.bias = Some((0..n).map(|i| i as f32 / 7.).collect());
                }
                for m in 1..=13 {
                    let inputs: Vec<_> = (0..=m * k)
                        .map(|i| {
                            if i <= k {
                                -128.
                            } else {
                                ((i * 37 % 700) as f32 - 350.) / 16.
                            }
                        })
                        .collect();
                    // A one-float prefix also exercises non-vector-aligned reads and writes.
                    let mut actual = vec![-1.; m * n + 1];
                    let mut expected = vec![0.; m * n];
                    let mut q = Vec::new();
                    let mut q_ref = Vec::new();
                    portable_linear(&inputs[1..], &layer, &mut q_ref, &mut expected);
                    let used = project(&inputs[1..], &layer, &mut q, &mut actual[1..]);
                    assert!(used);
                    assert_eq!(q, q_ref);
                    assert_eq!(actual[0], -1.);
                    assert_eq!(actual[1..], expected);

                    // Explicitly test baseline NEON tile even on DotProd-capable CPUs.
                    let mut neon_out = vec![0.; m * n];
                    let mut neon_q = vec![0i8; m * k];
                    unsafe {
                        quantize_neon(&inputs[1..], layer.alpha, &mut neon_q);
                        let mut row = 0;
                        while row + 5 < m {
                            tile_neon::<4>(&neon_q[row * k..], &layer, &mut neon_out[row * n..]);
                            row += 4;
                        }
                        match m - row {
                            5 => {
                                tile_neon::<5>(&neon_q[row * k..], &layer, &mut neon_out[row * n..])
                            }
                            4 => {
                                tile_neon::<4>(&neon_q[row * k..], &layer, &mut neon_out[row * n..])
                            }
                            3 => {
                                tile_neon::<3>(&neon_q[row * k..], &layer, &mut neon_out[row * n..])
                            }
                            2 => {
                                tile_neon::<2>(&neon_q[row * k..], &layer, &mut neon_out[row * n..])
                            }
                            1 => {
                                tile_neon::<1>(&neon_q[row * k..], &layer, &mut neon_out[row * n..])
                            }
                            _ => {}
                        }
                    }
                    assert_eq!(neon_out, expected);
                }
            }
        }
    }
}
