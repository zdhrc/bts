use super::{Attachment, EventBatch};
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

pub use crate::providers::braintrust::kinds::SpanKind;

/// A named callable agent and its entry vertex.
#[derive(Debug, Clone)]
pub struct Agent {
    /// The name written in source.
    pub name: String,
    /// The language vertex the agent enters.
    pub entry: bts_lang::VertexId,
}
