//! The kinds Braintrust contributes to the language.
use crate::mocking::data::EventKind;
use bts_lang::{FieldType as T, KindDef, Value, VertexKind, ext, kinds};
use std::sync::LazyLock;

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
    ext::vertex(name).extends(kinds::Vertex).closed().property("name", T::String)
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
        .describes(EventKind::Task)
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

static TOOL: LazyLock<VertexKind> = LazyLock::new(|| span("tool").describes(EventKind::Tool).build());
static TASK: LazyLock<VertexKind> =
    LazyLock::new(|| span("task").describes(Entry::Inherited).describes(EventKind::Task).build());
static FUNCTION: LazyLock<VertexKind> = LazyLock::new(|| span("function").describes(EventKind::Function).build());

static LLM: LazyLock<VertexKind> = LazyLock::new(|| {
    span("llm")
        .describes(EventKind::Llm)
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

/// The language call edge used by Braintrust spans.
pub fn calls() -> KindDef {
    kinds::Calls.into()
}

static SCORER: LazyLock<VertexKind> = LazyLock::new(|| {
    span("scorer")
        .describes(EventKind::Scorer)
        .describes(Resource::Scorer)
        .summary("A scorer evaluates its steps in order. A step with guard may supply a score or nested steps. A group written as {instances: n, steps: [...]} evaluates its steps n times with context.index and context.count.")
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
    || SCORER.clone().into(),
    || DATASET.clone().into(),
    || CASE.clone().into(),
    || EXPERIMENT.clone().into(),
    || FACET.clone().into(),
    || AUTOMATION.clone().into(),
];

#[cfg(test)]
mod tests {
    use super::*;
    use bts_lang::semantics::{Source, compile_module_with_provider};

    const FIXTURE: &str = include_str!("../../../tests/fixtures/braintrust.bt");

    fn compile(source: &str) -> Result<bts_lang::Model, bts_lang::Diags> {
        let source = Source {
            name: "user.bt",
            text: source,
        };
        compile_module_with_provider(source, &crate::providers::braintrust::mocking::SCHEMA, false)
    }

    #[test]
    fn kinds_compile_inherited_spans_and_propagation() {
        let model = compile(FIXTURE).unwrap_or_else(|errors| panic!("{errors:#?}"));
        let agent = &model.kinds[model.kind_names["agent"].0].def;
        assert_eq!(agent.detail::<Resource>().unwrap().name(), "agent");
        let task = &model.kinds[model.kind_names["task"].0].def;
        assert!(task.detail::<Entry>().unwrap().accepts(task));
        assert_eq!(model.sources, ["user.bt", "<provider expression>"]);
        for name in ["tool", "task", "llm", "function", "scorer"] {
            let kind = model.kinds.iter().find(|kind| kind.name == name).unwrap();
            assert_eq!(kind.base, "span");
            assert!(kind.def.derives(bts_lang::kinds::Vertex));
            assert!(KINDS.iter().any(|make| make() == kind.def));
            assert!(
                kind.fields
                    .iter()
                    .any(|field| field.name == "input" && field.role.as_deref() == Some("input"))
            );
            assert!(
                kind.fields
                    .iter()
                    .any(|field| field.name == "output" && field.role.as_deref() == Some("output"))
            );
        }
        let local = model.kinds.iter().find(|kind| kind.name == "patient_lookup").unwrap();
        assert_eq!(local.base, "tool");
        assert!(
            local
                .props
                .iter()
                .any(|field| field.name == "resource" && field.default.is_some())
        );
        assert!(model.edges.iter().any(|edge| edge.kind == "data"));
        assert!(
            model
                .vertices
                .iter()
                .any(|vertex| vertex.name.is_none() && vertex.kind == "task")
        );
    }

    #[test]
    fn an_agent_keeps_entry_and_dataflow_separate() {
        compile(include_str!("../../../tests/fixtures/agent.bt")).unwrap();
        let model = compile(FIXTURE).unwrap();
        let agent = model.kinds.iter().find(|kind| kind.name == "agent").unwrap();
        assert_eq!(agent.base, "vertex");
        assert!(!agent.fields.iter().any(|field| field.name == "duration"));
        let vertex = |name: &str| {
            model
                .vertices
                .iter()
                .position(|vertex| vertex.name.as_deref() == Some(name))
                .unwrap()
        };
        let intake = vertex("intake");
        // the entry edge is the agent's only edge, membership is not authored
        assert_eq!(
            model.edges.iter().filter(|edge| edge.source.vertex_end().0 == intake).count(),
            1
        );
        let entries: Vec<_> = model
            .edges
            .iter()
            .filter(|edge| edge.source.vertex_end().0 == intake && edge.kind == "control")
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].target.vertex_end().0, vertex("request"));
        for kind in ["calls", "data"] {
            assert!(model.edges.iter().any(|edge| edge.source.vertex_end().0 == vertex("request")
                && edge.target.vertex_end().0 == vertex("lookup")
                && edge.kind == kind));
        }
        compile("+(special_agent:vertex)-|:extends|->(agent); (a:special_agent {input: 1, output: self.input});").unwrap();
    }

    #[test]
    fn calls_supplies_parents_and_keeps_its_direction() {
        assert_eq!(calls(), bts_lang::kinds::Calls.into());
        let model = compile(FIXTURE).unwrap();
        // each step's parent is the source of the calls edge that supplies its parent key
        let parent = |child: &str| -> Vec<&str> {
            let bts_lang::ElementId::Vertex(id) = model.names[child] else {
                panic!("{child}")
            };
            (model.context[id.0].iter())
                .filter(|supply| supply.key == "parent")
                .flat_map(|supply| &supply.suppliers)
                .map(|supplier| match supplier {
                    bts_lang::ElementId::Edge(edge) => {
                        assert_eq!(model.edges[edge.0].kind, "calls");
                        model.vertices[model.edges[edge.0].source.vertex_end().0]
                            .name
                            .as_deref()
                            .unwrap()
                    }
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        assert!(parent("request").is_empty());
        for (child, expected) in [
            ("lookup", "request"),
            ("route", "request"),
            ("reply", "route"),
            ("format_reply", "request"),
            ("grade", "request"),
        ] {
            assert_eq!(parent(child), [expected], "{child}");
        }
        let declarations = "+(nested:edge)-|:extends|->(calls); (parent:task); (child:tool);";
        compile(&format!("{declarations} (parent)-|:nested|->(child);")).unwrap();
        for edge in ["(parent)-|:calls|-(child);", "(parent)-|:nested|-(child);"] {
            assert!(compile(&format!("{declarations} {edge}")).is_err());
        }
        assert!(compile("+(nested:edge{direction: \"either\"})-|:extends|->(calls); (a:task);").is_err());
    }

    #[test]
    fn kinds_reject_invalid_known_fields_and_properties() {
        for source in [
            "(a:agent{name: 42});",
            "(a:agent{description: false});",
            "(a:agent{entrypoint: \"request\"});",
            "(a:agent {metadata: false});",
            "(a:tool{typo: true});",
            "(a:span{name: 42});",
            "(a:task {metadata: false});",
            "(a:llm {metrics: 1});",
            "(a:function {tags: \"tag\"});",
            "(a:tool {duration: \"slow\"});",
            "(a:span {scores: false});",
            "(a:scorer {score: \"good\"});",
            "(a:scorer {score: 1, reason: false});",
        ] {
            let errors = compile(source).expect_err(source);
            assert!(errors.iter().all(|error| error.r#where.source == 0), "{errors:#?}");
        }
        assert!(compile("(a:tool {custom: {anything: true}});").is_err());
        compile("(a:tool {local: {anything: true}});").unwrap();
        compile(
            "+(custom_tool:vertex {custom: {type: \"string\", required: true}})-|:extends|->(tool); (a:custom_tool {custom: \"value\"});",
        )
        .unwrap();
        // an author's kind takes the name, and the provider's kind is reached with its provider
        compile("+(tool:vertex); (a:tool);").unwrap();
        assert!(compile("+(tool:vertex); +(tool:vertex); (a:tool);").is_err());
    }
}
