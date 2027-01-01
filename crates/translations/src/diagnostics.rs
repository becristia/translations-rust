//! Development-only observations from the same plan as translation.
use crate::{
    Error, Model,
    runtime::plan::{Candidates, Plan},
};

#[derive(Default)]
pub struct Tokens {
    pub source: Vec<Vec<Vec<u32>>>,
    pub tokens: Vec<Vec<Vec<[usize; 2]>>>,
    pub ranges: Vec<Vec<[usize; 2]>>,
    pub candidates: Vec<Vec<u32>>,
    pub batches: Vec<Vec<(usize, usize)>>,
    pub widths: Vec<usize>,
}
pub fn tokenize(model: &Model, inputs: &[&str]) -> Result<Tokens, Error> {
    let plan = Plan::new(&model.0, inputs, &std::sync::atomic::AtomicBool::new(false))?;
    let mut out = Tokens::default();
    let mut candidates = Candidates::default();
    for batch in &plan.batches {
        candidates.fill(&model.0, &plan, batch);
        out.candidates.push(candidates.ids.clone());
        out.batches.push(batch.rows.clone());
        out.widths.push(batch.width);
    }
    for input in plan.inputs {
        out.tokens.push(
            input
                .iter()
                .map(|s| s.ranges.iter().map(|r| [r.start, r.end]).collect())
                .collect(),
        );
        out.ranges.push(
            input
                .iter()
                .map(|s| [s.ranges[0].start, s.ranges.last().unwrap().end])
                .collect(),
        );
        out.source.push(input.into_iter().map(|s| s.ids).collect());
    }
    Ok(out)
}

pub type Generated = (crate::Translation, Vec<Vec<u32>>);
pub fn generate(session: &mut crate::Translator, texts: &[&str]) -> Result<Vec<Generated>, Error> {
    Ok(session
        .run(texts, &std::sync::atomic::AtomicBool::new(false), &mut ())?
        .into_iter()
        .map(|v| (v.translation, v.target))
        .collect())
}
pub use crate::ops::benchmark;

use std::time::Instant;
pub struct Phases {
    last: Instant,
    pub micros: std::collections::BTreeMap<&'static str, f64>,
}
impl crate::inference::Observe for Phases {
    fn phase(&mut self, key: &'static str) {
        let now = Instant::now();
        *self.micros.entry(key).or_default() += (now - self.last).as_secs_f64() * 1e6;
        self.last = now;
    }
}
pub fn profile(
    session: &mut crate::Translator,
    texts: &[&str],
) -> Result<(Vec<Generated>, Phases), Error> {
    let mut times = Phases {
        last: Instant::now(),
        micros: Default::default(),
    };
    let data = session.run(
        texts,
        &std::sync::atomic::AtomicBool::new(false),
        &mut times,
    )?;
    Ok((
        data.into_iter()
            .map(|v| (v.translation, v.target))
            .collect(),
        times,
    ))
}

/// Debug-only trace of an actual leg, including the unformatted result.
#[derive(Default)]
pub struct LegTrace {
    pub tokens: Tokens,
    pub target: Vec<Vec<Vec<u32>>>,
    pub output: Vec<String>,
    pub spans: Vec<Vec<[usize; 2]>>,
}

impl crate::inference::Observe for LegTrace {
    fn batch(&mut self, batch: &crate::runtime::plan::Batch, candidates: &[u32]) {
        self.tokens.batches.push(batch.rows.clone());
        self.tokens.widths.push(batch.width);
        self.tokens.candidates.push(candidates.to_vec());
    }
    fn decoded(&mut self, plan: &Plan, output: &[crate::runtime::Decoded]) {
        for (input, row) in plan.inputs.iter().zip(output) {
            self.tokens
                .source
                .push(input.iter().map(|s| s.ids.clone()).collect());
            self.tokens.tokens.push(
                input
                    .iter()
                    .map(|s| s.ranges.iter().map(|r| [r.start, r.end]).collect())
                    .collect(),
            );
            self.tokens.ranges.push(
                input
                    .iter()
                    .map(|s| [s.span().start, s.span().end])
                    .collect(),
            );
            self.target.push(row.target.clone());
        }
    }
    fn annotation(&mut self, text: &str, spans: &[std::ops::Range<usize>]) {
        self.output.push(text.to_owned());
        self.spans
            .push(spans.iter().map(|r| [r.start, r.end]).collect());
    }
    fn composed(&mut self, faithful: impl FnOnce() -> String) {
        self.output.push(faithful());
    }
}

pub struct PivotTrace {
    pub first: LegTrace,
    pub second: LegTrace,
    pub results: Vec<crate::PivotResult>,
}

pub fn pivot<T: AsRef<[u8]>>(
    first: &mut crate::Translator,
    second: &mut crate::Translator,
    inputs: &[T],
    options: crate::PivotOptions,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<PivotTrace, crate::PivotError> {
    let (mut a, mut b) = (LegTrace::default(), LegTrace::default());
    let results =
        crate::runtime::pivot::observed(first, second, inputs, options, cancel, &mut a, &mut b)?;
    Ok(PivotTrace {
        first: a,
        second: b,
        results,
    })
}

/// Observe the direct model's actual batches and raw text in one invocation.
pub fn direct<T: AsRef<[u8]>>(
    session: &mut crate::Translator,
    inputs: &[T],
    options: crate::PivotOptions,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(Vec<crate::PivotResult>, LegTrace), crate::PivotError> {
    let mut trace = LegTrace::default();
    let rows =
        crate::runtime::pivot::direct_observed(session, inputs, options, cancel, &mut trace)?;
    Ok((rows, trace))
}
