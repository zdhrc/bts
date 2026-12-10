//! Data generation's side of a run of the language's walk.
//!
//! [`Mocking`] is the environment a run asks for what the model does not say: every
//! draw, every provider function, the context keys a provider supplies, and the row
//! an experiment feeds a task. Data generation runs each agent's plan with it and
//! turns what happened into events.

use crate::mocking::data::{Attachment, Value as Json};
use crate::mocking::{EvaluateError, Evaluation, Function};
use crate::providers::Supplied;
use crate::providers::time::{self, Reading};
use bts_lang::walking::{Answer, Datum, Draw, Environment, Foreign, Part, Plan, Position};
use bts_lang::{BindingId, ElementId, Model, Range, Value, VertexId};
use rand::{Rng, SeedableRng};
use rand_distr::{Beta, Exp, LogNormal, Normal, Pareto, Poisson};
use rand_xoshiro::Xoshiro256PlusPlus;
use std::collections::HashMap;

/// The environment of one mocking run over one agent's plan.
///
/// The run index is the trace index.
pub struct Mocking<'a> {
    model: &'a Model,
    functions: &'a [Function],
    supplied: &'a Supplied,
    seed: u64,
    // for each step, the step it runs inside
    holders: HashMap<VertexId, VertexId>,
    // the fields a dataset row supplies in place of what a task writes
    row: Vec<(BindingId, Answer)>,
    // what the systems hold, and for each tool a system answers, what the system offers it and the system
    kept: std::rc::Rc<std::cell::RefCell<Kept>>,
    offered: HashMap<VertexId, (BindingId, VertexId)>,
}

/// What the systems of a model hold through one run: their values, the state each of their
/// graphs is in, and how far their clocks have run.
///
/// A run begins from what the shape writes. A tool that calls a system moves the graph that
/// accepts the call and may change what the system holds, and every later read in the run sees
/// the change. A graph of timers stands where the clock puts it.
#[derive(Debug, Clone)]
pub struct Kept {
    systems: Vec<Held>,
    seed: u64,
    // the seconds the systems' clocks have run where the trace being walked starts
    clock: f64,
    // what each step a system answered was told, by where the step is in its trace
    answers: HashMap<(bts_lang::walking::Address, Vec<usize>), Datum>,
}

#[derive(Debug, Clone)]
struct Held {
    vertex: VertexId,
    name: String,
    fields: Vec<(String, Datum)>,
    members: Vec<Standing>,
}

// one graph a system is made of
#[derive(Debug, Clone)]
struct Standing {
    name: String,
    graph: VertexId,
    // a graph that accepts no call moves with the clock
    timed: bool,
    start: VertexId,
    // the state a graph that accepts calls is in
    state: VertexId,
    // from each state, the states a step of its own leads to
    moves: Vec<(VertexId, Vec<VertexId>)>,
    // where the clock last put a timed graph: the step it is on, its state and when it entered it
    reached: (u64, VertexId, f64),
}

// a value as it is written, when nothing in it is read or worked out
fn fixed<'a>(model: &'a Model, mut value: &'a Value) -> Option<Datum> {
    for _ in 0..model.bindings.len() {
        let Value::BindingRef(id, _) = value else { break };
        value = &model.bindings[id.0].value;
    }
    Some(match value {
        Value::Null => Datum::Null,
        Value::Bool(flag) => Datum::Bool(*flag),
        Value::Num(bts_lang::Number::Int(number)) => Datum::Int(*number),
        Value::Num(bts_lang::Number::Float(number)) => Datum::Float(*number),
        Value::Str(text) => Datum::Str(text.clone()),
        Value::Array(array) => Datum::Array(
            (array.elem.iter())
                .map(|item| match item {
                    bts_lang::ArrayElem::Item(item) => fixed(model, item),
                    bts_lang::ArrayElem::Spread(_) => None,
                })
                .collect::<Option<_>>()?,
        ),
        Value::Object(object) => Datum::Object(
            (object.elem.iter())
                .map(|field| Some((field.key.clone(), fixed(model, &field.value)?)))
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    })
}

fn label(model: &Model, vertex: VertexId) -> String {
    (model.vertices[vertex.0].name.clone()).unwrap_or_else(|| format!("state {}", vertex.0))
}

impl Kept {
    /// What the systems of a model hold when a run starts.
    pub fn new(model: &Model, seed: u64) -> Self {
        let mut systems = Vec::new();
        for (index, vertex) in model.vertices.iter().enumerate() {
            if !vertex.def.container().is_some_and(|held| held.keeps()) {
                continue;
            }
            let id = VertexId(index);
            let fields = (vertex.fields.iter())
                .filter_map(|binding| {
                    let binding = &model.bindings[binding.0];
                    let [key] = binding.path.as_slice() else { return None };
                    Some((key.clone(), fixed(model, &binding.value).unwrap_or(Datum::Null)))
                })
                .collect();
            let members = (model.composition(id).ok().into_iter())
                .flat_map(|layout| layout.members)
                .map(|member| Standing {
                    name: label(model, member.graph),
                    graph: member.graph,
                    timed: member.accepts.is_empty(),
                    start: member.start,
                    state: member.start,
                    moves: (member.moves.iter())
                        .map(|(state, moves)| {
                            let own = (moves.iter())
                                .filter(|step| step.role == bts_lang::Role::Internal)
                                .map(|step| step.to)
                                .collect();
                            (*state, own)
                        })
                        .collect(),
                    reached: (0, member.start, 0.0),
                })
                .collect();
            systems.push(Held {
                vertex: id,
                name: label(model, id),
                fields,
                members,
            });
        }
        Self {
            systems,
            seed,
            clock: 0.0,
            answers: HashMap::new(),
        }
    }

    /// Whether the model has a system at all.
    pub fn any(&self) -> bool {
        !self.systems.is_empty()
    }

    /// Starts a trace this many seconds after the systems' clocks started.
    pub fn begin(&mut self, clock: f64) {
        self.clock = clock;
        self.answers.clear();
    }

    // The state the clock puts a graph of timers in. A state holds for the time its timer states and
    // for no time when it states none, and a state that states `after` is entered when the clock reads
    // that, once. Where no step can be taken the graph stays.
    fn stands(&mut self, model: &Model, system: usize, member: usize) -> Result<VertexId, String> {
        let (seed, clock) = (self.seed, self.clock);
        let standing = &mut self.systems[system].members[member];
        // a clock that reads earlier than last time is walked again from its start
        let (mut step, mut state, mut entered) = match standing.reached {
            reached if reached.2 <= clock => reached,
            _ => (0, standing.start, 0.0),
        };
        for _ in 0..1_000_000 {
            standing.reached = (step, state, entered);
            let mut generator =
                Xoshiro256PlusPlus::seed_from_u64(mix(mix(mix(FNV_BASIS, seed), standing.graph.0 as u64), step));
            let leaves = match time::stated(model, state)?.0 {
                None => entered,
                Some(time::Span::Fixed(seconds)) => entered + seconds,
                Some(time::Span::Rate(pace)) => entered + generator.sample(Exp::new(pace).map_err(|error| error.to_string())?),
            };
            // the steps that can still be taken, each with when it is
            let mut open = Vec::new();
            for to in (standing.moves.iter())
                .filter(|(from, _)| *from == state)
                .flat_map(|(_, to)| to)
            {
                match time::stated(model, *to)?.1 {
                    None => open.push((*to, leaves)),
                    Some(after) if leaves <= after => open.push((*to, after)),
                    Some(_) => {}
                }
            }
            if open.is_empty() {
                return Ok(state);
            }
            let (to, at) = open[generator.random_range(0..open.len())];
            if at > clock {
                return Ok(state);
            }
            (step, state, entered) = (step + 1, to, at);
        }
        Err(format!(
            "`{}` moves without taking any time, so its state is never settled",
            standing.name
        ))
    }

    // What a system holds under a name: a value, or the fields of the state one of its graphs is in.
    fn read(&mut self, model: &Model, vertex: VertexId, key: &str) -> Option<Result<Answer, String>> {
        let system = self.systems.iter().position(|held| held.vertex == vertex)?;
        if let Some((_, value)) = self.systems[system].fields.iter().find(|(name, _)| name == key) {
            return Some(Ok(Answer::Is(value.clone())));
        }
        let member = self.systems[system].members.iter().position(|member| member.name == key)?;
        if !self.systems[system].members[member].timed {
            let state = self.systems[system].members[member].state;
            return Some(Ok(Answer::Is(Datum::Str(label(model, state)))));
        }
        Some(self.stands(model, system, member).map(|state| {
            // the fields of the state are worked out where they are read, so each read draws its own
            let elem = (model.vertices[state.0].fields.iter())
                .filter_map(|binding| {
                    let binding = &model.bindings[binding.0];
                    let [key] = binding.path.as_slice() else { return None };
                    let mut value = &binding.value;
                    for _ in 0..model.bindings.len() {
                        let Value::BindingRef(id, _) = value else { break };
                        value = &model.bindings[id.0].value;
                    }
                    Some(bts_lang::ObjectField {
                        key: key.clone(),
                        value: value.clone(),
                    })
                })
                .collect();
            Answer::Reads(Value::Object(bts_lang::Object { elem }))
        }))
    }

    // One call of a system: the first offer its state allows is taken. An offer that is taken changes
    // what the system holds and moves the graph, or refuses. One that is not taken and says what went
    // wrong answers with that.
    fn serve(&mut self, model: &Model, vertex: VertexId, offers: &Datum) -> Result<Datum, String> {
        let system =
            (self.systems.iter().position(|held| held.vertex == vertex)).ok_or("the system of this step is not known")?;
        let held = &mut self.systems[system];
        // an answer nothing times takes the tenth of a second a step takes when it says nothing
        let answer = |output: Datum, error: Datum, lasts: Option<&Datum>| {
            let lasts = match lasts {
                Some(Datum::Null) | None => Datum::Float(0.1),
                Some(lasts) => lasts.clone(),
            };
            Datum::Object(vec![
                ("output".to_owned(), output),
                ("error".to_owned(), error),
                ("duration".to_owned(), lasts),
            ])
        };
        let Datum::Array(offers) = offers else {
            return Err("what a system offers a step is a list".to_owned());
        };
        for offer in offers {
            let Datum::Object(entries) = offer else { continue };
            let entry = |key: &str| entries.iter().find(|(name, _)| name == key).map(|(_, value)| value);
            let text = |key: &str| match entry(key) {
                Some(Datum::Str(text)) => text.as_str(),
                _ => "",
            };
            let Some(member) = held.members.iter().position(|member| member.name == text("member")) else {
                continue;
            };
            if label(model, held.members[member].state) != text("from") {
                continue;
            }
            let failed = entry("error").cloned().unwrap_or(Datum::Null);
            if entry("taken") != Some(&Datum::Bool(true)) {
                match failed {
                    Datum::Null => continue,
                    failed => return Ok(answer(Datum::Null, failed, entry("duration"))),
                }
            }
            let to = (held.members[member].moves.iter())
                .flat_map(|(from, _)| [*from])
                .chain(held.members[member].moves.iter().flat_map(|(_, to)| to.iter().copied()))
                .find(|state| label(model, *state) == text("to"));
            let to = to.or_else(|| {
                (0..model.vertices.len()).map(VertexId).find(|state| {
                    model.containers.get(&ElementId::Vertex(*state)) == Some(&held.members[member].graph)
                        && label(model, *state) == text("to")
                })
            });
            if let Some(to) = to {
                held.members[member].state = to;
            }
            if entry("refuses") == Some(&Datum::Bool(true)) {
                return Ok(answer(Datum::Null, failed, entry("duration")));
            }
            if let Some(Datum::Array(writes)) = entry("writes") {
                for write in writes {
                    let Datum::Array(write) = write else { continue };
                    let [Datum::Array(path), value] = write.as_slice() else {
                        continue;
                    };
                    assign(&mut held.fields, path, value.clone())?;
                }
            }
            return Ok(answer(
                entry("reply").cloned().unwrap_or(Datum::Null),
                Datum::Null,
                entry("duration"),
            ));
        }
        Ok(answer(
            Datum::Null,
            Datum::Str(format!("{} cannot take this call now", held.name)),
            None,
        ))
    }
}

// puts a value at a place inside what a system holds, by the keys that lead to it
fn assign(fields: &mut Vec<(String, Datum)>, path: &[Datum], value: Datum) -> Result<(), String> {
    let named = |key: &Datum| match key {
        Datum::Str(text) => Ok(text.clone()),
        Datum::Int(number) => Ok(number.to_string()),
        _ => Err("a key of a place a system changes is text or a whole number".to_owned()),
    };
    let Some((first, rest)) = path.split_first() else {
        return Err("a change names what it changes".to_owned());
    };
    let first = named(first)?;
    let at = match fields.iter().position(|(name, _)| *name == first) {
        Some(at) => at,
        None => {
            fields.push((first, Datum::Null));
            fields.len() - 1
        }
    };
    let mut place = &mut fields[at].1;
    for key in rest {
        match (place, key) {
            (Datum::Array(items), Datum::Int(index)) => {
                let length = items.len();
                place = (usize::try_from(*index).ok())
                    .and_then(|index| items.get_mut(index))
                    .ok_or_else(|| format!("a change at index {index} is outside a list of {length}"))?;
            }
            (inside, key) => {
                let key = named(key)?;
                // a place that holds nothing yet is made as the change reaches it
                if matches!(inside, Datum::Null) {
                    *inside = Datum::Object(Vec::new());
                }
                let Datum::Object(entries) = inside else {
                    return Err(format!("a change at `{key}` goes into a value that holds no keys"));
                };
                let at = match entries.iter().position(|(name, _)| *name == key) {
                    Some(at) => at,
                    None => {
                        entries.push((key, Datum::Null));
                        entries.len() - 1
                    }
                };
                place = &mut entries[at].1;
            }
        }
    }
    *place = value;
    Ok(())
}

// stable fnv-1a, so a seed means the same draws on every toolchain
const FNV_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(hash: u64, value: u64) -> u64 {
    (value.to_le_bytes().iter()).fold(hash, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME))
}

impl<'a> Mocking<'a> {
    /// The environment for runs of one plan of a model.
    pub fn new(model: &'a Model, plan: &Plan, functions: &'a [Function], supplied: &'a Supplied, seed: u64) -> Self {
        fn gather(parts: &[Part], holder: Option<VertexId>, holders: &mut HashMap<VertexId, VertexId>) {
            for part in parts {
                match part {
                    Part::Step(step) => {
                        let ElementId::Vertex(vertex) = step.element else { continue };
                        if let Some(holder) = holder {
                            holders.insert(vertex, holder);
                        }
                        if let Some(inside) = &step.inside {
                            gather(&inside.parts, Some(vertex), holders);
                        }
                    }
                    Part::Scope(scope) => gather(&scope.parts, holder, holders),
                    Part::Split(split) => {
                        for branch in &split.branches {
                            gather(&branch.parts, holder, holders);
                        }
                    }
                    Part::Loop(part) => gather(&part.parts, holder, holders),
                    Part::Instances(part) => gather(&part.parts, holder, holders),
                    Part::Join(join) => gather(&join.parts, holder, holders),
                    _ => {}
                }
            }
        }
        let mut holders = HashMap::new();
        gather(&plan.root.parts, None, &mut holders);
        Self {
            model,
            functions,
            supplied,
            seed,
            holders,
            row: Vec::new(),
            kept: std::rc::Rc::new(std::cell::RefCell::new(Kept::new(model, seed))),
            offered: (0..model.vertices.len())
                .filter_map(|index| {
                    let tool = VertexId(index);
                    let system = crate::providers::agent::lowering::system(model, tool)?;
                    let path = ["local", crate::providers::agent::kinds::OFFERS];
                    let offers = model.bindings.iter().position(|binding| {
                        binding.owner == ElementId::Vertex(tool) && !binding.property && binding.path == path
                    })?;
                    Some((tool, (BindingId(offers), system)))
                })
                .collect(),
        }
    }

    /// Runs against what the systems already hold, so a run of many traces is one run to them.
    pub fn keeping(mut self, kept: std::rc::Rc<std::cell::RefCell<Kept>>) -> Self {
        self.kept = kept;
        self
    }

    /// Feeds a task the row of a dataset: its input and what is expected of it stand
    /// in place of what the task writes, and its metadata is laid over the task's
    /// own, for every step that reads them.
    pub fn fed(mut self, task: VertexId, row: &serde_json::Value) -> Self {
        // a key of a field that is read by itself is a value of its own
        for (id, binding) in self.model.bindings.iter().enumerate() {
            let id = BindingId(id);
            if binding.owner != ElementId::Vertex(task) || binding.property {
                continue;
            }
            let Some((field, rest)) = binding.path.split_first() else {
                continue;
            };
            let supplied = row.get(field.as_str());
            fn within<'v>(value: Option<&'v serde_json::Value>, rest: &[String]) -> Option<&'v serde_json::Value> {
                rest.iter().try_fold(value?, |value, key| value.get(key.as_str()))
            }
            match field.as_str() {
                "input" | "expected" => {
                    let value = within(supplied, rest).cloned().unwrap_or(serde_json::Value::Null);
                    self.row.push((id, Answer::Is(plain(&value))));
                }
                // a key the row gives stands for the written one, and the whole is the written keys with the row's over them
                "metadata" if !rest.is_empty() => {
                    if let Some(value) = within(supplied, rest) {
                        self.row.push((id, Answer::Is(plain(value))));
                    }
                }
                "metadata" => {
                    let (Some(row), Value::Object(written)) = (supplied.and_then(serde_json::Value::as_object), &binding.value)
                    else {
                        continue;
                    };
                    let mut fields: Vec<_> = (written.elem.iter())
                        .filter(|field| !row.contains_key(&field.key))
                        .cloned()
                        .collect();
                    fields.extend(row.iter().map(|(key, value)| bts_lang::ObjectField {
                        key: key.clone(),
                        value: literal(value),
                    }));
                    self.row
                        .push((id, Answer::Reads(Value::Object(bts_lang::Object { elem: fields }))));
                }
                _ => {}
            }
        }
        self
    }

    /// Gives one value in place of what is written, as an expression computed where the value is.
    pub fn supplying(mut self, binding: BindingId, value: Value) -> Self {
        self.row.push((binding, Answer::Reads(value)));
        self
    }

    // the generator of one position: the seed, the run, and where in the run
    fn generator(&self, at: &Position) -> Xoshiro256PlusPlus {
        let mut hash = mix(mix(FNV_BASIS, self.seed), at.run as u64);
        hash = mix(hash, at.address.indexes().len() as u64);
        for index in at.address.indexes() {
            hash = mix(hash, *index as u64);
        }
        hash = mix(hash, at.rounds.len() as u64);
        for round in &at.rounds {
            hash = mix(hash, *round as u64);
        }
        hash = mix(hash, at.binding.map_or(u64::MAX, |binding| binding.0 as u64));
        Xoshiro256PlusPlus::seed_from_u64(mix(hash, at.draw as u64))
    }

    fn field(&self, vertex: VertexId, name: &str) -> Option<BindingId> {
        (self.model.vertices[vertex.0].fields.iter().copied()).find(|id| self.model.bindings[id.0].path == [name])
    }
}

fn finite(value: f64) -> Result<Datum, String> {
    if value.is_finite() {
        Ok(Datum::Float(value))
    } else {
        Err("expression result overflowed or is not finite".to_owned())
    }
}

/// A run value as the JSON the mocking consumers carry. A read of a clock is null, since no time is known here.
pub fn json(value: &Datum) -> Json {
    timed(value, &mut |_| Json::Null)
}

/// A run value as JSON, with each read of a clock as `clock` says.
pub(super) fn timed(value: &Datum, clock: &mut impl FnMut(Reading) -> Json) -> Json {
    match value {
        Datum::Null => Json::Null,
        Datum::Bool(value) => Json::Bool(*value),
        Datum::Int(value) => Json::Number((*value).into()),
        Datum::Float(value) => serde_json::Number::from_f64(*value).map_or(Json::Null, Json::Number),
        Datum::Str(value) => Json::String(value.clone()),
        Datum::Array(values) => Json::Array(values.iter().map(|value| timed(value, clock)).collect()),
        Datum::Object(entries) => Json::Object(
            (entries.iter())
                .map(|(key, value)| (key.clone(), timed(value, clock)))
                .collect(),
        ),
        // the values of its own a run is handed are a file to attach and a read of a clock
        Datum::Foreign(foreign) => match (foreign.get::<Attachment>(), foreign.get::<Reading>()) {
            (Some(attachment), _) => Json::Attachment(attachment.clone()),
            (_, Some(reading)) => clock(*reading),
            _ => Json::Null,
        },
    }
}

// plain JSON as an expression that is the same value
fn literal(value: &serde_json::Value) -> Value {
    match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(value) => Value::Bool(*value),
        serde_json::Value::Number(number) => match number.as_i64() {
            Some(value) => Value::from(value),
            None => Value::from(number.as_f64().unwrap_or_default()),
        },
        serde_json::Value::String(value) => Value::Str(value.clone()),
        serde_json::Value::Array(values) => Value::Array(bts_lang::Array {
            elem: values.iter().map(|value| bts_lang::ArrayElem::Item(literal(value))).collect(),
        }),
        serde_json::Value::Object(entries) => Value::Object(bts_lang::Object {
            elem: (entries.iter())
                .map(|(key, value)| bts_lang::ObjectField {
                    key: key.clone(),
                    value: literal(value),
                })
                .collect(),
        }),
    }
}

/// Plain JSON as a run value.
pub fn plain(value: &serde_json::Value) -> Datum {
    match value {
        serde_json::Value::Null => Datum::Null,
        serde_json::Value::Bool(value) => Datum::Bool(*value),
        serde_json::Value::Number(number) => match number.as_i64() {
            Some(value) => Datum::Int(value),
            None => Datum::Float(number.as_f64().unwrap_or_default()),
        },
        serde_json::Value::String(value) => Datum::Str(value.clone()),
        serde_json::Value::Array(values) => Datum::Array(values.iter().map(plain).collect()),
        serde_json::Value::Object(entries) => {
            Datum::Object(entries.iter().map(|(key, value)| (key.clone(), plain(value))).collect())
        }
    }
}

// the JSON a provider function gives back as a run value, with a file to attach carried whole
fn datum(value: &Json) -> Datum {
    match value {
        Json::Null => Datum::Null,
        Json::Bool(value) => Datum::Bool(*value),
        Json::Number(number) => match number.as_i64() {
            Some(value) => Datum::Int(value),
            None => Datum::Float(number.as_f64().unwrap_or_default()),
        },
        Json::String(value) => Datum::Str(value.clone()),
        Json::Array(values) => Datum::Array(values.iter().map(datum).collect()),
        Json::Object(entries) => Datum::Object(entries.iter().map(|(key, value)| (key.clone(), datum(value))).collect()),
        Json::Attachment(attachment) => Datum::Foreign(Foreign::new(attachment.clone())),
    }
}

impl Environment for Mocking<'_> {
    fn keeps_time(&self, state: VertexId) -> bool {
        time::timer(self.model, state)
    }

    fn timer(&self, at: &Position, _state: VertexId, stated: &[(String, Datum)]) -> Result<f64, String> {
        fn plain(value: &Datum) -> time::Stated<'_> {
            match value {
                Datum::Str(text) => time::Stated::Text(text),
                Datum::Object(entries) => {
                    time::Stated::Length(time::length(entries.iter().map(|(key, value)| (key.as_str(), plain(value)))))
                }
                value => value.number().map_or(time::Stated::Other, time::Stated::Number),
            }
        }
        let span = time::span(|key| {
            let (_, value) = stated.iter().find(|(name, _)| name == key)?;
            Some(plain(value))
        })?;
        match span {
            time::Span::Fixed(seconds) => Ok(seconds),
            time::Span::Rate(pace) => (self.draw(at, Draw::Exponential { mean: 1.0 / pace })?.number())
                .ok_or_else(|| "a time is a number of seconds".to_owned()),
        }
    }

    fn settles(&self, step: VertexId) -> Option<BindingId> {
        self.offered.get(&step).map(|(offers, _)| *offers)
    }

    fn settled(&self, at: &Position, step: VertexId, value: &Datum) -> Result<(), String> {
        let Some((_, system)) = self.offered.get(&step) else {
            return Ok(());
        };
        let mut kept = self.kept.borrow_mut();
        let answer = kept.serve(self.model, *system, value)?;
        kept.answers.insert((at.address.clone(), at.rounds.clone()), answer);
        Ok(())
    }

    fn draw(&self, at: &Position, draw: Draw<'_>) -> Result<Datum, String> {
        let mut rng = self.generator(at);
        Ok(match draw {
            Draw::Choice(count) => Datum::Int(rng.random_range(0..count) as i64),
            Draw::Weighted(weights) => {
                let total: f64 = weights.iter().sum();
                let drawn = rng.random_range(0.0..total);
                let mut reached = 0.0;
                let mut pick = None;
                let mut fallback = None;
                for (index, weight) in weights.iter().enumerate() {
                    if *weight > 0.0 {
                        fallback = Some(index);
                    }
                    reached += weight;
                    if pick.is_none() && drawn < reached && *weight > 0.0 {
                        pick = Some(index);
                    }
                }
                // float accumulation can leave the draw past every bucket
                match pick.or(fallback) {
                    Some(index) => Datum::Int(index as i64),
                    None => return Err("a weighted draw needs a weight above zero".to_owned()),
                }
            }
            Draw::Range(Range::Int { min, max }) => Datum::Int(rng.random_range(min..=max)),
            Draw::Range(Range::Float { min, max }) => Datum::Float(rng.random_range(min..=max)),
            Draw::Normal { mean, stddev } => finite(rng.sample(Normal::new(mean, stddev).map_err(|error| error.to_string())?))?,
            Draw::Lognormal { median, sigma } => {
                finite(rng.sample(LogNormal::new(median.ln(), sigma).map_err(|error| error.to_string())?))?
            }
            Draw::Exponential { mean } => finite(rng.sample(Exp::new(1.0 / mean).map_err(|error| error.to_string())?))?,
            Draw::Pareto { min, shape } => finite(rng.sample(Pareto::new(min, shape).map_err(|error| error.to_string())?))?,
            Draw::Beta { alpha, beta } => finite(rng.sample(Beta::new(alpha, beta).map_err(|error| error.to_string())?))?,
            Draw::Poisson { mean } => {
                let sample: f64 = rng.sample(Poisson::new(mean).map_err(|error| error.to_string())?);
                Datum::Int(sample as i64)
            }
            Draw::Chance { probability } => Datum::Bool(rng.random_bool(probability)),
            Draw::Uuid => {
                let bytes: [u8; 16] = rng.random();
                Datum::Str(uuid::Builder::from_random_bytes(bytes).into_uuid().to_string())
            }
            Draw::Hex { length } => Datum::Str(crate::mocking::functions::random_text(b"0123456789abcdef", length, &mut rng)),
            Draw::Alphanum { length } => Datum::Str(crate::mocking::functions::random_text(
                b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
                length,
                &mut rng,
            )),
            Draw::Sample { of, count } => {
                let (mut remaining, mut available) = (count, of);
                let mut picked = Vec::with_capacity(count);
                for index in 0..of {
                    if remaining > 0 && (remaining == available || rng.random_range(0..available as u64) < remaining as u64) {
                        picked.push(Datum::Int(index as i64));
                        remaining -= 1;
                    }
                    available -= 1;
                }
                Datum::Array(picked)
            }
            _ => return Err("a draw mocking does not know".to_owned()),
        })
    }

    fn call(&self, at: &Position, function: &str, args: &[Datum]) -> Result<Datum, String> {
        let implementation = (self.functions.iter())
            .find(|known| known.name == function)
            .ok_or_else(|| format!("function `{function}` has no implementation"))?;
        let evaluate = (implementation.data).ok_or_else(|| format!("function `{function}` does not run in data generation"))?;
        let args: Vec<Json> = args.iter().map(json).collect();
        let mut rng = self.generator(at);
        let mut evaluation = Evaluation {
            rng: &mut rng,
            seed: self.seed,
            trace_index: at.run,
        };
        match evaluate(&args, &mut evaluation) {
            Ok(value) => Ok(datum(&value)),
            Err(EvaluateError::Shape) => Err("referenced value has the wrong shape for this position".to_owned()),
            Err(EvaluateError::Invalid(detail)) => Err(detail.into_owned()),
        }
    }

    fn context(&self, at: &Position, owner: ElementId, key: &str) -> Option<Answer> {
        if key == "trace_index" {
            return Some(Answer::Is(Datum::Int(at.run as i64)));
        }
        let ElementId::Vertex(vertex) = owner else { return None };
        // a tool a system answers is told what the system said where the tool was arrived at
        if key == crate::providers::agent::kinds::SERVED && self.offered.contains_key(&vertex) {
            let told = self
                .kept
                .borrow()
                .answers
                .get(&(at.address.clone(), at.rounds.clone()))
                .cloned();
            return Some(Answer::Is(told.unwrap_or(Datum::Null)));
        }
        // what a system holds is what the run has made of it by now
        if let Some(read) = self.kept.borrow_mut().read(self.model, vertex, key) {
            return Some(match read {
                Ok(answer) => answer,
                Err(_) => Answer::Is(Datum::Null),
            });
        }
        // a clock is read as a mark, and the time is filled in where the value lands in a span
        if let Some(reading) = time::reading(self.model, vertex, key) {
            return Some(Answer::Is(Datum::Foreign(Foreign::new(reading))));
        }
        // a contributor that walks the vertex says what the key holds
        if let Some(value) = self.supplied.value(vertex, key) {
            return Some(Answer::Reads(value.clone()));
        }
        // a scorer reads the span it runs inside
        if matches!(key, "input" | "output" | "expected" | "metadata")
            && self.model.vertices[vertex.0].def.detail::<crate::mocking::data::EventKind>()
                == Some(&crate::mocking::data::EventKind::Scorer)
        {
            let parent = self.holders.get(&vertex)?;
            return Some(match self.field(*parent, key) {
                Some(binding) => Answer::Reads(Value::BindingRef(binding, self.model.bindings[binding.0].range)),
                None => Answer::Is(Datum::Null),
            });
        }
        None
    }

    fn instead(&self, _run: usize, binding: BindingId) -> Option<Answer> {
        let (_, answer) = self.row.iter().find(|(supplied, _)| *supplied == binding)?;
        Some(answer.clone())
    }

    // a file to attach holds the same whichever format it is written in
    fn open(&self, value: &Foreign) -> Result<Datum, String> {
        let attachment = value.get::<Attachment>().ok_or("this value cannot be looked inside")?;
        Ok(plain(&attachment.view()))
    }
}
