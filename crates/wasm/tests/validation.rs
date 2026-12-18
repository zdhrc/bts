#![cfg(target_arch = "wasm32")]

use serde_json::Value;
use wasm_bindgen_test::*;

fn validate(source: &str) -> Value {
    serde_wasm_bindgen::from_value(bts_wasm::validate(source).expect("validation must not throw")).unwrap()
}

#[wasm_bindgen_test]
fn accepts_valid_source() {
    assert_eq!(
        validate(include_str!("fixtures/valid.bt")),
        serde_json::json!({"valid": true, "diagnostics": []})
    );
}

#[wasm_bindgen_test]
fn resolves_pattern_kinds_before_matching() {
    let source = r#"
        (agent:provider);
(braintrust:provider);
+(road:edge);
        +(toll_road:edge)-|:extends|->(road);
        (q:vars {
            roads: /:all {select: r} |r:road|/,
            derived: /:all{from: "definitions"} {select: k} (k:edge)-|:extends|->(road)/,
        });
        (quality:scorer {score: 1});
    "#;
    assert_eq!(validate(source), serde_json::json!({"valid": true, "diagnostics": []}));
    let invalid = source.replace("|r:road|", "|r:raod|");
    let start = invalid.find("raod").unwrap();
    let diagnostic = &validate(&invalid)["diagnostics"][0];
    assert_eq!(diagnostic["phase"], "validation");
    assert_eq!(diagnostic["range"], serde_json::json!({"start": start, "end": start + 4}));
}

#[wasm_bindgen_test]
fn generation_checks_agent_entrypoints() {
    let valid = r#"(agent:provider);
(braintrust:provider);
(support:agent {input: null, output: request.output});
(support)-|:control|->(request);
(request:task {
    output: "hello",
    input: support.input
});
"#;
    assert_eq!(validate(valid), serde_json::json!({"valid": true, "diagnostics": []}));
    let unresolved = "(agent:provider); (support:agent {input: null, output: null}); (support)-|:control|->(missing);";
    assert_eq!(validate(unresolved)["valid"], false);
    for source in [
        r#"(agent:provider);
(braintrust:provider);
(support:agent {input: null, output: null});"#,
        r#"(agent:provider);
(braintrust:provider);
(support:agent {input: null, output: null}); (request:tool {input: support.input}); (support)-|:control|->(request);"#,
    ] {
        assert_eq!(validate(source)["valid"], true, "{source}");
        let result = generate_result(source, &serde_json::json!({"count":1,"over_ms":1000,"seed":"42"}));
        assert_eq!(result["error"]["stage"], "generate", "{result}");
        let range = &result["error"]["diagnostics"][0]["range"];
        assert!(range["end"].as_u64().unwrap() > range["start"].as_u64().unwrap());
    }
}

#[wasm_bindgen_test]
fn reports_syntax_errors() {
    let result = validate(include_str!("fixtures/invalid.bt"));
    assert_eq!(result["valid"], false);
    assert_eq!(result["diagnostics"][0]["phase"], "parsing");
    assert!(!result["diagnostics"][0]["message"].as_str().unwrap().is_empty());
}

#[wasm_bindgen_test]
fn reports_semantic_errors() {
    let result = validate(
        r#"(agent:provider);
(braintrust:provider);
(hello_agent:agent{name: "hello"} {input: null, output: hello.output});
(hello_agent)-|:control|->(hello);
(hello:task {
    output: missing.missing,
    input: hello_agent.input
});
"#,
    );
    assert_eq!(result["valid"], false);
    assert_eq!(result["diagnostics"][0]["phase"], "validation");
}

#[wasm_bindgen_test]
fn preserves_unicode_byte_ranges() {
    let source = "(\"café 🦀\":task { input: })";
    let result = validate(source);
    let diagnostic = &result["diagnostics"][0];
    let start = source.find('}').unwrap();
    assert_eq!(diagnostic["phase"], "parsing");
    assert_eq!(diagnostic["range"], serde_json::json!({"start": start, "end": start + 1}));
}

#[wasm_bindgen_test]
fn calls_do_not_retain_errors() {
    assert_eq!(validate(include_str!("fixtures/invalid.bt"))["valid"], false);
    assert_eq!(validate(include_str!("fixtures/valid.bt"))["valid"], true);
}

#[wasm_bindgen_test]
fn reports_lexing_errors() {
    let result = validate("(\"unterminated");
    assert_eq!(result["valid"], false);
    assert_eq!(result["diagnostics"][0]["phase"], "lexing");
}

#[wasm_bindgen_test]
fn empty_source_matches_cli_validation() {
    let result = validate("");
    assert_eq!(result["valid"], false);
    assert!(!result["diagnostics"].as_array().unwrap().is_empty());
}

fn build_result(source: &str, options: &Value) -> Value {
    let options = serde::Serialize::serialize(options, &serde_wasm_bindgen::Serializer::json_compatible()).unwrap();
    serde_wasm_bindgen::from_value(bts_wasm::build(source, options).expect("build must return failures as data")).unwrap()
}

struct BuildTestFiles(std::collections::BTreeMap<String, String>);

impl bts_core::mocking::code::ExistingFiles for BuildTestFiles {
    fn read(&self, path: &std::path::Path) -> std::io::Result<Option<String>> {
        Ok(self.0.get(path.to_str().unwrap()).cloned())
    }
}

#[wasm_bindgen_test]
fn build_matches_shared_core_planning_for_both_languages() {
    let source = include_str!("../../core/tests/fixtures/building.bt");
    for (language, core_language) in [
        (None, None),
        (Some("typescript"), Some(bts_core::mocking::ScorerLang::Typescript)),
    ] {
        let mut options = serde_json::json!({ "project": "Browser Project", "root": "browser-codebase" });
        if let Some(language) = language {
            options["lang"] = language.into();
        }
        let result = build_result(source, &options);
        assert_eq!(result["ok"], true, "{result}");

        let model = bts_core::providers::Provider::compile(&bts_core::providers::braintrust::PROVIDER, source).unwrap();
        let target = bts_core::providers::braintrust::mocking::code::CodeTarget::new("Browser Project");
        let assembly = bts_core::mocking::code::assemble(
            &model,
            &model.scorers,
            core_language,
            &bts_core::mocking::code::languages::Languages,
            &target,
        )
        .unwrap();
        let existing = BuildTestFiles(Default::default());
        let context = bts_core::mocking::code::CodebaseContext {
            root: std::path::Path::new("browser-codebase"),
            files: &existing,
        };
        let plan = bts_core::mocking::code::plan_codebase(&assembly, &target, &context).unwrap();
        let files: Vec<_> = plan
            .files
            .iter()
            .map(|file| {
                serde_json::json!({
                    "path": file.path.to_str().unwrap(),
                    "contents": file.contents,
                    "slugs": file.slugs,
                })
            })
            .collect();
        assert_eq!(result["value"]["files"], serde_json::json!(files));
        assert_eq!(result["value"]["removals"], serde_json::json!([]));
    }
}

#[wasm_bindgen_test]
fn builds_callable_agents_without_a_project_in_both_languages() {
    use bts_core::mocking::code::{self, AgentTarget};
    let source = r#"(agent:provider);
(braintrust:provider);
(hello:agent {input: {name: "Ada"}, output: trace_hello.output});
(hello)-|:control|->(trace_hello);
(trace_hello:task{name: "hello"} {
    input: hello.input,
    output: greet.output
});
(trace_hello)-|:calls|->(greet);
(greet:tool {
    output: "Hello ${trace_hello.input.name}"
});
"#;
    for (lang, extension, language) in [
        ("python", "py", bts_core::mocking::ScorerLang::Python),
        ("typescript", "mts", bts_core::mocking::ScorerLang::Typescript),
    ] {
        let result = build_result(source, &serde_json::json!({ "target": "agent", "lang": lang }));
        assert_eq!(result["ok"], true, "{result}");
        let files = result["value"]["files"].as_array().unwrap();
        assert!(
            files
                .iter()
                .any(|file| file["path"] == format!("src/agents/hello/agent.{extension}"))
        );
        assert!(
            files
                .iter()
                .any(|file| file["path"] == format!("src/lib/agent_runtime.{extension}"))
        );
        // the browser build compiles with the world beside braintrust, so the runtime carries both
        let model = bts_core::providers::Provider::compile(
            &bts_core::providers::With(bts_core::providers::braintrust::PROVIDER, bts_core::providers::world::Bundle),
            source,
        )
        .unwrap();
        let target = bts_core::providers::braintrust::mocking::code::CodeTarget::new("");
        let assembly = code::assemble_agents(&model, language, &target).unwrap();
        let assembly = target.agent_assembly(&model, language, assembly).unwrap();
        let existing = BuildTestFiles(Default::default());
        let context = code::CodebaseContext {
            root: std::path::Path::new("bts-scorers"),
            files: &existing,
        };
        let plan = target.agent_codebase(&assembly.files, language, &context).unwrap();
        let expected: Vec<_> = plan
            .files
            .iter()
            .map(|file| {
                serde_json::json!({
                    "path": file.path.to_str().unwrap(), "contents": file.contents, "slugs": file.slugs,
                })
            })
            .collect();
        assert_eq!(files, &expected);
    }
}

const AGENT_EVALS: &str = r#"(agent:provider);
(braintrust:provider);
(helper:agent {input: null, output: trace_helper.output});
(helper)-|:control|->(trace_helper);
(trace_helper:task{name: "helper"} {
    output: "helper",
    input: helper.input
});
(first:agent {input: 1, output: trace_first.output});
(first)-|:control|->(trace_first);
(trace_first:task{name: "first"} {
    input: first.input,
    output: self.input
});
(second:agent {input: 2, output: trace_second.output});
(second)-|:control|->(trace_second);
(trace_second:task{name: "second"} {
    input: second.input,
    output: self.input
});
(quality:scorer {
    score: context.output == context.expected ? 1 : 0
});
(cases:dataset {
    cases: [(sampled)]
});
(sampled:case {
    input: range(1, 1000000),
    expected: 1
});
(experiment_first:experiment{name: "first"} {
    dataset: (cases),
    task: (trace_first),
    scorers: [(quality)]
});
(experiment_second:experiment{name: "second"} {
    dataset: (cases),
    task: (trace_second),
    scorers: [(quality)]
});"#;

#[wasm_bindgen_test]
fn agent_selections_limit_evals_and_seed_the_dataset_snapshot() {
    let helper = build_result(
        AGENT_EVALS,
        &serde_json::json!({ "target": "agent", "select": ["agent.helper"] }),
    );
    assert_eq!(helper["ok"], true, "{helper}");
    let files = helper["value"]["files"].as_array().unwrap();
    assert!(files.iter().any(|file| file["path"] == "src/agents/helper/agent.py"));
    assert!(
        !files
            .iter()
            .any(|file| file["path"].as_str().unwrap().starts_with("src/evals/"))
    );
    assert!(
        !files
            .iter()
            .any(|file| file["path"].as_str().unwrap().starts_with("src/evals/scorers/"))
    );
    let helper_files = files
        .iter()
        .map(|file| (file["path"].as_str().unwrap().to_owned(), file["contents"].clone()))
        .collect::<serde_json::Map<_, _>>();
    let helper_runtime = files
        .iter()
        .find(|file| file["path"] == "src/lib/agent_runtime.py")
        .unwrap()
        .clone();
    for (lang, extension, eval_path, definition_path, dataset_path) in [
        (
            "python",
            "py",
            "src/evals/first_eval.py",
            "src/evals/first_definition.py",
            "src/evals/datasets/first_cases.py",
        ),
        (
            "typescript",
            "mts",
            "src/evals/first.eval.ts",
            "src/evals/first.definition.ts",
            "src/evals/datasets/first.cases.ts",
        ),
    ] {
        let options = serde_json::json!({ "target": "agent", "project": "Browser Project", "lang": lang, "select": ["experiment.first"], "files": helper_files });
        let default = build_result(AGENT_EVALS, &options);
        assert_eq!(default["ok"], true, "{default}");
        let mut seeded = options.clone();
        seeded["seed"] = "42".into();
        assert_eq!(default, build_result(AGENT_EVALS, &seeded));
        let files = default["value"]["files"].as_array().unwrap();
        // the other agent's module is left alone, and the runtime the two share is written as it was
        assert!(!files.iter().any(|file| file["path"] == "src/agents/helper/agent.py"));
        if lang == "python" {
            let runtime = files.iter().find(|file| file["path"] == helper_runtime["path"]).unwrap();
            assert_eq!(runtime["contents"], helper_runtime["contents"]);
        }
        assert!(
            files
                .iter()
                .any(|file| file["path"] == format!("src/agents/first/agent.{extension}"))
        );
        assert!(
            !files
                .iter()
                .any(|file| file["path"] == format!("src/agents/second/agent.{extension}"))
        );
        let entrypoint = files.iter().find(|file| file["path"] == eval_path).unwrap();
        assert!(entrypoint["contents"].as_str().unwrap().contains("evaluate()"));
        let evaluation = files.iter().find(|file| file["path"] == definition_path).unwrap();
        assert!(evaluation["contents"].as_str().unwrap().contains("Eval("));
        let dataset = files.iter().find(|file| file["path"] == dataset_path).unwrap();
        seeded["seed"] = "43".into();
        let different = build_result(AGENT_EVALS, &seeded);
        assert_eq!(different["ok"], true, "{different}");
        let changed = different["value"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == dataset_path)
            .unwrap();
        assert_ne!(dataset["contents"], changed["contents"]);
        seeded["seed"] = u64::MAX.to_string().into();
        assert_eq!(build_result(AGENT_EVALS, &seeded)["ok"], true);
    }
}

#[wasm_bindgen_test]
fn agent_builds_return_guarded_removals_with_safe_paths() {
    let previous = "# Generated by bts; edits will be overwritten.\ndef run(): return 'old'\n";
    let result = build_result(
        r#"(agent:provider);
(braintrust:provider);
(hello:agent {input: null, output: trace_hello.output});
(hello)-|:control|->(trace_hello);
(trace_hello:task{name: "hello"} {
    output: "hello",
    input: hello.input
});
"#,
        &serde_json::json!({ "target": "agent", "files": { "hello_agent.py": previous, "hello_agent_agent.py": "# user code\n" } }),
    );
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        result["value"]["removals"],
        serde_json::json!([{ "path": "hello_agent.py", "expected": previous }])
    );
    let mut paths = std::collections::BTreeSet::new();
    for file in result["value"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .chain(result["value"]["removals"].as_array().unwrap())
    {
        let path = file["path"].as_str().unwrap();
        assert!(!path.is_empty() && !path.contains(['\\', ':']));
        assert!(path.split('/').all(|part| !matches!(part, "" | "." | "..")));
        assert!(paths.insert(path));
    }
}

#[wasm_bindgen_test]
fn agent_eval_snapshots_enforce_the_output_languages_integer_range() {
    let source = AGENT_EVALS.replace("range(1, 1000000)", "9007199254740993");
    for (lang, valid) in [("python", true), ("typescript", false)] {
        let result = build_result(
            &source,
            &serde_json::json!({ "target": "agent", "project": "Browser Project", "lang": lang, "select": ["experiment.first"] }),
        );
        assert_eq!(result["ok"], valid, "{result}");
        if !valid {
            assert_eq!(result["error"]["stage"], "build");
            assert!(result["error"]["message"].as_str().unwrap().contains("safe integer"));
            assert!(result.get("value").is_none());
        }
    }
}

#[wasm_bindgen_test]
fn agent_build_errors_do_not_return_partial_files() {
    for (source, options, stage) in [
        (
            r#"(agent:provider);
(braintrust:provider);
(quality:scorer {score: 1});"#,
            serde_json::json!({ "target": "agent" }),
            "build",
        ),
        (AGENT_EVALS, serde_json::json!({ "target": "agent" }), "options"),
        (
            AGENT_EVALS,
            serde_json::json!({ "target": "agent", "select": ["agent.missing"] }),
            "build",
        ),
        (
            AGENT_EVALS,
            serde_json::json!({ "target": "agent", "select": ["scorer.quality"] }),
            "build",
        ),
        (
            AGENT_EVALS,
            serde_json::json!({ "target": "agent", "select": ["agent.first.output"] }),
            "options",
        ),
    ] {
        let result = build_result(source, &options);
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["error"]["stage"], stage);
        assert!(result.get("value").is_none());
    }
}

#[wasm_bindgen_test]
fn build_merges_virtual_manifests_and_preserves_existing_tsconfig() {
    let source = r#"(agent:provider);
(braintrust:provider);
(quality:scorer {
    score: 0.5
});"#;
    let package = serde_json::json!({
        "name": "existing-package",
        "scripts": { "check": "custom-check" },
        "dependencies": { "braintrust": "workspace:*", "extra": "1" }
    })
    .to_string();
    let result = build_result(
        source,
        &serde_json::json!({
            "project": "Browser Project",
            "lang": "typescript",
            "files": {
                "package.json": package,
                "tsconfig.json": "{\"compilerOptions\":{\"strict\":false}}"
            }
        }),
    );
    assert_eq!(result["ok"], true, "{result}");
    let files = result["value"]["files"].as_array().unwrap();
    assert!(!files.iter().any(|file| file["path"] == "tsconfig.json"));
    let package = files.iter().find(|file| file["path"] == "package.json").unwrap();
    let package: Value = serde_json::from_str(package["contents"].as_str().unwrap()).unwrap();
    assert_eq!(package["name"], "existing-package");
    assert_eq!(package["scripts"]["check"], "custom-check");
    assert_eq!(package["dependencies"]["braintrust"], "workspace:*");
    assert_eq!(package["dependencies"]["extra"], "1");
    assert!(package["dependencies"]["zod"].is_string());
    assert!(package["devDependencies"]["typescript"].is_string());
}

#[wasm_bindgen_test]
fn build_returns_staged_option_errors() {
    let source = r#"(agent:provider);
(braintrust:provider);
(quality:scorer {
    score: 0.5
});"#;
    for options in [
        serde_json::json!({}),
        serde_json::json!({ "project": "" }),
        serde_json::json!({ "project": "Browser Project", "lang": "rust" }),
        serde_json::json!({ "project": "Browser Project", "files": { "../package.json": "{}" } }),
        serde_json::json!({ "project": "Browser Project", "files": { "C:\\package.json": "{}" } }),
        serde_json::json!({ "project": "Browser Project", "files": { "a/../package.json": "{}" } }),
        serde_json::json!({ "project": "Browser Project", "files": { "bad\u{0000}.json": "{}" } }),
        serde_json::json!({ "project": "Browser Project", "target": "agents" }),
        serde_json::json!({ "project": "Browser Project", "select": ["agent.first"] }),
        serde_json::json!({ "target": "agent", "select": "agent.first" }),
        serde_json::json!({ "target": "agent", "select": [4] }),
        serde_json::json!({ "target": "agent", "seed": 42 }),
        serde_json::json!({ "target": "agent", "seed": "-1" }),
        serde_json::json!({ "target": "agent", "seed": "+1" }),
        serde_json::json!({ "target": "agent", "seed": "18446744073709551616" }),
        serde_json::json!({ "target": "agent", "seeds": "42" }),
    ] {
        let result = build_result(source, &options);
        assert_eq!(result["ok"], false, "{options}");
        assert_eq!(result["error"]["stage"], "options", "{options}: {result}");
        assert!(!result["error"]["message"].as_str().unwrap().is_empty());
        assert!(result.get("value").is_none());
    }
}

#[wasm_bindgen_test]
fn build_returns_planning_errors_without_partial_files() {
    for (source, options) in [
        (
            r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    input: run_agent.input,
    output: null
});
"#,
            serde_json::json!({ "project": "Browser Project" }),
        ),
        (
            r#"(agent:provider);
(braintrust:provider);
(quality:scorer {
    score: 0.5
});"#,
            serde_json::json!({
                "project": "Browser Project",
                "lang": "typescript",
                "files": { "package.json": "{" }
            }),
        ),
    ] {
        let result = build_result(source, &options);
        assert_eq!(result["ok"], false);
        assert_eq!(result["error"]["stage"], "build");
        assert!(!result["error"]["message"].as_str().unwrap().is_empty());
        assert!(result.get("value").is_none());
    }
}

fn generate_result(source: &str, options: &Value) -> Value {
    let options = serde::Serialize::serialize(options, &serde_wasm_bindgen::Serializer::json_compatible()).unwrap();
    serde_wasm_bindgen::from_value(bts_wasm::generate(source, options).expect("generation must return failures as data"))
        .unwrap()
}

#[wasm_bindgen_test]
fn rejects_random_string_lengths_that_do_not_fit_wasm() {
    let options = serde_json::json!({ "count": 1, "over_ms": 1000, "until_ms": 5000, "seed": "42" });
    for expression in ["hex(4294967296)", "alphanum(4294967297)"] {
        let source = format!(
            r#"(agent:provider);
(braintrust:provider);
(a:agent {{input: null, output: run.output}}); (a)-|:control|->(run:task {{input: a.input, output: {expression}}});"#
        );
        let validation = validate(&source);
        assert_eq!(validation["valid"], false, "{expression}: {validation}");
        assert_eq!(validation["diagnostics"][0]["phase"], "validation");

        let generated = generate_result(&source, &options);
        assert_eq!(generated["ok"], false, "{expression}: {generated}");
        assert_eq!(generated["error"]["stage"], "compile");
        assert!(generated.get("value").is_none());

        let source = format!(
            r#"(agent:provider);
(braintrust:provider);
(quality:scorer {{score: {expression} == "" ? 1 : 0}});"#
        );
        for language in ["python", "typescript"] {
            let built = build_result(
                &source,
                &serde_json::json!({ "project": "Browser Project", "lang": language }),
            );
            assert_eq!(built["ok"], false, "{expression}, {language}: {built}");
            assert_eq!(built["error"]["stage"], "compile");
            assert_eq!(built["error"]["diagnostics"][0]["phase"], "validation");
            assert!(built.get("value").is_none());
        }
    }
}

#[wasm_bindgen_test]
fn clamps_large_slice_bounds_for_literals_fields_and_iterations() {
    let options = serde_json::json!({ "count": 1, "over_ms": 1000, "until_ms": 5000, "seed": "42" });
    for bound in [4_294_967_296_i64, i64::MAX] {
        for bound in [bound.to_string(), format!("range({bound}, {bound})")] {
            let source = format!(
                r#"
                (agent:provider);
(braintrust:provider);
(a:agent {{input: [1, 2], output: run.output}});
                (a)-|:control|->(run:task {{
                    input: a.input,
                    output: {{
                        literal_start: [1, 2][{bound}:],
                        literal_end: [1, 2][:{bound}],
                        field_start: self.input[{bound}:],
                        field_end: self.input[:{bound}],
                        iteration_start: results.output[{bound}:],
                        iteration_end: results.output[:{bound}],
                    }},
                }});
                (run)
                    =|:each{{items: 0..1}}|=>[-|round:calls|->(step:task {{output: context.index}})]
                        [|round|]=|:reduce{{observe: "result", initial: [], combine: [...context.accumulator, context.arrival.value]}}|=>(results:task {{output: context.accumulator}});
                "#
            );
            let validation = validate(&source);
            assert_eq!(validation["valid"], true, "{bound}: {validation}");
            let generated = generate_result(&source, &options);
            assert_eq!(generated["ok"], true, "{bound}: {generated}");
            assert_eq!(
                generated["value"]["payload"]["events"][0]["output"],
                serde_json::json!({
                    "literal_start": [], "literal_end": [1, 2],
                    "field_start": [], "field_end": [1, 2],
                    "iteration_start": [], "iteration_end": [0, 1],
                }),
                "{bound}"
            );
        }
    }
}

#[wasm_bindgen_test]
fn rejects_negative_and_noninteger_slice_bounds() {
    let options = serde_json::json!({ "count": 1, "over_ms": 1000, "until_ms": 5000, "seed": "42" });
    for bound in ["-1", "1.5"] {
        for dynamic in [false, true] {
            let expression = if dynamic {
                format!("range({bound}, {bound})")
            } else {
                bound.to_owned()
            };
            let source = format!(
                r#"(agent:provider);
(braintrust:provider);
(a:agent {{input: null, output: run.output}}); (a)-|:control|->(run:task {{input: a.input, output: [1, 2][:{expression}]}});"#
            );
            let validation = validate(&source);
            assert_eq!(validation["valid"], dynamic, "{expression}: {validation}");
            let generated = generate_result(&source, &options);
            assert_eq!(generated["ok"], false, "{expression}: {generated}");
            assert_eq!(generated["error"]["stage"], if dynamic { "generate" } else { "compile" });
            assert_eq!(
                generated["error"]["diagnostics"][0]["phase"],
                if dynamic { "generation" } else { "validation" }
            );
            assert!(generated.get("value").is_none());
        }
    }
}

#[wasm_bindgen_test]
fn exposes_shared_reference_and_browser_authoring_guidance() {
    let reference: Value = serde_wasm_bindgen::from_value(bts_wasm::spec().unwrap()).unwrap();
    assert_eq!(reference, serde_json::to_value(*bts_lang::spec::SPEC).unwrap());
    let skill = bts_wasm::skill();
    // the providers the browser interface selects
    assert!(skill.starts_with(&bts_core::skill::render(
        &bts_lang::spec::SPEC,
        &bts_core::providers::With(
            bts_core::providers::With(bts_core::providers::braintrust::PROVIDER, bts_core::providers::world::Bundle),
            bts_core::providers::time::Bundle
        )
    )));
    assert!(skill.contains("## World functions"));
    assert!(skill.contains("validate(source)"));
    assert!(skill.contains("generate(source, options)"));
    assert!(skill.contains("build(source, options)"));
    assert!(!skill.contains("## CLI commands"));
    assert!(!skill.contains("bts write"));
    assert!(!skill.contains("bt functions push"));
    assert!(!skill.contains("tools()"));
}

#[wasm_bindgen_test]
fn generation_matches_shared_core_with_filtering_tokens_and_maximum_seed() {
    use bts_core::mocking::data::{self, Format as _};
    use bts_core::providers::braintrust::mocking::data::Format;
    use bts_core::selection::filter::WriteFilter;
    use std::time::{Duration, UNIX_EPOCH};

    let source = r#"(agent:provider);
(braintrust:provider);
(support_agent:agent{name: "support"} {input: {message: "Where can I download my invoice?", account: {id: range(100, 999), active: true}, history:[]}, output: support.output});
(support_agent)-|:control|->(support);
(support:task {
    input: support_agent.input,
    output: answer.output,
    metadata: {channel: "web", attempt: context.trace_index},
    tags: ["billing"]
});
(support)-|:calls|->(answer);
(answer:task {
    output: {status: "resolved", message: "Open Billing and select the invoice you need.", follow_up: null}
});
(answer)-|:calls|->(draft);
(draft:llm {
    input: "hello",
    output: "hello",
    duration: 0.25,
    metrics: {literal_tokens: tokens("hello"), prompt_tokens: tokens(self.input), completion_tokens: tokens(self.output)}
});
(answer)-|:calls|->(lookup);
(lookup:tool {
    input: {query: "invoice"},
    output: {found: true}
});
"#;
    let filter = r#"part.kind != "tool""#;
    let result = generate_result(
        source,
        &serde_json::json!({
            "count": 3,
            "over_ms": 60000,
            "until_ms": 1735689600000_u64,
            "seed": "18446744073709551615",
            "distribution": "daily",
            "filter": filter,
            "id_prefix": "browser-parity"
        }),
    );
    assert_eq!(result["ok"], true, "{result}");
    let value = &result["value"];
    assert_eq!(value["provider"], "braintrust");
    assert_eq!(value["seed"], u64::MAX.to_string());
    assert_eq!(value["trace_count"], 3);
    assert_eq!(value["event_count"], 9);
    assert_eq!(value["attachments"], serde_json::json!([]));

    let mut batch = data::generate_filtered(
        bts_core::providers::Provider::compile(&bts_core::providers::braintrust::PROVIDER, source).unwrap(),
        3,
        Duration::from_secs(60),
        "daily".parse().unwrap(),
        UNIX_EPOCH + Duration::from_millis(1735689600000),
        u64::MAX,
        &filter.parse::<WriteFilter>().unwrap(),
    )
    .unwrap();
    batch.assign_stable_ids("browser-parity");
    let encoded = Format.encode(&batch).unwrap();
    let expected: Value = serde_wasm_bindgen::from_value(
        serde::Serialize::serialize(&encoded, &serde_wasm_bindgen::Serializer::json_compatible()).unwrap(),
    )
    .unwrap();
    assert_eq!(value["payload"], expected);

    let events = value["payload"]["events"].as_array().unwrap();
    assert!(events.iter().all(|event| event["span_attributes"]["type"] != "tool"));
    let drafts: Vec<_> = events
        .iter()
        .filter(|event| event["span_attributes"]["name"] == "draft")
        .collect();
    assert_eq!(drafts.len(), 3);
    for draft in drafts {
        assert_eq!(draft["metrics"]["literal_tokens"], 1);
        assert_eq!(draft["metrics"]["prompt_tokens"], 1);
        assert_eq!(draft["metrics"]["completion_tokens"], 1);
    }
}

#[wasm_bindgen_test]
fn relative_count_and_absolute_rate_windows_generate_the_same_population() {
    let source = r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    output: range(1, 5),
    input: run_agent.input
});
"#;
    let relative = generate_result(
        source,
        &serde_json::json!({
            "count": 2, "over_ms": 2000, "offset_ms": 1000, "until_ms": 5000,
            "seed": "42", "id_prefix": "window-parity"
        }),
    );
    let absolute = generate_result(
        source,
        &serde_json::json!({
            "rate_per_second": 1, "start_ms": 2000, "until_ms": 4000,
            "seed": "42", "id_prefix": "window-parity"
        }),
    );
    assert_eq!(relative["ok"], true, "{relative}");
    assert_eq!(absolute["ok"], true, "{absolute}");
    assert_eq!(absolute["value"]["trace_count"], 2);
    assert_eq!(relative["value"], absolute["value"]);
}

#[wasm_bindgen_test]
fn generation_preserves_compile_diagnostics_and_unicode_byte_ranges() {
    let source = "(\"café 🦀\":task { input: })";
    let result = generate_result(
        source,
        &serde_json::json!({ "count": 1, "over_ms": 1000, "until_ms": 5000, "seed": "42" }),
    );
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"]["stage"], "compile");
    let diagnostic = &result["error"]["diagnostics"][0];
    let start = source.find('}').unwrap();
    assert_eq!(diagnostic["phase"], "parsing");
    assert_eq!(diagnostic["range"], serde_json::json!({ "start": start, "end": start + 1 }));
    assert!(!diagnostic["message"].as_str().unwrap().is_empty());
    assert!(result.get("value").is_none());
}

#[wasm_bindgen_test]
fn generation_rejects_ambiguous_or_unrepresentable_options() {
    let source = r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    input: run_agent.input,
    output: null
});
"#;
    for overrides in [
        serde_json::json!({ "rate_per_second": 1 }),
        serde_json::json!({ "start_ms": 1000 }),
        serde_json::json!({ "over_ms": -1 }),
        serde_json::json!({ "seed": "18446744073709551616" }),
    ] {
        let mut options = serde_json::json!({ "count": 1, "over_ms": 1000, "until_ms": 5000, "seed": "42" });
        options
            .as_object_mut()
            .unwrap()
            .extend(overrides.as_object().unwrap().clone());
        let result = generate_result(source, &options);
        assert_eq!(result["ok"], false, "{options}");
        assert_eq!(result["error"]["stage"], "options");
        assert!(!result["error"]["message"].as_str().unwrap().is_empty());
        assert!(result.get("value").is_none());
    }
}

#[wasm_bindgen_test]
fn generation_returns_authored_attachment_descriptors_without_filesystem_resolution() {
    let source = r#"(agent:provider);
(braintrust:provider);
(review_agent:agent{name: "review"} {input: attachment("browser-only/missing/report.pdf", "application/pdf"), output: review.output});
(review_agent)-|:control|->(review);
(review:task {
    input: review_agent.input,
    output: self.input
});
"#;
    let result = generate_result(
        source,
        &serde_json::json!({ "count": 1, "over_ms": 1000, "until_ms": 5000, "seed": "42" }),
    );
    assert_eq!(result["ok"], true, "{result}");
    let attachments = result["value"]["attachments"].as_array().unwrap();
    assert_eq!(attachments.len(), 1);
    let attachment = &attachments[0];
    assert_eq!(attachment["path"], "browser-only/missing/report.pdf");
    assert_eq!(attachment["filename"], "report.pdf");
    assert_eq!(attachment["content_type"], "application/pdf");
    assert!(!attachment["key"].as_str().unwrap().is_empty());
    let event = &result["value"]["payload"]["events"][0];
    assert_eq!(event["input"]["type"], "braintrust_attachment");
    assert_eq!(event["input"]["key"], attachment["key"]);
    assert_eq!(event["input"], event["output"]);
}

#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
export function writeTestTransport(mode) {
    const fixture = { requests: [], aborted: 0 };
    fixture.send = request => {
        const payload = JSON.parse(new TextDecoder().decode(request.body));
        fixture.requests.push({
            method: request.method,
            path: request.path,
            headers: request.headers,
            payload,
            body_is_uint8: request.body instanceof Uint8Array,
            timeout_ms: request.timeout_ms,
            signal_is_abort: request.signal instanceof AbortSignal
        });
        if (mode === "timeout") {
            return new Promise((resolve, reject) => {
                request.signal.addEventListener("abort", () => {
                    fixture.aborted += 1;
                    reject(new DOMException("aborted", "AbortError"));
                }, { once: true });
            });
        }
        if (mode === "rejected") {
            return Promise.resolve({ status: 400, body: '{"message":"invalid trace"}' });
        }
        if (mode === "malformed_body") {
            return Promise.resolve({ status: 200, body: "not json" });
        }
        if (mode === "malformed_response") {
            return Promise.resolve({ status: 200, body: { unexpected: true } });
        }
        const body = new TextEncoder().encode(JSON.stringify({
            row_ids: payload.events.map((event, index) => `row-${index + 1}`)
        }));
        return new Promise(resolve => setTimeout(() => resolve({ status: 200, headers: {}, body }), 0));
    };
    return fixture;
}

export function writeTestCallback(fixture) {
    return fixture.send;
}

export function writeTestState(fixture) {
    return { requests: fixture.requests, aborted: fixture.aborted };
}
"#)]
extern "C" {
    #[wasm_bindgen::prelude::wasm_bindgen(js_name = writeTestTransport)]
    fn write_test_transport(mode: &str) -> wasm_bindgen::JsValue;
    #[wasm_bindgen::prelude::wasm_bindgen(js_name = writeTestCallback)]
    fn write_test_callback(fixture: &wasm_bindgen::JsValue) -> js_sys::Function;
    #[wasm_bindgen::prelude::wasm_bindgen(js_name = writeTestState)]
    fn write_test_state(fixture: &wasm_bindgen::JsValue) -> wasm_bindgen::JsValue;
}

fn write_generation_options() -> Value {
    serde_json::json!({
        "count": 2, "over_ms": 1000, "until_ms": 5000,
        "seed": "42", "id_prefix": "browser-write"
    })
}

fn write_options() -> Value {
    serde_json::json!({ "project_id": "00000000-0000-0000-0000-000000000000" })
}

async fn write_result(
    source: &str,
    generation_options: &Value,
    write_options: &Value,
    fixture: &wasm_bindgen::JsValue,
) -> Value {
    let to_js = |value: &Value| serde::Serialize::serialize(value, &serde_wasm_bindgen::Serializer::json_compatible()).unwrap();
    let result = bts_wasm::write(
        source,
        to_js(generation_options),
        to_js(write_options),
        write_test_callback(fixture),
    )
    .await
    .expect("write must return failures as data");
    serde_wasm_bindgen::from_value(result).unwrap()
}

fn write_state(fixture: &wasm_bindgen::JsValue) -> Value {
    serde_wasm_bindgen::from_value(write_test_state(fixture)).unwrap()
}

#[wasm_bindgen_test]
async fn write_sends_shared_payload_bytes_and_returns_acknowledged_rows() {
    let source = r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    output: "hello",
    input: run_agent.input
});
"#;
    let fixture = write_test_transport("success");
    let generation_options = write_generation_options();
    let result = write_result(source, &generation_options, &write_options(), &fixture).await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        result["value"],
        serde_json::json!({
            "provider": "braintrust", "seed": "42", "trace_count": 2, "event_count": 2,
            "row_ids": ["row-1", "row-2"]
        })
    );
    let state = write_state(&fixture);
    let requests = state["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request["method"], "POST");
    assert_eq!(
        request["path"],
        "/v1/project_logs/00000000-0000-0000-0000-000000000000/insert"
    );
    assert_eq!(request["headers"]["content-type"], "application/json");
    assert_eq!(request["body_is_uint8"], true);
    assert_eq!(request["signal_is_abort"], true);
    assert_eq!(request["timeout_ms"], 30000);
    assert_eq!(
        request["payload"],
        generate_result(source, &generation_options)["value"]["payload"]
    );
    assert_eq!(state["aborted"], 0);
}

#[wasm_bindgen_test]
async fn write_reports_final_http_rejections_without_retrying() {
    let fixture = write_test_transport("rejected");
    let result = write_result(
        r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    input: run_agent.input,
    output: null
});
"#,
        &write_generation_options(),
        &write_options(),
        &fixture,
    )
    .await;
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"]["stage"], "write");
    assert!(result["error"]["message"].as_str().unwrap().contains("400"));
    assert_eq!(
        result["error"]["details"],
        serde_json::json!({ "row_ids": [], "row_count": 0 })
    );
    assert_eq!(write_state(&fixture)["requests"].as_array().unwrap().len(), 1);
    assert!(result.get("value").is_none());
}

#[wasm_bindgen_test]
async fn write_times_out_and_aborts_the_host_request() {
    let fixture = write_test_transport("timeout");
    let mut options = write_options();
    options["request_timeout_ms"] = 10.into();
    options["retry_attempts"] = 1.into();
    let result = write_result(
        r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    input: run_agent.input,
    output: null
});
"#,
        &write_generation_options(),
        &options,
        &fixture,
    )
    .await;
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"]["stage"], "write");
    assert_eq!(result["error"]["details"]["row_count"], 0);
    let state = write_state(&fixture);
    assert_eq!(state["requests"].as_array().unwrap().len(), 1);
    assert_eq!(state["requests"][0]["timeout_ms"], 10);
    assert_eq!(state["aborted"], 1);
}

#[wasm_bindgen_test]
async fn write_rejects_invalid_inputs_and_attachments_before_transport() {
    let good_source = r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    input: run_agent.input,
    output: null
});
"#;
    let mut missing_seed = write_generation_options();
    missing_seed.as_object_mut().unwrap().remove("seed");
    let mut invalid_project = write_options();
    invalid_project["project_id"] = "not-a-project-id".into();
    let mut invalid_retries = write_options();
    invalid_retries["retry_attempts"] = 0.into();
    let mut invalid_timeout = write_options();
    invalid_timeout["request_timeout_ms"] = 0.into();
    for (source, generation_options, options, stage) in [
        (
            r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    output: ,
    input: run_agent.input
});
"#,
            write_generation_options(),
            write_options(),
            "compile",
        ),
        (good_source, missing_seed, write_options(), "options"),
        (good_source, write_generation_options(), invalid_project, "options"),
        (good_source, write_generation_options(), invalid_retries, "options"),
        (good_source, write_generation_options(), invalid_timeout, "options"),
        (
            r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: attachment("missing/report.pdf", "application/pdf"), output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    input: run_agent.input,
    output: null
});
"#,
            write_generation_options(),
            write_options(),
            "write",
        ),
    ] {
        let fixture = write_test_transport("success");
        let result = write_result(source, &generation_options, &options, &fixture).await;
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["error"]["stage"], stage, "{result}");
        assert!(!result["error"]["message"].as_str().unwrap().is_empty());
        assert!(write_state(&fixture)["requests"].as_array().unwrap().is_empty());
        assert!(result.get("value").is_none());
    }
}

#[wasm_bindgen_test]
async fn write_reports_malformed_transport_responses_as_failures() {
    for mode in ["malformed_body", "malformed_response"] {
        let fixture = write_test_transport(mode);
        let result = write_result(
            r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    input: run_agent.input,
    output: null
});
"#,
            &write_generation_options(),
            &write_options(),
            &fixture,
        )
        .await;
        assert_eq!(result["ok"], false, "{mode}: {result}");
        assert_eq!(result["error"]["stage"], "write");
        assert_eq!(result["error"]["details"]["row_count"], 0);
        assert!(!result["error"]["message"].as_str().unwrap().is_empty());
        assert_eq!(write_state(&fixture)["requests"].as_array().unwrap().len(), 1);
        assert!(result.get("value").is_none());
    }
}

#[wasm_bindgen_test]
fn generation_returns_unsafe_javascript_integers_as_serialization_failures() {
    let result = generate_result(
        r#"(agent:provider);
(braintrust:provider);
(run_agent:agent{name: "run"} {input: null, output: run.output});
(run_agent)-|:control|->(run);
(run:task {
    output: 9007199254740992,
    input: run_agent.input
});
"#,
        &serde_json::json!({ "count": 1, "over_ms": 1000, "until_ms": 5000, "seed": "42" }),
    );
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"]["stage"], "serialize");
    assert!(!result["error"]["message"].as_str().unwrap().is_empty());
    assert!(result.get("value").is_none());
}

#[wasm_bindgen_test]
fn generation_preserves_evaluation_diagnostics_and_unicode_byte_ranges() {
    let source = r#"(agent:provider);
(braintrust:provider);
("café 🦀_agent":agent{name: "café 🦀"} {input: [1][range(1, 1)], output: ("café 🦀").output});
("café 🦀_agent")-|:control|->("café 🦀");
("café 🦀":task {
    input: ("café 🦀_agent").input,
    output: null
});
"#;
    let result = generate_result(
        source,
        &serde_json::json!({ "count": 1, "over_ms": 1000, "until_ms": 5000, "seed": "42" }),
    );
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"]["stage"], "generate");
    let diagnostics = result["error"]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1);
    let diagnostic = &diagnostics[0];
    let expression = "[1][range(1, 1)]";
    let start = source.find(expression).unwrap();
    assert_eq!(diagnostic["phase"], "generation");
    assert_eq!(diagnostic["message"], "array index is out of bounds");
    assert_eq!(
        diagnostic["range"],
        serde_json::json!({ "start": start, "end": start + expression.len() })
    );
    assert!(result.get("value").is_none());
}

#[wasm_bindgen_test]
fn generation_preserves_special_json_object_keys() {
    let options = serde_json::json!({ "count": 1, "over_ms": 1000, "until_ms": 5000, "seed": "42" });
    let options = serde::Serialize::serialize(&options, &serde_wasm_bindgen::Serializer::json_compatible()).unwrap();
    let result = bts_wasm::generate(
        r#"(agent:provider);
(braintrust:provider);
(a:agent {input: null, output: run.output}); (a)-|:control|->(run:task {input: a.input, output: {for key in ["__proto__"]: key => {marker: true}}});"#,
        options,
    )
    .expect("generation must return failures as data");
    let json = js_sys::JSON::stringify(&result).unwrap().as_string().unwrap();
    let result: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        result["value"]["payload"]["events"][0]["output"],
        serde_json::json!({ "__proto__": { "marker": true } })
    );
}

#[wasm_bindgen_test]
fn matches_native_seeded_samples() {
    let source = r#"(agent:provider);
(braintrust:provider);
(sampling_agent:agent{name: "sampling"} {input: null, output: sampling.output});
(sampling_agent)-|:control|->(sampling);
(sampling:task {
    output: {integer: range(- 10, 10), choice: choice("alpha", "beta", "gamma"), weighted: weighted(["steady", 3],["burst", 1]), chance: chance(0.5), uuid: uuid(), hex: hex(8), alphanum: alphanum(8)},
    input: sampling_agent.input
});
"#;
    // captured from the native graph generator with the same source and seeds
    let expected = [
        (
            0,
            serde_json::json!([
                {
                    "alphanum": "xPmqcWnK",
                    "chance": true,
                    "choice": "gamma",
                    "hex": "3aeac39b",
                    "integer": -10,
                    "uuid": "7716a6b0-57fa-4abf-90f2-b4af4eb1895d",
                    "weighted": "steady"
                },
                {
                    "alphanum": "WEe2B6k5",
                    "chance": false,
                    "choice": "alpha",
                    "hex": "0507b465",
                    "integer": 1,
                    "uuid": "f181bc38-9f20-4289-b9ac-8ef2fd5ed2fe",
                    "weighted": "steady"
                }
            ]),
        ),
        (
            42,
            serde_json::json!([
                {
                    "alphanum": "f6YAlAGK",
                    "chance": true,
                    "choice": "alpha",
                    "hex": "ee3a65dd",
                    "integer": 7,
                    "uuid": "be441495-4b92-42e6-b219-c0bb24026779",
                    "weighted": "burst"
                },
                {
                    "alphanum": "JPzNAHXW",
                    "chance": false,
                    "choice": "beta",
                    "hex": "d1e35ade",
                    "integer": 10,
                    "uuid": "54a0ae41-a5d1-4e28-b4c8-43c606bb91ab",
                    "weighted": "steady"
                }
            ]),
        ),
        (
            u64::MAX,
            serde_json::json!([
                {
                    "alphanum": "QEzCl4Sp",
                    "chance": false,
                    "choice": "gamma",
                    "hex": "d5932e2f",
                    "integer": 4,
                    "uuid": "6c4df0cf-2991-49be-8851-5c7405478773",
                    "weighted": "steady"
                },
                {
                    "alphanum": "sSI8bngZ",
                    "chance": false,
                    "choice": "beta",
                    "hex": "94b43475",
                    "integer": -3,
                    "uuid": "9815004c-01ef-428e-b375-c2b4906abd56",
                    "weighted": "steady"
                }
            ]),
        ),
    ];
    for (seed, expected) in expected {
        let result = generate_result(
            source,
            &serde_json::json!({
                "count": 2,
                "over_ms": 60000,
                "until_ms": 1_735_689_660_000_u64,
                "seed": seed.to_string(),
            }),
        );
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["value"]["trace_count"], 2);
        assert_eq!(result["value"]["event_count"], 2);
        let outputs: Vec<_> = result["value"]["payload"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["output"].clone())
            .collect();
        assert_eq!(Value::Array(outputs), expected, "seed {seed}");
    }
}

#[wasm_bindgen_test]
fn language_composition_matches_native_samples() {
    let source = r#"(agent:provider);
(braintrust:provider);
(language_agent:agent{name: "language"} {input: null, output: language.output});
(language_agent)-|:control|->(language);
(language:task {
    output: {rendered: render("{{{name}}}: {n} {ok} {name}", {name: "Zoë", n: 2, ok: true}), literal: render("{text}", {text: "{untouched}"}), composed: compose([null, "", "hello", " world "]), nested: compose(["Hi!", compose(sample(["one", "two"], 2), ", ")]), empty: compose([null, ""]), selected: language.local.selected, reused: language.local.selected, duplicates: sample(["same", "same"], 2), zero: sample([], 0)},
    input: language_agent.input,
    local: {selected: sample([0, 1, 2, 3, 4, 5], 3)}
});
"#;
    let options = serde_json::json!({ "count": 32, "over_ms": 3600000, "until_ms": 86400000, "seed": "42" });
    let result = generate_result(source, &options);
    assert_eq!(result["ok"], true, "{result}");
    let output = &result["value"]["payload"]["events"][0]["output"];
    assert_eq!(output["selected"], serde_json::json!([1, 3, 5]));
    assert_eq!(output["selected"], output["reused"]);
    assert_eq!(output["rendered"], "{Zoë}: 2 true Zoë");
    assert_eq!(output["composed"], "hello  world ");
    assert_eq!(output["nested"], "Hi! one, two");
    for expression in [r#"render("{missing}", {})"#, "compose([1])", "sample([1], 2)"] {
        let source = format!(
            r#"(agent:provider);
(braintrust:provider);
(a:agent {{input: null, output: t.output}}); (a)-|:control|->(t:task {{input: a.input, output: {expression}}});"#
        );
        let result = generate_result(&source, &options);
        assert_eq!(result["ok"], false, "{expression}");
    }
}

#[wasm_bindgen_test]
fn graph_fixture_runs_cycles_weighted_splits_and_joins() {
    let source = include_str!("fixtures/valid.bt");
    let options = serde_json::json!({"count": 1, "over_ms": 60000, "until_ms": 3600000, "seed": "42"});
    let generated = generate_result(source, &options);
    assert_eq!(generated["ok"], true, "{generated}");
    let events = generated["value"]["payload"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 9);
    assert_eq!(events[1]["output"], 1);
    assert_eq!(events[2]["output"], 2);
    assert_eq!(events[0]["output"], events[8]["output"]);
    assert_eq!(
        events[8]["output"],
        serde_json::json!([
            {"edge": "to_coverage", "value": {"route": "backup", "covered": true}},
            {"edge": "to_records", "value": {"attempts": 2, "found": true}},
        ])
    );
    let primary = generate_result(
        source,
        &serde_json::json!({"count": 1, "over_ms": 60000, "until_ms": 3600000, "seed": "1"}),
    );
    assert_eq!(
        primary["value"]["payload"]["events"][8]["output"][0]["value"]["route"],
        "primary"
    );
    for lang in ["python", "typescript"] {
        let built = build_result(source, &serde_json::json!({"target": "agent", "lang": lang}));
        assert_eq!(built["ok"], true, "{built}");
        assert!(
            built["value"]["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|file| !file["path"].as_str().unwrap().contains("runtime")
                    && file["contents"].as_str().unwrap().contains("cycle max_traversals exceeded"))
        );
    }
    let failed = generate_result(&source.replace("max_traversals: 3", "max_traversals: 0"), &options);
    assert_eq!(failed["ok"], false, "{failed}");
    assert_eq!(failed["error"]["stage"], "generate");
    assert!(failed.get("value").is_none());
    assert_eq!(
        validate(&source.replace("service: \"patients\"", "unknown: \"patients\""))["valid"],
        false
    );
}

#[wasm_bindgen_test]
fn a_kind_named_as_a_provider_kind_is_the_authors() {
    // the provider's kind goes by its qualified name, so the author's declaration is no conflict
    for kind in ["span", "task"] {
        let result = validate(&format!("+({kind}:vertex);"));
        assert_eq!(result["valid"], true, "{result}");
        assert_eq!(result["diagnostics"], serde_json::json!([]));
    }
}

#[wasm_bindgen_test]
fn validates_graph_predicates_alongside_a_scorer() {
    let source = r#"(agent:provider);
(braintrust:provider);
(g:graph{class:[{kind:"complete", on:"underlying-simple"}]}
        (a:vertex)-|:link|->(b:vertex)-|:link|->(c:vertex)-|:link|->(a),);
        (quality:scorer {score: 1});"#;
    assert_eq!(validate(source)["valid"], true);
    let invalid = source.replace(r#"{kind:"complete", on:"underlying-simple"}"#, r#""complete-digraph""#);
    let result = validate(&invalid);
    assert_eq!(result["valid"], false);
    assert!(result["diagnostics"][0].to_string().contains("complete-digraph"));
}

#[wasm_bindgen_test]
fn validates_grouped_pattern_results() {
    let source = r#"
        (agent:provider);
(braintrust:provider);
(origin:vertex)-|north:link, south:link|->(town:vertex);
        (q:vars {rows: /:all {group:t, select:{town:t, n:count()}, having:n>=2}
            (origin)-|road:link|->(t:vertex)/, destination:q.rows[0].town});
        (quality:scorer {score:1});
    "#;
    assert_eq!(validate(source), serde_json::json!({"valid":true,"diagnostics":[]}));
    assert_eq!(validate(&source.replace("town:t", "town:road"))["valid"], false);
}

#[wasm_bindgen_test]
fn validates_a_tree_without_a_consumer() {
    let tree = r#"(tree_fixture:graph{class:["tree"]} (a:vertex)-|road:link|-(b:vertex));"#;
    assert_eq!(validate(tree)["valid"], true);
    let files = js_sys::Object::new();
    js_sys::Reflect::set(&files, &"tree.bt".into(), &tree.into()).unwrap();
    let result: Value = serde_wasm_bindgen::from_value(bts_wasm::validate_files(files.clone().into()).unwrap()).unwrap();
    assert_eq!(result["valid"], true);
    let options = serde_json::json!({"count":1,"over_ms":1000,"seed":"42"});
    let options = serde::Serialize::serialize(&options, &serde_wasm_bindgen::Serializer::json_compatible()).unwrap();
    let result: Value = serde_wasm_bindgen::from_value(bts_wasm::generate_files(files.into(), options).unwrap()).unwrap();
    assert_eq!(result["error"]["stage"], "generate", "{result}");
    let diagnostic = &result["error"]["diagnostics"][0];
    assert_eq!(diagnostic["source"], "tree.bt");
    assert_eq!(diagnostic["range"], serde_json::json!({"start":0,"end":tree.len()-1}));
}
