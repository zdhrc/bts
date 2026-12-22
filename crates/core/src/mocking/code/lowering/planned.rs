//! Emit an agent from its plan, reading values as the language holds them.
//!
//! The emitter walks the parts of a plan and prints each as what it is: a step as a
//! function and its call, a split as branches, instances as a counted loop, a cycle
//! as a post-tested loop and a join
//! as what it leads to under its rule.

use super::code::{self, Dependency, Expr, Op, Statement, Variable};
use super::{Body, Unsupported, allocate, given_once, random_name, read_field, reserved, scope_expr, unsupported_call};
use crate::mocking::code::planning::{Operation, identifier_stem, order};
use crate::mocking::data::{EventKind, at_once, emits, span_kind, span_name};
use crate::mocking::{BinOp, Model, ScorerLang, UnaryOp, Walked, WalkedAgent};
use crate::providers::time;
use bts_lang as graph;
use graph::walking::{
    Address, Enabling, Input, Instances, Instancing, Join, Loop, Observe, Part, Plan, Resolved, Routing, Split, Step,
};
use graph::{BindingId, ElementId, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

// Statements that have no single order are printed deferred, each computed when it is first read.
// What runs in iterations has no deferred form: a loop, instances, a join that goes on several times.
const ROUNDS_UNORDERED: &str =
    "a step reads a step that runs after it, and steps that run in iterations cannot be generated in that order";

// the fields of a step that its span carries
const PAYLOAD: [&str; 7] = ["input", "output", "expected", "error", "metadata", "metrics", "tags"];

// what a step is to the spans of a trace
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    // it emits a span of its own
    Span,
    // it scores the span of the step it runs inside
    Scorer,
    // it emits nothing and only holds values: the root kind, and a holder of values
    Holder,
}

fn sort(graph: &graph::Model, vertex: graph::VertexId) -> Sort {
    match emits(graph, vertex) {
        Some(EventKind::Scorer) => Sort::Scorer,
        Some(_) => Sort::Span,
        None => Sort::Holder,
    }
}

// a step that emits a span, which runs as a function of its own
struct Frame<'a> {
    address: Address,
    vertex: graph::VertexId,
    // the function that runs the step, and the name its span is held under
    function: String,
    state: String,
    // whether the step scores the span of the step it runs inside
    scorer: bool,
    // what the step holds, in the order of the plan
    parts: &'a [Part],
    // the frames of the steps that run directly inside this one, in order
    children: Vec<usize>,
}

// where a held value is declared: in a frame, or inside one branch of a split
#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    Frame(usize),
    // inside a part that holds parts of its own: one branch of a split, one iteration of instances, or
    // what a join leads to, by the address of the branch, the instances or the join
    Branch(Address),
}

// a value declared under a name of its own
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    // what a binding holds: a value a step keeps for itself, a value an edge carries, a guard
    Value(BindingId),
    // the branch a weighted split takes
    Pick(graph::SplitId),
    // every time a join goes on, each with the arrivals it goes on with
    Firings(graph::JoinId),
}

// where a value is printed
#[derive(Clone)]
struct At {
    // the part of the plan that computes the value
    reader: Address,
    // the frames running here, outermost first
    running: Vec<usize>,
    // whether statements are printed in the order they run
    direct: bool,
    // values declared inside a step instead of beside it: the value, the step that holds it, the frame it left
    moved: Vec<(Held, usize, usize)>,
    // moved values nothing outside their step reads, which the step does not hand back
    unkept: Vec<Held>,
    // inside the combine of a fold whose arrivals are kept as bare values: the name of the one edge
    bare: Option<Expr>,
}

// The arrivals of a join whose inputs sit in iterations, kept in a list in the order they happen. Each
// input adds to it where it arrives, and the join works out its firings from it.
struct Log {
    join: graph::JoinId,
    name: String,
    // a fold with one input and no key goes on once with every arrival, so the list holds the bare values
    bare: bool,
}

// The records of a step in the iterations that have run, kept in a list for the iterations after to read.
struct History {
    // the loop, instances or join whose iterations they are, and the step
    rounds: Address,
    step: Address,
    name: String,
    // whether the step may not run in a iteration, which leaves null for that iteration
    optional: bool,
}

// A value carried iteration a loop: a field of a step in the loop that an entry edge feeds for the first
// iteration and a back edge feeds for each iteration after. It is one name, given again when a iteration goes on.
struct Carried {
    // the loop, and the field
    rounds: Address,
    into: BindingId,
    name: String,
    // the value the entry edge carries, and each back edge with the value it carries
    entry: BindingId,
    back: Vec<(graph::EdgeId, BindingId)>,
}

struct Cycle {
    address: Address,
    again: String,
    backs: Vec<ReturnEdge>,
}

struct ReturnEdge {
    edge: graph::EdgeId,
    taken: String,
    count: String,
    captured: bool,
}

impl ReturnEdge {
    fn flag(&self) -> Expr {
        let flag = Expr::Name(self.taken.clone());
        if self.captured { flag.index(Expr::number(0)) } else { flag }
    }
}

// A composition: its members walk together, each in one state at a time.
struct Composed {
    // the step of the composition
    address: Address,
    layout: graph::Layout,
    // the name each member's state is held under
    members: Vec<String>,
    // the names of the actions taken so far, of whether a member can still move, and of a weighted choice
    actions: String,
    moving: String,
    choice: String,
    // a composition that is a member keeps the actions it sees under a name of its own
    seen: Vec<(graph::VertexId, String)>,
    // What the span of a state carries is kept under a name when the state runs, since a state is
    // read in a later iteration of the loop than the one it ran in: the state, the field and the name.
    kept: Vec<(Address, String, String)>,
    // The steps whose earlier times are read with `context.history`, each with the list its records
    // are kept in. A record is added each time the step has run.
    histories: Vec<(Address, String)>,
    // the clock it keeps and the name of when it started, when how long it has run is read
    began: Option<(graph::VertexId, String)>,
    // whether the members never come back to where they stood, so that it is written as the steps they take
    unfolded: bool,
    // whether another round is taken, when the members come back to one place and are written as a loop
    again: String,
}

// Whether the members of a composition can come back to where they stood together.
fn revisits(layout: &graph::Layout, graph: &graph::Model) -> bool {
    fn back(
        layout: &graph::Layout,
        graph: &graph::Model,
        place: &[graph::VertexId],
        open: &mut Vec<Vec<graph::VertexId>>,
        done: &mut Vec<Vec<graph::VertexId>>,
    ) -> bool {
        if open.iter().any(|known| known == place) {
            return true;
        }
        if done.iter().any(|known| known == place) {
            return false;
        }
        open.push(place.to_vec());
        let mut found = false;
        for (index, member) in layout.members.iter().enumerate() {
            for step in (member.moves.get(&place[index]).into_iter().flatten())
                .filter(|step| matches!(step.role, graph::Role::Internal | graph::Role::Emit))
            {
                for next in layout.after(graph, place, index, step) {
                    found |= back(layout, graph, &next, open, done);
                }
            }
        }
        open.pop();
        done.push(place.to_vec());
        found
    }
    let start: Vec<graph::VertexId> = layout.members.iter().map(|member| member.start).collect();
    back(layout, graph, &start, &mut Vec::new(), &mut Vec::new())
}

struct Emitter<'a> {
    model: &'a Model,
    graph: &'a graph::Model,
    walked: &'a Walked,
    plan: &'a Plan,
    agent: graph::VertexId,
    lang: ScorerLang,
    frames: Vec<Frame<'a>>,
    // the values declared under a name of their own, with the name
    names: Vec<(Held, String)>,
    // values that are another value under a second name, and the value they stand for
    aliases: Vec<(Held, Held)>,
    // where each held value is declared
    places: Vec<(Held, Place)>,
    // the instances of the plan, each with the name its iterations are counted under
    rounds: Vec<(&'a Instances, String)>,
    // the joins that go on several times, each with the name its firings are counted under
    firings: Vec<(Address, String)>,
    // the splits whose branches run at once and the instances that overlap, each with the name their times are kept under
    forks: Vec<(Address, String)>,
    // the joins that keep their arrivals as they happen
    logs: Vec<Log>,
    // the steps whose earlier iterations are read
    histories: Vec<History>,
    // the loops of the plan, each with the name its iterations are counted under
    cycles: Vec<Cycle>,
    forward: Vec<graph::walking::Read>,
    // the values carried iteration a loop
    carried: Vec<Carried>,
    // the compositions of the plan
    composed: Vec<Composed>,
    unsupported: &'a Unsupported,
    // how the agent reads which trace of a run it is, when it can be told
    trace_index: Option<Expr>,
    // while the module of a system is written: the system, and the tool whose function it is
    serving: std::cell::Cell<Option<(graph::VertexId, Option<graph::VertexId>)>>,
    // the fields of a system that a call gives a whole new value, which the system keeps in one table
    replaced: std::cell::RefCell<Vec<(graph::VertexId, String)>>,
}

// a value that is being computed, so that one that reads itself is found
type Building = Vec<BindingId>;

/// What the entry function of an agent does, from its plan.
pub(super) fn body(
    model: &Model,
    agent: &WalkedAgent,
    lang: ScorerLang,
    told: bool,
    unsupported: &Unsupported,
) -> Result<Body, String> {
    let walked = &*model.walked;
    let graph = &walked.graph;
    let plan = &agent.plan;
    let [Part::Step(first)] = plan.root.parts.as_slice() else {
        return Err("an agent enters one step".into());
    };
    let mut entry = first;
    // a graph the agent enters emits nothing, so the run is the step its entry leads to
    while let Some(vertex) = entry.element.vertex()
        && graph.vertices[vertex.0].def.container().is_some_and(|container| !container.composes())
        && let Some([Part::Step(first), exits @ ..]) = entry.inside.as_ref().map(|inside| inside.parts.as_slice())
        // what follows the first step is only the way out of the graph
        && (exits.iter()).all(|part| matches!(part, Part::Split(split) if split.branches.iter().all(|branch| branch.parts.is_empty())))
    {
        entry = first;
    }
    let ElementId::Vertex(root) = entry.element else {
        return Err("an agent enters a vertex".into());
    };
    let mut used = reserved();
    let taken = used.clone();
    let trace_name = span_name(graph, root)
        .ok()
        .ok_or("mocking span names must be constant strings")?;
    let frames = frames(graph, entry, lang, &mut used)?;
    // steps written once in a definition and run once for each of its instances
    let mut written: Vec<(graph::SrcRange, Vec<usize>)> = Vec::new();
    for (index, frame) in frames.iter().enumerate().skip(1) {
        let range = graph.vertices[frame.vertex.0].range;
        match written.iter_mut().find(|(known, _)| *known == range) {
            Some((_, twins)) => twins.push(index),
            None => written.push((range, vec![index])),
        }
    }
    let names: BTreeSet<&String> = graph.vertices.iter().filter_map(|vertex| vertex.name.as_ref()).collect();
    let constant = |value: &Value| match resolved(graph, value) {
        Value::Str(text) => Some(Expr::string(text.clone())),
        Value::Num(graph::Number::Int(number)) => Some(Expr::number(number)),
        Value::Num(graph::Number::Float(number)) => Some(Expr::number(number)),
        Value::Bool(value) => Some(Expr::Bool(*value)),
        _ => None,
    };
    let mut twins = Vec::new();
    // what the instances are handed that is not one constant, to be read once every value has its name
    let mut handed: Vec<(usize, String, Vec<&Value>)> = Vec::new();
    for (_, steps) in written.into_iter().filter(|(_, steps)| steps.len() > 1) {
        // A name that stands for a different vertex of values at each instance, such as a brief
        // beside it, is what the instances are passed: each constant field every one of them writes.
        let mut passed = Vec::new();
        for name in &names {
            let seen: Option<Vec<graph::VertexId>> = (steps.iter())
                .map(|step| graph.lookup(name, Some(ElementId::Vertex(frames[*step].vertex)))?.vertex())
                .collect();
            let Some(seen) = seen else { continue };
            if seen.iter().all(|vertex| *vertex == seen[0])
                || !seen
                    .iter()
                    .all(|vertex| graph.vertices[vertex.0].def.derives(graph::kinds::Vars))
            {
                continue;
            }
            let field = |vertex: graph::VertexId, path: &[String]| {
                (graph.vertices[vertex.0].fields.iter())
                    .map(|id| &graph.bindings[id.0])
                    .find(|binding| !binding.property && binding.path == path)
                    .map(|binding| &binding.value)
            };
            for id in &graph.vertices[seen[0].0].fields {
                let binding = &graph.bindings[id.0];
                let values: Option<Vec<&Value>> = seen.iter().map(|vertex| field(*vertex, &binding.path)).collect();
                if let (false, [key], Some(values)) = (binding.property, binding.path.as_slice(), values) {
                    let name = allocate(&format!("{name}_{key}"), "", lang, &mut HashSet::new());
                    match values.iter().map(|value| constant(value)).collect() {
                        Some(values) => passed.push((name, values)),
                        None => handed.push((twins.len(), name, values)),
                    }
                }
            }
        }
        // The graphs around each instance, innermost first, pass what they were given as properties:
        // a definition that provides a property to its steps as a context key reads it under that key.
        let mut around: Vec<Option<graph::VertexId>> = (steps.iter())
            .map(|step| graph.containers.get(&ElementId::Vertex(frames[*step].vertex)).copied())
            .collect();
        while let Some(holders) = around.iter().copied().collect::<Option<Vec<graph::VertexId>>>() {
            // a graph that holds every instance passes them all the same
            if holders.iter().all(|holder| *holder == holders[0]) {
                break;
            }
            if holders.iter().skip(1).all(|holder| *holder != holders[0]) {
                let given = |vertex: graph::VertexId, path: &[String]| {
                    (graph.vertices[vertex.0].props.iter())
                        .map(|id| &graph.bindings[id.0])
                        .find(|binding| binding.path == path)
                        .map(|binding| &binding.value)
                };
                for id in &graph.vertices[holders[0].0].props {
                    let binding = &graph.bindings[id.0];
                    let values: Option<Vec<&Value>> = holders.iter().map(|vertex| given(*vertex, &binding.path)).collect();
                    if let ([key], Some(values)) = (binding.path.as_slice(), values) {
                        let name = allocate(key, "", lang, &mut HashSet::new());
                        match values.iter().map(|value| constant(value)).collect() {
                            Some(values) => passed.push((name, values)),
                            None => handed.push((twins.len(), name, values)),
                        }
                    }
                }
            }
            around = (holders.iter())
                .map(|holder| graph.containers.get(&ElementId::Vertex(*holder)).copied())
                .collect();
        }
        // what tells the instances apart by name: for each, the nearest graph around it that is around no other
        let chains: Vec<Vec<Option<&String>>> = (steps.iter())
            .map(|step| {
                let mut chain = Vec::new();
                let mut holder = graph.containers.get(&ElementId::Vertex(frames[*step].vertex)).copied();
                while let Some(vertex) = holder {
                    chain.push(graph.vertices[vertex.0].name.as_ref());
                    holder = graph.containers.get(&ElementId::Vertex(vertex)).copied();
                }
                chain
            })
            .collect();
        let told: Vec<String> = (chains.iter().enumerate())
            .map_while(|(index, chain)| {
                (chain.iter().flatten())
                    .find(|name| {
                        (chains.iter().enumerate()).all(|(other, chain)| other == index || !chain.contains(&Some(**name)))
                    })
                    .map(|name| allocate(name, "", lang, &mut HashSet::new()))
            })
            .collect();
        let told = if told.len() == steps.len() { told } else { Vec::new() };
        twins.push(super::Twins {
            functions: steps.iter().map(|step| frames[*step].function.clone()).collect(),
            passed,
            told,
        });
    }
    // the iterations of instances are counted under the name of their split, or of the first step they run
    let mut rounds = Vec::new();
    for part in instances(&plan.root.parts) {
        let split = match part.by {
            ElementId::Split(split) => graph.splits[split.0].name.clone(),
            _ => None,
        };
        let first = (frames.iter().skip(1))
            .find(|frame| frame.address.within(&part.address))
            .map(|frame| frame.function.clone());
        let stem = split.or(first).unwrap_or_else(|| "round".into());
        rounds.push((part, allocate(&stem, "index", lang, &mut used)));
    }
    // what runs at once keeps its times under the name of its split, or of the first step it runs
    let mut forks = Vec::new();
    let together = (splits(&plan.root.parts).into_iter())
        .filter(|split| overlaps(split))
        .map(|split| (&split.address, split.by));
    let overlapping = (rounds.iter())
        .filter(|(part, _)| matches!(part.by, ElementId::Split(split) if at_once(graph, split) > 1))
        .map(|(part, _)| (&part.address, part.by));
    for (address, by) in together.chain(overlapping).collect::<Vec<_>>() {
        let split = match by {
            ElementId::Split(split) => graph.splits[split.0].name.clone(),
            _ => None,
        };
        let first = (frames.iter().skip(1))
            .find(|frame| frame.address.within(address))
            .map(|frame| frame.function.clone());
        let stem = split.or(first).unwrap_or_else(|| "parallel".into());
        forks.push((address.clone(), allocate(&stem, "branches", lang, &mut used)));
    }
    // the firings of a join are counted under the name of the step the join leads to
    let mut firings = Vec::new();
    for join in joins(&plan.root.parts) {
        if join.repeats(plan) {
            let target = (frames.iter().skip(1))
                .find(|frame| frame.address.within(&join.address))
                .map_or_else(|| "join".to_owned(), |frame| frame.function.clone());
            firings.push((join.address.clone(), allocate(&target, "arrival", lang, &mut used)));
        }
    }
    // a join whose inputs sit in iterations keeps its arrivals under the name of the step it leads to
    let mut logs = Vec::new();
    for join in joins(&plan.root.parts) {
        if !join.rounds(plan).is_empty() {
            let target = (frames.iter().skip(1))
                .find(|frame| frame.address.within(&join.address))
                .map_or_else(|| "join".to_owned(), |frame| frame.function.clone());
            logs.push(Log {
                join: join.join,
                name: allocate(&target, "arrivals", lang, &mut used),
                bare: matches!(join.enabled.rule, Enabling::Fold { .. })
                    && join.enabled.correlate.is_none()
                    && join.inputs.len() == 1,
            });
        }
    }
    // the iterations of a loop are counted under the name of the step every back edge returns to
    let mut cycles = Vec::new();
    let mut carried: Vec<Carried> = Vec::new();
    for part in loops(&plan.root.parts) {
        let header = (frames.iter().skip(1))
            .find(|frame| ElementId::Vertex(frame.vertex) == part.header)
            .map_or_else(|| "loop".to_owned(), |frame| frame.function.clone());
        cycles.push(Cycle {
            address: part.address.clone(),
            again: allocate(&header, "again", lang, &mut used),
            backs: part
                .back
                .iter()
                .map(|back| {
                    let edge = graph.edges[back.edge.0].name.as_deref().unwrap_or(&header);
                    let captured = frames.iter().any(|frame| {
                        frame.address.within(&part.address)
                            && splits(frame.parts)
                                .iter()
                                .any(|split| split.branches.iter().any(|branch| branch.edges.contains(&back.edge)))
                    });
                    ReturnEdge {
                        edge: back.edge,
                        taken: allocate(edge, "taken", lang, &mut used),
                        count: allocate(edge, "traversals", lang, &mut used),
                        captured,
                    }
                })
                .collect(),
        });
        // what a back edge feeds a field of the header is carried iteration the loop
        for (index, edge) in graph.edges.iter().enumerate() {
            if !plan.is_back(graph, graph::EdgeId(index)) || edge.target != part.header || !edge.def.data().is_some() {
                continue;
            }
            let Some(wire) = &edge.wire else { continue };
            let (into, value) = (wire.take, wire.give);
            if let Some(known) = carried
                .iter_mut()
                .find(|known| known.into == into && known.rounds == part.address)
            {
                known
                    .back
                    .extend(plan.wire_returns(graph, graph::EdgeId(index)).map(|edge| (edge, value)));
                continue;
            }
            // the first iteration takes what an edge that is not a back edge feeds the field
            let entry = graph
                .edges
                .iter()
                .enumerate()
                .filter(|(index, other)| !plan.is_back(graph, graph::EdgeId(*index)) && other.def.data().is_some())
                .filter_map(|(_, edge)| edge.wire.as_ref())
                .find(|wire| wire.take == into)
                .map(|wire| wire.give);
            let Some(entry) = entry else {
                return Err("the first iteration of a loop needs a data edge for this field".into());
            };
            let field = graph.bindings[into.0].path.join("_");
            carried.push(Carried {
                rounds: part.address.clone(),
                into,
                name: allocate(&format!("{header}_{field}"), "", lang, &mut used),
                entry,
                back: plan
                    .wire_returns(graph, graph::EdgeId(index))
                    .map(|edge| (edge, value))
                    .collect(),
            });
        }
    }
    // the members of a composition are each held under their name, in the state they are in
    let mut composed = Vec::new();
    for step in plan.steps() {
        let Some(vertex) = step.element.vertex().filter(|_| plan.composes(step.element)) else {
            continue;
        };
        let layout = graph.composition(vertex).map_err(|_| "a composition has no layout")?;
        if !layout.takes_turns(graph) {
            return Err("a composition whose members can move at the same time is not generated yet".into());
        }
        // members that never come back to where they stood are written as the steps they take, and hold no state
        let unfolded = !revisits(&layout, graph);
        let members = match unfolded {
            true => Vec::new(),
            false => (layout.members.iter())
                .map(|member| allocate(graph.label(member.graph), "", lang, &mut used))
                .collect(),
        };
        let mut kept = Vec::new();
        for state in step.inside.iter().flat_map(|inside| &inside.parts) {
            let Part::Step(state) = state else { continue };
            // the state's own span, and the span of every step that runs inside the state
            for frame in (frames.iter()).filter(|frame| frame.address.within(&state.address) && !frame.scorer) {
                for key in PAYLOAD {
                    let carries = (graph.vertices[frame.vertex.0].fields.iter()).any(|id| graph.bindings[id.0].path == [key]);
                    if carries {
                        // the name of the function with the field after it, as each language joins words
                        let own = match lang {
                            ScorerLang::Python => format!("{}_{key}", frame.function),
                            ScorerLang::Typescript => format!("{}{}{}", frame.function, key[..1].to_uppercase(), &key[1..]),
                        };
                        let mut name = own.clone();
                        let mut suffix = 2;
                        while !used.insert(name.clone()) {
                            name = match lang {
                                ScorerLang::Python => format!("{own}_{suffix}"),
                                ScorerLang::Typescript => format!("{own}{suffix}"),
                            };
                            suffix += 1;
                        }
                        kept.push((frame.address.clone(), key.to_owned(), name));
                    }
                }
            }
        }
        // a composition whose clock is asked how long it has run notes when it started
        let began = (0..graph.vertices.len())
            .map(graph::VertexId)
            .find(|clock| {
                crate::providers::time::clock(graph, *clock)
                    && graph.containers.get(&ElementId::Vertex(*clock)) == Some(&vertex)
            })
            .filter(|clock| {
                let elapsed = (graph.vertices[clock.0].fields.iter())
                    .find(|id| graph.bindings[id.0].path == [crate::providers::time::ELAPSED]);
                fn reads(value: &Value, field: BindingId) -> bool {
                    match value {
                        Value::BindingRef(id, _) => *id == field,
                        Value::Template(template) => (template.parts.iter()).any(|part| match part {
                            graph::Part::BindingRef(id) => *id == field,
                            graph::Part::Dynamic(value) => reads(value, field),
                            _ => false,
                        }),
                        value => value.operands().into_iter().any(|operand| reads(operand, field)),
                    }
                }
                elapsed.is_some_and(|field| graph.bindings.iter().any(|binding| reads(&binding.value, *field)))
            })
            .map(|clock| (clock, allocate("began", "", lang, &mut used)));
        let seen = {
            let mut inner: Vec<graph::VertexId> = Vec::new();
            for holder in layout.members.iter().flat_map(|member| member.holders.iter().skip(1)) {
                if !inner.contains(holder) {
                    inner.push(*holder);
                }
            }
            (inner.into_iter())
                .map(|holder| (holder, allocate(graph.label(holder), "actions", lang, &mut used)))
                .collect()
        };
        let actions = {
            // what is said in a conversation is its messages, and the first composition takes the plain name
            let spoken = (layout.members.iter())
                .flat_map(|member| member.moves.values().flatten())
                .filter(|step| step.role == graph::Role::Emit)
                .all(|step| {
                    ["role", "content"]
                        .iter()
                        .all(|key| (graph.edges[step.edge.0].fields.iter()).any(|field| graph.bindings[field.0].path == [*key]))
                });
            let list = if spoken { "messages" } else { "actions" };
            match composed.is_empty() {
                true => allocate(list, "", lang, &mut used),
                false => allocate(graph.label(vertex), list, lang, &mut used),
            }
        };
        composed.push(Composed {
            address: step.address.clone(),
            layout,
            members,
            began,
            actions,
            seen,
            moving: match unfolded {
                true => String::new(),
                false => allocate("moving", "", lang, &mut used),
            },
            choice: allocate("choice", "", lang, &mut used),
            again: match unfolded {
                true => String::new(),
                false => allocate("again", "", lang, &mut used),
            },
            unfolded,
            kept,
            histories: Vec::new(),
        });
    }
    // a step whose earlier iterations are read keeps a record of each iteration under its name
    let mut histories: Vec<History> = Vec::new();
    for binding in &graph.bindings {
        let mut read = Vec::new();
        history_reads(&binding.value, &mut read);
        for (reader, name) in read {
            let found = (plan.steps().into_iter())
                .find(|step| step.element == ElementId::Vertex(reader))
                .zip(graph.names.get(name).copied())
                .and_then(|(step, element)| plan.history(&step.address, element));
            // a state of a member of a composition is read by the name it has where the reader stands
            if found.is_none()
                && let Some(element) = graph.lookup(name, Some(ElementId::Vertex(reader)))
                && let Some(step) = plan.steps().into_iter().find(|step| step.element == element)
                && let Some(composed) = (composed.iter_mut())
                    .filter(|composed| step.address != composed.address && step.address.within(&composed.address))
                    .max_by_key(|composed| composed.address.indexes().len())
                && !composed.histories.iter().any(|(known, _)| *known == step.address)
            {
                let stem = (frames.iter().skip(1))
                    .find(|frame| frame.address == step.address)
                    .map_or_else(|| name.to_owned(), |frame| frame.function.clone());
                let list = allocate(&stem, "history", lang, &mut used);
                composed.histories.push((step.address.clone(), list));
            }
            let Some(reach) = found else { continue };
            let (Resolved::History, Some(step)) = (reach.how, reach.target) else {
                continue;
            };
            if histories.iter().any(|known| known.rounds == reach.from && known.step == step) {
                continue;
            }
            let stem = (frames.iter().skip(1))
                .find(|frame| frame.address == step)
                .map_or_else(|| name.to_owned(), |frame| frame.function.clone());
            histories.push(History {
                rounds: reach.from,
                step,
                name: allocate(&stem, "history", lang, &mut used),
                optional: reach.optional,
            });
        }
    }
    let forward = graph::walking::resolve(graph, plan)
        .into_iter()
        .filter(|read| {
            let field = &graph.bindings[read.binding.0];
            read.reach.how == Resolved::Round
                && !field.property
                && field.owner.vertex().is_some()
                && field.path.first().is_some_and(|key| PAYLOAD.contains(&key.as_str()))
                && read.reach.target.as_ref().is_some_and(|target| {
                    target > &read.reader
                        && !target.within(&read.reader)
                        && rounds
                            .iter()
                            .map(|(part, _)| &part.address)
                            .chain(cycles.iter().map(|cycle| &cycle.address))
                            .chain(firings.iter().map(|(address, _)| address))
                            .any(|address| read.reach.from.within(address))
                })
        })
        .collect();
    let mut emitter = Emitter {
        model,
        graph,
        walked,
        plan,
        agent: agent.vertex,
        lang,
        frames,
        names: Vec::new(),
        aliases: Vec::new(),
        places: Vec::new(),
        rounds,
        firings,
        forks,
        logs,
        histories,
        cycles,
        forward,
        carried,
        composed,
        unsupported,
        serving: std::cell::Cell::new(None),
        replaced: std::cell::RefCell::new(Vec::new()),
        trace_index: told.then(|| {
            let name = if lang == ScorerLang::Python { "trace_of" } else { "traceOf" };
            Expr::call(name, vec![Expr::Name(random_name(lang).into())])
        }),
    };
    // the entry frame declares what the steps keep for themselves, and each frame what its splits decide by
    let declared: Vec<Held> = (emitter.declared()?.into_iter().map(Held::Value))
        .chain(emitter.decided(0)?)
        .collect();
    let mut named = declared.clone();
    for frame in 1..emitter.frames.len() {
        named.extend(emitter.decided(frame)?);
    }
    // each value is named for the graph element it belongs to
    let readable = |id: Held| {
        let logged = matches!(id, Held::Firings(join) if emitter.logs.iter().any(|log| log.join == join));
        label(walked, id, logged).unwrap_or_else(|| held_name(id))
    };
    let plain = |id: Held| allocate(&readable(id), "", lang, &mut HashSet::new());
    // the step a value belongs to, by the name of its function
    let owned = |id: Held| -> Option<String> {
        let step = owner(walked, id)?;
        if step == root {
            return Some(allocate(&trace_name, "", lang, &mut HashSet::new()));
        }
        (emitter.frames.iter().find(|frame| frame.vertex == step)).map(|frame| frame.function.clone())
    };
    // how many steps keep a value under each name
    let mut kept = HashMap::<String, usize>::new();
    for id in named.iter().filter(|id| owned(**id).is_some()) {
        *kept.entry(plain(*id)).or_default() += 1;
    }
    // the names of what edges hold, which a step's value of the same name gives way to
    let guards: HashSet<String> = (named.iter())
        .filter(|id| matches!(id, Held::Value(id) if !matches!(graph.bindings[id.0].owner, ElementId::Vertex(_))))
        .map(|id| plain(*id))
        .collect();
    // values that took a number only because another scope already used their name
    let mut numbered = Vec::new();
    let mut names = Vec::new();
    for id in &named {
        let readable = readable(*id);
        let plain = plain(*id);
        // a step's value whose name is taken is told apart by its step, which says more than a number
        let step = owned(*id).filter(|_| used.contains(&plain) || kept[&plain] > 1);
        let name = match step.as_deref() {
            Some(step) => {
                let own = match lang {
                    ScorerLang::Python => format!("{step}_{plain}"),
                    ScorerLang::Typescript => format!("{step}{}{}", plain[..1].to_uppercase(), &plain[1..]),
                };
                let mut name = own.clone();
                let mut suffix = 2;
                while !used.insert(name.clone()) {
                    name = match lang {
                        ScorerLang::Python => format!("{own}_{suffix}"),
                        ScorerLang::Typescript => format!("{own}{suffix}"),
                    };
                    suffix += 1;
                }
                name
            }
            // the agent's own value that a step is also called takes the agent's name before it
            None if declared.contains(id) && emitter.frames.iter().skip(1).any(|frame| frame.function == plain) => {
                allocate(&format!("{trace_name}_{readable}"), "", lang, &mut used)
            }
            // a value whose name is taken is told apart by what holds it, which says more than a number
            None if used.contains(&plain) || guards.contains(&plain) => {
                let holder = match id {
                    Held::Value(id) => match graph.bindings[id.0].owner {
                        ElementId::Vertex(owner) => graph.vertices[owner.0].name.clone(),
                        _ => None,
                    },
                    _ => None,
                };
                match holder {
                    Some(holder) => allocate(&format!("{holder}_{readable}"), "", lang, &mut used),
                    None => allocate(&readable, "", lang, &mut used),
                }
            }
            None => allocate(&readable, "", lang, &mut used),
        };
        if plain != name && !taken.contains(&plain) {
            numbered.push((name.clone(), plain));
        }
        names.push((*id, name));
    }
    emitter.names = names;
    // a value that is only another value is printed as that value
    emitter.aliases = (named.iter())
        .filter_map(|held| match held {
            Held::Value(id) => Some((
                *held,
                Held::Value(emitter.alone(&graph.bindings[id.0].value, &mut vec![*id])?),
            )),
            Held::Pick(_) | Held::Firings(_) => None,
        })
        .collect();
    emitter.places = emitter.placement(&named)?;
    let emitter = emitter;
    let declared = emitter.placed(&Place::Frame(0));
    let at = |direct: bool| At {
        reader: Address::root(),
        running: vec![0],
        direct,
        moved: Vec::new(),
        unkept: Vec::new(),
        bare: None,
    };
    // A sentence an instance is handed is realized inside the step, so the step takes what the
    // sentence is made of. Each is kept once, under the name of the vertex that states it.
    let mut constants: Vec<(String, Expr)> = Vec::new();
    let mut kept = HashSet::new();
    for (group, parameter, values) in handed {
        let lowered: Option<Vec<Expr>> = (values.iter())
            .map(|value| emitter.value(resolved(graph, value), &at(true), &mut Vec::new()).ok())
            .collect();
        let Some(parts) = lowered.and_then(|lowered| super::differing(&lowered)) else {
            continue;
        };
        let names = (values.iter().zip(parts))
            .map(|(value, part)| {
                if let Some((name, _)) = constants
                    .iter()
                    .find(|(_, known)| format!("{known:?}") == format!("{part:?}"))
                {
                    return Expr::Name(name.clone());
                }
                let stated = match value {
                    Value::BindingRef(id, _) => match graph.bindings[id.0].owner {
                        ElementId::Vertex(vertex) => graph.vertices[vertex.0].name.clone(),
                        _ => None,
                    },
                    _ => None,
                };
                let name = allocate(stated.as_deref().unwrap_or(&parameter), "", ScorerLang::Python, &mut kept).to_uppercase();
                constants.push((name.clone(), part));
                Expr::Name(name)
            })
            .collect();
        twins[group].passed.push((parameter, names));
    }
    let output = (emitter.field(agent.vertex, "output")).ok_or("agent needs an output field")?;
    let returned = |at: &At| -> Result<Statement, String> {
        Ok(Statement::Return(Expr::op(
            Op::AgentResult,
            vec![
                Expr::op(Op::Details, vec!["root".into()]),
                emitter.binding(output, at, &mut Vec::new())?,
            ],
        )))
    };
    let direct = emitter.scope(0, &declared, &[], &at(true), true);
    let statements = match direct {
        Ok(mut work) => {
            work.push(returned(&at(true))?);
            for composed in &emitter.composed {
                unread(&mut work, composed.kept.iter().map(|(_, _, name)| name.as_str()));
            }
            // a value that belongs to a state of a composition is given when a member arrives, so a read of it is its name
            let states: Vec<Address> = (emitter.composed.iter())
                .filter_map(|composed| plan.steps().into_iter().find(|step| step.address == composed.address))
                .flat_map(|step| step.inside.iter().flat_map(|inside| &inside.parts))
                .filter_map(|part| match part {
                    Part::Step(state) => Some(state.address.clone()),
                    _ => None,
                })
                .collect();
            let given: Vec<&str> = (emitter.places.iter())
                .filter(|(_, place)| matches!(place, Place::Branch(address) if states.contains(address)))
                .filter_map(|(held, _)| emitter.local(*held).ok())
                .collect();
            code::rewrite(&mut work, &mut |found| {
                let read = match found {
                    Expr::Call {
                        function,
                        args,
                        keywords,
                    } if args.is_empty() && keywords.is_empty() => match &**function {
                        Expr::Name(name) if given.contains(&name.as_str()) => Some(name.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(name) = read {
                    *found = Expr::Name(name);
                }
            });
            if !emitter.composed.is_empty() {
                given_once(&mut work);
            }
            vec![Statement::TraceScope {
                scope: "root".into(),
                body: work,
            }]
        }
        // statements that cannot be put in one order are emitted lazily instead
        Err(error) if !emitter.forward.is_empty() => {
            return Err(format!(
                "a same-iteration forward read requires a later step or effect before control reaches it: {error}"
            ));
        }
        Err(_) => {
            let mut work = emitter.scope(0, &declared, &[], &at(false), true)?;
            work.push(returned(&at(false))?);
            work
        }
    };
    let mocked = emitter.mocked(&at(true))?;
    Ok(Body {
        name: trace_name,
        statements,
        numbered,
        twins,
        constants,
        mocked,
    })
}

// drops the names among some that are given a value and never read
fn unread<'n>(body: &mut Vec<Statement>, names: impl Iterator<Item = &'n str>) {
    fn each(body: &mut Vec<Statement>, visit: &mut impl FnMut(&mut Vec<Statement>)) {
        visit(body);
        for statement in body {
            match statement {
                Statement::Function(function) => each(&mut function.body, visit),
                Statement::If {
                    then_body, else_body, ..
                } => {
                    each(then_body, visit);
                    each(else_body, visit);
                }
                Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                    each(body, visit)
                }
                _ => {}
            }
        }
    }
    let given = |statement: &Statement, name: &str| match statement {
        Statement::Variable(Variable::Declare { name: declared, .. }) => declared == name,
        Statement::Variable(Variable::Assign {
            name: Expr::Name(assigned),
            ..
        }) => assigned == name,
        _ => false,
    };
    for name in names {
        let mut named = 0;
        code::rewrite(body, &mut |value| {
            named += usize::from(matches!(value, Expr::Name(found) if found == name));
        });
        let mut assigned = 0;
        each(body, &mut |body| {
            assigned += (body.iter())
                .filter(|statement| given(statement, name) && matches!(statement, Statement::Variable(Variable::Assign { .. })))
                .count();
        });
        if named == assigned {
            each(body, &mut |body| body.retain(|statement| !given(statement, name)));
        }
    }
}

// the reads of the earlier iterations of a step that a value makes: the vertex that reads, and the step's name
fn history_reads<'v>(value: &'v Value, found: &mut Vec<(graph::VertexId, &'v str)>) {
    if let Value::Context {
        owner: ElementId::Vertex(vertex),
        path,
    } = value
        && let [key, name, ..] = path.as_slice()
        && key == "history"
    {
        found.push((*vertex, name));
    }
    for operand in value.operands() {
        history_reads(operand, found);
    }
}

// the instances of a plan, in order
// whether the branches a split takes run at once: more than one can be taken, and no sibling runs between them
fn overlaps(split: &Split) -> bool {
    split.branches.len() > 1
        && match &split.routing {
            Routing::All => true,
            Routing::Where { disjoint, .. } => !disjoint,
            _ => false,
        }
}

fn instances(parts: &[Part]) -> Vec<&Instances> {
    let mut found = Vec::new();
    for part in parts {
        match part {
            Part::Step(step) => found.extend(step.inside.iter().flat_map(|inside| instances(&inside.parts))),
            Part::Split(split) => found.extend(split.branches.iter().flat_map(|branch| instances(&branch.parts))),
            Part::Instances(part) => {
                found.push(part);
                found.extend(instances(&part.parts));
            }
            Part::Loop(part) => found.extend(instances(&part.parts)),
            Part::Join(join) => found.extend(instances(&join.parts)),
            _ => {}
        }
    }
    found
}

// the joins of a plan, in order
fn joins(parts: &[Part]) -> Vec<&Join> {
    let mut found = Vec::new();
    for part in parts {
        match part {
            Part::Step(step) => found.extend(step.inside.iter().flat_map(|inside| joins(&inside.parts))),
            Part::Split(split) => found.extend(split.branches.iter().flat_map(|branch| joins(&branch.parts))),
            Part::Instances(part) => found.extend(joins(&part.parts)),
            Part::Loop(part) => found.extend(joins(&part.parts)),
            Part::Join(join) => {
                found.push(join);
                found.extend(joins(&join.parts));
            }
            _ => {}
        }
    }
    found
}

// the splits of a plan, in order
fn splits(parts: &[Part]) -> Vec<&Split> {
    let mut found = Vec::new();
    for part in parts {
        match part {
            Part::Step(step) => found.extend(step.inside.iter().flat_map(|inside| splits(&inside.parts))),
            Part::Split(split) => {
                found.push(split);
                found.extend(split.branches.iter().flat_map(|branch| splits(&branch.parts)));
            }
            Part::Instances(part) => found.extend(splits(&part.parts)),
            Part::Loop(part) => found.extend(splits(&part.parts)),
            Part::Join(join) => found.extend(splits(&join.parts)),
            _ => {}
        }
    }
    found
}

// the loops of a plan, in order
fn loops(parts: &[Part]) -> Vec<&Loop> {
    let mut found = Vec::new();
    for part in parts {
        match part {
            Part::Step(step) => found.extend(step.inside.iter().flat_map(|inside| loops(&inside.parts))),
            Part::Split(split) => found.extend(split.branches.iter().flat_map(|branch| loops(&branch.parts))),
            Part::Instances(part) => found.extend(loops(&part.parts)),
            Part::Join(join) => found.extend(loops(&join.parts)),
            Part::Loop(part) => {
                found.push(part);
                found.extend(loops(&part.parts));
            }
            _ => {}
        }
    }
    found
}

// the path a supplied context value is written under in the model, which no author can write
const CONTEXT_VALUE: &str = "@context";

// the name of a held value that belongs to nothing with a name of its own
// Whether nothing in a graph reads what an action is called or who took it. The actions of a
// composition are then kept as their own fields alone, the way a list of chat messages is kept.
fn plain_actions(graph: &graph::Model) -> bool {
    fn list(value: &Value) -> bool {
        matches!(value, Value::Context { path, .. } if path.len() == 1 && path[0] == "actions")
    }
    // `whole` is whether the list may stand here as it is: counted, read as English, or sent to a model
    fn sound(value: &Value, whole: bool) -> bool {
        match value {
            Value::Context { path, .. } if path.first().is_some_and(|key| key == "actions") => whole && path.len() == 1,
            Value::Index { target, index, .. } => match (&**target, &**index) {
                (
                    Value::Index {
                        target: actions,
                        index: at,
                        ..
                    },
                    Value::Str(key),
                ) if list(actions) => key != "kind" && key != "component" && sound(at, false),
                _ => sound(target, false) && sound(index, false),
            },
            Value::Func {
                func: graph::Func::Call { function, args, .. },
                ..
            } => {
                let whole = matches!(function.as_str(), "len" | "paragraph" | "reference");
                args.iter().all(|arg| sound(arg, whole))
            }
            Value::Func {
                func: graph::Func::Len { target },
                ..
            } => sound(target, true),
            other => other.operands().into_iter().all(|inner| sound(inner, false)),
        }
    }
    graph.bindings.iter().all(|binding| {
        let model = matches!(binding.owner, ElementId::Vertex(vertex) if span_kind(graph, vertex) == Some(EventKind::Llm));
        match &binding.value {
            Value::Array(array) if model && !binding.property && binding.path == ["input"] => {
                array.elem.iter().all(|elem| match elem {
                    graph::ArrayElem::Spread(inner) => sound(inner, true),
                    graph::ArrayElem::Item(inner) => sound(inner, false),
                })
            }
            value => sound(value, model && !binding.property && binding.path == ["input"]),
        }
    })
}

fn held_name(held: Held) -> String {
    match held {
        Held::Value(id) => format!("value_{}", id.0),
        Held::Pick(split) => format!("route_{}", split.0),
        Held::Firings(join) => format!("arrivals_{}", join.0),
    }
}

// A readable name for a held value, taken from the graph element it belongs to. `logged` says a
// join's firings are worked out from arrivals it kept, which already have the name of its arrivals.
fn label(walked: &Walked, held: Held, logged: bool) -> Option<String> {
    let graph = &walked.graph;
    let vertex = |id: graph::VertexId| {
        let vertex = &graph.vertices[id.0];
        vertex.name.clone().unwrap_or_else(|| vertex.kind.clone())
    };
    let id = match held {
        Held::Value(id) => id,
        Held::Pick(split) => {
            let split = graph.splits.get(split.0)?;
            let stem = split.name.clone().unwrap_or_else(|| vertex(split.source.vertex_end()));
            return Some(format!("{stem}_route"));
        }
        Held::Firings(join) => {
            let target = vertex(graph.joins.get(join.0)?.target.vertex_end());
            return Some(format!("{target}_{}", if logged { "firings" } else { "arrivals" }));
        }
    };
    let binding = graph.bindings.get(id.0)?;
    match binding.owner {
        // a supplied context value is known by its key
        ElementId::Vertex(_) if binding.path.first().is_some_and(|key| key == CONTEXT_VALUE) => {
            Some(binding.path[1..].join("_"))
        }
        // a value from beside the agent is known by what it belongs to
        ElementId::Vertex(owner) if walked.supplied.walks(owner) => {
            Some(format!("{}_{}", beside_name(graph, owner), binding.path.join("_")))
        }
        // a value a step keeps for itself is known by its own name
        ElementId::Vertex(owner) => {
            let own: Vec<_> = (binding.path.iter()).filter(|key| *key != "local").cloned().collect();
            Some(if own.is_empty() {
                format!("{}_local", vertex(owner))
            } else {
                own.join("_")
            })
        }
        // a guard is known by its edge, or by the step it lets run
        ElementId::Edge(edge) => {
            let edge = &graph.edges[edge.0];
            Some(
                edge.name
                    .clone()
                    .unwrap_or_else(|| format!("runs_{}", vertex(edge.target.vertex().unwrap_or(edge.source.vertex_end())))),
            )
        }
        // how many iterations a split starts is known by the split, or by the step it leaves
        ElementId::Split(split) => {
            let split = &graph.splits[split.0];
            let stem = split.name.clone().unwrap_or_else(|| vertex(split.source.vertex_end()));
            Some(format!("{stem}_{}", binding.path[0]))
        }
        ElementId::Connection(_, _) | ElementId::Join(_) => None,
    }
}

// The step a value belongs to, for a value a step keeps for itself. Two steps may keep values
// under one name, and the step tells them apart.
fn owner(walked: &Walked, held: Held) -> Option<graph::VertexId> {
    let Held::Value(id) = held else { return None };
    let binding = walked.graph.bindings.get(id.0)?;
    match binding.owner {
        ElementId::Vertex(owner)
            if !walked.supplied.walks(owner) && binding.path.first().is_none_or(|key| key != CONTEXT_VALUE) =>
        {
            Some(owner)
        }
        _ => None,
    }
}

// the named step an unnamed step beside the agent is reached from
fn reached_from(graph: &graph::Model, vertex: graph::VertexId) -> Option<graph::VertexId> {
    let mut at = vertex;
    let mut seen = HashSet::new();
    loop {
        if graph.vertices[at.0].name.is_some() {
            return Some(at);
        }
        if !seen.insert(at) {
            return None;
        }
        at = (graph.edges.iter())
            .find(|edge| edge.target.vertex() == Some(at) && edge.def.control().is_some())?
            .source
            .vertex()?;
    }
}

// A readable name for a step beside the agent. A step without a name is known by the named step
// it is reached from, its kind, and its place among the steps of that kind reached from there.
fn beside_name(graph: &graph::Model, vertex: graph::VertexId) -> String {
    let own = &graph.vertices[vertex.0];
    if let Some(name) = &own.name {
        return name.clone();
    }
    let Some(start) = reached_from(graph, vertex) else {
        return own.kind.clone();
    };
    let alike: Vec<usize> = (0..graph.vertices.len())
        .filter(|index| {
            let other = &graph.vertices[*index];
            other.name.is_none() && other.kind == own.kind && reached_from(graph, graph::VertexId(*index)) == Some(start)
        })
        .collect();
    let stem = format!("{}_{}", graph.vertices[start.0].name.as_deref().unwrap_or_default(), own.kind);
    match alike.iter().position(|index| *index == vertex.0) {
        Some(place) if alike.len() > 1 => format!("{stem}_{}", place + 1),
        _ => stem,
    }
}

// The frames of an agent: the entry step first, then every step below it in the order of the plan.
// Each takes the name of its span, and steps that share one are told apart by the names they were declared under.
fn frames<'a>(
    graph: &graph::Model,
    entry: &'a Step,
    lang: ScorerLang,
    used: &mut HashSet<String>,
) -> Result<Vec<Frame<'a>>, String> {
    fn below<'p>(parts: &'p [Part], found: &mut Vec<&'p Step>) {
        for part in parts {
            match part {
                Part::Step(step) => {
                    found.push(step);
                    if let Some(inside) = &step.inside {
                        below(&inside.parts, found);
                    }
                }
                Part::Split(split) => split.branches.iter().for_each(|branch| below(&branch.parts, found)),
                Part::Instances(part) => below(&part.parts, found),
                Part::Loop(part) => below(&part.parts, found),
                Part::Join(join) => below(&join.parts, found),
                _ => {}
            }
        }
    }
    fn inside(step: &Step) -> &[Part] {
        step.inside.as_ref().map_or(&[], |inside| &inside.parts)
    }
    let mut steps = Vec::new();
    if let Some(inside) = &entry.inside {
        below(&inside.parts, &mut steps);
    }
    let name = |step: &Step| -> Result<String, String> {
        let vertex = step.element.vertex().ok_or("a step is a vertex")?;
        span_name(graph, vertex)
            .ok()
            .ok_or_else(|| "mocking span names must be constant strings".to_owned())
    };
    let sort = |step: &Step| step.element.vertex().map(|vertex| sort(graph, vertex));
    // a step that only holds values has no frame, what it holds runs in the frame around it
    steps.retain(|step| sort(step) != Some(Sort::Holder));
    // how many steps print under each name
    let mut shared = HashMap::<String, usize>::new();
    for step in steps.iter().filter(|step| sort(step) == Some(Sort::Span)) {
        *shared.entry(identifier_stem(&name(step)?).unwrap_or_default()).or_default() += 1;
    }
    let mut frames = vec![Frame {
        address: entry.address.clone(),
        vertex: entry.element.vertex().ok_or("a step is a vertex")?,
        function: String::new(),
        state: "root".into(),
        scorer: false,
        parts: inside(entry),
        children: Vec::new(),
    }];
    for step in steps {
        let vertex = step.element.vertex().ok_or("a step is a vertex")?;
        let name = name(step)?;
        let stem = identifier_stem(&name).unwrap_or_default();
        let scorer = sort(step) == Some(Sort::Scorer);
        let readable = match &graph.vertices[vertex.0].name {
            Some(label) if !scorer && shared.get(&stem).copied().unwrap_or(0) > 1 => label.clone(),
            _ => name,
        };
        // a step whose name something other than a step has taken goes by what it runs, with its own
        // name before that when it must
        let taken = |name: &str, used: &HashSet<String>| {
            let name = allocate(name, "", lang, &mut HashSet::new());
            used.contains(&name) && frames.iter().all(|frame| frame.function != name)
        };
        let readable = match span_name(graph, vertex) {
            Ok(runs) if runs != readable && taken(&readable, used) => match taken(&runs, used) {
                true => format!("{readable}_{runs}"),
                false => runs,
            },
            _ => readable,
        };
        frames.push(Frame {
            address: step.address.clone(),
            vertex,
            function: allocate(&readable, "", lang, used),
            state: allocate(&readable, "span", lang, used),
            scorer,
            parts: inside(step),
            children: Vec::new(),
        });
    }
    // a step runs directly inside the nearest step its address lies in
    for index in 1..frames.len() {
        let parent = (0..frames.len())
            .filter(|other| *other != index && frames[index].address.within(&frames[*other].address))
            .max_by_key(|other| frames[*other].address.indexes().len())
            .ok_or("a step runs inside a step that emits a span")?;
        frames[parent].children.push(index);
    }
    Ok(frames)
}

impl Emitter<'_> {
    fn field(&self, vertex: graph::VertexId, name: &str) -> Option<BindingId> {
        (self.graph.vertices[vertex.0].fields.iter().copied()).find(|id| self.graph.bindings[id.0].path == [name])
    }

    // the steps of the plan, in order
    fn steps(&self) -> Vec<graph::VertexId> {
        (self.plan.steps().into_iter())
            .filter_map(|step| step.element.vertex())
            .collect()
    }

    // whether a field of a step is a value of its own and not part of what its span carries
    fn own(&self, id: BindingId) -> bool {
        let binding = &self.graph.bindings[id.0];
        let ElementId::Vertex(vertex) = binding.owner else {
            return false;
        };
        emits(self.graph, vertex).is_none() || !PAYLOAD.contains(&binding.path[0].as_str())
    }

    // The values declared under a name of their own, in the order they are named: what each step
    // keeps for itself, what each edge carries, and what the agent reads from beside it.
    fn declared(&self) -> Result<Vec<BindingId>, String> {
        let graph = self.graph;
        let steps = self.steps();
        let mut declared = Vec::new();
        for (index, binding) in graph.bindings.iter().enumerate() {
            let id = BindingId(index);
            if let ElementId::Vertex(vertex) = binding.owner
                && steps.contains(&vertex)
                && !binding.property
                && !resolved(graph, &binding.value).is_graph_reference()
                // what a system offers a tool is written in the system, not in the step
                && !binding.path.starts_with(&["local".to_owned(), crate::providers::agent::kinds::OFFERS.to_owned()])
                && (self.own(id) || self.forward.iter().any(|r| r.binding == id))
            {
                declared.push(id);
            }
        }
        // a field read from beside the agent may read others, so keep going until none is new
        let mut read = BTreeSet::new();
        for id in &declared {
            self.beside(&graph.bindings[id.0].value, &mut vec![*id], &mut read);
        }
        for vertex in steps.iter().copied().chain([self.agent]) {
            for id in &graph.vertices[vertex.0].fields {
                if !self.own(*id) || vertex == self.agent {
                    self.beside(&graph.bindings[id.0].value, &mut vec![*id], &mut read);
                }
            }
        }
        // a split of a step reads from beside the agent too: what an each split runs over or how many times
        for split in &graph.splits {
            if split.source.vertex().is_some_and(|source| steps.contains(&source)) {
                for id in &split.props {
                    self.beside(&graph.bindings[id.0].value, &mut vec![*id], &mut read);
                }
            }
        }
        // a step a member of a composition takes reads from beside the agent too: what it weighs by,
        // what holds it back and what its action carries
        for composed in &self.composed {
            let moves = (composed.layout.members.iter()).flat_map(|member| member.moves.values().flatten());
            for step in moves {
                let edge = &graph.edges[step.edge.0];
                for id in edge.props.iter().chain(&edge.fields) {
                    self.beside(&graph.bindings[id.0].value, &mut vec![*id], &mut read);
                }
            }
        }
        let mut beside: Vec<(BindingId, BTreeSet<BindingId>)> = Vec::new();
        let mut pending: Vec<_> = read.into_iter().collect();
        while let Some(id) = pending.pop() {
            if beside.iter().any(|(known, _)| *known == id) {
                continue;
            }
            let mut reads = BTreeSet::new();
            self.beside(&graph.bindings[id.0].value, &mut vec![id], &mut reads);
            pending.extend(reads.iter().copied());
            beside.push((id, reads));
        }
        // each is declared after what it reads, and otherwise in the order the shape declares them
        beside.sort_by_key(|(id, _)| *id);
        let mut placed = BTreeSet::new();
        while !beside.is_empty() {
            let ready = (beside.iter())
                .position(|(_, reads)| reads.iter().all(|read| placed.contains(read)))
                .ok_or("values beside the agent read each other in a circle")?;
            let (id, _) = beside.remove(ready);
            placed.insert(id);
            declared.push(id);
        }
        Ok(declared)
    }

    // whether a read of a value from inside another value of the same element is a part of it
    fn part_of(&self, id: BindingId, building: &Building) -> bool {
        let child = &self.graph.bindings[id.0];
        building.last().is_some_and(|parent| {
            let parent = &self.graph.bindings[parent.0];
            parent.owner == child.owner
                && parent.property == child.property
                && child.path.len() > parent.path.len()
                && child.path.starts_with(&parent.path)
        })
    }

    // the value a definition supplies for a context key that reaches a vertex
    fn supplied(&self, vertex: graph::VertexId, key: &str) -> Option<Vec<BindingId>> {
        let supply = (self.graph.context.get(vertex.0)?.iter()).find(|supply| supply.key == key)?;
        let values: Vec<_> = (self.graph.context_values.iter())
            .filter(|value| value.key == key && supply.suppliers.contains(&value.owner))
            .map(|value| value.binding)
            .collect();
        (!values.is_empty()).then_some(values)
    }

    // what a read of a binding is, from where the binding sits
    fn sort(&self, id: BindingId) -> Read {
        let binding = &self.graph.bindings[id.0];
        match binding.owner {
            // a clock holds nothing, and the time is what it is where the clock is read
            ElementId::Vertex(vertex) if crate::providers::time::clock(self.graph, vertex) => Read::Written,
            ElementId::Vertex(vertex) if self.walked.supplied.walks(vertex) => {
                if binding.property {
                    Read::Written
                } else {
                    Read::Held
                }
            }
            ElementId::Vertex(vertex) if vertex == self.agent => Read::Field(vertex),
            ElementId::Vertex(_) if binding.property => Read::Written,
            ElementId::Vertex(_) if self.own(id) => Read::Held,
            ElementId::Vertex(vertex) => Read::Field(vertex),
            ElementId::Edge(_) if binding.path == ["guard"] => Read::Held,
            ElementId::Split(_) if matches!(binding.path[0].as_str(), "items" | "count") => Read::Held,
            _ => Read::Computed,
        }
    }

    // gathers the values from beside the agent that a value reads, each declared once for the trace
    fn beside(&self, value: &Value, building: &mut Building, found: &mut BTreeSet<BindingId>) {
        let mut read = BTreeSet::new();
        self.reads(value, building, &mut read);
        found.extend(read.into_iter().filter(
            |id| matches!(self.graph.bindings[id.0].owner, ElementId::Vertex(vertex) if self.walked.supplied.walks(vertex)),
        ));
    }

    // gathers the values held under a name of their own that a value reads where it is computed
    fn reads(&self, value: &Value, building: &mut Building, found: &mut BTreeSet<BindingId>) {
        let read = |this: &Self, id: BindingId, building: &mut Building, found: &mut BTreeSet<BindingId>| {
            let binding = &this.graph.bindings[id.0];
            match this.sort(id) {
                Read::Held => {
                    found.insert(id);
                }
                Read::Written => this.reads(&binding.value, building, found),
                Read::Computed => this.inside(id, building, found),
                Read::Field(_) => {}
            }
        };
        match value {
            Value::BindingRef(id, _) if self.part_of(*id, building) => self.inside(*id, building, found),
            Value::BindingRef(id, _) => read(self, *id, building, found),
            Value::Template(template) => {
                for part in &template.parts {
                    if let graph::Part::BindingRef(id) = part {
                        read(self, *id, building, found);
                    }
                }
            }
            Value::Input { binding, .. } => {
                if !self.carried.iter().any(|carried| carried.into == *binding) {
                    for wire in self.feeds(*binding) {
                        read(self, wire.give, building, found);
                    }
                }
            }
            Value::Context {
                owner: ElementId::Vertex(vertex),
                path,
            } => {
                let Some(key) = path.first() else { return };
                if let Some(supplied) = self.walked.supplied.value(*vertex, key) {
                    self.reads(supplied, building, found);
                } else if let Some([id]) = self.supplied(*vertex, key).as_deref() {
                    if self.member(*id) {
                        read(self, *id, building, found);
                    } else {
                        self.inside(*id, building, found);
                    }
                }
            }
            _ => {}
        }
        for operand in value.operands() {
            self.reads(operand, building, found);
        }
    }

    fn inside(&self, id: BindingId, building: &mut Building, found: &mut BTreeSet<BindingId>) {
        if building.contains(&id) {
            return;
        }
        building.push(id);
        self.reads(&self.graph.bindings[id.0].value, building, found);
        building.pop();
    }

    // the value a read of a held value prints, which is another when the value only stands for it
    fn stands_for(&self, held: Held) -> Held {
        let mut held = held;
        for _ in 0..self.aliases.len() {
            match self.aliases.iter().find(|(alias, _)| *alias == held) {
                Some((_, target)) => held = *target,
                None => break,
            }
        }
        held
    }

    // Where each held value is declared. A value belongs where its step runs or its split decides:
    // inside the innermost branch that holds that place, when everything that reads the value is in
    // the branch too. Otherwise it is declared further out, where every reader can name it: a
    // branch around that one, or the frame. So a value of a step on a branch not taken is not computed.
    fn placement(&self, named: &[Held]) -> Result<Vec<(Held, Place)>, String> {
        // the branches and iterations of the plan, each with whether it is a iteration
        fn containers(plan: &Plan, parts: &[Part], found: &mut Vec<(Address, bool)>) {
            for part in parts {
                match part {
                    Part::Step(step) => {
                        if let Some(inside) = &step.inside {
                            // a state of a composition runs each time a member arrives at it
                            if plan.composes(step.element) {
                                for state in &inside.parts {
                                    if let Part::Step(state) = state {
                                        found.push((state.address.clone(), true));
                                    }
                                }
                            }
                            containers(plan, &inside.parts, found);
                        }
                    }
                    // what a join leads to runs once for each time it goes on
                    Part::Join(join) => {
                        found.push((join.address.clone(), join.repeats(plan)));
                        containers(plan, &join.parts, found);
                    }
                    Part::Split(split) => {
                        for branch in &split.branches {
                            found.push((branch.address.clone(), false));
                            containers(plan, &branch.parts, found);
                        }
                    }
                    Part::Instances(part) => {
                        found.push((part.address.clone(), true));
                        containers(plan, &part.parts, found);
                    }
                    Part::Loop(part) => {
                        found.push((part.address.clone(), true));
                        containers(plan, &part.parts, found);
                    }
                    _ => {}
                }
            }
        }
        let mut all = Vec::new();
        containers(self.plan, &self.plan.root.parts, &mut all);
        // the branches and iterations a place lies in, innermost first
        let around = |address: &Address| {
            let mut found: Vec<(Address, bool)> = (all.iter())
                .filter(|(container, _)| container != address && address.within(container))
                .cloned()
                .collect();
            found.sort_by_key(|(container, _)| std::cmp::Reverse(container.indexes().len()));
            found
        };
        // what each split decides by, with where the split is and the frame that holds it
        let mut decisions: Vec<(Held, Address, usize)> = Vec::new();
        for frame in 0..self.frames.len() {
            for (held, split) in self.splits(frame)? {
                decisions.push((held, split, frame));
            }
        }
        // the places a value may be declared, from where it belongs outwards
        let mut chains: Vec<Vec<Place>> = Vec::new();
        for held in named {
            let decision = decisions.iter().find(|(decided, ..)| decided == held);
            let (home, frame) = match (decision, held) {
                (Some((_, split, frame)), _) => (split.clone(), *frame),
                (None, Held::Value(id)) => (self.site(*id), 0),
                (None, Held::Pick(_) | Held::Firings(_)) => {
                    return Err("a pick or a join belongs to a part of the plan".into());
                }
            };
            // what a step keeps for itself is declared in the step when only the step reads it
            let own = match (decision, held) {
                (None, Held::Value(id)) if matches!(self.graph.bindings[id.0].owner, ElementId::Vertex(_)) => {
                    (self.frames.iter().position(|frame| frame.address == home)).filter(|frame| *frame != 0)
                }
                _ => None,
            };
            // a value of one iteration is never declared outside the iteration
            let mut chain: Vec<Place> = own.map(Place::Frame).into_iter().collect();
            let mut bounded = false;
            for (container, round) in around(&home) {
                if container.within(&self.frames[frame].address) {
                    chain.push(Place::Branch(container));
                } else if !chain.contains(&Place::Frame(frame)) {
                    // the frame itself lies in this branch or iteration
                    chain.push(Place::Frame(frame));
                }
                if round {
                    bounded = true;
                    break;
                }
            }
            if !bounded {
                if !chain.contains(&Place::Frame(frame)) {
                    chain.push(Place::Frame(frame));
                }
                if frame != 0 {
                    chain.push(Place::Frame(0));
                }
            }
            chains.push(chain);
        }
        // what reads each value: parts of the plan, and other values wherever those are declared
        let mut parts: Vec<(Held, Address)> = Vec::new();
        let mut values: Vec<(Held, Held)> = Vec::new();
        let read = |id: BindingId| -> Vec<Held> {
            let mut read = BTreeSet::new();
            self.reads(&self.graph.bindings[id.0].value, &mut vec![id], &mut read);
            (read.into_iter()).map(|id| self.stands_for(Held::Value(id))).collect()
        };
        for held in named {
            if self.stands_for(*held) != *held {
                continue;
            }
            match held {
                Held::Value(id) => values.extend(read(*id).into_iter().map(|read| (read, *held))),
                Held::Firings(_) => {}
                Held::Pick(split) => {
                    let split = (self.weighted(self.frames[0].parts, *split)).ok_or("a weighted split is not in the plan")?;
                    if let Routing::OneOf(weights) = &split.routing {
                        for weight in weights {
                            values.extend(weight.guard.iter().map(|id| (self.stands_for(Held::Value(*id)), *held)));
                            for id in &weight.weights {
                                values.extend(read(*id).into_iter().map(|read| (read, *held)));
                            }
                        }
                    }
                }
            }
        }
        for read in &self.forward {
            let binding = &self.graph.bindings[read.binding.0];
            let check = |id: BindingId| {
                if self.early_effect(&self.graph.bindings[id.0].value, &read.reader, &mut BTreeSet::new()) {
                    let name = binding
                        .owner
                        .vertex()
                        .and_then(|vertex| self.graph.vertices[vertex.0].name.as_deref())
                        .unwrap_or("producer");
                    return Err(format!(
                        "reading `{name}.{}` in this iteration would require an effect before control reaches the producer",
                        binding.path.join(".")
                    ));
                }
                Ok(())
            };
            check(read.binding)?;
            let field = Held::Value(read.binding);
            parts.push((field, read.reader.clone()));
            for (split, index) in self.forward_branches(read) {
                match &split.routing {
                    Routing::Where { conditions, .. } => {
                        for &id in &conditions[split.routing_index(index)] {
                            check(id)?;
                            values.push((self.stands_for(id.into()), field));
                        }
                    }
                    Routing::OneOf(_) => {
                        return Err("a forward read would require making a weighted choice before control reaches it".into());
                    }
                    _ => {}
                }
            }
        }
        for (held, split, _) in &decisions {
            parts.push((self.stands_for(*held), split.clone()));
        }
        // a loop reads, when a iteration has run, whether a back edge was traversed, what it carries and its bound
        for part in loops(&self.plan.root.parts) {
            let mut read: Vec<BindingId> = Vec::new();
            for back in &part.back {
                if let Some(bound) = back.bound {
                    let mut bounded = BTreeSet::new();
                    self.reads(&self.graph.bindings[bound.0].value, &mut vec![bound], &mut bounded);
                    read.extend(bounded);
                }
            }
            for carried in self.carried.iter().filter(|carried| carried.rounds == part.address) {
                read.extend(carried.back.iter().map(|(_, value)| *value));
            }
            parts.extend(
                read.into_iter()
                    .map(|id| (self.stands_for(Held::Value(id)), part.address.clone())),
            );
        }
        // a join reads, where it is, whether each input arrived, what each carries and how many it needs
        for join in joins(&self.plan.root.parts) {
            let mut read: Vec<BindingId> = Vec::new();
            // a join that keeps its arrivals reads what each input carries and its key where the input arrives
            if self.log(join).is_some() {
                for input in &join.inputs {
                    let mut there: Vec<BindingId> = self.graph.edges[input.edge.0]
                        .wire
                        .as_ref()
                        .map(|wire| wire.give)
                        .into_iter()
                        .collect();
                    if let Some(key) = join.enabled.correlate {
                        self.reads(&self.graph.bindings[key.0].value, &mut vec![key], &mut BTreeSet::new());
                        let mut keyed = BTreeSet::new();
                        self.reads(&self.graph.bindings[key.0].value, &mut vec![key], &mut keyed);
                        there.extend(keyed);
                    }
                    parts.extend((there.into_iter()).map(|id| (self.stands_for(Held::Value(id)), input.place.clone())));
                }
            }
            for input in join.inputs.iter().filter(|_| self.log(join).is_none()) {
                for (split, index) in self.passed(join, input) {
                    match &split.routing {
                        Routing::Where { conditions, .. } => read.extend(conditions.get(index).into_iter().flatten()),
                        Routing::OneOf(_) => {
                            if let ElementId::Split(split) = split.by {
                                parts.push((Held::Pick(split), join.address.clone()));
                            }
                        }
                        _ => {}
                    }
                }
                read.extend(self.graph.edges[input.edge.0].wire.as_ref().map(|wire| wire.give));
            }
            parts.extend(
                read.into_iter()
                    .map(|id| (self.stands_for(Held::Value(id)), join.address.clone())),
            );
            let own = match join.enabled.rule {
                Enabling::Count(count) => vec![count],
                Enabling::Fold { initial, combine, .. } => vec![initial, combine],
                _ => Vec::new(),
            };
            for id in own {
                let mut read = BTreeSet::new();
                self.reads(&self.graph.bindings[id.0].value, &mut vec![id], &mut read);
                parts.extend(
                    read.into_iter()
                        .map(|id| (self.stands_for(Held::Value(id)), join.address.clone())),
                );
            }
        }
        for (index, frame) in self.frames.iter().enumerate() {
            let vertex = if index == 0 { self.agent } else { frame.vertex };
            for id in (self.graph.vertices[frame.vertex.0].fields.iter()).chain(&self.graph.vertices[vertex.0].fields) {
                let binding = &self.graph.bindings[id.0];
                if matches!(binding.path[0].as_str(), "duration")
                    && binding.owner == ElementId::Vertex(frame.vertex)
                    && !self.told_length(*id)
                {
                    parts.push((self.stands_for(Held::Value(*id)), frame.address.clone()));
                } else if !self.own(*id) || vertex == self.agent {
                    parts.extend(read(*id).into_iter().map(|read| (read, frame.address.clone())));
                }
            }
        }
        let holds = |place: &Place, reader: &Address| match place {
            Place::Branch(inside) => reader.within(inside),
            Place::Frame(frame) => *frame == 0 || reader.within(&self.frames[*frame].address),
        };
        let mut chosen = vec![0usize; named.len()];
        let at = |held: Held| named.iter().position(|named| *named == held);
        // a value goes outwards until the place it is declared in holds a reader
        let widen = |chosen: &mut Vec<usize>, index: usize, reader: &Address| {
            let before = chosen[index];
            while chosen[index] + 1 < chains[index].len() && !holds(&chains[index][chosen[index]], reader) {
                chosen[index] += 1;
            }
            chosen[index] != before
        };
        loop {
            let mut changed = false;
            for (held, reader) in &parts {
                if let Some(index) = at(*held) {
                    changed |= widen(&mut chosen, index, reader);
                }
            }
            for (held, reader) in &values {
                let (Some(index), Some(reader)) = (at(*held), at(*reader)) else {
                    continue;
                };
                // a value is read where the value that reads it is declared
                let reader = match &chains[reader][chosen[reader]] {
                    Place::Branch(inside) => inside.clone(),
                    Place::Frame(frame) => self.frames[*frame].address.clone(),
                };
                changed |= widen(&mut chosen, index, &reader);
            }
            if !changed {
                break;
            }
        }
        // what is left unheld is a value of one iteration read from outside the iteration
        for (held, reader) in &parts {
            if let Some(index) = at(*held)
                && !holds(&chains[index][chosen[index]], reader)
            {
                return Err("a value of one iteration is read from outside the iteration".into());
            }
        }
        Ok((named.iter().zip(chains).zip(chosen))
            .map(|((held, mut chain), chosen)| (*held, chain.swap_remove(chosen)))
            .collect())
    }

    // the values held in one place, in the order they are named
    fn placed(&self, place: &Place) -> Vec<Held> {
        (self.places.iter())
            .filter(|(_, found)| found == place)
            .map(|(held, _)| *held)
            .collect()
    }

    // whether a value belongs to a step of the plan
    fn member(&self, id: BindingId) -> bool {
        matches!(self.graph.bindings[id.0].owner, ElementId::Vertex(owner) if self.steps().contains(&owner))
    }

    // The value another value stands for, when it is that value and nothing more.
    fn alone(&self, value: &Value, building: &mut Building) -> Option<BindingId> {
        let through = |this: &Self, id: BindingId, building: &mut Building| {
            if building.contains(&id) {
                return None;
            }
            building.push(id);
            let found = this.alone(&this.graph.bindings[id.0].value, building);
            building.pop();
            found
        };
        let read = |this: &Self, id: BindingId, building: &mut Building| match this.sort(id) {
            Read::Held => Some(id),
            Read::Written => this.alone(&this.graph.bindings[id.0].value, building),
            Read::Computed => through(this, id, building),
            Read::Field(_) => None,
        };
        match value {
            Value::BindingRef(id, _) if self.part_of(*id, building) => through(self, *id, building),
            Value::BindingRef(id, _) => read(self, *id, building),
            Value::Input {
                binding,
                ty: graph::FieldType::Any,
            } if !self.carried.iter().any(|carried| carried.into == *binding) => match self.feeds(*binding).as_slice() {
                [wire] => read(self, wire.give, building),
                _ => None,
            },
            Value::Context {
                owner: ElementId::Vertex(vertex),
                path,
            } if path.len() == 1 => {
                if let Some(supplied) = self.walked.supplied.value(*vertex, &path[0]) {
                    self.alone(supplied, building)
                } else if let Some([id]) = self.supplied(*vertex, &path[0]).as_deref() {
                    if self.member(*id) {
                        read(self, *id, building)
                    } else {
                        through(self, *id, building)
                    }
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    // the value an edge of the data flow graph feeds a field
    fn feeds(&self, into: BindingId) -> Vec<&graph::Wire> {
        let steps = self.steps();
        self.graph
            .edges
            .iter()
            .enumerate()
            .filter(|(index, edge)| {
                !self.plan.is_back(self.graph, graph::EdgeId(*index))
                    && edge
                        .source
                        .vertex()
                        .is_some_and(|source| source == self.agent || steps.contains(&source))
            })
            .filter_map(|(_, edge)| edge.wire.as_ref())
            .filter(|wire| wire.take == into)
            .collect()
    }

    fn received(&self, into: BindingId, at: &At, building: &mut Building) -> Result<Expr, String> {
        let wires = self.feeds(into);
        if let [wire] = wires.as_slice() {
            return self.read(wire.give, at, building);
        }
        let target = self.graph.bindings[into.0].owner;
        let steps = self.plan.steps();
        if let Some(via) = steps
            .iter()
            .find(|step| step.element == target && step.address == at.reader)
            .and_then(|step| step.via)
        {
            let wire = wires
                .iter()
                .find(|wire| wire.arrivals.contains(&via))
                .ok_or("no wire supplies this arrival")?;
            return self.read(wire.give, at, building);
        }
        let join = target
            .vertex()
            .and_then(|vertex| self.leads_to(vertex))
            .ok_or("multiple port inputs require an arriving control edge")?;
        let arrivals = self.arrivals(join, at)?;
        let first = Expr::op(Op::Index, vec![arrivals, Expr::number(0)]);
        let edge = Expr::op(Op::Index, vec![first, Expr::string("edge")]);
        let mut result = Expr::Null;
        for input in join.inputs.iter().rev() {
            let Some(wire) = wires.iter().find(|wire| wire.arrivals.contains(&input.edge)) else {
                continue;
            };
            result = Expr::Conditional {
                condition: Box::new(Expr::op(Op::Equal, vec![edge.clone(), self.arrival_name(input)])),
                yes: Box::new(self.read(wire.give, at, building)?),
                no: Box::new(result),
            };
        }
        Ok(result)
    }

    // the part of the plan that computes a value: the step it belongs to, or the step its edge leaves
    fn site(&self, id: BindingId) -> Address {
        self.site_of(self.graph.bindings[id.0].owner)
    }

    // the step an element is computed at
    fn site_of(&self, element: ElementId) -> Address {
        let element = match element {
            ElementId::Edge(edge) => self.graph.edges[edge.0].source,
            ElementId::Split(split) => self.graph.splits[split.0].source,
            owner => owner,
        };
        (self.plan.steps().into_iter())
            .find(|step| step.element == element)
            .map(|step| step.address.clone())
            .unwrap_or_else(Address::root)
    }

    fn local(&self, id: Held) -> Result<&str, String> {
        (self.names.iter())
            .find(|(named, _)| *named == id)
            .map(|(_, name)| name.as_str())
            .ok_or_else(|| format!("unknown agent variable {:?}", held_name(id)))
    }

    // a read of a value declared under a name of its own
    fn held(&self, id: impl Into<Held>, at: &At) -> Result<Expr, String> {
        let id = self.stands_for(id.into());
        // a value held by a step that is not running here is read from what that step kept
        if let Some((_, holder, scope)) =
            (at.moved.iter()).find(|(moved, holder, _)| *moved == id && !at.running.contains(holder))
        {
            let local = self.local(id)?.to_owned();
            return Ok(
                self.descend(Expr::Name(self.frames[*scope].state.clone()), &[*holder], &|frame| {
                    read_field(frame, &local, false)
                }),
            );
        }
        Ok(Expr::call(self.local(id)?, vec![]))
    }

    // reads something of a step by going down from a frame through the steps that hold it
    fn descend(&self, frame: Expr, below: &[usize], read: &dyn Fn(Expr) -> Expr) -> Expr {
        let Some((child, rest)) = below.split_first() else {
            return read(frame);
        };
        let key = &self.frames[*child].state;
        let mut selected = Expr::op(Op::Child, vec![frame.clone(), Expr::string(key)]);
        if let Expr::Name(name) = &frame {
            selected = selected.read(Dependency::Child(name.clone(), key.clone()));
        }
        let item = format!("{key}_selected");
        let result = self.descend(Expr::Name(item.clone()), rest, read);
        let parameter = code::Parameter::new(item);
        Expr::op(
            Op::At,
            vec![
                selected,
                result.lambda(vec![if self.lang == ScorerLang::Typescript {
                    parameter.typed("Span")
                } else {
                    parameter
                }]),
            ],
        )
    }

    // a read of a field a step's span carries, with the keys that select inside it
    fn carried(&self, vertex: graph::VertexId, id: BindingId, at: &At) -> Result<Expr, String> {
        let binding = &self.graph.bindings[id.0];
        // the input of the agent, or a key of it, is held by the step it enters
        let target = if vertex == self.agent {
            if binding.path.first().is_some_and(|key| key == "parameters") {
                let mut result = Expr::from("context").member("parameters");
                for key in &binding.path[1..] {
                    result = Expr::op(Op::Index, vec![result, Expr::string(key)]);
                }
                return Ok(result);
            }
            if binding.path.first().is_none_or(|key| key != "input") {
                return Err("only agent input can be read by its steps".into());
            }
            self.frames[0].address.clone()
        } else {
            let reach = self.plan.reach(&at.reader, ElementId::Vertex(vertex));
            match (reach.how, reach.target) {
                // after a loop a step is read as its last iteration left it
                // inside a composition a state is read as it last ran, which its span is kept as
                (Resolved::Same | Resolved::Round | Resolved::Last | Resolved::Latest, Some(target)) => target,
                // a step on another branch of a split that takes one did not run
                (Resolved::Nothing, _) => return Ok(Expr::Null),
                (Resolved::Written, _) => return Err("reference leaves the selected agent trace".into()),
                _ => return Err("this read is not printed from the plan yet".into()),
            }
        };
        // a state of a composition that is not running here is read as it was kept when it ran
        let kept = (self.composed.iter()).find_map(|composed| {
            (composed.kept.iter())
                .find(|(state, key, _)| *state == target && *key == binding.path[0])
                .map(|(_, _, name)| (composed, name))
        });
        // A state is read this way by whatever is not running inside it. A step inside a state is read
        // this way by another state alone: its own state reads it as any step is read, and so does a
        // value that belongs to no state, which is computed when it is first read.
        let beside = |composed: &Composed| {
            if at.running.iter().any(|frame| self.frames[*frame].address == target) {
                return true;
            }
            let states: Vec<&Address> = (self.plan.steps().into_iter())
                .find(|step| step.address == composed.address)
                .into_iter()
                .flat_map(|step| step.inside.iter().flat_map(|inside| &inside.parts))
                .filter_map(|part| match part {
                    Part::Step(state) => Some(&state.address),
                    _ => None,
                })
                .collect();
            let Some(home) = states.iter().find(|state| ***state != target && target.within(state)) else {
                return false;
            };
            let inside = |state: &Address| {
                at.reader.within(state) || at.running.iter().any(|frame| self.frames[*frame].address.within(state))
            };
            inside(home) || !states.iter().any(|state| state != home && inside(state))
        };
        if let Some((composed, name)) = kept
            && !beside(composed)
        {
            let mut result = Expr::Name(name.clone()).read(Dependency::Variable(format!("step {}", composed.address)));
            for key in binding.path.iter().skip(1) {
                result = Expr::op(Op::Index, vec![result, Expr::string(key)]);
            }
            return Ok(result);
        }
        // the frames from the entry down to the step
        let chain: Vec<usize> = (1..=target.indexes().len())
            .filter_map(|length| (self.frames.iter()).position(|frame| frame.address.indexes() == &target.indexes()[..length]))
            .collect();
        if chain.last().is_none_or(|last| self.frames[*last].address != target) {
            return Err("reference leaves the selected agent trace".into());
        }
        // statements in order read a frame that is running by its name, and go down from there
        let start = if at.direct {
            (chain.iter().rposition(|frame| at.running.contains(frame))).unwrap_or(0)
        } else {
            0
        };
        let key = binding.path[0].as_str();
        let direct = at.direct;
        let mut result = self.descend(
            Expr::Name(self.frames[chain[start]].state.clone()),
            &chain[start + 1..],
            &|frame| read_field(frame, key, direct),
        );
        for key in binding.path.iter().skip(1) {
            result = Expr::op(Op::Index, vec![result, Expr::string(key)]);
        }
        Ok(result)
    }

    // A draw consumes the generated agent's random source and provider calls may have effects.
    // Follow aliases evaluated early, stopping at fields control has already reached.
    fn early_effect(&self, value: &Value, reader: &Address, seen: &mut BTreeSet<BindingId>) -> bool {
        use graph::Func::*;
        let binding_effect = |id: BindingId, seen: &mut BTreeSet<BindingId>| {
            let site = self.site(id);
            site >= *reader && seen.insert(id) && self.early_effect(&self.graph.bindings[id.0].value, reader, seen)
        };
        match value {
            Value::Func {
                func:
                    Call { .. }
                    | Choice(_)
                    | Range(_)
                    | Weighted(_)
                    | Normal { .. }
                    | Lognormal { .. }
                    | Exponential { .. }
                    | Pareto { .. }
                    | Beta { .. }
                    | Poisson { .. }
                    | Chance { .. }
                    | Sample { .. }
                    | Uuid
                    | Hex { .. }
                    | Alphanum { .. },
                ..
            } => true,
            Value::BindingRef(id, _) => binding_effect(*id, seen),
            Value::Template(template)
                if template
                    .parts
                    .iter()
                    .any(|p| matches!(p, graph::Part::BindingRef(id) if binding_effect(*id, seen))) =>
            {
                true
            }
            _ => value.operands().into_iter().any(|part| self.early_effect(part, reader, seen)),
        }
    }

    fn forward_branches(&self, read: &graph::walking::Read) -> Vec<(&Split, usize)> {
        let target = read.reach.target.as_ref().expect("forward read has a target");
        splits(&self.plan.root.parts)
            .into_iter()
            .filter_map(|split| {
                split
                    .branches
                    .iter()
                    .position(|branch| target.within(&branch.address) && !read.reader.within(&branch.address))
                    .map(|index| (split, index))
            })
            .collect()
    }

    // a read of a binding, from wherever it is written
    fn read(&self, id: BindingId, at: &At, building: &mut Building) -> Result<Expr, String> {
        if let Some(read) = self
            .forward
            .iter()
            .find(|read| read.binding == id && read.reader == at.reader)
        {
            let mut result = self.held(id, at)?;
            for (split, index) in self.forward_branches(read).into_iter().rev() {
                if let Some(condition) = self.taken(split, index, at)? {
                    result = Expr::Conditional {
                        condition: Box::new(condition),
                        yes: Box::new(result),
                        no: Box::new(Expr::Null),
                    };
                }
            }
            return Ok(result);
        }
        match self.sort(id) {
            Read::Held => self.held(id, at),
            Read::Written => self.value(&self.graph.bindings[id.0].value, at, building),
            Read::Computed => self.binding(id, at, building),
            Read::Field(vertex) => self.carried(vertex, id, at),
        }
    }

    // the value of a binding, computed where it is asked for
    fn binding(&self, id: BindingId, at: &At, building: &mut Building) -> Result<Expr, String> {
        if building.contains(&id) {
            return Err("circular value propagation".into());
        }
        building.push(id);
        let binding = &self.graph.bindings[id.0];
        // what a system offers a tool is written in the system, so the step keeps the rest
        let value = match &binding.value {
            Value::Object(object)
                if self.serving.get().is_none()
                    && binding.path == ["local"]
                    && object
                        .elem
                        .iter()
                        .any(|field| field.key == crate::providers::agent::kinds::OFFERS) =>
            {
                let mut rest = object.clone();
                rest.elem.retain(|field| field.key != crate::providers::agent::kinds::OFFERS);
                self.value(&Value::Object(rest), at, building)
            }
            value => self.value(value, at, building),
        };
        building.pop();
        value
    }

    fn value(&self, value: &Value, at: &At, building: &mut Building) -> Result<Expr, String> {
        let lang = self.lang;
        let index = |mut value: Expr, keys: &[String]| {
            for key in keys {
                value = Expr::op(Op::Index, vec![value, Expr::string(key)]);
            }
            value
        };
        if let Value::Context {
            owner: ElementId::Edge(scope),
            path,
        } = value
            && (path == &["prior_occurrences"] || path == &["current_value"])
        {
            return Ok(Expr::Name(format!("{}_{}", path[0], scope.0)));
        }
        if let Value::Context {
            owner: ElementId::Split(scope),
            path,
        } = value
            && let Some((key, rest)) = path.split_first()
            && matches!(key.as_str(), "item" | "index" | "count")
        {
            return Ok(index(Expr::Name(format!("each_{}_{key}", scope.0)), rest));
        }
        // inside a system's function, what the tool is asked with is the request it is handed
        if let (Some((_, Some(tool))), Value::BindingRef(id, _)) = (self.serving.get(), value) {
            let binding = &self.graph.bindings[id.0];
            if binding.owner == ElementId::Vertex(tool)
                && !binding.property
                && let Some(("input", rest)) = binding.path.split_first().map(|(first, rest)| (first.as_str(), rest))
            {
                return Ok(index("request".into(), rest));
            }
        }
        if let Value::Context {
            owner: ElementId::Vertex(owner),
            path,
        } = value
            && let Some(key) = path.first()
        {
            // what a system told a tool is what the system's function hands back
            if key == crate::providers::agent::kinds::SERVED
                && crate::providers::agent::lowering::system(self.graph, *owner).is_some()
            {
                let asked = Expr::call(super::SERVED_CALL, Vec::new());
                let whole = self.field(*owner, "error").is_some();
                return Ok(index(asked, &path[if whole { 1 } else { path.len().min(2) }..]));
            }
            if self.graph.vertices[owner.0]
                .def
                .detail::<crate::providers::agent::kinds::System>()
                .is_some()
            {
                let inside = self.serving.get().is_some_and(|(system, _)| system == *owner);
                let timed = (self.graph.composition(*owner).ok())
                    .and_then(|layout| {
                        (layout.members.into_iter())
                            .find(|member| self.graph.vertices[member.graph.0].name.as_deref() == Some(key))
                    })
                    .map(|member| member.accepts.is_empty());
                let read = match (timed, inside) {
                    (Some(true), true) => Expr::call(key.as_str(), vec!["context".into()]),
                    (Some(true), false) => {
                        let (_, alias) = super::system_names(&named(self.graph, *owner)?, lang)?;
                        Expr::call(Expr::from(alias).member(key.as_str()), vec!["context".into()])
                    }
                    (Some(false), true) => Expr::Name("STATE".into()).index(Expr::string(key)),
                    (None, true) => self.kept_field(*owner, key),
                    (_, false) => return Err("what a system holds is read inside the system".into()),
                };
                return Ok(index(read, &path[1..]));
            }
        }
        Ok(match value {
            Value::Str(value) => Expr::string(value),
            Value::Num(graph::Number::Int(value)) => {
                if lang == ScorerLang::Typescript && !(-9_007_199_254_740_991..=9_007_199_254_740_991).contains(value) {
                    return Err("integer is outside TypeScript's safe integer range".into());
                }
                Expr::number(value)
            }
            Value::Num(graph::Number::Float(value)) if value.is_finite() => float(*value, lang),
            Value::Num(_) => return Err("this runtime value is not supported by agent generation".into()),
            Value::Bool(value) => Expr::Bool(*value),
            Value::Null => Expr::Null,
            Value::Array(array) => Expr::Array(
                (array.elem.iter())
                    .map(|item| {
                        Ok(match item {
                            graph::ArrayElem::Item(value) => {
                                let value = self.value(value, at, building)?;
                                // statements in order evaluate every item where the array is built
                                if at.direct { value } else { value.lazy() }
                            }
                            graph::ArrayElem::Spread(value) => {
                                Expr::Spread(Box::new(Expr::op(Op::Array, vec![self.value(value, at, building)?])))
                            }
                        })
                    })
                    .collect::<Result<_, String>>()?,
            ),
            Value::Object(object) => Expr::Object(
                (object.elem.iter())
                    .map(|item| {
                        let value = self.value(&item.value, at, building)?;
                        Ok((item.key.clone(), if at.direct { value } else { value.lazy() }))
                    })
                    .collect::<Result<_, String>>()?,
            ),
            Value::Template(template) => Expr::Template(
                (template.parts.iter())
                    .map(|part| {
                        Ok(match part {
                            graph::Part::Lit(text) => Expr::string(text),
                            graph::Part::BindingRef(id) => Expr::op(Op::Text, vec![self.read(*id, at, building)?]),
                            graph::Part::Dynamic(value) => Expr::op(Op::Text, vec![self.value(value, at, building)?]),
                        })
                    })
                    .collect::<Result<_, String>>()?,
            ),
            Value::Unary { op, operand, .. } => {
                let operand = self.value(operand, at, building)?;
                match op {
                    UnaryOp::Not => Expr::op(Op::Boolean, vec![operand]).not(),
                    UnaryOp::Neg => Expr::op(Op::Arithmetic, vec![Expr::string("-"), Expr::number(0), operand]),
                }
            }
            Value::Binary { op, lhs, rhs, .. } => {
                let left = self.value(lhs, at, building)?;
                let right = self.value(rhs, at, building)?;
                // whether something written out is null is plain before anything runs
                let null = |value: &Expr| matches!(value, Expr::Null);
                match (op, written(&left), written(&right)) {
                    (BinOp::Eq, Some(a), Some(b)) if null(&left) || null(&right) => Expr::Bool(a == b),
                    (BinOp::Ne, Some(a), Some(b)) if null(&left) || null(&right) => Expr::Bool(a != b),
                    (BinOp::Eq | BinOp::Ne, ..) => {
                        let equal = Expr::op(Op::Equal, vec![left, right]);
                        if *op == BinOp::Ne { equal.not() } else { equal }
                    }
                    (BinOp::And | BinOp::Or, ..) => {
                        Expr::op(Op::Boolean, vec![left]).binary(*op, Expr::op(Op::Boolean, vec![right]))
                    }
                    (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, ..) => {
                        Expr::op(Op::Num, vec![left]).binary(*op, Expr::op(Op::Num, vec![right]))
                    }
                    _ => Expr::op(
                        Op::Arithmetic,
                        vec![
                            Expr::string(match op {
                                BinOp::Add => "+",
                                BinOp::Sub => "-",
                                BinOp::Mul => "*",
                                BinOp::Div => "/",
                                _ => "%",
                            }),
                            left,
                            right,
                        ],
                    ),
                }
            }
            Value::Cond { cond, then, otherwise } => match self.value(cond, at, building)? {
                // a condition that is already decided leaves only the branch it takes
                Expr::Bool(true) => self.value(then, at, building)?,
                Expr::Bool(false) => self.value(otherwise, at, building)?,
                cond => Expr::Conditional {
                    condition: Box::new(Expr::op(Op::Boolean, vec![cond])),
                    yes: Box::new(self.value(then, at, building)?),
                    no: Box::new(self.value(otherwise, at, building)?),
                },
            },
            Value::Index { target, index, .. } => Expr::op(
                Op::Index,
                vec![self.value(target, at, building)?, self.value(index, at, building)?],
            ),
            Value::Slice { target, start, end, .. } => {
                let mut bound = |value: &Option<Box<Value>>| {
                    Ok::<_, String>(match value {
                        Some(value) => self.value(value, at, building)?,
                        None => Expr::Null,
                    })
                };
                let (start, end) = (bound(start)?, bound(end)?);
                Expr::op(Op::Slice, vec![self.value(target, at, building)?, start, end])
            }
            Value::Func { func, range } => self.function(func, *range, at, building)?,
            Value::BindingRef(id, _) if self.part_of(*id, building) && self.forward.iter().any(|r| r.binding == *id) => {
                self.held(*id, at)?
            }
            Value::BindingRef(id, _) if self.part_of(*id, building) => self.binding(*id, at, building)?,
            Value::BindingRef(id, _) => self.read(*id, at, building)?,
            Value::Input { binding, ty } => {
                // a field fed iteration a loop reads the one name that holds what the iteration was given
                let value = match self.carried.iter().find(|carried| carried.into == *binding) {
                    Some(carried) => Expr::Name(carried.name.clone()),
                    None => self.received(*binding, at, building)?,
                };
                if *ty == graph::FieldType::Any {
                    value
                } else {
                    Expr::op(Op::CheckType, vec![value, Expr::string(format!("{ty:?}").to_lowercase())])
                }
            }
            Value::Context { path, .. } if path.first().is_some_and(|key| key == "parent") => {
                return Err("`context.parent` is supplied to the provider and cannot be read by a field".into());
            }
            Value::Context {
                owner: ElementId::Vertex(vertex),
                path,
            } if path
                .first()
                .is_some_and(|key| self.walked.supplied.value(*vertex, key).is_some()) =>
            {
                // the contributor that walks this vertex says what the key holds
                let supplied = self.walked.supplied.value(*vertex, &path[0]).expect("checked above");
                index(self.value(supplied, at, building)?, &path[1..])
            }
            Value::Context {
                owner: ElementId::Vertex(vertex),
                path,
            } if path.first().is_some_and(|key| self.supplied(*vertex, key).is_some()) => {
                // the definition that provides this key supplies its value
                let supplied = self.supplied(*vertex, &path[0]).expect("checked above");
                let [id] = supplied.as_slice() else {
                    return Err(format!("`context.{}` reaches this step from more than one supplier", path[0]));
                };
                let value = if self.member(*id) {
                    self.read(*id, at, building)?
                } else {
                    self.binding(*id, at, building)?
                };
                index(value, &path[1..])
            }
            Value::Context {
                owner: ElementId::Vertex(_) | ElementId::Edge(_),
                path,
            } if matches!(path.first().map(String::as_str), Some("item" | "index" | "count")) => {
                // the iteration the reader runs in, of the innermost instances around it
                let (part, round) = self.round(&at.reader).ok_or("item and index require an each occurrence")?;
                let value = match (path[0].as_str(), &part.how) {
                    ("index", _) => Expr::Name(round.to_owned()),
                    ("count", _) => self.count(part, at)?,
                    (_, Instancing::Collection(id)) => {
                        Expr::op(Op::Index, vec![self.held(*id, at)?, Expr::Name(round.to_owned())])
                    }
                    _ => return Err("item requires an each split".into()),
                };
                index(value, &path[1..])
            }
            Value::Context {
                owner: ElementId::Vertex(vertex),
                path,
            } if matches!(path.first().map(String::as_str), Some("arrivals" | "accumulator")) => {
                let join = self.leads_to(*vertex).ok_or("context.arrivals requires a join target")?;
                let value = if path[0] == "arrivals" {
                    self.arrivals(join, at)?
                } else {
                    self.folded(join, at)?
                };
                index(value, &path[1..])
            }
            // a fold over bare values reads the value where a record would hold it
            Value::Context {
                owner: ElementId::Join(_),
                path,
            } if path.first().is_some_and(|key| key == "arrival") && at.bare.is_some() => {
                let edge = at.bare.clone().expect("checked above");
                let value = Expr::Name("arrival".into());
                match path.get(1).map(String::as_str) {
                    Some("value") => index(value, &path[2..]),
                    Some("edge") => index(edge, &path[2..]),
                    _ => index(Expr::Object(vec![("edge".into(), edge), ("value".into(), value)]), &path[1..]),
                }
            }
            // a fold reads the value so far and the arrival it is combining
            Value::Context {
                owner: ElementId::Join(_),
                path,
            } if matches!(path.first().map(String::as_str), Some("accumulator" | "arrival")) => {
                index(Expr::Name(path[0].clone()), &path[1..])
            }
            // a join reads the iteration its input arrives in
            Value::Context {
                owner: ElementId::Join(_),
                path,
            } if matches!(path.first().map(String::as_str), Some("item" | "index" | "count")) => {
                let (part, round) = (self.round(&at.reader)).ok_or("item, index and count require a join on an each split")?;
                let value = match (path[0].as_str(), &part.how) {
                    ("index", _) => Expr::Name(round.to_owned()),
                    ("count", _) => self.count(part, at)?,
                    (_, Instancing::Collection(id)) => {
                        Expr::op(Op::Index, vec![self.held(*id, at)?, Expr::Name(round.to_owned())])
                    }
                    _ => return Err("item requires an each split".into()),
                };
                index(value, &path[1..])
            }
            Value::Context {
                owner: ElementId::Vertex(vertex),
                path,
            } if matches!(
                path.first().map(String::as_str),
                Some("input" | "output" | "expected" | "metadata")
            ) && sort(self.graph, *vertex) == Sort::Scorer =>
            {
                // a scorer reads the span it scores, which is the step it runs inside
                let frame =
                    (self.frames.iter().position(|frame| frame.vertex == *vertex)).ok_or("scorer span needs a parent")?;
                let parent = (self.frames.iter())
                    .find(|parent| parent.children.contains(&frame))
                    .ok_or("scorer span needs a parent")?;
                let value = match self.field(parent.vertex, &path[0]) {
                    Some(id) => self.read(id, at, building)?,
                    None => Expr::Null,
                };
                index(value, &path[1..])
            }
            Value::Context {
                owner: owner @ ElementId::Vertex(_),
                path,
            } if path.first().is_some_and(|key| key == "history") => {
                // the iterations before the reader's, kept in a list as each iteration ends
                let name = path.get(1).ok_or("history needs a vertex name")?;
                // the earlier times a state of a composition ran, kept in a list as each time ends
                let state = (self.graph.lookup(name, Some(*owner))).map(|element| self.site_of(element));
                let times = (self.composed.iter())
                    .flat_map(|composed| &composed.histories)
                    .find(|(step, _)| Some(step) == state.as_ref());
                if let Some((_, list)) = times {
                    let so_far = Expr::Array(vec![Expr::Spread(Box::new(Expr::Name(list.clone())))]);
                    return Ok(index(so_far, &path[2..]));
                }
                let element = (self.graph.names.get(name)).ok_or("history vertex does not exist")?;
                let reach = (self.plan.history(&at.reader, *element)).ok_or("history requires a repetition group")?;
                let history = (self.histories.iter())
                    .find(|history| history.rounds == reach.from && Some(&history.step) == reach.target.as_ref())
                    .ok_or("history must stay within the current repetition group")?;
                // the list goes on growing, so the reader takes what it holds now
                let so_far = Expr::Array(vec![Expr::Spread(Box::new(Expr::Name(history.name.clone())))]);
                index(so_far, &path[2..])
            }
            Value::Context { owner, path } if path.first().is_some_and(|key| key == "actions") => {
                let site = self.site_of(*owner);
                let composed = (self.composed.iter())
                    .filter(|composed| site.within(&composed.address))
                    .max_by_key(|composed| composed.address.indexes().len())
                    .ok_or("`context.actions` is read inside a composition")?;
                // a composition that is a member sees its own actions, so the reader takes the list of the one it is in
                let mut around = match *owner {
                    ElementId::Vertex(vertex) => Some(vertex),
                    ElementId::Edge(edge) | ElementId::Connection(edge, _) => self.graph.edges[edge.0].source.vertex(),
                    ElementId::Split(split) => self.graph.splits[split.0].source.vertex(),
                    ElementId::Join(join) => self.graph.joins[join.0].target.vertex(),
                };
                let mut list = &composed.actions;
                while let Some(vertex) = around {
                    if let Some((_, name)) = composed.seen.iter().find(|(holder, _)| *holder == vertex) {
                        list = name;
                        break;
                    }
                    around = self.graph.containers.get(&ElementId::Vertex(vertex)).copied();
                }
                // each action makes a new list, so the one read here stays as it is
                let actions = Expr::Name(list.clone()).read(Dependency::Variable(format!("step {}", composed.address)));
                index(actions, &path[1..])
            }
            Value::Context {
                owner: ElementId::Vertex(vertex),
                path,
            } if let [key] = path.as_slice()
                && let Some(reading) = crate::providers::time::reading(self.graph, *vertex, key) =>
            {
                use crate::providers::time::Reading;
                match reading {
                    Reading::Now => Expr::call(Expr::from("context").member("now"), vec![]),
                    Reading::Elapsed(clock) => {
                        // a clock outside every composition counts from the start of the run
                        let since = (self.composed.iter())
                            .find_map(|composed| composed.began.as_ref().filter(|(kept, _)| *kept == clock))
                            .map_or_else(|| Expr::number(0), |(_, began)| Expr::Name(began.clone()));
                        Expr::call(Expr::from("context").member("elapsed"), vec![since])
                    }
                }
            }
            Value::Context { path, .. } if path == &["trace_index"] => {
                // an agent that cannot be told is the first trace
                self.trace_index.clone().unwrap_or_else(|| Expr::number(0))
            }
            Value::Context { path, .. } => {
                let key = path.first().map(String::as_str).unwrap_or_default();
                return Err(format!("`context.{key}` is not printed from the plan yet"));
            }
            Value::DefinitionRef { .. } | Value::GraphRef { .. } | Value::FieldRef(_) => {
                return Err("graph identities and context values are not supported by agent mocking yet".into());
            }
        })
    }

    fn function(&self, func: &graph::Func, range: graph::SrcRange, at: &At, building: &mut Building) -> Result<Expr, String> {
        use graph::Func;
        let lang = self.lang;
        let random = || Expr::from(random_name(lang));
        let number = |value: f64| Expr::Number(format!("{value:?}"));
        let sample = |name: &str, values: Vec<f64>| {
            Expr::op(
                Op::Sample,
                vec![
                    Expr::string(name),
                    Expr::Array(values.into_iter().map(number).collect()),
                    random(),
                ],
            )
        };
        let mut all = |values: &[&Value]| -> Result<Vec<Expr>, String> {
            values.iter().map(|value| self.value(value, at, building)).collect()
        };
        Ok(match func {
            Func::Call { function, args, .. } => {
                let implementation = (self.model.functions.iter())
                    .find(|known| known.name == function)
                    .ok_or_else(|| format!("function `{function}` has no implementation"))?;
                let Some(helper) = implementation.helper(lang) else {
                    // the call is reported with its location and the rest of the agent is still checked
                    let diag = unsupported_call(implementation, crate::mocking::Consumer::Agent(lang), range);
                    let mut unsupported = self.unsupported.borrow_mut();
                    if !unsupported.contains(&diag) {
                        unsupported.push(diag);
                    }
                    return Ok(Expr::Null);
                };
                let mut args = all(&args.iter().collect::<Vec<_>>())?;
                // a helper that serves several functions takes the operation and the arguments as one list
                if let Some(operation) = helper.operation {
                    args = vec![Expr::string(operation), Expr::Array(args)];
                }
                if helper.random {
                    args.push(random());
                }
                Expr::call(helper.name, args)
            }
            // how many iterations came before is the length of the list they are kept in, with no copy made
            Func::Len { target } if matches!(&**target, Value::Context { owner: ElementId::Vertex(_), path } if path.len() == 2 && path[0] == "history") => {
                match self.value(target, at, building)? {
                    Expr::Array(items) => match items.as_slice() {
                        [Expr::Spread(list)] => Expr::op(Op::Len, vec![(**list).clone()]),
                        _ => Expr::op(Op::Len, vec![Expr::Array(items)]),
                    },
                    value => Expr::op(Op::Len, vec![value]),
                }
            }
            Func::Len { target } => Expr::op(Op::Len, all(&[target])?),
            Func::Upper { text } => Expr::op(Op::Upper, all(&[text])?),
            Func::Lower { text } => Expr::op(Op::Lower, all(&[text])?),
            Func::Trim { text } => Expr::op(Op::Trim, all(&[text])?),
            Func::Replace { text, from, to } => Expr::op(Op::Replace, all(&[text, from, to])?),
            Func::Split { text, separator } => Expr::op(Op::Split, all(&[text, separator])?),
            Func::Join { array, separator } => Expr::op(Op::Join, all(&[array, separator])?),
            Func::Render { template, values } => Expr::op(Op::Render, all(&[template, values])?),
            Func::Compose { array, separator } => Expr::op(Op::Compose, all(&[array, separator])?),
            Func::Sample { array, count } => {
                let mut args = all(&[array, count])?;
                args.push(random());
                Expr::op(Op::SampleItems, args)
            }
            Func::Repeat {
                scope,
                body,
                guard,
                limit,
            } => {
                let callback = |expr| Expr::Lambda {
                    parameters: ["prior_occurrences", "current_value"]
                        .iter()
                        .map(|key| code::Parameter::new(format!("{key}_{}", scope.0)))
                        .collect(),
                    value: Box::new(expr),
                };
                Expr::op(
                    Op::RepeatItems,
                    vec![
                        self.value(limit, at, building)?,
                        callback(self.value(body, at, building)?),
                        callback(self.value(guard, at, building)?),
                    ],
                )
            }
            Func::Fold {
                items, initial, combine, ..
            } => {
                let mut within = at.clone();
                within.bare = Some(Expr::string(""));
                Expr::op(
                    Op::FoldItems,
                    vec![
                        self.value(items, at, building)?,
                        self.value(initial, at, building)?,
                        Expr::Lambda {
                            parameters: vec![code::Parameter::new("accumulator"), code::Parameter::new("arrival")],
                            value: Box::new(self.value(combine, &within, building)?),
                        },
                    ],
                )
            }
            Func::Collect {
                scope,
                items,
                body,
                violation,
            } => {
                let parameters = ["item", "index", "count"]
                    .iter()
                    .map(|key| code::Parameter::new(format!("each_{}_{key}", scope.0)))
                    .collect();
                Expr::op(
                    Op::Collect,
                    vec![
                        self.value(items, at, building)?,
                        Expr::Lambda {
                            parameters,
                            value: Box::new(self.value(body, at, building)?),
                        },
                        Expr::string(violation.as_deref().unwrap_or("")),
                    ],
                )
            }
            Func::Sequence { start, end } => Expr::op(Op::Sequence, all(&[start, end])?),
            Func::Contains { target, needle } => Expr::op(Op::Contains, all(&[target, needle])?),
            Func::StartsWith { text, prefix } => Expr::op(Op::StartsWith, all(&[text, prefix])?),
            Func::EndsWith { text, suffix } => Expr::op(Op::EndsWith, all(&[text, suffix])?),
            Func::Format { pieces, args } => {
                // an empty piece adds nothing to the text
                let args = all(&args.iter().collect::<Vec<_>>())?;
                let mut args = args.into_iter();
                let mut parts = vec![];
                for piece in pieces {
                    if !piece.is_empty() {
                        parts.push(Expr::string(piece));
                    }
                    if let Some(value) = args.next() {
                        parts.push(Expr::op(Op::Text, vec![value]));
                    }
                }
                (parts.into_iter())
                    .reduce(|a, b| a.binary(BinOp::Add, b))
                    .unwrap_or_else(|| Expr::string(""))
            }
            Func::Clamp { value, min, max } => Expr::op(Op::Clamp, all(&[value, min, max])?),
            Func::Round { value } => Expr::op(Op::Round, all(&[value])?),
            Func::Floor { value } => Expr::op(Op::Floor, all(&[value])?),
            Func::Ceil { value } => Expr::op(Op::Ceil, all(&[value])?),
            Func::Abs { value } => Expr::op(Op::Abs, all(&[value])?),
            Func::Min(values) | Func::Max(values) => Expr::op(
                Op::Extreme,
                vec![
                    Expr::Array(all(&values.iter().collect::<Vec<_>>())?),
                    Expr::number(if matches!(func, Func::Min(_)) { 0 } else { 1 }),
                ],
            ),
            Func::Choice(options) => Expr::op(
                Op::Select,
                vec![
                    Expr::op(Op::Pick, vec![Expr::number(options.len()), random()]),
                    Expr::Array(
                        (all(&options.iter().collect::<Vec<_>>())?.into_iter())
                            .map(Expr::lazy)
                            .collect(),
                    ),
                ],
            ),
            Func::Weighted(options) => Expr::op(
                Op::Weighted,
                vec![
                    Expr::Array(options.iter().map(|option| number(option.weight)).collect()),
                    Expr::Array(
                        (all(&options.iter().map(|option| &option.value).collect::<Vec<_>>())?.into_iter())
                            .map(Expr::lazy)
                            .collect(),
                    ),
                    random(),
                ],
            ),
            Func::Range(range) => {
                let (min, max, integer) = match range {
                    graph::Range::Int { min, max } => (Expr::number(min), Expr::number(max), 1),
                    graph::Range::Float { min, max } => (number(*min), number(*max), 0),
                };
                Expr::op(Op::Range, vec![min, max, Expr::number(integer), random()])
            }
            Func::Chance { probability } => Expr::op(Op::Chance, vec![number(*probability), random()]),
            Func::Normal { mean, stddev } => sample("normal", vec![*mean, *stddev]),
            Func::Lognormal { median, sigma } => sample("lognormal", vec![*median, *sigma]),
            Func::Exponential { mean } => sample("exponential", vec![*mean]),
            Func::Pareto { min, shape } => sample("pareto", vec![*min, *shape]),
            Func::Beta { alpha, beta } => sample("beta", vec![*alpha, *beta]),
            Func::Poisson { mean } => sample("poisson", vec![*mean]),
            Func::Uuid => Expr::op(Op::Uuid, vec![random()]),
            Func::Hex { length } | Func::Alphanum { length } => Expr::op(
                Op::RandomText,
                vec![
                    Expr::string(if matches!(func, Func::Hex { .. }) {
                        "0123456789abcdef"
                    } else {
                        super::ALPHANUMERIC
                    }),
                    Expr::number(length),
                    random(),
                ],
            ),
        })
    }

    // what a step's span carries, each field under its key, in the order a span logs them
    fn fields(&self, frame: usize, at: &At, root: bool) -> Result<Vec<(String, Expr)>, String> {
        let vertex = self.frames[frame].vertex;
        let mut fields = Vec::new();
        // a scorer logs a score and not fields of its own
        if self.frames[frame].scorer {
            return Ok(fields);
        }
        for key in [
            "input", "output", "expected", "error", "metadata", "metrics", "tags", "duration",
        ] {
            let found = self.field(vertex, key);
            let mut value = match (key, found) {
                // the entry step's input is the agent's, unless the caller gives one
                ("input", _) if root => {
                    let input = self.field(self.agent, "input").ok_or("agent needs an input field")?;
                    self.binding(input, at, &mut Vec::new())?
                }
                (_, None) => continue,
                // the time a system's answer took has passed inside the system's own function
                ("duration", Some(id)) if self.told_length(id) => continue,
                ("tags", Some(id)) => self.tags(id, at)?,
                ("duration", Some(id)) => Expr::op(Op::Duration, vec![self.held(id, at)?]),
                (_, Some(id)) if self.forward.iter().any(|r| r.binding == id) => self.held(id, at)?,
                (_, Some(id)) => self.binding(id, at, &mut Vec::new())?,
            };
            if root && key == "input" {
                value = Expr::Conditional {
                    condition: Box::new(Expr::Identity(Box::new("input".into()), Box::new("_MISSING".into()))),
                    yes: Box::new(value),
                    no: Box::new("input".into()),
                };
            }
            fields.push((key.to_owned(), value));
        }
        Ok(fields)
    }

    // whether a step's length is the one its system's answer came with, which the step did not write
    fn told_length(&self, id: BindingId) -> bool {
        let served = crate::providers::agent::kinds::SERVED;
        matches!(resolved(self.graph, &self.graph.bindings[id.0].value),
            Value::Context { path, .. } if path.len() == 2 && path[0] == served && path[1] == "duration")
    }

    // the tags of a step, each one text that is written or computed
    fn tags(&self, id: BindingId, at: &At) -> Result<Expr, String> {
        let Value::Array(array) = &self.graph.bindings[id.0].value else {
            return Err("tags must be an array expression for mocking".into());
        };
        let mut building = vec![id];
        let mut tags = Vec::new();
        for item in &array.elem {
            let graph::ArrayElem::Item(value) = item else {
                return Err("tags are listed one by one, a spread is not supported".into());
            };
            let tag = match self.value(value, at, &mut building)? {
                Expr::String(text) => Expr::Template(vec![Expr::String(text)]),
                Expr::Template(parts) => Expr::Template(parts),
                Expr::Number(_) | Expr::Bool(_) | Expr::Null => {
                    return Err("a tag is a string, written or computed".into());
                }
                // a tag that is computed is put into text when a trace reads it
                value => Expr::Template(vec![Expr::op(Op::Text, vec![value])]),
            };
            tags.push(if at.direct { tag } else { tag.lazy() });
        }
        Ok(Expr::Array(tags))
    }

    // What a frame does, in an order that computes each value before it is read. `own` are the
    // values declared here, and `held` are values this frame declares for the frame above and
    // keeps for it to read.
    fn scope(&self, frame: usize, own: &[Held], held: &[Held], at: &At, root: bool) -> Result<Vec<Statement>, String> {
        let state = &self.frames[frame].state;
        let children = &self.frames[frame].children;
        let values: Vec<Held> = own.iter().chain(held).copied().collect();
        let first = self.operations(frame, &values, held, at, root, &[])?;
        if !at.direct {
            return Ok(first.into_iter().flat_map(|operation| operation.code).collect());
        }
        let reads: Vec<_> = (first.iter())
            .map(|operation| (operation.key.clone(), operation.reads.clone()))
            .collect();
        let unordered = match order(first, state) {
            Ok(ordered) => return Ok(ordered),
            Err(unordered) => unordered,
        };
        // A value that reads one step, and that the step reads back, has no place beside the step.
        // It is declared inside the step and read from what the step returns.
        let local = |id: Held| self.local(id).map(str::to_owned).unwrap_or_default();
        let read_by = |name: &str| {
            (reads.iter())
                .find(|(key, _)| *key == Dependency::Variable(name.to_owned()))
                .map(|(_, reads)| reads)
        };
        let keys: Vec<_> = (children.iter()).map(|child| self.frames[*child].state.clone()).collect();
        let mut homes = vec![None::<usize>; values.len()];
        loop {
            let mut changed = false;
            for (index, id) in values.iter().enumerate() {
                if homes[index].is_some() {
                    continue;
                }
                let Some(reads) = read_by(&local(*id)) else { continue };
                let mut found = HashSet::new();
                for read in reads {
                    match read {
                        Dependency::Child(parent, key) if parent == state => {
                            found.extend(keys.iter().position(|found| found == key));
                        }
                        Dependency::Variable(name) => {
                            let other = values.iter().position(|other| local(*other) == *name);
                            found.extend(other.and_then(|other| homes[other]));
                        }
                        _ => {}
                    }
                }
                if found.len() == 1 {
                    homes[index] = found.into_iter().next();
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        if homes.iter().all(Option::is_none) {
            return Err(unordered);
        }
        let mut within = at.clone();
        let mut moved = Vec::new();
        let mut kept = Vec::new();
        for (id, home) in values.iter().zip(&homes) {
            match home {
                Some(home) => {
                    let holder = children[*home];
                    within.moved.push((*id, holder, frame));
                    moved.push((holder, *id));
                }
                None => kept.push(*id),
            }
        }
        let mut second = self.operations(frame, &kept, held, &within, root, &moved)?;
        // a step hands back only what something outside it reads, the entry scope keeps everything for the result
        if !root {
            for (holder, id) in &moved {
                if held.contains(id) {
                    continue;
                }
                let name = local(*id);
                // the part of this frame that runs the step
                let runs = Dependency::Child(state.clone(), self.frames[*holder].state.clone());
                let own = (second.iter()).position(|operation| operation.key == runs || operation.provides.contains(&runs));
                let mut read = false;
                for (index, operation) in second.iter().enumerate() {
                    if Some(index) == own {
                        continue;
                    }
                    code::rewrite(&mut operation.code.clone(), &mut |found| {
                        read |= matches!(found, Expr::Read { dependency: Dependency::Field(_, key), .. } if *key == name);
                    });
                }
                if !read {
                    within.unkept.push(*id);
                }
            }
            if !within.unkept.is_empty() {
                second = self.operations(frame, &kept, held, &within, root, &moved)?;
            }
        }
        order(second, state)
    }

    // Everything a frame does, each with what it reads: the values it declares, the fields its span
    // carries, and the steps inside it. `moved` are values declared inside one of those steps.
    fn operations(
        &self,
        frame: usize,
        values: &[Held],
        held: &[Held],
        at: &At,
        root: bool,
        moved: &[(usize, Held)],
    ) -> Result<Vec<Operation>, String> {
        let state = &self.frames[frame].state;
        let assign = |target: Expr, value: Expr| Statement::Variable(Variable::Assign { name: target, value });
        let mut operations = Vec::new();
        for id in held {
            if at.unkept.contains(id) {
                continue;
            }
            // kept for the frame above, wherever below this frame the value is declared
            let name = self.local(*id)?;
            let value = self.held(*id, at)?;
            operations.push(Operation {
                key: Dependency::Field(state.clone(), name.to_owned()),
                provides: Vec::new(),
                reads: value.references(),
                code: vec![assign(
                    Expr::from(state.as_str()).member("fields").index(Expr::string(name)),
                    value,
                )],
            });
        }
        for id in values {
            operations.extend(self.declare(*id, at)?);
        }
        operations.extend(self.logs_at(&Place::Frame(frame)));
        for (key, mut value) in self.fields(frame, at, root)? {
            // an entry that another entry of the same object reads is computed first, under its own name
            let own = Dependency::Field(state.clone(), key.clone());
            if at.direct
                && value.references().contains(&own)
                && let Expr::Object(entries) = &mut value
            {
                let mut wanted = Vec::new();
                for (_, entry) in entries.iter_mut() {
                    code::rewrite_expr(entry, &mut |found| {
                        if let Expr::Call { function, args, .. } = found
                            && matches!(&**function, Expr::Op(Op::Index))
                            && let [Expr::Read { dependency, .. }, Expr::String(part)] = args.as_slice()
                            && *dependency == own
                        {
                            let name = if self.lang == ScorerLang::Python {
                                format!("{key}_{part}")
                            } else {
                                let mut name = key.clone();
                                for word in part.split('_').filter(|word| !word.is_empty()) {
                                    name.push_str(&word[..1].to_uppercase());
                                    name.push_str(&word[1..]);
                                }
                                name
                            };
                            // a name a value already has is told apart by a number
                            let taken = |name: &str| self.names.iter().any(|(_, local)| local == name);
                            let mut free = name.clone();
                            let mut suffix = 2;
                            while taken(&free) {
                                free = if self.lang == ScorerLang::Python {
                                    format!("{name}_{suffix}")
                                } else {
                                    format!("{name}{suffix}")
                                };
                                suffix += 1;
                            }
                            wanted.push((part.clone(), free.clone()));
                            *found = Expr::Name(free);
                        }
                    });
                }
                for (part, name) in wanted {
                    let Some((_, entry)) = entries.iter_mut().find(|(entry, _)| *entry == part) else {
                        continue;
                    };
                    if matches!(entry, Expr::Name(found) if *found == name) {
                        continue;
                    }
                    let computed = std::mem::replace(entry, Expr::Name(name.clone()));
                    operations.push(Operation {
                        key: Dependency::Variable(name.clone()),
                        provides: Vec::new(),
                        reads: computed.references(),
                        code: vec![Statement::Variable(Variable::constant(&name, computed))],
                    });
                }
            }
            let reads = value.references();
            let statement = if at.direct {
                let value = Expr::op(Op::Value, vec![value]);
                Statement::Evaluate(Expr::Call {
                    function: Box::new(Expr::from(state.as_str()).member("log")),
                    args: vec![],
                    keywords: vec![(key.clone(), value)],
                })
            } else {
                assign(
                    Expr::from(state.as_str()).member("fields").index(Expr::string(&key)),
                    value.lazy(),
                )
            };
            operations.push(Operation {
                key: Dependency::Field(state.clone(), key),
                provides: Vec::new(),
                reads,
                code: vec![statement],
            });
        }
        let mut previous = None;
        for part in self.frames[frame].parts {
            let mut operation = self.part(part, frame, at, moved)?;
            // the parts of a plan run in order
            if self.model.ordered
                && let Some(previous) = previous
            {
                operation.reads.insert(previous);
            }
            previous = Some(operation.key.clone());
            operations.push(operation);
        }
        Ok(operations)
    }

    // the declaration of a held value, which a value that only stands for another does not have
    fn declare(&self, held: Held, at: &At) -> Result<Option<Operation>, String> {
        if self.aliases.iter().any(|(alias, _)| *alias == held) {
            return Ok(None);
        }
        let name = self.local(held)?;
        let value = match held {
            Held::Value(id) => {
                // a value is computed where its own step or edge is, wherever it is declared
                let mut own = at.clone();
                own.reader = self.site(id);
                self.binding(id, &own, &mut Vec::new())?
            }
            Held::Pick(split) => self.pick(split, at)?,
            Held::Firings(join) => {
                let join = self.joined(join).ok_or("a join is not in the plan")?;
                self.firings(join, at)?
            }
        };
        Ok(Some(Operation {
            key: Dependency::Variable(name.to_owned()),
            provides: Vec::new(),
            reads: value.references(),
            code: vec![Statement::Variable(Variable::constant(name, value.lazy()))],
        }))
    }

    // What a branch, a iteration or a join holds, in order: its parts as the plan orders them, and each
    // value and list that belongs to it alone as early as what it reads allows. The reads and what
    // is made are added to those of the part around it.
    #[allow(clippy::too_many_arguments)]
    fn held_by(
        &self,
        holder: &Address,
        parts: &[Part],
        frame: usize,
        at: &At,
        moved: &[(usize, Held)],
        reads: &mut HashSet<Dependency>,
        provides: &mut Vec<Dependency>,
    ) -> Result<Vec<Statement>, String> {
        let place = Place::Branch(holder.clone());
        let mut operations = Vec::new();
        for held in self.placed(&place) {
            operations.extend(self.declare(held, at)?);
        }
        operations.extend(self.logs_at(&place));
        let mut previous: Option<Dependency> = None;
        for part in parts {
            let mut operation = self.part(part, frame, at, moved)?;
            if let Some(previous) = previous {
                operation.reads.insert(previous);
            }
            previous = Some(operation.key.clone());
            operations.push(operation);
        }
        let mut body = Vec::new();
        while !operations.is_empty() {
            // the first that reads nothing still to come
            let ready = (operations.iter()).position(|operation| {
                !operations.iter().any(|other| {
                    operation.reads.contains(&other.key) || other.provides.iter().any(|made| operation.reads.contains(made))
                })
            });
            // where statements are deferred the order is only the order written
            let ready = match ready {
                Some(ready) => ready,
                None if !at.direct => 0,
                None => return Err("a step reads a step that runs after it, so its statements have no single order".into()),
            };
            let operation = operations.remove(ready);
            reads.extend(operation.reads);
            provides.push(operation.key);
            provides.extend(operation.provides);
            body.extend(operation.code);
        }
        Ok(body)
    }

    // one part of what a frame holds
    fn part(&self, part: &Part, frame: usize, at: &At, moved: &[(usize, Held)]) -> Result<Operation, String> {
        match part {
            Part::Step(step) if self.composed.iter().any(|composed| composed.address == step.address) => {
                self.composition(step, frame, at, moved)
            }
            Part::Step(step) => {
                // a step with no frame only holds values, and what it holds runs here
                let Some(child) = self.frames.iter().position(|frame| frame.address == step.address) else {
                    let mut reads = HashSet::new();
                    let mut provides = Vec::new();
                    let mut code = Vec::new();
                    // a timer between two steps takes its time here, and as a state its composition times it
                    let state = |timer: &graph::VertexId| {
                        (self.composed.iter().flat_map(|composed| &composed.layout.members))
                            .any(|member| member.states.contains(timer))
                    };
                    if let Some(timer) = step.element.vertex().filter(|timer| !state(timer))
                        && let Some(held) = self.hold(timer, at)?
                    {
                        reads.extend(code::references(std::slice::from_ref(&held)));
                        code.push(held);
                    }
                    for inner in step.inside.iter().flat_map(|inside| &inside.parts) {
                        let operation = self.part(inner, frame, at, moved)?;
                        reads.extend(operation.reads);
                        provides.push(operation.key);
                        provides.extend(operation.provides);
                        code.extend(operation.code);
                    }
                    let arrived = self.arrive(step.via, &step.address, at)?;
                    reads.extend(code::references(&arrived));
                    code.extend(arrived);
                    reads.retain(|read| !provides.contains(read));
                    return Ok(Operation {
                        key: Dependency::Variable(format!("step {}", step.address)),
                        provides,
                        reads,
                        code,
                    });
                };
                let held: Vec<_> = (moved.iter())
                    .filter(|(holder, _)| *holder == child)
                    .map(|(_, id)| *id)
                    .collect();
                let mut operation = self.step(child, &held, frame, at)?;
                // an input of a join that keeps its arrivals arrives when the step its edge leads to has run
                let arrived = self.arrive(step.via, &step.address, at)?;
                operation.reads.extend(code::references(&arrived));
                operation.reads.remove(&operation.key);
                operation.code.extend(arrived);
                Ok(operation)
            }
            Part::Split(split) => self.split(split, frame, at, moved),
            Part::Instances(part) => self.instances(part, frame, at, moved),
            Part::Loop(part) => self.looped(part, frame, at, moved),
            Part::Join(join) => self.join(join, frame, at, moved),
            _ => Err("this part of a plan is not printed yet".into()),
        }
    }

    // The systems this agent's tools call, each as what its module holds: a function for every tool,
    // written from the edges of the system that accept the call, and a function for every graph of
    // timers that says what the state the clock puts it in holds.
    fn mocked(&self, at: &At) -> Result<Vec<super::Mocked>, String> {
        let graph = self.graph;
        let label =
            |vertex: graph::VertexId| (graph.vertices[vertex.0].name.clone()).unwrap_or_else(|| format!("state {}", vertex.0));
        let mut found: Vec<super::Mocked> = Vec::new();
        let mut written = Vec::new();
        let offered = |tool: graph::VertexId| {
            let path = ["local", crate::providers::agent::kinds::OFFERS];
            (graph.bindings.iter())
                .find(|binding| binding.owner == ElementId::Vertex(tool) && !binding.property && binding.path == path)
        };
        // what every call changes is known before any call is written, since one reads what another changes
        let mut changes: Vec<(graph::VertexId, Vec<String>, Vec<String>)> = Vec::new();
        // every tool of the system counts, since another agent's tools change the same module
        for tool in (0..graph.vertices.len()).map(graph::VertexId) {
            let Some(system) = crate::providers::agent::lowering::system(graph, tool) else {
                continue;
            };
            let Some(offers) = offered(tool) else { continue };
            if !changes.iter().any(|(known, ..)| *known == system) {
                changes.push((system, Vec::new(), Vec::new()));
            }
            let (_, whole, inside) = changes.iter_mut().find(|(known, ..)| *known == system).unwrap();
            self.changed(&offers.value, whole, inside);
        }
        *self.replaced.borrow_mut() = (changes.iter())
            .flat_map(|(system, whole, _)| whole.iter().map(|field| (*system, field.clone())))
            .collect();
        for frame in &self.frames {
            let tool = frame.vertex;
            let Some(system) = crate::providers::agent::lowering::system(graph, tool) else {
                continue;
            };
            if written.contains(&tool) {
                continue;
            }
            written.push(tool);
            let Some(offers) = offered(tool) else {
                continue;
            };
            let layout = graph.composition(system).map_err(|_| "a system is made of graphs")?;
            let position = match found.iter().position(|known| known.vertex == system) {
                Some(position) => position,
                None => {
                    self.serving.set(Some((system, None)));
                    let made = self.kept(system, &layout, at);
                    self.serving.set(None);
                    let mut made = made?;
                    if let Some((_, whole, inside)) = changes.iter().find(|(known, ..)| *known == system) {
                        made.replaced = whole.clone();
                        made.changed = inside.clone();
                    }
                    found.push(made);
                    found.len() - 1
                }
            };
            let mut here = at.clone();
            here.reader = self.site_of(ElementId::Vertex(tool));
            self.serving.set(Some((system, Some(tool))));
            let made = self.served(tool, system, &layout, &offers.value, &here, &label);
            self.serving.set(None);
            let mut made = made?;
            made.doc = (graph.vertices[tool.0].props.iter()).find_map(|id| {
                let binding = &graph.bindings[id.0];
                match &binding.value {
                    Value::Str(text) if binding.path == ["description"] => Some(text.clone()),
                    _ => None,
                }
            });
            let offers = time::appointments(graph, &layout, tool)?;
            let prepare = if offers.is_empty() {
                None
            } else {
                let system = &mut found[position];
                system.timed = true;
                let table = if system.tables.iter().any(|(name, _)| name == "TIMING") {
                    Expr::from("TIMING")
                } else {
                    Expr::Array(Vec::new())
                };
                let choices = offers
                    .into_iter()
                    .map(|offer| {
                        let active = if layout.members.iter().any(|m| m.graph == offer.member && m.states.len() > 1) {
                            Expr::op(
                                Op::Equal,
                                vec![
                                    Expr::from("STATE").index(Expr::string(label(offer.member))),
                                    Expr::string(label(offer.from)),
                                ],
                            )
                        } else {
                            Expr::Bool(true)
                        };
                        let mut fields = vec![
                            ("active".into(), active),
                            (
                                "state".into(),
                                if layout.members.iter().any(|m| m.graph == offer.member && m.states.len() > 1) {
                                    Expr::from("STATE").index(Expr::string(label(offer.member)))
                                } else {
                                    Expr::string(label(offer.from))
                                },
                            ),
                            (
                                "tests".into(),
                                Expr::Array(offer.tests.into_iter().map(|test| condition(graph, test)).collect()),
                            ),
                        ];
                        if let Some(test) = offer.invariant {
                            fields.push(("invariant".into(), condition(graph, test)));
                        }
                        Expr::Object(fields)
                    })
                    .collect();
                let name = super::cased(&format!("wait_for_{}", label(tool)), self.lang);
                let mut wait = code::Function::new(
                    name.clone(),
                    vec![code::Parameter {
                        name: "context".into(),
                        annotation: Some("ExecutionContext".into()),
                        ..Default::default()
                    }],
                );

                wait.body.push(Statement::Evaluate(Expr::call(
                    "_standing",
                    vec![
                        table,
                        "CLOCK".into(),
                        "context".into(),
                        Expr::string(named(graph, tool)?),
                        Expr::Array(choices),
                    ],
                )));
                system.members.push(wait);
                // the agent already waited before opening the span
                let prepared = Expr::from("context").member("prepared");
                made.body.insert(
                    0,
                    Statement::If {
                        condition: prepared.clone().not(),
                        then_body: vec![Statement::Evaluate(Expr::call(name.clone(), vec!["context".into()]))],
                        else_body: Vec::new(),
                    },
                );
                made.body.insert(
                    1,
                    Statement::Variable(Variable::Assign {
                        name: prepared,
                        value: Expr::Bool(false),
                    }),
                );
                Some(name)
            };
            found[position].tools.push((named(graph, tool)?, made, prepare));
        }
        Ok(found)
    }

    // A field a system holds, as its functions read and change it.
    fn kept_field(&self, system: graph::VertexId, field: &str) -> Expr {
        match self
            .replaced
            .borrow()
            .iter()
            .any(|(known, name)| *known == system && name == field)
        {
            true => Expr::Name("HELD".into()).index(Expr::string(field)),
            false => Expr::Name(field.to_ascii_uppercase()),
        }
    }

    // What the calls of a system change: the fields given a whole new value, and the fields changed inside.
    fn changed(&self, offers: &Value, whole: &mut Vec<String>, inside: &mut Vec<String>) {
        match resolved(self.graph, offers) {
            Value::Array(items) => {
                for item in &items.elem {
                    if let graph::ArrayElem::Item(item) = item {
                        self.changed(item, whole, inside);
                    }
                }
            }
            Value::Cond { then, otherwise, .. } => {
                self.changed(then, whole, inside);
                self.changed(otherwise, whole, inside);
            }
            Value::Object(offer) => {
                let writes = offer.elem.iter().find(|field| field.key == "writes");
                let Some(Value::Array(writes)) = writes.map(|field| resolved(self.graph, &field.value)) else {
                    return;
                };
                for write in &writes.elem {
                    let graph::ArrayElem::Item(write) = write else { continue };
                    let Value::Array(write) = resolved(self.graph, write) else {
                        continue;
                    };
                    let Some(graph::ArrayElem::Item(path)) = write.elem.first() else {
                        continue;
                    };
                    let Value::Array(path) = resolved(self.graph, path) else {
                        continue;
                    };
                    let Some(graph::ArrayElem::Item(head)) = path.elem.first() else {
                        continue;
                    };
                    let Value::Str(head) = resolved(self.graph, head) else {
                        continue;
                    };
                    let known = if path.elem.len() == 1 { &mut *whole } else { &mut *inside };
                    if !known.contains(head) {
                        known.push(head.clone());
                    }
                }
            }
            _ => {}
        }
    }

    // What a system's module holds besides its tools: the state of each graph that can be in more than
    // one, and for each graph of timers the table of its states and what each state holds.
    fn kept(&self, system: graph::VertexId, layout: &graph::Layout, at: &At) -> Result<super::Mocked, String> {
        let graph = self.graph;
        let label =
            |vertex: graph::VertexId| (graph.vertices[vertex.0].name.clone()).unwrap_or_else(|| format!("state {}", vertex.0));
        let mut mocked = super::Mocked {
            vertex: system,
            system: named(graph, system)?,
            tools: Vec::new(),
            members: Vec::new(),
            tables: Vec::new(),
            timed: false,
            replaced: Vec::new(),
            changed: Vec::new(),
        };
        let mut states = Vec::new();
        let mut timing = Vec::new();
        for member in &layout.members {
            let name = label(member.graph);
            if !member.accepts.is_empty() {
                if member.states.len() > 1 {
                    states.push((name.clone(), Expr::string(label(member.start))));
                }
                if !member.states.iter().any(|state| time::urgent(graph, *state)) {
                    continue;
                }
            }
            // the states of a graph of timers: how long each holds, when it may be entered, where it leads
            let mut table = Vec::new();
            for state in &member.states {
                let (span, after) = crate::providers::time::stated(graph, *state)?;
                let mut entry = Vec::new();
                if let Some(after) = after {
                    entry.push(("after".to_owned(), Expr::Number(format!("{after:?}"))));
                }
                match span {
                    Some(crate::providers::time::Span::Fixed(seconds)) => {
                        entry.push(("duration".to_owned(), Expr::Number(format!("{seconds:?}"))));
                    }
                    Some(crate::providers::time::Span::Rate(pace)) => {
                        entry.push(("rate".to_owned(), Expr::Number(format!("{pace:?}"))))
                    }
                    None => {}
                }
                if time::urgent(graph, *state) {
                    entry.push(("urgent".into(), Expr::Bool(true)));
                }
                if let Some(test) = time::condition(graph, &graph.vertices[state.0].props, "invariant")? {
                    entry.push(("invariant".to_owned(), condition(graph, test)));
                }
                let mut then = Vec::new();
                for step in member
                    .moves
                    .get(state)
                    .into_iter()
                    .flatten()
                    .filter(|step| step.role == graph::Role::Internal)
                {
                    let mut edge = vec![("to".to_owned(), Expr::string(label(step.to)))];
                    if let Some(test) = time::condition(graph, &graph.edges[step.edge.0].props, "guard")? {
                        edge.push(("guard".to_owned(), condition(graph, test)));
                    }
                    let reset = time::resets(graph, system, step.edge)?;
                    if !reset.is_empty() {
                        let clocks = reset.into_iter().map(|id| Expr::string(graph.label(id))).collect();
                        edge.push(("reset".into(), Expr::Array(clocks)));
                    }
                    then.push(Expr::Object(edge));
                }
                entry.push(("then".to_owned(), Expr::Array(then)));
                table.push((label(*state), Expr::Object(entry)));
            }
            timing.push(Expr::Object(vec![
                ("name".into(), Expr::string(format!("{}.{name}", mocked.system))),
                ("start".into(), Expr::string(label(member.start))),
                ("states".into(), Expr::Object(table)),
            ]));
            mocked.timed = true;
            if !member.accepts.is_empty() {
                continue;
            }
            let held = |state: graph::VertexId| -> Result<Expr, String> {
                let mut fields = Vec::new();
                for id in &graph.vertices[state.0].fields {
                    let binding = &graph.bindings[id.0];
                    if let [key] = binding.path.as_slice() {
                        fields.push((key.clone(), self.value(resolved(graph, &binding.value), at, &mut Vec::new())?));
                    }
                }
                Ok(Expr::Object(fields))
            };
            let mut function = code::Function::new(
                name.clone(),
                vec![code::Parameter {
                    name: "context".into(),
                    annotation: Some("ExecutionContext".into()),
                    ..code::Parameter::default()
                }],
            );

            let stands = Expr::call(
                "_standing",
                vec![
                    Expr::Name("TIMING".into()),
                    "CLOCK".into(),
                    "context".into(),
                    Expr::string(format!("{}.{name}", mocked.system)),
                ],
            );
            function.body.push(Statement::Variable(Variable::constant("state", stands)));
            let default = held(member.start)?;
            for state in member.states.iter().filter(|state| **state != member.start) {
                let fields = held(*state)?;
                if fields == default {
                    continue;
                }
                function.body.push(Statement::If {
                    condition: Expr::from("state").binary(BinOp::Eq, Expr::string(label(*state))),
                    then_body: vec![Statement::Return(fields)],
                    else_body: Vec::new(),
                });
            }
            function.body.push(Statement::Return(default));
            function.doc = Some(format!(
                "Return the current {} for {}.",
                name.replace('_', " "),
                mocked.system
            ));
            mocked.members.push(function);
        }
        if !timing.is_empty() {
            mocked.tables.push(("TIMING".into(), Expr::Array(timing)));
        }
        if !states.is_empty() {
            mocked.tables.push(("STATE".to_owned(), Expr::Object(states)));
        }
        Ok(mocked)
    }

    // One tool of a system as the system's own function of the request. The offers are taken in the
    // order they are written: the first whose state and guard hold answers the call.
    fn served(
        &self,
        tool: graph::VertexId,
        system: graph::VertexId,
        layout: &graph::Layout,
        offers: &Value,
        at: &At,
        label: &dyn Fn(graph::VertexId) -> String,
    ) -> Result<code::Function, String> {
        let graph = self.graph;
        let Value::Array(offers) = resolved(graph, offers) else {
            return Err("what a system offers a tool is a list".into());
        };
        // snapshot before later edits can leak through
        let snapshot = |value: Expr| match value {
            Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null => value,
            Expr::Call { ref function, .. } if matches!(**function, Expr::Op(Op::Arithmetic | Op::Num | Op::Equal)) => value,
            _ => Expr::call("_snapshot", vec![value]),
        };
        let fails = self.field(tool, "error").is_some();
        let answer = |output: Expr, error: Expr| match fails {
            true => Expr::Object(vec![("output".to_owned(), output), ("error".to_owned(), error)]),
            false => output,
        };
        let lower = |value: &Value| self.value(value, at, &mut Vec::new());
        fn entry<'a>(graph: &'a graph::Model, object: &'a graph::Object, key: &str) -> Option<&'a Value> {
            (object.elem.iter())
                .find(|field| field.key == key)
                .map(|field| resolved(graph, &field.value))
        }
        let mut body = Vec::new();
        let mut closed = false;
        let scheduled = !time::appointments(graph, layout, tool)?.is_empty();
        if !scheduled
            && layout
                .members
                .iter()
                .any(|member| member.accepts.is_empty() || member.states.iter().any(|state| time::urgent(graph, *state)))
        {
            body.push(Statement::Evaluate(Expr::call(
                "_standing",
                vec!["TIMING".into(), "CLOCK".into(), "context".into(), Expr::string("")],
            )));
        }
        for (index, offer) in offers.elem.iter().enumerate() {
            let graph::ArrayElem::Item(offer) = offer else { continue };
            let (guard, taken, passed) = match resolved(graph, offer) {
                Value::Cond { cond, then, otherwise } => {
                    (Some(&**cond), resolved(graph, then), Some(resolved(graph, otherwise)))
                }
                other => (None, other, None),
            };
            let Value::Object(taken) = taken else {
                return Err("what a system offers a tool is an object".into());
            };
            let text = |key: &str| match entry(graph, taken, key) {
                Some(Value::Str(text)) => text.clone(),
                _ => String::new(),
            };
            let (member, from, to) = (text("member"), text("from"), text("to"));
            let several = (layout.members.iter())
                .find(|known| label(known.graph) == member)
                .is_some_and(|known| known.states.len() > 1);
            let stands = several.then(|| {
                let state = Expr::Name("STATE".into()).index(Expr::string(&member));
                Expr::op(Op::Equal, vec![state, Expr::string(&from)])
            });
            let stands = if scheduled {
                Some(
                    Expr::from("context")
                        .member("available")
                        .index(Expr::Number(index.to_string())),
                )
            } else {
                stands
            };
            let guard = guard.map(lower).transpose()?;
            // an answer that takes a stated time moves the run's clock on before it is given
            let waits = |offer: &graph::Object| -> Result<Option<Statement>, String> {
                match entry(graph, offer, "duration") {
                    None | Some(Value::Null) => Ok(None),
                    Some(length) => {
                        let wait = Expr::call(Expr::from("context").member("wait"), vec![lower(length)?]);
                        Ok(Some(Statement::Evaluate(wait)))
                    }
                }
            };
            let mut then = Vec::new();
            if from != to
                && layout
                    .members
                    .iter()
                    .any(|m| label(m.graph) == member && m.states.iter().any(|state| time::urgent(graph, *state)))
            {
                then.push(Statement::Evaluate(Expr::call(
                    Expr::from("CLOCK").member("enter"),
                    vec![
                        "context".into(),
                        Expr::string(format!("{}.{member}", named(graph, system)?)),
                        Expr::string(&to),
                    ],
                )));
            }
            then.extend(waits(taken)?);
            if matches!(entry(graph, taken, "refuses"), Some(Value::Bool(true))) {
                let error = lower(entry(graph, taken, "error").unwrap_or(&Value::Null))?;
                then.push(Statement::Return(answer(Expr::Null, snapshot(error))));
            } else {
                let reply = snapshot(lower(entry(graph, taken, "reply").unwrap_or(&Value::Null))?);
                let mut changes = Vec::new();
                if let Some(Value::Array(writes)) = entry(graph, taken, "writes") {
                    for write in &writes.elem {
                        let graph::ArrayElem::Item(write) = write else { continue };
                        let Value::Array(write) = resolved(graph, write) else {
                            continue;
                        };
                        let [graph::ArrayElem::Item(path), graph::ArrayElem::Item(value)] = write.elem.as_slice() else {
                            continue;
                        };
                        let Value::Array(path) = resolved(graph, path) else { continue };
                        let mut head: Option<Expr> = None;
                        let mut keys = Vec::new();
                        // a change is known by the last name on the way to what it changes
                        let mut known = None;
                        for key in &path.elem {
                            let graph::ArrayElem::Item(key) = key else { continue };
                            if let Value::Str(name) = key {
                                known = Some(name.clone());
                            }
                            // a key the call was asked with stays a read of the request, so it is lowered as written
                            match (&head, resolved(graph, key)) {
                                (None, Value::Str(field)) => head = Some(self.kept_field(system, field)),
                                (None, _) => return Err("a change names what the system holds".into()),
                                (Some(_), _) => keys.push(lower(key)?),
                            }
                        }
                        let head = head.ok_or("a change names what the system holds")?;
                        changes.push((head, keys, snapshot(lower(value)?), known));
                    }
                }
                // a key that is worked out is text in TypeScript, where a table is read by text
                let keyed = |key: &Expr| match (self.lang, key) {
                    (_, Expr::String(_)) | (ScorerLang::Python, _) => key.clone(),
                    (ScorerLang::Typescript, key) => Expr::call("String", vec![key.clone()]),
                };
                let moves = several && to != from;
                if changes.is_empty() && !moves {
                    then.push(Statement::Return(answer(reply, Expr::Null)));
                } else {
                    // reuse the count but keep independent draws separate
                    fn fixed(value: &Expr) -> bool {
                        match value {
                            Expr::Name(_) | Expr::String(_) | Expr::Number(_) => true,
                            _ => {
                                matches!(value.operation(), Some((Op::Index | Op::Arithmetic, args)) if args.iter().all(fixed))
                            }
                        }
                    }
                    if let Expr::Call { function, args, .. } = &reply
                        && matches!(&**function, Expr::Name(name) if name == "_snapshot")
                        && let [Expr::Object(fields)] = args.as_slice()
                    {
                        for (_, _, value, _) in &mut changes {
                            if matches!(value.operation(), Some((Op::Arithmetic, _)))
                                && fixed(value)
                                && let Some((key, _)) = fields.iter().find(|(_, output)| output == value)
                            {
                                *value = Expr::from("result").index(Expr::string(key));
                            }
                        }
                    }
                    then.push(Statement::Variable(Variable::constant("result", reply)));
                    if let [(head, keys, value, _)] = &changes[..] {
                        then.push(Statement::Variable(Variable::Assign {
                            name: keys.iter().fold(head.clone(), |place, key| place.index(keyed(key))),
                            value: value.clone(),
                        }));
                    } else {
                        // every new value and every place is worked out before any change is made
                        let mut named: Vec<String> = Vec::new();
                        let name = |stem: String, named: &mut Vec<String>| {
                            let stem = super::cased(&stem, self.lang);
                            let mut name = stem.clone();
                            let mut count = 1;
                            while named.contains(&name) {
                                count += 1;
                                name = format!("{stem}{count}");
                            }
                            named.push(name.clone());
                            name
                        };
                        let word = |known: &Option<String>| {
                            (known.clone())
                                .filter(|name| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
                                .filter(|name| name.starts_with(|c: char| c.is_ascii_alphabetic()))
                                .unwrap_or_else(|| "value".to_owned())
                        };
                        // what the system holds is read by a name written in capitals
                        let held = |value: &Expr| {
                            value.references().iter().any(|read| {
                                matches!(read, Dependency::Variable(name)
                                    if name.chars().any(|c| c.is_ascii_uppercase()) && !name.chars().any(|c| c.is_ascii_lowercase()))
                            })
                        };
                        let mut places = Vec::new();
                        for (head, keys, value, known) in &changes {
                            let mut place = head.clone();
                            for key in keys {
                                // a key read from what the system holds is read before anything changes
                                place = place.index(match held(key) {
                                    true => {
                                        let at = name(format!("{}_key", word(known)), &mut named);
                                        then.push(Statement::Variable(Variable::constant(at.clone(), keyed(key))));
                                        Expr::Name(at)
                                    }
                                    false => keyed(key),
                                });
                            }
                            // and so is a new value, where one that reads nothing held is put straight in its place
                            let given = match held(value) {
                                true => {
                                    let given = name(format!("new_{}", word(known)), &mut named);
                                    then.push(Statement::Variable(Variable::constant(given.clone(), value.clone())));
                                    Expr::Name(given)
                                }
                                false => value.clone(),
                            };
                            places.push((place, given));
                        }
                        for (place, given) in places {
                            then.push(Statement::Variable(Variable::Assign {
                                name: place,
                                value: given,
                            }));
                        }
                    }
                    if moves {
                        then.push(Statement::Variable(Variable::Assign {
                            name: Expr::Name("STATE".into()).index(Expr::string(&member)),
                            value: Expr::string(&to),
                        }));
                    }
                    then.push(Statement::Return(answer("result".into(), Expr::Null)));
                }
            }
            let refusal = match passed {
                Some(Value::Object(passed)) => entry(graph, passed, "error").filter(|error| !matches!(error, Value::Null)),
                _ => None,
            };
            let slow = match (refusal, passed) {
                (Some(_), Some(Value::Object(passed))) => waits(passed)?,
                _ => None,
            };
            let condition = match (stands.clone(), guard) {
                (None, None) => {
                    body.extend(then);
                    closed = true;
                    break;
                }
                (Some(stands), Some(guard)) => stands.binary(BinOp::And, guard),
                (Some(only), None) | (None, Some(only)) => only,
            };
            body.push(Statement::If {
                condition,
                then_body: then,
                else_body: Vec::new(),
            });
            if let Some(refusal) = refusal {
                let refused = Statement::Return(answer(Expr::Null, snapshot(lower(refusal)?)));
                match stands {
                    Some(stands) => body.push(Statement::If {
                        condition: stands,
                        then_body: slow.into_iter().chain([refused]).collect(),
                        else_body: Vec::new(),
                    }),
                    None => {
                        body.extend(slow);
                        body.push(refused);
                        closed = true;
                        break;
                    }
                }
            }
        }
        if !closed {
            let what = format!("{} cannot take this call now", named(graph, system)?);
            body.push(Statement::Return(answer(Expr::Null, Expr::string(what))));
        }
        let mut function = code::Function::new(
            named(graph, tool)?,
            vec![
                code::Parameter {
                    name: "request".into(),
                    ..code::Parameter::default()
                },
                code::Parameter {
                    name: "context".into(),
                    annotation: Some("ExecutionContext".into()),
                    ..code::Parameter::default()
                },
            ],
        );
        function.body = body;
        Ok(function)
    }

    // What a timer a member is in does before what waits on it goes: the run takes that much time.
    // A rate is a time that varies around its pace, and a duration is exact.
    fn timer_delay(&self, timer: graph::VertexId, at: &At) -> Result<Option<(&'static str, Expr)>, String> {
        let graph = self.graph;
        if !crate::providers::time::timer(graph, timer) || !at.direct {
            return Ok(None);
        }
        let stated = |key: &str| {
            (graph.vertices[timer.0].props.iter())
                .copied()
                .find(|id| graph.bindings[id.0].path == [key])
        };
        let mut here = at.clone();
        here.reader = self.site_of(ElementId::Vertex(timer));
        if let Some(rate) = stated("rate") {
            let Value::Str(rate) = resolved(graph, &graph.bindings[rate.0].value) else {
                return Err("a rate of a timer that is computed is not generated yet".into());
            };
            let pace = crate::providers::time::rate(rate)?;
            let mean = (1_000.0 / pace).round() / 1_000.0;
            return Ok(Some(("pause", Expr::number(mean))));
        }
        let Some(duration) = stated("duration") else {
            return Ok(None);
        };
        // a length of time is an amount with its unit
        let Value::Object(written) = resolved(graph, &graph.bindings[duration.0].value) else {
            return Err("a duration of a timer that is computed whole is not generated yet".into());
        };
        let entry = |key: &str| written.elem.iter().find(|field| field.key == key).map(|field| &field.value);
        let seconds = match entry("unit").map(|unit| resolved(graph, unit)) {
            None => 1.0,
            Some(Value::Str(unit)) => crate::providers::time::unit(unit)?,
            Some(_) => return Err("a unit of a timer that is computed is not generated yet".into()),
        };
        let Some(amount) = entry("amount") else {
            return Err("a duration of a timer states an `amount`".into());
        };
        let length = self.value(amount, &here, &mut Vec::new())?;
        let length = match seconds == 1.0 {
            true => length,
            false => Expr::op(Op::Arithmetic, vec![Expr::string("*"), length, Expr::number(seconds)]),
        };
        Ok(Some(("wait", length)))
    }

    fn hold(&self, timer: graph::VertexId, at: &At) -> Result<Option<Statement>, String> {
        Ok(self
            .timer_delay(timer, at)?
            .map(|(method, length)| Statement::Evaluate(Expr::call(Expr::from("context").member(method), vec![length]))))
    }

    // A composition: each member is held in the state it is in, and a loop takes the one step a
    // member has of its own until none has one. An action is added to the list, and the member it
    // is for goes on with it. A state that emits a span runs as its function when a member arrives.
    fn composition(&self, step: &Step, frame: usize, at: &At, moved: &[(usize, Held)]) -> Result<Operation, String> {
        if !at.direct {
            return Err(ROUNDS_UNORDERED.into());
        }
        let graph = self.graph;
        let composed = (self.composed.iter())
            .find(|composed| composed.address == step.address)
            .ok_or("a composition of the plan has no name")?;
        let layout = &composed.layout;
        let key = Dependency::Variable(format!("step {}", step.address));
        let mut reads = HashSet::new();
        let mut provides = Vec::new();
        let mut code = Vec::new();
        // what arriving at each state runs: a function is declared once, and called at each arrival
        let mut arrivals: HashMap<graph::VertexId, Vec<Statement>> = HashMap::new();
        // the names of the values that belong to a state
        let mut belonging: Vec<String> = Vec::new();
        for part in step.inside.iter().flat_map(|inside| &inside.parts) {
            let Part::Step(state) = part else {
                return Err("a composition holds the states of its members".into());
            };
            let vertex = state.element.vertex().ok_or("a state is a vertex")?;
            let operation = self.part(part, frame, at, moved)?;
            // A value that belongs to the state is given when a member arrives, before the state runs
            // or after it when it reads what the state made. Its name is declared before the loop.
            let mut made: Vec<Dependency> = vec![operation.key.clone()];
            made.extend(operation.provides.iter().cloned());
            let (mut before, mut after) = (Vec::new(), Vec::new());
            for held in self.placed(&Place::Branch(state.address.clone())) {
                let Some(value) = self.declare(held, at)? else { continue };
                let follows = value.reads.iter().any(|read| made.contains(read));
                reads.extend(value.reads);
                provides.push(value.key.clone());
                for statement in value.code {
                    let statement = match statement {
                        Statement::Variable(Variable::Declare { name, value, .. }) => {
                            belonging.push(name.clone());
                            // it is given where the state runs, so nothing about it waits
                            let value = match value {
                                Expr::Call { function, mut args, .. }
                                    if matches!(&*function, Expr::Op(Op::Lazy)) && args.len() == 1 =>
                                {
                                    match args.remove(0) {
                                        Expr::Lambda { value, .. } => *value,
                                        other => other,
                                    }
                                }
                                value => value,
                            };
                            Statement::Variable(Variable::Assign {
                                name: Expr::Name(name),
                                value,
                            })
                        }
                        other => other,
                    };
                    if follows {
                        made.push(value.key.clone());
                        after.push(statement);
                    } else {
                        before.push(statement);
                    }
                }
            }
            reads.extend(operation.reads);
            provides.push(operation.key);
            provides.extend(operation.provides);
            let (declared, ran): (Vec<_>, Vec<_>) =
                (operation.code.into_iter()).partition(|statement| matches!(statement, Statement::Function(_)));
            code.extend(declared);
            let mut run = before;
            run.extend(ran);
            run.extend(after);
            // what the span carries is kept for the iterations after
            // the frame the state's steps are found from: the state's own, or the one around the composition
            let base = (self.frames.iter().position(|found| found.address == state.address)).unwrap_or(frame);
            // the steps to go down through, from the base to a step that ran in the state
            let down = |kept: &Address| {
                let mut below = Vec::new();
                let mut at = base;
                while self.frames[at].address != *kept {
                    let next =
                        (self.frames[at].children.iter().copied()).find(|child| kept.within(&self.frames[*child].address));
                    below.push(next?);
                    at = next?;
                }
                Some((below, at))
            };
            for (kept, field, name) in composed.kept.iter().filter(|(kept, _, _)| kept.within(&state.address)) {
                let Some((below, _)) = down(kept) else { continue };
                run.push(Statement::Variable(Variable::Assign {
                    name: Expr::Name(name.clone()),
                    value: self.descend(Expr::Name(self.frames[base].state.clone()), &below, &|found| {
                        read_field(found, field, true)
                    }),
                }));
            }
            // a step whose earlier times are read adds its record, the fields its kind gives a role
            for (step, list) in composed.histories.iter().filter(|(step, _)| step.within(&state.address)) {
                let Some((below, ran)) = down(step) else { continue };
                let vertex = self.frames[ran].vertex;
                let record = self.descend(Expr::Name(self.frames[base].state.clone()), &below, &|found| {
                    Expr::Object(
                        (["input", "output", "expected", "metadata"].into_iter())
                            .map(|key| {
                                let value = match self.field(vertex, key) {
                                    Some(_) => read_field(found.clone(), key, true),
                                    None => Expr::Null,
                                };
                                (key.to_owned(), value)
                            })
                            .collect(),
                    )
                });
                let add = if self.lang == ScorerLang::Python { "append" } else { "push" };
                run.push(Statement::Evaluate(Expr::call(
                    Expr::Name(list.clone()).member(add),
                    vec![record],
                )));
            }
            arrivals.insert(vertex, run);
        }
        let mutable = |name: &str, value| {
            Statement::Variable(Variable::Declare {
                name: name.to_owned(),
                value,
                mutable: true,
                annotation: None,
            })
        };
        let assign = |name: &str, value| {
            Statement::Variable(Variable::Assign {
                name: Expr::Name(name.to_owned()),
                value,
            })
        };
        let failure = |message: String| {
            Statement::Raise(Expr::New {
                class: if self.lang == ScorerLang::Python {
                    "ValueError"
                } else {
                    "Error"
                }
                .into(),
                args: vec![Expr::string(&message)],
            })
        };
        let label = |vertex: graph::VertexId| graph.label(vertex);
        let is_in = |member: usize, state: graph::VertexId| {
            Expr::Name(composed.members[member].clone()).binary(BinOp::Eq, Expr::string(label(state)))
        };
        // a member arrives at a state: it is held there, and the state runs
        let arrive = |member: usize, state: graph::VertexId| {
            let mut arrived = vec![assign(&composed.members[member], Expr::string(label(state)))];
            arrived.extend(arrivals.get(&state).cloned().unwrap_or_default());
            arrived
        };
        // the first of some alternatives whose guard holds, and the last when it has none
        let first_of = |alternatives: Vec<(Option<Expr>, Vec<Statement>)>, otherwise: Vec<Statement>| {
            let mut chain = otherwise;
            for (condition, body) in alternatives.into_iter().rev() {
                chain = match condition {
                    Some(condition) => vec![Statement::If {
                        condition,
                        then_body: body,
                        else_body: chain,
                    }],
                    None => body,
                };
            }
            chain
        };
        let property = |edge: graph::EdgeId, name: &str| graph::walking::Site::new(graph, ElementId::Edge(edge)).property(name);
        for (_, _, name) in &composed.kept {
            code.push(mutable(name, Expr::Null));
        }
        for (_, list) in &composed.histories {
            code.push(mutable(list, Expr::Array(Vec::new())));
        }
        for name in &belonging {
            code.push(mutable(name, Expr::Null));
        }
        code.push(mutable(&composed.actions, Expr::Array(Vec::new())));
        for (_, name) in &composed.seen {
            code.push(mutable(name, Expr::Array(Vec::new())));
        }
        let hold = |timer: graph::VertexId| self.hold(timer, at);
        // Members that never come back to where they stood are written as the steps they take, in
        // the order they take them: where the members stand together is known at each step, so
        // nothing holds a state. A way on that guards choose between is a branch, and the branches
        // end where they all come to stand the same. Members that come back to one place are written
        // the same way with a loop from that place, when they enter it there and leave it for one place.
        'straight: {
            struct Way {
                condition: Option<Expr>,
                weight: Option<Expr>,
                taken: Vec<Statement>,
                // where the members stand after it, and nowhere when the action is refused
                to: Option<usize>,
            }
            struct Stand {
                ways: Vec<Way>,
            }
            let positions = |place: &[graph::VertexId]| place.iter().map(|id| label(*id)).collect::<Vec<_>>().join(", ");
            let lost = |place: &[graph::VertexId]| failure(format!("no member can move at {}", positions(place)));
            let runs = |state: graph::VertexId| arrivals.get(&state).cloned().unwrap_or_default();
            let mut places: Vec<Vec<graph::VertexId>> = vec![layout.members.iter().map(|member| member.start).collect()];
            let mut stands: Vec<Stand> = Vec::new();
            let mut shared_clock = false;
            while stands.len() < places.len() {
                let place = places[stands.len()].clone();
                let own = |index: usize| -> Vec<&graph::Move> {
                    (layout.members[index].moves.get(&place[index]).into_iter().flatten())
                        .filter(|step| matches!(step.role, graph::Role::Internal | graph::Role::Emit))
                        .collect()
                };
                let Some(index) = (0..layout.members.len()).find(|index| !own(*index).is_empty()) else {
                    stands.push(Stand { ways: Vec::new() });
                    continue;
                };
                let member = &layout.members[index];
                if member.passive() {
                    return Err("a graph that times actions and also moves by itself is not generated yet".into());
                }
                let state = place[index];
                let mut here = at.clone();
                here.reader = self.site_of(ElementId::Vertex(state));
                let universal = || vec![std::time::Duration::ZERO..=std::time::Duration::MAX];
                let mut source = universal();
                let urgent = place.iter().any(|state| time::urgent(graph, *state));
                let mut constrained = urgent;
                for &id in &place {
                    if let Some(test) = time::condition(graph, &graph.vertices[id.0].props, "invariant")? {
                        constrained = true;
                        source = time::intersect(&source, &test.windows(&HashMap::new(), &[]));
                    }
                }
                let mut ways = Vec::new();
                'steps: for step in own(index) {
                    let edge = &graph.edges[step.edge.0];
                    let mut taken = Vec::new();
                    let mut participants = vec![step];
                    let mut next = place.clone();
                    next[index] = step.to;
                    // the member that times the action waits its time out, and goes with it
                    let timers: &[usize] = match step.role {
                        graph::Role::Emit => layout.timers(index, &edge.kind),
                        _ => &[],
                    };
                    for &timer in timers {
                        let timing = layout.timing(graph, timer, place[timer], &edge.kind);
                        let [way] = timing.as_slice() else {
                            if timing.is_empty() {
                                continue 'steps;
                            }
                            return Err("a state that times one action by several edges is not generated yet".into());
                        };
                        if property(way.edge, "guard").is_some_and(|id| time::clock_test(graph, id).is_none()) {
                            return Err("a guard on a timed action is not generated yet".into());
                        }
                        // the time passes before the action is made, so what it reads tells the time it happens
                        participants.push(*way);
                        taken.extend(runs(way.to));
                        next[timer] = way.to;
                    }
                    let mut refused = false;
                    if step.role == graph::Role::Emit {
                        let mut fields = Vec::new();
                        for field in &edge.fields {
                            let [name] = graph.bindings[field.0].path.as_slice() else {
                                continue;
                            };
                            fields.push((name.clone(), self.binding(*field, &here, &mut Vec::new())?));
                        }
                        // each composition that sees the action adds it, said by the member it holds
                        let outer = member.holders[0];
                        for witness in layout.witnesses(index, layout.partner(index, &edge.kind)) {
                            let list = match composed.seen.iter().find(|(holder, _)| *holder == witness) {
                                Some((_, name)) => name,
                                None if witness == outer => &composed.actions,
                                None => continue,
                            };
                            // what an action is called and who took it are kept where the graph reads them
                            let mut entry = match plain_actions(graph) {
                                true => Vec::new(),
                                false => vec![
                                    ("kind".to_owned(), Expr::string(&edge.kind)),
                                    (
                                        "component".to_owned(),
                                        Expr::string(label(layout.within(graph, witness, index))),
                                    ),
                                ],
                            };
                            entry.extend(fields.iter().cloned());
                            // what is logged is copied where it is logged, so the one list can grow
                            let add = if self.lang == ScorerLang::Python { "append" } else { "push" };
                            taken.push(Statement::Evaluate(Expr::call(
                                Expr::Name(list.clone()).member(add),
                                vec![Expr::Object(entry)],
                            )));
                        }
                        taken.extend(runs(step.to));
                        if let Some(partner) = layout.partner(index, &edge.kind) {
                            match layout.accepting(graph, partner, place[partner], &edge.kind).as_slice() {
                                [accept] => {
                                    if property(accept.edge, "guard").is_some_and(|id| time::clock_test(graph, id).is_none()) {
                                        return Err("a guard on an accepted action is not generated yet".into());
                                    }
                                    participants.push(*accept);
                                    taken.extend(runs(accept.to));
                                    next[partner] = accept.to;
                                }
                                [] => {
                                    taken.push(lost(&place));
                                    refused = true;
                                }
                                _ => return Err("a state that accepts one action by several edges is not generated yet".into()),
                            }
                        }
                    } else {
                        taken.extend(runs(step.to));
                    }
                    let mut valid = universal();
                    let mut scheduled = constrained;
                    for way in participants {
                        let guard = property(way.edge, "guard").and_then(|id| time::clock_test(graph, id));
                        let target = time::condition(graph, &graph.vertices[way.to.0].props, "invariant")?;
                        for test in [guard, target].into_iter().flatten() {
                            scheduled = true;
                            valid = time::intersect(&valid, &test.windows(&HashMap::new(), &[]));
                        }
                    }
                    shared_clock |= scheduled;
                    let mut check = None;
                    if scheduled || timers.len() > 1 || (!timers.is_empty() && time::timer(graph, state)) {
                        let mut delays = Vec::new();
                        for id in [state].into_iter().chain(timers.iter().map(|t| place[*t])) {
                            if let Some((method, length)) = self.timer_delay(id, at)? {
                                let delay = if method == "pause" {
                                    Expr::call(
                                        Expr::from("context").member("sample"),
                                        vec![Expr::string("exponential"), Expr::Array(vec![length])],
                                    )
                                } else {
                                    length
                                };
                                delays.push(delay);
                            }
                        }
                        let began = composed
                            .began
                            .as_ref()
                            .map_or_else(|| Expr::from("context").member("clock"), |(_, name)| Expr::Name(name.clone()));
                        let sync = |args| Expr::call(Expr::from("context").member("synchronize"), args);
                        let mut args = vec![
                            began,
                            bounds(source.clone()),
                            bounds(valid),
                            Expr::Bool(urgent),
                            Expr::string(positions(&place)),
                        ];
                        if scheduled && own(index).len() > 1 {
                            let mut probe = args.clone();
                            probe.extend([Expr::Array(Vec::new()), Expr::Bool(true)]);
                            check = Some(sync(probe));
                        }
                        args.push(Expr::Array(delays));
                        taken.insert(0, Statement::Evaluate(sync(args)));
                    } else {
                        for &timer in timers {
                            if let Some(wait) = hold(place[timer])? {
                                taken.insert(0, wait);
                            }
                        }
                        if let Some(wait) = hold(state)? {
                            taken.insert(0, wait);
                        }
                    }
                    let condition = match property(step.edge, "guard").filter(|id| time::clock_test(graph, *id).is_none()) {
                        Some(guard) => {
                            let holds = Expr::op(Op::Boolean, vec![self.binding(guard, &here, &mut Vec::new())?]);
                            reads.extend(holds.references());
                            Some(holds)
                        }
                        None => None,
                    };
                    let condition = match (condition, check) {
                        (Some(a), Some(b)) => Some(a.binary(BinOp::And, b)),
                        (a, b) => a.or(b),
                    };
                    let weight = match property(step.edge, "weight") {
                        Some(weight) => Some(self.binding(weight, &here, &mut Vec::new())?),
                        None => None,
                    };
                    let to = (!refused).then(|| {
                        places.iter().position(|known| *known == next).unwrap_or_else(|| {
                            places.push(next.clone());
                            places.len() - 1
                        })
                    });
                    ways.push(Way {
                        condition,
                        weight,
                        taken,
                        to,
                    });
                }
                stands.push(Stand { ways });
            }
            // the place the members come back to and the place they leave the rounds for
            let mut round: Option<(usize, usize)> = None;
            // use the joint state so revisits get the same windows
            let dispatch = !composed.unfolded && shared_clock;
            if dispatch {
                for stand in &mut stands {
                    for way in &mut stand.ways {
                        if let Some(to) = way.to.take() {
                            way.taken.push(assign(&composed.again, Expr::number(to)));
                        }
                    }
                }
            } else if !composed.unfolded {
                fn search(stands: &[Stand], at: usize, seen: &mut Vec<u8>, back: &mut Vec<(usize, usize)>) {
                    seen[at] = 1;
                    for (index, way) in stands[at].ways.iter().enumerate() {
                        let Some(to) = way.to else { continue };
                        match seen[to] {
                            0 => search(stands, to, seen, back),
                            1 => back.push((at, index)),
                            _ => {}
                        }
                    }
                    seen[at] = 2;
                }
                let mut back = Vec::new();
                search(&stands, 0, &mut vec![0; stands.len()], &mut back);
                let heads: BTreeSet<usize> = (back.iter()).filter_map(|(from, way)| stands[*from].ways[*way].to).collect();
                let [head] = heads.into_iter().collect::<Vec<_>>()[..] else {
                    break 'straight;
                };
                // the places of a round: those that lead back to its head without passing it
                let mut inside = BTreeSet::from([head]);
                let mut pending: Vec<usize> = back.iter().map(|(from, _)| *from).collect();
                while let Some(place) = pending.pop() {
                    if inside.insert(place) {
                        pending.extend(
                            (0..stands.len()).filter(|from| stands[*from].ways.iter().any(|way| way.to == Some(place))),
                        );
                    }
                }
                let entered = (stands.iter().enumerate()).all(|(from, stand)| {
                    inside.contains(&from)
                        || (stand.ways.iter()).all(|way| way.to.is_none_or(|to| to == head || !inside.contains(&to)))
                });
                let exits: BTreeSet<usize> = (inside.iter())
                    .flat_map(|from| stands[*from].ways.iter().filter_map(|way| way.to))
                    .filter(|to| !inside.contains(to))
                    .collect();
                let [exit] = exits.into_iter().collect::<Vec<_>>()[..] else {
                    break 'straight;
                };
                if !entered {
                    break 'straight;
                }
                // a way back asks for another round, and ends where the ways out lead
                for (from, way) in back {
                    let way = &mut stands[from].ways[way];
                    way.taken.push(assign(&composed.again, Expr::Bool(true)));
                    way.to = Some(exit);
                }
                round = Some((head, exit));
            }
            {
                // The places every way on from a place comes through, the place itself first. The end
                // of the composition is one more place, which every way comes through.
                let end = stands.len();
                let mut through: Vec<Option<BTreeSet<usize>>> = vec![None; end];
                fn passes(stands: &[Stand], at: usize, through: &mut Vec<Option<BTreeSet<usize>>>) -> BTreeSet<usize> {
                    if let Some(known) = &through[at] {
                        return known.clone();
                    }
                    let mut shared: Option<BTreeSet<usize>> = None;
                    for to in stands[at].ways.iter().filter_map(|way| way.to) {
                        let next = passes(stands, to, through);
                        shared = Some(match shared {
                            Some(shared) => shared.intersection(&next).copied().collect(),
                            None => next,
                        });
                    }
                    let mut all = shared.unwrap_or_else(|| BTreeSet::from([stands.len()]));
                    all.insert(at);
                    through[at] = Some(all.clone());
                    all
                }
                for at in 0..end {
                    passes(&stands, at, &mut through);
                }
                // the first place the ways on from a place all come to
                let meet = |at: usize| -> Option<usize> {
                    let all = through[at].as_ref()?;
                    (all.iter().copied())
                        .filter(|other| *other != at && *other != end)
                        .max_by_key(|other| through[*other].as_ref().map_or(0, BTreeSet::len))
                };
                type FirstOf = dyn Fn(Vec<(Option<Expr>, Vec<Statement>)>, Vec<Statement>) -> Vec<Statement>;
                struct Written<'w> {
                    stands: &'w [Stand],
                    meet: &'w dyn Fn(usize) -> Option<usize>,
                    first_of: &'w FirstOf,
                    lost: &'w dyn Fn(usize) -> Statement,
                    choice: &'w str,
                    random: Expr,
                    round: Option<(usize, usize)>,
                    again: &'w str,
                }
                impl Written<'_> {
                    // what the members do from one place until they stand at another, with the rounds
                    // they take from the place they come back to
                    fn from(&self, at: usize, until: Option<usize>) -> Vec<Statement> {
                        if Some(at) == until {
                            return Vec::new();
                        }
                        let Some((_, exit)) = self.round.filter(|(head, _)| *head == at) else {
                            return self.straight(at, until);
                        };
                        let again = |value: bool| Expr::Bool(value);
                        let mut round = vec![Statement::Variable(Variable::Assign {
                            name: Expr::Name(self.again.to_owned()),
                            value: again(false),
                        })];
                        round.extend(self.straight(at, Some(exit)));
                        let mut body = vec![
                            Statement::Variable(Variable::Declare {
                                name: self.again.to_owned(),
                                value: again(false),
                                mutable: true,
                                annotation: None,
                            }),
                            Statement::Repeat {
                                condition: Expr::Name(self.again.to_owned()),
                                body: round,
                            },
                        ];
                        body.extend(self.from(exit, until));
                        body
                    }
                    fn straight(&self, at: usize, until: Option<usize>) -> Vec<Statement> {
                        if Some(at) == until {
                            return Vec::new();
                        }
                        let stand = &self.stands[at];
                        let mut body = Vec::new();
                        let on = |way: &Way, until: Option<usize>| {
                            let mut taken = way.taken.clone();
                            if let Some(to) = way.to {
                                taken.extend(self.from(to, until));
                            }
                            taken
                        };
                        match stand.ways.as_slice() {
                            [] => {}
                            [only] if only.condition.is_none() => body.extend(on(only, until)),
                            ways => {
                                let meet = (self.meet)(at);
                                if ways.iter().any(|way| way.weight.is_some()) {
                                    // a way is drawn by its weight among those whose guards hold
                                    let mut weights = Vec::new();
                                    let mut drawn = Vec::new();
                                    for (position, way) in ways.iter().enumerate() {
                                        let weight = way.weight.clone().unwrap_or_else(|| Expr::number(0));
                                        weights.push(Expr::Array(vec![match &way.condition {
                                            Some(holds) => Expr::Conditional {
                                                condition: Box::new(holds.clone()),
                                                yes: Box::new(weight),
                                                no: Box::new(Expr::number(0)),
                                            },
                                            None => weight,
                                        }]));
                                        let picked =
                                            Expr::Name(self.choice.to_owned()).binary(BinOp::Eq, Expr::number(position));
                                        drawn.push((Some(picked), on(way, meet)));
                                    }
                                    let pick = Expr::op(Op::SplitPick, vec![Expr::Array(weights), self.random.clone()]);
                                    body.push(Statement::Variable(Variable::constant(self.choice, pick)));
                                    body.extend((self.first_of)(drawn, vec![(self.lost)(at)]));
                                } else {
                                    let mut alternatives: Vec<(Option<Expr>, Vec<Statement>)> =
                                        ways.iter().map(|way| (way.condition.clone(), on(way, meet))).collect();
                                    // what every way ends with is done once, after them
                                    let mut shared = Vec::new();
                                    while ways.iter().all(|way| way.to.is_some())
                                        && let Some(last) = alternatives[0].1.last().cloned()
                                        && alternatives.iter().all(|(_, taken)| taken.last() == Some(&last))
                                    {
                                        for (_, taken) in &mut alternatives {
                                            taken.pop();
                                        }
                                        shared.insert(0, last);
                                    }
                                    // a way guarded by what the way before it rules out is the only other way
                                    let plain = |holds: &Expr| match holds.operation() {
                                        Some((Op::Boolean, [inner])) => inner.clone(),
                                        _ => holds.clone(),
                                    };
                                    if let [(Some(first), _), (Some(second), _)] = alternatives.as_slice()
                                        && (plain(second) == plain(first).not() || plain(first) == plain(second).not())
                                    {
                                        alternatives[1].0 = None;
                                    }
                                    // of two ways that are each the other ruled out, one that does nothing is not written
                                    if let [(_, first), (None, second)] = alternatives.as_slice() {
                                        if second.is_empty() {
                                            alternatives.pop();
                                            alternatives.push((None, Vec::new()));
                                        } else if first.is_empty() {
                                            let holds = ways[1].condition.clone();
                                            let taken = alternatives.pop().map(|(_, taken)| taken).unwrap_or_default();
                                            alternatives = vec![(holds, taken), (None, Vec::new())];
                                        }
                                    }
                                    body.extend((self.first_of)(alternatives, vec![(self.lost)(at)]));
                                    body.extend(shared);
                                }
                                if let Some(meet) = meet {
                                    body.extend(self.from(meet, until));
                                }
                            }
                        }
                        body
                    }
                }
                let written = Written {
                    stands: &stands,
                    meet: &meet,
                    first_of: &first_of,
                    lost: &|at| lost(&places[at]),
                    choice: &composed.choice,
                    random: Expr::from(random_name(self.lang)),
                    round,
                    again: &composed.again,
                };
                let body = if dispatch {
                    let branches = stands
                        .iter()
                        .enumerate()
                        .filter(|(_, stand)| !stand.ways.is_empty())
                        .map(|(index, _)| {
                            let here = Expr::Name(composed.again.clone()).binary(BinOp::Eq, Expr::number(index));
                            (Some(here), written.from(index, None))
                        })
                        .collect();
                    vec![
                        mutable(&composed.again, Expr::number(0)),
                        mutable(&composed.moving, Expr::Bool(true)),
                        Statement::Repeat {
                            condition: Expr::Name(composed.moving.clone()),
                            body: first_of(branches, vec![assign(&composed.moving, Expr::Bool(false))]),
                        },
                    ]
                } else {
                    written.from(0, None)
                };
                if let Some((_, began)) = &composed.began {
                    code.push(Statement::Variable(Variable::Declare {
                        name: began.clone(),
                        value: Expr::from("context").member("clock"),
                        mutable: false,
                        annotation: None,
                    }));
                }
                for member in &layout.members {
                    code.extend(arrivals.get(&member.start).cloned().unwrap_or_default());
                }
                reads.extend(code::references(&body));
                code.extend(body);
                reads.retain(|read| !provides.contains(read) && *read != key);
                return Ok(Operation {
                    key,
                    provides,
                    reads,
                    code,
                });
            }
        }
        for (index, member) in layout.members.iter().enumerate() {
            code.push(mutable(&composed.members[index], Expr::string(label(member.start))));
            code.extend(arrivals.get(&member.start).cloned().unwrap_or_default());
        }
        if let Some((_, began)) = &composed.began {
            code.push(Statement::Variable(Variable::Declare {
                name: began.clone(),
                value: Expr::from("context").member("clock"),
                mutable: false,
                annotation: None,
            }));
        }
        code.push(mutable(&composed.moving, Expr::Bool(true)));
        // the states a member has a step of its own from, each with what taking it does
        let mut states = Vec::new();
        for (index, member) in layout.members.iter().enumerate() {
            for state in &member.states {
                let own: Vec<&graph::Move> = (member.moves.get(state).into_iter().flatten())
                    .filter(|step| matches!(step.role, graph::Role::Internal | graph::Role::Emit))
                    .collect();
                if own.is_empty() {
                    continue;
                }
                if member.passive() {
                    return Err("a graph that times actions and also moves by itself is not generated yet".into());
                }
                let mut here = at.clone();
                here.reader = self.site_of(ElementId::Vertex(*state));
                let mut steps = Vec::new();
                // for a step that is timed, where the member that times it has an edge for it
                let mut open: HashMap<graph::EdgeId, Expr> = HashMap::new();
                for step in &own {
                    let edge = &graph.edges[step.edge.0];
                    let mut taken = Vec::new();
                    // the member that times the action waits its time out, and goes with it
                    let timers: &[usize] = match step.role {
                        graph::Role::Emit => layout.timers(index, &edge.kind),
                        _ => &[],
                    };
                    for &timer in timers {
                        let mut timed = Vec::new();
                        let mut anywhere = true;
                        for from in &layout.members[timer].states {
                            let timing = layout.timing(graph, timer, *from, &edge.kind);
                            let [way] = timing.as_slice() else {
                                if timing.is_empty() {
                                    anywhere = false;
                                    continue;
                                }
                                return Err("a state that times one action by several edges is not generated yet".into());
                            };
                            if property(way.edge, "guard").is_some() {
                                return Err("a guard on a timed action is not generated yet".into());
                            }
                            let mut goes: Vec<Statement> = hold(*from)?.into_iter().collect();
                            goes.extend(arrive(timer, way.to));
                            timed.push((is_in(timer, *from), goes));
                        }
                        if !anywhere {
                            let ready = (timed.iter().map(|(at, _)| at.clone()))
                                .reduce(|all, at| all.binary(BinOp::Or, at))
                                .unwrap_or(Expr::Bool(false));
                            let ready = match open.remove(&step.edge) {
                                Some(others) => others.binary(BinOp::And, ready),
                                None => ready,
                            };
                            open.insert(step.edge, ready);
                        }
                        // the time passes before the action is made, so what it reads tells the time it happens
                        match timed.len() {
                            1 if anywhere => taken.extend(timed.remove(0).1),
                            _ => taken.extend(first_of(
                                timed.into_iter().map(|(at, goes)| (Some(at), goes)).collect(),
                                Vec::new(),
                            )),
                        }
                    }
                    if step.role == graph::Role::Emit {
                        // the action is computed where the member is, and then both members go on
                        let mut fields = Vec::new();
                        for field in &edge.fields {
                            let [name] = graph.bindings[field.0].path.as_slice() else {
                                continue;
                            };
                            fields.push((name.clone(), self.binding(*field, &here, &mut Vec::new())?));
                        }
                        // each composition that sees the action adds it, said by the member it holds
                        let outer = member.holders[0];
                        for witness in layout.witnesses(index, layout.partner(index, &edge.kind)) {
                            let list = match composed.seen.iter().find(|(holder, _)| *holder == witness) {
                                Some((_, name)) => name,
                                None if witness == outer => &composed.actions,
                                None => continue,
                            };
                            // what an action is called and who took it are kept where the graph reads them
                            let mut entry = match plain_actions(graph) {
                                true => Vec::new(),
                                false => vec![
                                    ("kind".to_owned(), Expr::string(&edge.kind)),
                                    (
                                        "component".to_owned(),
                                        Expr::string(label(layout.within(graph, witness, index))),
                                    ),
                                ],
                            };
                            entry.extend(fields.iter().cloned());
                            let so_far = Expr::Spread(Box::new(Expr::Name(list.clone())));
                            taken.push(assign(list, Expr::Array(vec![so_far, Expr::Object(entry)])));
                        }
                        taken.extend(arrive(index, step.to));
                        if let Some(partner) = layout.partner(index, &edge.kind) {
                            let mut accepted = Vec::new();
                            for from in &layout.members[partner].states {
                                let accepting = layout.accepting(graph, partner, *from, &edge.kind);
                                let [accept] = accepting.as_slice() else {
                                    if accepting.is_empty() {
                                        continue;
                                    }
                                    return Err("a state that accepts one action by several edges is not generated yet".into());
                                };
                                if property(accept.edge, "guard").is_some() {
                                    return Err("a guard on an accepted action is not generated yet".into());
                                }
                                accepted.push((Some(is_in(partner, *from)), arrive(partner, accept.to)));
                            }
                            let refused = failure(format!(
                                "`{}` at `{}` emits `{}`, which `{}` cannot accept where it is",
                                label(member.graph),
                                label(*state),
                                edge.kind,
                                label(layout.members[partner].graph)
                            ));
                            taken.extend(first_of(accepted, vec![refused]));
                        }
                    } else {
                        taken.extend(arrive(index, step.to));
                    }
                    steps.push((*step, taken));
                }
                let weighted = own.iter().any(|step| property(step.edge, "weight").is_some());
                let stuck = failure(format!(
                    "`{}` at `{}` has no step it can take",
                    label(member.graph),
                    label(*state)
                ));
                let mut condition = |edge: graph::EdgeId| -> Result<Option<Expr>, String> {
                    let ready = open.get(&edge).cloned();
                    let Some(guard) = property(edge, "guard") else {
                        return Ok(ready);
                    };
                    let holds = Expr::op(Op::Boolean, vec![self.binding(guard, &here, &mut Vec::new())?]);
                    reads.extend(holds.references());
                    Ok(Some(match ready {
                        Some(ready) => ready.binary(BinOp::And, holds),
                        None => holds,
                    }))
                };
                let body = if weighted {
                    // a step is drawn by its weight among those whose guards hold
                    let mut weights = Vec::new();
                    let mut drawn = Vec::new();
                    for (position, (step, taken)) in steps.into_iter().enumerate() {
                        let weight = match property(step.edge, "weight") {
                            Some(weight) => self.binding(weight, &here, &mut Vec::new())?,
                            None => Expr::number(0),
                        };
                        weights.push(Expr::Array(vec![match condition(step.edge)? {
                            Some(holds) => Expr::Conditional {
                                condition: Box::new(holds),
                                yes: Box::new(weight),
                                no: Box::new(Expr::number(0)),
                            },
                            None => weight,
                        }]));
                        let picked = Expr::Name(composed.choice.clone()).binary(BinOp::Eq, Expr::number(position));
                        drawn.push((Some(picked), taken));
                    }
                    let pick = Expr::op(Op::SplitPick, vec![Expr::Array(weights), Expr::from(random_name(self.lang))]);
                    let mut body = vec![Statement::Variable(Variable::constant(&composed.choice, pick))];
                    body.extend(first_of(drawn, vec![stuck]));
                    body
                } else {
                    let mut alternatives = Vec::new();
                    for (step, taken) in steps {
                        alternatives.push((condition(step.edge)?, taken));
                    }
                    first_of(alternatives, vec![stuck])
                };
                // a state that is a timer holds what leaves it until its time is up
                let mut body = body;
                if let Some(held) = hold(*state)? {
                    body.insert(0, held);
                }
                states.push((Some(is_in(index, *state)), body));
            }
        }
        let body = first_of(states, vec![assign(&composed.moving, Expr::Bool(false))]);
        reads.extend(code::references(&body));
        code.push(Statement::Repeat {
            condition: Expr::Name(composed.moving.clone()),
            body,
        });
        reads.retain(|read| !provides.contains(read) && *read != key);
        Ok(Operation {
            key,
            provides,
            reads,
            code,
        })
    }

    // whether a split takes one of its branches, which is nothing to test when the branch is always taken
    fn taken(&self, split: &Split, index: usize, at: &At) -> Result<Option<Expr>, String> {
        let index = split.routing_index(index);
        Ok(match &split.routing {
            // what follows a graph follows it once its exits are reached, which a path through it always does
            Routing::All | Routing::Exited => None,
            Routing::Where { conditions, .. } => {
                let mut all: Option<Expr> = None;
                // a guard written again on another edge of the branch is tested once
                let mut tested: Vec<String> = Vec::new();
                for condition in conditions.get(index).into_iter().flatten() {
                    let mut written = at.clone();
                    written.reader = self.site(*condition);
                    if let Ok(value) = self.binding(*condition, &written, &mut Vec::new()) {
                        let value = format!("{value:?}");
                        if tested.contains(&value) {
                            continue;
                        }
                        tested.push(value);
                    }
                    let holds = Expr::op(Op::Boolean, vec![self.held(*condition, at)?]);
                    all = Some(match all {
                        Some(all) => all.binary(BinOp::And, holds),
                        None => holds,
                    });
                }
                all
            }
            Routing::OneOf(_) => {
                let ElementId::Split(split) = split.by else {
                    return Err("a weighted routing is drawn by a split of its own".into());
                };
                Some(Expr::op(
                    Op::Equal,
                    vec![self.held(Held::Pick(split), at)?, Expr::number(index)],
                ))
            }
            _ => return Err("this routing of a split is not printed yet".into()),
        })
    }

    // the list a join keeps its arrivals in, when its inputs sit in iterations
    fn log(&self, join: &Join) -> Option<&Log> {
        self.logs.iter().find(|log| log.join == join.join)
    }

    // the frame a part of the plan runs in
    fn holder(&self, address: &Address) -> usize {
        (0..self.frames.len())
            .filter(|frame| *address != self.frames[*frame].address && address.within(&self.frames[*frame].address))
            .max_by_key(|frame| self.frames[*frame].address.indexes().len())
            .unwrap_or(0)
    }

    // Where the list of a join's arrivals is declared: in the branch, iteration or frame the join is in,
    // so that an outer iteration starts it again.
    fn log_place(&self, join: &Join) -> Place {
        self.list_place(&join.address)
    }

    // the branch, iteration or frame a part of the plan is in
    fn list_place(&self, part: &Address) -> Place {
        let frame = self.holder(part);
        let mut around: Vec<Address> = Vec::new();
        for split in splits(&self.plan.root.parts) {
            around.extend(split.branches.iter().map(|branch| branch.address.clone()));
        }
        around.extend(instances(&self.plan.root.parts).into_iter().map(|part| part.address.clone()));
        around.extend(loops(&self.plan.root.parts).into_iter().map(|part| part.address.clone()));
        around.extend(joins(&self.plan.root.parts).into_iter().map(|other| other.address.clone()));
        (around.into_iter())
            .filter(|container| container != part && part.within(container) && container.within(&self.frames[frame].address))
            .max_by_key(|container| container.indexes().len())
            .map_or(Place::Frame(frame), Place::Branch)
    }

    // the lists declared in one place, each empty before anything arrives or any iteration has run
    fn logs_at(&self, place: &Place) -> Vec<Operation> {
        let arrivals = (joins(&self.plan.root.parts).into_iter())
            .filter_map(|join| Some((join, self.log(join)?)))
            .filter(|(join, _)| self.log_place(join) == *place)
            .map(|(_, log)| log.name.clone());
        let records = (self.histories.iter())
            .filter(|history| self.list_place(&history.rounds) == *place)
            .map(|history| history.name.clone());
        (arrivals.chain(records))
            .map(|name| Operation {
                key: Dependency::Variable(name.clone()),
                provides: Vec::new(),
                reads: HashSet::new(),
                code: vec![Statement::Variable(Variable::Declare {
                    name,
                    value: Expr::Array(vec![]),
                    mutable: false,
                    annotation: None,
                })],
            })
            .collect()
    }

    // What one iteration keeps for the iterations after it, added when the iteration has run: the record of
    // each step whose earlier iterations are read, or null for a step that did not run in the iteration.
    fn remember(&self, rounds: &Address, at: &At) -> Result<Vec<Statement>, String> {
        let mut kept = Vec::new();
        for history in self.histories.iter().filter(|history| history.rounds == *rounds) {
            let target = &history.step;
            let chain: Vec<usize> = (1..=target.indexes().len())
                .filter_map(|length| {
                    (self.frames.iter()).position(|frame| frame.address.indexes() == &target.indexes()[..length])
                })
                .collect();
            let Some(step) = chain.last().copied().filter(|last| self.frames[*last].address == *target) else {
                return Err("history target needs a payload field".into());
            };
            let start = (chain.iter().rposition(|frame| at.running.contains(frame))).unwrap_or(0);
            let vertex = self.frames[step].vertex;
            let direct = at.direct;
            // the fields the kind gives a role, each null when the step does not write it
            let record = |frame: Expr| {
                Expr::Object(
                    (["input", "output", "expected", "metadata"].into_iter())
                        .map(|key| {
                            let value = match self.field(vertex, key) {
                                Some(_) => read_field(frame.clone(), key, direct),
                                None => Expr::Null,
                            };
                            (key.to_owned(), value)
                        })
                        .collect(),
                )
            };
            let record = self.descend(
                Expr::Name(self.frames[chain[start]].state.clone()),
                &chain[start + 1..],
                &record,
            );
            let _ = history.optional;
            let add = if self.lang == ScorerLang::Python { "append" } else { "push" };
            kept.push(Statement::Evaluate(Expr::call(
                Expr::Name(history.name.clone()).member(add),
                vec![record],
            )));
        }
        Ok(kept)
    }

    // The arrivals that happen at one place of the plan, each added to the list of its join: after
    // the step an input's edge leads to, or in the branch that is the input's place when no step is.
    fn arrive(&self, via: Option<graph::EdgeId>, place: &Address, at: &At) -> Result<Vec<Statement>, String> {
        let mut added = Vec::new();
        for join in joins(&self.plan.root.parts) {
            let Some(log) = self.log(join) else { continue };
            for (position, input) in join.inputs.iter().enumerate() {
                let stepped = (self.plan.steps().into_iter())
                    .any(|step| step.via == Some(input.edge) && step.address.within(&input.place));
                let here = match via {
                    Some(edge) => edge == input.edge && place.within(&input.place),
                    None => !stepped && *place == input.place,
                };
                if !here {
                    continue;
                }
                let mut own = at.clone();
                own.reader = place.clone();
                let value = match join.enabled.observe {
                    Observe::Result => match self.graph.edges[input.edge.0].target.vertex() {
                        Some(vertex) => match self.field(vertex, "output") {
                            Some(output) => self.read(output, &own, &mut Vec::new())?,
                            None => Expr::Null,
                        },
                        None => Expr::Null,
                    },
                    _ => match self.graph.edges[input.edge.0].wire.as_ref().map(|wire| wire.give) {
                        Some(value) => self.read(value, &own, &mut Vec::new())?,
                        None => Expr::Null,
                    },
                };
                let record = if log.bare {
                    value
                } else {
                    let mut record = vec![
                        ("input".to_owned(), Expr::number(position)),
                        ("edge".to_owned(), self.arrival_name(input)),
                        ("value".to_owned(), value),
                    ];
                    if let Some(key) = join.enabled.correlate {
                        record.push(("key".to_owned(), self.binding(key, &own, &mut Vec::new())?));
                    }
                    Expr::Object(record)
                };
                let add = if self.lang == ScorerLang::Python { "append" } else { "push" };
                added.push(Statement::Evaluate(Expr::call(
                    Expr::Name(log.name.clone()).member(add),
                    vec![record],
                )));
            }
        }
        Ok(added)
    }

    // the join of the plan a join unfolds into
    fn joined(&self, id: graph::JoinId) -> Option<&Join> {
        (joins(&self.plan.root.parts).into_iter()).find(|join| join.join == id)
    }

    // the join that leads to a step
    fn leads_to(&self, vertex: graph::VertexId) -> Option<&Join> {
        (joins(&self.plan.root.parts).into_iter())
            .find(|join| self.graph.joins[join.join.0].target == ElementId::Vertex(vertex))
    }

    // The branches an input of a join comes through that the join itself is not in, outermost
    // first, each as its split and its place among the branches. The input arrives when all are taken.
    fn passed(&self, join: &Join, input: &Input) -> Vec<(&Split, usize)> {
        let mut found: Vec<(&Split, usize)> = Vec::new();
        for split in splits(&self.plan.root.parts) {
            for (index, branch) in split.branches.iter().enumerate() {
                if input.place.within(&branch.address) && !join.address.within(&branch.address) {
                    found.push((split, index));
                }
            }
        }
        found.sort_by_key(|(split, _)| split.address.indexes().len());
        found
    }

    // whether an input of a join arrived, which is nothing to test when it always does
    fn arrived(&self, join: &Join, input: &Input, at: &At) -> Result<Option<Expr>, String> {
        let mut all: Option<Expr> = None;
        for (split, index) in self.passed(join, input) {
            if let Some(taken) = self.taken(split, index, at)? {
                all = Some(match all {
                    Some(all) => all.binary(BinOp::And, taken),
                    None => taken,
                });
            }
        }
        Ok(all)
    }

    // the name an arrival is known by: the name of its edge, or the place of the edge among all edges
    fn arrival_name(&self, input: &Input) -> Expr {
        match &self.graph.edges[input.edge.0].name {
            Some(name) => Expr::string(name),
            None => Expr::number(input.edge.0),
        }
    }

    // what a join observes on one input: the result of the step the edge leads to, or the value the edge carries
    fn observed(&self, join: &Join, input: &Input, at: &At) -> Result<Option<Expr>, String> {
        let mut own = at.clone();
        own.reader = join.address.clone();
        match join.enabled.observe {
            Observe::Result => {
                let Some(vertex) = self.graph.edges[input.edge.0].target.vertex() else {
                    return Ok(None);
                };
                (self.field(vertex, "output"))
                    .map(|output| self.read(output, &own, &mut Vec::new()))
                    .transpose()
            }
            _ => (self.graph.edges[input.edge.0].wire.as_ref().map(|wire| wire.give))
                .map(|value| self.read(value, &own, &mut Vec::new()))
                .transpose(),
        }
    }

    // the inputs of a join in the order their branches run
    fn arrival_order(&self, join: &Join) -> Vec<usize> {
        let mut order: Vec<_> = (0..join.inputs.len()).collect();
        order.sort_by_key(|&position| join.inputs[position].place.indexes());
        order
    }

    // Every time a join goes on, each with the arrivals it goes on with, worked out by the rule of the join.
    fn firings(&self, join: &Join, at: &At) -> Result<Expr, String> {
        let mut own = at.clone();
        own.reader = join.address.clone();
        // from the arrivals kept as they happened, by the rule of the join
        if let Some(log) = self.log(join) {
            let (rule, count, in_order) = match join.enabled.rule {
                Enabling::Each => ("each", Expr::Null, false),
                Enabling::First => ("discriminator", Expr::Null, false),
                Enabling::Count(count) => ("count", self.binding(count, &own, &mut Vec::new())?, false),
                Enabling::Fold { arrival, .. } => ("fold", Expr::Null, arrival),
                _ => ("every", Expr::Null, false),
            };
            return Ok(Expr::op(
                Op::Firings,
                vec![
                    Expr::string(rule),
                    Expr::Name(log.name.clone()),
                    Expr::number(join.inputs.len()),
                    count,
                    Expr::Bool(join.enabled.correlate.is_some()),
                    Expr::Bool(in_order),
                ],
            ));
        }
        let kind = match join.enabled.rule {
            Enabling::Each => "multimerge",
            Enabling::First => "discriminator",
            Enabling::Count(_) => "partial",
            Enabling::Fold { .. } => "reduce",
            _ => "synchronize",
        };
        let mut inputs = Vec::new();
        for input in &join.inputs {
            let value = self.observed(join, input, at)?;
            // a value read by name is the same wherever the join asks for it
            let shared = !matches!(join.enabled.observe, Observe::Result) || value.is_none();
            inputs.push(Expr::Object(vec![
                ("edge".into(), self.arrival_name(input)),
                ("arrived".into(), self.arrived(join, input, at)?.unwrap_or(Expr::Null)),
                ("value".into(), value.unwrap_or(Expr::Null)),
                ("shared".into(), Expr::Bool(shared)),
            ]));
        }
        let count = match join.enabled.rule {
            Enabling::Count(count) => self.binding(count, &own, &mut Vec::new())?,
            _ => Expr::Null,
        };
        Ok(Expr::op(
            Op::Emissions,
            vec![
                Expr::string(kind),
                Expr::Array(inputs),
                Expr::Array(self.arrival_order(join).into_iter().map(Expr::number).collect()),
                Expr::Null,
                Expr::Null,
                count,
            ],
        ))
    }

    // the arrivals the step a join leads to goes on with
    fn arrivals(&self, join: &Join, at: &At) -> Result<Expr, String> {
        // bare values kept as they arrived are records under the name of the one edge
        if let Some(log) = self.log(join).filter(|log| log.bare) {
            return Ok(Expr::Map {
                item: "arrival".into(),
                iterable: Box::new(Expr::Name(log.name.clone())),
                value: Box::new(Expr::Object(vec![
                    ("edge".into(), self.arrival_name(&join.inputs[0])),
                    ("value".into(), Expr::Name("arrival".into())),
                ])),
            });
        }
        // a join that goes on several times hands each firing its own
        if let Some((_, index)) = self.firings.iter().find(|(address, _)| *address == join.address) {
            return Ok(Expr::op(
                Op::Index,
                vec![self.held(Held::Firings(join.join), at)?, Expr::Name(index.clone())],
            ));
        }
        // one that goes on once and works its firings out hands on the one there is
        if matches!(join.enabled.rule, Enabling::Count(_)) || self.log(join).is_some() {
            return Ok(Expr::op(
                Op::Index,
                vec![self.held(Held::Firings(join.join), at)?, Expr::number(0)],
            ));
        }
        // one firing: every input as listed, or those that arrived in the order they arrive
        let positions: Vec<usize> = match join.enabled.rule {
            Enabling::Every => (0..join.inputs.len()).collect(),
            _ => self.arrival_order(join),
        };
        // an entry of a written list or object is taken when it is read, where statements are not in order
        let entry = |value: Expr| if at.direct { value } else { value.lazy() };
        let mut records = Vec::new();
        for position in positions {
            let input = &join.inputs[position];
            let value = self.observed(join, input, at)?.unwrap_or(Expr::Null);
            let record = Expr::Object(vec![
                ("edge".into(), entry(self.arrival_name(input))),
                ("value".into(), entry(value)),
            ]);
            records.push((self.arrived(join, input, at)?, record));
        }
        let single = |record: Expr| Expr::Array(vec![entry(record)]);
        let chosen = |condition: Expr, yes: Expr, no: Expr| Expr::Conditional {
            condition: Box::new(Expr::op(Op::Boolean, vec![condition])),
            yes: Box::new(yes),
            no: Box::new(no),
        };
        Ok(match join.enabled.rule {
            Enabling::First => {
                let mut value = Expr::Array(vec![]);
                for (condition, record) in records.into_iter().rev() {
                    value = match condition {
                        Some(condition) => chosen(condition, single(record), value),
                        None => single(record),
                    };
                }
                value
            }
            Enabling::Fold { .. } => Expr::Array(
                (records.into_iter())
                    .map(|(condition, record)| match condition {
                        Some(condition) => Expr::Spread(Box::new(Expr::op(
                            Op::Array,
                            vec![chosen(condition, single(record), Expr::Array(vec![]))],
                        ))),
                        None => entry(record),
                    })
                    .collect(),
            ),
            _ => Expr::Array(records.into_iter().map(|(_, record)| entry(record)).collect()),
        })
    }

    // the value a fold hands the step its join leads to: every arrival combined into one, from the value it starts with
    fn folded(&self, join: &Join, at: &At) -> Result<Expr, String> {
        let Enabling::Fold { initial, combine, .. } = join.enabled.rule else {
            return Err("context.accumulator requires a reduce join target".into());
        };
        let mut own = at.clone();
        own.reader = join.address.clone();
        // bare values are folded as they are, and the combine reads each as the value of its arrival
        let (items, within) = match self.log(join).filter(|log| log.bare) {
            Some(log) => {
                let mut within = own.clone();
                within.bare = Some(self.arrival_name(&join.inputs[0]));
                (Expr::Name(log.name.clone()), within)
            }
            None => (self.arrivals(join, at)?, own.clone()),
        };
        Ok(Expr::op(
            Op::Fold,
            vec![
                items,
                self.binding(initial, &own, &mut Vec::new())?,
                Expr::Lambda {
                    parameters: vec![code::Parameter::new("accumulator"), code::Parameter::new("arrival")],
                    value: Box::new(self.binding(combine, &within, &mut Vec::new())?),
                },
            ],
        ))
    }

    // A join, with what it leads to. One that goes on once at most runs what it leads to when its
    // rule is met. One that goes on for each arrival runs it once for each.
    fn join(&self, join: &Join, frame: usize, at: &At, moved: &[(usize, Held)]) -> Result<Operation, String> {
        let mut reads = HashSet::new();
        let mut provides = Vec::new();
        let body = self.held_by(&join.address, &join.parts, frame, at, moved, &mut reads, &mut provides)?;
        let run_if = |condition: Expr, body: Vec<Statement>| Statement::If {
            condition,
            then_body: body,
            else_body: Vec::new(),
        };
        let code = if let Some((_, index)) = self.firings.iter().find(|(address, _)| *address == join.address) {
            if !at.direct {
                return Err(ROUNDS_UNORDERED.into());
            }
            let count = Expr::op(Op::Len, vec![self.held(Held::Firings(join.join), at)?]);
            reads.extend(count.references());
            reads.remove(&Dependency::Variable(index.clone()));
            vec![Statement::ForRange {
                index: index.clone(),
                count,
                body,
            }]
        } else {
            match join.enabled.rule {
                // one arrival from every input, or nothing goes on and the run has failed
                Enabling::Every => {
                    let mut all: Option<Expr> = None;
                    for input in &join.inputs {
                        if let Some(arrived) = self.arrived(join, input, at)? {
                            all = Some(match all {
                                Some(all) => all.binary(BinOp::And, arrived),
                                None => arrived,
                            });
                        }
                    }
                    let mut code = Vec::new();
                    if let Some(all) = all {
                        reads.extend(all.references());
                        code.push(Statement::Evaluate(Expr::op(Op::RequireArrivals, vec![all])));
                    }
                    code.extend(body);
                    code
                }
                // the first arrival, when there is one
                Enabling::First => {
                    let mut any: Option<Expr> = None;
                    let mut always = false;
                    for input in &join.inputs {
                        match self.arrived(join, input, at)? {
                            Some(arrived) => {
                                any = Some(match any {
                                    Some(any) => any.binary(BinOp::Or, arrived),
                                    None => arrived,
                                });
                            }
                            None => always = true,
                        }
                    }
                    match any.filter(|_| !always) {
                        Some(any) => {
                            reads.extend(any.references());
                            vec![run_if(any, body)]
                        }
                        None => body,
                    }
                }
                // enough distinct inputs, or the run has failed
                Enabling::Count(_) => {
                    let met = Expr::op(Op::Len, vec![self.held(Held::Firings(join.join), at)?]);
                    reads.extend(met.references());
                    let met = Expr::op(Op::Num, vec![met]).binary(BinOp::Gt, Expr::op(Op::Num, vec![Expr::number(0)]));
                    vec![run_if(met, body)]
                }
                // a fold always goes on, with whatever arrived
                _ => body,
            }
        };
        // a join that goes on with fewer than all of its inputs goes on when that many are in
        let mut code = code;
        let enough = match join.enabled.rule {
            Enabling::First => Some(Expr::number(1)),
            Enabling::Count(count) => {
                let mut own = at.clone();
                own.reader = join.address.clone();
                Some(self.binding(count, &own, &mut Vec::new())?)
            }
            _ => None,
        };
        if let (Some(enough), Some(fork)) = (enough, self.gathers(join).filter(|_| at.direct)) {
            reads.extend(enough.references());
            reads.insert(Dependency::Variable(fork.to_owned()));
            code.insert(0, Self::told(fork, "wait", vec![enough]));
        }
        reads.retain(|read| !provides.contains(read));
        Ok(Operation {
            // nothing reads a join by name
            key: Dependency::Variable(format!("join {}", join.address)),
            provides,
            reads,
            code,
        })
    }

    // A split: each branch runs where its guards hold, or where the pick fell on it. A branch
    // with nothing to decide it runs as it is.

    fn split(&self, split: &Split, frame: usize, at: &At, moved: &[(usize, Held)]) -> Result<Operation, String> {
        let mut code = Vec::new();
        let mut reads = HashSet::new();
        let mut provides = Vec::new();
        // branches that run at once each begin where the split is, and what follows waits for them all
        let fork = self.fork(&split.address).filter(|_| at.direct);
        if let Some(fork) = fork {
            code.push(Statement::Variable(Variable::constant(
                fork,
                Expr::call(Expr::from("context").member("parallel"), vec![]),
            )));
            provides.push(Dependency::Variable(fork.to_owned()));
        }
        for (index, branch) in split.branches.iter().enumerate() {
            let condition = self.taken(split, index, at)?;
            let mut body = self.held_by(&branch.address, &branch.parts, frame, at, moved, &mut reads, &mut provides)?;
            // an input of a join that leads to no step here arrives when the branch is taken
            let arrived = self.arrive(None, &branch.address, at)?;
            reads.extend(code::references(&arrived));
            body.extend(arrived);
            for cycle in self.cycles.iter().filter(|cycle| branch.address.within(&cycle.address)) {
                for back in cycle.backs.iter().filter(|back| branch.edges.contains(&back.edge)) {
                    body.push(Statement::Variable(Variable::Assign {
                        name: back.flag(),
                        value: Expr::Bool(true),
                    }));
                }
            }
            if let Some(fork) = fork.filter(|_| !body.is_empty()) {
                body.push(Self::told(fork, "done", vec![]));
            }
            match condition {
                // a branch that leads to nothing here, such as one that loops back, has nothing to run
                Some(_) if body.is_empty() => {}
                Some(condition) => {
                    reads.extend(condition.references());
                    code.push(Statement::If {
                        condition,
                        then_body: body,
                        else_body: Vec::new(),
                    });
                }
                None => code.extend(body),
            }
        }
        // a join that goes on with fewer than all of them says how many to wait for
        let gathered = |join: &&Join| fork.is_some() && self.gathers(join) == fork;
        if let Some(fork) = fork.filter(|_| !joins(&self.plan.root.parts).iter().any(gathered)) {
            code.push(Self::told(fork, "wait", vec![]));
        }
        // what one branch reads of an earlier one is read inside the split
        reads.retain(|read| !provides.contains(read));
        Ok(Operation {
            // nothing reads a split by name
            key: Dependency::Variable(format!("split {}", split.address)),
            provides,
            reads,
            code,
        })
    }

    // the name the times of what runs at once at an address are kept under
    fn fork(&self, address: &Address) -> Option<&str> {
        (self.forks.iter())
            .find(|(known, _)| known == address)
            .map(|(_, name)| name.as_str())
    }

    // The branches a join waits on, when it goes on with fewer than all of its inputs and they
    // come through one split whose branches run at once.
    fn gathers(&self, join: &Join) -> Option<&str> {
        // a join that gathers from every iteration is outside what the iterations declare
        if !matches!(join.enabled.rule, Enabling::First | Enabling::Count(_)) || !join.rounds(self.plan).is_empty() {
            return None;
        }
        let mut through: Vec<&Address> = (join.inputs.iter())
            .filter_map(|input| self.passed(join, input).last().map(|(split, _)| &split.address))
            .collect();
        through.dedup();
        match through.as_slice() {
            [split] => self.fork(split),
            _ => None,
        }
    }

    // a call that tells what runs at once that a branch is done, or to wait
    fn told(fork: &str, what: &str, args: Vec<Expr>) -> Statement {
        Statement::Evaluate(Expr::call(Expr::from(fork).member(what), args))
    }

    // The values the splits a frame holds decide by, in the order of the plan: the guards of
    // each branch, and the pick of a weighted routing after the guards that make a branch eligible.
    fn decided(&self, frame: usize) -> Result<Vec<Held>, String> {
        Ok(self.splits(frame)?.into_iter().map(|(held, _)| held).collect())
    }

    // the same values, each with where its split is
    fn splits(&self, frame: usize) -> Result<Vec<(Held, Address)>, String> {
        fn gather(
            plan: &Plan,
            frames: &[Address],
            logged: &[graph::JoinId],
            parts: &[Part],
            found: &mut Vec<(Held, Address)>,
        ) -> Result<(), String> {
            for part in parts {
                let split = match part {
                    Part::Split(split) => split,
                    // how many iterations there are is decided where the instances start
                    Part::Instances(part) => {
                        let (Instancing::Cardinality(id) | Instancing::Collection(id)) = &part.how else {
                            return Err("these instances are not printed yet".into());
                        };
                        found.push((Held::Value(*id), part.address.clone()));
                        gather(plan, frames, logged, &part.parts, found)?;
                        continue;
                    }
                    // a join that counts its inputs or goes on several times works out its firings where it is
                    Part::Join(join) => {
                        if join.repeats(plan) || matches!(join.enabled.rule, Enabling::Count(_)) || logged.contains(&join.join)
                        {
                            found.push((Held::Firings(join.join), join.address.clone()));
                        }
                        gather(plan, frames, logged, &join.parts, found)?;
                        continue;
                    }
                    Part::Loop(part) => {
                        gather(plan, frames, logged, &part.parts, found)?;
                        continue;
                    }
                    // what a step with no frame holds belongs to the frame around it
                    Part::Step(step) if !frames.contains(&step.address) => {
                        gather(
                            plan,
                            frames,
                            logged,
                            step.inside.as_ref().map_or(&[], |inside| &inside.parts),
                            found,
                        )?;
                        continue;
                    }
                    _ => continue,
                };
                let at = |held: Held| (held, split.address.clone());
                match &split.routing {
                    Routing::All | Routing::Exited => {}
                    Routing::Where { conditions, .. } => {
                        found.extend(conditions.iter().flatten().map(|id| at(Held::Value(*id))));
                    }
                    Routing::OneOf(weights) => {
                        let ElementId::Split(split) = split.by else {
                            return Err("a weighted routing is drawn by a split of its own".into());
                        };
                        found.extend(weights.iter().flat_map(|weight| &weight.guard).map(|id| at(Held::Value(*id))));
                        found.push(at(Held::Pick(split)));
                    }
                    _ => return Err("this routing of a split is not printed yet".into()),
                }
                for branch in &split.branches {
                    gather(plan, frames, logged, &branch.parts, found)?;
                }
            }
            Ok(())
        }
        let mut found = Vec::new();
        let frames: Vec<Address> = self.frames.iter().map(|frame| frame.address.clone()).collect();
        // a join that keeps its arrivals works its firings out from them, unless it keeps the bare values
        let logged: Vec<graph::JoinId> = (self.logs.iter()).filter(|log| !log.bare).map(|log| log.join).collect();
        gather(self.plan, &frames, &logged, self.frames[frame].parts, &mut found)?;
        let mut once: Vec<(Held, Address)> = Vec::new();
        for (held, split) in found {
            if !once.iter().any(|(known, _)| *known == held) {
                once.push((held, split));
            }
        }
        Ok(once)
    }

    // The branch a weighted split takes: each branch by the weights its edges state, which count
    // for nothing where its guards do not hold.
    fn pick(&self, split: graph::SplitId, at: &At) -> Result<Expr, String> {
        let split = self
            .weighted(self.frames[0].parts, split)
            .ok_or("a weighted split is not in the plan")?;
        let Routing::OneOf(weights) = &split.routing else {
            return Err("a pick is drawn for a weighted routing".into());
        };
        let mut own = at.clone();
        own.reader = self.site_of(split.by);
        let mut branches = Vec::new();
        for weight in weights {
            let mut eligible = Expr::Bool(true);
            for condition in &weight.guard {
                eligible = Expr::op(Op::Boolean, vec![eligible])
                    .binary(BinOp::And, Expr::op(Op::Boolean, vec![self.held(*condition, at)?]));
            }
            if weight.weights.is_empty() {
                return Err("weighted branch needs weight".into());
            }
            let mut stated = Vec::new();
            for id in &weight.weights {
                stated.push(Expr::Conditional {
                    condition: Box::new(Expr::op(Op::Boolean, vec![eligible.clone()])),
                    yes: Box::new(self.binding(*id, &own, &mut Vec::new())?),
                    no: Box::new(Expr::number(0)),
                });
            }
            branches.push(Expr::Array(stated));
        }
        Ok(Expr::op(
            Op::SplitPick,
            vec![Expr::Array(branches), Expr::from(random_name(self.lang))],
        ))
    }

    // the split a weighted split unfolds into
    fn weighted<'p>(&self, parts: &'p [Part], id: graph::SplitId) -> Option<&'p Split> {
        parts.iter().find_map(|part| match part {
            Part::Step(step) => self.weighted(&step.inside.as_ref()?.parts, id),
            Part::Split(split) if split.by == ElementId::Split(id) => Some(split),
            Part::Split(split) => (split.branches.iter()).find_map(|branch| self.weighted(&branch.parts, id)),
            Part::Instances(part) => self.weighted(&part.parts, id),
            Part::Loop(part) => self.weighted(&part.parts, id),
            Part::Join(join) => self.weighted(&join.parts, id),
            _ => None,
        })
    }

    // A loop: the body runs, and runs again while a iteration traverses a back edge. A value carried
    // iteration the loop is one name, given what the entry edge carries before the loop and what a
    // back edge carries when a iteration goes on. Going on past the bound of a back edge is an error.
    fn looped(&self, part: &Loop, frame: usize, at: &At, moved: &[(usize, Held)]) -> Result<Operation, String> {
        if !at.direct {
            return Err(ROUNDS_UNORDERED.into());
        }
        let cycle = self
            .cycles
            .iter()
            .find(|cycle| cycle.address == part.address)
            .ok_or("a loop of the plan has no name")?;
        let mut own = at.clone();
        own.reader = part.address.clone();
        let mut reads = HashSet::new();
        let mut provides = Vec::new();
        let mut code = Vec::new();
        let carried: Vec<&Carried> = (self.carried.iter())
            .filter(|carried| carried.rounds == part.address)
            .collect();
        for carried in &carried {
            let mut entered = at.clone();
            entered.reader = self.site(carried.entry);
            let entry = self.binding(carried.entry, &entered, &mut Vec::new())?;
            reads.extend(entry.references());
            provides.push(Dependency::Variable(carried.name.clone()));
            code.push(Statement::Variable(Variable::Declare {
                name: carried.name.clone(),
                value: entry,
                mutable: true,
                annotation: None,
            }));
        }
        let mut body = self.held_by(&part.address, &part.parts, frame, at, moved, &mut reads, &mut provides)?;
        let kept = self.remember(&part.address, at)?;
        reads.extend(code::references(&kept));
        body.extend(kept);
        let mutable = |name: &str, value| {
            Statement::Variable(Variable::Declare {
                name: name.to_owned(),
                value,
                mutable: true,
                annotation: None,
            })
        };
        let assign = |name: &str, value| {
            Statement::Variable(Variable::Assign {
                name: Expr::Name(name.to_owned()),
                value,
            })
        };
        code.push(mutable(&cycle.again, Expr::Bool(false)));
        let failure = |message: &str| {
            Statement::Raise(Expr::New {
                class: if self.lang == ScorerLang::Python {
                    "ValueError"
                } else {
                    "Error"
                }
                .into(),
                args: vec![Expr::string(message)],
            })
        };
        // a back edge may be traversed as often as its bound says, and one without a bound not for ever
        let mut continuation = None::<Expr>;
        for (back, saved) in part.back.iter().zip(&cycle.backs) {
            let count = &saved.count;
            code.push(mutable(count, Expr::number(0)));
            let initial = if saved.captured {
                Expr::Array(vec![Expr::Bool(false)])
            } else {
                Expr::Bool(false)
            };
            body.insert(0, mutable(&saved.taken, initial));
            let (limit, message) = match back.bound {
                Some(bound) => (
                    Expr::op(Op::Count, vec![self.binding(bound, &own, &mut Vec::new())?]),
                    "cycle max_traversals exceeded",
                ),
                None => (Expr::number(9999), "graph execution budget exceeded (10000 traversals)"),
            };
            reads.extend(limit.references());
            let mut returned = vec![Statement::If {
                condition: Expr::Name(count.clone()).binary(BinOp::Ge, limit),
                then_body: vec![failure(message)],
                else_body: Vec::new(),
            }];
            for carried in &carried {
                for (_, value) in carried.back.iter().filter(|(edge, _)| *edge == back.edge) {
                    let sent = self.read(*value, &own, &mut Vec::new())?;
                    reads.extend(sent.references());
                    returned.push(assign(&carried.name, sent));
                }
            }
            returned.push(assign(count, Expr::Name(count.clone()).binary(BinOp::Add, Expr::number(1))));
            let taken = saved.flag();
            body.push(Statement::If {
                condition: taken.clone(),
                then_body: returned,
                else_body: Vec::new(),
            });
            continuation = Some(match continuation {
                Some(any) => any.binary(BinOp::Or, taken),
                None => taken,
            });
        }
        body.push(assign(&cycle.again, continuation.unwrap_or(Expr::Bool(false))));
        code.push(Statement::Repeat {
            condition: Expr::Name(cycle.again.clone()),
            body,
        });
        reads.retain(|read| !provides.contains(read));
        Ok(Operation {
            // nothing reads a loop by name
            key: Dependency::Variable(format!("loop {}", part.address)),
            provides,
            reads,
            code,
        })
    }

    // the instances whose iteration a part of the plan runs in, innermost, with the name its iterations are counted under
    fn round(&self, reader: &Address) -> Option<(&Instances, &str)> {
        (self.rounds.iter())
            .filter(|(part, _)| reader.within(&part.address))
            .max_by_key(|(part, _)| part.address.indexes().len())
            .map(|(part, index)| (*part, index.as_str()))
    }

    // how many iterations instances have
    fn count(&self, part: &Instances, at: &At) -> Result<Expr, String> {
        match &part.how {
            Instancing::Cardinality(id) => Ok(Expr::op(Op::Count, vec![self.held(*id, at)?])),
            Instancing::Collection(id) => Ok(Expr::op(Op::Len, vec![self.held(*id, at)?])),
            _ => Err("these instances are not printed yet".into()),
        }
    }

    // Instances: a loop over the iterations, with what one iteration does inside it. What belongs to a
    // iteration alone is declared in the iteration.
    fn instances(&self, part: &Instances, frame: usize, at: &At, moved: &[(usize, Held)]) -> Result<Operation, String> {
        if !at.direct {
            return Err(ROUNDS_UNORDERED.into());
        }
        let index = (self.rounds.iter())
            .find(|(known, _)| known.address == part.address)
            .map(|(_, index)| index.clone())
            .ok_or("instances of the plan have no name")?;
        let count = self.count(part, at)?;
        let mut reads = count.references();
        let mut provides = Vec::new();
        let mut body = self.held_by(&part.address, &part.parts, frame, at, moved, &mut reads, &mut provides)?;
        let kept = self.remember(&part.address, at)?;
        reads.extend(code::references(&kept));
        body.extend(kept);
        reads.retain(|read| !provides.contains(read) && *read != Dependency::Variable(index.clone()));
        // instances that overlap each begin when there is room, and what follows waits for them all
        let code = match (self.fork(&part.address), part.by) {
            (Some(fork), ElementId::Split(split)) => {
                let lanes = match at_once(self.graph, split) {
                    usize::MAX => vec![],
                    lanes => vec![Expr::number(lanes)],
                };
                body.push(Self::told(fork, "done", vec![]));
                provides.push(Dependency::Variable(fork.to_owned()));
                vec![
                    Statement::Variable(Variable::constant(
                        fork,
                        Expr::call(Expr::from("context").member("parallel"), lanes),
                    )),
                    Statement::ForRange { index, count, body },
                    Self::told(fork, "wait", vec![]),
                ]
            }
            _ => vec![Statement::ForRange { index, count, body }],
        };
        Ok(Operation {
            // nothing reads instances by name
            key: Dependency::Variable(format!("instances {}", part.address)),
            provides,
            reads,
            code,
        })
    }

    // A step that emits a span: a function that opens the span, does what the step does and hands
    // the span back, and the call that runs it inside the frame above.
    fn step(&self, frame: usize, held: &[Held], parent: usize, at: &At) -> Result<Operation, String> {
        let Frame {
            vertex, function, state, ..
        } = &self.frames[frame];
        let parent = &self.frames[parent].state;
        let mut within = at.clone();
        within.reader = self.frames[frame].address.clone();
        within.running.push(frame);
        let name = span_name(self.graph, *vertex)
            .ok()
            .ok_or("mocking span names must be constant strings")?;
        let kind = if self.frames[frame].scorer {
            EventKind::Scorer
        } else {
            span_kind(self.graph, *vertex).unwrap_or(EventKind::Task)
        }
        .as_str();
        let mut work = self.scope(frame, &self.placed(&Place::Frame(frame)), held, &within, false)?;
        if self.frames[frame].scorer {
            // a scorer scores the span it runs inside, with a reason when it gives one
            let score = self.field(*vertex, "score").ok_or("scorer needs a score field")?;
            let reason = match self.field(*vertex, "reason") {
                Some(reason) => self.binding(reason, &within, &mut Vec::new())?,
                None => Expr::Null,
            };
            work.push(Statement::Evaluate(Expr::op(
                Op::ScoreSpan,
                vec![
                    state.clone().into(),
                    parent.as_str().into(),
                    Expr::string(&name),
                    self.binding(score, &within, &mut Vec::new())?,
                    reason,
                    match self.field(*vertex, "evidence") {
                        Some(id) => self.binding(id, &within, &mut Vec::new())?,
                        None => Expr::Null,
                    },
                ],
            )));
        }
        work.push(Statement::Return(state.clone().into()));
        let mut runs = code::Function::new(function, vec![]);
        if self.lang == ScorerLang::Typescript {
            runs.returns = Some("Span".into());
        }
        runs.declare(state, scope_expr(&name, kind, parent.as_str().into()))?;
        if at.direct {
            runs.body.push(Statement::TraceScope {
                scope: state.clone().into(),
                body: work,
            });
        } else {
            runs.body.extend(work);
        }
        let call = Expr::call(function.clone(), vec![]);
        let mut code = vec![Statement::Function(runs)];
        let target = Expr::from(parent.as_str()).member("children").index(Expr::string(state));
        let assign = |target: Expr, value: Expr| Statement::Variable(Variable::Assign { name: target, value });
        if at.direct {
            code.push(Statement::Variable(Variable::constant(state, call)));
            code.push(assign(target, state.clone().into()));
        } else {
            code.push(assign(target, call.lazy()));
        }
        let key = Dependency::Child(parent.clone(), state.clone());
        let mut reads = code::references(&code);
        reads.remove(&key);
        Ok(Operation {
            key,
            provides: Vec::new(),
            reads,
            code,
        })
    }
}

impl From<BindingId> for Held {
    fn from(id: BindingId) -> Self {
        Self::Value(id)
    }
}

// what a read of a binding is
enum Read {
    // a value declared under a name of its own
    Held,
    // a value written where it is read, such as a property
    Written,
    // a value computed where it is read
    Computed,
    // a field the span of a step carries
    Field(graph::VertexId),
}

// a binding that only reads another is that other
// the name a span or a system states
fn bounds(ranges: time::Windows) -> Expr {
    Expr::Array(
        ranges
            .into_iter()
            .map(|range| {
                let mut pair = vec![Expr::Number(range.start().as_nanos().to_string())];
                if *range.end() != std::time::Duration::MAX {
                    pair.push(Expr::Number(range.end().as_nanos().to_string()));
                }
                Expr::Array(pair)
            })
            .collect(),
    )
}
fn condition(graph: &graph::Model, test: time::Condition) -> Expr {
    match test {
        time::Condition::Clock(id, ranges) => Expr::Object(vec![
            ("clock".into(), Expr::string(graph.label(id))),
            ("ranges".into(), bounds(ranges)),
        ]),
        time::Condition::Difference(left, right, ranges) => Expr::Object(vec![
            ("clock".into(), Expr::string(graph.label(left))),
            ("minus".into(), Expr::string(graph.label(right))),
            ("ranges".into(), bounds(ranges)),
        ]),
        time::Condition::Constant(value) => Expr::Object(vec![("constant".into(), Expr::Bool(value))]),
        time::Condition::Not(inner) => Expr::Object(vec![("negate".into(), condition(graph, *inner))]),
        time::Condition::Either(left, right) => Expr::Object(vec![(
            "either".into(),
            Expr::Array(vec![condition(graph, *left), condition(graph, *right)]),
        )]),
    }
}

fn named(graph: &graph::Model, vertex: graph::VertexId) -> Result<String, String> {
    span_name(graph, vertex).map_err(|_| "a tool and its system each state a `name`".to_owned())
}

fn resolved<'a>(graph: &'a graph::Model, mut value: &'a Value) -> &'a Value {
    for _ in 0..=graph.bindings.len() {
        let Value::BindingRef(id, _) = value else {
            return value;
        };
        value = &graph.bindings[id.0].value;
    }
    value
}

// a float as both languages write it, which TypeScript marks so that 3.0 is not taken for 3
fn float(value: f64, lang: ScorerLang) -> Expr {
    let value = Expr::Number(format!("{value:?}"));
    if lang == ScorerLang::Typescript {
        Expr::op(Op::Float, vec![value])
    } else {
        value
    }
}

// whether something written out is null, when it is written out
fn written(value: &Expr) -> Option<bool> {
    match value {
        Expr::Null => Some(true),
        Expr::Object(_) | Expr::Array(_) | Expr::String(_) | Expr::Number(_) | Expr::Bool(_) => Some(false),
        Expr::Call { function, args, .. }
            if matches!(&**function, Expr::Op(Op::Float)) && matches!(args.as_slice(), [Expr::Number(_)]) =>
        {
            Some(false)
        }
        _ => None,
    }
}
