//! Walking a model: the plan, and the stage that unfolds a model into one.
//!
//! A model is a graph, and a graph says what may follow what without saying what
//! happens in which order. [`unfold`] starts at a root a provider names, follows the
//! edges of the control flow graph, and lays the model out as a [`Plan`]: a tree of
//! six sorts of [`Part`]. Every kind unfolds into those six, and unfold never asks
//! what kind an element is. It asks the kind, through the [traits](crate::traits).
//!
//! ```text
//! step        one element, to be arrived at
//! scope       the inside of something, holding a sub-plan
//! split       a described routing among branches: all, where, or one of
//! loop        a natural loop: a header, and a body its back edges return from
//! instances   a sub-plan started several times for one arrival
//! join        waits on named places in the plan, by its enabled rule
//! ```
//!
//! A plan is finite. A loop is marked and never unrolled.
use crate::diag::{Diag, DiagPhase, Diags, SrcRange};
use crate::model::{
    Array, ArrayElem, BinOp, BindingId, EdgeId, ElementId, FieldType, Func, JoinId, KindDef, KindParts, Model, Move, Number,
    Part as Piece, Range, Role, SplitId, Template, UnaryOp, Value, VertexId,
};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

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
        ElementId::Vertex(id) => &model.vertices[id.0].props,
        ElementId::Connection(_, _) => &[],
        ElementId::Edge(id) => &model.edges[id.0].props,
        ElementId::Split(id) => &model.splits[id.0].props,
        ElementId::Join(id) => &model.joins[id.0].props,
    }
}

fn range(model: &Model, element: ElementId) -> SrcRange {
    match element {
        ElementId::Vertex(id) => model.vertices[id.0].range,
        ElementId::Connection(id, _) | ElementId::Edge(id) => model.edges[id.0].range,
        ElementId::Split(id) => model.splits[id.0].range,
        ElementId::Join(id) => model.joins[id.0].range,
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
        /// The guard the traversal needs, when it has one.
        guard: Option<BindingId>,
    },
    /// Control returns to an endpoint that led here, which starts another iteration of a loop.
    Back {
        /// The endpoint returned to, the header of the loop.
        to: ElementId,
        /// The guard the traversal needs, when it has one.
        guard: Option<BindingId>,
        /// The most times the edge may be traversed, when it says.
        bound: Option<BindingId>,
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
    /// Continue once the preceding container has reached an exit.
    Exited,
    /// Every branch.
    All,
    /// Every branch whose guards all hold. A branch with none is always taken.
    Where {
        /// The guards of each branch.
        conditions: Vec<Vec<BindingId>>,
        /// Whether at most one branch can be taken.
        disjoint: bool,
    },
    /// One branch, drawn by weight among those whose guards hold.
    OneOf(Vec<Weight>),
}

/// The weight of one branch of a split that takes one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Weight {
    /// The weight each edge of the branch states. They agree.
    pub weights: Vec<BindingId>,
    /// The guards the branch needs to be eligible.
    pub guard: Vec<BindingId>,
}

/// How many instances a split starts for one arrival: the multiple instances pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Instancing {
    /// A number of instances, read where they start.
    Cardinality(BindingId),
    /// One instance for each item of a collection, read where they start.
    Collection(BindingId),
}

/// A back edge: one that returns to the header of a loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Back {
    /// The edge.
    pub edge: EdgeId,
    /// The most times it may be traversed, when it says.
    pub bound: Option<BindingId>,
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
    /// Each selected vertex receives the arrival.
    Members,
    /// The element runs. This is a vertex.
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
    /// Whether the edge loops back, so that it carries a value into the next iteration of a loop.
    pub back: bool,
}

impl crate::Split {
    /// The routing rule this split supplies at its position in the model.
    pub fn routing(&self, model: &Model) -> Routing {
        let site = Site::new(model, ElementId::Split(self.id));
        self.def.split().map_or_else(|| route(&site), |split| split.route(&site))
    }

    /// The instance group this split starts, if any.
    pub fn instances(&self, model: &Model) -> Option<Instancing> {
        self.def.split()?.instances(&Site::new(model, ElementId::Split(self.id)))
    }
}

impl crate::Join {
    /// The rule that enables this join to emit.
    pub fn enabling(&self, model: &Model) -> Enabled {
        let site = Site::new(model, ElementId::Join(self.id));
        self.def.join().map_or_else(|| enabled(&site), |join| join.enabled(&site))
    }
}

// the language's answer for arriving at an endpoint
pub(crate) fn arrive(site: &Site<'_>) -> Arrival {
    match site.element() {
        ElementId::Vertex(_) => Arrival::Runs,
        ElementId::Connection(_, _) | ElementId::Edge(_) => Arrival::Traversed,
        ElementId::Split(_) | ElementId::Join(_) => Arrival::Counted,
    }
}

// the language's answer for an edge of the data flow graph
pub(crate) fn carry(site: &Site<'_>) -> Carry {
    let edge = match site.element() {
        ElementId::Edge(id) => Some(&site.model().edges[id.0]),
        _ => None,
    };
    let wire = edge.and_then(|edge| edge.wire.as_ref());
    Carry {
        value: wire.map(|wire| wire.give),
        into: wire.map(|wire| wire.take),
        back: false,
    }
}

// the language's answer for an edge of the control flow graph
pub(crate) fn traverse(site: &Site<'_>) -> Traversal {
    let ElementId::Edge(id) = site.element() else {
        unreachable!("only an edge is traversed")
    };
    let edge = &site.model().edges[id.0];
    let guard = site.property("guard");
    Traversal::Forward { to: edge.target, guard }
}

// the guards each branch of a split states
pub(crate) fn conditions(site: &Site<'_>) -> Vec<Vec<BindingId>> {
    let ElementId::Split(id) = site.element() else {
        return Vec::new();
    };
    (site.model().splits[id.0].branches.iter())
        .map(|branch| {
            (branch.iter())
                .filter_map(|edge| site.at(ElementId::Edge(*edge)).property("guard"))
                .collect()
        })
        .collect()
}

// the language's answer for a split: every branch whose guards hold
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
/// A child of a scope, a loop, instances or a join is one of its parts. A child of a step is a
/// part of its inside. A child of a split is a branch, and a child of a branch is one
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
    returns: BTreeSet<EdgeId>,
    // the compositions the plan holds, whose states follow in no order
    compositions: BTreeSet<ElementId>,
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
    Split(Split),
    /// A natural loop: a header, and a body the back edges return from.
    Loop(Loop),
    /// A sub-plan started several times for one arrival.
    Instances(Instances),
    /// A join, with what it leads to.
    Join(Join),
}

impl Part {
    /// Where the part is in its plan.
    pub fn address(&self) -> &Address {
        match self {
            Self::Step(step) => &step.address,
            Self::Scope(scope) => &scope.address,
            Self::Split(split) => &split.address,
            Self::Loop(part) => &part.address,
            Self::Instances(part) => &part.address,
            Self::Join(join) => &join.address,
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
pub struct Split {
    /// Where the split is.
    pub address: Address,
    /// The split, or the step when the split is over an edge the step states by itself.
    pub by: ElementId,
    /// The first routing index and total branch count when siblings interrupt this split.
    pub segment: Option<SplitSegment>,
    /// Which branches are taken.
    pub routing: Routing,
    /// The branches, in the order written.
    pub branches: Vec<Branch>,
}

/// The part of a split scheduled before the next sibling edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitSegment {
    /// Routing index of this segment's first branch.
    pub first: usize,
    /// Number of branches covered by the shared routing decision.
    pub total: usize,
}

impl Split {
    /// The branch's position in the routing decision for this departure.
    pub fn routing_index(&self, branch: usize) -> usize {
        self.segment.map_or(branch, |segment| segment.first + branch)
    }
}

/// One branch of a split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// Where the branch is: the address of its split and its position.
    pub address: Address,
    /// The edges of the branch.
    pub edges: Vec<EdgeId>,
    /// What the branch leads to. A branch that loops back leads to nothing here.
    pub parts: Vec<Part>,
}

/// A natural loop: its header, and the body its back edges return from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loop {
    /// Where the loop is.
    pub address: Address,
    /// The header: the element every back edge returns to.
    pub header: ElementId,
    /// The back edges. The body runs once, and again each time one is traversed.
    pub back: Vec<Back>,
    /// The body, which one iteration does.
    pub parts: Vec<Part>,
}

/// A sub-plan started several times for one arrival: the multiple instances pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instances {
    /// Where the instances are.
    pub address: Address,
    /// The split that starts them.
    pub by: ElementId,
    /// How many there are.
    pub how: Instancing,
    /// The body used for a dynamic count.
    pub parts: Vec<Part>,
    /// Fixed iterations laid out by unroll. Each keeps its position in the instance group.
    pub expanded: Option<Vec<Round>>,
}

/// A statically laid out instance. Its position and its parts' addresses identify each step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Round {
    /// Zero-based position in the instance group.
    pub index: usize,
    /// The parts reached in this instance.
    pub parts: std::sync::Arc<[Part]>,
}

/// A join, with what it leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    /// Where the join is.
    pub address: Address,
    /// The join.
    pub join: JoinId,
    /// When the join goes on.
    pub enabled: Enabled,
    /// The inputs the join waits on, in the order it lists them.
    pub inputs: Vec<Input>,
    /// What runs each time the join goes on: its target and what the target leads to.
    pub parts: Vec<Part>,
}

/// One input of a join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// The edge the join lists.
    pub edge: EdgeId,
    /// Where the edge is traversed: a branch that has it, or the step it leads to.
    pub place: Address,
}

impl Join {
    /// The loops and instances that an input sits in and the join does not, outermost first, by address.
    ///
    /// A join with one gathers arrivals from every iteration.
    pub fn rounds<'p>(&self, plan: &'p Plan) -> Vec<&'p Address> {
        let mut found: Vec<&Address> = Vec::new();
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
                    Part::Loop(Loop { address, parts, .. }) | Part::Instances(Instances { address, parts, .. }) => {
                        if !self.address.within(&at) && !found.iter().any(|known| **known == at) {
                            found.push(address);
                        }
                        parts
                    }
                    Part::Join(join) => &join.parts,
                    Part::Split(split) => {
                        let Some(branch) = indexes.next().and_then(|index| {
                            at = at.child(*index);
                            split.branches.get(*index)
                        }) else {
                            break;
                        };
                        &branch.parts
                    }
                };
            }
        }
        found.sort();
        found
    }

    /// Whether the join can go on more than once where it sits.
    ///
    /// It can when each arrival goes on by itself, and when it gathers arrivals from
    /// several iterations and does not fold them all into one value.
    pub fn repeats(&self, plan: &Plan) -> bool {
        match self.enabled.rule {
            Enabling::Each => true,
            Enabling::Fold { .. } => self.enabled.correlate.is_some() && !self.rounds(plan).is_empty(),
            _ => !self.rounds(plan).is_empty(),
        }
    }
}

impl Plan {
    /// Whether control returns to a loop header here, or a wire carries that return's value.
    pub fn is_back(&self, model: &Model, id: EdgeId) -> bool {
        self.returns.contains(&id) || self.wire_returns(model, id).next().is_some()
    }

    /// The control returns that can carry this wire's value into the next iteration.
    pub fn wire_returns<'a>(&'a self, model: &'a Model, id: EdgeId) -> impl Iterator<Item = EdgeId> + 'a {
        let edge = &model.edges[id.0];
        self.returns.iter().copied().filter(move |id| {
            edge.wire.as_ref().is_some_and(|wire| {
                if wire.arrivals.is_empty() {
                    let back = &model.edges[id.0];
                    back.source == edge.source && back.target == edge.target
                } else {
                    wire.arrivals.contains(id)
                }
            })
        })
    }

    /// Whether a step of the plan is a composition, whose inside starts with a step for each state of its members.
    pub fn composes(&self, element: ElementId) -> bool {
        self.compositions.contains(&element)
    }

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
                    Part::Split(split) => split.branches.iter().for_each(|branch| gather(&branch.parts, found)),
                    Part::Loop(Loop { parts, .. }) | Part::Instances(Instances { parts, .. }) => gather(parts, found),
                    Part::Join(join) => gather(&join.parts, found),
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
                ElementId::Vertex(id) => (model.vertices[id.0].name.as_ref(), &model.vertices[id.0].kind),
                ElementId::Connection(a, b) => return edges(model, &(a.0..=b.0).map(EdgeId).collect::<Vec<_>>()),
                ElementId::Edge(id) => (model.edges[id.0].name.as_ref(), &model.edges[id.0].kind),
                ElementId::Split(id) => (model.splits[id.0].name.as_ref(), &model.splits[id.0].kind),
                ElementId::Join(id) => (model.joins[id.0].name.as_ref(), &model.joins[id.0].kind),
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
                    Part::Split(split) => {
                        let routing = match &split.routing {
                            Routing::Exited => "exited",
                            Routing::All => "all",
                            Routing::Where { disjoint: true, .. } => "one where",
                            Routing::Where { .. } => "where",
                            Routing::OneOf(_) => "one of",
                        };
                        let _ = writeln!(out, "{indent}split {} {routing}", named(model, split.by));
                        for branch in &split.branches {
                            let _ = writeln!(out, "{indent}  branch {}", edges(model, &branch.edges));
                            write(model, &branch.parts, depth + 2, out);
                        }
                    }
                    Part::Loop(part) => {
                        let backs: Vec<_> = part.back.iter().map(|back| back.edge).collect();
                        let _ = writeln!(out, "{indent}loop {} {}", named(model, part.header), edges(model, &backs));
                        write(model, &part.parts, depth + 1, out);
                    }
                    Part::Instances(part) => {
                        let how = match &part.how {
                            Instancing::Cardinality(_) => "cardinality",
                            Instancing::Collection(_) => "collection",
                        };
                        let _ = writeln!(out, "{indent}instances {} {how}", named(model, part.by));
                        write(model, &part.parts, depth + 1, out);
                    }
                    Part::Join(join) => {
                        let rule = match join.enabled.rule {
                            Enabling::Every => "every",
                            Enabling::Each => "each",
                            Enabling::First => "first",
                            Enabling::Count(_) => "count",
                            Enabling::Fold { .. } => "fold",
                        };
                        let inputs: Vec<_> = (join.inputs.iter())
                            .map(|input| format!("{}@{}", named(model, ElementId::Edge(input.edge)), input.place))
                            .collect();
                        let _ = writeln!(
                            out,
                            "{indent}join {} {rule} [{}]",
                            named(model, ElementId::Join(join.join)),
                            inputs.join(", ")
                        );
                        write(model, &join.parts, depth + 1, out);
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
/// becomes a split, a join becomes a join, the target of a call edge goes inside
/// its source, and a loop is marked and not unrolled, so the plan is finite. A step
/// that control reaches by two routes with no join appears at two addresses.
///
/// The model has passed compilation, so each kind's check has already run. A
/// failure identifies the incoming edges of a multiple-entry cycle or the element
/// whose control flow cannot be laid out.
pub fn unfold(model: &Model, root: ElementId) -> Result<Plan, Diags> {
    unfold_until(model, root, |_| false)
}

type ControlArc = (VertexId, Option<EdgeId>);

fn reachable_control(
    start: VertexId,
    edges: &[Vec<ControlArc>],
    skip: impl Fn(VertexId, Option<EdgeId>) -> bool,
) -> BTreeSet<VertexId> {
    let mut seen = BTreeSet::new();
    let mut pending = vec![start];
    while let Some(vertex) = pending.pop() {
        if !seen.insert(vertex) {
            continue;
        }
        pending.extend(
            edges[vertex.0]
                .iter()
                .filter_map(|&(to, edge)| (!skip(to, edge)).then_some(to)),
        );
    }
    seen
}

fn control_returns(model: &Model, root: VertexId, boundary: &dyn Fn(VertexId) -> bool) -> Result<BTreeSet<EdgeId>, Diags> {
    let mut outgoing = vec![Vec::new(); model.vertices.len()];
    for (i, edge) in model.edges.iter().enumerate() {
        let Some(from) = edge.source.vertex() else { continue };
        let Some(control) = edge.def.control() else { continue };
        let id = EdgeId(i);
        let site = Site::new(model, ElementId::Edge(id));
        let to = match control.traverse(&site) {
            Traversal::Forward { to, .. } | Traversal::Back { to, .. } => to,
        };
        let target = match to {
            ElementId::Join(join) => model.joins[join.0].target.vertex(),
            _ => to.vertex(),
        };
        let Some(target) = target else { continue };
        // An exit completes the container occurrence that is already open.
        if model
            .kind_of(to)
            .container()
            .is_some_and(|c| c.exits(&Site::new(model, to)).contains(&id))
        {
            continue;
        }
        outgoing[from.0].push((target, Some(id)));
    }
    for (i, vertex) in model.vertices.iter().enumerate() {
        let id = VertexId(i);
        if id != root && boundary(id) {
            outgoing[i].clear();
        } else if vertex
            .def
            .endpoint()
            .is_some_and(|e| e.arrive(&Site::new(model, id.into())) == Arrival::Members)
        {
            outgoing[i].extend(vertex.members.vertices.iter().map(|&member| (member, None)));
        }
    }

    // a composition leads to every state of its members, and a state leads only to what runs inside it
    for (i, _) in model.vertices.iter().enumerate() {
        let id = VertexId(i);
        if !model.composes(id) || model.composition_of(id).is_some() {
            continue;
        }
        let Ok(layout) = model.composition(id) else { continue };
        for state in layout.members.iter().flat_map(|member| &member.states) {
            let entries = (model.kind_of((*state).into()).container())
                .map(|container| container.entries(&Site::new(model, (*state).into())))
                .unwrap_or_default();
            outgoing[state.0].retain(|(_, edge)| {
                edge.is_some_and(|edge| model.edges[edge.0].def.call().is_some() || entries.contains(&edge))
            });
            outgoing[i].push((*state, None));
        }
    }

    // Only a return to an active ancestor can be a natural-loop back edge.
    let mut state = vec![0u8; outgoing.len()];
    let mut stack = vec![(root, 0)];
    state[root.0] = 1;
    let mut candidates = std::collections::BTreeMap::<VertexId, Vec<(VertexId, EdgeId)>>::new();
    while let Some((vertex, next)) = stack.last_mut() {
        let Some(&(target, edge)) = outgoing[vertex.0].get(*next) else {
            state[vertex.0] = 2;
            stack.pop();
            continue;
        };
        *next += 1;
        match state[target.0] {
            0 => {
                state[target.0] = 1;
                stack.push((target, 0));
            }
            1 => {
                if let Some(id) = edge {
                    candidates.entry(target).or_default().push((*vertex, id));
                }
            }
            _ => {}
        }
    }
    let mut backs = BTreeSet::new();
    let mut irreducible = vec![];
    for (header, edges) in candidates {
        let bypass = if root == header {
            BTreeSet::new()
        } else {
            reachable_control(root, &outgoing, |to, _| to == header)
        };
        for (source, edge) in edges {
            if bypass.contains(&source) {
                irreducible.push(source);
            } else {
                backs.insert(edge);
            }
        }
    }
    if irreducible.is_empty() {
        for (_, edges) in outgoing.iter().enumerate().filter(|(i, _)| state[*i] != 0) {
            for (_, edge) in edges {
                if let Some(id) = edge
                    && !backs.contains(id)
                    && Site::new(model, ElementId::Edge(*id)).property("max_traversals").is_some()
                {
                    return Err(fail(
                        model.edges[id.0].range,
                        "max_traversals requires a return to a loop header",
                    ));
                }
            }
        }
        return Ok(backs);
    }

    // Removing natural returns exposes irreducible regions inside reducible outer loops.
    let mut incoming = vec![Vec::new(); outgoing.len()];
    for (from, edges) in outgoing.iter().enumerate().filter(|(i, _)| state[*i] != 0) {
        for &(to, edge) in edges {
            incoming[to.0].push((VertexId(from), edge));
        }
    }
    let removed = |_: VertexId, id: Option<EdgeId>| id.is_some_and(|id| backs.contains(&id));
    let label = |vertex: VertexId| {
        model.vertices[vertex.0]
            .name
            .clone()
            .unwrap_or_else(|| format!("vertex {}", vertex.0))
    };
    let mut diagnostics = Vec::new();
    let mut reported = BTreeSet::new();
    for vertex in irreducible {
        if reported.contains(&vertex) {
            continue;
        }
        let after = reachable_control(vertex, &outgoing, removed);
        let before = reachable_control(vertex, &incoming, removed);
        let region: BTreeSet<_> = after.intersection(&before).copied().collect();
        reported.extend(region.iter().copied());
        let mut entries = Vec::new();
        for &entry in &region {
            for &(source, edge) in &incoming[entry.0] {
                if !region.contains(&source) && !removed(entry, edge) {
                    entries.push((label(entry), label(source), edge));
                }
            }
        }
        entries.sort();
        let names = entries
            .iter()
            .map(|(entry, _, _)| format!("`{entry}`"))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(", ");
        let routes = entries
            .iter()
            .map(|(entry, from, edge)| {
                let name = edge.and_then(|id| model.edges[id.0].name.as_deref()).unwrap_or("control");
                format!("{from} -|{name}|-> {entry}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        let message = format!(
            "Control can enter this cycle at {names}. A loop requires a single loop header. Incoming control edges: {routes}"
        );
        for (_, _, edge) in entries {
            diagnostics.extend(fail(
                edge.map_or(model.vertices[vertex.0].range, |id| model.edges[id.0].range),
                &message,
            ));
        }
    }
    Err(diagnostics)
}

/// Lays out a plan in which arriving at a boundary vertex finishes that path.
pub fn unfold_until(model: &Model, root: ElementId, boundary: impl Fn(VertexId) -> bool) -> Result<Plan, Diags> {
    let Some(vertex) = root.vertex() else {
        return Err(fail(range(model, root), "a plan starts from a vertex"));
    };
    let returns = control_returns(model, vertex, &boundary)?;
    let mut deferred = HashMap::new();
    for selection in model
        .subgraphs
        .iter()
        .filter(|s| s.validate != crate::ValidationStage::Definition)
    {
        for &member in std::iter::once(&selection.vertex).chain(&selection.vertices) {
            deferred.entry(member).or_insert(selection.vertex);
        }
    }
    let mut unfolder = Unfolder {
        states: BTreeSet::new(),
        composed: BTreeSet::new(),
        deferred,
        returns: &returns,
        model,
        boundary: &boundary,
        open: Vec::new(),
    };
    unfolder.check_materialization(root)?;
    unfolder.open.push(Open {
        vertex,
        backs: Vec::new(),
    });
    let left = unfolder.leave(vertex)?;
    let backs = unfolder.open.pop().map(|open| open.backs).unwrap_or_default();
    let mut parts = if model.composes(vertex) {
        unfolder.members(vertex)?
    } else {
        left.inside
    };
    parts.extend(left.after);
    if !backs.is_empty() {
        parts = vec![Part::Loop(Loop {
            address: Address::root(),
            header: root,
            back: backs,
            parts,
        })];
    }
    let compositions = (unfolder.composed.iter().map(|vertex| ElementId::Vertex(*vertex))).collect();
    let mut plan = Plan {
        returns,
        compositions,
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

/// Lays out fixed instance counts up to the limit chosen by the caller.
///
/// Addresses inside a iteration retain their position in the template. The iteration index
/// distinguishes its occurrences. Runs evaluate the count and use the template when
/// an environment supplies a different value.
pub fn unroll(model: &Model, mut plan: Plan, limit: usize) -> Plan {
    fn count(model: &Model, how: &Instancing) -> Option<usize> {
        let id = match how {
            Instancing::Collection(id) | Instancing::Cardinality(id) => id,
        };
        let mut value = &model.bindings[id.0].value;
        while let Value::BindingRef(id, _) = value {
            value = &model.bindings[id.0].value;
        }
        match (how, value) {
            (Instancing::Cardinality(_), Value::Num(Number::Int(number))) => usize::try_from(*number).ok(),
            (Instancing::Collection(_), Value::Array(array))
                if array.elem.iter().all(|item| matches!(item, ArrayElem::Item(_))) =>
            {
                Some(array.elem.len())
            }
            (
                Instancing::Collection(_),
                Value::Func {
                    func: Func::Sequence { start, end },
                    ..
                },
            ) => {
                let (Value::Num(Number::Int(start)), Value::Num(Number::Int(end))) = (&**start, &**end) else {
                    return None;
                };
                usize::try_from((i128::from(*end) - i128::from(*start) + 1).max(0)).ok()
            }
            _ => None,
        }
    }

    fn expand(model: &Model, parts: &mut [Part], limit: usize) {
        for part in parts {
            match part {
                Part::Step(step) => {
                    if let Some(scope) = &mut step.inside {
                        expand(model, &mut scope.parts, limit);
                    }
                }
                Part::Scope(scope) => expand(model, &mut scope.parts, limit),
                Part::Split(split) => {
                    for branch in &mut split.branches {
                        expand(model, &mut branch.parts, limit);
                    }
                }
                Part::Loop(part) => expand(model, &mut part.parts, limit),
                Part::Join(join) => expand(model, &mut join.parts, limit),
                Part::Instances(instances) => {
                    expand(model, &mut instances.parts, limit);
                    instances.expanded = count(model, &instances.how).filter(|count| *count <= limit).map(|count| {
                        let body: std::sync::Arc<[Part]> = instances.parts.clone().into();
                        (0..count)
                            .map(|index| Round {
                                index,
                                parts: body.clone(),
                            })
                            .collect()
                    });
                }
            }
        }
    }
    expand(model, &mut plan.root.parts, limit);
    plan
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
    vertex: VertexId,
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
    vertices: BTreeSet<VertexId>,
    joins: BTreeSet<JoinId>,
}

impl Reached {
    fn extend(&mut self, other: Reached) {
        self.vertices.extend(other.vertices);
        self.joins.extend(other.joins);
    }
}

// one way out of a step: an edge it states by itself, or a split
enum Way {
    Edge(EdgeId),
    Split(SplitId),
}

enum Departure {
    Path(Vec<Part>),
    Branch {
        slot: usize,
        index: usize,
        total: usize,
        branch: Branch,
    },
}

struct Unfolder<'a> {
    // the states of the members of the compositions laid out so far
    states: BTreeSet<VertexId>,
    // those compositions
    composed: BTreeSet<VertexId>,
    deferred: HashMap<VertexId, VertexId>,
    returns: &'a BTreeSet<EdgeId>,
    boundary: &'a dyn Fn(VertexId) -> bool,
    model: &'a Model,
    open: Vec<Open>,
}

impl Unfolder<'_> {
    fn check_materialization(&self, element: ElementId) -> Result<(), Diags> {
        if let Some(selection) = element.vertex().and_then(|id| self.deferred.get(&id)) {
            let vertex = &self.model.vertices[selection.0];
            return Err(fail(
                vertex.range,
                format!(
                    "a walk cannot enforce materialized graph constraints for `{}`",
                    vertex.name.as_deref().unwrap_or(&vertex.kind)
                ),
            ));
        }
        Ok(())
    }

    fn site(&self, element: ElementId) -> Site<'_> {
        Site::new(self.model, element)
    }

    // what traversing an edge does, or nothing for an edge outside the control flow graph
    fn traversal(&self, edge: EdgeId) -> Option<Traversal> {
        let element = ElementId::Edge(edge);
        let kind = self.model.kind_of(element);
        if kind.cancel().is_some() {
            return Some(traverse(&self.site(element)));
        }
        let site = self.site(element);
        match kind.control()?.traverse(&site) {
            Traversal::Forward { to, guard } if self.returns.contains(&edge) => Some(Traversal::Back {
                to,
                guard,
                bound: site.property("max_traversals"),
            }),
            traversal => Some(traversal),
        }
    }

    fn nests(&self, edge: EdgeId) -> bool {
        let element = ElementId::Edge(edge);
        let kind = self.model.kind_of(element);
        (kind.call()).is_some_and(|call| call.nest(&self.site(element)) == Nesting::Inside)
    }

    // the parts for arriving at an endpoint, and what they cover
    // The states of the members of a composition, each a step with what runs inside
    // it. The run moves among them as the members do, so they follow in no order.
    fn members(&mut self, composition: VertexId) -> Result<Vec<Part>, Diags> {
        let layout = self.model.composition(composition)?;
        self.composed.insert(composition);
        let states: Vec<VertexId> = layout.members.iter().flat_map(|member| member.states.clone()).collect();
        self.states.extend(states.iter().copied());
        let mut parts = Vec::new();
        for state in states {
            let to = ElementId::Vertex(state);
            self.check_materialization(to)?;
            self.open.push(Open {
                vertex: state,
                backs: Vec::new(),
            });
            let left = self.leave(state);
            self.open.pop();
            let left = left?;
            let inside = if self.model.composes(state) {
                self.members(state)?
            } else {
                left.inside
            };
            parts.push(Part::Step(Step {
                address: Address::root(),
                element: to,
                via: None,
                takes: self.takes(to),
                inside: (!inside.is_empty()).then_some(Scope {
                    address: Address::root(),
                    holder: to,
                    parts: inside,
                }),
            }));
        }
        Ok(parts)
    }

    // the edges of the data flow graph that point at an element
    fn takes(&self, to: ElementId) -> Vec<EdgeId> {
        (self.model.edges.iter().enumerate())
            .filter(|(_, edge)| edge.target == to && edge.source.vertex().is_some() && edge.def.data().is_some())
            .map(|(index, _)| EdgeId(index))
            .collect()
    }

    fn arrive(&mut self, to: ElementId, via: Option<EdgeId>) -> Result<(Vec<Part>, Reached), Diags> {
        self.check_materialization(to)?;
        let at = via.map_or(range(self.model, to), |edge| self.model.edges[edge.0].range);
        if let ElementId::Connection(first, last) = to {
            let edges: Vec<_> = (first.0..=last.0).map(EdgeId).collect();
            let mut conditions = Vec::new();
            let mut parts = Vec::new();
            let mut reached = Reached::default();
            let mut targets = Vec::new();
            for &edge in &edges {
                let site = self.site(ElementId::Edge(edge));
                match self.traversal(edge).unwrap_or_else(|| traverse(&site)) {
                    Traversal::Forward { to, guard } => {
                        conditions.extend(guard);
                        if !targets.contains(&to) {
                            targets.push(to);
                            let (arrived, seen) = self.arrive(to, Some(edge))?;
                            parts.extend(arrived);
                            reached.extend(seen);
                        }
                    }
                    Traversal::Back { to, guard, bound } => {
                        conditions.extend(guard);
                        self.back(edge, to, bound)?;
                    }
                }
            }
            let branch = Branch {
                address: Address::root(),
                edges,
                parts,
            };
            return Ok((
                vec![Part::Split(Split {
                    segment: None,
                    address: Address::root(),
                    by: to,
                    routing: Routing::Where {
                        conditions: vec![conditions],
                        disjoint: false,
                    },
                    branches: vec![branch],
                })],
                reached,
            ));
        }
        if let ElementId::Edge(edge) = to {
            let mut left = Left::default();
            let traversal = self.traversal(edge).unwrap_or_else(|| traverse(&self.site(to)));
            self.follow(to, edge, traversal, &mut left)?;
            left.inside.extend(left.after);
            return Ok((left.inside, left.reached));
        }
        let Some(vertex) = to.vertex() else {
            return Err(fail(at, "control arrives at a vertex"));
        };
        if self.open.iter().any(|open| open.vertex == vertex) {
            return Err(fail(
                at,
                "control returns to a step it came through without a recognized return to its loop header",
            ));
        }
        let composes = self.model.composes(vertex);
        if !composes
            && self
                .model
                .kind_of(to)
                .container()
                .is_some_and(|c| c.entries(&self.site(to)).is_empty())
        {
            return Err(fail(at, "a graph receiving control needs an entry"));
        }
        self.open.push(Open {
            vertex,
            backs: Vec::new(),
        });
        let left = if (self.boundary)(vertex) {
            Ok(Left::default())
        } else {
            self.leave(vertex)
        };
        let backs = self.open.pop().map(|open| open.backs).unwrap_or_default();
        let mut left = left?;
        if composes {
            left.inside = self.members(vertex)?;
        }
        let takes = self.takes(to);
        if self
            .model
            .kind_of(to)
            .endpoint()
            .is_some_and(|endpoint| endpoint.arrive(&self.site(to)) == Arrival::Members)
        {
            let mut parts = Vec::new();
            let mut reached = left.reached;
            self.open.push(Open {
                vertex,
                backs: Vec::new(),
            });
            for member in self.model.vertices[vertex.0].members.vertices.clone() {
                let (arrived, seen) = self.arrive(member.into(), via)?;
                parts.extend(arrived);
                reached.extend(seen);
            }
            self.open.pop();
            parts.extend(left.inside);
            parts.extend(left.after);
            return Ok((parts, reached));
        }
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
            parts = vec![Part::Loop(Loop {
                address: Address::root(),
                header: to,
                back: backs,
                parts,
            })];
        }
        let mut reached = left.reached;
        reached.vertices.insert(vertex);
        Ok((parts, reached))
    }

    // notes an edge that loops back to a step still open
    fn back(&mut self, edge: EdgeId, to: ElementId, bound: Option<BindingId>) -> Result<(), Diags> {
        let head = to
            .vertex()
            .and_then(|vertex| self.open.iter_mut().find(|open| open.vertex == vertex));
        let Some(head) = head else {
            return Err(fail(
                self.model.edges[edge.0].range,
                "a back edge returns to a vertex that leads to it",
            ));
        };
        head.backs.push(Back { edge, bound });
        Ok(())
    }

    fn edge_rank(&self, edge: EdgeId) -> (bool, i64) {
        match self.site(ElementId::Edge(edge)).value("rank") {
            Some(Value::Num(Number::Int(rank))) => (false, *rank),
            _ => (true, 0),
        }
    }

    // everything that leaves a step, in the order written
    fn leave(&mut self, vertex: VertexId) -> Result<Left, Diags> {
        let from = ElementId::Vertex(vertex);
        let kind = self.model.kind_of(from);
        let entries = kind.container().map(|container| container.entries(&self.site(from)));
        let mut ways: Vec<(usize, Way)> = Vec::new();
        // a state of a member is left as its member moves, so only what runs inside it follows here
        let state = self.states.contains(&vertex);
        for (index, edge) in self.model.edges.iter().enumerate() {
            if edge.source == from
                && edge.split.is_none()
                && (!state || edge.def.call().is_some())
                && !entries.as_ref().is_some_and(|entries| entries.contains(&EdgeId(index)))
            {
                ways.push((index, Way::Edge(EdgeId(index))));
            }
        }
        for (index, split) in self.model.splits.iter().enumerate() {
            if split.source == from && !state {
                let first = split.branches.iter().flatten().map(|edge| edge.0).min();
                ways.push((first.unwrap_or(usize::MAX), Way::Split(SplitId(index))));
            }
        }
        let mut left = Left::default();
        // Rank whole edge paths and individual split branches at this departure.
        // The parts below an edge keep their own departure order.
        let mut paths = Vec::new();
        let mut splits = Vec::new();
        for (position, way) in ways {
            let mut outgoing = Left::default();
            let rank = match way {
                Way::Edge(edge) => {
                    self.edge(from, edge, &mut outgoing)?;
                    self.edge_rank(edge)
                }
                Way::Split(split) => {
                    self.split(split, &mut outgoing)?;
                    self.model.splits[split.0]
                        .branches
                        .iter()
                        .flatten()
                        .map(|edge| self.edge_rank(*edge))
                        .min()
                        .unwrap_or((true, 0))
                }
            };
            for (inside, mut parts) in [(true, outgoing.inside), (false, outgoing.after)] {
                if parts.is_empty() {
                    continue;
                }
                if matches!(way, Way::Split(_))
                    && matches!(parts.as_slice(), [Part::Split(split)] if !split.branches.is_empty())
                {
                    let Some(Part::Split(mut split)) = parts.pop() else {
                        unreachable!()
                    };
                    let branches = std::mem::take(&mut split.branches);
                    let total = branches.len();
                    let slot = splits.len();
                    splits.push(split);
                    for (index, branch) in branches.into_iter().enumerate() {
                        let key = branch.edges.first().map_or((rank, position), |e| (self.edge_rank(*e), e.0));
                        paths.push((
                            key,
                            inside,
                            Departure::Branch {
                                slot,
                                index,
                                total,
                                branch,
                            },
                        ));
                    }
                } else {
                    paths.push(((rank, position), inside, Departure::Path(parts)));
                }
            }
            left.reached.extend(outgoing.reached);
        }
        paths.sort_by_key(|(key, _, _)| *key);
        for (_, inside, path) in paths {
            let dest = if inside { &mut left.inside } else { &mut left.after };
            match path {
                Departure::Path(parts) => dest.extend(parts),
                Departure::Branch {
                    slot,
                    index,
                    total,
                    branch,
                } => {
                    let template = &splits[slot];
                    if let Some(Part::Split(previous)) = dest.last_mut()
                        && previous.by == template.by
                        && previous
                            .segment
                            .is_some_and(|segment| segment.first + previous.branches.len() == index)
                    {
                        previous.branches.push(branch);
                        if previous.branches.len() == total {
                            previous.segment = None;
                        }
                    } else {
                        dest.push(Part::Split(Split {
                            branches: vec![branch],
                            segment: (total > 1).then_some(SplitSegment { first: index, total }),
                            ..template.clone()
                        }));
                    }
                }
            }
        }
        if let Some(mut entries) = entries {
            entries.sort_by_key(|e| self.edge_rank(*e));
            let mut inner = Left::default();
            for entry in entries {
                self.edge(from, entry, &mut inner)?;
            }
            inner.inside.extend(inner.after);
            left.reached.extend(inner.reached);
            let mut onward = std::mem::take(&mut left.inside);
            onward.append(&mut left.after);
            left.inside = inner.inside;
            if !onward.is_empty() {
                left.after.push(Part::Split(Split {
                    segment: None,
                    address: Address::root(),
                    by: from,
                    routing: Routing::Exited,
                    branches: vec![Branch {
                        address: Address::root(),
                        edges: Vec::new(),
                        parts: onward,
                    }],
                }));
            }
        }
        left.reached.vertices.insert(vertex);
        // a join goes after the innermost step that leads to all of its inputs
        loop {
            let ready = (self.model.joins.iter().enumerate()).find(|(index, join)| {
                !left.reached.joins.contains(&JoinId(*index))
                    && !join.inputs.is_empty()
                    && (join.inputs.iter()).all(|input| {
                        self.model.edges[input.0]
                            .source
                            .vertex()
                            .is_some_and(|source| left.reached.vertices.contains(&source))
                            || traversed(&left.inside, *input).is_some()
                            || traversed(&left.after, *input).is_some()
                    })
            });
            let Some((index, _)) = ready else { break };
            self.join(JoinId(index), &mut left)?;
        }
        Ok(left)
    }

    // an edge a step states by itself
    fn edge(&mut self, from: ElementId, edge: EdgeId, left: &mut Left) -> Result<(), Diags> {
        let Some(traversal) = self.traversal(edge) else {
            return Ok(());
        };
        self.follow(from, edge, traversal, left)
    }

    fn follow(&mut self, from: ElementId, edge: EdgeId, traversal: Traversal, left: &mut Left) -> Result<(), Diags> {
        let guarded = |guard: Option<BindingId>, parts: Vec<Part>| {
            Part::Split(Split {
                segment: None,
                address: Address::root(),
                by: from,
                routing: match guard {
                    Some(guard) => Routing::Where {
                        conditions: vec![vec![guard]],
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
            Traversal::Forward { guard, .. } if self.model.edges[edge.0].def.cancel().is_some() => {
                left.after.push(guarded(guard, Vec::new()));
            }
            Traversal::Forward { to, guard }
                if self
                    .model
                    .kind_of(to)
                    .container()
                    .is_some_and(|c| c.exits(&self.site(to)).contains(&edge)) =>
            {
                left.after.push(guarded(guard, Vec::new()));
            }
            Traversal::Forward {
                to: ElementId::Join(_),
                guard,
            } => {
                left.after.push(guarded(guard, Vec::new()));
            }
            Traversal::Forward { to, guard } => {
                let (parts, reached) = self.arrive(to, Some(edge))?;
                left.reached.extend(reached);
                let site = self.site(ElementId::Edge(edge));
                let parts = if guard.is_some()
                    || site.property("event").is_some()
                    || site.property("after").is_some()
                    || matches!(to, ElementId::Edge(_) | ElementId::Connection(_, _))
                {
                    vec![guarded(guard, parts)]
                } else {
                    parts
                };
                if self.nests(edge) {
                    left.inside.extend(parts);
                } else {
                    left.after.extend(parts);
                }
            }
            Traversal::Back { to, guard, bound } => {
                self.back(edge, to, bound)?;
                left.after.push(guarded(guard, Vec::new()));
            }
        }
        Ok(())
    }

    fn split(&mut self, split: SplitId, left: &mut Left) -> Result<(), Diags> {
        let element = ElementId::Split(split);
        let kind = self.model.kind_of(element);
        let (mut routing, instancing) = match kind.split() {
            Some(join) => (join.route(&self.site(element)), join.instances(&self.site(element))),
            None => (route(&self.site(element)), None),
        };
        let mut branches = Vec::new();
        let (mut inside, mut after) = (false, false);
        let authored = &self.model.splits[split.0].branches;
        let mut order: Vec<_> = (0..authored.len()).collect();
        order.sort_by_key(|i| authored[*i].iter().map(|e| self.edge_rank(*e)).min());
        if order.iter().copied().ne(0..order.len()) {
            match &mut routing {
                Routing::Where { conditions, .. } if conditions.len() == order.len() => {
                    *conditions = order.iter().map(|i| conditions[*i].clone()).collect();
                }
                Routing::OneOf(weights) if weights.len() == order.len() => {
                    *weights = order.iter().map(|i| weights[*i].clone()).collect();
                }
                Routing::Where { .. } | Routing::OneOf(_) => {
                    return Err(fail(
                        self.model.splits[split.0].range,
                        "split routing must supply one entry per ordered branch",
                    ));
                }
                _ => (),
            }
        }
        for index in order {
            let mut edges = authored[index].clone();
            edges.sort_by_key(|e| self.edge_rank(*e));
            let mut parts = Vec::new();
            let mut targets = Vec::new();
            for edge in &edges {
                match self.traversal(*edge) {
                    Some(_) if self.model.edges[edge.0].def.cancel().is_some() => after = true,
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
                    Some(Traversal::Back { to, bound, .. }) => self.back(*edge, to, bound)?,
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
                self.model.splits[split.0].range,
                "the branches of one split go the same way, all inside their source or all after it",
            ));
        }
        let mut part = Part::Split(Split {
            segment: None,
            address: Address::root(),
            by: element,
            routing,
            branches,
        });
        if let Some(how) = instancing {
            part = Part::Instances(Instances {
                address: Address::root(),
                by: element,
                how,
                expanded: None,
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

    fn join(&mut self, id: JoinId, left: &mut Left) -> Result<(), Diags> {
        let element = ElementId::Join(id);
        let join = &self.model.joins[id.0];
        let (inputs, target) = (join.inputs.clone(), join.target);
        let kind = self.model.kind_of(element);
        let enabled = match kind.join() {
            Some(join) => join.enabled(&self.site(element)),
            None => enabled(&self.site(element)),
        };
        left.reached.joins.insert(id);
        let (parts, reached) = if let ElementId::Split(split) = target {
            let mut outgoing = Left::default();
            self.split(split, &mut outgoing)?;
            outgoing.inside.extend(outgoing.after);
            (outgoing.inside, outgoing.reached)
        } else {
            self.arrive(target, None)?
        };
        left.reached.extend(reached);
        // the join sits where its inputs are traversed: inside the step when they all are
        let within = !left.inside.is_empty() && inputs.iter().all(|input| traversed(&left.inside, *input).is_some());
        let join = Part::Join(Join {
            address: Address::root(),
            join: id,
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
            left.inside.push(join);
        } else {
            left.after.push(join);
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
            Part::Split(split) => {
                for (position, branch) in split.branches.iter_mut().enumerate() {
                    branch.address = own.child(position);
                    address(&mut branch.parts, &branch.address);
                }
                split.address = own;
            }
            Part::Loop(Loop { address: at, parts, .. }) | Part::Instances(Instances { address: at, parts, .. }) => {
                address(parts, &own);
                *at = own;
            }
            Part::Join(join) => {
                address(&mut join.parts, &own);
                join.address = own;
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
            Part::Split(split) => split.branches.iter().rev().find_map(|branch| {
                (branch.edges.contains(&edge).then_some(&branch.address)).or_else(|| traversed(&branch.parts, edge))
            }),
            Part::Loop(Loop { parts, .. }) | Part::Instances(Instances { parts, .. }) => traversed(parts, edge),
            Part::Join(join) => traversed(&join.parts, edge),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

// names the place of every input of every join, once every part has its address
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
            Part::Split(split) => {
                for branch in &mut split.branches {
                    place(model, &mut branch.parts)?;
                }
            }
            Part::Loop(Loop { parts, .. }) | Part::Instances(Instances { parts, .. }) => place(model, parts)?,
            Part::Join(join) => {
                for input in &mut join.inputs {
                    input.place = traversed(before, input.edge).cloned().ok_or_else(|| {
                        fail(
                            model.joins[join.join.0].range,
                            "a join waits on an edge that control never traverses",
                        )
                    })?;
                }
                place(model, &mut join.parts)?;
            }
        }
    }
    Ok(())
}

/// How a read finds what it reads, decided from the plan before anything runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Resolved {
    /// The reader itself, or something it sits inside: the same occurrence.
    Same,
    /// A step in the reader's own iteration of every loop and instances around both.
    Round,
    /// The iteration before the reader's, for a value carried iteration a loop.
    Previous,
    /// The last iteration of a loop the reader comes after.
    Last,
    /// Every iteration before the reader's.
    History,
    /// Nothing: the step is on another branch of a split that takes one.
    Nothing,
    /// A step that occurs several times, with nothing to say which is meant.
    Ambiguous,
    /// An element the plan does not reach, read as written once for the run.
    Written,
    /// A state of a member of a composition, the latest time it was reached: at or before
    /// the reader for a reader inside the composition, and the last time for one outside.
    Latest,
}

/// Where a read resolves: how, and the places in the plan it goes between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reach {
    /// How the read finds what it reads.
    pub how: Resolved,
    /// The step or scope read, when the plan has it.
    pub target: Option<Address>,
    /// The part the search goes down from: the deepest part that holds the reader and the target.
    /// For a iteration before or every earlier iteration, the loop, instances or join whose iterations they are.
    pub from: Address,
    /// Whether the target may not have occurred, because a branch or a join lies on the way down.
    pub optional: bool,
}

/// One read of a value, with where it resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    /// The part of the plan that reads.
    pub reader: Address,
    /// The value read.
    pub binding: BindingId,
    /// Where it resolves.
    pub reach: Reach,
}

/// A read met several occurrences with nothing to say which is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ambiguous;

// what lies at one prefix of an address
enum Stop<'p> {
    Step(&'p Step),
    Scope(&'p Scope),
    Split(&'p Split),
    Branch,
    Loop(&'p Loop),
    Instances,
    Join(&'p Join),
}

impl Plan {
    // what lies at each prefix of an address, outermost first
    fn trail(&self, address: &Address) -> Vec<Stop<'_>> {
        let mut stops = Vec::new();
        let mut parts = &self.root.parts[..];
        let mut indexes = address.indexes().iter();
        while let Some(index) = indexes.next() {
            let Some(part) = parts.get(*index) else { break };
            parts = match part {
                Part::Step(step) => {
                    stops.push(Stop::Step(step));
                    step.inside.as_ref().map_or(&[][..], |inside| &inside.parts)
                }
                Part::Scope(scope) => {
                    stops.push(Stop::Scope(scope));
                    &scope.parts
                }
                Part::Split(split) => {
                    stops.push(Stop::Split(split));
                    let Some(branch) = indexes.next().and_then(|index| split.branches.get(*index)) else {
                        break;
                    };
                    stops.push(Stop::Branch);
                    &branch.parts
                }
                Part::Loop(part) => {
                    stops.push(Stop::Loop(part));
                    &part.parts
                }
                Part::Instances(part) => {
                    stops.push(Stop::Instances);
                    &part.parts
                }
                Part::Join(join) => {
                    stops.push(Stop::Join(join));
                    &join.parts
                }
            };
        }
        stops
    }

    // where an element is a step, nearest to a reader when it is a step at several places
    fn nearest(&self, reader: &Address, element: ElementId) -> Option<Address> {
        let shared = |address: &&Address| shared(address, reader);
        (self.steps().into_iter())
            .filter(|step| step.element == element)
            .map(|step| &step.address)
            .max_by_key(shared)
            .cloned()
    }

    // How the way down to a target reads, from a part that holds it and is a prefix of
    // its address of some length: the reader's own iteration, the last iteration of a loop, or
    // ambiguous, and whether the target may not be there.
    fn below(&self, depth: usize, target: &Address) -> (Resolved, bool) {
        let stops = self.trail(target);
        let (mut how, mut optional) = (Resolved::Round, false);
        for stop in stops.iter().take(stops.len().saturating_sub(1)).skip(depth) {
            match stop {
                Stop::Branch => optional = true,
                // a step after a loop reads the iteration the loop ended on
                Stop::Loop(_) if how == Resolved::Round => how = Resolved::Last,
                Stop::Loop(_) => {}
                Stop::Instances => how = Resolved::Ambiguous,
                Stop::Join(join) => {
                    if join.repeats(self) {
                        how = Resolved::Ambiguous;
                    } else {
                        optional = true;
                    }
                }
                Stop::Step(_) | Stop::Scope(_) | Stop::Split(_) => {}
            }
        }
        (how, optional)
    }

    /// Where a read of an element resolves, as seen from a part of the plan.
    ///
    /// The reader, or a step or scope it sits inside, is the same occurrence. Any other
    /// step is found by going down from the deepest part that holds both: in the
    /// reader's own iteration of every loop and instances around both, in the last iteration of a loop the
    /// reader comes after, and not at all when the way down enters iterations the reader
    /// is outside of. An element that is a step at several places is read at the one
    /// nearest the reader.
    pub fn reach(&self, reader: &Address, element: ElementId) -> Reach {
        let stops = self.trail(reader);
        let around = (stops.iter().enumerate().rev()).find_map(|(index, stop)| match stop {
            Stop::Step(step) if step.element == element => Some(index + 1),
            Stop::Scope(scope) if scope.holder == element => Some(index + 1),
            _ => None,
        });
        let around = around.or((self.root.holder == element).then_some(0));
        if let Some(length) = around {
            let at = Address(reader.0[..length].to_vec());
            return Reach {
                how: Resolved::Same,
                target: Some(at.clone()),
                from: at,
                optional: false,
            };
        }
        let Some(target) = self.nearest(reader, element) else {
            return Reach {
                how: Resolved::Written,
                target: None,
                from: Address::root(),
                optional: false,
            };
        };
        let depth = shared(&target, reader);
        let from = Address(target.0[..depth].to_vec());
        // the two sit on different branches of one split
        let apart = match depth.checked_sub(1).and_then(|index| stops.get(index)) {
            Some(Stop::Split(split)) if reader.0.len() > depth => Some(split),
            _ => None,
        };
        let one = apart.is_some_and(|split| matches!(split.routing, Routing::OneOf(_) | Routing::Where { disjoint: true, .. }));
        let (how, optional) = self.below(depth, &target);
        // the two part ways inside a composition, where what was reached when is only known in a run
        let between = self.trail(&target);
        let composed = (depth == 0 && self.compositions.contains(&self.root.holder))
            || (between.iter().take(between.len().saturating_sub(1)))
                .skip(depth.saturating_sub(1))
                .any(|stop| matches!(stop, Stop::Step(step) if self.compositions.contains(&step.element)));
        if composed {
            return Reach {
                how: Resolved::Latest,
                target: Some(target),
                from,
                optional: true,
            };
        }
        Reach {
            how: if one { Resolved::Nothing } else { how },
            target: Some(target),
            from,
            optional: optional || one,
        }
    }

    /// Where a step at the head of a loop reads a value an edge carries back to it:
    /// the source of the edge, in the iteration before the reader's.
    ///
    /// Nothing when the reader is not the head of a loop.
    pub fn carried(&self, reader: &Address, source: ElementId) -> Option<Reach> {
        let stops = self.trail(reader);
        let Some(Stop::Step(step)) = stops.last() else {
            return None;
        };
        let depth = (stops.iter().enumerate().rev()).find_map(|(index, stop)| match stop {
            Stop::Loop(part) if part.header == step.element => Some(index + 1),
            _ => None,
        })?;
        Some(self.rounds_before(reader, depth, source, Resolved::Previous))
    }

    /// Where a read of the history of an element resolves: the step in every iteration
    /// before the reader's, of the innermost loop, instances or join that holds both.
    ///
    /// Nothing when the plan does not reach the element or no loop, instances or join holds both.
    pub fn history(&self, reader: &Address, element: ElementId) -> Option<Reach> {
        let target = self.nearest(reader, element)?;
        let stops = self.trail(reader);
        let depth = (stops.iter().enumerate().rev()).find_map(|(index, stop)| match stop {
            Stop::Loop(_) | Stop::Instances | Stop::Join(_)
                if target.0.len() > index + 1 && target.0[..=index] == reader.0[..=index] =>
            {
                Some(index + 1)
            }
            _ => None,
        })?;
        Some(self.rounds_before(reader, depth, element, Resolved::History))
    }

    // a read of an element in other iterations of the loop, instances or join at a prefix of the reader's address
    fn rounds_before(&self, reader: &Address, depth: usize, element: ElementId, how: Resolved) -> Reach {
        let from = Address(reader.0[..depth].to_vec());
        let Some(target) = self.nearest(reader, element) else {
            return Reach {
                how: Resolved::Written,
                target: None,
                from,
                optional: false,
            };
        };
        if !target.within(&from) {
            // the element is outside the iterations, so every iteration reads it the way the reader does
            return self.reach(reader, element);
        }
        let (below, optional) = self.below(depth, &target);
        Reach {
            how: if below == Resolved::Ambiguous { below } else { how },
            target: Some(target),
            from,
            optional,
        }
    }
}

// how many child indexes two addresses share from the root
fn shared(left: &Address, right: &Address) -> usize {
    (left.0.iter().zip(&right.0))
        .take_while(|(left, right)| left == right)
        .count()
}

/// Says where every read of a plan resolves, before anything runs.
///
/// A read is a value one part of the plan computes from another value: a field that
/// names another field, a guard, a number of iterations, a value an edge carries. The
/// pass follows each from the part that reads it. [`run`] resolves every read the
/// same way, so a read this pass calls ambiguous fails in every run that makes it.
pub fn resolve(model: &Model, plan: &Plan) -> Vec<Read> {
    let mut resolver = Resolver {
        model,
        plan,
        seen: BTreeSet::new(),
        reads: Vec::new(),
    };
    resolver.computes(&Address::root(), plan.root.holder);
    resolver.parts(&plan.root.parts);
    resolver.reads
}

struct Resolver<'a> {
    model: &'a Model,
    plan: &'a Plan,
    // each value already followed from each part
    seen: BTreeSet<(Address, BindingId)>,
    reads: Vec<Read>,
}

impl Resolver<'_> {
    fn parts(&mut self, parts: &[Part]) {
        for part in parts {
            match part {
                Part::Step(step) => {
                    self.computes(&step.address, step.element);
                    if let Some(inside) = &step.inside {
                        self.parts(&inside.parts);
                    }
                }
                Part::Scope(scope) => self.parts(&scope.parts),
                Part::Split(split) => split.branches.iter().for_each(|branch| self.parts(&branch.parts)),
                Part::Loop(Loop { parts, .. }) | Part::Instances(Instances { parts, .. }) => self.parts(parts),
                Part::Join(join) => {
                    // a join computes its own values where it is, and its key where each input arrives
                    let element = ElementId::Join(join.join);
                    for binding in properties(self.model, element).to_vec() {
                        self.follow(&join.address, binding);
                        for input in &join.inputs {
                            self.follow(&input.place, binding);
                        }
                    }
                    self.parts(&join.parts);
                }
            }
        }
    }

    // everything computed where an element is: its own values and those of the edges and splits that leave it
    fn computes(&mut self, at: &Address, element: ElementId) {
        for (index, binding) in self.model.bindings.iter().enumerate() {
            let site = match binding.owner {
                ElementId::Edge(edge) => self.model.edges[edge.0].source,
                ElementId::Split(split) => self.model.splits[split.0].source,
                owner => owner,
            };
            if site == element && !matches!(binding.owner, ElementId::Join(_)) {
                self.follow(at, BindingId(index));
            }
        }
    }

    // follows the reads a value makes when it is computed at a part
    fn follow(&mut self, at: &Address, binding: BindingId) {
        if !self.seen.insert((at.clone(), binding)) {
            return;
        }
        let value = &self.model.bindings[binding.0].value;
        self.value(at, value);
    }

    fn read(&mut self, at: &Address, binding: BindingId) {
        let owner = self.model.bindings[binding.0].owner;
        let site = match owner {
            ElementId::Edge(edge) => Some(self.model.edges[edge.0].source),
            ElementId::Split(split) => Some(self.model.splits[split.0].source),
            ElementId::Join(_) => None,
            owner => Some(owner),
        };
        let reach = match site {
            Some(site) => self.plan.reach(at, site),
            // a join is read where it is asked
            None => Reach {
                how: Resolved::Same,
                target: Some(at.clone()),
                from: at.clone(),
                optional: false,
            },
        };
        let next = match reach.how {
            Resolved::Written => Some(Address::root()),
            Resolved::Nothing | Resolved::Ambiguous => None,
            _ => reach.target.clone(),
        };
        self.reads.push(Read {
            reader: at.clone(),
            binding,
            reach,
        });
        if let Some(next) = next {
            self.follow(&next, binding);
        }
    }

    fn value(&mut self, at: &Address, value: &Value) {
        match value {
            Value::BindingRef(binding, _) => self.read(at, *binding),
            Value::Template(template) => {
                for part in &template.parts {
                    if let Piece::BindingRef(binding) = part {
                        self.read(at, *binding);
                    }
                }
            }
            Value::Input { binding, .. } => self.input(at, *binding),
            Value::Context { owner, path } => self.context(at, *owner, path),
            _ => {}
        }
        for operand in value.operands() {
            self.value(at, operand);
        }
    }

    // the values the edges of the data flow graph feed to a field
    fn input(&mut self, at: &Address, binding: BindingId) {
        let Some(Stop::Step(step)) = self.plan.trail(at).pop() else {
            return;
        };
        for edge in step.takes.clone() {
            let element = ElementId::Edge(edge);
            let Some(data) = (self.model.kind_of(element).data()).map(|data| data.carry(&Site::new(self.model, element)))
            else {
                continue;
            };
            let (Some(value), true) = (data.value, data.into == Some(binding)) else {
                continue;
            };
            if !(data.back || self.plan.is_back(self.model, edge)) {
                self.read(at, value);
            } else if let Some(reach) = self.plan.carried(at, self.model.edges[edge.0].source) {
                let next = match reach.how {
                    Resolved::Written => Some(Address::root()),
                    Resolved::Ambiguous | Resolved::Nothing => None,
                    _ => reach.target.clone(),
                };
                self.reads.push(Read {
                    reader: at.clone(),
                    binding: value,
                    reach,
                });
                if let Some(next) = next {
                    self.follow(&next, value);
                }
            }
        }
    }

    fn context(&mut self, at: &Address, owner: ElementId, path: &[String]) {
        let ElementId::Vertex(vertex) = owner else { return };
        let Some(key) = path.first() else { return };
        // a value a definition supplies for the key is read like any other
        let supply = (self.model.context.get(vertex.0).into_iter().flatten()).find(|supply| supply.key == *key);
        if let Some(supply) = supply {
            let supplied: Vec<_> = (self.model.context_values.iter())
                .filter(|value| value.key == *key && supply.suppliers.contains(&value.owner))
                .map(|value| value.binding)
                .collect();
            if let [binding] = supplied.as_slice() {
                return self.read(at, *binding);
            }
        }
        if key == "history"
            && let Some(element) = path.get(1).and_then(|name| self.model.lookup(name, Some(owner)))
            && let Some(reach) = self.plan.history(at, element)
            && let ElementId::Vertex(read) = element
        {
            for binding in self.model.vertices[read.0].fields.clone() {
                self.reads.push(Read {
                    reader: at.clone(),
                    binding,
                    reach: reach.clone(),
                });
                if let Some(target) = &reach.target {
                    self.follow(target, binding);
                }
            }
        }
    }
}

fn earlier(occurrences: &[Occurrence], reader: usize, reach: &Reach) -> Result<Vec<Option<usize>>, Ambiguous> {
    let Some(target) = &reach.target else {
        return Ok(Vec::new());
    };
    if reach.how == Resolved::Ambiguous {
        return Err(Ambiguous);
    }
    (before(occurrences, reader, &reach.from).into_iter())
        .map(|round| down(occurrences, round, target))
        .collect()
}

// Follows an address down the occurrences from one of them that holds it. Nothing
// means the target did not occur, as on a branch not taken. Of the iterations of a
// loop or of instances it takes the last, and of a join the one time it went on.
fn down(occurrences: &[Occurrence], from: usize, target: &Address) -> Result<Option<usize>, Ambiguous> {
    let indexes = target.indexes();
    let mut at = from;
    loop {
        let occurrence = &occurrences[at];
        match (&occurrence.what, occurrence.children.as_slice()) {
            (Occurred::Loop | Occurred::Instances, rounds) => match rounds.last() {
                Some(last) => {
                    at = *last;
                    continue;
                }
                None => return Ok(None),
            },
            (Occurred::Join, []) => return Ok(None),
            (Occurred::Join, [only]) => {
                at = *only;
                continue;
            }
            (Occurred::Join, _) => return Err(Ambiguous),
            _ => {}
        }
        let depth = occurrence.address.indexes().len();
        if depth >= indexes.len() {
            return Ok(Some(at));
        }
        let child =
            (occurrence.children.iter().copied()).find(|child| occurrences[*child].address.indexes() == &indexes[..=depth]);
        match child {
            Some(child) => at = child,
            None => return Ok(None),
        }
    }
}

// the nearest occurrence at an address that an occurrence is or sits inside
fn around(occurrences: &[Occurrence], from: usize, address: &Address) -> Option<usize> {
    let mut at = Some(from);
    while let Some(index) = at {
        if occurrences[index].address == *address {
            return Some(index);
        }
        at = occurrences[index].parent;
    }
    None
}

// the iterations of a loop or of instances, or the firings of a join, before the one an occurrence sits in
fn before(occurrences: &[Occurrence], from: usize, rounds: &Address) -> Vec<usize> {
    let mut at = Some(from);
    while let Some(index) = at {
        let occurrence = &occurrences[index];
        if occurrence.address == *rounds
            && matches!(occurrence.what, Occurred::Round { .. } | Occurred::Firing { .. })
            && let Some(parent) = occurrence.parent
        {
            return (occurrences[parent].children.iter().copied())
                .take_while(|round| *round != index)
                .collect();
        }
        at = occurrence.parent;
    }
    Vec::new()
}

fn find(occurrences: &[Occurrence], reader: usize, reach: &Reach) -> Result<Option<usize>, Ambiguous> {
    let target = reach.target.as_ref();
    match reach.how {
        Resolved::Written => Ok(Some(0)),
        Resolved::Nothing => Ok(None),
        Resolved::Ambiguous => Err(Ambiguous),
        Resolved::Same => {
            let mut at = Some(reader);
            while let Some(index) = at {
                let occurrence = &occurrences[index];
                if Some(&occurrence.address) == target
                    && matches!(occurrence.what, Occurred::Step { .. } | Occurred::Scope { .. })
                {
                    return Ok(Some(index));
                }
                at = occurrence.parent;
            }
            Ok(None)
        }
        Resolved::Latest => {
            let Some(target) = target else { return Ok(None) };
            let within = |index: usize, holder: usize| {
                std::iter::successors(Some(index), |at| occurrences[*at].parent).any(|at| at == holder)
            };
            // the composition around the reader, when the reader is in one of its moves
            let mut moved = false;
            let holder = std::iter::successors(Some(reader), |at| occurrences[*at].parent).find(|at| {
                let occurrence = &occurrences[*at];
                moved |= matches!(occurrence.what, Occurred::Move { .. });
                moved
                    && !matches!(occurrence.what, Occurred::Move { .. })
                    && target.within(&occurrence.address)
                    && occurrence.address != *target
                    && occurrences[*at]
                        .children
                        .iter()
                        .any(|child| matches!(occurrences[*child].what, Occurred::Step { .. }))
                    && occurrences[*at]
                        .parent
                        .is_none_or(|parent| occurrences[parent].address != occurrence.address)
            });
            let (first, last) = match holder {
                Some(holder) => (holder, reader),
                None => (around(occurrences, reader, &reach.from).unwrap_or(0), occurrences.len() - 1),
            };
            Ok((first..=last).rev().find(|index| {
                occurrences[*index].address == *target
                    && matches!(occurrences[*index].what, Occurred::Step { .. })
                    && within(*index, first)
            }))
        }
        Resolved::Round | Resolved::Last => match (around(occurrences, reader, &reach.from), target) {
            (Some(from), Some(target)) => down(occurrences, from, target),
            _ => Ok(None),
        },
        Resolved::Previous | Resolved::History => match (before(occurrences, reader, &reach.from).last(), target) {
            (Some(round), Some(target)) => down(occurrences, *round, target),
            _ => Ok(None),
        },
    }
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
    /// A value of the provider's own, which the language carries and does not look inside.
    Foreign(Foreign),
}

/// A float as text: always with a point or an exponent, so it still reads as a float.
///
/// A nonzero float below 0.00001 in magnitude or from 1e16 up is written with an
/// exponent, which has a sign when it is positive and no leading zeros.
pub fn float_text(value: f64) -> String {
    let size = value.abs();
    if size != 0.0 && !(1e-5..1e16).contains(&size) {
        let text = format!("{value:e}");
        return match text.split_once('e') {
            Some((digits, exponent)) if !exponent.starts_with('-') => format!("{digits}e+{exponent}"),
            _ => text,
        };
    }
    let text = value.to_string();
    if text.contains('.') { text } else { format!("{text}.0") }
}

/// A value of a provider's own, such as a file to attach.
///
/// The language hands it on unchanged. When an expression indexes, slices or spreads
/// one, the run asks the [`Environment`] what it holds. Two are equal when they are
/// the same value handed on, not when they hold equal things.
#[derive(Clone)]
pub struct Foreign(Arc<dyn std::any::Any + Send + Sync>);

impl Foreign {
    /// Wraps a provider's value.
    pub fn new<T: std::any::Any + Send + Sync>(value: T) -> Self {
        Self(Arc::new(value))
    }

    /// The provider's value, when it is of the type asked for.
    pub fn get<T: std::any::Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }
}

impl std::fmt::Debug for Foreign {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Foreign")
    }
}

impl PartialEq for Foreign {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Datum {
    /// The entry of an object under a key.
    pub fn get(&self, key: &str) -> Option<&Datum> {
        match self {
            Self::Object(entries) => entries.iter().find(|(name, _)| name == key).map(|(_, value)| value),
            _ => None,
        }
    }

    /// Whether two values hold the same thing. The order an object's entries were written in does not count.
    pub fn same(&self, other: &Datum) -> bool {
        match (self, other) {
            (Self::Array(left), Self::Array(right)) => {
                left.len() == right.len() && left.iter().zip(right).all(|(left, right)| left.same(right))
            }
            (Self::Object(left), Self::Object(right)) => {
                left.len() == right.len()
                    && (left.iter()).all(|(key, value)| other.get(key).is_some_and(|found| value.same(found)))
            }
            _ => self == other,
        }
    }

    // the text of a scalar inside other text, a float keeps its point
    fn text(&self) -> Option<String> {
        match self {
            Self::Str(text) => Some(text.clone()),
            Self::Int(value) => Some(value.to_string()),
            Self::Float(value) => Some(float_text(*value)),
            Self::Bool(value) => Some(value.to_string()),
            _ => None,
        }
    }

    /// The number a datum is, when it is one.
    pub fn number(&self) -> Option<f64> {
        match self {
            Self::Int(value) => Some(*value as f64),
            Self::Float(value) => Some(*value),
            _ => None,
        }
    }
}

/// Where in a run something is computed: a place in the plan, in one iteration of each loop and instances around it.
///
/// The same position names the same computation in every run, which is what makes a
/// draw repeatable.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Position {
    /// The index of the run.
    pub run: usize,
    /// The part of the plan.
    pub address: Address,
    /// The iteration of each loop and instances and the firing of each join around the part, outermost first.
    pub rounds: Vec<usize>,
    /// The field or property being computed, or nothing for a split among branches.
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

/// Ordered, disjoint intervals of elapsed time, including both endpoints.
pub type Windows = Vec<std::ops::RangeInclusive<Duration>>;

/// Merge overlapping and adjacent intervals into disjoint windows.
pub fn union(mut ranges: Windows) -> Windows {
    ranges.sort_by_key(|range| *range.start());
    let mut result: Windows = Vec::new();
    for range in ranges {
        if let Some(last) = result.last_mut()
            && *range.start() <= last.end().saturating_add(Duration::from_nanos(1))
        {
            *last = *last.start()..=(*last.end()).max(*range.end());
        } else {
            result.push(range);
        }
    }
    result
}

/// Both lists are ordered and disjoint. A shared endpoint is one possible instant.
pub fn intersect(mut left: &[std::ops::RangeInclusive<Duration>], mut right: &[std::ops::RangeInclusive<Duration>]) -> Windows {
    let mut common = Vec::new();
    while let (Some(a), Some(b)) = (left.first(), right.first()) {
        let first = (*a.start()).max(*b.start());
        let last = (*a.end()).min(*b.end());
        if first <= last {
            common.push(first..=last);
        }
        if a.end() <= b.end() {
            left = &left[1..];
        }
        if b.end() <= a.end() {
            right = &right[1..];
        }
    }
    common
}

#[test]
fn shared_windows_keep_single_instants_and_skip_gaps() {
    let t = Duration::from_nanos;
    let left = [t(1)..=t(3), t(7)..=t(10)];
    let right = [t(3)..=t(4), t(6)..=t(8), t(10)..=Duration::MAX];
    let expected = [t(3)..=t(3), t(7)..=t(8), t(10)..=t(10)];
    assert_eq!(intersect(&left, &right), expected);
    assert_eq!(intersect(&right, &left), expected);
    assert!(intersect(&left, &[t(4)..=t(6)]).is_empty());
}

/// The provider's side of a run: everything the language cannot compute from the model.
///
/// An answer depends on what is asked and where, and on nothing else, so the same run
/// always gives the same result.
pub trait Environment {
    /// Time on the provider clock, measured from the start of this run.
    fn now(&self, _at: &Position) -> Duration {
        Duration::ZERO
    }

    /// The next matching event at or after the earliest eligible time for this occurrence.
    fn event(&self, _at: &Position, _name: &str, _earliest: Duration) -> Option<Duration> {
        None
    }

    /// Time spent in a composition through its most recent move, including provider work.
    fn elapsed(&self, _so_far: &Outcome, _composition: VertexId, _last: usize) -> Result<Option<Duration>, String> {
        Ok(None)
    }

    /// Times when a clock condition holds. Ordinary guards use expression evaluation.
    fn windows(&self, _binding: BindingId) -> Option<Windows> {
        None
    }

    /// Whether the current state forbids the passage of time.
    fn urgent(&self, _state: VertexId) -> bool {
        false
    }

    /// Whether a state of a member keeps time: what leaves it waits until its time is up.
    ///
    /// A provider that keeps time answers. Nothing keeps time without one.
    fn keeps_time(&self, _state: VertexId) -> bool {
        false
    }

    /// The seconds a state that keeps time takes on one visit, from the properties it states.
    fn timer(&self, _at: &Position, _state: VertexId, _stated: &[(String, Datum)]) -> Result<f64, String> {
        Err("no provider here keeps time".to_owned())
    }

    /// A value of a step the environment is told when the step is arrived at, before anything after it runs.
    fn settles(&self, _step: VertexId) -> Option<BindingId> {
        None
    }

    /// Prepare the environment before evaluating the value requested by `settles`.
    /// The last occurrence is the step being entered. Only fields requested by
    /// `on_completion` are available on earlier steps.
    fn arriving(&self, _so_far: &Outcome) -> Result<(), String> {
        Ok(())
    }

    /// A scheduler can defer this arrival before any offer is evaluated.
    /// The next resume polls the same occurrence with its inputs still untouched.
    fn poll_arrival(&self, so_far: &Outcome) -> Poll<Result<(), String>> {
        Poll::Ready(self.arriving(so_far))
    }

    /// A field to evaluate when the step finishes so later arrivals can use it.
    fn on_completion(&self, _step: VertexId) -> Option<BindingId> {
        None
    }

    /// What a value of a step came to, told once where the step is arrived at.
    fn settled(&self, _at: &Position, _step: VertexId, _value: &Datum) -> Result<(), String> {
        Ok(())
    }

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

    /// A value the environment gives in place of one that is written, in one run.
    ///
    /// It is asked once for each value where the value is computed, and the answer
    /// stands for the written expression in every read. Nothing means the value is
    /// computed as written.
    fn instead(&self, _run: usize, _binding: BindingId) -> Option<Answer> {
        None
    }

    /// What a value of the provider's own holds, for an expression that indexes,
    /// slices or spreads it.
    fn open(&self, _value: &Foreign) -> Result<Datum, String> {
        Err("this value cannot be looked inside".to_owned())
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
    /// The element whose value was being computed, when it happened in a value.
    pub owner: Option<ElementId>,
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
    PartialUnmet,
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
    /// A negative number of iterations.
    NegativeCount,
    /// A number of iterations that is not an integer.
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
    /// A read inside a value that is null.
    NullRead,
    /// A value of the wrong shape for where it is used.
    Shape,
    /// A read of a step that ran several times, from outside the iterations it ran in.
    Ambiguous,
    /// A context key nothing supplies.
    Unsupplied,
    /// A member of a composition emitted an action its partner could not accept where it was.
    IllegalState,
    /// The members of a composition stopped short of their exits with no member able to move.
    Deadlock,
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
            Self::PartialUnmet => "a join closed without enough distinct inputs",
            Self::LoopLimit => "a loop ran more iterations than its limit",
            Self::LoopBudget => "a loop with no limit ran 10000 iterations",
            Self::TypeMismatch => "a value fed to a field is not of the field's type",
            Self::Unfed => "a field that takes a fed value has no edge that feeds it",
            Self::DivisionByZero => "expression divides by zero",
            Self::NonFinite => "expression result overflowed or is not finite",
            Self::IndexOutOfBounds => "array index is out of bounds",
            Self::NonIntegerIndex => "array index is not an integer",
            Self::MissingKey => "object key is not present",
            Self::NullRead => {
                "this reads inside a value that is null here, and a step that was refused or did not run has no output, so check first, as in `step.error == null ? step.output.field : ...`"
            }
            Self::NonIntegerSliceBound => "slice bound is not an integer",
            Self::NegativeSliceBound => "slice bound is negative",
            Self::NegativeCount => "the number of iterations is negative",
            Self::NonIntegerCount => "the number of iterations is not an integer",
            Self::ClampBounds => "clamp bounds are out of order",
            Self::EmptySeparator => "split separator is empty",
            Self::JoinElement => "join element is not a string, number, or boolean",
            Self::InvalidRender => "render requires balanced braces and named string, number, or boolean values",
            Self::InvalidCompose => "compose parts must be strings or null",
            Self::InvalidSample => "sample count must be an integer between zero and the array length",
            Self::Circular => "values read each other in a circle",
            Self::Shape => "a value has the wrong shape for where it is used",
            Self::Ambiguous => "a vertex that runs several times is read from outside the iterations it runs in",
            Self::Unsupplied => "nothing supplies this context key",
            Self::IllegalState => "a member emitted an action its partner could not accept",
            Self::Deadlock => "the members of a composition stopped short of their exits",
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
    /// How many of the failures, from the first, stopped a part of the plan. The rest
    /// only kept a field from being computed, and each is listed by the occurrence
    /// whose field it is.
    pub halted: usize,
    /// The steps that kept time by themselves, outside a composition: the occurrence of
    /// each and the time it took. What follows such a step starts that much later.
    pub held: Vec<(usize, Duration)>,
}

/// One thing that happened in a run.
#[derive(Debug, Clone, PartialEq)]
pub struct Occurrence {
    /// The part of the plan that occurred. A iteration has the address of its loop or instances and
    /// a firing that of its join.
    pub address: Address,
    /// The occurrence this one sits inside, or nothing for the root.
    pub parent: Option<usize>,
    /// The occurrences inside this one, in order.
    pub children: Vec<usize>,
    /// The fields of this occurrence that could not be computed, each with the position of its failure in the outcome's failures.
    pub failed: Vec<(String, usize)>,
    /// The combined member outputs of this container occurrence.
    pub gathered: Option<Datum>,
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
        /// The content fields of the root of the plan, each with the value it came to. Empty for any other scope.
        yielded: Vec<(String, Datum)>,
    },
    /// An element was arrived at.
    Step {
        /// The element.
        element: ElementId,
        /// The content fields of the element, each with the value it came to.
        yielded: Vec<(String, Datum)>,
    },
    /// A split was made. Each branch taken is a child.
    Split,
    /// A branch of a split was taken.
    Branch {
        /// The position of the branch in its split.
        index: usize,
    },
    /// A loop was reached. Each iteration is a iteration, and a child.
    Loop,
    /// Instances were started. Each instance is a iteration, and a child.
    Instances,
    /// One iteration: an iteration of a loop, or one instance.
    Round {
        /// The position of the iteration, from zero.
        index: usize,
        /// The number of iterations, or for a loop the number so far.
        count: usize,
    },
    /// One move of a member of a composition. The state it arrives at is a child.
    Move {
        /// The position of the move among the moves of its composition. Every member starts in move zero,
        /// and the two members of a shared action have the same position.
        index: usize,
        /// The edge the member took, or its entry for the start.
        via: EdgeId,
        /// The action, for a member that emits or accepts one: an object with `kind`, `member` and the action's fields.
        action: Option<Datum>,
        /// The time the member took before it moved, for one whose rate is timed.
        waited: Duration,
    },
    /// A join was reached. Each time it went on is a child.
    Join,
    /// A join went on once.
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

    /// The occurrence a read resolves to, as seen from the occurrence that reads.
    ///
    /// Nothing means what is read did not occur, as on a branch not taken. A read of
    /// the iteration before finds nothing in the first iteration, and a read of every earlier
    /// iteration finds the latest of them. [`Outcome::earlier`] gives them all.
    pub fn find(&self, reader: usize, reach: &Reach) -> Result<Option<usize>, Ambiguous> {
        find(&self.occurrences, reader, reach)
    }

    /// The occurrence a read of every earlier iteration resolves to in each of them, oldest first.
    pub fn earlier(&self, reader: usize, reach: &Reach) -> Result<Vec<Option<usize>>, Ambiguous> {
        earlier(&self.occurrences, reader, reach)
    }

    /// The value a step occurrence yielded for a field. The root of the plan yields its own fields too.
    pub fn yielded(&self, occurrence: usize, field: &str) -> Option<&Datum> {
        match &self.occurrences[occurrence].what {
            Occurred::Step { yielded, .. } | Occurred::Scope { yielded, .. } => {
                yielded.iter().find(|(name, _)| name == field).map(|(_, value)| value)
            }
            _ => None,
        }
    }
}

// where an expression was written, for the expressions that keep their place
fn written(value: &Value) -> Option<SrcRange> {
    match value {
        Value::BindingRef(_, range)
        | Value::DefinitionRef { range, .. }
        | Value::GraphRef { range, .. }
        | Value::Func { range, .. }
        | Value::Unary { range, .. }
        | Value::Binary { range, .. }
        | Value::Index { range, .. }
        | Value::Slice { range, .. } => Some(*range),
        _ => None,
    }
}

/// Runs a plan once.
///
/// The plan is one [`unfold`] made of the same model. The result is a tree of
/// occurrences: which steps were arrived at and what each yielded, which branches
/// were taken, how many iterations each loop and instances went, and when each join went on. The same
/// model, plan, environment and index always give the same result. Running many
/// times is the caller's loop.
///
/// A split, a number of iterations and a loop's guard are computed when control
/// reaches them. What a step yields is computed once every occurrence exists, so a
/// field may read a step that comes later. A value is computed once where it is and
/// kept. A failure is recorded and stops the part it happened in. A run in which a
/// loop went round ten thousand times with no limit yields nothing.
pub fn run(model: &Model, plan: &Plan, environment: &dyn Environment, index: usize) -> Outcome {
    let mut walk = Box::pin(execute(model, plan, environment, index, false));
    match walk.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(outcome) => outcome,
        Poll::Pending => unreachable!("a synchronous walk never suspends"),
    }
}

/// A walk that can pause at an arrival while other walks run.
pub struct Execution<'a> {
    walk: std::pin::Pin<Box<dyn Future<Output = Outcome> + 'a>>,
}

impl<'a> Execution<'a> {
    /// Start a walk with the same inputs and draw positions as [run].
    pub fn new(model: &'a Model, plan: &'a Plan, environment: impl Environment + 'a, index: usize) -> Self {
        Self {
            walk: Box::pin(async move { execute(model, plan, &environment, index, true).await }),
        }
    }

    /// Run until the environment defers an arrival or the walk finishes.
    /// After the environment is ready, resume to continue at that arrival.
    pub fn resume(&mut self) -> Poll<Outcome> {
        self.walk.as_mut().poll(&mut Context::from_waker(Waker::noop()))
    }
}

async fn execute(model: &Model, plan: &Plan, environment: &dyn Environment, index: usize, suspend: bool) -> Outcome {
    let mut runner = Runner {
        suspend,
        model,
        plan,
        environment,
        run: index,
        reaches: HashMap::new(),
        stepped: plan.steps().into_iter().map(|step| step.element).collect(),
        occurrences: Vec::new(),
        held: Vec::new(),
        failures: Vec::new(),
        values: HashMap::new(),
        items: HashMap::new(),
        collecting: Vec::new(),
        folding: Vec::new(),
        repeating: Vec::new(),
        exited: BTreeSet::new(),
        continuations: Vec::new(),
        again: HashMap::new(),
        pending: Vec::new(),
        time: Duration::ZERO,
        timed_sources: model
            .edges
            .iter()
            .enumerate()
            .filter(|(id, _)| Site::new(model, ElementId::Edge(EdgeId(*id))).property("after").is_some())
            .map(|(_, edge)| edge.source)
            .collect(),
        finished: HashMap::new(),
        kept: Vec::new(),
        folds: Vec::new(),
        actions: HashMap::new(),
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
            yielded: Vec::new(),
        },
        Held::Nothing,
    );
    runner.finish(root, plan.root.holder);
    match plan.root.holder.vertex().filter(|vertex| model.composes(*vertex)) {
        Some(composition) => {
            let states = runner.compose(composition, &plan.root.parts, root).await;
            Box::pin(runner.parts(&plan.root.parts[states..], root)).await;
        }
        None => Box::pin(runner.parts(&plan.root.parts, root)).await,
    }
    runner.settle(root).await;
    let halted = runner.failures.len();
    runner.yields();
    if model.vertices.iter().any(|n| n.def.container().is_some()) {
        runner.gather();
    }
    Outcome {
        occurrences: runner.occurrences,
        failures: runner.failures,
        halted,
        held: runner.kept,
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
    Loop(&'a Loop),
    Instances,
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

struct WaitingBranch<'a> {
    due: Duration,
    split: usize,
    index: usize,
    branch: &'a Branch,
}

struct Runner<'a> {
    suspend: bool,
    model: &'a Model,
    environment: &'a dyn Environment,
    plan: &'a Plan,
    run: usize,
    // where each read resolves, by the element read and the part that reads
    reaches: HashMap<ElementId, HashMap<Address, Reach>>,
    // the elements the plan steps through
    stepped: BTreeSet<ElementId>,
    occurrences: Vec<Occurrence>,
    // for each occurrence, the part of the plan it is
    held: Vec<Held<'a>>,
    failures: Vec<Failure>,
    // each value, by where it was computed
    values: HashMap<(usize, BindingId), Slot>,
    // the collection of each instances part that has one, by its occurrence
    items: HashMap<usize, Vec<Datum>>,
    collecting: Vec<(ElementId, Datum, usize, usize)>,
    folding: Vec<(ElementId, Datum, Datum)>,
    repeating: Vec<(ElementId, Vec<Datum>, Datum)>,
    // the back edges traversed in each iteration of a loop
    exited: BTreeSet<usize>,
    continuations: Vec<(usize, usize, &'a Split)>,
    again: HashMap<usize, Vec<EdgeId>>,
    pending: Vec<WaitingBranch<'a>>,
    // the steps that kept time by themselves, each with the time it took
    kept: Vec<(usize, Duration)>,
    time: Duration,
    timed_sources: BTreeSet<ElementId>,
    finished: HashMap<usize, Duration>,
    // the running value and the arrival of each fold being computed, innermost last
    folds: Vec<(Datum, Datum)>,
    // the actions each composition has seen, by its occurrence, each with the position of its move
    actions: HashMap<usize, Vec<(usize, Datum)>>,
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
            failed: Vec::new(),
            gathered: None,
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
            owner: self.cx.binding.map(|binding| self.model.bindings[binding.0].owner),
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
        self.note(failure);
    }

    // notes a failure once, and gives its position among the failures
    fn note(&mut self, failure: Failure) -> usize {
        match self.failures.iter().position(|known| *known == failure) {
            Some(position) => position,
            None => {
                self.failures.push(failure);
                self.failures.len() - 1
            }
        }
    }

    // computes something at a site that is not a value of its own, such as the rule of a split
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

    // the iteration of each loop and instances and the firing of each join around an occurrence, outermost first
    fn rounds(&self, site: usize) -> Vec<usize> {
        let mut rounds = Vec::new();
        let mut at = Some(site);
        while let Some(index) = at {
            match self.occurrences[index].what {
                Occurred::Round { index, .. } | Occurred::Firing { index, .. } | Occurred::Move { index, .. } => {
                    rounds.push(index)
                }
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

    async fn parts(&mut self, parts: &'a [Part], frame: usize) {
        let mut routes = HashMap::new();
        for part in parts {
            match part {
                Part::Step(step) => Box::pin(self.step(step, frame)).await,
                Part::Scope(scope) => {
                    let inside = self.add(
                        Some(frame),
                        scope.address.clone(),
                        Occurred::Scope {
                            holder: scope.holder,
                            yielded: Vec::new(),
                        },
                        Held::Nothing,
                    );
                    Box::pin(self.parts(&scope.parts, inside)).await;
                }
                Part::Split(split) => {
                    if matches!(split.routing, Routing::Exited)
                        && let holder = self.graph_holder(frame, split.by)
                        && self.waiting_inside(holder)
                    {
                        self.continuations.push((holder, frame, split));
                    } else {
                        Box::pin(self.split(split, frame, &mut routes)).await;
                    }
                }
                Part::Loop(part) => self.looped(part, frame).await,
                Part::Instances(part) => self.instances(part, frame).await,
                Part::Join(join) => {
                    self.join(join, frame).await;
                }
            }
        }
    }

    async fn step(&mut self, step: &'a Step, frame: usize) {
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
        // only a vertex runs, the other endpoints cannot be arrived at yet
        if arrival != Arrival::Runs {
            return self.record(Failure {
                kind: FailureKind::Unsupported,
                range: range(self.model, step.element),
                at: step.address.clone(),
                owner: None,
                detail: None,
            });
        }
        // A step that keeps time takes it here. As a state of a member it is timed by the composition.
        if let ElementId::Vertex(vertex) = step.element
            && !matches!(self.occurrences[frame].what, Occurred::Move { .. })
            && self.environment.keeps_time(vertex)
        {
            let mut stated = Vec::new();
            for binding in &self.model.vertices[vertex.0].props {
                if let [key] = self.model.bindings[binding.0].path.as_slice() {
                    match self.force(occurrence, *binding) {
                        Ok(value) => stated.push((key.clone(), value)),
                        Err(failure) => return self.record(failure),
                    }
                }
            }
            let asked = Position {
                run: self.run,
                address: step.address.clone(),
                rounds: self.rounds(occurrence),
                binding: None,
                draw: 0,
            };
            let took = (self.environment.timer(&asked, vertex, &stated))
                .and_then(|seconds| Duration::try_from_secs_f64(seconds).map_err(|error| error.to_string()));
            match took {
                Ok(took) => self.kept.push((occurrence, took)),
                Err(detail) => {
                    let refused = self.refused(detail, range(self.model, step.element));
                    return self.record(refused);
                }
            }
        }
        // what the environment is told of the step is worked out here, in the order steps are arrived at
        if let ElementId::Vertex(vertex) = step.element
            && let Some(binding) = self.environment.settles(vertex)
        {
            let so_far = Outcome {
                occurrences: std::mem::take(&mut self.occurrences),
                failures: Vec::new(),
                halted: 0,
                held: std::mem::take(&mut self.kept),
            };
            let arrived = if self.suspend {
                std::future::poll_fn(|_| self.environment.poll_arrival(&so_far)).await
            } else {
                self.environment.arriving(&so_far)
            };
            self.occurrences = so_far.occurrences;
            self.kept = so_far.held;
            if let Err(detail) = arrived {
                let refused = self.refused(detail, range(self.model, step.element));
                return self.record(refused);
            }
            let told = Position {
                run: self.run,
                address: step.address.clone(),
                rounds: self.rounds(occurrence),
                binding: None,
                draw: 0,
            };
            match self.force(occurrence, binding) {
                Ok(value) => {
                    if let Err(detail) = self.environment.settled(&told, vertex, &value) {
                        let refused = self.refused(detail, range(self.model, step.element));
                        return self.record(refused);
                    }
                }
                Err(failure) => return self.record(failure),
            }
        }
        if let Some(inside) = &step.inside {
            match step.element.vertex().filter(|vertex| self.model.composes(*vertex)) {
                Some(composition) => {
                    self.compose(composition, &inside.parts, occurrence).await;
                }
                None => Box::pin(self.parts(&inside.parts, occurrence)).await,
            }
            if kind.container().is_none() {
                self.settle(occurrence).await;
            }
        }
        if let ElementId::Vertex(vertex) = step.element
            && let Some(binding) = self.environment.on_completion(vertex)
            && let [name] = self.model.bindings[binding.0].path.as_slice()
            && let Ok(value) = self.force(occurrence, binding)
            && let Occurred::Step { yielded, .. } = &mut self.occurrences[occurrence].what
        {
            yielded.push((name.clone(), value));
        }
        self.finish(occurrence, step.element);
    }

    // ---- composition ----

    // Walks the members of a composition together until every member is at an exit.
    // The parts start with a step for each state of each member, and their number is returned.
    async fn compose(&mut self, composition: VertexId, parts: &'a [Part], occurrence: usize) -> usize {
        let at = range(self.model, composition.into());
        let address = self.occurrences[occurrence].address.clone();
        let stop = |this: &mut Self, kind: FailureKind, range: SrcRange, detail: Option<String>| {
            this.record(Failure {
                kind,
                range,
                at: address.clone(),
                owner: None,
                detail,
            });
        };
        let layout = match self.model.composition(composition) {
            Ok(layout) => layout,
            Err(_) => {
                stop(self, FailureKind::Unsupported, at, None);
                return 0;
            }
        };
        let count: usize = layout.members.iter().map(|member| member.states.len()).sum();
        let mut states: HashMap<VertexId, &'a Step> = HashMap::new();
        for part in parts.iter().take(count) {
            if let Part::Step(step) = part
                && let ElementId::Vertex(vertex) = step.element
            {
                states.insert(vertex, step);
            }
        }
        // an occurrence for each member, and for each composition that is a member
        let mut holders: HashMap<VertexId, usize> = HashMap::from([(composition, occurrence)]);
        let mut homes = Vec::new();
        for member in &layout.members {
            let mut parent = occurrence;
            for holder in member.holders.iter().skip(1).chain([&member.graph]) {
                parent = match holders.get(holder) {
                    Some(known) => *known,
                    None => {
                        let what = Occurred::Step {
                            element: (*holder).into(),
                            yielded: Vec::new(),
                        };
                        let made = self.add(Some(parent), address.clone(), what, Held::Nothing);
                        holders.insert(*holder, made);
                        made
                    }
                };
            }
            homes.push(parent);
        }
        let name = |vertex: VertexId| self.model.label(vertex).to_owned();
        // where each member is: its state, and the occurrence of its arrival there
        let mut current: Vec<(VertexId, usize)> = Vec::new();
        for (index, member) in layout.members.iter().enumerate() {
            let entered = Occurred::Move {
                index: 0,
                via: member.entry,
                action: None,
                waited: Duration::ZERO,
            };
            let arrived = self
                .arrive(homes[index], &address, entered, states.get(&member.start).copied())
                .await;
            current.push((member.start, arrived));
        }
        let position = |this: &Self, index: usize, draw: usize| {
            let mut rounds = this.rounds(occurrence);
            rounds.push(index);
            Position {
                run: this.run,
                address: address.clone(),
                rounds,
                binding: None,
                draw,
            }
        };
        let mut index = 0;
        let mut elapsed = Duration::ZERO;
        let invariant = |state: VertexId| {
            Site::new(self.model, state.into())
                .property("invariant")
                .and_then(|id| self.environment.windows(id))
        };
        let allowed = |step: &Move| {
            let guard = Site::new(self.model, ElementId::Edge(step.edge))
                .property("guard")
                .and_then(|id| self.environment.windows(id));
            match (guard, invariant(step.to)) {
                (Some(a), Some(b)) => Some(intersect(&a, &b)),
                (a, b) => a.or(b),
            }
        };
        let constrained = layout.members.iter().any(|member| {
            member.states.iter().any(|state| invariant(*state).is_some())
                || member.moves.values().flatten().any(|step| allowed(step).is_some())
        });
        // the time left on the timer of the state each member is in, while something waits on it
        let mut pending: Vec<Option<f64>> = vec![None; layout.members.len()];
        // the step each member has settled on, kept until the member moves or the step is closed to it
        let mut settled: Vec<Option<EdgeId>> = vec![None; layout.members.len()];
        loop {
            if constrained {
                let last = homes
                    .iter()
                    .filter_map(|home| self.occurrences[*home].children.last())
                    .copied()
                    .max()
                    .unwrap_or(occurrence);
                let so_far = Outcome {
                    occurrences: std::mem::take(&mut self.occurrences),
                    failures: Vec::new(),
                    halted: 0,
                    held: std::mem::take(&mut self.kept),
                };
                let observed = self.environment.elapsed(&so_far, composition, last);
                self.occurrences = so_far.occurrences;
                self.kept = so_far.held;
                match observed {
                    Ok(Some(time)) => elapsed = time.max(elapsed),
                    Ok(None) => {}
                    Err(detail) => {
                        let failure = self.refused(detail, at);
                        self.record(failure);
                        return count;
                    }
                }
            }
            let positions = || {
                current
                    .iter()
                    .enumerate()
                    .map(|(i, (state, _))| format!("`{}` at `{}`", name(layout.members[i].graph), name(*state)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let mut deadline = Duration::MAX;
            for &(state, _) in &current {
                if self.environment.urgent(state) {
                    deadline = elapsed;
                }
                if let Some(ranges) = invariant(state) {
                    let Some(range) = ranges.iter().find(|range| range.contains(&elapsed)) else {
                        stop(
                            self,
                            FailureKind::Deadlock,
                            at,
                            Some(format!("`{}` violates its invariant", name(state))),
                        );
                        return count;
                    };
                    deadline = deadline.min(*range.end());
                }
            }
            let mut windows = HashMap::new();
            // the steps each member can take by itself, with their weights
            let mut movers: Vec<(usize, Vec<(&Move, f64)>)> = Vec::new();
            let mut waits = false;
            // whether a member has a step that waits on the member that times it
            let mut held = false;
            for (member, automaton) in layout.members.iter().enumerate() {
                let (state, site) = current[member];
                let steps: Vec<&Move> = automaton.moves.get(&state).into_iter().flatten().collect();
                waits |= steps.iter().any(|step| layout.open(self.model, step));
                let own: Vec<_> = (steps.into_iter())
                    .filter(|step| matches!(step.role, Role::Internal | Role::Emit))
                    .collect();
                let eligible = match self.eligible(site, &own, 0.0) {
                    Ok(eligible) => eligible,
                    Err(failure) => {
                        self.record(failure);
                        return count;
                    }
                };
                // an action that is timed happens where the member that times it has an edge for it
                let mut ready = Vec::new();
                for (step, weight) in eligible {
                    let action = &self.model.edges[step.edge.0].kind;
                    let timers: &[usize] = match step.role {
                        Role::Emit => layout.timers(member, action),
                        _ => &[],
                    };
                    let mut common = vec![elapsed..=deadline];
                    if let Some(ranges) = allowed(step) {
                        common = intersect(&common, &ranges);
                    }
                    let partner = (step.role == Role::Emit).then(|| layout.partner(member, action)).flatten();
                    for peer in partner.into_iter().chain(timers.iter().copied()) {
                        let (state, there) = current[peer];
                        let ways = if Some(peer) == partner {
                            let ways = layout.accepting(self.model, peer, state, action);
                            if !ways.iter().any(|way| allowed(way).is_some()) {
                                continue;
                            }
                            ways
                        } else {
                            layout.timing(self.model, peer, state, action)
                        };
                        let choices = match self.eligible(there, &ways, 1.0) {
                            Ok(choices) => choices,
                            Err(failure) => {
                                self.record(failure);
                                return count;
                            }
                        };
                        let alternatives = choices
                            .into_iter()
                            .flat_map(|(way, _)| allowed(way).unwrap_or_else(|| vec![elapsed..=deadline]))
                            .collect();
                        common = intersect(&common, &union(alternatives));
                    }
                    if common.is_empty() {
                        held = true;
                        continue;
                    }
                    windows.insert(step.edge, common);
                    ready.push((step, weight));
                }
                if !ready.is_empty() {
                    movers.push((member, ready));
                }
            }
            // a member that only times the others does not hold the composition open
            let active = movers.iter().any(|(member, _)| !layout.members[*member].passive());
            if movers.is_empty() || (!active && !held) {
                let short: Vec<String> = (0..current.len())
                    .filter(|member| !layout.members[*member].passive())
                    .filter(|member| !layout.members[*member].exits.contains(&current[*member].0))
                    .map(|member| format!("`{}` at `{}`", name(layout.members[member].graph), name(current[member].0)))
                    .collect();
                if short.is_empty() {
                    self.exited.insert(occurrence);
                } else if !waits {
                    let detail = if let Some((state, _)) = current.iter().find(|(state, _)| self.environment.urgent(*state)) {
                        format!(
                            "urgent state `{}` cannot wait and no member can move with {}",
                            name(*state),
                            positions()
                        )
                    } else if held {
                        format!("no shared action window with {}", positions())
                    } else {
                        format!("no member can move and {} is not at an exit", short.join(" and "))
                    };
                    stop(self, FailureKind::Deadlock, at, Some(detail));
                }
                return count;
            }
            index += 1;
            if index > LOOP_BUDGET {
                stop(
                    self,
                    FailureKind::LoopBudget,
                    at,
                    Some(format!("composition exceeded its move budget with {}", positions())),
                );
                return count;
            }
            // wait on both timers and drop elapsed time when nobody's waiting
            let mut running = vec![false; layout.members.len()];
            let mut available = HashMap::new();
            for (member, choices) in &mut movers {
                for (step, _) in choices.iter() {
                    let action = &self.model.edges[step.edge.0].kind;
                    let timers: &[usize] = match step.role {
                        Role::Emit => layout.timers(*member, action),
                        _ => &[],
                    };
                    let mut delay: Option<f64> = None;
                    for keeper in [*member].into_iter().chain(timers.iter().copied()) {
                        let (state, there) = current[keeper];
                        if !self.environment.keeps_time(state) {
                            continue;
                        }
                        let left = match pending[keeper] {
                            Some(left) => left,
                            None => {
                                let mut stated = Vec::new();
                                for binding in &self.model.vertices[state.0].props {
                                    if let [key] = self.model.bindings[binding.0].path.as_slice() {
                                        if key == "invariant" || key == "urgent" {
                                            continue;
                                        }
                                        match self.force(there, *binding) {
                                            Ok(value) => stated.push((key.clone(), value)),
                                            Err(failure) => {
                                                self.record(failure);
                                                return count;
                                            }
                                        }
                                    }
                                }
                                let asked = position(self, index, 4 + 2 * keeper);
                                match self.environment.timer(&asked, state, &stated) {
                                    Ok(left) if left.is_finite() && left >= 0.0 => left,
                                    Ok(_) => {
                                        let refused = self.refused("a timer takes a number of seconds".to_owned(), at);
                                        self.record(refused);
                                        return count;
                                    }
                                    Err(detail) => {
                                        let refused = self.refused(detail, range(self.model, state.into()));
                                        self.record(refused);
                                        return count;
                                    }
                                }
                            }
                        };
                        pending[keeper] = Some(left);

                        delay = Some(delay.map_or(left, |longest| longest.max(left)));
                    }
                    let ready =
                        elapsed.saturating_add(Duration::try_from_secs_f64(delay.unwrap_or_default()).unwrap_or(Duration::MAX));
                    let next = windows[&step.edge]
                        .iter()
                        .find(|window| *window.end() >= ready)
                        .map(|window| ready.max(*window.start()));
                    if let Some(when) = next {
                        let wait = (when > elapsed || delay.is_some()).then_some(when - elapsed);
                        available.insert(step.edge, wait);
                    }
                }
                choices.retain(|(step, _)| available.contains_key(&step.edge));
            }
            movers.retain(|(_, choices)| !choices.is_empty());
            if movers.is_empty() {
                stop(
                    self,
                    FailureKind::Deadlock,
                    at,
                    Some(format!(
                        "no shared action window remains after the timers finish with {}",
                        positions()
                    )),
                );
                return count;
            }
            // each member that can move settles on one step, and keeps to it while it can still take it
            let mut steps: Vec<&Move> = Vec::new();
            for (member, ready) in &movers {
                let kept = (settled[*member]).and_then(|edge| ready.iter().find(|(step, _)| step.edge == edge));
                let step = match kept {
                    Some((step, _)) => *step,
                    None => match self.pick_step(ready, position(self, index, 3 + 2 * *member), at) {
                        Ok(step) => step,
                        Err(failure) => {
                            self.record(failure);
                            return count;
                        }
                    },
                };
                settled[*member] = Some(step.edge);
                steps.push(step);
            }
            let mut delays = Vec::new();
            for ((member, _), step) in movers.iter().zip(&steps) {
                running[*member] = true;
                if step.role == Role::Emit {
                    for &timer in layout.timers(*member, &self.model.edges[step.edge.0].kind) {
                        running[timer] = true;
                    }
                }
                delays.push(available[&step.edge]);
            }
            for (keeper, left) in pending.iter_mut().enumerate() {
                if !running[keeper] {
                    *left = None;
                }
            }
            // Steps that wait on no timer go first and take no time, their members drawn by weight.
            // When every step waits on one, the first to finish goes and the others keep what they have left.
            let mut waited = Duration::ZERO;
            let mover = if delays.iter().any(Option::is_none) {
                let mut weights = Vec::new();
                for ((member, _), delay) in movers.iter().zip(&delays) {
                    if delay.is_some() {
                        weights.push(0.0);
                        continue;
                    }
                    let graph = layout.members[*member].graph;
                    let rate = match Site::new(self.model, graph.into()).property("rate") {
                        Some(binding) => self.force(homes[*member], binding),
                        None => Ok(Datum::Int(1)),
                    };
                    match rate.map(|rate| rate.number()) {
                        Ok(Some(rate)) if rate.is_finite() && rate >= 0.0 => weights.push(rate),
                        Ok(_) => {
                            stop(self, FailureKind::InvalidWeight, range(self.model, graph.into()), None);
                            return count;
                        }
                        Err(failure) => {
                            self.record(failure);
                            return count;
                        }
                    }
                }
                self.pick(&weights, position(self, index, 0), at)
            } else {
                let mut first = 0;
                for (place, delay) in delays.iter().enumerate() {
                    if delay < &delays[first] {
                        first = place;
                    }
                }
                let least = delays[first].expect("every step waits on a timer");
                for left in pending.iter_mut().flatten() {
                    *left = (*left - least.as_secs_f64()).max(0.0);
                }
                waited = least;
                elapsed = elapsed.saturating_add(waited);
                Ok(first)
            };
            let (member, step) = match mover {
                Ok(mover) => (movers[mover].0, steps[mover]),
                Err(failure) => {
                    self.record(failure);
                    return count;
                }
            };
            pending[member] = None;
            settled[member] = None;
            let (from, site) = current[member];
            let edge = &self.model.edges[step.edge.0];
            if step.role == Role::Internal {
                let state = states.get(&step.to).copied();
                let moved = Occurred::Move {
                    index,
                    via: step.edge,
                    action: None,
                    waited,
                };
                let arrived = self.arrive(homes[member], &address, moved, state).await;
                current[member] = (step.to, arrived);
                continue;
            }
            // an action: its fields are computed where the emitter is
            let mut fields = Vec::new();
            for binding in &edge.fields {
                let [key] = self.model.bindings[binding.0].path.as_slice() else {
                    continue;
                };
                match self.force(site, *binding) {
                    Ok(value) => fields.push((key.clone(), value)),
                    Err(failure) => self.record(failure),
                }
            }
            let entry = |emitter: VertexId| {
                let mut entry = vec![
                    ("kind".to_owned(), Datum::Str(edge.kind.clone())),
                    ("component".to_owned(), Datum::Str(name(emitter))),
                ];
                entry.extend(fields.iter().cloned());
                Datum::Object(entry)
            };
            let partner = layout.partner(member, &edge.kind);
            let mut accepted = None;
            if let Some(partner) = partner {
                let (state, there) = current[partner];
                let mut accepting = layout.accepting(self.model, partner, state, &edge.kind);
                accepting.retain(|way| allowed(way).is_none_or(|ranges| ranges.iter().any(|range| range.contains(&elapsed))));
                let chosen = (self.eligible(there, &accepting, 1.0)).and_then(|eligible| match eligible.is_empty() {
                    true => Ok(None),
                    false => self.pick_step(&eligible, position(self, index, 2), at).map(Some),
                });
                match chosen {
                    Ok(Some(accept)) => accepted = Some((partner, accept)),
                    Ok(None) => {
                        let detail = format!(
                            "`{}` at `{}` emits `{}`, which `{}` at `{}` cannot accept",
                            name(layout.members[member].graph),
                            name(from),
                            edge.kind,
                            name(layout.members[partner].graph),
                            name(state)
                        );
                        stop(self, FailureKind::IllegalState, edge.range, Some(detail));
                        return count;
                    }
                    Err(failure) => {
                        self.record(failure);
                        return count;
                    }
                }
            }
            // each member that times the action goes with it, by one of its edges for it
            let mut timed = Vec::new();
            for timer in layout.timers(member, &edge.kind) {
                let (state, there) = current[*timer];
                let mut timing = layout.timing(self.model, *timer, state, &edge.kind);
                timing.retain(|way| allowed(way).is_none_or(|ranges| ranges.iter().any(|range| range.contains(&elapsed))));
                let chosen = (self.eligible(there, &timing, 1.0))
                    .and_then(|eligible| self.pick_step(&eligible, position(self, index, 1), at));
                match chosen {
                    Ok(way) => timed.push((*timer, way)),
                    Err(failure) => {
                        self.record(failure);
                        return count;
                    }
                }
            }
            for witness in layout.witnesses(member, partner) {
                let emitter = layout.within(self.model, witness, member);
                (self.actions.entry(holders[&witness]).or_default()).push((index, entry(emitter)));
            }
            let action = entry(layout.members[member].graph);
            let emitted = Occurred::Move {
                index,
                via: step.edge,
                action: Some(action.clone()),
                waited,
            };
            let arrived = self
                .arrive(homes[member], &address, emitted, states.get(&step.to).copied())
                .await;
            current[member] = (step.to, arrived);
            // the members move at once, so the time the emitter took is the only time that passes
            for (other, with) in accepted.into_iter().chain(timed) {
                let went = Occurred::Move {
                    index,
                    via: with.edge,
                    action: Some(action.clone()),
                    waited: Duration::ZERO,
                };
                let arrived = self.arrive(homes[other], &address, went, states.get(&with.to).copied()).await;
                current[other] = (with.to, arrived);
                pending[other] = None;
                settled[other] = None;
            }
        }
    }

    // one move of a member: the move, and inside it the state arrived at
    async fn arrive(&mut self, home: usize, address: &Address, moved: Occurred, state: Option<&'a Step>) -> usize {
        let moved = self.add(Some(home), address.clone(), moved, Held::Nothing);
        let arrived = self.occurrences.len();
        match state {
            Some(step) => Box::pin(self.step(step, moved)).await,
            None => return moved,
        }
        arrived
    }

    // the steps among some whose guards hold where a member is, each with its weight
    fn eligible<'m>(&mut self, site: usize, steps: &[&'m Move], unweighted: f64) -> Computed<Vec<(&'m Move, f64)>> {
        let weighted =
            (steps.iter()).any(|step| Site::new(self.model, ElementId::Edge(step.edge)).property("weight").is_some());
        let mut eligible = Vec::new();
        for step in steps {
            let edge = Site::new(self.model, ElementId::Edge(step.edge));
            let at = self.model.edges[step.edge.0].range;
            if let Some(guard) = edge.property("guard")
                && self.environment.windows(guard).is_none()
            {
                match self.force(site, guard)? {
                    Datum::Bool(true) => {}
                    Datum::Bool(false) => continue,
                    _ => return Err(self.at(site, at, |this| this.failure(FailureKind::Shape, at))),
                }
            }
            let weight = match edge.property("weight") {
                Some(weight) => match self.force(site, weight)?.number() {
                    Some(weight) if weight.is_finite() && weight >= 0.0 => weight,
                    _ => return Err(self.at(site, at, |this| this.failure(FailureKind::InvalidWeight, at))),
                },
                // as in an exclusive split, a step with no weight among weighted ones is never drawn
                None if weighted => unweighted,
                None => 1.0,
            };
            if weight > 0.0 {
                eligible.push((*step, weight));
            }
        }
        Ok(eligible)
    }

    // one position by weight, drawn only when there is a choice
    fn pick(&mut self, weights: &[f64], position: Position, range: SrcRange) -> Computed<usize> {
        if weights.len() == 1 {
            return Ok(0);
        }
        if !weights.iter().any(|weight| *weight > 0.0) {
            return Err(self.failure(FailureKind::InvalidWeight, range));
        }
        let drawn =
            (self.environment.draw(&position, Draw::Weighted(weights))).map_err(|detail| self.refused(detail, range))?;
        match drawn {
            Datum::Int(index) if usize::try_from(index).is_ok_and(|index| index < weights.len()) => Ok(index as usize),
            _ => Err(self.refused("a weighted draw answers with a position".to_owned(), range)),
        }
    }

    fn pick_step<'m>(&mut self, steps: &[(&'m Move, f64)], position: Position, range: SrcRange) -> Computed<&'m Move> {
        let weights: Vec<f64> = steps.iter().map(|(_, weight)| *weight).collect();
        Ok(steps[self.pick(&weights, position, range)?].0)
    }

    // The occurrence of a vertex inside a composition, as an occurrence sees it: the
    // latest at or before the reader for one inside the composition, and the last
    // for one outside. Nothing means the ordinary rule of the plan applies.
    fn composed(&mut self, reader: usize, vertex: VertexId) -> Computed<Option<Option<usize>>> {
        Ok(self.reached(reader, vertex)?.map(|times| times.last().copied()))
    }

    // Every time a vertex inside a composition was reached, as an occurrence sees it, oldest
    // first: up to the reader for one inside the composition, and all of them for one outside.
    // Nothing means the ordinary rule of the plan applies.
    fn reached(&mut self, reader: usize, vertex: VertexId) -> Computed<Option<Vec<usize>>> {
        // a vertex a member holds or the members share is no step, and is read as written
        if !self.stepped.contains(&ElementId::Vertex(vertex)) {
            return Ok(None);
        }
        let mut composition = self.model.containers.get(&ElementId::Vertex(vertex)).copied();
        while let Some(holder) = composition.filter(|holder| !self.model.composes(*holder)) {
            composition = self.model.containers.get(&ElementId::Vertex(holder)).copied();
        }
        let Some(composition) = composition else {
            return Ok(None);
        };
        // up from the reader to the composition, noting the state the reader is in
        let mut at = Some(reader);
        let mut step = None;
        let mut state = None;
        let mut found = None;
        // the occurrence of the state the reader is in, which is the one under its move
        let mut below = reader;
        let mut entered = None;
        while let Some(index) = at {
            match &self.occurrences[index].what {
                Occurred::Step { element, .. } | Occurred::Scope { holder: element, .. }
                    if *element == ElementId::Vertex(composition) =>
                {
                    found = Some(index);
                    break;
                }
                Occurred::Step { element, .. } => step = element.vertex(),
                Occurred::Move { .. } => {
                    state = step;
                    entered = Some(below);
                }
                _ => {}
            }
            below = index;
            at = self.occurrences[index].parent;
        }
        let (holder, bound) = match found {
            Some(holder) => {
                // a vertex inside the state the reader is in is found as the plan says
                let mut around = self.model.containers.get(&ElementId::Vertex(vertex)).copied();
                while let Some(outer) = around.filter(|outer| *outer != composition) {
                    if state == Some(outer) {
                        return Ok(None);
                    }
                    around = self.model.containers.get(&ElementId::Vertex(outer)).copied();
                }
                // a state sees what it has run itself, such as what it calls, up to where it stands
                let mut bound = reader;
                if let Some(entered) = entered {
                    while bound + 1 < self.occurrences.len() && self.inside(bound + 1, entered) {
                        bound += 1;
                    }
                }
                (holder, if state.is_some() { bound } else { usize::MAX })
            }
            None => match self.occurrence_of(reader, composition.into())? {
                Some(holder) => (holder, usize::MAX),
                None => return Ok(Some(Vec::new())),
            },
        };
        let last = bound.min(self.occurrences.len() - 1);
        let times = (holder + 1..=last)
            .filter(|index| {
                matches!(self.occurrences[*index].what, Occurred::Step { element, .. } if element == ElementId::Vertex(vertex))
                    && self.inside(*index, holder)
            })
            .collect();
        Ok(Some(times))
    }

    // the actions the composition around an occurrence has seen, up to the move the occurrence is in
    fn actions_at(&self, site: usize) -> Option<Datum> {
        let mut at = Some(site);
        let mut bound = None;
        while let Some(index) = at {
            match &self.occurrences[index].what {
                Occurred::Move { index: moved, .. } => bound = Some(*moved),
                Occurred::Step {
                    element: ElementId::Vertex(vertex),
                    ..
                }
                | Occurred::Scope {
                    holder: ElementId::Vertex(vertex),
                    ..
                } if self.model.composes(*vertex) => {
                    let seen = self.actions.get(&index).map(Vec::as_slice).unwrap_or_default();
                    return Some(Datum::Array(
                        (seen.iter())
                            .filter(|(moved, _)| bound.is_none_or(|bound| *moved <= bound))
                            .map(|(_, action)| action.clone())
                            .collect(),
                    ));
                }
                _ => {}
            }
            at = self.occurrences[index].parent;
        }
        None
    }

    fn finish(&mut self, occurrence: usize, element: ElementId) {
        if self.timed_sources.contains(&element) {
            let position = Position {
                run: self.run,
                address: self.occurrences[occurrence].address.clone(),
                rounds: self.rounds(occurrence),
                binding: None,
                draw: 0,
            };
            self.finished
                .insert(occurrence, self.time.max(self.environment.now(&position)));
        }
    }

    async fn split(&mut self, split: &'a Split, frame: usize, routes: &mut HashMap<ElementId, (usize, Vec<usize>)>) {
        let first = split.routing_index(0);
        if first == 0 {
            routes.remove(&split.by);
            let at = range(self.model, split.by);
            let taken = match self.at(frame, at, |this| this.route(split)) {
                Ok(taken) => taken,
                Err(failure) => return self.record(failure),
            };
            let occurrence = self.add(Some(frame), split.address.clone(), Occurred::Split, Held::Nothing);
            routes.insert(split.by, (occurrence, taken));
        }
        let Some((occurrence, taken)) = routes.get(&split.by) else {
            return;
        };
        let occurrence = *occurrence;
        for (local, branch) in split.branches.iter().enumerate() {
            let index = first + local;
            if taken.binary_search(&index).is_err() {
                continue;
            }
            match self.at(frame, range(self.model, split.by), |this| this.ready(branch)) {
                Ok(Some(due)) if due > self.time => self.pending.push(WaitingBranch {
                    due,
                    split: occurrence,
                    index,
                    branch,
                }),
                Ok(Some(_)) => self.take_branch(occurrence, index, branch).await,
                Ok(None) => {}
                Err(error) => self.record(error),
            }
        }
    }

    fn ready(&mut self, branch: &Branch) -> Computed<Option<Duration>> {
        let mut due = self.time;
        for edge in &branch.edges {
            let site = Site::new(self.model, ElementId::Edge(*edge));
            let (delay, event) = (site.property("after"), site.property("event"));
            if delay.is_none() && event.is_none() {
                continue;
            }
            let position = Position {
                run: self.run,
                address: branch.address.clone(),
                rounds: self.rounds(self.cx.site),
                binding: None,
                draw: 0,
            };
            let start = if delay.is_some() {
                let source = self.model.edges[edge.0].source;
                let mut frame = Some(self.cx.site);
                let mut finished = None;
                while let Some(at) = frame {
                    let occurrence = self.graph_holder(at, source);
                    if matches!(self.occurrences[occurrence].what, Occurred::Step {element,..} if element == source)
                        || matches!(self.occurrences[occurrence].what, Occurred::Scope {holder,..} if holder == source)
                    {
                        finished = self.finished.get(&occurrence).copied();
                        break;
                    }
                    frame = self.occurrences[at].parent;
                }
                finished.unwrap_or(self.time)
            } else {
                self.time.max(self.environment.now(&position))
            };
            let mut earliest = start;
            if let Some(id) = delay {
                let invalid = self.failure(FailureKind::Shape, self.model.bindings[id.0].range);
                let seconds = self.read(self.cx.site, id)?.number().ok_or_else(|| invalid.clone())?;
                let duration = Duration::try_from_secs_f64(seconds).map_err(|_| invalid.clone())?;
                earliest = start.checked_add(duration).ok_or(invalid)?;
            }
            if let Some(id) = event {
                let Datum::Str(name) = self.read(self.cx.site, id)? else {
                    return Err(self.failure(FailureKind::Shape, self.model.bindings[id.0].range));
                };
                let Some(time) = self.environment.event(&position, &name, earliest) else {
                    return Ok(None);
                };
                if time < earliest {
                    return Err(self.refused("event precedes its eligible time".into(), self.model.bindings[id.0].range));
                }
                earliest = time;
            }
            due = due.max(earliest);
        }
        Ok(Some(due))
    }

    fn graph_holder(&self, frame: usize, element: ElementId) -> usize {
        self.occurrences[frame]
            .children
            .iter()
            .rev()
            .copied()
            .find(|index| matches!(self.occurrences[*index].what, Occurred::Step { element: found, .. } if found == element))
            .unwrap_or(frame)
    }

    fn waiting_inside(&self, frame: usize) -> bool {
        self.pending.iter().any(|wait| self.inside(wait.split, frame))
            || self
                .continuations
                .iter()
                .any(|(holder, _, _)| *holder != frame && self.inside(*holder, frame))
    }

    async fn resume_graphs(&mut self) {
        while let Some(index) = self
            .continuations
            .iter()
            .position(|(holder, _, _)| !self.waiting_inside(*holder))
        {
            let (holder, frame, split) = self.continuations.remove(index);
            self.finish(holder, split.by);
            Box::pin(self.split(split, frame, &mut HashMap::new())).await;
        }
    }

    async fn settle(&mut self, frame: usize) {
        while let Some((index, _)) = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, wait)| self.inside(wait.split, frame))
            .min_by_key(|(_, wait)| wait.due)
        {
            let waiting = self.pending.remove(index);
            self.time = self.time.max(waiting.due);
            self.take_branch(waiting.split, waiting.index, waiting.branch).await;
            Box::pin(self.resume_graphs()).await;
        }
    }

    async fn take_branch(&mut self, split: usize, index: usize, branch: &'a Branch) {
        let inside = self.add(Some(split), branch.address.clone(), Occurred::Branch { index }, Held::Nothing);
        // a branch that loops back tells the loop it is in to go iteration again
        for edge in &branch.edges {
            let target = self.model.edges[edge.0].target;
            if self.model.edges[edge.0].def.cancel().is_some() {
                self.cancel_pending(target, split).await;
                continue;
            }
            if self
                .model
                .kind_of(target)
                .container()
                .is_some_and(|c| c.exits(&Site::new(self.model, target)).contains(edge))
            {
                let mut ancestor = Some(split);
                while let Some(at) = ancestor {
                    if matches!(self.occurrences[at].what, Occurred::Step {element, ..} if element == target)
                        || matches!(self.occurrences[at].what, Occurred::Scope {holder, ..} if holder == target)
                    {
                        self.exited.insert(at);
                        break;
                    }
                    ancestor = self.occurrences[at].parent;
                }
            }
            if let Some(round) = self.loop_round(inside, *edge) {
                self.again.entry(round).or_default().push(*edge);
            }
        }
        Box::pin(self.parts(&branch.parts, inside)).await;
    }

    async fn cancel_pending(&mut self, target: ElementId, from: usize) {
        let group = self.split_round(from).unwrap_or(0);
        let model = self.model;
        let includes = |mut element: ElementId| {
            loop {
                if element == target {
                    return true;
                }
                if let Some(region) = model
                    .subgraphs
                    .iter()
                    .find(|region| ElementId::Vertex(region.vertex) == target)
                    && match element {
                        ElementId::Vertex(vertex) => region.vertices.contains(&vertex),
                        ElementId::Edge(edge) => region.edges.contains(&edge),
                        _ => false,
                    }
                {
                    return true;
                }
                let Some(parent) = model.containers.get(&element) else {
                    return false;
                };
                element = ElementId::Vertex(*parent);
            }
        };
        let mut pending = std::mem::take(&mut self.pending);
        pending.retain(|wait| {
            !self.inside(wait.split, group)
                || !wait.branch.edges.iter().any(|edge| {
                    let path = &model.edges[edge.0];
                    includes(ElementId::Edge(*edge)) || includes(path.target)
                })
        });
        self.pending = pending;
        Box::pin(self.resume_graphs()).await;
    }

    // the branches a split takes, computed where the split is
    fn route(&mut self, split: &'a Split) -> Computed<Vec<usize>> {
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
        match &split.routing {
            Routing::Exited => {
                let graph = self.graph_holder(site, split.by);
                Ok(if self.exited.contains(&graph) { vec![0] } else { vec![] })
            }
            Routing::All => Ok((0..split.segment.map_or(split.branches.len(), |segment| segment.total)).collect()),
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
                    let eligible = holds(self, &branch.guard)?;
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
                    address: split.address.clone(),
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

    // the iteration of the loop an edge loops back to, as seen from an occurrence inside it
    fn loop_round(&self, from: usize, edge: EdgeId) -> Option<usize> {
        let mut at = Some(from);
        while let Some(index) = at {
            if let (Occurred::Round { .. }, Held::Loop(part)) = (&self.occurrences[index].what, self.held[index])
                && part.back.iter().any(|back| back.edge == edge)
            {
                return Some(index);
            }
            at = self.occurrences[index].parent;
        }
        None
    }

    async fn instances(&mut self, part: &'a Instances, frame: usize) {
        let at = range(self.model, part.by);
        let occurrence = self.add(Some(frame), part.address.clone(), Occurred::Instances, Held::Nothing);
        let count = match &part.how {
            Instancing::Cardinality(binding) => self.at(frame, at, |this| {
                let range = this.model.bindings[binding.0].range;
                match this.read(frame, *binding)? {
                    Datum::Int(count) => usize::try_from(count).map_err(|_| this.failure(FailureKind::NegativeCount, range)),
                    Datum::Float(_) => Err(this.failure(FailureKind::NonIntegerCount, range)),
                    _ => Err(this.failure(FailureKind::Shape, range)),
                }
            }),
            Instancing::Collection(binding) => self
                .at(frame, at, |this| {
                    let range = this.model.bindings[binding.0].range;
                    match this.read(frame, *binding)? {
                        Datum::Array(items) => Ok(items),
                        _ => Err(this.failure(FailureKind::Shape, range)),
                    }
                })
                .map(|items| {
                    let count = items.len();
                    self.items.insert(occurrence, items);
                    count
                }),
        };
        match count {
            Ok(count) => {
                let expanded = part.expanded.as_ref().filter(|rounds| rounds.len() == count);
                for index in 0..count {
                    let round = self.add(
                        Some(occurrence),
                        part.address.clone(),
                        Occurred::Round { index, count },
                        Held::Instances,
                    );
                    let body = expanded.map_or(part.parts.as_slice(), |rounds| rounds[index].parts.as_ref());
                    Box::pin(self.parts(body, round)).await;
                    self.settle(round).await;
                }
            }
            Err(failure) => self.record(failure),
        }
    }

    async fn looped(&mut self, part: &'a Loop, frame: usize) {
        let occurrence = self.add(Some(frame), part.address.clone(), Occurred::Loop, Held::Nothing);
        let mut traversals = HashMap::new();
        for index in 0.. {
            let ran = self.add(
                Some(occurrence),
                part.address.clone(),
                Occurred::Round { index, count: index + 1 },
                Held::Loop(part),
            );
            Box::pin(self.parts(&part.parts, ran)).await;
            self.settle(ran).await;
            let Some(traversed) = self.again.get(&ran).cloned() else {
                break;
            };
            // going iteration again past a bound is a failure, and so is going iteration with none for too long
            let mut over = None;
            for back in part.back.iter().filter(|back| traversed.contains(&back.edge)) {
                let at = self.model.edges[back.edge.0].range;
                let count = traversals.entry(back.edge).or_insert(0usize);
                let checked = self.at(ran, at, |this| {
                    let bound = match back.bound {
                        Some(bound) => match this.read(ran, bound)? {
                            Datum::Int(bound) if bound >= 0 => Some(bound as usize),
                            _ => return Err(this.failure(FailureKind::LoopLimit, at)),
                        },
                        None => None,
                    };
                    match bound {
                        Some(bound) if *count >= bound => Err(this.failure(FailureKind::LoopLimit, at)),
                        None if *count + 1 >= LOOP_BUDGET => Err(this.failure(FailureKind::LoopBudget, at)),
                        _ => Ok(()),
                    }
                });
                if let Err(failure) = checked {
                    over = Some(failure);
                    break;
                }
                *count += 1;
            }
            if let Some(failure) = over {
                self.record(failure);
                break;
            }
        }
    }

    async fn settle_inputs(&mut self, join: &'a Join, frame: usize) -> Computed<()> {
        let site = Site::new(self.model, ElementId::Join(join.join));
        let cancel = match site.property("cancel_remaining") {
            Some(id) => match self.read(frame, id)? {
                Datum::Bool(flag) => flag,
                _ => return Err(self.failure(FailureKind::Shape, self.model.bindings[id.0].range)),
            },
            None => false,
        };
        let threshold = match join.enabled.rule {
            Enabling::First => 1,
            Enabling::Count(id) => match self.read(frame, id)? {
                Datum::Int(n) if n > 0 => n as usize,
                _ => return Err(self.failure(FailureKind::Shape, self.model.bindings[id.0].range)),
            },
            _ => {
                self.settle(frame).await;
                return Ok(());
            }
        };
        if !cancel && join.enabled.correlate.is_some() {
            self.settle(frame).await;
            return Ok(());
        }
        while let Some((index, _)) = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, wait)| {
                self.inside(wait.split, frame) && join.inputs.iter().any(|input| input.place.within(&wait.branch.address))
            })
            .min_by_key(|(_, wait)| wait.due)
        {
            let wait = self.pending.remove(index);
            let group = match join.enabled.correlate {
                Some(id) => Some(self.force(wait.split, id)?),
                None => None,
            };
            let mut arrived = BTreeSet::new();
            for (occurrence, position) in self.arrived(join, frame) {
                if let (Some(key), Some(id)) = (&group, join.enabled.correlate)
                    && !self.force(occurrence, id)?.same(key)
                {
                    continue;
                }
                arrived.insert(position);
            }
            if arrived.len() >= threshold {
                if !cancel {
                    self.pending.insert(index, wait);
                    break;
                }
            } else {
                self.time = self.time.max(wait.due);
                self.take_branch(wait.split, wait.index, wait.branch).await;
                Box::pin(self.resume_graphs()).await;
            }
        }
        Ok(())
    }

    async fn join(&mut self, join: &'a Join, frame: usize) {
        let at = self.model.joins[join.join.0].range;
        let outer = self.cx;
        self.cx = Cx {
            site: frame,
            binding: None,
            draws: 0,
            range: at,
        };
        let result = self.settle_inputs(join, frame).await;
        self.cx = outer;
        if let Err(error) = result {
            return self.record(error);
        }
        let occurrence = self.add(Some(frame), join.address.clone(), Occurred::Join, Held::Nothing);
        let fired = self.at(occurrence, at, |this| this.firings(join, frame));
        let firings = match fired {
            Ok(firings) => firings,
            Err(failure) => return self.record(failure),
        };
        for (index, arrivals) in firings.into_iter().enumerate() {
            let firing = self.add(
                Some(occurrence),
                join.address.clone(),
                Occurred::Firing {
                    index,
                    arrivals: arrivals.clone(),
                    folded: None,
                },
                Held::Nothing,
            );
            if let Enabling::Fold { initial, combine, .. } = join.enabled.rule {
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
            Box::pin(self.parts(&join.parts, firing)).await;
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

    fn arrived(&self, join: &Join, frame: usize) -> Vec<(usize, usize)> {
        // every time an input's place occurred under the frame the join is in
        let mut arrived: Vec<(usize, usize)> = Vec::new();
        for (position, input) in join.inputs.iter().enumerate() {
            for index in frame + 1..self.occurrences.len() {
                if self.occurrences[index].address == input.place
                    && !matches!(
                        self.occurrences[index].what,
                        Occurred::Split | Occurred::Loop | Occurred::Instances | Occurred::Join
                    )
                    && self.inside(index, frame)
                {
                    arrived.push((index, position));
                }
            }
        }
        arrived.sort();
        arrived
    }

    // the arrivals each firing of a join goes on with, taken in the order they happened
    fn firings(&mut self, join: &'a Join, frame: usize) -> Computed<Vec<Vec<Datum>>> {
        let at = self.cx.range;
        let gate_site = self.cx.site;
        let arrived = self.arrived(join, frame);
        let count = match join.enabled.rule {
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
            queues: vec![VecDeque::new(); join.inputs.len()],
            seen: Vec::new(),
            emitted: false,
        };
        // without a key the one group is there even when nothing arrives
        let mut groups = match join.enabled.correlate {
            Some(_) => Vec::new(),
            None => vec![group(Datum::Null)],
        };
        let mut firings: Vec<Vec<Datum>> = Vec::new();
        for (place, position) in arrived {
            let input = &join.inputs[position];
            let edge = &self.model.edges[input.edge.0];
            let name = match &edge.name {
                Some(name) => Datum::Str(name.clone()),
                None => Datum::Int(input.edge.0 as i64),
            };
            let value = self.observed(join, input.edge, place)?;
            let arrival = Datum::Object(vec![("edge".to_owned(), name), ("value".to_owned(), value)]);
            let key = match join.enabled.correlate {
                Some(binding) => self.force(place, binding)?,
                None => Datum::Null,
            };
            let index = match groups.iter().position(|group| group.key.same(&key)) {
                Some(index) => index,
                None => {
                    groups.push(group(key));
                    groups.len() - 1
                }
            };
            let group = &mut groups[index];
            match join.enabled.rule {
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
        // what is left when the join closes
        for group in groups {
            match join.enabled.rule {
                Enabling::Every if !group.emitted || group.queues.iter().any(|queue| !queue.is_empty()) => {
                    let failure = self.failure(FailureKind::MissingArrival, at);
                    self.record(failure);
                }
                Enabling::Count(_) if !group.emitted => {
                    let failure = self.failure(FailureKind::PartialUnmet, at);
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
    fn observed(&mut self, join: &Join, edge: EdgeId, place: usize) -> Computed {
        let element = ElementId::Edge(edge);
        match join.enabled.observe {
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
        let ElementId::Vertex(vertex) = element else {
            return Vec::new();
        };
        let kind = self.model.kind_of(element);
        (kind.description().fields.iter())
            .filter(|field| field.role.as_deref().is_some_and(&wanted))
            .map(|field| {
                let binding = (self.model.vertices[vertex.0].fields.iter().copied())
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

    fn gather(&mut self) {
        let mut outputs: HashMap<usize, Vec<Datum>> = HashMap::new();
        for i in (0..self.occurrences.len()).rev() {
            let (element, fields) = match &self.occurrences[i].what {
                Occurred::Step { element, yielded }
                | Occurred::Scope {
                    holder: element,
                    yielded,
                } => (*element, yielded),
                _ => continue,
            };
            let kind = self.model.kind_of(element);
            let value = if let Some(container) = kind.container() {
                let mut values = outputs.remove(&i).unwrap_or_default();
                values.reverse();
                let gathered = container.gather(values);
                self.occurrences[i].gathered = Some(gathered.clone());
                gathered
            } else {
                let role = kind.description().fields.iter().find(|f| f.role.as_deref() == Some("output"));
                let Some((_, value)) = role.and_then(|r| fields.iter().find(|(name, _)| name == &r.name)) else {
                    continue;
                };
                value.clone()
            };
            let mut ancestor = self.occurrences[i].parent;
            while let Some(parent) = ancestor {
                let element = match self.occurrences[parent].what {
                    Occurred::Step { element, .. } | Occurred::Scope { holder: element, .. } => Some(element),
                    _ => None,
                };
                if element.is_some_and(|e| self.model.kind_of(e).container().is_some()) {
                    outputs.entry(parent).or_default().push(value);
                    break;
                }
                ancestor = self.occurrences[parent].parent;
            }
        }
    }

    // what every step yielded, computed once every occurrence exists
    fn yields(&mut self) {
        // a loop that ran out of budget leaves ten thousand iterations that nothing will read
        if self.failures.iter().any(|failure| failure.kind == FailureKind::LoopBudget) {
            return;
        }
        for index in 0..self.occurrences.len() {
            let vertex = match self.occurrences[index].what {
                Occurred::Step {
                    element: ElementId::Vertex(vertex),
                    ..
                } => vertex,
                // the root of the plan is not a step, and its own fields are computed all the same
                Occurred::Scope {
                    holder: ElementId::Vertex(vertex),
                    ..
                } if index == 0 => vertex,
                _ => continue,
            };
            let mut yielded = Vec::new();
            for binding in &self.model.vertices[vertex.0].fields {
                let [name] = self.model.bindings[binding.0].path.as_slice() else {
                    continue;
                };
                // a field that names a graph element holds no value, unless the environment gives one in its place
                let mut written = &self.model.bindings[binding.0].value;
                while let Value::BindingRef(id, _) = written {
                    written = &self.model.bindings[id.0].value;
                }
                let names = match written {
                    value if value.is_graph_reference() => true,
                    Value::Array(array) => {
                        !array.elem.is_empty()
                            && (array.elem.iter())
                                .all(|elem| matches!(elem, ArrayElem::Item(value) if value.is_graph_reference()))
                    }
                    _ => false,
                };
                if names && self.environment.instead(self.run, *binding).is_none() {
                    continue;
                }
                match self.force(index, *binding) {
                    Ok(value) => yielded.push((name.clone(), value)),
                    Err(failure) => {
                        let position = self.note(failure);
                        self.occurrences[index].failed.push((name.clone(), position));
                    }
                }
            }
            if let Occurred::Step { yielded: slot, .. } | Occurred::Scope { yielded: slot, .. } =
                &mut self.occurrences[index].what
            {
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
        let computed = match self.environment.instead(self.run, binding) {
            Some(Answer::Is(value)) => Ok(value),
            Some(Answer::Reads(instead)) => self.eval(&instead),
            None => self.eval(&expression.value),
        };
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
        let owner = self.model.bindings[binding.0].owner;
        match self.site(reader, owner)? {
            Some(site) => self.force(site, binding),
            None => Ok(Datum::Null),
        }
    }

    // where the values of an element are computed, as seen from an occurrence
    fn site(&mut self, reader: usize, owner: ElementId) -> Computed<Option<usize>> {
        match owner {
            ElementId::Vertex(_) => self.occurrence_of(reader, owner),
            // an edge and a split are read where their source is
            ElementId::Edge(edge) => self.site(reader, self.model.edges[edge.0].source),
            ElementId::Split(split) => self.site(reader, self.model.splits[split.0].source),
            // a join is read where it is asked
            ElementId::Connection(_, _) | ElementId::Join(_) => Ok(Some(reader)),
        }
    }

    // the occurrence of an element that an occurrence can see, where the plan says the read resolves
    fn occurrence_of(&mut self, reader: usize, element: ElementId) -> Computed<Option<usize>> {
        if let ElementId::Vertex(vertex) = element
            && let Some(found) = self.composed(reader, vertex)?
        {
            return Ok(found);
        }
        let address = &self.occurrences[reader].address;
        let known = self.reaches.get(&element).and_then(|reaches| reaches.get(address));
        let reach = match known {
            Some(reach) => reach.clone(),
            None => {
                let reach = self.plan.reach(address, element);
                (self.reaches.entry(element).or_default()).insert(address.clone(), reach.clone());
                reach
            }
        };
        find(&self.occurrences, reader, &reach).map_err(|Ambiguous| self.failure(FailureKind::Ambiguous, self.cx.range))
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
            let back_edge = data.back || self.plan.is_back(self.model, *edge);
            if data.into != Some(binding) {
                continue;
            }
            if !back_edge
                && let Some(wire) = &self.model.edges[edge.0].wire
                && !wire.arrivals.is_empty()
            {
                let arrived = if let Some(via) = step.via {
                    wire.arrivals.contains(&via)
                } else if let Some(firing) = self.firing(site)
                    && let Occurred::Firing { arrivals, .. } = &self.occurrences[firing].what
                {
                    wire.arrivals.iter().any(|id| {
                        let name = self.model.edges[id.0]
                            .name
                            .as_ref()
                            .map_or(Datum::Int(id.0 as i64), |name| Datum::Str(name.clone()));
                        arrivals.iter().any(|arrival| arrival.get("edge") == Some(&name))
                    })
                } else {
                    false
                };
                if !arrived {
                    continue;
                }
            }
            if back_edge && self.plan.wire_returns(self.model, *edge).next().is_some() {
                let traversed = self.plan.wire_returns(self.model, *edge).any(|arrival| {
                    let Some(round) = self.loop_round(site, arrival) else {
                        return false;
                    };
                    let Occurred::Round { index, .. } = self.occurrences[round].what else {
                        return false;
                    };
                    let Some(previous) = index.checked_sub(1) else { return false };
                    let Some(parent) = self.occurrences[round].parent else {
                        return false;
                    };
                    let previous = self.occurrences[parent].children[previous];
                    self.again.get(&previous).is_some_and(|edges| edges.contains(&arrival))
                });
                if !traversed {
                    continue;
                }
            }
            match (back_edge, data.value) {
                (false, Some(value)) => forward = forward.or(Some(value)),
                (true, Some(value)) => back = back.or(Some((*edge, value))),
                _ => {}
            }
        }
        // the first iteration of a loop takes what leads into it, a later one what the iteration before sent back
        let carried = back.and_then(|(edge, value)| {
            let reach = self.plan.carried(&step.address, self.model.edges[edge.0].source)?;
            let later = reach.how != Resolved::Previous || !before(&self.occurrences, site, &reach.from).is_empty();
            later.then_some((value, reach))
        });
        let value = match (carried, forward) {
            (Some((value, reach)), _) => {
                let found =
                    find(&self.occurrences, site, &reach).map_err(|Ambiguous| self.failure(FailureKind::Ambiguous, at))?;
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

    // the iteration of a split that takes its branches several times, nearest around an occurrence
    fn split_round(&self, from: usize) -> Option<usize> {
        let mut at = Some(from);
        while let Some(index) = at {
            if let (Occurred::Round { .. }, Held::Instances) = (&self.occurrences[index].what, self.held[index]) {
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
        let value = if let Some((_, prior, current)) = self.repeating.iter().rev().find(|(id, ..)| *id == owner)
            && matches!(key.as_str(), "prior_occurrences" | "current_value")
        {
            if key == "current_value" {
                current.clone()
            } else {
                Datum::Array(prior.clone())
            }
        } else if let Some((_, acc, item)) = self.folding.iter().rev().find(|(id, ..)| *id == owner) {
            match key.as_str() {
                "accumulator" => acc.clone(),
                "arrival" if rest.first().is_some_and(|k| k == "value") => {
                    rest = &rest[1..];
                    item.clone()
                }
                _ => return Err(self.failure(FailureKind::Unsupplied, at)),
            }
        } else if let Some((_, item, index, count)) = self.collecting.iter().rev().find(|(scope, ..)| *scope == owner) {
            match key.as_str() {
                "item" => item.clone(),
                "index" => Datum::Int(*index as i64),
                "count" => Datum::Int(*count as i64),
                _ => return Err(self.failure(FailureKind::Unsupplied, at)),
            }
        } else if let Some(answer) = self.environment.context(&position, owner, key) {
            match answer {
                Answer::Is(value) => value,
                Answer::Reads(expression) => self.eval(&expression)?,
            }
        } else if let Some(binding) = self.supplied(owner, key)? {
            // a definition that provides the key says what it holds
            self.read(site, binding)?
        } else {
            match (owner, key.as_str()) {
                (_, "actions") => match self.actions_at(site) {
                    Some(actions) => actions,
                    None => return Err(self.failure(FailureKind::Unsupplied, at)),
                },
                (ElementId::Join(_), "accumulator") => match self.folds.last() {
                    Some((accumulator, _)) => accumulator.clone(),
                    None => return Err(self.failure(FailureKind::Unsupplied, at)),
                },
                (ElementId::Join(_), "arrival") => match self.folds.last() {
                    Some((_, arrival)) => arrival.clone(),
                    None => return Err(self.failure(FailureKind::Unsupplied, at)),
                },
                (_, "item" | "index" | "count") => {
                    let Some(round) = self.split_round(site) else {
                        return Err(self.failure(FailureKind::Unsupplied, at));
                    };
                    let Occurred::Round { index, count } = self.occurrences[round].what else {
                        unreachable!("an iteration was found")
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
                (ElementId::Vertex(_), "arrivals" | "accumulator") => {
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
                (ElementId::Vertex(_), "history") => {
                    let Some(name) = path.get(1) else {
                        return Err(self.failure(FailureKind::Unsupplied, at));
                    };
                    rest = &path[2..];
                    self.history(site, owner, name)?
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
                Datum::Null => return Err(self.failure(FailureKind::NullRead, at)),
                _ => return Err(self.failure(FailureKind::Shape, at)),
            };
        }
        Ok(value)
    }

    // the value a definition supplies for a context key that reaches a vertex
    fn supplied(&self, owner: ElementId, key: &str) -> Computed<Option<BindingId>> {
        let ElementId::Vertex(vertex) = owner else {
            return Ok(None);
        };
        let Some(supply) = (self.model.context.get(vertex.0).into_iter().flatten()).find(|supply| supply.key == key) else {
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

    // where an expression that is the whole history of a named step resolves, when the language supplies the key
    fn rounds_of_history(&self, value: &Value) -> Option<Reach> {
        let Value::Context {
            owner: owner @ ElementId::Vertex(_),
            path,
        } = value
        else {
            return None;
        };
        let [key, name] = path.as_slice() else { return None };
        let site = self.cx.site;
        let position = Position {
            run: self.run,
            address: self.occurrences[site].address.clone(),
            rounds: self.rounds(site),
            binding: self.cx.binding,
            draw: 0,
        };
        if key != "history"
            || self.environment.context(&position, *owner, key).is_some()
            || !matches!(self.supplied(*owner, key), Ok(None))
        {
            return None;
        }
        let element = self.model.lookup(name, Some(*owner))?;
        self.plan.history(&self.occurrences[site].address, element)
    }

    // The records of a named step in the iterations before the reader's, of the innermost
    // loop, instances or join they share. A iteration the step did not occur in gives null.
    fn history(&mut self, site: usize, owner: ElementId, name: &str) -> Computed {
        let at = self.cx.range;
        let Some(element) = self.model.lookup(name, Some(owner)) else {
            return Err(self.failure(FailureKind::Unsupplied, at));
        };
        let earlier = match self.plan.history(&self.occurrences[site].address, element) {
            Some(reach) => {
                earlier(&self.occurrences, site, &reach).map_err(|Ambiguous| self.failure(FailureKind::Ambiguous, at))?
            }
            // a state of a member of a composition has a record for each earlier time it was reached
            None => match element
                .vertex()
                .map(|vertex| self.reached(site, vertex))
                .transpose()?
                .flatten()
            {
                Some(times) => (times.into_iter())
                    .filter(|time| *time != site && !self.inside(site, *time))
                    .map(Some)
                    .collect(),
                None => return Err(self.failure(FailureKind::Unsupplied, at)),
            },
        };
        let mut records = Vec::new();
        for step in earlier {
            let Some(step) = step else {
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
                let Datum::Array(items) = self.eval(target).and_then(|value| self.opened(value, *range))? else {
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
            Value::DefinitionRef { range, .. } | Value::GraphRef { range, .. } => {
                return Err(self.failure(FailureKind::Unsupported, *range));
            }
            Value::FieldRef(_) => return Err(self.failure(FailureKind::Unsupported, here)),
        })
    }

    // a value an expression is about to look inside: a provider's own value is asked what it holds
    fn opened(&mut self, value: Datum, range: SrcRange) -> Computed {
        match value {
            Datum::Foreign(foreign) => (self.environment.open(&foreign)).map_err(|detail| self.refused(detail, range)),
            value => Ok(value),
        }
    }

    fn array(&mut self, array: &Array) -> Computed<Vec<Datum>> {
        let mut items = Vec::with_capacity(array.elem.len());
        for elem in &array.elem {
            match elem {
                ArrayElem::Item(value) => items.push(self.eval(value)?),
                ArrayElem::Spread(value) => {
                    let at = written(value).unwrap_or(self.cx.range);
                    match self.eval(value).and_then(|value| self.opened(value, at))? {
                        Datum::Array(more) => items.extend(more),
                        _ => return Err(self.failure(FailureKind::Shape, at)),
                    }
                }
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
        let target = self.eval(target).and_then(|value| self.opened(value, range))?;
        match (target, self.eval(index)?) {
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
            (Datum::Null, _) => Err(self.failure(FailureKind::NullRead, range)),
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
            Func::Repeat {
                scope,
                body,
                guard,
                limit,
            } => {
                let Datum::Int(bound) = self.eval(limit)? else {
                    return Err(shape(self));
                };
                let mut values = Vec::new();
                self.repeating.push((ElementId::Edge(*scope), Vec::new(), Datum::Null));
                let outcome = (|| {
                    loop {
                        let value = self.eval(body)?;
                        self.repeating.last_mut().unwrap().2 = value.clone();
                        let Datum::Bool(again) = self.eval(guard)? else {
                            return Err(shape(self));
                        };
                        self.repeating
                            .last_mut()
                            .unwrap()
                            .1
                            .push(Datum::Object(vec![("gives".into(), value.clone())]));
                        values.push(value);
                        if !again {
                            return Ok(Datum::Array(values));
                        }
                        if values.len() as i64 > bound {
                            return Err(self.failure(FailureKind::LoopLimit, range));
                        }
                    }
                })();
                self.repeating.pop();
                outcome?
            }
            Func::Fold {
                scope,
                items,
                initial,
                combine,
            } => {
                let Datum::Array(mut values) = self.eval(items)? else {
                    return Err(shape(self));
                };
                let mut acc = self.eval(initial)?;
                for item in &values {
                    self.folding.push((ElementId::Join(*scope), acc, item.clone()));
                    let result = self.eval(combine);
                    self.folding.pop();
                    acc = result?;
                }
                values.push(acc);
                Datum::Array(values)
            }
            Func::Collect {
                scope,
                items,
                body,
                violation,
            } => {
                let Datum::Array(items) = self.eval(items)? else {
                    return Err(shape(self));
                };
                if !items.is_empty()
                    && let Some(reason) = violation
                {
                    return Err(self.refused(reason.clone(), range));
                }
                let count = items.len();
                let mut collected = Vec::new();
                for (index, item) in items.into_iter().enumerate() {
                    self.collecting.push((ElementId::Split(*scope), item, index, count));
                    let result = self.eval(body);
                    self.collecting.pop();
                    let Datum::Array(values) = result? else {
                        return Err(shape(self));
                    };
                    collected.extend(values);
                }
                Datum::Array(collected)
            }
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
            Func::Sequence { start, end } => {
                let (Datum::Int(start), Datum::Int(end)) = (self.eval(start)?, self.eval(end)?) else {
                    return Err(self.failure(FailureKind::Shape, range));
                };
                let length = (i128::from(end) - i128::from(start) + 1).max(0);
                let mut items = Vec::new();
                let length = usize::try_from(length).map_err(|_| self.failure(FailureKind::Shape, range))?;
                items
                    .try_reserve_exact(length)
                    .map_err(|_| self.failure(FailureKind::Shape, range))?;
                items.extend((start..=end).map(Datum::Int));
                Datum::Array(items)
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
                Datum::Object(fields) => {
                    let key = self.text(needle)?;
                    Datum::Bool(fields.iter().any(|(name, _)| name == &key))
                }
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
            // the length of a history is the number of earlier iterations, with no need for their records
            Func::Len { target } if self.rounds_of_history(target).is_some() => {
                let reach = self
                    .rounds_of_history(target)
                    .unwrap_or_else(|| unreachable!("checked above"));
                let earlier = earlier(&self.occurrences, self.cx.site, &reach)
                    .map_err(|Ambiguous| self.failure(FailureKind::Ambiguous, range))?;
                Datum::Int(earlier.len() as i64)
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
