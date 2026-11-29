//! The kinds Braintrust contributes to the language.
use bts_lang::{FieldType as T, KindDef, Value, VertexKind, ext, kinds, traits};
use std::sync::LazyLock;

/// The role assigned to an ordinary span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanKind {
    /// A task span.
    Task,
    /// A language model call.
    Llm,
    /// A tool call.
    Tool,
    /// A function span.
    Function,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Output {
    Span(SpanKind),
    Score,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Resource {
    Agent,
    Dataset,
    Case,
    Experiment,
    Scorer,
    Facet,
    Automation,
}

impl Resource {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Dataset => "dataset",
            Self::Case => "case",
            Self::Experiment => "experiment",
            Self::Scorer => "scorer",
            Self::Facet => "facet",
            Self::Automation => "automation",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Entry {
    Declared,
    Inherited,
}

impl Entry {
    pub(crate) fn accepts(self, kind: &KindDef) -> bool {
        match self {
            Self::Declared => *kind == KindDef::from(SPAN.clone()),
            Self::Inherited => true,
        }
    }
}

fn named(name: &str) -> ext::VertexBuilder {
    ext::vertex(name).extends(kinds::Node).closed().property("name", T::String)
}

static AGENT: LazyLock<VertexKind> = LazyLock::new(|| {
    named("agent")
        .describes(Resource::Agent)
        .property("description", T::String)
        .field("input", T::Any)
        .role("input")
        .field("output", T::Any)
        .role("output")
        .field("expected", T::Any)
        .role("input")
        .field("metadata", T::Object)
        .role("input")
        .requires("trace_index", T::Number)
        .build()
});

static SPAN: LazyLock<VertexKind> = LazyLock::new(|| {
    named("span")
        .describes(Entry::Declared)
        .describes(Output::Span(SpanKind::Task))
        .field("input", T::Any)
        .role("input")
        .field("output", T::Any)
        .role("output")
        .field("expected", T::Any)
        .role("input")
        .field("error", T::Any)
        .field("metadata", T::Object)
        .role("input")
        .field("metrics", T::Object)
        .field("scores", T::Object)
        .field("tags", T::Array)
        .field("duration", T::Number)
        .field("wait", T::Number)
        .field("local", T::Object)
        .requires("trace_index", T::Number)
        .build()
});

fn span(name: &str) -> ext::VertexBuilder {
    ext::vertex(name).extends(SPAN.clone())
}

static TOOL: LazyLock<VertexKind> = LazyLock::new(|| span("tool").describes(Output::Span(SpanKind::Tool)).build());
static TASK: LazyLock<VertexKind> = LazyLock::new(|| {
    span("task")
        .describes(Entry::Inherited)
        .describes(Output::Span(SpanKind::Task))
        .build()
});
static FUNCTION: LazyLock<VertexKind> = LazyLock::new(|| span("function").describes(Output::Span(SpanKind::Function)).build());

static LLM: LazyLock<VertexKind> = LazyLock::new(|| {
    span("llm")
        .describes(Output::Span(SpanKind::Llm))
        .field("input", T::Any)
        .role("input")
        .default(Value::Null)
        .field("output", T::Any)
        .role("output")
        .default(Value::Null)
        .field("metrics", T::Object)
        .value(
            "{
            prompt_tokens: tokens(self.input),
            completion_tokens: tokens(self.output),
            tokens: self.metrics.prompt_tokens + self.metrics.completion_tokens,
        }",
        )
        .build()
});

#[derive(Debug)]
struct Calls;
impl traits::Element for Calls {}
impl traits::Connector for Calls {}
impl traits::Call for Calls {}

/// The target of a calls edge runs inside its source.
pub fn calls() -> KindDef {
    static CALLS: LazyLock<KindDef> = LazyLock::new(|| {
        ext::edge("calls")
            .extends(kinds::Control)
            .directed()
            .provides("parent", T::Object)
            .call(Calls)
            .build()
            .into()
    });
    CALLS.clone()
}

static SCORER: LazyLock<VertexKind> = LazyLock::new(|| {
    span("scorer")
        .describes(Output::Score)
        .describes(Resource::Scorer)
        .summary("A scorer evaluates its steps in order. A step with when may supply a score or nested steps. A group written as {instances: n, steps: [...]} evaluates its steps n times with context.index and context.count.")
        .property("lang", T::String)
        .property("file", T::String)
        .field("score", T::Number)
        .field("steps", T::Array)
        .field("judge", T::Object)
        .field("reason", T::String)
        .requires("input", T::Any)
        .requires("output", T::Any)
        .requires("expected", T::Any)
        .requires("metadata", T::Object)
        .requires("index", T::Number)
        .requires("count", T::Number)
        .build()
});

static DATASET: LazyLock<VertexKind> = LazyLock::new(|| {
    named("dataset")
        .describes(Resource::Dataset)
        .field("description", T::String)
        .field("cases", T::Array)
        .required()
        .build()
});
static CASE: LazyLock<VertexKind> = LazyLock::new(|| {
    named("case")
        .describes(Resource::Case)
        .field("input", T::Any)
        .field("source", T::Any)
        .field("traces", T::Array)
        .field("expected", T::Any)
        .field("metadata", T::Object)
        .field("tags", T::Array)
        .build()
});
static EXPERIMENT: LazyLock<VertexKind> = LazyLock::new(|| {
    named("experiment")
        .describes(Resource::Experiment)
        .field("description", T::String)
        .field("dataset", T::Any)
        .required()
        .field("task", T::Any)
        .required()
        .field("scorers", T::Array)
        .required()
        .field("baseline", T::Any)
        .build()
});
static FACET: LazyLock<VertexKind> = LazyLock::new(|| {
    named("facet")
        .describes(Resource::Facet)
        .field("prompt", T::String)
        .required()
        .field("description", T::String)
        .field("no_match_pattern", T::String)
        .build()
});
static AUTOMATION: LazyLock<VertexKind> = LazyLock::new(|| {
    named("automation")
        .describes(Resource::Automation)
        .field("type", T::String)
        .required()
        .field("scorers", T::Array)
        .field("facets", T::Array)
        .field("scope", T::String)
        .field("root", T::Boolean)
        .field("span_names", T::Array)
        .field("sampling_rate", T::Number)
        .field("enabled", T::Boolean)
        .build()
});

pub(crate) const KINDS: &[fn() -> KindDef] = &[
    || AGENT.clone().into(),
    || SPAN.clone().into(),
    || TOOL.clone().into(),
    || TASK.clone().into(),
    || LLM.clone().into(),
    || FUNCTION.clone().into(),
    calls,
    || SCORER.clone().into(),
    || DATASET.clone().into(),
    || CASE.clone().into(),
    || EXPERIMENT.clone().into(),
    || FACET.clone().into(),
    || AUTOMATION.clone().into(),
];
