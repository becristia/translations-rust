//! ARM64 Accelerate selects QK reduction orders by the padded matrix shape,
//! even when a shorter segment only uses part of the matrix.
use crate::ops;
use std::ops::Range;

/// Encoder SGEMM below 16 rows. The reference switches kernels at 4096
/// products. Rounding Q before the dot and rounding the final score are
/// observably different at the next INT8 projection.
pub(super) fn short_encoder_scores(
    query: &[f32],
    keys: &[f32],
    head: Range<usize>,
    row: usize,
    scale: f32,
    scores: &mut [f32],
) {
    let width = scores.len();
    let q = &query[head.clone()];
    debug_assert!(row < width && width < 16 && matches!(q.len(), 32 | 48 | 64));
    let keys = keys.chunks_exact(query.len()).map(|key| &key[head.clone()]);
    let cells = scores.iter_mut().zip(keys).enumerate();
    if width * width * q.len() < 4096 {
        // Complete 2x4 tiles use four lanes. The unpaired final row uses
        // the same reduction as a single decoder query.
        for (col, (score, k)) in cells {
            let dot = if width % 2 == 1 && row == width - 1 {
                single_query_dot(q, k, width, col)
            } else if col < width / 4 * 4 {
                let [a, b, c, d] = fused_lanes(q, k);
                (a + b) + (c + d)
            } else {
                ops::dot(q, k)
            };
            *score = dot * scale;
        }
        return;
    }

    let mut scaled = [0.; 64];
    let scaled = &mut scaled[..q.len()];
    for (dst, &x) in scaled.iter_mut().zip(q) {
        *dst = x * scale;
    }
    // Complete 4x8 tiles split even and odd products. Only the intersection
    // of the remaining rows and columns uses the corner reduction.
    let full_row = row < width / 4 * 4;
    for (col, (score, k)) in cells {
        *score = match (full_row, col < 8) {
            (true, true) => {
                let [even, odd] = fused_lanes(scaled, k);
                even + odd
            }
            (false, false) => corner_dot(scaled, k),
            _ => ops::dot(scaled, k),
        };
    }
}

#[inline]
fn fused_lanes<const N: usize>(q: &[f32], k: &[f32]) -> [f32; N] {
    let mut sums = [0.; N];
    for (a, b) in q.as_chunks::<N>().0.iter().zip(k.as_chunks::<N>().0) {
        for i in 0..N {
            sums[i] = a[i].mul_add(b[i], sums[i]);
        }
    }
    sums
}

fn corner_dot(q: &[f32], k: &[f32]) -> f32 {
    let n = q.len();
    let mut lanes = [0.; 4];
    for (i, lane) in lanes.iter_mut().enumerate() {
        let product = |j: usize| q[j + i] * k[j + i];
        let accumulate = |j: usize, sum| q[j + i].mul_add(k[j + i], sum);
        // Seed three vectors from the front and one from the last four
        // products. The two penultimate vectors are fused after the pair sums.
        let mut a = product(0);
        let mut b = product(4);
        let mut c = product(8);
        let mut d = product(n - 4);
        for j in (12..n - 20).step_by(16) {
            a = accumulate(j, a);
            d = accumulate(j + 4, d);
            b = accumulate(j + 8, b);
            c = accumulate(j + 12, c);
        }
        a = accumulate(n - 20, a);
        d = accumulate(n - 16, d);
        *lane = accumulate(n - 12, a + b) + accumulate(n - 8, c + d);
    }
    let [a, b, c, d] = lanes;
    (a + c) + (b + d)
}

/// The loader accepts 32-, 48- and 64-wide heads. Keeping independent lanes
/// adjacent lets the compiler vectorize without reassociating floating sums.
#[inline]
pub(super) fn single_query_dot(q: &[f32], k: &[f32], width: usize, column: usize) -> f32 {
    debug_assert_eq!(q.len(), k.len());
    debug_assert!(matches!(q.len(), 32 | 48 | 64));
    debug_assert!(column < width && width <= crate::tokenizer::MAX_PIVOT_TOKENS);
    if width * q.len() >= 4096 {
        // Alternate halves of a 32-lane accumulator. A 48-wide head reuses
        // only the first half. All products round before the add.
        let mut lanes = [[0.; 16]; 2];
        for (i, (a, b)) in q
            .as_chunks::<16>()
            .0
            .iter()
            .zip(k.as_chunks::<16>().0)
            .enumerate()
        {
            for ((sum, &x), &y) in lanes[i % 2].iter_mut().zip(a).zip(b) {
                *sum += x * y;
            }
        }
        let [mut lo, hi] = lanes;
        for (sum, extra) in lo.iter_mut().zip(hi) {
            *sum += extra;
        }
        for stride in [8, 4] {
            for i in 0..stride {
                lo[i] += lo[i + stride];
            }
        }
        lo[0] + lo[1] + lo[2] + lo[3]
    } else {
        // The last four products round separately. Using FMA there too
        // can change the next projection's quantized input.
        let (qs, q_tail) = q.split_last_chunk::<4>().unwrap();
        let (ks, k_tail) = k.split_last_chunk::<4>().unwrap();
        let mut lanes = fused_lanes::<4>(qs, ks);
        for i in 0..4 {
            lanes[i] += q_tail[i] * k_tail[i];
        }
        let [a, b, c, d] = lanes;
        if width % 2 == 1 && column == width - 1 {
            (a + c) + (b + d)
        } else {
            (a + b) + (c + d)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_encoder_matches_accelerate() {
        // Row-major SGEMM fingerprints from tools/native/attention.py.
        for (depth, expected) in [
            (32, 0xcd51_c1c0_09df_cbc1),
            (48, 0x6492_072c_acef_880d),
            (64, 0xc887_2e72_91ca_5355),
        ] {
            let scale = (depth as f32).sqrt().recip();
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for width in 1..16 {
                let mut seed = 1327u32;
                let mut matrix = || {
                    (0..width * depth)
                        .map(|_| {
                            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            (seed >> 8) as f32 / 8_388_608. - 1.
                        })
                        .collect::<Vec<_>>()
                };
                let queries = matrix();
                let keys = matrix();
                let mut scores = vec![0.; width];
                for (row, q) in queries.chunks_exact(depth).enumerate() {
                    short_encoder_scores(q, &keys, 0..depth, row, scale, &mut scores);
                    for score in &scores {
                        hash = (hash ^ u64::from(score.to_bits())).wrapping_mul(0x0100_0000_01b3);
                    }
                }
            }
            assert_eq!(hash, expected, "head width {depth}");
        }
    }

    // Original scalar implementation, independent of the chunk boundaries.
    fn reference(q: &[f32], k: &[f32], width: usize, column: usize) -> f32 {
        if width * q.len() >= 4096 {
            let mut lanes = [0.; 32];
            for (i, (&a, &b)) in q.iter().zip(k).enumerate() {
                lanes[i % 32] += a * b;
            }
            for stride in [16, 8, 4] {
                for i in 0..stride {
                    lanes[i] += lanes[i + stride];
                }
            }
            lanes[0] + lanes[1] + lanes[2] + lanes[3]
        } else {
            let mut lanes = [0.; 4];
            for (i, (&a, &b)) in q.iter().zip(k).enumerate() {
                let p = &mut lanes[i % 4];
                if i < q.len() - 4 {
                    *p = a.mul_add(b, *p);
                } else {
                    *p += a * b;
                }
            }
            let [a, b, c, d] = lanes;
            if width % 2 == 1 && column == width - 1 {
                (a + c) + (b + d)
            } else {
                (a + b) + (c + d)
            }
        }
    }

    #[test]
    fn all_head_sizes_and_padded_widths_match_scalar_bits() {
        // Vary magnitudes and signs to expose reassociation and FMA differences.
        let mut seed = 5421u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as i32 as f32) / 123_456_789.
        };
        for head in [32, 48, 64] {
            for width in 1..=crate::tokenizer::MAX_PIVOT_TOKENS {
                let q: Vec<_> = (0..head).map(|_| sample()).collect();
                for column in 0..width {
                    let k: Vec<_> = (0..head).map(|_| sample()).collect();
                    assert_eq!(
                        single_query_dot(&q, &k, width, column).to_bits(),
                        reference(&q, &k, width, column).to_bits(),
                        "head={head} width={width} column={column}"
                    );
                }
            }
        }
    }
}
