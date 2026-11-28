//! Reads an unfolded plan and the trace the Braintrust lowering makes as one outline.
//!
//! The outline says which steps there are, what runs inside what, what repeats and
//! what may not run. The lowering is the reference until the provider moves onto the walk.
use bts_core::mocking::{Child, Model as Lowered};
use bts_lang::walking::{Enabling, Gate, Part, Plan, Rounds, Routing, unfold};
use bts_lang::{ElementId, Model, NodeId};

// the lowered tree, with each identity read back as what it stands for
fn lowered(model: &Model, children: &[Child], depth: usize, out: &mut Vec<String>) {
    let (nodes, forks) = (model.nodes.len(), model.forks.len());
    let line = |depth: usize, text: String| format!("{}{text}", "  ".repeat(depth));
    for child in children {
        match child {
            Child::Span(span) => {
                out.push(line(depth, format!("step {}", span.node.0)));
                lowered(model, &span.children, depth + 1, out);
            }
            Child::Scorer(scorer) => out.push(line(depth, format!("step {}", scorer.node.0))),
            Child::Choice(choice) => {
                out.push(line(depth, "choice".to_owned()));
                lowered(model, &choice.children, depth + 1, out);
            }
            Child::Maybe(maybe) => {
                let id = maybe.node.0 as usize;
                if id < nodes {
                    // a step that emits no span
                    out.push(line(depth, format!("step {id}")));
                } else {
                    out.push(line(depth, "maybe".to_owned()));
                }
                lowered(model, &maybe.children, depth + 1, out);
            }
            Child::Repeat(repeat) => {
                let id = repeat.node.0 as usize - nodes * 2;
                out.push(line(
                    depth,
                    if id < forks {
                        format!("round {id}")
                    } else if id < forks + nodes {
                        format!("loop {}", id - forks)
                    } else {
                        format!("emit {}", id - forks - nodes)
                    },
                ));
                lowered(model, &repeat.children, depth + 1, out);
            }
        }
    }
}

// The plan as the same outline. `guarded` says a condition on the way decides the
// parts, counted from the step they run inside. `joined` is a gate that goes on at
// most once, whose target may not run.
fn planned(plan: &Plan, parts: &[Part], guarded: bool, joined: Option<&Gate>, depth: usize, out: &mut Vec<String>) {
    let line = |depth: usize, text: String| format!("{}{text}", "  ".repeat(depth));
    let mut joined = joined;
    for part in parts {
        match part {
            Part::Step(step) => {
                // a join that folds always hands its target a value
                let waits = joined
                    .take()
                    .is_some_and(|gate| !matches!(gate.enabled.rule, Enabling::Fold { .. }));
                let depth = if guarded || waits {
                    out.push(line(depth, "maybe".to_owned()));
                    depth + 1
                } else {
                    depth
                };
                let ElementId::Node(node) = step.element else {
                    panic!("a step is a node")
                };
                out.push(line(depth, format!("step {}", node.0)));
                if let Some(inside) = &step.inside {
                    planned(plan, &inside.parts, false, None, depth + 1, out);
                }
            }
            Part::Scope(scope) => planned(plan, &scope.parts, guarded, None, depth, out),
            Part::Choice(choice) => {
                for (position, branch) in choice.branches.iter().enumerate() {
                    let conditional = match &choice.routing {
                        Routing::All => false,
                        Routing::Where { conditions, .. } => !conditions[position].is_empty(),
                        Routing::OneOf(_) => true,
                        _ => panic!("a routing this test does not know"),
                    };
                    planned(plan, &branch.parts, guarded || conditional, None, depth, out);
                }
            }
            Part::Repeat(repeat) => {
                out.push(line(
                    depth,
                    match (&repeat.rounds, repeat.by) {
                        (Rounds::Loop(_), ElementId::Node(head)) => format!("loop {}", head.0),
                        (_, ElementId::Fork(fork)) => format!("round {}", fork.0),
                        _ => panic!("a repeat this test does not know"),
                    },
                ));
                planned(plan, &repeat.parts, guarded, joined.take(), depth + 1, out);
            }
            Part::Gate(gate) => {
                if gate.repeats(plan) {
                    out.push(line(depth, format!("emit {}", gate.join.0)));
                    planned(plan, &gate.parts, guarded, None, depth + 1, out);
                } else {
                    planned(plan, &gate.parts, guarded, Some(gate), depth, out);
                }
            }
            _ => panic!("a part this test does not know"),
        }
    }
}

/// Compares the plan of every agent of a model with the trace the lowering made for it.
pub fn compare(name: &str, model: &Model, reference: &Lowered) -> usize {
    let mut agents = 0;
    for (index, node) in model.nodes.iter().enumerate() {
        if !model.derives(&node.kind, "agent") {
            continue;
        }
        let root = ElementId::Node(NodeId(index));
        let plan = unfold(model, root).unwrap_or_else(|errors| panic!("{name}: {errors:#?}"));
        let [Part::Step(entry)] = plan.root.parts.as_slice() else {
            panic!("{name}: an agent has one entry step\n{}", plan.outline(model));
        };
        let ElementId::Node(entry_node) = entry.element else {
            panic!("a step is a node")
        };
        let trace = (reference.traces.iter())
            .find(|trace| trace.node.0 as usize == entry_node.0)
            .unwrap_or_else(|| panic!("{name}: no trace for the entry"));
        let mut expected = vec![format!("step {}", trace.node.0)];
        lowered(model, &trace.children, 1, &mut expected);
        let mut found = Vec::new();
        planned(&plan, &plan.root.parts, false, None, 0, &mut found);
        assert_eq!(
            found.join("\n"),
            expected.join("\n"),
            "{name}, agent {:?}\n{}",
            node.name,
            plan.outline(model)
        );
        // every step has an address of its own
        let steps = plan.steps();
        let mut addresses: Vec<_> = steps.iter().map(|step| &step.address).collect();
        addresses.sort();
        addresses.dedup();
        assert_eq!(addresses.len(), steps.len(), "{name}");
        agents += 1;
    }
    agents
}
