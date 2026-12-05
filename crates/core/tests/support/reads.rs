//! Holds the resolution pass to a run: every read the pass resolves from the plan
//! is found again in the occurrences of a run, by rules that look only at what happened.
#![allow(dead_code)]
use bts_lang::walking::{
    Address, Datum, Draw, Environment, Occurred, Outcome, Part, Plan, Position, Resolved, resolve, run, unfold,
};
use bts_lang::{ElementId, Model, Range, VertexId};
use std::collections::HashMap;

// draws that are a plain function of where they are made
struct Plain;

impl Environment for Plain {
    fn draw(&self, at: &Position, draw: Draw<'_>) -> Result<Datum, String> {
        let spread = at.run + at.draw + at.rounds.iter().sum::<usize>() + at.address.indexes().iter().sum::<usize>();
        Ok(match draw {
            Draw::Choice(count) => Datum::Int((spread % count.max(1)) as i64),
            Draw::Weighted(weights) => {
                let open: Vec<_> = (0..weights.len()).filter(|index| weights[*index] > 0.0).collect();
                Datum::Int(open[spread % open.len()] as i64)
            }
            Draw::Range(Range::Int { min, max }) => Datum::Int(min + (spread as i64) % (max - min + 1)),
            Draw::Range(Range::Float { min, .. }) => Datum::Float(min),
            Draw::Chance { .. } => Datum::Bool(spread.is_multiple_of(2)),
            Draw::Poisson { .. } => Datum::Int(1 + (spread % 3) as i64),
            Draw::Uuid | Draw::Hex { .. } | Draw::Alphanum { .. } => Datum::Str(format!("{spread}")),
            Draw::Sample { count, .. } => Datum::Array((0..count).map(|index| Datum::Int(index as i64)).collect()),
            _ => Datum::Float(1.0),
        })
    }
}

// the part of a plan at an address
fn part<'p>(plan: &'p Plan, address: &[usize]) -> Option<&'p Part> {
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

// what a read finds, from the occurrences alone
#[derive(Debug, PartialEq, Eq)]
enum Found {
    At(usize),
    Nothing,
    Ambiguous,
}

// The occurrence of an element one occurrence sees, by following what happened: its
// own iteration of each loop and instances it sits in, the last iteration of a loop it comes after, the
// one time a join went on.
fn seen(plan: &Plan, outcome: &Outcome, reader: usize, element: ElementId) -> Found {
    let occurrences = &outcome.occurrences;
    let mut at = Some(reader);
    while let Some(index) = at {
        match occurrences[index].what {
            Occurred::Step { element: found, .. } | Occurred::Scope { holder: found, .. } if found == element => {
                return Found::At(index);
            }
            _ => {}
        }
        at = occurrences[index].parent;
    }
    let from = occurrences[reader].address.indexes();
    let shared = |address: &&Address| {
        (address.indexes().iter().zip(from))
            .take_while(|(left, right)| left == right)
            .count()
    };
    let steps = plan.steps();
    let Some(target) = (steps.iter().filter(|step| step.element == element).map(|step| &step.address)).max_by_key(shared)
    else {
        return Found::At(0);
    };
    let inside = |occurrence: usize, collection: usize| {
        let mut at = Some(occurrence);
        while let Some(index) = at {
            if occurrences[index].parent == Some(collection) {
                return Some(index);
            }
            at = occurrences[index].parent;
        }
        None
    };
    let indexes = target.indexes();
    let (mut occurrence, mut depth) = (0, 0);
    while depth < indexes.len() {
        let child = (occurrences[occurrence].children.iter().copied())
            .find(|child| occurrences[*child].address.indexes() == &indexes[..=depth]);
        let Some(child) = child else { return Found::Nothing };
        depth += 1;
        occurrence = match occurrences[child].what {
            Occurred::Loop | Occurred::Instances => match (inside(reader, child), part(plan, &indexes[..depth])) {
                (Some(round), _) => round,
                (None, Some(Part::Loop(_))) => match occurrences[child].children.last() {
                    Some(last) => *last,
                    None => return Found::Nothing,
                },
                _ => return Found::Ambiguous,
            },
            Occurred::Join => match (inside(reader, child), occurrences[child].children.as_slice()) {
                (Some(firing), _) => firing,
                (None, []) => return Found::Nothing,
                (None, [only]) => *only,
                (None, _) => return Found::Ambiguous,
            },
            _ => child,
        };
    }
    Found::At(occurrence)
}

/// Checks every agent of a model: each read the pass resolves is found by a run where
/// the occurrences say it is. Returns the number of reads checked.
pub fn agree(name: &str, model: &Model) -> usize {
    let mut checked = 0;
    for vertex in (0..model.vertices.len()).map(VertexId) {
        if !model.derives(&model.vertices[vertex.0].kind, "agent") {
            continue;
        }
        let Ok(plan) = unfold(model, ElementId::Vertex(vertex)) else {
            continue;
        };
        let reads = resolve(model, &plan);
        let steps = plan.steps();
        let composed: Vec<&Address> = (steps.iter())
            .filter(|step| plan.composes(step.element))
            .map(|step| &step.address)
            .collect();
        for index in 0..3 {
            let outcome = run(model, &plan, &Plain, index);
            // a loop with no limit goes iteration ten thousand times under these draws, which shows nothing more
            if outcome.occurrences.len() > 2000 {
                continue;
            }
            let mut readers: HashMap<&Address, Vec<usize>> = HashMap::new();
            for (reader, occurrence) in outcome.occurrences.iter().enumerate() {
                if !matches!(occurrence.what, Occurred::Loop | Occurred::Instances | Occurred::Join) {
                    readers.entry(&occurrence.address).or_default().push(reader);
                }
            }
            for read in &reads {
                if matches!(read.reach.how, Resolved::Previous | Resolved::History | Resolved::Latest) {
                    continue;
                }
                // a state of a composition occurs under the move that reached it, which an address does not show
                if composed
                    .iter()
                    .any(|address| read.reader != **address && read.reader.within(address))
                {
                    continue;
                }
                let owner = match model.bindings[read.binding.0].owner {
                    ElementId::Edge(edge) => model.edges[edge.0].source,
                    ElementId::Split(split) => model.splits[split.0].source,
                    ElementId::Join(_) => continue,
                    owner => owner,
                };
                for reader in readers.get(&read.reader).into_iter().flatten().copied() {
                    let found = match outcome.find(reader, &read.reach) {
                        Ok(Some(found)) => Found::At(found),
                        Ok(None) => Found::Nothing,
                        Err(_) => Found::Ambiguous,
                    };
                    let seen = seen(&plan, &outcome, reader, owner);
                    // the pass refuses a read into a join that can go on several times, even in a run where it went on once
                    let stricter = found == Found::Ambiguous && read.reach.how == Resolved::Ambiguous;
                    assert!(
                        found == seen || stricter,
                        "{name}: a read at {} of {:?} resolves as {:?}, the pass found {found:?} and the run shows {seen:?}\n{}",
                        read.reader,
                        model.bindings[read.binding.0].path,
                        read.reach,
                        plan.outline(model),
                    );
                    checked += 1;
                }
            }
        }
    }
    checked
}
