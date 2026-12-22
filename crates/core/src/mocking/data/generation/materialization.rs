//! Places generated traces in time: the window, the rate over it and how long each event takes.
use super::super::{Event, EventBatch, EventKind, Value as JsonValue};
use super::output::{Began, EventFields, EventPlan, EventRef, Mark, Moment, Plan, Reads};
use bts_lang::syntax::{BinOp, Expr, ExprKind, UnaryOp, parse_expression};
use rand::{Rng, RngCore, SeedableRng};
use rand_xoshiro::Xoshiro256PlusPlus;
use std::collections::BTreeMap as JsonMap;
use std::fmt;
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const EVENT_SLOT: Duration = Duration::from_millis(100);

/// How traces arrive across the window.
#[derive(Debug, Clone)]
pub enum Distribution {
    /// Evenly spaced. With a system the last trace starts at the window end.
    Even,
    /// Drawn in proportion to a rate over the clock, so busy stretches get more traces and quiet ones get gaps.
    Rate(Rate),
    /// Explicit instants from a timed graph and optional invocation inputs.
    Scheduled {
        events: Vec<(Duration, Option<serde_json::Value>)>,
        seed: u64,
    },
}

impl FromStr for Distribution {
    type Err = RateError;

    fn from_str(source: &str) -> Result<Self, Self::Err> {
        source.parse().map(Self::Rate)
    }
}

/// How busy things are at a moment: an expression over the clock, or the name of a preset.
///
/// The expression reads `hour` (0 up to 24, with a fraction), `weekday` (0 for Monday to 6 for Sunday),
/// `day` (days since the window started, with a fraction), `t` (0 to 1 across the window) and `pi`.
/// The clock is UTC. Only the shape of the rate matters, since the number of traces is given.
#[derive(Debug, Clone)]
pub struct Rate(RateExpr);

/// The names a rate may be given in place of an expression, each with the expression it stands for.
pub const RATE_PRESETS: [(&str, &str); 4] = [
    ("uniform", "1"),
    ("daily", "1 + 0.8 * cos(2 * pi * hour / 24 - 7 * pi / 6)"),
    ("weekly", "weekday < 5 ? 1 : 0.3"),
    ("business", "weekday < 5 ? hour >= 9 && hour < 17 ? 1 : 0.15 : 0.05"),
];

#[derive(Debug, Clone)]
enum RateExpr {
    Num(f64),
    Hour,
    Weekday,
    Day,
    T,
    Neg(Box<RateExpr>),
    Not(Box<RateExpr>),
    Binary(BinOp, Box<RateExpr>, Box<RateExpr>),
    Cond(Box<RateExpr>, Box<RateExpr>, Box<RateExpr>),
    Call(RateCall, Vec<RateExpr>),
}

#[derive(Debug, Clone, Copy)]
enum RateCall {
    Sin,
    Cos,
    Abs,
    Floor,
    Ceil,
    Round,
    Min,
    Max,
    Clamp,
}

// the clock at one moment of the window
struct Clock {
    hour: f64,
    weekday: f64,
    day: f64,
    t: f64,
}

/// A rate that is not a preset and could not be read as an expression over the clock.
#[derive(Debug, Clone)]
pub struct RateError {
    what: String,
}

impl fmt::Display for RateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.what)
    }
}

impl std::error::Error for RateError {}

impl FromStr for Rate {
    type Err = RateError;

    fn from_str(source: &str) -> Result<Self, Self::Err> {
        let source = match RATE_PRESETS.iter().find(|(name, _)| *name == source.trim()) {
            Some((_, expression)) => expression,
            None => source,
        };
        let expr = parse_expression(source).map_err(|diags| RateError {
            what: diags.iter().map(|diag| diag.what.as_str()).collect::<Vec<_>>().join("\n"),
        })?;
        RateExpr::compile(expr).map(Self).map_err(|what| RateError { what })
    }
}

impl RateExpr {
    fn compile(expr: Expr) -> Result<Self, String> {
        let boxed = |expr: Expr| Self::compile(expr).map(Box::new);
        match expr.kind {
            ExprKind::Num(number) => (number.parse().map(Self::Num)).map_err(|_| format!("`{number}` is not a number")),
            ExprKind::Bool(value) => Ok(Self::Num(f64::from(u8::from(value)))),
            ExprKind::Ref { path } => match path.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                ["hour"] => Ok(Self::Hour),
                ["weekday"] => Ok(Self::Weekday),
                ["day"] => Ok(Self::Day),
                ["t"] => Ok(Self::T),
                ["pi"] => Ok(Self::Num(std::f64::consts::PI)),
                _ => Err(format!(
                    "unknown name `{}`, a rate reads hour, weekday, day, t and pi",
                    path.join(".")
                )),
            },
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => boxed(*operand).map(Self::Neg),
            ExprKind::Unary {
                op: UnaryOp::Not,
                operand,
            } => boxed(*operand).map(Self::Not),
            ExprKind::Binary { op: BinOp::Interval, .. } => Err("a rate is a number, not an interval".to_owned()),
            ExprKind::Binary { op, lhs, rhs } => Ok(Self::Binary(op, boxed(*lhs)?, boxed(*rhs)?)),
            ExprKind::Cond { cond, then, otherwise } => Ok(Self::Cond(boxed(*cond)?, boxed(*then)?, boxed(*otherwise)?)),
            ExprKind::Func { name, args } => {
                let (call, arity) = match name.as_str() {
                    "sin" => (RateCall::Sin, 1),
                    "cos" => (RateCall::Cos, 1),
                    "abs" => (RateCall::Abs, 1),
                    "floor" => (RateCall::Floor, 1),
                    "ceil" => (RateCall::Ceil, 1),
                    "round" => (RateCall::Round, 1),
                    "min" => (RateCall::Min, 2),
                    "max" => (RateCall::Max, 2),
                    "clamp" => (RateCall::Clamp, 3),
                    _ => {
                        return Err(format!(
                            "unknown function `{name}`, a rate calls sin, cos, abs, floor, ceil, round, min, max and clamp"
                        ));
                    }
                };
                if args.len() != arity {
                    return Err(format!(
                        "`{name}` takes {arity} argument{}",
                        if arity == 1 { "" } else { "s" }
                    ));
                }
                Ok(Self::Call(
                    call,
                    args.into_iter().map(Self::compile).collect::<Result<_, _>>()?,
                ))
            }
            ExprKind::GraphRef { .. } => Err("parentheses name a vertex, group an expression with `${ }`".to_owned()),
            _ => Err("a rate is a number worked out from hour, weekday, day, t and pi".to_owned()),
        }
    }

    // a comparison is 1 when it holds and 0 when it does not, so it can be a rate by itself
    fn at(&self, clock: &Clock) -> f64 {
        let truth = |value: bool| f64::from(u8::from(value));
        match self {
            Self::Num(value) => *value,
            Self::Hour => clock.hour,
            Self::Weekday => clock.weekday,
            Self::Day => clock.day,
            Self::T => clock.t,
            Self::Neg(operand) => -operand.at(clock),
            Self::Not(operand) => truth(operand.at(clock) == 0.0),
            Self::Binary(op, lhs, rhs) => {
                let (left, right) = (lhs.at(clock), || rhs.at(clock));
                match op {
                    BinOp::Add => left + right(),
                    BinOp::Sub => left - right(),
                    BinOp::Mul => left * right(),
                    BinOp::Div => left / right(),
                    BinOp::Rem => left % right(),
                    BinOp::Eq => truth(left == right()),
                    BinOp::Ne => truth(left != right()),
                    BinOp::Lt => truth(left < right()),
                    BinOp::Le => truth(left <= right()),
                    BinOp::Gt => truth(left > right()),
                    BinOp::Ge => truth(left >= right()),
                    BinOp::And => truth(left != 0.0 && right() != 0.0),
                    BinOp::Or => truth(left != 0.0 || right() != 0.0),
                    BinOp::Interval => unreachable!("an interval is refused when the rate is read"),
                }
            }
            Self::Cond(cond, then, otherwise) => match cond.at(clock) != 0.0 {
                true => then.at(clock),
                false => otherwise.at(clock),
            },
            Self::Call(call, args) => {
                let arg = |index: usize| args[index].at(clock);
                match call {
                    RateCall::Sin => arg(0).sin(),
                    RateCall::Cos => arg(0).cos(),
                    RateCall::Abs => arg(0).abs(),
                    RateCall::Floor => arg(0).floor(),
                    RateCall::Ceil => arg(0).ceil(),
                    RateCall::Round => arg(0).round(),
                    RateCall::Min => arg(0).min(arg(1)),
                    RateCall::Max => arg(0).max(arg(1)),
                    RateCall::Clamp => arg(0).max(arg(1)).min(arg(2)),
                }
            }
        }
    }
}

impl Rate {
    // Where each of `count` traces starts, as a share of `available`, in time order.
    // The arrivals are those of a Poisson process with this rate, given how many there are:
    // each is drawn on its own with a density in proportion to the rate, and then they are put in order.
    fn positions(
        &self,
        count: usize,
        window_start: SystemTime,
        over: Duration,
        available: Duration,
        seed: u64,
    ) -> Option<Vec<f64>> {
        let opened = window_start.duration_since(UNIX_EPOCH).ok()?.as_secs_f64();
        let (over, available) = (over.as_secs_f64(), available.as_secs_f64());
        // the rate is read once for every five minutes or less, and is taken to be level in between
        let cells = ((available / 300.0).ceil() as usize).clamp(256, 200_000);
        let mut cumulative = Vec::with_capacity(cells);
        let mut total = 0.0;
        for cell in 0..cells {
            let elapsed = available * (cell as f64 + 0.5) / cells as f64;
            let seconds = opened + elapsed;
            let rate = self.0.at(&Clock {
                hour: seconds.rem_euclid(86_400.0) / 3_600.0,
                // the first day of 1970 was a Thursday
                weekday: ((seconds / 86_400.0).floor() + 3.0).rem_euclid(7.0),
                day: elapsed / 86_400.0,
                t: if over > 0.0 { elapsed / over } else { 0.0 },
            });
            if !rate.is_finite() {
                return None;
            }
            total += rate.max(0.0);
            cumulative.push(total);
        }
        if total <= 0.0 || !total.is_finite() {
            return None;
        }
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed ^ 0x6172_7269_7661_6c73);
        let mut positions: Vec<f64> = (0..count)
            .map(|_| {
                let drawn = rng.random::<f64>() * total;
                let cell = cumulative.partition_point(|&reached| reached <= drawn).min(cells - 1);
                let before = if cell == 0 { 0.0 } else { cumulative[cell - 1] };
                let within = match cumulative[cell] - before {
                    width if width > 0.0 => (drawn - before) / width,
                    _ => 0.5,
                };
                ((cell as f64 + within) / cells as f64).clamp(0.0, 1.0)
            })
            .collect();
        positions.sort_by(f64::total_cmp);
        Some(positions)
    }
}

struct Materializer {
    plan: Plan,
    span_ids: Box<[String]>,
    row_ids: Box<[String]>,
    // per-event offsets from the trace anchor, from the duration layout
    starts: Box<[Duration]>,
    ends: Box<[Duration]>,
    anchors: Box<[SystemTime]>,
    // when each span has run what is inside it, which is its start for a span with nothing inside
    worked: Box<[Duration]>,
    // each time a composition that keeps a clock started: its trace, the composition, and when, from the trace anchor
    epochs: Box<[(EventRef, bts_lang::VertexId, Duration)]>,
}

impl Materializer {
    // anchors spread traces across the past window, leaving room for the longest trace to finish by now
    // with a seed, the ids of a trace follow from the seed, the name of its root span and where the trace
    // comes in the run, so the same run writes the same rows again and no other run does
    // each stream of arrivals is placed by its own distribution, and one distribution places a plan with no streams
    fn new(
        plan: Plan,
        over: Duration,
        distributions: &[&Distribution],
        now: SystemTime,
        seed: Option<u64>,
    ) -> Result<Self, Error> {
        let mut span_ids = Vec::with_capacity(plan.events.len());
        let mut row_ids = Vec::with_capacity(plan.events.len());
        for (index, trace) in plan.traces.iter().enumerate() {
            let mut rng = seed.map(|seed| {
                let name = plan.events[trace.start].name.bytes();
                let named = name.fold(seed ^ 0xcbf2_9ce4_8422_2325, |hash, byte| {
                    (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
                });
                Xoshiro256PlusPlus::seed_from_u64(named ^ (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
            });
            let mut id = || match &mut rng {
                Some(rng) => {
                    let mut bytes = [0u8; 16];
                    rng.fill_bytes(&mut bytes);
                    uuid::Builder::from_random_bytes(bytes).into_uuid().to_string()
                }
                None => Uuid::new_v4().to_string(),
            };
            for _ in trace.clone() {
                span_ids.push(id());
                row_ids.push(id());
            }
        }
        let span_ids: Box<[String]> = span_ids.into();
        let last_descendants = last_descendants(&plan.events);
        let mut starts = vec![Duration::ZERO; plan.events.len()];
        let mut ends = vec![Duration::ZERO; plan.events.len()];
        let places = places(&plan.events, &last_descendants, plan.arrivals.as_ref().map(|_| 0));
        for trace in plan.traces.iter() {
            layout(
                &plan.events,
                &last_descendants,
                &places,
                trace.start,
                Duration::ZERO,
                &mut starts,
                &mut ends,
            )?;
        }

        let overflow = || Error::new(ErrorKind::TimestampOutOfRange, EventRef(0));
        let mut worked = starts.clone();
        for (index, event) in plan.events.iter().enumerate() {
            if let Some(parent) = event.parent.filter(|_| event.kind != EventKind::Scorer) {
                let over = (ends[index].checked_add(pause(places[index], 2, 1, 8))).ok_or_else(overflow)?;
                worked[parent.0] = worked[parent.0].max(over);
            }
        }
        let epochs = (plan.epochs.iter())
            .map(|epoch| {
                let began = match &epoch.began {
                    Began::Span(event) => starts[event.0],
                    Began::Reached(None, moment) => reached(moment, Duration::ZERO, &places, &ends)?,
                    Began::Reached(Some(inside), moment) => {
                        let opened = starts[inside.0].checked_add(pause(places[inside.0], 0, 5, 45))?;
                        reached(moment, opened, &places, &ends)?
                    }
                };
                Some((epoch.trace, epoch.holder, began))
            })
            .collect::<Option<Box<[_]>>>()
            .ok_or_else(overflow)?;

        let window_start = now.checked_sub(over).ok_or_else(overflow)?;
        let offsets;
        let arrivals = match &plan.arrivals {
            Some(arrivals) => arrivals.as_ref(),
            None => {
                // no system clock, so fit the scorers too
                let longest = plan.traces.iter().map(|trace| ends[trace.start]).max().unwrap_or_default();
                let extent = if plan.scorer_postlude {
                    longest.checked_add(EVENT_SLOT).ok_or_else(overflow)?
                } else {
                    longest
                };
                let available = over
                    .checked_sub(extent)
                    .ok_or_else(|| Error::new(ErrorKind::WindowTooShort, EventRef(0)))?;
                let whole = [plan.traces.len()];
                let groups = if plan.groups.is_empty() { &whole[..] } else { &plan.groups };
                let when = When {
                    over,
                    now,
                    distributions: distributions.to_vec(),
                    seed: seed.unwrap_or_default(),
                };
                offsets = clocks(groups, &when, available).ok_or_else(|| Error::new(ErrorKind::EmptyRate, EventRef(0)))?;
                &offsets
            }
        };
        let mut anchors = Vec::with_capacity(plan.events.len());
        for (trace, offset) in plan.traces.iter().zip(arrivals) {
            let anchor = window_start
                .checked_add(*offset)
                .ok_or_else(|| Error::new(ErrorKind::TimestampOutOfRange, EventRef(trace.start)))?;
            anchors.extend(std::iter::repeat_n(anchor, trace.len()));
        }

        Ok(Self {
            plan,
            span_ids,
            row_ids: row_ids.into(),
            starts: starts.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
            anchors: anchors.into_boxed_slice(),
            worked: worked.into_boxed_slice(),
            epochs,
        })
    }

    // Fills in each read of a clock a value holds. The time is when the span it landed in takes the
    // field: when what runs inside it is over for what it gives back, and its start for the rest.
    // It is told as a timestamp, or as the seconds since the composition last started in the trace,
    // which is none before it has.
    fn fill(&self, value: &mut JsonValue, root: EventRef) -> Result<(), Error> {
        match value {
            JsonValue::Array(values) => values.iter_mut().try_for_each(|value| self.fill(value, root)),
            JsonValue::Object(entries) => entries.values_mut().try_for_each(|value| self.fill(value, root)),
            JsonValue::String(text) => {
                let Some(Mark { event, after, reads }) = Mark::read(text) else {
                    return Ok(());
                };
                let at = if after { self.worked[event.0] } else { self.starts[event.0] };
                *value = match reads {
                    Reads::Now => {
                        let time = self.timestamp(event, self.anchors[event.0], at)?;
                        let time = chrono::DateTime::<chrono::Utc>::from(time);
                        JsonValue::String(time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                    }
                    Reads::Elapsed(holder) => {
                        let since = match holder {
                            None => Duration::ZERO,
                            Some(holder) => (self.epochs.iter())
                                .filter(|(trace, kept, began)| *trace == root && *kept == holder && *began <= at)
                                .map(|(_, _, began)| *began)
                                .max()
                                .unwrap_or(at),
                        };
                        JsonValue::from((at - since).as_millis() as f64 / 1000.0)
                    }
                };
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn materialize(mut self) -> Result<EventBatch, Error> {
        let event_plans = std::mem::take(&mut self.plan.events);
        let mut row_ids = std::mem::take(&mut self.row_ids).into_vec();
        let events = event_plans
            .into_vec()
            .into_iter()
            .enumerate()
            .map(|(index, event)| {
                let event_ref = EventRef(index);
                let anchor = self.anchors[index];
                let start = self.timestamp(event_ref, anchor, self.starts[index])?;
                let end = self.timestamp(event_ref, anchor, self.ends[index])?;
                let EventFields {
                    mut input,
                    mut output,
                    mut expected,
                    mut error,
                    mut metadata,
                    metrics,
                    tags,
                } = event.fields;
                let mut metrics = metrics.unwrap_or_default();
                if event.timed {
                    (input.iter_mut().chain(&mut output).chain(&mut expected).chain(&mut error))
                        .chain(metadata.iter_mut().flat_map(|keys| keys.values_mut()))
                        .chain(metrics.values_mut())
                        .try_for_each(|value| self.fill(value, event.root))?;
                }
                if event.kind == EventKind::Llm {
                    model_usage(input.as_ref(), &mut metrics, event.duration);
                    input.iter_mut().chain(&mut output).for_each(chat);
                }
                for key in ["start", "end"] {
                    if metrics.contains_key(key) {
                        return Err(Error::new(ErrorKind::ReservedMetric(key), event_ref));
                    }
                }

                Ok(Event {
                    id: std::mem::take(&mut row_ids[index]),
                    span_id: self.resolve(event_ref).to_owned(),
                    root_span_id: self.resolve(event.root).to_owned(),
                    span_parents: event
                        .parent
                        .map(|parent| self.resolve(parent).to_owned())
                        .into_iter()
                        .collect(),
                    name: event.name,
                    kind: event.kind,
                    start,
                    end,
                    input,
                    output,
                    expected,
                    error,
                    metadata,
                    scores: event.scores,
                    metrics,
                    tags,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;

        Ok(EventBatch {
            events: events.into_boxed_slice(),
            trace_count: self.plan.traces.len(),
            attachments: std::mem::take(&mut self.plan.attachments),
        })
    }

    fn resolve(&self, event_ref: EventRef) -> &str {
        self.span_ids
            .get(event_ref.0)
            .expect("planner guarantees that event references are in bounds")
    }

    fn timestamp(&self, event: EventRef, anchor: SystemTime, offset: Duration) -> Result<SystemTime, Error> {
        let timestamp = anchor
            .checked_add(offset)
            .ok_or_else(|| Error::new(ErrorKind::TimestampOutOfRange, event))?;
        timestamp
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::new(ErrorKind::TimestampOutOfRange, event))?;
        Ok(timestamp)
    }
}

fn last_descendants(events: &[EventPlan]) -> Box<[usize]> {
    let mut last_descendants = (0..events.len()).collect::<Vec<_>>();

    for index in (0..events.len()).rev() {
        if let Some(parent) = events[index].parent {
            last_descendants[parent.0] = last_descendants[parent.0].max(last_descendants[index]);
        }
    }

    last_descendants.into_boxed_slice()
}

// application children run in order
// A model call reports its messages as a chat API takes them: whatever else a graph keeps on a message,
// such as what an action of a composition is called and who took it, stays in the graph. A generated
// agent's runtime reports them the same way.
fn chat(value: &mut JsonValue) {
    fn message(item: &mut JsonValue) {
        if let JsonValue::Object(fields) = item
            && fields.get("role").is_some_and(|role| role.as_str().is_some())
        {
            fields.retain(|key, _| ["role", "content", "name", "tool_calls", "tool_call_id"].contains(&key.as_str()));
        }
    }
    match value {
        JsonValue::Array(items) => items.iter_mut().for_each(message),
        other => message(other),
    }
}

// What a model call reports besides its counts, where the author wrote neither: how much of the prompt
// was read from a cache, and how long the first token took. The system messages a prompt opens with are
// the part a provider caches, so they take their share of the prompt by length. The first token takes
// most of a short reply and little of a long one. A generated agent's runtime works both out the same way.
fn model_usage(input: Option<&JsonValue>, metrics: &mut JsonMap<String, JsonValue>, duration: Option<Duration>) {
    let count = |metrics: &JsonMap<String, JsonValue>, key: &str| metrics.get(key).and_then(JsonValue::as_u64);
    if !metrics.contains_key("prompt_cached_tokens")
        && let Some(prompt) = count(metrics, "prompt_tokens")
    {
        let messages = input.and_then(JsonValue::as_array).map(Vec::as_slice).unwrap_or_default();
        let size = |message: &JsonValue| {
            message
                .get("content")
                .and_then(JsonValue::as_str)
                .map_or(0, |text| text.chars().count() as u64)
        };
        let lead: u64 = (messages.iter())
            .take_while(|message| message.get("role").and_then(JsonValue::as_str) == Some("system"))
            .map(size)
            .sum();
        let all: u64 = messages.iter().map(size).sum();
        let cached = if lead == 0 { 0 } else { prompt * lead / all };
        metrics.insert("prompt_cached_tokens".to_owned(), JsonValue::from(cached));
    }
    if !metrics.contains_key("time_to_first_token")
        && let Some(completion) = count(metrics, "completion_tokens")
        && let Some(duration) = duration
    {
        let share = (12.0 / (12.0 + completion as f64)).clamp(0.08, 0.9);
        let first = (duration.as_secs_f64() * share * 1000.0 + 0.5).floor() / 1000.0;
        metrics.insert("time_to_first_token".to_owned(), JsonValue::from(first));
    }
}

pub(super) fn elapsed(events: &[EventPlan], index: usize, began: &Began, end: &Moment) -> Result<Duration, Error> {
    let last = last_descendants(events);
    let places = places(events, &last, Some(index));
    let mut starts = vec![Duration::ZERO; events.len()];
    let mut ends = starts.clone();
    layout(events, &last, &places, 0, Duration::ZERO, &mut starts, &mut ends)?;
    let overflow = || Error::new(ErrorKind::TimestampOutOfRange, EventRef(0));
    let opened = |event: &EventRef| {
        starts[event.0]
            .checked_add(pause(places[event.0], 0, 5, 45))
            .ok_or_else(overflow)
    };
    let (start, base) = match began {
        Began::Span(event) => (starts[event.0], opened(event)?),
        Began::Reached(parent, moment) => {
            let base = parent.as_ref().map(opened).transpose()?.unwrap_or_default();
            (reached(moment, base, &places, &ends).ok_or_else(overflow)?, base)
        }
    };
    Ok(reached(end, base, &places, &ends).ok_or_else(overflow)?.saturating_sub(start))
}

// count joins and earlier siblings just like the trace does
pub(super) fn call_start(events: &[EventPlan], call: EventRef, index: usize) -> Result<Duration, Error> {
    let last = last_descendants(events);
    let places = places(events, &last, Some(index));
    let mut starts = vec![Duration::ZERO; events.len()];
    let mut ends = starts.clone();
    layout(events, &last, &places, 0, Duration::ZERO, &mut starts, &mut ends)?;
    Ok(starts[call.0])
}

// scorer children start after their parent ends and do not change its timing
fn layout(
    events: &[EventPlan],
    last_descendants: &[usize],
    places: &[u64],
    index: usize,
    offset: Duration,
    starts: &mut [Duration],
    ends: &mut [Duration],
) -> Result<(), Error> {
    let overflow = || Error::new(ErrorKind::TimestampOutOfRange, EventRef(index));

    starts[index] = offset;
    // a span does a little work of its own before its first child, between children and after the last
    let opened = offset.checked_add(pause(places[index], 0, 5, 45)).ok_or_else(overflow)?;
    let mut tail = offset;
    let mut scorers = Vec::new();
    let mut child = index + 1;
    while child <= last_descendants[index] {
        if events[child].kind == EventKind::Scorer {
            scorers.push(child);
        } else {
            let start = reached(&events[child].begins, opened, places, ends).ok_or_else(overflow)?;
            layout(events, last_descendants, places, child, start, starts, ends)?;
            // children can overlap, so the parent lasts through whichever ends last
            tail = tail.max((ends[child].checked_add(pause(places[child], 2, 1, 8))).ok_or_else(overflow)?);
        }
        child = last_descendants[child] + 1;
    }

    let own = events[index].duration.unwrap_or(EVENT_SLOT);
    ends[index] = tail.max(offset.checked_add(own).ok_or_else(overflow)?);
    for scorer in scorers {
        layout(events, last_descendants, places, scorer, ends[index], starts, ends)?;
    }
    Ok(())
}

// when a moment is reached, for the children of a span that opened at `opened`
fn reached(moment: &Moment, opened: Duration, places: &[u64], ends: &[Duration]) -> Option<Duration> {
    match moment {
        Moment::At(offset) => Some(*offset),
        Moment::Opened => Some(opened),
        Moment::Ended(event) => ends[event.0].checked_add(pause(places[event.0], 1, 1, 12)),
        Moment::Passed(count, moments) => {
            let mut times = (moments.iter())
                .map(|moment| reached(moment, opened, places, ends))
                .collect::<Option<Vec<_>>>()?;
            times.sort();
            times.get(count.checked_sub(1)?).copied()
        }
        Moment::Later(moment, after) => reached(moment, opened, places, ends)?.checked_add(*after),
    }
}

// where each span sits among the application spans of a run
// scorer spans and what is under them do not count, so leaving them out moves nothing else
fn places(events: &[EventPlan], last_descendants: &[usize], mut trace: Option<usize>) -> Vec<u64> {
    let mut places = Vec::with_capacity(events.len());
    let (mut place, mut scored_until) = (0, None);
    for (index, event) in events.iter().enumerate() {
        // plan order can differ from arrival order
        if event.parent.is_none()
            && let Some(index) = &mut trace
        {
            place = (*index as u64) << 32;
            *index += 1;
        }
        if scored_until.is_some_and(|last| index > last) {
            scored_until = None;
        }
        if scored_until.is_none() && event.kind == EventKind::Scorer {
            scored_until = Some(last_descendants[index]);
        }
        places.push(place);
        if scored_until.is_none() {
            place += 1;
        }
    }
    places
}

// a few milliseconds that depend only on where a span sits, so a run lays out the same every time
fn pause(place: u64, part: u64, least: u64, most: u64) -> Duration {
    let mut mixed = place
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(part.wrapping_mul(0xbf58_476d_1ce4_e5b9));
    mixed ^= mixed >> 30;
    mixed = mixed.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed ^= mixed >> 27;
    mixed = mixed.wrapping_mul(0x94d0_49bb_1331_11eb);
    mixed ^= mixed >> 31;
    Duration::from_micros(least * 1000 + mixed % ((most - least) * 1000 + 1))
}

/// When the traces of a run are placed: the window, how busy each moment of it is for each group, and the seed.
pub(super) struct When<'a> {
    pub over: Duration,
    pub now: SystemTime,
    pub distributions: Vec<&'a Distribution>,
    pub seed: u64,
}

/// Trace starts in plan order, measured from the beginning of the window.
pub(super) fn clocks(groups: &[usize], when: &When<'_>, available: Duration) -> Option<Vec<Duration>> {
    let mut clocks = Vec::new();
    let window_start = when.now.checked_sub(when.over).unwrap_or(UNIX_EPOCH);
    for (group, count) in groups.iter().enumerate() {
        let distribution = when.distributions.get(group).or(when.distributions.last());
        if let Some(Distribution::Scheduled { events, .. }) = distribution {
            if *count != 0 && *count != events.len() {
                return None;
            }
            clocks.extend(events.iter().take(*count).map(|(at, _)| *at));
            continue;
        }
        let positions = match distribution {
            Some(Distribution::Rate(rate)) => Some(rate.positions(
                *count,
                window_start,
                when.over,
                available,
                when.seed ^ (group as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15),
            )?),
            _ => None,
        };
        let last = count.saturating_sub(1);
        clocks.extend((0..*count).map(|index| {
            let position = match &positions {
                Some(positions) => positions[index],
                None if last == 0 => 1.0,
                None => index as f64 / last as f64,
            };
            available.mul_f64(position)
        }));
    }
    Some(clocks)
}

pub(super) fn materialize(
    plan: Plan,
    over: Duration,
    distribution: &Distribution,
    now: SystemTime,
    seed: Option<u64>,
) -> Result<EventBatch, Error> {
    Materializer::new(plan, over, &[distribution], now, seed)?.materialize()
}

// places each stream of the plan by its own distribution, in the order the plan holds them
pub(super) fn materialize_streams(
    plan: Plan,
    over: Duration,
    distributions: &[&Distribution],
    now: SystemTime,
    seed: Option<u64>,
) -> Result<EventBatch, Error> {
    Materializer::new(plan, over, distributions, now, seed)?.materialize()
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Error {
    kind: ErrorKind,
    event: EventRef,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum ErrorKind {
    ReservedMetric(&'static str),
    WindowTooShort,
    TimestampOutOfRange,
    EmptyRate,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedMetric(name) => write!(formatter, "metric `{name}` is reserved"),
            Self::WindowTooShort => formatter.write_str("generation window is shorter than the longest trace"),
            Self::TimestampOutOfRange => formatter.write_str("timestamp is out of range"),
            Self::EmptyRate => {
                formatter.write_str("the rate must be a finite number everywhere and above zero somewhere in the window")
            }
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind.fmt(formatter)
    }
}

impl std::error::Error for Error {}

impl Error {
    fn new(kind: ErrorKind, event: EventRef) -> Self {
        Self { kind, event }
    }

    /// Returns the kind of materialization failure.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Returns the index of the event that could not be materialized.
    pub fn event_index(&self) -> usize {
        self.event.0
    }

    #[cfg(test)]
    fn event(&self) -> EventRef {
        self.event
    }
}

#[cfg(test)]
mod tests {
    use super::super::output::plan;
    use super::*;
    use crate::mocking::data::Value;
    use crate::providers::agent::compile;
    use std::collections::BTreeMap;

    // most tests place traces evenly and take fresh ids
    fn materialize(plan: Plan, over: Duration, distribution: Distribution, now: SystemTime) -> Result<EventBatch, Error> {
        super::materialize(plan, over, &distribution, now, None)
    }

    #[test]
    fn materializes_nested_spans_and_fields() {
        let model = compile(
            r#"(support_sessions_root:task{name: "support-sessions"} {tags: ["chat", "prod"], local: {system: """
                    You are a concise personal finance assistant.
                    Answer briefly.
                    """, meta: {model: "gpt-4o-mini", temperature: 0.2}}, input: support_sessions.input});
(turn_0:task{name: "turn_0"} {input: "How did NVDA do today?"});
(Chat_Completion:llm{name: "Chat Completion"} {input: [{role: "system", content: support_sessions_root.local.system}, {role: "user", content: turn_0.input},], output: {role: "assistant", content: "NVDA closed down 1.4% at $207.40."}, metadata: support_sessions_root.local.meta, metrics: {prompt_tokens: 612, completion_tokens: 24, tokens: self.metrics.prompt_tokens + self.metrics.completion_tokens}});
(turn_1:task{name: "turn_1"} {});
(Chat_Completion_1:llm{name: "Chat Completion"} {metadata: support_sessions_root.local.meta});
(support_sessions:agent {input: null, output: null});
(support_sessions)-|:control|->(support_sessions_root)-|:calls|->(turn_0)-|:calls|->(Chat_Completion);
(turn_0)-|:control|->(turn_1)-|:calls|->(Chat_Completion_1);"#,
        )
        .unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(7_200);
        let events = materialize(
            plan(model, 1, 0).unwrap(),
            Duration::from_secs(3_600),
            Distribution::Even,
            now,
        )
        .unwrap();

        assert_eq!(events.events.len(), 5);

        let trace = &events.events[0];
        let first_turn = &events.events[1];
        let first_llm = &events.events[2];
        let second_turn = &events.events[3];
        let second_llm = &events.events[4];

        assert_eq!(trace.root_span_id, trace.span_id);
        assert!(trace.span_parents.is_empty());
        assert_eq!(first_turn.root_span_id, trace.span_id);
        assert_eq!(first_turn.span_parents.as_ref(), std::slice::from_ref(&trace.span_id));
        assert_eq!(first_llm.span_parents.as_ref(), std::slice::from_ref(&first_turn.span_id));
        assert_eq!(second_turn.span_parents.as_ref(), std::slice::from_ref(&trace.span_id));
        assert_eq!(second_llm.span_parents.as_ref(), std::slice::from_ref(&second_turn.span_id));

        assert_eq!(first_llm.name, "Chat Completion");
        assert_eq!(first_llm.kind, EventKind::Llm);
        let messages = first_llm.input.as_ref().unwrap().as_array().unwrap();
        assert_eq!(messages[0]["role"].as_str(), Some("system"));
        assert_eq!(
            messages[0]["content"].as_str(),
            Some("You are a concise personal finance assistant.\nAnswer briefly.")
        );
        assert_eq!(messages[1]["role"].as_str(), Some("user"));
        assert_eq!(messages[1]["content"].as_str(), Some("How did NVDA do today?"));
        assert_eq!(
            first_llm.output,
            Some(serde_json::json!({ "role": "assistant", "content": "NVDA closed down 1.4% at $207.40." }).into())
        );
        assert_eq!(first_llm.metadata.as_ref().unwrap()["model"].as_str(), Some("gpt-4o-mini"));
        assert_eq!(second_llm.metadata.as_ref().unwrap()["temperature"].as_f64(), Some(0.2));
        assert_eq!(first_llm.metrics["prompt_tokens"].as_i64(), Some(612));
        assert_eq!(first_llm.metrics["completion_tokens"].as_i64(), Some(24));
        assert_eq!(first_llm.metrics["tokens"].as_i64(), Some(636));

        for event in &events.events {
            assert_eq!(Uuid::parse_str(&event.id).unwrap().get_version_num(), 4);
            assert_eq!(Uuid::parse_str(&event.span_id).unwrap().get_version_num(), 4);
            assert!(event.start < event.end);
        }

        assert!(trace.start < first_turn.start);
        assert!(trace.end >= second_llm.end);

        assert_eq!(
            first_turn.input.as_ref().and_then(Value::as_str),
            Some("How did NVDA do today?")
        );
        assert_eq!(trace.tags.as_ref(), ["chat", "prod"]);
    }

    #[test]
    fn retains_expected_and_error_fields_only_when_set() {
        let source = r#"(example_root:task{name: "example"} {expected: "4", error: {message: "timeout"}, input: example.input});
(step:task{name: "step"} {});
(example:agent {input: null, output: null});
(example)-|:control|->(example_root)-|:calls|->(step);"#;
        let model = compile(source).unwrap();
        let events = materialize(
            plan(model, 1, 0).unwrap(),
            Duration::from_secs(3_600),
            Distribution::Even,
            SystemTime::now(),
        )
        .unwrap();

        assert_eq!(events.events[0].expected.as_ref().and_then(Value::as_str), Some("4"));
        assert_eq!(events.events[0].error.as_ref().unwrap()["message"].as_str(), Some("timeout"));
        assert!(events.events[1].expected.is_none());
        assert!(events.events[1].error.is_none());
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)] // one trace spanning events 0..1 is the intent
    fn fails_on_reserved_metrics_that_bypass_compilation() {
        // modeler rejects reserved metric keys so a plan carrying one can only be built by hand
        let mut metrics = BTreeMap::new();
        metrics.insert("start".to_owned(), Value::from(1));
        let plan = Plan {
            attachments: Box::new([]),
            events: Box::new([EventPlan {
                root: EventRef(0),
                parent: None,
                name: "example".to_owned(),
                kind: EventKind::Task,
                fields: EventFields {
                    input: None,
                    output: None,
                    expected: None,
                    error: None,
                    metadata: None,
                    metrics: Some(metrics),
                    tags: Box::new([]),
                },
                scores: None,
                duration: None,
                begins: Moment::Opened,
                timed: false,
            }]),
            traces: Box::new([0..1]),
            scorer_postlude: false,
            arrivals: None,
            groups: Box::default(),
            epochs: Box::default(),
        };
        let error = materialize(plan, Duration::from_secs(3_600), Distribution::Even, SystemTime::now()).unwrap_err();

        assert_eq!(error.kind(), ErrorKind::ReservedMetric("start"));
        assert_eq!(error.event(), EventRef(0));
    }

    #[test]
    fn lays_spans_out_by_their_durations() {
        let source = r#"(t_root:task{name: "t"} {duration: 60, input: t.input});
(a:task{name: "a"} {duration: 2});
(b:task{name: "b"} {});
(c:llm{name: "c"} {duration: 1.5});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root)-|:calls|->(a)-|:control|->(b)-|:calls|->(c);"#;
        let now = UNIX_EPOCH + Duration::from_secs(7_200);
        let events = materialize(
            plan(compile(source).unwrap(), 1, 0).unwrap(),
            Duration::from_secs(3_600),
            Distribution::Even,
            now,
        )
        .unwrap();

        let root = &events.events[0];
        let a = &events.events[1];
        let b = &events.events[2];
        let c = &events.events[3];

        // leaves span exactly their durations
        assert_eq!(a.end.duration_since(a.start).unwrap(), Duration::from_secs(2));
        assert_eq!(c.end.duration_since(c.start).unwrap(), Duration::from_millis(1500));
        // a sibling starts a few milliseconds after the previous one ends
        let between = b.start.duration_since(a.end).unwrap();
        assert!(
            (Duration::from_millis(1)..=Duration::from_millis(12)).contains(&between),
            "{between:?}"
        );
        // a child starts a few milliseconds into its parent, not at a fixed offset
        let lead = c.start.duration_since(b.start).unwrap();
        assert!(
            (Duration::from_millis(5)..=Duration::from_millis(45)).contains(&lead),
            "{lead:?}"
        );
        // a parent outlived by its children ends a few milliseconds after its last child
        let after = b.end.duration_since(c.end).unwrap();
        assert!(
            (Duration::from_millis(1)..=Duration::from_millis(8)).contains(&after),
            "{after:?}"
        );
        // an explicit total longer than the children stretches the span
        assert_eq!(root.end.duration_since(root.start).unwrap(), Duration::from_secs(60));
        // the single trace anchors so its computed extent ends at now
        assert_eq!(root.end, now);
    }

    #[test]
    fn rejects_windows_shorter_than_the_longest_trace() {
        let source = r#"(t_root:task{name: "t"} {duration: 7200, input: t.input});
(t:agent {input: null, output: null});
(t)-|:control|->(t_root);"#;
        let error = materialize(
            plan(compile(source).unwrap(), 1, 0).unwrap(),
            Duration::from_secs(3_600),
            Distribution::Even,
            SystemTime::now(),
        )
        .unwrap_err();

        assert_eq!(error.kind(), ErrorKind::WindowTooShort);
    }

    #[test]
    fn spreads_generated_traces_across_the_window() {
        let model = compile(
            r#"(example_root:task{name: "example"} {input: example.input});
(example:agent {input: null, output: null});
(example)-|:control|->(example_root);"#,
        )
        .unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(7_200);
        let events = materialize(
            plan(model, 3, 0).unwrap(),
            Duration::from_secs(3_600),
            Distribution::Even,
            now,
        )
        .unwrap();
        let starts = events.events.iter().map(|event| event.start).collect::<Vec<_>>();

        assert_eq!(events.trace_count(), 3);
        assert_eq!(starts[0], UNIX_EPOCH + Duration::from_secs(3_600));
        assert!(starts[1] > starts[0]);
        assert!(starts[2] > starts[1]);
        assert_eq!(events.events[2].end, now);
    }

    const ONE_SPAN: &str = r#"(example_root:task{name: "example"} {input: example.input});
(example:agent {input: null, output: null});
(example)-|:control|->(example_root);"#;

    // when each trace starts, in seconds after 1970, for a run that ends at the start of Monday 15 January 2024
    fn arrivals(rate: &str, count: usize, days: u64, seed: u64) -> Vec<f64> {
        let now = UNIX_EPOCH + Duration::from_secs(1_705_276_800);
        let events = super::materialize(
            plan(compile(ONE_SPAN).unwrap(), count, 0).unwrap(),
            Duration::from_secs(days * 86_400),
            &rate.parse().unwrap(),
            now,
            Some(seed),
        )
        .unwrap();
        (events.events.iter())
            .map(|event| event.start.duration_since(UNIX_EPOCH).unwrap().as_secs_f64())
            .collect()
    }

    #[test]
    fn a_uniform_rate_places_traces_in_order_with_no_gap_twice() {
        let starts = arrivals("uniform", 200, 1, 7);
        assert!(starts.windows(2).all(|pair| pair[0] <= pair[1]));
        let mut gaps: Vec<u64> = starts.windows(2).map(|pair| ((pair[1] - pair[0]) * 1e6) as u64).collect();
        gaps.sort_unstable();
        gaps.dedup();
        assert_eq!(gaps.len(), 199);
        // the same seed places them the same way, and another seed does not
        assert_eq!(starts, arrivals("uniform", 200, 1, 7));
        assert_ne!(starts, arrivals("uniform", 200, 1, 8));
    }

    #[test]
    fn a_rate_follows_the_hour_and_the_weekday() {
        let hour = |start: &f64| start.rem_euclid(86_400.0) / 3_600.0;
        let starts = arrivals("hour >= 9 && hour < 17", 500, 14, 3);
        assert!(starts.iter().all(|start| (9.0..17.0).contains(&hour(start))));

        // the window is the two weeks before a Monday, so its days run Monday to Sunday twice
        let weekday = |start: &f64| ((start / 86_400.0).floor() as i64 + 3).rem_euclid(7);
        let starts = arrivals("weekday >= 5", 300, 14, 3);
        assert!(starts.iter().all(|start| weekday(start) >= 5));

        let afternoon = |starts: &[f64]| starts.iter().filter(|start| (8.0..20.0).contains(&hour(start))).count();
        let daily = arrivals("daily", 2000, 14, 3);
        assert!(afternoon(&daily) > 1400, "{}", afternoon(&daily));

        // t runs from 0 to 1 across the window, so a ramp puts more traces late than early
        let starts = arrivals("t", 1000, 10, 3);
        let middle = 1_705_276_800.0 - 5.0 * 86_400.0;
        assert!(starts.iter().filter(|start| **start > middle).count() > 650);
    }

    #[test]
    fn a_rate_that_cannot_be_read_says_why() {
        let said = |rate: &str| rate.parse::<Rate>().unwrap_err().to_string();
        assert_eq!(said("sine"), "unknown name `sine`, a rate reads hour, weekday, day, t and pi");
        assert_eq!(
            said("tan(hour)"),
            "unknown function `tan`, a rate calls sin, cos, abs, floor, ceil, round, min, max and clamp"
        );
        assert_eq!(said("min(hour)"), "`min` takes 2 arguments");
        assert_eq!(
            said("(hour - 8) * 2"),
            "parentheses name a vertex, group an expression with `${ }`"
        );
        assert!("${hour - 8} * 2".parse::<Rate>().is_ok());
        for (name, _) in RATE_PRESETS {
            assert!(name.parse::<Rate>().is_ok(), "{name}");
        }
        // a rate of nothing anywhere leaves nowhere to put a trace
        let error = super::materialize(
            plan(compile(ONE_SPAN).unwrap(), 3, 0).unwrap(),
            Duration::from_secs(3_600),
            &"0".parse().unwrap(),
            UNIX_EPOCH + Duration::from_secs(7_200),
            Some(1),
        )
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EmptyRate);
    }

    #[test]
    fn ids_follow_from_the_seed_and_the_place_of_the_trace() {
        let ids = |count: usize, seed: Option<u64>| {
            let events = super::materialize(
                plan(compile(ONE_SPAN).unwrap(), count, 0).unwrap(),
                Duration::from_secs(3_600),
                &Distribution::Even,
                UNIX_EPOCH + Duration::from_secs(7_200),
                seed,
            )
            .unwrap();
            (events.events.iter())
                .map(|event| (event.id.clone(), event.span_id.clone()))
                .collect::<Vec<_>>()
        };
        let first = ids(3, Some(11));
        assert_eq!(first, ids(3, Some(11)));
        // a longer run of the same seed starts with the same traces
        assert_eq!(first[..], ids(5, Some(11))[..3]);
        assert!(
            first
                .iter()
                .all(|(row, span)| ids(3, Some(12)).iter().all(|other| other.0 != *row && other.1 != *span))
        );
        assert_ne!(ids(3, None), ids(3, None));
        // they read as the random ids a tracing library makes
        let (row, span) = &first[0];
        assert_ne!(row, span);
        assert_eq!(Uuid::parse_str(span).unwrap().get_version_num(), 4);
    }
}
