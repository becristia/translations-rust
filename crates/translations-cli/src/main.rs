mod benchmark;
mod metrics;
use serde_json::{Value, json};
use std::time::Instant;
use std::{
    error::Error,
    io::{self, BufRead, Read},
};
use translations::{GenerationMode, Model, diagnostics};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn tokenize(model: &Model, inputs: &[&str]) -> Result<Value> {
    let d = diagnostics::tokenize(model, inputs)?;
    Ok(
        json!({"source":d.source,"tokens":d.tokens,"ranges":d.ranges,"candidates":d.candidates,
        "batches":d.batches,"widths":d.widths}),
    )
}
fn input() -> Result<String> {
    let mut text = String::new();
    io::stdin().take((1 << 20) + 1).read_to_string(&mut text)?;
    Ok(text)
}
fn option<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2).find(|p| p[0] == key).map(|p| p[1].as_str())
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let before = metrics::sample();
    let loading = Instant::now();
    let model = Model::from_dir(option(&args, "--model").ok_or("expected --model DIR")?)?;
    let mode = if args.iter().any(|s| s == "--mozilla") {
        GenerationMode::Mozilla
    } else {
        GenerationMode::Guarded
    };
    match args.first().map(String::as_str) {
        Some("benchmark") => benchmark::run(&model, &args, mode)?,
        Some("inspect") => println!("{:#?}", model.info()),
        Some("tokenize") => println!("{}", tokenize(&model, &[&input()?])?),
        Some("translate") => {
            let mut session = model.translator_with_mode(mode)?;
            if args.iter().any(|s| s == "--detailed") {
                let out = session.translate_detailed(&input()?)?;
                eprintln!("{:?}", out.stops);
                print!("{}", out.text);
            } else {
                print!("{}", session.translate(&input()?)?);
            }
        }
        Some("driver") => {
            let mut session = model.translator_with_mode(mode)?;
            let load_us = loading.elapsed().as_secs_f64() * 1e6;
            let loaded = metrics::sample();
            let flag = |name: &str| args.iter().any(|s| s == name);
            for line in io::stdin().lock().lines() {
                let texts: Vec<String> = serde_json::from_str(&line?)?;
                let refs: Vec<_> = texts.iter().map(String::as_str).collect();
                if flag("--tokenize-only") {
                    println!("{}", tokenize(&model, &refs)?);
                    continue;
                }
                let alloc = metrics::allocations();
                let start = Instant::now();
                let (data, phases) = if flag("--profile") {
                    let (rows, phases) = diagnostics::profile(&mut session, &refs)?;
                    (rows, Some(phases.micros))
                } else {
                    (diagnostics::generate(&mut session, &refs)?, None)
                };
                let us = start.elapsed().as_secs_f64() * 1e6;
                let allocations = metrics::allocations() - alloc;
                let now = metrics::sample();
                let mut row = json!({"us":us,"load_us":load_us,"threads":now.threads,"allocations":allocations,
                    "before_bytes":before.current,"loaded_bytes":loaded.current,"load_peak_bytes":loaded.peak,
                    "resident_bytes":now.current,"peak_bytes":now.peak,"profile":phases,
                    "output":data.iter().map(|v|&v.0.text).collect::<Vec<_>>()});
                if flag("--ids") {
                    row["target"] = json!(data.iter().map(|v| &v.1).collect::<Vec<_>>());
                    let stops: Vec<_> = data
                        .iter()
                        .map(|(translation, _)| {
                            translation
                                .stops
                                .iter()
                                .map(|s| format!("{s:?}"))
                                .collect::<Vec<_>>()
                        })
                        .collect();
                    row["stop"] = json!(stops);
                    row.as_object_mut()
                        .unwrap()
                        .append(tokenize(&model, &refs)?.as_object_mut().unwrap());
                }
                println!("{}", row);
            }
        }
        _ => {
            return Err(
                "usage: translations-cli inspect|tokenize|translate|driver|benchmark --model DIR [--mozilla]".into(),
            );
        }
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
