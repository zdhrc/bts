use bts_core::mocking::data::{self, Distribution, Value};
use bts_core::providers::braintrust::Bundle;
use bts_core::providers::{Contributor, Provider};
use bts_lang::semantics::{Source, compile_module_with_provider};

fn compile(source: &str) -> Result<bts_core::mocking::Model, String> {
    let graph = compile_module_with_provider(
        Source {
            name: "generation.bt",
            text: source,
        },
        &Bundle.schema(),
        false,
    )
    .map_err(|errors| format!("{errors:#?}"))?;
    Bundle.lower(&graph, Bundle.functions()).map_err(|diag| diag.what)
}
use std::collections::HashSet;
use std::time::{Duration, UNIX_EPOCH};

const SOURCE: &str = include_str!("fixtures/generation.bt");

#[test]
fn generates_correlated_session_events() {
    let model = compile(SOURCE).unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(86_400);
    let batch = data::generate(model, 20, Duration::from_secs(3_600), Distribution::Linear, now, 42, &()).unwrap();

    assert_eq!(batch.trace_count, 20);
    let roots: Vec<_> = batch.events.iter().filter(|event| event.span_parents.is_empty()).collect();
    assert_eq!(roots.len(), 20);
    let mut routes = HashSet::new();
    let mut turn_counts = HashSet::new();

    for root in roots {
        let events: Vec<_> = batch
            .events
            .iter()
            .filter(|event| event.root_span_id == root.span_id)
            .collect();
        let turns: Vec<_> = events.iter().copied().filter(|event| event.name == "turn").collect();
        let drafts: Vec<_> = events.iter().copied().filter(|event| event.name == "draft").collect();
        let route: Vec<_> = events
            .iter()
            .copied()
            .filter(|event| matches!(event.name.as_str(), "lookup" | "fallback"))
            .collect();
        let handoff = events.iter().any(|event| event.name == "handoff");

        assert_eq!(root.name, "support-session");
        assert_eq!(root.input.as_ref().unwrap()["customer"], Value::from("acct-42"));
        assert_eq!(root.metadata.as_ref().unwrap()["product"], Value::from("billing"));
        assert_eq!(root.metadata.as_ref().unwrap()["escalated"], Value::from(handoff));
        assert_eq!(root.tags.as_ref(), ["support", "orders"]);
        assert!((2..=4).contains(&turns.len()));
        assert_eq!(drafts.len(), turns.len());
        assert_eq!(route.len(), 1);
        routes.insert(route[0].name.as_str());
        turn_counts.insert(turns.len());

        for (index, turn) in turns.iter().enumerate() {
            assert_eq!(turn.input.as_ref().unwrap()["index"], Value::from(index));
            assert_eq!(turn.input.as_ref().unwrap()["request"], Value::from("Where is my order?"));
            assert_eq!(turn.output.as_ref().unwrap(), &Value::from(format!("answer {index}")));
            assert_eq!(turn.span_parents.as_ref(), std::slice::from_ref(&root.span_id));
            let draft = drafts
                .iter()
                .find(|draft| draft.span_parents.as_ref() == std::slice::from_ref(&turn.span_id))
                .unwrap();
            assert_eq!(draft.input, turn.input);
            assert_eq!(&draft.output.as_ref().unwrap()["content"], turn.output.as_ref().unwrap());
            assert_eq!(draft.metrics["tokens"], Value::from(16));
        }
        assert_eq!(root.output, turns.last().unwrap().output);
    }

    assert_eq!(routes, HashSet::from(["lookup", "fallback"]));
    assert!(turn_counts.len() > 1);
}

#[test]
fn reproduces_the_same_events_with_a_fixed_seed() {
    let now = UNIX_EPOCH + Duration::from_secs(86_400);
    let generate = || {
        let mut batch = data::generate(
            compile(SOURCE).unwrap(),
            3,
            Duration::from_secs(600),
            Distribution::Sine,
            now,
            42,
            &(),
        )
        .unwrap();
        batch.assign_stable_ids("generation-test");
        batch
    };

    assert_eq!(generate(), generate());
}

#[test]
fn preserves_native_seeded_samples() {
    let source = r#"
        (sampling:task {
            input: sampler.input,
            output: {
                integer: range(-10, 10),
                choice: choice("alpha", "beta", "gamma"),
                weighted: weighted(["steady", 3], ["burst", 1]),
                chance: chance(0.5),
                uuid: uuid(),
                hex: hex(8),
                alphanum: alphanum(8),
            },
        });
        (sampler:agent {input: null, output: sampling.output});
        (sampler)-|:control|->(sampling);
    "#;
    // captured from the generator, and fixed by the seed, the trace and the place of each draw in the plan
    let expected = [
        (
            0,
            serde_json::json!([
                {
                    "integer": 5,
                    "choice": "alpha",
                    "weighted": "burst",
                    "chance": true,
                    "uuid": "106b8084-99b4-4c03-93ff-eb5c2dfdb740",
                    "hex": "b147fa39",
                    "alphanum": "EesemCck"
                },
                {
                    "integer": 9,
                    "choice": "beta",
                    "weighted": "steady",
                    "chance": true,
                    "uuid": "72e9f058-670c-4f15-a16c-c7a3b3b63934",
                    "hex": "d251cdc3",
                    "alphanum": "3N0TjFNL"
                }
            ]),
        ),
        (
            42,
            serde_json::json!([
                {
                    "integer": -2,
                    "choice": "gamma",
                    "weighted": "steady",
                    "chance": false,
                    "uuid": "cd1c1de4-2ec1-45e6-85a7-ba223911f7b6",
                    "hex": "5966ea3d",
                    "alphanum": "uvDePKor"
                },
                {
                    "integer": 10,
                    "choice": "gamma",
                    "weighted": "steady",
                    "chance": false,
                    "uuid": "11f2add5-d046-4d2c-9646-51dda47d465e",
                    "hex": "d59545e3",
                    "alphanum": "p5tFJfru"
                }
            ]),
        ),
        (
            u64::MAX,
            serde_json::json!([
                {
                    "integer": 8,
                    "choice": "gamma",
                    "weighted": "burst",
                    "chance": true,
                    "uuid": "9102c722-5247-4d9f-afce-e559014b6e55",
                    "hex": "d62a59e6",
                    "alphanum": "pLaDAt8z"
                },
                {
                    "integer": 10,
                    "choice": "beta",
                    "weighted": "steady",
                    "chance": true,
                    "uuid": "8bda2f12-f0a1-4592-ba79-7904fdb25776",
                    "hex": "ee698c2b",
                    "alphanum": "bGhHCJRK"
                }
            ]),
        ),
    ];
    for (seed, expected) in expected {
        let batch = data::generate(
            compile(source).unwrap(),
            2,
            Duration::from_secs(60),
            Distribution::Linear,
            UNIX_EPOCH + Duration::from_secs(1_735_689_660),
            seed,
            &(),
        )
        .unwrap();
        let outputs: Vec<_> = batch
            .events
            .iter()
            .filter(|event| event.span_parents.is_empty())
            .map(|event| event.output.as_ref().unwrap().project(&()).unwrap())
            .collect();
        assert_eq!(serde_json::Value::Array(outputs), expected, "seed {seed}");
    }
}

#[test]
fn language_composition_is_seeded_and_preserves_structure() {
    let source = r#"
(language:task {
    input: author.input,
    local: {selected: sample([0, 1, 2, 3, 4, 5], 3)},
    output: {
        rendered: render("{{{name}}}: {n} {ok} {name}", {name: "Zoë", n: 2, ok: true}),
        literal: render("{text}", {text: "{untouched}"}),
        composed: compose([null, "", "hello", " world "]),
        nested: compose(["Hi!", compose(sample(["one", "two"], 2), ", ")]),
        empty: compose([null, ""]),
        selected: self.local.selected,
        reused: self.local.selected,
        duplicates: sample(["same", "same"], 2),
        zero: sample([], 0),
    },
});
(author:agent {input: null, output: language.output});
(author)-|:control|->(language);
"#;
    let generate = || {
        data::generate(
            compile(source).unwrap(),
            32,
            Duration::from_secs(3600),
            Distribution::Linear,
            UNIX_EPOCH + Duration::from_secs(86400),
            42,
            &(),
        )
        .unwrap()
    };
    let first = generate();
    let second = generate();
    let mut selections = HashSet::new();
    for (a, b) in first.events.iter().zip(&second.events) {
        assert_eq!(a.output, b.output);
        let output = a.output.as_ref().unwrap();
        assert_eq!(output["rendered"], Value::from("{Zoë}: 2 true Zoë"));
        assert_eq!(output["literal"], Value::from("{untouched}"));
        assert_eq!(output["composed"], Value::from("hello  world "));
        assert_eq!(output["nested"], Value::from("Hi! one, two"));
        assert_eq!(output["empty"], Value::from(""));
        assert_eq!(output["selected"], output["reused"]);
        let selected = output["selected"].as_array().unwrap();
        assert_eq!(selected.len(), 3);
        assert!(
            selected
                .windows(2)
                .all(|pair| pair[0].as_i64().unwrap() < pair[1].as_i64().unwrap())
        );
        selections.insert(format!("{:?}", output["selected"]));
        assert_eq!(output["duplicates"].as_array().unwrap().len(), 2);
        assert!(output["zero"].as_array().unwrap().is_empty());
    }
    assert!(selections.len() > 1);
    assert_eq!(
        first.events[0].output.as_ref().unwrap()["selected"].as_array().unwrap(),
        &[Value::from(0), Value::from(2), Value::from(3)]
    );
}

#[test]
fn language_composition_rejects_invalid_values() {
    for expression in [
        r#"render("{missing}", {})"#,
        r#"render("{}", {})"#,
        r#"render("{name", { name: "x" })"#,
        r#"render("x}", {})"#,
        r#"render("{name}", { name: null })"#,
        r#"render("{name}", { name: [] })"#,
        "compose([false])",
        "compose([1])",
        "compose([{}])",
        "sample([1], -1)",
        "sample([1], 2)",
        "sample([1], 1.0)",
    ] {
        let source = format!(
            "(t:task {{input: a.input, output: {expression}}}); (a:agent {{input: null, output: t.output}}); (a)-|:control|->(t);"
        );
        let model = compile(&source).unwrap();
        assert!(
            data::generate(
                model,
                1,
                Duration::from_secs(3600),
                Distribution::Linear,
                UNIX_EPOCH + Duration::from_secs(86400),
                42,
                &()
            )
            .is_err(),
            "{expression}"
        );
    }
}
