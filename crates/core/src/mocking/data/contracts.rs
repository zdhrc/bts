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

/// The compiled language model, its agent plans and scorers, and what providers added.
#[derive(Debug, Clone, Default)]
pub struct Model {
    /// Whether consumers must preserve the lowered progression order.
    pub ordered: bool,
    /// Selected agents and the vertices they enter.
    pub agents: Vec<Agent>,
    /// Reusable scorer definitions in declaration order.
    pub scorers: Vec<Scorer>,
    /// What a provider standing on the one that lowered the model added to it.
    pub added: Added,
    /// The functions the provider supplies, which calls in the model refer to.
    pub functions: &'static [crate::mocking::Function],
    /// The language's own model with the plan of each agent, which data generation runs.
    pub walked: std::sync::Arc<Walked>,
}

/// What providers add to a lowered model, one value of each type.
///
/// The provider that lowers a model knows its agents and scorers. A provider standing
/// on it keeps what is its own here, under a type only it names.
#[derive(Clone, Default)]
pub struct Added(Vec<std::sync::Arc<dyn std::any::Any + Send + Sync>>);

impl std::fmt::Debug for Added {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Added({})", self.0.len())
    }
}

impl Model {
    /// What a provider added under a type of its own.
    pub fn added<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.added.0.iter().find_map(|value| value.downcast_ref())
    }

    /// Keeps a value a provider adds, in place of any of the same type.
    pub fn add<T: Send + Sync + 'static>(&mut self, value: T) {
        self.added.0.retain(|known| !known.is::<T>());
        self.added.0.push(std::sync::Arc::new(value));
    }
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

/// How many of the instances a split starts run at once.
///
/// They take turns unless the split says otherwise: `concurrency` gives how many
/// run at a time, and `"all"` runs them all at once.
pub fn at_once(graph: &bts_lang::Model, split: bts_lang::SplitId) -> usize {
    let stated = (graph.splits[split.0].props.iter())
        .map(|id| &graph.bindings[id.0])
        .find(|binding| binding.path == ["concurrency"])
        .map(|binding| &binding.value);
    match stated {
        Some(bts_lang::Value::Num(bts_lang::Number::Int(count))) if *count > 0 => *count as usize,
        Some(bts_lang::Value::Str(all)) if all == "all" => usize::MAX,
        _ => 1,
    }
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

/// The systems outside the agents that tools answer for, which a provider adds to the model it lowers.
#[derive(Debug, Clone, Default)]
pub struct Systems(pub Vec<System>);

/// One system outside an agent. A generated agent reaches it through a module of its own.
#[derive(Debug, Clone)]
pub struct System {
    /// The name the system goes by, which names its module.
    pub name: String,
    /// The span names of the tools that answer for it.
    pub tools: Vec<String>,
    /// What each tool is for, in its own words, by span name.
    pub described: Vec<(String, String)>,
    /// What the system holds that is written out in full, by field name.
    pub held: Vec<(String, serde_json::Value)>,
}

/// A named callable agent and its entry vertex.
#[derive(Debug, Clone)]
pub struct Agent {
    /// The name written in source.
    pub name: String,
    /// The language vertex the agent enters.
    pub entry: bts_lang::VertexId,
}

/// One named input case, optionally derived from modeled traces or spans.
///
/// Its input, and what is expected, its metadata and its tags, are the fields of its vertex.
#[derive(Debug, Clone)]
pub struct Case {
    /// The case vertex in the compiled model.
    pub vertex: bts_lang::VertexId,
    /// The name written in source.
    pub name: String,
    /// The source used to create the case.
    pub source: CaseSource,
}

/// The authored source from which a consumer creates a case.
#[derive(Debug, Clone)]
pub enum CaseSource {
    /// Values captured together at one step of a graph walk.
    Captured(std::collections::BTreeMap<String, super::Value>, Vec<Attachment>),
    /// Input supplied directly by the case, in the `input` field of its vertex.
    Inline,
    /// An entire trace, named by the step its agent enters.
    Trace(bts_lang::VertexId),
    /// One span an agent always arrives at, with what it holds.
    Span(bts_lang::VertexId),
    /// An ordered group of traces and spans, each named by its step.
    Group(Vec<bts_lang::VertexId>),
}
