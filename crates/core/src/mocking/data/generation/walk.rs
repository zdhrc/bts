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
        }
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
        let span = time::span(|key| {
            let (_, value) = stated.iter().find(|(name, _)| name == key)?;
            Some(match value {
                Datum::Str(text) => time::Stated::Text(text),
                value => value.number().map_or(time::Stated::Other, time::Stated::Number),
            })
        })?;
        match span {
            time::Span::Fixed(seconds) => Ok(seconds),
            time::Span::Rate(pace) => (self.draw(at, Draw::Exponential { mean: 1.0 / pace })?.number())
                .ok_or_else(|| "a time is a number of seconds".to_owned()),
        }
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
