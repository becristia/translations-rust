use crate::{Result, metrics, option};
use serde_json::json;
use std::time::Instant;
use translations::{GenerationMode, Model, StopReason, diagnostics};

pub fn run(model: &Model, args: &[String], mode: GenerationMode) -> Result<()> {
    let file = std::fs::read_to_string(option(args, "--input").ok_or("expected --input FILE")?)?;
    let rows: Vec<_> = file.lines().collect();
    let warmup = option(args, "--warmup").unwrap_or("10").parse::<usize>()?;
    let iterations = option(args, "--iterations")
        .unwrap_or("100")
        .parse::<usize>()?;
    if rows.is_empty() || iterations == 0 || iterations > 1_000_000 || warmup > 1_000_000 {
        return Err("expected nonempty input and 1..=1000000 iterations, warmup <= 1000000".into());
    }
    if option(args, "--threads").unwrap_or("1") != "1" {
        return Err("only --threads 1 is supported".into());
    }
    let mut session = model.translator_with_mode(mode)?;
    let mut samples = Vec::with_capacity(iterations);
    let mut tokens = 0;
    let mut segments = 0;
    let mut limited = 0;
    let mut repetitions = 0;
    let mut alloc = 0;
    for i in 0..warmup + iterations {
        let text = rows[if i < warmup { i } else { i - warmup } % rows.len()];
        let before = metrics::allocations();
        let start = Instant::now();
        let data = diagnostics::generate(&mut session, &[text])?;
        let us = start.elapsed().as_secs_f64() * 1e6;
        if i < warmup {
            continue;
        }
        alloc += metrics::allocations() - before;
        samples.push(us);
        for (output, target) in data {
            for (stop, ids) in output.stops.iter().zip(target) {
                let eos = *stop == StopReason::Eos;
                limited += usize::from(*stop == StopReason::LengthLimit);
                repetitions += usize::from(*stop == StopReason::Repetition);
                tokens += ids.len() - usize::from(eos);
                segments += 1;
            }
        }
    }
    samples.sort_by(f64::total_cmp);
    let seconds = samples.iter().sum::<f64>() / 1e6;
    let mem = metrics::sample();
    println!(
        "{}",
        json!({"iterations":iterations,"warmup":warmup,"threads":mem.threads,
        "p50_us":samples[iterations.div_ceil(2)-1],"p95_us":samples[(iterations*95).div_ceil(100)-1],
        "content_tokens":tokens,"tokens_s":tokens as f64/seconds,"sentences_s":segments as f64/seconds,
        "allocations_per_request":alloc as f64/iterations as f64,"length_limits":limited,
        "repetitions":repetitions,
        "resident_bytes":mem.current,"peak_bytes":mem.peak})
    );
    Ok(())
}
