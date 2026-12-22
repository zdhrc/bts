//! Braintrust project definitions, evaluation resources and review actions.
use crate::providers::agent::lowering::Named;
use bts_lang::{FieldType as T, KindDef, VertexKind, ext, kinds};
use std::sync::LazyLock;

/// What a Braintrust kind is as a resource of a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Resource {
    Dataset,
    Case,
    Eval,
    Experiment,
    Facet,
    Automation,
    Prompt,
    CustomView,
    View,
    Review,
    Feedback,
    Configuration,
    Discovery,
    Monitor,
    RemoteSource,
    Playground,
}

impl Named for Resource {
    fn name(&self) -> &'static str {
        match self {
            Self::Dataset => "dataset",
            Self::Case => "case",
            Self::Eval => "eval",
            Self::Experiment => "experiment",
            Self::Facet => "facet",
            Self::Configuration => "configuration",
            Self::Discovery => "discovery",
            Self::Monitor => "monitor",
            Self::RemoteSource => "remote_source",
            Self::Playground => "playground",
            Self::Feedback => "feedback",
            Self::Review => "review",
            Self::View => "view",
            Self::CustomView => "custom_view",
            Self::Prompt => "prompt",
            Self::Automation => "automation",
        }
    }
}

fn named(name: &str) -> ext::VertexBuilder {
    ext::vertex(name).extends(kinds::Vertex).closed().property("name", T::String)
}

static DATASET: LazyLock<VertexKind> = LazyLock::new(|| {
    named("dataset")
        .describes(Resource::Dataset)
        .field("approval", T::Any)
        .field("external_id", T::String)
        .field("version", T::String)
        .field("description", T::String)
        .field("cases", T::Array)
        .field("flows", T::Array)
        .build()
});
static CASE: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("case")
        .extends(kinds::Vars)
        .closed()
        .property("name", T::String)
        .describes(Resource::Case)
        .property("capture", T::Any)
        .field("key", T::String)
        .field("origin", T::String)
        .field("input", T::Any)
        .field("source", T::Any)
        .field("traces", T::Array)
        .field("expected", T::Any)
        .field("metadata", T::Object)
        .field("tags", T::Array)
        .build()
});
static CONFIGURATION: LazyLock<VertexKind> = LazyLock::new(|| {
    named("configuration")
        .describes(Resource::Configuration)
        .field("parameters", T::Object)
        .required()
        .build()
});
static SOURCE: LazyLock<VertexKind> = LazyLock::new(|| {
    named("remote_source")
        .describes(Resource::RemoteSource)
        .field("url", T::String)
        .required()
        .field("description", T::String)
        .build()
});
static PLAYGROUND: LazyLock<VertexKind> = LazyLock::new(|| {
    named("playground")
        .describes(Resource::Playground)
        .field("source", T::Any)
        .required()
        .field("eval", T::Any)
        .required()
        .field("configurations", T::Array)
        .required()
        .field("session_id", T::String)
        .field("eval_name", T::String)
        .build()
});

static EVAL: LazyLock<VertexKind> = LazyLock::new(|| {
    named("eval")
        .describes(Resource::Eval)
        .field("parameters", T::Object)
        .field("description", T::String)
        .field("dataset", T::Any)
        .required()
        .field("task", T::Any)
        .required()
        .field("scorers", T::Array)
        .required()
        .build()
});
static EXPERIMENT: LazyLock<VertexKind> = LazyLock::new(|| {
    named("experiment")
        .describes(Resource::Experiment)
        .field("configurations", T::Array)
        .field("datasets", T::Array)
        .field("parameters", T::Object)
        .field("description", T::String)
        .field("eval", T::Any)
        .field("dataset", T::Any)
        .field("task", T::Any)
        .field("scorers", T::Array)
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

static FEEDBACK: LazyLock<VertexKind> = LazyLock::new(|| {
    named("feedback")
        .describes(Resource::Feedback)
        .property("flow", T::Any)
        .field("row", T::String)
        .field("rows", T::Array)
        .field("dataset", T::Any)
        .field("review", T::Any)
        .required()
        .field("category", T::String)
        .field("score", T::Number)
        .field("expected", T::Any)
        .field("comment", T::String)
        .build()
});

static REVIEW_QUEUE: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("review_queue")
        .extends(kinds::Vars)
        .closed()
        .field("enabled", T::Boolean)
        .value("true")
        .field("assignees", T::Array)
        .value("[]")
        .field("metadata", T::Object)
        .value(r#"{"~__bt_review_lists": self.enabled ? {"__bt_default_review_list": {status: "PENDING"}} : {}, "~__bt_assignments": self.enabled ? self.assignees : []}"#)
        .build()
});

static REVIEW: LazyLock<VertexKind> = LazyLock::new(|| {
    named("review")
        .describes(Resource::Review)
        .field("type", T::String)
        .required()
        .field("categories", T::Object)
        .field("destination", T::String)
        .field("description", T::String)
        .build()
});

static VIEW: LazyLock<VertexKind> = LazyLock::new(|| {
    named("view")
        .describes(Resource::View)
        .field("type", T::String)
        .required()
        .field("filter", T::String)
        .field("tags", T::Array)
        .field("sort", T::String)
        .field("match", T::String)
        .build()
});

static CUSTOM_VIEW: LazyLock<VertexKind> = LazyLock::new(|| {
    named("custom_view")
        .describes(Resource::CustomView)
        .field("slug", T::String)
        .field("code", T::String)
        .required()
        .build()
});

static PROMPT: LazyLock<VertexKind> = LazyLock::new(|| {
    named("prompt")
        .describes(Resource::Prompt)
        .field("slug", T::String)
        .field("model", T::String)
        .required()
        .field("system", T::String)
        .field("user", T::String)
        .required()
        .build()
});

pub(crate) const KINDS: &[fn() -> KindDef] = &[
    || DATASET.clone().into(),
    || CASE.clone().into(),
    || EVAL.clone().into(),
    || CONFIGURATION.clone().into(),
    || DISCOVERY.clone().into(),
    || MONITOR.clone().into(),
    || SOURCE.clone().into(),
    || PLAYGROUND.clone().into(),
    || EXPERIMENT.clone().into(),
    || FACET.clone().into(),
    || AUTOMATION.clone().into(),
    || PROMPT.clone().into(),
    || CUSTOM_VIEW.clone().into(),
    || VIEW.clone().into(),
    || FEEDBACK.clone().into(),
    || REVIEW_QUEUE.clone().into(),
    || REVIEW.clone().into(),
];

static MONITOR: LazyLock<VertexKind> = LazyLock::new(|| {
    named("monitor")
        .describes(Resource::Monitor)
        .field("window_seconds", T::Number)
        .required()
        .field("span", T::String)
        .required()
        .field("score", T::Any)
        .field("quality_min", T::Number)
        .field("latency_max", T::Number)
        .field("cost_max", T::Number)
        .field("review", T::Any)
        .build()
});

static DISCOVERY: LazyLock<VertexKind> = LazyLock::new(|| {
    named("discovery")
        .describes(Resource::Discovery)
        .field("monitor", T::Any)
        .required()
        .field("instructions", T::String)
        .required()
        .field("interval_seconds", T::Number)
        .required()
        .field("enabled", T::Boolean)
        .build()
});
