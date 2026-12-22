//! Walking a world graph.
//!
//! A vertex whose kind derives from `walk` is built by the steps it leads to. The walk
//! visits what leaves each vertex in the order written, depth first, along `control`
//! edges. An exclusive split takes one eligible branch. Parallel and inclusive
//! splits gather all eligible branches. Each visited step gives one value, its `gives`
//! field, and the walk reads them in order as `context.steps`.
//!
//! Nothing interprets a graph when a trace is generated. [`supply`] turns each walk
//! into a value in the language's own model: an array where a step is what it gives
//! and splits supply the values of participating branches. The provider that lowers the model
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
/// The context key a population reads its member through.
pub const MEMBER_KEY: &str = "member";
/// The internal function a population's member lowers to.
pub const MEMBER: &str = "world.member";
/// The most members a population holds.
pub const MOST: u64 = 100_000;
/// The internal function a function that samples lowers to in a walk drawn `per` something.
pub const SAMPLE: &str = "world.sample";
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

// the `per` a walk is written with, when it is written with one
fn written_per(model: &Model, walk: VertexId) -> Option<Graph> {
    (model.vertices[walk.0].props.iter())
        .map(|id| &model.bindings[id.0])
        .find(|binding| binding.path == [PER])
        .map(|binding| binding.value.clone())
        .filter(|value| !matches!(value, Graph::Null))
}

// the field that holds the member a population drew, when the walk is a population
fn member_of(model: &Model, walk: VertexId) -> Option<BindingId> {
    let kind = model.kind_names.get(&model.vertices[walk.0].kind)?;
    if !model.kinds[kind.0].requires.iter().any(|key| key.name == MEMBER_KEY) {
        return None;
    }
    (model.bindings.iter())
        .position(|binding| binding.owner == ElementId::Vertex(walk) && !binding.property && binding.path == ["number"])
        .map(BindingId)
}

// What a walk states it is drawn for. A population is drawn for its member, and its `per` says what the member is drawn for.
fn stated(model: &Model, walk: VertexId) -> Option<Graph> {
    match member_of(model, walk) {
        Some(number) => Some(Graph::BindingRef(number, model.vertices[walk.0].range)),
        None => written_per(model, walk),
    }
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
/// Include joins so their routing and context requirements are checked too.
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
            // a step samples by what the walk is drawn for, with the functions that can
            let step = matches!(binding.owner, ElementId::Vertex(vertex)
                if vertex != root && model.vertices[vertex.0].def.detail::<Build>() != Some(&Build::Steps));
            for (function, range) in found {
                // a kind the provider ships samples by its draws, and a call that is not allowed is reported for itself
                if range.source >= model.user_sources || PRIVATE.contains(&function) || (step && KEYED.contains(&function)) {
                    continue;
                }
                let instead = if step {
                    "In a step, `range`, `chance`, `choice`, `weighted`, `hex`, `alphanum`, `uuid`, `person` and `company` are drawn for what the walk is drawn for. Use one of them or a split of `given` steps"
                } else {
                    "Draw the value in a step of the walk, or compute it from `context.draws` in a kind of your own"
                };
                diags.push(fail(
                    range,
                    format!(
                        "`{function}` samples again on every trace, and this walk is drawn `{PER}` something that outlasts one. {instead}"
                    ),
                ));
            }
        }
    }
    diags
}

// the functions the provider's kinds compute with
const PRIVATE: [&str; 3] = ["realize", "vary", "combine"];

// the functions that make someone or something up
const MADE_UP: [&str; 2] = ["person", "company"];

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

// the name a function that samples, or one that belongs to the provider's kinds, is written with
fn sampler(func: &Func) -> Option<&'static str> {
    match func {
        // what the provider's own kinds compute with, which a kind hands its draws, and what the provider makes up
        Func::Call { function, .. } => PRIVATE.iter().chain(&MADE_UP).copied().find(|name| *name == function),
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
    }
}

// the functions in a value that sample or belong to the provider's kinds, each with where it is written
fn sampled(value: &Graph, found: &mut Vec<(&'static str, SrcRange)>) {
    let mut read = value.clone();
    visit(&mut read, &mut |value| {
        if let Graph::Func { func, range } = value
            && let Some(name) = sampler(func)
        {
            found.push((name, *range));
        }
    });
}

// calls `on` with a value and then with every value written inside it, so `on` may write another in its place
fn visit(value: &mut Graph, on: &mut impl FnMut(&mut Graph)) {
    fn each<const N: usize>(values: [&mut Graph; N], on: &mut impl FnMut(&mut Graph)) {
        values.into_iter().for_each(|value| visit(value, on));
    }
    on(value);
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
            for part in &mut template.parts {
                if let bts_lang::Part::Dynamic(value) = part {
                    each([value], on);
                }
            }
        }
        Graph::Array(array) => {
            for ArrayElem::Item(value) | ArrayElem::Spread(value) in &mut array.elem {
                each([value], on);
            }
        }
        Graph::Object(object) => object.elem.iter_mut().for_each(|field| each([&mut field.value], on)),
        Graph::Unary { operand, .. } => each([operand], on),
        Graph::Binary { lhs, rhs, .. } => each([lhs, rhs], on),
        Graph::Cond { cond, then, otherwise } => each([cond, then, otherwise], on),
        Graph::Index { target, index, .. } => each([target, index], on),
        Graph::Slice { target, start, end, .. } => {
            each([target], on);
            for bound in start.iter_mut().chain(end) {
                each([bound], on);
            }
        }
        Graph::Func { func, .. } => match func {
            Func::Call { args, .. } | Func::Format { args, .. } => args.iter_mut().for_each(|value| each([value], on)),
            Func::Choice(values) | Func::Min(values) | Func::Max(values) => {
                values.iter_mut().for_each(|value| each([value], on))
            }
            Func::Weighted(options) => options.iter_mut().for_each(|option| each([&mut option.value], on)),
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
            Func::Upper { text } | Func::Lower { text } | Func::Trim { text } => each([text], on),
            Func::Len { target: value }
            | Func::Round { value }
            | Func::Floor { value }
            | Func::Ceil { value }
            | Func::Abs { value } => each([value], on),
            Func::Replace { text, from, to } => each([text, from, to], on),
            Func::Repeat {
                body: value,
                guard: min,
                limit: max,
                ..
            }
            | Func::Fold {
                items: value,
                initial: min,
                combine: max,
                ..
            }
            | Func::Clamp { value, min, max } => each([value, min, max], on),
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
            | Func::Collect {
                items: first,
                body: second,
                ..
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
            } => each([first, second], on),
        },
    }
}

// whether a value samples, read through what its step wrote elsewhere
fn samples_in(model: &Model, value: &Graph, step: VertexId) -> bool {
    let mut found = false;
    visit(&mut value.clone(), &mut |value| match value {
        Graph::Func { func, .. } => found |= sampler(func).is_some_and(|name| !PRIVATE.contains(&name)),
        Graph::BindingRef(id, _) if model.bindings[id.0].owner == ElementId::Vertex(step) => {
            found |= samples_in(model, &model.bindings[id.0].value, step);
        }
        _ => {}
    });
    found
}

// the functions a step of a walk drawn `per` something may sample with
const KEYED: [&str; 9] = [
    "range", "chance", "choice", "weighted", "hex", "alphanum", "uuid", "person", "company",
];

// what someone made up holds, so reads into it are typed
pub(super) const PERSON_SHAPE: bts_lang::ResultShape = bts_lang::ResultShape::Object(&[
    ("name", bts_lang::ResultShape::Scalar(FieldType::String)),
    ("first", bts_lang::ResultShape::Scalar(FieldType::String)),
    ("last", bts_lang::ResultShape::Scalar(FieldType::String)),
    ("email", bts_lang::ResultShape::Scalar(FieldType::String)),
]);
pub(super) const COMPANY_SHAPE: bts_lang::ResultShape = bts_lang::ResultShape::Object(&[
    ("name", bts_lang::ResultShape::Scalar(FieldType::String)),
    ("domain", bts_lang::ResultShape::Scalar(FieldType::String)),
]);

// A function that samples as the draw it becomes in a walk drawn `per` something:
// the way it draws, what it draws from, and what it gives.
type KeyedDraw = (&'static str, Vec<Graph>, FieldType, Option<bts_lang::ResultShape>);

fn keyed_draw(func: &Func) -> Option<KeyedDraw> {
    let whole = |value: i64| Graph::Num(bts_lang::Number::Int(value));
    let float = |value: f64| Graph::Num(bts_lang::Number::Float(value));
    let list = |elem: Vec<Graph>| {
        Graph::Array(Array {
            elem: elem.into_iter().map(ArrayElem::Item).collect(),
        })
    };
    Some(match func {
        Func::Hex { length } => ("hex", vec![whole(*length as i64)], FieldType::String, None),
        Func::Alphanum { length } => ("alphanum", vec![whole(*length as i64)], FieldType::String, None),
        Func::Uuid => ("uuid", vec![], FieldType::String, None),
        Func::Range(bts_lang::Range::Int { min, max }) => ("integer", vec![whole(*min), whole(*max)], FieldType::Number, None),
        Func::Range(bts_lang::Range::Float { min, max }) => ("float", vec![float(*min), float(*max)], FieldType::Number, None),
        Func::Chance { probability } => ("chance", vec![float(*probability)], FieldType::Boolean, None),
        Func::Choice(values) => ("choice", vec![list(values.clone())], FieldType::Any, None),
        Func::Weighted(options) => (
            "weighted",
            vec![
                list(options.iter().map(|option| float(option.weight)).collect()),
                list(options.iter().map(|option| option.value.clone()).collect()),
            ],
            FieldType::Any,
            None,
        ),
        Func::Call { function, args, .. } if args.is_empty() && function == "person" => {
            ("person", vec![], FieldType::Object, Some(PERSON_SHAPE))
        }
        Func::Call { function, args, .. } if args.is_empty() && function == "company" => {
            ("company", vec![], FieldType::Object, Some(COMPANY_SHAPE))
        }
        _ => return None,
    })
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
    members: BTreeSet<VertexId>,
    // the walks that are steps of this one
    inner: Vec<VertexId>,
    // how many functions that sample the walk has drawn for what it is drawn for
    drawn: usize,
    violations: &'a BTreeMap<SplitId, String>,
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

    // What a step of a walk drawn `per` something gives, where each function that samples is a draw
    // addressed like a split's. The step is then the same whenever the walk is, in data and in a generated agent.
    fn keyed(&mut self, mut value: Graph, step: VertexId, per: &Graph) -> Graph {
        let model = self.model;
        let mut drawn = self.drawn;
        visit(&mut value, &mut |value| {
            // a draw the step wrote in a property is read where the step gives it
            while let Graph::BindingRef(id, _) = value
                && model.bindings[id.0].owner == ElementId::Vertex(step)
                && samples_in(model, &model.bindings[id.0].value, step)
            {
                *value = model.bindings[id.0].value.clone();
            }
            let Graph::Func { func, range } = value else { return };
            let Some((kind, args, returns, shape)) = keyed_draw(func) else {
                return;
            };
            drawn += 1;
            let mut call = vec![
                Graph::Str(format!("{}:{drawn}", self.name)),
                per.clone(),
                Graph::Str(kind.to_owned()),
            ];
            call.extend(args);
            *value = Graph::Func {
                func: Func::Call {
                    function: SAMPLE.to_owned(),
                    args: call,
                    returns,
                    shape,
                },
                range: *range,
            };
        });
        self.drawn = drawn;
        value
    }

    // what a step gives, without the keys it was not written with
    fn gives(&mut self, step: VertexId) -> Result<Graph, Diag> {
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
        let gives = match &binding.value {
            // a part states only the properties it was given, and a `given` states what its author wrote
            Graph::Object(object) if vertex.def.detail::<Stated>().is_none() => Graph::Object(Object {
                elem: (object.elem.iter())
                    .filter(|field| !matches!(self.resolved(&field.value), Graph::Null))
                    .cloned()
                    .collect(),
            }),
            value => value.clone(),
        };
        // a walk that is a step draws for itself
        Ok(match self.per.clone() {
            Some(per) if vertex.def.detail::<Build>() != Some(&Build::Steps) => self.keyed(gives, step, &per),
            _ => gives,
        })
    }

    fn parts(&mut self, parts: &[Part]) -> Result<Vec<ArrayElem>, Diag> {
        let mut steps = Vec::new();
        for part in parts {
            match part {
                Part::Step(step) => {
                    let target = step.element.vertex_end();
                    self.members.insert(target);
                    let gives = self.gives(target)?;
                    if !matches!(gives, Graph::Null) {
                        steps.push(ArrayElem::Item(gives));
                    }
                    if self.model.vertices[target.0].def.detail::<Build>() == Some(&Build::Steps) {
                        self.inner.push(target);
                    }
                }
                Part::Loop(group) => {
                    let header = group.header.vertex_end();
                    let vertex = &self.model.vertices[header.0];
                    let bad = || {
                        fail(
                            vertex.range,
                            "a world loop requires a named step with one guarded self-return and max_traversals",
                        )
                    };
                    let [back] = group.back.as_slice() else { return Err(bad()) };
                    let edge = &self.model.edges[back.edge.0];
                    if edge.source != group.header
                        || edge.split.is_some()
                        || group
                            .parts
                            .iter()
                            .skip(1)
                            .any(|part| !matches!(part,Part::Split(s) if s.branches.iter().all(|b|b.edges==[back.edge])))
                    {
                        return Err(bad());
                    }
                    let name = vertex.name.as_ref().ok_or_else(bad)?;
                    let limit = &self.model.bindings[back.bound.ok_or_else(bad)?.0].value;
                    if !matches!(limit, Graph::Num(bts_lang::Number::Int(0..=10000))) {
                        return Err(bad());
                    }
                    let mut guard = edge
                        .props
                        .iter()
                        .map(|id| &self.model.bindings[id.0])
                        .find(|b| b.path == ["guard"])
                        .ok_or_else(bad)?
                        .value
                        .clone();
                    self.members.insert(header);
                    let value = self.gives(header)?;
                    let mut body = self.resolved(&value).clone();
                    let mut invalid = false;
                    for (is_guard, expr) in [(false, &mut body), (true, &mut guard)] {
                        visit(expr, &mut |v| {
                            if let Graph::BindingRef(id, _) = v
                                && self.model.bindings[id.0].owner == group.header
                            {
                                if is_guard && self.model.bindings[id.0].path == [self.takes] {
                                    *v = Graph::Context {
                                        owner: ElementId::Edge(back.edge),
                                        path: vec!["current_value".into()],
                                    };
                                } else {
                                    // Following another field may close a circular read.
                                    invalid = true;
                                }
                            }
                            if let Graph::Context { owner, path } = v
                                && path.first().is_some_and(|k| k == "history")
                            {
                                if path.get(1) != Some(name) || path.len() != 2 {
                                    invalid = true
                                }
                                *owner = ElementId::Edge(back.edge);
                                path.truncate(1);
                                path[0] = "prior_occurrences".into();
                            }
                        });
                    }
                    if invalid {
                        return Err(bad());
                    }
                    steps.push(ArrayElem::Spread(Graph::Func {
                        func: Func::Repeat {
                            scope: back.edge,
                            limit: Box::new(limit.clone()),
                            body: Box::new(body),
                            guard: Box::new(guard),
                        },
                        range: edge.range,
                    }));
                }
                Part::Join(join) => {
                    let definition = &self.model.joins[join.join.0];
                    if let walking::Enabling::Fold { initial, combine, .. } = join.enabled.rule {
                        let bad = || {
                            fail(
                                definition.range,
                                "a world reduce takes results of one each branch and gives its accumulator",
                            )
                        };
                        let [edge] = definition.inputs.as_slice() else {
                            return Err(bad());
                        };
                        let edge = &self.model.edges[edge.0];
                        let Some(ArrayElem::Spread(
                            items @ Graph::Func {
                                func: Func::Collect { scope, body, .. },
                                ..
                            },
                        )) = steps.last()
                        else {
                            return Err(bad());
                        };
                        let [Part::Step(target)] = join.parts.as_slice() else {
                            return Err(bad());
                        };
                        if !matches!(body.as_ref(),Graph::Array(a) if matches!(a.elem.as_slice(),[ArrayElem::Item(_)]))
                            || self.model.splits[scope.0].branches.len() != 1
                            || edge.split != Some(*scope)
                            || join.enabled.correlate.is_some()
                            || !matches!(join.enabled.observe, walking::Observe::Result)
                        {
                            return Err(bad());
                        }
                        let vertex = target.element.vertex_end();
                        self.members.insert(vertex);
                        let output = self.gives(vertex)?;
                        if !matches!(self.resolved(&output),Graph::Context{path,..} if path==&["accumulator"]) {
                            return Err(bad());
                        }
                        let mut combine = self.model.bindings[combine.0].value.clone();
                        let mut invalid = false;
                        visit(&mut combine, &mut |value| {
                            if let Graph::Context { path, .. } = value {
                                invalid |= !matches!(path.first().map(String::as_str), Some("accumulator"))
                                    && !(path.first().is_some_and(|k| k == "arrival")
                                        && path.get(1).is_some_and(|k| k == "value"));
                            }
                        });
                        if invalid {
                            return Err(bad());
                        }
                        let value = Graph::Func {
                            func: Func::Fold {
                                scope: join.join,
                                items: Box::new(items.clone()),
                                initial: Box::new(self.model.bindings[initial.0].value.clone()),
                                combine: Box::new(combine),
                            },
                            range: definition.range,
                        };
                        *steps.last_mut().unwrap() = ArrayElem::Spread(value);
                        continue;
                    }
                    if !matches!(join.enabled.rule, walking::Enabling::Every)
                        || join.enabled.correlate.is_some()
                        || definition.inputs.iter().any(|id| {
                            let edge = &self.model.edges[id.0];
                            edge.split.is_none_or(|split| self.model.splits[split.0].kind != "parallel")
                        })
                    {
                        return Err(fail(definition.range, "world synchronize requires parallel inputs"));
                    }
                    steps.extend(self.parts(&join.parts)?);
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
                    let body = Graph::Array(Array {
                        elem: self.parts(&group.parts)?,
                    });
                    steps.push(ArrayElem::Spread(Graph::Func {
                        func: Func::Collect {
                            scope: id,
                            violation: self.violations.get(&id).cloned(),
                            items: Box::new(self.model.bindings[count.0].value.clone()),
                            body: Box::new(body),
                        },
                        range: split.range,
                    }));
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

    fn split(&mut self, split: &Split) -> Result<Graph, Diag> {
        let definition = match split.by {
            ElementId::Split(id) => Some((id, &self.model.splits[id.0])),
            _ => None,
        };
        let range = definition.map_or_else(|| self.model.vertices[split.by.vertex_end().0].range, |(_, d)| d.range);
        let mut place = None;
        if let Some((id, definition)) = definition {
            if let Some(prop) = definition.props.first() {
                return Err(fail(
                    self.model.bindings[prop.0].range,
                    "a split in a walk takes no properties",
                ));
            }
            place = Some(match self.splits.iter().position(|known| *known == id) {
                Some(place) => place,
                None => {
                    self.splits.push(id);
                    self.splits.len() - 1
                }
            });
        }
        let mut branches = Vec::new();
        for branch in &split.branches {
            let steps = self.parts(&branch.parts)?;
            let first = *branch.edges.first().ok_or_else(|| fail(range, "a branch needs a step"))?;
            branches.push((first, Graph::Array(Array { elem: steps })));
        }
        let value = |binding: BindingId| self.model.bindings[binding.0].value.clone();
        let eligible = |guards: &[BindingId], edge: EdgeId| {
            guards.iter().map(|id| value(*id)).reduce(|lhs, rhs| Graph::Binary {
                op: bts_lang::BinOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                range: self.model.edges[edge.0].range,
            })
        };
        match &split.routing {
            Routing::OneOf(routes) => {
                let place = place.ok_or_else(|| fail(range, "weighted choices need an explicit split"))?;
                let mut weights = Vec::new();
                for (route, (edge, _)) in routes.iter().zip(&branches) {
                    let weight = route
                        .weights
                        .first()
                        .copied()
                        .ok_or_else(|| fail(self.model.edges[edge.0].range, "a weighted branch needs a weight"))?;
                    let mut weight = value(weight);
                    if let Some(guard) = eligible(&route.guard, *edge) {
                        weight = Graph::Cond {
                            cond: Box::new(guard),
                            then: Box::new(weight),
                            otherwise: Box::new(Graph::Num(bts_lang::Number::Int(0))),
                        };
                    }
                    weights.push(ArrayElem::Item(weight));
                }
                let options = branches.into_iter().map(|(_, steps)| ArrayElem::Item(steps)).collect();
                let mut args = vec![
                    Graph::Str(format!("{}.{}", self.name, place + 1)),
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
                    range,
                })
            }
            Routing::Where {
                disjoint: true,
                conditions,
            } => {
                // the language proves the guards disjoint, so their order decides nothing
                let mut taken = Graph::Array(Array { elem: vec![] });
                for ((edge, steps), guards) in branches.into_iter().zip(conditions).rev() {
                    let guard = eligible(guards, edge).ok_or_else(|| {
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
            Routing::Where {
                conditions,
                disjoint: false,
            } => {
                let mut elem = Vec::new();
                for ((edge, steps), guards) in branches.into_iter().zip(conditions) {
                    let taken = match eligible(guards, edge) {
                        Some(cond) => Graph::Cond {
                            cond: Box::new(cond),
                            then: Box::new(steps),
                            otherwise: Box::new(Graph::Array(Array { elem: vec![] })),
                        },
                        None => steps,
                    };
                    elem.push(ArrayElem::Spread(taken));
                }
                Ok(Graph::Array(Array { elem }))
            }
            _ => Err(fail(range, "unsupported walk split")),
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
    // a setting gathers one value per named walk even when the walk has no steps
    let mut checked = std::borrow::Cow::Borrowed(model);
    for selection in settings(model).filter(|s| s.validate != bts_lang::ValidationStage::Definition) {
        if !selection.edges.is_empty()
            || selection
                .vertices
                .iter()
                .any(|v| model.vertices[v.0].def.detail::<Build>() != Some(&Build::Steps))
        {
            return Err(fail(
                model.vertices[selection.vertex.0].range,
                "materialized settings require named walks without selected edges",
            ));
        }
        model
            .check_fixed_membership(selection.vertex)
            .map_err(|errors| errors.into_iter().next().unwrap())?;
        if let Some(done) = checked.to_mut().subgraphs.iter_mut().find(|s| s.vertex == selection.vertex) {
            done.validate = bts_lang::ValidationStage::Definition;
        }
    }
    // Prove that each selected member is visited once per item, through a
    // unique unconditional chain. Then all instances have isomorphic topology.
    // A failed check is observable only if that group actually materializes.
    let mut violations = BTreeMap::new();
    let owned = elements(model);
    for selection in model.subgraphs.iter().filter(|s| {
        s.validate != bts_lang::ValidationStage::Definition
            && !s.vertices.is_empty()
            && s.vertices.iter().all(|v| owned.contains(&ElementId::Vertex(*v)))
    }) {
        let group_of = |mut v: VertexId| -> Option<SplitId> {
            for _ in 0..model.vertices.len() {
                let mut incoming = model
                    .edges
                    .iter()
                    .filter(|e| e.target == ElementId::Vertex(v) && e.def.control().is_some());
                let edge = incoming.next()?;
                if incoming.next().is_some() || !edge.props.is_empty() || !Build::accepts_step(edge) {
                    return None;
                }
                if let Some(id) = edge.split {
                    return (model.splits[id.0].kind == "each").then_some(id);
                }
                v = edge.source.vertex()?;
            }
            None
        };
        let Some(group) = group_of(selection.vertices[0]) else {
            continue;
        };
        if !selection.vertices.iter().all(|v| group_of(*v) == Some(group))
            || !selection.edges.iter().all(|e| Build::accepts_step(&model.edges[e.0]))
        {
            continue;
        }
        if let Err(errors) = model.check_fixed_membership(selection.vertex) {
            violations
                .entry(group)
                .or_insert_with(|| format!("{} item 0: {}", model.label(selection.vertex), errors[0].what));
        }
        if let Some(done) = checked.to_mut().subgraphs.iter_mut().find(|s| s.vertex == selection.vertex) {
            done.validate = bts_lang::ValidationStage::Definition;
        }
    }
    // Resolve single-source field ports before binding repeated steps. A reference
    // inside Collect will then resolve against its own occurrence.
    let mut taken = BTreeSet::new();
    for element in elements(model) {
        let ElementId::Edge(id) = element else { continue };
        let edge = &model.edges[id.0];
        if let Some(wire) = &edge.wire {
            if !taken.insert(wire.take) || !edge.props.is_empty() {
                return Err(fail(edge.range, "a world field needs one unconditional giver"));
            }
            checked.to_mut().bindings[wire.take.0].value = Graph::BindingRef(wire.give, edge.range);
        }
    }
    let model = checked.as_ref();
    let mut supplied = Supplied {
        elements: elements(model),
        ..Supplied::default()
    };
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
        if edge.wire.is_some() {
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
            && let Some(id) = edge
                .props
                .iter()
                .find(|id| model.bindings[id.0].path != ["guard"] && model.bindings[id.0].path != ["max_traversals"])
        {
            return Err(fail(
                model.bindings[id.0].range,
                "a control edge outside a walk split takes only guard",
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
    let mut members = BTreeMap::new();
    let mut within: BTreeMap<VertexId, Vec<VertexId>> = BTreeMap::new();
    let mut drawn = drawn_per(model)?;
    for root in roots(model) {
        let vertex = &model.vertices[root.0];
        let name = qualified(model, root, vertex.name.clone().unwrap_or_else(|| format!("walk{}", root.0)));
        let per = drawn.remove(&root).flatten();
        // a population draws one of its members, for the trace or for what its `per` says
        if member_of(model, root).is_some() {
            let prop = |key: &str| {
                (vertex.props.iter())
                    .map(|id| &model.bindings[id.0])
                    .find(|binding| binding.path == [key])
                    .map(|binding| binding.value.clone())
            };
            let mut args = vec![
                Graph::Str(name.clone()),
                prop("size").ok_or_else(|| fail(vertex.range, "a population needs a `size`"))?,
                prop("skew").unwrap_or(Graph::Num(bts_lang::Number::Int(1))),
            ];
            args.extend(written_per(model, root));
            supplied.context.push(Supply {
                vertex: root,
                key: MEMBER_KEY.to_owned(),
                value: Graph::Func {
                    func: Func::Call {
                        function: MEMBER.to_owned(),
                        args,
                        returns: FieldType::Number,
                        shape: None,
                    },
                    range: vertex.range,
                },
            });
        }
        let mut walker = Walker {
            model,
            name: name.clone(),
            per,
            splits: Vec::new(),
            members: BTreeSet::new(),
            inner: Vec::new(),
            drawn: 0,
            violations: &violations,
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
            let known = [STEPS, RELATED, DRAWS_KEY, MEMBER_KEY, "trace_index", "history"].contains(&key)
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
        members.insert(root, walker.members);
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
    // Resolve repeated steps inside the collection body. References to other
    // walks remain shared, even when read from many iterations.
    let mut replacements = Vec::new();
    for (index, entry) in supplied.context.iter().enumerate() {
        if entry.key != STEPS {
            continue;
        }
        let mut value = entry.value.clone();
        let mut local = members[&entry.vertex].clone();
        let mut pending = within[&entry.vertex].clone();
        while let Some(child) = pending.pop() {
            if let Some(children) = members.get(&child) {
                for member in children {
                    if local.insert(*member) {
                        pending.push(*member);
                    }
                }
            }
        }
        bind_iterations(model, &supplied, &local, &mut value, &mut Vec::new(), &mut BTreeSet::new())?;
        replacements.push((index, value));
    }
    for (index, value) in replacements {
        supplied.context[index].value = value;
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

fn bind_iterations(
    model: &Model,
    supplied: &Supplied,
    local: &BTreeSet<VertexId>,
    value: &mut Graph,
    scopes: &mut Vec<SplitId>,
    active: &mut BTreeSet<BindingId>,
) -> Result<(), Diag> {
    if let Graph::Func {
        func: Func::Collect { scope, items, body, .. },
        ..
    } = value
    {
        bind_iterations(model, supplied, local, items, scopes, active)?;
        scopes.push(*scope);
        bind_iterations(model, supplied, local, body, scopes, active)?;
        scopes.pop();
        return Ok(());
    }
    if let Some(scope) = scopes.last() {
        match value {
            Graph::BindingRef(id, range) => {
                let id = *id;
                let binding = &model.bindings[id.0];
                if matches!(binding.owner, ElementId::Vertex(v) if local.contains(&v)) {
                    if !active.insert(id) {
                        return Err(fail(*range, "a repeated step cannot read itself"));
                    }
                    *value = binding.value.clone();
                    bind_iterations(model, supplied, local, value, scopes, active)?;
                    active.remove(&id);
                    return Ok(());
                }
            }
            Graph::Context { owner, path } => {
                if matches!(path.first().map(String::as_str), Some("item" | "index" | "count")) {
                    *owner = ElementId::Split(*scope);
                } else if let ElementId::Vertex(v) = owner
                    && local.contains(v)
                    && path.len() == 1
                    && let Some(source) = supplied.value(*v, &path[0])
                {
                    *value = source.clone();
                    return bind_iterations(model, supplied, local, value, scopes, active);
                }
            }
            Graph::Template(template) => {
                for part in &mut template.parts {
                    if let bts_lang::Part::BindingRef(id) = part {
                        *part = bts_lang::Part::Dynamic(Graph::BindingRef(*id, model.bindings[id.0].range));
                    }
                }
            }
            Graph::Func {
                func: Func::Call { function, args, .. },
                range,
            } if matches!(function.as_str(), PICK | SAMPLE | DRAWS) => {
                if let Graph::Str(label) = &args[0] {
                    let mut pieces = vec![format!("{label}#")];
                    pieces.extend((1..scopes.len()).map(|_| "#".to_owned()));
                    pieces.push(String::new());
                    args[0] = Graph::Func {
                        func: Func::Format {
                            pieces,
                            args: scopes
                                .iter()
                                .map(|id| Graph::Context {
                                    owner: ElementId::Split(*id),
                                    path: vec!["index".into()],
                                })
                                .collect(),
                        },
                        range: *range,
                    };
                }
                for arg in &mut args[1..] {
                    bind_iterations(model, supplied, local, arg, scopes, active)?;
                }
                return Ok(());
            }
            _ => {}
        }
    }
    for child in value.operands_mut() {
        bind_iterations(model, supplied, local, child, scopes, active)?;
    }
    Ok(())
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

/// Reports a series whose written lengths cannot hold, where the series is written, and a population
/// whose written size or skew cannot.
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
    // a population states how many members it has and how unevenly they are drawn
    for walk in roots(model).filter(|walk| member_of(model, *walk).is_some()) {
        let written = |key: &str| {
            (model.vertices[walk.0].props.iter())
                .map(|id| &model.bindings[id.0])
                .find(|binding| binding.path == [key])
                .and_then(|binding| Some((binding.range, written(&binding.value)?)))
        };
        let one = Value::Number(1.into());
        for (key, size, skew) in [("size", written("size"), None), ("skew", None, written("skew"))] {
            let Some((range, _)) = size.as_ref().or(skew.as_ref()) else {
                continue;
            };
            let size = size.as_ref().map_or(&one, |(_, size)| size);
            let skew = skew.as_ref().map_or(&one, |(_, skew)| skew);
            if let Err(EvaluateError::Invalid(what)) = crowd(size, skew) {
                diags.push(fail(*range, format!("{what}, and this `{key}` is not")));
            }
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

const SIZE_SHAPE: &str = "a population has a whole number of members from 1 to 100000";
const SKEW_SHAPE: &str = "the skew of a population is a number from 0 up";

// how many members a population has and how unevenly they are drawn, as its properties state them
fn crowd(size: &Value, skew: &Value) -> Result<(u64, f64), EvaluateError> {
    let number = |value: &Value| match value {
        Value::Number(number) => number.as_f64(),
        _ => None,
    };
    let size = number(size)
        .filter(|size| size.fract() == 0.0 && (1.0..=MOST as f64).contains(size))
        .ok_or_else(|| invalid(SIZE_SHAPE))?;
    let skew = number(skew)
        .filter(|skew| skew.is_finite() && *skew >= 0.0)
        .ok_or_else(|| invalid(SKEW_SHAPE))?;
    Ok((size as u64, skew))
}

/// The member of a population a draw comes to, counted from zero.
///
/// Members are drawn by rank, the way customers come back: the first twice as often as the second
/// and three times as often as the third when `skew` is 1. A greater skew leaves more to the first
/// few, and a skew of 0 draws every member alike.
pub fn member_at(drawn: f64, size: u64, skew: f64) -> u64 {
    let weight = |rank: u64| (rank as f64).powf(-skew);
    let mut total = 0.0;
    for rank in 1..=size {
        total += weight(rank);
    }
    let (target, mut reached) = (drawn * total, 0.0);
    for rank in 1..=size {
        reached += weight(rank);
        if target < reached {
            return rank - 1;
        }
    }
    size - 1
}

/// Evaluates the member a population draws: one for the trace, or one for what its `per` says.
pub(super) fn member(args: &[Value], evaluation: &mut Evaluation<'_>) -> Result<Value, EvaluateError> {
    let (label, size, skew, per) = match args {
        [Value::String(label), size, skew] => (label, size, skew, None),
        [Value::String(label), size, skew, per] => (label, size, skew, Some(per)),
        _ => return Err(EvaluateError::Shape),
    };
    let (size, skew) = crowd(size, skew)?;
    let (seed, trace_index) = evaluation.address();
    let per = match per {
        Some(per) => drawn_for(per)?,
        None => trace_index.to_string(),
    };
    let drawn = draw(&address(seed, &per, &format!("{label}@")));
    Ok(Value::Number(member_at(drawn, size, skew).into()))
}

const HEX: &str = "0123456789abcdef";
const ALPHANUM: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

// text of a length from a set of characters, each drawn for its place at an address
fn text_at(at: &str, charset: &str, length: usize) -> String {
    let charset = charset.as_bytes();
    (0..length)
        .map(|place| charset[hash(&format!("{at}~{place}")) as usize % charset.len()] as char)
        .collect()
}

// a version 4 identifier drawn at an address
fn uuid_at(at: &str) -> String {
    let mut digits = text_at(at, HEX, 32).into_bytes();
    digits[12] = b'4';
    digits[16] = b"89ab"[hash(&format!("{at}~16")) as usize % 4];
    let text = String::from_utf8(digits).expect("hex digits are ascii");
    format!(
        "{}-{}-{}-{}-{}",
        &text[..8],
        &text[8..12],
        &text[12..16],
        &text[16..20],
        &text[20..]
    )
}

// The names the provider makes people and companies up from, each list one word after another.
// The mail domains and the company domains end in `example`, which no one can register.
const FIRST: &str = "Ada Aisha Alejandro Amara Andre Anika Arjun Beatriz Ben Camila Chen Chloe Daniel Dara Diego Elena Elias Emma Fatima Felix Grace Hana Hassan Imani Isaac Ivy Jamal Jia Jonas Julia Kai Karim Kenji Layla Leo Lina Lucas Maya Mei Miguel Mila Nadia Naomi Nikhil Noah Nora Omar Owen Priya Rafael Rosa Ryan Sana Sofia Tariq Tessa Theo Uma Victor Wei Yara Yusuf Zara Zoe";
const LAST: &str = "Adeyemi Ahmed Alvarez Andersson Banerjee Bauer Bennett Brooks Castillo Chen Choi Clarke Costa Diaz Dubois Edwards Farouk Fischer Garcia Gupta Haddad Hansen Hughes Ito Ivanov Jensen Kim Kowalski Kumar Lambert Lee Lopez Martin Mbeki Mendoza Moreau Murphy Nakamura Nguyen Novak Okafor Olsen Ortiz Park Patel Pereira Quinn Reyes Rossi Santos Sato Schmidt Silva Singh Suzuki Tanaka Torres Vargas Walker Wang Weber Wright Yilmaz Zhang";
const MAIL: &str = "mailbox.example inbox.example postbox.example letterbox.example mailroom.example postmark.example";
const STEM: &str = "Alder Beacon Bluebird Brightline Clearwater Cobalt Driftwood Ember Evergreen Fairmont Foxglove Granite Harborview Hollis Ironwood Juniper Kestrel Keystone Lakeshore Lantern Maple Meridian Nimbus Northwind Oakhaven Orchard Pinecrest Pioneer Quarry Redwood Ridgeway Riverbend Saffron Silverline Sterling Stonebridge Summit Thornfield Tidewater Umber Upland Vantage Verity Westbrook Willow Wren Zephyr";
const TRADE: &str = "Logistics Health Labs Partners Systems Foods Financial Supply Studio Energy";

// one word of a list, drawn for a part of what is made up at an address
fn one<'a>(pool: &'a str, at: &str, part: &str) -> &'a str {
    let words: Vec<&str> = pool.split(' ').collect();
    words[hash(&format!("{at}#{part}")) as usize % words.len()]
}

// someone made up at an address: a name, and an email address that agrees with it
fn person_at(at: &str) -> Value {
    let (first, last) = (one(FIRST, at, "first"), one(LAST, at, "last"));
    let email = format!("{first}.{last}@{}", one(MAIL, at, "mail")).to_lowercase();
    Value::Object(BTreeMap::from([
        ("name".to_owned(), Value::String(format!("{first} {last}"))),
        ("first".to_owned(), Value::String(first.to_owned())),
        ("last".to_owned(), Value::String(last.to_owned())),
        ("email".to_owned(), Value::String(email)),
    ]))
}

// a company made up at an address: a name, and a domain that agrees with it
fn company_at(at: &str) -> Value {
    let stem = one(STEM, at, "stem");
    Value::Object(BTreeMap::from([
        (
            "name".to_owned(),
            Value::String(format!("{stem} {}", one(TRADE, at, "trade"))),
        ),
        ("domain".to_owned(), Value::String(format!("{}.example", stem.to_lowercase()))),
    ]))
}

// an address of its own for something made up outside a walk, from the random stream of the trace
fn anywhere(evaluation: &mut Evaluation<'_>) -> String {
    let mut bytes = [0; 4];
    evaluation.fill(&mut bytes);
    u32::from_le_bytes(bytes).to_string()
}

/// Evaluates `person`: someone made up, another on every call.
pub(super) fn person(args: &[Value], evaluation: &mut Evaluation<'_>) -> Result<Value, EvaluateError> {
    match args {
        [] => Ok(person_at(&anywhere(evaluation))),
        _ => Err(EvaluateError::Shape),
    }
}

/// Evaluates `company`: a company made up, another on every call.
pub(super) fn company(args: &[Value], evaluation: &mut Evaluation<'_>) -> Result<Value, EvaluateError> {
    match args {
        [] => Ok(company_at(&anywhere(evaluation))),
        _ => Err(EvaluateError::Shape),
    }
}

/// Evaluates a function that samples in a walk drawn `per` something: one draw at the address of the call.
pub(super) fn sample(args: &[Value], evaluation: &mut Evaluation<'_>) -> Result<Value, EvaluateError> {
    let [Value::String(label), per, Value::String(kind), rest @ ..] = args else {
        return Err(EvaluateError::Shape);
    };
    let (seed, _) = evaluation.address();
    let at = address(seed, &drawn_for(per)?, label);
    let drawn = draw(&at);
    let number = |value: &Value| match value {
        Value::Number(number) => number.as_f64().ok_or(EvaluateError::Shape),
        _ => Err(EvaluateError::Shape),
    };
    let length = |value: &Value| number(value).map(|length| length as usize);
    Ok(match (kind.as_str(), rest) {
        ("hex", [size]) => Value::String(text_at(&at, HEX, length(size)?)),
        ("alphanum", [size]) => Value::String(text_at(&at, ALPHANUM, length(size)?)),
        ("uuid", []) => Value::String(uuid_at(&at)),
        ("integer", [Value::Number(low), Value::Number(high)]) => {
            let (low, high) = (
                low.as_i64().ok_or(EvaluateError::Shape)?,
                high.as_i64().ok_or(EvaluateError::Shape)?,
            );
            Value::Number((low + (drawn * (high - low + 1) as f64) as i64).into())
        }
        ("float", [low, high]) => {
            let (low, high) = (number(low)?, number(high)?);
            serde_json::Number::from_f64(low + drawn * (high - low))
                .map(Value::Number)
                .ok_or(EvaluateError::Shape)?
        }
        ("chance", [probability]) => Value::Bool(drawn < number(probability)?),
        ("choice", [Value::Array(values)]) => {
            (values.get((drawn * values.len() as f64) as usize).cloned()).ok_or(EvaluateError::Shape)?
        }
        ("weighted", [Value::Array(weights), Value::Array(values)]) => {
            let weights = weights.iter().map(number).collect::<Result<Vec<_>, _>>()?;
            (take(&weights, drawn).and_then(|taken| values.get(taken)).cloned()).unwrap_or(Value::Null)
        }
        ("person", []) => person_at(&at),
        ("company", []) => company_at(&at),
        _ => return Err(EvaluateError::Shape),
    })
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
    // the names people and companies are made up from, the same lists in every language
    let pools = [
        ("FIRST", FIRST),
        ("LAST", LAST),
        ("MAIL", MAIL),
        ("STEM", STEM),
        ("TRADE", TRADE),
    ];
    match lang {
        crate::mocking::ScorerLang::Python => {
            let pools: String = (pools.iter())
                .map(|(name, words)| format!("_WORLD_{name} = \"{words}\".split()\n"))
                .collect();
            format!("{PY_RUNTIME}\n\n{pools}")
        }
        crate::mocking::ScorerLang::Typescript => {
            let pools: String = (pools.iter())
                .map(|(name, words)| format!("const _WORLD_{name} = \"{words}\".split(\" \");\n"))
                .collect();
            format!("{TS_RUNTIME}{pools}")
        }
    }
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


def _world_member(label, size, skew, *rest):
    *per, random_source = rest
    size, skew = _value(size), _value(skew)
    if type(size) is float and size.is_integer(): size = int(size)
    if type(size) is not int or not 1 <= size <= 100000: raise ValueError("a population has a whole number of members from 1 to 100000")
    if type(skew) not in (int, float) or not _math.isfinite(skew) or skew < 0: raise ValueError("the skew of a population is a number from 0 up")
    drawn_for = _world_per(per[0]) if per else str(random_source.trace)
    drawn, skew, total, reached = _world_draw(f"{random_source.seed}/{drawn_for}/{label}@"), float(skew), 0.0, 0.0
    for rank in range(1, size + 1): total += float(rank) ** -skew
    for rank in range(1, size + 1):
        reached += float(rank) ** -skew
        if drawn * total < reached: return rank - 1
    return size - 1


def _world_text(address, charset, length):
    return "".join(charset[_world_hash(f"{address}~{place}") % len(charset)] for place in range(length))


def _world_one(pool, address, part):
    return pool[_world_hash(f"{address}#{part}") % len(pool)]


def _world_person(address):
    first, last = _world_one(_WORLD_FIRST, address, "first"), _world_one(_WORLD_LAST, address, "last")
    email = f"{first}.{last}@{_world_one(_WORLD_MAIL, address, 'mail')}".lower()
    return {"name": f"{first} {last}", "first": first, "last": last, "email": email}


def _world_company(address):
    stem = _world_one(_WORLD_STEM, address, "stem")
    return {"name": f"{stem} {_world_one(_WORLD_TRADE, address, 'trade')}", "domain": f"{stem.lower()}.example"}


def _world_any_person(random_source):
    return _world_person(str(int(_draw(random_source) * 4294967296)))


def _world_any_company(random_source):
    return _world_company(str(int(_draw(random_source) * 4294967296)))


def _world_sample(label, per, kind, *rest):
    *args, random_source = rest
    args = [_value(arg) for arg in args]
    address = f"{random_source.seed}/{_world_per(per)}/{label}"
    drawn = _world_draw(address)
    if kind == "hex": return _world_text(address, "0123456789abcdef", args[0])
    if kind == "alphanum": return _world_text(address, "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz", args[0])
    if kind == "uuid":
        digits = list(_world_text(address, "0123456789abcdef", 32))
        digits[12], digits[16] = "4", "89ab"[_world_hash(f"{address}~16") % 4]
        text = "".join(digits)
        return f"{text[:8]}-{text[8:12]}-{text[12:16]}-{text[16:20]}-{text[20:]}"
    if kind == "integer": return args[0] + int(drawn * (args[1] - args[0] + 1))
    if kind == "float": return args[0] + drawn * (args[1] - args[0])
    if kind == "chance": return drawn < args[0]
    if kind == "choice": return args[0][int(drawn * len(args[0]))]
    if kind == "weighted":
        taken = _world_take([float(weight) for weight in args[0]], drawn)
        return None if taken is None else args[1][taken]
    return _world_person(address) if kind == "person" else _world_company(address)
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
function _world_member(label: string, size: unknown, skew: unknown, ...rest: unknown[]): number {
    const randomSource = rest[rest.length - 1] as () => number;
    const [count, lean] = [_serialize(size), _serialize(skew)];
    if (typeof count !== "number" || !Number.isInteger(count) || count < 1 || count > 100000) throw new RangeError("a population has a whole number of members from 1 to 100000");
    if (typeof lean !== "number" || !Number.isFinite(lean) || lean < 0) throw new RangeError("the skew of a population is a number from 0 up");
    const drawnFor = rest.length > 1 ? _world_per(rest[0]) : String(traceOf(randomSource));
    const seed = (randomSource as { seed?: number | bigint }).seed;
    const drawn = _world_draw(`${seed}/${drawnFor}/${label}@`);
    let total = 0;
    for (let rank = 1; rank <= count; rank += 1) total += Math.pow(rank, -lean);
    let reached = 0;
    for (let rank = 1; rank <= count; rank += 1) {
        reached += Math.pow(rank, -lean);
        if (drawn * total < reached) return rank - 1;
    }
    return count - 1;
}
function _world_text(address: string, charset: string, length: number): string {
    return Array.from({ length }, (_, place) => charset[_world_hash(`${address}~${place}`) % charset.length]).join("");
}
function _world_one(pool: string[], address: string, part: string): string {
    return pool[_world_hash(`${address}#${part}`) % pool.length];
}
function _world_person(address: string): { name: string; first: string; last: string; email: string } {
    const [first, last] = [_world_one(_WORLD_FIRST, address, "first"), _world_one(_WORLD_LAST, address, "last")];
    const email = `${first}.${last}@${_world_one(_WORLD_MAIL, address, "mail")}`.toLowerCase();
    return { name: `${first} ${last}`, first, last, email };
}
function _world_company(address: string): { name: string; domain: string } {
    const stem = _world_one(_WORLD_STEM, address, "stem");
    return { name: `${stem} ${_world_one(_WORLD_TRADE, address, "trade")}`, domain: `${stem.toLowerCase()}.example` };
}
function _world_any_person(randomSource: () => number): { name: string; first: string; last: string; email: string } {
    return _world_person(String(Math.floor(_draw(randomSource) * 4294967296)));
}
function _world_any_company(randomSource: () => number): { name: string; domain: string } {
    return _world_company(String(Math.floor(_draw(randomSource) * 4294967296)));
}
function _world_sample(label: string, per: unknown, kind: string, ...rest: unknown[]): any {
    const randomSource = rest[rest.length - 1] as () => number;
    const args = rest.slice(0, -1).map(arg => _serialize(arg)) as any[];
    const seed = (randomSource as { seed?: number | bigint }).seed;
    const address = `${seed}/${_world_per(per)}/${label}`;
    const drawn = _world_draw(address);
    const hex = "0123456789abcdef";
    switch (kind) {
        case "hex":
            return _world_text(address, hex, args[0]);
        case "alphanum":
            return _world_text(address, "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz", args[0]);
        case "uuid": {
            const digits = _world_text(address, hex, 32).split("");
            digits[12] = "4";
            digits[16] = "89ab"[_world_hash(`${address}~16`) % 4];
            const text = digits.join("");
            return `${text.slice(0, 8)}-${text.slice(8, 12)}-${text.slice(12, 16)}-${text.slice(16, 20)}-${text.slice(20)}`;
        }
        case "integer":
            return args[0] + Math.floor(drawn * (args[1] - args[0] + 1));
        case "float":
            return args[0] + drawn * (args[1] - args[0]);
        case "chance":
            return drawn < args[0];
        case "choice":
            return args[0][Math.floor(drawn * args[0].length)];
        case "weighted": {
            const taken = _world_take(args[0], drawn);
            return taken === null ? null : args[1][taken];
        }
        case "person":
            return _world_person(address);
        default:
            return _world_company(address);
    }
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

/// Whether the member of a population is sure to be drawn without raising.
pub(super) fn member_fits(args: &[Known]) -> bool {
    let (size, skew, per) = match args {
        [Known::Text(_), size, skew] => (size, skew, None),
        [Known::Text(_), size, skew, per] => (size, skew, Some(per)),
        _ => return false,
    };
    matches!(size, Known::Number { low, high, whole: true } if *low >= 1.0 && *high <= MOST as f64)
        && matches!(skew, Known::Number { low, high, .. } if *low >= 0.0 && high.is_finite())
        && per.is_none_or(Known::key)
}

/// What the member of a population is: a whole number counted from zero.
pub(super) fn member_given(_: &[Known]) -> Known {
    Known::whole(0.0, (MOST - 1) as f64)
}

/// Whether a draw in a walk drawn `per` something is sure to be given without raising.
pub(super) fn sample_fits(args: &[Known]) -> bool {
    // a list to draw from may turn out empty
    matches!(args, [Known::Text(_), per, Known::Text(Some(kind)), ..] if per.key() && kind != "choice")
}

/// What a draw in a walk drawn `per` something gives, by the way it draws.
pub(super) fn sample_given(args: &[Known]) -> Known {
    let text = || Known::Text(None);
    let object = |keys: &[&str]| Known::Object(keys.iter().map(|key| ((*key).to_owned(), text())).collect());
    // one of the values written in a list
    let among = |values: &Known| match values {
        Known::Items(items) if !items.iter().any(|item| matches!(item, Known::Run(_))) => {
            items.iter().cloned().reduce(Known::join).unwrap_or(Known::Unknown)
        }
        _ => Known::Unknown,
    };
    match args {
        [_, _, Known::Text(Some(kind)), rest @ ..] => match (kind.as_str(), rest) {
            ("hex" | "alphanum" | "uuid", _) => text(),
            ("integer", [Known::Number { low, .. }, Known::Number { high, .. }]) => Known::whole(*low, *high),
            ("float", [Known::Number { low, .. }, Known::Number { high, .. }]) => Known::Number {
                low: *low,
                high: *high,
                whole: false,
            },
            ("chance", _) => Known::Bool,
            ("choice", [values]) => among(values),
            ("weighted", [_, values]) => Known::Maybe(Box::new(among(values))),
            ("person", _) => object(&["name", "first", "last", "email"]),
            ("company", _) => object(&["name", "domain"]),
            _ => Known::Unknown,
        },
        _ => Known::Unknown,
    }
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
    fn a_population_draws_its_first_members_most() {
        let drawn = |skew: f64| {
            let mut counts = [0u32; 10];
            for step in 0..10_000 {
                counts[member_at(f64::from(step) / 10_000.0, 10, skew) as usize] += 1;
            }
            counts
        };
        // without skew every member is drawn alike
        assert_eq!(drawn(0.0), [1000; 10]);
        // with a skew of 1 the first is drawn twice as often as the second and ten times as often as the last
        let counts = drawn(1.0);
        assert!(counts.windows(2).all(|pair| pair[0] > pair[1]), "{counts:?}");
        assert!((counts[0] / counts[1], counts[0] / counts[9]) == (2, 10), "{counts:?}");
        // a greater skew leaves more to the first
        assert!(drawn(2.0)[0] > counts[0]);
        assert_eq!(member_at(0.999_999, 1, 1.0), 0);
        // a member is someone, with an email address that agrees with the name
        let Value::Object(person) = person_at("7/3/customer:1") else {
            panic!()
        };
        assert_eq!(
            person,
            match person_at("7/3/customer:1") {
                Value::Object(again) => again,
                _ => panic!(),
            }
        );
        let text = |key: &str| match &person[key] {
            Value::String(text) => text.clone(),
            _ => panic!(),
        };
        assert_eq!(text("name"), format!("{} {}", text("first"), text("last")));
        assert!(text("email").starts_with(&format!("{}.{}@", text("first"), text("last")).to_lowercase()));
        assert_eq!(uuid_at("7/3/customer:2").len(), 36);
        assert_eq!(&uuid_at("7/3/customer:2")[14..15], "4");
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

    fn provider() -> crate::providers::With<crate::providers::agent::Bundle, crate::providers::world::Bundle> {
        crate::providers::With(crate::providers::agent::Bundle, crate::providers::world::Bundle)
    }

    fn rejected(source: &str) -> String {
        let errors = provider().compile_module(source, false).unwrap_err();
        errors.into_iter().map(|error| error.what).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_walk_drawn_for_more_than_a_trace_samples_by_what_it_is_drawn_for() {
        // a function that samples is drawn again for every trace, so the walk would differ from turn to turn
        let told = |function: &str| format!("`{function}` samples again on every trace");
        for (world, function) in [
            // a distribution has no draw addressed like a split's
            (
                r#"(ticket:fact{per: "run"}) -|:control|->(:given{value: normal(5, 1)});"#,
                "normal",
            ),
            // what the walk itself is written with is not a step
            (
                r#"(customer:persona{style: choice("professional", "text_message"), per: "run"})
        -|:control|->(:statement{subject: "I", person: "first", verb: "wait"});"#,
                "choice",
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
        let source = shape(r#"(ticket:fact{per: "run"}) -|:control|->(:given{value: normal(5, 1)});"#);
        let errors = provider().compile_module(&source, false).unwrap_err();
        let error = errors.into_iter().next().unwrap();
        assert_eq!(&source[error.r#where.start..error.r#where.end], "normal(5, 1)");
        // a step samples by what the walk is drawn for, in what it gives and in what it is written with,
        // and so does a walk that is a step and does not say what it is drawn for
        for world in [
            r#"(ticket:fact{per: "run"}) -|:control|->(:given{value: hex(8)});"#,
            r#"(ticket:fact{per: "run"}) -|:control|->(:given{value: {id: format("T-{}", range(1, 9))}});"#,
            r#"(ask:sentence{per: "run"})
        -|:control|->(:part{subject: "I", person: "first", verb: "need", complement: uuid()});"#,
            r#"(outer:list{per: "run"})
        -|:control|->(code:fact)
            -|:control|->(:given{value: hex(8)});"#,
        ] {
            let source = shape(world);
            provider()
                .compile(&source)
                .unwrap_or_else(|errors| panic!("{errors}\n{source}"));
        }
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
