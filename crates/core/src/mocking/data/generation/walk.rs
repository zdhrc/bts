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
use std::task::Poll;
use std::time::Duration;

/// The environment of one mocking run over one agent's plan.
///
/// The run index is the trace index.
pub struct Mocking<'a> {
    pub(super) schedule: Option<std::rc::Rc<super::output::Schedule<'a>>>,
    model: &'a Model,
    functions: &'a [Function],
    supplied: &'a Supplied,
    seed: u64,
    draw_index: Option<usize>,
    // for each step, the step it runs inside
    holders: HashMap<VertexId, VertexId>,
    // the fields a dataset row supplies in place of what a task writes
    row: Vec<(BindingId, Answer)>,
    // what the systems hold, and for each tool a system answers, what the system offers it and the system
    kept: std::rc::Rc<std::cell::RefCell<Kept>>,
    offered: HashMap<VertexId, (BindingId, VertexId)>,
}

type Replies = HashMap<(bts_lang::walking::Address, Vec<usize>), (Duration, Datum)>;

/// What the systems of a model hold through one run: their values, the state each of their
/// graphs is in, and how far their clocks have run.
///
/// A run begins from what the shape writes. A tool that calls a system moves the graph that
/// accepts the call and may change what the system holds, and every later read in the run sees
/// the change. A graph of timers stands where the clock puts it.
#[derive(Debug, Clone)]
pub struct Kept {
    systems: Vec<Held>,
    appointments: HashMap<VertexId, Vec<time::Offer>>,
    available: Vec<bool>,
    seed: u64,
    // the seconds the systems' clocks have run at the current call
    clock: Duration,
    // use the original call's reply and clock
    answers: HashMap<usize, Replies>,
    pub(super) changed: Vec<VertexId>,
}

#[derive(Debug, Clone)]
struct Held {
    vertex: VertexId,
    name: String,
    fields: Vec<(String, Datum)>,
    members: Vec<Standing>,
    at: Duration,
    origins: HashMap<VertexId, Duration>,
}

#[derive(Debug, Clone)]
struct Proposal {
    edge: bts_lang::EdgeId,
    to: VertexId,
    at: Duration,
    reset: Vec<VertexId>,
}

// one graph a system is made of
#[derive(Debug, Clone)]
struct Standing {
    name: String,
    graph: VertexId,
    // a graph that accepts no call moves with the clock
    timed: bool,
    start: VertexId,
    state: VertexId,
    // from each state, the states a step of its own leads to
    moves: Vec<(VertexId, Vec<bts_lang::Move>)>,
    step: u64,
    entered: Duration,
    pending: Option<Proposal>,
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

fn expired(model: &Model, state: VertexId) -> String {
    if time::urgent(model, state) {
        return format!(
            "urgent state `{}` cannot wait and has no immediate transition",
            model.label(state)
        );
    }
    format!(
        "no transition can leave `{}` before its invariant expires",
        model.label(state)
    )
}

impl Held {
    fn positions(&self, model: &Model) -> String {
        self.members
            .iter()
            .map(|member| format!("`{}` at `{}`", member.name, model.label(member.state)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn blocked_call(&self, model: &Model, tool: VertexId) -> String {
        format!(
            "no shared clock window for `{}` in `{}` with {}",
            model.label(tool),
            self.name,
            self.positions(model)
        )
    }

    // keep the losing timer while its edge stays open
    fn propose(&self, model: &Model, seed: u64, standing: &Standing) -> Result<(Duration, Option<Proposal>), String> {
        let owner = self.vertex;
        let (state, entered, step) = (standing.state, standing.entered, standing.step);
        let mut generator = Xoshiro256PlusPlus::seed_from_u64(mix(mix(mix(FNV_BASIS, seed), standing.graph.0 as u64), step));
        let length =
            |seconds| Duration::try_from_secs_f64(seconds).map_err(|_| format!("time in `{}` is out of range", standing.name));
        let delay = match time::stated(model, state)?.0 {
            None => Duration::ZERO,
            Some(time::Span::Fixed(seconds)) => length(seconds)?,
            Some(time::Span::Rate(pace)) => length(generator.sample(Exp::new(pace).map_err(|error| error.to_string())?))?,
        };
        let ready = entered
            .checked_add(delay)
            .ok_or_else(|| format!("time in `{}` is out of range", standing.name))?;
        let invariant = time::condition(model, &model.vertices[state.0].props, "invariant")?
            .map(|test| test.windows(&self.origins, &[]))
            .unwrap_or_else(|| vec![Duration::ZERO..=Duration::MAX])
            .into_iter()
            .find(|range| range.contains(&self.at))
            .ok_or_else(|| expired(model, state))?;
        let invariant = if time::urgent(model, state) {
            entered..=entered
        } else {
            invariant
        };
        let mut open = Vec::new();
        for step in standing
            .moves
            .iter()
            .filter(|(from, _)| *from == state)
            .flat_map(|(_, moves)| moves)
        {
            let reset = time::resets(model, owner, step.edge)?;
            let guards =
                time::condition(model, &model.edges[step.edge.0].props, "guard")?.map(|test| test.windows(&self.origins, &[]));
            let mut target = time::condition(model, &model.vertices[step.to.0].props, "invariant")?
                .map(|test| test.windows(&self.origins, &reset))
                .unwrap_or_else(|| vec![Duration::ZERO..=Duration::MAX]);
            if !reset.is_empty() {
                for peer in self.members.iter().filter(|peer| peer.timed && peer.graph != standing.graph) {
                    if let Some(test) = time::condition(model, &model.vertices[peer.state.0].props, "invariant")? {
                        let allowed = test.windows(&self.origins, &reset);
                        target = time::intersect(&target, &allowed);
                    }
                }
            }
            let after = time::stated(model, step.to)?.1.map(length).transpose()?;
            // fixed arrival if given, otherwise go as soon as the timer allows
            let fixed = after.or_else(|| guards.is_none().then_some(ready));
            let earliest = ready.max(fixed.unwrap_or_default());
            let latest = fixed.unwrap_or(Duration::MAX);
            for guard in guards.unwrap_or_else(|| vec![Duration::ZERO..=Duration::MAX]) {
                for valid in &target {
                    let first = earliest.max(*guard.start()).max(*valid.start());
                    let last = latest.min(*guard.end()).min(*valid.end());
                    if let Some(range) = time::transition(self.at, invariant.clone(), first..=last) {
                        if let Some(pending) = &standing.pending
                            && pending.edge == step.edge
                            && range.contains(&pending.at)
                        {
                            return Ok((*invariant.end(), Some(pending.clone())));
                        }
                        open.push((step, range, reset.clone()));
                    }
                }
            }
        }
        let limit = *invariant.end();
        if open.is_empty() {
            return Ok((limit, None));
        }
        let (step, range, reset) = open.swap_remove(generator.random_range(0..open.len()));
        let at = if range.start() == range.end() || *range.end() == Duration::MAX {
            *range.start()
        } else {
            let nanos = generator.random_range(range.start().as_nanos()..=range.end().as_nanos());
            Duration::new((nanos / 1_000_000_000) as u64, (nanos % 1_000_000_000) as u32)
        };
        Ok((
            limit,
            Some(Proposal {
                edge: step.edge,
                to: step.to,
                at,
                reset,
            }),
        ))
    }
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
                                .cloned()
                                .collect();
                            (*state, own)
                        })
                        .collect(),
                    step: 0,
                    entered: Duration::ZERO,
                    pending: None,
                })
                .collect();
            systems.push(Held {
                vertex: id,
                name: label(model, id),
                fields,
                members,
                at: Duration::ZERO,
                origins: HashMap::new(),
            });
        }
        Self {
            available: Vec::new(),
            appointments: (0..model.vertices.len())
                .filter_map(|index| {
                    let tool = VertexId(index);
                    let system = crate::providers::agent::lowering::system(model, tool)?;
                    let offers = time::appointments(model, &model.composition(system).ok()?, tool).ok()?;
                    (!offers.is_empty()).then_some((tool, offers))
                })
                .collect(),
            systems,
            seed,
            clock: Duration::ZERO,
            answers: HashMap::new(),
            changed: Vec::new(),
        }
    }

    /// Whether the model has a system at all.
    pub fn any(&self) -> bool {
        !self.systems.is_empty()
    }

    pub(super) fn completed(&mut self, index: usize) {
        self.answers.remove(&index);
    }

    /// Starts a trace this many seconds after the systems' clocks started.
    pub fn begin(&mut self, clock: f64) {
        self.begin_at(Duration::try_from_secs_f64(clock).unwrap_or_default());
    }

    pub(super) fn begin_at(&mut self, clock: Duration) {
        self.clock = clock;
        self.answers.clear();
        self.changed.clear();
    }

    fn rendezvous(&mut self, model: &Model, system: usize, tool: VertexId, mut now: Duration) -> Result<Duration, String> {
        for _ in 0..1_000_000 {
            let Some(next) = self.next_call(model, system, tool, now)? else {
                break;
            };
            if next == now {
                return Ok(now);
            }
            now = next;
        }
        Err(self.systems[system].blocked_call(model, tool))
    }

    // stop here in case another trace changes the state
    fn next_call(&mut self, model: &Model, system: usize, tool: VertexId, now: Duration) -> Result<Option<Duration>, String> {
        self.available.clear();
        self.advance(model, system, now)?;
        let Some(offers) = self.appointments.get(&tool) else {
            return Ok(Some(now));
        };
        let held = &self.systems[system];
        let mut next = None;
        let mut accepting = false;
        for offer in offers {
            let active = held
                .members
                .iter()
                .any(|member| member.graph == offer.member && member.state == offer.from);
            let mut common = vec![now..=Duration::MAX];
            if let Some(test) = &offer.invariant {
                common = test
                    .windows(&held.origins, &[])
                    .into_iter()
                    .filter(|r| r.contains(&now))
                    .map(|r| now..=*r.end())
                    .collect();
            }
            for test in &offer.tests {
                common = time::intersect(&common, &test.windows(&held.origins, &[]));
            }
            let first = common.first().map(|w| *w.start());
            self.available.push(active && first == Some(now));
            if active {
                accepting = true;
                next = next.into_iter().chain(first).min();
            }
        }
        if next == Some(now) {
            return Ok(Some(now));
        }
        if !accepting
            || (next.is_none()
                && !held
                    .members
                    .iter()
                    .filter(|m| m.timed)
                    .flat_map(|m| &m.moves)
                    .flat_map(|(_, steps)| steps)
                    .any(|step| {
                        model.edges[step.edge.0]
                            .props
                            .iter()
                            .any(|id| model.bindings[id.0].path == ["reset"])
                    }))
        {
            return Ok(None);
        }
        // a reset can shift either end
        let change = held.members.iter().filter_map(|m| m.pending.as_ref()).map(|p| p.at).min();
        Ok(next.into_iter().chain(change).min())
    }

    fn advance(&mut self, model: &Model, system: usize, clock: Duration) -> Result<(), String> {
        let held = &mut self.systems[system];
        // replay all clocks when a read goes back to an earlier call
        if clock < held.at {
            held.at = Duration::ZERO;
            held.origins.clear();
            for member in held.members.iter_mut().filter(|m| m.timed) {
                member.state = member.start;
                member.entered = Duration::ZERO;
                member.step = 0;
                member.pending = None;
            }
        }
        for _ in 0..1_000_000 {
            let mut winner = None;
            let mut deadline = Duration::MAX;
            let mut blocked = None;
            for index in 0..held.members.len() {
                let member = &held.members[index];
                if !member.timed {
                    if time::urgent(model, member.state) && member.entered < deadline {
                        deadline = member.entered;
                        blocked = Some(member.state);
                    }
                    continue;
                }
                let (limit, pending) = held.propose(model, self.seed, member)?;
                if limit < deadline {
                    deadline = limit;
                    blocked = Some(member.state);
                }
                if let Some(next) = &pending
                    && winner.is_none_or(|(_, at)| next.at < at)
                {
                    winner = Some((index, next.at));
                }
                held.members[index].pending = pending;
            }
            if let Some(state) = blocked
                && winner.map_or(clock, |(_, at)| clock.min(at)) > deadline
            {
                return Err(expired(model, state));
            }
            let Some((index, at)) = winner.filter(|(_, at)| *at <= clock) else {
                return Ok(());
            };
            let member = &mut held.members[index];
            let next = member.pending.take().unwrap();
            held.at = at;
            for id in next.reset {
                held.origins.insert(id, at);
            }
            member.state = next.to;
            member.entered = at;
            member.step += 1;
        }
        Err(format!(
            "`{}` did not settle after a million moves with {}",
            held.name,
            held.positions(model)
        ))
    }

    // What a system holds under a name: a value, or the fields of the state one of its graphs is in.
    fn read(&mut self, model: &Model, vertex: VertexId, key: &str, at: &Position) -> Option<Result<Answer, String>> {
        let system = self.systems.iter().position(|held| held.vertex == vertex)?;
        if let Some((_, value)) = self.systems[system].fields.iter().find(|(name, _)| name == key) {
            return Some(Ok(Answer::Is(value.clone())));
        }
        let member = self.systems[system].members.iter().position(|member| member.name == key)?;
        if !self.systems[system].members[member].timed {
            let state = self.systems[system].members[member].state;
            return Some(Ok(Answer::Is(Datum::Str(label(model, state)))));
        }
        // the call may be long over by now
        let clock = self
            .answers
            .get(&at.run)
            .and_then(|answers| answers.get(&(at.address.clone(), at.rounds.clone())))
            .map_or(self.clock, |(time, _)| *time);
        Some(self.advance(model, system, clock).map(|()| {
            let state = self.systems[system].members[member].state;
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
        for (index, offer) in offers.iter().enumerate() {
            if self.available.get(index) == Some(&false) {
                continue;
            }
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
                .chain(
                    held.members[member]
                        .moves
                        .iter()
                        .flat_map(|(_, to)| to.iter().map(|step| step.to)),
                )
                .find(|state| label(model, *state) == text("to"));
            let to = to.or_else(|| {
                (0..model.vertices.len()).map(VertexId).find(|state| {
                    model.containers.get(&ElementId::Vertex(*state)) == Some(&held.members[member].graph)
                        && label(model, *state) == text("to")
                })
            });
            if let Some(to) = to
                && held.members[member].state != to
            {
                self.changed.push(vertex);
                held.members[member].state = to;
                held.members[member].entered = self.clock;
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
        Self::with_systems(
            model,
            plan,
            functions,
            supplied,
            seed,
            std::rc::Rc::new(std::cell::RefCell::new(Kept::new(model, seed))),
        )
    }

    pub(super) fn with_systems(
        model: &'a Model,
        plan: &Plan,
        functions: &'a [Function],
        supplied: &'a Supplied,
        seed: u64,
        kept: std::rc::Rc<std::cell::RefCell<Kept>>,
    ) -> Self {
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
            draw_index: None,
            schedule: None,
            row: Vec::new(),
            kept,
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

    pub(super) fn arrival(mut self, agent: VertexId, arrival: Option<&super::output::Arrival<'_>>) -> Self {
        if let Some(arrival) = arrival {
            self.seed = arrival.seed;
            self.draw_index = Some(arrival.index);
            if let Some(input) = arrival.input {
                for (i, binding) in self.model.bindings.iter().enumerate() {
                    if binding.owner == ElementId::Vertex(agent)
                        && !binding.property
                        && binding.path.first().is_some_and(|key| key == "input")
                    {
                        let value = binding.path[1..].iter().try_fold(input, |value, key| value.get(key));
                        self.row
                            .push((BindingId(i), Answer::Is(value.map(plain).unwrap_or(Datum::Null))));
                    }
                }
            }
        }
        self
    }

    pub(super) fn configured(mut self, agent: VertexId, parameters: &serde_json::Value) -> Self {
        if parameters.as_object().is_some_and(|values| !values.is_empty()) {
            for (index, binding) in self.model.bindings.iter().enumerate() {
                if binding.owner == ElementId::Vertex(agent)
                    && !binding.property
                    && binding.path.first().is_some_and(|key| key == "parameters")
                    && let Some(value) = binding.path[1..].iter().try_fold(parameters, |obj, key| obj.get(key))
                {
                    self.row.push((BindingId(index), Answer::Is(plain(value))));
                }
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
        let mut hash = mix(mix(FNV_BASIS, self.seed), self.draw_index.unwrap_or(at.run) as u64);
        hash = mix(hash, at.address.indexes().len() as u64);
        for index in at.address.indexes() {
            hash = mix(hash, *index as u64);
        }
        hash = mix(hash, at.rounds.len() as u64);
        for round in &at.rounds {
            hash = mix(hash, *round as u64);
        }
        // Scheduled sources are independent. A newly instantiated timer can
        // renumber every binding, even for agents that never see that source.
        // The plan address above identifies the occurrence. Use a field path
        // within the occurrence instead of the global allocation index.
        if let Some(id) = at.binding
            && self.draw_index.is_some()
        {
            let field = &self.model.bindings[id.0];
            hash = mix(hash, u64::from(field.property));
            if let Some(owner) = field.owner.vertex() {
                for byte in self.model.label(owner).bytes() {
                    hash = mix(hash, byte.into())
                }
            }
            for part in &field.path {
                hash = mix(hash, part.len() as u64);
                for byte in part.bytes() {
                    hash = mix(hash, byte.into())
                }
            }
        } else {
            hash = mix(hash, at.binding.map_or(u64::MAX, |binding| binding.0 as u64));
        }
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
    fn elapsed(
        &self,
        so_far: &bts_lang::walking::Outcome,
        composition: VertexId,
        last: usize,
    ) -> Result<Option<Duration>, String> {
        match &self.schedule {
            Some(schedule) => schedule.elapsed(self.model, so_far, composition, last),
            None => Ok(None),
        }
    }

    fn windows(&self, binding: BindingId) -> Option<time::Windows> {
        time::clock_test(self.model, binding).map(|test| test.windows(&HashMap::new(), &[]))
    }

    fn urgent(&self, state: VertexId) -> bool {
        time::urgent(self.model, state)
    }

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

    fn poll_arrival(&self, so_far: &bts_lang::walking::Outcome) -> Poll<Result<(), String>> {
        let Some(schedule) = &self.schedule else {
            return Poll::Ready(self.arriving(so_far));
        };
        let occurrence = so_far.occurrences.len() - 1;
        let bts_lang::walking::Occurred::Step {
            element: ElementId::Vertex(tool),
            ..
        } = so_far.occurrences[occurrence].what
        else {
            return Poll::Ready(Ok(()));
        };
        let (_, owner) = self.offered[&tool];
        let now = schedule.now.get();
        let requested = if schedule.pending.take().is_none() {
            schedule.changes.set(0);
            let requested = schedule.arrive(self.model, so_far)?;
            if requested > now {
                schedule.pending.set(Some((requested, None)));
                return Poll::Pending;
            }
            requested
        } else {
            now
        };
        let mut kept = self.kept.borrow_mut();
        let Some(system) = kept.systems.iter().position(|system| system.vertex == owner) else {
            return Poll::Ready(Err("the system of this step is not known".into()));
        };
        if now == Duration::MAX || schedule.changes.get() >= 1_000_000 {
            return Poll::Ready(Err(kept.systems[system].blocked_call(self.model, tool)));
        }
        // a later sibling can have an earlier clock
        let due = if requested < now {
            kept.rendezvous(self.model, system, tool, requested)?
        } else {
            kept.next_call(self.model, system, tool, now)?.unwrap_or(Duration::MAX)
        };
        if due > now {
            schedule.changes.set(schedule.changes.get() + 1);
            schedule.pending.set(Some((due, Some(owner))));
            return Poll::Pending;
        }
        schedule.started(occurrence, due);
        kept.clock = due;
        Poll::Ready(Ok(()))
    }

    fn arriving(&self, so_far: &bts_lang::walking::Outcome) -> Result<(), String> {
        let mut kept = self.kept.borrow_mut();
        let time = match &self.schedule {
            Some(schedule) => schedule.arrive(self.model, so_far)?,
            None => kept.clock,
        };
        if let bts_lang::walking::Occurred::Step {
            element: ElementId::Vertex(tool),
            ..
        } = so_far.occurrences.last().unwrap().what
            && let Some((_, owner)) = self.offered.get(&tool)
            && let Some(system) = kept.systems.iter().position(|system| system.vertex == *owner)
            && (self.schedule.is_some() || kept.appointments.contains_key(&tool))
        {
            let at = kept.rendezvous(self.model, system, tool, time)?;
            if let Some(schedule) = &self.schedule {
                schedule.wait(so_far.occurrences.len() - 1, at - time);
            }
            kept.clock = at;
        }
        Ok(())
    }

    fn on_completion(&self, step: VertexId) -> Option<BindingId> {
        self.schedule.as_ref()?;
        crate::mocking::data::emits(self.model, step)?;
        self.field(step, "duration")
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
        let clock = kept.clock;
        kept.answers
            .entry(at.run)
            .or_default()
            .insert((at.address.clone(), at.rounds.clone()), (clock, answer));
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
            trace_index: self.draw_index.unwrap_or(at.run),
        };
        match evaluate(&args, &mut evaluation) {
            Ok(value) => Ok(datum(&value)),
            Err(EvaluateError::Shape) => Err("referenced value has the wrong shape for this position".to_owned()),
            Err(EvaluateError::Invalid(detail)) => Err(detail.into_owned()),
        }
    }

    fn context(&self, at: &Position, owner: ElementId, key: &str) -> Option<Answer> {
        if key == "trace_index" {
            return Some(Answer::Is(Datum::Int(self.draw_index.unwrap_or(at.run) as i64)));
        }
        let ElementId::Vertex(vertex) = owner else { return None };
        // a tool a system answers is told what the system said where the tool was arrived at
        if key == crate::providers::agent::kinds::SERVED && self.offered.contains_key(&vertex) {
            let told = self
                .kept
                .borrow()
                .answers
                .get(&at.run)
                .and_then(|answers| answers.get(&(at.address.clone(), at.rounds.clone())))
                .map(|(_, value)| value.clone());
            return Some(Answer::Is(told.unwrap_or(Datum::Null)));
        }
        // what a system holds is what the run has made of it by now
        if let Some(read) = self.kept.borrow_mut().read(self.model, vertex, key, at) {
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
