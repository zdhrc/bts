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
