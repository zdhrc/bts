//! The time provider: when a shape's traces begin.
//!
//! An [`arrivals`](SCHEMA) vertex stands beside an agent and says how often its
//! traces arrive and how that varies over the clock. The provider lowers nothing.
//! It joins a provider that lowers a model through [`With`](super::With), and a
//! host reads what a shape states with [`arrivals`].

pub mod skill;

use crate::mocking::data::Distribution;
use crate::providers::agent::kinds::Role;
use bts_lang::{
    Diag, DiagPhase, Diags, EdgeId, ElementId, FieldType as T, KindDef, Model, SrcRange, Value, VertexId, VertexKind, ext,
    kinds,
};
use std::sync::LazyLock;

/// The time provider: its kinds and its guidance.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bundle;

impl super::Bundle for Bundle {
    const ID: &'static str = "time";
}

/// What the time provider declares.
pub const SCHEMA: bts_lang::ProviderSchema<'static> = bts_lang::ProviderSchema {
    id: "time",
    name: "Time",
    definitions: &[],
    vertices: &["arrivals"],
    // the edge from arrivals to the agent they start
    edges: &["control"],
    splits: &[],
    joins: &[],
    transitions: &[],
    context: &[],
    functions: &[],
    kinds: KINDS,
    // arrivals start an agent, so a shape that declares this gets the agent provider too
    requires: &[crate::providers::agent::lowering::SCHEMA.id],
    joined: &[],
};

// marks the kind, so a kind an author derives from it is found as well
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Arriving;

static ARRIVALS: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("arrivals")
        .extends(kinds::Vertex)
        .describes(Arriving)
        .closed()
        .summary("How often the traces of the agent it leads to begin. `rate` is a number over a unit, as in \"20/h\", with ms, s, m, h or d. `dist` says how busy each moment is: uniform, daily, weekly, business, or an expression over hour, weekday, day and t.")
        .property("rate", T::String)
        .required()
        .property("dist", T::String)
        .default("uniform")
        .build()
});

/// The kinds of the time provider.
pub const KINDS: &[fn() -> KindDef] = &[|| ARRIVALS.clone().into()];

/// How often the traces of one agent begin, as a shape states it.
#[derive(Debug, Clone)]
pub struct Arrivals {
    /// The agent whose traces these are.
    pub agent: VertexId,
    /// Traces in a second.
    pub rate: f64,
    /// How busy each moment of the window is.
    pub distribution: Distribution,
}

/// Traces in a second, from a number over a unit such as `20/h` or `0.5/m`.
pub fn rate(text: &str) -> Result<f64, String> {
    let units = [("/ms", 0.001), ("/s", 1.0), ("/m", 60.0), ("/h", 3_600.0), ("/d", 86_400.0)];
    let Some((number, seconds)) = (units.iter()).find_map(|(unit, seconds)| Some((text.strip_suffix(unit)?, seconds))) else {
        return Err("rate must end in /ms, /s, /m, /h, or /d".to_owned());
    };
    let number = number
        .parse::<f64>()
        .map_err(|_| "rate must start with a number".to_owned())?;
    if !number.is_finite() || number <= 0.0 {
        return Err("rate must be greater than zero".to_owned());
    }
    Ok(number / seconds)
}

fn stated(model: &Model) -> impl Iterator<Item = VertexId> + '_ {
    (model.vertices.iter().enumerate())
        .filter(|(_, vertex)| vertex.def.detail::<Arriving>().is_some())
        .map(|(index, _)| VertexId(index))
}

fn leads(model: &Model, vertex: VertexId) -> impl Iterator<Item = (EdgeId, &bts_lang::Edge)> + '_ {
    (model.edges.iter().enumerate())
        .filter(move |(_, edge)| edge.source == ElementId::Vertex(vertex))
        .map(|(index, edge)| (EdgeId(index), edge))
}

fn fail(range: SrcRange, what: impl Into<String>) -> Diag {
    Diag {
        when: DiagPhase::Validation,
        what: what.into(),
        r#where: range,
    }
}

// one arrivals vertex, read: the agent it starts and what it states, or where it is wrong
fn read(model: &Model, vertex: VertexId) -> Result<Arrivals, Diag> {
    let declared = &model.vertices[vertex.0];
    let prop = |key: &str| {
        (declared.props.iter())
            .map(|id| &model.bindings[id.0])
            .find(|binding| binding.path == [key])
    };
    let text = |key: &str| match prop(key) {
        None => Ok(None),
        Some(binding) => match &binding.value {
            Value::Str(text) => Ok(Some((binding.range, text.as_str()))),
            _ => Err(fail(
                binding.range,
                format!("`{key}` is written as a string that does not change"),
            )),
        },
    };
    let Some((at, stated)) = text("rate")? else {
        return Err(fail(declared.range, "arrivals state a `rate`, as in `rate: \"20/h\"`"));
    };
    let rate = rate(stated).map_err(|what| fail(at, what))?;
    let distribution = match text("dist")? {
        // arrivals come at random moments, evenly likely across the window
        None => "uniform".parse().expect("the uniform preset parses"),
        Some((at, stated)) => stated
            .parse()
            .map_err(|error: crate::mocking::data::RateError| fail(at, error.to_string()))?,
    };
    let mut targets = leads(model, vertex);
    let (Some((_, edge)), None) = (targets.next(), targets.next()) else {
        return Err(fail(declared.range, "arrivals lead to one agent with one `control` edge"));
    };
    let agent = (edge.target.vertex()).filter(|agent| model.vertices[agent.0].def.detail::<Role>() == Some(&Role::Agent));
    let (Some(agent), true) = (agent, edge.def.control().is_some() && edge.def.call().is_none()) else {
        return Err(fail(edge.range, "arrivals lead to one agent with one `control` edge"));
    };
    Ok(Arrivals {
        agent,
        rate,
        distribution,
    })
}

/// What a shape states about when the traces of each agent begin, in the order written.
///
/// Empty when the shape states none. A compiled shape reads without a failure, since
/// compiling it checks each one.
pub fn arrivals(model: &Model) -> Result<Vec<Arrivals>, Diag> {
    stated(model).map(|vertex| read(model, vertex)).collect()
}

impl super::Contributor for Bundle {
    fn schema(&self) -> bts_lang::ProviderSchema<'static> {
        SCHEMA
    }

    /// The arrivals of a shape and the edge from each to its agent.
    fn elements(&self, model: &Model) -> Vec<ElementId> {
        let mut elements = Vec::new();
        for vertex in stated(model) {
            elements.push(ElementId::Vertex(vertex));
            elements.extend(leads(model, vertex).map(|(edge, _)| ElementId::Edge(edge)));
        }
        elements
    }

    /// Each arrivals vertex states a rate and leads to one agent, and an agent is started by one of them at most.
    fn walked(&self, model: &Model) -> Diags {
        let mut diags = model.unsupported(&SCHEMA, &self.elements(model));
        let mut started = Vec::new();
        for vertex in stated(model) {
            match read(model, vertex) {
                Err(diag) => diags.push(diag),
                Ok(read) if started.contains(&read.agent) => diags.push(fail(
                    model.vertices[vertex.0].range,
                    "this agent already has arrivals, and an agent is started by one of them",
                )),
                Ok(read) => started.push(read.agent),
            }
        }
        diags
    }

    fn guidance(&self) -> super::Guidance {
        super::Guidance {
            workflow: skill::WORKFLOW,
            presentation: "",
            definitions: skill::DEFINITIONS,
        }
    }
}
