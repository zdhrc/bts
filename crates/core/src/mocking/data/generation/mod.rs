//! Generates events from a model: traces over a window, the rows of a dataset and the results of an experiment.
mod materialization;
mod output;
pub(crate) use output::{Capture, capture_steps};
pub mod walk;

pub use materialization::{
    Distribution, Error as MaterializationError, ErrorKind as MaterializationErrorKind, RATE_PRESETS, Rate, RateError,
};
pub use output::{Error as EvaluationError, ErrorKind as EvaluationErrorKind};

use super::{EventBatch, Request, Stream};
use crate::mocking::Model;
use crate::selection::filter::WriteFilter;
use std::fmt;
use std::time::{Duration, SystemTime};

/// Generates a batch ready for preview or writing, without making network requests.
///
/// Resolves attachment paths relative to `request.source` without reading their
/// contents. Generation and path-resolution errors retain their concrete causes.
pub fn prepare(request: Request<'_>) -> Result<EventBatch, PrepareError> {
    let mut events = tracing::info_span!("generate")
        .in_scope(|| {
            if !request.streams.is_empty() {
                return generate_streams(
                    request.model,
                    &request.streams,
                    request.over,
                    request.until,
                    request.seed,
                    request.filter,
                );
            }
            generate_filtered(
                request.model,
                request.count,
                request.over,
                request.distribution,
                request.until,
                request.seed,
                request.filter,
            )
        })
        .map_err(PrepareError::Generate)?;
    events
        .resolve_attachment_paths(request.source)
        .map_err(PrepareError::Attachments)?;
    Ok(events)
}

#[derive(Debug)]
pub enum PrepareError {
    Generate(Error),
    Attachments(std::io::Error),
}
impl fmt::Display for PrepareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Generate(e) => e.fmt(f),
            Self::Attachments(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for PrepareError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Generate(source) => Some(source),
            Self::Attachments(source) => Some(source),
        }
    }
}

/// Evaluates a compiled model over the window ending at `now`.
///
/// With a system the window bounds trace starts. Overlapping traces share records
/// and clocks in order of call start time. A tool sees the
/// system state at the start of its span, which can fall after `now`.
///
/// The model must preserve compiler-established references, types, and scopes.
/// This does not resolve attachment paths, read files, or deliver events. Use
/// [`prepare`] when attachments need to be resolved relative to a source file.
pub fn generate(
    model: Model,
    count: usize,
    over: Duration,
    distribution: Distribution,
    now: SystemTime,
    seed: u64,
) -> Result<EventBatch, Error> {
    generate_filtered(model, count, over, distribution, now, seed, &WriteFilter::default())
}

/// Generates events from the selected agents and spans while preserving their reference scopes.
///
/// Native and WebAssembly builds use the same seeded random generator. Floating-point
/// calculations can still differ slightly between platforms. Row and span IDs follow
/// from the seed, the name of each trace's root span and the trace's place in the run,
/// so the same run writes the same rows again.
///
/// Excluding a block also excludes its descendants. Returns an error when the
/// model has no traces, the filter excludes every trace, evaluation fails, or
/// the generated events cannot fit the requested window. The same model
/// invariants and attachment-path behavior as [`generate`] apply.
#[allow(clippy::too_many_arguments)]
pub fn generate_filtered(
    model: Model,
    count: usize,
    over: Duration,
    distribution: Distribution,
    now: SystemTime,
    seed: u64,
    filter: &WriteFilter,
) -> Result<EventBatch, Error> {
    if model.walked.agents.is_empty() {
        return Err(Error::EmptyShape);
    }
    // a trace is known by the name of the span its agent enters
    if !model.walked.agents.iter().any(|agent| {
        let name = crate::mocking::data::span_name(&model.walked.graph, agent.entry).ok();
        filter.matches("entry", name.as_deref())
    }) {
        return Err(Error::NoMatchingTraces);
    }

    let plan = tracing::info_span!("plan")
        .in_scope(|| {
            let when = materialization::When {
                over,
                now,
                distributions: vec![&distribution],
                seed,
            };
            output::plan_with_filter(&model, count, seed, filter, Some(&when))
        })
        .map_err(Error::Plan)?;
    tracing::info_span!("materialize")
        .in_scope(|| materialization::materialize(plan, over, &distribution, now, Some(seed)))
        .map_err(Error::Materialize)
}

/// Generates the traces of several agents, each as many as its stream says and placed by its own distribution.
///
/// A stream whose agent the filter excludes has no traces. Returns the errors of
/// [`generate_filtered`], with no matching traces when every stream is empty.
pub fn generate_streams(
    model: Model,
    streams: &[Stream],
    over: Duration,
    now: SystemTime,
    seed: u64,
    filter: &WriteFilter,
) -> Result<EventBatch, Error> {
    if model.walked.agents.is_empty() {
        return Err(Error::EmptyShape);
    }
    let counts: Vec<_> = streams.iter().map(|stream| (stream.agent, stream.count)).collect();
    let plan = tracing::info_span!("plan")
        .in_scope(|| {
            let when = materialization::When {
                over,
                now,
                distributions: streams.iter().map(|stream| &stream.distribution).collect(),
                seed,
            };
            output::plan_streams(&model, &counts, seed, filter, Some(&when))
        })
        .map_err(Error::Plan)?;
    if plan.traces.is_empty() {
        return Err(Error::NoMatchingTraces);
    }
    let distributions: Vec<_> = streams.iter().map(|stream| &stream.distribution).collect();
    tracing::info_span!("materialize")
        .in_scope(|| materialization::materialize_streams(plan, over, &distributions, now, Some(seed)))
        .map_err(Error::Materialize)
}

/// Generates a validated experiment task using a dataset row as its root inputs.
///
/// `task` must be the task of an experiment in this same compiled model: the step
/// an agent enters, or a span it always arrives at. The row supplies input, expected, metadata, and tags. Authored scorer
/// spans are excluded. This evaluates the task locally without invoking scorers
/// or resolving attachment paths.
pub fn experiment_result(
    model: &Model,
    task: bts_lang::VertexId,
    row: &serde_json::Value,
    index: usize,
    seed: u64,
    now: SystemTime,
) -> Result<EventBatch, Error> {
    configured_result(model, task, row, index, seed, now, &serde_json::Value::Null)
}

pub(crate) fn configured_result(
    model: &Model,
    task: bts_lang::VertexId,
    row: &serde_json::Value,
    index: usize,
    seed: u64,
    now: SystemTime,
    parameters: &serde_json::Value,
) -> Result<EventBatch, Error> {
    let plan = output::plan_experiment(model, task, row, index, seed, parameters).map_err(Error::Plan)?;
    // one trace is placed so that it ends now, whatever the window, and the window only has to hold it
    materialization::materialize(plan, Duration::from_secs(86_400), &Distribution::Even, now, None).map_err(Error::Materialize)
}

#[derive(Debug)]
pub enum Error {
    EmptyShape,
    NoMatchingTraces,
    Plan(EvaluationError),
    Materialize(MaterializationError),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyShape => formatter.write_str("shape must contain at least one trace"),
            Self::NoMatchingTraces => formatter.write_str("the write filter excludes every trace"),
            Self::Plan(source) => write!(formatter, "failed to evaluate an expression: {source}"),
            Self::Materialize(source) => write!(formatter, "failed to materialize traces: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Plan(source) => Some(source),
            Self::Materialize(source) => Some(source),
            _ => None,
        }
    }
}

/// Evaluates a compiled dataset case's authored fields without delivery.
///
/// The case must belong to `model`, with its resolved references intact. The
/// returned batch stores the case fields in its root input. Its timestamps use
/// the current clock, and its attachment paths have not been resolved.
pub fn case_data(model: &Model, case: &crate::mocking::Case, seed: u64) -> Result<EventBatch, Error> {
    let plan = output::plan_case_data(model, case, seed).map_err(Error::Plan)?;
    materialization::materialize(plan, Duration::from_secs(3600), &Distribution::Even, SystemTime::now(), None)
        .map_err(Error::Materialize)
}

/// Snapshots an eval case without reading the clock or accessing external services.
///
/// Trace and span sources supply their input and, unless overridden, output as
/// expected. Groups preserve source order as arrays. References within one case
/// share one reading, so sampled inputs and expected values stay consistent.
pub fn case_snapshot(model: &Model, case: &crate::mocking::Case, seed: u64) -> Result<super::Value, Error> {
    let (fields, _) = output::case_fields(model, case, true, seed).map_err(Error::Plan)?;
    Ok(super::Value::Object(fields))
}
