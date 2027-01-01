mod format;
pub mod pivot;
pub(crate) mod plan;
use crate::{
    Error, Model,
    inference::{Observe, OutputProjection, Search, Workspace},
    tokenizer,
};
use plan::{Candidates, Plan};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// Generation budget per segment, relative to the padded source batch width.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum GenerationMode {
    /// Allow up to 3x the width. Stop repeating tails from the 2x boundary on.
    Guarded,
    /// Match the project's Mozilla reference configuration (2x, no repeat guard).
    Mozilla,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum StopReason {
    Eos,
    LengthLimit,
    /// Generation stopped on a repeating suffix before EOS.
    Repetition,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Translation {
    pub text: String,
    pub stops: Vec<StopReason>,
}
impl Translation {
    pub(crate) fn complete(self) -> Result<String, Error> {
        if self.stops.iter().any(|stop| *stop != StopReason::Eos) {
            Err(Error::OutputLimit)
        } else {
            Ok(self.text)
        }
    }
}

/// A synchronous, single-worker session. Use a separate session per worker.
pub struct Translator {
    model: Model,
    mode: GenerationMode,
    workspace: Workspace,
    candidates: Candidates,
    projection: OutputProjection,
}
pub(crate) struct Decoded {
    pieces: Vec<String>,
    stops: Vec<StopReason>,
    #[cfg(feature = "diagnostics")]
    pub(crate) target: Vec<Vec<u32>>,
}

pub(crate) struct Outcome {
    pub translation: Translation,
    #[cfg(feature = "diagnostics")]
    pub target: Vec<Vec<u32>>,
}
impl Model {
    pub fn translator(&self) -> Result<Translator, Error> {
        self.translator_with_mode(GenerationMode::Guarded)
    }

    pub fn translator_with_mode(&self, mode: GenerationMode) -> Result<Translator, Error> {
        Ok(Translator {
            model: self.clone(),
            mode,
            workspace: Workspace::new(&self.0),
            candidates: Candidates::default(),
            projection: OutputProjection::default(),
        })
    }
}
impl Translator {
    /// Retained heap capacity of this private workspace, excluding shared weights.
    pub fn workspace_bytes(&self) -> usize {
        self.workspace.storage_bytes()
            + self.candidates.storage_bytes()
            + self.projection.storage_bytes()
    }

    pub fn from_dir(path: impl AsRef<Path>) -> Result<Self, Error> {
        Model::from_dir(path)?.translator()
    }
    pub fn translate(&mut self, text: &str) -> Result<String, Error> {
        self.translate_detailed(text)?.complete()
    }
    /// Combine inputs explicitly. Candidates and the generation budget are
    /// shared per logical batch. Returned strings are in the original order.
    pub fn translate_batch(&mut self, texts: &[&str]) -> Result<Vec<String>, Error> {
        self.translate_batch_cancellable(texts, &AtomicBool::new(false))
    }
    pub fn translate_batch_cancellable(
        &mut self,
        texts: &[&str],
        cancelled: &AtomicBool,
    ) -> Result<Vec<String>, Error> {
        self.run(texts, cancelled, &mut ())?
            .into_iter()
            .enumerate()
            .map(|(i, row)| row.translation.complete().map_err(|e| indexed(i, e)))
            .collect()
    }
    pub fn translate_cancellable(
        &mut self,
        text: &str,
        cancelled: &AtomicBool,
    ) -> Result<String, Error> {
        self.run(&[text], cancelled, &mut ())
            .map_err(single)?
            .remove(0)
            .translation
            .complete()
    }
    pub fn translate_detailed(&mut self, text: &str) -> Result<Translation, Error> {
        self.run(&[text], &AtomicBool::new(false), &mut ())
            .map_err(single)
            .map(|mut v| v.remove(0).translation)
    }
    pub(crate) fn run(
        &mut self,
        texts: &[&str],
        cancelled: &AtomicBool,
        trace: &mut impl Observe,
    ) -> Result<Vec<Outcome>, Error> {
        if cancelled.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let plan = Plan::new(&self.model.0, texts, cancelled)?;
        let rows = self.execute(&plan, cancelled, trace)?;
        Ok(rows
            .into_iter()
            .enumerate()
            .map(|(i, row)| Outcome {
                translation: Translation {
                    text: tokenizer::join(texts[i], &plan.inputs[i], &row.pieces),
                    stops: row.stops,
                },
                #[cfg(feature = "diagnostics")]
                target: row.target,
            })
            .collect())
    }

    fn execute(
        &mut self,
        plan: &Plan,
        cancelled: &AtomicBool,
        trace: &mut impl Observe,
    ) -> Result<Vec<Decoded>, Error> {
        let m = &self.model.0;
        let vocab = m.target.as_ref().unwrap_or(&m.source);
        trace.phase("tokenize");
        let mut targets: Vec<_> = plan
            .inputs
            .iter()
            .map(|input| {
                (
                    vec![Vec::new(); input.len()],
                    vec![StopReason::LengthLimit; input.len()],
                )
            })
            .collect();
        for batch in &plan.batches {
            if cancelled.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            self.candidates.fill(m, plan, batch);
            trace.batch(batch, &self.candidates.ids);
            let proj = self.projection.prepare(&m.net, &self.candidates.ids)?;
            let run_result = (|| -> Result<(), Error> {
                let search = Search {
                    model: m,
                    projection: &proj,
                    ids: &self.candidates.ids,
                    width: batch.width,
                    mode: self.mode,
                    cancelled,
                };
                trace.phase("candidates");
                for &(i, j) in &batch.rows {
                    search.check()?;
                    let (ids, stops) = &mut targets[i];
                    (ids[j], stops[j]) = self
                        .workspace
                        .translate(&plan.inputs[i][j].ids, &search, trace)
                        .map_err(|e| indexed(i, e))?;
                }
                Ok(())
            })();
            self.projection.reclaim(proj);
            run_result?;
        }
        let mut results = Vec::with_capacity(plan.inputs.len());
        for (i, (target, stops)) in targets.into_iter().enumerate() {
            if cancelled.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let mut decoded = Vec::new();
            for ids in &target {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(Error::Cancelled);
                }
                decoded.push(vocab.decode(ids).map_err(|e| indexed(i, e))?);
            }
            results.push(Decoded {
                pieces: decoded,
                stops,
                #[cfg(feature = "diagnostics")]
                target,
            });
        }
        trace.decoded(plan, &results);
        trace.phase("detokenize");
        Ok(results)
    }
}
fn indexed(index: usize, e: Error) -> Error {
    if matches!(e, Error::Cancelled) {
        e
    } else {
        Error::Batch {
            index,
            source: Box::new(e),
        }
    }
}
fn single(e: Error) -> Error {
    if let Error::Batch { source, .. } = e {
        *source
    } else {
        e
    }
}
