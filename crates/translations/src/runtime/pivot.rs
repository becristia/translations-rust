//! Two independent sessions. The owned hand-off stores text and byte boundaries,
//! never a model handle, inference workspace or first-vocabulary token IDs.
use super::{
    Decoded, GenerationMode, Observe, Plan, StopReason, Translator,
    format::{Composer, Evidence},
};
use crate::{
    Error,
    tokenizer::{self, MAX_SEGMENTS, MAX_TEXT_BYTES, Segment, rewrap},
};
use std::{
    fmt,
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

pub use rewrap::Boundary;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFormat {
    Faithful,
    Natural,
}

/// Caller-supplied sentence spacing. Use Preserve for unverified languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spacing {
    Compact,
    Space,
    Preserve,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PivotOptions {
    pub format: TextFormat,
    pub source: Spacing,
    pub target: Spacing,
    /// Only true when NBSP is known to be an ordinary sentence separator.
    pub sentence_nbsp: bool,
}
impl Default for PivotOptions {
    fn default() -> Self {
        Self {
            format: TextFormat::Natural,
            source: Spacing::Preserve,
            target: Spacing::Preserve,
            sentence_nbsp: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PivotStatus {
    Complete,
    Partial,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PivotFailure {
    InvalidUtf8,
    ResourceLimit,
    OutputLimit(StopReason),
    EmptyPivot,
    IncompletePivot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PivotIssue {
    pub input: usize,
    pub hop: u8,
    pub segment: Option<usize>,
    pub reason: PivotFailure,
    /// Measured width including EOS, when second-hop wrapping failed.
    pub width: Option<usize>,
}

#[derive(Debug)]
pub enum PivotError {
    Shared(Error),
    Input(PivotIssue),
    ModeMismatch,
}
impl From<Error> for PivotError {
    fn from(e: Error) -> Self {
        Self::Shared(e)
    }
}
impl fmt::Display for PivotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shared(e) => e.fmt(f),
            Self::Input(issue) => write!(
                f,
                "pivot input {} hop {} segment {:?}: {:?}",
                issue.input, issue.hop, issue.segment, issue.reason
            ),
            Self::ModeMismatch => f.write_str("generation modes must match"),
        }
    }
}
impl std::error::Error for PivotError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Shared(e) => Some(e),
            Self::Input(_) | Self::ModeMismatch => None,
        }
    }
}

/// Ranges refer to the faithful English hand-off, not the displayed output.
#[derive(Debug, PartialEq, Eq)]
pub struct PivotSegment {
    pub parent: usize,
    pub child: usize,
    /// Raw English substring handed to the second tokenizer.
    pub range: Range<usize>,
    /// Immediately preceding raw gap, excluding any skipped parent body.
    pub gap: Range<usize>,
    pub boundary: Boundary,
    pub rewrapped: bool,
    pub width: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PivotResult {
    pub text: String,
    pub status: PivotStatus,
    pub issue: Option<PivotIssue>,
    /// Original source and faithful English byte ranges in parent order.
    /// Both include parents later skipped or rewrapped by the second leg.
    pub source_ranges: Vec<Range<usize>>,
    pub english_ranges: Vec<Range<usize>>,
    pub first_stops: Vec<StopReason>,
    pub second_stops: Vec<StopReason>,
    pub skipped_empty: Vec<usize>,
    pub segments: Vec<PivotSegment>,
}
impl PivotResult {
    pub fn complete(&self) -> bool {
        self.status == PivotStatus::Complete
    }
}

#[derive(Default)]
struct Row {
    english: String,
    source_ranges: Vec<Range<usize>>,
    spans: Vec<Range<usize>>,
    edges: Vec<(Boundary, Evidence)>,
    stops: Vec<StopReason>,
    issue: Option<PivotIssue>,
    skipped: Vec<usize>,
    segments: Vec<PivotSegment>,
}

pub struct PivotBatch {
    mode: GenerationMode,
    rows: Vec<Row>,
}

fn check(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn issue(input: usize, hop: u8, segment: Option<usize>, reason: PivotFailure) -> PivotIssue {
    PivotIssue {
        input,
        hop,
        segment,
        reason,
        width: None,
    }
}

fn account(total: &mut usize, n: usize, max: usize, field: &'static str) -> Result<(), Error> {
    *total += n;
    if *total > max {
        return Err(Error::ResourceLimit(field));
    }
    Ok(())
}

fn annotate(row: &mut Row, source: &str, segments: &[Segment], pieces: &[String]) {
    let mut end = 0;
    for (segment, piece) in segments.iter().zip(pieces) {
        let span = segment.span();
        let edge = if segment.forced {
            (Boundary::Forced, Evidence::at(source, end, span.start))
        } else {
            (Boundary::Sentence, Evidence::default())
        };
        row.edges.push(edge);
        row.english.push_str(&source[end..span.start]);
        let begin = row.english.len();
        row.english.push_str(piece);
        row.spans.push(begin..row.english.len());
        end = span.end;
        row.source_ranges.push(span);
    }
    if !segments.is_empty() {
        row.english.push_str(&source[end..]);
    }
}

struct DecodedInputs<'a> {
    texts: Vec<&'a str>,
    rows: Vec<Row>,
    plan: Plan,
    decoded: Vec<Decoded>,
}
#[derive(Clone, Copy, PartialEq)]
enum Delivery {
    Detailed,
    Complete,
    // The engine's Mozilla mode returns native truncated output, but still
    // fails on malformed input, resource errors and other hard failures.
    AllowOutputLimit,
}

impl Delivery {
    fn check(self, problem: Option<PivotIssue>) -> Result<(), PivotError> {
        if let Some(problem) = problem {
            match self {
                Self::Detailed => (),
                Self::AllowOutputLimit
                    if matches!(problem.reason, PivotFailure::OutputLimit(_)) => {}
                _ => return Err(PivotError::Input(problem)),
            }
        }
        Ok(())
    }
}

fn decode_inputs<'a, T: AsRef<[u8]>>(
    first: &mut Translator,
    inputs: &'a [T],
    cancel: &AtomicBool,
    delivery: Delivery,
    trace: &mut impl Observe,
) -> Result<DecodedInputs<'a>, PivotError> {
    check(cancel)?;
    if inputs.len() > MAX_SEGMENTS {
        return Err(Error::ResourceLimit("batch inputs").into());
    }
    let mut rows = Vec::with_capacity(inputs.len());
    let mut groups = Vec::with_capacity(inputs.len());
    let mut texts = Vec::with_capacity(inputs.len());
    let (mut bytes, mut count) = (0, 0);
    for (i, input) in inputs.iter().enumerate() {
        check(cancel)?;
        let mut row = Row::default();
        let data = input.as_ref();
        let mut parts = Vec::new();
        let mut source = "";
        if data.len() > MAX_TEXT_BYTES {
            row.issue = Some(issue(i, 1, None, PivotFailure::ResourceLimit));
        } else if let Ok(text) = std::str::from_utf8(data) {
            match tokenizer::segments_cancellable(text, &first.model.0.source, cancel) {
                Ok(segments) => {
                    account(&mut bytes, text.len(), MAX_TEXT_BYTES, "request bytes")?;
                    account(&mut count, segments.len(), MAX_SEGMENTS, "request segments")?;
                    parts = segments;
                    source = text;
                }
                Err(Error::ResourceLimit(_)) => {
                    row.issue = Some(issue(i, 1, None, PivotFailure::ResourceLimit))
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            row.issue = Some(issue(i, 1, None, PivotFailure::InvalidUtf8));
        }
        delivery.check(row.issue)?;
        rows.push(row);
        groups.push(parts);
        texts.push(source);
    }
    let plan = Plan::from_inputs(groups);
    let decoded = first.execute(&plan, cancel, trace)?;
    Ok(DecodedInputs {
        rows,
        plan,
        decoded,
        texts,
    })
}

/// One model, with the same per-input validation, stable batching and final
/// boundary policy as a two-leg request. No intermediate language is produced.
pub fn direct_detailed<T: AsRef<[u8]>>(
    session: &mut Translator,
    inputs: &[T],
    options: PivotOptions,
    cancel: &AtomicBool,
) -> Result<Vec<PivotResult>, PivotError> {
    direct_rows(
        session,
        inputs,
        options,
        cancel,
        Delivery::Detailed,
        &mut (),
    )
}

#[cfg(feature = "diagnostics")]
pub(crate) fn direct_observed<T: AsRef<[u8]>>(
    session: &mut Translator,
    inputs: &[T],
    options: PivotOptions,
    cancel: &AtomicBool,
    trace: &mut impl Observe,
) -> Result<Vec<PivotResult>, PivotError> {
    direct_rows(session, inputs, options, cancel, Delivery::Detailed, trace)
}

fn direct_rows<T: AsRef<[u8]>>(
    session: &mut Translator,
    inputs: &[T],
    options: PivotOptions,
    cancel: &AtomicBool,
    delivery: Delivery,
    trace: &mut impl Observe,
) -> Result<Vec<PivotResult>, PivotError> {
    let DecodedInputs {
        rows,
        plan,
        decoded,
        texts,
    } = decode_inputs(session, inputs, cancel, delivery, trace)?;
    let mut out = Vec::with_capacity(rows.len());
    for (i, (mut row, decoded)) in rows.into_iter().zip(decoded).enumerate() {
        check(cancel)?;
        let group = &plan.inputs[i];
        let source = texts[i];
        trace.composed(|| tokenizer::join(source, group, &decoded.pieces));
        let mut composer = Composer::new(options);
        let mut end = 0;
        for (j, (part, piece)) in group.iter().zip(&decoded.pieces).enumerate() {
            let span = part.span();
            let (boundary, evidence) = if part.forced {
                (Boundary::Forced, Evidence::at(source, end, span.start))
            } else {
                (Boundary::Sentence, Evidence::default())
            };
            composer.push(&source[end..span.start], boundary, &evidence, piece);
            end = span.end;
            row.source_ranges.push(span);
            let stop = decoded.stops[j];
            if stop != StopReason::Eos && row.issue.is_none() {
                row.issue = Some(issue(i, 1, Some(j), PivotFailure::OutputLimit(stop)));
            }
        }
        let mut text = composer.finish(if group.is_empty() { "" } else { &source[end..] });
        delivery.check(row.issue)?;
        let status = if row.issue.is_none() {
            PivotStatus::Complete
        } else if decoded.pieces.iter().any(|p| !p.trim().is_empty()) {
            PivotStatus::Partial
        } else {
            text.clear();
            PivotStatus::Failed
        };
        out.push(PivotResult {
            text,
            status,
            issue: row.issue,
            source_ranges: row.source_ranges,
            first_stops: decoded.stops,
            english_ranges: vec![],
            second_stops: vec![],
            skipped_empty: vec![],
            segments: vec![],
        });
    }
    check(cancel)?;
    Ok(out)
}

fn first_leg<T: AsRef<[u8]>>(
    first: &mut Translator,
    inputs: &[T],
    cancel: &AtomicBool,
    delivery: Delivery,
    trace: &mut impl Observe,
) -> Result<PivotBatch, PivotError> {
    let DecodedInputs {
        mut rows,
        plan,
        decoded,
        texts,
    } = decode_inputs(first, inputs, cancel, delivery, trace)?;
    let mut bytes = 0;
    for (i, output) in decoded.into_iter().enumerate() {
        check(cancel)?;
        let row = &mut rows[i];
        annotate(row, texts[i], &plan.inputs[i], &output.pieces);
        trace.annotation(&row.english, &row.spans);
        row.stops = output.stops;
        if let Some((j, &reason)) = row
            .stops
            .iter()
            .enumerate()
            .find(|(_, s)| **s != StopReason::Eos)
        {
            row.issue = Some(issue(i, 1, Some(j), PivotFailure::OutputLimit(reason)));
            delivery.check(row.issue)?;
            if first.mode == GenerationMode::Guarded {
                continue;
            }
        }
        if row.english.len() > MAX_TEXT_BYTES {
            row.issue = Some(issue(i, 2, None, PivotFailure::ResourceLimit));
            delivery.check(row.issue)?;
        } else {
            account(&mut bytes, row.english.len(), MAX_TEXT_BYTES, "pivot bytes")?;
        }
    }
    check(cancel)?;
    Ok(PivotBatch {
        mode: first.mode,
        rows,
    })
}

/// Run the first leg. The first model may be released before calling from_pivot.
pub fn to_pivot<T: AsRef<[u8]>>(
    first: &mut Translator,
    inputs: &[T],
    cancel: &AtomicBool,
) -> Result<PivotBatch, PivotError> {
    first_leg(first, inputs, cancel, Delivery::Detailed, &mut ())
}

fn prepare(
    row: &mut Row,
    i: usize,
    second: &Translator,
    cancel: &AtomicBool,
) -> Result<Vec<Segment>, Error> {
    let guarded = second.mode == GenerationMode::Guarded;
    let mut group = Vec::new();
    if let Some(problem) = row.issue
        && (guarded || !matches!(problem.reason, PivotFailure::OutputLimit(_)))
    {
        return Ok(group);
    }
    let mut previous = 0;
    for (parent, span) in row.spans.iter().enumerate() {
        check(cancel)?;
        let text = &row.english[span.clone()];
        let mut width = 0;
        let parts = match rewrap::encode(
            &second.model.0.source,
            text,
            span.start,
            guarded,
            cancel,
            &mut width,
        ) {
            Ok(parts) if group.len() + parts.len() <= MAX_SEGMENTS => parts,
            Ok(_) | Err(Error::ResourceLimit(_)) => {
                let mut problem = issue(i, 2, Some(parent), PivotFailure::ResourceLimit);
                problem.width = (width > tokenizer::MAX_PIVOT_TOKENS).then_some(width);
                row.issue = Some(problem);
                row.segments.clear();
                row.skipped.clear();
                return Ok(Vec::new());
            }
            Err(e) => return Err(e),
        };
        if parts.is_empty() {
            row.skipped.push(parent);
            previous = span.end;
        }
        let rewrapped = width > tokenizer::MAX_PIVOT_TOKENS;
        for (child, part) in parts.into_iter().enumerate() {
            let boundary = if child == 0 {
                row.edges[parent].0
            } else {
                part.boundary
            };
            let gap = previous..part.range.start;
            previous = part.range.end;
            row.segments.push(PivotSegment {
                parent,
                child,
                range: part.range,
                gap,
                boundary,
                rewrapped,
                width: part.segment.ids.len(),
            });
            group.push(part.segment);
        }
    }
    if let Some(&missing) = row.skipped.first() {
        let reason = if group.is_empty() {
            PivotFailure::EmptyPivot
        } else {
            PivotFailure::IncompletePivot
        };
        row.issue = Some(issue(i, 2, Some(missing), reason));
    }
    Ok(group)
}

fn compose(row: &Row, group: &[Segment], pieces: &[String], options: PivotOptions) -> String {
    if group.is_empty() {
        return String::new();
    }
    let mut composer = Composer::new(options);
    let mut end = 0;
    let mut skipped = row.skipped.iter().copied().peekable();
    for ((segment, meta), piece) in group.iter().zip(&row.segments).zip(pieces) {
        while let Some(parent) = skipped.next_if(|&i| i < meta.parent) {
            let gap = &row.english[end..row.spans[parent].start];
            let (kind, edge) = &row.edges[parent];
            composer.push(gap, *kind, edge, "");
            end = row.spans[parent].end;
        }
        // The tokenizer can discard leading/trailing whitespace inside the
        // raw range. Preserve those margins with the adjoining source gap.
        let span = segment.span();
        debug_assert!(end <= meta.gap.start && meta.gap.end == meta.range.start);
        debug_assert!(meta.range.start <= span.start && span.end <= meta.range.end);
        let gap = &row.english[end..span.start];
        let local;
        let evidence = if meta.child == 0 {
            &row.edges[meta.parent].1
        } else {
            local = Evidence::at(&row.english, meta.gap.start, meta.gap.end);
            &local
        };
        composer.push(gap, meta.boundary, evidence, piece);
        end = span.end;
    }
    // Trailing skipped parents have no target piece. Route them through Composer
    // so Natural drops stray inter-sentence spaces while keeping structural
    // whitespace and outer margins, and Faithful stays unchanged.
    for parent in skipped {
        let gap = &row.english[end..row.spans[parent].start];
        let (kind, edge) = &row.edges[parent];
        composer.push(gap, *kind, edge, "");
        end = row.spans[parent].end;
    }
    composer.finish(&row.english[end..])
}

fn finish(
    i: usize,
    mut row: Row,
    group: &[Segment],
    decoded: Decoded,
    options: PivotOptions,
) -> PivotResult {
    let mut text = compose(&row, group, &decoded.pieces, options);
    if let Some((j, &reason)) = decoded
        .stops
        .iter()
        .enumerate()
        .find(|(_, s)| **s != StopReason::Eos)
    {
        let problem = issue(
            i,
            2,
            Some(row.segments[j].parent),
            PivotFailure::OutputLimit(reason),
        );
        if row
            .issue
            .is_none_or(|old| old.hop == 2 && old.segment > problem.segment)
        {
            row.issue = Some(problem);
        }
    }
    let status = if row.issue.is_none() {
        PivotStatus::Complete
    } else if decoded.pieces.iter().any(|p| !p.trim().is_empty()) {
        PivotStatus::Partial
    } else {
        text.clear();
        PivotStatus::Failed
    };
    PivotResult {
        text,
        status,
        issue: row.issue,
        source_ranges: row.source_ranges,
        english_ranges: row.spans,
        first_stops: row.stops,
        second_stops: decoded.stops,
        skipped_empty: row.skipped,
        segments: row.segments,
    }
}

fn second_leg(
    second: &mut Translator,
    mut batch: PivotBatch,
    options: PivotOptions,
    cancel: &AtomicBool,
    delivery: Delivery,
    trace: &mut impl Observe,
) -> Result<Vec<PivotResult>, PivotError> {
    check(cancel)?;
    if batch.mode != second.mode {
        return Err(PivotError::ModeMismatch);
    }
    let mut count = 0;
    let mut groups = Vec::with_capacity(batch.rows.len());
    for (i, row) in batch.rows.iter_mut().enumerate() {
        check(cancel)?;
        delivery.check(row.issue)?;
        let group = prepare(row, i, second, cancel)?;
        delivery.check(row.issue)?;
        account(&mut count, group.len(), MAX_SEGMENTS, "pivot segments")?;
        groups.push(group);
    }
    check(cancel)?;
    let plan = Plan::from_inputs(groups);
    let decoded = second.execute(&plan, cancel, trace)?;
    let mut results = Vec::with_capacity(decoded.len());
    for (i, (row, output)) in batch.rows.into_iter().zip(decoded).enumerate() {
        check(cancel)?;
        trace.composed(|| {
            compose(
                &row,
                &plan.inputs[i],
                &output.pieces,
                PivotOptions {
                    format: TextFormat::Faithful,
                    ..options
                },
            )
        });
        let result = finish(i, row, &plan.inputs[i], output, options);
        delivery.check(result.issue)?;
        results.push(result);
    }
    check(cancel)?;
    Ok(results)
}

/// Consume an owned hand-off. Failures local to an input retain their slots.
pub fn from_pivot(
    second: &mut Translator,
    batch: PivotBatch,
    options: PivotOptions,
    cancel: &AtomicBool,
) -> Result<Vec<PivotResult>, PivotError> {
    second_leg(second, batch, options, cancel, Delivery::Detailed, &mut ())
}

/// Explicit batch, with one detailed result per input. Use a one-element
/// slice for a single request. Invalid UTF-8 is isolated before grouping.
pub fn pivot_detailed<T: AsRef<[u8]>>(
    first: &mut Translator,
    second: &mut Translator,
    inputs: &[T],
    options: PivotOptions,
    cancel: &AtomicBool,
) -> Result<Vec<PivotResult>, PivotError> {
    if first.mode != second.mode {
        return Err(PivotError::ModeMismatch);
    }
    from_pivot(second, to_pivot(first, inputs, cancel)?, options, cancel)
}

/// All-or-error. Guarded requests never translate an incomplete English hand-off.
pub fn pivot<T: AsRef<[u8]>>(
    first: &mut Translator,
    second: &mut Translator,
    inputs: &[T],
    options: PivotOptions,
    cancel: &AtomicBool,
) -> Result<Vec<String>, PivotError> {
    let rows = pivot_complete(first, second, inputs, options, cancel)?;
    Ok(rows.into_iter().map(|row| row.text).collect())
}

/// Require complete results while retaining per-leg metadata on success.
pub fn pivot_complete<T: AsRef<[u8]>>(
    first: &mut Translator,
    second: &mut Translator,
    inputs: &[T],
    options: PivotOptions,
    cancel: &AtomicBool,
) -> Result<Vec<PivotResult>, PivotError> {
    checked_pivot(first, second, inputs, options, cancel, Delivery::Complete)
}

/// Ordinary direct or pivot batch. Reject local input errors before running
/// the corresponding network. Mozilla mode permits native output limits.
pub fn translate_checked<T: AsRef<[u8]>>(
    first: &mut Translator,
    second: Option<&mut Translator>,
    inputs: &[T],
    options: PivotOptions,
    cancel: &AtomicBool,
) -> Result<Vec<PivotResult>, PivotError> {
    let delivery = match first.mode {
        GenerationMode::Guarded => Delivery::Complete,
        GenerationMode::Mozilla => Delivery::AllowOutputLimit,
    };
    let Some(second) = second else {
        return direct_rows(first, inputs, options, cancel, delivery, &mut ());
    };
    checked_pivot(first, second, inputs, options, cancel, delivery)
}

fn checked_pivot<T: AsRef<[u8]>>(
    first: &mut Translator,
    second: &mut Translator,
    inputs: &[T],
    options: PivotOptions,
    cancel: &AtomicBool,
    delivery: Delivery,
) -> Result<Vec<PivotResult>, PivotError> {
    if first.mode != second.mode {
        return Err(PivotError::ModeMismatch);
    }
    let batch = first_leg(first, inputs, cancel, delivery, &mut ())?;
    second_leg(second, batch, options, cancel, delivery, &mut ())
}

#[cfg(feature = "diagnostics")]
pub(crate) fn observed<T: AsRef<[u8]>>(
    first: &mut Translator,
    second: &mut Translator,
    inputs: &[T],
    options: PivotOptions,
    cancel: &AtomicBool,
    a: &mut impl Observe,
    b: &mut impl Observe,
) -> Result<Vec<PivotResult>, PivotError> {
    if first.mode != second.mode {
        return Err(PivotError::ModeMismatch);
    }
    let batch = first_leg(first, inputs, cancel, Delivery::Detailed, a)?;
    second_leg(second, batch, options, cancel, Delivery::Detailed, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Model;
    use std::path::Path;

    // Override just the selected decoder histories, retaining the real
    // tokenizer, logical batches, candidate tables and output path.
    struct Inject {
        row: usize,
        selected: Range<usize>,
        token: u32,
    }
    impl Observe for Inject {
        fn phase(&mut self, phase: &'static str) {
            if phase == "encoder" {
                self.row += 1;
            }
        }
        fn prefix(&self, _step: usize) -> Option<u32> {
            self.selected
                .contains(&(self.row - 1))
                .then_some(self.token)
        }
    }
    fn session(key: &str) -> Translator {
        Model::from_dir(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../references/compat/models")
                .join(key),
        )
        .unwrap()
        .translator()
        .unwrap()
    }

    const DA: &str = "en-da--spring-2024_XUm0Ij8WSfabkKeKA_Xv_g";

    fn annotated(parts: &[&str], gaps: &[&str]) -> Row {
        assert_eq!(gaps.len(), parts.len() + 1);
        let mut row = Row::default();
        for (i, piece) in parts.iter().enumerate() {
            row.english.push_str(gaps[i]);
            let start = row.english.len();
            row.english.push_str(piece);
            row.spans.push(start..row.english.len());
            row.edges.push((Boundary::Sentence, Evidence::default()));
            row.stops.push(StopReason::Eos);
        }
        row.english.push_str(gaps.last().unwrap());
        row
    }

    #[test]
    #[ignore = "requires locked en-da"]
    fn regression_skipped_parent_is_never_a_gap() {
        let second = session(DA);
        let cancel = AtomicBool::new(false);
        let mut row = annotated(
            &["\u{200b}", "left", "   ", "\u{feff}", "right", "\u{200b}"],
            &["  ", "\t", "\n", "\t", "\n", "  ", "\n"],
        );
        let group = prepare(&mut row, 0, &second, &cancel).unwrap();
        assert_eq!(row.skipped, [0, 2, 3, 5]);
        let pieces = vec!["A".to_owned(), "B".to_owned()];
        for (format, want) in [
            (TextFormat::Faithful, "  \tA\n\t\nB  \n"),
            (TextFormat::Natural, "  \tA\n\t\nB\n"),
        ] {
            let opts = PivotOptions {
                format,
                target: Spacing::Space,
                ..Default::default()
            };
            assert_eq!(compose(&row, &group, &pieces, opts), want);
        }
        // Trailing skipped sentence after an ordinary space must not leave a stray trailing space in Natural.
        let mut trailing = annotated(&["left", "\u{200b}"], &["  ", " ", "\t"]);
        let tgroup = prepare(&mut trailing, 0, &second, &cancel).unwrap();
        assert_eq!(trailing.skipped, [1]);
        assert_eq!(
            compose(
                &trailing,
                &tgroup,
                &["Hej.".to_owned()],
                PivotOptions {
                    format: TextFormat::Natural,
                    target: Spacing::Space,
                    ..Default::default()
                }
            ),
            "  Hej.\t"
        );
        assert_eq!(
            compose(
                &trailing,
                &tgroup,
                &["你好。".to_owned()],
                PivotOptions {
                    format: TextFormat::Natural,
                    target: Spacing::Compact,
                    ..Default::default()
                }
            ),
            "  你好。\t"
        );
        assert_eq!(&row.english[row.segments[1].gap.clone()], "\n");
    }

    #[test]
    #[ignore = "requires locked en-da"]
    fn regression_empty_output_spacing() {
        let second = session(DA);
        for (gaps, compact, spaced, faithful) in [
            (["  ", " ", " ", "\t"], "  AB\t", "  A B\t", "  A  B\t"),
            (["", " ", "\n  ", ""], "A\n  B", "A\n  B", "A \n  B"),
            (["", " ", "", ""], "AB", "A B", "A B"),
        ] {
            let mut row = annotated(&["left", "middle", "right"], &gaps);
            let group = prepare(&mut row, 0, &second, &AtomicBool::new(false)).unwrap();
            for (format, target, want) in [
                (TextFormat::Natural, Spacing::Compact, compact),
                (TextFormat::Natural, Spacing::Space, spaced),
                (TextFormat::Natural, Spacing::Preserve, faithful),
                (TextFormat::Faithful, Spacing::Compact, faithful),
            ] {
                let opts = PivotOptions {
                    format,
                    target,
                    ..Default::default()
                };
                assert_eq!(
                    compose(&row, &group, &["A".into(), "".into(), "B".into()], opts),
                    want
                );
            }
        }
    }

    #[test]
    #[ignore = "requires locked en-da"]
    fn raw_ranges_and_normalized_margins_remain_distinct() {
        let second = session(DA);
        let mut row = annotated(&["  left  ", " right "], &["\t", "\n", "\t"]);
        let group = prepare(&mut row, 0, &second, &AtomicBool::new(false)).unwrap();
        for (meta, part) in row.segments.iter().zip(&group) {
            assert_eq!(meta.range, row.spans[meta.parent]);
            assert_eq!(
                &row.english[part.span()],
                row.english[meta.range.clone()].trim()
            );
        }
        assert_eq!(&row.english[row.segments[1].gap.clone()], "\n");
        for format in [TextFormat::Natural, TextFormat::Faithful] {
            let opts = PivotOptions {
                format,
                target: Spacing::Compact,
                ..Default::default()
            };
            assert_eq!(
                compose(&row, &group, &["A".into(), "B".into()], opts),
                "\t  A  \n B \t"
            );
        }
    }

    #[test]
    #[ignore = "requires locked en-da"]
    fn strict_input_errors_skip_first_network_and_preserve_indices() {
        let mut session = session(DA);
        let cancel = AtomicBool::new(false);
        let excessive = "x\n".repeat(4097);
        for (bad, want) in [
            (&b"\xff"[..], PivotFailure::InvalidUtf8),
            (excessive.as_bytes(), PivotFailure::ResourceLimit),
        ] {
            let batch = [&b"Hello"[..], bad, b"Hello"];
            for delivery in [Delivery::Complete, Delivery::AllowOutputLimit] {
                let mut obs = Inject {
                    row: 0,
                    selected: 0..0,
                    token: 0,
                };
                let result = first_leg(&mut session, &batch, &cancel, delivery, &mut obs);
                assert!(matches!(result,Err(PivotError::Input(e))if e.input==1 && e.reason==want));
                assert_eq!(obs.row, 0);
            }
        }
    }

    #[test]
    #[ignore = "requires locked en-da"]
    fn skipped_parent_never_reuses_forced_whitespace() {
        let second = session(DA);
        let mut row = annotated(&["A", "\u{200b}", "B"], &["", "", "", ""]);
        row.edges[2] = (Boundary::Forced, Evidence::at("in    the", 2, 2));
        let group = prepare(&mut row, 0, &second, &AtomicBool::new(false)).unwrap();
        let opts = PivotOptions {
            target: Spacing::Space,
            ..Default::default()
        };
        assert_eq!(
            compose(&row, &group, &["left".into(), "right".into()], opts),
            "left right"
        );
    }

    #[test]
    #[ignore = "requires locked en-da"]
    fn regression_strict_mozilla_skips_second_network_on_hard_error() {
        let mut b = session(DA);
        b.mode = GenerationMode::Mozilla;
        let bad = Row {
            issue: Some(issue(0, 1, None, PivotFailure::InvalidUtf8)),
            ..Default::default()
        };
        let batch = PivotBatch {
            mode: b.mode,
            rows: vec![bad, annotated(&["Hello"], &["", ""])],
        };
        let mut observer = Inject {
            row: 0,
            selected: 0..0,
            token: 0,
        };
        let result = second_leg(
            &mut b,
            batch,
            PivotOptions::default(),
            &AtomicBool::new(false),
            Delivery::Complete,
            &mut observer,
        );
        assert!(matches!(result,Err(PivotError::Input(e)) if e.input==0));
        assert_eq!(observer.row, 0);
    }

    #[test]
    fn regression_shared_error_chain() {
        let err = PivotError::Shared(Error::Cancelled);
        assert!(std::error::Error::source(&err).is_some_and(|e| e.is::<Error>()));
    }

    #[test]
    #[ignore = "requires locked es-en and en-da"]
    fn isolated_failures_at_seventeenth_subtitle() {
        let mut a = session("es-en--retrain_hr_HbNjJ60BTwmVTbhfFxuduA");
        let mut b = session("en-da--spring-2024_XUm0Ij8WSfabkKeKA_Xv_g");
        let cancel = AtomicBool::new(false);
        let opts = PivotOptions::default();
        for (count, slot) in [(1, 0), (20, 16)] {
            for strict in [true, false] {
                let delivery = if strict {
                    Delivery::Complete
                } else {
                    Delivery::Detailed
                };
                for (hop, token, multi, reason) in [
                    (
                        1,
                        1000,
                        false,
                        PivotFailure::OutputLimit(StopReason::Repetition),
                    ),
                    (
                        2,
                        1000,
                        false,
                        PivotFailure::OutputLimit(StopReason::Repetition),
                    ),
                    (1, 0, false, PivotFailure::EmptyPivot),
                    (1, 0, true, PivotFailure::IncompletePivot),
                ] {
                    let mut texts = vec!["Hola."; count];
                    if multi {
                        texts[slot] = "Hola.\nHola.\nHola.";
                    }
                    let at = slot + usize::from(multi);
                    let mut inject = Inject {
                        row: 0,
                        selected: at..at + 1,
                        token,
                    };
                    let result = if hop == 1 {
                        let batch =
                            first_leg(&mut a, &texts, &cancel, Delivery::Detailed, &mut inject)
                                .unwrap();
                        let mut observer = Inject {
                            row: 0,
                            selected: 0..0,
                            token: 0,
                        };
                        let out = second_leg(&mut b, batch, opts, &cancel, delivery, &mut observer);
                        if strict {
                            assert_eq!(observer.row, 0);
                        }
                        out
                    } else {
                        let batch = to_pivot(&mut a, &texts, &cancel).unwrap();
                        second_leg(&mut b, batch, opts, &cancel, delivery, &mut inject)
                    };
                    if strict {
                        assert!(
                            matches!(result,Err(PivotError::Input(e)) if e.input==slot && e.reason==reason)
                        );
                    } else {
                        let rows = result.unwrap();
                        assert_eq!(rows.len(), count);
                        assert_eq!(rows.iter().filter(|r| r.complete()).count(), count - 1);
                        let r = &rows[slot];
                        assert_eq!(r.issue.unwrap().reason, reason);
                        if multi {
                            assert_eq!(r.skipped_empty, [1]);
                            assert_eq!(
                                r.segments.iter().map(|s| s.parent).collect::<Vec<_>>(),
                                [0, 2]
                            );
                        }
                        if multi || hop == 2 {
                            assert_eq!(r.status, PivotStatus::Partial);
                            assert!(!r.text.is_empty());
                        } else {
                            assert_eq!(r.status, PivotStatus::Failed);
                            assert!(r.text.is_empty() && r.second_stops.is_empty());
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires locked en-da"]
    fn p1_mozilla_eos_only_pivot_segment_forces_empty_eos() {
        let mut second = Model::from_dir(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../references/compat/models")
                .join(DA),
        )
        .unwrap()
        .translator_with_mode(GenerationMode::Mozilla)
        .unwrap();
        let cancel = AtomicBool::new(false);
        let batch = PivotBatch {
            mode: GenerationMode::Mozilla,
            rows: vec![annotated(&[""], &["", ""]), annotated(&["   "], &["", ""])],
        };
        let rows = from_pivot(
            &mut second,
            batch,
            PivotOptions {
                format: TextFormat::Faithful,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].complete() && rows[0].text.is_empty());
        assert_eq!(rows[0].second_stops, [StopReason::Eos]);
        // Faithful mode preserves the source whitespace gap before the empty EOS
        // without hallucinating any target-language tokens.
        assert!(rows[1].complete() && rows[1].text == "   ");
        assert_eq!(rows[1].second_stops, [StopReason::Eos]);
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires the locked en-da model"]
fn rewrap_real_network_and_report_original_indices() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../references/compat/models/en-da--spring-2024_XUm0Ij8WSfabkKeKA_Xv_g");
    let model = crate::Model::from_dir(path).unwrap();
    let cancel = AtomicBool::new(false);
    let opts = PivotOptions::default();
    let mut second = model.translator().unwrap();
    for n in [127usize, 128, 129, 135, 159, 160, 161, 256, 1025] {
        let text = "in ".repeat(n - 1).trim_end().to_owned();
        let batch = |mode| PivotBatch {
            mode,
            rows: vec![Row {
                spans: std::iter::once(0..text.len()).collect(),
                english: text.clone(),
                stops: vec![StopReason::Eos],
                edges: vec![(Boundary::Sentence, Evidence::default())],
                ..Row::default()
            }],
        };
        let out = from_pivot(&mut second, batch(GenerationMode::Guarded), opts, &cancel).unwrap();
        let segments = &out[0].segments;
        assert_eq!(segments.len(), (n - 1).div_ceil(159));
        let mut restored = String::new();
        for (child, part) in segments.iter().enumerate() {
            assert!(part.width <= 160);
            assert_eq!(part.child, child);
            assert_eq!(part.parent, 0);
            assert_eq!(part.rewrapped, n > 160);
            restored.push_str(&text[part.gap.clone()]);
            restored.push_str(&text[part.range.clone()]);
        }
        assert_eq!(restored, text);
        if n > 160 {
            let mut native = model.translator_with_mode(GenerationMode::Mozilla).unwrap();
            let out =
                from_pivot(&mut native, batch(GenerationMode::Mozilla), opts, &cancel).unwrap();
            assert_eq!(out[0].status, PivotStatus::Failed);
            assert_eq!(out[0].issue.unwrap().width, Some(n));
            assert_eq!(out[0].issue.unwrap().segment, Some(0));
        }
    }
}
