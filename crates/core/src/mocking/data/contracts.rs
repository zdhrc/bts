//! What data generation reads and what delivery asks: the lowered model, a format and a sink.
use super::{Attachment, EventBatch, EventKind};
use serde_json::Value as JsonValue;
use std::error::Error;

/// Supplies the representation a format writes for an attachment.
///
/// Generation does not read it. An expression that looks inside an attachment
/// sees [`Attachment::view`], whichever format the events are written in.
pub trait AttachmentFormat {
    /// Projects attachment metadata without reading files or making requests.
    /// Returns `None` when this format does not support attachments.
    fn attachment(&self, _attachment: &Attachment) -> Option<JsonValue> {
        None
    }
}

impl AttachmentFormat for () {}

impl<T: AttachmentFormat + ?Sized> AttachmentFormat for &T {
    fn attachment(&self, attachment: &Attachment) -> Option<JsonValue> {
        (**self).attachment(attachment)
    }
}

/// Converts generated events into a destination's representation without sending them.
pub trait Format: AttachmentFormat {
    type Output;
    type Error: Error + 'static;

    fn encode(&self, events: &EventBatch) -> Result<Self::Output, Self::Error>;
}

/// Delivers an encoded batch and reports the acknowledged result.
pub trait Sink {
    type Input;
    type Receipt;
    type Error: Error + 'static;

    fn send(&self, input: &Self::Input) -> Result<Self::Receipt, Self::Error>;
}

use crate::mocking::Scorer;

/// The compiled language model, its agent plans and the resources selected for generation.
#[derive(Debug, Clone, Default)]
pub struct Model {
    /// Whether consumers must preserve the lowered progression order.
    pub ordered: bool,
    /// Selected agents and the vertices they enter.
    pub agents: Vec<Agent>,
    /// Reusable scorer definitions in declaration order.
    pub scorers: Vec<Scorer>,
    /// Automation definitions in declaration order.
    pub automations: Vec<Automation>,
    /// Facet definitions in declaration order.
    pub facets: Vec<Facet>,
    /// Dataset definitions in declaration order.
    pub datasets: Vec<Dataset>,
    /// Experiment definitions in declaration order.
    pub experiments: Vec<Experiment>,
    /// The functions the provider supplies, which calls in the model refer to.
    pub functions: &'static [crate::mocking::Function],
    /// The language's own model with the plan of each agent, which data generation runs.
    pub walked: std::sync::Arc<Walked>,
}

/// The model as the language compiled it, and what a walk of it needs.
#[derive(Debug, Clone, Default)]
pub struct Walked {
    /// The compiled model.
    pub graph: bts_lang::Model,
    /// What contributors built beside the agents, and the context values they supply.
    pub supplied: crate::providers::Supplied,
    /// The agents, in declaration order.
    pub agents: Vec<WalkedAgent>,
}

/// One agent, laid out as a plan.
#[derive(Debug, Clone)]
pub struct WalkedAgent {
    /// The agent vertex, the root of the plan.
    pub vertex: bts_lang::VertexId,
    /// The name the agent is called by.
    pub name: String,
    /// The step the agent enters, whose span is the root of each trace.
    pub entry: bts_lang::VertexId,
    /// The agent unfolded from its vertex.
    pub plan: bts_lang::walking::Plan,
}

/// What a step is to a trace, which every consumer reads here.
///
/// A provider states it on a kind with `describes`, giving the [`EventKind`] of
/// what a step of that kind emits: a span of one of four roles, or a score on the
/// span of the step it runs inside. A kind that states none holds values and
/// emits nothing.
pub fn emits(graph: &bts_lang::Model, vertex: bts_lang::VertexId) -> Option<EventKind> {
    graph.vertices[vertex.0].def.detail::<EventKind>().copied()
}

/// The kind of span a step emits, when it emits one of its own.
pub fn span_kind(graph: &bts_lang::Model, vertex: bts_lang::VertexId) -> Option<EventKind> {
    emits(graph, vertex).filter(|kind| *kind != EventKind::Scorer)
}

/// The name a step's span is written under.
///
/// It is the step's `name` property, or the name the step is declared by, or one
/// made from its kind. A name that is not a constant string is no name, and where
/// it is written is given back.
pub fn span_name(graph: &bts_lang::Model, vertex: bts_lang::VertexId) -> Result<String, bts_lang::SrcRange> {
    let declared = &graph.vertices[vertex.0];
    for id in &declared.props {
        let binding = &graph.bindings[id.0];
        if binding.path == ["name"] {
            return match &binding.value {
                bts_lang::Value::Str(name) => Ok(name.clone()),
                _ => Err(binding.range),
            };
        }
    }
    Ok(declared
        .name
        .clone()
        .unwrap_or_else(|| format!("{}_{}", declared.kind, vertex.0)))
}

/// A named callable agent and its entry vertex.
#[derive(Debug, Clone)]
pub struct Agent {
    /// The name written in source.
    pub name: String,
    /// The language vertex the agent enters.
    pub entry: bts_lang::VertexId,
}

/// A named topic extraction definition.
#[derive(Debug, Clone)]
pub struct Facet {
    /// The name written in source.
    pub name: String,
    /// The instructions used by the model-based operation.
    pub prompt: String,
    /// Optional descriptive text supplied in source.
    pub description: Option<String>,
    /// An optional pattern identifying responses that contain no matching topic.
    pub no_match_pattern: Option<String>,
}

/// A named rule describing when a scorer or topic extraction should run.
#[derive(Debug, Clone)]
pub struct Automation {
    /// The name written in source.
    pub name: String,
    /// The kind of operation represented by this definition.
    pub kind: AutomationKind,
    /// The fraction of eligible events selected for the automation.
    pub sampling_rate: f64,
    /// Whether the automation is enabled.
    pub enabled: bool,
}

/// The operation requested by an automation definition.
#[derive(Debug, Clone)]
pub enum AutomationKind {
    /// A scorer definition or authored score.
    Scorer {
        /// Names of the scorers bound to this automation.
        scorers: Vec<String>,
        /// Whether the rule targets root spans.
        root: bool,
        /// Names of spans targeted by the rule.
        span_names: Vec<String>,
    },
    /// Topic extraction using named facets.
    Topics {
        /// Names of the facets used by this automation.
        facets: Vec<String>,
    },
}

/// A named collection of cases and their source definitions.
#[derive(Debug, Clone)]
pub struct Dataset {
    /// The name written in source.
    pub name: String,
    /// Optional descriptive text supplied in source.
    pub description: Option<String>,
    /// Dataset cases in declaration order.
    pub cases: Vec<DatasetCase>,
}

/// A dataset evaluation definition linking a task, scorers, and optional baseline.
#[derive(Debug, Clone)]
pub struct Experiment {
    /// The name written in source.
    pub name: String,
    /// Optional descriptive text supplied in source.
    pub description: Option<String>,
    /// The name of the referenced dataset.
    pub dataset: String,
    /// The step that is the experiment's task: an agent's entry, or a span the agent always arrives at.
    pub task: bts_lang::VertexId,
    /// Names of the scorers to invoke for each result.
    pub scorers: Vec<String>,
    /// The name of a baseline experiment, if provided.
    pub baseline: Option<String>,
}

/// One named input case, optionally derived from modeled traces or spans.
///
/// Its input, and what is expected, its metadata and its tags, are the fields of its vertex.
#[derive(Debug, Clone)]
pub struct DatasetCase {
    /// The case vertex in the compiled model.
    pub vertex: bts_lang::VertexId,
    /// The name written in source.
    pub name: String,
    /// The source used to create the case.
    pub source: DatasetSource,
}

/// The authored source from which a consumer creates a dataset case.
#[derive(Debug, Clone)]
pub enum DatasetSource {
    /// Input supplied directly by the case, in the `input` field of its vertex.
    Inline,
    /// An entire trace, named by the step its agent enters.
    Trace(bts_lang::VertexId),
    /// One span an agent always arrives at, with what it holds.
    Span(bts_lang::VertexId),
    /// An ordered group of traces and spans, each named by its step.
    Group(Vec<bts_lang::VertexId>),
}
