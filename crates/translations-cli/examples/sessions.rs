//! Run from the workspace root with the pinned es-en model. One trial per process.
#[path = "../src/metrics.rs"]
mod metrics;

use metrics::{Memory, sample};
use serde_json::{Value, json};
use std::{
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};
use translations::{Error, GenerationMode, Model, StopReason, Translator};

const WARMUP: usize = 10;
const N: usize = 100;
// All eight ordered batch shapes (two starting positions per width) have
// also been checked against the native driver. Content counts exclude EOS.
const TEXT: [&str; 2] = ["Hola, mundo.", "Esta es una prueba de traducción."];
const EXPECTED: [&str; 2] = ["Hi, world.", "This is a translation test."];
const CONTENT: [usize; 2] = [4, 6];

struct Run {
    start: Instant,
    end: Instant,
    latencies: [Duration; N],
    allocations: usize,
}

fn request(t: &mut Translator, width: usize, phase: usize) -> Result<Duration, Error> {
    if width == 0 {
        let start = Instant::now();
        let text = t.translate(TEXT[phase])?;
        let elapsed = start.elapsed();
        assert!(text == EXPECTED[phase]);
        return Ok(elapsed);
    }
    let inputs: [&str; 8] = std::array::from_fn(|i| TEXT[(i + phase) % 2]);
    let start = Instant::now();
    let texts = t.translate_batch(&inputs[..width])?;
    let elapsed = start.elapsed();
    assert_eq!(texts.len(), width);
    assert!(
        texts
            .iter()
            .enumerate()
            .all(|(i, t)| t == EXPECTED[(i + phase) % 2])
    );
    Ok(elapsed)
}

fn warm(t: &mut Translator, width: usize) -> Result<(), Error> {
    for i in 0..WARMUP {
        request(t, width, i % 2)?;
    }
    Ok(())
}

fn run(t: &mut Translator, width: usize, phase: usize) -> Result<Run, Error> {
    let mut latencies = [Duration::ZERO; N];
    let before = metrics::allocations();
    let start = Instant::now();
    for (i, elapsed) in latencies.iter_mut().enumerate() {
        *elapsed = request(t, width, (i + phase) % 2)?;
    }
    Ok(Run {
        start,
        end: Instant::now(),
        latencies,
        allocations: metrics::allocations() - before,
    })
}

fn report(width: usize, runs: &[Run], memory: Memory, baseline: u64) -> Value {
    let mut samples: Vec<_> = runs.iter().flat_map(|r| r.latencies).collect();
    samples.sort_unstable();
    let start = runs.iter().map(|r| r.start).min().unwrap();
    let end = runs.iter().map(|r| r.end).max().unwrap();
    let sentences = samples.len() * width.max(1);
    let elapsed = (end - start).as_secs_f64();
    let percentile = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1].as_micros();
    json!({
        "api": if width==0 {"translate"}else{"translate_batch"}, "batch":width.max(1),
        "sessions":runs.len(),"calls":samples.len(),"p50_us":percentile(50),"p95_us":percentile(95),
        "sentences_s":sentences as f64 / elapsed,
        "tokens_s": (sentences/2 * CONTENT.iter().sum::<usize>()) as f64 / elapsed,
        // The allocation counter is process-wide and cannot separate overlapping calls.
        "allocations_per_call":(runs.len()==1).then(||runs[0].allocations as f64 / N as f64),
        "current_mib":mib(memory.current.unwrap(),baseline),"threads":memory.threads,
    })
}

fn mib(bytes: u64, base: u64) -> f64 {
    (bytes as f64 - base as f64) / 1048576.0
}

/// Apple's task footprint can retain pages after Rust releases all its
/// buffers. Report live blocks separately, without forcing allocator relief.
#[cfg(target_os = "macos")]
fn heap_bytes() -> u64 {
    #[repr(C)]
    #[derive(Default)]
    struct Statistics {
        blocks_in_use: u32,
        size_in_use: usize,
        max_size_in_use: usize,
        size_allocated: usize,
    }
    unsafe extern "C" {
        fn malloc_zone_statistics(zone: *mut std::ffi::c_void, stats: *mut Statistics);
    }
    let mut stats = Statistics::default();
    // SAFETY: macOS SDK malloc/malloc.h defines malloc_statistics_t as above.
    // A null zone requests the sum across zones; the out buffer is exclusive.
    unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut stats) }
    stats.size_in_use as u64
}

#[cfg(not(target_os = "macos"))]
fn heap_bytes() -> u64 {
    0
}

fn snapshot() -> (Memory, u64) {
    (sample(), heap_bytes())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let line = include_str!("../../translations/tests/fixtures/es.jsonl")
        .lines()
        .nth(111)
        .unwrap();
    let long: Value = serde_json::from_str(line)?;
    let text = long["input"].as_str().unwrap();
    let expected = long["output"].as_str().unwrap();
    let baseline_heap = heap_bytes();
    let baseline = sample().current.ok_or("requires macOS task_info")?;
    let model = Model::from_dir("references/models/es-en")?;
    let loaded = snapshot();
    let mut first = model.translator_with_mode(GenerationMode::Mozilla)?;
    request(&mut first, 0, 0)?;
    let initial = snapshot();
    let mut second = model.translator_with_mode(GenerationMode::Mozilla)?;
    request(&mut second, 0, 0)?;
    let two_short = snapshot();
    drop(second);
    let back_to_one = snapshot();

    let mut serial = Vec::with_capacity(5);
    for width in [0, 1, 2, 4, 8] {
        warm(&mut first, width)?;
        serial.push((width, run(&mut first, width, 0)?, sample()));
    }
    let alternate = |t: &mut Translator| -> Result<(), Error> {
        let out = t.translate_detailed(text)?;
        assert!(out.text == expected && out.stops == [StopReason::LengthLimit]);
        request(t, 0, 0)?;
        Ok(())
    };
    for _ in 0..WARMUP {
        alternate(&mut first)?;
    }
    let warm_long = snapshot();
    for _ in 0..N / 2 {
        alternate(&mut first)?;
    }
    let middle = snapshot();
    for _ in N / 2..N {
        alternate(&mut first)?;
    }
    let one_long = snapshot();
    let mut second = model.translator_with_mode(GenerationMode::Mozilla)?;
    alternate(&mut second)?;
    let two_long = snapshot();
    warm(&mut first, 0)?;
    warm(&mut second, 0)?;
    let gate = Barrier::new(2);
    let (runs, parallel) = thread::scope(|scope| -> Result<_, Error> {
        let worker = scope.spawn(|| {
            gate.wait();
            run(&mut second, 0, 1)
        });
        let parallel = sample();
        gate.wait();
        let a = run(&mut first, 0, 0)?;
        let b = worker.join().expect("second worker panicked")?;
        Ok(([a, b], parallel))
    })?;
    drop(second);
    let after_second = snapshot();
    drop(first);
    let after_sessions = snapshot();
    drop(model);
    thread::sleep(Duration::from_millis(100));
    let released = snapshot();

    for (width, run, memory) in serial {
        println!("{}", report(width, &[run], memory, baseline));
    }
    println!("{}", report(0, &runs, parallel, baseline));
    let mut memory = serde_json::Map::new();
    let mut heap = serde_json::Map::new();
    for (label, (stats, bytes)) in [
        ("loaded", loaded),
        ("first", initial),
        ("second", two_short),
        ("first_again", back_to_one),
        ("warm", warm_long),
        ("pair50", middle),
        ("pair100", one_long),
        ("both_long", two_long),
        ("drop_second", after_second),
        ("drop_sessions", after_sessions),
        ("released", released),
    ] {
        memory.insert(label.into(), json!(mib(stats.current.unwrap(), baseline)));
        heap.insert(label.into(), json!(mib(bytes, baseline_heap)));
    }
    println!(
        "{}",
        json!({"mib":memory,"live_heap_mib":heap,"baseline_bytes":baseline,
        "load_peak_mib":mib(loaded.0.peak.unwrap(),baseline),
        "before_parallel_peak_mib":mib(one_long.0.peak.unwrap(),baseline),
        "peak_mib":mib(released.0.peak.unwrap(),baseline)})
    );
    Ok(())
}
