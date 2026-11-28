//! Braintrust's side of a run of the language's walk.
//!
//! [`Mocking`] is the environment a run asks for what the model does not say: every
//! draw, every provider function, and the context keys Braintrust supplies. It is
//! not in use by data generation yet. The tests here hold it to what the evaluator
//! in [`crate::mocking::data`] produces for the same agents.

use crate::mocking::data::{AttachmentFormat, Value as Json};
use crate::mocking::{EvaluateError, Evaluation, Function};
use crate::providers::Supplied;
use bts_lang::walking::{Answer, Datum, Draw, Environment, Part, Plan, Position};
use bts_lang::{BindingId, ElementId, Model, NodeId, Range, Value};
use rand::{Rng, SeedableRng};
use rand_distr::{Beta, Exp, LogNormal, Normal, Pareto, Poisson};
use rand_xoshiro::Xoshiro256PlusPlus;
use std::collections::HashMap;

/// The environment of one Braintrust mocking run over one agent's plan.
///
/// The run index is the trace index.
pub struct Mocking<'a> {
    model: &'a Model,
    functions: &'a [Function],
    supplied: &'a Supplied,
    format: &'a dyn AttachmentFormat,
    seed: u64,
    // for each step, the step it runs inside
    holders: HashMap<NodeId, NodeId>,
}

// stable fnv-1a, so a seed means the same draws on every toolchain
const FNV_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(hash: u64, value: u64) -> u64 {
    (value.to_le_bytes().iter()).fold(hash, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME))
}

impl<'a> Mocking<'a> {
    /// The environment for runs of one plan of a model.
    pub fn new(
        model: &'a Model,
        plan: &Plan,
        functions: &'a [Function],
        supplied: &'a Supplied,
        format: &'a dyn AttachmentFormat,
        seed: u64,
    ) -> Self {
        fn gather(parts: &[Part], holder: Option<NodeId>, holders: &mut HashMap<NodeId, NodeId>) {
            for part in parts {
                match part {
                    Part::Step(step) => {
                        let ElementId::Node(node) = step.element else { continue };
                        if let Some(holder) = holder {
                            holders.insert(node, holder);
                        }
                        if let Some(inside) = &step.inside {
                            gather(&inside.parts, Some(node), holders);
                        }
                    }
                    Part::Scope(scope) => gather(&scope.parts, holder, holders),
                    Part::Choice(choice) => {
                        for branch in &choice.branches {
                            gather(&branch.parts, holder, holders);
                        }
                    }
                    Part::Repeat(repeat) => gather(&repeat.parts, holder, holders),
                    Part::Gate(gate) => gather(&gate.parts, holder, holders),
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
            format,
            seed,
            holders,
        }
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

    fn field(&self, node: NodeId, name: &str) -> Option<BindingId> {
        (self.model.nodes[node.0].fields.iter().copied()).find(|id| self.model.bindings[id.0].path == [name])
    }
}

fn finite(value: f64) -> Result<Datum, String> {
    if value.is_finite() {
        Ok(Datum::Float(value))
    } else {
        Err("expression result overflowed or is not finite".to_owned())
    }
}

/// A run value as the JSON the mocking consumers carry.
pub fn json(value: &Datum) -> Json {
    match value {
        Datum::Null => Json::Null,
        Datum::Bool(value) => Json::Bool(*value),
        Datum::Int(value) => Json::Number((*value).into()),
        Datum::Float(value) => serde_json::Number::from_f64(*value).map_or(Json::Null, Json::Number),
        Datum::Str(value) => Json::String(value.clone()),
        Datum::Array(values) => Json::Array(values.iter().map(json).collect()),
        Datum::Object(entries) => Json::Object(entries.iter().map(|(key, value)| (key.clone(), json(value))).collect()),
    }
}

// JSON as a run value. An attachment has no form in a run yet.
fn datum(value: &Json) -> Result<Datum, String> {
    Ok(match value {
        Json::Null => Datum::Null,
        Json::Bool(value) => Datum::Bool(*value),
        Json::Number(number) => match number.as_i64() {
            Some(value) => Datum::Int(value),
            None => Datum::Float(number.as_f64().unwrap_or_default()),
        },
        Json::String(value) => Datum::Str(value.clone()),
        Json::Array(values) => Datum::Array(values.iter().map(datum).collect::<Result<_, _>>()?),
        Json::Object(entries) => Datum::Object(
            (entries.iter())
                .map(|(key, value)| Ok((key.clone(), datum(value)?)))
                .collect::<Result<_, String>>()?,
        ),
        Json::Attachment(_) => return Err("an attachment is not carried by a run yet".to_owned()),
    })
}

impl Environment for Mocking<'_> {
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
            _ => return Err("a draw Braintrust mocking does not know".to_owned()),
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
            format: self.format,
            seed: self.seed,
            trace_index: at.run,
        };
        match evaluate(&args, &mut evaluation) {
            Ok(value) => datum(&value),
            Err(EvaluateError::Shape) => Err("referenced value has the wrong shape for this position".to_owned()),
            Err(EvaluateError::UnsupportedAttachment) => Err("the selected format does not support attachments".to_owned()),
            Err(EvaluateError::Invalid(detail)) => Err(detail.into_owned()),
        }
    }

    fn context(&self, at: &Position, owner: ElementId, key: &str) -> Option<Answer> {
        if key == "trace_index" {
            return Some(Answer::Is(Datum::Int(at.run as i64)));
        }
        let ElementId::Node(node) = owner else { return None };
        // a contributor that walks the node says what the key holds
        if let Some(value) = self.supplied.value(node, key) {
            return Some(Answer::Reads(value.clone()));
        }
        // a scorer reads the span it runs inside
        if matches!(key, "input" | "output" | "expected" | "metadata")
            && self.model.derives(&self.model.nodes[node.0].kind, "scorer")
        {
            let parent = self.holders.get(&node)?;
            return Some(match self.field(*parent, key) {
                Some(binding) => Answer::Reads(Value::BindingRef(binding, self.model.bindings[binding.0].range)),
                None => Answer::Is(Datum::Null),
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mocking::data::{self, Distribution, EventKind};
    use crate::providers::braintrust::Bundle;
    use crate::providers::{Contributor, Provider, With, world};
    use bts_lang::semantics::{Source, compile_module_with_provider};
    use bts_lang::walking::{Occurred, run, unfold};
    use std::cell::Cell;
    use std::time::{Duration, UNIX_EPOCH};

    const SELECTED: With<Bundle, world::Bundle> = With(Bundle, world::Bundle);

    // counts the draws and provider calls of a run, which the two sides seed in different ways
    struct Counting<'a>(Mocking<'a>, Cell<usize>);

    impl Environment for Counting<'_> {
        fn draw(&self, at: &Position, draw: Draw<'_>) -> Result<Datum, String> {
            self.1.set(self.1.get() + 1);
            self.0.draw(at, draw)
        }

        fn call(&self, at: &Position, function: &str, args: &[Datum]) -> Result<Datum, String> {
            self.0.call(at, function, args)
        }

        fn context(&self, at: &Position, owner: ElementId, key: &str) -> Option<Answer> {
            self.0.context(at, owner, key)
        }
    }

    #[derive(Default, Debug)]
    struct Tally {
        agreed: Vec<String>,
        drew: Vec<String>,
        failed: Vec<String>,
        differed: Vec<String>,
    }

    // runs every agent of a source both ways and sorts each trace by how the two compare
    fn compare(name: &str, text: &str, tally: &mut Tally) {
        let model = compile_module_with_provider(Source { name: "input.bt", text }, &SELECTED.schema(), false)
            .unwrap_or_else(|errors| panic!("{name}: {errors:#?}"));
        let Ok(lowered) = SELECTED.lower(&model, SELECTED.functions()) else {
            return;
        };
        if lowered.traces.is_empty() {
            return;
        }
        let supplied = world::Bundle.supply(&model).unwrap();
        let seed = 42;
        let batch = data::generate(
            lowered.clone(),
            lowered.traces.len(),
            Duration::from_secs(60),
            Distribution::Linear,
            UNIX_EPOCH + Duration::from_secs(3600),
            seed,
            &(),
        );
        let Ok(batch) = batch else { return };
        // the events of each trace, in the order the traces are declared
        let mut roots: Vec<&str> = Vec::new();
        for event in batch.events.iter() {
            if !roots.contains(&event.root_span_id.as_str()) {
                roots.push(&event.root_span_id);
            }
        }
        for (index, trace) in lowered.traces.iter().enumerate() {
            let label = format!("{name}#{}", trace.name);
            let agent = (0..model.nodes.len()).map(NodeId).find_map(|node| {
                let plan = unfold(&model, ElementId::Node(node)).ok()?;
                let entry = match plan.root.parts.as_slice() {
                    [Part::Step(entry)] => entry.element,
                    _ => return None,
                };
                (model.derives(&model.nodes[node.0].kind, "agent") && entry == ElementId::Node(NodeId(trace.node.0 as usize)))
                    .then_some(plan)
            });
            let Some(plan) = agent else {
                tally.differed.push(format!("{label}: no plan"));
                continue;
            };
            let environment = Counting(
                Mocking::new(&model, &plan, SELECTED.functions(), &supplied, &(), seed),
                Cell::new(0),
            );
            let outcome = run(&model, &plan, &environment, index);
            if let Some(failure) = outcome.failures.first() {
                tally.failed.push(format!("{label}: {failure} ({:?})", failure.kind));
                continue;
            }
            if environment.1.get() > 0 {
                tally.drew.push(label);
                continue;
            }
            let expected: Vec<_> = (batch.events.iter())
                .filter(|event| event.root_span_id == roots[index] && event.kind != EventKind::Scorer)
                .map(|event| {
                    let field = |value: &Option<Json>| value.as_ref().map(|value| value.project(&()).unwrap());
                    (field(&event.input), field(&event.output))
                })
                .collect();
            let found: Vec<_> = (outcome.steps())
                .filter_map(|(occurrence, step)| {
                    let Occurred::Step {
                        element: ElementId::Node(node),
                        ..
                    } = step.what
                    else {
                        return None;
                    };
                    let kind = &model.nodes[node.0].kind;
                    if !model.derives(kind, "span") || model.derives(kind, "scorer") {
                        return None;
                    }
                    let field = |name: &str| (outcome.yielded(occurrence, name)).map(|value| json(value).project(&()).unwrap());
                    Some((field("input"), field("output")))
                })
                .collect();
            if expected == found {
                tally.agreed.push(label);
            } else {
                let first = (expected.iter().zip(&found)).position(|(expected, found)| expected != found);
                tally.differed.push(format!(
                    "{label}: {} spans against {}, first difference at {first:?}: {:?} against {:?}",
                    expected.len(),
                    found.len(),
                    first.map(|at| &expected[at]),
                    first.map(|at| &found[at]),
                ));
            }
        }
    }

    #[test]
    fn a_run_yields_what_the_evaluator_produces_for_every_example_that_draws_nothing() {
        let mut tally = Tally::default();
        for directory in ["/../../examples", "/tests/fixtures"] {
            let directory = format!("{}{directory}", env!("CARGO_MANIFEST_DIR"));
            let mut paths: Vec<_> = (std::fs::read_dir(directory).unwrap())
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|extension| extension == "bt"))
                .collect();
            paths.sort();
            for path in paths {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                compare(&name, &std::fs::read_to_string(&path).unwrap(), &mut tally);
            }
        }
        eprintln!("{tally:#?}");
        assert_eq!(tally.differed, Vec::<String>::new());
        assert!(!tally.agreed.is_empty());
    }
}
