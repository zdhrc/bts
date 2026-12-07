//! Braintrust implementations of the core mocking capabilities, and the lowering of its resources.
//!
//! [`code`] supplies scorer registrations and codebase conventions for
//! [`crate::mocking::code`]. [`data`] supplies formatting and delivery for
//! [`crate::mocking::data`]. [`extend`] adds the datasets, experiments, facets and
//! automations of a graph to the model the agent provider lowers.

pub mod code;
pub mod data;

use super::kinds::Resource;
use crate::mocking as execution;
use crate::providers::agent::kinds::Role;
use crate::providers::agent::lowering::{
    At, Called, Error, field, located, resolved, task, vertex_name, vertex_of, vertex_ref, vertex_refs,
};
use bts_lang as graph;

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
    joined: &[],
};

/// Adds the resources a graph declares to the model lowered from its agents and scorers.
///
/// A dataset case and an experiment name steps of the agents, so they are read against
/// the plans already in the model. A graph with vertices and nothing to lower is an error.
pub fn extend(functions: &[execution::Function], lowered: &mut execution::Model) -> Result<(), graph::Diag> {
    let walked = lowered.walked.clone();
    let model = &walked.graph;
    for (index, vertex) in model.vertices.iter().enumerate() {
        resource(model, graph::VertexId(index), &walked.agents, functions, lowered)
            .at(vertex.range)
            .map_err(Error::diag)?;
    }
    if !model.vertices.is_empty()
        && lowered.agents.is_empty()
        && lowered.scorers.is_empty()
        && lowered.datasets.is_empty()
        && lowered.experiments.is_empty()
        && lowered.facets.is_empty()
        && lowered.automations.is_empty()
    {
        return Err(located(model.vertices[0].range, "the graph declares no agent or resource to lower").diag());
    }
    Ok(())
}

// failures that name no narrower element are located at the resource vertex by the caller
fn resource(
    graph: &graph::Model,
    id: graph::VertexId,
    agents: &[execution::WalkedAgent],
    functions: &[crate::mocking::Function],
    result: &mut execution::Model,
) -> Result<(), Error> {
    let vertex = &graph.vertices[id.0];
    // a case is read with the dataset that holds it
    let Some(resource) = (vertex.def.detail::<Resource>()).filter(|resource| **resource != Resource::Case) else {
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
    let strings = |key: &str| -> Result<Vec<String>, Error> {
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
                    _ => Err(format!("{name}.{key} must contain constant strings").into()),
                },
                _ => Err(format!("{name}.{key} must contain explicit entries").into()),
            })
            .collect()
    };
    if *resource == Resource::Facet {
        result.facets.push(execution::Facet {
            prompt: string("prompt")?.ok_or_else(|| format!("{name} needs prompt"))?,
            no_match_pattern: string("no_match_pattern")?,
            name,
            description,
        });
    } else if *resource == Resource::Automation {
        let kind = match string("type")?.as_deref() {
            Some("scorer") => {
                let scorers = strings("scorers")?;
                if scorers.is_empty() {
                    return Err(format!("{name} needs scorers").into());
                }
                if field(graph, id, "facets").is_some() {
                    return Err(format!("{name} cannot mix scorers and facets").into());
                }
                if string("scope")?.as_deref().is_some_and(|scope| scope != "span") {
                    return Err(format!("{name} scorer scope must be span").into());
                }
                execution::AutomationKind::Scorer {
                    scorers,
                    root: boolean("root", false)?,
                    span_names: strings("span_names")?,
                }
            }
            Some("topics") => {
                let facets = strings("facets")?;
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
                execution::AutomationKind::Topics { facets }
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
        result.automations.push(execution::Automation {
            name,
            kind,
            sampling_rate,
            enabled,
        });
    } else if *resource == Resource::Dataset {
        let mut cases = Vec::new();
        for case in vertex_refs(graph, required("cases")?, |value| vertex_of(graph, value, Resource::Case))? {
            let range = graph.vertices[case.0].range;
            let stated = |name: &str| field(graph, case, name).is_some();
            let source = if stated("input") {
                if stated("source") || stated("traces") {
                    return Err(located(range, "case needs exactly one input source"));
                }
                execution::DatasetSource::Inline
            } else if let Some(value) = field(graph, case, "source") {
                if stated("traces") {
                    return Err(located(range, "case needs exactly one input source"));
                }
                match task(graph, vertex_ref(graph, value).at(range)?, agents)? {
                    (entry, true) => execution::DatasetSource::Trace(entry),
                    (span, false) => execution::DatasetSource::Span(span),
                }
            } else if let Some(value) = field(graph, case, "traces") {
                let steps = (vertex_refs(graph, value, |value| vertex_ref(graph, value))
                    .at(range)?
                    .into_iter())
                .map(|vertex| task(graph, vertex, agents).map(|(step, _)| step))
                .collect::<Result<_, _>>()?;
                execution::DatasetSource::Group(steps)
            } else {
                return Err(located(range, "case needs input, source or traces"));
            };
            // a case reads its own fields and what other elements hold as written
            let mut called = Called::of(graph, case, functions, agents);
            for name in ["input", "expected", "metadata", "tags"] {
                let stated = (graph.vertices[case.0].fields.iter().copied()).find(|id| graph.bindings[id.0].path == [name]);
                if let Some(binding) = stated {
                    called.value(&graph.bindings[binding.0].value).at(range)?;
                }
            }
            cases.push(execution::DatasetCase {
                vertex: case,
                name: vertex_name(graph, case)?,
                source,
            });
        }
        result.datasets.push(execution::Dataset {
            name,
            description,
            cases,
        });
    } else {
        let dataset = vertex_name(graph, vertex_of(graph, required("dataset")?, Resource::Dataset)?)?;
        let (task, _) = task(graph, vertex_ref(graph, required("task")?)?, agents)?;
        let scorers = vertex_refs(graph, required("scorers")?, |value| vertex_of(graph, value, Role::Scorer))?
            .into_iter()
            .map(|id| vertex_name(graph, id))
            .collect::<Result<_, _>>()?;
        let baseline = field(graph, id, "baseline")
            .map(|value| vertex_of(graph, value, Resource::Experiment).and_then(|id| vertex_name(graph, id)))
            .transpose()?;
        result.experiments.push(execution::Experiment {
            name,
            description,
            dataset,
            task,
            scorers,
            baseline,
        });
    }
    Ok(())
}
