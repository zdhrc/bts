//! The unfolded plan carries the structure the Braintrust lowering derives by itself.
use bts_core::providers::braintrust::Bundle;
use bts_core::providers::{Contributor, Provider, With, world};
use bts_lang::semantics::{Source, compile_module_with_provider};

#[path = "support/plan.rs"]
mod plan;

const SELECTED: With<Bundle, world::Bundle> = With(Bundle, world::Bundle);

fn compare(name: &str, text: &str) -> usize {
    let model = compile_module_with_provider(Source { name: "input.bt", text }, &SELECTED.schema(), false)
        .unwrap_or_else(|errors| panic!("{errors:#?}"));
    let reference = SELECTED
        .lower(&model, SELECTED.functions())
        .unwrap_or_else(|diag| panic!("{name}: {}", diag.what));
    plan::compare(name, &model, &reference)
}

#[test]
fn every_example_agent_unfolds_to_the_structure_the_lowering_derives() {
    let examples = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let mut agents = 0;
    let mut files = 0;
    for directory in [examples, fixtures] {
        let mut paths: Vec<_> = (std::fs::read_dir(directory).unwrap())
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "bt"))
            .collect();
        paths.sort();
        for path in paths {
            let text = std::fs::read_to_string(&path).unwrap();
            agents += compare(&path.display().to_string(), &text);
            files += 1;
        }
    }
    eprintln!("{files} files, {agents} agents");
    assert!(files >= 16, "{files} files");
    assert!(agents >= 16, "{agents} agents");
}
