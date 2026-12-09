//! The time provider: the clock of a composition, the timers that say how long things take,
//! and how often an agent is started.
//!
//! A `clock` vertex in a composition is its timeline. A [`timer`](SCHEMA) vertex is a stretch
//! of that time: as a state of a component it holds what leaves it until its time is up, and a
//! component that times the actions of the others gives them their timing. A graph whose timer
//! loops through `start` says how often the agent it leads to begins. The provider lowers
//! nothing. It joins a provider that lowers a model through [`With`](super::With), and a host
//! reads what a shape states with [`starts`].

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
    definitions: &[STARTING],
    vertices: &["timer", "clock", "graph"],
    // the edge from a graph that starts an agent to the agent, and the action its timer loops through
    edges: &["control", "start"],
    splits: &[],
    joins: &[],
    transitions: &[],
    // a clock reads the time where it is read
    context: &[NOW, ELAPSED],
    functions: &[],
    kinds: KINDS,
    // a graph starts an agent, so a shape that declares this gets the agent provider too
    requires: &[crate::providers::agent::lowering::SCHEMA.id],
    joined: &[],
};

/// The action a timer loops through to start the agent its graph leads to.
pub const START: &str = "start";

const STARTING: bts_lang::semantics::Source = bts_lang::semantics::Source {
    name: "time.bt",
    text: "+(start:edge)-|:extends|->(action);",
};

// marks the kind, so a kind an author derives from it is found as well
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Timing;

static TIMER: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("timer")
        .extends(kinds::Vertex)
        .describes(Timing)
        .summary("A stretch of time. State `rate`, a number over a unit as in \"2/m\", for a time that varies around that pace, or `duration` for a time that is exact, an `amount` with a `unit` of ms, s, m, h or d as in `duration: {amount: 90, unit: \"s\"}`, where the unit is seconds when left out. In a graph a system holds, `after` is how far the system's clock has run before the state is entered, written the same way. As a state of a component, a step of the component that leaves it waits until its time is up, an action it emits or a `control` edge. In a graph that times the actions of other components, an action written on an edge out of it happens once its time is up. Between two steps of a flow, the next step starts that much later. On a timer that loops through `start`, `dist` says how busy each moment is: uniform, daily, weekly, business, or an expression over hour, weekday, day and t.")
        .property("rate", T::String)
        .property("duration", T::Object)
        .property("after", T::Object)
        .property("dist", T::String)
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
        .summary("The clock of the composition it is written in, and of the compositions inside that one. Every timer in the composition measures against it. Read `now` for the time of day in UTC, as text such as \"2026-03-04T09:15:02.118Z\", and `elapsed` for the seconds since the composition started. Each tells the time where the span that holds the value has got to. A read stands by itself as a field or as an entry of one, and is written inside the composition.")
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
pub const KINDS: &[fn() -> KindDef] = &[|| TIMER.clone().into(), || CLOCK.clone().into()];

/// Whether a vertex is a timer.
pub fn timer(model: &Model, vertex: VertexId) -> bool {
    model.vertices[vertex.0].def.detail::<Timing>().is_some()
}

/// How long one visit to a timer takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Span {
    /// A time that varies, this many times a second on average.
    Rate(f64),
    /// This many seconds, exactly.
    Fixed(f64),
}

/// How long a timer takes, from the properties it states once they are computed.
pub fn span<'a>(stated: impl Fn(&str) -> Option<Stated<'a>>) -> Result<Span, String> {
    const ONE: &str = "a timer states a `rate`, as in `rate: \"2/m\"`, or a `duration`, and not both";
    match (stated("rate"), stated("duration")) {
        (Some(Stated::Text(text)), None) => rate(text).map(Span::Rate),
        (Some(_), None) => Err("`rate` is text such as \"2/m\"".to_owned()),
        (None, Some(Stated::Length(seconds))) => seconds.map(Span::Fixed),
        (None, Some(_)) => Err(WRITTEN.to_owned()),
        _ => Err(ONE.to_owned()),
    }
}

const WRITTEN: &str = "a length of time is an `amount` with its `unit`, as in `{amount: 90, unit: \"s\"}`";

/// How far a clock has run before a timer is entered, in seconds, when the timer states `after`.
pub fn after<'a>(stated: impl Fn(&str) -> Option<Stated<'a>>) -> Result<Option<f64>, String> {
    match stated("after") {
        None => Ok(None),
        Some(Stated::Length(seconds)) => seconds.map(Some),
        Some(_) => Err(WRITTEN.to_owned()),
    }
}

/// The seconds in a length of time, from its entries once they are computed.
pub fn length<'a>(entries: impl Iterator<Item = (&'a str, Stated<'a>)>) -> Result<f64, String> {
    let (mut amount, mut seconds) = (None, 1.0);
    for (key, stated) in entries {
        match (key, stated) {
            ("amount", Stated::Number(number)) if number.is_finite() && number >= 0.0 => amount = Some(number),
            ("amount", Stated::Number(_)) => return Err("`amount` is a number that is zero or more".to_owned()),
            ("amount", _) => return Err("`amount` is a number".to_owned()),
            ("unit", Stated::Text(text)) => seconds = unit(text)?,
            ("unit", _) => return Err("`unit` is ms, s, m, h or d".to_owned()),
            _ => return Err(WRITTEN.to_owned()),
        }
    }
    amount.map(|amount| amount * seconds).ok_or_else(|| WRITTEN.to_owned())
}

/// How long a timer holds and how far its clock has run before it is entered, as the timer writes them.
///
/// A timer that is no timer, or one that states nothing, holds for no time. A length that is
/// computed is not known here and is an error.
pub fn stated(model: &Model, vertex: VertexId) -> Result<(Option<Span>, Option<f64>), String> {
    if !timer(model, vertex) {
        return Ok((None, None));
    }
    let read = |key: &str| written(model, vertex, key).map(|(_, stated)| stated);
    if ["rate", "duration", "after"]
        .iter()
        .any(|key| read(key) == Some(Stated::Other))
    {
        return Err("a timer of a system states a rate or a length that does not change".to_owned());
    }
    let span = match (read("rate"), read("duration")) {
        (None, None) => None,
        _ => Some(span(read)?),
    };
    Ok((span, after(read)?))
}

/// A property of a timer, computed.
#[derive(Debug, Clone, PartialEq)]
pub enum Stated<'a> {
    /// Text.
    Text(&'a str),
    /// A number.
    Number(f64),
    /// A length of time in seconds, or what is wrong with how it is written.
    Length(Result<f64, String>),
    /// Anything else.
    Other,
}

/// The seconds in a unit of time: ms, s, m, h or d.
pub fn unit(text: &str) -> Result<f64, String> {
    match text {
        "ms" => Ok(0.001),
        "s" => Ok(1.0),
        "m" => Ok(60.0),
        "h" => Ok(3_600.0),
        "d" => Ok(86_400.0),
        _ => Err("`unit` is ms, s, m, h or d".to_owned()),
    }
}

/// How often one agent is started, as a shape states it.
#[derive(Debug, Clone)]
pub struct Starts {
    /// The agent that is started.
    pub agent: VertexId,
    /// Starts in a second.
    pub rate: f64,
    /// How busy each moment of the window is.
    pub distribution: Distribution,
}

/// Times in a second, from a number over a unit such as `20/h` or `0.5/m`.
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

fn fail(range: SrcRange, what: impl Into<String>) -> Diag {
    Diag {
        when: DiagPhase::Validation,
        what: what.into(),
        r#where: range,
    }
}

fn within(model: &Model, element: ElementId, graph: VertexId) -> bool {
    let mut at = model.containers.get(&element);
    while let Some(holder) = at {
        if *holder == graph {
            return true;
        }
        at = model.containers.get(&ElementId::Vertex(*holder));
    }
    false
}

// the timers of a graph that loop through `start`, each with the edge that does
fn looping(model: &Model, graph: VertexId) -> impl Iterator<Item = (VertexId, EdgeId)> + '_ {
    (model.edges.iter().enumerate())
        .filter(move |(index, edge)| model.derives(&edge.kind, START) && within(model, ElementId::Edge(EdgeId(*index)), graph))
        .filter_map(|(index, edge)| Some((edge.source.vertex()?, EdgeId(index))))
}

// the graphs that start something: each holds an edge that is a `start`, and is in no other graph
fn starting(model: &Model) -> Vec<VertexId> {
    let mut graphs = Vec::new();
    for (index, edge) in model.edges.iter().enumerate() {
        if !model.derives(&edge.kind, START) {
            continue;
        }
        let mut at = model.containers.get(&ElementId::Edge(EdgeId(index))).copied();
        while let Some(holder) = at {
            match model.containers.get(&ElementId::Vertex(holder)) {
                Some(around) => at = Some(*around),
                None => break,
            }
        }
        if let Some(graph) = at.filter(|graph| !graphs.contains(graph)) {
            graphs.push(graph);
        }
    }
    graphs
}

fn leads(model: &Model, vertex: VertexId) -> impl Iterator<Item = (EdgeId, &bts_lang::Edge)> + '_ {
    (model.edges.iter().enumerate())
        .filter(move |(index, edge)| {
            edge.source == ElementId::Vertex(vertex) && !within(model, ElementId::Edge(EdgeId(*index)), vertex)
        })
        .map(|(index, edge)| (EdgeId(index), edge))
}

// a property of a vertex that is written as text or a number that does not change
fn written<'a>(model: &'a Model, vertex: VertexId, key: &str) -> Option<(SrcRange, Stated<'a>)> {
    let binding = (model.vertices[vertex.0].props.iter())
        .map(|id| &model.bindings[id.0])
        .find(|binding| binding.path == [key])?;
    Some((binding.range, plain(model, &binding.value)))
}

// a value as it is written, when it is text, a number or a length of time made of those
fn plain<'a>(model: &'a Model, mut value: &'a Value) -> Stated<'a> {
    // an entry of an object that is computed is a binding of its own
    for _ in 0..model.bindings.len() {
        let Value::BindingRef(id, _) = value else { break };
        value = &model.bindings[id.0].value;
    }
    match value {
        Value::Str(text) => Stated::Text(text),
        Value::Num(bts_lang::Number::Int(number)) => Stated::Number(*number as f64),
        Value::Num(bts_lang::Number::Float(number)) => Stated::Number(*number),
        Value::Object(object) => {
            let entries: Vec<(&str, Stated<'a>)> = (object.elem.iter())
                .map(|field| (field.key.as_str(), plain(model, &field.value)))
                .collect();
            // an amount that is computed is checked when it is
            match entries
                .iter()
                .any(|(key, stated)| matches!(*key, "amount" | "unit") && *stated == Stated::Other)
            {
                true => Stated::Other,
                false => Stated::Length(length(entries.into_iter())),
            }
        }
        _ => Stated::Other,
    }
}

// one graph that starts an agent, read: the agent and how often, or where it is wrong
fn read(model: &Model, graph: VertexId) -> Result<Starts, Diag> {
    let declared = &model.vertices[graph.0];
    const LOOP: &str = "a graph that starts an agent has one timer that leads back to itself through `start`, as in `(between:timer{rate: \"20/h\"})-|:start|->(between)`";
    let mut loops = looping(model, graph);
    let (Some((timer, edge)), None) = (loops.next(), loops.next()) else {
        return Err(fail(declared.range, LOOP));
    };
    if !self::timer(model, timer) || model.edges[edge.0].target != ElementId::Vertex(timer) {
        return Err(fail(model.edges[edge.0].range, LOOP));
    }
    let rate = match written(model, timer, "rate") {
        Some((at, Stated::Text(text))) => rate(text).map_err(|what| fail(at, what))?,
        Some((at, _)) => return Err(fail(at, "`rate` is written as a string that does not change")),
        None => {
            return Err(fail(
                model.vertices[timer.0].range,
                "a timer that starts an agent states a `rate`, as in `rate: \"20/h\"`",
            ));
        }
    };
    let distribution = match written(model, timer, "dist") {
        // starts come at random moments, evenly likely across the window
        None => "uniform".parse().expect("the uniform preset parses"),
        Some((at, Stated::Text(text))) => text
            .parse()
            .map_err(|error: crate::mocking::data::RateError| fail(at, error.to_string()))?,
        Some((at, _)) => return Err(fail(at, "`dist` is written as a string that does not change")),
    };
    const ONE: &str = "a graph that starts an agent leads to one agent with one `control` edge";
    let mut targets = leads(model, graph);
    let (Some((_, edge)), None) = (targets.next(), targets.next()) else {
        return Err(fail(declared.range, ONE));
    };
    let agent = (edge.target.vertex()).filter(|agent| model.vertices[agent.0].def.detail::<Role>() == Some(&Role::Agent));
    let (Some(agent), true) = (agent, edge.def.control().is_some() && edge.def.call().is_none()) else {
        return Err(fail(edge.range, ONE));
    };
    Ok(Starts {
        agent,
        rate,
        distribution,
    })
}

/// How often each agent is started, as a shape states it, in the order written.
///
/// Empty when the shape states none. A compiled shape reads without a failure, since
/// compiling it checks each one.
pub fn starts(model: &Model) -> Result<Vec<Starts>, Diag> {
    starting(model).into_iter().map(|graph| read(model, graph)).collect()
}

impl super::Contributor for Bundle {
    fn schema(&self) -> bts_lang::ProviderSchema<'static> {
        SCHEMA
    }

    /// The clocks and timers of a shape, and each graph that starts an agent with what is in it.
    fn elements(&self, model: &Model) -> Vec<ElementId> {
        let mut elements: Vec<ElementId> = (model.vertices.iter().enumerate())
            .filter(|(_, vertex)| vertex.def.detail::<Ticking>().is_some() || vertex.def.detail::<Timing>().is_some())
            .map(|(index, _)| ElementId::Vertex(VertexId(index)))
            .collect();
        for graph in starting(model) {
            elements.push(ElementId::Vertex(graph));
            elements.extend(leads(model, graph).map(|(edge, _)| ElementId::Edge(edge)));
            elements.extend(looping(model, graph).map(|(_, edge)| ElementId::Edge(edge)));
        }
        elements
    }

    /// Each timer states how long it takes, a timer in a composition has a clock in reach, each graph
    /// that starts an agent leads to one, an agent is started by one of them at most, and a read of a
    /// clock stands by itself.
    fn walked(&self, model: &Model) -> Diags {
        let mut diags = model.unsupported(&SCHEMA, &self.elements(model));
        let mut started = Vec::new();
        for graph in starting(model) {
            match read(model, graph) {
                Err(diag) => diags.push(diag),
                Ok(read) if started.contains(&read.agent) => diags.push(fail(
                    model.vertices[graph.0].range,
                    "this agent is already started by another graph, and an agent is started by one",
                )),
                Ok(read) => started.push(read.agent),
            }
        }
        for (index, vertex) in model.vertices.iter().enumerate() {
            let id = VertexId(index);
            if vertex.def.detail::<Timing>().is_none() {
                // a rate in time is a timer's to state
                if let Some((at, Stated::Text(_))) = written(model, id, "rate") {
                    diags.push(fail(
                        at,
                        "a rate here is a number, the weight a component moves with, and a rate in time is stated on a `timer`",
                    ));
                }
                continue;
            }
            // what is written as it stands is checked here, and what is computed is checked when it is
            let fixed = |key: &str| written(model, id, key).filter(|(_, stated)| *stated != Stated::Other);
            let computed = ["rate", "duration"]
                .iter()
                .any(|key| written(model, id, key).is_some_and(|(_, stated)| stated == Stated::Other));
            if !computed && let Err(what) = span(|key| fixed(key).map(|(_, stated)| stated)) {
                diags.push(fail(vertex.range, what));
            }
            if let Some((at, stated)) = fixed("after")
                && let Err(what) = after(|_| Some(stated.clone()))
            {
                diags.push(fail(at, what));
            }
            if let Some((at, Stated::Text(text))) = fixed("dist")
                && let Err(error) = text.parse::<Distribution>()
            {
                diags.push(fail(at, error.to_string()));
            }
            // a timer in a composition measures against the clock of that composition or of one around it
            let mut around = model.containers.get(&ElementId::Vertex(id));
            let (mut composed, mut kept) = (false, false);
            while let Some(holder) = around {
                composed |= model.composes(*holder);
                kept |= (model.vertices.iter().enumerate()).any(|(inside, vertex)| {
                    vertex.def.detail::<Ticking>().is_some()
                        && model.containers.get(&ElementId::Vertex(VertexId(inside))) == Some(holder)
                });
                around = model.containers.get(&ElementId::Vertex(*holder));
            }
            if composed && !kept {
                diags.push(fail(
                    vertex.range,
                    "a timer in a composition measures against its clock, so write a `(clock:clock)` in the composition or in one around it",
                ));
            }
        }
        // a timer that is a state holds a step of its component or an action it times, and one of the two
        let mut seen = Vec::new();
        for holder in (0..model.vertices.len()).map(VertexId).filter(|id| model.composes(*id)) {
            let Ok(layout) = model.composition(holder) else {
                continue;
            };
            for member in &layout.members {
                for state in member.states.iter().filter(|state| timer(model, **state)) {
                    if seen.contains(state) {
                        continue;
                    }
                    seen.push(*state);
                    let role = |wanted: fn(bts_lang::Role) -> bool| {
                        (member.moves.get(state).into_iter().flatten()).any(|step| wanted(step.role))
                    };
                    let own = role(|role| matches!(role, bts_lang::Role::Internal | bts_lang::Role::Emit));
                    let times = role(|role| role == bts_lang::Role::Time);
                    let what = match (own, times) {
                        (false, false) => {
                            "nothing waits on this timer, since an action a component accepts and an exit take no time: \
                             time the action from a graph of its own, or leave the timer by a `control` edge"
                        }
                        (true, true) => {
                            "this timer holds both a step of its component and an action it times, so write them from two states"
                        }
                        _ => continue,
                    };
                    diags.push(fail(model.vertices[state.0].range, what));
                }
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
