//! The resolution pass agrees with a run for every example agent.
use bts_core::providers::{Contributor, With, braintrust, time, world};
use bts_lang::semantics::{Source, compile_module_with_provider};

#[path = "support/reads.rs"]
mod reads;

const SELECTED: With<With<braintrust::Provider, world::Bundle>, time::Bundle> =
    With(With(braintrust::PROVIDER, world::Bundle), time::Bundle);

#[test]
fn every_read_of_every_example_resolves_where_a_run_finds_it() {
    let examples = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let mut checked = 0;
    for directory in [examples, fixtures] {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "bt") {
                let text = std::fs::read_to_string(&path).unwrap();
                let model = compile_module_with_provider(
                    Source {
                        name: "input.bt",
                        text: &text,
                    },
                    &SELECTED.schema(),
                    false,
                )
                .unwrap_or_else(|errors| panic!("{errors:#?}"));
                checked += reads::agree(&path.display().to_string(), &model);
            }
        }
    }
    eprintln!("{checked} reads");
    assert!(checked > 500, "{checked} reads");
}
