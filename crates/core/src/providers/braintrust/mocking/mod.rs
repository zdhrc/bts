//! Braintrust implementations of the core mocking capabilities, and the lowering of its resources.
//!
//! [`code`] supplies scorer registrations and codebase conventions for
//! [`crate::mocking::code`]. [`data`] supplies formatting and delivery for
//! [`crate::mocking::data`]. [`extend`] adds the datasets, experiments, facets and
//! automations of a graph to the model the agent provider lowers.

pub mod code;
pub mod data;
pub mod project;

use super::kinds::Resource;
use crate::mocking as execution;
use crate::providers::agent::kinds::Role;
use crate::providers::agent::lowering::{
    At, Called, Error, Named, field, located, resolved, task, vertex_name, vertex_of, vertex_ref, vertex_refs,
};
use crate::selection;
use bts_lang as graph;
use std::collections::BTreeSet;

/// Compiles source with the agent and Braintrust definitions for the mocking consumers.
pub fn compile(source: &str) -> Result<execution::Model, String> {
    crate::providers::Provider::compile(&super::PROVIDER, source)
}

/// What Braintrust declares: the kinds of its resources. It walks no element of an agent.
pub const SCHEMA: graph::ProviderSchema<'static> = graph::ProviderSchema {
    id: "braintrust",
    name: "Braintrust",
    definitions: &[],
    vertices: &[],
    edges: &[],
    splits: &[],
    joins: &[],
    transitions: &[],
    context: &[],
    functions: &[],
    kinds: super::kinds::KINDS,
    // the resources here refer to agents, so a shape that declares this gets the agent provider too
    requires: &[crate::providers::agent::lowering::SCHEMA.id],
    joined: &[],
};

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
    pub cases: Vec<execution::Case>,
    flows: Vec<Flow>,
    pub(crate) approval: Option<String>,
    pub(crate) external_id: Option<String>,
    pub(crate) version: Option<String>,
}

/// A dataset evaluation definition linking a task, scorers, and optional baseline.
#[derive(Debug, Clone)]
pub struct Experiment {
    /// Resolved agent defaults with eval and experiment overrides applied.
    pub parameters: serde_json::Value,
    /// Enumerated parameter values declared by the agent.
    pub choices: serde_json::Value,
    /// The reusable eval behind this experiment, when referenced by name.
    pub eval: Option<String>,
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

/// The resources of a Braintrust project that a graph declares, each in declaration order.
#[derive(Debug, Clone, Default)]
pub struct Resources {
    pub monitors: Vec<Monitor>,
    pub feedback: Vec<project::Feedback>,
    pub project: Vec<project::Item>,
    pub datasets: Vec<Dataset>,
    pub evals: Vec<Experiment>,
    pub experiments: Vec<Experiment>,
    pub facets: Vec<Facet>,
    pub automations: Vec<Automation>,
}

#[derive(Debug, Clone)]
struct Flow {
    name: String,
    plan: graph::walking::Plan,
    outputs: std::collections::HashMap<graph::VertexId, String>,
    captures: std::collections::HashMap<graph::VertexId, graph::VertexId>,
}

fn flow_seed(dataset: Option<&str>, root: &str) -> u64 {
    let identity = serde_json::json!([dataset, root]).to_string();
    u64::from_le_bytes(execution::data::stable_uuid(&identity).as_bytes()[..8].try_into().unwrap())
}

impl Dataset {
    #[cfg(feature = "native")]
    pub(crate) fn has_flows(&self) -> bool {
        !self.flows.is_empty()
    }

    /// Run each selected root once and keep only cases actually reached.
    pub fn materialize<'a>(&'a self, model: &execution::Model) -> Result<std::borrow::Cow<'a, [execution::Case]>, String> {
        if self.flows.is_empty() {
            return Ok(std::borrow::Cow::Borrowed(&self.cases));
        }
        let mut cases = self.cases.clone();
        let mut names = cases.iter().map(|case| case.name.clone()).collect::<BTreeSet<_>>();
        for flow in &self.flows {
            let seed = flow_seed(Some(&self.name), &flow.name);
            let mut failure = None;
            execution::data::generation::capture_steps(
                model,
                &flow.plan,
                seed,
                &["key", "input", "expected", "metadata", "tags", "origin"],
                |id| {
                    use execution::data::generation::Capture;
                    flow.outputs.get(&id)?;
                    Some(flow.captures.get(&id).copied().map_or(Capture::Fields, Capture::WithSource))
                },
                |vertex, mut fields, attachments| {
                    let output = &flow.outputs[&vertex];
                    let key = fields.remove("key");
                    let key = match key.as_ref().or_else(|| fields.get("origin")) {
                        Some(execution::data::Value::String(s)) if !s.is_empty() => Some(s),
                        None => None,
                        _ => {
                            failure = Some(format!("case {output} needs a nonempty string key"));
                            return;
                        }
                    };
                    let name = serde_json::json!([flow.name, output, key]).to_string();
                    if !fields.contains_key("input") {
                        failure = Some(format!("missing input for {output}"));
                        return;
                    }
                    if !names.insert(name.clone()) {
                        failure = Some(format!("repeated case {output} in {} needs a distinct key", flow.name));
                        return;
                    }
                    cases.push(execution::Case {
                        vertex,
                        name,
                        source: execution::CaseSource::Captured(fields, attachments),
                    });
                },
            )
            .map_err(|e| format!("dataset {:?}, flow {:?}: {e}", self.name, flow.name))?;
            if let Some(error) = failure {
                return Err(error);
            }
        }
        Ok(std::borrow::Cow::Owned(cases))
    }
}

/// The Braintrust resources of a lowered model, which are none when it was lowered without Braintrust.
pub fn resources(model: &execution::Model) -> &Resources {
    static NONE: Resources = Resources {
        monitors: vec![],
        feedback: Vec::new(),
        project: Vec::new(),
        datasets: Vec::new(),
        evals: Vec::new(),
        experiments: Vec::new(),
        facets: Vec::new(),
        automations: Vec::new(),
    };
    model.added::<Resources>().unwrap_or(&NONE)
}

/// Adds the resources a graph declares to the model lowered from its agents and scorers.
///
/// A dataset case and an experiment name steps of the agents, so they are read against
/// the plans already in the model. A graph with vertices and nothing to lower is an error.
pub fn extend(functions: &[execution::Function], lowered: &mut execution::Model) -> Result<(), graph::Diag> {
    let walked = lowered.walked.clone();
    let model = &walked.graph;
    let mut result = Resources::default();
    for (index, vertex) in model.vertices.iter().enumerate() {
        resource(model, graph::VertexId(index), &walked.agents, functions, &mut result)
            .at(vertex.range)
            .map_err(Error::diag)?;
    }
    if !model.vertices.is_empty()
        && lowered.agents.is_empty()
        && lowered.scorers.is_empty()
        && result.monitors.is_empty()
        && result.project.is_empty()
        && result.datasets.is_empty()
        && result.evals.is_empty()
        && result.experiments.is_empty()
        && result.facets.is_empty()
        && result.automations.is_empty()
    {
        return Err(located(model.vertices[0].range, "the graph declares no agent or resource to lower").diag());
    }
    project::validate_feedback(model, &mut result).map_err(Error::diag)?;
    lowered.add(result);
    Ok(())
}

// failures that name no narrower element are located at the resource vertex by the caller
fn resource(
    graph: &graph::Model,
    id: graph::VertexId,
    agents: &[execution::WalkedAgent],
    functions: &[crate::mocking::Function],
    result: &mut Resources,
) -> Result<(), Error> {
    let vertex = &graph.vertices[id.0];
    // a case is read with the dataset that holds it
    let Some(resource) =
        (vertex.def.detail::<Resource>()).filter(|resource| !matches!(**resource, Resource::Case | Resource::Configuration))
    else {
        return Ok(());
    };
    let name = vertex_name(graph, id)?;
    let required = |key| field(graph, id, key).ok_or_else(|| format!("{name} needs {key}"));
    let description = field(graph, id, "description")
        .map(|value| match resolved(graph, value) {
            graph::Value::Str(value) => Ok(value.clone()),
            _ => Err("description must be a constant string".to_owned()),
        })
        .transpose()?;
    let string = |key: &str| -> Result<Option<String>, Error> {
        field(graph, id, key)
            .map(|value| match resolved(graph, value) {
                graph::Value::Str(value) => Ok(value.clone()),
                _ => Err(format!("{name}.{key} must be a constant string").into()),
            })
            .transpose()
    };
    let boolean = |key: &str, default: bool| -> Result<bool, Error> {
        match field(graph, id, key).map(|value| resolved(graph, value)) {
            None => Ok(default),
            Some(graph::Value::Bool(value)) => Ok(*value),
            _ => Err(format!("{name}.{key} must be a constant boolean").into()),
        }
    };
    let targets = |key: &str| -> Result<Vec<String>, Error> {
        let Some(value) = field(graph, id, key) else {
            return Ok(vec![]);
        };
        let graph::Value::Array(array) = resolved(graph, value) else {
            return Err(format!("{name}.{key} must be an array").into());
        };
        array
            .elem
            .iter()
            .map(|item| match item {
                graph::ArrayElem::Item(value) => match resolved(graph, value) {
                    graph::Value::Str(value) => Ok(value.clone()),
                    value if key == "scorers" => vertex_name(graph, vertex_of(graph, value, Role::Scorer)?),
                    value if key == "facets" => vertex_name(graph, vertex_of(graph, value, Resource::Facet)?),
                    _ => Err(format!("{name}.{key} must contain constant strings").into()),
                },
                _ => Err(format!("{name}.{key} must contain explicit entries").into()),
            })
            .collect()
    };
    if *resource == Resource::Discovery {
        let monitor = vertex_of(graph, required("monitor")?, Resource::Monitor)?;
        let seconds = |value| match resolved(graph, value) {
            graph::Value::Num(graph::Number::Int(n)) if (1..=31536000).contains(n) => Ok(*n),
            _ => Err("discovery intervals require whole seconds in 1..31536000"),
        };
        let interval = seconds(required("interval_seconds")?)?;
        let window = seconds(field(graph, monitor, "window_seconds").ok_or("missing monitor window")?)?;
        let Some(graph::Value::Str(span)) = field(graph, monitor, "span").map(|v| resolved(graph, v)) else {
            return Err("missing monitor span".into());
        };
        let instructions = string("instructions")?
            .filter(|s| !s.trim().is_empty())
            .ok_or("missing discovery instructions")?;
        let score = field(graph, monitor, "score")
            .map(|v| vertex_name(graph, vertex_ref(graph, v)?))
            .transpose()?;
        let evidence = score
            .map(|s| format!(" Include the {s:?} score when present."))
            .unwrap_or_default();
        let prompt = format!(
            "Investigate patterns in project logs for spans named {span:?} in this window. Cite the supporting trace IDs.{evidence} {instructions}"
        );
        let status = if boolean("enabled", false)? { "active" } else { "paused" };
        if result
            .project
            .iter()
            .any(|item| item.kind == resource.name() && item.name == name)
        {
            return Err("duplicate discovery name".into());
        }
        let body = serde_json::json!({"name":name,"config":{"event_type":"windowed","product_origin":"patterns","status":status,
            "window":{"window_seconds":window,"evaluation_delay_seconds":0,"schedule":{"type":"interval","evaluation_interval_seconds":interval}},
            "loop":{"agent_slug":"loop-chat","prompt":prompt}}});
        result.project.push(project::Item {
            name,
            kind: resource.name(),
            body,
        });
        return Ok(());
    }
    if *resource == Resource::Monitor {
        let number = |key: &str| -> Result<Option<f64>, Error> {
            let Some(value) = field(graph, id, key) else { return Ok(None) };
            let n = match resolved(graph, value) {
                graph::Value::Num(graph::Number::Int(n)) => *n as f64,
                graph::Value::Num(graph::Number::Float(n)) => *n,
                _ => return Err(format!("{name}.{key} requires a number").into()),
            };
            if !n.is_finite() || n < 0.0 {
                return Err(format!("invalid {name}.{key}").into());
            }
            Ok(Some(n))
        };
        let window = number("window_seconds")?.ok_or("monitor needs a window")?;
        let span = string("span")?.ok_or("monitor needs a span")?;
        let quality_min = number("quality_min")?;
        let latency_max = number("latency_max")?;
        let cost_max = number("cost_max")?;
        let score = field(graph, id, "score")
            .map(|v| {
                vertex_name(
                    graph,
                    vertex_of(graph, v, Role::Scorer).or_else(|_| vertex_of(graph, v, Resource::Review))?,
                )
            })
            .transpose()?;
        let review = field(graph, id, "review")
            .map(|v| vertex_name(graph, vertex_of(graph, v, Resource::Review)?))
            .transpose()?;
        if span.trim().is_empty()
            || span.chars().any(|c| c.is_control() || matches!(c, '\\' | '\''))
            || window.fract() != 0.0
            || !(1.0..=31536000.0).contains(&window)
            || quality_min.is_some() != score.is_some()
            || quality_min.is_some_and(|v| v > 1.0)
            || (quality_min.is_none() && latency_max.is_none() && cost_max.is_none())
            || result.monitors.iter().any(|m| m.name == name)
        {
            return Err("monitor needs a unique name, span, whole window of 1..31536000 seconds and thresholds (pair score with quality_min in [0,1])".into());
        }
        result.monitors.push(Monitor {
            name,
            span,
            window: window as i64,
            score,
            review,
            quality_min,
            latency_max,
            cost_max,
        });
        return Ok(());
    }
    if *resource == Resource::RemoteSource || *resource == Resource::Playground {
        if result
            .project
            .iter()
            .any(|item| item.kind == resource.name() && item.name == name)
        {
            return Err(format!("duplicate {} {name}", resource.name()).into());
        }
        let endpoint = |source| -> Result<String, Error> {
            let Some(graph::Value::Str(url)) = field(graph, source, "url").map(|v| resolved(graph, v)) else {
                return Err("remote_source needs a constant URL".into());
            };
            let url = url.trim_end_matches('/');
            let (protocol, authority) = url.split_once("://").ok_or("invalid remote source URL")?;
            let host = authority.split('/').next().unwrap_or_default();
            let local = matches!(host.split(':').next(), Some("localhost" | "127.0.0.1"));
            if !(protocol == "https" || protocol == "http" && local)
                || host.is_empty()
                || authority.contains(['@', '?', '#', '\\'])
                || url.chars().any(char::is_whitespace)
            {
                return Err("remote source requires HTTPS or a local HTTP server".into());
            }
            #[cfg(feature = "native")]
            reqwest::Url::parse(url).map_err(|_| "invalid remote source URL")?;
            Ok(url.into())
        };
        let body = if *resource == Resource::RemoteSource {
            let mut body = serde_json::json!({"url":endpoint(id)?,"name":name});
            if let Some(description) = description {
                body["description"] = description.into();
            }
            body
        } else {
            let source = vertex_of(graph, required("source")?, Resource::RemoteSource)?;
            let definition = vertex_of(graph, required("eval")?, Resource::Eval)?;
            let get = |key| field(graph, definition, key).ok_or("missing eval field");
            let dataset_id = vertex_of(graph, get("dataset")?, Resource::Dataset)?;
            let dataset = vertex_name(graph, dataset_id)?;
            if field(graph, dataset_id, "version").is_some() {
                return Err("playground sessions cannot pin a dataset version".into());
            }
            let external = field(graph, dataset_id, "external_id").and_then(|v| match resolved(graph, v) {
                graph::Value::Str(id) => Some(id),
                _ => None,
            });
            let (entry, _) = task(graph, vertex_ref(graph, get("task")?)?, agents)?;
            let agent = agents
                .iter()
                .find(|agent| agent.entry == entry)
                .ok_or("playground requires an agent entry")?;
            let mut tasks = Vec::new();
            for config in vertex_refs(graph, required("configurations")?, |v| {
                vertex_of(graph, v, Resource::Configuration)
            })? {
                let (parameters, _) =
                    crate::providers::agent::lowering::parameters(graph, agent.vertex, &[definition, config])?;
                let label = vertex_name(graph, config)?;
                if tasks.iter().any(|t: &serde_json::Value| t["name"] == label) {
                    return Err("duplicate playground configuration".into());
                }
                tasks.push(serde_json::json!({"name":label,"parameters":parameters}));
            }
            if tasks.is_empty() {
                return Err("playground needs configurations".into());
            }
            let session = string("session_id")?;
            if let Some(id) = &session {
                uuid::Uuid::parse_str(id).map_err(|_| "invalid playground session_id")?;
            }
            serde_json::json!({"tasks":tasks,"external_id":external,"source":vertex_name(graph,source)?,"endpoint":endpoint(source)?,"dataset":dataset,"eval":vertex_name(graph,definition)?,"eval_name":string("eval_name")?,"session_id":session})
        };
        result.project.push(project::Item {
            name,
            kind: resource.name(),
            body,
        });
        return Ok(());
    }
    if *resource == Resource::Feedback {
        let review = vertex_of(graph, required("review")?, Resource::Review)?;
        if let Some(flow) = vertex
            .props
            .iter()
            .map(|id| &graph.bindings[id.0])
            .find(|b| b.path == ["flow"])
            .map(|b| &b.value)
        {
            if field(graph, id, "rows").is_some() || field(graph, id, "dataset").is_some() {
                return Err("flow feedback takes a row at each occurrence".into());
            }
            required("row")?;
            let root = vertex_ref(graph, flow)?;
            let plan = graph::walking::unfold(graph, graph::ElementId::Vertex(root))
                .map_err(|errors| format!("feedback {name}: {}", errors[0].what))?;
            if !plan.steps().iter().any(|step| step.element == graph::ElementId::Vertex(id)) {
                return Err(format!("feedback {name} is unreachable from its flow").into());
            }
            let root_name = graph.vertices[root.0].name.clone().ok_or("feedback flows need named roots")?;
            result.feedback.push(project::Feedback {
                body: serde_json::json!({"source":"api","metadata":{"synthetic":true,"bts_feedback":name}}),
                name,
                review: vertex_name(graph, review)?,
                category: None,
                rows: vec![],
                dataset: None,
                flow: Some(project::ReviewFlow {
                    root: root_name,
                    vertex: id,
                    plan,
                    seed: 0,
                }),
            });
            return Ok(());
        }
        if field(graph, id, "row").is_some() {
            return Err("feedback row requires a flow".into());
        }
        let dataset = field(graph, id, "dataset")
            .map(|value| vertex_of(graph, value, Resource::Dataset).and_then(|v| vertex_name(graph, v)))
            .transpose()?;
        if dataset.is_some() && (field(graph, id, "rows").is_some() || field(graph, id, "expected").is_some()) {
            return Err("dataset feedback takes rows and expected values from its cases".into());
        }
        result.feedback.push(project::feedback(
            graph,
            id,
            name.clone(),
            vertex_name(graph, review)?,
            (dataset, targets("rows")?),
            string("category")?,
            string("comment")?,
        )?);
    } else if matches!(
        resource,
        Resource::Review | Resource::View | Resource::CustomView | Resource::Prompt
    ) {
        let item = project::lower(graph, id, resource, name.clone(), string, targets)?;
        if result.project.iter().any(|other| item.conflicts(other)) {
            return Err(format!("duplicate project resource {name:?}").into());
        }
        result.project.push(item);
    } else if *resource == Resource::Facet {
        result.facets.push(Facet {
            prompt: string("prompt")?.ok_or_else(|| format!("{name} needs prompt"))?,
            no_match_pattern: string("no_match_pattern")?,
            name,
            description,
        });
    } else if *resource == Resource::Automation {
        let kind = match string("type")?.as_deref() {
            Some("scorer") => {
                let scorers = targets("scorers")?;
                if scorers.is_empty() {
                    return Err(format!("{name} needs scorers").into());
                }
                if field(graph, id, "facets").is_some() {
                    return Err(format!("{name} cannot mix scorers and facets").into());
                }
                if string("scope")?.as_deref().is_some_and(|scope| scope != "span") {
                    return Err(format!("{name} scorer scope must be span").into());
                }
                AutomationKind::Scorer {
                    scorers,
                    root: boolean("root", false)?,
                    span_names: targets("span_names")?,
                }
            }
            Some("topics") => {
                let facets = targets("facets")?;
                if facets.is_empty() {
                    return Err(format!("{name} needs facets").into());
                }
                if field(graph, id, "scorers").is_some()
                    || field(graph, id, "root").is_some()
                    || field(graph, id, "span_names").is_some()
                {
                    return Err(format!("{name} topics cannot configure scorer targeting").into());
                }
                if string("scope")?.as_deref().is_some_and(|scope| scope != "trace") {
                    return Err(format!("{name} topics scope must be trace").into());
                }
                AutomationKind::Topics { facets }
            }
            _ => return Err(format!("{name} type must be scorer or topics").into()),
        };
        let sampling_rate = match field(graph, id, "sampling_rate").map(|v| resolved(graph, v)) {
            None => 1.0,
            Some(graph::Value::Num(graph::Number::Int(value))) => *value as f64,
            Some(graph::Value::Num(graph::Number::Float(value))) => *value,
            _ => return Err(format!("{name} sampling_rate must be a constant number").into()),
        };
        if !sampling_rate.is_finite() || !(0.0..=1.0).contains(&sampling_rate) {
            return Err(format!("{name} sampling_rate must be between zero and one").into());
        }
        let enabled = boolean("enabled", true)?;
        result.automations.push(Automation {
            name,
            kind,
            sampling_rate,
            enabled,
        });
    } else if *resource == Resource::Dataset {
        let mut cases = Vec::new();
        let mut names = BTreeSet::new();
        let mut flows = vec![];
        let capture = |case: graph::VertexId| {
            graph.vertices[case.0]
                .props
                .iter()
                .map(|id| &graph.bindings[id.0])
                .find(|b| b.path == ["capture"])
        };
        if let Some(value) = field(graph, id, "flows") {
            let mut roots = BTreeSet::new();
            for root in vertex_refs(graph, value, |v| vertex_ref(graph, v))? {
                if !roots.insert(root) {
                    continue;
                }
                let root_name = graph.vertices[root.0].name.clone().ok_or("dataset flows need named roots")?;
                let plan = graph::walking::unfold(graph, graph::ElementId::Vertex(root))
                    .map_err(|errors| format!("flow {root_name}: {}", errors[0].what))?;
                let mut outputs = std::collections::HashMap::new();
                let mut captures = std::collections::HashMap::new();
                for step in plan.steps() {
                    let graph::ElementId::Vertex(v) = step.element else { continue };
                    if graph.vertices[v.0].def.detail::<Resource>() != Some(&Resource::Case) {
                        continue;
                    }
                    if let Some(binding) = capture(v) {
                        let span = vertex_ref(graph, &binding.value)?;
                        if execution::data::span_kind(graph, span).is_none()
                            || !plan.steps().iter().any(|s| s.element == graph::ElementId::Vertex(span))
                        {
                            return Err(located(binding.range, "capture needs a span in the same flow"));
                        }
                        if field(graph, v, "input").is_some() || field(graph, v, "key").is_none() {
                            return Err(located(
                                binding.range,
                                "capture supplies the input and requires a stable case key",
                            ));
                        }
                        captures.insert(v, span);
                    }
                    if (!captures.contains_key(&v) && field(graph, v, "input").is_none())
                        || field(graph, v, "source").is_some()
                        || field(graph, v, "traces").is_some()
                    {
                        return Err(located(
                            graph.vertices[v.0].range,
                            "flow cases require input and cannot generate another source",
                        ));
                    }
                    outputs.insert(v, vertex_name(graph, v)?);
                }
                if outputs.is_empty() {
                    return Err(format!("flow {root_name} has no case steps").into());
                }
                flows.push(Flow {
                    name: root_name,
                    plan,
                    outputs,
                    captures,
                });
            }
        }
        let external_id = string("external_id")?;
        let version = string("version")?;
        if let Some(external) = &external_id {
            uuid::Uuid::parse_str(external).map_err(|_| "invalid external dataset id")?;
            if ["cases", "flows", "approval", "description"]
                .iter()
                .any(|key| field(graph, id, key).is_some())
            {
                return Err("external datasets cannot declare managed fields".into());
            }
            if version.as_ref().is_some_and(|v| v.parse::<u64>().is_err()) {
                return Err("dataset version must be a transaction id".into());
            }
        } else if version.is_some() {
            return Err("pin a version on an external dataset".into());
        }
        if external_id.is_none() && flows.is_empty() && field(graph, id, "cases").is_none() {
            return Err(format!("{name} needs cases or matching flows").into());
        }
        let explicit = field(graph, id, "cases")
            .map(|v| vertex_refs(graph, v, |value| vertex_of(graph, value, Resource::Case)))
            .transpose()?
            .unwrap_or_default();
        for case in explicit {
            let range = graph.vertices[case.0].range;
            let stated = |name: &str| field(graph, case, name).is_some();
            if stated("origin") && !stated("input") {
                return Err(located(range, "an explicit log origin requires an inline input"));
            }
            if let Some(b) = capture(case) {
                return Err(located(b.range, "capture requires a dataset flow"));
            }
            if stated("key") {
                return Err(located(range, "case key is only used in dataset flows"));
            }
            let case_name = vertex_name(graph, case)?;
            let mut add = |name: String, source| -> Result<(), Error> {
                if !names.insert(name.clone()) {
                    return Err(located(range, format!("duplicate case {name:?} in dataset")));
                }
                cases.push(execution::Case {
                    vertex: case,
                    name,
                    source,
                });
                Ok(())
            };
            if ["input", "source", "traces"].into_iter().filter(|key| stated(key)).count() != 1 {
                return Err(located(range, "case needs exactly one input source"));
            }
            if let Some(value) = field(graph, case, "source") {
                let many = matches!(resolved(graph, value), graph::Value::Array(_));
                let vertices = if many {
                    vertex_refs(graph, value, |item| vertex_ref(graph, item)).at(range)?
                } else {
                    vec![vertex_ref(graph, value).at(range)?]
                };
                if vertices.is_empty() {
                    return Err(located(range, "case source matched no vertices"));
                }
                let mut seen = BTreeSet::new();
                for vertex in vertices {
                    if !seen.insert(vertex) {
                        continue;
                    }
                    let source = match task(graph, vertex, agents)? {
                        (entry, true) => execution::CaseSource::Trace(entry),
                        (span, false) => execution::CaseSource::Span(span),
                    };
                    let key = if many {
                        let id = graph.vertices[vertex.0]
                            .name
                            .as_ref()
                            .ok_or_else(|| located(range, "case source needs a named vertex for stable row identity"))?;
                        format!("{case_name}/{id}")
                    } else {
                        case_name.clone()
                    };
                    add(key, source)?;
                }
            } else if let Some(value) = field(graph, case, "traces") {
                let steps = vertex_refs(graph, value, |value| vertex_ref(graph, value))
                    .at(range)?
                    .into_iter()
                    .map(|vertex| task(graph, vertex, agents).map(|(step, _)| step))
                    .collect::<Result<_, _>>()?;
                add(case_name, execution::CaseSource::Group(steps))?;
            } else {
                add(case_name, execution::CaseSource::Inline)?;
            }
            // a case reads its own fields and what other elements hold as written
            let mut called = Called::of(graph, case, functions, agents);
            for name in ["input", "expected", "metadata", "tags"] {
                let stated = (graph.vertices[case.0].fields.iter().copied()).find(|id| graph.bindings[id.0].path == [name]);
                if let Some(binding) = stated {
                    called.value(&graph.bindings[binding.0].value).at(range)?;
                }
            }
        }
        let approval=field(graph,id,"approval").map(|v| {
            let review=vertex_of(graph,v,Resource::Review)?;
            if !matches!(field(graph,review,"type").map(|v|resolved(graph,v)),Some(graph::Value::Str(ty)) if ty=="categorical" || ty=="slider"){
                return Err(Error::from("approval requires a numeric review"));
            }
            vertex_name(graph,review)
        }).transpose()?;
        result.datasets.push(Dataset {
            external_id,
            version,
            approval,
            flows,
            name,
            description,
            cases,
        });
    } else {
        let definition = if let Some(reference) = field(graph, id, "eval") {
            for key in ["task", "dataset", "scorers"] {
                if field(graph, id, key).is_some() {
                    return Err(format!("{name} cannot combine eval and {key}").into());
                }
            }
            vertex_of(graph, reference, Resource::Eval)?
        } else {
            id
        };
        let required = |key| field(graph, definition, key).ok_or_else(|| format!("{name} needs {key}"));
        let default_dataset = vertex_name(graph, vertex_of(graph, required("dataset")?, Resource::Dataset)?)?;
        let family = |owner| {
            field(graph, owner, "datasets")
                .map(|v| vertex_refs(graph, v, |v| vertex_of(graph, v, Resource::Dataset)))
                .transpose()
        };
        let datasets = family(id)?;
        if datasets.is_some() && (definition == id || datasets.as_ref().is_some_and(Vec::is_empty)) {
            return Err("datasets requires an eval and at least one selected dataset".into());
        }
        let baseline_ref = field(graph, id, "baseline")
            .map(|value| vertex_of(graph, value, Resource::Experiment))
            .transpose()?;
        // Check references before expanding names, so neither CLI selection
        // nor an SDK runner can see a cycle or a missing family member.
        let mut seen = std::collections::BTreeSet::from([id]);
        let mut prior = baseline_ref;
        while let Some(base) = prior {
            if !seen.insert(base) {
                return Err(format!("cyclic baseline for {name}").into());
            }
            prior = field(graph, base, "baseline")
                .map(|value| vertex_of(graph, value, Resource::Experiment))
                .transpose()?;
        }
        if let Some(base) = baseline_ref {
            let members = family(base)?;
            if members.is_some() != datasets.is_some()
                || members
                    .as_ref()
                    .zip(datasets.as_ref())
                    .is_some_and(|(base, candidates)| candidates.iter().any(|v| !base.contains(v)))
            {
                return Err("baseline datasets must cover the same experiment family".into());
            }
        }
        let selected = match &datasets {
            Some(vertices) => vertices
                .iter()
                .map(|v| vertex_name(graph, *v))
                .collect::<Result<Vec<_>, _>>()?,
            None => vec![default_dataset],
        };
        let (task, _) = task(graph, vertex_ref(graph, required("task")?)?, agents)?;
        let scorers: Vec<String> = vertex_refs(graph, required("scorers")?, |value| vertex_of(graph, value, Role::Scorer))?
            .into_iter()
            .map(|id| vertex_name(graph, id))
            .collect::<Result<_, _>>()?;
        let baseline = field(graph, id, "baseline")
            .map(|value| {
                vertex_of(graph, value, Resource::Experiment).and_then(|id| {
                    if field(graph, id, "configurations").is_some() {
                        return Err("baseline must identify one experiment, not a configuration family".into());
                    }
                    vertex_name(graph, id)
                })
            })
            .transpose()?;
        let definitions = if *resource == Resource::Eval {
            &mut result.evals
        } else {
            &mut result.experiments
        };
        let owner = agents.iter().find(|agent| agent.entry == task);
        let configurations = field(graph, id, "configurations")
            .map(|v| vertex_refs(graph, v, |v| vertex_of(graph, v, Resource::Configuration)))
            .transpose()?;
        if configurations.as_ref().is_some_and(Vec::is_empty) {
            return Err("empty experiment configurations".into());
        }
        if configurations.is_some() && field(graph, id, "parameters").is_some() {
            return Err("use configurations or parameters, not both".into());
        }
        let runs = configurations.unwrap_or_else(|| vec![id]);
        for dataset in selected {
            let member = |stem: &str| {
                if datasets.is_some() {
                    format!("{stem}_{dataset}")
                } else {
                    stem.to_owned()
                }
            };
            let baseline = baseline.as_deref().map(member);
            for &config in &runs {
                let run = if config == id {
                    name.clone()
                } else {
                    format!("{name}_{}", vertex_name(graph, config)?)
                };
                let run = member(&run);
                if definitions.iter().any(|d| d.name == run) {
                    return Err(format!("duplicate experiment or eval {run}").into());
                }
                let (parameters, choices) = if let Some(agent) = owner {
                    let layers = [definition, config];
                    crate::providers::agent::lowering::parameters(
                        graph,
                        agent.vertex,
                        &layers[usize::from(config == definition)..],
                    )?
                } else {
                    if field(graph, config, "parameters").is_some() || field(graph, definition, "parameters").is_some() {
                        return Err("parameter overrides require an agent entry".into());
                    }
                    (serde_json::json!({}), serde_json::json!({}))
                };
                definitions.push(Experiment {
                    parameters,
                    choices,
                    eval: (definition != id).then(|| vertex_name(graph, definition)).transpose()?,
                    name: run,
                    description: description.clone(),
                    dataset: dataset.clone(),
                    task,
                    scorers: scorers.clone(),
                    baseline: baseline.clone(),
                });
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationType {
    Scorers,
    Topics,
}

impl AutomationType {
    fn matches(self, automation: &Automation) -> bool {
        matches!(
            (self, &automation.kind),
            (Self::Scorers, AutomationKind::Scorer { .. }) | (Self::Topics, AutomationKind::Topics { .. })
        )
    }
}

/// Selects agents and their evaluation dependencies while preserving resolved trace references.
///
/// Agent selectors include evaluations of their entrypoints. Experiment selectors
/// include their agents and baseline chains, without adding unrelated evaluations.
/// An explicitly selected agent can disambiguate an entrypoint shared by several agents.
/// Empty selectors retain the full model. The shared language model and plans let generation resolve source traces
/// and preserve scorers packed into the same output module.
pub fn select_agents(
    model: &execution::Model,
    selectors: &[selection::ResourceSelector],
) -> Result<execution::Model, selection::Error> {
    let resources = resources(model);
    if selectors.is_empty() {
        return Ok(model.clone());
    }
    let plans = resources.experiments.iter().chain(&resources.evals).collect::<Vec<_>>();
    let mut selected_agents = BTreeSet::new();
    let mut selected_experiments = BTreeSet::new();
    for selector in selectors {
        let selected = match selector.kind.as_str() {
            "agent" => (
                model.agents.iter().position(|agent| agent.name == selector.name),
                &mut selected_agents,
            ),
            "eval" => (
                resources
                    .evals
                    .iter()
                    .position(|eval| eval.name == selector.name)
                    .map(|index| index + resources.experiments.len()),
                &mut selected_experiments,
            ),
            "experiment" => (
                resources
                    .experiments
                    .iter()
                    .position(|experiment| experiment.name == selector.name),
                &mut selected_experiments,
            ),
            _ => {
                return Err(selection::Error::Incompatible {
                    kind: selector.kind.clone(),
                    target: "agent builds",
                });
            }
        };
        let index = selected.0.ok_or_else(|| selection::Error::Unknown {
            kind: selector.kind.clone(),
            name: selector.name.clone(),
        })?;
        selected.1.insert(index);
    }
    let matches = |experiment: &Experiment, agent: &execution::Agent| agent.entry == experiment.task;
    for (index, experiment) in plans.iter().enumerate() {
        if selected_agents.iter().any(|&agent| matches(experiment, &model.agents[agent])) {
            selected_experiments.insert(index);
        }
    }
    let explicit_agents = selected_agents.clone();
    let mut pending = selected_experiments.iter().copied().collect::<Vec<_>>();
    while let Some(index) = pending.pop() {
        let experiment = plans[index];
        let candidates = (0..model.agents.len())
            .filter(|agent| matches(experiment, &model.agents[*agent]))
            .collect::<Vec<_>>();
        let explicit = candidates
            .iter()
            .copied()
            .filter(|index| explicit_agents.contains(index))
            .collect::<Vec<_>>();
        let candidates = if explicit.is_empty() { &candidates } else { &explicit };
        match candidates.as_slice() {
            [agent] => {
                selected_agents.insert(*agent);
            }
            [] => {
                return Err(selection::Error::NoAgent {
                    experiment: experiment.name.clone(),
                });
            }
            _ => {
                return Err(selection::Error::AmbiguousAgents {
                    experiment: experiment.name.clone(),
                    agents: candidates.iter().map(|&index| model.agents[index].name.clone()).collect(),
                });
            }
        }
        if let Some(baseline) = &experiment.baseline {
            let index = resources
                .experiments
                .iter()
                .position(|experiment| &experiment.name == baseline)
                .ok_or_else(|| selection::Error::Unknown {
                    kind: "experiment".into(),
                    name: baseline.clone(),
                })?;
            if selected_experiments.insert(index) {
                pending.push(index);
            }
        }
    }
    let agent_names = model.agents.iter().map(|agent| agent.name.as_str()).collect::<Vec<_>>();
    let experiment_names = plans.iter().map(|experiment| experiment.name.as_str()).collect::<Vec<_>>();
    selection::collisions(
        "agent",
        &agent_names,
        &selected_agents,
        crate::mocking::code::planning::agent_stem,
    )?;
    selection::collisions(
        "experiment",
        &experiment_names,
        &selected_experiments,
        crate::mocking::code::planning::module_stem,
    )?;
    let mut selected = model.clone();
    selected.agents = selected_agents.into_iter().map(|index| model.agents[index].clone()).collect();
    let mut kept = resources.clone();
    kept.experiments.clear();
    kept.evals.clear();
    for index in selected_experiments {
        if index < resources.experiments.len() {
            kept.experiments.push(plans[index].clone());
        } else {
            kept.evals.push(plans[index].clone());
        }
    }
    let datasets = kept
        .experiments
        .iter()
        .chain(&kept.evals)
        .map(|experiment| experiment.dataset.clone())
        .collect::<BTreeSet<_>>();
    kept.datasets.retain(|dataset| datasets.contains(&dataset.name));
    selected.add(kept);
    Ok(selected)
}

pub fn select_automations<'a>(
    model: &'a execution::Model,
    kind: AutomationType,
    selectors: &[selection::ResourceSelector],
) -> Result<Vec<&'a Automation>, selection::Error> {
    let resources = resources(model);
    let applicable = || resources.automations.iter().filter(|automation| kind.matches(automation));
    if selectors.is_empty() {
        return Ok(applicable().collect());
    }
    let mut selected = BTreeSet::new();
    for selector in selectors {
        let exists = match selector.kind.as_str() {
            "automation" => resources
                .automations
                .iter()
                .any(|automation| automation.name == selector.name),
            "scorer" if kind == AutomationType::Scorers => model.scorers.iter().any(|scorer| scorer.name == selector.name),
            "facet" if kind == AutomationType::Topics => resources.facets.iter().any(|facet| facet.name == selector.name),
            _ => {
                return Err(selection::Error::Incompatible {
                    kind: selector.kind.clone(),
                    target: "this automation type",
                });
            }
        };
        if !exists {
            return Err(selection::Error::Unknown {
                kind: selector.kind.clone(),
                name: selector.name.clone(),
            });
        }
        let mut matched = false;
        for (index, automation) in resources
            .automations
            .iter()
            .enumerate()
            .filter(|(_, automation)| kind.matches(automation))
        {
            let matches = match (&automation.kind, selector.kind.as_str()) {
                (_, "automation") => automation.name == selector.name,
                (AutomationKind::Scorer { scorers, .. }, "scorer") => scorers.contains(&selector.name),
                (AutomationKind::Topics { facets }, "facet") => facets.contains(&selector.name),
                _ => false,
            };
            if matches {
                selected.insert(index);
                matched = true;
            }
        }
        if !matched {
            return Err(selection::Error::NoAutomations {
                kind: selector.kind.clone(),
                name: selector.name.clone(),
                include_saved: false,
            });
        }
    }
    Ok(selected.into_iter().map(|index| &resources.automations[index]).collect())
}

pub fn select_datasets<'a>(
    model: &'a execution::Model,
    selectors: &[selection::ResourceSelector],
) -> Result<Vec<&'a Dataset>, selection::Error> {
    let resources = resources(model);
    if selectors.is_empty() {
        return Ok(resources.datasets.iter().collect());
    }
    let mut selected = BTreeSet::new();
    for selector in selectors {
        if selector.kind != "dataset" {
            return Err(selection::Error::Incompatible {
                kind: selector.kind.clone(),
                target: "dataset sync",
            });
        }
        let index = resources
            .datasets
            .iter()
            .position(|dataset| dataset.name == selector.name)
            .ok_or_else(|| selection::Error::Unknown {
                kind: "dataset".to_owned(),
                name: selector.name.clone(),
            })?;
        selected.insert(index);
    }
    Ok(selected.into_iter().map(|index| &resources.datasets[index]).collect())
}

// old names still work when selecting something to remove
pub fn automation_names(
    kind: AutomationType,
    known: &[(String, Vec<String>)],
    selectors: &[selection::ResourceSelector],
) -> Result<BTreeSet<String>, selection::Error> {
    let mut names = BTreeSet::new();
    if selectors.is_empty() {
        names.extend(known.iter().map(|(name, _)| name.clone()));
    }
    for selector in selectors {
        let dependency = match kind {
            AutomationType::Topics => "facet",
            AutomationType::Scorers => "scorer",
        };
        if selector.kind != "automation" && selector.kind != dependency {
            return Err(selection::Error::Incompatible {
                kind: selector.kind.clone(),
                target: "this automation type",
            });
        }
        let matched: Vec<_> = known
            .iter()
            .filter(|(name, deps)| {
                if selector.kind == "automation" {
                    *name == selector.name
                } else {
                    deps.contains(&selector.name)
                }
            })
            .collect();
        if matched.is_empty() {
            return Err(selection::Error::NoAutomations {
                kind: selector.kind.clone(),
                name: selector.name.clone(),
                include_saved: true,
            });
        }
        names.extend(matched.iter().map(|(name, _)| name.clone()));
    }
    Ok(names)
}

pub fn dataset_names(
    known: &BTreeSet<String>,
    selectors: &[selection::ResourceSelector],
) -> Result<BTreeSet<String>, selection::Error> {
    if selectors.is_empty() {
        return Ok(known.clone());
    }
    let mut names = BTreeSet::new();
    for selector in selectors {
        if selector.kind != "dataset" {
            return Err(selection::Error::Incompatible {
                kind: selector.kind.clone(),
                target: "dataset sync",
            });
        }
        if !known.contains(&selector.name) {
            return Err(selection::Error::Unknown {
                kind: "dataset".to_owned(),
                name: selector.name.clone(),
            });
        }
        names.insert(selector.name.clone());
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automation_patterns_resolve_typed_targets() {
        let source = r#"
+(online:vertex)-|:extends|->(scorer);
(check:online {score: 1});
(offline:scorer {score: 0});
(intent:facet{name: "User intent"} {prompt: "Describe the request"});
(checks:automation {type: "scorer", scorers: /:all {select: s} (s:online)/});
(insights:automation {type: "topics", facets: [(intent)]});
"#;
        let model = compile(source).unwrap();
        let rules = &resources(&model).automations;
        assert!(matches!(&rules[0].kind, AutomationKind::Scorer {scorers,..} if scorers == &["check"]));
        assert!(matches!(&rules[1].kind, AutomationKind::Topics {facets} if facets == &["User intent"]));
        assert!(
            compile(&source.replace("[(intent)]", "[(check)]"))
                .err()
                .unwrap()
                .contains("expected a facet")
        );
    }

    #[test]
    fn matched_tools_scorers_and_reviewers_share_one_scope() {
        let source = r#"
+(lookup:vertex)-|:extends|->(tool);
+(risk:vertex)-|:extends|->(scorer);
+(reviewer:vertex {uid:{type:"string"},specialty:{type:"string"}});
(analyst:reviewer {uid:"a",specialty:"finance"});
(inbox:review_queue {assignees:/:all {select:r.uid} (r:reviewer)/});
(pending:view {type:"for_review_project_log",tags:/:all {select:r.specialty} (r:reviewer)/});
(app:agent {input:"hi",output:root.output});
(app)-|:control|->(root:task {input:app.input,output:"ok",metadata:inbox.metadata});
(root)-|:calls|->(account:lookup {input:"a",output:"b"});
(issues:case {source:/:all {select:t} (t:lookup)/,expected:"c"});
(tickets:dataset {cases:[(issues)]});
(audit:risk {score:1});
(safety:eval {task:(app),dataset:(tickets),scorers:/:all {select:s} (s:risk)/});
(online:automation {type:"scorer",scorers:/:all {select:s} (s:risk)/});
"#;
        for n in [1, 2] {
            let extra = if n == 2 {
                r#"
+(specialist:vertex)-|:extends|->(reviewer);
(next:specialist {uid:"b",specialty:"benefits"});
(account)-|:control|->(policy:lookup {input:"x",output:"y"});
(compliance:risk {score:0});
"#
            } else {
                ""
            };
            let model = compile(&format!("{source}{extra}")).unwrap();
            let project = resources(&model);
            assert_eq!(project.datasets[0].cases.len(), n);
            assert_eq!(project.evals[0].scorers.len(), n);
            let AutomationKind::Scorer { scorers, .. } = &project.automations[0].kind else {
                panic!()
            };
            assert_eq!(scorers, &project.evals[0].scorers);
            assert_eq!(
                project.project[0].body["view_data"]["search"]["tag"]
                    .as_array()
                    .unwrap()
                    .len(),
                n
            );
        }
    }

    #[test]
    fn patterns_expand_sources_and_eval_dependencies() {
        let source = r#"
+(failure:vertex)-|:extends|->(task);
(app:agent {input: "test", output: root.output});
(app)-|:control|->(root:task {input: app.input, output: self.input});
(root)-|:calls|->(first:failure {input: "a", output: "bad"});
(first)-|:control|->(second:failure {input: "b", output: "bad"});
(errors:case {source: /:all {select: f} (f:failure)/, expected: "fixed"});
(regression:dataset {cases: [(errors)]});
(correct:scorer {score: 1});
(candidate:experiment {eval: (cargo)});
(cargo:eval {task: (app), dataset: (regression), scorers: /:all {select: s} (s:scorer)/});
"#;
        let model = compile(source).unwrap();
        let project = resources(&model);
        let cases = &project.datasets[0].cases;
        assert_eq!(
            cases.iter().map(|case| case.name.as_str()).collect::<Vec<_>>(),
            ["errors/first", "errors/second"]
        );
        let preview = |m: &execution::Model| {
            crate::providers::braintrust::features::datasets::preview_rows(
                &resources(m).datasets[0],
                m,
                std::path::Path::new("."),
                std::time::SystemTime::now(),
            )
            .unwrap()
        };
        let rows = preview(&model);
        assert_eq!(rows[0]["input"], "a");
        assert_eq!(rows[1]["input"], "b");
        assert_eq!(rows[1]["expected"], "fixed");
        let extended = compile(&format!(
            "{source} (second)-|:control|->(third:failure {{input: 3, output: 4}});"
        ))
        .unwrap();
        let more = preview(&extended);
        assert_eq!(more.len(), 3);
        assert_eq!(more[0]["id"], rows[0]["id"]);
        assert_eq!(more[2]["input"], 3);
        assert_eq!(project.experiments[0].scorers, ["correct"]);
        assert_eq!(project.experiments[0].eval.as_deref(), Some("cargo"));
        for (from, to, error) in [
            ("eval: (cargo)", "eval: (cargo), task: (app)", "cannot combine eval and task"),
            ("eval: (cargo)", "eval: (regression)", "eval vertex"),
            ("(f:failure)", "(f:tool)", "matched no vertices"),
        ] {
            let message = compile(&source.replace(from, to)).err().unwrap();
            assert!(message.contains(error), "{message}");
        }
        let selected = select_agents(&model, &["eval.cargo".parse().unwrap()]).unwrap();
        assert_eq!(resources(&selected).evals.len(), 1);
        assert!(resources(&selected).experiments.is_empty());
        assert_eq!(selected.agents.len(), 1);
    }

    fn source() -> execution::Model {
        let mut model = compile(
            r#"
(brand:scorer {score: 1});
(quality:scorer {score: 1});
(one:case {input: "hello"});
(two:case {input: "world"});
(first:dataset {cases: [(one)]});
(second:dataset {cases: [(two)]});
"#,
        )
        .unwrap();
        let mut added = resources(&model).clone();
        added.facets = ["Churn risk", "Intent"]
            .into_iter()
            .map(|name| Facet {
                name: name.into(),
                prompt: "Extract.".into(),
                description: None,
                no_match_pattern: None,
            })
            .collect();
        added.automations = vec![
            Automation {
                name: "shared".into(),
                kind: AutomationKind::Scorer {
                    scorers: vec!["brand".into(), "quality".into()],
                    root: true,
                    span_names: vec![],
                },
                sampling_rate: 1.0,
                enabled: true,
            },
            Automation {
                name: "other".into(),
                kind: AutomationKind::Scorer {
                    scorers: vec!["quality".into()],
                    root: true,
                    span_names: vec![],
                },
                sampling_rate: 1.0,
                enabled: true,
            },
            Automation {
                name: "topics".into(),
                kind: AutomationKind::Topics {
                    facets: vec!["Churn risk".into(), "Intent".into()],
                },
                sampling_rate: 1.0,
                enabled: true,
            },
        ];
        model.add(added);
        model
    }

    const AGENTS: &str = r#"(source_root:task{name: "source"} {input: source_node.input, output: "answer", local: {identifier: range (1 , 100)}});
(source_node:agent {input: {id: source_root.local.identifier}, output: source_root.output});
(source_node)-|:control|->(source_root);
(oldest_root:task{name: "oldest"} {input: oldest.input, output: self.input, local: {identifier: range (1 , 100)}});
(oldest:agent {input: "oldest", output: oldest_root.output});
(oldest)-|:control|->(oldest_root);
(baseline_root:task{name: "baseline"} {input: baseline.input, output: self.input, local: {identifier: range (1 , 100)}});
(baseline:agent {input: "baseline", output: baseline_root.output});
(baseline)-|:control|->(baseline_root);
(candidate_root:task{name: "candidate"} {input: candidate.input, output: self.input, local: {identifier: range (1 , 100)}});
(candidate:agent {input: "candidate", output: candidate_root.output});
(candidate)-|:control|->(candidate_root);
(other_root:task{name: "other"} {input: other.input, output: self.input, local: {identifier: range (1 , 100)}});
(other:agent {input: "other", output: other_root.output});
(other)-|:control|->(other_root);
("quality":scorer {score: 1});
("unrelated":scorer {score: 0});
(dataset_shared_trace_source:case{name: "trace-source"} {source: (source_root)});
(dataset_shared:dataset{name: "shared"} {cases: [(dataset_shared_trace_source)]});
(dataset_other_inline:case{name: "inline"} {input: "other"});
(dataset_other:dataset{name: "other"} {cases: [(dataset_other_inline)]});
(experiment_oldest:experiment{name: "oldest"} {task: (oldest_root), dataset: (dataset_shared), scorers: [("quality")]});
(experiment_baseline:experiment{name: "baseline"} {task: (baseline_root), dataset: (dataset_shared), scorers: [("quality")], baseline: (experiment_oldest)});
(experiment_candidate:experiment{name: "candidate"} {task: (candidate_root), dataset: (dataset_shared), scorers: [("quality")], baseline: (experiment_baseline)});
(experiment_candidate_extra:experiment{name: "candidate-extra"} {task: (candidate_root), dataset: (dataset_shared), scorers: [("quality")]});
(experiment_sibling:experiment{name: "sibling"} {task: (baseline_root), dataset: (dataset_other), scorers: [("unrelated")]});
(experiment_other:experiment{name: "other"} {task: (other_root), dataset: (dataset_other), scorers: [("unrelated")]});"#;

    #[test]
    fn experiment_selection_keeps_baseline_dependencies_and_source_plans() {
        let model = compile(AGENTS).unwrap();
        let selected = select_agents(&model, &["experiment.candidate".parse().unwrap()]).unwrap();
        assert_eq!(
            selected.agents.iter().map(|agent| agent.name.as_str()).collect::<Vec<_>>(),
            ["oldest", "baseline", "candidate"]
        );
        assert_eq!(
            resources(&selected)
                .experiments
                .iter()
                .map(|experiment| experiment.name.as_str())
                .collect::<Vec<_>>(),
            ["oldest", "baseline", "candidate"]
        );
        assert_eq!(resources(&selected).datasets.len(), 1);
        assert_eq!(resources(&selected).datasets[0].name, "shared");
        assert_eq!(
            selected.scorers.iter().map(|scorer| scorer.name.as_str()).collect::<Vec<_>>(),
            ["quality", "unrelated"]
        );
        assert!(std::sync::Arc::ptr_eq(&selected.walked, &model.walked));
        assert_eq!(
            selected.agents[2].entry,
            model.agents.iter().find(|agent| agent.name == "candidate").unwrap().entry
        );
    }

    #[test]
    fn agent_selection_includes_entrypoint_evals_and_preserves_source_order() {
        let model = compile(AGENTS).unwrap();
        let selected = select_agents(
            &model,
            &[
                "agent.candidate".parse().unwrap(),
                "experiment.candidate".parse().unwrap(),
                "agent.candidate".parse().unwrap(),
            ],
        )
        .unwrap();
        assert_eq!(
            resources(&selected)
                .experiments
                .iter()
                .map(|experiment| experiment.name.as_str())
                .collect::<Vec<_>>(),
            ["oldest", "baseline", "candidate", "candidate-extra"]
        );
        let unchanged = select_agents(&model, &[]).unwrap();
        assert_eq!(unchanged.agents.len(), model.agents.len());
        assert_eq!(resources(&unchanged).experiments.len(), resources(&model).experiments.len());
        assert_eq!(unchanged.scorers.len(), model.scorers.len());
        assert_eq!(resources(&unchanged).datasets.len(), resources(&model).datasets.len());
    }

    #[test]
    fn agent_selection_rejects_unknown_incompatible_and_unbound_evals() {
        let model = compile(AGENTS).unwrap();
        for selector in ["agent.missing", "experiment.missing"] {
            assert!(matches!(
                select_agents(&model, &[selector.parse().unwrap()]),
                Err(selection::Error::Unknown { .. })
            ));
        }
        for selector in ["scorer.quality", "dataset.shared"] {
            assert!(matches!(
                select_agents(&model, &[selector.parse().unwrap()]),
                Err(selection::Error::Incompatible { .. })
            ));
        }
        let mut model = model;
        model.agents.clear();
        assert!(matches!(
            select_agents(&model, &["experiment.candidate".parse().unwrap()]),
            Err(selection::Error::NoAgent { .. })
        ));
    }

    #[test]
    fn explicit_agent_selection_resolves_a_shared_entrypoint() {
        let mut model = compile(
            r#"(shared_root:task{name: "shared"} {output: "answer", input: second.input});
(second:agent {input: null, output: shared_root.output});
(second)-|:control|->(shared_root);
("quality":scorer {score: 1});
(dataset_cases_one:case{name: "one"} {input: "question"});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_one)]});
(experiment_check:experiment{name: "check"} {task: (shared_root), dataset: (dataset_cases), scorers: [("quality")]});"#,
        )
        .unwrap();
        let mut first = model.agents[0].clone();
        first.name = "first".into();
        model.agents.insert(0, first);
        assert!(matches!(
            select_agents(&model, &["experiment.check".parse().unwrap()]),
            Err(selection::Error::AmbiguousAgents { .. })
        ));
        let selected = select_agents(&model, &["agent.second".parse().unwrap()]).unwrap();
        assert_eq!(selected.agents.len(), 1);
        assert_eq!(selected.agents[0].name, "second");
        assert_eq!(resources(&selected).experiments.len(), 1);
        assert!(matches!(
            select_agents(&model, &["agent.first".parse().unwrap(), "agent.second".parse().unwrap()]),
            Err(selection::Error::AmbiguousAgents { .. })
        ));
    }

    #[test]
    fn selection_rejects_artifact_collisions_with_unselected_resources() {
        let model = compile(
            r#"(first_root:task{name: "first"} {output: "first", input: a_b.input});
(a_b:agent{name: "a-b"} {input: null, output: first_root.output});
(a_b)-|:control|->(first_root);
(second_root:task{name: "second"} {output: "second", input: a_b_1.input});
(a_b_1:agent{name: "a_b"} {input: null, output: second_root.output});
(a_b_1)-|:control|->(second_root);
(safe_root:task{name: "safe"} {output: "safe", input: safe.input});
(safe:agent {input: null, output: safe_root.output});
(safe)-|:control|->(safe_root);
("quality":scorer {score: 1});
(dataset_cases_one:case{name: "one"} {input: "hello"});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_one)]});
(experiment_check_a:experiment{name: "check-a"} {task: (safe_root), dataset: (dataset_cases), scorers: [("quality")]});
(experiment_check_b:experiment{name: "check_a"} {task: (safe_root), dataset: (dataset_cases), scorers: [("quality")]});
(experiment_safe:experiment{name: "safe"} {task: (safe_root), dataset: (dataset_cases), scorers: [("quality")]});"#,
        )
        .unwrap();
        for selector in [
            r#"agent["a-b"]"#,
            "agent.a_b",
            r#"experiment["check-a"]"#,
            "experiment.check_a",
        ] {
            let error = select_agents(&model, &[selector.parse().unwrap()]).unwrap_err();
            assert!(matches!(error, selection::Error::ArtifactCollision { .. }));
            assert!(error.to_string().contains("both generate module"));
        }
        let selected = select_agents(&model, &["experiment.safe".parse().unwrap()]).unwrap();
        assert_eq!(selected.agents[0].name, "safe");
        assert_eq!(resources(&selected).experiments.len(), 1);
    }

    #[test]
    fn selection_preserves_whole_rules_and_deduplicates_in_source_order() {
        let model = source();
        let selectors = ["scorer.brand".parse().unwrap(), "automation.shared".parse().unwrap()];
        let rules = select_automations(&model, AutomationType::Scorers, &selectors).unwrap();
        assert_eq!(rules.len(), 1);
        let AutomationKind::Scorer { scorers, .. } = &rules[0].kind else {
            panic!("scorer rule")
        };
        assert_eq!(scorers, &["brand", "quality"]);
        let rules = select_automations(&model, AutomationType::Topics, &["facet[\"Churn risk\"]".parse().unwrap()]).unwrap();
        assert_eq!(rules[0].name, "topics");
        assert!(matches!(&rules[0].kind, AutomationKind::Topics { facets } if facets.len() == 2));
        let rules = select_automations(
            &model,
            AutomationType::Scorers,
            &["automation.other".parse().unwrap(), "automation.shared".parse().unwrap()],
        )
        .unwrap();
        assert_eq!(
            rules.iter().map(|rule| rule.name.as_str()).collect::<Vec<_>>(),
            ["shared", "other"]
        );
        let selected = select_datasets(
            &model,
            &[
                "dataset.second".parse().unwrap(),
                "dataset.first".parse().unwrap(),
                "dataset.second".parse().unwrap(),
            ],
        )
        .unwrap();
        assert_eq!(
            selected.iter().map(|dataset| dataset.name.as_str()).collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert_eq!(
            select_datasets(&model, &["dataset.second".parse().unwrap()]).unwrap()[0].name,
            "second"
        );
    }

    #[test]
    fn rejects_invalid_unknown_and_incompatible_selections() {
        for source in [
            "scorer.brand.prompt",
            "dataset[0]",
            "dataset",
            "dataset.first + 1",
            "trace.first",
            "facet[\"\"]",
        ] {
            assert!(source.parse::<selection::ResourceSelector>().is_err(), "{source}");
        }
        let model = source();
        for selector in ["scorer.missing", "facet[\"Churn risk\"]", "automation.topics"] {
            assert!(select_automations(&model, AutomationType::Scorers, &[selector.parse().unwrap()]).is_err());
        }
        assert!(select_datasets(&model, &["dataset.missing".parse().unwrap()]).is_err());
        assert!(select_datasets(&model, &["automation.shared".parse().unwrap()]).is_err());
    }
}

#[derive(Debug, Clone)]
pub struct Monitor {
    pub name: String,
    pub span: String,
    pub window: i64,
    pub score: Option<String>,
    pub review: Option<String>,
    pub quality_min: Option<f64>,
    pub latency_max: Option<f64>,
    pub cost_max: Option<f64>,
}
