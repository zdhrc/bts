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
}

impl Named for Resource {
    fn name(&self) -> &'static str {
        match self {
            Self::Dataset => "dataset",
            Self::Case => "case",
            Self::Eval => "eval",
            Self::Experiment => "experiment",
            Self::Facet => "facet",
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
        .field("key", T::String)
        .field("input", T::Any)
        .field("source", T::Any)
        .field("traces", T::Array)
        .field("expected", T::Any)
        .field("metadata", T::Object)
        .field("tags", T::Array)
        .build()
});
static EVAL: LazyLock<VertexKind> = LazyLock::new(|| {
    named("eval")
        .describes(Resource::Eval)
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

pub(crate) const KINDS: &[fn() -> KindDef] = &[
    || DATASET.clone().into(),
    || CASE.clone().into(),
    || EVAL.clone().into(),
    || EXPERIMENT.clone().into(),
    || FACET.clone().into(),
    || AUTOMATION.clone().into(),
];
