//! The kinds of an agent and its steps: the agent, the spans it emits and the scorer that scores them.
use crate::mocking::data::EventKind;
use bts_lang::syntax::{Attr, Expr, ExprKind, ObjectItem};
use bts_lang::{EdgeKind, FieldType as T, KindDef, SrcRange, Value, VertexKind, ext, kinds};
use std::sync::LazyLock;

/// What a kind of the agent provider is to its lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Agent,
    Scorer,
}

impl super::lowering::Named for Role {
    fn name(&self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Scorer => "scorer",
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
        .describes(Role::Agent)
        .field("parameters", T::Object)
        .role("input")
        .field("choices", T::Object)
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
        .field("local", T::Object)
        .requires("trace_index", T::Number)
        .build()
});

fn span(name: &str) -> ext::VertexBuilder {
    ext::vertex(name).extends(SPAN.clone())
}

static TOOL: LazyLock<VertexKind> = LazyLock::new(|| {
    span("tool")
        .describes(EventKind::Tool)
        .property("description", T::String)
        .property("system", T::Any)
        .property("guard", T::Boolean)
        .describes(SERVING)
        .requires(SERVED, T::Object)
        .build()
});

/// The context key a tool of a system reads its answer by.
pub(crate) const SERVED: &str = "served";

/// The key a tool of a system keeps what the system offers it under, in `local`.
pub(crate) const OFFERS: &str = "offers";

// A tool that names a system is answered by the system: an edge of one of its graphs that accepts
// the tool's name as an action guards, changes what the system holds and replies.
const SERVING: ext::Serving = ext::Serving {
    of: "system",
    action: "name",
    takes: "input",
    gives: ("output", "error"),
    keeps: ("local", OFFERS),
    told: SERVED,
    reply: "reply",
    error: "error",
    lasts: "duration",
};

/// What marks the kind of a system an agent works against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct System;

// what a system holds lasts through a run, and its graphs move when a tool calls or its clock says so
impl bts_lang::traits::Element for System {}

impl bts_lang::traits::Container for System {
    fn entries(&self, _: &bts_lang::walking::Site<'_>) -> Vec<bts_lang::EdgeId> {
        Vec::new()
    }
    fn exits(&self, _: &bts_lang::walking::Site<'_>) -> Vec<bts_lang::EdgeId> {
        Vec::new()
    }
    fn composes(&self) -> bool {
        true
    }
    fn keeps(&self) -> bool {
        true
    }
}

// A system outside the agent, as far as the agent can tell. It is composed the way a composition is.
static SYSTEM: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("system")
        .extends(kinds::Composition)
        .summary("A system the agent works against, mocked. Its body holds what the system knows when a run starts, and it is made of graphs the way a composition is. A graph that accepts an action answers the tool that calls with it: an edge may `guard` on what the system holds, change it with entries such as `stock[item].count: 3`, and state the `reply`, or the `error` when it refuses. A graph of timers, held with a `clock`, says what state the system is in as its clock runs, and `system.graph.field` reads a field of that state. `duration` says how long an answer takes, on the edge that gives it or as a property of the system for every answer. What a tool changes lasts for the rest of the run. A built agent gets the system as a module of its own.")
        .describes(System)
        .container(System)
        .open()
        .property("name", T::String)
        .property("duration", T::Number)
        .build()
});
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
        // a model call takes a second or two unless the author says how long
        .field("duration", T::Number)
        .value("range(0.5, 2.5)")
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

fn object(entries: Vec<(&str, Expr)>, range: SrcRange) -> Expr {
    let entries = (entries.into_iter())
        .map(|(key, value)| {
            ObjectItem::Attr(Attr {
                key: key.to_owned(),
                value,
                range,
            })
        })
        .collect();
    Expr::new(ExprKind::Object(entries), range)
}

fn text(value: &str, range: SrcRange) -> Expr {
    Expr::new(ExprKind::Str(value.to_owned()), range)
}

fn call(name: &str, args: Vec<Expr>, range: SrcRange) -> Expr {
    let name = name.to_owned();
    Expr::new(ExprKind::Func { name, args }, range)
}

// A model asks for a tool the way a chat API reports it. The reply of the model lists each call with
// an id, the name of the tool and its arguments as text, and what the tool gave back is a message
// of its own that carries the id.
static TOOL_CALL: LazyLock<EdgeKind> = LazyLock::new(|| {
    ext::edge("tool_call")
        .extends(kinds::Control)
        .summary("An llm step calls the tool it points at. The reply of the llm lists the call, the input of the tool is its arguments, and a later step reads the messages so far as the thread of the llm.")
        .describes(ext::Asking {
            told: "thread",
            opens: "input",
            gives: "output",
            takes: ("input", "output"),
            fails: Some("error"),
            fits: |source, target| {
                // a provider that adds to these kinds makes kinds of its own, which are still what they describe
                let fits = source.detail::<EventKind>() == Some(&EventKind::Llm) && target.detail::<EventKind>() == Some(&EventKind::Tool);
                (!fits).then_some("a `tool_call` edge runs from an `llm` step to the `tool` it calls")
            },
            continues: |kind| kind.detail::<EventKind>() == Some(&EventKind::Llm),
            id: |range| {
                let drawn = call("alphanum", vec![Expr::new(ExprKind::Num("24".to_owned()), range)], range);
                call("format", vec![text("call_{}", range), drawn], range)
            },
            request: |asked| {
                let range = asked.range;
                let function = vec![
                    ("name", asked.of_target(&["props", "name"])),
                    ("arguments", call("json", vec![asked.value.clone()], range)),
                ];
                let entries = vec![
                    ("id", asked.id.clone()),
                    ("type", text("function", range)),
                    ("function", object(function, range)),
                ];
                object(entries, range)
            },
            output: |written, calls, range| {
                let calls = Attr {
                    key: "tool_calls".to_owned(),
                    value: Expr::new(ExprKind::Array(calls), range),
                    range,
                };
                // a reply the author wrote as a message keeps what it says
                let message = |entries: &[ObjectItem]| {
                    (entries.iter()).any(|entry| matches!(entry, ObjectItem::Attr(attr) if attr.key == "role"))
                };
                match written {
                    Some(Expr {
                        kind: ExprKind::Object(mut entries),
                        range,
                    }) if message(&entries) => {
                        entries.push(ObjectItem::Attr(calls));
                        Expr::new(ExprKind::Object(entries), range)
                    }
                    written => {
                        let content = written.unwrap_or_else(|| Expr::new(ExprKind::Null, range));
                        let mut reply = object(vec![("role", text("assistant", range)), ("content", content)], range);
                        if let ExprKind::Object(entries) = &mut reply.kind {
                            entries.push(ObjectItem::Attr(calls));
                        }
                        reply
                    }
                }
            },
            answer: |asked| {
                let range = asked.range;
                // a tool that failed answers with what went wrong, as a chat API hands it to the model
                let returned = call("json", vec![asked.value.clone()], range);
                let content = match &asked.failed {
                    Some(failed) => {
                        let fine = ExprKind::Binary {
                            op: bts_lang::syntax::BinOp::Eq,
                            lhs: Box::new(failed.clone()),
                            rhs: Box::new(Expr::new(ExprKind::Null, range)),
                        };
                        let kind = ExprKind::Cond {
                            cond: Box::new(Expr::new(fine, range)),
                            then: Box::new(returned),
                            otherwise: Box::new(failed.clone()),
                        };
                        Expr::new(kind, range)
                    }
                    None => returned,
                };
                let entries = vec![
                    ("role", text("tool", range)),
                    ("tool_call_id", asked.id.clone()),
                    ("content", content),
                ];
                object(entries, range)
            },
            // the model is told which tools it may call, as a chat API is handed them
            lists: Some(ext::Listing {
                field: "metadata",
                key: "tools",
                entry: |offered| {
                    let range = offered.range;
                    let properties = (offered.parameters.iter())
                        .map(|(name, ty, _)| {
                            let schema = ty.map(|ty| vec![("type", text(ty, range))]).unwrap_or_default();
                            (name.as_str(), object(schema, range))
                        })
                        .collect();
                    let required = (offered.parameters.iter())
                        .filter(|(_, _, given)| *given)
                        .map(|(name, _, _)| text(name, range))
                        .collect();
                    let parameters = vec![
                        ("type", text("object", range)),
                        ("properties", object(properties, range)),
                        ("required", Expr::new(ExprKind::Array(required), range)),
                    ];
                    let mut function = vec![("name", offered.of_target(&["props", "name"]))];
                    if offered.stated.iter().any(|stated| stated == "description") {
                        function.push(("description", offered.of_target(&["props", "description"])));
                    }
                    function.push(("parameters", object(parameters, range)));
                    object(vec![("type", text("function", range)), ("function", object(function, range))], range)
                },
            }),
        })
        .build()
});

/// The language call edge that makes its target a child span.
pub fn calls() -> KindDef {
    kinds::Calls.into()
}

static SCORER: LazyLock<VertexKind> = LazyLock::new(|| {
    span("scorer")
        .describes(EventKind::Scorer)
        .describes(Role::Scorer)
        .summary("A scorer evaluates its steps in order. A step with guard may supply a score or nested steps. A group written as {instances: n, steps: [...]} evaluates its steps n times with context.index and context.count.")
        .property("lang", T::String)
        .property("file", T::String)
        .field("score", T::Number)
        .field("steps", T::Array)
        .field("judge", T::Object)
        .field("reason", T::String)
        .field("evidence", T::Object)
        .requires("input", T::Any)
        .requires("output", T::Any)
        .requires("expected", T::Any)
        .requires("metadata", T::Object)
        .requires("index", T::Number)
        .requires("count", T::Number)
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
    || TOOL_CALL.clone().into(),
    || SYSTEM.clone().into(),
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
        compile_module_with_provider(source, &super::super::lowering::SCHEMA, false)
    }

    #[test]
    fn kinds_compile_inherited_spans_and_propagation() {
        let model = compile(FIXTURE).unwrap_or_else(|errors| panic!("{errors:#?}"));
        let agent = &model.kinds[model.kind_names["agent"].0].def;
        assert_eq!(agent.detail::<Role>(), Some(&Role::Agent));
        let task = &model.kinds[model.kind_names["task"].0].def;
        assert!(task.detail::<Entry>().unwrap().accepts(task));
        assert_eq!(model.sources, ["user.bt", "<provider expression>", "<provider expression>"]);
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
