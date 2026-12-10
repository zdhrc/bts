use bts_core::providers::{Contributor, braintrust};
use bts_lang::walking::{Datum, Draw, Environment, Occurred, Position, run, unfold};
use std::time::Duration;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::*;
#[cfg(target_arch = "wasm32")]
wasm_bindgen_test_configure!(run_in_browser);

const SOURCE: &str = r#"
(agent:provider);
(braintrust:provider);
(root:agent {input: null, output: begin.output});
(root)-|:control|->(begin:task {input: root.input, output: true});
(begin)=|:each{items: [0,1]}|=>[-|:calls|->(start:task {output: context.index})];
(start)-|:control|->(done:task {output: context.index});
(start)-|slow:control{after:10}|->(work:task {output: context.index});
(start)-|:control{after:2,event:"paid"}|->(paid:task {output: context.index});
(start)-|:control{after:4,guard:context.index == 0}|->(stop:task {output: context.index});
(stop)-|:cancels|->|slow|;
"#;

struct Clock;

impl Environment for Clock {
    fn now(&self, at: &Position) -> Duration {
        Duration::from_secs(if at.rounds.as_slice() == [1] { 100 } else { 50 })
    }

    fn event(&self, at: &Position, name: &str, earliest: Duration) -> Option<Duration> {
        assert_eq!(name, "paid");
        match at.rounds.as_slice() {
            [0] => {
                assert_eq!(earliest, Duration::from_secs(52));
                Some(Duration::from_secs(53))
            }
            [1] => {
                assert_eq!(earliest, Duration::from_secs(102));
                None
            }
            other => panic!("unexpected iterations {other:?}"),
        }
    }

    fn draw(&self, _: &Position, draw: Draw<'_>) -> Result<Datum, String> {
        Err(format!("unexpected draw {draw:?}"))
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn scripted_event_precedes_cancellation_in_its_instance() {
    let model = bts_lang::semantics::compile_module_with_provider(
        bts_lang::semantics::Source {
            name: "timing.bt",
            text: SOURCE,
        },
        &braintrust::PROVIDER.schema(),
        false,
    )
    .unwrap();
    let plan = unfold(&model, model.names["root"]).unwrap();
    let outcome = run(&model, &plan, &Clock, 0);
    assert_eq!(outcome.failures, []);
    let visits: Vec<_> = outcome
        .steps()
        .map(|(i, occurrence)| {
            let Occurred::Step {
                element: bts_lang::ElementId::Vertex(vertex),
                ..
            } = occurrence.what
            else {
                panic!()
            };
            (
                model.vertices[vertex.0].name.as_deref().unwrap(),
                outcome.yielded(i, "output").unwrap().clone(),
            )
        })
        .collect();
    assert_eq!(
        visits,
        [
            ("begin", Datum::Bool(true)),
            ("start", Datum::Int(0)),
            ("done", Datum::Int(0)),
            ("paid", Datum::Int(0)),
            ("stop", Datum::Int(0)),
            ("start", Datum::Int(1)),
            ("done", Datum::Int(1)),
            ("work", Datum::Int(1)),
        ]
    );
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen_test]
fn public_generation_reports_unsupported_scheduling() {
    let options = serde_json::json!({"count": 1, "seed": "42", "over_ms": 1000, "until_ms": 5000});
    let options = serde::Serialize::serialize(&options, &serde_wasm_bindgen::Serializer::json_compatible()).unwrap();
    let generate = |source: &str| -> serde_json::Value {
        let result = bts_wasm::generate_files(source.into(), options.clone()).unwrap();
        serde_wasm_bindgen::from_value(result).unwrap()
    };
    let baseline = r#"
(agent:provider);
(braintrust:provider);
(root:agent {input: null, output: begin.output});
(root)-|:control|->(begin:task {input: root.input, output: true});
(begin)-|:calls|->(start:task {output: 0});
(start)-|slow:control|->(work:task {output: 1});
(start)-|:control|->(stop:task {output: 2});
"#;
    let result = generate(baseline);
    assert_eq!(result["ok"], true, "{result}");
    for (source, diagnostic) in [
        (
            baseline.replace("slow:control", "slow:control{after:10}"),
            "configured control edges",
        ),
        (
            baseline.replace("slow:control", r#"slow:control{event:"paid"}"#),
            "configured control edges",
        ),
        (
            format!("{baseline}(stop)-|:cancels|->|slow|;"),
            "edge kind `cancels` is not supported",
        ),
    ] {
        let valid: serde_json::Value = serde_wasm_bindgen::from_value(bts_wasm::validate(&source).unwrap()).unwrap();
        assert_eq!(valid["valid"], true, "{valid}");
        let result = generate(&source);
        assert_eq!(result["error"]["stage"], "generate", "{result}");
        assert!(
            result["error"]["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains(diagnostic),
            "{result}"
        );
    }
}
