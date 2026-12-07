#![cfg(target_arch = "wasm32")]

wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);

#[path = "../../core/tests/english.rs"]
mod shared;

fn generate(source: &str, count: usize) -> serde_json::Value {
    let options = serde_json::json!({"count":count,"over_ms":600000,"until_ms":1000000,"seed":"42"});
    let options = serde::Serialize::serialize(&options, &serde_wasm_bindgen::Serializer::json_compatible()).unwrap();
    serde_wasm_bindgen::from_value(bts_wasm::generate(source, options).unwrap()).unwrap()
}

#[wasm_bindgen_test::wasm_bindgen_test]
fn public_browser_api_materializes_the_english_toolkit() {
    let result = generate(include_str!("../../core/tests/fixtures/english.bt"), 8);
    assert_eq!(result["ok"], true, "{result}");
    let events = result["value"]["payload"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 8);
    for event in events {
        let output = &event["output"];
        assert_eq!(output["action"], "confirm_check_in");
        assert_eq!(output["statement"], "The guest will arrive after midnight.");
        assert_eq!(
            output["combined"],
            "The guest will arrive after midnight, and the desk will be open."
        );
        assert_eq!(output["reason"], "Because the desk is closed, the guest does not check in.");
        assert_eq!(output["command"], "Check the invoice first.");
        assert_eq!(output["refusal"], "Do not check the invoice first.");
        assert_eq!(output["question"], "How do I collect my parcel?");
        assert_eq!(output["polite"], "Could you please send the file?");
        assert_eq!(output["conditional"], "If the guest arrives late, can they check in?");
        assert_eq!(output["amount"], "12,34,567.90");
        assert_eq!(output["date"], "10 November 2026");
        assert_eq!(output["time"], "12:05:09 AM");
        assert_eq!(output["plain"], "I will check the file.");
        assert_eq!(output["styled"], "I'll check the file.");
        assert_eq!(output["said"], serde_json::json!(["I'll check the file."]));
        assert_eq!(output["wording"], output["reused"]);
    }
}

#[wasm_bindgen_test::wasm_bindgen_test]
fn invalid_english_arguments_have_browser_source_diagnostics() {
    let expression = "format_date(self.input)";
    let source = format!(
        "(agent:provider); (braintrust:provider); (world:provider); (a:agent {{input: \"2026-02-30\", output: t.output}}); (a)-|:control|->(t:task {{input: a.input, output: {expression}}});"
    );
    let result = generate(&source, 1);
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"]["stage"], "generate");
    let diagnostic = &result["error"]["diagnostics"][0];
    assert_eq!(diagnostic["phase"], "generation");
    assert!(diagnostic["message"].as_str().unwrap().contains("format_date"));
    let start = source.find(expression).unwrap();
    assert_eq!(
        diagnostic["range"],
        serde_json::json!({"start": start,"end":start+expression.len()})
    );
}
