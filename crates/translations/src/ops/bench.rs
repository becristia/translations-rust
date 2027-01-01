use super::{Linear, Matrix, linear};
use std::{hint::black_box, time::Instant};

/// Three one-thread rounds. Time complete projections including quantization,
/// bias and output conversion. Rows use the real model dimensions with
/// deterministic synthetic inputs, so the benchmark works without models.
pub fn benchmark() {
    println!("M,K,N,round1_us,round2_us,round3_us");
    for (d, ffn) in [(256, 1536), (384, 1536), (512, 2048)] {
        for rows in [1, 8, 32, 128] {
            measure(rows, d, d);
        }
        for rows in [1, 8] {
            measure(rows, d, ffn);
            measure(rows, ffn, d);
        }
    }
    measure(1, 384, 232);
}

fn measure(m: usize, k: usize, n: usize) {
    let x: Vec<_> = (0..m * k)
        .map(|i| ((i * 37 % 333) as f32 - 166.) / 16.)
        .collect();
    let layer = Linear {
        alpha: 16.,
        w: Matrix {
            k,
            n,
            scale: 128.,
            data: (0..k * n)
                .map(|i| (i * 31 + i / 103) as i8)
                .collect::<Vec<_>>()
                .into(),
        },
        bias: Some((0..n).map(|i| i as f32 / 256.).collect()),
    };
    let mut scratch = Vec::with_capacity(m * k);
    let mut out = vec![0.; m * n];
    let mut evaluate = || {
        linear(black_box(&x), black_box(&layer), &mut scratch, &mut out);
        black_box(&out);
    };
    for _ in 0..10 {
        evaluate();
    }
    print!("{m},{k},{n}");
    for _ in 0..3 {
        let start = Instant::now();
        for _ in 0..100 {
            evaluate();
        }
        print!(",{:.3}", start.elapsed().as_secs_f64() * 1e4);
    }
    println!();
}
