//! Walking a world graph.
//!
//! A vertex whose kind derives from `walk` is built by the steps it leads to. The walk
//! visits what leaves each vertex in the order written, depth first, along `control`
//! edges. A `weighted` split takes one branch by a draw and an `exclusive` split takes
//! the branch whose guard holds. Each visited step gives one value, its `gives`
//! field, and the walk reads them in order as `context.steps`.
//!
//! Nothing interprets a graph when a trace is generated. [`supply`] turns each walk
//! into a value in the language's own model: an array where a step is what it gives
//! and a split is a call that picks one branch. The provider that lowers the model
//! lowers that value like any other.
//!
//! A draw is addressed, not sequenced. It is a function of the seed, the trace index
//! and the split, so it is the same wherever and however often the walk is read, and
//! the same in data generation and in a generated agent given the seed.
//!
//! A walk may say what it is drawn for with its `per` property. That value then
//! stands in for the trace index, so every trace that gives the same value sees the
//! same walk: one conversation, one customer, or the whole run.
//! A walk that is a step of another and does not say is drawn for what that walk is
//! drawn for, so what is nested in a walk stays the same as long as the walk does.

use super::kinds::{Build, Stated, Takes, Verb};
use crate::mocking::data::Value;
use crate::mocking::{EvaluateError, Evaluation, Known};
use crate::providers::{Supplied, Supply};
use bts_lang::walking::{self, Part, Routing, Split};
use bts_lang::{
    Array, ArrayElem, BindingId, Diag, DiagPhase, Diags, Direction, EdgeId, ElementId, FieldType, Func, Model, Object, SplitId,
    SrcRange, Value as Graph, VertexId,
};
use std::collections::{BTreeMap, BTreeSet};

/// The kind every walk derives from.
pub const WALK: &str = "walk";
/// The context key a walk reads its steps through.
pub const STEPS: &str = "steps";
/// The field a step hands to its walk.
pub const GIVES: &str = "gives";
/// The property that says what a walk is drawn for, in place of the trace.
pub const PER: &str = "per";
/// The context key a walk reads its draws through.
pub const DRAWS_KEY: &str = "draws";
/// The internal function that gives a walk its draws.
pub const DRAWS: &str = "world.draws";
/// The context key a subgraph reads what its walks give through.
pub const MEMBERS: &str = "members";
/// The context key a walk reads what it is related to through.
pub const RELATED: &str = "related";
/// The internal function a weighted split lowers to. No author can write the name.
pub const PICK: &str = "world.pick";
/// The kind of several traces in a row that belong together.
pub const SERIES: &str = "series";
const VERB: &str = "verb";
// the field a sentence holds its grammar in
const CLAUSE: &str = "clause";
const DEFAULTS: &str = "defaults";
/// The context key a series reads its identifier through.
pub const IDENTITY: &str = "identity";
/// The internal function a series' identifier lowers to.
pub const ID: &str = "world.id";
/// The context key a series reads its place in the run through.
pub const PLACE: &str = "place";
/// The internal function a series' place lowers to.
pub const TURN: &str = "world.turn";
/// How many traces a series of varying length counts back through to find its place.
///
/// The last series of each block ends where the block does.
pub const BLOCK: u64 = 256;

// what a series' place holds, so reads into it are typed
const PLACE_SHAPE: bts_lang::ResultShape = bts_lang::ResultShape::Object(&[
    ("number", bts_lang::ResultShape::Scalar(FieldType::Number)),
    ("turn", bts_lang::ResultShape::Scalar(FieldType::Number)),
    ("length", bts_lang::ResultShape::Scalar(FieldType::Number)),
]);

fn roots(model: &Model) -> impl Iterator<Item = VertexId> + '_ {
    (model.vertices.iter().enumerate())
        .filter(|(_, vertex)| vertex.def.detail::<Build>() == Some(&Build::Steps))
        .map(|(index, _)| VertexId(index))
}

// The name a walk draws under. A walk written inside a graph is named with the graphs
// around it, outermost first, so the walk each of two members holds draws for itself.
fn qualified(model: &Model, walk: VertexId, name: String) -> String {
    let mut names = vec![name];
    let mut around = model.containers.get(&ElementId::Vertex(walk)).copied();
    while let Some(holder) = around {
        names.push(model.label(holder).to_owned());
        around = model.containers.get(&ElementId::Vertex(holder)).copied();
    }
    names.reverse();
    names.join(".")
}

// the `per` a walk states, when it states one
fn stated(model: &Model, walk: VertexId) -> Option<Graph> {
    (model.vertices[walk.0].props.iter())
        .map(|id| &model.bindings[id.0])
        .find(|binding| binding.path == [PER])
        .map(|binding| binding.value.clone())
        .filter(|value| !matches!(value, Graph::Null))
}

// the walks a walk leads to as steps, up to each of them
fn inner(model: &Model, walk: VertexId) -> Vec<VertexId> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::from([walk]);
    let mut pending = vec![walk];
    while let Some(vertex) = pending.pop() {
        for edge in &model.edges {
            let Some(target) = edge.target.vertex() else { continue };
            if edge.source != ElementId::Vertex(vertex)
                || !edge.def.control().is_some() && edge.def.call().is_none()
                || !seen.insert(target)
            {
                continue;
            }
            if model.vertices[target.0].def.detail::<Build>() == Some(&Build::Steps) {
                found.push(target);
            } else {
                pending.push(target);
            }
        }
    }
    found
}

/// What each walk is drawn for, or nothing for a walk drawn for each trace.
///
/// A walk that states `per` is drawn for that. A walk that is a step of another and
/// does not say is drawn for what that walk is drawn for, so a split nested in a walk
/// drawn for a conversation is the same on every turn of it. A walk that is a step of
/// several walks takes `per` from them only when one walk states it for them all.
fn drawn_per(model: &Model) -> Result<BTreeMap<VertexId, Option<Graph>>, Diag> {
    let mut outer: BTreeMap<VertexId, Vec<VertexId>> = BTreeMap::new();
    for root in roots(model) {
        for step in inner(model, root) {
            outer.entry(step).or_default().push(root);
        }
    }
    // the walk whose `per` a walk is drawn for, itself when it states one
    fn states(
        model: &Model,
        outer: &BTreeMap<VertexId, Vec<VertexId>>,
        walk: VertexId,
        path: &mut Vec<VertexId>,
    ) -> Result<Option<VertexId>, Diag> {
        if stated(model, walk).is_some() {
            return Ok(Some(walk));
        }
        // a walk that is a step of itself is reported where walks are built
        if path.contains(&walk) {
            return Ok(None);
        }
        path.push(walk);
        let mut found: Option<Option<VertexId>> = None;
        for holder in outer.get(&walk).into_iter().flatten() {
            let from = states(model, outer, *holder, path)?;
            if found.is_some_and(|known| known != from) {
                return Err(fail(
                    model.vertices[walk.0].range,
                    format!(
                        "this walk is a step of walks that are not drawn for the same thing, so say what it is drawn for with `{PER}`"
                    ),
                ));
            }
            found = Some(from);
        }
        path.pop();
        Ok(found.flatten())
    }
    roots(model)
        .map(|root| {
            let from = states(model, &outer, root, &mut Vec::new())?;
            Ok((root, from.and_then(|walk| stated(model, walk))))
        })
        .collect()
}

fn each_series(model: &Model) -> impl Iterator<Item = VertexId> + '_ {
    (model.vertices.iter().enumerate())
        .filter(|(_, vertex)| vertex.def.detail::<Build>() == Some(&Build::Series))
        .map(|(index, _)| VertexId(index))
}

/// The elements the world provider checks against its schema: what it walks, without the walks and their steps.
///
/// A step is any vertex that gives something, whatever its kind, and [`supply`] reports one that gives nothing.
/// A walk is a walk by its kind, and a key its kind requires that nothing leads to it with is null.
pub fn checked(model: &Model) -> Vec<ElementId> {
    (elements(model).into_iter())
        .filter(|element| match element {
            ElementId::Vertex(vertex) => {
                let def = &model.vertices[vertex.0].def;
                matches!(def.detail::<Build>(), Some(Build::Series | Build::Members))
                    || def.detail::<bts_lang::Participants>().is_some()
            }
            _ => true,
        })
        .collect()
}

fn settings(model: &Model) -> impl Iterator<Item = &bts_lang::Subgraph> {
    model
        .subgraphs
        .iter()
        .filter(|s| model.vertices[s.vertex.0].def.detail::<Build>() == Some(&Build::Members))
}

/// The elements the world provider walks: every walk, and the steps, edges and splits it leads to.
///
/// A join that joins any of them is included, so it is reported as unsupported.
pub fn elements(model: &Model) -> Vec<ElementId> {
    let mut vertices = BTreeSet::new();
    let mut pending: Vec<VertexId> = roots(model).chain(each_series(model)).collect();
    let mut elements = BTreeSet::new();
    while let Some(vertex) = pending.pop() {
        if !vertices.insert(vertex) {
            continue;
        }
        elements.insert(ElementId::Vertex(vertex));
        for (index, edge) in model.edges.iter().enumerate() {
            if edge.source == ElementId::Vertex(vertex) {
                elements.insert(ElementId::Edge(EdgeId(index)));
                if edge.def.control().is_some() && edge.def.call().is_none() {
                    pending.extend(edge.target.vertex());
                }
            }
        }
        for (index, split) in model.splits.iter().enumerate() {
            if split.source == ElementId::Vertex(vertex) {
                elements.insert(ElementId::Split(SplitId(index)));
            }
        }
    }
    elements.extend(settings(model).map(|selection| ElementId::Vertex(selection.vertex)));
    for (relation, joined) in relations(model) {
        elements.insert(ElementId::Vertex(relation));
        elements.extend(joined.into_iter().map(|(edge, _)| ElementId::Edge(edge)));
    }
    for (index, join) in model.joins.iter().enumerate() {
        let joins = join.target.vertex().is_some_and(|vertex| vertices.contains(&vertex))
            || (join.inputs.iter()).any(|input| {
                model.edges[input.0]
                    .source
                    .vertex()
                    .is_some_and(|vertex| vertices.contains(&vertex))
            });
        if joins {
            elements.insert(ElementId::Join(bts_lang::JoinId(index)));
        }
    }
    elements.into_iter().collect()
}

/// Reports each verb written as a word the provider has no forms for.
///
/// A sentence is put into words when a trace reads it, which is after a shape has
/// been checked and only on the branch a draw takes. A verb written as a constant
/// on a `statement`, a `part` or a sentence's `defaults` is known when the shape
/// compiles, so it is looked up there and reported where it is written.
pub fn verbs(model: &Model) -> Diags {
    let mut diags = Diags::new();
    for binding in &model.bindings {
        let ElementId::Vertex(vertex) = binding.owner else { continue };
        let verb = model.vertices[vertex.0].def.detail::<Verb>();
        let written = if binding.property {
            binding.path == [VERB] && verb == Some(&Verb::Property)
        } else {
            binding.path == [DEFAULTS, VERB] && verb == Some(&Verb::Defaults)
        };
        if written
            && binding.range.source < model.user_sources
            && let Graph::Str(verb) = &binding.value
            && super::english::Verb::lookup(verb).is_none()
        {
            diags.push(fail(
                binding.range,
                format!(
                    "unknown English verb {verb:?}, write its forms as {{base: {verb:?}, third_person_singular: \"...\", past: \"...\", past_participle: \"...\", present_participle: \"...\"}}"
                ),
            ));
        }
    }
    diags
}

/// Reports each function that samples, written in a walk drawn `per` something that outlasts a trace.
///
/// Such a walk is the same for every trace that gives the same `per`, by its splits
/// and its draws. A function that samples is drawn again for every trace, and a
/// generated agent draws its own, so the walk would not be the same after all.
pub fn samples(model: &Model) -> Diags {
    let mut diags = Diags::new();
    // a walk whose steps disagree about `per` is reported where walks are built
    let Ok(per) = drawn_per(model) else {
        return diags;
    };
    for root in roots(model) {
        if per[&root].is_none() {
            continue;
        }
        // the walk and what it leads to, up to a walk that is a step, which is looked at for itself
        let mut owners = BTreeSet::from([ElementId::Vertex(root)]);
        let mut pending = vec![root];
        while let Some(vertex) = pending.pop() {
            for (index, edge) in model.edges.iter().enumerate() {
                if edge.source == ElementId::Vertex(vertex)
                    && edge.def.control().is_some()
                    && edge.def.call().is_none()
                    && owners.insert(ElementId::Edge(EdgeId(index)))
                {
                    let target = edge.target;
                    if let Some(vertex) = target.vertex()
                        && model.vertices[vertex.0].def.detail::<Build>() != Some(&Build::Steps)
                        && owners.insert(target)
                    {
                        pending.extend(edge.target.vertex());
                    }
                }
            }
            for (index, split) in model.splits.iter().enumerate() {
                if split.source == ElementId::Vertex(vertex) {
                    owners.insert(ElementId::Split(SplitId(index)));
                }
            }
        }
        for binding in &model.bindings {
            if !owners.contains(&binding.owner) {
                continue;
            }
            let mut found = Vec::new();
            sampled(&binding.value, &mut found);
            for (function, range) in found {
                // a kind the provider ships samples by its draws, and a call that is not allowed is reported for itself
                if range.source >= model.user_sources || PRIVATE.contains(&function) {
                    continue;
                }
                diags.push(fail(
                    range,
                    format!(
                        "`{function}` samples again on every trace, and this walk is drawn `{PER}` something that outlasts one. Draw the value with a split of `given` steps, or compute it from `context.draws` in a kind of your own"
                    ),
                ));
            }
        }
    }
    diags
}

// the functions the provider's kinds compute with
const PRIVATE: [&str; 3] = ["realize", "vary", "combine"];

/// Reports each call a shape makes to a function that belongs to the provider's kinds.
///
/// A sentence is a graph. Its kinds put it into words, and a shape reads what they give. A kind an author
/// defines is one of those kinds, so its definition may call them.
pub fn private(model: &Model) -> Diags {
    let mut diags = Diags::new();
    for binding in &model.bindings {
        let mut found = Vec::new();
        sampled(&binding.value, &mut found);
        for (function, range) in found {
            if range.source >= model.user_sources || !PRIVATE.contains(&function) {
                continue;
            }
            // a kind an author defines states what it computes, the way the provider's kinds do
            let defined = |kind: &bts_lang::Kind| {
                kind.range.source == range.source && kind.range.start <= range.start && range.end <= kind.range.end
            };
            if model.kinds.iter().any(defined) {
                continue;
            }
            let instead = match function {
                "combine" => "Join sentences with a `compound` and read its `text`",
                "vary" => "A `persona` says its sentences its way, read `text` on the sentence",
                _ => "Write a `sentence` or a `statement` and read its `text`",
            };
            diags.push(fail(range, format!("`{function}` is not called in a shape. {instead}")));
        }
    }
    diags
}

// the functions in a value that sample or belong to the provider's kinds, each with where it is written
fn sampled(value: &Graph, found: &mut Vec<(&'static str, SrcRange)>) {
    fn each(values: &[&Graph], found: &mut Vec<(&'static str, SrcRange)>) {
        values.iter().for_each(|value| sampled(value, found));
    }
    match value {
        Graph::Input { .. }
        | Graph::FieldRef(_)
        | Graph::Str(_)
        | Graph::Num(_)
        | Graph::Bool(_)
        | Graph::Null
        | Graph::Context { .. }
        | Graph::BindingRef(..)
        | Graph::DefinitionRef { .. }
        | Graph::GraphRef { .. } => {}
        Graph::Template(template) => {
            for part in &template.parts {
                if let bts_lang::Part::Dynamic(value) = part {
                    each(&[value], found);
                }
            }
        }
        Graph::Array(array) => {
            for ArrayElem::Item(value) | ArrayElem::Spread(value) in &array.elem {
                each(&[value], found);
            }
        }
        Graph::Object(object) => object.elem.iter().for_each(|field| each(&[&field.value], found)),
        Graph::Unary { operand, .. } => each(&[operand], found),
        Graph::Binary { lhs, rhs, .. } => each(&[lhs, rhs], found),
        Graph::Cond { cond, then, otherwise } => each(&[cond, then, otherwise], found),
        Graph::Index { target, index, .. } => each(&[target, index], found),
        Graph::Slice { target, start, end, .. } => {
            each(&[target], found);
            for bound in start.iter().chain(end) {
                each(&[bound], found);
            }
        }
        Graph::Func { func, range } => {
            let name = match func {
                // what the provider's own kinds compute with, which a kind hands its draws
                Func::Call { function, .. } => PRIVATE.iter().copied().find(|name| *name == function),
                Func::Choice(_) => Some("choice"),
                Func::Range(_) => Some("range"),
                Func::Weighted(_) => Some("weighted"),
                Func::Normal { .. } => Some("normal"),
                Func::Lognormal { .. } => Some("lognormal"),
                Func::Exponential { .. } => Some("exponential"),
                Func::Pareto { .. } => Some("pareto"),
                Func::Beta { .. } => Some("beta"),
                Func::Poisson { .. } => Some("poisson"),
                Func::Chance { .. } => Some("chance"),
                Func::Sample { .. } => Some("sample"),
                Func::Uuid => Some("uuid"),
                Func::Hex { .. } => Some("hex"),
                Func::Alphanum { .. } => Some("alphanum"),
                _ => None,
            };
            if let Some(name) = name {
                found.push((name, *range));
            }
            match func {
                Func::Call { args, .. } | Func::Format { args, .. } => args.iter().for_each(|value| each(&[value], found)),
                Func::Choice(values) | Func::Min(values) | Func::Max(values) => {
                    values.iter().for_each(|value| each(&[value], found))
                }
                Func::Weighted(options) => options.iter().for_each(|option| each(&[&option.value], found)),
                Func::Range(_)
                | Func::Normal { .. }
                | Func::Lognormal { .. }
                | Func::Exponential { .. }
                | Func::Pareto { .. }
                | Func::Beta { .. }
                | Func::Poisson { .. }
                | Func::Chance { .. }
                | Func::Uuid
                | Func::Hex { .. }
                | Func::Alphanum { .. } => {}
                Func::Upper { text } | Func::Lower { text } | Func::Trim { text } => each(&[text], found),
                Func::Len { target: value }
                | Func::Round { value }
                | Func::Floor { value }
                | Func::Ceil { value }
                | Func::Abs { value } => each(&[value], found),
                Func::Replace { text, from, to } => each(&[text, from, to], found),
                Func::Clamp { value, min, max } => each(&[value, min, max], found),
                Func::Split {
                    text: first,
                    separator: second,
                }
                | Func::Join {
                    array: first,
                    separator: second,
                }
                | Func::Compose {
                    array: first,
                    separator: second,
                }
                | Func::Render {
                    template: first,
                    values: second,
                }
                | Func::Sample {
                    array: first,
                    count: second,
                }
                | Func::Sequence {
                    start: first,
                    end: second,
                }
                | Func::Contains {
                    target: first,
                    needle: second,
                }
                | Func::StartsWith {
                    text: first,
                    prefix: second,
                }
                | Func::EndsWith {
                    text: first,
                    suffix: second,
                } => each(&[first, second], found),
            }
        }
    }
}

fn fail(range: SrcRange, what: impl Into<String>) -> Diag {
    Diag {
        when: DiagPhase::Validation,
        what: what.into(),
        r#where: range,
    }
}

struct Walker<'a> {
    model: &'a Model,
    name: String,
    // what the walk is drawn for, when it says
    per: Option<Graph>,
    // each split's place in the walk, so a split reached along two paths draws once
    splits: Vec<SplitId>,
    // the iteration of each repeat split being walked, outermost first
    rounds: Vec<usize>,
    // the walks that are steps of this one
    inner: Vec<VertexId>,
    // the field of a step the walk takes: what it gives, or its grammar for a walk that joins sentences
    takes: &'static str,
}

impl Walker<'_> {
    // the value a binding holds, read through references to other bindings
    fn resolved<'v>(&'v self, mut value: &'v Graph) -> &'v Graph {
        while let Graph::BindingRef(id, _) = value {
            value = &self.model.bindings[id.0].value;
        }
        value
    }

    // what a step gives, without the keys it was not written with
    fn gives(&self, step: VertexId) -> Result<Graph, Diag> {
        let vertex = &self.model.vertices[step.0];
        let binding = (vertex.fields.iter())
            .map(|id| &self.model.bindings[id.0])
            .find(|binding| binding.path == [self.takes])
            .ok_or_else(|| {
                fail(
                    vertex.range,
                    if self.takes == CLAUSE {
                        format!("`{}` joins sentences, and this step is not one", self.name)
                    } else {
                        format!("this step gives nothing to `{}`, its kind needs a `{GIVES}` field", self.name)
                    },
                )
            })?;
        Ok(match &binding.value {
            // a part states only the properties it was given, and a `given` states what its author wrote
            Graph::Object(object) if vertex.def.detail::<Stated>().is_none() => Graph::Object(Object {
                elem: (object.elem.iter())
                    .filter(|field| !matches!(self.resolved(&field.value), Graph::Null))
                    .cloned()
                    .collect(),
            }),
            value => value.clone(),
        })
    }

    fn parts(&mut self, parts: &[Part]) -> Result<Vec<ArrayElem>, Diag> {
        let mut steps = Vec::new();
        for part in parts {
            match part {
                Part::Step(step) => {
                    let target = step.element.vertex_end();
                    let gives = self.gives(target)?;
                    if !matches!(gives, Graph::Null) {
                        steps.push(ArrayElem::Item(gives));
                    }
                    if self.model.vertices[target.0].def.detail::<Build>() == Some(&Build::Steps) {
                        if !self.rounds.is_empty() {
                            return Err(fail(
                                self.model.vertices[target.0].range,
                                "a walk inside an each split is built once for all iterations. Put an `either` with a split under it in the each branch",
                            ));
                        }
                        self.inner.push(target);
                    }
                }
                Part::Instances(group) => {
                    let ElementId::Split(id) = group.by else { unreachable!() };
                    let split = &self.model.splits[id.0];
                    for id in &split.props {
                        let binding = &self.model.bindings[id.0];
                        if binding.path != ["items"] {
                            return Err(fail(binding.range, "an each split in a walk takes only items"));
                        }
                    }
                    let count = split
                        .props
                        .first()
                        .ok_or_else(|| fail(split.range, "an each split needs items"))?;
                    let rounds = group.expanded.as_ref().ok_or_else(|| {
                        fail(
                            self.model.bindings[count.0].range,
                            "an each split in a walk needs a fixed collection with at most 64 items",
                        )
                    })?;
                    for round in rounds {
                        self.rounds.push(round.index);
                        steps.extend(self.parts(&round.parts)?);
                        self.rounds.pop();
                    }
                }
                Part::Split(split) if matches!(split.routing, Routing::All) => {
                    for branch in &split.branches {
                        steps.extend(self.parts(&branch.parts)?);
                    }
                }
                Part::Split(split) => steps.push(ArrayElem::Spread(self.split(split)?)),
                _ => unreachable!("world flow is checked before reading the plan"),
            }
        }
        Ok(steps)
    }

    // the iterations a split sits in, so each iteration draws for itself
    fn round(&self) -> String {
        self.rounds.iter().map(|round| format!("#{round}")).collect()
    }

    fn split(&mut self, split: &Split) -> Result<Graph, Diag> {
        let ElementId::Split(id) = split.by else { unreachable!() };
        let definition = &self.model.splits[id.0];
        if let Some(prop) = definition.props.first() {
            return Err(fail(
                self.model.bindings[prop.0].range,
                "a split in a walk takes no properties",
            ));
        }
        let place = match self.splits.iter().position(|known| *known == id) {
            Some(place) => place,
            None => {
                self.splits.push(id);
                self.splits.len() - 1
            }
        };
        let mut branches = Vec::new();
        for branch in &split.branches {
            let steps = self.parts(&branch.parts)?;
            let first = *branch
                .edges
                .first()
                .ok_or_else(|| fail(definition.range, "a branch needs a step"))?;
            branches.push((first, Graph::Array(Array { elem: steps })));
        }
        let value = |binding: BindingId| self.model.bindings[binding.0].value.clone();
        match &split.routing {
            Routing::OneOf(routes) => {
                let mut weights = Vec::new();
                for (route, (edge, _)) in routes.iter().zip(&branches) {
                    if let Some(guard) = route.guard.first() {
                        return Err(fail(
                            self.model.bindings[guard.0].range,
                            "a weighted split in a walk chooses by weight alone, guards are not supported yet",
                        ));
                    }
                    let weight = route
                        .weights
                        .first()
                        .copied()
                        .ok_or_else(|| fail(self.model.edges[edge.0].range, "a weighted branch needs a weight"))?;
                    weights.push(ArrayElem::Item(value(weight)));
                }
                let options = branches.into_iter().map(|(_, steps)| ArrayElem::Item(steps)).collect();
                let mut args = vec![
                    Graph::Str(format!("{}.{}{}", self.name, place + 1, self.round())),
                    Graph::Array(Array { elem: weights }),
                    Graph::Array(Array { elem: options }),
                ];
                args.extend(self.per.clone());
                Ok(Graph::Func {
                    func: Func::Call {
                        function: PICK.to_owned(),
                        args,
                        returns: FieldType::Array,
                        shape: None,
                    },
                    range: definition.range,
                })
            }
            Routing::Where {
                disjoint: true,
                conditions,
            } => {
                // the language proves the guards disjoint, so their order decides nothing
                let mut taken = Graph::Array(Array { elem: vec![] });
                for ((edge, steps), guards) in branches.into_iter().zip(conditions).rev() {
                    let guard = guards
                        .iter()
                        .map(|id| value(*id))
                        .reduce(|lhs, rhs| Graph::Binary {
                            op: bts_lang::BinOp::And,
                            lhs: Box::new(lhs),
                            rhs: Box::new(rhs),
                            range: self.model.edges[edge.0].range,
                        })
                        .ok_or_else(|| {
                            fail(
                                self.model.edges[edge.0].range,
                                "a branch of an exclusive split in a walk needs a `guard`",
                            )
                        })?;
                    taken = Graph::Cond {
                        cond: Box::new(guard),
                        then: Box::new(steps),
                        otherwise: Box::new(taken),
                    };
                }
                Ok(taken)
            }
            _ => Err(fail(
                definition.range,
                format!(
                    "a walk takes one branch at a split, so `{}` is not supported in it",
                    definition.kind
                ),
            )),
        }
    }
}

// the hyperedges that join walks, each with the walks it joins
// the role an incidence edge gives its participant: member, input or output
fn role(model: &Model, edge: EdgeId) -> &str {
    (model.edges[edge.0].props.iter())
        .map(|id| &model.bindings[id.0])
        .find(|binding| binding.path == ["role"])
        .and_then(|binding| match &binding.value {
            Graph::Str(role) => Some(role.as_str()),
            _ => None,
        })
        .unwrap_or("member")
}

fn relations(model: &Model) -> Vec<(VertexId, Vec<(EdgeId, VertexId)>)> {
    let mut found = Vec::new();
    for (index, vertex) in model.vertices.iter().enumerate() {
        if vertex.def.detail::<bts_lang::Participants>().is_none() {
            continue;
        }
        let relation = VertexId(index);
        let joined: Vec<_> = (model.edges.iter().enumerate())
            .filter(|(_, edge)| edge.def.detail::<bts_lang::Membership>() == Some(&bts_lang::Membership::Incidence))
            .filter_map(|(edge, joins)| {
                match (
                    joins.source == ElementId::Vertex(relation),
                    joins.target == ElementId::Vertex(relation),
                ) {
                    (true, false) => joins.target.vertex().map(|vertex| (EdgeId(edge), vertex)),
                    (false, true) => joins.source.vertex().map(|vertex| (EdgeId(edge), vertex)),
                    _ => None,
                }
            })
            .collect();
        if joined
            .iter()
            .any(|(_, other)| model.vertices[other.0].def.detail::<Build>() == Some(&Build::Steps))
        {
            found.push((relation, joined));
        }
    }
    found
}

// what a walk is related to: for each relation it is part of, what the other walks in it give
fn related(model: &Model, walk: VertexId) -> Result<Graph, Diag> {
    let mut elem = Vec::new();
    for (relation, joined) in relations(model) {
        if !joined.iter().any(|(_, other)| *other == walk) {
            continue;
        }
        let vertex = &model.vertices[relation.0];
        let mut others = Vec::new();
        // in a relation with a direction an input reads the outputs and an output reads the inputs
        let own: Vec<_> = (joined.iter())
            .filter(|(_, other)| *other == walk)
            .map(|(edge, _)| role(model, *edge))
            .collect();
        let read = |edge: EdgeId| match role(model, edge) {
            "input" => own.contains(&"output"),
            "output" => own.contains(&"input"),
            _ => own.contains(&"member"),
        };
        for (edge, other) in joined.iter().filter(|(edge, other)| *other != walk && read(*edge)) {
            let gives = (model.bindings.iter())
                .position(|binding| binding.owner == ElementId::Vertex(*other) && !binding.property && binding.path == [GIVES])
                .filter(|_| model.vertices[other.0].def.detail::<Build>() == Some(&Build::Steps))
                .ok_or_else(|| {
                    fail(
                        model.edges[edge.0].range,
                        "a relation in a world joins walks, and this is not one",
                    )
                })?;
            others.push(ArrayElem::Item(Graph::BindingRef(BindingId(gives), vertex.range)));
        }
        let key = vertex.name.clone().unwrap_or_else(|| vertex.kind.clone());
        if elem.iter().any(|field: &bts_lang::ObjectField| field.key == key) {
            return Err(fail(
                vertex.range,
                format!("two relations of one walk are both known as `{key}`, name them apart"),
            ));
        }
        elem.push(bts_lang::ObjectField {
            key,
            value: Graph::Array(Array { elem: others }),
        });
    }
    Ok(Graph::Object(Object { elem }))
}

/// Turns every walk in a model into the value of its `steps`.
///
/// A step's own fields do not depend on the walk, so they are read by name whether or
/// not a walk visits the step. What was built is read from the walk.
pub fn supply(model: &Model) -> Result<Supplied, Diag> {
    if let Some(selection) = settings(model).find(|s| s.validate != bts_lang::ValidationStage::Definition) {
        return Err(fail(
            model.vertices[selection.vertex.0].range,
            "world settings cannot enforce materialized graph constraints",
        ));
    }
    let mut supplied = Supplied {
        elements: elements(model),
        ..Supplied::default()
    };
    if let Some(join) = (supplied.elements.iter()).find_map(|element| match element {
        ElementId::Join(id) => Some(&model.joins[id.0]),
        _ => None,
    }) {
        return Err(fail(join.range, "a walk takes one path, so nothing in it is joined"));
    }
    for element in &supplied.elements {
        let ElementId::Edge(id) = element else { continue };
        let edge = &model.edges[id.0];
        let Some(source) = edge.source.vertex() else { continue };
        if edge.def.detail::<bts_lang::Membership>() == Some(&bts_lang::Membership::Incidence)
            && model.vertices[source.0].def.detail::<bts_lang::Participants>().is_some()
        {
            continue;
        }
        if model.vertices[source.0].def.detail::<Build>() == Some(&Build::Series) {
            continue;
        }
        if !Build::accepts_step(edge) {
            return Err(fail(
                edge.range,
                format!("a walk follows `control` edges, not `{}`", edge.kind),
            ));
        }
        if edge.direction != Direction::Directed {
            return Err(fail(edge.range, "a walk follows directed edges"));
        }

        if edge.split.is_none()
            && let Some(id) = edge.props.first()
        {
            return Err(fail(
                model.bindings[id.0].range,
                "a step outside a split is always taken, so its edge takes no properties",
            ));
        }
    }
    // a series has no steps, and its identifier is drawn for its number
    for series in each_series(model) {
        let vertex = &model.vertices[series.0];
        if let Some(edge) = model.edges.iter().find(|edge| edge.source == ElementId::Vertex(series)) {
            return Err(fail(edge.range, "a series has no steps, so nothing leaves it"));
        }
        if let Some(split) = model.splits.iter().find(|split| split.source == ElementId::Vertex(series)) {
            return Err(fail(split.range, "a series has no steps, so nothing leaves it"));
        }
        let number = (model.bindings.iter())
            .position(|binding| binding.owner == ElementId::Vertex(series) && !binding.property && binding.path == ["number"])
            .ok_or_else(|| fail(vertex.range, "a series needs a `number` field"))?;
        let name = vertex.name.clone().unwrap_or_else(|| format!("series{}", series.0));
        // where a trace sits is worked out from its index, the fewest turns and the most
        let prop = |key: &str| {
            (vertex.props.iter())
                .map(|id| &model.bindings[id.0])
                .find(|binding| binding.path == [key])
                .map(|binding| binding.value.clone())
        };
        supplied.context.push(Supply {
            vertex: series,
            key: PLACE.to_owned(),
            value: Graph::Func {
                func: Func::Call {
                    function: TURN.to_owned(),
                    args: vec![
                        Graph::Str(name.clone()),
                        Graph::Context {
                            owner: ElementId::Vertex(series),
                            path: vec!["trace_index".to_owned()],
                        },
                        prop("turns").unwrap_or(Graph::Num(bts_lang::Number::Int(1))),
                        prop("up_to").unwrap_or(Graph::Null),
                        prop("weights").unwrap_or(Graph::Null),
                    ],
                    returns: FieldType::Object,
                    shape: Some(PLACE_SHAPE),
                },
                range: vertex.range,
            },
        });
        supplied.context.push(Supply {
            vertex: series,
            key: IDENTITY.to_owned(),
            value: Graph::Func {
                func: Func::Call {
                    function: ID.to_owned(),
                    args: vec![Graph::Str(name), Graph::BindingRef(BindingId(number), vertex.range)],
                    returns: FieldType::String,
                    shape: None,
                },
                range: vertex.range,
            },
        });
    }
    let mut within: BTreeMap<VertexId, Vec<VertexId>> = BTreeMap::new();
    let mut drawn = drawn_per(model)?;
    for root in roots(model) {
        let vertex = &model.vertices[root.0];
        let name = qualified(model, root, vertex.name.clone().unwrap_or_else(|| format!("walk{}", root.0)));
        let per = drawn.remove(&root).flatten();
        let mut walker = Walker {
            model,
            name: name.clone(),
            per,
            splits: Vec::new(),
            rounds: Vec::new(),
            inner: Vec::new(),
            takes: match vertex.def.detail::<Takes>() {
                Some(Takes::Clauses) => CLAUSE,
                None => GIVES,
            },
        };
        let plan = walking::unfold_until(model, ElementId::Vertex(root), |vertex| {
            model.vertices[vertex.0].def.detail::<Build>() == Some(&Build::Steps)
        })
        .map_err(|diags| {
            let diag = diags.into_iter().next().expect("unfold reports its failure");
            if diag.what.contains("returns to a step it came through") {
                fail(diag.r#where, "a walk cannot return to a step it has visited yet")
            } else {
                diag
            }
        })?;
        if let Some((_, edge)) = model
            .edges
            .iter()
            .enumerate()
            .find(|(index, _)| plan.is_back(model, bts_lang::EdgeId(*index)))
        {
            return Err(fail(edge.range, "a walk cannot return to a step it has visited yet"));
        }
        let plan = walking::unroll(model, plan, 64);
        let steps = walker.parts(&plan.root.parts)?;
        supplied.context.push(Supply {
            vertex: root,
            key: STEPS.to_owned(),
            value: Graph::Array(Array { elem: steps }),
        });
        supplied.context.push(Supply {
            vertex: root,
            key: RELATED.to_owned(),
            value: related(model, root)?,
        });
        // the numbers a walk's kind may sample by, addressed like a split's draws
        let mut address = vec![Graph::Str(name.clone())];
        address.extend(walker.per.clone());
        supplied.context.push(Supply {
            vertex: root,
            key: DRAWS_KEY.to_owned(),
            value: Graph::Func {
                func: Func::Call {
                    function: DRAWS.to_owned(),
                    args: address,
                    returns: FieldType::Array,
                    shape: None,
                },
                range: vertex.range,
            },
        });
        // a key the walk's kind requires and nothing leads to it with is null, so a kind can ask whether it is there
        let required = (model.kind_names.get(&vertex.kind).into_iter())
            .flat_map(|kind| &model.kinds[kind.0].requires)
            .map(|key| key.name.as_str());
        for key in required {
            let known = [STEPS, RELATED, DRAWS_KEY, "trace_index", "history"].contains(&key)
                || supplied
                    .context
                    .iter()
                    .any(|supply| supply.vertex == root && supply.key == key);
            let led = (model.context.get(root.0).into_iter().flatten())
                .filter(|supply| supply.key == key)
                .flat_map(|supply| &supply.suppliers)
                .any(|supplier| (model.context_values.iter()).any(|value| value.key == key && value.owner == *supplier));
            if !known && !led {
                supplied.context.push(Supply {
                    vertex: root,
                    key: key.to_owned(),
                    value: Graph::Null,
                });
            }
        }
        within.insert(root, walker.inner);
    }
    // a walk is built before the walk it is a step of, so none is a step of itself
    for root in roots(model) {
        let mut pending = within[&root].clone();
        let mut seen = BTreeSet::new();
        while let Some(inner) = pending.pop() {
            if inner == root {
                return Err(fail(
                    model.vertices[root.0].range,
                    "this walk is a step of a walk that is a step of it, and a walk cannot build itself",
                ));
            }
            if seen.insert(inner) {
                pending.extend(within.get(&inner).into_iter().flatten().copied());
            }
        }
    }
    // a subgraph gathers walks under one name, and reads what each of them gives
    for subgraph in settings(model) {
        let mut elem = Vec::new();
        for member in &subgraph.vertices {
            let vertex = &model.vertices[member.0];
            let gives = (model.bindings.iter())
                .position(|binding| binding.owner == ElementId::Vertex(*member) && !binding.property && binding.path == [GIVES])
                .filter(|_| vertex.def.detail::<Build>() == Some(&Build::Steps));
            let (Some(gives), Some(name)) = (gives, &vertex.name) else {
                return Err(fail(
                    vertex.range,
                    "a subgraph in a world gathers named walks, and this is not one",
                ));
            };
            elem.push(bts_lang::ObjectField {
                key: name.clone(),
                value: Graph::BindingRef(BindingId(gives), model.vertices[subgraph.vertex.0].range),
            });
        }
        supplied.context.push(Supply {
            vertex: subgraph.vertex,
            key: MEMBERS.to_owned(),
            value: Graph::Object(Object { elem }),
        });
    }
    Ok(supplied)
}

/// A number from zero up to one for an address, the same in Rust, Python and TypeScript.
///
/// FNV-1a over the bytes of the address, then the 32-bit finalizer of MurmurHash3.
pub fn draw(address: &str) -> f64 {
    f64::from(hash(address)) / 4_294_967_296.0
}

/// The 32 bits an address hashes to, the same in Rust, Python and TypeScript.
pub fn hash(address: &str) -> u32 {
    let mut value: u32 = 2_166_136_261;
    for byte in address.bytes() {
        value = (value ^ u32::from(byte)).wrapping_mul(16_777_619);
    }
    value ^= value >> 16;
    value = value.wrapping_mul(0x85eb_ca6b);
    value ^= value >> 13;
    value = value.wrapping_mul(0xc2b2_ae35);
    value ^= value >> 16;
    value
}

/// The address of a split's draw: the seed, what the walk is drawn for, and the split.
///
/// A walk that does not say is drawn for the trace, by its index.
pub fn address(seed: u64, per: &str, label: &str) -> String {
    format!("{seed}/{per}/{label}")
}

// what a walk is drawn for, as the text every consumer writes the same way
fn drawn_for(per: &Value) -> Result<String, EvaluateError> {
    match per {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => match (number.as_i64(), number.as_u64(), number.as_f64()) {
            (Some(whole), _, _) => Ok(whole.to_string()),
            (_, Some(whole), _) => Ok(whole.to_string()),
            (_, _, Some(float)) if float.fract() == 0.0 && float.abs() <= 9_007_199_254_740_991.0 => {
                Ok((float as i64).to_string())
            }
            _ => Err(invalid(PER_SHAPE)),
        },
        _ => Err(invalid(PER_SHAPE)),
    }
}

const PER_SHAPE: &str = "a walk is drawn per a string or a whole number";

/// The branch a draw takes among weights, or none when no weight is positive.
pub fn take(weights: &[f64], draw: f64) -> Option<usize> {
    let total: f64 = weights.iter().sum();
    if total <= 0.0 {
        return None;
    }
    let target = draw * total;
    let mut reached = 0.0;
    let mut last = None;
    for (index, weight) in weights.iter().enumerate() {
        if *weight <= 0.0 {
            continue;
        }
        reached += weight;
        last = Some(index);
        if target < reached {
            return last;
        }
    }
    last
}

fn invalid(what: &'static str) -> EvaluateError {
    EvaluateError::Invalid(what.into())
}

/// Evaluates the pick a weighted split lowers to: the steps of the branch its draw takes.
pub(super) fn pick(args: &[Value], evaluation: &mut Evaluation<'_>) -> Result<Value, EvaluateError> {
    let (Value::String(label), Value::Array(weights), Value::Array(options), per) = (match args {
        [label, weights, options] => (label, weights, options, None),
        [label, weights, options, per] => (label, weights, options, Some(per)),
        _ => return Err(EvaluateError::Shape),
    }) else {
        return Err(EvaluateError::Shape);
    };
    let weights = (weights.iter())
        .map(|weight| match weight {
            Value::Number(number) => (number.as_f64())
                .filter(|weight| weight.is_finite() && *weight >= 0.0)
                .ok_or_else(|| invalid("a branch weight is a finite number that is not negative")),
            _ => Err(invalid("a branch weight is a number")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (seed, trace_index) = evaluation.address();
    let per = match per {
        Some(per) => drawn_for(per)?,
        None => trace_index.to_string(),
    };
    let taken = take(&weights, draw(&address(seed, &per, label)));
    Ok(match taken.and_then(|index| options.get(index)) {
        Some(steps) => steps.clone(),
        None => Value::Array(vec![]),
    })
}

/// Evaluates a series' identifier: sixteen hex digits drawn for its number.
pub(super) fn id(args: &[Value], evaluation: &mut Evaluation<'_>) -> Result<Value, EvaluateError> {
    let [Value::String(label), per] = args else {
        return Err(EvaluateError::Shape);
    };
    let (seed, _) = evaluation.address();
    let per = drawn_for(per)?;
    let half = |part: &str| hash(&address(seed, &per, &format!("{label}#{part}")));
    Ok(Value::String(format!("{:08x}{:08x}", half("a"), half("b"))))
}

/// Where a trace sits among series: the series' number, the turn within it and its length.
///
/// With one length every series has `turns` traces. With `up_to`, each draws a
/// length from `turns` to `up_to`, and a trace counts from the start of its block of
/// [`BLOCK`] traces. The last series of a block ends with the block, and its
/// length is the turns it has. The lengths are equally likely unless each is given a
/// weight, the first for `turns` and the last for `up_to`, at least one of them positive.
pub fn place(seed: u64, label: &str, index: u64, turns: u64, up_to: Option<u64>, weights: Option<&[f64]>) -> (u64, u64, u64) {
    let Some(up_to) = up_to else {
        return (index / turns, index % turns, turns);
    };
    let (block, offset) = (index / BLOCK, index % BLOCK);
    let (mut start, mut count) = (0, 0);
    loop {
        let drawn = draw(&address(seed, &block.to_string(), &format!("{label}#{count}")));
        let length = turns
            + match weights {
                Some(weights) => take(weights, drawn).unwrap_or(0) as u64,
                None => (drawn * (up_to - turns + 1) as f64) as u64,
            };
        if start + length > offset {
            return (block * BLOCK + count, offset - start, length.min(BLOCK - start));
        }
        start += length;
        count += 1;
    }
}

// a count of turns as written: a whole number of at least one
fn turns_of(value: &Value) -> Result<u64, EvaluateError> {
    match value {
        Value::Number(number) => (number.as_u64())
            .or_else(|| {
                number
                    .as_f64()
                    .filter(|float| float.fract() == 0.0 && *float >= 1.0)
                    .map(|float| float as u64)
            })
            .filter(|turns| (1..=BLOCK).contains(turns))
            .ok_or_else(|| invalid(TURNS_SHAPE)),
        _ => Err(invalid(TURNS_SHAPE)),
    }
}

const TURNS_SHAPE: &str = "a series has a whole number of turns from 1 to 256";
const WEIGHTS_SHAPE: &str = "a series takes one weight for each length from turns to up_to, none negative and one positive";

// the fewest turns, the most when stated, and a weight for each length when stated
type Lengths = (u64, Option<u64>, Option<Vec<f64>>);

// the lengths a series may run for, as its properties state them
fn lengths(turns: &Value, up_to: &Value, weights: &Value) -> Result<Lengths, EvaluateError> {
    let turns = turns_of(turns)?;
    let up_to = match up_to {
        Value::Null => None,
        up_to => Some(turns_of(up_to)?),
    };
    if up_to.is_some_and(|up_to| up_to < turns) {
        return Err(invalid("a series runs up to at least as many turns as it starts with"));
    }
    let weights = match (weights, up_to) {
        (Value::Null, _) => None,
        (Value::Array(weights), Some(up_to)) => {
            let weights = (weights.iter())
                .map(|weight| match weight {
                    Value::Number(number) => number.as_f64().filter(|weight| weight.is_finite() && *weight >= 0.0),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .filter(|weights| weights.len() as u64 == up_to - turns + 1 && weights.iter().any(|weight| *weight > 0.0))
                .ok_or_else(|| invalid(WEIGHTS_SHAPE))?;
            Some(weights)
        }
        _ => return Err(invalid(WEIGHTS_SHAPE)),
    };
    Ok((turns, up_to, weights))
}

// a property written as a number, null or a list of numbers, as the value a trace would read
fn written(value: &Graph) -> Option<Value> {
    match value {
        Graph::Null => Some(Value::Null),
        Graph::Num(bts_lang::Number::Int(whole)) => Some(Value::Number((*whole).into())),
        Graph::Num(bts_lang::Number::Float(float)) => serde_json::Number::from_f64(*float).map(Value::Number),
        Graph::Array(array) => (array.elem.iter())
            .map(|elem| match elem {
                ArrayElem::Item(item) => written(item),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(Value::Array),
        _ => None,
    }
}

/// Reports a series whose written lengths cannot hold, where the series is written.
///
/// A trace would fail on them the first time it asked where it sits. Lengths that are
/// computed are left to that trace.
pub fn bounds(model: &Model) -> Diags {
    let mut diags = Diags::new();
    for series in each_series(model) {
        let vertex = &model.vertices[series.0];
        let prop = |key: &str| {
            (vertex.props.iter())
                .map(|id| &model.bindings[id.0])
                .find(|binding| binding.path == [key])
        };
        let value = |key: &str, otherwise: Value| match prop(key) {
            Some(binding) => written(&binding.value),
            None => Some(otherwise),
        };
        let (Some(turns), Some(up_to), Some(weights)) = (
            value("turns", Value::Number(1.into())),
            value("up_to", Value::Null),
            value("weights", Value::Null),
        ) else {
            continue;
        };
        if let Err(EvaluateError::Invalid(what)) = lengths(&turns, &up_to, &weights) {
            let at = if what == WEIGHTS_SHAPE { prop("weights") } else { None };
            diags.push(fail(at.map_or(vertex.range, |binding| binding.range), what));
        }
    }
    diags
}

/// Evaluates a series' place for one trace.
pub(super) fn turn(args: &[Value], evaluation: &mut Evaluation<'_>) -> Result<Value, EvaluateError> {
    let [Value::String(label), Value::Number(index), turns, up_to, weights] = args else {
        return Err(EvaluateError::Shape);
    };
    let index = index.as_u64().ok_or(EvaluateError::Shape)?;
    let (turns, up_to, weights) = lengths(turns, up_to, weights)?;
    let (seed, _) = evaluation.address();
    let (number, turn, length) = place(seed, label, index, turns, up_to, weights.as_deref());
    let whole = |value: u64| Value::Number(value.into());
    Ok(Value::Object(BTreeMap::from([
        ("number".to_owned(), whole(number)),
        ("turn".to_owned(), whole(turn)),
        ("length".to_owned(), whole(length)),
    ])))
}

/// How many draws a walk is given. Styling a sentence takes far fewer.
pub const DRAWN: usize = 32;

/// The numbers a walk's kind may sample by: [`DRAWN`] draws of 53 bits each, addressed like a split's.
pub fn draws(seed: u64, per: &str, label: &str) -> Vec<f64> {
    (0..DRAWN)
        .map(|at| {
            let half = |part: &str| u64::from(hash(&address(seed, per, &format!("{label}~{at}{part}"))));
            ((half("a") << 21) | (half("b") >> 11)) as f64 / 9_007_199_254_740_992.0
        })
        .collect()
}

/// Evaluates the draws a walk is given.
pub(super) fn drawn(args: &[Value], evaluation: &mut Evaluation<'_>) -> Result<Value, EvaluateError> {
    let (seed, trace_index) = evaluation.address();
    let (label, per) = match args {
        [Value::String(label)] => (label, trace_index.to_string()),
        [Value::String(label), per] => (label, drawn_for(per)?),
        _ => return Err(EvaluateError::Shape),
    };
    let numbers = draws(seed, &per, label).into_iter().map(|draw| {
        serde_json::Number::from_f64(draw)
            .map(Value::Number)
            .ok_or(EvaluateError::Shape)
    });
    Ok(Value::Array(numbers.collect::<Result<_, _>>()?))
}

/// Evaluates `merge`: one object from many, where later keys win and null replaces nothing.
pub(super) fn merge(args: &[Value], _: &mut Evaluation<'_>) -> Result<Value, EvaluateError> {
    let [Value::Object(base), Value::Array(objects)] = args else {
        return Err(EvaluateError::Shape);
    };
    let mut merged = base.clone();
    for object in objects {
        match object {
            Value::Null => {}
            Value::Object(object) => {
                for (key, value) in object {
                    // a null replaces no value, and a key first stated as null is kept as null
                    if !matches!(value, Value::Null) || !merged.contains_key(key) {
                        merged.insert(key.clone(), value.clone());
                    }
                }
            }
            _ => return Err(invalid("merge: every item is an object or null")),
        }
    }
    Ok(Value::Object(merged))
}

/// The text the helpers that need the seed share, for one language.
pub(super) fn runtime(lang: crate::mocking::ScorerLang, _agent: bool) -> String {
    match lang {
        crate::mocking::ScorerLang::Python => PY_RUNTIME,
        crate::mocking::ScorerLang::Typescript => TS_RUNTIME,
    }
    .to_owned()
}

// `seeded` gives a run its seed
const PY_RUNTIME: &str = r#"
def seeded(random_source, seed=None, trace=0):
    if seed is None:
        seed = int(_draw(random_source) * 4294967296)
    def source():
        return random_source()
    source.seed, source.trace = seed, trace
    return source


def trace_of(random_source):
    return random_source.trace


def _world_hash(address):
    value = 2166136261
    for byte in address.encode("utf-8"):
        value = ((value ^ byte) * 16777619) & 0xFFFFFFFF
    value ^= value >> 16
    value = (value * 0x85EBCA6B) & 0xFFFFFFFF
    value ^= value >> 13
    value = (value * 0xC2B2AE35) & 0xFFFFFFFF
    value ^= value >> 16
    return value


def _world_draw(address):
    return _world_hash(address) / 4294967296


def _world_take(weights, draw):
    total = sum(weights)
    if total <= 0: return None
    target, reached, last = draw * total, 0.0, None
    for index, weight in enumerate(weights):
        if weight <= 0: continue
        reached += weight
        last = index
        if target < reached: return last
    return last


def _world_per(per):
    per = _value(per)
    if isinstance(per, str): return per
    if type(per) is int or (type(per) is float and per.is_integer() and abs(per) <= 9007199254740991): return str(int(per))
    raise TypeError("a walk is drawn per a string or a whole number")


def _world_pick(label, weights, options, *rest):
    *per, random_source = rest
    weights = [float(_num(weight)) for weight in _value(weights)]
    if any(weight < 0 for weight in weights): raise ValueError("a branch weight is a finite number that is not negative")
    drawn_for = _world_per(per[0]) if per else str(random_source.trace)
    taken = _world_take(weights, _world_draw(f"{random_source.seed}/{drawn_for}/{label}"))
    return [] if taken is None else _value(options)[taken]


def _world_turns(value):
    value = _value(value)
    if type(value) is float and value.is_integer(): value = int(value)
    if type(value) is not int or not 1 <= value <= 256: raise ValueError("a series has a whole number of turns from 1 to 256")
    return value


def _world_turn(label, index, turns, up_to, weights, random_source):
    index, turns, weights = int(_value(index)), _world_turns(turns), _value(weights)
    shape = "a series takes one weight for each length from turns to up_to, none negative and one positive"
    if _value(up_to) is None:
        if weights is not None: raise ValueError(shape)
        return {"number": index // turns, "turn": index % turns, "length": turns}
    up_to = _world_turns(up_to)
    if up_to < turns: raise ValueError("a series runs up to at least as many turns as it starts with")
    if weights is not None:
        if not isinstance(weights, list) or len(weights) != up_to - turns + 1: raise ValueError(shape)
        if any(type(weight) not in (int, float) or not _math.isfinite(weight) or weight < 0 for weight in weights) or not any(weights): raise ValueError(shape)
        weights = [float(weight) for weight in weights]
    block, offset = divmod(index, 256)
    start, count = 0, 0
    while True:
        drawn = _world_draw(f"{random_source.seed}/{block}/{label}#{count}")
        length = turns + (int(drawn * (up_to - turns + 1)) if weights is None else _world_take(weights, drawn))
        if start + length > offset: return {"number": block * 256 + count, "turn": offset - start, "length": min(length, 256 - start)}
        start += length
        count += 1


def _world_draws(label, *rest):
    *per, random_source = rest
    address = f"{random_source.seed}/{_world_per(per[0]) if per else random_source.trace}/{label}~"
    return [(_world_hash(f"{address}{at}a") * 2097152 + (_world_hash(f"{address}{at}b") >> 11)) / 9007199254740992 for at in range(32)]


def _world_id(label, per, random_source):
    address = f"{random_source.seed}/{_world_per(per)}/{label}#"
    return f"{_world_hash(address + 'a'):08x}{_world_hash(address + 'b'):08x}"
"#;

const TS_RUNTIME: &str = r#"
function seeded(randomSource: () => number, seed?: number | bigint, trace: number = 0): () => number {
    return Object.assign(() => randomSource(), { seed: seed ?? Math.floor(_draw(randomSource) * 4294967296), trace });
}
function traceOf(randomSource: () => number): number {
    return (randomSource as { trace?: number }).trace ?? 0;
}
function _world_hash(address: string): number {
    let value = 2166136261;
    for (const byte of new TextEncoder().encode(address)) value = Math.imul(value ^ byte, 16777619) >>> 0;
    value ^= value >>> 16;
    value = Math.imul(value, 0x85ebca6b) >>> 0;
    value ^= value >>> 13;
    value = Math.imul(value, 0xc2b2ae35) >>> 0;
    value ^= value >>> 16;
    return value >>> 0;
}
function _world_draw(address: string): number {
    return _world_hash(address) / 4294967296;
}
function _world_take(weights: number[], draw: number): number | null {
    const total = weights.reduce((sum, weight) => sum + weight, 0);
    if (total <= 0) return null;
    const target = draw * total;
    let reached = 0;
    let last: number | null = null;
    for (let index = 0; index < weights.length; index += 1) {
        if (weights[index] <= 0) continue;
        reached += weights[index];
        last = index;
        if (target < reached) return last;
    }
    return last;
}
function _world_per(per: unknown): string {
    per = _serialize(per);
    if (typeof per === "string") return per;
    if (typeof per === "number" && Number.isSafeInteger(per)) return String(per);
    throw new TypeError("a walk is drawn per a string or a whole number");
}
function _world_pick<T>(label: string, weights: unknown, options: T[][], ...rest: unknown[]): T[] {
    const randomSource = rest[rest.length - 1] as () => number;
    const drawnFor = rest.length > 1 ? _world_per(rest[0]) : String(traceOf(randomSource));
    const numbers: number[] = (_serialize(weights) as unknown[]).map(weight => {
        if (typeof weight !== "number" || !Number.isFinite(weight) || weight < 0) throw new RangeError("a branch weight is a finite number that is not negative");
        return weight;
    });
    const seed = (randomSource as { seed?: number | bigint }).seed;
    const taken = _world_take(numbers, _world_draw(`${seed}/${drawnFor}/${label}`));
    return taken === null ? [] : (_value(options) as T[][])[taken];
}
function _world_turns(value: unknown): number {
    value = _serialize(value);
    if (typeof value !== "number" || !Number.isInteger(value) || value < 1 || value > 256) throw new RangeError("a series has a whole number of turns from 1 to 256");
    return value;
}
function _world_turn(label: string, index: unknown, turnsValue: unknown, upToValue: unknown, weightsValue: unknown, randomSource: () => number): { number: number; turn: number; length: number } {
    const at = Number(_serialize(index));
    const turns = _world_turns(turnsValue);
    const weights = _serialize(weightsValue) ?? null;
    const shape = "a series takes one weight for each length from turns to up_to, none negative and one positive";
    if (_serialize(upToValue) === null || _serialize(upToValue) === undefined) {
        if (weights !== null) throw new RangeError(shape);
        return { number: Math.floor(at / turns), turn: at % turns, length: turns };
    }
    const upTo = _world_turns(upToValue);
    if (upTo < turns) throw new RangeError("a series runs up to at least as many turns as it starts with");
    if (weights !== null) {
        if (!Array.isArray(weights) || weights.length !== upTo - turns + 1) throw new RangeError(shape);
        if (weights.some(weight => typeof weight !== "number" || !Number.isFinite(weight) || weight < 0) || !weights.some(weight => weight > 0)) throw new RangeError(shape);
    }
    const seed = (randomSource as { seed?: number | bigint }).seed;
    const block = Math.floor(at / 256);
    const offset = at % 256;
    let start = 0;
    for (let count = 0; ; count += 1) {
        const drawn = _world_draw(`${seed}/${block}/${label}#${count}`);
        const length = turns + (weights === null ? Math.floor(drawn * (upTo - turns + 1)) : (_world_take(weights, drawn) as number));
        if (start + length > offset) return { number: block * 256 + count, turn: offset - start, length: Math.min(length, 256 - start) };
        start += length;
    }
}
function _world_draws(label: string, ...rest: unknown[]): number[] {
    const randomSource = rest[rest.length - 1] as () => number;
    const seed = (randomSource as { seed?: number | bigint }).seed;
    const address = `${seed}/${rest.length > 1 ? _world_per(rest[0]) : traceOf(randomSource)}/${label}~`;
    return Array.from({ length: 32 }, (_, at) => (_world_hash(`${address}${at}a`) * 2097152 + (_world_hash(`${address}${at}b`) >>> 11)) / 9007199254740992);
}
function _world_id(label: string, per: unknown, randomSource: () => number): string {
    const seed = (randomSource as { seed?: number | bigint }).seed;
    const address = `${seed}/${_world_per(per)}/${label}#`;
    const half = (part: string) => _world_hash(address + part).toString(16).padStart(8, "0");
    return half("a") + half("b");
}
"#;

// a written whole number, which a series takes for its fewest and most turns
fn written_turns(value: &Known) -> Option<u64> {
    match value {
        Known::Number { low, high, whole: true } if low == high && (1.0..=256.0).contains(low) => Some(*low as u64),
        _ => None,
    }
}

// a weight is a number that is not negative
fn weight(value: &Known) -> Option<(f64, f64)> {
    match value {
        Known::Number { low, high, .. } if *low >= 0.0 && high.is_finite() => Some((*low, *high)),
        _ => None,
    }
}

/// Whether a weighted split is sure to take a branch without raising.
///
/// It raises for a weight that is negative or no number, and for what it is drawn per
/// when that is neither a string nor a whole number.
pub(super) fn picks(args: &[Known]) -> bool {
    let (weights, options, per) = match args {
        [Known::Text(_), Known::Items(weights), Known::Items(options)] => (weights, options, None),
        [Known::Text(_), Known::Items(weights), Known::Items(options), per] => (weights, options, Some(per)),
        _ => return false,
    };
    weights.len() == options.len()
        && weights.iter().all(|value| weight(value).is_some())
        && !weights.iter().chain(options).any(|item| matches!(item, Known::Run(_)))
        && options
            .iter()
            .all(|option| matches!(option, Known::Items(_) | Known::List(_)))
        && per.is_none_or(Known::key)
}

/// What a weighted split gives: the steps of a branch that can be taken, or none when no weight is positive.
pub(super) fn picked(args: &[Known]) -> Known {
    let [_, Known::Items(weights), Known::Items(options), ..] = args else {
        return Known::List(Box::new(Known::Plain));
    };
    if weights.len() != options.len() || weights.iter().chain(options).any(|item| matches!(item, Known::Run(_))) {
        return Known::List(Box::new(Known::Plain));
    }
    let mut taken = Vec::new();
    for (value, option) in weights.iter().zip(options) {
        match weight(value) {
            // a weight of zero is never taken
            Some((_, high)) if high <= 0.0 => {}
            Some((low, _)) => taken.push((option.clone(), low > 0.0)),
            None => return Known::List(Box::new(Known::Plain)),
        }
    }
    // without a weight that is sure to be positive the split may take nothing
    let sure = taken.iter().any(|(_, positive)| *positive);
    let options = taken.into_iter().map(|(option, _)| option);
    let nothing = (!sure).then(|| Known::Items(vec![]));
    options.chain(nothing).reduce(Known::join).unwrap_or(Known::Items(vec![]))
}

/// Whether the place of a trace in a series is sure to be found without raising.
pub(super) fn places(args: &[Known]) -> bool {
    let [Known::Text(_), Known::Number { low, whole: true, .. }, turns, up_to, weights] = args else {
        return false;
    };
    let Some(turns) = written_turns(turns) else { return false };
    if *low < 0.0 {
        return false;
    }
    match (up_to, weights) {
        (Known::Null, Known::Null) => true,
        (up_to, weights) => {
            let Some(up_to) = written_turns(up_to).filter(|up_to| *up_to >= turns) else {
                return false;
            };
            match weights {
                Known::Null => true,
                Known::Items(weights) => {
                    !weights.iter().any(|item| matches!(item, Known::Run(_)))
                        && weights.len() as u64 == up_to - turns + 1
                        && weights.iter().all(|value| weight(value).is_some())
                        && weights.iter().any(|value| weight(value).is_some_and(|(low, _)| low > 0.0))
                }
                _ => false,
            }
        }
    }
}

/// What the place of a trace in a series is: three whole numbers.
pub(super) fn placed(_: &[Known]) -> Known {
    Known::Object(BTreeMap::from([
        ("number".to_owned(), Known::whole(0.0, 9_007_199_254_740_991.0)),
        ("turn".to_owned(), Known::whole(0.0, (BLOCK - 1) as f64)),
        ("length".to_owned(), Known::whole(1.0, BLOCK as f64)),
    ]))
}

/// Whether the draws of a walk are sure to be given without raising.
pub(super) fn draws_fit(args: &[Known]) -> bool {
    match args {
        [Known::Text(_)] => true,
        [Known::Text(_), per] => per.key(),
        _ => false,
    }
}

/// What the draws of a walk are: as many numbers from zero up to one as a walk may read.
pub(super) fn draws_given(_: &[Known]) -> Known {
    let draw = Known::Number {
        low: 0.0,
        high: 1.0,
        whole: false,
    };
    Known::Items(vec![draw; DRAWN])
}

/// Whether the identifier of a series is sure to be given without raising.
pub(super) fn names(args: &[Known]) -> bool {
    matches!(args, [Known::Text(_), per] if per.key())
}

/// What the identifier of a series is.
pub(super) fn named(_: &[Known]) -> Known {
    Known::Text(None)
}

/// The Python text of `merge`.
pub(super) const PY_MERGE: &str = r#"
def _world_merge(base, objects):
    merged = dict(_value(base))
    for item in _value(objects):
        if item is None: continue
        if not isinstance(item, dict): raise TypeError("merge: every item is an object or null")
        merged.update({key: value for key, value in item.items() if value is not None or key not in merged})
    return merged
"#;

/// The TypeScript text of `merge`.
pub(super) const TS_MERGE: &str = r#"
function _world_merge<T = Record<string, any>>(base: unknown, objects: unknown): T {
    const merged: Record<string, any> = { ..._value(base) };
    for (const item of _value(objects) as unknown[]) {
        if (item === null || item === undefined) continue;
        if (typeof item !== "object" || Array.isArray(item)) throw new TypeError("merge: every item is an object or null");
        for (const [key, value] of Object.entries(item)) if ((value ?? null) !== null || !(key in merged)) merged[key] = value ?? null;
    }
    return merged as T;
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Provider as _;

    // the agent tests check that Python and TypeScript take the same branches from the same seeds
    #[test]
    fn a_draw_is_a_fixed_function_of_its_address() {
        assert_eq!(draw(""), 0.6689221884589642);
        assert_eq!(draw("42/0/ask.1"), 0.10680331196635962);
        assert_eq!(draw("42/0/ask.2"), 0.8749931799247861);
        // an address is hashed as its bytes
        assert_eq!(draw("7/3/名前.1"), 0.9960092506371439);
        assert_eq!(draw("42/0/ask.1"), draw(&address(42, "0", "ask.1")));
        assert_ne!(draw("42/0/ask.1"), draw("42/1/ask.1"));
        assert_eq!(hash("42/0/chat#a"), 0x7afdce9);
    }

    #[test]
    fn a_trace_finds_its_place_among_series() {
        // with one length the place is arithmetic
        assert_eq!(place(7, "chat", 7, 3, None, None), (2, 1, 3));
        // with a range every trace of a block belongs to one series, in order, with no gaps
        let mut lengths = BTreeSet::new();
        for block in 0..4 {
            let (mut expected, mut left) = (None, 0);
            for offset in 0..BLOCK {
                let (number, turn, length) = place(7, "chat", block * BLOCK + offset, 2, Some(6), None);
                if left == 0 {
                    // a series opens where the one before it closed
                    assert_eq!(turn, 0);
                    assert_eq!(number, expected.map_or(block * BLOCK, |last: u64| last + 1));
                    assert!((1..=6).contains(&length));
                    // only the series the block cuts short has fewer turns than the fewest
                    assert!(length >= 2 || offset + length == BLOCK);
                    lengths.insert(length);
                    (expected, left) = (Some(number), length);
                }
                assert_eq!(Some(number), expected);
                assert_eq!(turn, length - left);
                left -= 1;
            }
            assert_eq!(left, 0);
        }
        // every length in the range turns up
        assert!((2..=6).all(|length| lengths.contains(&length)), "{lengths:?}");
        assert_eq!(
            place(7, "chat", 300, 2, Some(6), None),
            place(7, "chat", 300, 2, Some(6), None)
        );
        // equal weights are the same draw as no weights, and a length with no weight never turns up
        for index in 0..BLOCK {
            assert_eq!(
                place(7, "chat", index, 2, Some(6), None),
                place(7, "chat", index, 2, Some(6), Some(&[1.0; 5]))
            );
            let (_, turn, length) = place(7, "chat", index, 2, Some(4), Some(&[5.0, 0.0, 1.0]));
            assert!(
                length == 2 || length == 4 || (length == 1 && index == BLOCK - 1),
                "{index} {turn} {length}"
            );
        }
        // most series are short when the short lengths weigh the most
        let opens = |weights: Option<&[f64]>, wanted: u64| {
            (0..4 * BLOCK)
                .map(|index| place(7, "chat", index, 1, Some(4), weights))
                .filter(|(_, turn, length)| *turn == 0 && *length == wanted)
                .count()
        };
        assert!(opens(Some(&[8.0, 4.0, 2.0, 1.0]), 1) > 3 * opens(Some(&[8.0, 4.0, 2.0, 1.0]), 4));
        assert_ne!(
            (0..64)
                .map(|index| place(7, "chat", index, 2, Some(6), None))
                .collect::<Vec<_>>(),
            (0..64)
                .map(|index| place(8, "chat", index, 2, Some(6), None))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_draw_takes_a_branch_by_weight() {
        assert_eq!(take(&[2.0, 1.0, 1.0], 0.0), Some(0));
        assert_eq!(take(&[2.0, 1.0, 1.0], 0.49), Some(0));
        assert_eq!(take(&[2.0, 1.0, 1.0], 0.5), Some(1));
        assert_eq!(take(&[2.0, 1.0, 1.0], 0.99), Some(2));
        // a branch with no weight is never taken, and no weight at all takes nothing
        assert_eq!(take(&[0.0, 1.0], 0.0), Some(1));
        assert_eq!(take(&[0.0, 0.0], 0.3), None);
        assert_eq!(take(&[], 0.3), None);
    }

    // the world beside an agent of one step
    fn shape(world: &str) -> String {
        format!(
            "{world}\n(a:agent {{input: \"hi\", output: t.output}});\n(a)-|:control|->(t:task{{name: \"t\"}} {{input: a.input, output: \"ok\"}});\n"
        )
    }

    fn provider() -> crate::providers::With<crate::providers::braintrust::Bundle, crate::providers::world::Bundle> {
        crate::providers::With(crate::providers::braintrust::Bundle, crate::providers::world::Bundle)
    }

    fn rejected(source: &str) -> String {
        let errors = provider().compile_module(source, false).unwrap_err();
        errors.into_iter().map(|error| error.what).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_walk_drawn_for_more_than_a_trace_holds_nothing_that_samples() {
        // a function that samples is drawn again for every trace, so the walk would differ from turn to turn
        let told = |function: &str| format!("`{function}` samples again on every trace");
        for (world, function) in [
            (r#"(ticket:fact{per: "run"}) -|:control|->(:given{value: hex(8)});"#, "hex"),
            (
                r#"(ticket:fact{per: "run"}) -|:control|->(:given{value: {id: format("T-{}", range(1, 9))}});"#,
                "range",
            ),
            (
                r#"(customer:persona{style: choice("professional", "text_message"), per: "run"})
        -|:control|->(:statement{subject: "I", person: "first", verb: "wait"});"#,
                "choice",
            ),
            (
                r#"(ask:sentence{per: "run"})
        -|:control|->(:part{subject: "I", person: "first", verb: "need", complement: uuid()});"#,
                "uuid",
            ),
        ] {
            let source = shape(world);
            let errors = rejected(&source);
            assert!(errors.contains(&told(function)), "{world}: {errors}");
            // the same walk drawn for each trace may sample, since a new value is what it asks for
            let each_trace = source.replace(r#", per: "run""#, "").replace(r#"{per: "run"}"#, "");
            assert_ne!(each_trace, source);
            provider()
                .compile(&each_trace)
                .unwrap_or_else(|errors| panic!("{errors}\n{each_trace}"));
        }
        // it is reported where it is written
        let source = shape(r#"(ticket:fact{per: "run"}) -|:control|->(:given{value: hex(8)});"#);
        let errors = provider().compile_module(&source, false).unwrap_err();
        let error = errors.into_iter().next().unwrap();
        assert_eq!(&source[error.r#where.start..error.r#where.end], "hex(8)");
        // a walk that is a step and does not say is drawn for what its walk is drawn for
        let inner = r#"(outer:list{per: "run"})
        -|:control|->(code:fact)
            -|:control|->(:given{value: hex(8)});"#;
        assert!(rejected(&shape(inner)).contains(&told("hex")));
    }

    #[test]
    fn a_walk_that_is_a_step_of_walks_not_drawn_for_the_same_thing_has_to_say() {
        let shared = r#"(code:fact)
        =|:exclusive|=>[
            -|:control{weight: 1}|->(:given{value: "a"}),
            -|:control{weight: 1}|->(:given{value: "b"}),
        ];
    (once:list{per: "run"})
        -|:control|->(code);
    (often:list)
        -|:control|->(code);"#;
        assert!(rejected(&shape(shared)).contains("is a step of walks that are not drawn for the same thing"));
        let said = shared.replace("(code:fact)", r#"(code:fact{per: "run"})"#);
        provider().compile(&shape(&said)).unwrap_or_else(|errors| panic!("{errors}"));
    }
}
