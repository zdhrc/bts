//! The output step: what a run of an agent's plan did, as the events of a trace.
//!
//! The language unfolds an agent into a plan and runs it. This module asks for the
//! runs and reads each one: a step whose kind is a span becomes an event under the
//! span it ran inside, a scorer step scores that span, and a step of any other kind
//! holds values and emits nothing.
use super::super::{Attachment, EventKind, Value as JsonValue};
use super::materialization::{When, clocks};
use super::walk::{Kept, Mocking, json, timed};
use crate::mocking::{Case, CaseSource, Model, SrcRange, Walked, WalkedAgent};
use crate::providers::time::{self, Reading};
use crate::selection::filter::WriteFilter;
use bts_lang::walking::{Datum, Enabling, Failure, FailureKind, Instances, Occurred, Outcome, Part, Plan as Walk, run, unfold};
use bts_lang::{ArrayElem, BindingId, ElementId, Object, ObjectField, Value, VertexId};
use std::cell::Cell;
use std::collections::BTreeMap as JsonMap;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Range;
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Plan {
    pub(super) events: Box<[EventPlan]>,
    pub(super) traces: Box<[Range<usize>]>,
    pub(super) attachments: Box<[Attachment]>,
    // keep application times the same with or without scorer spans
    pub(super) scorer_postlude: bool,
    // a system clock fixes arrivals before the walk
    pub(super) arrivals: Option<Box<[Duration]>>,
    // how many traces each stream of arrivals has, in order, and empty when all arrive as one
    pub(super) groups: Box<[usize]>,
    // each time a composition that keeps a clock started, with the trace it was in, for the reads of how long it has run
    pub(super) epochs: Box<[Epoch]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct EventRef(pub(super) usize);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct EventPlan {
    pub(super) root: EventRef,
    pub(super) parent: Option<EventRef>,
    pub(super) name: String,
    pub(super) kind: EventKind,
    pub(super) fields: EventFields,
    pub(super) scores: Option<JsonMap<String, JsonValue>>,
    // total span duration; none takes the materializer's default slot
    pub(super) duration: Option<Duration>,
    // what the span begins after
    pub(super) begins: Moment,
    // whether a field holds a read of a clock, which is filled in when the times are known
    pub(super) timed: bool,
}

// One time a composition that keeps a clock started.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Epoch {
    // the root span of the trace it was in
    pub(super) trace: EventRef,
    pub(super) holder: VertexId,
    pub(super) began: Began,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Began {
    // when its own span began
    Span(EventRef),
    // a moment among what runs inside a span
    Reached(Option<EventRef>, Moment),
}

// A read of a clock as it stands in a field until the times of the spans are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mark {
    // the span the value landed in
    pub(super) event: EventRef,
    // whether the span works the field out after what runs inside it, as it does what it gives back
    pub(super) after: bool,
    pub(super) reads: Reads,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reads {
    // the time of day
    Now,
    // how long a composition has run, or the trace when the clock is in none
    Elapsed(Option<VertexId>),
}

impl Mark {
    // no text an author writes begins like this
    const OPENS: &'static str = "\u{0}clock ";

    fn text(self) -> String {
        let when = if self.after { "after" } else { "at" };
        let reads = match self.reads {
            Reads::Now => "now".to_owned(),
            Reads::Elapsed(None) => "elapsed".to_owned(),
            Reads::Elapsed(Some(holder)) => format!("elapsed {}", holder.0),
        };
        format!("{}{when} {} {reads}", Self::OPENS, self.event.0)
    }

    pub(super) fn read(text: &str) -> Option<Self> {
        let mut words = text.strip_prefix(Self::OPENS)?.split(' ');
        let after = match words.next()? {
            "after" => true,
            "at" => false,
            _ => return None,
        };
        let event = EventRef(words.next()?.parse().ok()?);
        let reads = match (words.next()?, words.next()) {
            ("now", None) => Reads::Now,
            ("elapsed", None) => Reads::Elapsed(None),
            ("elapsed", Some(holder)) => Reads::Elapsed(Some(VertexId(holder.parse().ok()?))),
            _ => return None,
        };
        Some(Self { event, after, reads })
    }
}

// A point in the time of a trace, told by what has happened by then. Spans that begin at one point overlap.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Moment {
    At(Duration),
    // the parent span is open and ready for what is inside it
    Opened,
    // a span has ended
    Ended(EventRef),
    // a number of these have passed, counted from the earliest
    Passed(usize, Box<[Moment]>),
    // a time after a moment
    Later(Box<Moment>, Duration),
}

impl Moment {
    // every one of these has passed
    fn all(mut moments: Vec<Moment>, otherwise: Moment) -> Moment {
        match moments.len() {
            0 => otherwise,
            1 => moments.remove(0),
            count => Moment::Passed(count, moments.into_boxed_slice()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(super) struct EventFields {
    pub(super) input: Option<JsonValue>,
    pub(super) output: Option<JsonValue>,
    pub(super) expected: Option<JsonValue>,
    pub(super) error: Option<JsonValue>,
    pub(super) metadata: Option<JsonMap<String, JsonValue>>,
    pub(super) metrics: Option<JsonMap<String, JsonValue>>,
    pub(super) tags: Box<[String]>,
}

fn walked(model: &Model) -> &Walked {
    &model.walked
}

fn field(graph: &bts_lang::Model, vertex: VertexId, name: &str) -> Option<BindingId> {
    (graph.vertices[vertex.0].fields.iter().copied()).find(|id| graph.bindings[id.0].path == [name])
}

// the name a step's span is written under, which is one made from its kind where none is written out
fn span_name(graph: &bts_lang::Model, vertex: VertexId) -> String {
    let declared = &graph.vertices[vertex.0];
    crate::mocking::data::span_name(graph, vertex)
        .ok()
        .or_else(|| declared.name.clone())
        .unwrap_or_else(|| format!("{}_{}", declared.kind, vertex.0))
}

// the part of a plan an occurrence is
fn part<'p>(plan: &'p Walk, address: &[usize]) -> Option<&'p Part> {
    let mut parts = &plan.root.parts[..];
    let mut indexes = address.iter();
    let mut found = None;
    while let Some(index) = indexes.next() {
        let part = parts.get(*index)?;
        found = Some(part);
        parts = match part {
            Part::Step(step) => step.inside.as_ref().map_or(&[][..], |inside| &inside.parts),
            Part::Scope(scope) => &scope.parts,
            Part::Loop(part) => &part.parts,
            Part::Instances(part) => &part.parts,
            Part::Join(join) => &join.parts,
            Part::Split(split) => match indexes.next() {
                Some(index) => &split.branches.get(*index)?.parts,
                None => return found,
            },
            _ => return None,
        };
    }
    found
}

fn has_scorer(graph: &bts_lang::Model, plan: &Walk) -> bool {
    plan.steps().iter().any(|step| match step.element {
        ElementId::Vertex(vertex) => crate::mocking::data::emits(graph, vertex) == Some(EventKind::Scorer),
        _ => false,
    })
}

// the compositions of a model that keep a clock
fn keeping(graph: &bts_lang::Model) -> Vec<VertexId> {
    (0..graph.vertices.len())
        .map(VertexId)
        .filter(|vertex| time::clock(graph, *vertex))
        .filter_map(|vertex| graph.containers.get(&ElementId::Vertex(vertex)).copied())
        .collect()
}

// one run of one agent, read into events
struct Reader<'a> {
    graph: &'a bts_lang::Model,
    plan: &'a Walk,
    outcome: &'a Outcome,
    filter: &'a WriteFilter,
    // the step a dataset row is fed to, with the row
    row: Option<(VertexId, &'a serde_json::Value)>,
    // the occurrence whose span is the root of the trace
    entry: usize,
    root: EventRef,
    events: &'a mut Vec<EventPlan>,
    attachments: &'a mut Vec<Attachment>,
    // when each occurrence read so far was over
    times: Vec<Option<Moment>>,
    // the compositions that keep a clock
    keeping: &'a [VertexId],
    epochs: &'a mut Vec<Epoch>,
    // the occurrences of those compositions that have started
    begun: HashSet<usize>,
    // whether a read of a clock was placed in a field since this was last cleared
    marked: bool,
    scheduling: bool,
    calls: Option<&'a JsonMap<usize, Duration>>,
}

impl<'a> Reader<'a> {
    fn new(
        graph: &'a bts_lang::Model,
        plan: &'a Walk,
        outcome: &'a Outcome,
        filter: &'a WriteFilter,
        entry: usize,
        keeping: &'a [VertexId],
        (events, attachments, epochs): (&'a mut Vec<EventPlan>, &'a mut Vec<Attachment>, &'a mut Vec<Epoch>),
    ) -> Self {
        Self {
            graph,
            plan,
            outcome,
            filter,
            row: None,
            entry,
            root: EventRef(events.len()),
            events,
            attachments,
            times: vec![None; outcome.occurrences.len()],
            keeping,
            epochs,
            begun: HashSet::new(),
            marked: false,
            scheduling: false,
            calls: None,
        }
    }

    // a value with no span to land in, where a read of a clock is null
    fn json(&mut self, value: &Datum) -> JsonValue {
        self.placed(value, None)
    }

    // A value as it stands in a field of a span. A read of a clock is marked with the span and with
    // whether the field is worked out after what runs inside the span, and the time is filled in
    // when the times of the spans are known.
    fn placed(&mut self, value: &Datum, event: Option<(EventRef, bool)>) -> JsonValue {
        fn gather(value: &JsonValue, found: &mut Vec<Attachment>) {
            match value {
                JsonValue::Attachment(attachment) => {
                    if !found.iter().any(|existing| existing.key == attachment.key) {
                        found.push(attachment.clone());
                    }
                }
                JsonValue::Array(values) => values.iter().for_each(|value| gather(value, found)),
                JsonValue::Object(entries) => entries.values().for_each(|value| gather(value, found)),
                _ => {}
            }
        }
        let Some((event, after)) = event else {
            let value = json(value);
            gather(&value, self.attachments);
            return value;
        };
        let graph = self.graph;
        let mut marked = false;
        let value = timed(value, &mut |reading| {
            marked = true;
            let reads = match reading {
                Reading::Now => Reads::Now,
                // a clock outside every composition counts from the start of the trace
                Reading::Elapsed(clock) => Reads::Elapsed(graph.containers.get(&ElementId::Vertex(clock)).copied()),
            };
            JsonValue::String(Mark { event, after, reads }.text())
        });
        self.marked |= marked;
        gather(&value, self.attachments);
        value
    }

    // the composition that keeps a clock, when an occurrence is one
    fn keeps(&self, occurrence: usize) -> Option<VertexId> {
        match self.outcome.occurrences[occurrence].what {
            Occurred::Step {
                element: ElementId::Vertex(vertex),
                ..
            }
            | Occurred::Scope {
                holder: ElementId::Vertex(vertex),
                ..
            } if self.keeping.contains(&vertex) => Some(vertex),
            _ => None,
        }
    }

    fn begin(&mut self, occurrence: usize, began: Began) {
        if let Some(holder) = self.keeps(occurrence)
            && self.begun.insert(occurrence)
        {
            self.epochs.push(Epoch {
                trace: self.root,
                holder,
                began,
            });
        }
    }

    fn range(&self, vertex: VertexId, name: &str) -> SrcRange {
        field(self.graph, vertex, name).map_or(self.graph.vertices[vertex.0].range, |id| self.graph.bindings[id.0].range)
    }

    fn seconds(
        &self,
        occurrence: usize,
        vertex: VertexId,
        name: &str,
        zero: bool,
        kind: ErrorKind,
    ) -> Result<Option<Duration>, Error> {
        let Some(value) = self.outcome.yielded(occurrence, name) else {
            return Ok(None);
        };
        let failed = || Error::new(kind, self.range(vertex, name));
        let seconds = match value {
            Datum::Int(value) => *value as f64,
            Datum::Float(value) => *value,
            _ => return Err(failed()),
        };
        if seconds > 0.0 || (zero && seconds == 0.0) {
            Duration::try_from_secs_f64(seconds).map(Some).map_err(|_| failed())
        } else {
            Err(failed())
        }
    }

    fn fields(&mut self, occurrence: usize, vertex: VertexId) -> Result<EventFields, Error> {
        let outcome = self.outcome;
        // the span these fields are of, which is the next one written
        let event = EventRef(self.events.len());
        // a span works out what it gives back once what is inside it has run, and the rest when it starts
        let scalar = |this: &mut Self, name: &str| {
            let after = matches!(name, "output" | "error");
            (outcome.yielded(occurrence, name)).map(|value| this.placed(value, Some((event, after))))
        };
        let input = scalar(self, "input");
        let output = scalar(self, "output");
        let expected = scalar(self, "expected");
        let error = scalar(self, "error");
        let keyed = |this: &mut Self, name: &str| -> Result<Option<JsonMap<String, JsonValue>>, Error> {
            match outcome.yielded(occurrence, name) {
                None => Ok(None),
                Some(Datum::Object(entries)) => Ok(Some(
                    (entries.iter())
                        .map(|(key, value)| (key.clone(), this.placed(value, Some((event, false)))))
                        .collect(),
                )),
                Some(_) => Err(Error::new(ErrorKind::RefShapeMismatch, this.range(vertex, name))),
            }
        };
        let metadata = keyed(self, "metadata")?;
        let metrics = keyed(self, "metrics")?;
        let mut tags = Vec::new();
        match outcome.yielded(occurrence, "tags") {
            None => {}
            Some(Datum::Array(items)) => {
                for item in items {
                    tags.push(match item {
                        Datum::Str(tag) => tag.clone(),
                        Datum::Int(tag) => tag.to_string(),
                        Datum::Float(tag) => bts_lang::walking::float_text(*tag),
                        Datum::Bool(tag) => tag.to_string(),
                        _ => return Err(Error::new(ErrorKind::RefShapeMismatch, self.range(vertex, "tags"))),
                    });
                }
            }
            Some(_) => return Err(Error::new(ErrorKind::RefShapeMismatch, self.range(vertex, "tags"))),
        }
        let mut fields = EventFields {
            input,
            output,
            expected,
            error,
            metadata,
            metrics,
            tags: tags.into_boxed_slice(),
        };
        // a dataset row stands for the input and the expected value of the task it is fed to, and adds to the rest
        if let Some((task, row)) = self.row
            && task == vertex
        {
            fields.input = Some(row.get("input").cloned().unwrap_or(serde_json::Value::Null).into());
            fields.expected = Some(row.get("expected").cloned().unwrap_or(serde_json::Value::Null).into());
            if let Some(metadata) = row.get("metadata").and_then(serde_json::Value::as_object) {
                let keys = fields.metadata.get_or_insert_with(JsonMap::new);
                keys.extend(metadata.iter().map(|(key, value)| (key.clone(), value.clone().into())));
            }
            if let Some(more) = row.get("tags").and_then(serde_json::Value::as_array) {
                let mut tags = std::mem::take(&mut fields.tags).into_vec();
                tags.extend(more.iter().filter_map(serde_json::Value::as_str).map(str::to_owned));
                fields.tags = tags.into_boxed_slice();
            }
        }
        Ok(fields)
    }

    // a scorer step: its own span, and its score on the span it ran inside
    fn scorer(
        &mut self,
        occurrence: usize,
        vertex: VertexId,
        name: &str,
        parent: Option<EventRef>,
    ) -> Result<EventFields, Error> {
        let score = match self.outcome.yielded(occurrence, "score") {
            Some(Datum::Int(value)) => *value as f64,
            Some(Datum::Float(value)) => *value,
            _ => return Err(Error::new(ErrorKind::ScoreOutOfRange, self.range(vertex, "score"))),
        };
        if !(0.0..=1.0).contains(&score) {
            return Err(Error::new(ErrorKind::ScoreOutOfRange, self.range(vertex, "score")));
        }
        let score = JsonValue::from(score);
        let target = parent.expect("a scorer step runs inside a span").0;
        let scored = &self.events[target].fields;
        let mut input = JsonMap::new();
        for (key, value) in [
            ("input", &scored.input),
            ("output", &scored.output),
            ("expected", &scored.expected),
        ] {
            if let Some(value) = value {
                input.insert(key.to_owned(), value.clone());
            }
        }
        if let Some(value) = &scored.metadata {
            input.insert("metadata".to_owned(), JsonValue::Object(value.clone()));
        }
        let mut fields = EventFields {
            input: Some(JsonValue::Object(input)),
            output: Some(JsonValue::Object(JsonMap::from_iter([("score".to_owned(), score.clone())]))),
            ..EventFields::default()
        };
        (self.events[target].scores.get_or_insert_with(JsonMap::new)).insert(name.to_owned(), score);
        if let Some(evidence) = self.outcome.yielded(occurrence, "evidence") {
            fields
                .metadata
                .get_or_insert_with(JsonMap::new)
                .insert("evidence".into(), self.json(evidence));
        }
        match self.outcome.yielded(occurrence, "reason") {
            None => {}
            Some(reason @ Datum::Str(_)) => {
                let reason = self.json(reason);
                fields
                    .metadata
                    .get_or_insert_with(JsonMap::new)
                    .insert("reason".to_owned(), reason);
            }
            Some(_) => return Err(Error::new(ErrorKind::ScorerReasonNotString, self.range(vertex, "reason"))),
        }
        Ok(fields)
    }

    // Reads an occurrence and what is inside it, and gives back when it is over. `after` is when it may begin.
    //
    // What is inside runs tip to tail, except where the shape says otherwise: the branches a split
    // takes begin together, and so do the instances of a split that runs them at once. A join goes on
    // when enough of its inputs have arrived, which is all of them unless its rule takes fewer.
    fn emit(&mut self, occurrence: usize, parent: Option<EventRef>, after: Moment) -> Result<Moment, Error> {
        let outcome = self.outcome;
        let happened = &outcome.occurrences[occurrence];
        let event = EventRef(self.events.len());
        // a composition that keeps a clock started at its first move, unless it has a span of its own
        if !self.keeping.is_empty() && matches!(happened.what, Occurred::Move { .. }) {
            let mut around = happened.parent;
            while let Some(index) = around {
                self.begin(index, Began::Reached(parent, after.clone()));
                around = outcome.occurrences[index].parent;
            }
        }
        let Some(inside) = self.emit_one(occurrence, parent, &after)? else {
            return Ok(after);
        };
        let spanned = self.events.len() > event.0;
        if spanned {
            self.begin(occurrence, Began::Span(event));
        }
        let from = match (&happened.what, spanned) {
            (_, true) => Moment::Opened,
            // a component that took time to move arrives that much later
            (Occurred::Move { waited, .. }, _) if !waited.is_zero() => Moment::Later(Box::new(after.clone()), *waited),
            // a timer between two steps makes what follows it start that much later
            _ => match outcome.held.iter().find(|(held, _)| *held == occurrence) {
                Some((_, took)) if !took.is_zero() => Moment::Later(Box::new(after.clone()), *took),
                _ => after.clone(),
            },
        };
        let over = match &happened.what {
            Occurred::Instances => {
                // an instance begins when the one that many places before it is over
                let width = self.at_once(happened.address.indexes());
                let mut ends: Vec<Moment> = Vec::with_capacity(happened.children.len());
                for (index, child) in happened.children.iter().enumerate() {
                    let begins = match index.checked_sub(width) {
                        Some(before) => ends[before].clone(),
                        None => from.clone(),
                    };
                    ends.push(self.emit(*child, inside, begins)?);
                }
                let last = ends.len().saturating_sub(width);
                Moment::all(ends.split_off(last), from)
            }
            Occurred::Join => self.join(occurrence, inside, from)?,
            _ => {
                let mut ran = Vec::with_capacity(happened.children.len());
                self.ran(&happened.children, inside, &from, &mut ran)?;
                ran.sort();
                let mut at = from;
                let mut next = 0;
                while let Some((first, split)) = ran.get(next).copied() {
                    // the branches of one split that ran one after another began together
                    let mut ends = vec![self.emit(first, inside, at.clone())?];
                    next += 1;
                    while split.is_some() && ran.get(next).is_some_and(|(_, other)| *other == split) {
                        ends.push(self.emit(ran[next].0, inside, at.clone())?);
                        next += 1;
                    }
                    at = Moment::all(ends, at);
                }
                at
            }
        };
        // a span is over when it ends, and a scorer runs after its span without holding up what follows
        let over = if !spanned {
            over
        } else if self.events[event.0].kind == EventKind::Scorer {
            after.clone()
        } else {
            Moment::Ended(event)
        };
        self.times[occurrence] = Some(over.clone());
        Ok(over)
    }

    // What ran inside an occurrence, to be read in the order it ran. The branches of a split and the
    // moves of the components of a composition are read where they ran, since a sibling can run
    // between two branches and the components take turns. A branch is given with its split.
    fn ran(
        &mut self,
        children: &[usize],
        inside: Option<EventRef>,
        from: &Moment,
        found: &mut Vec<(usize, Option<usize>)>,
    ) -> Result<(), Error> {
        let outcome = self.outcome;
        // a component, or a composition that is one: a step that holds only moves and components
        fn component(outcome: &Outcome, index: usize) -> bool {
            let there = &outcome.occurrences[index];
            matches!(there.what, Occurred::Step { .. })
                && !there.children.is_empty()
                && (there.children.iter()).all(|child| {
                    matches!(outcome.occurrences[*child].what, Occurred::Move { .. }) || component(outcome, *child)
                })
        }
        let graph = self.graph;
        let spans = |index: usize| match outcome.occurrences[index].what {
            Occurred::Step {
                element: ElementId::Vertex(vertex),
                ..
            } => crate::mocking::data::emits(graph, vertex).is_some(),
            _ => false,
        };
        for child in children {
            let there = &outcome.occurrences[*child];
            if matches!(there.what, Occurred::Split) {
                if self.emit_one(*child, inside, from)?.is_some() {
                    found.extend(there.children.iter().map(|branch| (*branch, Some(*child))));
                }
            } else if component(outcome, *child) && !spans(*child) {
                if let Some(within) = self.emit_one(*child, inside, from)? {
                    self.ran(&there.children, within, from, found)?;
                }
            } else {
                found.push((*child, None));
            }
        }
        Ok(())
    }

    // How many of the instances at an address run at once.
    fn at_once(&self, address: &[usize]) -> usize {
        match part(self.plan, address) {
            Some(Part::Instances(Instances {
                by: ElementId::Split(split),
                ..
            })) => crate::mocking::data::at_once(self.graph, *split),
            _ => 1,
        }
    }

    // A join: each time it goes on begins when the arrivals it waits for are in.
    fn join(&mut self, occurrence: usize, parent: Option<EventRef>, after: Moment) -> Result<Moment, Error> {
        let outcome = self.outcome;
        let happened = &outcome.occurrences[occurrence];
        let Some(Part::Join(join)) = part(self.plan, happened.address.indexes()) else {
            unreachable!("a join occurrence has a plan part");
        };
        let frame = happened.parent.unwrap_or(0);
        let inside = |mut index: usize| {
            loop {
                match outcome.occurrences[index].parent {
                    Some(parent) if parent == frame => return true,
                    Some(parent) => index = parent,
                    None => return false,
                }
            }
        };
        // when each input arrived, in the order the arrivals happened
        let mut arrived = Vec::new();
        for (index, arrival) in outcome.occurrences.iter().enumerate().skip(frame + 1) {
            if matches!(
                arrival.what,
                Occurred::Split | Occurred::Loop | Occurred::Instances | Occurred::Join
            ) || !join.inputs.iter().any(|input| input.place == arrival.address)
                || !inside(index)
            {
                continue;
            }
            // an input has arrived when what it leads to is over
            if let Some(over) = &self.times[index] {
                arrived.push(over.clone());
            }
        }
        let mut ends = Vec::with_capacity(happened.children.len());
        for (index, firing) in happened.children.iter().enumerate() {
            let waits = match (&join.enabled.rule, &outcome.occurrences[*firing].what) {
                // each arrival goes on by itself
                (Enabling::Each, _) => arrived.get(index).cloned().unwrap_or_else(|| after.clone()),
                // the first arrivals that are enough, and not the ones that come later
                (Enabling::First | Enabling::Count(_), Occurred::Firing { arrivals, .. }) if !arrived.is_empty() => {
                    Moment::Passed(arrivals.len().clamp(1, arrived.len()), arrived.clone().into_boxed_slice())
                }
                _ => Moment::all(arrived.clone(), after.clone()),
            };
            ends.push(self.emit(*firing, parent, waits)?);
        }
        Ok(Moment::all(ends, after))
    }

    fn emit_one(
        &mut self,
        occurrence: usize,
        parent: Option<EventRef>,
        after: &Moment,
    ) -> Result<Option<Option<EventRef>>, Error> {
        let outcome = self.outcome;
        let happened = &outcome.occurrences[occurrence];
        let named = |vertex: VertexId, role: &str| {
            let step = &self.graph.vertices[vertex.0];
            format!("{}_{role}", step.name.clone().unwrap_or_else(|| step.kind.clone()))
        };
        let parent = match &happened.what {
            Occurred::Step {
                element: ElementId::Vertex(vertex),
                ..
            } => {
                let vertex = *vertex;
                let name = span_name(self.graph, vertex);
                match crate::mocking::data::emits(self.graph, vertex) {
                    None => {
                        if !self.filter.matches("step", self.graph.vertices[vertex.0].name.as_deref()) {
                            return Ok(None);
                        }
                        parent
                    }
                    Some(kind) => {
                        let part_kind = match kind {
                            EventKind::Scorer => "scorer",
                            _ if occurrence == self.entry => "entry",
                            kind => kind.as_str(),
                        };
                        if !self.filter.matches(part_kind, Some(&name)) {
                            return Ok(None);
                        }
                        // a field of the span that could not be computed fails the trace, any other field is not read
                        let read: &[&str] = match kind {
                            EventKind::Scorer => &["score", "reason", "evidence", "duration"],
                            _ => &[
                                "input", "output", "expected", "error", "metadata", "metrics", "tags", "duration",
                            ],
                        };
                        if let Some((_, failure)) = happened.failed.iter().find(|(field, _)| read.contains(&field.as_str())) {
                            return Err(failed(self.graph, self.plan, &outcome.failures[*failure]));
                        }
                        let event = EventRef(self.events.len());
                        self.marked = false;
                        let (fields, scores) = if self.scheduling {
                            (EventFields::default(), None)
                        } else if kind == EventKind::Scorer {
                            let fields = self.scorer(occurrence, vertex, &name, parent)?;
                            let score = fields.output.as_ref().and_then(|output| match output {
                                JsonValue::Object(output) => output.get("score").cloned(),
                                _ => None,
                            });
                            (fields, score.map(|score| JsonMap::from_iter([(name.clone(), score)])))
                        } else {
                            (self.fields(occurrence, vertex)?, None)
                        };
                        let duration = self.seconds(occurrence, vertex, "duration", false, ErrorKind::DurationOutOfRange)?;
                        self.events.push(EventPlan {
                            root: self.root,
                            parent,
                            name,
                            kind,
                            fields,
                            scores,
                            duration,
                            begins: self
                                .calls
                                .and_then(|calls| calls.get(&occurrence))
                                .map_or_else(|| after.clone(), |offset| Moment::At(*offset)),
                            // a scorer's input is what its span holds, marks and all
                            timed: match (kind, parent) {
                                (EventKind::Scorer, Some(scored)) => self.events[scored.0].timed,
                                _ => self.marked,
                            },
                        });
                        Some(event)
                    }
                }
            }
            Occurred::Loop | Occurred::Instances | Occurred::Join | Occurred::Split => {
                let (kind, name) = match part(self.plan, happened.address.indexes()) {
                    Some(Part::Loop(part)) => ("loop", part.header.vertex().map(|vertex| named(vertex, "round"))),
                    Some(Part::Instances(part)) => (
                        "instances",
                        match part.by {
                            ElementId::Split(id) => self.graph.splits[id.0].name.clone(),
                            _ => None,
                        },
                    ),
                    Some(Part::Join(part)) => {
                        let join = &self.graph.joins[part.join.0];
                        (
                            "join",
                            join.name
                                .clone()
                                .or_else(|| join.target.vertex().map(|vertex| named(vertex, "arrival"))),
                        )
                    }
                    Some(Part::Split(part)) => (
                        "split",
                        match part.by {
                            ElementId::Split(id) => self.graph.splits[id.0].name.clone(),
                            _ => None,
                        },
                    ),
                    _ => unreachable!("a structural occurrence has a plan part"),
                };
                if !self.filter.matches(kind, name.as_deref()) {
                    return Ok(None);
                }
                parent
            }
            _ => parent,
        };
        Ok(Some(parent))
    }
}

// the failure of a run as the error generation reports, located where the author can change it
fn failed(graph: &bts_lang::Model, plan: &Walk, failure: &Failure) -> Error {
    let kind = match failure.kind {
        FailureKind::InvalidWeight => ErrorKind::InvalidSplitWeight,
        FailureKind::MissingArrival => ErrorKind::MissingArrival,
        FailureKind::PartialUnmet => ErrorKind::PartialUnmet,
        FailureKind::LoopLimit => ErrorKind::LoopLimit,
        FailureKind::LoopBudget => ErrorKind::LoopBudget,
        FailureKind::TypeMismatch => ErrorKind::SchemaTypeMismatch,
        FailureKind::Unfed => ErrorKind::Unfed,
        FailureKind::DivisionByZero => ErrorKind::DivisionByZero,
        FailureKind::NonFinite => ErrorKind::NonFiniteResult,
        FailureKind::IndexOutOfBounds => ErrorKind::IndexOutOfBounds,
        FailureKind::NonIntegerIndex => ErrorKind::NonIntegerIndex,
        FailureKind::MissingKey => ErrorKind::MissingObjectKey,
        FailureKind::NullRead => ErrorKind::NullRead,
        FailureKind::NonIntegerSliceBound => ErrorKind::NonIntegerSliceBound,
        FailureKind::NegativeSliceBound => ErrorKind::NegativeSliceBound,
        FailureKind::NegativeCount => ErrorKind::NegativeInstanceCount,
        FailureKind::NonIntegerCount => ErrorKind::NonIntegerInstanceCount,
        FailureKind::ClampBounds => ErrorKind::ClampBoundsOutOfOrder,
        FailureKind::EmptySeparator => ErrorKind::EmptySplitSeparator,
        FailureKind::JoinElement => ErrorKind::JoinElementNotScalar,
        FailureKind::InvalidRender => ErrorKind::InvalidRender,
        FailureKind::InvalidCompose => ErrorKind::InvalidCompose,
        FailureKind::InvalidSample => ErrorKind::InvalidSample,
        FailureKind::Circular => ErrorKind::CircularReference,
        FailureKind::Shape => ErrorKind::RefShapeMismatch,
        FailureKind::Ambiguous => ErrorKind::AmbiguousRead,
        FailureKind::Unsupplied => ErrorKind::Unsupplied,
        FailureKind::Environment => ErrorKind::InvalidCall,
        FailureKind::Deadlock => ErrorKind::Deadlock,
        _ => ErrorKind::Unsupported,
    };
    // a failure inside a definition is reported where the author wrote the element, since the definition is not theirs to change
    let mut range = failure.range;
    if range.source >= graph.user_sources {
        let step = (plan.steps().into_iter())
            .find(|step| step.address == failure.at)
            .map(|step| step.element);
        let written = (failure.owner.into_iter().chain(step).chain([plan.root.holder]))
            .map(|element| match element {
                ElementId::Vertex(vertex) => graph.vertices[vertex.0].range,
                ElementId::Connection(edge, _) | ElementId::Edge(edge) => graph.edges[edge.0].range,
                ElementId::Split(split) => graph.splits[split.0].range,
                ElementId::Join(join) => graph.joins[join.0].range,
            })
            .find(|written| written.source < graph.user_sources);
        if let Some(written) = written {
            range = written;
        }
    }
    Error {
        kind,
        range,
        detail: failure.detail.clone(),
    }
}

fn ran(model: &Model, plan: &Walk, environment: &Mocking<'_>, index: usize) -> Result<Outcome, Error> {
    let graph = &walked(model).graph;
    let outcome = run(graph, plan, environment, index);
    // a failure that stopped a part of the plan fails the run, one in a field fails it when the field is read
    match outcome.failures[..outcome.halted].first() {
        Some(failure) => Err(failed(graph, plan, failure)),
        None => Ok(outcome),
    }
}

// the occurrence of an agent's entry step, whose span is the root of a trace
fn entry(outcome: &Outcome, agent: &WalkedAgent) -> Option<usize> {
    (outcome.steps())
        .find(|(_, step)| matches!(step.what, Occurred::Step { element, .. } if element == ElementId::Vertex(agent.entry)))
        .map(|(index, _)| index)
}

// timing only for now, unfinished spans may need this reply
pub(super) struct Schedule<'a> {
    agent: &'a WalkedAgent,
    task: Option<VertexId>,
    filter: &'a WriteFilter,
    start: Duration,
    index: usize,
    calls: std::cell::RefCell<JsonMap<usize, Duration>>,
    pub(super) now: Cell<Duration>,
    pub(super) changes: Cell<usize>,
    // wait for the request start and a matching offer
    pub(super) pending: Cell<Option<(Duration, Option<VertexId>)>>,
}

fn shared_windows(graph: &bts_lang::Model) -> bool {
    graph
        .bindings
        .iter()
        .any(|b| b.property && (b.path == ["invariant"] || b.path == ["guard"] && time::reads_clock(graph, &b.value)))
}

struct Progress {
    events: Vec<EventPlan>,
    epochs: Vec<Epoch>,
    end: Moment,
}

impl<'a> Schedule<'a> {
    fn new(agent: &'a WalkedAgent, filter: &'a WriteFilter, index: usize, start: Duration, task: Option<VertexId>) -> Rc<Self> {
        Rc::new(Self {
            agent,
            filter,
            index,
            start,
            task,
            calls: Default::default(),
            now: Cell::new(start),
            changes: Default::default(),
            pending: Default::default(),
        })
    }

    pub(super) fn started(&self, occurrence: usize, at: Duration) {
        self.calls.borrow_mut().insert(occurrence, at - self.start);
    }

    pub(super) fn wait(&self, occurrence: usize, delay: Duration) {
        if let Some(offset) = self.calls.borrow_mut().get_mut(&occurrence) {
            *offset += delay;
        }
    }

    pub(super) fn elapsed(
        &self,
        graph: &bts_lang::Model,
        outcome: &Outcome,
        composition: VertexId,
        last: usize,
    ) -> Result<Option<Duration>, String> {
        let Some(Progress { events, epochs, end }) = self.through(graph, outcome, last, &[composition])? else {
            return Ok(None);
        };
        let Some(epoch) = epochs.last() else {
            return Ok(None);
        };
        super::materialization::elapsed(&events, self.index, &epoch.began, &end)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    fn through(
        &self,
        graph: &bts_lang::Model,
        outcome: &Outcome,
        occurrence: usize,
        keeping: &[VertexId],
    ) -> Result<Option<Progress>, String> {
        let root = match self.task {
            Some(task) => outcome
                .steps()
                .find(|(_, step)| matches!(step.what, Occurred::Step { element, .. } if element == ElementId::Vertex(task)))
                .map(|(index, _)| index),
            None => entry(outcome, self.agent),
        };
        let Some(root) = root else {
            return Ok(None);
        };
        let (mut events, mut attachments, mut epochs) = (Vec::new(), Vec::new(), Vec::new());
        let calls = self.calls.borrow();
        let mut reader = Reader::new(
            graph,
            &self.agent.plan,
            outcome,
            self.filter,
            root,
            keeping,
            (&mut events, &mut attachments, &mut epochs),
        );
        reader.scheduling = true;
        reader.calls = Some(&calls);
        reader
            .emit(if self.task.is_some() { root } else { 0 }, None, Moment::Opened)
            .map_err(|e| e.to_string())?;
        let end = reader.times[occurrence].take();
        Ok(end.map(|end| Progress { events, epochs, end }))
    }

    pub(super) fn arrive(&self, graph: &bts_lang::Model, outcome: &Outcome) -> Result<Duration, String> {
        let current = outcome.occurrences.len() - 1;
        let Some(Progress {
            events,
            end: Moment::Ended(call),
            ..
        }) = self.through(graph, outcome, current, &[])?
        else {
            return Ok(self.start);
        };
        let offset = super::materialization::call_start(&events, call, self.index).map_err(|error| error.to_string())?;
        self.calls.borrow_mut().insert(current, offset);
        self.start
            .checked_add(offset)
            .ok_or_else(|| "system clock is out of range".to_owned())
    }
}

pub(super) fn plan_with_filter(
    model: &Model,
    count: usize,
    seed: u64,
    filter: &WriteFilter,
    when: Option<&When<'_>>,
) -> Result<Plan, Error> {
    let walked = walked(model);
    let graph = &walked.graph;
    let selected: Vec<&WalkedAgent> = (walked.agents.iter())
        .filter(|agent| filter.matches("entry", Some(&span_name(graph, agent.entry))))
        .collect();
    debug_assert!(!selected.is_empty());
    // the selected agents take turns
    let order = (0..count).map(|index| selected[index % selected.len()]).collect();
    planned(model, order, Box::default(), seed, filter, when)
}

// Each stream is the traces of one agent, and the streams follow one another in the plan.
pub(super) fn plan_streams(
    model: &Model,
    streams: &[(VertexId, usize)],
    seed: u64,
    filter: &WriteFilter,
    when: Option<&When<'_>>,
) -> Result<Plan, Error> {
    let walked = walked(model);
    let mut order = Vec::new();
    let mut groups = Vec::new();
    for (vertex, count) in streams {
        let agent = (walked.agents.iter())
            .find(|agent| agent.vertex == *vertex)
            .filter(|agent| filter.matches("entry", Some(&span_name(&walked.graph, agent.entry))));
        let before = order.len();
        order.extend(agent.into_iter().flat_map(|agent| std::iter::repeat_n(agent, *count)));
        groups.push(order.len() - before);
    }
    planned(model, order, groups.into(), seed, filter, when)
}

pub(super) struct Arrival<'a> {
    pub seed: u64,
    pub index: usize,
    pub input: Option<&'a serde_json::Value>,
}

// only the systems and clock are shared across traces
fn interleave(
    model: &Model,
    order: &[&WalkedAgent],
    starts: &[Duration],
    filter: &WriteFilter,
    seed: u64,
    kept: Kept,
    arrivals: &[Option<Arrival<'_>>],
) -> Result<Vec<Option<Completed>>, Error> {
    use bts_lang::walking::Execution;
    let walked = walked(model);
    let graph = &walked.graph;
    // start walks as they come up, breaking ties by trace index
    let mut queue: JsonMap<_, _> = starts.iter().enumerate().map(|(i, &start)| ((start, i), None)).collect();
    let kept = Rc::new(std::cell::RefCell::new(kept));
    let mut waiting: HashMap<VertexId, HashSet<(Duration, usize)>> = HashMap::new();
    let mut completed = vec![None; order.len()];
    while let Some(((now, index), walk)) = queue.pop_first() {
        let agent = order[index];
        let plan = &agent.plan;
        let (mut walk, schedule) = walk.unwrap_or_else(|| {
            let schedule = Schedule::new(agent, filter, index, now, None);
            let mut env = Mocking::with_systems(graph, plan, model.functions, &walked.supplied, seed, kept.clone())
                .arrival(agent.vertex, arrivals.get(index).and_then(Option::as_ref));
            env.schedule = Some(schedule.clone());
            (Execution::new(graph, plan, env, index), schedule)
        });
        schedule.now.set(now);
        if let Some((due, Some(owner))) = schedule.pending.get()
            && let Some(calls) = waiting.get_mut(&owner)
        {
            calls.remove(&(due, index));
        }
        let result = walk.resume();
        // a state change can let a waiting call in sooner
        for owner in kept.borrow_mut().changed.drain(..) {
            for key in waiting.remove(&owner).into_iter().flatten() {
                if let Some(walk) = queue.remove(&key) {
                    queue.insert((now, key.1), walk);
                }
            }
        }
        match result {
            Poll::Ready(outcome) => {
                if let Some(failure) = outcome.failures[..outcome.halted].first() {
                    return Err(failed(graph, plan, failure));
                }
                kept.borrow_mut().completed(index);
                completed[index] = Some((outcome, Some(schedule.calls.take())));
            }
            Poll::Pending => {
                let (due, owner) = schedule.pending.get().expect("a suspended walk has a pending call");
                if let Some(owner) = owner {
                    waiting.entry(owner).or_default().insert((due, index));
                }
                queue.insert((due, index), Some((walk, schedule)));
            }
        }
    }
    Ok(completed)
}

type Completed = (Outcome, Option<JsonMap<usize, Duration>>);

fn planned(
    model: &Model,
    order: Vec<&WalkedAgent>,
    groups: Box<[usize]>,
    seed: u64,
    filter: &WriteFilter,
    when: Option<&When<'_>>,
) -> Result<Plan, Error> {
    let walked = walked(model);
    let graph = &walked.graph;
    let scorer_postlude = walked.agents.iter().any(|agent| has_scorer(graph, &agent.plan));
    let mut events = Vec::new();
    let mut traces = Vec::with_capacity(order.len());
    let mut attachments = Vec::new();
    let mut epochs = Vec::new();
    let keeping = keeping(graph);
    let kept = Kept::new(graph, seed);
    let whole = [order.len()];
    let mut arrivals = Vec::new();
    if let Some(when) = when
        && when
            .distributions
            .iter()
            .any(|d| matches!(d, super::super::Distribution::Scheduled { .. }))
    {
        for (group, &count) in groups.iter().enumerate() {
            if let Some(super::super::Distribution::Scheduled { events, seed }) = when.distributions.get(group) {
                if count != 0 && count != events.len() {
                    return Err(Error::new(ErrorKind::Unsupported, graph.vertices[order[0].vertex.0].range));
                }
                arrivals.extend(events.iter().take(count).enumerate().map(|(index, (_, input))| {
                    Some(Arrival {
                        seed: *seed,
                        index,
                        input: input.as_ref(),
                    })
                }));
            } else {
                arrivals.resize_with(arrivals.len() + count, || None);
            }
        }
    }
    let starts = when
        .filter(|_| kept.any())
        .and_then(|when| clocks(if groups.is_empty() { &whole } else { &groups }, when, when.over));
    let mut ahead = if kept.any() {
        let fallback;
        let times = match &starts {
            Some(times) => times,
            None => {
                fallback = vec![Duration::ZERO; order.len()];
                &fallback
            }
        };
        interleave(model, &order, times, filter, seed, kept, &arrivals)?
    } else {
        Vec::new()
    };
    let shared = shared_windows(graph);
    for (index, agent) in order.into_iter().enumerate() {
        // every draw is addressed by the seed, the trace index and its place in the plan,
        // so a trace's values depend on nothing generated before it unless it reaches a system
        let (outcome, calls) = match ahead.get_mut(index).and_then(Option::take) {
            Some(outcome) => outcome,
            None => {
                let mut environment = Mocking::new(graph, &agent.plan, model.functions, &walked.supplied, seed)
                    .arrival(agent.vertex, arrivals.get(index).and_then(Option::as_ref));
                if shared {
                    environment.schedule = Some(Schedule::new(agent, filter, index, Duration::ZERO, None));
                }
                (ran(model, &agent.plan, &environment, index)?, None)
            }
        };
        let start = events.len();
        if let Some(entry) = entry(&outcome, agent) {
            let into = (&mut events, &mut attachments, &mut epochs);
            let mut reader = Reader::new(graph, &agent.plan, &outcome, filter, entry, &keeping, into);
            reader.calls = calls.as_ref();
            reader.emit(0, None, Moment::Opened)?;
        }
        traces.push(start..events.len());
    }
    Ok(Plan {
        events: events.into_boxed_slice(),
        traces: traces.into_boxed_slice(),
        attachments: attachments.into_boxed_slice(),
        scorer_postlude,
        arrivals: starts.map(Vec::into_boxed_slice),
        groups,
        epochs: epochs.into_boxed_slice(),
    })
}

#[cfg(test)]
pub(super) fn plan(model: Model, count: usize, seed: u64) -> Result<Plan, Error> {
    plan_with_filter(&model, count, seed, &WriteFilter::default(), None)
}

pub(super) fn plan_experiment(
    model: &Model,
    task: VertexId,
    row: &serde_json::Value,
    index: usize,
    seed: u64,
    parameters: &serde_json::Value,
) -> Result<Plan, Error> {
    let walked = walked(model);
    let graph = &walked.graph;
    let agent = (walked.agents.iter())
        .find(|agent| agent.plan.steps().iter().any(|step| step.element == ElementId::Vertex(task)))
        .expect("a validated experiment task belongs to an agent");
    let filter = "part.kind != \"scorer\"".parse().expect("valid scorer filter");
    let mut environment = Mocking::new(graph, &agent.plan, model.functions, &walked.supplied, seed)
        .fed(task, row)
        .configured(agent.vertex, parameters);
    if shared_windows(graph) {
        environment.schedule = Some(Schedule::new(agent, &filter, 0, Duration::ZERO, Some(task)));
    }
    let outcome = run(graph, &agent.plan, &environment, index);
    let calls = environment.schedule.map(|schedule| schedule.calls.take());
    let mut events = Vec::new();
    let mut attachments = Vec::new();
    let mut epochs = Vec::new();
    let keeping = keeping(graph);
    let from = (outcome.steps())
        .find(|(_, step)| matches!(step.what, Occurred::Step { element, .. } if element == ElementId::Vertex(task)))
        .map(|(index, _)| index);
    // only what the task and the steps inside it need has to hold, the rest of the agent is not the experiment's
    let stopped = &outcome.failures[..outcome.halted];
    let needed = match from {
        Some(from) => stopped
            .iter()
            .find(|failure| failure.at.within(&outcome.occurrences[from].address)),
        None => stopped.first(),
    };
    if let Some(failure) = needed {
        return Err(failed(graph, &agent.plan, failure));
    }
    if let Some(from) = from {
        let into = (&mut events, &mut attachments, &mut epochs);
        let mut reader = Reader::new(graph, &agent.plan, &outcome, &filter, from, &keeping, into);
        reader.row = Some((task, row));
        reader.calls = calls.as_ref();
        reader.emit(from, None, Moment::Opened)?;
    }
    let traces = std::iter::once(0..events.len()).collect::<Vec<_>>();
    Ok(Plan {
        events: events.into_boxed_slice(),
        traces: traces.into_boxed_slice(),
        attachments: attachments.into_boxed_slice(),
        scorer_postlude: false,
        arrivals: None,
        groups: Box::default(),
        epochs: epochs.into_boxed_slice(),
    })
}

// an expression that reads a field of a step, or null when the step does not set it
fn reads(graph: &bts_lang::Model, vertex: VertexId, name: &str) -> Option<Value> {
    field(graph, vertex, name).map(|id| Value::BindingRef(id, graph.bindings[id.0].range))
}

/// Evidence requested for a reached step.
pub(crate) enum Capture {
    Fields,
    WithSource(VertexId),
}

/// Read selected step occurrences without re-evaluating the fields feeding them.
pub(crate) fn capture_steps(
    model: &Model,
    plan: &Walk,
    seed: u64,
    fields: &[&str],
    mut capture: impl FnMut(VertexId) -> Option<Capture>,
    mut emit: impl FnMut(VertexId, JsonMap<String, JsonValue>, Vec<Attachment>),
) -> Result<(), Error> {
    let walked = walked(model);
    let graph = &walked.graph;
    let environment = Mocking::new(graph, plan, model.functions, &walked.supplied, seed);
    let outcome = ran(model, plan, &environment, 0)?;
    let filter = WriteFilter::default();
    let (mut events, mut attachments, mut epochs) = (vec![], vec![], vec![]);
    let mut reader = Reader::new(
        graph,
        plan,
        &outcome,
        &filter,
        0,
        &[],
        (&mut events, &mut attachments, &mut epochs),
    );
    for (index, occurrence) in outcome.steps() {
        let Occurred::Step {
            element: ElementId::Vertex(vertex),
            ..
        } = occurrence.what
        else {
            continue;
        };
        let Some(source) = capture(vertex) else {
            continue;
        };
        if let Some((_, failure)) = occurrence.failed.first() {
            return Err(failed(graph, plan, &outcome.failures[*failure]));
        }
        let mut values: JsonMap<_, _> = fields
            .iter()
            .filter_map(|&name| outcome.yielded(index, name).map(|v| (name.to_owned(), reader.json(v))))
            .collect();
        if let Capture::WithSource(source) = source {
            let invalid = |message: &str| Error {
                kind: ErrorKind::Unsupported,
                range: graph.vertices[vertex.0].range,
                detail: Some(message.into()),
            };
            // Match the same runtime iterations, never a sibling retry or a later visit.
            let rounds = |i: usize| {
                std::iter::successors(outcome.occurrences[i].parent, |p| outcome.occurrences[*p].parent)
                    .filter(|p| matches!(outcome.occurrences[*p].what, Occurred::Round { .. } | Occurred::Move { .. }))
                    .collect::<Vec<_>>()
            };
            let scope = rounds(index);
            let mut matches = outcome.steps().filter(|(i, step)| {
                *i < index
                    && matches!(step.what,Occurred::Step{element,..} if element==ElementId::Vertex(source))
                    && rounds(*i).iter().all(|p| scope.contains(p))
            });
            let (at, step) = matches
                .next()
                .ok_or_else(|| invalid("no preceding span in this occurrence scope"))?;
            if matches.next().is_some() {
                return Err(invalid("ambiguous span capture in this occurrence scope"));
            }
            let input = outcome
                .yielded(at, "input")
                .ok_or_else(|| invalid("captured span needs input for replay"))?;
            values.insert("input".into(), reader.json(input));
            let JsonValue::Object(metadata) = values
                .entry("metadata".to_owned())
                .or_insert_with(|| JsonValue::Object(JsonMap::new()))
            else {
                return Err(invalid("capture metadata must be an object"));
            };
            let positions = rounds(at)
                .into_iter()
                .rev()
                .filter_map(|i| match outcome.occurrences[i].what {
                    Occurred::Round { index, .. } | Occurred::Move { index, .. } => Some(index),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let mut evidence = JsonMap::from_iter([
                (
                    "span".to_owned(),
                    JsonValue::from(serde_json::json!(graph.vertices[source.0].name)),
                ),
                (
                    "address".to_owned(),
                    JsonValue::from(serde_json::json!(step.address.indexes())),
                ),
                ("iterations".to_owned(), JsonValue::from(serde_json::json!(positions))),
            ]);
            if let Some(output) = outcome.yielded(at, "output") {
                evidence.insert("output".into(), reader.json(output));
            }
            if metadata
                .insert("bts_occurrence".into(), JsonValue::Object(evidence))
                .is_some()
            {
                return Err(invalid("capture reserves metadata.bts_occurrence"));
            }
        }
        emit(vertex, values, std::mem::take(reader.attachments));
    }
    Ok(())
}

/// The fields of a dataset case as one object: its input, and what is expected, its metadata and its tags when it has them.
///
/// A case that takes its input from a trace or a span reads that step's input, and
/// its output as what is expected unless the case says otherwise, when `sources` is
/// set. The steps are read as written, once, so every reference in one case sees
/// the same draws.
pub(super) fn case_fields(
    model: &Model,
    case: &Case,
    sources: bool,
    seed: u64,
) -> Result<(JsonMap<String, JsonValue>, Vec<Attachment>), Error> {
    if let CaseSource::Captured(fields, attachments) = &case.source {
        let mut values = fields.clone();
        if sources {
            values.remove("origin");
        }
        return Ok((values, attachments.clone()));
    }
    let walked = walked(model);
    let graph = &walked.graph;
    let plan = unfold(graph, ElementId::Vertex(case.vertex)).map_err(|diags| Error {
        kind: ErrorKind::Unsupported,
        range: diags.first().map_or(graph.vertices[case.vertex.0].range, |diag| diag.r#where),
        detail: diags.first().map(|diag| diag.what.clone()),
    })?;
    let mut environment = Mocking::new(graph, &plan, model.functions, &walked.supplied, seed);
    // the step a source names, as an expression over its fields
    let expected = field(graph, case.vertex, "expected").is_some();
    let step = |vertex: &VertexId| {
        let vertex = *vertex;
        let mut fields = vec![ObjectField {
            key: "input".to_owned(),
            value: reads(graph, vertex, "input").unwrap_or(Value::Null),
        }];
        if !expected && let Some(output) = reads(graph, vertex, "output") {
            fields.push(ObjectField {
                key: "output".to_owned(),
                value: output,
            });
        }
        Value::Object(Object { elem: fields })
    };
    let source = match &case.source {
        CaseSource::Inline => None,
        CaseSource::Captured(..) => unreachable!(),
        CaseSource::Trace(id) | CaseSource::Span(id) => Some(("source", step(id))),
        CaseSource::Group(ids) => Some((
            "traces",
            Value::Array(bts_lang::Array {
                elem: ids.iter().map(|id| ArrayElem::Item(step(id))).collect(),
            }),
        )),
    };
    if sources
        && let Some((name, value)) = &source
        && let Some(binding) = field(graph, case.vertex, name)
    {
        environment = environment.supplying(binding, value.clone());
    }
    let outcome = ran(model, &plan, &environment, 0)?;
    let mut events = Vec::new();
    let mut attachments = Vec::new();
    // a case has no span, so a clock it reads tells it nothing
    let (filter, mut epochs) = (WriteFilter::default(), Vec::new());
    let into = (&mut events, &mut attachments, &mut epochs);
    let mut reader = Reader::new(graph, &plan, &outcome, &filter, 0, &[], into);
    if let Some((_, failure)) = outcome.occurrences[0].failed.first() {
        return Err(failed(graph, &plan, &outcome.failures[*failure]));
    }
    let mut fields = JsonMap::new();
    for name in ["input", "expected", "metadata", "tags"] {
        if let Some(value) = outcome.yielded(0, name) {
            fields.insert(name.to_owned(), reader.json(value));
        }
    }
    if !sources && let Some(value) = outcome.yielded(0, "origin") {
        fields.insert("origin".into(), reader.json(value));
    }
    if sources && let Some((name, _)) = source {
        let read = outcome.yielded(0, name);
        let pick = |reader: &mut Reader<'_>, key: &str| -> Option<JsonValue> {
            match read? {
                Datum::Object(_) => read?.get(key).map(|value| reader.json(value)),
                // a group gives its inputs and its outputs in the order of its sources
                Datum::Array(steps) => {
                    let values: Vec<_> = (steps.iter())
                        .map(|step| step.get(key).map_or(JsonValue::Null, |value| reader.json(value)))
                        .collect();
                    (key == "input" || steps.iter().any(|step| step.get(key).is_some())).then_some(JsonValue::Array(values))
                }
                _ => None,
            }
        };
        fields.insert("input".to_owned(), pick(&mut reader, "input").unwrap_or(JsonValue::Null));
        if !expected && let Some(output) = pick(&mut reader, "output") {
            fields.insert("expected".to_owned(), output);
        }
    }
    Ok((fields, attachments))
}

/// The fields of a dataset case as the one event of a trace, with the fields in its input.
pub(super) fn plan_case_data(model: &Model, case: &Case, seed: u64) -> Result<Plan, Error> {
    let (fields, attachments) = case_fields(model, case, false, seed)?;
    let event = EventPlan {
        root: EventRef(0),
        parent: None,
        name: "dataset case".to_owned(),
        kind: EventKind::Task,
        fields: EventFields {
            input: Some(JsonValue::Object(fields)),
            ..EventFields::default()
        },
        scores: None,
        duration: None,
        begins: Moment::Opened,
        timed: false,
    };
    Ok(Plan {
        events: vec![event].into_boxed_slice(),
        traces: std::iter::once(0..1).collect(),
        attachments: attachments.into_boxed_slice(),
        scorer_postlude: false,
        arrivals: None,
        groups: Box::default(),
        epochs: Box::default(),
    })
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Error {
    kind: ErrorKind,
    pub range: SrcRange,
    detail: Option<String>,
}

impl Error {
    /// Returns the kind of evaluation failure without formatting it.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    fn new(kind: ErrorKind, range: SrcRange) -> Self {
        Self {
            kind,
            range,
            detail: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum ErrorKind {
    InvalidSplitWeight,
    MissingArrival,
    PartialUnmet,
    LoopLimit,
    LoopBudget,
    SchemaTypeMismatch,
    Unfed,
    DivisionByZero,
    NonFiniteResult,
    IndexOutOfBounds,
    NonIntegerIndex,
    MissingObjectKey,
    NullRead,
    NonIntegerSliceBound,
    NegativeSliceBound,
    NegativeInstanceCount,
    NonIntegerInstanceCount,
    ScoreOutOfRange,
    ScorerReasonNotString,
    DurationOutOfRange,
    InvalidCall,
    Deadlock,
    ClampBoundsOutOfOrder,
    EmptySplitSeparator,
    JoinElementNotScalar,
    InvalidRender,
    InvalidCompose,
    InvalidSample,
    CircularReference,
    RefShapeMismatch,
    AmbiguousRead,
    Unsupplied,
    Unsupported,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidSplitWeight => "weighted branch weights must agree and be finite nonnegative numbers",
            Self::MissingArrival => "synchronize group closed with a missing listed input",
            Self::PartialUnmet => "partial join closed without enough distinct inputs",
            Self::LoopLimit => "cycle max_traversals exceeded",
            Self::LoopBudget => "graph execution budget exceeded (10000 traversals)",
            Self::SchemaTypeMismatch => "upstream value does not satisfy its field schema",
            Self::Unfed => "a field that takes an upstream value has no edge that feeds it",
            Self::DivisionByZero => "expression divides by zero",
            Self::NonFiniteResult => "expression result overflowed or is not finite",
            Self::IndexOutOfBounds => "array index is out of bounds",
            Self::NonIntegerIndex => "array index is not an integer",
            Self::MissingObjectKey => "object key is not present",
            Self::NullRead => {
                "this reads inside a value that is null here, and a step that was refused or did not run has no output, so check first, as in `step.error == null ? step.output.field : ...`"
            }
            Self::NonIntegerSliceBound => "slice bound is not an integer",
            Self::NegativeSliceBound => "slice bound is negative",
            Self::NegativeInstanceCount => "instance count is negative",
            Self::NonIntegerInstanceCount => "instance count is not an integer",
            Self::ScoreOutOfRange => "synthetic scorer score is not a number between 0 and 1",
            Self::ScorerReasonNotString => "synthetic scorer reason is not a string",
            Self::DurationOutOfRange => "duration is not a positive number of seconds",
            Self::InvalidCall => "invalid provider function call",
            Self::Deadlock => "no component can move",
            Self::ClampBoundsOutOfOrder => "clamp bounds are out of order",
            Self::EmptySplitSeparator => "split separator is empty",
            Self::InvalidRender => "render requires balanced braces and named string, number, or boolean values",
            Self::InvalidCompose => "compose parts must be strings or null",
            Self::InvalidSample => "sample count must be an integer between zero and the array length",
            Self::JoinElementNotScalar => "join element is not a string, number, or boolean",
            Self::CircularReference => "references form a cycle",
            Self::RefShapeMismatch => "referenced value has the wrong shape for this position",
            Self::AmbiguousRead => "a step that runs several times is read from outside the iterations it runs in",
            Self::Unsupplied => "nothing supplies this context key",
            Self::Unsupported => "mocking gives no meaning to this",
        })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.detail {
            Some(detail) => formatter.write_str(detail),
            None => self.kind.fmt(formatter),
        }
    }
}

impl std::error::Error for Error {}

impl From<Error> for crate::mocking::Diag {
    fn from(error: Error) -> Self {
        Self {
            when: crate::mocking::DiagPhase::Generation,
            what: error.to_string(),
            r#where: error.range,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::agent::functions::count_tokens;
    use serde_json::Value as InputValue;

    fn plan_with_filter(model: Model, count: usize, seed: u64, filter: &WriteFilter) -> Result<Plan, Error> {
        super::plan_with_filter(&model, count, seed, filter, None)
    }

    use crate::providers::agent::compile;

    // the English functions belong to the world provider
    fn compile_with_world(source: &str) -> Result<Model, String> {
        use crate::providers::{Provider, With, agent, world};
        With(agent::Bundle, world::Bundle).compile(source)
    }

    macro_rules! value {
        ($($tokens:tt)*) => { JsonValue::from(serde_json::json!($($tokens)*)) };
    }

    #[test]
    fn preserves_typed_attachments_through_references_and_bindings() {
        let model = compile(
            r#"(source_root:task{name: "source"} {input: source_node.input, output: self.input ["files"][0]});
(copy:tool{name: "copy"} {input: {nested: [copy.local.picked]}, output: source_root.output, local: {picked: source_root.output}});
(source_node:agent {input: {files: [attachment("report.txt", "text/plain")]}, output: source_root.output});
(source_node)-|:control|->(source_root)-|:calls|->(copy);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 0).unwrap();
        let attachment = &plan.events[0].fields.input.as_ref().unwrap()["files"][0];
        assert!(matches!(attachment, JsonValue::Attachment(_)));
        assert_eq!(plan.events[0].fields.output.as_ref(), Some(attachment));
        assert_eq!(&plan.events[1].fields.input.as_ref().unwrap()["nested"][0], attachment);
        assert_eq!(plan.events[1].fields.output.as_ref(), Some(attachment));
        assert_eq!(plan.attachments.len(), 1);
    }

    #[test]
    fn an_attachment_reads_the_same_whichever_format_writes_it() {
        let model = compile(
            r#"(source_root:task{name: "source"} {input: source_node.input, output: self.input ["filename"], metrics: {count: tokens([self.input])}});
(source_node:agent {input: attachment("report.txt", "text/plain"), output: source_root.output});
(source_node)-|:control|->(source_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 0).unwrap();
        assert_eq!(plan.events[0].fields.output, Some("report.txt".into()));
        let rendered = InputValue::Array(vec![plan.attachments[0].view()]).to_string();
        assert_eq!(
            plan.events[0].fields.metrics.as_ref().unwrap()["count"].as_u64(),
            Some(count_tokens(&rendered) as u64)
        );
        assert!(matches!(plan.events[0].fields.input, Some(JsonValue::Attachment(_))));
    }

    fn inside_an_attachment(expression: &str) -> (String, Result<Plan, Error>) {
        let source = format!(
            r#"(source_root:task{{name: "source"}} {{input: source_node.input, expected: ["seed"], output: {expression}, local: {{file: attachment("report.txt", "text/plain"), selected: source_root.input}}}});
(source_node:agent {{input: source_root.local.file, output: source_root.output}});
(source_node)-|:control|->(source_root);"#
        );
        let planned = plan(compile(&source).unwrap(), 1, 0);
        (source, planned)
    }

    #[test]
    fn what_an_attachment_holds_is_read_by_key() {
        for (expression, expected) in [
            (r#"source_root.local.file["filename"]"#, value!("report.txt")),
            (r#"self.input["content_type"]"#, value!("text/plain")),
            (r#"source_root.local.selected["content_type"]"#, value!("text/plain")),
        ] {
            let (_, planned) = inside_an_attachment(expression);
            assert_eq!(
                planned.unwrap().events[0].fields.output.as_ref(),
                Some(&expected),
                "{expression}"
            );
        }
    }

    #[test]
    fn a_read_inside_an_attachment_fails_where_it_is_written() {
        for (expression, at, kind) in [
            (
                r#"source_root.local.file["missing"]"#,
                r#"source_root.local.file["missing"]"#,
                ErrorKind::MissingObjectKey,
            ),
            (
                r#"self.input["filename"]["key"]"#,
                r#"self.input["filename"]["key"]"#,
                ErrorKind::RefShapeMismatch,
            ),
            (
                "source_root.local.selected[:]",
                "source_root.local.selected[:]",
                ErrorKind::RefShapeMismatch,
            ),
            (
                "source_root.local.selected[0]",
                "source_root.local.selected[0]",
                ErrorKind::RefShapeMismatch,
            ),
            ("[...self.input]", "self.input", ErrorKind::RefShapeMismatch),
            (
                r#"[...self.expected, ...source_root.local.selected["key"]]"#,
                r#"source_root.local.selected["key"]"#,
                ErrorKind::RefShapeMismatch,
            ),
        ] {
            let (source, planned) = inside_an_attachment(expression);
            let error = planned.unwrap_err();
            assert_eq!(error.kind(), kind, "{expression}");
            assert_eq!(&source[error.range.start..error.range.end], at, "{expression}");
        }
    }

    #[test]
    fn lowers_null_and_negative_numbers_to_json() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input, metrics: {delta: - 0.5}});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 0).unwrap();

        let fields = &plan.events[0].fields;
        assert_eq!(fields.input, Some(JsonValue::Null));
        assert_eq!(fields.metrics.as_ref().unwrap()["delta"], JsonValue::from(-0.5));
    }

    #[test]
    fn resolves_trace_index_per_generated_trace() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input, tags: ["t-${context.trace_index}"]});
(t:agent {input: "q ${context.trace_index}", output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 3, 0).unwrap();

        let inputs = plan
            .events
            .iter()
            .map(|event| event.fields.input.clone().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            inputs,
            [JsonValue::from("q 0"), JsonValue::from("q 1"), JsonValue::from("q 2")]
        );
        assert_eq!(plan.events[2].fields.tags.as_ref(), ["t-2"]);
    }

    #[test]
    fn evaluates_context_references_in_expressions() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(turn:task{name: "turn"} {metrics: {turn: context.index + 1, of: context.count}});
(t:agent {input: context.trace_index, output: null});

(t_root)=|:each{items: 0..2}|=>[-|:calls|->(turn)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 2, 0).unwrap();

        assert_eq!(plan.events[0].fields.input, Some(JsonValue::from(0)));
        assert_eq!(plan.events[4].fields.input, Some(JsonValue::from(1)));
        for (offset, event) in plan.events[1..4].iter().enumerate() {
            let metrics = event.fields.metrics.as_ref().unwrap();
            assert_eq!(metrics["turn"], JsonValue::from(offset as i64 + 1));
            assert_eq!(metrics["of"], JsonValue::from(3));
        }
    }

    #[test]
    fn slices_trace_scope_vars_by_instance_index() {
        let model = compile(
            r#"(t_root:task{name: "t"} {local: {messages: ["q0" , "a0" , "q1" , "a1"]}, input: t.input});
(turn:task{name: "turn"} {input: t_root.local.messages [: ${context.index * 2} + 1]});
(t:agent {input: null, output: null});

(t_root)=|:each{items: 0..1}|=>[-|:calls|->(turn)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 0).unwrap();

        assert_eq!(plan.events[1].fields.input, Some(JsonValue::from(vec!["q0"])));
        assert_eq!(plan.events[2].fields.input, Some(JsonValue::from(vec!["q0", "a0", "q1"])));
    }

    #[test]
    fn resolves_context_reads_against_the_innermost_each() {
        let model = compile(
            r#"
(t:agent {input: null, output: null});
(t)-|:control|->(root:task {input: t.input});
(root)=|:each{items: 0..1}|=>[-|:calls|->(iteration:vertex {index: context.index})];
(iteration)=|:each{items: 0..iteration.index + 1 - 1}|=>[-|:calls|->(step:task {metrics: {inner: context.index, of: context.count}})];
"#,
        )
        .unwrap();
        let plan = plan(model, 1, 0).unwrap();

        // outer iteration 0 runs the inner repeat once, iteration 1 twice
        let metrics = plan
            .events
            .iter()
            .skip(1)
            .map(|event| {
                let metrics = event.fields.metrics.as_ref().unwrap();
                (metrics["inner"].as_i64().unwrap(), metrics["of"].as_i64().unwrap())
            })
            .collect::<Vec<_>>();
        assert_eq!(metrics, [(0, 1), (0, 2), (1, 2)]);
    }

    #[test]
    fn cycles_templates_to_the_requested_trace_count() {
        let model = compile(
            r#"(first_root:task{name: "first"} {input: first.input});
(first:agent {input: null, output: null});
(first)-|:control|->(first_root);
(second_root:task{name: "second"} {input: second.input});
(second:agent {input: null, output: null});
(second)-|:control|->(second_root);"#,
        )
        .unwrap();
        let plan = plan(model, 5, 0).unwrap();

        assert_eq!(plan.traces.len(), 5);
        assert_eq!(
            plan.events.iter().map(|event| event.name.as_str()).collect::<Vec<_>>(),
            ["first", "second", "first", "second", "first"]
        );
    }

    #[test]
    fn evaluates_choice_within_its_alternatives() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: choice("a", "b"), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 20, 7).unwrap();

        for event in plan.events.iter() {
            let input = event.fields.input.as_ref().unwrap().as_str().unwrap();
            assert!(matches!(input, "a" | "b"), "unexpected choice {input}");
        }
    }

    #[test]
    fn evaluates_ranges_within_bounds_and_keeps_integer_bounds_integral() {
        let model = compile(
            r#"(t_root:task{name: "t"} {metrics: {tokens: range(80, 400), temp: range(0.0, 1.0)}, input: t.input});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 20, 7).unwrap();

        for event in plan.events.iter() {
            let metrics = event.fields.metrics.as_ref().unwrap();
            let tokens = metrics["tokens"].as_i64().unwrap();
            assert!((80..=400).contains(&tokens));
            let temp = metrics["temp"].as_f64().unwrap();
            assert!((0.0..=1.0).contains(&temp));
        }
    }

    #[test]
    fn evaluates_weighted_picks_proportionally_to_their_weights() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: weighted(["common", 9], ["rare", 1], ["never", 0]), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 200, 7).unwrap();

        let mut counts = std::collections::HashMap::new();
        for event in plan.events.iter() {
            let input = event.fields.input.as_ref().unwrap().as_str().unwrap();
            *counts.entry(input.to_owned()).or_insert(0) += 1;
        }
        assert!(!counts.contains_key("never"), "zero weights must never be picked");
        assert!(counts["common"] > counts["rare"], "weights must skew the distribution");
        assert!(counts["rare"] > 0, "positive weights must appear over 200 traces");
    }

    #[test]
    fn evaluates_weighted_picks_with_dynamic_values() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: weighted([range(1, 3), 1], [10, 1]), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 40, 7).unwrap();

        for event in plan.events.iter() {
            let input = event.fields.input.as_ref().unwrap().as_i64().unwrap();
            assert!((1..=3).contains(&input) || input == 10, "unexpected pick {input}");
        }
    }

    #[test]
    fn evaluates_distributions_within_their_supports() {
        let model = compile(
            r#"(t_root:task{name: "t"} {metrics: {normal: normal(100, 10), lognormal: lognormal(300, 0.5), exponential: exponential(250), pareto: pareto(100, 1.5), beta: beta(2, 5), poisson: poisson(3)}, input: t.input});
(t:agent {input: chance(0.5), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan_a = plan(model, 50, 7).unwrap();

        for event in plan_a.events.iter() {
            let metrics = event.fields.metrics.as_ref().unwrap();
            assert!(metrics["lognormal"].as_f64().unwrap() > 0.0);
            assert!(metrics["exponential"].as_f64().unwrap() > 0.0);
            assert!(metrics["pareto"].as_f64().unwrap() >= 100.0);
            let beta = metrics["beta"].as_f64().unwrap();
            assert!((0.0..=1.0).contains(&beta));
            let poisson = metrics["poisson"].as_i64().unwrap();
            assert!(poisson >= 0, "poisson must be a non-negative integer");
            assert!(event.fields.input.as_ref().unwrap().as_bool().is_some());
        }

        // samples vary across traces and reproduce by seed
        let normals: std::collections::HashSet<_> = plan_a
            .events
            .iter()
            .map(|event| {
                event.fields.metrics.as_ref().unwrap()["normal"]
                    .project(&())
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert!(normals.len() > 1, "expected varying samples over 50 traces");

        let model = compile(
            r#"(t_root:task{name: "t"} {metrics: {normal: normal(100, 10), lognormal: lognormal(300, 0.5), exponential: exponential(250), pareto: pareto(100, 1.5), beta: beta(2, 5), poisson: poisson(3)}, input: t.input});
(t:agent {input: chance(0.5), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan_b = plan(model, 50, 7).unwrap();
        assert_eq!(plan_a, plan_b);
    }

    #[test]
    fn evaluates_chance_bounds_deterministically() {
        let always = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: chance(1), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan_a = plan(always, 10, 7).unwrap();
        assert!(
            plan_a
                .events
                .iter()
                .all(|event| event.fields.input == Some(JsonValue::Bool(true)))
        );

        let never = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: chance(0), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan_b = plan(never, 10, 7).unwrap();
        assert!(
            plan_b
                .events
                .iter()
                .all(|event| event.fields.input == Some(JsonValue::Bool(false)))
        );
    }

    #[test]
    fn evaluates_string_funcs() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input, output: split("a,b,c", ","), metadata: {sub: contains("gpt-4o-mini", "mini"), missing: contains("gpt-4o", "mini"), elem: contains(t_root.tags, "beta"), absent: contains(t_root.tags, "gamma"), prefix: starts_with("gpt-4o", "gpt"), suffix: ends_with("gpt-4o", "4o"), chars: len("hello"), elems: len(t_root.tags)}, tags: ["alpha", "beta"]});
(t:agent {input: [upper("get"), lower("WARN"), trim("  padded  "), replace("a b c", " ", "-"), replace("keep", "", "x"), join(t_root.tags, ", "), join([1, 2.5, true], "-"), format("model={} n={}", "gpt", 4),], output: t_root.output});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 0).unwrap();

        let fields = &plan.events[0].fields;
        assert_eq!(
            fields.input,
            Some(value!([
                "GET",
                "warn",
                "padded",
                "a-b-c",
                "keep",
                "alpha, beta",
                "1-2.5-true",
                "model=gpt n=4",
            ]))
        );
        assert_eq!(fields.output, Some(value!(["a", "b", "c"])));
        assert_eq!(
            fields.metadata,
            Some(
                value!({
                    "sub": true,
                    "missing": false,
                    "elem": true,
                    "absent": false,
                    "prefix": true,
                    "suffix": true,
                    "chars": 5,
                    "elems": 2,
                })
                .as_object()
                .unwrap()
                .clone()
            )
        );
    }

    #[test]
    fn evaluates_token_counts() {
        let model = compile(
            r#"(t_root:task{name: "t"} {metrics: {text: tokens("What is the weather in Tokyo?"), empty: tokens(""), messages: tokens([{role: "user", content: "hi"}])}, input: t.input});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 0).unwrap();

        let metrics = plan.events[0].fields.metrics.as_ref().unwrap();
        assert_eq!(metrics["text"], JsonValue::from(7));
        assert_eq!(metrics["empty"], JsonValue::from(0));
        // a list of chat messages counts the content of each and 3 more, and 3 for the reply
        assert_eq!(metrics["messages"], JsonValue::from(count_tokens("hi") + 3 + 3));
    }

    #[test]
    fn evaluates_string_funcs_over_dynamic_args() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: upper(choice("get", "post")), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let planned = plan(model, 20, 7).unwrap();

        let mut seen = std::collections::HashSet::new();
        for event in planned.events.iter() {
            let input = event.fields.input.as_ref().unwrap().as_str().unwrap();
            assert!(matches!(input, "GET" | "POST"), "unexpected value {input}");
            seen.insert(input.to_owned());
        }
        assert_eq!(seen.len(), 2, "expected both alternatives over 20 traces");

        // split results behave as arrays for indexing and lens
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input, output: len(split("a,b", ","))});
(t:agent {input: split("a,b,c", ",") [range(0, 2)], output: t_root.output});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let planned = plan(model, 10, 7).unwrap();
        for event in planned.events.iter() {
            let input = event.fields.input.as_ref().unwrap().as_str().unwrap();
            assert!(matches!(input, "a" | "b" | "c"));
            assert_eq!(event.fields.output, Some(JsonValue::from(2)));
        }
    }

    #[test]
    fn evaluates_format_with_dynamic_args() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: format("n={} f={} b={}", range(1, 1), 0.5, chance(1)), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 0).unwrap();

        assert_eq!(plan.events[0].fields.input, Some(JsonValue::from("n=1 f=0.5 b=true")));
    }

    #[test]
    fn english_walks_and_formats_materialize_in_a_trace() {
        let source = r#"(arrival:sentence)
    -|:control|->(:part{subject: "the guest", verb: "arrive", tense: "future"});
(checkin:sentence)
    -|:control|->(:part{subject: "the guest", verb: "check", complement: "in", modal: "can"});
(both:compound)
    -|:control|->(:statement{subject: "the guest", verb: "arrive", tense: "future"})
    -|:control|->(:statement{subject: "the guest", verb: "check", complement: "in", modal: "can"});
(t_root:task{name: "t"} {output: {sentence: arrival.text, combined: both.text, amount: format_number("1234567.125", {locale: "en-IN", fraction_digits: 2}), date: format_date("2026-11-10", {locale: "en-GB"}), time: format_time("17:30", {locale: "en-US"}), composed: compose([render("Hello {name}.", {name: "Maya"}), checkin.text])}, input: t.input});
(t:agent {input: null, output: t_root.output});
(t)-|:control|->(t_root);"#;
        let generated = plan(compile_with_world(source).unwrap(), 2, 42).unwrap();
        for event in generated.events.iter() {
            let output = event.fields.output.as_ref().unwrap();
            assert_eq!(output["sentence"], JsonValue::from("The guest will arrive."));
            assert_eq!(
                output["combined"],
                JsonValue::from("The guest will arrive, and the guest can check in.")
            );
            assert_eq!(output["amount"], JsonValue::from("12,34,567.13"));
            assert_eq!(output["date"], JsonValue::from("10 November 2026"));
            assert_eq!(output["time"], JsonValue::from("5:30 PM"));
            assert_eq!(output["composed"], JsonValue::from("Hello Maya. The guest can check in."));
        }
    }

    #[test]
    fn a_failure_inside_a_definition_is_reported_where_the_author_wrote_the_element() {
        // a verb that is not a constant is looked up when a trace reads the sentence, inside the provider's definitions
        // the author cannot change those, so the failure is reported at the sentence they wrote
        let source = r#"(action:fact) -|:control|->(:given{value: "defenestrate"});
(ask:sentence)
    -|:control|->(:part{subject: "I", person: "first", verb: action.value, complement: "the case"});
(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "t"} {input: a.input, output: ask.text});
"#;
        let error = plan(compile_with_world(source).unwrap(), 1, 1).unwrap_err();
        assert!(
            error.to_string().contains(r#"unknown English verb "defenestrate""#),
            "{error}"
        );
        assert_eq!(error.range.source, 0);
        assert_eq!(&source[error.range.start..error.range.end], "(ask:sentence)");
        // a failure in what the author wrote stays where it is
        let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "t"} {input: a.input, output: format_date(a.input)});
"#;
        let error = plan(compile_with_world(source).unwrap(), 1, 1).unwrap_err();
        assert!(
            source[error.range.start..error.range.end].starts_with("format_date("),
            "{error}"
        );
    }

    #[test]
    fn a_persona_words_its_sentences_its_way_with_scoped_randomness() {
        let source = r#"(guest:persona{style: "conversational"})
    -|:control|->(refusal:sentence)
        -|:control|->(:part{subject: "the guest", verb: "check", complement: "in", modal: "can", polarity: "negative"});
(t_root:task{name: "t"} {input: t.input, output: refusal.text});
(t:agent {input: refusal.text, output: t_root.output});
(t)-|:control|->(t_root);"#;
        let first = plan(compile_with_world(source).unwrap(), 32, 7).unwrap();
        assert_eq!(first, plan(compile_with_world(source).unwrap(), 32, 7).unwrap());
        let outputs = first
            .events
            .iter()
            .map(|event| {
                // one trace reads one wording however often it reads the sentence
                assert_eq!(event.fields.input, event.fields.output);
                event.fields.output.as_ref().unwrap().as_str().unwrap()
            })
            .collect::<Vec<_>>();
        // a conversational speaker contracts, and the same sentence beside no speaker stays plain
        assert!(
            outputs.iter().all(|output| *output == "The guest can't check in."),
            "{outputs:?}"
        );
        let alone = source.replace(
            "(guest:persona{style: \"conversational\"})\n    -|:control|->(refusal:sentence)",
            "(refusal:sentence)",
        );
        assert_ne!(alone, source);
        let plain = plan(compile_with_world(&alone).unwrap(), 1, 7).unwrap();
        assert_eq!(
            plain.events[0].fields.output,
            Some(JsonValue::from("The guest cannot check in."))
        );
        // a draw elsewhere leaves the wording alone
        let with_unrelated = source.replace(
            "output: refusal.text}",
            "output: refusal.text, metadata: {other: choice(1, 2)}}",
        );
        assert_ne!(with_unrelated, source);
        let changed = plan(compile_with_world(&with_unrelated).unwrap(), 32, 7).unwrap();
        for (before, after) in first.events.iter().zip(changed.events.iter()) {
            assert_eq!(before.fields.output, after.fields.output);
        }
    }

    #[test]
    fn format_argument_errors_keep_the_function_range_and_detail() {
        for (expression, detail) in [
            (r#"format_date("2026-02-30")"#, "date"),
            (r#"format_time("25:30")"#, "time"),
            (r#"format_number("12", { locale: "fr-FR" })"#, "en-US"),
        ] {
            let source = format!(
                "(t_root:task{{name: \"t\"}} {{output: {expression}, input: t.input}});\n(t:agent {{input: null, output: t_root.output}});\n(t)-|:control|->(t_root);"
            );
            let error = plan(compile_with_world(&source).unwrap(), 1, 0).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidCall);
            assert_eq!(&source[error.range.start..error.range.end], expression);
            assert!(error.to_string().contains(detail), "{error}");
            let diagnostic: crate::mocking::Diag = error.into();
            assert_eq!(diagnostic.when, crate::mocking::DiagPhase::Generation);
            assert!(diagnostic.what.contains(detail));
        }
    }

    #[test]
    fn evaluates_numeric_funcs() {
        let model = compile(
            r#"(t_root:task{name: "t"} {metrics: {low: clamp(1, 5, 10), high: clamp(50, 5, 10), inside: clamp(7, 5, 10), promoted: clamp(7, 5.0, 10), round: round(2.5), down: floor(2.9), up: ceil(2.1), int: round(3), abs: abs(0 - 4), fabs: abs(0.0 - 4.5), min: min(3, 1, 2), max: max(3, 1, 2), fmin: min(3, 1.5)}, input: t.input});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 0).unwrap();

        let metrics = plan.events[0].fields.metrics.as_ref().unwrap();
        assert_eq!(metrics["low"], JsonValue::from(5));
        assert_eq!(metrics["high"], JsonValue::from(10));
        assert_eq!(metrics["inside"], JsonValue::from(7));
        assert_eq!(metrics["promoted"], JsonValue::from(7.0));
        assert_eq!(metrics["round"], JsonValue::from(3));
        assert_eq!(metrics["down"], JsonValue::from(2));
        assert_eq!(metrics["up"], JsonValue::from(3));
        assert_eq!(metrics["int"], JsonValue::from(3));
        assert_eq!(metrics["abs"], JsonValue::from(4));
        assert_eq!(metrics["fabs"], JsonValue::from(4.5));
        assert_eq!(metrics["min"], JsonValue::from(1));
        assert_eq!(metrics["max"], JsonValue::from(3));
        assert_eq!(metrics["fmin"], JsonValue::from(1.5));
    }

    #[test]
    fn clamps_distribution_samples_within_bounds() {
        let model = compile(
            r#"(t_root:task{name: "t"} {metrics: {latency: clamp(lognormal(300, 1.5), 20, 1000)}, input: t.input});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 50, 7).unwrap();

        for event in plan.events.iter() {
            let latency = event.fields.metrics.as_ref().unwrap()["latency"].as_f64().unwrap();
            assert!((20.0..=1000.0).contains(&latency), "unexpected latency {latency}");
        }
    }

    #[test]
    fn fails_on_invalid_dynamic_func_values() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: clamp(1, range(5, 5), 2), output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "clamp bounds are out of order");
        assert_eq!(&source[error.range.start..error.range.end], "clamp(1, range(5, 5), 2)");

        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: split("a,b", choice(",", "")), output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 20, 7).unwrap_err();
        assert_eq!(error.to_string(), "split separator is empty");

        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: join([{}], ","), output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "join element is not a string, number, or boolean");

        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: round(99999999999999999999.0 * range(1.0, 1.0)), output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "expression result overflowed or is not finite");
    }

    #[test]
    fn evaluates_id_funcs_reproducibly() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: [uuid(), hex(16), alphanum(12), hex(0)], output: null});
(t)-|:control|->(t_root);"#;
        let plan_a = plan(compile(source).unwrap(), 5, 7).unwrap();

        let mut uuids = std::collections::HashSet::new();
        for event in plan_a.events.iter() {
            let JsonValue::Array(values) = event.fields.input.as_ref().unwrap() else {
                panic!("expected an array");
            };

            let uuid = values[0].as_str().unwrap();
            assert_eq!(uuid.len(), 36);
            assert_eq!(uuid.as_bytes()[14], b'4', "expected a version-4 uuid");
            uuids.insert(uuid.to_owned());

            let hex = values[1].as_str().unwrap();
            assert_eq!(hex.len(), 16);
            assert!(hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));

            let alphanum = values[2].as_str().unwrap();
            assert_eq!(alphanum.len(), 12);
            assert!(alphanum.chars().all(|c| c.is_ascii_alphanumeric()));

            assert_eq!(values[3].as_str().unwrap(), "");
        }
        assert_eq!(uuids.len(), 5, "each trace draws its own uuid");

        let plan_b = plan(compile(source).unwrap(), 5, 7).unwrap();
        assert_eq!(plan_a, plan_b);
    }

    #[test]
    fn evaluates_noise_reproducibly_and_rejects_bad_sizes() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: [noise(64), noise(round(range(10, 20))), noise(0)], output: null});
(t)-|:control|->(t_root);"#;
        let plan_a = plan(compile(source).unwrap(), 3, 7).unwrap();
        for event in plan_a.events.iter() {
            let JsonValue::Array(values) = event.fields.input.as_ref().unwrap() else {
                panic!("expected an array");
            };

            let noise = values[0].as_str().unwrap();
            assert_eq!(noise.len(), 64);
            assert!(noise.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/'));

            let sized = values[1].as_str().unwrap();
            assert!((10..=20).contains(&sized.len()));

            assert_eq!(values[2].as_str().unwrap(), "");
        }
        let plan_b = plan(compile(source).unwrap(), 3, 7).unwrap();
        assert_eq!(plan_a, plan_b);

        for source in [
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: noise(range(1, 1) - 2), output: null});
(t)-|:control|->(t_root);"#,
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: noise(range(1.5, 1.5)), output: null});
(t)-|:control|->(t_root);"#,
        ] {
            let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
            assert_eq!(error.to_string(), "noise size is not an integer between 0 and 8388608");
        }
    }

    #[test]
    fn evaluates_nested_funcs_and_funcs_from_vars() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input, local: {style: choice("clear", "vague")}});
(t:agent {input: [choice(range(1, 3), "x"), t_root.local.style], output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 20, 7).unwrap();

        for event in plan.events.iter() {
            let JsonValue::Array(input) = event.fields.input.as_ref().unwrap() else {
                panic!("expected an array");
            };
            match &input[0] {
                JsonValue::Number(number) => assert!((1..=3).contains(&number.as_i64().unwrap())),
                JsonValue::String(value) => assert_eq!(value, "x"),
                other => panic!("unexpected value {other:?}"),
            }
            assert!(matches!(input[1].as_str().unwrap(), "clear" | "vague"));
        }
    }

    #[test]
    fn reproduces_the_same_plan_for_the_same_seed() {
        let source = r#"(t_root:task{name: "t"} {input: t.input, metrics: {n: range(0, 1000000)}});
(t:agent {input: choice("a", "b", "c"), output: null});
(t)-|:control|->(t_root);"#;
        let first = plan(compile(source).unwrap(), 10, 42).unwrap();
        let second = plan(compile(source).unwrap(), 10, 42).unwrap();

        assert_eq!(first, second);
    }

    #[test]
    fn samples_traces_independently_of_earlier_traces() {
        // trace 3 of a 5-trace run must match trace 3 of a 4-trace run
        let source = r#"(t_root:task{name: "t"} {metrics: {n: range(0, 1000000)}, input: t.input});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root);"#;
        let longer = plan(compile(source).unwrap(), 5, 42).unwrap();
        let shorter = plan(compile(source).unwrap(), 4, 42).unwrap();

        assert_eq!(longer.events[3], shorter.events[3]);
    }

    #[test]
    fn evaluates_dynamic_arithmetic_within_bounds() {
        let source = r#"(t_root:task{name: "t"} {metrics: {n: range(1, 5) * 100, m: - range(1, 5)}, input: t.input});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root);"#;
        let plan_a = plan(compile(source).unwrap(), 20, 7).unwrap();

        for event in plan_a.events.iter() {
            let metrics = event.fields.metrics.as_ref().unwrap();
            let n = metrics["n"].as_i64().unwrap();
            assert!((100..=500).contains(&n) && n % 100 == 0, "unexpected n {n}");
            let m = metrics["m"].as_i64().unwrap();
            assert!((-5..=-1).contains(&m), "unexpected m {m}");
        }

        // same seed, same values
        let plan_b = plan(compile(source).unwrap(), 20, 7).unwrap();
        assert_eq!(plan_a, plan_b);
    }

    #[test]
    fn evaluates_dynamic_ternaries_per_trace() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: choice(true, false) ? "a": "b", output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 20, 7).unwrap();

        let mut seen = std::collections::HashSet::new();
        for event in plan.events.iter() {
            seen.insert(event.fields.input.as_ref().unwrap().as_str().unwrap().to_owned());
        }
        assert_eq!(seen.len(), 2, "expected both branches over 20 traces");
    }

    #[test]
    fn compares_resolved_templates_per_trace() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: "i ${context.trace_index}" == "i 1" ? 1: 0, output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 3, 0).unwrap();

        let inputs: Vec<_> = plan
            .events
            .iter()
            .map(|event| event.fields.input.as_ref().unwrap().as_i64().unwrap())
            .collect();
        assert_eq!(inputs, [0, 1, 0]);
    }

    #[test]
    fn short_circuits_guarded_divisions() {
        // the zero divisor is never evaluated, so neither shape fails
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: range(0, 0) == 0 ? 0: 100 / range(0, 0), output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let planned = plan(model, 5, 7).unwrap();
        assert_eq!(planned.events[0].fields.input, Some(JsonValue::from(0)));

        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: range(0, 0) != 0 && 100 / range(0, 0) > 1, output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let planned = plan(model, 5, 7).unwrap();
        assert_eq!(planned.events[0].fields.input, Some(JsonValue::from(false)));
    }

    #[test]
    fn evaluates_dynamic_indexes_within_their_containers() {
        let source = r#"(t_root:task{name: "t"} {input: t.input, output: t_root.local.user [choice("a", "b")], local: {user: {a: 1, b: 2}}});
(t:agent {input: ["a", "b", "c"][range(0, 2)], output: t_root.output});
(t)-|:control|->(t_root);"#;
        let plan_a = plan(compile(source).unwrap(), 20, 7).unwrap();

        let mut inputs = std::collections::HashSet::new();
        for event in plan_a.events.iter() {
            let input = event.fields.input.as_ref().unwrap().as_str().unwrap();
            assert!(matches!(input, "a" | "b" | "c"), "unexpected element {input}");
            inputs.insert(input.to_owned());
            let output = event.fields.output.as_ref().unwrap().as_i64().unwrap();
            assert!(matches!(output, 1 | 2), "unexpected value {output}");
        }
        assert!(inputs.len() > 1, "expected multiple elements over 20 traces");

        // same seed, same selections
        let plan_b = plan(compile(source).unwrap(), 20, 7).unwrap();
        assert_eq!(plan_a, plan_b);
    }

    #[test]
    fn evaluates_nested_dynamic_indexes() {
        let source = r#"(t_root:task{name: "t"} {input: t.input, local: {matrix: [[1, 2], [3, 4]]}});
(t:agent {input: t_root.local.matrix [range(0, 1)][range(0, 1)], output: null});
(t)-|:control|->(t_root);"#;
        let plan = plan(compile(source).unwrap(), 20, 7).unwrap();

        for event in plan.events.iter() {
            let input = event.fields.input.as_ref().unwrap().as_i64().unwrap();
            assert!((1..=4).contains(&input), "unexpected element {input}");
        }
    }

    #[test]
    fn evaluates_only_the_selected_element() {
        // the division by zero sits in an unselected element, so nothing fails
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: [0, 100 / range(0, 0)][range(0, 0)], output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let planned = plan(model, 5, 7).unwrap();

        assert_eq!(planned.events[0].fields.input, Some(JsonValue::from(0)));
    }

    #[test]
    fn fails_on_invalid_dynamic_indexes() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: [1][range(1, 1)], output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "array index is out of bounds");
        assert_eq!(&source[error.range.start..error.range.end], "[1][range(1, 1)]");

        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: [1, 2][range(0.0, 0.0)], output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "array index is not an integer");

        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: {a: 1}[choice("b")], output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "object key is not present");
    }

    #[test]
    fn evaluates_dynamic_slices_with_clamped_bounds() {
        let source = r#"(t_root:task{name: "t"} {input: t.input, output: [1, 2][0: range(5, 5)], metadata: {empty: [1, 2][range(1, 1): 0], large_end: [1, 2][: range(4294967296, 4294967296)], large_start: [1, 2][range(9223372036854775807, 9223372036854775807):]}});
(t:agent {input: [1, 2, 3, 4][range(1, 1): range(3, 3)], output: t_root.output});
(t)-|:control|->(t_root);"#;
        let plan_a = plan(compile(source).unwrap(), 3, 7).unwrap();

        for event in plan_a.events.iter() {
            assert_eq!(event.fields.input, Some(value!([2, 3])));
            assert_eq!(event.fields.output, Some(value!([1, 2])));
            assert_eq!(event.fields.metadata.as_ref().unwrap()["empty"], value!([]));
            assert_eq!(event.fields.metadata.as_ref().unwrap()["large_end"], value!([1, 2]));
            assert_eq!(event.fields.metadata.as_ref().unwrap()["large_start"], value!([]));
        }

        // same seed, same selections
        let plan_b = plan(compile(source).unwrap(), 3, 7).unwrap();
        assert_eq!(plan_a, plan_b);
    }

    #[test]
    fn evaluates_indexes_into_sliced_targets() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: [1, 2, 3][range(1, 1):][0], output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let planned = plan(model, 1, 0).unwrap();

        assert_eq!(planned.events[0].fields.input, Some(JsonValue::from(2)));
    }

    #[test]
    fn fails_on_invalid_dynamic_slice_bounds() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: [1, 2][0 - range(1, 1):], output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "slice bound is negative");
        assert_eq!(&source[error.range.start..error.range.end], "[1, 2][0 - range(1, 1):]");

        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: [1, 2][range(0.5, 0.5):], output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "slice bound is not an integer");
    }

    #[test]
    fn evaluates_unrolled_for_bodies_per_trace() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: [for x in [1, 2]: x * range(1, 3)], output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 20, 7).unwrap();

        for event in plan.events.iter() {
            let JsonValue::Array(input) = event.fields.input.as_ref().unwrap() else {
                panic!("expected an array");
            };
            assert!((1..=3).contains(&input[0].as_i64().unwrap()));
            assert!((2..=6).contains(&input[1].as_i64().unwrap()));
        }
    }

    #[test]
    fn fails_on_dynamic_division_by_zero() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(t:agent {input: 100 / range(0, 0), output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();

        assert_eq!(error.to_string(), "expression divides by zero");
        assert_eq!(&source[error.range.start..error.range.end], "100 / range(0, 0)");
    }

    #[test]
    fn fails_on_dynamic_overflow_and_non_finite_results() {
        let source = r#"(t_root:task{name: "t"} {metrics: {n: 9223372036854775807 + range(1, 1)}, input: t.input});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "expression result overflowed or is not finite");

        // ~9.99e307 is finite on its own, doubling it overflows f64
        let big = format!("{}.0", "9".repeat(308));
        let source = format!(
            r#"(t_root:task{{name: "t"}} {{input: t.input}});
(t:agent {{input: {big} * range(2.0, 2.0), output: null}});
(t)-|:control|->(t_root);"#
        );
        let error = plan(compile(&source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "expression result overflowed or is not finite");
    }

    #[test]
    fn repeats_children_a_constant_number_of_times() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(turn:task{name: "turn"} {});
(reply:llm{name: "reply"} {});
(t:agent {input: null, output: null});

(t_root)=|:each{items: 0..2}|=>[-|:calls|->(turn)];
(t)-|:control|->(t_root);
(turn)-|:calls|->(reply);"#,
        )
        .unwrap();
        let plan = plan(model, 2, 0).unwrap();

        // per trace: root + 3 * (task + llm)
        assert_eq!(plan.events.len(), 14);
        for range in plan.traces.iter() {
            let root = EventRef(range.start);
            let events = &plan.events[range.clone()];
            assert_eq!(events.len(), 7);
            assert_eq!(events.iter().filter(|event| event.kind == EventKind::Llm).count(), 3);
            assert!(events.iter().skip(1).all(|event| event.root == root));
        }
    }

    #[test]
    fn skips_repeats_with_a_zero_count() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(turn:task{name: "turn"} {});
(t:agent {input: null, output: null});

(t_root)=|:each{items: 0..-1}|=>[-|:calls|->(turn)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 3, 0).unwrap();

        assert_eq!(plan.events.len(), 3);
    }

    #[test]
    fn varies_instance_counts_per_trace_and_reproduces_them_by_seed() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(turn:task{name: "turn"} {});
(t:agent {input: null, output: null});

(t_root)=|:each{items: 0..range (1 , 4) - 1}|=>[-|:calls|->(turn)];
(t)-|:control|->(t_root);"#;
        let plan_a = plan(compile(source).unwrap(), 20, 7).unwrap();

        let mut lengths = std::collections::HashSet::new();
        for range in plan_a.traces.iter() {
            let turns = range.len() - 1;
            assert!((1..=4).contains(&turns), "unexpected turn count {turns}");
            lengths.insert(turns);
        }
        assert!(lengths.len() > 1, "expected varying trace shapes over 20 traces");

        let plan_b = plan(compile(source).unwrap(), 20, 7).unwrap();
        assert_eq!(plan_a, plan_b);
    }

    #[test]
    fn resolves_the_index_per_instance_with_the_innermost_each_winning() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(outer:task{name: "outer"} {input: "o ${context.index}"});
(inner:task{name: "inner"} {input: "i ${context.index}"});
(t:agent {input: null, output: null});

(t_root)=|:each{items: 0..1}|=>[-|:calls|->(outer)];
(outer)=|:each{items: 0..1}|=>[-|:calls|->(inner)];
(t)-|:control|->(t_root);"#;
        let plan = plan(compile(source).unwrap(), 1, 0).unwrap();

        let inputs: Vec<_> = plan
            .events
            .iter()
            .filter_map(|event| event.fields.input.as_ref().and_then(|input| input.as_str()))
            .collect();
        assert_eq!(inputs, ["o 0", "i 0", "i 1", "o 1", "i 0", "i 1"]);
    }

    #[test]
    fn plans_exactly_one_choice_child() {
        let source = r#"(t_root:task{name: "t"} {local: {branch_0_selection: range(0, 1)}, input: t.input});
(a:tool{name: "a"} {});
(b:function{name: "b"} {});
(t:agent {input: null, output: null});

(t_root)=|:inclusive|=>[-|:calls{guard: t_root.local.branch_0_selection == 0}|->(a), -|:calls{guard: t_root.local.branch_0_selection == 1}|->(b)];
(t)-|:control|->(t_root);"#;
        let plan = plan(compile(source).unwrap(), 20, 7).unwrap();

        let mut picked = std::collections::HashSet::new();
        for range in plan.traces.iter() {
            let events = &plan.events[range.clone()];
            assert_eq!(events.len(), 2, "choice must plan exactly one child");
            picked.insert(events[1].name.clone());
        }
        assert_eq!(picked.len(), 2, "expected both alternatives over 20 traces");
    }

    #[test]
    fn includes_maybe_children_probabilistically() {
        let source = r#"(t_root:task{name: "t"} {local: {branch_0_selection: chance(0.5)}, input: t.input});
(extra:task{name: "extra"} {});
(t:agent {input: null, output: null});

(t_root)=|:inclusive|=>[-|:calls{guard: t_root.local.branch_0_selection}|->(extra)];
(t)-|:control|->(t_root);"#;
        let plan_a = plan(compile(source).unwrap(), 40, 7).unwrap();

        let lengths: Vec<_> = plan_a.traces.iter().map(std::ops::Range::len).collect();
        assert!(
            lengths.contains(&1) && lengths.contains(&2),
            "expected both outcomes over 40 traces"
        );

        // the bounds always include or always skip
        let always = plan(
            compile(
                r#"(t_root:task{name: "t"} {local: {branch_0_selection: chance(1)}, input: t.input});
(extra:task{name: "extra"} {});
(t:agent {input: null, output: null});

(t_root)=|:inclusive|=>[-|:calls{guard: t_root.local.branch_0_selection}|->(extra)];
(t)-|:control|->(t_root);"#,
            )
            .unwrap(),
            10,
            7,
        )
        .unwrap();
        assert!(always.traces.iter().all(|range| range.len() == 2));
        let never = plan(
            compile(
                r#"(t_root:task{name: "t"} {local: {branch_0_selection: chance(0)}, input: t.input});
(extra:task{name: "extra"} {});
(t:agent {input: null, output: null});

(t_root)=|:inclusive|=>[-|:calls{guard: t_root.local.branch_0_selection}|->(extra)];
(t)-|:control|->(t_root);"#,
            )
            .unwrap(),
            10,
            7,
        )
        .unwrap();
        assert!(never.traces.iter().all(|range| range.len() == 1));
    }

    #[test]
    fn redraws_nested_dynamic_blocks_per_iteration() {
        let source = r#"
(t:agent {input: null, output: null});
(t)-|:control|->(root:task {input: t.input});
(root)=|:each{items: 0..7}|=>[-|:calls|->(round:vertex {pick: range(0, 1)})];
(round)=|:exclusive|=>[
    -|:calls{guard: round.pick == 0}|->(a:tool),
    -|:calls{guard: round.pick == 1}|->(b:function),
];
"#;
        let plan = plan(compile(source).unwrap(), 5, 7).unwrap();

        let names: std::collections::HashSet<_> = plan
            .events
            .iter()
            .filter(|event| event.parent.is_some())
            .map(|event| event.name.clone())
            .collect();
        assert_eq!(names.len(), 2, "expected the choice to redraw across iterations");
    }

    #[test]
    fn varies_durations_per_trace_and_reproduces_them_by_seed() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(turn:task{name: "turn"} {duration: range(0.2, 5.0)});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root)-|:calls|->(turn);"#;
        let plan_a = plan(compile(source).unwrap(), 20, 7).unwrap();

        let durations: std::collections::HashSet<_> = plan_a
            .events
            .iter()
            .filter(|event| event.name == "turn")
            .map(|event| event.duration.expect("the span sets a duration"))
            .collect();
        assert!(durations.len() > 1, "expected varying durations over 20 traces");

        let plan_b = plan(compile(source).unwrap(), 20, 7).unwrap();
        assert_eq!(plan_a, plan_b);
    }

    #[test]
    fn fails_on_invalid_dynamic_durations() {
        let source = r#"(t_root:task{name: "t"} {input: t.input});
(turn:task{name: "turn"} {duration: 0.0 - range(1.0, 1.0)});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root)-|:calls|->(turn);"#;
        let error = plan(compile(source).unwrap(), 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "duration is not a positive number of seconds");
        assert_eq!(&source[error.range.start..error.range.end], "0.0 - range(1.0, 1.0)");
    }

    #[test]
    fn plans_dynamic_blocks_reproducibly() {
        let source = r#"(session_root:task{name: "session"} {local: {branch_2_selection: chance(0.25), branch_1_selection: range(0, 1)}, input: session.input});
(turn:task{name: "turn"} {input: "question ${context.index}"});
(draft:llm{name: "draft"} {});
(get_order_status:tool{name: "get_order_status"} {});
(summarize_session:function{name: "summarize_session"} {});
(escalation:task{name: "escalation"} {});
(session:agent {input: null, output: null});

(session_root)=|"turns":each{items: 0..range (1 , 4) - 1}|=>[-|:calls|->(turn)];
(session_root)=|:inclusive|=>[-|:calls{guard: session_root.local.branch_1_selection == 0}|->(get_order_status), -|:calls{guard: session_root.local.branch_1_selection == 1}|->(summarize_session)];
(session_root)=|:inclusive|=>[-|:calls{guard: session_root.local.branch_2_selection}|->(escalation)];
(session)-|:control|->(session_root);
(turn)-|:calls|->(draft);"#;
        let model = compile(source).unwrap();
        let plan_a = plan(model, 10, 42).unwrap();

        for range in plan_a.traces.iter() {
            let events = &plan_a.events[range.clone()];
            // root + 1..4 turns of (task + llm) + one choice pick + maybe an escalation
            assert!((4..=11).contains(&events.len()), "unexpected trace size {}", events.len());
            let picks = events
                .iter()
                .filter(|event| matches!(event.name.as_str(), "get_order_status" | "summarize_session"))
                .count();
            assert_eq!(picks, 1);
        }

        let model = compile(source).unwrap();
        let plan_b = plan(model, 10, 42).unwrap();
        assert_eq!(plan_a, plan_b);
    }

    #[test]
    fn evaluates_root_bindings_once_per_trace() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input, output: t_root.local.x, local: {x: range(0, 1000000)}});
(t:agent {input: t_root.local.x, output: t_root.output});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 4, 7).unwrap();

        let values: Vec<JsonValue> = plan
            .events
            .iter()
            .map(|event| {
                let input = event.fields.input.clone().unwrap();
                assert_eq!(Some(&input), event.fields.output.as_ref());
                input
            })
            .collect();
        // the binding re-samples across traces
        assert!(values.windows(2).any(|pair| pair[0] != pair[1]));
    }

    #[test]
    fn evaluates_the_bindings_of_an_each_once_per_instance() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(turn:task{name: "turn"} {input: turn.local.r, output: turn.local.r, local: {r: range (0 , 1000000)}});
(t:agent {input: null, output: null});

(t_root)=|:each{items: 0..2}|=>[-|:calls|->(turn)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 3).unwrap();

        let turns = &plan.events[1..];
        assert_eq!(turns.len(), 3);
        let mut values = Vec::new();
        for event in turns {
            let input = event.fields.input.clone().unwrap();
            assert_eq!(Some(&input), event.fields.output.as_ref());
            values.push(input);
        }
        // the binding re-samples across iterations
        assert!(values.windows(2).any(|pair| pair[0] != pair[1]));
    }

    #[test]
    fn sums_span_bindings_exactly() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(Chat_Completion:llm{name: "Chat Completion"} {metrics: {prompt_tokens: Chat_Completion.local.pt, completion_tokens: Chat_Completion.local.ct, tokens: Chat_Completion.local.pt + Chat_Completion.local.ct}, local: {pt: round(lognormal(600, 0.4)), ct: round(lognormal(90, 0.7))}});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root)-|:calls|->(Chat_Completion);"#,
        )
        .unwrap();
        let plan = plan(model, 5, 11).unwrap();

        let llms = plan.events.iter().filter(|event| matches!(event.kind, EventKind::Llm));
        for event in llms {
            let metrics = event.fields.metrics.as_ref().unwrap();
            let pt = metrics["prompt_tokens"].as_i64().unwrap();
            let ct = metrics["completion_tokens"].as_i64().unwrap();
            assert_eq!(metrics["tokens"].as_i64().unwrap(), pt + ct);
        }
    }

    #[test]
    fn interpolates_bindings_consistently_with_value_references() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input, metadata: {model: t_root.local.m}, local: {m: choice("gpt-4o", "gpt-4o-mini")}});
(t:agent {input: "model: ${t_root.local.m}", output: null});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 6, 5).unwrap();

        for event in plan.events.iter() {
            let name = event.fields.metadata.as_ref().unwrap()["model"].as_str().unwrap().to_owned();
            assert_eq!(event.fields.input, Some(JsonValue::from(format!("model: {name}"))));
        }
    }

    #[test]
    fn a_branch_not_taken_leaves_nothing_for_the_other_to_read() {
        let model = compile(
            r#"(t_root:task{name: "t"} {local: {branch_0_selection: range(0, 1)}, input: t.input});
(a:task{name: "a"} {input: a.local.c, output: a.local.c, local: {c: range (0 , 1000000)}});
(b:task{name: "b"} {input: a.local.c, output: a.local.c});
(t:agent {input: null, output: null});

(t_root)=|:inclusive|=>[-|:calls{guard: t_root.local.branch_0_selection == 0}|->(a), -|:calls{guard: t_root.local.branch_0_selection == 1}|->(b)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 5, 13).unwrap();

        // a step that did not run has no values, so the other branch reads nothing
        let mut names = std::collections::BTreeSet::new();
        for event in plan.events.iter().filter(|event| event.parent.is_some()) {
            assert_eq!(event.fields.input, event.fields.output);
            let input = event.fields.input.as_ref().unwrap();
            match event.name.as_str() {
                "a" => assert!(input.as_i64().is_some()),
                _ => assert_eq!(input, &JsonValue::Null),
            }
            names.insert(event.name.clone());
        }
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn evaluates_maybe_bindings_only_on_inclusion() {
        let model = compile(
            r#"(t_root:task{name: "t"} {local: {branch_0_selection: chance(0.5)}, input: t.input});
(escalation:task{name: "escalation"} {input: escalation.local.e, local: {e: range (0 , 1000000)}});
(t:agent {input: null, output: null});

(t_root)=|:inclusive|=>[-|:calls{guard: t_root.local.branch_0_selection}|->(escalation)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 32, 17).unwrap();

        let included = plan.events.iter().filter(|event| event.parent.is_some()).count();
        assert!((1..32).contains(&included), "expected a mix of inclusions, got {included}");
    }

    #[test]
    fn threads_referenced_values_across_spans() {
        let model = compile(
            r#"(t_root:task{name: "t"} {output: chat.output.content, metadata: {echoed: "${chat.output.content}"}, input: t.input});
(plan:task{name: "plan"} {output: "planned"});
(chat:llm{name: "chat"} {input: [{role: "user", content: plan.output}], output: {role: "assistant", content: choice("alpha", "beta")}});
(t:agent {input: null, output: t_root.output});
(t)-|:control|->(t_root)-|:calls|->(plan)-|:control|->(chat);"#,
        )
        .unwrap();
        let plan = plan(model, 4, 11).unwrap();

        for range in plan.traces.iter() {
            let trace = &plan.events[range.start];
            let llm = &plan.events[range.start + 2];
            let content = &llm.fields.output.as_ref().unwrap()["content"];

            // the sampled content flows to the trace output and its template
            assert_eq!(trace.fields.output.as_ref().unwrap(), content);
            let echoed = &trace.fields.metadata.as_ref().unwrap()["echoed"];
            assert_eq!(echoed, content);

            // and the task output flows into the llm input
            let input = llm.fields.input.as_ref().unwrap();
            assert_eq!(input[0]["content"], JsonValue::String("planned".to_owned()));
        }
    }

    #[test]
    fn sums_sibling_metric_keys_exactly() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(chat:llm{name: "chat"} {output: "brief answer", metrics: {prompt_tokens: round(lognormal(600, 0.4)), completion_tokens: round(lognormal(90, 0.7)), tokens: self.metrics.prompt_tokens + self.metrics.completion_tokens, exact: tokens(self.output)}});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root)-|:calls|->(chat);"#,
        )
        .unwrap();
        let plan = plan(model, 3, 5).unwrap();

        for range in plan.traces.iter() {
            let metrics = plan.events[range.start + 1].fields.metrics.as_ref().unwrap();
            let total = metrics["prompt_tokens"].as_i64().unwrap() + metrics["completion_tokens"].as_i64().unwrap();
            assert_eq!(metrics["tokens"].as_i64().unwrap(), total);
            assert!(metrics["exact"].as_i64().unwrap() > 0);
        }
    }

    #[test]
    fn correlates_same_iteration_references_inside_repeats() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(gen:llm{name: "gen"} {output: choice ("a" , "b" , "c")});
(use:tool{name: "use"} {input: gen.output});
(t:agent {input: null, output: null});

(t_root)=|:each{items: 0..3}|=>[-|:calls|->(gen), -|:calls|->(use)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 2, 23).unwrap();

        let mut distinct = std::collections::HashSet::new();
        for range in plan.traces.iter() {
            // events: trace, then (llm, tool) pairs per iteration
            for pair in plan.events[range.start + 1..range.end].chunks(2) {
                let output = pair[0].fields.output.as_ref().unwrap();
                let input = pair[1].fields.input.as_ref().unwrap();
                assert_eq!(input, output, "each iteration's tool reads its own llm");
                distinct.insert(output.as_str().unwrap().to_owned());
            }
        }
        assert!(distinct.len() > 1, "iterations draw independently");
    }

    #[test]
    fn draws_a_referenced_field_once() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(roll:task{name: "roll"} {output: range(0, 1000000)});
(a:task{name: "a"} {input: roll.output});
(b:task{name: "b"} {input: roll.output});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root)-|:calls|->(roll)-|:control|->(a)-|:control|->(b);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 3).unwrap();

        let rolled = plan.events[1].fields.output.as_ref().unwrap();
        assert_eq!(plan.events[2].fields.input.as_ref().unwrap(), rolled);
        assert_eq!(plan.events[3].fields.input.as_ref().unwrap(), rolled);
    }

    #[test]
    fn accumulates_history_across_iterations() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(chat:llm{name: "chat"} {input: [{role: "user", content: t_root.input} , ... context.history.chat], output: {role: "assistant", content: "reply ${context.index}"}});
(t:agent {input: "q", output: null});

(t_root)=|"rounds":each{items: 0..2}|=>[-|:calls|->(chat)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 7).unwrap();

        // iteration i replays the user turn plus i earlier assistant turns
        for (round, event) in plan.events[1..].iter().enumerate() {
            let input = event.fields.input.as_ref().unwrap().as_array().unwrap();
            assert_eq!(input.len(), 1 + round);
            for (earlier, message) in input[1..].iter().enumerate() {
                assert_eq!(message["output"]["content"], JsonValue::String(format!("reply {earlier}")));
            }
        }
    }

    #[test]
    fn reads_previous_iterations_with_guards() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(step:task{name: "step"} {output: range (0 , 1000), input: context.index > 0 ? context.history.step[context.index - 1].output : - 1});
(t:agent {input: null, output: null});

(t_root)=|"r":each{items: 0..2}|=>[-|:calls|->(step)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 1, 13).unwrap();

        assert_eq!(plan.events[1].fields.input.as_ref().unwrap().as_i64().unwrap(), -1);
        for pair in plan.events[1..].windows(2) {
            assert_eq!(pair[1].fields.input, pair[0].fields.output);
        }
    }

    #[test]
    fn fails_generation_on_out_of_range_iterations() {
        let model = compile(
            r#"(t_root:task{name: "t"} {input: t.input});
(step:task{name: "step"} {input: context.history.step[context.index + 2].output, output: 1});
(t:agent {input: null, output: null});

(t_root)=|"r":each{items: 0..1}|=>[-|:calls|->(step)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let error = plan(model, 1, 0).unwrap_err();
        assert_eq!(error.to_string(), "array index is out of bounds");
    }

    #[test]
    fn filters_authored_splits_and_instance_groups_by_name() {
        let source = r#"
(a:agent {input: null, output: null});
(root:task {input: a.input});
(a)-|:control|->(root);
(root)=|copies:each{items: 0..1}|=>[-|:calls|->(copied:tool)];
(root)=|both:parallel|=>[-|:calls|->(lookup:tool), -|:calls|->(audit:tool)];
"#;
        for (filter, names) in [
            (
                r#"part.kind != "instances" || part.name != "copies""#,
                vec!["root", "lookup", "audit"],
            ),
            (
                r#"part.kind != "split" || part.name != "both""#,
                vec!["root", "copied", "copied"],
            ),
        ] {
            let plan = plan_with_filter(compile(source).unwrap(), 1, 0, &filter.parse().unwrap()).unwrap();
            assert_eq!(plan.events.iter().map(|event| event.name.as_str()).collect::<Vec<_>>(), names);
        }
    }

    #[test]
    fn reports_branch_outcomes_and_nulls() {
        let model = compile(
            r#"(t_root:task{name: "t"} {local: {branch_1_selection: chance(0.5), branch_0_selection: range(0, 1)}, metadata: {picked: t_root.local.branch_0_selection, resolved: resolved.output != null, retried: t_root.local.branch_1_selection}, input: t.input});
(resolved:task{name: "resolved"} {output: "ok"});
(escalated:task{name: "escalated"} {output: "paged"});
(again:task{name: "again"} {output: 1});
(t:agent {input: null, output: null});

(t_root)=|"outcome":inclusive|=>[-|:calls{guard: t_root.local.branch_0_selection == 0}|->(resolved), -|:calls{guard: t_root.local.branch_0_selection == 1}|->(escalated)];
(t_root)=|"retry":inclusive|=>[-|:calls{guard: t_root.local.branch_1_selection}|->(again)];
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let plan = plan(model, 16, 29).unwrap();

        let mut picks = std::collections::HashSet::new();
        let mut retries = std::collections::HashSet::new();
        for range in plan.traces.iter() {
            let trace = &plan.events[range.start];
            let metadata = trace.fields.metadata.as_ref().unwrap();
            let picked = metadata["picked"].as_i64().unwrap();
            picks.insert(picked);
            retries.insert(metadata["retried"].as_bool().unwrap());

            // the null probe agrees with the recorded pick
            assert_eq!(metadata["resolved"].as_bool().unwrap(), picked == 0);

            // the picked branch's span is the one that emitted
            let branch = &plan.events[range.start + 1];
            let expected = if picked == 0 { "resolved" } else { "escalated" };
            assert_eq!(branch.name, expected);
        }
        assert_eq!(picks.len(), 2, "both branches occur across traces");
        assert_eq!(retries.len(), 2, "both maybe outcomes occur across traces");
    }

    #[test]
    fn keeps_unrelated_draws_stable_across_edits() {
        // path-addressed rngs: editing one field must not reshuffle another's draws
        let before = compile(
            r#"(t_root:task{name: "t"} {input: t.input, output: "x"});
(t:agent {input: range(0, 1000000), output: t_root.output});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();
        let after = compile(
            r#"(t_root:task{name: "t"} {input: t.input, output: "y ${context.trace_index}"});
(t:agent {input: range(0, 1000000), output: t_root.output});
(t)-|:control|->(t_root);"#,
        )
        .unwrap();

        let before = plan(before, 5, 99).unwrap();
        let after = plan(after, 5, 99).unwrap();

        for (before, after) in before.events.iter().zip(after.events.iter()) {
            assert_eq!(before.fields.input, after.fields.input);
        }
    }
}
