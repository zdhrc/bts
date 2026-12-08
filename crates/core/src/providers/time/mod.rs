//! The time provider: when a shape's traces begin, and how long its components take to move.
//!
//! An [`arrivals`](SCHEMA) vertex stands beside an agent and says how often its
//! traces arrive and how that varies over the clock. A `clock` vertex in a
//! composition lets its components state a rate in time. The provider lowers nothing.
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
    vertices: &["arrivals", "clock"],
    // the edge from arrivals to the agent they start
    edges: &["control"],
    splits: &[],
    joins: &[],
    transitions: &[],
    // a clock reads the time where it is read
    context: &[NOW, ELAPSED],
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

/// The context key a clock reads the time of day from.
pub const NOW: &str = "now";
/// The context key a clock reads the time since its composition started from.
pub const ELAPSED: &str = "elapsed";

// marks the clock of a composition
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ticking;

static CLOCK: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("clock")
        .extends(kinds::Vertex)
        .describes(Ticking)
        .closed()
        .summary("The clock of the composition it is written in, and of the compositions inside that one. With a clock, a component whose `rate` is text such as \"2/m\" takes time to move: a number over ms, s, m, h or d. A rate that is a number stays a weight and takes no time. Read `now` for the time of day in UTC, as text such as \"2026-03-04T09:15:02.118Z\", and `elapsed` for the seconds since the composition started. Each tells the time where the span that holds the value has got to. A read stands by itself as a field or as an entry of one, and is written inside the composition.")
        .field("now", T::String)
        .value("context.now")
        .field("elapsed", T::Number)
        .value("context.elapsed")
        .requires(NOW, T::String)
        .requires(ELAPSED, T::Number)
        .build()
});

/// A read of a clock.
///
/// Data generation carries it as a value of its own and fills the time in once it
/// knows when the span that holds the value starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// The time of day.
    Now,
    /// The seconds since the composition that holds a clock started.
    Elapsed(VertexId),
}

/// Whether a vertex is the clock of a composition.
pub fn clock(model: &Model, vertex: VertexId) -> bool {
    model.vertices[vertex.0].def.detail::<Ticking>().is_some()
}

/// What a context key of a clock reads.
pub fn reading(model: &Model, vertex: VertexId, key: &str) -> Option<Reading> {
    match key {
        _ if !clock(model, vertex) => None,
        NOW => Some(Reading::Now),
        ELAPSED => Some(Reading::Elapsed(vertex)),
        _ => None,
    }
}

// Reports each read of a clock from outside its composition, and each that does not stand by itself.
// The time is filled in when the spans of a trace are laid out, so a read is the whole of a field or
// of an entry in one, here and in every field that hands it on.
fn stands(model: &Model, diags: &mut Diags) {
    let read = |value: &Value| match value {
        Value::BindingRef(id, range) => Some((*id, *range)),
        _ => None,
    };
    let of_clock = |id: bts_lang::BindingId| {
        let binding = &model.bindings[id.0];
        !binding.property && binding.owner.vertex().is_some_and(|vertex| clock(model, vertex))
    };
    // the fields that are a read of a clock and nothing else, found until no more are
    let mut carry: Vec<bool> = vec![false; model.bindings.len()];
    loop {
        let before = carry.iter().filter(|carries| **carries).count();
        for (index, binding) in model.bindings.iter().enumerate() {
            carry[index] |= !binding.property && read(&binding.value).is_some_and(|(id, _)| of_clock(id) || carry[id.0]);
        }
        if carry.iter().filter(|carries| **carries).count() == before {
            break;
        }
    }
    const ALONE: &str =
        "the time a clock reads stands by itself as a field or as an entry of one, and is not compared or computed with";
    // `within` is where the value is written, for a read inside text, which keeps no place of its own
    fn check(value: &Value, whole: bool, within: SrcRange, timed: &dyn Fn(bts_lang::BindingId) -> bool, diags: &mut Diags) {
        match value {
            Value::BindingRef(id, range) if timed(*id) => {
                if !whole {
                    diags.push(fail(*range, ALONE));
                }
            }
            Value::Object(object) => (object.elem.iter()).for_each(|field| check(&field.value, whole, within, timed, diags)),
            Value::Array(array) => {
                for item in &array.elem {
                    match item {
                        bts_lang::ArrayElem::Item(value) => check(value, whole, within, timed, diags),
                        bts_lang::ArrayElem::Spread(value) => check(value, false, within, timed, diags),
                    }
                }
            }
            Value::Template(template) => {
                for part in &template.parts {
                    match part {
                        bts_lang::Part::BindingRef(id) if timed(*id) => diags.push(fail(within, ALONE)),
                        bts_lang::Part::Dynamic(value) => check(value, false, within, timed, diags),
                        _ => {}
                    }
                }
            }
            value => (value.operands().into_iter()).for_each(|operand| check(operand, false, within, timed, diags)),
        }
    }
    // A clock is read inside its composition, which is where its time passes. The composition reads
    // it in its own body, and hands on what it read to whatever is outside.
    let inside = |reader: ElementId, clock: VertexId| {
        let Some(holder) = model.containers.get(&ElementId::Vertex(clock)) else {
            return true;
        };
        let mut at = match reader {
            ElementId::Vertex(vertex) => Some(vertex),
            ElementId::Edge(edge) | ElementId::Connection(edge, _) => model.edges[edge.0].source.vertex(),
            ElementId::Split(split) => model.splits[split.0].source.vertex(),
            ElementId::Join(join) => model.joins[join.0].target.vertex(),
        };
        while let Some(vertex) = at {
            if vertex == *holder {
                return true;
            }
            at = model.containers.get(&ElementId::Vertex(vertex)).copied();
        }
        false
    };
    fn reads(value: &Value, found: &mut Vec<(bts_lang::BindingId, Option<SrcRange>)>) {
        match value {
            Value::BindingRef(id, range) => found.push((*id, Some(*range))),
            Value::Template(template) => {
                for part in &template.parts {
                    match part {
                        bts_lang::Part::BindingRef(id) => found.push((*id, None)),
                        bts_lang::Part::Dynamic(value) => reads(value, found),
                        _ => {}
                    }
                }
            }
            value => (value.operands().into_iter()).for_each(|operand| reads(operand, found)),
        }
    }
    for binding in &model.bindings {
        let mut found = Vec::new();
        reads(&binding.value, &mut found);
        for (id, range) in found {
            if let Some(clock) = model.bindings[id.0].owner.vertex().filter(|_| of_clock(id))
                && !inside(binding.owner, clock)
            {
                diags.push(fail(
                    range.unwrap_or(binding.range),
                    "a clock is read inside its composition, so read it in a field of the composition and read that field here",
                ));
            }
        }
    }
    let timed = |id: bts_lang::BindingId| of_clock(id) || carry[id.0];
    for binding in &model.bindings {
        // what a clock reads is its own to say
        if binding.owner.vertex().is_some_and(|vertex| clock(model, vertex)) {
            continue;
        }
        check(&binding.value, !binding.property, binding.range, &timed, diags);
    }
}

/// The kinds of the time provider.
pub const KINDS: &[fn() -> KindDef] = &[|| ARRIVALS.clone().into(), || CLOCK.clone().into()];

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

    /// The arrivals of a shape, the edge from each to its agent, and its clocks.
    fn elements(&self, model: &Model) -> Vec<ElementId> {
        let mut elements: Vec<ElementId> = (model.vertices.iter().enumerate())
            .filter(|(_, vertex)| vertex.def.detail::<Ticking>().is_some())
            .map(|(index, _)| ElementId::Vertex(VertexId(index)))
            .collect();
        for vertex in stated(model) {
            elements.push(ElementId::Vertex(vertex));
            elements.extend(leads(model, vertex).map(|(edge, _)| ElementId::Edge(edge)));
        }
        elements
    }

    /// Each arrivals vertex states a rate and leads to one agent, an agent is started by one of them at most,
    /// a timed rate has a clock in reach, and a read of a clock stands by itself.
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
        // a rate written as text is timed, and takes a clock in the composition or in one around it
        for (index, vertex) in model.vertices.iter().enumerate() {
            let timed = (vertex.props.iter())
                .map(|id| &model.bindings[id.0])
                .find(|binding| binding.path == ["rate"] && vertex.def.detail::<Arriving>().is_none());
            let Some((at, Value::Str(text))) = timed.map(|binding| (binding.range, &binding.value)) else {
                continue;
            };
            if let Err(what) = rate(text) {
                diags.push(fail(at, what));
            }
            let mut around = model.containers.get(&ElementId::Vertex(VertexId(index)));
            let mut kept = false;
            while let Some(holder) = around {
                kept |= (model.vertices.iter().enumerate()).any(|(inside, vertex)| {
                    vertex.def.detail::<Ticking>().is_some()
                        && model.containers.get(&ElementId::Vertex(VertexId(inside))) == Some(holder)
                });
                around = model.containers.get(&ElementId::Vertex(*holder));
            }
            if !kept {
                diags.push(fail(
                    at,
                    "a rate written as text is timed, and takes a `(clock:clock)` in the composition or in one around it",
                ));
            }
        }
        stands(model, &mut diags);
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
