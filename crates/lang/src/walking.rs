//! Walking a model: the plan, and the stage that unfolds a model into one.
//!
//! A model is a graph, and a graph says what may follow what without saying what
//! happens in which order. [`unfold`] starts at a root a provider names, follows the
//! edges of the control flow graph, and lays the model out as a [`Plan`]: a tree of
//! five sorts of [`Part`]. Every kind unfolds into those five, and unfold never asks
//! what kind an element is. It asks the kind, through the [traits](crate::traits).
//!
//! ```text
//! step        one element, to be arrived at
//! scope       the inside of something, holding a sub-plan
//! choice      a described routing: all, where, or one of
//! repeat      a sub-plan done several times, or a loop back with its limit
//! gate        a join: waits on named places in the plan, by its enabled rule
//! ```
//!
//! A plan is finite. A loop is marked and never unrolled.
use crate::diag::{Diag, DiagPhase, Diags, SrcRange};
use crate::model::{
    Array, ArrayElem, BinOp, BindingId, EdgeId, ElementId, FieldType, ForkId, Func, JunctionId, KindDef, KindParts, Model,
    NodeId, Number, Part as Piece, Range, Template, UnaryOp, Value,
};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::sync::Arc;

/// One element a kind is asked about, with read access to the model it is in.
///
/// A trait method that describes an element receives one. It reads the element, its
/// properties and its neighbors, and changes nothing.
#[derive(Debug, Clone)]
pub struct Site<'a> {
    model: &'a Model,
    element: ElementId,
    // the kind whose answer is being given, which a default climbs from
    answering: KindDef,
}

impl<'a> Site<'a> {
    /// The site of one element of a model.
    pub fn new(model: &'a Model, element: ElementId) -> Self {
        Self {
            model,
            element,
            answering: model.kind_of(element),
        }
    }

    /// The element asked about.
    pub fn element(&self) -> ElementId {
        self.element
    }

    /// The model the element is in.
    pub fn model(&self) -> &'a Model {
        self.model
    }

    /// The kind of the element asked about.
    pub fn kind(&self) -> KindDef {
        self.model.kind_of(self.element)
    }

    /// The same view of another element, such as an end of an edge.
    pub fn at(&self, element: ElementId) -> Site<'a> {
        Site::new(self.model, element)
    }

    /// A property of the element as written.
    pub fn property(&self, name: &str) -> Option<BindingId> {
        properties(self.model, self.element)
            .iter()
            .copied()
            .find(|id| self.model.bindings[id.0].path == [name])
    }

    /// The value of a property of the element, read through any reference to another field.
    pub fn value(&self, name: &str) -> Option<&'a Value> {
        let mut value = &self.model.bindings[self.property(name)?.0].value;
        while let Value::BindingRef(id, _) = value {
            value = &self.model.bindings[id.0].value;
        }
        Some(value)
    }

    // The answer of the nearest kind above the one answering that answers a trait
    // with an object of its own, and the site to ask it with.
    pub(crate) fn above<T: ?Sized>(&self, slot: impl Fn(&KindParts) -> &Option<Arc<T>>) -> Option<(Arc<T>, Site<'a>)> {
        let own = slot(self.answering.parts()).as_ref();
        let mut kind = self.answering.base();
        while let Some(found) = kind {
            match slot(found.parts()) {
                Some(answer) if !own.is_some_and(|own| Arc::ptr_eq(own, answer)) => {
                    let site = Site {
                        model: self.model,
                        element: self.element,
                        answering: found.clone(),
                    };
                    return Some((answer.clone(), site));
                }
                _ => kind = found.base(),
            }
        }
        None
    }
}

fn properties(model: &Model, element: ElementId) -> &[BindingId] {
    match element {
        ElementId::Node(id) => &model.nodes[id.0].props,
        ElementId::Edge(id) => &model.edges[id.0].props,
        ElementId::Fork(id) => &model.forks[id.0].props,
        ElementId::Junction(id) => &model.junctions[id.0].props,
    }
}

fn range(model: &Model, element: ElementId) -> SrcRange {
    match element {
        ElementId::Node(id) => model.nodes[id.0].range,
        ElementId::Edge(id) => model.edges[id.0].range,
        ElementId::Fork(id) => model.forks[id.0].range,
        ElementId::Junction(id) => model.junctions[id.0].range,
    }
}

/// What traversing an edge of the control flow graph does.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Traversal {
    /// Control goes on to an endpoint.
    Forward {
        /// The endpoint arrived at.
        to: ElementId,
        /// The condition the traversal needs, when it has one.
        when: Option<BindingId>,
    },
    /// Control returns to an endpoint that led here, which starts another round of a loop.
    Back {
        /// The endpoint returned to, the head of the loop.
        to: ElementId,
        /// The condition the traversal needs, when it has one.
        when: Option<BindingId>,
        /// The most times the edge may be traversed, when it says.
        limit: Option<BindingId>,
    },
}

/// Which end of a call edge runs inside the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Nesting {
    /// The target runs inside the source.
    Inside,
}

/// Which branches of a split are taken. Entries are in branch order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Routing {
    /// Every branch.
    All,
    /// Every branch whose conditions all hold. A branch with none is always taken.
    Where {
        /// The conditions of each branch.
        conditions: Vec<Vec<BindingId>>,
        /// Whether at most one branch can be taken.
        disjoint: bool,
    },
    /// One branch, drawn by weight among those whose conditions hold.
    OneOf(Vec<Weight>),
}

/// The weight of one branch of a split that takes one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Weight {
    /// The weight each edge of the branch states. They agree.
    pub weights: Vec<BindingId>,
    /// The conditions the branch needs to be eligible.
    pub when: Vec<BindingId>,
}

/// How many times a sub-plan is done.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rounds {
    /// A number of times, read where the rounds start.
    Count(BindingId),
    /// Once for each item of an array, read where the rounds start.
    Items(BindingId),
    /// Once, and again each time one of these edges loops back.
    Loop(Vec<Back>),
}

/// An edge that loops back to the head of a loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Back {
    /// The edge.
    pub edge: EdgeId,
    /// The most times it may be traversed, when it says.
    pub limit: Option<BindingId>,
}

/// When a join goes on, and what it groups and observes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enabled {
    /// The rule that says the join has seen enough.
    pub rule: Enabling,
    /// The key that groups arrivals, when the join has one. Arrivals with one key are judged together.
    pub correlate: Option<BindingId>,
    /// What counts as an arrival on an input.
    pub observe: Observe,
}

/// The rule by which a join has seen enough of its inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Enabling {
    /// One arrival from every input, each time there is one of each.
    Every,
    /// Each arrival by itself.
    Each,
    /// The first arrival, once.
    First,
    /// Arrivals from a number of distinct inputs, once.
    Count(BindingId),
    /// Every arrival there is, folded into one value, once.
    Fold {
        /// The value the fold starts from.
        initial: BindingId,
        /// The expression that combines the value so far with one arrival.
        combine: BindingId,
        /// Whether arrivals are folded in the order they arrive, and not in the order of the inputs.
        arrival: bool,
    },
}

/// What counts as an arrival on an input of a join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Observe {
    /// The input edge is traversed.
    Arrival,
    /// What the input edge leads to has finished.
    Result,
}

/// What control arriving at an endpoint does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Arrival {
    /// The element runs. This is a node.
    Runs,
    /// The element is traversed. This is an edge.
    Traversed,
    /// The arrival counts as one input. This is a split or a join.
    Counted,
}

/// What an edge of the data flow graph carries, and the field that takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carry {
    /// The value carried, when the edge states one.
    pub value: Option<BindingId>,
    /// The field of the target that takes the value, when the edge names one.
    pub into: Option<BindingId>,
    /// Whether the edge loops back, so that it carries a value into the next round of a loop.
    pub back: bool,
}

// the language's answer for arriving at an endpoint
pub(crate) fn arrive(site: &Site<'_>) -> Arrival {
    match site.element() {
        ElementId::Node(_) => Arrival::Runs,
        ElementId::Edge(_) => Arrival::Traversed,
        ElementId::Fork(_) | ElementId::Junction(_) => Arrival::Counted,
    }
}

// the language's answer for an edge of the data flow graph
pub(crate) fn carry(site: &Site<'_>) -> Carry {
    let into = (site.property("into")).and_then(|id| match site.model().bindings[id.0].value {
        Value::FieldRef(field) => Some(field),
        _ => None,
    });
    Carry {
        value: site.property("value"),
        into,
        back: matches!(site.element(), ElementId::Edge(id) if site.model().edges[id.0].cycle),
    }
}

// the language's answer for an edge of the control flow graph
pub(crate) fn traverse(site: &Site<'_>) -> Traversal {
    let ElementId::Edge(id) = site.element() else {
        unreachable!("only an edge is traversed")
    };
    let edge = &site.model().edges[id.0];
    let when = site.property("when");
    if edge.cycle {
        Traversal::Back {
            to: edge.target,
            when,
            limit: site.property("max_traversals"),
        }
    } else {
        Traversal::Forward { to: edge.target, when }
    }
}

// the conditions each branch of a split states
pub(crate) fn conditions(site: &Site<'_>) -> Vec<Vec<BindingId>> {
    let ElementId::Fork(id) = site.element() else {
        return Vec::new();
    };
    (site.model().forks[id.0].branches.iter())
        .map(|branch| {
            (branch.iter())
                .filter_map(|edge| site.at(ElementId::Edge(*edge)).property("when"))
                .collect()
        })
        .collect()
}

// the language's answer for a split: every branch whose conditions hold
pub(crate) fn route(site: &Site<'_>) -> Routing {
    Routing::Where {
        conditions: conditions(site),
        disjoint: false,
    }
}

// what a join groups and observes, which every rule shares
pub(crate) fn enabled_by(site: &Site<'_>, rule: Enabling) -> Enabled {
    Enabled {
        rule,
        correlate: site.property("correlate"),
        observe: match site.value("observe") {
            Some(Value::Str(observe)) if observe == "result" => Observe::Result,
            _ => Observe::Arrival,
        },
    }
}

// the language's answer for a join: one arrival from every input
pub(crate) fn enabled(site: &Site<'_>) -> Enabled {
    enabled_by(site, Enabling::Every)
}

/// The position of a part in a plan: the child indexes that lead to it from the root.
///
/// A child of a scope, a repeat or a gate is one of its parts. A child of a step is a
/// part of its inside. A child of a choice is a branch, and a child of a branch is one
/// of its parts.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Address(Vec<usize>);

impl Address {
    /// The address of the root.
    pub fn root() -> Self {
        Self(Vec::new())
    }

    /// The address of a child.
    pub fn child(&self, index: usize) -> Self {
        let mut indexes = self.0.clone();
        indexes.push(index);
        Self(indexes)
    }

    /// The child indexes, from the root.
    pub fn indexes(&self) -> &[usize] {
        &self.0
    }

    /// Whether this is `other` or lies inside it.
    pub fn within(&self, other: &Address) -> bool {
        self.0.starts_with(&other.0)
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (position, index) in self.0.iter().enumerate() {
            if position > 0 {
                f.write_char('.')?;
            }
            write!(f, "{index}")?;
        }
        Ok(())
    }
}

/// A model laid out from one root as a tree of parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// What the root holds.
    pub root: Scope,
}

/// One part of a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Part {
    /// One element, to be arrived at.
    Step(Step),
    /// The inside of something, holding a sub-plan.
    Scope(Scope),
    /// A described routing among branches.
    Choice(Choice),
    /// A sub-plan done several times.
    Repeat(Repeat),
    /// A join, with what it leads to.
    Gate(Gate),
}

impl Part {
    /// Where the part is in its plan.
    pub fn address(&self) -> &Address {
        match self {
            Self::Step(step) => &step.address,
            Self::Scope(scope) => &scope.address,
            Self::Choice(choice) => &choice.address,
            Self::Repeat(repeat) => &repeat.address,
            Self::Gate(gate) => &gate.address,
        }
    }
}

/// The inside of an element: the root of a plan, or what a step holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Where the scope is. The inside of a step has the address of its step.
    pub address: Address,
    /// The element whose inside this is.
    pub holder: ElementId,
    /// What is done inside, in order.
    pub parts: Vec<Part>,
}

/// One element, to be arrived at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Where the step is.
    pub address: Address,
    /// The element arrived at.
    pub element: ElementId,
    /// The edge of the control flow graph that leads here, or nothing for the target of a join.
    pub via: Option<EdgeId>,
    /// The edges of the data flow graph that point here.
    pub takes: Vec<EdgeId>,
    /// What runs inside the step: the targets of the call edges that leave it.
    pub inside: Option<Scope>,
}

/// A routing among branches, as the split describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// Where the choice is.
    pub address: Address,
    /// The split, or the step when the choice is over an edge the step states by itself.
    pub by: ElementId,
    /// Which branches are taken.
    pub routing: Routing,
    /// The branches, in the order written.
    pub branches: Vec<Branch>,
}

/// One branch of a choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// Where the branch is: the address of its choice and its position.
    pub address: Address,
    /// The edges of the branch.
    pub edges: Vec<EdgeId>,
    /// What the branch leads to. A branch that loops back leads to nothing here.
    pub parts: Vec<Part>,
}

/// A sub-plan done several times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repeat {
    /// Where the repeat is.
    pub address: Address,
    /// The split that takes its branches several times, or the head of a loop.
    pub by: ElementId,
    /// How many times.
    pub rounds: Rounds,
    /// What one round does.
    pub parts: Vec<Part>,
}

/// A join, with what it leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    /// Where the gate is.
    pub address: Address,
    /// The join.
    pub join: JunctionId,
    /// When the join goes on.
    pub enabled: Enabled,
    /// The inputs the join waits on, in the order it lists them.
    pub inputs: Vec<Input>,
    /// What runs each time the join goes on: its target and what the target leads to.
    pub parts: Vec<Part>,
}

/// One input of a gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// The edge the join lists.
    pub edge: EdgeId,
    /// Where the edge is traversed: a branch that has it, or the step it leads to.
    pub place: Address,
}

impl Gate {
    /// The repeats that an input sits in and the gate does not, outermost first.
    ///
    /// A gate with one gathers arrivals from every round.
    pub fn rounds<'p>(&self, plan: &'p Plan) -> Vec<&'p Repeat> {
        let mut found: Vec<&Repeat> = Vec::new();
        for input in &self.inputs {
            let mut parts = &plan.root.parts;
            let mut at = Address::root();
            let mut indexes = input.place.indexes().iter();
            while let Some(index) = indexes.next() {
                at = at.child(*index);
                let Some(part) = parts.get(*index) else { break };
                parts = match part {
                    Part::Step(step) => match &step.inside {
                        Some(inside) => &inside.parts,
                        None => break,
                    },
                    Part::Scope(scope) => &scope.parts,
                    Part::Repeat(repeat) => {
                        if !self.address.within(&at) && !found.iter().any(|known| known.address == at) {
                            found.push(repeat);
                        }
                        &repeat.parts
                    }
                    Part::Gate(gate) => &gate.parts,
                    Part::Choice(choice) => {
                        let Some(branch) = indexes.next().and_then(|index| {
                            at = at.child(*index);
                            choice.branches.get(*index)
                        }) else {
                            break;
                        };
                        &branch.parts
                    }
                };
            }
        }
        found.sort_by(|left, right| left.address.cmp(&right.address));
        found
    }

    /// Whether the join can go on more than once where it sits.
    ///
    /// It can when each arrival goes on by itself, and when it gathers arrivals from
    /// several rounds and does not fold them all into one value.
    pub fn repeats(&self, plan: &Plan) -> bool {
        match self.enabled.rule {
            Enabling::Each => true,
            Enabling::Fold { .. } => self.enabled.correlate.is_some() && !self.rounds(plan).is_empty(),
            _ => !self.rounds(plan).is_empty(),
        }
    }
}

impl Plan {
    /// Every step of the plan, in order.
    pub fn steps(&self) -> Vec<&Step> {
        fn gather<'p>(parts: &'p [Part], found: &mut Vec<&'p Step>) {
            for part in parts {
                match part {
                    Part::Step(step) => {
                        found.push(step);
                        if let Some(inside) = &step.inside {
                            gather(&inside.parts, found);
                        }
                    }
                    Part::Scope(scope) => gather(&scope.parts, found),
                    Part::Choice(choice) => choice.branches.iter().for_each(|branch| gather(&branch.parts, found)),
                    Part::Repeat(repeat) => gather(&repeat.parts, found),
                    Part::Gate(gate) => gather(&gate.parts, found),
                }
            }
        }
        let mut found = Vec::new();
        gather(&self.root.parts, &mut found);
        found
    }

    /// The plan as indented text, one part to a line, for reading and for tests.
    ///
    /// An element is shown by its name, or by its kind when it has none.
    pub fn outline(&self, model: &Model) -> String {
        fn named(model: &Model, element: ElementId) -> String {
            let (name, kind) = match element {
                ElementId::Node(id) => (model.nodes[id.0].name.as_ref(), &model.nodes[id.0].kind),
                ElementId::Edge(id) => (model.edges[id.0].name.as_ref(), &model.edges[id.0].kind),
                ElementId::Fork(id) => (model.forks[id.0].name.as_ref(), &model.forks[id.0].kind),
                ElementId::Junction(id) => (None, &model.junctions[id.0].kind),
            };
            name.cloned().unwrap_or_else(|| format!(":{kind}"))
        }
        fn edges(model: &Model, edges: &[EdgeId]) -> String {
            let names: Vec<_> = (edges.iter()).map(|edge| named(model, ElementId::Edge(*edge))).collect();
            names.join(", ")
        }
        fn write(model: &Model, parts: &[Part], depth: usize, out: &mut String) {
            let indent = "  ".repeat(depth);
            for part in parts {
                match part {
                    Part::Step(step) => {
                        let _ = writeln!(out, "{indent}step {}", named(model, step.element));
                        if let Some(inside) = &step.inside {
                            write(model, &inside.parts, depth + 1, out);
                        }
                    }
                    Part::Scope(scope) => {
                        let _ = writeln!(out, "{indent}scope {}", named(model, scope.holder));
                        write(model, &scope.parts, depth + 1, out);
                    }
                    Part::Choice(choice) => {
                        let routing = match &choice.routing {
                            Routing::All => "all",
                            Routing::Where { disjoint: true, .. } => "one where",
                            Routing::Where { .. } => "where",
                            Routing::OneOf(_) => "one of",
                        };
                        let _ = writeln!(out, "{indent}choice {} {routing}", named(model, choice.by));
                        for branch in &choice.branches {
                            let _ = writeln!(out, "{indent}  branch {}", edges(model, &branch.edges));
                            write(model, &branch.parts, depth + 2, out);
                        }
                    }
                    Part::Repeat(repeat) => {
                        let rounds = match &repeat.rounds {
                            Rounds::Count(_) => "count".to_owned(),
                            Rounds::Items(_) => "items".to_owned(),
                            Rounds::Loop(backs) => {
                                let backs: Vec<_> = backs.iter().map(|back| back.edge).collect();
                                format!("loop {}", edges(model, &backs))
                            }
                        };
                        let _ = writeln!(out, "{indent}repeat {} {rounds}", named(model, repeat.by));
                        write(model, &repeat.parts, depth + 1, out);
                    }
                    Part::Gate(gate) => {
                        let rule = match gate.enabled.rule {
                            Enabling::Every => "every",
                            Enabling::Each => "each",
                            Enabling::First => "first",
                            Enabling::Count(_) => "count",
                            Enabling::Fold { .. } => "fold",
                        };
                        let inputs: Vec<_> = (gate.inputs.iter())
                            .map(|input| format!("{}@{}", named(model, ElementId::Edge(input.edge)), input.place))
                            .collect();
                        let _ = writeln!(
                            out,
                            "{indent}gate {} {rule} [{}]",
                            named(model, ElementId::Junction(gate.join)),
                            inputs.join(", ")
                        );
                        write(model, &gate.parts, depth + 1, out);
                    }
                }
            }
        }
        let mut out = format!("scope {}\n", named(model, self.root.holder));
        write(model, &self.root.parts, 1, &mut out);
        out
    }
}

/// Lays a model out from a root as a plan.
///
/// The root is the element whose inside the plan is. The edges of the control flow
/// graph that leave it are the entries, and the root is not a step itself. Unfold
/// follows control from there and keeps the order things were written in. A split
/// becomes a choice, a join becomes a gate, the target of a call edge goes inside
/// its source, and a loop is marked and not unrolled, so the plan is finite. A step
/// that control reaches by two routes with no join appears at two addresses.
///
/// The model has passed compilation, so each kind's check has already run. A
/// failure is a diagnostic at the element it concerns: a forward edge that returns
/// to a step it came through, a loop-back to a step that does not lead to it, or a
/// split whose branches go both inside their source and after it.
pub fn unfold(model: &Model, root: ElementId) -> Result<Plan, Diags> {
    let Some(node) = root.node() else {
        return Err(fail(range(model, root), "a plan starts from a node"));
    };
    let mut unfolder = Unfolder { model, open: Vec::new() };
    unfolder.open.push(Open { node, backs: Vec::new() });
    let left = unfolder.leave(node)?;
    let backs = unfolder.open.pop().map(|open| open.backs).unwrap_or_default();
    let mut parts = left.inside;
    parts.extend(left.after);
    if !backs.is_empty() {
        parts = vec![Part::Repeat(Repeat {
            address: Address::root(),
            by: root,
            rounds: Rounds::Loop(backs),
            parts,
        })];
    }
    let mut plan = Plan {
        root: Scope {
            address: Address::root(),
            holder: root,
            parts,
        },
    };
    address(&mut plan.root.parts, &Address::root());
    place(model, &mut plan.root.parts)?;
    Ok(plan)
}

fn fail(range: SrcRange, what: impl Into<String>) -> Diags {
    vec![Diag {
        when: DiagPhase::Validation,
        what: what.into(),
        r#where: range,
    }]
}

// a step that control has arrived at and not yet left
struct Open {
    node: NodeId,
    // the edges found so far that loop back to it
    backs: Vec<Back>,
}

// what leaving a step gives: what runs inside it, what follows it, and what was reached on the way
#[derive(Default)]
struct Left {
    inside: Vec<Part>,
    after: Vec<Part>,
    reached: Reached,
}

// the steps and joins a part of the plan covers
#[derive(Default)]
struct Reached {
    nodes: BTreeSet<NodeId>,
    joins: BTreeSet<JunctionId>,
}

impl Reached {
    fn extend(&mut self, other: Reached) {
        self.nodes.extend(other.nodes);
        self.joins.extend(other.joins);
    }
}

// one way out of a step: an edge it states by itself, or a split
enum Way {
    Edge(EdgeId),
    Split(ForkId),
}

struct Unfolder<'a> {
    model: &'a Model,
    open: Vec<Open>,
}

impl Unfolder<'_> {
    fn site(&self, element: ElementId) -> Site<'_> {
        Site::new(self.model, element)
    }

    // what traversing an edge does, or nothing for an edge outside the control flow graph
    fn traversal(&self, edge: EdgeId) -> Option<Traversal> {
        let element = ElementId::Edge(edge);
        let kind = self.model.kind_of(element);
        Some(kind.control()?.traverse(&self.site(element)))
    }

    fn nests(&self, edge: EdgeId) -> bool {
        let element = ElementId::Edge(edge);
        let kind = self.model.kind_of(element);
        (kind.call()).is_some_and(|call| call.nest(&self.site(element)) == Nesting::Inside)
    }

    // the parts for arriving at an endpoint, and what they cover
    fn arrive(&mut self, to: ElementId, via: Option<EdgeId>) -> Result<(Vec<Part>, Reached), Diags> {
        let at = via.map_or(range(self.model, to), |edge| self.model.edges[edge.0].range);
        let Some(node) = to.node() else {
            return Err(fail(at, "control arrives at a node"));
        };
        if self.open.iter().any(|open| open.node == node) {
            return Err(fail(
                at,
                "this returns to a step it came through, which only a loop-back edge can do",
            ));
        }
        self.open.push(Open { node, backs: Vec::new() });
        let left = self.leave(node);
        let backs = self.open.pop().map(|open| open.backs).unwrap_or_default();
        let left = left?;
        let takes = (self.model.edges.iter().enumerate())
            .filter(|(index, edge)| edge.target == to && self.model.kind_of(ElementId::Edge(EdgeId(*index))).data().is_some())
            .map(|(index, _)| EdgeId(index))
            .collect();
        let step = Step {
            address: Address::root(),
            element: to,
            via,
            takes,
            inside: (!left.inside.is_empty()).then_some(Scope {
                address: Address::root(),
                holder: to,
                parts: left.inside,
            }),
        };
        let mut parts = vec![Part::Step(step)];
        parts.extend(left.after);
        if !backs.is_empty() {
            parts = vec![Part::Repeat(Repeat {
                address: Address::root(),
                by: to,
                rounds: Rounds::Loop(backs),
                parts,
            })];
        }
        let mut reached = left.reached;
        reached.nodes.insert(node);
        Ok((parts, reached))
    }

    // notes an edge that loops back to a step still open
    fn back(&mut self, edge: EdgeId, to: ElementId, limit: Option<BindingId>) -> Result<(), Diags> {
        let head = to.node().and_then(|node| self.open.iter_mut().find(|open| open.node == node));
        let Some(head) = head else {
            return Err(fail(
                self.model.edges[edge.0].range,
                "a loop-back returns to a step that leads to it",
            ));
        };
        head.backs.push(Back { edge, limit });
        Ok(())
    }

    // everything that leaves a step, in the order written
    fn leave(&mut self, node: NodeId) -> Result<Left, Diags> {
        let from = ElementId::Node(node);
        let mut ways: Vec<(usize, Way)> = Vec::new();
        for (index, edge) in self.model.edges.iter().enumerate() {
            if edge.source == from && edge.fork.is_none() {
                ways.push((index, Way::Edge(EdgeId(index))));
            }
        }
        for (index, fork) in self.model.forks.iter().enumerate() {
            if fork.source == from {
                let first = fork.branches.iter().flatten().map(|edge| edge.0).min();
                ways.push((first.unwrap_or(usize::MAX), Way::Split(ForkId(index))));
            }
        }
        ways.sort_by_key(|(position, _)| *position);
        let mut left = Left::default();
        for (_, way) in ways {
            match way {
                Way::Edge(edge) => self.edge(from, edge, &mut left)?,
                Way::Split(fork) => self.split(fork, &mut left)?,
            }
        }
        left.reached.nodes.insert(node);
        // a join goes after the innermost step that leads to all of its inputs
        loop {
            let ready = (self.model.junctions.iter().enumerate()).find(|(index, junction)| {
                !left.reached.joins.contains(&JunctionId(*index))
                    && !junction.inputs.is_empty()
                    && (junction.inputs.iter()).all(|input| {
                        (self.model.edges[input.0].source.node()).is_some_and(|source| left.reached.nodes.contains(&source))
                    })
            });
            let Some((index, _)) = ready else { break };
            self.join(JunctionId(index), &mut left)?;
        }
        Ok(left)
    }

    // an edge a step states by itself
    fn edge(&mut self, from: ElementId, edge: EdgeId, left: &mut Left) -> Result<(), Diags> {
        let Some(traversal) = self.traversal(edge) else {
            return Ok(());
        };
        let guarded = |when: Option<BindingId>, parts: Vec<Part>| {
            Part::Choice(Choice {
                address: Address::root(),
                by: from,
                routing: match when {
                    Some(when) => Routing::Where {
                        conditions: vec![vec![when]],
                        disjoint: false,
                    },
                    None => Routing::All,
                },
                branches: vec![Branch {
                    address: Address::root(),
                    edges: vec![edge],
                    parts,
                }],
            })
        };
        match traversal {
            Traversal::Forward { to, when } => {
                let (parts, reached) = self.arrive(to, Some(edge))?;
                left.reached.extend(reached);
                let parts = match when {
                    Some(_) => vec![guarded(when, parts)],
                    None => parts,
                };
                if self.nests(edge) {
                    left.inside.extend(parts);
                } else {
                    left.after.extend(parts);
                }
            }
            Traversal::Back { to, when, limit } => {
                self.back(edge, to, limit)?;
                left.after.push(guarded(when, Vec::new()));
            }
        }
        Ok(())
    }

    fn split(&mut self, fork: ForkId, left: &mut Left) -> Result<(), Diags> {
        let element = ElementId::Fork(fork);
        let kind = self.model.kind_of(element);
        let (routing, rounds) = match kind.junction() {
            Some(junction) => (junction.route(&self.site(element)), junction.rounds(&self.site(element))),
            None => (route(&self.site(element)), None),
        };
        let mut branches = Vec::new();
        let (mut inside, mut after) = (false, false);
        for edges in self.model.forks[fork.0].branches.clone() {
            let mut parts = Vec::new();
            let mut targets = Vec::new();
            for edge in &edges {
                match self.traversal(*edge) {
                    Some(Traversal::Forward { to, .. }) => {
                        if self.nests(*edge) {
                            inside = true;
                        } else {
                            after = true;
                        }
                        // edges of one branch that share a target arrive there once
                        if !targets.contains(&to) {
                            targets.push(to);
                            let (arrived, reached) = self.arrive(to, Some(*edge))?;
                            left.reached.extend(reached);
                            parts.extend(arrived);
                        }
                    }
                    Some(Traversal::Back { to, limit, .. }) => self.back(*edge, to, limit)?,
                    None => {}
                }
            }
            branches.push(Branch {
                address: Address::root(),
                edges,
                parts,
            });
        }
        if inside && after {
            return Err(fail(
                self.model.forks[fork.0].range,
                "the branches of one split go the same way, all inside their source or all after it",
            ));
        }
        let mut part = Part::Choice(Choice {
            address: Address::root(),
            by: element,
            routing,
            branches,
        });
        if let Some(rounds) = rounds {
            part = Part::Repeat(Repeat {
                address: Address::root(),
                by: element,
                rounds,
                parts: vec![part],
            });
        }
        if inside {
            left.inside.push(part);
        } else {
            left.after.push(part);
        }
        Ok(())
    }

    fn join(&mut self, join: JunctionId, left: &mut Left) -> Result<(), Diags> {
        let element = ElementId::Junction(join);
        let junction = &self.model.junctions[join.0];
        let (inputs, target) = (junction.inputs.clone(), junction.target);
        let kind = self.model.kind_of(element);
        let enabled = match kind.junction() {
            Some(junction) => junction.enabled(&self.site(element)),
            None => enabled(&self.site(element)),
        };
        left.reached.joins.insert(join);
        let (parts, reached) = self.arrive(target, None)?;
        left.reached.extend(reached);
        // the gate sits where its inputs are traversed: inside the step when they all are
        let within = !left.inside.is_empty() && inputs.iter().all(|input| traversed(&left.inside, *input).is_some());
        let gate = Part::Gate(Gate {
            address: Address::root(),
            join,
            enabled,
            inputs: (inputs.into_iter())
                .map(|edge| Input {
                    edge,
                    place: Address::root(),
                })
                .collect(),
            parts,
        });
        if within {
            left.inside.push(gate);
        } else {
            left.after.push(gate);
        }
        Ok(())
    }
}

// gives every part its position in the tree
fn address(parts: &mut [Part], at: &Address) {
    for (index, part) in parts.iter_mut().enumerate() {
        let own = at.child(index);
        match part {
            Part::Step(step) => {
                if let Some(inside) = &mut step.inside {
                    inside.address = own.clone();
                    address(&mut inside.parts, &own);
                }
                step.address = own;
            }
            Part::Scope(scope) => {
                address(&mut scope.parts, &own);
                scope.address = own;
            }
            Part::Choice(choice) => {
                for (position, branch) in choice.branches.iter_mut().enumerate() {
                    branch.address = own.child(position);
                    address(&mut branch.parts, &branch.address);
                }
                choice.address = own;
            }
            Part::Repeat(repeat) => {
                address(&mut repeat.parts, &own);
                repeat.address = own;
            }
            Part::Gate(gate) => {
                address(&mut gate.parts, &own);
                gate.address = own;
            }
        }
    }
}

// where an edge is traversed last among some parts: the branch that has it, or the step it leads to
fn traversed(parts: &[Part], edge: EdgeId) -> Option<&Address> {
    for part in parts.iter().rev() {
        let found = match part {
            Part::Step(step) => (step.inside.as_ref())
                .and_then(|inside| traversed(&inside.parts, edge))
                .or_else(|| (step.via == Some(edge) || step.takes.contains(&edge)).then_some(&step.address)),
            Part::Scope(scope) => traversed(&scope.parts, edge),
            Part::Choice(choice) => choice.branches.iter().rev().find_map(|branch| {
                (branch.edges.contains(&edge).then_some(&branch.address)).or_else(|| traversed(&branch.parts, edge))
            }),
            Part::Repeat(repeat) => traversed(&repeat.parts, edge),
            Part::Gate(gate) => traversed(&gate.parts, edge),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

// names the place of every input of every gate, once every part has its address
fn place(model: &Model, parts: &mut [Part]) -> Result<(), Diags> {
    for index in 0..parts.len() {
        let (before, rest) = parts.split_at_mut(index);
        match &mut rest[0] {
            Part::Step(step) => {
                if let Some(inside) = &mut step.inside {
                    place(model, &mut inside.parts)?;
                }
            }
            Part::Scope(scope) => place(model, &mut scope.parts)?,
            Part::Choice(choice) => {
                for branch in &mut choice.branches {
                    place(model, &mut branch.parts)?;
                }
            }
            Part::Repeat(repeat) => place(model, &mut repeat.parts)?,
            Part::Gate(gate) => {
                for input in &mut gate.inputs {
                    input.place = traversed(before, input.edge).cloned().ok_or_else(|| {
                        fail(
                            model.junctions[gate.join.0].range,
                            "a join waits on an edge that control never traverses",
                        )
                    })?;
                }
                place(model, &mut gate.parts)?;
            }
        }
    }
    Ok(())
}

/// A value at run time.
#[derive(Debug, Clone, PartialEq)]
pub enum Datum {
    /// Nothing.
    Null,
    /// A boolean.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A floating-point number, always finite.
    Float(f64),
    /// Text.
    Str(String),
    /// Values in order.
    Array(Vec<Datum>),
    /// Named values, in the order written.
    Object(Vec<(String, Datum)>),
}

impl Datum {
    /// The entry of an object under a key.
    pub fn get(&self, key: &str) -> Option<&Datum> {
        match self {
            Self::Object(entries) => entries.iter().find(|(name, _)| name == key).map(|(_, value)| value),
            _ => None,
        }
    }

    // the text of a scalar inside other text, a float keeps its point
    fn text(&self) -> Option<String> {
        match self {
            Self::Str(text) => Some(text.clone()),
            Self::Int(value) => Some(value.to_string()),
            Self::Float(value) => Some(format!("{value:?}")),
            Self::Bool(value) => Some(value.to_string()),
            _ => None,
        }
    }

    fn number(&self) -> Option<f64> {
        match self {
            Self::Int(value) => Some(*value as f64),
            Self::Float(value) => Some(*value),
            _ => None,
        }
    }
}

/// Where in a run something is computed: a place in the plan, in one round of each repeat around it.
///
/// The same position names the same computation in every run, which is what makes a
/// draw repeatable.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Position {
    /// The index of the run.
    pub run: usize,
    /// The part of the plan.
    pub address: Address,
    /// The round of each repeat and the firing of each gate around the part, outermost first.
    pub rounds: Vec<usize>,
    /// The field or property being computed, or nothing for a choice among branches.
    pub binding: Option<BindingId>,
    /// The position of a draw among the draws of the one computation.
    pub draw: usize,
}

/// One draw the language asks its environment for.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Draw<'a> {
    /// One of a number of alternatives, each as likely. The answer is its position.
    Choice(usize),
    /// One alternative by weight. The answer is its position, and never one of weight zero.
    Weighted(&'a [f64]),
    /// A number between bounds.
    Range(Range),
    /// A sample of a normal distribution.
    Normal {
        /// The mean.
        mean: f64,
        /// The standard deviation.
        stddev: f64,
    },
    /// A sample of a lognormal distribution.
    Lognormal {
        /// The median.
        median: f64,
        /// The standard deviation in logarithmic space.
        sigma: f64,
    },
    /// A sample of an exponential distribution.
    Exponential {
        /// The mean.
        mean: f64,
    },
    /// A sample of a Pareto distribution.
    Pareto {
        /// The lower bound.
        min: f64,
        /// The shape.
        shape: f64,
    },
    /// A sample of a beta distribution.
    Beta {
        /// The first parameter.
        alpha: f64,
        /// The second parameter.
        beta: f64,
    },
    /// A sample of a Poisson distribution, an integer.
    Poisson {
        /// The mean.
        mean: f64,
    },
    /// True with a probability.
    Chance {
        /// The probability.
        probability: f64,
    },
    /// A UUID, as text.
    Uuid,
    /// Hexadecimal text of a length.
    Hex {
        /// The length.
        length: usize,
    },
    /// Alphanumeric text of a length.
    Alphanum {
        /// The length.
        length: usize,
    },
    /// Some positions of an array, without replacement. The answer is the positions, ascending.
    Sample {
        /// The length of the array.
        of: usize,
        /// How many to take.
        count: usize,
    },
}

/// The provider's side of a run: everything the language cannot compute from the model.
///
/// An answer depends on what is asked and where, and on nothing else, so the same run
/// always gives the same result.
pub trait Environment {
    /// Makes one draw. The answer is fixed by the position.
    fn draw(&self, at: &Position, draw: Draw<'_>) -> Result<Datum, String>;

    /// Runs a function the provider contributes.
    fn call(&self, at: &Position, function: &str, _args: &[Datum]) -> Result<Datum, String> {
        let _ = at;
        Err(format!("function `{function}` has no implementation"))
    }

    /// What a context key holds, read on an element.
    ///
    /// The environment is asked first, so it may also answer a key the language
    /// would supply. Nothing means the environment does not supply the key.
    fn context(&self, _at: &Position, _owner: ElementId, _key: &str) -> Option<Answer> {
        None
    }
}

/// What an environment says a context key holds.
#[derive(Debug, Clone)]
pub enum Answer {
    /// A value.
    Is(Datum),
    /// An expression in the language's own model, computed where the key is read.
    Reads(Value),
}

/// What went wrong at one place of a run.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    /// What sort of failure it is.
    pub kind: FailureKind,
    /// Where in the source it is.
    pub range: SrcRange,
    /// The part of the plan it happened in.
    pub at: Address,
    /// What the environment said, when the failure is its own.
    pub detail: Option<String>,
}

/// The sorts of failure a run records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FailureKind {
    /// The weights of a branch disagree, or one is not a finite number from zero up.
    InvalidWeight,
    /// A join that needs every input closed without one.
    MissingArrival,
    /// A join that needs a number of inputs closed without them.
    QuorumUnmet,
    /// A loop went round more times than its limit.
    LoopLimit,
    /// A loop that states no limit went round ten thousand times.
    LoopBudget,
    /// A value fed to a field is not of the field's type.
    TypeMismatch,
    /// A field that takes a fed value has no edge that feeds it.
    Unfed,
    /// A division by zero.
    DivisionByZero,
    /// A result overflowed or is not finite.
    NonFinite,
    /// An array index outside the array.
    IndexOutOfBounds,
    /// An array index that is not an integer.
    NonIntegerIndex,
    /// An object key that is not there.
    MissingKey,
    /// A slice bound that is not an integer.
    NonIntegerSliceBound,
    /// A negative slice bound.
    NegativeSliceBound,
    /// A negative number of rounds.
    NegativeCount,
    /// A number of rounds that is not an integer.
    NonIntegerCount,
    /// Clamp bounds out of order.
    ClampBounds,
    /// An empty separator to split by.
    EmptySeparator,
    /// An element to join that is not a string, number or boolean.
    JoinElement,
    /// A template to render with unbalanced braces or a value that is not a scalar.
    InvalidRender,
    /// A part to compose that is not a string or null.
    InvalidCompose,
    /// A sample count that is not an integer from zero to the length of the array.
    InvalidSample,
    /// Values that read each other in a circle.
    Circular,
    /// A value of the wrong shape for where it is used.
    Shape,
    /// A read of a step that ran several times, from outside the rounds it ran in.
    Ambiguous,
    /// A context key nothing supplies.
    Unsupplied,
    /// Something the run stage gives no meaning to.
    Unsupported,
    /// The environment refused a draw or a call.
    Environment,
}

impl std::fmt::Display for FailureKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidWeight => "the weights of a branch must agree and be finite numbers from zero up",
            Self::MissingArrival => "a join closed without an arrival on every input",
            Self::QuorumUnmet => "a join closed without enough distinct inputs",
            Self::LoopLimit => "a loop went round more times than its limit",
            Self::LoopBudget => "a loop with no limit went round 10000 times",
            Self::TypeMismatch => "a value fed to a field is not of the field's type",
            Self::Unfed => "a field that takes a fed value has no edge that feeds it",
            Self::DivisionByZero => "expression divides by zero",
            Self::NonFinite => "expression result overflowed or is not finite",
            Self::IndexOutOfBounds => "array index is out of bounds",
            Self::NonIntegerIndex => "array index is not an integer",
            Self::MissingKey => "object key is not present",
            Self::NonIntegerSliceBound => "slice bound is not an integer",
            Self::NegativeSliceBound => "slice bound is negative",
            Self::NegativeCount => "the number of rounds is negative",
            Self::NonIntegerCount => "the number of rounds is not an integer",
            Self::ClampBounds => "clamp bounds are out of order",
            Self::EmptySeparator => "split separator is empty",
            Self::JoinElement => "join element is not a string, number, or boolean",
            Self::InvalidRender => "render requires balanced braces and named string, number, or boolean values",
            Self::InvalidCompose => "compose parts must be strings or null",
            Self::InvalidSample => "sample count must be an integer between zero and the array length",
            Self::Circular => "values read each other in a circle",
            Self::Shape => "a value has the wrong shape for where it is used",
            Self::Ambiguous => "a step that runs several times is read from outside the rounds it runs in",
            Self::Unsupplied => "nothing supplies this context key",
            Self::Unsupported => "the run gives no meaning to this",
            Self::Environment => "the environment refused",
        })
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.detail {
            Some(detail) => f.write_str(detail),
            None => self.kind.fmt(f),
        }
    }
}

/// What one run of a plan did: a tree of occurrences, and what failed.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// Every occurrence, in the order things happened. The first is the root, and
    /// an occurrence comes after the one it sits inside.
    pub occurrences: Vec<Occurrence>,
    /// What failed. A failure stops the part it happened in and nothing else.
    pub failures: Vec<Failure>,
}

/// One thing that happened in a run.
#[derive(Debug, Clone, PartialEq)]
pub struct Occurrence {
    /// The part of the plan that occurred. A round has the address of its repeat and
    /// a firing that of its gate.
    pub address: Address,
    /// The occurrence this one sits inside, or nothing for the root.
    pub parent: Option<usize>,
    /// The occurrences inside this one, in order.
    pub children: Vec<usize>,
    /// What occurred.
    pub what: Occurred,
}

/// What an occurrence is.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Occurred {
    /// The inside of an element was entered.
    Scope {
        /// The element whose inside it is.
        holder: ElementId,
    },
    /// An element was arrived at.
    Step {
        /// The element.
        element: ElementId,
        /// The content fields of the element, each with the value it came to.
        yielded: Vec<(String, Datum)>,
    },
    /// A choice was made. Each branch taken is a child.
    Choice,
    /// A branch of a choice was taken.
    Branch {
        /// The position of the branch in its choice.
        index: usize,
    },
    /// A repeat was reached. Each round is a child.
    Repeat,
    /// One round of a repeat.
    Round {
        /// The position of the round, from zero.
        index: usize,
        /// The number of rounds, or for a loop the number so far.
        count: usize,
    },
    /// A gate was reached. Each time it went on is a child.
    Gate,
    /// A gate went on once.
    Firing {
        /// The position of the firing, from zero.
        index: usize,
        /// The arrivals it went on with, each an object with `edge` and `value`.
        arrivals: Vec<Datum>,
        /// The value the arrivals fold into, for a join that folds.
        folded: Option<Datum>,
    },
}

impl Outcome {
    /// The occurrences of steps, in the order they happened.
    pub fn steps(&self) -> impl Iterator<Item = (usize, &Occurrence)> {
        (self.occurrences.iter().enumerate()).filter(|(_, occurrence)| matches!(occurrence.what, Occurred::Step { .. }))
    }

    /// The step occurrence another occurrence sits inside, nearest first, or nothing at the top.
    pub fn holder(&self, occurrence: usize) -> Option<usize> {
        let mut at = self.occurrences[occurrence].parent;
        while let Some(index) = at {
            if matches!(self.occurrences[index].what, Occurred::Step { .. }) {
                return Some(index);
            }
            at = self.occurrences[index].parent;
        }
        None
    }

    /// The value a step occurrence yielded for a field.
    pub fn yielded(&self, occurrence: usize, field: &str) -> Option<&Datum> {
        match &self.occurrences[occurrence].what {
            Occurred::Step { yielded, .. } => yielded.iter().find(|(name, _)| name == field).map(|(_, value)| value),
            _ => None,
        }
    }
}

/// Runs a plan once.
///
/// The plan is one [`unfold`] made of the same model. The result is a tree of
/// occurrences: which steps were arrived at and what each yielded, which branches
/// were taken, how many rounds each repeat went, and when each gate went on. The same
/// model, plan, environment and index always give the same result. Running many
/// times is the caller's loop.
///
/// A choice, a number of rounds and a loop's condition are computed when control
/// reaches them. What a step yields is computed once every occurrence exists, so a
/// field may read a step that comes later. A value is computed once where it is and
/// kept. A failure is recorded and stops the part it happened in.
pub fn run(model: &Model, plan: &Plan, environment: &dyn Environment, index: usize) -> Outcome {
    let mut steps: HashMap<ElementId, Vec<Address>> = HashMap::new();
    for step in plan.steps() {
        steps.entry(step.element).or_default().push(step.address.clone());
    }
    let mut runner = Runner {
        model,
        environment,
        run: index,
        steps,
        occurrences: Vec::new(),
        held: Vec::new(),
        failures: Vec::new(),
        values: HashMap::new(),
        items: HashMap::new(),
        again: HashMap::new(),
        folds: Vec::new(),
        cx: Cx {
            site: 0,
            binding: None,
            draws: 0,
            range: range(model, plan.root.holder),
        },
    };
    let root = runner.add(
        None,
        Address::root(),
        Occurred::Scope {
            holder: plan.root.holder,
        },
        Held::Parts(&plan.root.parts),
    );
    runner.parts(&plan.root.parts, root);
    runner.yields();
    Outcome {
        occurrences: runner.occurrences,
        failures: runner.failures,
    }
}

// a loop that names no limit stops here
const LOOP_BUDGET: usize = 10_000;

// a value being computed, or computed
enum Slot {
    Busy,
    Done(Datum),
    Failed(Failure),
}

// the parts of the plan an occurrence holds
#[derive(Clone, Copy)]
enum Held<'a> {
    Parts(&'a [Part]),
    Repeat(&'a Repeat),
    Gate(&'a Gate),
    Step(&'a Step),
    Nothing,
}

// what is being computed: where, which value, and how many draws it has made
#[derive(Clone, Copy)]
struct Cx {
    site: usize,
    binding: Option<BindingId>,
    draws: usize,
    range: SrcRange,
}

struct Runner<'a> {
    model: &'a Model,
    environment: &'a dyn Environment,
    run: usize,
    // where each element is a step in the plan
    steps: HashMap<ElementId, Vec<Address>>,
    occurrences: Vec<Occurrence>,
    // for each occurrence, the part of the plan it is
    held: Vec<Held<'a>>,
    failures: Vec<Failure>,
    // each value, by where it was computed
    values: HashMap<(usize, BindingId), Slot>,
    // the items of each repeat that goes once for each item, by its occurrence
    items: HashMap<usize, Vec<Datum>>,
    // the loop-back edges traversed in each round of a loop
    again: HashMap<usize, Vec<EdgeId>>,
    // the running value and the arrival of each fold being computed, innermost last
    folds: Vec<(Datum, Datum)>,
    cx: Cx,
}

type Computed<T = Datum> = Result<T, Failure>;

impl<'a> Runner<'a> {
    fn add(&mut self, parent: Option<usize>, address: Address, what: Occurred, held: Held<'a>) -> usize {
        let index = self.occurrences.len();
        self.occurrences.push(Occurrence {
            address,
            parent,
            children: Vec::new(),
            what,
        });
        self.held.push(held);
        if let Some(parent) = parent {
            self.occurrences[parent].children.push(index);
        }
        index
    }

    fn failure(&self, kind: FailureKind, range: SrcRange) -> Failure {
        Failure {
            kind,
            range,
            at: self.occurrences[self.cx.site].address.clone(),
            detail: None,
        }
    }

    fn refused(&self, detail: String, range: SrcRange) -> Failure {
        Failure {
            detail: Some(detail),
            ..self.failure(FailureKind::Environment, range)
        }
    }

    fn record(&mut self, failure: Failure) {
        if !self.failures.contains(&failure) {
            self.failures.push(failure);
        }
    }

    // computes something at a site that is not a value of its own, such as the rule of a choice
    fn at<T>(&mut self, site: usize, range: SrcRange, compute: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(
            &mut self.cx,
            Cx {
                site,
                binding: None,
                draws: 0,
                range,
            },
        );
        let computed = compute(self);
        self.cx = outer;
        computed
    }

    // the round of each repeat and the firing of each gate around an occurrence, outermost first
    fn rounds(&self, site: usize) -> Vec<usize> {
        let mut rounds = Vec::new();
        let mut at = Some(site);
        while let Some(index) = at {
            match self.occurrences[index].what {
                Occurred::Round { index, .. } | Occurred::Firing { index, .. } => rounds.push(index),
                _ => {}
            }
            at = self.occurrences[index].parent;
        }
        rounds.reverse();
        rounds
    }

    // the position of the next draw of what is being computed
    fn position(&mut self) -> Position {
        let draw = self.cx.draws;
        self.cx.draws += 1;
        Position {
            run: self.run,
            address: self.occurrences[self.cx.site].address.clone(),
            rounds: self.rounds(self.cx.site),
            binding: self.cx.binding,
            draw,
        }
    }

    fn draw(&mut self, draw: Draw<'_>, range: SrcRange) -> Computed {
        let position = self.position();
        (self.environment.draw(&position, draw)).map_err(|detail| self.refused(detail, range))
    }

    // ---- control ----

    fn parts(&mut self, parts: &'a [Part], frame: usize) {
        for part in parts {
            match part {
                Part::Step(step) => self.step(step, frame),
                Part::Scope(scope) => {
                    let inside = self.add(
                        Some(frame),
                        scope.address.clone(),
                        Occurred::Scope { holder: scope.holder },
                        Held::Parts(&scope.parts),
                    );
                    self.parts(&scope.parts, inside);
                }
                Part::Choice(choice) => self.choice(choice, frame),
                Part::Repeat(repeat) => self.repeat(repeat, frame),
                Part::Gate(gate) => self.gate(gate, frame),
            }
        }
    }

    fn step(&mut self, step: &'a Step, frame: usize) {
        let kind = self.model.kind_of(step.element);
        let arrival = match kind.endpoint() {
            Some(endpoint) => endpoint.arrive(&Site::new(self.model, step.element)),
            None => arrive(&Site::new(self.model, step.element)),
        };
        let occurrence = self.add(
            Some(frame),
            step.address.clone(),
            Occurred::Step {
                element: step.element,
                yielded: Vec::new(),
            },
            Held::Step(step),
        );
        // only a node runs, the other endpoints cannot be arrived at yet
        if arrival != Arrival::Runs {
            return self.record(Failure {
                kind: FailureKind::Unsupported,
                range: range(self.model, step.element),
                at: step.address.clone(),
                detail: None,
            });
        }
        if let Some(inside) = &step.inside {
            self.parts(&inside.parts, occurrence);
        }
    }

    fn choice(&mut self, choice: &'a Choice, frame: usize) {
        let at = range(self.model, choice.by);
        let taken = self.at(frame, at, |this| this.route(choice));
        let taken = match taken {
            Ok(taken) => taken,
            Err(failure) => return self.record(failure),
        };
        let occurrence = self.add(Some(frame), choice.address.clone(), Occurred::Choice, Held::Nothing);
        for index in taken {
            let branch = &choice.branches[index];
            let inside = self.add(
                Some(occurrence),
                branch.address.clone(),
                Occurred::Branch { index },
                Held::Parts(&branch.parts),
            );
            // a branch that loops back tells the loop it is in to go round again
            for edge in &branch.edges {
                if let Some(round) = self.loop_round(inside, *edge) {
                    self.again.entry(round).or_default().push(*edge);
                }
            }
            self.parts(&branch.parts, inside);
        }
    }

    // the branches a choice takes, computed where the choice is
    fn route(&mut self, choice: &'a Choice) -> Computed<Vec<usize>> {
        let site = self.cx.site;
        let holds = |this: &mut Self, conditions: &[BindingId]| -> Computed<bool> {
            for condition in conditions {
                let range = this.model.bindings[condition.0].range;
                match this.read(site, *condition)? {
                    Datum::Bool(true) => {}
                    Datum::Bool(false) => return Ok(false),
                    _ => return Err(this.failure(FailureKind::Shape, range)),
                }
            }
            Ok(true)
        };
        match &choice.routing {
            Routing::All => Ok((0..choice.branches.len()).collect()),
            Routing::Where { conditions, .. } => {
                let mut taken = Vec::new();
                for (index, conditions) in conditions.iter().enumerate() {
                    if holds(self, conditions)? {
                        taken.push(index);
                    }
                }
                Ok(taken)
            }
            Routing::OneOf(branches) => {
                let invalid = self.failure(FailureKind::InvalidWeight, self.cx.range);
                let mut weights = Vec::new();
                for branch in branches {
                    let eligible = holds(self, &branch.when)?;
                    let mut weight: Option<f64> = None;
                    for binding in &branch.weights {
                        let stated = self.read(site, *binding)?.number().ok_or_else(|| invalid.clone())?;
                        if !stated.is_finite() || stated < 0.0 || weight.is_some_and(|known| known != stated) {
                            return Err(invalid);
                        }
                        weight = Some(stated);
                    }
                    weights.push(if eligible { weight.unwrap_or(0.0) } else { 0.0 });
                }
                // no branch with a weight above zero means none is taken
                if !weights.iter().any(|weight| *weight > 0.0) {
                    return Ok(Vec::new());
                }
                let position = Position {
                    run: self.run,
                    address: choice.address.clone(),
                    rounds: self.rounds(site),
                    binding: None,
                    draw: 0,
                };
                let drawn = (self.environment.draw(&position, Draw::Weighted(&weights)))
                    .map_err(|detail| self.refused(detail, self.cx.range))?;
                match drawn {
                    Datum::Int(index) if usize::try_from(index).is_ok_and(|index| index < weights.len()) => {
                        Ok(vec![index as usize])
                    }
                    _ => Err(self.refused("a weighted draw answers with a position".to_owned(), self.cx.range)),
                }
            }
        }
    }

    // the round of the loop an edge loops back to, as seen from an occurrence inside it
    fn loop_round(&self, from: usize, edge: EdgeId) -> Option<usize> {
        let mut at = Some(from);
        while let Some(index) = at {
            if let (Occurred::Round { .. }, Held::Repeat(repeat)) = (&self.occurrences[index].what, self.held[index])
                && let Rounds::Loop(backs) = &repeat.rounds
                && backs.iter().any(|back| back.edge == edge)
            {
                return Some(index);
            }
            at = self.occurrences[index].parent;
        }
        None
    }

    fn repeat(&mut self, repeat: &'a Repeat, frame: usize) {
        let at = range(self.model, repeat.by);
        let occurrence = self.add(Some(frame), repeat.address.clone(), Occurred::Repeat, Held::Nothing);
        let round = |this: &mut Self, index: usize, count: usize| {
            let round = this.add(
                Some(occurrence),
                repeat.address.clone(),
                Occurred::Round { index, count },
                Held::Repeat(repeat),
            );
            this.parts(&repeat.parts, round);
            round
        };
        match &repeat.rounds {
            Rounds::Count(binding) => {
                let count = self.at(frame, at, |this| {
                    let range = this.model.bindings[binding.0].range;
                    match this.read(frame, *binding)? {
                        Datum::Int(count) => {
                            usize::try_from(count).map_err(|_| this.failure(FailureKind::NegativeCount, range))
                        }
                        Datum::Float(_) => Err(this.failure(FailureKind::NonIntegerCount, range)),
                        _ => Err(this.failure(FailureKind::Shape, range)),
                    }
                });
                match count {
                    Ok(count) => {
                        for index in 0..count {
                            round(self, index, count);
                        }
                    }
                    Err(failure) => self.record(failure),
                }
            }
            Rounds::Items(binding) => {
                let items = self.at(frame, at, |this| {
                    let range = this.model.bindings[binding.0].range;
                    match this.read(frame, *binding)? {
                        Datum::Array(items) => Ok(items),
                        _ => Err(this.failure(FailureKind::Shape, range)),
                    }
                });
                match items {
                    Ok(items) => {
                        let count = items.len();
                        self.items.insert(occurrence, items);
                        for index in 0..count {
                            round(self, index, count);
                        }
                    }
                    Err(failure) => self.record(failure),
                }
            }
            Rounds::Loop(backs) => {
                for index in 0.. {
                    let ran = round(self, index, index + 1);
                    let Some(traversed) = self.again.remove(&ran) else { break };
                    // going round again past a limit is a failure, and so is going round with none for too long
                    let mut over = None;
                    for back in backs.iter().filter(|back| traversed.contains(&back.edge)) {
                        let at = self.model.edges[back.edge.0].range;
                        let checked = self.at(ran, at, |this| {
                            let limit = match back.limit {
                                Some(limit) => match this.read(ran, limit)? {
                                    Datum::Int(limit) if limit >= 0 => Some(limit as usize),
                                    _ => return Err(this.failure(FailureKind::LoopLimit, at)),
                                },
                                None => None,
                            };
                            match limit {
                                Some(limit) if index >= limit => Err(this.failure(FailureKind::LoopLimit, at)),
                                None if index + 1 >= LOOP_BUDGET => Err(this.failure(FailureKind::LoopBudget, at)),
                                _ => Ok(()),
                            }
                        });
                        if let Err(failure) = checked {
                            over = Some(failure);
                            break;
                        }
                    }
                    if let Some(failure) = over {
                        self.record(failure);
                        break;
                    }
                }
            }
        }
    }

    fn gate(&mut self, gate: &'a Gate, frame: usize) {
        let at = self.model.junctions[gate.join.0].range;
        let occurrence = self.add(Some(frame), gate.address.clone(), Occurred::Gate, Held::Nothing);
        let fired = self.at(occurrence, at, |this| this.firings(gate, frame));
        let firings = match fired {
            Ok(firings) => firings,
            Err(failure) => return self.record(failure),
        };
        for (index, arrivals) in firings.into_iter().enumerate() {
            let firing = self.add(
                Some(occurrence),
                gate.address.clone(),
                Occurred::Firing {
                    index,
                    arrivals: arrivals.clone(),
                    folded: None,
                },
                Held::Gate(gate),
            );
            if let Enabling::Fold { initial, combine, .. } = gate.enabled.rule {
                let folded = self.at(firing, at, |this| this.fold(firing, arrivals, initial, combine));
                match folded {
                    Ok(value) => {
                        if let Occurred::Firing { folded, .. } = &mut self.occurrences[firing].what {
                            *folded = Some(value);
                        }
                    }
                    Err(failure) => {
                        self.record(failure);
                        continue;
                    }
                }
            }
            self.parts(&gate.parts, firing);
        }
    }

    // folds the arrivals of one firing into one value
    fn fold(&mut self, firing: usize, arrivals: Vec<Datum>, initial: BindingId, combine: BindingId) -> Computed {
        let mut accumulator = self.force(firing, initial)?;
        let expression = &self.model.bindings[combine.0];
        for arrival in arrivals {
            self.folds.push((accumulator, arrival));
            let outer = std::mem::replace(
                &mut self.cx,
                Cx {
                    site: firing,
                    binding: Some(combine),
                    draws: 0,
                    range: expression.range,
                },
            );
            let combined = self.eval(&expression.value);
            self.cx = outer;
            self.folds.pop();
            accumulator = combined?;
        }
        Ok(accumulator)
    }

    // the arrivals each firing of a gate goes on with, taken in the order they happened
    fn firings(&mut self, gate: &'a Gate, frame: usize) -> Computed<Vec<Vec<Datum>>> {
        let at = self.cx.range;
        let gate_site = self.cx.site;
        // every time an input's place occurred under the frame the gate is in
        let mut arrived: Vec<(usize, usize)> = Vec::new();
        for (position, input) in gate.inputs.iter().enumerate() {
            for index in frame + 1..self.occurrences.len() {
                if self.occurrences[index].address == input.place
                    && !matches!(
                        self.occurrences[index].what,
                        Occurred::Choice | Occurred::Repeat | Occurred::Gate
                    )
                    && self.inside(index, frame)
                {
                    arrived.push((index, position));
                }
            }
        }
        arrived.sort();
        let count = match gate.enabled.rule {
            Enabling::Count(binding) => match self.force(gate_site, binding)? {
                Datum::Int(count) if count >= 0 => count as usize,
                _ => return Err(self.failure(FailureKind::Shape, self.model.bindings[binding.0].range)),
            },
            _ => 0,
        };
        struct Group {
            key: Datum,
            queues: Vec<VecDeque<Datum>>,
            seen: Vec<(usize, Datum)>,
            emitted: bool,
        }
        let group = |key: Datum| Group {
            key,
            queues: vec![VecDeque::new(); gate.inputs.len()],
            seen: Vec::new(),
            emitted: false,
        };
        // without a key the one group is there even when nothing arrives
        let mut groups = match gate.enabled.correlate {
            Some(_) => Vec::new(),
            None => vec![group(Datum::Null)],
        };
        let mut firings: Vec<Vec<Datum>> = Vec::new();
        for (place, position) in arrived {
            let input = &gate.inputs[position];
            let edge = &self.model.edges[input.edge.0];
            let name = match &edge.name {
                Some(name) => Datum::Str(name.clone()),
                None => Datum::Int(input.edge.0 as i64),
            };
            let value = self.observed(gate, input.edge, place)?;
            let arrival = Datum::Object(vec![("edge".to_owned(), name), ("value".to_owned(), value)]);
            let key = match gate.enabled.correlate {
                Some(binding) => self.force(place, binding)?,
                None => Datum::Null,
            };
            let index = match groups.iter().position(|group| group.key == key) {
                Some(index) => index,
                None => {
                    groups.push(group(key));
                    groups.len() - 1
                }
            };
            let group = &mut groups[index];
            match gate.enabled.rule {
                Enabling::Each => firings.push(vec![arrival]),
                Enabling::First => {
                    if !group.emitted {
                        firings.push(vec![arrival]);
                    }
                }
                Enabling::Every => {
                    group.queues[position].push_back(arrival);
                    if group.queues.iter().any(VecDeque::is_empty) {
                        continue;
                    }
                    firings.push(group.queues.iter_mut().filter_map(VecDeque::pop_front).collect());
                }
                Enabling::Count(_) => {
                    if group.emitted {
                        continue;
                    }
                    if !group.seen.iter().any(|(seen, _)| *seen == position) {
                        group.seen.push((position, arrival));
                    }
                    if group.seen.len() < count {
                        continue;
                    }
                    let mut arrivals = std::mem::take(&mut group.seen);
                    arrivals.sort_by_key(|(position, _)| *position);
                    firings.push(arrivals.into_iter().map(|(_, arrival)| arrival).collect());
                }
                Enabling::Fold { .. } => {
                    group.seen.push((position, arrival));
                    continue;
                }
            }
            group.emitted = true;
        }
        // what is left when the gate closes
        for group in groups {
            match gate.enabled.rule {
                Enabling::Every if !group.emitted || group.queues.iter().any(|queue| !queue.is_empty()) => {
                    let failure = self.failure(FailureKind::MissingArrival, at);
                    self.record(failure);
                }
                Enabling::Count(_) if !group.emitted => {
                    let failure = self.failure(FailureKind::QuorumUnmet, at);
                    self.record(failure);
                }
                Enabling::Fold { arrival, .. } => {
                    let mut seen = group.seen;
                    if !arrival {
                        // in the order of the inputs, and for one input in the order they arrived
                        seen.sort_by_key(|(position, _)| *position);
                    }
                    firings.push(seen.into_iter().map(|(_, arrival)| arrival).collect());
                }
                _ => {}
            }
        }
        Ok(firings)
    }

    // what a join observes for one arrival: the result of the step reached, or the value the edge carries
    fn observed(&mut self, gate: &Gate, edge: EdgeId, place: usize) -> Computed {
        let element = ElementId::Edge(edge);
        match gate.enabled.observe {
            Observe::Result => {
                // the last time the edge was followed to a step, at or under the place
                let reached = (place..self.occurrences.len()).rev().find(|index| {
                    matches!(self.held[*index], Held::Step(step) if step.via == Some(edge)) && self.inside(*index, place)
                });
                let Some(reached) = reached else {
                    return Ok(Datum::Null);
                };
                let Occurred::Step { element, .. } = self.occurrences[reached].what else {
                    return Ok(Datum::Null);
                };
                match self.role_fields(element, |role| role == "output").first() {
                    Some((_, Some(binding))) => self.force(reached, *binding),
                    _ => Ok(Datum::Null),
                }
            }
            Observe::Arrival => {
                let kind = self.model.kind_of(element);
                let Some(value) = (kind.data()).and_then(|data| data.carry(&Site::new(self.model, element)).value) else {
                    return Ok(Datum::Null);
                };
                self.read(place, value)
            }
        }
    }

    // the fields of an element that its kind gives a role, with the binding of each when it is written
    fn role_fields(&self, element: ElementId, wanted: impl Fn(&str) -> bool) -> Vec<(String, Option<BindingId>)> {
        let ElementId::Node(node) = element else {
            return Vec::new();
        };
        let kind = self.model.kind_of(element);
        (kind.description().fields.iter())
            .filter(|field| field.role.as_deref().is_some_and(&wanted))
            .map(|field| {
                let binding = (self.model.nodes[node.0].fields.iter().copied())
                    .find(|id| self.model.bindings[id.0].path == [field.name.as_str()]);
                (field.name.clone(), binding)
            })
            .collect()
    }

    // whether an occurrence is another one or sits inside it
    fn inside(&self, occurrence: usize, other: usize) -> bool {
        let mut at = Some(occurrence);
        while let Some(index) = at {
            if index == other {
                return true;
            }
            at = self.occurrences[index].parent;
        }
        false
    }

    // what every step yielded, computed once every occurrence exists
    fn yields(&mut self) {
        for index in 0..self.occurrences.len() {
            let Occurred::Step {
                element: ElementId::Node(node),
                ..
            } = self.occurrences[index].what
            else {
                continue;
            };
            let mut yielded = Vec::new();
            for binding in &self.model.nodes[node.0].fields {
                let [name] = self.model.bindings[binding.0].path.as_slice() else {
                    continue;
                };
                match self.force(index, *binding) {
                    Ok(value) => yielded.push((name.clone(), value)),
                    Err(failure) => self.record(failure),
                }
            }
            if let Occurred::Step { yielded: slot, .. } = &mut self.occurrences[index].what {
                *slot = yielded;
            }
        }
    }

    // ---- values ----

    // the value of a binding where it is, computed the first time and kept
    fn force(&mut self, site: usize, binding: BindingId) -> Computed {
        let expression = &self.model.bindings[binding.0];
        match self.values.get(&(site, binding)) {
            Some(Slot::Done(value)) => return Ok(value.clone()),
            Some(Slot::Failed(failure)) => return Err(failure.clone()),
            Some(Slot::Busy) => return Err(self.failure(FailureKind::Circular, expression.range)),
            None => {}
        }
        self.values.insert((site, binding), Slot::Busy);
        let outer = std::mem::replace(
            &mut self.cx,
            Cx {
                site,
                binding: Some(binding),
                draws: 0,
                range: expression.range,
            },
        );
        let computed = self.eval(&expression.value);
        self.cx = outer;
        let slot = match &computed {
            Ok(value) => Slot::Done(value.clone()),
            Err(failure) => Slot::Failed(failure.clone()),
        };
        self.values.insert((site, binding), slot);
        computed
    }

    // the value of a binding as read from an occurrence. A binding whose element did not occur reads as null.
    fn read(&mut self, reader: usize, binding: BindingId) -> Computed {
        match self.site(reader, self.model.bindings[binding.0].owner)? {
            Some(site) => self.force(site, binding),
            None => Ok(Datum::Null),
        }
    }

    // where the values of an element are computed, as seen from an occurrence
    fn site(&self, reader: usize, owner: ElementId) -> Computed<Option<usize>> {
        match owner {
            ElementId::Node(_) => self.occurrence_of(reader, owner),
            // an edge and a split are read where their source is
            ElementId::Edge(edge) => self.site(reader, self.model.edges[edge.0].source),
            ElementId::Fork(fork) => self.site(reader, self.model.forks[fork.0].source),
            // a join is read where it is asked
            ElementId::Junction(_) => Ok(Some(reader)),
        }
    }

    // the occurrence of an element that an occurrence can see
    fn occurrence_of(&self, reader: usize, element: ElementId) -> Computed<Option<usize>> {
        // the reader itself, or something it sits inside
        let mut at = Some(reader);
        while let Some(index) = at {
            match self.occurrences[index].what {
                Occurred::Step { element: found, .. } | Occurred::Scope { holder: found } if found == element => {
                    return Ok(Some(index));
                }
                _ => {}
            }
            at = self.occurrences[index].parent;
        }
        // an element the plan does not reach is read as written, once for the run
        let Some(target) = self.nearest(reader, element) else {
            return Ok(Some(0));
        };
        self.descend(0, 0, target, reader)
    }

    // where an element is a step, nearest to an occurrence when it is a step at several places
    fn nearest(&self, reader: usize, element: ElementId) -> Option<&Address> {
        let from = self.occurrences[reader].address.indexes();
        let shared = |address: &&Address| {
            (address.indexes().iter().zip(from))
                .take_while(|(left, right)| left == right)
                .count()
        };
        self.steps.get(&element)?.iter().max_by_key(shared)
    }

    fn child(&self, occurrence: usize, indexes: &[usize]) -> Option<usize> {
        (self.occurrences[occurrence].children.iter().copied())
            .find(|child| self.occurrences[*child].address.indexes() == indexes)
    }

    // the child of a repeat or gate occurrence that an occurrence sits inside
    fn own(&self, reader: usize, collection: usize) -> Option<usize> {
        let mut at = Some(reader);
        while let Some(index) = at {
            if self.occurrences[index].parent == Some(collection) {
                return Some(index);
            }
            at = self.occurrences[index].parent;
        }
        None
    }

    // Follows an address down the occurrences from one of them. Nothing means the
    // target did not occur, as on a branch not taken.
    fn descend(&self, from: usize, depth: usize, target: &Address, reader: usize) -> Computed<Option<usize>> {
        let indexes = target.indexes();
        let (mut occurrence, mut depth) = (from, depth);
        while depth < indexes.len() {
            let parts = match self.held[occurrence] {
                Held::Parts(parts) => parts,
                Held::Repeat(repeat) => &repeat.parts,
                Held::Gate(gate) => &gate.parts,
                Held::Step(step) => step.inside.as_ref().map_or(&[][..], |inside| &inside.parts),
                Held::Nothing => return Ok(None),
            };
            let (Some(part), Some(child)) = (parts.get(indexes[depth]), self.child(occurrence, &indexes[..=depth])) else {
                return Ok(None);
            };
            depth += 1;
            occurrence = match part {
                Part::Step(_) | Part::Scope(_) => child,
                Part::Choice(_) => {
                    if depth == indexes.len() {
                        return Ok(Some(child));
                    }
                    let Some(branch) = self.child(child, &indexes[..=depth]) else {
                        return Ok(None);
                    };
                    depth += 1;
                    branch
                }
                Part::Repeat(repeat) => match (self.own(reader, child), &repeat.rounds) {
                    (Some(round), _) => round,
                    // a reader after a loop sees the round the loop ended on
                    (None, Rounds::Loop(_)) => match self.occurrences[child].children.last() {
                        Some(last) => *last,
                        None => return Ok(None),
                    },
                    (None, _) => return Err(self.failure(FailureKind::Ambiguous, self.cx.range)),
                },
                Part::Gate(_) => match (self.own(reader, child), self.occurrences[child].children.as_slice()) {
                    (Some(firing), _) => firing,
                    (None, []) => return Ok(None),
                    (None, [only]) => *only,
                    (None, _) => return Err(self.failure(FailureKind::Ambiguous, self.cx.range)),
                },
            };
        }
        Ok(Some(occurrence))
    }

    // a value fed to a field by an edge of the data flow graph
    fn input(&mut self, binding: BindingId, ty: FieldType) -> Computed {
        let site = self.cx.site;
        let at = self.model.bindings[binding.0].range;
        let Held::Step(step) = self.held[site] else {
            return Err(self.failure(FailureKind::Unfed, at));
        };
        let (mut forward, mut back) = (None, None);
        for edge in &step.takes {
            let element = ElementId::Edge(*edge);
            let Some(data) = self
                .model
                .kind_of(element)
                .data()
                .map(|data| data.carry(&Site::new(self.model, element)))
            else {
                continue;
            };
            if data.into != Some(binding) {
                continue;
            }
            match (data.back, data.value) {
                (false, Some(value)) => forward = forward.or(Some(value)),
                (true, Some(value)) => back = back.or(Some((*edge, value))),
                _ => {}
            }
        }
        // the first round of a loop takes what leads into it, a later one what the round before sent back
        let carried = back.and_then(|(edge, value)| {
            let round = self.loop_head(site, step.element)?;
            let Occurred::Round { index, .. } = self.occurrences[round].what else {
                return None;
            };
            let previous = index.checked_sub(1)?;
            let rounds = self.occurrences[round].parent?;
            Some((edge, value, self.occurrences[rounds].children[previous]))
        });
        let value = match (carried, forward) {
            (Some((edge, value, previous)), _) => {
                let source = self.model.edges[edge.0].source;
                let found = match self.nearest(site, source) {
                    Some(target) => {
                        self.descend(previous, self.occurrences[previous].address.indexes().len(), target, previous)?
                    }
                    None => Some(0),
                };
                match found {
                    Some(source) => self.force(source, value)?,
                    None => Datum::Null,
                }
            }
            (None, Some(value)) => self.read(site, value)?,
            (None, None) => return Err(self.failure(FailureKind::Unfed, at)),
        };
        let fits = matches!(
            (&value, ty),
            (_, FieldType::Any)
                | (Datum::Str(_), FieldType::String)
                | (Datum::Int(_) | Datum::Float(_), FieldType::Number)
                | (Datum::Bool(_), FieldType::Boolean)
                | (Datum::Object(_), FieldType::Object)
                | (Datum::Array(_), FieldType::Array)
        );
        if !fits {
            return Err(Failure {
                detail: Some(format!("upstream field requires {}", format!("{ty:?}").to_lowercase())),
                ..self.failure(FailureKind::TypeMismatch, at)
            });
        }
        Ok(value)
    }

    // the round of the loop an element is the head of, as seen from an occurrence inside it
    fn loop_head(&self, from: usize, head: ElementId) -> Option<usize> {
        let mut at = Some(from);
        while let Some(index) = at {
            if let (Occurred::Round { .. }, Held::Repeat(repeat)) = (&self.occurrences[index].what, self.held[index])
                && matches!(repeat.rounds, Rounds::Loop(_))
                && repeat.by == head
            {
                return Some(index);
            }
            at = self.occurrences[index].parent;
        }
        None
    }

    // the round of a split that takes its branches several times, nearest around an occurrence
    fn split_round(&self, from: usize) -> Option<usize> {
        let mut at = Some(from);
        while let Some(index) = at {
            if let (Occurred::Round { .. }, Held::Repeat(repeat)) = (&self.occurrences[index].what, self.held[index])
                && !matches!(repeat.rounds, Rounds::Loop(_))
            {
                return Some(index);
            }
            at = self.occurrences[index].parent;
        }
        None
    }

    fn firing(&self, from: usize) -> Option<usize> {
        let mut at = Some(from);
        while let Some(index) = at {
            if matches!(self.occurrences[index].what, Occurred::Firing { .. }) {
                return Some(index);
            }
            at = self.occurrences[index].parent;
        }
        None
    }

    // a context key, read on an element where the computation is
    fn context(&mut self, owner: ElementId, path: &[String]) -> Computed {
        let at = self.cx.range;
        let site = self.cx.site;
        let Some(key) = path.first() else {
            return Err(self.failure(FailureKind::Unsupplied, at));
        };
        let position = Position {
            run: self.run,
            address: self.occurrences[site].address.clone(),
            rounds: self.rounds(site),
            binding: self.cx.binding,
            draw: 0,
        };
        let mut rest = &path[1..];
        let value = if let Some(answer) = self.environment.context(&position, owner, key) {
            match answer {
                Answer::Is(value) => value,
                Answer::Reads(expression) => self.eval(&expression)?,
            }
        } else if let Some(binding) = self.supplied(owner, key)? {
            // a definition that provides the key says what it holds
            self.read(site, binding)?
        } else {
            match (owner, key.as_str()) {
                (ElementId::Junction(_), "accumulator") => match self.folds.last() {
                    Some((accumulator, _)) => accumulator.clone(),
                    None => return Err(self.failure(FailureKind::Unsupplied, at)),
                },
                (ElementId::Junction(_), "arrival") => match self.folds.last() {
                    Some((_, arrival)) => arrival.clone(),
                    None => return Err(self.failure(FailureKind::Unsupplied, at)),
                },
                (_, "item" | "index" | "count") => {
                    let Some(round) = self.split_round(site) else {
                        return Err(self.failure(FailureKind::Unsupplied, at));
                    };
                    let Occurred::Round { index, count } = self.occurrences[round].what else {
                        unreachable!("a round was found")
                    };
                    match key.as_str() {
                        "index" => Datum::Int(index as i64),
                        "count" => Datum::Int(count as i64),
                        _ => {
                            let items = (self.occurrences[round].parent).and_then(|rounds| self.items.get(&rounds));
                            match items.and_then(|items| items.get(index)) {
                                Some(item) => item.clone(),
                                None => return Err(self.failure(FailureKind::Unsupplied, at)),
                            }
                        }
                    }
                }
                (ElementId::Node(_), "arrivals" | "accumulator") => {
                    let Some(firing) = self.firing(site) else {
                        return Err(self.failure(FailureKind::Unsupplied, at));
                    };
                    match (&self.occurrences[firing].what, key.as_str()) {
                        (Occurred::Firing { arrivals, .. }, "arrivals") => Datum::Array(arrivals.clone()),
                        (
                            Occurred::Firing {
                                folded: Some(folded), ..
                            },
                            _,
                        ) => folded.clone(),
                        _ => return Err(self.failure(FailureKind::Unsupplied, at)),
                    }
                }
                (ElementId::Node(_), "history") => {
                    let Some(name) = path.get(1) else {
                        return Err(self.failure(FailureKind::Unsupplied, at));
                    };
                    rest = &path[2..];
                    self.history(site, name)?
                }
                _ => return Err(self.failure(FailureKind::Unsupplied, at)),
            }
        };
        let mut value = value;
        for key in rest {
            value = match value {
                Datum::Object(entries) => match entries.into_iter().find(|(name, _)| name == key) {
                    Some((_, value)) => value,
                    None => return Err(self.failure(FailureKind::MissingKey, at)),
                },
                _ => return Err(self.failure(FailureKind::Shape, at)),
            };
        }
        Ok(value)
    }

    // the value a definition supplies for a context key that reaches a node
    fn supplied(&self, owner: ElementId, key: &str) -> Computed<Option<BindingId>> {
        let ElementId::Node(node) = owner else {
            return Ok(None);
        };
        let Some(supply) = (self.model.context.get(node.0).into_iter().flatten()).find(|supply| supply.key == key) else {
            return Ok(None);
        };
        let mut values = (self.model.context_values.iter())
            .filter(|value| value.key == key && supply.suppliers.contains(&value.owner))
            .map(|value| value.binding);
        match (values.next(), values.next()) {
            (Some(binding), None) => Ok(Some(binding)),
            (None, _) => Ok(None),
            (Some(_), Some(_)) => Err(self.failure(FailureKind::Ambiguous, self.cx.range)),
        }
    }

    // The records of a named step in the rounds before the reader's, of the innermost
    // repeat or gate they share. A round the step did not occur in gives null.
    fn history(&mut self, site: usize, name: &str) -> Computed {
        let at = self.cx.range;
        let Some(element) = self.model.names.get(name).copied() else {
            return Err(self.failure(FailureKind::Unsupplied, at));
        };
        let Some(target) = self.nearest(site, element).cloned() else {
            return Err(self.failure(FailureKind::Unsupplied, at));
        };
        // the innermost round or firing around the reader whose repeat or gate also holds the step
        let mut own = None;
        let mut cursor = Some(site);
        while let Some(index) = cursor {
            let around = matches!(self.occurrences[index].what, Occurred::Round { .. } | Occurred::Firing { .. });
            let address = &self.occurrences[index].address;
            if around && target.within(address) && target != *address {
                own = Some(index);
                break;
            }
            cursor = self.occurrences[index].parent;
        }
        let (Some(own), Some(rounds)) = (own, own.and_then(|own| self.occurrences[own].parent)) else {
            return Err(self.failure(FailureKind::Unsupplied, at));
        };
        let depth = self.occurrences[own].address.indexes().len();
        let earlier: Vec<usize> = (self.occurrences[rounds].children.iter().copied())
            .take_while(|round| *round != own)
            .collect();
        let mut records = Vec::new();
        for round in earlier {
            let Some(step) = self.descend(round, depth, &target, round)? else {
                records.push(Datum::Null);
                continue;
            };
            let mut record = Vec::new();
            for (field, binding) in self.role_fields(element, |_| true) {
                let value = match binding {
                    Some(binding) => self.force(step, binding)?,
                    None => Datum::Null,
                };
                record.push((field, value));
            }
            records.push(Datum::Object(record));
        }
        Ok(Datum::Array(records))
    }

    // ---- expressions ----

    fn eval(&mut self, value: &Value) -> Computed {
        let here = self.cx.range;
        Ok(match value {
            Value::Str(text) => Datum::Str(text.clone()),
            Value::Num(Number::Int(number)) => Datum::Int(*number),
            Value::Num(Number::Float(number)) => Datum::Float(*number),
            Value::Bool(value) => Datum::Bool(*value),
            Value::Null => Datum::Null,
            Value::Template(template) => Datum::Str(self.template(template)?),
            Value::Array(array) => Datum::Array(self.array(array)?),
            Value::Object(object) => {
                let mut entries = Vec::with_capacity(object.elem.len());
                for field in &object.elem {
                    entries.push((field.key.clone(), self.eval(&field.value)?));
                }
                Datum::Object(entries)
            }
            Value::BindingRef(binding, _) => self.read(self.cx.site, *binding)?,
            Value::Input { binding, ty } => self.input(*binding, *ty)?,
            Value::Context { owner, path } => self.context(*owner, path)?,
            Value::Unary { op, operand, range } => match (op, self.eval(operand)?) {
                (UnaryOp::Neg, Datum::Int(value)) => Datum::Int(
                    value
                        .checked_neg()
                        .ok_or_else(|| self.failure(FailureKind::NonFinite, *range))?,
                ),
                (UnaryOp::Neg, Datum::Float(value)) => Datum::Float(-value),
                (UnaryOp::Not, Datum::Bool(value)) => Datum::Bool(!value),
                _ => return Err(self.failure(FailureKind::Shape, *range)),
            },
            Value::Binary { op, lhs, rhs, range } => self.binary(*op, lhs, rhs, *range)?,
            Value::Cond { cond, then, otherwise } => {
                if self.truth(cond)? {
                    self.eval(then)?
                } else {
                    self.eval(otherwise)?
                }
            }
            Value::Index { target, index, range } => self.index(target, index, *range)?,
            Value::Slice {
                target,
                start,
                end,
                range,
            } => {
                let Datum::Array(items) = self.eval(target)? else {
                    return Err(self.failure(FailureKind::Shape, *range));
                };
                let len = items.len();
                let start = match start {
                    Some(bound) => self.bound(bound, *range)?.min(len),
                    None => 0,
                };
                let end = match end {
                    Some(bound) => self.bound(bound, *range)?.min(len),
                    None => len,
                };
                Datum::Array(if start >= end {
                    Vec::new()
                } else {
                    items.into_iter().skip(start).take(end - start).collect()
                })
            }
            Value::Func { func, range } => self.func(func, *range)?,
            Value::GraphRef { range, .. } => return Err(self.failure(FailureKind::Unsupported, *range)),
            Value::FieldRef(_) => return Err(self.failure(FailureKind::Unsupported, here)),
        })
    }

    fn array(&mut self, array: &Array) -> Computed<Vec<Datum>> {
        let mut items = Vec::with_capacity(array.elem.len());
        for elem in &array.elem {
            match elem {
                ArrayElem::Item(value) => items.push(self.eval(value)?),
                ArrayElem::Spread(value) => match self.eval(value)? {
                    Datum::Array(more) => items.extend(more),
                    _ => return Err(self.failure(FailureKind::Shape, self.cx.range)),
                },
            }
        }
        Ok(items)
    }

    fn truth(&mut self, value: &Value) -> Computed<bool> {
        match self.eval(value)? {
            Datum::Bool(value) => Ok(value),
            _ => Err(self.failure(FailureKind::Shape, self.cx.range)),
        }
    }

    fn text(&mut self, value: &Value) -> Computed<String> {
        match self.eval(value)? {
            Datum::Str(text) => Ok(text),
            _ => Err(self.failure(FailureKind::Shape, self.cx.range)),
        }
    }

    // a number, a string or a boolean as text inside other text
    fn scalar(&mut self, value: &Value) -> Computed<String> {
        let value = self.eval(value)?;
        value.text().ok_or_else(|| self.failure(FailureKind::Shape, self.cx.range))
    }

    fn template(&mut self, template: &Template) -> Computed<String> {
        let mut text = String::new();
        for part in &template.parts {
            match part {
                Piece::Lit(literal) => text.push_str(literal),
                Piece::BindingRef(binding) => {
                    let value = self.read(self.cx.site, *binding)?;
                    text.push_str(&value.text().ok_or_else(|| self.failure(FailureKind::Shape, self.cx.range))?);
                }
                Piece::Dynamic(value) => text.push_str(&self.scalar(value)?),
            }
        }
        Ok(text)
    }

    // oversized bounds clamp to the length, as slices do in Python
    fn bound(&mut self, bound: &Value, range: SrcRange) -> Computed<usize> {
        match self.eval(bound)? {
            Datum::Int(value) if value >= 0 => Ok(usize::try_from(value).unwrap_or(usize::MAX)),
            Datum::Int(_) => Err(self.failure(FailureKind::NegativeSliceBound, range)),
            Datum::Float(_) => Err(self.failure(FailureKind::NonIntegerSliceBound, range)),
            _ => Err(self.failure(FailureKind::Shape, range)),
        }
    }

    // only the element picked is computed, when the elements are written out
    fn index(&mut self, target: &Value, index: &Value, range: SrcRange) -> Computed {
        let written = match target {
            Value::Array(array) if array.elem.iter().all(|elem| matches!(elem, ArrayElem::Item(_))) => Some(array),
            _ => None,
        };
        if let Some(array) = written {
            return match self.eval(index)? {
                Datum::Int(position) => {
                    let picked = usize::try_from(position).ok().and_then(|position| array.elem.get(position));
                    match picked {
                        Some(ArrayElem::Item(value)) => self.eval(value),
                        _ => Err(self.failure(FailureKind::IndexOutOfBounds, range)),
                    }
                }
                Datum::Float(_) => Err(self.failure(FailureKind::NonIntegerIndex, range)),
                _ => Err(self.failure(FailureKind::Shape, range)),
            };
        }
        if let Value::Object(object) = target {
            return match self.eval(index)? {
                Datum::Str(key) => match object.elem.iter().find(|field| field.key == key) {
                    Some(field) => self.eval(&field.value),
                    None => Err(self.failure(FailureKind::MissingKey, range)),
                },
                _ => Err(self.failure(FailureKind::Shape, range)),
            };
        }
        match (self.eval(target)?, self.eval(index)?) {
            (Datum::Array(mut items), Datum::Int(position)) => usize::try_from(position)
                .ok()
                .filter(|position| *position < items.len())
                .map(|position| items.swap_remove(position))
                .ok_or_else(|| self.failure(FailureKind::IndexOutOfBounds, range)),
            (Datum::Array(_), Datum::Float(_)) => Err(self.failure(FailureKind::NonIntegerIndex, range)),
            (Datum::Object(entries), Datum::Str(key)) => (entries.into_iter())
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value)
                .ok_or_else(|| self.failure(FailureKind::MissingKey, range)),
            _ => Err(self.failure(FailureKind::Shape, range)),
        }
    }

    fn binary(&mut self, op: BinOp, lhs: &Value, rhs: &Value, range: SrcRange) -> Computed {
        // the right side of a logical operator is not computed when the left decides
        if matches!(op, BinOp::And | BinOp::Or) {
            let left = self.truth(lhs)?;
            return Ok(Datum::Bool(match (op, left) {
                (BinOp::And, false) => false,
                (BinOp::Or, true) => true,
                _ => self.truth(rhs)?,
            }));
        }
        let (left, right) = (self.eval(lhs)?, self.eval(rhs)?);
        if matches!(op, BinOp::Eq | BinOp::Ne) {
            // a comparison with null asks whether a value is there, whatever the value is
            let equal = match (&left, &right) {
                (Datum::Null, other) | (other, Datum::Null) => *other == Datum::Null,
                (Datum::Str(left), Datum::Str(right)) => left == right,
                (Datum::Bool(left), Datum::Bool(right)) => left == right,
                (Datum::Int(left), Datum::Int(right)) => left == right,
                _ => match (left.number(), right.number()) {
                    (Some(left), Some(right)) => left == right,
                    _ => return Err(self.failure(FailureKind::Shape, range)),
                },
            };
            return Ok(Datum::Bool(if op == BinOp::Eq { equal } else { !equal }));
        }
        if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
            let ordering = match (&left, &right) {
                (Datum::Int(left), Datum::Int(right)) => left.partial_cmp(right),
                _ => match (left.number(), right.number()) {
                    (Some(left), Some(right)) => left.partial_cmp(&right),
                    _ => return Err(self.failure(FailureKind::Shape, range)),
                },
            };
            let Some(ordering) = ordering else {
                return Err(self.failure(FailureKind::NonFinite, range));
            };
            return Ok(Datum::Bool(match op {
                BinOp::Lt => ordering.is_lt(),
                BinOp::Le => ordering.is_le(),
                BinOp::Gt => ordering.is_gt(),
                _ => ordering.is_ge(),
            }));
        }
        match (left, right) {
            (Datum::Int(left), Datum::Int(right)) => {
                if matches!(op, BinOp::Div | BinOp::Rem) && right == 0 {
                    return Err(self.failure(FailureKind::DivisionByZero, range));
                }
                let result = match op {
                    BinOp::Add => left.checked_add(right),
                    BinOp::Sub => left.checked_sub(right),
                    BinOp::Mul => left.checked_mul(right),
                    BinOp::Div => left.checked_div(right),
                    _ => left.checked_rem(right),
                };
                result
                    .map(Datum::Int)
                    .ok_or_else(|| self.failure(FailureKind::NonFinite, range))
            }
            (left, right) => {
                let (Some(left), Some(right)) = (left.number(), right.number()) else {
                    return Err(self.failure(FailureKind::Shape, range));
                };
                if matches!(op, BinOp::Div | BinOp::Rem) && right == 0.0 {
                    return Err(self.failure(FailureKind::DivisionByZero, range));
                }
                let result = match op {
                    BinOp::Add => left + right,
                    BinOp::Sub => left - right,
                    BinOp::Mul => left * right,
                    BinOp::Div => left / right,
                    _ => left % right,
                };
                self.finite(result, range)
            }
        }
    }

    fn finite(&self, value: f64, range: SrcRange) -> Computed {
        if value.is_finite() {
            Ok(Datum::Float(value))
        } else {
            Err(self.failure(FailureKind::NonFinite, range))
        }
    }

    fn number(&mut self, value: &Value, range: SrcRange) -> Computed<Datum> {
        match self.eval(value)? {
            number @ (Datum::Int(_) | Datum::Float(_)) => Ok(number),
            _ => Err(self.failure(FailureKind::Shape, range)),
        }
    }

    fn whole(&mut self, value: &Value, round: fn(f64) -> f64, range: SrcRange) -> Computed {
        match self.eval(value)? {
            Datum::Int(value) => Ok(Datum::Int(value)),
            Datum::Float(value) => {
                let value = round(value);
                if value < i64::MIN as f64 || value > i64::MAX as f64 {
                    return Err(self.failure(FailureKind::NonFinite, range));
                }
                Ok(Datum::Int(value as i64))
            }
            _ => Err(self.failure(FailureKind::Shape, range)),
        }
    }

    fn extreme(&mut self, values: &[Value], smallest: bool, range: SrcRange) -> Computed {
        let mut numbers = Vec::with_capacity(values.len());
        for value in values {
            numbers.push(self.number(value, range)?);
        }
        if numbers.iter().any(|number| matches!(number, Datum::Float(_))) {
            let floats = numbers.iter().filter_map(Datum::number);
            return Ok(Datum::Float(if smallest {
                floats.fold(f64::INFINITY, f64::min)
            } else {
                floats.fold(f64::NEG_INFINITY, f64::max)
            }));
        }
        let whole = numbers.iter().filter_map(|number| match number {
            Datum::Int(value) => Some(*value),
            _ => None,
        });
        let found = if smallest { whole.min() } else { whole.max() };
        found.map(Datum::Int).ok_or_else(|| self.failure(FailureKind::Shape, range))
    }

    fn func(&mut self, func: &Func, range: SrcRange) -> Computed {
        let shape = |this: &Self| this.failure(FailureKind::Shape, range);
        Ok(match func {
            Func::Call { function, args, .. } => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.eval(arg)?);
                }
                let position = self.position();
                (self.environment.call(&position, function, &values)).map_err(|detail| self.refused(detail, range))?
            }
            // only the alternative drawn is computed
            Func::Choice(options) => match self.draw(Draw::Choice(options.len()), range)? {
                Datum::Int(index) => match usize::try_from(index).ok().and_then(|index| options.get(index)) {
                    Some(option) => self.eval(option)?,
                    None => return Err(shape(self)),
                },
                _ => return Err(shape(self)),
            },
            Func::Weighted(options) => {
                let weights: Vec<f64> = options.iter().map(|option| option.weight).collect();
                match self.draw(Draw::Weighted(&weights), range)? {
                    Datum::Int(index) => match usize::try_from(index).ok().and_then(|index| options.get(index)) {
                        Some(option) => self.eval(&option.value)?,
                        None => return Err(shape(self)),
                    },
                    _ => return Err(shape(self)),
                }
            }
            Func::Range(bounds) => self.draw(Draw::Range(*bounds), range)?,
            Func::Normal { mean, stddev } => self.draw(
                Draw::Normal {
                    mean: *mean,
                    stddev: *stddev,
                },
                range,
            )?,
            Func::Lognormal { median, sigma } => self.draw(
                Draw::Lognormal {
                    median: *median,
                    sigma: *sigma,
                },
                range,
            )?,
            Func::Exponential { mean } => self.draw(Draw::Exponential { mean: *mean }, range)?,
            Func::Pareto { min, shape } => self.draw(
                Draw::Pareto {
                    min: *min,
                    shape: *shape,
                },
                range,
            )?,
            Func::Beta { alpha, beta } => self.draw(
                Draw::Beta {
                    alpha: *alpha,
                    beta: *beta,
                },
                range,
            )?,
            Func::Poisson { mean } => self.draw(Draw::Poisson { mean: *mean }, range)?,
            Func::Chance { probability } => self.draw(
                Draw::Chance {
                    probability: *probability,
                },
                range,
            )?,
            Func::Uuid => self.draw(Draw::Uuid, range)?,
            Func::Hex { length } => self.draw(Draw::Hex { length: *length }, range)?,
            Func::Alphanum { length } => self.draw(Draw::Alphanum { length: *length }, range)?,
            Func::Sample { array, count } => {
                let invalid = self.failure(FailureKind::InvalidSample, range);
                let Datum::Array(values) = self.eval(array)? else {
                    return Err(invalid);
                };
                let Datum::Int(count) = self.eval(count)? else {
                    return Err(invalid);
                };
                let Some(count) = usize::try_from(count).ok().filter(|count| *count <= values.len()) else {
                    return Err(invalid);
                };
                let Datum::Array(picked) = self.draw(Draw::Sample { of: values.len(), count }, range)? else {
                    return Err(invalid);
                };
                let mut selected = Vec::with_capacity(count);
                for position in picked {
                    match position {
                        Datum::Int(position) => match usize::try_from(position).ok().and_then(|index| values.get(index)) {
                            Some(value) => selected.push(value.clone()),
                            None => return Err(invalid),
                        },
                        _ => return Err(invalid),
                    }
                }
                Datum::Array(selected)
            }
            Func::Upper { text } => Datum::Str(self.text(text)?.to_uppercase()),
            Func::Lower { text } => Datum::Str(self.text(text)?.to_lowercase()),
            Func::Trim { text } => Datum::Str(self.text(text)?.trim().to_owned()),
            Func::Replace { text, from, to } => {
                let (text, from, to) = (self.text(text)?, self.text(from)?, self.text(to)?);
                // replacing an empty pattern would put `to` between every character
                Datum::Str(if from.is_empty() { text } else { text.replace(&from, &to) })
            }
            Func::Split { text, separator } => {
                let (text, separator) = (self.text(text)?, self.text(separator)?);
                if separator.is_empty() {
                    return Err(self.failure(FailureKind::EmptySeparator, range));
                }
                Datum::Array(text.split(&separator).map(|part| Datum::Str(part.to_owned())).collect())
            }
            Func::Join { array, separator } => {
                let Datum::Array(items) = self.eval(array)? else {
                    return Err(shape(self));
                };
                let separator = self.text(separator)?;
                let mut parts = Vec::with_capacity(items.len());
                for item in &items {
                    parts.push(item.text().ok_or_else(|| self.failure(FailureKind::JoinElement, range))?);
                }
                Datum::Str(parts.join(&separator))
            }
            Func::Render { template, values } => {
                let invalid = self.failure(FailureKind::InvalidRender, range);
                let template = self.text(template)?;
                let values @ Datum::Object(_) = self.eval(values)? else {
                    return Err(invalid);
                };
                let mut chars = template.chars().peekable();
                let mut output = String::new();
                while let Some(ch) = chars.next() {
                    if ch != '{' && ch != '}' {
                        output.push(ch);
                    } else if chars.peek() == Some(&ch) {
                        chars.next();
                        output.push(ch);
                    } else if ch == '{' {
                        let mut key = String::new();
                        loop {
                            match chars.next() {
                                Some('}') => break,
                                Some('{') | None => return Err(invalid),
                                Some(ch) => key.push(ch),
                            }
                        }
                        let value = (values.get(&key)).and_then(Datum::text).filter(|_| !key.is_empty());
                        output.push_str(&value.ok_or_else(|| invalid.clone())?);
                    } else {
                        return Err(invalid);
                    }
                }
                Datum::Str(output)
            }
            Func::Compose { array, separator } => {
                let invalid = self.failure(FailureKind::InvalidCompose, range);
                let Datum::Array(values) = self.eval(array)? else {
                    return Err(invalid);
                };
                let separator = self.text(separator)?;
                let mut parts = Vec::new();
                for value in values {
                    match value {
                        Datum::Null => {}
                        Datum::Str(text) if text.is_empty() => {}
                        Datum::Str(text) => parts.push(text),
                        _ => return Err(invalid),
                    }
                }
                Datum::Str(parts.join(&separator))
            }
            Func::Contains { target, needle } => match self.eval(target)? {
                Datum::Str(text) => Datum::Bool(text.contains(&self.text(needle)?)),
                Datum::Array(items) => {
                    let needle = self.eval(needle)?;
                    // an integer and a float that are the same number match
                    Datum::Bool(items.iter().any(|item| match (item, &needle) {
                        (Datum::Str(_), Datum::Str(_)) | (Datum::Bool(_), Datum::Bool(_)) => *item == needle,
                        _ => matches!((item.number(), needle.number()), (Some(item), Some(needle)) if item == needle),
                    }))
                }
                _ => return Err(shape(self)),
            },
            Func::StartsWith { text, prefix } => {
                let (text, prefix) = (self.text(text)?, self.text(prefix)?);
                Datum::Bool(text.starts_with(&prefix))
            }
            Func::EndsWith { text, suffix } => {
                let (text, suffix) = (self.text(text)?, self.text(suffix)?);
                Datum::Bool(text.ends_with(&suffix))
            }
            Func::Len { target } => match self.eval(target)? {
                Datum::Str(text) => Datum::Int(text.chars().count() as i64),
                Datum::Array(items) => Datum::Int(items.len() as i64),
                _ => return Err(shape(self)),
            },
            Func::Format { pieces, args } => {
                // there is one more piece than argument
                let mut pieces = pieces.iter();
                let mut text = pieces.next().cloned().unwrap_or_default();
                for (arg, piece) in args.iter().zip(pieces) {
                    text.push_str(&self.scalar(arg)?);
                    text.push_str(piece);
                }
                Datum::Str(text)
            }
            Func::Clamp { value, min, max } => {
                let (value, min, max) = (self.number(value, range)?, self.number(min, range)?, self.number(max, range)?);
                let disordered = self.failure(FailureKind::ClampBounds, range);
                match (&value, &min, &max) {
                    (Datum::Int(value), Datum::Int(min), Datum::Int(max)) => {
                        if min > max {
                            return Err(disordered);
                        }
                        Datum::Int(*value.clamp(min, max))
                    }
                    _ => {
                        let (Some(value), Some(min), Some(max)) = (value.number(), min.number(), max.number()) else {
                            return Err(shape(self));
                        };
                        if min > max {
                            return Err(disordered);
                        }
                        Datum::Float(value.clamp(min, max))
                    }
                }
            }
            Func::Round { value } => self.whole(value, f64::round, range)?,
            Func::Floor { value } => self.whole(value, f64::floor, range)?,
            Func::Ceil { value } => self.whole(value, f64::ceil, range)?,
            Func::Abs { value } => match self.eval(value)? {
                Datum::Int(value) => Datum::Int(
                    value
                        .checked_abs()
                        .ok_or_else(|| self.failure(FailureKind::NonFinite, range))?,
                ),
                Datum::Float(value) => Datum::Float(value.abs()),
                _ => return Err(shape(self)),
            },
            Func::Min(values) => self.extreme(values, true, range)?,
            Func::Max(values) => self.extreme(values, false, range)?,
        })
    }
}
