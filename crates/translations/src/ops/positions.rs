//! Marian sinusoidal embeddings, with one [sin, cos] row per position.

/// Preserve Marian's f32 products. Evaluating only the transcendental functions
/// in f64 avoids the platform-dependent rounding of expf, sinf and cosf.
pub(crate) fn positions(dim: usize, out: &mut [f32]) {
    debug_assert!(dim >= 4 && dim.is_multiple_of(2) && out.len().is_multiple_of(dim));
    let half = dim / 2;
    let step = (4.0 * std::f32::consts::LN_10) / (half - 1) as f32;
    let rounding = native_rounding(dim);
    for i in 0..half {
        let exponent = -(i as f32) * step;
        let mut frequency = f64::from(exponent).exp() as f32;
        if rounding.frequency_up.contains(&i) {
            frequency = frequency.next_up();
        } else if rounding.frequency_down.contains(&i) {
            frequency = frequency.next_down();
        }
        for (p, row) in out.chunks_exact_mut(dim).enumerate() {
            let phase = p as f32 * frequency;
            let (sin, cos) = f64::from(phase).sin_cos();
            row[i] = sin as f32;
            row[i + half] = cos as f32;
        }
    }
    // Diagnostic callers can request just the first few rows.
    for &index in rounding.value_up {
        if let Some(x) = out.get_mut(index) {
            *x = x.next_up();
        }
    }
    for &index in rounding.value_down {
        if let Some(x) = out.get_mut(index) {
            *x = x.next_down();
        }
    }
}

// Sparse representation of the macOS ARM64 reference over all 480 positions.
// Each listed value differs from rounded f64 by one f32 ULP. Frequency indices
// address the half-width vector, value indices address the row-major table.
// Regenerate from Marian's formula with tools/native/positions.cpp.
#[derive(Default)]
struct Rounding {
    frequency_up: &'static [usize],
    frequency_down: &'static [usize],
    value_up: &'static [usize],
    value_down: &'static [usize],
}

fn native_rounding(dim: usize) -> Rounding {
    match dim {
        256 => Rounding {
            frequency_up: &[45],
            frequency_down: &[52],
            value_up: &[
                23192, 29639, 33110, 45261, 71868, 72578, 76982, 85291, 88357, 89135, 90275, 99545,
                101091, 115162, 121652,
            ],
            value_down: &[
                4085, 10124, 11822, 14088, 20335, 23271, 34037, 34355, 34540, 43802, 47106, 54260,
                55039, 69564, 75436, 85238, 89386, 100806, 100861, 110340,
            ],
        },
        384 => Rounding {
            frequency_up: &[45],
            frequency_down: &[144],
            value_up: &[
                16173, 29624, 34490, 42531, 46784, 51298, 53436, 54089, 58954, 73035, 73979, 95567,
                104502, 109692, 115490, 140238, 152407, 155461, 166431, 177375, 177903,
            ],
            value_down: &[
                1110, 2332, 2599, 4198, 4481, 4573, 5100, 5289, 6878, 9175, 13806, 17666, 19162,
                39918, 40695, 48024, 50915, 58337, 71284, 72950, 81377, 82559, 87059, 91808,
                103310, 103683, 104655, 130621, 141689, 147655, 157044, 158155, 164969, 165108,
                165936, 167844, 175823,
            ],
        },
        512 => Rounding {
            frequency_up: &[],
            frequency_down: &[59, 169],
            value_up: &[
                38807, 39501, 48214, 50356, 55329, 60328, 89914, 102170, 111911, 118106, 122810,
                129393, 133266, 140306, 142779, 160811, 160910, 166340, 171459, 174986, 193368,
                202863, 207998, 211852, 215859, 232451,
            ],
            value_down: &[
                8111, 13802, 14015, 18354, 19437, 23011, 25558, 27953, 31202, 40567, 58763, 63898,
                74203, 78315, 94696, 96115, 100969, 102528, 110079, 117898, 118492, 126544, 145442,
                145520, 165345, 176981, 188408, 206482, 207802, 214370, 219301, 224585, 236130,
                239177,
            ],
        },
        _ => Rounding::default(),
    }
}
