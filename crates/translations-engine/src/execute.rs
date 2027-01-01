use super::*;
use std::ops::Deref;
#[cfg(feature = "diagnostics")]
use translations::diagnostics::{self, LegTrace};
use translations::{PivotError, PivotFailure, PivotIssue, PivotOptions, PivotResult};

/// The selected legs and formatting are in plan. The detailed row retains
/// source ranges, per-leg stops, skipped parent indices and rewrap metadata.
pub struct TranslationResult {
    pub plan: RoutePlan,
    pub detail: PivotResult,
    pub error: Option<Box<Error>>,
    _charge: cache::Charge,
}
impl Deref for TranslationResult {
    type Target = PivotResult;
    fn deref(&self) -> &PivotResult {
        &self.detail
    }
}
impl std::fmt::Debug for TranslationResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranslationResult")
            .field("status", &self.status)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}
fn local(plan: &RoutePlan, p: PivotIssue) -> Box<Error> {
    let (code, stage) = match p.reason {
        PivotFailure::InvalidUtf8 => (Code::InvalidUtf8, Stage::Tokenize),
        PivotFailure::OutputLimit(_) => (Code::OutputLimit, Stage::Decode),
        PivotFailure::ResourceLimit => (Code::ResourceLimit, Stage::Tokenize),
        PivotFailure::EmptyPivot => (Code::EmptyPivot, Stage::Tokenize),
        PivotFailure::IncompletePivot => (Code::IncompletePivot, Stage::Tokenize),
    };
    let mut e = error(code, stage);
    if p.hop > 0 {
        let i = usize::from(p.hop - 1);
        let key = &plan.legs[i].model.key;
        e = e.at(i, &key.direction, Some(key))
    }
    e.input = Some(p.input);
    e.segment = p.segment;
    e.width = p.width;
    if let PivotFailure::OutputLimit(stop) = p.reason {
        e.stop = Some(stop)
    }
    e
}
fn failure(plan: &RoutePlan, problem: PivotError) -> Box<Error> {
    match problem {
        PivotError::Input(p) => local(plan, p),
        PivotError::ModeMismatch => error(Code::InvalidArgument, Stage::Acquire),
        PivotError::Shared(e) => match e {
            translations::Error::Cancelled => error(Code::Cancelled, Stage::Decode),
            translations::Error::ResourceLimit(_) => error(Code::ResourceLimit, Stage::Tokenize),
            translations::Error::Batch { index, source } => {
                let mut e = failure(plan, PivotError::Shared(*source));
                e.input = Some(index);
                e
            }
            _ => error(Code::UnsupportedModel, Stage::Decode),
        },
    }
}
fn identity<T: AsRef<[u8]>>(texts: &[T]) -> Result<Vec<PivotResult>> {
    let mut total = 0;
    let mut rows = Vec::with_capacity(texts.len());
    for (input, t) in texts.iter().enumerate() {
        let bytes = t.as_ref();
        let (text, reason) = if bytes.len() > 1 << 20 {
            (String::new(), Some(PivotFailure::ResourceLimit))
        } else if let Ok(s) = std::str::from_utf8(bytes) {
            total += s.len();
            if total > 1 << 20 {
                return Err(error(Code::ResourceLimit, Stage::Tokenize));
            }
            (s.to_owned(), None)
        } else {
            (String::new(), Some(PivotFailure::InvalidUtf8))
        };
        rows.push(PivotResult {
            text,
            status: if reason.is_some() {
                Status::Failed
            } else {
                Status::Complete
            },
            issue: reason.map(|reason| PivotIssue {
                input,
                hop: 0,
                reason,
                segment: None,
                width: None,
            }),
            first_stops: vec![],
            second_stops: vec![],
            source_ranges: vec![],
            english_ranges: vec![],
            segments: vec![],
            skipped_empty: vec![],
        });
    }
    Ok(rows)
}

#[derive(Default)]
struct Trace {
    #[cfg(feature = "diagnostics")]
    legs: Option<[LegTrace; 2]>,
}
impl TranslationEngine {
    pub fn translate(
        &self,
        p: &RoutePlan,
        text: impl AsRef<[u8]>,
        cancel: &Cancel,
    ) -> Result<TranslationResult> {
        Ok(self.translate_batch(p, &[text], cancel)?.remove(0))
    }
    pub fn translate_detailed(
        &self,
        p: &RoutePlan,
        text: impl AsRef<[u8]>,
        cancel: &Cancel,
    ) -> Result<TranslationResult> {
        Ok(self.translate_batch_detailed(p, &[text], cancel)?.remove(0))
    }
    pub fn translate_batch<T: AsRef<[u8]>>(
        &self,
        p: &RoutePlan,
        texts: &[T],
        cancel: &Cancel,
    ) -> Result<Vec<TranslationResult>> {
        self.run(p, texts, cancel, true, &[], &mut Trace::default())
    }
    pub fn translate_batch_detailed<T: AsRef<[u8]>>(
        &self,
        p: &RoutePlan,
        texts: &[T],
        cancel: &Cancel,
    ) -> Result<Vec<TranslationResult>> {
        self.run(p, texts, cancel, false, &[], &mut Trace::default())
    }
    /// Foreign callers may reject overlong buffers by declared length without
    /// creating a slice. None marks just that original slot as oversized.
    #[doc(hidden)]
    pub fn translate_declared(
        &self,
        plan: &RoutePlan,
        inputs: &[Option<&[u8]>],
        cancel: &Cancel,
        detailed: bool,
    ) -> Result<Vec<TranslationResult>> {
        if inputs.len() > 4096 {
            return Err(error(Code::ResourceLimit, Stage::Tokenize));
        }
        let mut oversized = Vec::new();
        let texts: Vec<_> = inputs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                t.unwrap_or_else(|| {
                    oversized.push(i);
                    &[]
                })
            })
            .collect();
        self.run(
            plan,
            &texts,
            cancel,
            !detailed,
            &oversized,
            &mut Trace::default(),
        )
    }
    /// Development only. Both traces are captured during the same invocation.
    #[cfg(feature = "diagnostics")]
    pub fn translate_observed<T: AsRef<[u8]>>(
        &self,
        p: &RoutePlan,
        texts: &[T],
        cancel: &Cancel,
    ) -> Result<(Vec<TranslationResult>, [LegTrace; 2])> {
        let mut trace = Trace {
            legs: Some(Default::default()),
        };
        let rows = self.run(p, texts, cancel, false, &[], &mut trace)?;
        Ok((rows, trace.legs.unwrap()))
    }
    fn run<T: AsRef<[u8]>>(
        &self,
        p: &RoutePlan,
        texts: &[T],
        cancel: &Cancel,
        strict: bool,
        oversized: &[usize],
        _trace: &mut Trace,
    ) -> Result<Vec<TranslationResult>> {
        if texts.len() > 4096 {
            return Err(error(Code::ResourceLimit, Stage::Tokenize));
        }
        if texts.is_empty() {
            self.check_empty(p, cancel)?;
            return Ok(Vec::new());
        }
        // A rejected request must not pin slots, cancel an unload, increment
        // hits, cold-load models or force an eviction. Check the plan again at commit.
        let mut bytes = 0u64;
        let mut over_idx = 0usize;
        for (input, t) in texts.iter().enumerate() {
            let is_over = oversized.get(over_idx) == Some(&input);
            if is_over {
                over_idx += 1;
            }
            let data = t.as_ref();
            let too_big = is_over || data.len() > 1 << 20;
            let utf8_ok = !too_big && std::str::from_utf8(data).is_ok();
            if strict {
                let reason = if too_big {
                    Some(PivotFailure::ResourceLimit)
                } else if !utf8_ok {
                    Some(PivotFailure::InvalidUtf8)
                } else {
                    None
                };
                if reason.is_some() || bytes + data.len() as u64 > 1 << 20 {
                    self.check_request(p, cancel)?;
                    return Err(match reason {
                        Some(reason) => local(
                            p,
                            PivotIssue {
                                input,
                                hop: u8::from(!p.legs.is_empty()),
                                segment: None,
                                reason,
                                width: None,
                            },
                        ),
                        None => error(Code::ResourceLimit, Stage::Tokenize),
                    });
                }
            }
            if utf8_ok {
                bytes += data.len() as u64;
                if bytes > 1 << 20 {
                    self.check_request(p, cancel)?;
                    return Err(error(Code::ResourceLimit, Stage::Tokenize));
                }
            }
        }
        let (mut job, _) = self.admit(p, cancel, bytes, false)?;
        let opts = PivotOptions {
            format: p.format,
            source: language::spacing(&p.direction.0),
            target: language::spacing(&p.direction.1),
            sentence_nbsp: false,
        };
        job.acquire()?;
        let (sessions, flag) = job.parts();
        let guarded = strict && p.options.mode == GenerationMode::Guarded;
        let out = match sessions {
            [] => Ok(identity(texts)?),
            #[cfg(feature = "diagnostics")]
            [a] if _trace.legs.is_some() => {
                diagnostics::direct(a, texts, opts, flag).map(|(rows, trace)| {
                    _trace.legs.as_mut().unwrap()[0] = trace;
                    rows
                })
            }
            [a] if strict => translations::translate_checked(a, None, texts, opts, flag),
            [a] => translations::direct_detailed(a, texts, opts, flag),
            #[cfg(feature = "diagnostics")]
            [a, b] if _trace.legs.is_some() => {
                diagnostics::pivot(a, b, texts, opts, flag).map(|trace| {
                    _trace.legs = Some([trace.first, trace.second]);
                    trace.results
                })
            }
            [a, b] if strict => translations::translate_checked(a, Some(b), texts, opts, flag),
            [a, b] => translations::pivot_detailed(a, b, texts, opts, flag),
            _ => unreachable!(),
        };
        job.check()?;
        let mut rows = out.map_err(|e| failure(p, e))?;
        for &input in oversized {
            let row = &mut rows[input];
            row.issue = Some(PivotIssue {
                input,
                hop: u8::from(!p.legs.is_empty()),
                segment: None,
                reason: PivotFailure::ResourceLimit,
                width: None,
            });
            row.status = Status::Failed;
        }
        if strict
            && let Some(issue) = rows
                .iter()
                .filter_map(|r| r.issue)
                .find(|i| guarded || !matches!(i.reason, PivotFailure::OutputLimit(_)))
        {
            return Err(local(p, issue));
        }
        let per_row: Vec<u64> = rows
            .iter()
            .map(|row| {
                (row.text.capacity()
                    + (row.source_ranges.capacity() + row.english_ranges.capacity())
                        * size_of::<std::ops::Range<usize>>()
                    + (row.first_stops.capacity() + row.second_stops.capacity())
                        * size_of::<StopReason>()
                    + row.skipped_empty.capacity() * size_of::<usize>()
                    + row.segments.capacity() * size_of::<translations::PivotSegment>()
                    + size_of::<TranslationResult>()) as u64
            })
            .collect();
        let charges = job.account_rows(&per_row)?;
        job.reuse = true;
        Ok(rows
            .into_iter()
            .zip(charges)
            .map(|(detail, charge)| TranslationResult {
                error: detail.issue.map(|i| local(p, i)),
                plan: p.clone(),
                detail,
                _charge: charge,
            })
            .collect())
    }
}
