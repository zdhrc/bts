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
use std::ops::{Bound, RangeBounds, RangeInclusive};
use std::sync::LazyLock;
use std::time::Duration;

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

static STARTING: LazyLock<bts_lang::EdgeKind> = LazyLock::new(|| {
    ext::edge(START)
        .extends(kinds::Action)
        .describes(kinds::ClockTransition)
        .summary("Start the agents of this arrival graph when its timer fires. A reset takes effect after the guard.")
        .build()
});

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
        .property("invariant", T::Boolean)
        .property("urgent", T::Boolean)
        .property("dist", T::String)
        .property("workload", T::Any)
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
        .describes(bts_lang::ObjectComparison(ELAPSED))
        .closed()
        .summary("The clock of the composition it is written in, and of the compositions inside that one. Every timer in the composition measures against it. Read `now` for the time of day in UTC, as text such as \"2026-03-04T09:15:02.118Z\", and `elapsed` for the seconds since the composition started. Each tells the time where the span that holds the value has got to. Read the clock inside its composition. In a system timing graph, compare `elapsed` or a difference such as `clock.elapsed - recovery.elapsed` with a fixed duration in a control edge guard or a state invariant. A control edge can reset named clocks together with `reset: [(recovery), (retry)]`. Other reads stand alone as fields or entries.")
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
    let inside = |reader: ElementId, clock: VertexId, guard: bool| {
        let Some(holder) = model.containers.get(&ElementId::Vertex(clock)) else {
            return true;
        };
        if guard
            && let Some(tool) = reader.vertex()
            && let Some(system) = crate::providers::agent::lowering::system(model, tool)
        {
            return system == *holder;
        }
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
                && !inside(binding.owner, clock, binding.property && binding.path == ["guard"])
            {
                diags.push(fail(
                    range.unwrap_or(binding.range),
                    "a clock is read inside its composition, so read it in a field of the composition and read that field here",
                ));
            }
        }
    }
    let timed = |id: bts_lang::BindingId| of_clock(id) || carry[id.0];
    let mut conditions = std::collections::HashSet::new();
    for (index, vertex) in model.vertices.iter().enumerate() {
        if vertex.def.detail::<bts_lang::ext::Serving>().is_some() {
            for id in vertex.props.iter().filter(|id| model.bindings[id.0].path == ["guard"]) {
                let binding = &model.bindings[id.0];
                conditions.insert(id.0);
                if crate::providers::agent::lowering::system(model, VertexId(index)).is_none()
                    || !reads_clock(model, &binding.value)
                {
                    diags.push(fail(
                        binding.range,
                        "a tool guard compares a clock of the system that answers it",
                    ));
                } else if let Err(what) = predicate(model, &binding.value) {
                    diags.push(fail(binding.range, what));
                }
            }
        }
        let system = vertex.def.detail::<crate::providers::agent::kinds::System>().is_some();
        if !system && !model.composes(VertexId(index)) {
            continue;
        }
        let Ok(layout) = model.composition(VertexId(index)) else {
            continue;
        };
        for member in layout.members {
            let autonomous = system && member.accepts.is_empty();
            let mut check_condition = |props: &[bts_lang::BindingId], name: &str| {
                for id in props.iter().filter(|id| model.bindings[id.0].path == [name]) {
                    if name == "guard" && !autonomous && !reads_clock(model, &model.bindings[id.0].value) {
                        continue;
                    }
                    conditions.insert(id.0);
                    let binding = &model.bindings[id.0];
                    let checked = match binding.owner {
                        ElementId::Edge(edge) if name == "reset" => resets(model, VertexId(index), edge).map(|_| ()),
                        _ if name == "urgent" => match binding.value {
                            Value::Bool(_) => Ok(()),
                            _ => Err("an urgent state takes a constant true or false".into()),
                        },
                        _ => predicate(model, &binding.value).map(|_| ()),
                    };
                    if let Err(what) = checked {
                        diags.push(fail(binding.range, what));
                    }
                }
            };
            for state in member.states {
                check_condition(&model.vertices[state.0].props, "invariant");
                check_condition(&model.vertices[state.0].props, "urgent");
            }
            for step in member
                .moves
                .values()
                .flatten()
                .filter(|step| autonomous || step.role != bts_lang::Role::Internal)
            {
                check_condition(&model.edges[step.edge.0].props, "guard");
                if autonomous {
                    check_condition(&model.edges[step.edge.0].props, "reset");
                }
            }
        }
    }
    for graph in starting(model) {
        for (i, edge) in model.edges.iter().enumerate() {
            if within(model, ElementId::Edge(EdgeId(i)), graph)
                && (model.derives(&edge.kind, START) || edge.def.control().is_some())
            {
                conditions.extend(
                    edge.props
                        .iter()
                        .filter(|id| matches!(model.bindings[id.0].path[0].as_str(), "guard" | "reset"))
                        .map(|id| id.0),
                );
            }
        }
    }
    for (index, binding) in model.bindings.iter().enumerate() {
        if conditions.contains(&index) {
            continue;
        }
        if binding.property && binding.path == ["reset"] && matches!(binding.owner, ElementId::Edge(_)) {
            diags.push(fail(
                binding.range,
                "`reset` belongs on a control edge of a system timing graph",
            ));
        }
        if binding.property && binding.path == ["urgent"] && binding.owner.vertex().is_some_and(|v| timer(model, v)) {
            diags.push(fail(binding.range, "urgency belongs on a state of a component"));
        }
        if binding.property && binding.path == ["invariant"] && binding.owner.vertex().is_some_and(|v| timer(model, v)) {
            diags.push(fail(
                binding.range,
                "a timer invariant belongs on a state of a system timing graph",
            ));
        }
        // what a clock reads is its own to say
        if binding.owner.vertex().is_some_and(|vertex| clock(model, vertex)) {
            continue;
        }
        check(&binding.value, !binding.property, binding.range, &timed, diags);
    }
}

/// The kinds of the time provider.
pub const KINDS: &[fn() -> KindDef] = &[|| TIMER.clone().into(), || CLOCK.clone().into(), || STARTING.clone().into()];

/// Whether a vertex is a timer.
pub fn timer(model: &Model, vertex: VertexId) -> bool {
    model.vertices[vertex.0].def.detail::<Timing>().is_some()
}

// round strict bounds inward by a nanosecond to keep single instants
fn window(bounds: impl RangeBounds<Duration>) -> Option<RangeInclusive<Duration>> {
    let tick = Duration::from_nanos(1);
    let first = match bounds.start_bound() {
        Bound::Included(at) => *at,
        Bound::Excluded(at) => at.checked_add(tick)?,
        Bound::Unbounded => Duration::ZERO,
    };
    let last = match bounds.end_bound() {
        Bound::Included(at) => *at,
        Bound::Excluded(at) => at.checked_sub(tick)?,
        Bound::Unbounded => Duration::MAX,
    };
    (first <= last).then_some(first..=last)
}

// the guard can open late, the source invariant can't
pub(crate) fn transition(
    entered: Duration,
    invariant: impl RangeBounds<Duration>,
    guard: impl RangeBounds<Duration>,
) -> Option<RangeInclusive<Duration>> {
    let state = window(invariant)?;
    if !state.contains(&entered) {
        return None;
    }
    let edge = window(guard)?;
    let first = entered.max(*edge.start());
    let last = (*state.end()).min(*edge.end());
    (first <= last).then_some(first..=last)
}

pub(crate) use bts_lang::walking::{Windows, intersect, union};

pub(crate) fn clock_test(model: &Model, id: bts_lang::BindingId) -> Option<Condition> {
    let binding = &model.bindings[id.0];
    if binding.path == ["guard"] && !reads_clock(model, &binding.value) {
        return None;
    }
    predicate(model, &binding.value).ok()
}

pub(crate) fn reads_clock(model: &Model, value: &Value) -> bool {
    match value {
        Value::BindingRef(id, _) => model.bindings[id.0].owner.vertex().is_some_and(|v| clock(model, v)),
        _ => value.operands().into_iter().any(|v| reads_clock(model, v)),
    }
}

fn complement(ranges: Windows) -> Windows {
    let tick = Duration::from_nanos(1);
    let mut result = Vec::new();
    let mut start = Duration::ZERO;
    for range in ranges {
        if start < *range.start() {
            result.push(start..=*range.start() - tick);
        }
        let Some(next) = range.end().checked_add(tick) else {
            return result;
        };
        start = next;
    }
    result.push(start..=Duration::MAX);
    result
}

// keep each bound's clock until we know what resets it
#[derive(Debug, Clone)]
pub(crate) enum Condition {
    Clock(VertexId, Windows),
    Difference(VertexId, VertexId, Windows),
    Constant(bool),
    Not(Box<Condition>),
    Either(Box<Condition>, Box<Condition>),
}

impl Condition {
    fn negate(self) -> Self {
        match self {
            Self::Not(inner) => *inner,
            Self::Constant(value) => Self::Constant(!value),
            other => Self::Not(Box::new(other)),
        }
    }

    pub(crate) fn windows(&self, origins: &std::collections::HashMap<VertexId, Duration>, reset: &[VertexId]) -> Windows {
        let truth = |holds: bool| {
            if holds {
                vec![Duration::ZERO..=Duration::MAX]
            } else {
                Vec::new()
            }
        };
        match self {
            Self::Constant(value) => truth(*value),
            Self::Difference(left, right, ranges) if !reset.contains(right) => {
                let right_origin = origins.get(right).copied().unwrap_or_default();
                // with the left clock reset, the right must be zero too for a nonnegative gap
                if reset.contains(left) {
                    return if ranges.iter().any(|r| r.contains(&Duration::ZERO)) {
                        vec![right_origin..=right_origin]
                    } else {
                        Vec::new()
                    };
                }
                // same rate, constant gap
                let left_origin = origins.get(left).copied().unwrap_or_default();
                truth(
                    right_origin
                        .checked_sub(left_origin)
                        .is_some_and(|delta| ranges.iter().any(|r| r.contains(&delta))),
                )
            }
            // subtracting a reset clock leaves the other clock alone
            Self::Clock(id, ranges) | Self::Difference(id, _, ranges) => {
                if reset.contains(id) {
                    return truth(ranges.iter().any(|r| r.contains(&Duration::ZERO)));
                }
                let origin = origins.get(id).copied().unwrap_or_default();
                ranges
                    .iter()
                    .filter_map(|range| Some(origin.checked_add(*range.start())?..=origin.saturating_add(*range.end())))
                    .collect()
            }
            Self::Not(inner) => complement(inner.windows(origins, reset)),
            Self::Either(left, right) => {
                let mut ranges = left.windows(origins, reset);
                ranges.extend(right.windows(origins, reset));
                union(ranges)
            }
        }
    }
}

fn predicate(model: &Model, value: &Value) -> Result<Condition, String> {
    use bts_lang::{BinOp as Op, UnaryOp};
    const EXPECTED: &str = "compare elapsed time or a difference of two clocks with a fixed duration, as in `clock.elapsed >= {amount: 10, unit: \"m\"}`";
    match value {
        Value::Bool(value) => return Ok(Condition::Constant(*value)),
        Value::Unary {
            op: UnaryOp::Not,
            operand,
            ..
        } => return Ok(predicate(model, operand)?.negate()),
        Value::Binary {
            op: Op::And | Op::Or,
            lhs,
            rhs,
            ..
        } => {
            let left = predicate(model, lhs)?;
            let right = predicate(model, rhs)?;
            if matches!(value, Value::Binary { op: Op::And, .. }) {
                return Ok(Condition::Either(Box::new(left.negate()), Box::new(right.negate())).negate());
            }
            return Ok(Condition::Either(Box::new(left), Box::new(right)));
        }
        _ => {}
    }
    let Value::Binary { op, lhs, rhs, .. } = value else {
        return Err(EXPECTED.into());
    };
    let elapsed = |value: &Value| {
        let Value::BindingRef(id, _) = value else {
            return Err(EXPECTED);
        };
        let binding = &model.bindings[id.0];
        binding
            .owner
            .vertex()
            .filter(|v| binding.path == [ELAPSED] && clock(model, *v))
            .ok_or(EXPECTED)
    };
    let (id, minus) = match lhs.as_ref() {
        Value::Binary {
            op: Op::Sub, lhs, rhs, ..
        } => (elapsed(lhs)?, Some(elapsed(rhs)?)),
        value => (elapsed(value)?, None),
    };
    let Stated::Length(seconds) = plain(model, rhs) else {
        return Err(EXPECTED.into());
    };
    let at = Duration::try_from_secs_f64(seconds?).map_err(|_| "clock bound is out of range")?;
    // flip the test to keep negative gaps out of durations
    let range = match op {
        Op::Ge | Op::Lt => window(at..),
        Op::Gt | Op::Le => window((Bound::Excluded(at), Bound::Unbounded)),
        Op::Eq | Op::Ne => Some(at..=at),
        _ => return Err(EXPECTED.into()),
    };
    let ranges = range.into_iter().collect();
    let test = match minus {
        Some(right) => Condition::Difference(id, right, ranges),
        None => Condition::Clock(id, ranges),
    };
    Ok(if matches!(op, Op::Lt | Op::Le | Op::Ne) {
        test.negate()
    } else {
        test
    })
}

pub(crate) fn resets(model: &Model, system: VertexId, edge: EdgeId) -> Result<Vec<VertexId>, String> {
    use crate::providers::agent::lowering::{vertex_ref, vertex_refs};
    let Some(binding) = model.edges[edge.0]
        .props
        .iter()
        .map(|id| &model.bindings[id.0])
        .find(|binding| binding.path == ["reset"])
    else {
        return Ok(Vec::new());
    };
    let ids = vertex_refs(model, &binding.value, |value| vertex_ref(model, value))
        .map_err(|_| "`reset` takes clock references, as in `reset: [(recovery)]`")?;
    if ids.is_empty() {
        return Err("`reset` needs at least one clock".into());
    }
    for (index, &id) in ids.iter().enumerate() {
        if !clock(model, id) || model.containers.get(&ElementId::Vertex(id)) != Some(&system) {
            return Err(format!(
                "`{}` must be a clock of `{}` to reset it here",
                model.label(id),
                model.label(system)
            ));
        }
        if ids[..index].contains(&id) {
            return Err(format!("list `{}` only once in `reset`", model.label(id)));
        }
    }
    Ok(ids)
}

#[derive(Debug, Clone)]
pub(crate) struct Offer {
    pub member: VertexId,
    pub from: VertexId,
    pub edge: bts_lang::EdgeId,
    pub tests: Vec<Condition>,
    pub invariant: Option<Condition>,
}

// try edges in order, skipping closed ones
pub(crate) fn appointments(model: &Model, layout: &bts_lang::Layout, tool: VertexId) -> Result<Vec<Offer>, String> {
    let name = crate::mocking::data::span_name(model, tool).map_err(|_| "a tool needs a fixed name")?;
    let mut offers = Vec::new();
    for member in &layout.members {
        for (&from, moves) in &member.moves {
            for step in moves {
                let edge = &model.edges[step.edge.0];
                if step.role != bts_lang::Role::Accept || edge.kind != name {
                    continue;
                }
                let tests = [
                    condition(model, &model.vertices[tool.0].props, "guard")?,
                    condition(model, &edge.props, "guard")?,
                    condition(model, &model.vertices[step.to.0].props, "invariant")?,
                ]
                .into_iter()
                .flatten()
                .collect();
                offers.push(Offer {
                    member: member.graph,
                    from,
                    edge: step.edge,
                    tests,
                    invariant: condition(model, &model.vertices[from.0].props, "invariant")?,
                });
            }
        }
    }
    if offers.iter().all(|offer| offer.tests.is_empty() && offer.invariant.is_none()) {
        return Ok(Vec::new());
    }
    offers.sort_by_key(|offer| offer.edge);
    Ok(offers)
}

pub(crate) fn urgent(model: &Model, state: VertexId) -> bool {
    model.vertices[state.0].props.iter().any(|id| {
        let binding = &model.bindings[id.0];
        binding.path == ["urgent"] && matches!(binding.value, Value::Bool(true))
    })
}

pub(crate) fn condition(model: &Model, props: &[bts_lang::BindingId], key: &str) -> Result<Option<Condition>, String> {
    props
        .iter()
        .map(|id| &model.bindings[id.0])
        .find(|binding| binding.path == [key])
        .map(|binding| predicate(model, &binding.value))
        .transpose()
}

#[test]
fn a_reset_changes_only_the_named_clocks_and_only_on_entry() {
    let (run, recovery, retry) = (VertexId(1), VertexId(2), VertexId(3));
    let seconds = Duration::from_secs;
    let origins = std::collections::HashMap::from([(recovery, seconds(10)), (retry, seconds(12))]);
    let before = Condition::Clock(recovery, vec![seconds(3)..=Duration::MAX]);
    let within = Condition::Clock(run, vec![Duration::ZERO..=seconds(20)]);
    let both = Condition::Either(Box::new(before.negate()), Box::new(within.negate())).negate();
    assert_eq!(both.windows(&origins, &[]), vec![seconds(13)..=seconds(20)]);
    assert!(both.windows(&origins, &[recovery]).is_empty());
    let fresh = Condition::Clock(retry, vec![Duration::ZERO..=seconds(1)]);
    assert_eq!(fresh.windows(&origins, &[]), vec![seconds(12)..=seconds(13)]);
    assert_eq!(
        fresh.windows(&origins, &[recovery, retry]),
        vec![Duration::ZERO..=Duration::MAX]
    );
    assert_eq!(both.windows(&origins, &[retry]), vec![seconds(13)..=seconds(20)]);
}

#[test]
fn a_transition_requires_continuous_permission_to_wait() {
    let start = Duration::from_secs(1);
    let end = Duration::from_secs(2);
    let tick = Duration::from_nanos(1);
    assert_eq!(transition(start, ..=end, end..), Some(end..=end));
    assert_eq!(transition(start, ..end, end..), None);
    assert_eq!(transition(start, end.., end..), None);
    assert_eq!(transition(start, .., ..start), None);
    assert_eq!(transition(start, .., ..), Some(start..=Duration::MAX));
    let open = (Bound::Excluded(start), Bound::Excluded(end));
    assert_eq!(transition(start, .., open), Some(start + tick..=end - tick));
    assert_eq!(transition(start, .., ..Duration::ZERO), None);
    assert_eq!(
        transition(start, .., (Bound::Excluded(Duration::MAX), Bound::Unbounded)),
        None
    );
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
fn rate_loop(model: &Model, graph: VertexId) -> Result<(f64, Distribution), Diag> {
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
    let distribution: Distribution = match written(model, timer, "dist") {
        // starts come at random moments, evenly likely across the window
        None => "uniform".parse().expect("the uniform preset parses"),
        Some((at, Stated::Text(text))) => text
            .parse()
            .map_err(|error: crate::mocking::data::RateError| fail(at, error.to_string()))?,
        Some((at, _)) => return Err(fail(at, "`dist` is written as a string that does not change")),
    };
    Ok((rate, distribution))
}

fn targets(model: &Model, graph: VertexId) -> Result<Vec<VertexId>, Diag> {
    let declared = &model.vertices[graph.0];
    const TARGET: &str = "a start graph needs a control edge to each agent it starts";
    let mut streams = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (_, edge) in leads(model, graph) {
        let agent = edge
            .target
            .vertex()
            .filter(|id| model.vertices[id.0].def.detail::<Role>() == Some(&Role::Agent))
            .filter(|_| edge.def.control().is_some() && edge.def.call().is_none())
            .ok_or_else(|| fail(edge.range, TARGET))?;
        if !seen.insert(agent) {
            return Err(fail(edge.range, "a start graph can target each agent only once"));
        }
        streams.push(agent);
    }
    if streams.is_empty() {
        return Err(fail(declared.range, TARGET));
    }
    Ok(streams)
}

struct Route {
    to: VertexId,
    guard: Condition,
    reset: Vec<VertexId>,
    weight: f64,
    emit: bool,
}

struct Phase {
    wait: Span,
    workload: Option<serde_json::Value>,
    routes: Vec<Route>,
}

struct Process {
    entry: VertexId,
    states: std::collections::BTreeMap<VertexId, Phase>,
}

fn process(model: &Model, graph: VertexId) -> Result<Option<Process>, Diag> {
    let Some((first, action)) = looping(model, graph).next() else {
        return Ok(None);
    };
    let edge = &model.edges[action.0];
    let internal = |id: usize| within(model, ElementId::Edge(EdgeId(id)), graph);
    if looping(model, graph).count() == 1
        && written(model, first, "duration").is_none()
        && written(model, first, "workload").is_none()
        && edge.props.is_empty()
        && !model.edges.iter().enumerate().any(|(id, e)| {
            internal(id)
                && e.def.control().is_some()
                && !model.derives(&e.kind, START)
                && e.source.vertex().is_some_and(|id| timer(model, id))
                && e.target.vertex().is_some_and(|id| timer(model, id))
        })
    {
        return Ok(None);
    }
    let mut states = std::collections::BTreeMap::new();
    let mut entry = None;
    for (i, edge) in model.edges.iter().enumerate().filter(|(i, _)| internal(*i)) {
        if model.derives(&edge.kind, "entry") {
            if entry.replace(edge.target.vertex_end()).is_some() {
                return Err(fail(edge.range, "an arrival process needs one entry"));
            }
            continue;
        }
        let emit = model.derives(&edge.kind, START);
        if !emit && (edge.def.control().is_none() || model.derives(&edge.kind, "exit")) {
            continue;
        }
        let from = edge.source.vertex_end();
        let to = edge.target.vertex_end();
        if !timer(model, from) || !timer(model, to) {
            return Err(fail(edge.range, "arrival transitions connect timers"));
        }
        let props = &model.vertices[from.0].props;
        let wait = stated(model, from)
            .map_err(|e| fail(edge.range, e))?
            .0
            .ok_or_else(|| fail(edge.range, "arrival state needs a timer"))?;
        if matches!(wait,Span::Fixed(t) if t<=0.0) {
            return Err(fail(edge.range, "arrival timers must advance time"));
        }
        if written(model, from, "dist").is_some() || written(model, from, "after").is_some() {
            return Err(fail(edge.range, "timed arrivals use duration or rate without dist or after"));
        }
        let workload = props
            .iter()
            .map(|id| &model.bindings[id.0])
            .find(|b| b.path == ["workload"])
            .map(|b| {
                crate::providers::agent::lowering::written(&b.value)
                    .ok_or_else(|| fail(b.range, "workload needs a constant input"))
            })
            .transpose()?;
        let guard = condition(model, &edge.props, "guard")
            .map_err(|e| fail(edge.range, e))?
            .unwrap_or(Condition::Constant(true));
        let reset = resets(model, graph, EdgeId(i)).map_err(|e| fail(edge.range, e))?;
        let mut weight = 1.;
        for b in edge.props.iter().map(|id| &model.bindings[id.0]) {
            match b.path[0].as_str() {
                "guard" | "reset" => {}
                "weight" => match plain(model, &b.value) {
                    Stated::Number(n) if n.is_finite() && n >= 0. => weight = n,
                    _ => return Err(fail(b.range, "arrival weight must be a nonnegative number")),
                },
                _ => return Err(fail(b.range, "unsupported arrival transition property")),
            }
        }
        states
            .entry(from)
            .or_insert_with(|| Phase {
                wait,
                workload,
                routes: vec![],
            })
            .routes
            .push(Route {
                to,
                guard,
                reset,
                weight,
                emit,
            });
    }
    let entry = entry.ok_or_else(|| fail(model.vertices[graph.0].range, "arrival process needs an entry timer"))?;
    if !states.contains_key(&entry) {
        return Err(fail(model.vertices[entry.0].range, "arrival entry has no transitions"));
    }
    Ok(Some(Process { entry, states }))
}

impl Process {
    fn run(&self, over: Duration, seed: u64) -> Result<Vec<(Duration, Option<serde_json::Value>)>, String> {
        use rand::{Rng, SeedableRng};
        let mut rng = rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(seed);
        let mut now = Duration::ZERO;
        let mut state = self.entry;
        let mut origins = std::collections::HashMap::new();
        let mut events = Vec::new();
        for _ in 0..1_000_000 {
            let Some(phase) = self.states.get(&state) else {
                return Ok(events);
            };
            let seconds = match phase.wait {
                Span::Fixed(t) => t,
                Span::Rate(r) => -(1. - rng.random::<f64>()).ln() / r,
            };
            let delay = Duration::try_from_secs_f64(seconds)
                .map_err(|_| "arrival time is out of range")?
                .max(Duration::from_nanos(1));
            let ready = now.saturating_add(delay);
            if ready >= over {
                return Ok(events);
            }
            let options = phase
                .routes
                .iter()
                .filter(|r| r.weight > 0.)
                .filter_map(|route| {
                    route
                        .guard
                        .windows(&origins, &[])
                        .iter()
                        .find_map(|range| transition(ready, .., range.clone()).map(|window| (*window.start(), route)))
                })
                .collect::<Vec<_>>();
            let Some(at) = options.iter().map(|(at, _)| *at).min().filter(|at| *at < over) else {
                return Ok(events);
            };
            let mut choices = options.iter().filter(|(due, _)| *due == at).map(|(_, route)| *route);
            let total = choices.clone().map(|r| r.weight).sum::<f64>();
            if !total.is_finite() {
                return Err("arrival weights overflow".into());
            }
            let mut draw = rng.random::<f64>() * total;
            let route = choices
                .clone()
                .find(|r| {
                    draw -= r.weight;
                    draw < 0.
                })
                .or_else(|| choices.next_back())
                .unwrap();
            now = at;
            if route.emit {
                events.push((now, phase.workload.clone()));
            }
            for clock in &route.reset {
                origins.insert(*clock, now);
            }
            state = route.to;
        }
        Err("arrival process exceeded one million transitions".into())
    }
}

/// Resolve each source once so every target observes the same timed transitions.
pub fn streams(
    model: &Model,
    over: Duration,
    seed: u64,
    dist: Option<&Distribution>,
) -> Result<Vec<crate::mocking::data::Stream>, Diag> {
    use crate::mocking::data::{Stream, request, stable_uuid};
    let mut streams = Vec::new();
    for graph in starting(model) {
        let at = model.vertices[graph.0].range;
        let key = |name: &str| seed ^ u64::from_le_bytes(stable_uuid(name).as_bytes()[..8].try_into().unwrap());
        let agents = targets(model, graph)?;
        if let Some(process) = process(model, graph)? {
            if dist.is_some() {
                return Err(fail(at, "a distribution cannot override a timed arrival process"));
            }
            let events = process.run(over, key(model.label(graph))).map_err(|e| fail(at, e))?;
            for agent in agents {
                streams.push(Stream {
                    agent,
                    count: events.len(),
                    distribution: Distribution::Scheduled {
                        events: events.clone(),
                        seed: key(&format!("{}:{}", model.label(graph), model.label(agent))),
                    },
                });
            }
        } else {
            let (rate, distribution) = rate_loop(model, graph)?;
            let count = request::count(rate, over).map_err(|e| fail(at, e.to_string()))?;
            for agent in agents {
                streams.push(Stream {
                    agent,
                    count,
                    distribution: dist.unwrap_or(&distribution).clone(),
                });
            }
        }
    }
    Ok(streams)
}

fn read(model: &Model, graph: VertexId) -> Result<Vec<Starts>, Diag> {
    let (rate, distribution) = rate_loop(model, graph)?;
    Ok(targets(model, graph)?
        .into_iter()
        .map(|agent| Starts {
            agent,
            rate,
            distribution: distribution.clone(),
        })
        .collect())
}

/// How often each agent is started, as a shape states it, in the order written.
///
/// Empty when the shape states none. A compiled shape reads without a failure, since
/// compiling it checks each one.
pub fn starts(model: &Model) -> Result<Vec<Starts>, Diag> {
    let mut streams = Vec::new();
    for graph in starting(model) {
        streams.extend(read(model, graph)?);
    }
    Ok(streams)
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
    /// that starts agents leads to each once, and a read of a
    /// clock outside a timing condition stands by itself.
    fn walked(&self, model: &Model) -> Diags {
        let mut diags = model.unsupported(&SCHEMA, &self.elements(model));
        for graph in starting(model) {
            if let Err(diag) = process(model, graph).and_then(|process| {
                if process.is_some() {
                    targets(model, graph).map(|_| ())
                } else {
                    read(model, graph).map(|_| ())
                }
            }) {
                diags.push(diag);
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
