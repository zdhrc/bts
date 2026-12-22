//! Lowers agents and scorers for the mocking consumers, and checks that an agent is one they can run.

use super::kinds::Role;
use crate::mocking as execution;
use crate::mocking::data::EventKind;
use crate::providers::Supplied;
use bts_lang as graph;
use std::collections::{BTreeSet, HashMap, HashSet};

/// What the agent provider declares: its kinds, and the kinds and context keys mocking gives meaning to.
pub const SCHEMA: graph::ProviderSchema<'static> = graph::ProviderSchema {
    id: "agent",
    name: "Agent",
    definitions: &[],
    // a span and the kinds derived from it emit spans, vertex and vars carry values without one
    // a composition walks its members together, and each state of a member is a step like any other
    vertices: &["span", "vertex", "vars", "composition", "graph"],
    // calls derives from next
    edges: &["control", "data"],
    splits: &["parallel", "inclusive", "exclusive", "each"],
    joins: &["synchronize", "multimerge", "discriminator", "partial", "reduce"],
    transitions: &["transition"],
    context: &[
        "trace_index",
        "history",
        "actions",
        "item",
        "index",
        "count",
        "arrivals",
        "accumulator",
        "arrival",
        "parent",
        "input",
        "output",
        "expected",
        "metadata",
        super::kinds::SERVED,
    ],
    functions: super::functions::DESCRIPTORS,
    kinds: super::kinds::KINDS,
    requires: &[],
    joined: &[],
};

/// The elements the mocking consumers walk.
///
/// They are the steps of each agent with their edges, splits and joins, and
/// every scorer. Other elements of the model are left to other consumers.
pub fn elements(model: &graph::Model) -> Vec<graph::ElementId> {
    let mut elements = BTreeSet::new();
    for (index, vertex) in model.vertices.iter().enumerate() {
        let id = graph::VertexId(index);
        if vertex.def.detail::<EventKind>() == Some(&EventKind::Scorer) {
            elements.insert(graph::ElementId::Vertex(id));
        }
        if vertex.def.detail::<Role>() != Some(&Role::Agent) {
            continue;
        }
        // a broken structure is reported by the lowering itself
        let Ok(Structure { members, .. }) = structure(model, id) else {
            continue;
        };
        let walked = |vertex: &graph::VertexId| *vertex == id || members.contains(vertex);
        // a timer is a step like any other, and what it states is the time provider's to check
        let stepped = (members.iter()).filter(|member| !crate::providers::time::timer(model, **member));
        elements.extend(stepped.map(|member| graph::ElementId::Vertex(*member)));
        elements.extend(
            (model.edges.iter().enumerate())
                .filter(|(_, edge)| edge.source.vertex().as_ref().is_some_and(walked))
                .map(|(edge, _)| graph::ElementId::Edge(graph::EdgeId(edge))),
        );
        elements.extend(
            (model.splits.iter().enumerate())
                .filter(|(_, split)| split.source.vertex().as_ref().is_some_and(walked))
                .map(|(split, _)| graph::ElementId::Split(graph::SplitId(split))),
        );
        elements.extend(
            (model.joins.iter().enumerate())
                .filter(|(_, join)| join.target.vertex().is_some_and(|vertex| members.contains(&vertex)))
                .map(|(join, _)| graph::ElementId::Join(graph::JoinId(join))),
        );
    }
    elements.into_iter().collect()
}

/// Reports every element the mocking consumers would walk and give no meaning to.
pub fn unsupported(model: &graph::Model) -> graph::Diags {
    model.unsupported(&SCHEMA, &elements(model))
}

/// Lowers provider behavior graphs into shared mocking execution plans.
///
/// Membership is every step the entry leads to, and a calls edge makes its target a child span.
/// An agent lowers to one nested plan. A split that iterates becomes a repeat of its iterations,
/// a back edge becomes a repeat that runs again while its guard holds, and a join target
/// runs once for each emission of its join.
/// Both consumers enforce traversal limits, and a back edge without one stops at 10000 traversals.
/// One trace has one entry span, so back edge targets must be its descendants.
/// Authored error payloads are trace data, not failed runtime operations.
/// Expression errors abort generation. Mocking does not dispatch cancellable operations.
///
/// A failure is one validation diagnostic at the graph element it concerns, or at
/// the start of the source when no single element is responsible.
///
/// The functions are the implementations calls in the model refer to: the provider's
/// own, and those of any contributor it is joined with.
///
/// A step may read a field of a vertex a contributor walks. The contributor supplies
/// what that vertex's context holds, and each field read this way is computed once
/// for a trace.
pub fn lower(
    model: &graph::Model,
    functions: &'static [crate::mocking::Function],
    supplied: &Supplied,
) -> Result<execution::Model, graph::Diag> {
    if let Some(diag) = unsupported(model).into_iter().next() {
        return Err(diag);
    }
    lower_model(model, functions, supplied).map_err(Error::diag)
}

// whether a vertex is a graph that is a step: control that arrives starts its entries, and it follows its exits
fn scoped(graph: &graph::Model, vertex: graph::VertexId) -> bool {
    (graph.vertices[vertex.0].def.container()).is_some_and(|container| !container.composes())
}

// where control that arrives at a step starts: the step itself, or what the entries of a graph lead to
fn started(graph: &graph::Model, vertex: graph::VertexId) -> Vec<graph::VertexId> {
    if !scoped(graph, vertex) {
        return vec![vertex];
    }
    (graph.edges.iter())
        .filter(|edge| edge.source == graph::ElementId::Vertex(vertex) && edge.def.derives(graph::kinds::Entry))
        .filter_map(|edge| edge.target.vertex())
        .flat_map(|target| started(graph, target))
        .collect()
}

// a lowering failure, with the range of the graph element it concerns once one is known
pub(crate) struct Error {
    what: String,
    range: Option<graph::SrcRange>,
}

impl Error {
    /// The failure as one validation diagnostic, at the start of the source when no element is responsible.
    pub(crate) fn diag(self) -> graph::Diag {
        graph::Diag {
            when: graph::DiagPhase::Validation,
            what: self.what,
            r#where: self.range.unwrap_or(graph::SrcRange::new(0, 0)),
        }
    }
}

impl From<String> for Error {
    fn from(what: String) -> Self {
        Self { what, range: None }
    }
}

impl From<&str> for Error {
    fn from(what: &str) -> Self {
        what.to_owned().into()
    }
}

pub(crate) fn located(range: graph::SrcRange, what: impl Into<String>) -> Error {
    Error {
        what: what.into(),
        range: Some(range),
    }
}

pub(crate) trait At<T> {
    // names the element responsible for a failure unless a more specific one already has
    fn at(self, range: graph::SrcRange) -> Result<T, Error>;
}

impl<T, E: Into<Error>> At<T> for Result<T, E> {
    fn at(self, range: graph::SrcRange) -> Result<T, Error> {
        self.map_err(|error| {
            let mut error = error.into();
            error.range.get_or_insert(range);
            error
        })
    }
}

// What a graph holds besides its steps: a vertex of values written in a graph that no agent arrives at.
// It takes no step and emits nothing, and is read as written wherever it is read, as a walk beside the agent is.
fn held(model: &graph::Model, supplied: &Supplied) -> Supplied {
    let mut reached = HashSet::new();
    for (index, vertex) in model.vertices.iter().enumerate() {
        if vertex.def.detail::<Role>() == Some(&Role::Agent)
            && let Ok(Structure { members, .. }) = structure(model, graph::VertexId(index))
        {
            reached.extend(members);
        }
    }
    let mut all = supplied.clone();
    for (index, vertex) in model.vertices.iter().enumerate() {
        let id = graph::VertexId(index);
        if vertex.def.derives(graph::kinds::Vars)
            && model.containers.contains_key(&graph::ElementId::Vertex(id))
            && !reached.contains(&id)
            && !all.walks(id)
        {
            all.elements.push(graph::ElementId::Vertex(id));
        }
    }
    all
}

fn lower_model(
    model: &graph::Model,
    functions: &'static [crate::mocking::Function],
    supplied: &Supplied,
) -> Result<execution::Model, Error> {
    let scored = scored(model, functions, supplied)?;
    let model = &scored;
    systems(model)?;
    let supplied = &held(model, supplied);
    let mut result = execution::Model {
        ordered: true,
        functions,
        ..Default::default()
    };
    let mut agents = Vec::new();
    for (index, vertex) in model.vertices.iter().enumerate() {
        if vertex.def.detail::<Role>() != Some(&Role::Agent) {
            continue;
        }
        let agent = graph::VertexId(index);
        parameters(model, agent, &[]).at(vertex.range)?;
        let check = AgentCheck::new(model, agent, supplied, &mut result).at(vertex.range)?;
        agents.push(check.check().at(vertex.range)?);
    }
    for (index, vertex) in model.vertices.iter().enumerate() {
        if vertex.def.detail::<EventKind>() != Some(&EventKind::Scorer) {
            continue;
        }
        result.scorers.push(scorer(model, graph::VertexId(index), functions)?);
    }
    let mut outside: Vec<execution::System> = Vec::new();
    for index in 0..model.vertices.len() {
        let Some(held) = system(model, graph::VertexId(index)) else {
            continue;
        };
        let name = span_name(model, held)?;
        let tool = span_name(model, graph::VertexId(index))?;
        let described = (model.vertices[index].props.iter()).find_map(|id| {
            let binding = &model.bindings[id.0];
            match &binding.value {
                graph::Value::Str(text) if binding.path == ["description"] => Some((tool.clone(), text.clone())),
                _ => None,
            }
        });
        match outside.iter_mut().find(|known| known.name == name) {
            Some(known) => {
                known.tools.push(tool);
                known.described.extend(described);
            }
            None => outside.push(execution::System {
                name,
                tools: vec![tool],
                described: described.into_iter().collect(),
                held: (model.vertices[held.0].fields.iter())
                    .filter_map(|id| {
                        let binding = &model.bindings[id.0];
                        Some((binding.path.first()?.clone(), written(&binding.value)?))
                    })
                    .collect(),
            }),
        }
    }
    if !outside.is_empty() {
        result.add(execution::Systems(outside));
    }
    result.walked = std::sync::Arc::new(execution::Walked {
        graph: model.clone(),
        supplied: supplied.clone(),
        agents,
    });
    Ok(result)
}

// A scorer is given what it scores and nothing else, so what it reads from another vertex is written into it.
// That holds for a vertex whose value is the same wherever it is read: a statement, or a walk that draws nothing.
fn scored(model: &graph::Model, functions: &[crate::mocking::Function], supplied: &Supplied) -> Result<graph::Model, Error> {
    let mut scored = model.clone();
    for (index, vertex) in model.vertices.iter().enumerate() {
        if vertex.def.detail::<EventKind>() != Some(&EventKind::Scorer) {
            continue;
        }
        let mut written = Inlined {
            model,
            functions,
            supplied,
            scorer: graph::VertexId(index),
            reading: Vec::new(),
        };
        // Object children have their own bindings, including nested evidence.
        for binding in scored
            .bindings
            .iter_mut()
            .filter(|b| b.owner == graph::ElementId::Vertex(graph::VertexId(index)))
        {
            written.value(&mut binding.value, false).at(binding.range)?;
        }
    }
    Ok(scored)
}

struct Inlined<'a> {
    model: &'a graph::Model,
    functions: &'a [crate::mocking::Function],
    supplied: &'a Supplied,
    scorer: graph::VertexId,
    // the fields being written in, outermost first
    reading: Vec<graph::BindingId>,
}

impl Inlined<'_> {
    // the value of a field of another vertex, written out, or none when the field is the scorer's own
    fn field(&mut self, id: graph::BindingId) -> Result<Option<graph::Value>, Error> {
        let binding = &self.model.bindings[id.0];
        let graph::ElementId::Vertex(owner) = binding.owner else {
            return Ok(None);
        };
        if owner == self.scorer || self.model.vertices[owner.0].def.detail::<EventKind>().is_some() {
            return Ok(None);
        }
        if self.reading.contains(&id) {
            return Err(located(binding.range, "circular value propagation"));
        }
        self.reading.push(id);
        let mut value = binding.value.clone();
        let written = self.value(&mut value, true);
        self.reading.pop();
        written.map(|()| Some(value))
    }

    // `inside` says the value belongs to another vertex, where nothing may depend on a trace
    fn value(&mut self, value: &mut graph::Value, inside: bool) -> Result<(), Error> {
        use graph::Value as G;
        let fixed = "a scorer is given only what it scores, so what it reads from another vertex is the same in every trace: a statement, or a walk that draws nothing";
        match value {
            G::BindingRef(id, _) | G::FieldRef(id) => {
                if let Some(written) = self.field(*id)? {
                    *value = written;
                }
                return Ok(());
            }
            G::Template(template) => {
                for part in &mut template.parts {
                    if let graph::Part::BindingRef(id) = part
                        && let Some(written) = self.field(*id)?
                    {
                        *part = graph::Part::Dynamic(written);
                    }
                }
            }
            G::Context {
                owner: graph::ElementId::Vertex(vertex),
                path,
            } if inside => {
                if self.model.vertices[vertex.0].def.derives(graph::kinds::Vars)
                    && !self.supplied.walks(*vertex)
                    && matches!(
                        path.first().map(String::as_str),
                        Some("input" | "output" | "expected" | "metadata")
                    )
                {
                    *vertex = self.scorer;
                    return Ok(());
                }
                let Some(supplied) = path.first().and_then(|key| self.supplied.value(*vertex, key)) else {
                    return Err(fixed.into());
                };
                let mut written = supplied.clone();
                self.value(&mut written, true)?;
                let range = self.model.vertices[vertex.0].range;
                for key in &path[1..] {
                    written = G::Index {
                        target: Box::new(written),
                        index: Box::new(G::Str(key.clone())),
                        range,
                    };
                }
                *value = written;
                return Ok(());
            }
            G::Input { binding, .. } if inside => {
                let mut sources = self.model.edges.iter().filter_map(|edge| {
                    edge.wire
                        .as_ref()
                        .filter(|wire| wire.take == *binding)
                        .map(|wire| (edge, wire))
                });
                let Some((edge, wire)) = sources.next() else {
                    return Err("scorer preprocessing needs a connected input".into());
                };
                if sources.next().is_some() || !wire.arrivals.is_empty() || !edge.props.is_empty() {
                    return Err(located(
                        edge.range,
                        "scorer preprocessing needs one unconditional source per input",
                    ));
                }
                *value = self.field(wire.give)?.ok_or_else(|| located(edge.range, fixed))?;
                return Ok(());
            }
            // a condition that is already decided leaves only the branch it takes
            G::Cond { cond, then, otherwise } if inside => {
                self.value(cond, true)?;
                let nothing = |value: &G| matches!(value, G::Null);
                let decided = match &**cond {
                    G::Binary { op, lhs, rhs, .. } if nothing(lhs) && nothing(rhs) => match op {
                        graph::BinOp::Eq => Some(true),
                        graph::BinOp::Ne => Some(false),
                        _ => None,
                    },
                    G::Bool(decided) => Some(*decided),
                    _ => None,
                };
                if let Some(decided) = decided {
                    let mut taken = if decided { (**then).clone() } else { (**otherwise).clone() };
                    self.value(&mut taken, true)?;
                    *value = taken;
                    return Ok(());
                }
                self.value(then, true)?;
                return self.value(otherwise, true);
            }
            G::Func { func, .. } if inside => {
                let draws = match func {
                    graph::Func::Call { function, args, .. } => (self.functions.iter())
                        .find(|known| known.name == function)
                        .and_then(|known| known.python.as_ref())
                        .is_some_and(|helper| {
                            // a seeded helper draws for the trace it is called in
                            let handed = vec![crate::mocking::Known::Unknown; args.len()];
                            helper.seeded || helper.draws.is_some_and(|draws| draws(&handed))
                        }),
                    graph::Func::Choice(_)
                    | graph::Func::Weighted(_)
                    | graph::Func::Range(_)
                    | graph::Func::Normal { .. }
                    | graph::Func::Lognormal { .. }
                    | graph::Func::Exponential { .. }
                    | graph::Func::Pareto { .. }
                    | graph::Func::Beta { .. }
                    | graph::Func::Poisson { .. }
                    | graph::Func::Chance { .. }
                    | graph::Func::Uuid
                    | graph::Func::Hex { .. }
                    | graph::Func::Alphanum { .. }
                    | graph::Func::Sample { .. } => true,
                    _ => false,
                };
                if draws {
                    return Err(fixed.into());
                }
            }
            _ => {}
        }
        value
            .operands_mut()
            .into_iter()
            .try_for_each(|operand| self.value(operand, inside))
    }
}

pub(crate) fn field<'a>(graph: &'a graph::Model, vertex: graph::VertexId, name: &str) -> Option<&'a graph::Value> {
    graph.vertices[vertex.0].fields.iter().find_map(|id| {
        let binding = &graph.bindings[id.0];
        (binding.path == [name]).then_some(&binding.value)
    })
}

/// Resolve invocation defaults without changing the agent or its callers.
pub(crate) fn parameters(
    model: &graph::Model,
    agent: graph::VertexId,
    overrides: &[graph::VertexId],
) -> Result<(serde_json::Value, serde_json::Value), Error> {
    use serde_json::Value as Json;
    fn valid_key(key: &str) -> bool {
        !key.is_empty() && !matches!(key, "__proto__" | "constructor" | "prototype")
    }
    fn same_type(a: &Json, b: &Json) -> bool {
        match (a, b) {
            (Json::Number(_), Json::Number(_)) | (Json::String(_), Json::String(_)) | (Json::Bool(_), Json::Bool(_)) => true,
            (Json::Object(a), Json::Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(key, item)| valid_key(key) && b.get(key).is_some_and(|other| same_type(item, other)))
            }
            _ => false,
        }
    }
    // Resolve ordinary field references at every level. Prompt and model
    // ownership stays with the defining provider. Only constant data crosses.
    fn constant(model: &graph::Model, value: &graph::Value, remaining: usize) -> Option<Json> {
        let next = remaining.checked_sub(1)?;
        match resolved(model, value) {
            graph::Value::Object(obj) => Some(Json::Object(
                obj.elem
                    .iter()
                    .map(|f| Some((f.key.clone(), constant(model, &f.value, next)?)))
                    .collect::<Option<_>>()?,
            )),
            graph::Value::Array(array) => Some(Json::Array(
                array
                    .elem
                    .iter()
                    .map(|v| match v {
                        graph::ArrayElem::Item(v) => constant(model, v, next),
                        _ => None,
                    })
                    .collect::<Option<_>>()?,
            )),
            scalar => written(scalar),
        }
    }
    let object = |id, key: &str| -> Result<serde_json::Map<String, Json>, Error> {
        match field(model, id, key) {
            None => Ok(Default::default()),
            Some(value) => match constant(model, value, 128) {
                Some(Json::Object(values)) => Ok(values),
                _ => Err(format!("{key} needs a constant object").into()),
            },
        }
    };
    let mut values = object(agent, "parameters")?;
    let choices = object(agent, "choices")?;
    if values.is_empty() && field(model, agent, "parameters").is_some() {
        return Err("agent parameters need at least one default".into());
    }
    for (key, options) in &choices {
        let Some(default) = values.get(key) else {
            return Err(format!("unknown parameter {key}").into());
        };
        let Some(items) = options.as_array() else {
            return Err(format!("{key} choices need an array").into());
        };
        if !default.is_string()
            || !items.contains(default)
            || items
                .iter()
                .enumerate()
                .any(|(i, v)| !same_type(default, v) || items[..i].contains(v))
        {
            return Err(format!("{key} needs distinct string choices including its default").into());
        }
    }
    for (key, value) in &values {
        if !same_type(value, value) || !valid_key(key) {
            return Err(format!("invalid parameter {key}, use a named string, boolean, number or structured object").into());
        }
    }
    for id in overrides {
        for (key, value) in object(*id, "parameters")? {
            let default = values.get_mut(&key).ok_or_else(|| format!("unknown parameter {key}"))?;
            if !same_type(default, &value) || choices.get(&key).is_some_and(|c| !c.as_array().unwrap().contains(&value)) {
                return Err(format!("invalid value for parameter {key}").into());
            }
            *default = value;
        }
    }
    Ok((Json::Object(values), Json::Object(choices)))
}

// A value written out in full, with nothing in it to read or work out.
pub(crate) fn written(value: &graph::Value) -> Option<serde_json::Value> {
    use graph::Value;
    Some(match value {
        Value::Str(text) => text.clone().into(),
        Value::Num(graph::Number::Int(number)) => (*number).into(),
        Value::Num(graph::Number::Float(number)) => (*number).into(),
        Value::Bool(flag) => (*flag).into(),
        Value::Null => serde_json::Value::Null,
        Value::Array(array) => (array.elem.iter())
            .map(|item| match item {
                graph::ArrayElem::Item(item) => written(item),
                graph::ArrayElem::Spread(_) => None,
            })
            .collect::<Option<Vec<_>>>()?
            .into(),
        Value::Object(object) => serde_json::Value::Object(
            (object.elem.iter())
                .map(|field| Some((field.key.clone(), written(&field.value)?)))
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    })
}

/// The system a tool answers for, when it names one.
pub(crate) fn system(graph: &graph::Model, tool: graph::VertexId) -> Option<graph::VertexId> {
    let vertex = &graph.vertices[tool.0];
    if vertex.def.detail::<EventKind>() != Some(&EventKind::Tool) {
        return None;
    }
    let named = (vertex.props.iter()).find(|id| graph.bindings[id.0].path == ["system"])?;
    vertex_ref(graph, &graph.bindings[named.0].value).ok()
}

// A system is called through its tools and answers from its own graphs. What it holds is read by the
// edges that accept its calls, so the agent learns it only by asking. A step may read the state a
// graph of timers is in, since that is how the system behaves and not what it knows.
fn systems(graph: &graph::Model) -> Result<(), Error> {
    use graph::Value;
    fn reads<'a>(value: &'a Value, found: &mut Vec<(graph::VertexId, &'a [String])>) {
        if let Value::Context {
            owner: graph::ElementId::Vertex(owner),
            path,
        } = value
        {
            found.push((*owner, path));
        }
        for operand in value.operands() {
            reads(operand, found);
        }
    }
    let kept = |vertex: graph::VertexId| graph.vertices[vertex.0].def.detail::<super::kinds::System>().is_some();
    for (index, vertex) in graph.vertices.iter().enumerate() {
        let tool = graph::VertexId(index);
        if vertex.def.detail::<EventKind>() == Some(&EventKind::Tool)
            && let Some(named) = (vertex.props.iter()).find(|id| graph.bindings[id.0].path == ["system"])
        {
            let binding = &graph.bindings[named.0];
            let held = vertex_ref(graph, &binding.value).at(binding.range)?;
            if !kept(held) {
                return Err(located(binding.range, "the system of a tool is a `system` vertex"));
            }
        }
        if !kept(tool) {
            continue;
        }
        for id in &vertex.fields {
            let binding = &graph.bindings[id.0];
            if binding.path.len() == 1 && written(resolved(graph, &binding.value)).is_none() {
                return Err(located(
                    binding.range,
                    "what a system holds when a run starts is written out in full, with nothing read or drawn",
                ));
            }
        }
    }
    for binding in &graph.bindings {
        let mut found = Vec::new();
        reads(&binding.value, &mut found);
        for (system, path) in found {
            if !kept(system) {
                continue;
            }
            let Some(key) = path.first() else { continue };
            let Ok(layout) = graph.composition(system) else { continue };
            let member = (layout.members.iter()).find(|member| graph.vertices[member.graph.0].name.as_deref() == Some(key));
            // what the system offers a tool is written by the system's own edges, which read all it holds
            let offers =
                matches!(binding.path.as_slice(), [local, offers, ..] if local == "local" && offers == super::kinds::OFFERS);
            let own = offers && system_of(graph, binding.owner) == Some(system);
            let label = graph.label(system);
            match member {
                Some(member) if member.accepts.is_empty() => {
                    let Some(field) = path.get(1) else { continue };
                    for state in &member.states {
                        if !(graph.vertices[state.0].fields.iter()).any(|id| graph.bindings[id.0].path == [field.as_str()]) {
                            let what = format!(
                                "`{label}.{key}.{field}` is read whatever state `{key}` is in, so every state of it states `{field}`, and `{}` does not",
                                graph.label(*state)
                            );
                            return Err(located(graph.vertices[state.0].range, what));
                        }
                    }
                }
                _ if own => {}
                _ => {
                    let what = format!(
                        "what `{label}` holds is read by the edges that accept its calls, so a step reads only the state of one of its timing graphs, as in `{label}.health.latency`"
                    );
                    return Err(located(binding.range, what));
                }
            }
        }
    }
    Ok(())
}

// the system that answers the tool an element is, when it is one
fn system_of(graph: &graph::Model, element: graph::ElementId) -> Option<graph::VertexId> {
    system(graph, element.vertex()?)
}

pub(crate) fn resolved<'a>(graph: &'a graph::Model, mut value: &'a graph::Value) -> &'a graph::Value {
    for _ in 0..=graph.bindings.len() {
        let graph::Value::BindingRef(id, _) = value else {
            return value;
        };
        value = &graph.bindings[id.0].value;
    }
    value
}

/// What a kind is to the provider that declares it, under the name authors know it by.
pub(crate) trait Named: PartialEq + Send + Sync + 'static {
    fn name(&self) -> &'static str;
}

/// The vertex a value refers to.
pub(crate) fn vertex_ref(graph: &graph::Model, value: &graph::Value) -> Result<graph::VertexId, Error> {
    let graph::Value::GraphRef { ref_id, .. } = resolved(graph, value) else {
        return Err("expected a vertex reference".into());
    };
    let graph::ElementId::Vertex(vertex) = graph.refs[ref_id.0].target else {
        return Err("expected a vertex reference".into());
    };
    Ok(vertex)
}

/// The vertex a value refers to, which is of the kind a provider gave a role.
pub(crate) fn vertex_of<R: Named>(graph: &graph::Model, value: &graph::Value, role: R) -> Result<graph::VertexId, Error> {
    let vertex = vertex_ref(graph, value)?;
    if graph.vertices[vertex.0].def.detail::<R>() != Some(&role) {
        return Err(format!("expected a {} vertex", role.name()).into());
    }
    Ok(vertex)
}

/// The vertices an array refers to, each read by `read`.
pub(crate) fn vertex_refs(
    graph: &graph::Model,
    value: &graph::Value,
    read: impl Fn(&graph::Value) -> Result<graph::VertexId, Error>,
) -> Result<Vec<graph::VertexId>, Error> {
    let graph::Value::Array(array) = resolved(graph, value) else {
        return Err("expected an array of vertex references".into());
    };
    array
        .elem
        .iter()
        .map(|item| match item {
            graph::ArrayElem::Item(value) => read(value),
            _ => Err("resource references must be explicit array entries".into()),
        })
        .collect()
}

pub(crate) fn vertex_name(graph: &graph::Model, vertex: graph::VertexId) -> Result<String, Error> {
    for id in &graph.vertices[vertex.0].props {
        if graph.bindings[id.0].path == ["name"] {
            if let graph::Value::Str(name) = &graph.bindings[id.0].value {
                return Ok(name.clone());
            }
            return Err(located(graph.bindings[id.0].range, "resource names must be constant strings"));
        }
    }
    graph.vertices[vertex.0]
        .name
        .clone()
        .ok_or_else(|| located(graph.vertices[vertex.0].range, "provider resources must have names"))
}

// The step a resource names: an agent's entry, or a span an agent always arrives at.
// The flag says whether it is an entry, which stands for the whole trace.
pub(crate) fn task(
    graph: &graph::Model,
    vertex: graph::VertexId,
    agents: &[execution::WalkedAgent],
) -> Result<(graph::VertexId, bool), Error> {
    if graph.vertices[vertex.0].def.detail::<Role>() == Some(&Role::Agent) {
        return (agents.iter())
            .find(|agent| agent.vertex == vertex)
            .map(|agent| (agent.entry, true))
            .ok_or_else(|| located(graph.vertices[vertex.0].range, "agent has no entrypoint"));
    }
    for agent in agents {
        if agent.entry == vertex {
            return Ok((vertex, true));
        }
        if fixed(graph, &agent.plan, vertex).is_some() {
            return Ok((vertex, false));
        }
    }
    Err(located(
        graph.vertices[vertex.0].range,
        "resource task must reference a statically reachable emitted span",
    ))
}

/// The spans a step runs inside below the entry of a plan, outermost first and ending with the step.
///
/// It is empty for the entry. There is none when the agent does not arrive at the
/// step once in every trace: a guard, a pick, a iteration or a join decides it, or
/// a composition holds it. A graph that is a step adds nothing to the path.
pub(crate) fn fixed(
    graph: &graph::Model,
    plan: &graph::walking::Plan,
    vertex: graph::VertexId,
) -> Option<Vec<graph::VertexId>> {
    use graph::walking::{Enabling, Part, Routing};
    // a step that emits a span of its own, which a scorer and a holder of values do not
    let emits = |vertex: graph::VertexId| crate::mocking::data::span_kind(graph, vertex).is_some();
    fn find(
        graph: &graph::Model,
        plan: &graph::walking::Plan,
        parts: &[Part],
        vertex: graph::VertexId,
        path: &mut Vec<graph::VertexId>,
        emits: &dyn Fn(graph::VertexId) -> bool,
    ) -> bool {
        for part in parts {
            let found = match part {
                Part::Step(step) => {
                    let graph::ElementId::Vertex(at) = step.element else {
                        continue;
                    };
                    if !emits(at) {
                        // a graph that is a step emits nothing, and what it holds runs where it stands
                        if scoped(graph, at)
                            && (step.inside.as_ref())
                                .is_some_and(|inside| find(graph, plan, &inside.parts, vertex, path, emits))
                        {
                            return true;
                        }
                        continue;
                    }
                    path.push(at);
                    let found = at == vertex
                        || (step.inside.as_ref()).is_some_and(|inside| find(graph, plan, &inside.parts, vertex, path, emits));
                    if !found {
                        path.pop();
                    }
                    found
                }
                Part::Scope(scope) => find(graph, plan, &scope.parts, vertex, path, emits),
                // a branch with no guard is always taken
                Part::Split(choice) if !matches!(choice.routing, Routing::OneOf(_)) => choice.branches.iter().any(|branch| {
                    let conditional = (branch.edges.iter())
                        .any(|edge| (graph.edges[edge.0].props.iter()).any(|id| graph.bindings[id.0].path == ["guard"]));
                    !conditional && find(graph, plan, &branch.parts, vertex, path, emits)
                }),
                // a fold goes on once whatever arrives
                Part::Join(gate) if !gate.repeats(plan) && matches!(gate.enabled.rule, Enabling::Fold { .. }) => {
                    find(graph, plan, &gate.parts, vertex, path, emits)
                }
                _ => false,
            };
            if found {
                return true;
            }
        }
        false
    }
    let mut path = Vec::new();
    find(graph, plan, &plan.root.parts, vertex, &mut path, &emits).then(|| path.split_off(1))
}

// One scorer, read from its vertex. Its expressions stay as the language holds them.
fn scorer(
    model: &graph::Model,
    id: graph::VertexId,
    functions: &[crate::mocking::Function],
) -> Result<execution::Scorer, Error> {
    let vertex = &model.vertices[id.0];
    let binding = |name: &str| (vertex.fields.iter().copied()).find(|field| model.bindings[field.0].path == [name]);
    let mut called = Called {
        graph: model,
        vertex: id,
        functions,
        reading: vec![],
        scorer: true,
        agents: &[],
    };
    let kind = if let Some(judge) = binding("judge") {
        if binding("score").is_some() || binding("steps").is_some() {
            return Err(located(vertex.range, "a scorer must select expressions or a judge"));
        }
        called.binding(judge)?;
        let judge_range = model.bindings[judge.0].range;
        let graph::Value::Object(judge) = resolved(model, &model.bindings[judge.0].value) else {
            return Err(located(judge_range, "judge must be an object"));
        };
        let field = |key: &str| {
            (judge.elem.iter())
                .find(|field| field.key == key)
                .map(|field| resolved(model, &field.value))
                .ok_or_else(|| located(judge_range, format!("judge needs {key}")))
        };
        let graph::Value::Str(name) = field("model")? else {
            return Err(located(judge_range, "judge model must be a string"));
        };
        let prompt = field("prompt")?.clone();
        let graph::Value::Object(options) = field("options")? else {
            return Err(located(judge_range, "judge options must be an object"));
        };
        let options = (options.elem.iter())
            .map(|field| {
                let score = match resolved(model, &field.value) {
                    graph::Value::Num(graph::Number::Int(n)) => *n as f64,
                    graph::Value::Num(graph::Number::Float(n)) => *n,
                    _ => return Err(located(judge_range, "judge scores must be constants")),
                };
                if !(0.0..=1.0).contains(&score) {
                    return Err(located(judge_range, "judge scores must be between zero and one"));
                }
                Ok(execution::JudgeOption {
                    label: field.key.clone(),
                    score,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        if options.is_empty() {
            return Err(located(judge_range, "judge needs at least one option"));
        }
        execution::ScorerKind::Judge {
            model: name.clone(),
            prompt,
            options,
        }
    } else {
        let score = binding("score")
            .ok_or("scorer needs a score or judge field")
            .at(vertex.range)?;
        called.binding(score)?;
        // Inline metadata may refer to the surrounding trace. AgentCheck validates it
        // in that scope. Standalone scorers have only the invocation context.
        if !model.edges.iter().any(|edge| edge.target == graph::ElementId::Vertex(id)) {
            for field in ["reason", "evidence"].into_iter().filter_map(binding) {
                called.binding(field)?;
            }
        }
        let steps = binding("steps");
        if let Some(steps) = steps {
            called.binding(steps)?;
        }
        execution::ScorerKind::Code {
            score: model.bindings[score.0].value.clone(),
            steps: scorer_steps(model, steps.map(|id| &model.bindings[id.0].value)).at(vertex.range)?,
        }
    };
    let mut lang = None;
    let mut file = None;
    for prop in &vertex.props {
        let binding = &model.bindings[prop.0];
        match binding.path[0].as_str() {
            "lang" => {
                lang = Some(match &binding.value {
                    graph::Value::Str(value) if value == "python" => execution::ScorerLang::Python,
                    graph::Value::Str(value) if value == "typescript" => execution::ScorerLang::Typescript,
                    _ => return Err(located(binding.range, "scorer lang must be python or typescript")),
                })
            }
            "file" => match &binding.value {
                graph::Value::Str(value) => file = Some(value.clone()),
                _ => return Err(located(binding.range, "scorer file must be a constant string")),
            },
            _ => {}
        }
    }
    Ok(execution::Scorer {
        vertex: id,
        name: span_name(model, id)?,
        lang,
        file,
        kind,
    })
}

// the name a span is emitted under, which the language of mocking asks to be written out
fn span_name(graph: &graph::Model, vertex: graph::VertexId) -> Result<String, Error> {
    crate::mocking::data::span_name(graph, vertex)
        .map_err(|range| located(range, "mocking span names must be constant strings"))
}

// A scorer's steps, by the keys of each. The expressions stay as written.
fn scorer_steps(graph: &graph::Model, value: Option<&graph::Value>) -> Result<Vec<execution::ScorerStep>, Error> {
    let Some(value) = value else {
        return Ok(vec![]);
    };
    let graph::Value::Array(array) = resolved(graph, value) else {
        return Err("scorer steps must be an array".into());
    };
    (array.elem.iter())
        .map(|item| {
            let graph::ArrayElem::Item(item) = item else {
                return Err("scorer steps must be objects".into());
            };
            let graph::Value::Object(object) = resolved(graph, item) else {
                return Err("scorer steps must be objects".into());
            };
            let mut fields: HashMap<_, _> = (object.elem.iter()).map(|field| (field.key.as_str(), &field.value)).collect();
            let steps = scorer_steps(graph, fields.remove("steps"))?;
            if fields.contains_key("repeat") {
                return Err("use instances for a counted scorer step".into());
            }
            if fields.contains_key("when") {
                return Err("use guard for a conditional scorer step".into());
            }
            if let Some(count) = fields.remove("instances") {
                if !fields.is_empty() {
                    return Err("counted scorer steps accept only instances and steps".into());
                }
                Ok(execution::ScorerStep::Instances {
                    count: count.clone(),
                    steps,
                })
            } else {
                let cond = fields.remove("guard").ok_or("scorer step needs guard or instances")?.clone();
                let score = fields.remove("score").cloned();
                if !fields.is_empty() {
                    return Err("conditional steps accept only guard, score and steps".into());
                }
                Ok(execution::ScorerStep::Guarded(execution::Guarded { cond, score, steps }))
            }
        })
        .collect()
}

// What a vertex that no agent arrives at may read. A scorer that is called reads its arguments,
// through context, and its own fields. A case reads its own fields and what the steps of an agent hold, as written.
// Anything else is refused here, where the element responsible can be named.
pub(crate) struct Called<'a> {
    graph: &'a graph::Model,
    vertex: graph::VertexId,
    functions: &'a [crate::mocking::Function],
    // the fields being read, outermost first
    reading: Vec<graph::BindingId>,
    // whether the vertex is a scorer, which is given arguments and reads no other element
    scorer: bool,
    // the agents whose steps a vertex that is not a scorer may read
    agents: &'a [execution::WalkedAgent],
}

impl<'a> Called<'a> {
    /// What a vertex that is no scorer calls, which may read the steps of the agents.
    pub(crate) fn of(
        graph: &'a graph::Model,
        vertex: graph::VertexId,
        functions: &'a [crate::mocking::Function],
        agents: &'a [execution::WalkedAgent],
    ) -> Self {
        Self {
            graph,
            vertex,
            functions,
            reading: vec![],
            scorer: false,
            agents,
        }
    }

    fn binding(&mut self, id: graph::BindingId) -> Result<(), Error> {
        let range = self.graph.bindings[id.0].range;
        if self.reading.contains(&id) {
            return Err(located(range, "circular value propagation"));
        }
        self.reading.push(id);
        let checked = self.value(&self.graph.bindings[id.0].value);
        self.reading.pop();
        checked.at(range)
    }

    fn read(&mut self, id: graph::BindingId) -> Result<(), Error> {
        if self.graph.bindings[id.0].owner == graph::ElementId::Vertex(self.vertex) {
            return self.binding(id);
        }
        if self.scorer {
            return Err("callable scorers read external values through context".into());
        }
        // what a step of one agent holds is read as written, and that agent answers for it
        if let graph::ElementId::Vertex(vertex) = self.graph.bindings[id.0].owner {
            let step = graph::ElementId::Vertex(vertex);
            let owners = (self.agents.iter())
                .filter(|agent| agent.plan.steps().iter().any(|found| found.element == step))
                .count();
            if owners != 1 {
                let named = match &self.graph.vertices[vertex.0].name {
                    Some(name) => format!("`{name}`"),
                    None => "this vertex".to_owned(),
                };
                return Err(if owners == 0 {
                    format!(
                        "{named} is read here and is on no agent's path, put it on the path before the step that reads it or under a walk beside the agent"
                    )
                } else {
                    format!("{named} is on the path of more than one agent, and a read from outside a path needs one")
                }
                .into());
            }
        }
        Ok(())
    }

    pub(crate) fn value(&mut self, value: &graph::Value) -> Result<(), Error> {
        use graph::Value as G;
        match value {
            G::Context {
                owner: graph::ElementId::Join(_),
                path,
            } if matches!(path.first().map(String::as_str), Some("accumulator" | "arrival")) => return Ok(()),
            G::Context {
                owner: graph::ElementId::Edge(_),
                path,
            } if (path == &["prior_occurrences"] || path == &["current_value"]) => return Ok(()),
            G::Context { owner, path } => {
                // what a system holds and what it told a tool are kept by the run
                let kept =
                    |vertex: &graph::VertexId| self.graph.vertices[vertex.0].def.detail::<super::kinds::System>().is_some();
                if owner.vertex().as_ref().is_some_and(kept) {
                    return Ok(());
                }
                return match path.first().map(String::as_str) {
                    None => Err("scorer context needs a field".into()),
                    Some(super::kinds::SERVED) => Ok(()),
                    Some("parent") => Err("`context.parent` is supplied to the provider and cannot be read by a field".into()),
                    Some("history") => Err("history requires a repetition group".into()),
                    // the language keeps the actions of a composition, as it keeps history
                    Some("actions") => Ok(()),
                    Some("arrivals") => Err("context.arrivals requires a join target".into()),
                    Some("accumulator") => Err("context.accumulator requires a reduce join target".into()),
                    Some("input" | "output" | "expected" | "metadata" | "index" | "count" | "item" | "trace_index")
                        if self.scorer =>
                    {
                        Ok(())
                    }
                    Some(key) => Err(format!("unsupported mocking context field {key:?}").into()),
                };
            }
            G::Input { .. } => return Err("upstream field has no data edge".into()),
            G::DefinitionRef { .. } | G::GraphRef { .. } | G::FieldRef(_) => {
                return Err("graph identities and context values are not supported by agent mocking yet".into());
            }
            G::BindingRef(id, _) => return self.read(*id),
            G::Template(template) => {
                for part in &template.parts {
                    match part {
                        graph::Part::Lit(_) => {}
                        graph::Part::BindingRef(id) => self.read(*id)?,
                        graph::Part::Dynamic(value) => self.value(value)?,
                    }
                }
                return Ok(());
            }
            // a condition that is already decided leaves only the branch it takes
            G::Cond { cond, then, otherwise } => {
                self.value(cond)?;
                return match crate::mocking::code::lowering::scoring::decided(self.graph, cond) {
                    Some(true) => self.value(then),
                    Some(false) => self.value(otherwise),
                    None => self.value(then).and_then(|()| self.value(otherwise)),
                };
            }
            G::Func {
                func: graph::Func::Call { function, .. },
                ..
            } if !self.functions.iter().any(|known| known.name == function) => {
                return Err(format!("function `{function}` has no implementation").into());
            }
            _ => {}
        }
        value.operands().into_iter().try_for_each(|operand| self.value(operand))
    }
}

/// An agent's members and the parent of each member below the entry.
struct Structure {
    members: HashSet<graph::VertexId>,
    parents: HashMap<graph::VertexId, graph::VertexId>,
}

// membership and parenting are derived from the edges the entry leads to
fn structure(graph: &graph::Model, agent: graph::VertexId) -> Result<Structure, Error> {
    let named = |vertex: graph::VertexId| match &graph.vertices[vertex.0].name {
        Some(name) => format!("`{name}`"),
        None => "this step".to_owned(),
    };
    for edge in graph
        .edges
        .iter()
        .filter(|edge| edge.source == graph::ElementId::Vertex(agent))
    {
        if edge.def.detail::<graph::Membership>() == Some(&graph::Membership::Contains) {
            return Err(located(
                edge.range,
                "agent membership comes from the entry edge, remove this `contains` edge",
            ));
        }
        if edge.def.call().is_some() {
            return Err(located(
                edge.range,
                "an agent emits no span, enter its first step with a `control` edge",
            ));
        }
    }
    let check_delivery = |edge: &graph::Edge| {
        if edge.def.control().is_some() && matches!(edge.target, graph::ElementId::Edge(_) | graph::ElementId::Connection(_, _))
        {
            return Err(located(
                edge.range,
                "mocking requires a control edge to reach a span directly",
            ));
        }
        Ok(())
    };
    for edge in graph
        .edges
        .iter()
        .filter(|edge| edge.source == graph::ElementId::Vertex(agent))
    {
        check_delivery(edge)?;
    }
    // an agent that enters a graph starts at the step the graph's entry leads to
    let mut entries = Vec::new();
    // the graphs the agent enters on the way, which emit no span and so have no parent
    let mut entered = HashSet::new();
    let mut reached: Vec<_> = (graph.edges.iter())
        .filter(|edge| edge.source == graph::ElementId::Vertex(agent) && edge.def.control().is_some())
        .filter_map(|edge| edge.target.vertex())
        .rev()
        .collect();
    while let Some(vertex) = reached.pop() {
        if !scoped(graph, vertex) {
            entries.push(vertex);
        } else if entered.insert(vertex) {
            reached.extend(
                (graph.edges.iter())
                    .filter(|edge| edge.source == graph::ElementId::Vertex(vertex) && edge.def.derives(graph::kinds::Entry))
                    .filter_map(|edge| edge.target.vertex())
                    .rev(),
            );
        }
    }
    for vertex in &entered {
        let after = |edge: &&graph::Edge| {
            edge.source == graph::ElementId::Vertex(*vertex)
                && edge.def.control().is_some()
                && !edge.def.derives(graph::kinds::Entry)
        };
        if let Some(edge) = graph.edges.iter().find(after) {
            return Err(located(
                edge.range,
                format!(
                    "nothing follows {}, the first step of a graph the agent enters is the whole run, so write this under that step",
                    named(*vertex)
                ),
            ));
        }
    }
    // members are the vertices the entry leads to along control edges and through joins
    let mut members = HashSet::new();
    let mut pending = entries.clone();
    // the states of the members of a composition, each under its composition
    let mut composed = HashMap::new();
    while let Some(vertex) = pending.pop() {
        if !members.insert(vertex) {
            continue;
        }
        if graph.composes(vertex) {
            let layout = graph.composition(vertex).map_err(|diags| match diags.into_iter().next() {
                Some(diag) => located(diag.r#where, diag.what),
                None => "this composition cannot be laid out".into(),
            })?;
            for state in layout.members.iter().flat_map(|member| &member.states) {
                composed.insert(*state, vertex);
                pending.push(*state);
            }
        }
        for edge in graph
            .edges
            .iter()
            .filter(|edge| edge.source == graph::ElementId::Vertex(vertex) && edge.def.control().is_some())
        {
            check_delivery(edge)?;
            // an exit of a member of a composition leads back to the member, which is no step,
            // and so does the exit of a graph the agent entered, whose first step is the root span
            pending.extend(
                (edge.target.vertex()).filter(|target| graph.composition_of(*target).is_none() && !entered.contains(target)),
            );
        }
        for join in graph.joins.iter().filter(|join| {
            join.inputs
                .iter()
                .any(|input| graph.edges[input.0].source == graph::ElementId::Vertex(vertex))
        }) {
            pending.push(
                join.target
                    .vertex()
                    .ok_or("mocking requires a join to deliver directly to a span")
                    .at(join.range)?,
            );
        }
    }
    // a member's parent is the source of the calls edge that supplies its parent key
    let mut parents = HashMap::new();
    for index in 0..graph.vertices.len() {
        let vertex = graph::VertexId(index);
        // an edge back to the entry is a cycle, which each lowering reports itself
        if !members.contains(&vertex) || entries.contains(&vertex) {
            continue;
        }
        let sources: BTreeSet<_> = (graph.context.get(index).into_iter().flatten())
            .filter(|supply| supply.key == "parent")
            .flat_map(|supply| &supply.suppliers)
            .filter_map(|supplier| match supplier {
                graph::ElementId::Edge(edge) => graph.edges[edge.0].source.vertex(),
                _ => None,
            })
            .filter(|source| members.contains(source))
            .collect();
        let sources: Vec<_> = sources.into_iter().collect();
        match sources.as_slice() {
            [] => {
                // a state, or a member its exit leads back to, sits under its composition
                if let Some(composition) = composed.get(&vertex).copied().or_else(|| graph.composition_of(vertex)) {
                    parents.insert(vertex, composition);
                }
            }
            [parent] => {
                parents.insert(vertex, *parent);
            }
            [first, second, ..] => {
                if let Some(join) = graph
                    .joins
                    .iter()
                    .find(|join| join.target == graph::ElementId::Vertex(vertex))
                {
                    let inputs: Option<Vec<_>> = (join.inputs.iter())
                        .map(|input| graph.edges[input.0].name.as_ref().map(|name| format!("`{name}`")))
                        .collect();
                    let inputs = match inputs {
                        Some(names) if names.len() > 1 => {
                            format!(" {} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1])
                        }
                        _ => String::new(),
                    };
                    return Err(located(
                        join.range,
                        format!("join inputs{inputs} give {} different parent spans", named(vertex)),
                    ));
                }
                return Err(located(
                    graph.vertices[index].range,
                    format!(
                        "{} is reached under different parent spans, {} and {}",
                        named(vertex),
                        named(*first),
                        named(*second)
                    ),
                ));
            }
        }
    }
    // without a calls edge out of the entry, its first step would be a second root
    if let [entry] = entries.as_slice() {
        let missing = |vertex: &graph::VertexId| vertex != entry && !parents.contains_key(vertex) && !entered.contains(vertex);
        if let Some(edge) = (graph.edges.iter()).find(|edge| {
            edge.source == graph::ElementId::Vertex(*entry)
                && edge.def.control().is_some()
                && edge.target.vertex().is_some_and(|vertex| missing(&vertex))
        }) {
            return Err(located(
                edge.range,
                format!(
                    "{} has no parent span, go down from {} with a `calls` edge, or indent this line under the step it follows",
                    named(edge.target.vertex_end()),
                    named(*entry)
                ),
            ));
        }
        if let Some(vertex) = (0..graph.vertices.len())
            .map(graph::VertexId)
            .find(|vertex| members.contains(vertex) && missing(vertex))
        {
            return Err(located(
                graph.vertices[vertex.0].range,
                format!("{} has no parent span", named(vertex)),
            ));
        }
    }
    Ok(Structure { members, parents })
}

// steps that run more than once inside their parent span
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Group {
    // the iterations of an each split
    Round(usize),
    // the iterations of a back edge, named by the step it returns to
    Loop(graph::VertexId),
    // the emissions of a join, named by its index
    Emit(usize),
}

// where a scoped value is evaluated: once for a span, or once for each iteration of a group
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scope {
    Span(graph::VertexId),
    Group(Group),
}

// where a route through the plan ends
#[derive(Clone, Copy)]
enum End {
    Span,
    Guard,
    Iteration(Group),
}

// a back edge and the step it leaves
struct LoopBack {
    edge: graph::EdgeId,
    source: graph::VertexId,
}

// What the plan of an agent says of each step: where it sits, and what decides whether and how often it runs.
#[derive(Default)]
struct Layout {
    // the steps in the order of the plan
    order: Vec<graph::VertexId>,
    // for each step, the step it runs inside
    parents: HashMap<graph::VertexId, graph::VertexId>,
    // for each step, the groups it runs in inside its parent, widest first
    groups: HashMap<graph::VertexId, Vec<Group>>,
    // for each step, every guard on the way to it from the entry
    guards: HashMap<graph::VertexId, Vec<graph::BindingId>>,
    // for each step, every branch of a weighted split on the way to it
    picks: HashMap<graph::VertexId, Vec<(usize, usize)>>,
    // for each step, the joins that go on once at most and that it waits for inside its parent, outermost first
    gates: HashMap<graph::VertexId, Vec<usize>>,
}

// where a walk of the plan is: what a step met here inherits
#[derive(Clone, Default)]
struct Reached {
    parent: Option<graph::VertexId>,
    groups: Vec<Group>,
    guards: Vec<graph::BindingId>,
    picks: Vec<(usize, usize)>,
    gates: Vec<usize>,
}

impl Layout {
    fn of(graph: &graph::Model, plan: &graph::walking::Plan) -> Self {
        let mut layout = Layout::default();
        layout.parts(graph, plan, &plan.root.parts, &Reached::default());
        layout
    }

    fn parts(&mut self, graph: &graph::Model, plan: &graph::walking::Plan, parts: &[graph::walking::Part], at: &Reached) {
        use graph::walking::{Part, Routing};
        for part in parts {
            match part {
                Part::Step(step) => {
                    let graph::ElementId::Vertex(vertex) = step.element else {
                        continue;
                    };
                    // a step the plan reaches twice keeps the first place, and the lowering refuses it
                    if !self.order.contains(&vertex) {
                        self.order.push(vertex);
                        if let Some(parent) = at.parent {
                            self.parents.insert(vertex, parent);
                        }
                        self.groups.insert(vertex, at.groups.clone());
                        self.guards.insert(vertex, at.guards.clone());
                        self.picks.insert(vertex, at.picks.clone());
                        self.gates.insert(vertex, at.gates.clone());
                    }
                    if let Some(inside) = &step.inside {
                        let within = Reached {
                            parent: Some(vertex),
                            groups: Vec::new(),
                            gates: Vec::new(),
                            ..at.clone()
                        };
                        self.parts(graph, plan, &inside.parts, &within);
                    }
                }
                Part::Scope(scope) => self.parts(graph, plan, &scope.parts, at),
                Part::Split(choice) => {
                    for (index, branch) in choice.branches.iter().enumerate() {
                        let mut within = at.clone();
                        for edge in &branch.edges {
                            let conditions =
                                (graph.edges[edge.0].props.iter().copied()).filter(|id| graph.bindings[id.0].path == ["guard"]);
                            within.guards.extend(conditions);
                        }
                        if let (Routing::OneOf(_), graph::ElementId::Split(split)) = (&choice.routing, choice.by) {
                            within.picks.push((split.0, choice.routing_index(index)));
                        }
                        self.parts(graph, plan, &branch.parts, &within);
                    }
                }
                Part::Loop(part) => {
                    let mut within = at.clone();
                    if let graph::ElementId::Vertex(header) = part.header {
                        within.groups.push(Group::Loop(header));
                    }
                    self.parts(graph, plan, &part.parts, &within);
                }
                Part::Instances(part) => {
                    let mut within = at.clone();
                    if let graph::ElementId::Split(split) = part.by {
                        within.groups.push(Group::Round(split.0));
                    }
                    self.parts(graph, plan, &part.parts, &within);
                }
                Part::Join(gate) => {
                    let mut within = at.clone();
                    if gate.repeats(plan) {
                        within.groups.push(Group::Emit(gate.join.0));
                    } else {
                        within.gates.push(gate.join.0);
                    }
                    self.parts(graph, plan, &gate.parts, &within);
                }
                _ => {}
            }
        }
    }
}

const SPREAD_TAG: &str = "tags are listed one by one, a spread is not supported";

// Only these distinctions affect which fields mocking accepts.
#[derive(Clone, Copy)]
enum Written {
    Text,
    Number,
    Bool(bool),
    Null,
    Array(Option<&'static str>),
    Object,
    Payload,
    Computed,
}

impl Written {
    fn null(self) -> Option<bool> {
        match self {
            Self::Null => Some(true),
            Self::Computed | Self::Payload => None,
            _ => Some(false),
        }
    }
}

struct AgentCheck<'a> {
    // what the plan of the agent says of each step
    plan: graph::walking::Plan,
    layout: Layout,
    graph: &'a graph::Model,
    agent: graph::VertexId,
    root: graph::VertexId,
    order: Vec<graph::VertexId>,
    guards: HashMap<graph::VertexId, Vec<graph::BindingId>>,
    parents: HashMap<graph::VertexId, graph::VertexId>,
    inputs: HashMap<graph::BindingId, graph::BindingId>,
    // values fed along a back edge, by the field they supply
    carried: HashMap<graph::BindingId, graph::BindingId>,
    // back edges by the step they return to
    loops: HashMap<graph::VertexId, LoopBack>,
    building: Vec<graph::BindingId>,
    across: Vec<Group>,
    bare_arrival: bool,
    // the groups a value is read in, when that is not where the value being built is declared
    readers: Vec<Vec<Group>>,
    // what contributors built beside the agent, and the fields of it the agent reads
    beside: &'a Supplied,
    read_beside: BTreeSet<graph::BindingId>,
    result: &'a mut execution::Model,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EmissionKind {
    Merge,
    First,
    Accumulate,
    Partial,
    Reduce,
}

// how a join combines what arrives, the capability check admits no other join
fn emission_kind(graph: &graph::Model, join: &graph::Join) -> EmissionKind {
    use graph::walking::Enabling;
    match join.enabling(graph).rule {
        Enabling::Each => EmissionKind::Merge,
        Enabling::First => EmissionKind::First,
        Enabling::Count(_) => EmissionKind::Partial,
        Enabling::Fold { .. } => EmissionKind::Reduce,
        _ => EmissionKind::Accumulate,
    }
}

impl<'a> AgentCheck<'a> {
    fn new(
        graph: &'a graph::Model,
        agent: graph::VertexId,
        beside: &'a Supplied,
        result: &'a mut execution::Model,
    ) -> Result<Self, Error> {
        let Structure { members, parents } = structure(graph, agent)?;
        let plan =
            graph::walking::unfold(graph, graph::ElementId::Vertex(agent)).map_err(|diags| match diags.into_iter().next() {
                Some(diag) => located(diag.r#where, diag.what),
                None => "this agent cannot be laid out as a plan".into(),
            })?;
        if members.is_empty() {
            return Err("agent needs one next entry edge".into());
        }
        let iterates = |split: &graph::Split| split.instances(graph).is_some();
        for split in &graph.splits {
            if split.source != graph::ElementId::Vertex(agent)
                && !split.source.vertex().is_some_and(|vertex| members.contains(&vertex))
            {
                continue;
            }
            if split.source == graph::ElementId::Vertex(agent)
                && matches!(split.routing(graph), graph::walking::Routing::OneOf(_))
            {
                return Err(located(
                    split.range,
                    "agent entry must be unconditional, not a weighted selection",
                ));
            }
            if !iterates(split) && !split.props.is_empty() {
                return Err(located(
                    split.range,
                    format!(
                        "split kind {:?} or its configuration is not supported by mocking yet",
                        split.kind
                    ),
                ));
            }
        }
        let weighted = |edge: &graph::Edge| {
            edge.split
                .is_some_and(|split| matches!(graph.splits[split.0].routing(graph), graph::walking::Routing::OneOf(_)))
        };
        let mut next: HashMap<graph::VertexId, Vec<(graph::VertexId, Vec<graph::BindingId>)>> = HashMap::new();
        let mut inputs = HashMap::new();
        let mut carried = HashMap::new();
        let mut loops: HashMap<graph::VertexId, LoopBack> = HashMap::new();
        for (index, edge) in graph.edges.iter().enumerate() {
            if edge.source != graph::ElementId::Vertex(agent)
                && !edge.source.vertex().is_some_and(|vertex| members.contains(&vertex))
            {
                continue;
            }
            if edge.direction != graph::Direction::Directed {
                return Err(located(edge.range, "mocking requires directed paths"));
            }
            if let graph::ElementId::Join(id) = edge.target {
                if !graph.joins[id.0]
                    .target
                    .vertex()
                    .is_some_and(|vertex| members.contains(&vertex))
                {
                    return Err(located(edge.range, "join input must belong to the same agent"));
                }
                continue;
            }
            if edge
                .target
                .vertex()
                .is_some_and(|target| graph.composition_of(target).is_some())
            {
                continue;
            }
            // a graph the agent enters emits no span and is no member: its entry starts the run and its exit ends it
            let entered = (edge.target.vertex()).is_some_and(|target| scoped(graph, target) && !members.contains(&target));
            if entered && edge.def.derives(graph::kinds::Exit) {
                continue;
            }
            if !(entered && edge.source == graph::ElementId::Vertex(agent))
                && !edge.target.vertex().is_some_and(|target| members.contains(&target))
            {
                return Err(located(edge.range, "agent edges must target a member of the same agent"));
            }
            if edge.def.derives(graph::kinds::Entry) && edge.source.vertex().is_some_and(|source| scoped(graph, source)) {
                // an entry is where control that arrives at its graph starts, so it is no step from the graph
                continue;
            }
            if edge.def.control().is_some() {
                let mut guards = Vec::new();
                for id in &edge.props {
                    match graph.bindings[id.0].path[0].as_str() {
                        "rank" => {}
                        "guard" => guards.push(*id),
                        "max_traversals" if plan.is_back(graph, graph::EdgeId(index)) => {}
                        "weight" if weighted(edge) => {}
                        _ => {
                            return Err(located(
                                graph.bindings[id.0].range,
                                "configured control edges are not supported by mocking yet",
                            ));
                        }
                    }
                }
                if plan.is_back(graph, graph::EdgeId(index)) {
                    // a back edge is not walked, it repeats the steps its target leads to
                    if edge.split.is_some_and(|split| iterates(&graph.splits[split.0])) {
                        return Err(located(edge.range, "a back edge cannot be a branch of an each split"));
                    }
                    let back = LoopBack {
                        edge: graph::EdgeId(index),
                        source: edge.source.vertex_end(),
                    };
                    if loops.insert(edge.target.vertex_end(), back).is_some() {
                        return Err(located(
                            edge.range,
                            "more than one back edge to one step is not supported by mocking yet",
                        ));
                    }
                    continue;
                }
                let targets = next.entry(edge.source.vertex_end()).or_default();
                if targets.iter().any(|(target, _)| *target == edge.target.vertex_end()) {
                    // between two states of a member, each edge is another step the member may take
                    let mut holder = graph.containers.get(&edge.source).copied();
                    while let Some(outer) = holder.filter(|outer| !graph.composes(*outer)) {
                        holder = graph.containers.get(&graph::ElementId::Vertex(outer)).copied();
                    }
                    if holder.is_some() {
                        continue;
                    }
                    return Err(located(
                        edge.range,
                        "multiple control edges to one target require occurrence policies",
                    ));
                }
                if edge.def.derives(graph::kinds::Exit) {
                    targets.push((edge.target.vertex_end(), guards));
                } else {
                    targets.extend((started(graph, edge.target.vertex_end()).into_iter()).map(|start| (start, guards.clone())));
                }
            } else if edge.def.data().is_some() {
                for id in &edge.props {
                    let binding = &graph.bindings[id.0];
                    match binding.path.first().map(String::as_str) {
                        // a back edge carries its value whenever it is traversed
                        Some("guard") if plan.is_back(graph, graph::EdgeId(index)) => {}
                        Some("weight" | "guard") if weighted(edge) => {}
                        _ => {
                            return Err(located(
                                binding.range,
                                "configured data edges are not supported by mocking yet",
                            ));
                        }
                    }
                }
                if let Some(wire) = &edge.wire {
                    let supplied = if plan.is_back(graph, graph::EdgeId(index)) {
                        &mut carried
                    } else {
                        &mut inputs
                    };
                    supplied.insert(wire.take, wire.give);
                }
            } else {
                unreachable!("the capability check admits next and data edges only");
            }
        }
        let mut joined = HashSet::new();
        for join in &graph.joins {
            if !join.target.vertex().is_some_and(|vertex| members.contains(&vertex)) {
                continue;
            }
            if !joined.insert(join.target.vertex_end()) {
                return Err(located(
                    join.range,
                    "multiple join groups to one target require occurrence policies",
                ));
            }
            if join.inputs.iter().any(|input| {
                !graph.edges[input.0]
                    .source
                    .vertex()
                    .is_some_and(|vertex| members.contains(&vertex))
            }) {
                return Err(located(join.range, "join group must belong to the same agent"));
            }
            let source = match join.split {
                Some(split) => graph.splits[split.0].source.vertex_end(),
                None => {
                    let mut sources = join.inputs.iter().map(|input| graph.edges[input.0].source.vertex_end());
                    let first = sources.next().ok_or("a join needs an input").at(join.range)?;
                    if sources.all(|source| source == first) {
                        first
                    } else if join
                        .inputs
                        .iter()
                        .any(|input| matches!(graph.edges[input.0].target, graph::ElementId::Join(_)))
                    {
                        *parents
                            .get(&join.target.vertex_end())
                            .ok_or("the join target needs a parent span")
                            .at(join.range)?
                    } else {
                        return Err(located(
                            join.range,
                            "a join without a split must join edges that leave one step",
                        ));
                    }
                }
            };
            if !members.contains(&source) {
                return Err(located(join.range, "join group must belong to the same agent"));
            }
            for id in &join.props {
                let binding = &graph.bindings[id.0];
                let text =
                    |allowed: &[&str]| matches!(&binding.value, graph::Value::Str(value) if allowed.contains(&value.as_str()));
                let supported = match binding.path[0].as_str() {
                    "observe" => text(&["arrival", "result"]),
                    "correlate" => true,
                    "count" => emission_kind(graph, join) == EmissionKind::Partial,
                    "initial" | "combine" => emission_kind(graph, join) == EmissionKind::Reduce,
                    "order" => emission_kind(graph, join) == EmissionKind::Reduce && text(&["source", "arrival"]),
                    _ => false,
                };
                if !supported {
                    return Err(located(
                        binding.range,
                        format!("join property `{}` is not supported by mocking yet", binding.path[0]),
                    ));
                }
            }
            next.entry(source).or_default().push((join.target.vertex_end(), vec![]));
        }
        let entries = next.get(&agent).ok_or("agent needs one next entry edge")?;
        if entries.len() != 1 || !entries[0].1.is_empty() {
            return Err("mocking needs one unconditional entry span".into());
        }
        let root = entries[0].0;
        // what runs inside a step comes before what follows it, wherever the shape wrote each
        for (source, targets) in next.iter_mut() {
            targets.sort_by_key(|(target, _)| parents.get(target) != Some(source));
        }
        let mut order = vec![];
        let mut guards = HashMap::new();
        let mut ranges = HashMap::new();
        fn walk(
            graph: &graph::Model,
            vertex: graph::VertexId,
            inherited: Vec<graph::BindingId>,
            next: &HashMap<graph::VertexId, Vec<(graph::VertexId, Vec<graph::BindingId>)>>,
            order: &mut Vec<graph::VertexId>,
            guards: &mut HashMap<graph::VertexId, Vec<graph::BindingId>>,
            ranges: &mut HashMap<graph::VertexId, (usize, usize)>,
        ) -> Result<(), Error> {
            if guards.insert(vertex, inherited.clone()).is_some() {
                return Err(located(
                    graph.vertices[vertex.0].range,
                    "repeated arrivals require a join or an occurrence policy",
                ));
            }
            let start = order.len();
            order.push(vertex);
            for (target, local) in next.get(&vertex).into_iter().flatten() {
                let mut combined = inherited.clone();
                combined.extend(local);
                walk(graph, *target, combined, next, order, guards, ranges)?;
            }
            ranges.insert(vertex, (start, order.len()));
            Ok(())
        }
        walk(graph, root, vec![], &next, &mut order, &mut guards, &mut ranges)?;
        for (index, edge) in graph.edges.iter().enumerate() {
            if edge.target.vertex().is_some()
                && edge.source.vertex().is_some_and(|vertex| members.contains(&vertex))
                && edge.def.data().is_some()
                && !plan.is_back(graph, graph::EdgeId(index))
            {
                let source = order.iter().position(|vertex| *vertex == edge.source.vertex_end());
                let target = order.iter().position(|vertex| *vertex == edge.target.vertex_end());
                if source >= target {
                    return Err(located(
                        edge.range,
                        "data edges must follow progression order for straight-line mocking",
                    ));
                }
            }
        }
        for vertex in order.iter().skip(1) {
            if !parents.contains_key(vertex) {
                return Err(located(
                    graph.vertices[vertex.0].range,
                    "each step after the entry needs a parent span",
                ));
            }
        }
        // nested span execution must preserve the explicit progression order
        fn visit(
            vertex: graph::VertexId,
            order: &[graph::VertexId],
            parents: &HashMap<graph::VertexId, graph::VertexId>,
            out: &mut Vec<graph::VertexId>,
        ) {
            out.push(vertex);
            for child in order.iter().filter(|child| parents.get(child) == Some(&vertex)) {
                visit(*child, order, parents, out);
            }
        }
        let mut nested = vec![];
        visit(root, &order, &parents, &mut nested);
        if nested != order {
            return Err("progression reenters a completed parent span".into());
        }
        // a back edge repeats its target and every step the target leads to
        for (target, back) in &loops {
            let edge = &graph.edges[back.edge.0];
            if *target == root {
                return Err(located(edge.range, "cycle edges cannot target the trace entry span"));
            }
            let (start, end) = ranges[target];
            if !order[start..end].contains(&back.source) {
                return Err(located(
                    edge.range,
                    "a back edge must return to a step that leads to its source",
                ));
            }
            let level = parents[target];
            for vertex in &order[start..end] {
                let mut cursor = *vertex;
                while parents.get(&cursor) != Some(&level) {
                    cursor = *parents.get(&cursor).ok_or_else(|| {
                        located(
                            graph.vertices[vertex.0].range,
                            "a step repeated by a back edge must stay under the span that holds the loop",
                        )
                    })?;
                }
            }
        }
        for (into, value) in &carried {
            let graph::ElementId::Vertex(target) = graph.bindings[into.0].owner else {
                continue;
            };
            if !loops.contains_key(&target) {
                return Err(located(
                    graph.bindings[value.0].range,
                    "a data back edge needs a control back edge to the same step",
                ));
            }
            if !inputs.contains_key(into) {
                return Err(located(
                    graph.bindings[into.0].range,
                    "the first iteration of a loop needs a data edge for this field",
                ));
            }
        }
        for (into, _) in inputs.iter().filter(|(into, _)| !carried.contains_key(into)) {
            if let graph::ElementId::Vertex(target) = graph.bindings[into.0].owner
                && let Some(back) = loops.get(&target)
            {
                return Err(located(
                    graph.edges[back.edge.0].range,
                    format!(
                        "this back edge must feed `{}`, a new iteration does not keep the earlier value",
                        graph.bindings[into.0].path.join(".")
                    ),
                ));
            }
        }
        // where each step sits and what decides it comes from the plan the language unfolds
        let layout = Layout::of(graph, &plan);
        let parents = layout.parents.clone();
        let (order, guards) = (layout.order.clone(), layout.guards.clone());
        Ok(Self {
            plan,
            layout,
            graph,
            agent,
            root,
            order,
            guards,
            parents,
            inputs,
            carried,
            loops,
            building: vec![],
            across: vec![],
            bare_arrival: false,
            readers: vec![],
            beside,
            read_beside: BTreeSet::new(),
            result,
        })
    }

    fn binding(&self, vertex: graph::VertexId, name: &str) -> Option<graph::BindingId> {
        self.graph.vertices[vertex.0]
            .fields
            .iter()
            .copied()
            .find(|id| self.graph.bindings[id.0].path == [name])
    }

    fn check(mut self) -> Result<execution::WalkedAgent, Error> {
        let name = vertex_name(self.graph, self.agent)?;
        let root = &self.graph.vertices[self.root.0];
        if self.result.agents.iter().any(|agent| agent.entry == self.root) {
            return Err(located(
                self.graph.vertices[self.root.0].range,
                "shared agent entry spans are not supported by mocking yet",
            ));
        }
        if !root
            .def
            .detail::<super::kinds::Entry>()
            .is_some_and(|entry| entry.accepts(&root.def))
        {
            return Err(located(
                self.graph.vertices[self.root.0].range,
                "the first mocking span must be a task or span",
            ));
        }
        let agent_input = self.binding(self.agent, "input").ok_or("agent needs an input field")?;
        let root_input = self
            .binding(self.root, "input")
            .ok_or("entry span needs an input field")
            .at(self.graph.vertices[self.root.0].range)?;
        if !matches!(self.graph.bindings[root_input.0].value, graph::Value::BindingRef(id, _) if id == agent_input) {
            return Err(located(
                self.graph.bindings[root_input.0].range,
                "entry span input must reference the agent input for mocking",
            ));
        }
        let agent_output = self.binding(self.agent, "output").ok_or("agent needs an output field")?;
        self.binding_value(agent_output)?;
        self.fields(self.root)?;
        self.binding_value(agent_input)?;
        self.check_children(self.root)?;
        for (index, binding) in self.graph.bindings.iter().enumerate() {
            if let graph::ElementId::Vertex(vertex) = binding.owner
                && self.order.contains(&vertex)
                && self.enclosing(vertex).is_none()
                && !binding.property
                && !resolved(self.graph, &binding.value).is_graph_reference()
                && (self.graph.vertices[vertex.0].def.detail::<EventKind>().is_none() || !Self::payload(&binding.path[0]))
            {
                self.binding_value(graph::BindingId(index))?;
            }
        }
        for edge in &self.graph.edges {
            if !edge
                .source
                .vertex()
                .is_some_and(|vertex| self.order.contains(&vertex) && self.enclosing(vertex).is_none())
            {
                continue;
            }
            for id in &edge.props {
                if self.graph.bindings[id.0].path == ["value"] {
                    self.binding_value(*id)?;
                }
            }
        }
        self.check_split_values(self.root)?;
        let guard_ids: std::collections::BTreeSet<_> = self
            .guards
            .values()
            .flatten()
            .copied()
            .chain(
                self.graph
                    .splits
                    .iter()
                    .filter(|split| {
                        split.source.vertex().is_some_and(|vertex| self.order.contains(&vertex))
                            && matches!(split.routing(self.graph), graph::walking::Routing::OneOf(_))
                    })
                    .flat_map(|split| split.branches.iter().flatten())
                    .flat_map(|edge| self.graph.edges[edge.0].props.iter().copied())
                    .filter(|id| self.graph.bindings[id.0].path == ["guard"]),
            )
            .collect();
        for id in guard_ids {
            if self.weighted_guard(id) {
                continue;
            }
            if let graph::ElementId::Edge(edge) = self.graph.bindings[id.0].owner
                && self.enclosing(self.graph.edges[edge.0].source.vertex_end()).is_some()
            {
                continue;
            }
            self.binding_value(id)?;
        }
        // a field read from beside the agent may read others, so keep going until none is new
        let mut beside: Vec<(graph::BindingId, BTreeSet<graph::BindingId>)> = Vec::new();
        let mut pending: Vec<_> = self.read_beside.iter().copied().collect();
        while let Some(id) = pending.pop() {
            if beside.iter().any(|(known, ..)| *known == id) {
                continue;
            }
            let others = std::mem::take(&mut self.read_beside);
            self.binding_value(id)?;
            let reads = std::mem::replace(&mut self.read_beside, others);
            pending.extend(reads.iter().copied());
            beside.push((id, reads));
        }
        // each is declared after what it reads, and otherwise in the order the shape declares them
        beside.sort_by_key(|(id, ..)| *id);
        let mut declared = BTreeSet::new();
        while !beside.is_empty() {
            let ready = (beside.iter())
                .position(|(_, reads)| reads.iter().all(|read| declared.contains(read)))
                .ok_or("values beside the agent read each other in a circle")?;
            let (id, _) = beside.remove(ready);
            declared.insert(id);
        }
        self.name(self.root)?;
        self.result.agents.push(execution::Agent {
            name: name.clone(),
            entry: self.root,
        });
        Ok(execution::WalkedAgent {
            vertex: self.agent,
            name,
            entry: self.root,
            plan: self.plan,
        })
    }

    fn name(&self, vertex: graph::VertexId) -> Result<String, Error> {
        span_name(self.graph, vertex)
    }

    fn iterates(&self, split: &graph::Split) -> bool {
        split.instances(self.graph).is_some()
    }

    // the each split whose iteration a step runs in, inside its parent
    fn round(&self, vertex: graph::VertexId) -> Option<(usize, &graph::Split)> {
        self.level_groups(vertex).into_iter().find_map(|group| match group {
            Group::Round(index) => Some((index, &self.graph.splits[index])),
            _ => None,
        })
    }

    fn join_index(&self, vertex: graph::VertexId) -> Option<usize> {
        self.graph
            .joins
            .iter()
            .position(|join| join.target == graph::ElementId::Vertex(vertex))
    }

    fn join_kind(&self, join: &graph::Join) -> EmissionKind {
        emission_kind(self.graph, join)
    }

    fn join_prop(&self, join: &graph::Join, name: &str) -> Option<graph::BindingId> {
        (join.props.iter().copied()).find(|id| self.graph.bindings[id.0].path == [name])
    }

    // the iterations a join gathers arrivals from, when its split iterates
    fn join_round(&self, join: &graph::Join) -> Option<Group> {
        let split = join.split?;
        self.iterates(&self.graph.splits[split.0]).then_some(Group::Round(split.0))
    }

    // whether a join can fire more than once, so its target runs once for each emission
    fn emits(&self, index: usize) -> bool {
        use self::EmissionKind as Kind;
        let join = &self.graph.joins[index];
        let kind = self.join_kind(join);
        kind == Kind::Merge
            || (self.join_round(join).is_some() && (kind != Kind::Reduce || self.join_prop(join, "correlate").is_some()))
    }

    // the groups a step runs in on its own level, widest first, as the plan nests them
    fn level_groups(&self, vertex: graph::VertexId) -> Vec<Group> {
        self.layout.groups.get(&vertex).cloned().unwrap_or_default()
    }

    // the innermost group a step runs in, with the step on the group's level that holds it
    fn enclosing(&self, mut vertex: graph::VertexId) -> Option<(Group, graph::VertexId)> {
        loop {
            if let Some(group) = self.level_groups(vertex).pop() {
                return Some((group, vertex));
            }
            vertex = *self.parents.get(&vertex)?;
        }
    }

    fn within(&self, vertex: graph::VertexId, group: Group) -> bool {
        self.order.contains(&vertex) && self.enclosing(vertex).is_some_and(|(found, _)| found == group)
    }

    // every group a step runs in, on its own level and above
    fn all_groups(&self, mut vertex: graph::VertexId) -> Vec<Group> {
        let mut groups = Vec::new();
        loop {
            groups.extend(self.level_groups(vertex));
            match self.parents.get(&vertex) {
                Some(parent) => vertex = *parent,
                None => return groups,
            }
        }
    }

    // the groups the value being built is read in
    fn reader(&self) -> Vec<Group> {
        if let Some(groups) = self.readers.last() {
            return groups.clone();
        }
        let Some(first) = self.building.first() else { return vec![] };
        let vertex = match self.graph.bindings[first.0].owner {
            graph::ElementId::Connection(_, _) => return vec![],
            graph::ElementId::Vertex(vertex) => Some(vertex),
            graph::ElementId::Edge(edge) => self.graph.edges[edge.0].source.vertex(),
            graph::ElementId::Split(split) => self.graph.splits[split.0].source.vertex(),
            graph::ElementId::Join(join) => self.graph.joins[join.0].target.vertex(),
        };
        vertex.map(|vertex| self.all_groups(vertex)).unwrap_or_default()
    }

    fn each_ancestor(&self, mut vertex: graph::VertexId) -> Option<(usize, &graph::Split)> {
        loop {
            if let Some(split) = self.round(vertex) {
                return Some(split);
            }
            vertex = *self.parents.get(&vertex)?;
        }
    }

    // the number of iterations of an each split, read where the split starts
    fn round_count(&self, index: usize) -> Result<(), Error> {
        let split = &self.graph.splits[index];
        let repeated = matches!(split.instances(self.graph), Some(graph::walking::Instancing::Cardinality(_)));
        let property = if repeated { "count" } else { "items" };
        split
            .props
            .iter()
            .find(|id| self.graph.bindings[id.0].path == [property])
            .ok_or("iteration split needs its input")
            .at(split.range)?;
        Ok(())
    }

    fn round_value(&self, split: usize, key: &str, innermost: bool) -> Result<(), Error> {
        match key {
            "count" if !innermost => self.round_count(split),
            "item"
                if !self.graph.splits[split]
                    .props
                    .iter()
                    .any(|id| self.graph.bindings[id.0].path == ["items"]) =>
            {
                Err("item requires an each split".into())
            }
            _ => Ok(()),
        }
    }

    fn check_split_values(&mut self, vertex: graph::VertexId) -> Result<(), Error> {
        let ids: Vec<_> = self
            .graph
            .splits
            .iter()
            .filter(|split| split.source == graph::ElementId::Vertex(vertex))
            .flat_map(|split| split.props.iter().copied())
            .filter(|id| matches!(self.graph.bindings[id.0].path[0].as_str(), "count" | "items"))
            .collect();
        self.check_weights(Scope::Span(vertex))?;
        for id in ids {
            self.binding_value(id)?;
        }
        self.check_joins(Scope::Span(vertex))
    }

    // every branch of a weighted split on the way to a step, as the plan nests them
    fn weighted_branches(&self, vertex: graph::VertexId) -> Vec<(usize, usize)> {
        self.layout.picks.get(&vertex).cloned().unwrap_or_default()
    }

    // whether a step runs at all: every guard and weighted pick on the way to it
    // the guards and weighted picks that decide a step beyond those that decide its parent span
    fn own_gates(&self, vertex: graph::VertexId) -> (Vec<graph::BindingId>, Vec<(usize, usize)>) {
        let guards = &self.guards[&vertex];
        let picks = self.weighted_branches(vertex);
        let Some(parent) = (self.parents.get(&vertex)).filter(|parent| self.guards.contains_key(parent)) else {
            return (guards.clone(), picks);
        };
        let inherited = &self.guards[parent];
        let guards = match guards.strip_prefix(inherited.as_slice()) {
            Some(own) => own.to_vec(),
            None => guards.clone(),
        };
        let above = self.weighted_branches(*parent);
        (guards, picks.into_iter().filter(|pick| !above.contains(pick)).collect())
    }

    // whether a step runs, given that its parent span does
    fn weighted_guard(&self, id: graph::BindingId) -> bool {
        let graph::ElementId::Edge(edge) = self.graph.bindings[id.0].owner else {
            return false;
        };
        self.graph.edges[edge.0].split.is_some_and(|split| {
            matches!(
                self.graph.splits[split.0].routing(self.graph),
                graph::walking::Routing::OneOf(_)
            )
        })
    }

    // the innermost scope that holds a weighted split and every step it may select
    fn weighted_owner(&self, split: &graph::Split) -> Scope {
        let targets: Vec<_> = (split.branches.iter().flatten())
            .map(|id| self.graph.edges[id.0].target.vertex_end())
            .collect();
        let under = |scope: Scope, vertex: graph::VertexId| match scope {
            Scope::Group(group) => self.all_groups(vertex).contains(&group),
            Scope::Span(span) => {
                let mut cursor = vertex;
                loop {
                    if cursor == span {
                        return true;
                    }
                    let Some(parent) = self.parents.get(&cursor) else {
                        return false;
                    };
                    cursor = *parent;
                }
            }
        };
        let mut vertex = split.source.vertex_end();
        loop {
            let mut scopes = vec![Scope::Span(vertex)];
            scopes.extend(self.level_groups(vertex).into_iter().rev().map(Scope::Group));
            if let Some(scope) = (scopes.into_iter()).find(|scope| targets.iter().all(|target| under(*scope, *target))) {
                return scope;
            }
            match self.parents.get(&vertex) {
                Some(parent) => vertex = *parent,
                None => return Scope::Span(self.root),
            }
        }
    }

    fn check_weights(&mut self, owner: Scope) -> Result<(), Error> {
        for split in &self.graph.splits {
            if !split.source.vertex().is_some_and(|vertex| self.order.contains(&vertex))
                || !matches!(split.routing(self.graph), graph::walking::Routing::OneOf(_))
                || self.weighted_owner(split) != owner
            {
                continue;
            }
            for id in split
                .branches
                .iter()
                .flatten()
                .flat_map(|edge| &self.graph.edges[edge.0].props)
            {
                if self.graph.bindings[id.0].path == ["guard"] {
                    self.binding_value(*id)?;
                }
            }
            for branch in &split.branches {
                let mut weighted = false;
                for edge in branch {
                    if let Some(id) = self.graph.edges[edge.0]
                        .props
                        .iter()
                        .find(|id| self.graph.bindings[id.0].path == ["weight"])
                    {
                        self.binding_value(*id)?;
                        weighted = true;
                    }
                }
                if !weighted {
                    return Err(located(split.range, "weighted branch needs weight"));
                }
            }
        }
        Ok(())
    }

    // the values evaluated once for each iteration of a group
    fn check_round_values(&mut self, group: Group) -> Result<(), Error> {
        for id in 0..self.graph.bindings.len() {
            let binding = &self.graph.bindings[id];
            let evaluated = match binding.owner {
                graph::ElementId::Vertex(vertex) => {
                    self.within(vertex, group)
                        && !binding.property
                        && !resolved(self.graph, &binding.value).is_graph_reference()
                        && (self.graph.vertices[vertex.0].def.detail::<EventKind>().is_none()
                            || !Self::payload(&binding.path[0]))
                }
                graph::ElementId::Edge(edge) => {
                    binding.path == ["guard"]
                        && !self.weighted_guard(graph::BindingId(id))
                        && self.graph.edges[edge.0]
                            .source
                            .vertex()
                            .is_some_and(|vertex| self.within(vertex, group))
                }
                _ => false,
            };
            if evaluated {
                self.binding_value(graph::BindingId(id))?;
            }
        }
        self.check_weights(Scope::Group(group))?;
        if let Group::Round(split) = group {
            // a correlation key is read in the iteration whose arrivals it groups
            for index in 0..self.graph.joins.len() {
                let join = &self.graph.joins[index];
                if !join.target.vertex().is_some_and(|vertex| self.order.contains(&vertex))
                    || join.split.map(|split| split.0) != Some(split)
                {
                    continue;
                }
                if let Some(id) = self.join_prop(join, "correlate") {
                    let member = self.graph.splits[split].branches.iter().flatten().next();
                    let member = member.map(|edge| self.graph.edges[edge.0].target.vertex_end());
                    self.readers
                        .push(member.map(|member| self.all_groups(member)).unwrap_or_default());
                    let value = self.binding_value(id);
                    self.readers.pop();
                    value?;
                }
            }
        }
        self.check_joins(Scope::Group(group))?;
        Ok(())
    }

    // the scope that holds the repeat a join's emissions run in
    fn emission_scope(&self, index: usize) -> Scope {
        let target = self.graph.joins[index].target.vertex_end();
        let groups = self.level_groups(target);
        match groups.iter().position(|group| *group == Group::Emit(index)) {
            Some(position) if position > 0 => Scope::Group(groups[position - 1]),
            _ => Scope::Span(self.parents[&target]),
        }
    }

    fn check_joins(&mut self, scope: Scope) -> Result<(), Error> {
        for index in 0..self.graph.joins.len() {
            let Some(target) = self.graph.joins[index].target.vertex() else {
                continue;
            };
            if !self.order.contains(&target) || !self.emits(index) || self.emission_scope(index) != scope {
                continue;
            }
            // the emissions are gathered outside the repeat they drive
            let mut reader = self.all_groups(self.parents[&target]);
            let groups = self.level_groups(target);
            let position = groups.iter().position(|group| *group == Group::Emit(index)).unwrap_or(0);
            reader.extend(&groups[..position]);
            self.readers.push(reader);
            let value = self.emissions(index);
            self.readers.pop();
            value?;
        }
        Ok(())
    }

    fn route(&mut self, vertex: graph::VertexId, end: End) -> Result<(), Error> {
        let mut vertices = vec![];
        let mut cursor = vertex;
        while cursor != self.root {
            vertices.push(cursor);
            cursor = *(self.parents.get(&cursor))
                .ok_or("value references must stay within the selected agent")
                .at(self.graph.vertices[vertex.0].range)?;
        }
        vertices.reverse();
        let reader = self.reader();
        let range = self.graph.vertices[vertex.0].range;
        let named = match &self.graph.vertices[vertex.0].name {
            Some(name) => format!("`{name}`"),
            None => "this step".to_owned(),
        };
        for current in vertices {
            for group in self.level_groups(current) {
                match group {
                    _ if self.across.contains(&group) || reader.contains(&group) => {}
                    Group::Loop(_) => {}
                    Group::Round(_) => {
                        return Err(located(
                            range,
                            format!(
                                "{named} runs once for each iteration of its split, read it from a step in the iteration or through a join"
                            ),
                        ));
                    }
                    Group::Emit(_) => {
                        return Err(located(
                            range,
                            format!("{named} runs once for each arrival at its join, read it from a step that runs with it"),
                        ));
                    }
                }
                if current == vertex && matches!(end, End::Iteration(found) if found == group) {
                    return Ok(());
                }
            }
            if current == vertex && matches!(end, End::Guard) && self.gated(current) {
                return Ok(());
            }
        }
        Ok(())
    }

    // reads a value declared in the scope of a member, by name when the reader shares that scope
    fn scoped(&mut self, member: graph::VertexId) -> Result<Written, Error> {
        if let Some((group, holder)) = self.enclosing(member)
            && (self.across.contains(&group) || !self.reader().contains(&group))
        {
            self.route(holder, End::Iteration(group))?;
            return Ok(Written::Payload);
        }
        Ok(Written::Computed)
    }

    fn observed(&mut self, join: &graph::Join, id: graph::EdgeId) -> Result<(), Error> {
        let edge = &self.graph.edges[id.0];
        if (join.props.iter())
            .any(|id| matches!(&self.graph.bindings[id.0].value, graph::Value::Str(value) if value == "result"))
        {
            if let Some(id) = edge.target.vertex().and_then(|vertex| self.binding(vertex, "output")) {
                self.reference(id)?;
            }
        } else if edge.wire.is_some() {
            self.scoped(edge.source.vertex_end())?;
        }
        Ok(())
    }

    fn arrival_order(&self, join: &graph::Join) -> Vec<usize> {
        let branches: Vec<_> = match join.split {
            Some(split) => self.graph.splits[split.0].branches.iter().flatten().copied().collect(),
            None => (0..self.graph.edges.len()).map(graph::EdgeId).collect(),
        };
        let mut order: Vec<usize> = (0..join.inputs.len()).collect();
        order.sort_by_key(|position| branches.iter().position(|edge| *edge == join.inputs[*position]));
        order
    }

    // every emission of a join, each one the arrivals that fire together
    fn emissions(&mut self, index: usize) -> Result<(), Error> {
        let join = &self.graph.joins[index];
        let round = self.join_round(join);
        if let Some(group) = round {
            self.across.push(group);
        }
        for id in &join.inputs {
            let edge = &self.graph.edges[id.0];
            let target = edge.target.vertex().unwrap_or(edge.source.vertex_end());
            if round.is_some() && self.gated(target) {
                self.route(target, End::Guard)?;
            }
            self.observed(join, *id)?;
        }
        if let Some(Group::Round(split)) = round {
            if self.join_prop(join, "correlate").is_some() {
                let edge = self.graph.splits[split]
                    .branches
                    .iter()
                    .flatten()
                    .next()
                    .ok_or("a correlated join needs a split branch")
                    .at(join.range)?;
                self.route(
                    self.graph.edges[edge.0].target.vertex_end(),
                    End::Iteration(Group::Round(split)),
                )?;
            }
            self.across.pop();
            self.round_count(split)?;
        }
        if let Some(count) = self.join_prop(join, "count") {
            self.binding_value(count)?;
        }
        Ok(())
    }

    fn arrivals(&mut self, vertex: graph::VertexId) -> Result<Written, Error> {
        let index = self.join_index(vertex).ok_or("context.arrivals requires a join target")?;
        let join = &self.graph.joins[index];
        if self.emits(index) {
            return Ok(Written::Computed);
        }
        let kind = self.join_kind(join);
        if kind == EmissionKind::Partial || (kind == EmissionKind::Reduce && self.join_round(join).is_some()) {
            self.emissions(index)?;
            return Ok(Written::Computed);
        }
        let mut result = Written::Array(None);
        let positions = if kind == EmissionKind::Accumulate {
            (0..join.inputs.len()).collect()
        } else {
            self.arrival_order(join)
        };
        for position in positions {
            let id = join.inputs[position];
            self.observed(join, id)?;
        }
        for id in self.arrival_order(join).iter().map(|&position| join.inputs[position]).rev() {
            let edge = &self.graph.edges[id.0];
            let guarded = self.gated(edge.target.vertex().unwrap_or(edge.source.vertex_end()));
            if kind == EmissionKind::First {
                result = if guarded { Written::Computed } else { Written::Array(None) };
            }
            if kind == EmissionKind::Reduce && guarded {
                result = Written::Array(Some(SPREAD_TAG));
            }
        }
        Ok(result)
    }

    // the values upstream elements supply for a context key that reaches a vertex
    fn supplied(&self, vertex: graph::VertexId, path: &[String]) -> Option<Vec<graph::BindingId>> {
        let key = path.first()?;
        let supply = (self.graph.context.get(vertex.0)?.iter()).find(|supply| &supply.key == key)?;
        let values: Vec<_> = (self.graph.context_values.iter())
            .filter(|value| &value.key == key && supply.suppliers.contains(&value.owner))
            .map(|value| value.binding)
            .collect();
        (!values.is_empty()).then_some(values)
    }

    // a step that may not run when its parent span does sits under a gate
    fn gated(&self, vertex: graph::VertexId) -> bool {
        let (guards, picks) = self.own_gates(vertex);
        let guarded = !guards.is_empty() || !picks.is_empty();
        // the count of emissions decides how often a target runs
        if self.join_index(vertex).is_some_and(|index| self.emits(index)) {
            return false;
        }
        // a step waits for the joins it comes after, and a reduce always goes on
        let waits =
            (self.waits_for(vertex).iter()).any(|index| self.join_kind(&self.graph.joins[*index]) != EmissionKind::Reduce);
        guarded || waits
    }

    // The joins that go on once at most and that a step comes after inside its parent, outermost first:
    // the one it is the target of, and any whose target leads to it.
    fn waits_for(&self, vertex: graph::VertexId) -> Vec<usize> {
        self.layout.gates.get(&vertex).cloned().unwrap_or_default()
    }

    // the folded value a reduce join hands its target
    fn accumulator(&mut self, vertex: graph::VertexId) -> Result<(), Error> {
        let index = self
            .join_index(vertex)
            .filter(|index| emission_kind(self.graph, &self.graph.joins[*index]) == EmissionKind::Reduce)
            .ok_or("context.accumulator requires a reduce join target")?;
        let join = self.graph.joins[index].clone();
        let initial = self.join_prop(&join, "initial").ok_or("reduce needs initial")?;
        let combine = self.join_prop(&join, "combine").ok_or("reduce needs combine")?;
        let result = (join.props.iter())
            .any(|id| matches!(&self.graph.bindings[id.0].value, graph::Value::Str(value) if value == "result"));
        let output = match join.inputs.as_slice() {
            [input] if result => self.graph.edges[input.0]
                .target
                .vertex()
                .and_then(|vertex| self.binding(vertex, "output")),
            _ => None,
        };
        // one step observed across the iterations of its split folds its results directly
        let round = self.join_round(&join).filter(|_| !self.emits(index));
        if let (Some(group), Some(output)) = (round, output) {
            self.across.push(group);
            self.reference(output)?;
            self.across.pop();
        } else {
            self.arrivals(vertex)?;
        }
        let outer = std::mem::replace(&mut self.bare_arrival, round.is_some() && output.is_some());
        let checked = self.binding_value(combine);
        self.bare_arrival = outer;
        self.binding_value(initial)?;
        checked?;
        Ok(())
    }

    fn check_back_edge(&mut self, target: graph::VertexId) -> Result<(), Error> {
        let back = &self.loops[&target];
        let source = back.source;
        let edge = &self.graph.edges[back.edge.0];
        let level = self.parents[&target];
        let mut vertex = source;
        loop {
            if self.gated(vertex) {
                self.route(vertex, End::Guard)?;
                break;
            }
            if self.parents[&vertex] == level {
                break;
            }
            vertex = self.parents[&vertex];
        }
        for id in &edge.props {
            if self.graph.bindings[id.0].path == ["guard"] && !self.weighted_guard(*id) {
                self.scoped(source)?;
            }
        }
        Ok(())
    }

    fn check_group(&mut self, group: Group) -> Result<(), Error> {
        self.check_round_values(group)?;
        match group {
            Group::Round(index) => {
                self.round_count(index)?;
            }
            Group::Loop(target) => {
                let edge = self.loops[&target].edge;
                let inside = self.all_groups(target);
                self.readers.push(inside.clone());
                self.check_back_edge(target)?;
                self.readers.pop();
                self.readers
                    .push(inside.into_iter().filter(|found| *found != group).collect());
                if let Some(id) = self.graph.edges[edge.0]
                    .props
                    .iter()
                    .find(|id| self.graph.bindings[id.0].path == ["max_traversals"])
                {
                    self.binding_value(*id)?;
                }
                self.readers.pop();
            }
            Group::Emit(_) => {}
        }
        Ok(())
    }

    fn check_children(&mut self, parent: graph::VertexId) -> Result<(), Error> {
        let vertices: Vec<_> = self
            .order
            .iter()
            .copied()
            .filter(|vertex| self.parents.get(vertex) == Some(&parent))
            .collect();
        for &vertex in &vertices {
            let range = self.graph.vertices[vertex.0].range;
            let rounds = self.level_groups(vertex);
            if let Some(Group::Round(index)) = rounds.first()
                && self.graph.splits[*index].source.vertex_end() != parent
            {
                return Err(located(range, "each branch spans must be children of the split source"));
            }
            let output = self.graph.vertices[vertex.0].def.detail::<EventKind>();
            if output == Some(&EventKind::Scorer) {
                if self.parents.values().any(|parent| *parent == vertex) {
                    return Err(located(range, "scorer spans cannot contain child spans yet"));
                }
                let score = self.binding(vertex, "score").ok_or("scorer needs a score field").at(range)?;
                for name in ["reason", "evidence"] {
                    if let Some(id) = self.binding(vertex, name) {
                        self.binding_value(id)?;
                    }
                }
                self.name(vertex)?;
                self.binding_value(score)?;
                self.check_split_values(vertex)?;
            } else {
                if output.is_some() {
                    self.name(vertex)?;
                    self.fields(vertex)?;
                }
                // what an action carries is written by the state that emits it
                let carried: Vec<graph::BindingId> = (self.graph.edges.iter())
                    .filter(|edge| edge.source == graph::ElementId::Vertex(vertex))
                    .flat_map(|edge| edge.fields.iter().copied())
                    .collect();
                for id in carried {
                    self.binding_value(id)?;
                }
                self.check_split_values(vertex)?;
                self.check_children(vertex)?;
            }
            if self.gated(vertex) {
                for index in self.waits_for(vertex) {
                    if self.join_kind(&self.graph.joins[index]) == EmissionKind::Partial {
                        self.emissions(index)?;
                    }
                }
            }
        }
        self.check_groups(&vertices, 0)
    }

    fn check_groups(&mut self, vertices: &[graph::VertexId], depth: usize) -> Result<(), Error> {
        let mut groups = Vec::<(Group, Vec<graph::VertexId>)>::new();
        for vertex in vertices {
            if let Some(&group) = self.layout.groups.get(vertex).and_then(|groups| groups.get(depth)) {
                if let Some((_, members)) = groups.iter_mut().find(|(found, _)| *found == group) {
                    members.push(*vertex);
                } else {
                    groups.push((group, vec![*vertex]));
                }
            }
        }
        for (group, members) in groups {
            self.check_groups(&members, depth + 1)?;
            self.check_group(group)?;
        }
        Ok(())
    }

    fn payload(name: &str) -> bool {
        matches!(
            name,
            "input" | "output" | "expected" | "error" | "metadata" | "metrics" | "tags"
        )
    }

    fn fields(&mut self, vertex: graph::VertexId) -> Result<(), Error> {
        for &id in &self.graph.vertices[vertex.0].fields {
            let binding = &self.graph.bindings[id.0];
            let name = binding.path[0].as_str();
            if !Self::payload(name) && !matches!(name, "duration" | "scores") {
                continue;
            }
            let value = self.binding_value(id)?;
            match (name, value) {
                ("metadata" | "metrics", value) if !matches!(value, Written::Object) => {
                    return Err(located(
                        binding.range,
                        format!("{name} must be an object expression for mocking"),
                    ));
                }
                ("tags", Written::Array(None)) => {}
                ("tags", Written::Array(Some(error))) => return Err(located(binding.range, error)),
                ("tags", _) => return Err(located(binding.range, "tags must be an array expression for mocking")),
                ("scores", _) => return Err(located(binding.range, "span scores are not supported by agent mocking yet")),
                _ => {}
            }
        }
        Ok(())
    }

    fn reference(&mut self, id: graph::BindingId) -> Result<Written, Error> {
        let binding = &self.graph.bindings[id.0];
        // a clock holds nothing of its own, and the time is what it is where the clock is read
        if let graph::ElementId::Vertex(vertex) = binding.owner
            && crate::providers::time::clock(self.graph, vertex)
        {
            return Ok(Written::Computed);
        }
        if let graph::ElementId::Vertex(vertex) = binding.owner
            && self.beside.walks(vertex)
        {
            if binding.property {
                return self.value(&binding.value.clone());
            }
            // one value for the whole trace, whoever reads it
            self.read_beside.insert(id);
            return Ok(Written::Computed);
        }
        if let graph::ElementId::Vertex(vertex) = binding.owner
            && !self.order.contains(&vertex)
            && vertex != self.agent
        {
            let mut owners = Vec::new();
            for (index, candidate) in self.graph.vertices.iter().enumerate() {
                let agent = graph::VertexId(index);
                if candidate.def.detail::<Role>() == Some(&Role::Agent)
                    && structure(self.graph, agent)?.members.contains(&vertex)
                {
                    owners.push(agent);
                }
            }
            if owners.len() != 1 {
                let named = match &self.graph.vertices[vertex.0].name {
                    Some(name) => format!("`{name}`"),
                    None => "this vertex".to_owned(),
                };
                return Err(if owners.is_empty() {
                    format!(
                        "{named} is read here and is on no agent's path, put it on the path before the step that reads it or under a walk beside the agent"
                    )
                } else {
                    format!("{named} is on the path of more than one agent, and a read from outside a path needs one")
                }
                .into());
            }
            let mut owner = AgentCheck::new(self.graph, owners[0], self.beside, self.result)?;
            let value = owner.reference(id)?;
            let read = std::mem::take(&mut owner.read_beside);
            self.read_beside.extend(read);
            return Ok(value);
        }
        let graph::ElementId::Vertex(mut vertex) = binding.owner else {
            match binding.owner {
                graph::ElementId::Split(_) if matches!(binding.path[0].as_str(), "items" | "count") => {}
                graph::ElementId::Edge(edge) if matches!(binding.path.as_slice(),[key] if key == "guard" || key == "value") => {
                    let edge = &self.graph.edges[edge.0];
                    return self.scoped(
                        edge.source
                            .vertex()
                            .ok_or("mocking needs a span source for this property")
                            .at(edge.range)?,
                    );
                }
                _ => return self.binding_value(id),
            }
            return Ok(Written::Computed);
        };
        if vertex == self.agent {
            if binding.path.first().is_some_and(|key| key == "parameters") {
                return Ok(Written::Computed);
            }
            // the input or a key of it, which the entry span holds
            if binding.path.first().is_none_or(|key| key != "input") {
                return Err("only agent input can be read by its steps".into());
            }
            vertex = self.root;
        }
        if !self.order.contains(&vertex) {
            return Err("value references must stay within the selected agent".into());
        }
        if binding.property {
            return self.value(&binding.value.clone());
        }
        if self.graph.vertices[vertex.0].def.detail::<EventKind>().is_none() || !Self::payload(&binding.path[0]) {
            return self.scoped(vertex);
        }
        self.route(vertex, End::Span)?;
        Ok(Written::Payload)
    }

    fn binding_value(&mut self, id: graph::BindingId) -> Result<Written, Error> {
        if self.building.contains(&id) {
            return Err(located(self.graph.bindings[id.0].range, "circular value propagation"));
        }
        self.building.push(id);
        let value = self.value(&self.graph.bindings[id.0].value.clone());
        self.building.pop();
        value.at(self.graph.bindings[id.0].range)
    }

    fn value(&mut self, value: &graph::Value) -> Result<Written, Error> {
        use graph::Value as G;
        Ok(match value {
            G::Context { path, .. } if path.first().is_some_and(|key| key == "parent") => {
                return Err("`context.parent` is supplied to the provider and cannot be read by a field".into());
            }
            G::Context {
                owner: graph::ElementId::Vertex(vertex),
                path,
            } if path.first().is_some_and(|key| self.beside.value(*vertex, key).is_some()) => {
                // the contributor that walks this vertex says what the key holds
                let supplied = self.beside.value(*vertex, &path[0]).unwrap().clone();
                let value = self.value(&supplied)?;
                if path.len() == 1 { value } else { Written::Computed }
            }
            G::Context {
                owner: graph::ElementId::Vertex(vertex),
                path,
            } if self.supplied(*vertex, path).is_some() => {
                // the definition that provides this key supplies its value
                let supplied = self.supplied(*vertex, path).unwrap();
                let [binding] = supplied.as_slice() else {
                    return Err(format!("`context.{}` reaches this step from more than one supplier", path[0]).into());
                };
                let member = matches!(
                    self.graph.bindings[binding.0].owner,
                    graph::ElementId::Vertex(owner) if self.order.contains(&owner)
                );
                let value = if member {
                    self.reference(*binding)?
                } else {
                    self.binding_value(*binding)?
                };
                if path.len() == 1 { value } else { Written::Computed }
            }
            G::Input { binding, .. } => {
                if !self.inputs.contains_key(binding) {
                    return Err("upstream field has no data edge".into());
                }
                if self.carried.contains_key(binding) {
                    let graph::ElementId::Vertex(target) = self.graph.bindings[binding.0].owner else {
                        return Err("a fed field belongs to a vertex".into());
                    };
                    let group = Group::Loop(target);
                    self.across.push(group);
                    self.route(target, End::Iteration(group))?;
                    self.across.pop();
                }
                Written::Computed
            }
            G::BindingRef(id, _) => {
                let child = &self.graph.bindings[id.0];
                let internal = self.building.last().is_some_and(|parent| {
                    let parent = &self.graph.bindings[parent.0];
                    parent.owner == child.owner
                        && parent.property == child.property
                        && child.path.len() > parent.path.len()
                        && child.path.starts_with(&parent.path)
                });
                if internal {
                    self.binding_value(*id)?
                } else {
                    self.reference(*id)?
                }
            }
            G::Str(_) => Written::Text,
            G::Num(_) => Written::Number,
            G::Bool(value) => Written::Bool(*value),
            G::Null => Written::Null,
            G::Array(array) => {
                let mut error = None;
                for item in &array.elem {
                    match item {
                        graph::ArrayElem::Item(value) => {
                            if matches!(self.value(value)?, Written::Number | Written::Bool(_) | Written::Null) {
                                error.get_or_insert("a tag is a string, written or computed");
                            }
                        }
                        graph::ArrayElem::Spread(value) => {
                            self.value(value)?;
                            error.get_or_insert(SPREAD_TAG);
                        }
                    }
                }
                Written::Array(error)
            }
            G::Template(template) => {
                for part in &template.parts {
                    match part {
                        graph::Part::BindingRef(id) => {
                            self.reference(*id)?;
                        }
                        graph::Part::Dynamic(value) => {
                            self.value(value)?;
                        }
                        _ => {}
                    }
                }
                Written::Computed
            }
            G::Binary { op, lhs, rhs, .. } => {
                let left = self.value(lhs)?;
                let right = self.value(rhs)?;
                match (op, left.null(), right.null()) {
                    (graph::BinOp::Eq, Some(a), Some(b)) if a || b => Written::Bool(a == b),
                    (graph::BinOp::Ne, Some(a), Some(b)) if a || b => Written::Bool(a != b),
                    _ => Written::Computed,
                }
            }
            G::Cond { cond, then, otherwise } => match self.value(cond)? {
                Written::Bool(true) => self.value(then)?,
                Written::Bool(false) => self.value(otherwise)?,
                _ => {
                    self.value(then)?;
                    self.value(otherwise)?;
                    Written::Computed
                }
            },
            G::Func {
                func: graph::Func::Call { function, .. },
                ..
            } if !self.result.functions.iter().any(|known| known.name == function) => {
                return Err(format!("function `{function}` has no implementation").into());
            }
            G::Object(_) | G::Func { .. } | G::Unary { .. } | G::Index { .. } | G::Slice { .. } => {
                for operand in value.operands() {
                    self.value(operand)?;
                }
                if matches!(value, G::Object(_)) {
                    Written::Object
                } else {
                    Written::Computed
                }
            }
            G::Context {
                owner: graph::ElementId::Vertex(vertex),
                path,
            } if path.first().is_some_and(|key| key == "history")
                && self.graph.vertices[vertex.0].def.detail::<super::kinds::System>().is_none() =>
            {
                let name = path.get(1).ok_or("history needs a vertex name")?;
                // a state of a member of a composition has a record for each earlier time it was reached
                let composed = |mut at: graph::VertexId| loop {
                    at = *self.graph.containers.get(&graph::ElementId::Vertex(at))?;
                    if self.graph.composes(at) {
                        return Some(at);
                    }
                };
                if let Some(state) =
                    (self.graph.lookup(name, Some(graph::ElementId::Vertex(*vertex)))).and_then(|found| found.vertex())
                    && let Some(composition) = composed(state)
                {
                    if composed(*vertex) != Some(composition) {
                        return Err("the history of a state is read inside its composition".into());
                    }
                    if !(self.graph.vertices[state.0].fields.iter()).any(|id| Self::payload(&self.graph.bindings[id.0].path[0]))
                    {
                        return Err("history target needs a payload field".into());
                    }
                    return Ok(Written::Computed);
                }
                let target = self
                    .graph
                    .vertices
                    .iter()
                    .position(|vertex| vertex.name.as_ref() == Some(name))
                    .map(graph::VertexId)
                    .ok_or("history vertex does not exist")?;
                // the earlier iterations of the innermost group the reader and the step share
                let (group, _) = self.enclosing(target).ok_or("history requires a repetition group")?;
                if !self.all_groups(*vertex).contains(&group) {
                    return Err("history must stay within the current repetition group".into());
                }
                // any payload field locates the step, a field of its own such as local does not
                let binding = (self.graph.vertices[target.0].fields.iter().copied())
                    .find(|id| Self::payload(&self.graph.bindings[id.0].path[0]))
                    .ok_or("history target needs a payload field")?;
                self.across.push(group);
                let reference = self.reference(binding);
                self.across.pop();
                let Written::Payload = reference? else {
                    return Err("history target needs a payload field".into());
                };
                Written::Computed
            }
            G::Context {
                owner: graph::ElementId::Vertex(vertex),
                path,
            } if path.first().is_some_and(|key| key == "arrivals") => {
                let value = self.arrivals(*vertex)?;
                if path.len() == 1 { value } else { Written::Computed }
            }
            G::Context {
                owner: graph::ElementId::Vertex(vertex),
                path,
            } if path.first().is_some_and(|key| key == "accumulator") => {
                self.accumulator(*vertex)?;
                Written::Computed
            }
            G::Context {
                owner: graph::ElementId::Join(id),
                path,
            } if path.first().is_some_and(|key| key == "accumulator" || key == "arrival") => {
                if self.bare_arrival && path == &["arrival"] {
                    Written::Object
                } else if self.bare_arrival && path == &["arrival", "edge"] {
                    let edge = self.graph.joins[id.0].inputs[0];
                    if self.graph.edges[edge.0].name.is_some() {
                        Written::Text
                    } else {
                        Written::Number
                    }
                } else {
                    Written::Computed
                }
            }
            G::Context {
                owner: graph::ElementId::Split(_),
                path,
            } if matches!(path.first().map(String::as_str), Some("item" | "index" | "count")) => Written::Computed,
            G::Context {
                owner: graph::ElementId::Join(join),
                path,
            } if path
                .first()
                .is_some_and(|key| key == "item" || key == "index" || key == "count") =>
            {
                // a join reads the iteration of its own split
                let join = &self.graph.joins[join.0];
                let Some(Group::Round(split)) = self.join_round(join) else {
                    return Err("item, index and count require a join on an each split".into());
                };
                self.round_value(split, &path[0], false)?;
                Written::Computed
            }
            G::Context { owner, path }
                if matches!(owner, graph::ElementId::Vertex(_) | graph::ElementId::Edge(_))
                    && path
                        .first()
                        .is_some_and(|key| key == "item" || key == "index" || key == "count") =>
            {
                let vertex = match *owner {
                    graph::ElementId::Edge(edge) => self.graph.edges[edge.0]
                        .source
                        .vertex()
                        .ok_or("item and index require an each occurrence")?,
                    graph::ElementId::Vertex(vertex) => vertex,
                    _ => unreachable!(),
                };
                let (split, _) = self
                    .each_ancestor(vertex)
                    .ok_or("item and index require an each occurrence")?;
                let innermost = self.enclosing(vertex).is_some_and(|(group, _)| group == Group::Round(split));
                self.round_value(split, &path[0], innermost)?;
                Written::Computed
            }
            G::Context { owner, path } => {
                let Some(first) = path.first() else {
                    return Err("scorer context needs a field".into());
                };
                if (path == &["prior_occurrences"] || path == &["current_value"])
                    || path == &["trace_index"]
                    || first == "actions"
                    || first == super::kinds::SERVED
                {
                    return Ok(Written::Computed);
                }
                if (owner.vertex())
                    .is_some_and(|vertex| self.graph.vertices[vertex.0].def.detail::<super::kinds::System>().is_some())
                {
                    return Ok(Written::Computed);
                }
                if !matches!(first.as_str(), "input" | "output" | "expected" | "metadata") {
                    return Err(format!("unsupported mocking context field {first:?}").into());
                }
                let graph::ElementId::Vertex(vertex) = owner else {
                    return Err("scorer context requires a vertex".into());
                };
                if self.graph.vertices[vertex.0].def.detail::<EventKind>() != Some(&EventKind::Scorer) {
                    return Err("this context requires a scorer vertex".into());
                }
                let parent = *self.parents.get(vertex).ok_or("scorer span needs a parent")?;
                let value = match self.binding(parent, first) {
                    Some(id) => self.reference(id)?,
                    None => Written::Null,
                };
                if path.len() == 1 { value } else { Written::Computed }
            }
            G::DefinitionRef { .. } | G::GraphRef { .. } | G::FieldRef(_) => {
                return Err("graph identities and context values are not supported by agent mocking yet".into());
            }
        })
    }
}
