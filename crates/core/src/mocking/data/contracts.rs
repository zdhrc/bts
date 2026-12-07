use super::{Attachment, EventBatch, EventKind};
use serde_json::Value as JsonValue;
use std::error::Error;

/// Supplies the attachment representation used by value operations.
pub trait AttachmentFormat {
    /// Projects attachment metadata without reading files or making requests.
    /// Any JSON value can be projected for serialization and token counting.
    /// Where source permits runtime selection, objects support string keys and
    /// arrays support integer indexes and slices. Incompatible selections return
    /// an evaluation error. Scalar projections cannot be indexed, sliced, or spread.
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

use crate::mocking::{Automation, Dataset, Experiment, Facet, Scorer};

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
