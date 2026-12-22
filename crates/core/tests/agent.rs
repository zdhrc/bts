use bts_core::mocking::{ScorerLang, code, data};
use bts_core::providers::agent::Bundle;
use bts_core::providers::braintrust::{self, mocking::code::CodeTarget};
use bts_core::providers::{Contributor, Provider, With, time, world};
use bts_lang::semantics::{Source, compile_module_with_provider};
use serde_json::{Value, json};
use std::{
    fs,
    process::Command,
    time::{Duration, UNIX_EPOCH},
};

const SOURCE: &str = r#"# shared mock data and mock code case
+(intake_request:vertex {patient_id: {type: "any"}})-|:extends|->(task);
+(patient_lookup:vertex {patient_id: {type: "string"}})-|:extends|->(tool);

(intake:agent {
    input: {patient_id: "p-123"},
    output: request.output,
});

(intake)-|:control|->(request:intake_request {
    patient_id: ~|:data {self.input.patient_id}|~>,
    input: intake.input,
    output: lookup.output,
});

(request)-|:calls|->(lookup:patient_lookup {
    patient_id: <~,
    input: {patient_id: self.patient_id},
    output: {patient_id: self.patient_id, found: true},
});
"#;

// the providers a host selects: braintrust lowers, world adds its kinds and functions
const SELECTED: With<With<braintrust::Provider, world::Bundle>, time::Bundle> =
    With(With(braintrust::PROVIDER, world::Bundle), time::Bundle);

fn lower(source: &str) -> Result<bts_core::mocking::Model, String> {
    let graph = compile_module_with_provider(
        Source {
            name: "agent.bt",
            text: source,
        },
        &SELECTED.schema(),
        false,
    )
    .unwrap_or_else(|errors| panic!("{errors:#?}"));
    let lowered = SELECTED.lower(&graph, SELECTED.functions()).map_err(|diag| diag.what)?;
    // every read of every agent these tests lower resolves where a run finds it
    reads::agree("agent.rs", &graph);
    Ok(lowered)
}

use crate::reads;

#[test]
fn intake_fixture_routes_known_and_unknown_patients() {
    let fixture = include_str!("fixtures/agent.bt");
    for (patient, route, department) in [("p-123", "schedule", "scheduling"), ("p-999", "register", "registration")] {
        let source = fixture.replacen("patient_id: \"p-123\"", &format!("patient_id: \"{patient}\""), 1);
        let model = lower(&source).unwrap();
        let batch = data::generate(
            model.clone(),
            1,
            Duration::from_secs(60),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(3600),
            42,
        )
        .unwrap();
        assert_eq!(batch.trace_count, 1);
        assert_eq!(
            batch.events.iter().map(|event| event.name.as_str()).collect::<Vec<_>>(),
            ["request", "lookup", route, "reply"]
        );
        let expected = batch.events[0].output.as_ref().unwrap().project(&()).unwrap();
        assert_eq!(expected["department"], department);
        assert_eq!(batch.events[3].output, batch.events[0].output);
        for event in &batch.events[1..] {
            assert_eq!(event.span_parents.as_ref(), [batch.events[0].span_id.clone()]);
        }
        for (lang, program, file, runner) in [
            (
                ScorerLang::Python,
                "python3",
                "check.py",
                "import json\nfrom agents.intake.agent import run_details\nprint(json.dumps(run_details()))",
            ),
            (
                ScorerLang::Typescript,
                "node",
                "check.mts",
                "import {runDetails} from './agents/intake/agent.mts'; console.log(JSON.stringify(runDetails()));",
            ),
        ] {
            let result = execute_generated(&model, lang, program, file, runner);
            assert_eq!(result["output"], expected);
            assert_eq!(
                result["spans"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|span| span["name"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["request", "lookup", route, "reply"]
            );
        }
    }
}

#[test]
fn graph_agent_generates_spans_and_runnable_code() {
    check_agent(SOURCE, false);
}

#[test]
fn graph_agent_preserves_sibling_progression_and_inherited_kinds() {
    let source = SOURCE
        .replace("intake:agent", "intake:intake_kind")
        .replace("lookup:patient_lookup", "lookup:lookup_kind")
        .replace("output: lookup.output", "output: finish.output");
    let source = format!(
        r#"+(intake_kind:vertex)-|:extends|->(agent); +(lookup_kind:vertex)-|:extends|->(patient_lookup);
{source}
(lookup)-|:control|->(finish:tool {{input: intake.input, output: {{patient_id: self.input.patient_id, found: true}}}});
"#
    );
    check_agent(&source, true);
}

fn check_agent(source: &str, sibling: bool) {
    let model = lower(source).unwrap();
    let batch = data::generate(
        model.clone(),
        1,
        Duration::from_secs(60),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(3600),
        42,
    )
    .unwrap();
    assert_eq!(batch.trace_count, 1);
    assert_eq!(batch.events.len(), if sibling { 3 } else { 2 });
    let parent = &batch.events[0];
    let child = &batch.events[1];
    assert_eq!(parent.name, "request");
    assert_eq!(child.name, "lookup");
    assert_eq!(child.span_parents.as_ref(), std::slice::from_ref(&parent.span_id));
    assert_eq!(child.root_span_id, parent.span_id);
    assert!(parent.start <= child.start && parent.end >= child.end);
    assert_eq!(
        parent.output.as_ref().unwrap().project(&()).unwrap(),
        json!({"patient_id": "p-123", "found": true})
    );
    assert_eq!(child.output, parent.output);

    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let (program, file, runner) = match lang {
            ScorerLang::Python => (
                "python3",
                "check.py",
                r#"
import json
from agents.intake.agent import run, run_details, run_traced
records = []
class Logger:
    def __init__(self, name=None): self.name = name
    def start_span(self, name, **kwargs):
        records.append(["start", name, self.name])
        return Logger(name)
    def log(self, **fields): records.append(["log", self.name, fields])
    def end(self, **kwargs): records.append(["end", self.name])
value = {"patient_id": "p-456"}
print(json.dumps({"default": run_details(), "supplied": run(value), "traced": run_traced(Logger(), value), "records": records}))
"#,
            ),
            ScorerLang::Typescript => (
                "node",
                "check.mts",
                r#"
import {run, runDetails, runTraced} from "./agents/intake/agent.mts";
const records: any[] = [];
class Logger {
    name: string | null;
    constructor(name: string | null = null) {this.name = name;}
    startSpan({name}: {name: string}) {records.push(["start", name, this.name]); return new Logger(name);}
    log(fields: unknown) {records.push(["log", this.name, fields]);}
    end() {records.push(["end", this.name]);}
}
const value = {patient_id: "p-456"};
console.log(JSON.stringify({default: runDetails(), supplied: run(value), traced: runTraced(new Logger(), value), records}));
"#,
            ),
        };
        let result = execute_generated(&model, lang, program, file, runner);
        // the agent provider's own target builds the same agent with no logger, and it runs the same
        let plain = match lang {
            ScorerLang::Python => {
                r#"
import json
from agents.intake import agent as intake_agent
from agents.intake.agent import run, run_details
print(json.dumps({"default": run_details(), "supplied": run({"patient_id": "p-456"}), "traced": hasattr(intake_agent, "run_traced")}))
"#
            }
            ScorerLang::Typescript => {
                r#"
import * as agent from "./agents/intake/agent.mts";
console.log(JSON.stringify({default: agent.runDetails(), supplied: agent.run({patient_id: "p-456"}), traced: "runTraced" in agent}));
"#
            }
        };
        let plain = execute_built(&model, lang, program, file, plain, &bts_core::providers::agent::CodeTarget);
        assert_eq!(plain["default"], result["default"]);
        assert_eq!(plain["supplied"], result["supplied"]);
        assert_eq!(plain["traced"], json!(false));
        assert_eq!(
            result["default"]["output"],
            parent.output.as_ref().unwrap().project(&()).unwrap()
        );
        assert_eq!(result["default"]["spans"].as_array().unwrap().len(), batch.events.len());
        assert_eq!(result["default"]["spans"][1]["parent"], 0);
        assert_eq!(result["supplied"], json!({"patient_id": "p-456", "found": true}));
        assert_eq!(result["traced"], result["supplied"]);
        let records = result["records"].as_array().unwrap();
        let lifecycle: Vec<_> = records.iter().filter(|record| record[0] != "log").cloned().collect();
        let mut expected = vec![
            json!(["start", "request", null]),
            json!(["start", "lookup", "request"]),
            json!(["end", "lookup"]),
        ];
        if sibling {
            expected.extend([json!(["start", "finish", "request"]), json!(["end", "finish"])]);
            assert!(batch.events[1].end <= batch.events[2].start);
        }
        expected.push(json!(["end", "request"]));
        assert_eq!(lifecycle, expected);
    }
}

fn execute_generated(model: &bts_core::mocking::Model, lang: ScorerLang, program: &str, file: &str, runner: &str) -> Value {
    execute_built(model, lang, program, file, runner, &CodeTarget::new("local-test"))
}

fn execute_built(
    model: &bts_core::mocking::Model,
    lang: ScorerLang,
    program: &str,
    file: &str,
    runner: &str,
    target: &impl code::AgentTarget,
) -> Value {
    let directory = std::env::temp_dir().join(format!("bts-agent-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&directory).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(directory.clone());
    let assembly = code::assemble_agents(model, lang, target).unwrap();
    for file in &assembly.files {
        let path = directory.join(&file.name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &file.contents).unwrap();
    }
    // an llm step counts its tokens, and the tokenizer is not installed where the tests run
    // these stand-ins count words, so token metrics here are not real counts
    fs::write(directory.join("src/tiktoken.py"), "def get_encoding(name):\n    class Words:\n        def encode_ordinary(self, text): return text.split()\n    return Words()\n").unwrap();
    let tokenizer = directory.join("node_modules/js-tiktoken");
    fs::create_dir_all(&tokenizer).unwrap();
    fs::write(tokenizer.join("package.json"), r#"{"type":"module","exports":"./index.mjs"}"#).unwrap();
    fs::write(
        tokenizer.join("index.mjs"),
        "export function getEncoding() { return {encode: text => text.split(/\\s+/).filter(Boolean)}; }\n",
    )
    .unwrap();
    let path = directory.join("src").join(file);
    fs::write(&path, runner).unwrap();
    let output = Command::new(program).arg(&path).output().expect("local language runtime");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn graph_agent_rejects_invalid_parenting_and_unsupported_flow() {
    let missing = SOURCE.replace(
        "patient_id: ~|:data {self.input.patient_id}|~>",
        "patient_id: self.input.patient_id",
    );
    let errors = Bundle.compile_module(&missing, false).unwrap_err();
    assert!(errors.iter().any(|error| error.what.contains("must give the field")));

    for (source, message) in [
        (
            SOURCE.replace("(request)-|:calls|", "(request)-|:control|"),
            "`lookup` has no parent span, go down from `request` with a `calls` edge, or indent this line under the step it follows",
        ),
        (
            format!(
                "{SOURCE}\n(request)-|:calls|->(other:intake_request {{patient_id: ~|:data {{request.patient_id}}|~>, output: 1}}); (other)-|:calls|->(lookup);"
            ),
            "`lookup` is reached under different parent spans, `request` and `other`",
        ),
        (
            format!("{SOURCE}\n(intake)-|:contains|->(lookup);"),
            "agent membership comes from the entry edge, remove this `contains` edge",
        ),
        (
            SOURCE.replace(
                "(intake)-|:control|->(request:intake_request ",
                "(intake)-|:calls|->(request:intake_request ",
            ),
            "an agent emits no span, enter its first step with a `control` edge",
        ),
        (
            SOURCE.replace("found: true}", "found: true, under: context.parent}"),
            "`context.parent` is supplied to the provider and cannot be read by a field",
        ),
        (format!("{SOURCE}\n(lookup)-|:control|->(request);"), "cycle edges"),
        (format!("{SOURCE}\n(request)-|:control|->(lookup);"), "multiple control"),
    ] {
        let error = lower(&source).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn graph_bindings_cache_samples_per_invocation() {
    let source = SOURCE
        .replace("patient_id: <~,", "patient_id: <~, local: {token: hex(8)},")
        .replace(
            "found: true",
            "found: true, first: self.local.token, second: self.local.token",
        );
    let generate = || {
        let mut batch = data::generate(
            lower(&source).unwrap(),
            3,
            Duration::from_secs(60),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(3600),
            42,
        )
        .unwrap();
        batch.assign_stable_ids("graph-sampling");
        batch
    };
    let batch = generate();
    assert_eq!(batch, generate());
    let mut tokens = std::collections::HashSet::new();
    for event in batch.events.iter().filter(|event| event.span_parents.is_empty()) {
        let output = event.output.as_ref().unwrap();
        assert_eq!(output["first"], output["second"]);
        tokens.insert(output["first"].as_str().unwrap());
    }
    assert_eq!(tokens.len(), 3);
}

#[test]
fn typed_propagation_is_checked_by_data_and_generated_code() {
    for (ty, value) in [
        ("string", "\"patient\""),
        ("number", "42"),
        ("boolean", "true"),
        ("array", "[1]"),
        ("object", "{}"),
    ] {
        for valid in [true, false] {
            let value = if valid { value } else { "null" };
            let source = format!(
                "+(checked_tool:vertex {{patient_id: {{type: \"{ty}\"}}}})-|:extends|->(tool);\n{}",
                SOURCE
                    .replace("lookup:patient_lookup", "lookup:checked_tool")
                    .replace("\"p-123\"", value)
            );
            let model = lower(&source).unwrap();
            let result = data::generate(
                model.clone(),
                1,
                Duration::from_secs(60),
                data::Distribution::Even,
                UNIX_EPOCH + Duration::from_secs(3600),
                42,
            );
            if valid {
                assert!(result.is_ok(), "{result:?}");
            } else {
                let data::Error::Plan(error) = result.unwrap_err() else {
                    panic!("expected evaluation failure")
                };
                assert_eq!(error.kind(), data::EvaluationErrorKind::SchemaTypeMismatch);
                assert_eq!(&source[error.range.start..error.range.end], "<~");
            }
            let py = r#"
import json
from agents.intake.agent import run
try:
    run()
    print(json.dumps({"valid": True}))
except TypeError as error:
    print(json.dumps({"valid": False, "error": str(error)}))
"#;
            let ts = r#"
import {run} from "./agents/intake/agent.mts";
try {run(); console.log(JSON.stringify({valid: true}));}
catch(error) {if (!(error instanceof TypeError)) throw error; console.log(JSON.stringify({valid: false, error: error.message}));}
"#;
            for (lang, program, file, runner) in [
                (ScorerLang::Python, "python3", "check.py", py),
                (ScorerLang::Typescript, "node", "check.mts", ts),
            ] {
                let result = execute_generated(&model, lang, program, file, runner);
                assert_eq!(result["valid"], valid, "{ty}: {result}");
                if !valid {
                    assert!(result["error"].as_str().unwrap().contains(ty));
                }
            }
        }
    }
}

#[test]
fn agent_result_does_not_overwrite_span_output() {
    for root_output in ["output: \"request accepted\",", ""] {
        let source = SOURCE
            .replace("output: request.output", "output: {reply: lookup.output}")
            .replace("output: lookup.output,", root_output);
        let model = lower(&source).unwrap();
        let batch = data::generate(
            model.clone(),
            1,
            Duration::from_secs(60),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(3600),
            42,
        )
        .unwrap();
        let expected = if root_output.is_empty() {
            None
        } else {
            Some(data::Value::from("request accepted"))
        };
        assert_eq!(batch.events[0].output, expected);
        let py = "import json\nfrom agents.intake.agent import run_details\nprint(json.dumps(run_details({\"patient_id\": \"p-789\"})))";
        let ts = "import {runDetails} from './agents/intake/agent.mts'; console.log(JSON.stringify(runDetails({patient_id: 'p-789'})));";
        for (lang, program, file, runner) in [
            (ScorerLang::Python, "python3", "check.py", py),
            (ScorerLang::Typescript, "node", "check.mts", ts),
        ] {
            let details = execute_generated(&model, lang, program, file, runner);
            assert_eq!(details["output"], json!({"reply": {"patient_id": "p-789", "found": true}}));
            if root_output.is_empty() {
                assert!(details["spans"][0].get("output").is_none());
            } else {
                assert_eq!(details["spans"][0]["output"], "request accepted");
            }
            assert_eq!(details["spans"][1]["output"], details["output"]["reply"]);
        }
    }
}

#[test]
fn guarded_splits_select_the_same_spans_in_data_and_code() {
    let source = r#"
(intake:agent {input: {route: "lookup"}, output: request.output});
(intake)-|:control|->(request:task {
    input: intake.input,
    output: self.input.route == "lookup" ? lookup.output: self.input.route == "fallback" ? fallback.output: "none",
})
    =|:exclusive|=>[
        -|:calls{guard: source.input.route == "lookup"}|->(lookup:tool {output: "found"}),
        -|:calls{guard: source.input.route == "fallback"}|->(fallback:tool {output: "deferred"}),
    ];
"#;
    for (route, result, count) in [("lookup", "found", 2), ("fallback", "deferred", 2), ("other", "none", 1)] {
        let source = source.replacen("route: \"lookup\"", &format!("route: \"{route}\""), 1);
        let model = lower(&source).unwrap();
        let batch = data::generate(
            model.clone(),
            1,
            Duration::from_secs(60),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(3600),
            42,
        )
        .unwrap();
        assert_eq!(batch.events.len(), count);
        assert_eq!(batch.events[0].output.as_ref().unwrap(), &data::Value::from(result));
        let py = "import json\nfrom agents.intake.agent import run_details\nprint(json.dumps(run_details()))";
        let ts = "import {runDetails} from './agents/intake/agent.mts'; console.log(JSON.stringify(runDetails()));";
        for (lang, program, file, runner) in [
            (ScorerLang::Python, "python3", "check.py", py),
            (ScorerLang::Typescript, "node", "check.mts", ts),
        ] {
            let details = execute_generated(&model, lang, program, file, runner);
            assert_eq!(details["output"], result);
            assert_eq!(details["spans"].as_array().unwrap().len(), count);
            if count == 2 {
                assert_eq!(details["spans"][1]["name"], route);
            }
        }
    }
    let overlapping = source
        .replace("exclusive", "inclusive")
        .replace("source.input.route == \"fallback\"", "true");
    let model = lower(&overlapping).unwrap();
    let batch = data::generate(
        model,
        1,
        Duration::from_secs(60),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(3600),
        42,
    )
    .unwrap();
    assert_eq!(batch.events.len(), 3);
}

#[test]
fn scorer_vertex_supports_span_and_callable_behaviors() {
    use bts_core::mocking::ScorerKind;
    use code::Emitter;
    let source = r#"
+(comparison:vertex{open:true})
    -|:extends|->(vars)
    -|:requires{output:{type:"any"}, expected:{type:"any"}}|->(context);
(values:comparison {actual: ~|:data {context.output}|~>, target: context.expected});
(result:vars {actual: <~|(values).actual|~, matches: self.actual == values.target});
(checks:list)=|:each{items:[values.actual, values.target]}|=>[
    -|:control|->(:given{value:context.item == "yes"}),
];
(checker:agent {input: "yes", output: root.output});
(checker)-|:control|->(root:task {input: checker.input, output: self.input, expected: "yes"});
(root)-|:calls{guard: source.input != "skip"}|->(quality:scorer{file: "checks"} {
    score: result.matches && !contains(checks.items, false) ? 1: 0,
    reason: "compared output to expected",
    evidence: {checks:checks.items},
});
"#;
    let model = lower(source).unwrap();
    let batch = data::generate(
        model.clone(),
        1,
        Duration::from_secs(60),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(3600),
        42,
    )
    .unwrap();
    assert_eq!(batch.events.len(), 2);
    assert_eq!(batch.events[1].name, "quality");
    assert_eq!(
        batch.events[1].output.as_ref().unwrap().project(&()).unwrap(),
        json!({"score": 1.0})
    );
    assert_eq!(model.scorers.len(), 1);
    assert_eq!(model.scorers[0].file.as_deref(), Some("checks"));
    let ScorerKind::Code { score, steps } = &model.scorers[0].kind else {
        panic!("code scorer")
    };
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let module = code::languages::Languages
            .emit(
                lang,
                &[code::Item {
                    vertex: Some(model.scorers[0].vertex),
                    name: "quality",
                    slug: "quality",
                    score,
                    steps,
                    graph: &model.walked.graph,
                    functions: model.functions,
                }],
            )
            .unwrap();
        let dir = std::env::temp_dir().join(format!("bts-scorer-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let (program, file, call) = match lang {
            ScorerLang::Python => (
                "python3",
                "check.py",
                "\nimport json\nprint(json.dumps(quality(output='yes', expected='yes')))\n",
            ),
            ScorerLang::Typescript => (
                "node",
                "check.mts",
                "\nconsole.log(JSON.stringify(quality({output: 'yes', expected: 'yes'})))\n",
            ),
        };
        let path = dir.join(file);
        let call = call.replace("quality(", &format!("{}(", module.functions[0]));
        fs::write(&path, format!("{}{call}", module.source)).unwrap();
        let output = Command::new(program).arg(path).output().unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["score"], 1);
        assert_eq!(value["metadata"]["evidence"]["checks"], json!([true, true]));
        let (program, file, runner) = match lang {
            ScorerLang::Python => (
                "python3",
                "check.py",
                "from agents.checker.agent import run_details\nimport json\nprint(json.dumps(run_details()))\n",
            ),
            ScorerLang::Typescript => (
                "node",
                "check.mts",
                "import {runDetails} from './agents/checker/agent.mts'\nconsole.log(JSON.stringify(runDetails()))\n",
            ),
        };
        let value = execute_generated(&model, lang, program, file, runner);
        assert_eq!(value["output"], "yes");
        assert_eq!(value["spans"][0]["scores"]["quality"], 1);
        assert_eq!(value["spans"][1]["output"]["score"], 1);
        assert_eq!(value["spans"][1]["metadata"]["reason"], "compared output to expected");
        assert_eq!(value["spans"][1]["metadata"]["evidence"]["checks"], json!([true, true]));
    }
    let standalone = lower("(quality:scorer {score: context.output == context.expected ? 1 : 0});").unwrap();
    assert!(standalone.agents.is_empty());
    assert_eq!(standalone.scorers.len(), 1);
}

#[test]
fn a_join_groups_results_and_rejects_missing_inputs() {
    let source = r#"
(joined:agent {input: true, output: finish.output});
(joined)-|:control|->(root:task {input: joined.input});
(root)
    =|:inclusive|=>[
        -|first:calls{guard: source.input}|->(left_task:tool {output: "first"}),
        -|second:calls|->(right_task:tool {output: "second"}),
    ]
        [|second|, |first|]=|:synchronize{observe: "result"}|=>(finish:task {output: context.arrivals});
"#;
    let expected = json!([{"edge": "second", "value": "second"}, {"edge": "first", "value": "first"}]);
    let model = lower(source).unwrap();
    let batch = data::generate(
        model.clone(),
        1,
        Duration::from_secs(60),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(3600),
        42,
    )
    .unwrap();
    assert_eq!(batch.events[3].output.as_ref().unwrap().project(&()).unwrap(), expected);
    let missing = lower(&source.replace("input: true", "input: false")).unwrap();
    let error = data::generate(
        missing,
        1,
        Duration::from_secs(60),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(3600),
        42,
    )
    .unwrap_err();
    assert!(error.to_string().contains("missing listed input"), "{error}");
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let (program, file, runner) = match lang {
            ScorerLang::Python => (
                "python3",
                "check.py",
                r#"
from agents.joined.agent import run
import json
ok = run(True)
try:
    run(False)
    raise AssertionError("missing arrival was accepted")
except ValueError as error:
    assert "missing listed input" in str(error)
print(json.dumps(ok))
"#,
            ),
            ScorerLang::Typescript => (
                "node",
                "check.mts",
                r#"
import {run} from './agents/joined/agent.mts';
const ok = run(true);
try {run(false); throw new Error('missing arrival was accepted');}
catch (error) {if (!String(error).includes('missing listed input')) throw error;}
console.log(JSON.stringify(ok));
"#,
            ),
        };
        assert_eq!(execute_generated(&model, lang, program, file, runner), expected);
    }
}

#[test]
fn each_materializes_distinct_occurrences() {
    let source = r#"
(batch:agent {input: ["a", "b", "c"], output: "done"});
(batch)-|:control|->(root:task {input: batch.input});
(root)
    =|:each{items: source.input}|=>[
        -|:calls|->(work:tool {input: context.item, output: {value: self.input, index: context.index}}),
    ];
"#;
    let model = lower(source).unwrap();
    let batch = data::generate(
        model.clone(),
        1,
        Duration::from_secs(60),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(3600),
        42,
    )
    .unwrap();
    assert_eq!(batch.events.len(), 4);
    for (index, event) in batch.events.iter().skip(1).enumerate() {
        assert_eq!(
            event.output.as_ref().unwrap().project(&()).unwrap(),
            json!({"value": (["a", "b", "c"][index]), "index": index})
        );
    }
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let (program, file, runner) = match lang {
            ScorerLang::Python => (
                "python3",
                "check.py",
                "from agents.batch.agent import run_details\nimport json\nprint(json.dumps(run_details()))\n",
            ),
            ScorerLang::Typescript => (
                "node",
                "check.mts",
                "import {runDetails} from './agents/batch/agent.mts';\nconsole.log(JSON.stringify(runDetails()));\n",
            ),
        };
        let result = execute_generated(&model, lang, program, file, runner);
        assert_eq!(result["spans"].as_array().unwrap().len(), 4);
        for index in 0..3 {
            assert_eq!(
                result["spans"][index + 1]["output"],
                json!({"value": (["a", "b", "c"][index]), "index": index})
            );
        }
    }
}

#[test]
fn each_preserves_instance_scope_and_empty_groups() {
    let source = r#"
(batch:agent {input: 3, output: "done"});
(batch)-|:control|->(root:task {input: batch.input});
(root)
    =|:each{items: 0..source.input - 1}|=>[
        -|:calls|->(work:tool {
            local: {token: hex(8)},
            output: {index: context.index, count: context.count, first: self.local.token, second: self.local.token},
        }),
    ];
"#;
    let model = lower(source).unwrap();
    let batch = data::generate(
        model.clone(),
        1,
        Duration::from_secs(60),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(3600),
        42,
    )
    .unwrap();
    assert_eq!(batch.events.len(), 4);
    let mut tokens = std::collections::HashSet::new();
    for (index, event) in batch.events.iter().skip(1).enumerate() {
        let output = event.output.as_ref().unwrap().project(&()).unwrap();
        assert_eq!(output["index"], index);
        assert_eq!(output["count"], 3);
        assert_eq!(output["first"], output["second"]);
        tokens.insert(output["first"].as_str().unwrap().to_owned());
    }
    assert_eq!(tokens.len(), 3);
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let (program, file, runner) = match lang {
            ScorerLang::Python => (
                "python3",
                "check.py",
                "from agents.batch.agent import run_details\nimport json\nprint(json.dumps([run_details(3), run_details(0)]))\n",
            ),
            ScorerLang::Typescript => (
                "node",
                "check.mts",
                "import {runDetails} from './agents/batch/agent.mts';\nconsole.log(JSON.stringify([runDetails(3), runDetails(0)]));\n",
            ),
        };
        let result = execute_generated(&model, lang, program, file, runner);
        assert_eq!(result[0]["spans"].as_array().unwrap().len(), 4);
        assert_eq!(result[1]["spans"].as_array().unwrap().len(), 1);
        let mut tokens = std::collections::HashSet::new();
        for index in 0..3 {
            let output = &result[0]["spans"][index + 1]["output"];
            assert_eq!(output["index"], index);
            assert_eq!(output["count"], 3);
            assert_eq!(output["first"], output["second"]);
            tokens.insert(output["first"].as_str().unwrap());
        }
        assert_eq!(tokens.len(), 3);
    }
}

#[test]
fn the_history_of_an_each_contains_only_completed_earlier_instances() {
    let source = r#"
(history_agent:agent {input: 3, output: "done"});
(history_agent)-|:control|->(root:task {input: history_agent.input});
(root)
    =|:each{items: 0..source.input - 1}|=>[
        -|:calls|->(turn:task {
            input: context.history.turn,
            output: context.index,
        }),
    ];
"#;
    for nested in [false, true] {
        let source = if nested {
            source.replace(
                "(root)\n    =|:each",
                "(root)=|:each{items: 0..1}|=>[-|:calls|->(group:task {input: root.input})];\n(group)\n    =|:each",
            )
        } else {
            source.to_owned()
        };
        let model = lower(&source).unwrap();

        let batch = data::generate(
            model.clone(),
            1,
            Duration::from_secs(60),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(3600),
            42,
        )
        .unwrap();
        assert_eq!(
            batch.events.iter().filter(|event| event.name == "turn").count(),
            if nested { 6 } else { 3 }
        );
        for (position, event) in batch.events.iter().filter(|event| event.name == "turn").enumerate() {
            let index = position % 3;
            let input = event.input.as_ref().unwrap().project(&()).unwrap();
            assert_eq!(input.as_array().unwrap().len(), index);
            for earlier in 0..index {
                assert_eq!(input[earlier]["output"], earlier);
            }
        }
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let (program, file, runner) = match lang {
                ScorerLang::Python => (
                    "python3",
                    "check.py",
                    "from agents.history.agent import run_details\nimport json\nprint(json.dumps(run_details()))\n",
                ),
                ScorerLang::Typescript => (
                    "node",
                    "check.mts",
                    "import {runDetails} from './agents/history/agent.mts';\nconsole.log(JSON.stringify(runDetails()));\n",
                ),
            };
            let result = execute_generated(&model, lang, program, file, runner);
            for (position, span) in result["spans"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|span| span["name"] == "turn")
                .enumerate()
            {
                let index = position % 3;
                let input = &span["input"];
                assert_eq!(input.as_array().unwrap().len(), index);
                for earlier in 0..index {
                    assert_eq!(input[earlier]["output"], earlier);
                }
            }
        }
    }
}

#[test]
fn weighted_splits_select_once_and_allow_no_selection() {
    let source = r#"
(router:agent {input: {enabled: true, weight: 8}, output: root.output});
(router)-|:control|->(root:task {input: router.input, output: "done"});
(root) =|:exclusive|=>[
    -|:calls{weight: source.input.weight, guard: source.input.enabled}|->(a:tool {output: "a"}),
    -|:calls{weight: 2, guard: source.input.enabled}|->(b:tool {output: "b"}),
];
"#;
    let model = lower(source).unwrap();
    let run = |model| {
        data::generate(
            model,
            100,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            42,
        )
        .unwrap()
    };
    let batch = run(model.clone());
    assert_eq!(batch.events.len(), 200);
    let choices: Vec<_> = batch
        .events
        .iter()
        .filter(|event| event.name != "root")
        .map(|event| event.name.clone())
        .collect();
    assert!(choices.contains(&"a".into()) && choices.contains(&"b".into()));
    assert_eq!(
        choices,
        run(model.clone())
            .events
            .iter()
            .filter(|event| event.name != "root")
            .map(|event| event.name.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        run(lower(&source.replace("enabled: true", "enabled: false")).unwrap())
            .events
            .len(),
        100
    );
    for (lang, program, file, runner) in [
        (
            ScorerLang::Python,
            "python3",
            "check.py",
            r#"
from agents.router.agent import run_details
import json
selected = run_details({"enabled": True, "weight": 8})
assert len(selected["spans"]) == 2
empty = run_details({"enabled": False, "weight": -1})
assert len(empty["spans"]) == 1
try:
    run_details({"enabled": True, "weight": -1})
    raise AssertionError("negative weight accepted")
except ValueError:
    pass
print(json.dumps(selected["output"]))
"#,
        ),
        (
            ScorerLang::Typescript,
            "node",
            "check.mts",
            r#"
import {runDetails} from './agents/router/agent.mts';
const selected = runDetails({enabled: true, weight: 8});
if (selected.spans.length !== 2) throw new Error('not one branch');
if (runDetails({enabled: false, weight: -1}).spans.length !== 1) throw new Error('not empty');
let failed = false;
try {runDetails({enabled: true, weight: -1});} catch {failed = true;}
if (!failed) throw new Error('negative weight accepted');
console.log(JSON.stringify(selected.output));
"#,
        ),
    ] {
        assert_eq!(execute_generated(&model, lang, program, file, runner), json!("done"));
    }
}

#[test]
fn weighted_splits_resample_in_each_repetition_scope() {
    let source = r#"
(router:agent {input: true, output: "done"});
(router)-|:control|->(root:task {input: router.input});
(root) =|:each{items: 0..2}|=>[-|:calls|->(turn:task {input: context.index})];
(turn) =|:exclusive|=>[
    -|:calls{weight: source.input == 0 ? 1 : 0}|->(a:tool {output: "a"}),
    -|:calls{weight: source.input == 0 ? 0 : 1}|->(b:tool {output: "b"}),
];
"#;
    let model = lower(source).unwrap();
    let batch = data::generate(
        model.clone(),
        1,
        Duration::from_secs(60),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(3600),
        42,
    )
    .unwrap();
    let expected = ["root", "turn", "a", "turn", "b", "turn", "b"];
    assert_eq!(
        batch.events.iter().map(|event| event.name.as_str()).collect::<Vec<_>>(),
        expected
    );
    for (lang, program, file, runner) in [
        (
            ScorerLang::Python,
            "python3",
            "check.py",
            "from agents.router.agent import run_details\nimport json\nprint(json.dumps([span['name'] for span in run_details()['spans']]))",
        ),
        (
            ScorerLang::Typescript,
            "node",
            "check.mts",
            "import {runDetails} from './agents/router/agent.mts'; console.log(JSON.stringify(runDetails().spans.map(span => span.name)));",
        ),
    ] {
        assert_eq!(execute_generated(&model, lang, program, file, runner), json!(expected));
    }
}

const CYCLE_SOURCE: &str = r#"
(retrying:agent {input: {attempt: 0}, output: finish.output});
(retrying)-|:control|->(root:task {input: ~|:data {retrying.input}|~>, output: finish.output});
(root)-|:calls|->(lookup:tool {
    input: <~,
    output: {attempt: self.input.attempt, earlier: len(context.history.lookup)},
});
(lookup)-|:control|->(check:task {input: ~|:data {self.output.next_input}|~>, output: {retry: lookup.output.attempt < 2, next_input: {attempt: lookup.output.attempt + 1}}});
(check) =|:exclusive|=>[
    -|:control{guard: source.output.retry, max_traversals: 3}, :data{guard: source.output.retry}|->(lookup),
    -|:control{guard: !source.output.retry}|->(finish:task {output: lookup.output}),
];
"#;

fn one_trace(source: &str) -> data::EventBatch {
    data::generate(
        lower(source).unwrap(),
        1,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        42,
    )
    .unwrap()
}

fn generated_runs(model: &bts_core::mocking::Model, name: &str) -> Vec<Value> {
    [ScorerLang::Python, ScorerLang::Typescript]
        .into_iter()
        .map(|lang| match lang {
            ScorerLang::Python => execute_generated(
                model,
                lang,
                "python3",
                "check.py",
                &format!("from agents.{name}.agent import run_details\nimport json\nprint(json.dumps(run_details()))"),
            ),
            ScorerLang::Typescript => execute_generated(
                model,
                lang,
                "node",
                "check.mts",
                &format!("import {{runDetails}} from './agents/{name}/agent.mts'; console.log(JSON.stringify(runDetails()));"),
            ),
        })
        .collect()
}

#[test]
fn cycles_create_fresh_occurrences_carry_inputs_and_preserve_history() {
    let model = lower(CYCLE_SOURCE).unwrap();
    let batch = one_trace(CYCLE_SOURCE);
    let names = ["root", "lookup", "check", "lookup", "check", "lookup", "check", "finish"];
    assert_eq!(
        batch.events.iter().map(|event| event.name.as_str()).collect::<Vec<_>>(),
        names
    );
    for (index, event) in batch.events.iter().filter(|event| event.name == "lookup").enumerate() {
        assert_eq!(
            event.output.as_ref().unwrap().project(&()).unwrap(),
            json!({"attempt":index,"earlier":index})
        );
    }
    for result in generated_runs(&model, "retrying") {
        assert_eq!(result["output"], json!({"attempt":2,"earlier":2}));
        assert_eq!(
            result["spans"]
                .as_array()
                .unwrap()
                .iter()
                .map(|span| span["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            names
        );
    }
    // the back edge prints as an ordinary loop that stops when a iteration does not ask for another
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let agent = (assembly.files.iter())
            .find(|file| file.name.contains("/retrying/agent."))
            .unwrap();
        assert!(
            agent
                .contents
                .contains(if lang == ScorerLang::Python { "while True:" } else { "do {" }),
            "{}",
            agent.contents
        );
        assert!(agent.contents.contains("cycle max_traversals exceeded"), "{}", agent.contents);
        for helper in ["_loop(", "_lazy(", "_child(", "_iteration("] {
            assert!(!agent.contents.contains(helper), "{helper} in {}", agent.contents);
        }
    }
    let limited = lower(&CYCLE_SOURCE.replace("max_traversals: 3", "max_traversals: 1")).unwrap();
    let error = data::generate(
        limited,
        1,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        42,
    )
    .unwrap_err();
    assert!(error.to_string().contains("max_traversals"), "{error}");
}

#[test]
fn drawing_the_return_in_either_direction_preserves_rounds_and_bounds() {
    let (prefix, _) = CYCLE_SOURCE.split_once("(check) =|:exclusive").unwrap();
    for back in [
        "(check)-|retry:control{guard: source.output.retry, max_traversals: 2}, :data|->(lookup);",
        "(lookup)<-|retry:control{guard: source.output.retry, max_traversals: 2}, :data|-(check);",
    ] {
        let text = format!(
            "{prefix}{back} (check)-|:control{{guard: !source.output.retry}}|->(finish:task {{output: lookup.output}});"
        );
        let batch = one_trace(&text);
        let expected: Vec<_> = batch
            .events
            .iter()
            .map(|e| {
                (
                    e.name.as_str(),
                    e.output.as_ref().map(|v| v.project(&()).unwrap()).unwrap_or(Value::Null),
                )
            })
            .collect();
        for details in generated_runs(&lower(&text).unwrap(), "retrying") {
            let spans: Vec<_> = details["spans"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| (s["name"].as_str().unwrap(), s["output"].clone()))
                .collect();
            assert_eq!(spans, expected);
            assert_eq!(details["output"], json!({"attempt":2,"earlier":2}));
        }
        generated_failure(
            &lower(&text.replace("max_traversals: 2", "max_traversals: 1")).unwrap(),
            "retrying",
            "max_traversals",
        );
    }
}

#[test]
fn an_agent_reports_the_shared_multiple_entry_diagnostic() {
    let text = r#"
(agent_root:agent {input: 0, output: 0});
(agent_root)-|:control|->(root:task {input: agent_root.input});
(root)-|entry_a:calls|->(a:tool);
(root)-|entry_b:calls|->(b:tool);
(a)-|:control|->(b)-|:control|->(a);
"#;
    let error = lower(text).unwrap_err();
    assert!(
        error.contains("single loop header") && error.contains("entry_a") && error.contains("entry_b"),
        "{error}"
    );
}

#[test]
fn a_loop_tests_each_guard_at_its_visit_and_allows_the_last_exit() {
    let source = CYCLE_SOURCE.replace("max_traversals: 3", "max_traversals: 1");
    for threshold in [0, 1] {
        let source = source.replace(
            "lookup.output.attempt < 2",
            &format!("lookup.output.attempt < {threshold} && chance(1.0)"),
        );
        let batch = one_trace(&source);
        let visits: Vec<_> = batch.events.iter().map(|e| e.name.as_str()).collect();
        for (lang, program, file, runner) in [
            (
                ScorerLang::Python,
                "python3",
                "check.py",
                "from agents.retrying.agent import run_details\nimport json\ncalls=[]\ndef draw():\n    calls.append(1)\n    return 0.5\nr=run_details(random_source=draw)\nprint(json.dumps([[s['name'] for s in r['spans']], len(calls)]))",
            ),
            (
                ScorerLang::Typescript,
                "node",
                "check.mts",
                "import {runDetails} from './agents/retrying/agent.mts'; let calls=0; const r=runDetails(undefined, () => { calls++; return 0.5; }); console.log(JSON.stringify([r.spans.map(s=>s.name),calls]));",
            ),
        ] {
            let result = execute_generated(&lower(&source).unwrap(), lang, program, file, runner);
            assert_eq!(result, json!([visits, threshold]));
        }
    }
}

#[test]
fn inline_join_arcs_fire_once_after_both_sources_in_both_languages() {
    let source = r#"
(joined:agent {input: true, output: "done"});
(joined)-|:control|->(root:task {input: joined.input});
(root)=|:parallel|=>[-|:calls|->(grill:tool), -|:calls|->(salad:tool)];
[(salad)-|cold:control|->, (grill)-|hot:control|->]=|service:synchronize|=>(plate:task {output: context.arrivals});
"#;
    for (kind, expected) in [
        (
            "synchronize",
            json!([{"edge":"cold","value":null},{"edge":"hot","value":null}]),
        ),
        ("discriminator", json!([{"edge":"hot","value":null}])),
    ] {
        let source = source.replace("synchronize", kind);
        let model = lower(&source).unwrap();
        let batch = one_trace(&source);
        assert_eq!(
            batch.events.iter().map(|event| event.name.as_str()).collect::<Vec<_>>(),
            ["root", "grill", "salad", "plate"]
        );
        assert_eq!(batch.events[3].output.as_ref().unwrap().project(&()).unwrap(), expected);
        for run in generated_runs(&model, "joined") {
            let spans = run["spans"].as_array().unwrap();
            assert_eq!(spans.len(), 4);
            assert_eq!(spans[3]["name"], "plate");
            assert_eq!(spans[3]["output"], expected);
        }
    }
}

#[test]
fn a_relay_gives_the_value_from_the_arriving_wire() {
    let source = r#"
(joined:agent {input: true, output: "done"});
(joined)-|:control|->(root:task {input: joined.input});
(root)=|:parallel|=>[-|:calls|->(grill:tool {output: ~|dish:data {temperature: "hot"}|~>}), -|:calls|->(salad:tool {output: ~|:data {"cold"}|~>})];
[(salad)-|cold:control|->, (grill)-|hot:control|->]=|:discriminator|=>(plate:task {
    input: <~|inputs: [{from: (salad).output}, {from: (grill).output, wire: |dish|}]|~>,
});
(plate)-|:control|->(serve:task {output: <~|input|~});
"#;
    for (kind, expected) in [
        ("discriminator", vec![json!({"temperature": "hot"})]),
        ("multimerge", vec![json!({"temperature": "hot"}), json!("cold")]),
    ] {
        let source = source.replace("discriminator", kind);
        let model = lower(&source).unwrap();
        let batch = one_trace(&source);
        let served: Vec<_> = batch
            .events
            .iter()
            .filter(|event| event.name == "serve")
            .map(|event| event.output.as_ref().unwrap().project(&()).unwrap())
            .collect();
        assert_eq!(served, expected);
        for run in generated_runs(&model, "joined") {
            let served: Vec<_> = run["spans"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|span| span["name"] == "serve")
                .map(|span| span["output"].clone())
                .collect();
            assert_eq!(served, expected);
        }
    }
}

#[test]
fn join_strategies_execute_in_native_python_and_typescript() {
    let source = r#"
(joined:agent {input: true, output: "done"});
(joined)-|:control|->(root:task {input: joined.input});
(root) =|:parallel|=>[
    -|a:calls|->(left_task:tool {output: 2}),
    -|b:calls|->(right_task:tool {output: 3}),
]
    [|b|, |a|]=|:STRATEGY{observe: "result" CONFIG}|=>(finish:task {output: RESULT});
"#;
    for (kind, config, result, expected) in [
        (
            "synchronize",
            "",
            "context.arrivals",
            json!([[{"edge":"b","value":3},{"edge":"a","value":2}]]),
        ),
        (
            "multimerge",
            "",
            "context.arrivals",
            json!([[{"edge":"a","value":2}],[{"edge":"b","value":3}]]),
        ),
        ("discriminator", "", "context.arrivals", json!([[{"edge":"a","value":2}]])),
        (
            "partial",
            ", count: 2",
            "context.arrivals",
            json!([[{"edge":"b","value":3},{"edge":"a","value":2}]]),
        ),
        (
            "reduce",
            ", initial: 0, combine: context.accumulator + context.arrival.value",
            "context.accumulator",
            json!([5]),
        ),
    ] {
        let source = source
            .replace("STRATEGY", kind)
            .replace("CONFIG", config)
            .replace("RESULT", result);
        let model = lower(&source).unwrap();
        let batch = one_trace(&source);
        assert_eq!(
            json!(
                batch
                    .events
                    .iter()
                    .filter(|event| event.name == "finish")
                    .map(|event| event.output.as_ref().unwrap().project(&()).unwrap())
                    .collect::<Vec<_>>()
            ),
            expected,
            "{kind}"
        );
        for generated in generated_runs(&model, "joined") {
            assert_eq!(
                json!(
                    generated["spans"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|span| span["name"] == "finish")
                        .map(|span| span["output"].clone())
                        .collect::<Vec<_>>()
                ),
                expected,
                "{kind}"
            );
        }
    }
}

fn generated_failure(model: &bts_core::mocking::Model, name: &str, message: &str) {
    let python = format!(
        "from agents.{name}.agent import run_details\nimport json\ntry:\n    run_details()\nexcept Exception as error:\n    assert {message:?} in str(error), str(error)\nelse:\n    raise AssertionError('expected failure')\nprint(json.dumps(True))"
    );
    let typescript = format!(
        "import {{runDetails}} from './agents/{name}/agent.mts'; let failed = false; try {{runDetails();}} catch (error) {{if (!String(error).includes({message:?})) throw error; failed = true;}} if (!failed) throw new Error('expected failure'); console.log(JSON.stringify(true));"
    );
    assert_eq!(
        execute_generated(model, ScorerLang::Python, "python3", "check.py", &python),
        json!(true)
    );
    assert_eq!(
        execute_generated(model, ScorerLang::Typescript, "node", "check.mts", &typescript),
        json!(true)
    );
}

const QUEUED_SOURCE: &str = r#"
(joined:agent {input: true, output: "done"});
(joined)-|:control|->(root:task {input: joined.input});
(root) =|:each{items: 0..2}|=>[
    -|a:calls|->(left_task:tool {output: context.index + 1}),
    -|b:calls|->(right_task:tool {output: context.index + 10}),
]
    [|b|, |a|]=|:synchronize{observe: "result"}|=>(finish:task {output: context.arrivals});
"#;

#[test]
fn join_queues_consume_repeated_inputs_and_reduce_at_closure() {
    for (source, expected) in [
        (
            QUEUED_SOURCE.to_owned(),
            json!([
                [{"edge":"b","value":10},{"edge":"a","value":1}],
                [{"edge":"b","value":11},{"edge":"a","value":2}],
                [{"edge":"b","value":12},{"edge":"a","value":3}],
            ]),
        ),
        (
            QUEUED_SOURCE
                .replace(
                    ":synchronize{observe: \"result\"}",
                    ":reduce{observe: \"result\", initial: 0, combine: context.accumulator + context.arrival.value}",
                )
                .replace("output: context.arrivals", "output: context.accumulator"),
            json!([39]),
        ),
        (
            QUEUED_SOURCE
                .replace("items: 0..2", "items: 0..-1")
                .replace(
                    ":synchronize{observe: \"result\"}",
                    ":reduce{observe: \"result\", initial: 7, combine: context.accumulator + context.arrival.value}",
                )
                .replace("output: context.arrivals", "output: context.accumulator"),
            json!([7]),
        ),
        (
            QUEUED_SOURCE
                .replace(":each{items: 0..2}", ":each{items: [{a: 1, b: 2}, {b: 2, a: 1}]}")
                .replace(
                    ":synchronize{observe: \"result\"}",
                    ":discriminator{observe: \"result\", correlate: context.item}",
                ),
            json!([[{"edge":"a","value":1}]]),
        ),
        (
            QUEUED_SOURCE
                .replace(":each{items: 0..2}", ":each{items: [\"a\", \"b\"]}")
                .replace(
                    ":synchronize{observe: \"result\"}",
                    ":synchronize{observe: \"result\", correlate: context.item}",
                ),
            json!([
                [{"edge":"b","value":10},{"edge":"a","value":1}],
                [{"edge":"b","value":11},{"edge":"a","value":2}],
            ]),
        ),
    ] {
        let model = lower(&source).unwrap();
        let batch = one_trace(&source);
        assert_eq!(
            json!(
                batch
                    .events
                    .iter()
                    .filter(|event| event.name == "finish")
                    .map(|event| event.output.as_ref().unwrap().project(&()).unwrap())
                    .collect::<Vec<_>>()
            ),
            expected
        );
        for generated in generated_runs(&model, "joined") {
            assert_eq!(
                json!(
                    generated["spans"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|span| span["name"] == "finish")
                        .map(|span| span["output"].clone())
                        .collect::<Vec<_>>()
                ),
                expected
            );
        }
    }
}

#[test]
fn cycles_and_joins_fail_explicitly_without_partial_success() {
    // one step reached along two edges would run twice, which is refused before anything runs
    let ambiguous = r#"
(joined:agent {input: true, output: finish.output});
(joined)-|:control|->(root:task {input: joined.input});
(shared:tool {output: 1});
(root) =|:parallel|=>[-|a:calls|->(shared), -|b:calls|->(shared)]
    [|a|, |b|]=|:synchronize{observe: "result"}|=>(finish:task {output: shared.output});
"#;
    let error = lower(ambiguous).unwrap_err();
    assert!(error.contains("multiple control edges to one target"), "{error}");
    for (source, name, message) in [
        (
            CYCLE_SOURCE.replace("max_traversals: 3", "max_traversals: 1"),
            "retrying",
            "max_traversals",
        ),
        (
            QUEUED_SOURCE.replace("items: 0..2", "items: 0..-1"),
            "joined",
            "missing listed input",
        ),
        (
            QUEUED_SOURCE
                .replace(":each{items: 0..2}", ":inclusive")
                .replace("|a:calls|", "|a:calls{guard: false}|")
                .replace("context.index + 1", "1")
                .replace("context.index + 10", "10")
                .replace(":synchronize", ":partial")
                .replace("observe: \"result\"", "observe: \"result\", count: 2"),
            "joined",
            "partial join closed",
        ),
    ] {
        let model = lower(&source).unwrap();
        let error = data::generate(
            model.clone(),
            1,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            42,
        )
        .unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
        generated_failure(&model, name, message);
    }
}

#[test]
fn cycle_groups_keep_limits_and_values_separate_inside_repetition() {
    let source = CYCLE_SOURCE
        .replace("output: finish.output", "output: \"done\"")
        .replace(
            "(root)-|:calls|->(lookup:tool ",
            "(root) =|:each{items: 0..1}|=>[-|:calls|->(turn:task {input: ~|:data {root.input}|~>})]; (turn)-|:calls|->(lookup:tool ",
        )
        .replace("max_traversals: 3", "max_traversals: 2");
    let batch = one_trace(&source);
    let outputs: Vec<_> = batch
        .events
        .iter()
        .filter(|event| event.name == "lookup")
        .map(|event| event.output.as_ref().unwrap().project(&()).unwrap())
        .collect();
    assert_eq!(
        outputs.iter().map(|value| value["attempt"].clone()).collect::<Vec<_>>(),
        vec![json!(0), json!(1), json!(2), json!(0), json!(1), json!(2)]
    );
    for generated in generated_runs(&lower(&source).unwrap(), "retrying") {
        assert_eq!(
            generated["spans"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|span| span["name"] == "lookup")
                .map(|span| span["output"].clone())
                .collect::<Vec<_>>(),
            outputs
        );
    }
}

#[test]
fn weighted_cycles_preserve_named_history_and_budget_failures() {
    let source = CYCLE_SOURCE
        .replace("guard: source.output.retry", "weight: 1, guard: source.output.retry")
        .replace("guard: !source.output.retry", "weight: 1, guard: !source.output.retry")
        .replace("(lookup:tool ", "(lookup:tool{name: \"patient_lookup\"} ");
    let batch = one_trace(&source);
    assert_eq!(
        batch.events.last().unwrap().output.as_ref().unwrap().project(&()).unwrap(),
        json!({"attempt":2,"earlier":2})
    );
    for generated in generated_runs(&lower(&source).unwrap(), "retrying") {
        assert_eq!(generated["output"], json!({"attempt":2,"earlier":2}));
    }
    let infinite = CYCLE_SOURCE
        .replace("lookup.output.attempt < 2", "true")
        .replace(", max_traversals: 3", "");
    let model = lower(&infinite).unwrap();
    let error = data::generate(
        model.clone(),
        1,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        42,
    )
    .unwrap_err();
    assert!(error.to_string().contains("execution budget"), "{error}");
    generated_failure(&model, "retrying", "execution budget");
}

#[test]
fn join_results_wait_for_destination_payload_dependencies() {
    let source = QUEUED_SOURCE
        .replace("=|:each{items: 0..2}|", "=|:parallel|")
        .replace("output: context.index + 10", "output: 10")
        .replace("output: context.index + 1", "output: child.output");
    let source = format!("{source}\n(left_task)-|:calls|->(child:tool {{output: 1}});");
    let expected = json!([{ "edge":"b", "value":10 },{ "edge":"a", "value":1 }]);
    let batch = one_trace(&source);
    assert_eq!(
        batch
            .events
            .iter()
            .find(|event| event.name == "finish")
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .project(&())
            .unwrap(),
        expected
    );
    for generated in generated_runs(&lower(&source).unwrap(), "joined") {
        assert_eq!(
            generated["spans"]
                .as_array()
                .unwrap()
                .iter()
                .find(|span| span["name"] == "finish")
                .unwrap()["output"],
            expected
        );
    }
}

// valid in the language and unsupported by mocking: a consumer rejection names the offending element
#[test]
fn consumer_rejections_point_at_the_offending_element() {
    let split = r#"
(route:agent {input: "question", output: request.output});
(route)-|:control|->(request:task {input: route.input, output: "done"});
(request)=|:split|=>[-|:calls|->(answer:tool)];
"#;
    for (source, located, message) in [
        (
            format!("{SOURCE}\n(lookup)-|:control{{weight: 2}}|->(finish:tool {{output: 1}});"),
            "2",
            "configured control edges are not supported by mocking yet",
        ),
        (
            format!("{SOURCE}\n(request)-|:depends|->(lookup);"),
            ":depends",
            "edge kind `depends` is not supported by Agent",
        ),
        (
            split.to_owned(),
            "=|:split|=>[-|:calls|->(answer:tool)]",
            "split kind `split` is not supported by Agent",
        ),
    ] {
        let errors = Bundle.compile_module(&source, false).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:#?}");
        let range = errors[0].r#where;
        assert_eq!(errors[0].what, message);
        assert_eq!(&source[range.start..range.end], located, "{errors:#?}");
        assert_eq!(range.source, 0);
    }
    // the probe misspellings from the graph contracts plan never reach the consumer
    for (source, located, message) in [
        (
            format!("{SOURCE}\n(lookup)-|:control{{gaurd: true}}|->(finish:tool {{output: 1}});"),
            "gaurd",
            "unknown property `gaurd` for built-in kind `control`, did you mean `guard`?",
        ),
        (
            format!("{SOURCE}\n(lookup)-|:contorl|->(finish:tool {{output: 1}});"),
            "contorl",
            "unknown edge kind `contorl`, did you mean `control`?",
        ),
        (
            split.replace(":split", ":exclusiv"),
            "exclusiv",
            "unknown split kind `exclusiv`, did you mean `exclusive`?",
        ),
        (
            SOURCE.replace("output: lookup.output,", "outptu: lookup.output,"),
            "outptu",
            "unknown field `outptu` for kind `intake_request`, did you mean `output`?",
        ),
        (
            SOURCE.replace("(request:intake_request ", "(request:tsak "),
            "tsak",
            "unknown vertex kind `tsak`, did you mean `task`?",
        ),
    ] {
        let errors = Bundle.compile_module(&source, false).unwrap_err();
        let found = errors
            .iter()
            .find(|error| error.what == message)
            .unwrap_or_else(|| panic!("{errors:#?}"));
        assert_eq!(&source[found.r#where.start..found.r#where.end], located);
    }
    // a misspelled context key is a compile error at the read, with the keys available there
    let source = r#"(probe:agent {input: null, output: null});
(probe)-|:control|->(a:task{name: "a"})
    =|:parallel|=>[
        -|one:control|->(b:task{name: "b"}),
        -|two:control|->(c:task{name: "c"}),
    ]
        [|one|, |two|]=|:synchronize|=>(joined:task{name: "joined"} {input: context.arivals});"#;
    let errors = Bundle.compile_module(source, false).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(
        errors[0].what,
        "context key `arivals` is not available here, did you mean `arrivals`? (available: arrivals, history, trace_index)"
    );
    let range = errors[0].r#where;
    assert_eq!(&source[range.start..range.end], "context.arivals");
}

// each span as (name, input, parent name, parent input), in emission order
fn span_parents(batch: &data::EventBatch) -> Vec<(String, Value, String, Value)> {
    let input = |event: &data::Event| event.input.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    (batch.events.iter())
        .map(|event| {
            let parent =
                (event.span_parents.first()).map(|id| batch.events.iter().find(|parent| &parent.span_id == id).unwrap());
            (
                event.name.clone(),
                input(event),
                parent.map_or(String::new(), |parent| parent.name.clone()),
                parent.map_or(Value::Null, input),
            )
        })
        .collect()
}

fn parent_names(batch: &data::EventBatch) -> Vec<(String, String)> {
    (span_parents(batch).into_iter())
        .map(|(name, _, parent, _)| (name, parent))
        .collect()
}

fn names(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, parent)| ((*name).to_owned(), (*parent).to_owned()))
        .collect()
}

#[test]
fn calls_parents_each_occurrence_of_a_repeated_step() {
    // a static plan: every reply sits under the turn of its own iteration
    let repeated = r#"
(chat:agent {input: "hi", output: request.output});
(chat)-|:control|->(request:task {input: chat.input, output: "done"});
(request)
    =|:each{items: 0..2}|=>[
        -|:calls|->(turn:task {input: context.index, output: "turn"}),
    ]
        ->(turn)-|:calls|->(reply:llm {input: turn.input, output: "reply"});
"#;
    let spans = span_parents(&one_trace(repeated));
    assert_eq!(spans.len(), 7);
    for index in 0..3 {
        assert!(spans.contains(&("turn".into(), json!(index), "request".into(), json!("hi"))));
        assert!(spans.contains(&("reply".into(), json!(index), "turn".into(), json!(index))));
    }
    // each iterates over items the same way
    let iterated = r#"
(chat:agent {input: "hi", output: request.output});
(chat)-|:control|->(request:task {input: chat.input, output: "done", local: {files: ["a.txt", "b.txt"]}});
(request)
    =|:each{items: request.local.files}|=>[
        -|:calls|->(file:task {input: context.item, output: "read"}),
    ]
        ->(file)-|:calls|->(parse:tool {input: file.input, output: "parsed"});
"#;
    let spans = span_parents(&one_trace(iterated));
    assert_eq!(spans.len(), 5);
    for item in ["a.txt", "b.txt"] {
        assert!(spans.contains(&("file".into(), json!(item), "request".into(), json!("hi"))));
        assert!(spans.contains(&("parse".into(), json!(item), "file".into(), json!(item))));
    }
    // a reduce join on the iterations: each probe sits under its own iteration and the fold follows the loop
    let flowing = r#"
(chat:agent {input: "hi", output: closing.output});
(chat)-|:control|->(request:task {input: chat.input, output: closing.output});
(request)
    =|:each{items: 0..2}|=>[
        -|rounds:calls|->(inspect:task {input: context.index, output: context.index}),
    ]
        ->(inspect)-|:calls|->(probe:tool {input: inspect.input, output: "probed"})
        [|rounds|]=|:reduce{observe: "result", initial: [], combine: [...context.accumulator, context.arrival.value]}|=>(closing:llm {
            input: context.accumulator,
            output: "summary",
        });
"#;
    let model = lower(flowing).unwrap();
    let spans = span_parents(&one_trace(flowing));
    assert_eq!(spans.len(), 8);
    for index in 0..3 {
        assert!(spans.contains(&("inspect".into(), json!(index), "request".into(), json!("hi"))));
        assert!(spans.contains(&("probe".into(), json!(index), "inspect".into(), json!(index))));
    }
    assert!(spans.contains(&("closing".into(), json!([0, 1, 2]), "request".into(), json!("hi"))));
    // data generation and generated code run the iterations in the same order
    let order: Vec<_> = spans
        .iter()
        .map(|(name, input, _, _)| (name.clone(), input.clone()))
        .collect();
    for details in generated_runs(&model, "chat") {
        let code: Vec<_> = (details["spans"].as_array().unwrap().iter())
            .map(|span| (span["name"].as_str().unwrap().to_owned(), span["input"].clone()))
            .collect();
        assert_eq!(code, order);
    }
}

#[test]
fn next_from_a_nested_task_returns_to_its_level() {
    let source = r#"
(chat:agent {input: "hi", output: request.output});
(chat)-|:control|->(request:task {input: chat.input, output: summary.output});
(request)-|:calls|->(plan:llm {input: request.input, output: "plan"})
    -|:control|->(research:task {input: plan.output, output: read.output})
        -|:calls|->(search:tool {input: research.input, output: "hits"})
            -|:control|->(read:tool {input: search.output, output: "notes"});
(research)-|:control|->(summary:llm {input: read.output, output: "summary"});
"#;
    assert_eq!(
        parent_names(&one_trace(source)),
        names(&[
            ("request", ""),
            ("plan", "request"),
            ("research", "request"),
            ("search", "research"),
            ("read", "research"),
            ("summary", "request"),
        ])
    );
    // what runs inside a task comes before what follows it, wherever each is declared
    let reordered = source.replace(
        "(chat)-|:control|->(request:task {input: chat.input, output: summary.output});",
        "(chat)-|:control|->(request:task {input: chat.input, output: summary.output});\n(research)-|:control|->(summary);",
    );
    let reordered = reordered.replace(
        "(research)-|:control|->(summary:llm {input: read.output, output: \"summary\"});",
        "(summary:llm {input: read.output, output: \"summary\"});",
    );
    assert_eq!(parent_names(&one_trace(&reordered)), parent_names(&one_trace(source)));
}

#[test]
fn a_join_target_takes_the_parent_its_inputs_carry() {
    let source = r#"
(chat:agent {input: "hi", output: synthesis.output});
(chat)-|:control|->(request:task {input: chat.input, output: synthesis.output});
(request)-|:calls|->(delegate:llm {input: request.input, output: "split"})
    =|:parallel|=>[
        -|a:control|->(metrics:task {input: "pull metrics", output: metrics_reply.output}),
        -|b:control|->(diff:task {input: "diff releases", output: diff_reply.output}),
    ]
        ->(metrics)-|:calls|->(metrics_reply:llm {input: metrics.input, output: "p95 up"})
        ->(diff)-|:calls|->(diff_reply:llm {input: diff.input, output: "new check"})
        [|a|, |b|]=|:synchronize{observe: "result"}|=>(synthesis:llm {input: context.arrivals, output: "answer"});
"#;
    assert_eq!(
        parent_names(&one_trace(source)),
        names(&[
            ("request", ""),
            ("delegate", "request"),
            ("metrics", "request"),
            ("metrics_reply", "metrics"),
            ("diff", "request"),
            ("diff_reply", "diff"),
            ("synthesis", "request"),
        ])
    );
    // inputs that disagree are rejected at the join
    let disagreeing = source.replace("-|a:control|->", "-|a:calls|->");
    let errors = Bundle.compile_module(&disagreeing, false).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(
        errors[0].what,
        "join inputs `a` and `b` give `synthesis` different parent spans"
    );
    let range = errors[0].r#where;
    assert!(
        disagreeing[range.start..range.end].starts_with("[|a|, |b|]=|:synchronize"),
        "{errors:#?}"
    );
}

#[test]
fn agents_share_a_step_under_their_own_parents() {
    let source = r#"
(first:agent {input: "one", output: first_request.output});
(second:agent {input: "two", output: second_request.output});
(first)-|:control|->(first_request:task {input: first.input, output: "first done"});
(second)-|:control|->(second_request:task {input: second.input, output: "second done"});
(first_request)-|:calls|->(lookup:tool {input: "key", output: "value"});
(second_request)-|:calls|->(lookup);
"#;
    let model = lower(source).unwrap();
    let mut seen = Vec::new();
    for trace in 0..4 {
        let batch = data::generate(
            model.clone(),
            4,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            42 + trace,
        )
        .unwrap();
        seen.extend(parent_names(&batch));
    }
    for pair in names(&[("lookup", "first_request"), ("lookup", "second_request")]) {
        assert!(seen.contains(&pair), "{pair:?} in {seen:?}");
    }
    assert!(
        seen.iter()
            .all(|(name, parent)| name != "lookup" || parent.ends_with("_request"))
    );
}

#[test]
fn a_step_after_a_rounds_step_runs_in_every_round() {
    // act follows think on its level, so each iteration runs both and act can read the iteration
    let source = r#"(loop:agent {input: "x", output: request.output});
(loop)-|:control|->(request:task {input: loop.input, output: "done"});
(request)
    =|:each{items: 0..1}|=>[
        -|:calls|->(think:llm {input: context.index, output: "thought"}),
    ]
        ->(think)-|:control|->(act:tool {input: {round: context.index, thought: think.input}, output: "acted"});
"#;
    let expected = [
        ("request", json!("x")),
        ("think", json!(0)),
        ("act", json!({"round": 0, "thought": 0})),
        ("think", json!(1)),
        ("act", json!({"round": 1, "thought": 1})),
    ]
    .map(|(name, input)| (name.to_owned(), input));
    let batch = one_trace(source);
    let spans = span_parents(&batch);
    let data: Vec<_> = spans
        .iter()
        .map(|(name, input, _, _)| (name.clone(), input.clone()))
        .collect();
    assert_eq!(data, expected);
    assert!(
        spans.iter().skip(1).all(|(_, _, parent, _)| parent == "request"),
        "every step is a child of the request"
    );
    for details in generated_runs(&lower(source).unwrap(), "loop") {
        let code: Vec<_> = (details["spans"].as_array().unwrap().iter())
            .map(|span| (span["name"].as_str().unwrap().to_owned(), span["input"].clone()))
            .collect();
        assert_eq!(code, expected);
    }
}

#[test]
fn definitions_supply_context_values_to_data_and_code() {
    // the agent supplies its tenant to every step, and each turn supplies its own ticket to its reply
    let source = r#"
+(tenant_scoped:schema{tenant: {type: "string", required: true}})
    -|:on|->(vertex)
    -|:provides{tenant: {type: "string", value: self.props.tenant}}|->(context);
+(scoped_agent:vertex)
    -|:extends|->(agent)
    -|:has|->(tenant_scoped);
+(ticketed:schema)
    -|:on|->(vertex)
    -|:provides{ticket: {type: "object", value: {id: self.input, round: context.index}}}|->(context);
+(ticket_task:vertex)
    -|:extends|->(task)
    -|:has|->(ticketed);

(support:scoped_agent{tenant: "acme"} {input: "refund", output: request.output});
(support)-|:control|->(request:task {input: support.input, output: context.tenant});
(request)
    =|:each{items: 0..1}|=>[
        -|:calls|->(turn:ticket_task {input: "T-${context.index}", output: "handled"}),
    ]
        ->(turn)-|:calls|->(reply:llm {input: {tenant: context.tenant, ticket: context.ticket}, output: "ok"});
"#;
    let reply = |round: i64| json!({"tenant": "acme", "ticket": {"id": format!("T-{round}"), "round": round}});
    let expected = [
        ("request", json!("refund"), json!("acme")),
        ("turn", json!("T-0"), json!("handled")),
        ("reply", reply(0), json!("ok")),
        ("turn", json!("T-1"), json!("handled")),
        ("reply", reply(1), json!("ok")),
    ]
    .map(|(name, input, output)| (name.to_owned(), input, output));
    let batch = one_trace(source);
    let data: Vec<_> = (batch.events.iter())
        .map(|event| {
            let project = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
            (event.name.clone(), project(&event.input), project(&event.output))
        })
        .collect();
    assert_eq!(data, expected);
    let model = lower(source).unwrap();
    for details in generated_runs(&model, "support") {
        let code: Vec<_> = (details["spans"].as_array().unwrap().iter())
            .map(|span| {
                (
                    span["name"].as_str().unwrap().to_owned(),
                    span["input"].clone(),
                    span["output"].clone(),
                )
            })
            .collect();
        assert_eq!(code, expected);
    }

    // a key that no definition gives a value is still a located consumer error
    let unsupplied = source.replace(", value: self.props.tenant", "");
    assert_eq!(
        lower(&unsupplied).unwrap_err(),
        "context key `tenant` is not supplied by Agent"
    );
    // two suppliers on two paths leave the reader without one value
    let ambiguous = r#"
+(assigned:edge{direction: "directed"})
    -|:extends|->(calls)
    -|:provides{owner: {type: "string", value: target.input}}|->(context);
(pair:agent {input: "x", output: request.output});
(pair)-|:control|->(request:task {input: pair.input, output: "done"});
(request)
    =|:parallel|=>[
        -|a:assigned|->(first_owner:task {input: "ann", output: "l"}),
        -|b:assigned|->(second_owner:task {input: "bo", output: "r"}),
    ]
        [|a|, |b|]=|:synchronize{observe: "result"}|=>(finish:task {input: context.owner, output: "f"});
"#;
    assert_eq!(
        lower(ambiguous).unwrap_err(),
        "`context.owner` reaches this step from more than one supplier"
    );
}

// the name and output of every span, in the order the spans run
#[test]
fn kinds_compute_fields_for_data_and_code() {
    // a kind states its output once, an extension restates it, and the last step writes its own
    let source = r#"
+(clean_query:vertex {output: {type: "string", value: lower(trim(self.input))}})
    -|:extends|->(tool);
+(shout_query:vertex {output: {value: upper(trim(self.input))}})
    -|:extends|->(clean_query);

(help:agent {input: "  Rotate MY Keys ", output: request.output});
(help)-|:control|->(request:task {input: help.input, output: last.output});
(request)-|:calls|->(clean:clean_query {input: request.input})
    -|:control|->(loud:shout_query {input: request.input})
        -|:control|->(last:clean_query {input: loud.output, output: "written"});
"#;
    let spans = |question: &str| {
        [
            ("request", json!(question), json!("written")),
            ("clean", json!(question), json!(question.trim().to_lowercase())),
            ("loud", json!(question), json!(question.trim().to_uppercase())),
            ("last", json!(question.trim().to_uppercase()), json!("written")),
        ]
        .map(|(name, input, output)| (name.to_owned(), input, output))
    };
    let batch = one_trace(source);
    let data: Vec<_> = (batch.events.iter())
        .map(|event| {
            let project = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
            (event.name.clone(), project(&event.input), project(&event.output))
        })
        .collect();
    assert_eq!(data, spans("  Rotate MY Keys "));
    let model = lower(source).unwrap();
    let code = |details: &Value| -> Vec<_> {
        (details["spans"].as_array().unwrap().iter())
            .map(|span| {
                (
                    span["name"].as_str().unwrap().to_owned(),
                    span["input"].clone(),
                    span["output"].clone(),
                )
            })
            .collect()
    };
    for details in generated_runs(&model, "help") {
        assert_eq!(code(&details), spans("  Rotate MY Keys "));
    }
    // the field is computed when the agent runs, from the input its caller supplies
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        "from agents.help.agent import run_details\nimport json\nprint(json.dumps(run_details(' New QUESTION  ')))",
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        "import {runDetails} from './agents/help/agent.mts'; console.log(JSON.stringify(runDetails(' New QUESTION  ')));",
    );
    for details in [python, typescript] {
        assert_eq!(code(&details), spans(" New QUESTION  "));
    }
    // no step function shows that a value came from its kind
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let written = source.replace(
            "(clean:clean_query {input: request.input})",
            "(clean:clean_query {input: request.input, output: lower(trim(self.input))})",
        );
        assert_ne!(written, source);
        let files = |source: &str| -> Vec<_> {
            let assembly = code::assemble_agents(&lower(source).unwrap(), lang, &CodeTarget::new("local-test")).unwrap();
            assembly.files.into_iter().map(|file| (file.name, file.contents)).collect()
        };
        assert_eq!(files(source), files(&written));
    }
}

#[test]
fn generated_agents_count_the_tokens_of_their_llm_steps() {
    // the tokenizer stand-in counts words, so these are not real token counts
    let source = r#"(chat:agent {input: "one two three", output: cached.output});
(chat)-|:control|->(request:task {input: chat.input, output: cached.output});
(request)-|:calls|->(bare:llm)
    -|:control|->(timed:llm {input: request.input, output: "four five", metrics: {time_to_first_token: 0.25}})
        -|:control|->(cached:llm {input: request.input, output: "four five", metrics: {prompt_tokens: 0}})
            -|:control|->(chatty:llm {
                input: [{role: "system", content: "be brief"}, {role: "user", content: request.input}],
                output: {role: "assistant", content: "four five"},
            });
"#;
    let model = lower(source).unwrap();
    for details in generated_runs(&model, "chat") {
        // a model call that states no time to its first token gets one, a share of how long the call took
        let metrics: Vec<_> = (details["spans"].as_array().unwrap().iter())
            .map(|span| {
                let (name, mut metrics) = (span["name"].as_str().unwrap().to_owned(), span["metrics"].clone());
                if span["type"] == "llm" && name != "timed" {
                    let first = metrics.as_object_mut().unwrap().remove("time_to_first_token").unwrap();
                    let (first, took) = (first.as_f64().unwrap(), span["duration"].as_f64().unwrap());
                    assert!(first > 0.0 && first < took, "{name}: {first} of {took}");
                }
                (name, metrics)
            })
            .collect();
        let expected = [
            ("request", Value::Null),
            (
                "bare",
                json!({"prompt_tokens": 0, "completion_tokens": 0, "tokens": 0, "prompt_cached_tokens": 0}),
            ),
            (
                "timed",
                json!({"prompt_tokens": 3, "completion_tokens": 2, "tokens": 5, "time_to_first_token": 0.25, "prompt_cached_tokens": 0}),
            ),
            (
                "cached",
                json!({"prompt_tokens": 0, "completion_tokens": 2, "tokens": 2, "prompt_cached_tokens": 0}),
            ),
            // a chat message counts its content, each message of a prompt 3 more, and the reply 3
            // the system message it opens with is 8 of its 21 characters, so that share was read from a cache
            (
                "chatty",
                json!({"prompt_tokens": 14, "completion_tokens": 2, "tokens": 16, "prompt_cached_tokens": 5}),
            ),
        ]
        .map(|(name, metrics)| (name.to_owned(), metrics));
        assert_eq!(metrics, expected);
    }
}

fn outputs(batch: &data::EventBatch) -> Vec<Value> {
    (batch.events.iter())
        .map(|event| json!([event.name, event.output.as_ref().map(|output| output.project(&()).unwrap())]))
        .collect()
}

#[test]
fn loops_rounds_and_keyed_joins_agree_in_data_and_code() {
    // a loop holds a split that repeats, and each iteration of the loop runs every iteration of the split
    let rounds_in_a_loop = r#"
(looping:agent {input: 0, output: last.output});
(looping)-|:control|->(root:task {input: looping.input});
(root)-|:calls|->(turn:task {output: len(context.history.turn)})
    =|:each{items: 0..1}|=>[-|:calls|->(work:tool {output: context.index + turn.output * 10})];
(turn)-|:control{guard: source.output < 2, max_traversals: 5}|->(turn);
(turn)-|:control{guard: source.output >= 2}|->(last:task {output: turn.output});
"#;
    // a correlated reduce closes one group for each key, in the order the keys first arrive
    let keyed_reduce = r#"
(looping:agent {input: 0, output: "done"});
(looping)-|:control|->(root:task {input: looping.input});
(root) =|:each{items: ["x", "y", "x"]}|=>[
    -|a:calls|->(part:tool {output: context.index + 1}),
]
    [|a|]=|:reduce{observe: "result", correlate: context.item, initial: 0, combine: context.accumulator + context.arrival.value}|=>(finish:task {
        output: {total: context.accumulator, arrivals: context.arrivals},
    });
"#;
    // a join without a split joins the edges that leave one step
    let joined_edges = r#"
(looping:agent {input: 0, output: finish.output});
(looping)-|:control|->(root:task {input: looping.input});
(root)-|x:calls|->(one:tool {output: 1});
(root)-|y:calls|->(two:tool {output: 2});
[|x|, |y|]=|:synchronize{observe: "result"}|=>(finish:task {output: context.arrivals});
"#;
    for (source, expected) in [
        (
            rounds_in_a_loop,
            json!([
                ["root", null],
                ["turn", 0],
                ["work", 0],
                ["work", 1],
                ["turn", 1],
                ["work", 10],
                ["work", 11],
                ["turn", 2],
                ["work", 20],
                ["work", 21],
                ["last", 2],
            ]),
        ),
        (
            keyed_reduce,
            json!([
                ["root", null],
                ["part", 1], ["part", 2], ["part", 3],
                ["finish", {"total": 4, "arrivals": [{"edge": "a", "value": 1}, {"edge": "a", "value": 3}]}],
                ["finish", {"total": 2, "arrivals": [{"edge": "a", "value": 2}]}],
            ]),
        ),
        (
            joined_edges,
            json!([
                ["root", null],
                ["one", 1],
                ["two", 2],
                ["finish", [{"edge": "x", "value": 1}, {"edge": "y", "value": 2}]],
            ]),
        ),
    ] {
        assert_eq!(json!(outputs(&one_trace(source))), expected, "{source}");
        for generated in generated_runs(&lower(source).unwrap(), "looping") {
            let spans: Vec<_> = (generated["spans"].as_array().unwrap().iter())
                .map(|span| json!([span["name"], span.get("output").cloned().unwrap_or(Value::Null)]))
                .collect();
            assert_eq!(json!(spans), expected, "{source}");
        }
    }
}

// a shape the nested plan cannot hold is refused at the element that causes it
#[test]
fn shapes_without_a_nested_form_are_refused_with_a_location() {
    let base = r#"
(looping:agent {input: 0, output: "done"});
(looping)-|:control|->(root:task {input: looping.input});
(root)-|:calls|->(first:tool {output: 1});
(first)-|:control|->(second:tool {output: 2});
"#;
    for (source, located, message) in [
        (
            format!("{base}(root)-|:calls|->(other:tool {{output: 3}});\n(other)-|:control{{guard: false}}|->(first);"),
            "(first:tool {output: 1})",
            "repeated arrivals require a join or an occurrence policy",
        ),
        (
            format!("{base}(second)-|:control{{guard: false}}|->(first);\n(second)-|retry:control{{guard: false}}|->(first);"),
            "retry:control{guard: false}",
            "more than one back edge to one step is not supported by mocking yet",
        ),
        (
            format!("{base}(second)-|:control{{guard: false}}|->(root);"),
            ":control{guard: false}",
            "cycle edges cannot target the trace entry span",
        ),
        (
            base.replace(
                "(first)-|:control|->(second:tool {output: 2});",
                "(root) =|:each{items: 0..1}|=>[-|:calls|->(second:tool {output: 2})];\n(root)-|:calls|->(reader:tool {output: second.output});",
            ),
            "(second:tool {output: 2})",
            "`second` runs once for each iteration of its split, read it from a step in the iteration or through a join",
        ),
    ] {
        let errors = Bundle.compile_module(&source, false).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:#?}");
        let range = errors[0].r#where;
        assert_eq!(errors[0].what, message, "{source}");
        assert_eq!(&source[range.start..range.end], located, "{errors:#?}");
    }
}

#[test]
fn the_world_example_agrees_in_data_and_code() {
    // the policies, the flight and what the traveler asks are built beside the agent, and none of it emits a span
    let source = include_str!("fixtures/flight_change.bt");
    let model = lower(source).unwrap();
    // the last seed is past what a TypeScript number holds exactly
    let seeds: Vec<u64> = (1..=12).chain([u64::MAX]).collect();
    let project = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    // the spans of the first trace of each seed, as an agent reports them
    let mut traces = Vec::new();
    for seed in &seeds {
        let batch = data::generate(
            model.clone(),
            1,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            *seed,
        )
        .unwrap();
        let names: Vec<_> = batch.events.iter().map(|event| event.name.as_str()).collect();
        assert_eq!(names, ["flight-change", "search_flights", "Chat Completion"]);
        let spans: Vec<_> = (batch.events.iter())
            .map(|event| (project(&event.input), project(&event.output)))
            .collect();
        // the fee the policies state is the fee the reply quotes, and the flight the tool returns is the one it describes
        let policies = spans[2].0[0]["content"].as_str().unwrap();
        let reply = spans[2].1["content"].as_str().unwrap();
        let fee = if policies.contains("costs 75 USD") {
            "75 USD"
        } else {
            "50 USD"
        };
        assert!(policies.starts_with(&format!(
            "Follow the change policies. A same-day change costs {fee}. The change window"
        )));
        assert!(reply.starts_with(&format!(
            "I found a later flight, and a same-day change costs {fee}. It leaves on November 20, 2026 at "
        )));
        let departs = if spans[1].1["departs"] == "17:30" {
            "5:30 PM"
        } else {
            "7:05 PM"
        };
        assert!(
            reply.contains(&format!(" at {departs}. The fare difference must be paid")),
            "{reply}"
        );
        assert_eq!(spans[0].1, reply);
        // the traveler writes in lower case
        let asked = spans[2].0[1]["content"].as_str().unwrap();
        assert_eq!(asked, asked.to_lowercase());
        traces.push(spans);
    }
    let asked: std::collections::BTreeSet<_> = traces.iter().map(|spans| spans[2].0[1]["content"].to_string()).collect();
    let departures: std::collections::BTreeSet<_> = traces.iter().map(|spans| spans[1].1["departs"].to_string()).collect();
    assert!(asked.len() > 3, "{asked:?}");
    assert_eq!(departures.len(), 2);
    // a generated agent given a seed builds the world of that seed's first trace
    let runs = [
        execute_generated(
            &model,
            ScorerLang::Python,
            "python3",
            "check.py",
            &format!(
                "from agents.flight_change.agent import run_details\nimport json\nprint(json.dumps([run_details(seed=seed) for seed in {seeds:?}]))"
            ),
        ),
        execute_generated(
            &model,
            ScorerLang::Typescript,
            "node",
            "check.mts",
            &format!(
                "import {{runDetails}} from './agents/flight_change/agent.mts'; console.log(JSON.stringify([{}].map(seed => runDetails(undefined, Math.random, seed))));",
                (seeds.iter().map(|seed| format!("{seed}n")).collect::<Vec<_>>()).join(", ")
            ),
        ),
    ];
    for run in &runs {
        for (details, trace) in run.as_array().unwrap().iter().zip(&traces) {
            let spans = details["spans"].as_array().unwrap();
            let names: Vec<_> = spans.iter().map(|span| span["name"].as_str().unwrap()).collect();
            assert_eq!(names, ["flight-change", "search_flights", "Chat Completion"]);
            for (span, (input, output)) in spans.iter().zip(trace) {
                assert_eq!(&span["input"], input);
                assert_eq!(&span["output"], output);
            }
            assert_eq!(details["output"], trace[2].1["content"]);
        }
    }
    // the seed fixes the world and not how long a model call takes, which each run draws for itself
    let untimed = |run: &Value| {
        let mut run = run.clone();
        for details in run.as_array_mut().unwrap() {
            for span in details["spans"].as_array_mut().unwrap() {
                span.as_object_mut().unwrap().remove("duration");
                span.as_object_mut().unwrap().remove("start");
                if let Some(metrics) = span.get_mut("metrics").and_then(Value::as_object_mut) {
                    metrics.remove("time_to_first_token");
                }
            }
        }
        run
    };
    assert_eq!(untimed(&runs[0]), untimed(&runs[1]));
    // an agent given a trace as well builds the world of that trace
    let later = data::generate(
        model.clone(),
        4,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        7,
    )
    .unwrap();
    let fourth = project(&later.events[3 * 3 + 2].output)["content"].clone();
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        "from agents.flight_change.agent import run_details\nimport json\nprint(json.dumps(run_details(seed=7, trace=3)))",
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        "import {runDetails} from './agents/flight_change/agent.mts'; console.log(JSON.stringify(runDetails(undefined, Math.random, 7, 3)));",
    );
    assert_eq!(python["output"], fourth);
    assert_eq!(typescript["output"], fourth);
    // without a seed the agent still builds one of the worlds the graph allows
    for details in generated_runs(&model, "flight_change") {
        let reply = details["output"].as_str().unwrap();
        assert!(
            reply.starts_with("I found a later flight, and a same-day change costs "),
            "{reply}"
        );
    }
    // the world leaves no function, deferred value or graph behind, and the agent takes a seed and a trace
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let library = |name: &str| name.contains("runtime") || name.contains("english_data");
        // the data the runtime reads is a module of its own, written over lines
        let data = (assembly.files.iter())
            .find(|file| file.name.contains("english_data"))
            .unwrap();
        assert!(data.contents.lines().all(|line| line.len() < 400), "{}", data.name);
        let runtime = (assembly.files.iter())
            .find(|file| file.name.contains("agent_runtime"))
            .unwrap();
        assert!(!runtime.contents.contains("english_data"));
        let english = assembly.files.iter().find(|f| f.name.contains("english_runtime")).unwrap();
        assert!(english.contents.contains("english_data") && english.contents.lines().all(|line| line.len() < 2000));
        for file in assembly.files.iter().filter(|file| !library(&file.name)) {
            for told in ["chance(", "included", "fee(", "FeeResult", "_lazy", "policies(", "ask("] {
                assert!(!file.contents.contains(told), "{told} in {}", file.name);
            }
        }
        let agent = (assembly.files.iter())
            .find(|file| file.name.contains("/flight_change/agent.") && !file.name.contains("runtime"))
            .unwrap();
        let seeded = match lang {
            ScorerLang::Python => "ExecutionContext(logger, seeded(random_source, seed, trace))",
            ScorerLang::Typescript => "new ExecutionContext(logger, seeded(randomSource, seed, trace))",
        };
        assert!(agent.contents.contains(seeded), "{}", agent.contents);
    }
    // an agent that walks nothing takes no seed
    let plain = lower(include_str!("fixtures/computed_fields.bt")).unwrap();
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let assembly = code::assemble_agents(&plain, lang, &CodeTarget::new("local-test")).unwrap();
        assert!(!assembly.files.iter().any(|file| file.name.contains("english_")));
        let own = (assembly.files.iter()).filter(|file| !file.name.contains("runtime") && !file.name.contains("_data"));
        assert!(own.into_iter().all(|file| !file.contents.contains("seed")));
    }
}

#[test]
fn a_walk_drawn_for_more_than_a_trace_agrees_in_data_and_code() {
    // the desk is drawn once for the run and the mood once for every three traces
    let source = r#"(desk:sentence{per: "run"})
    -|:control|->(:part{subject: "the desk"})
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:part{verb: "open", complement: "at nine"}),
        -|:control{weight: 1}|->(:part{verb: "open", complement: "at ten"}),
        -|:control{weight: 1}|->(:part{verb: "close", complement: "at noon"}),
    ];
(mood:sentence{per: floor(context.trace_index / 3)})
    -|:control|->(:part{subject: "I", person: "first"})
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:part{verb: "wait"}),
        -|:control{weight: 1}|->(:part{verb: "leave"}),
        -|:control{weight: 1}|->(:part{verb: "stay"}),
    ];
(desk_hours:agent {input: "hi", output: t.output});
(desk_hours)-|:control|->(t:task{name: "t"} {input: desk_hours.input, output: [desk.text, mood.text]});
"#;
    let model = lower(source).unwrap();
    for seed in [1u64, 2, 3, 4, 5, 6] {
        let batch = data::generate(
            model.clone(),
            6,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            seed,
        )
        .unwrap();
        let said: Vec<_> = (batch.events.iter())
            .map(|event| event.output.as_ref().unwrap().project(&()).unwrap())
            .collect();
        assert!(said.iter().all(|turn| turn[0] == said[0][0]), "{said:?}");
        assert!(said[..3].iter().all(|turn| turn[1] == said[0][1]), "{said:?}");
        assert!(said[3..].iter().all(|turn| turn[1] == said[3][1]), "{said:?}");
        // an agent given the seed is the first trace of the run
        let python = execute_generated(
            &model,
            ScorerLang::Python,
            "python3",
            "check.py",
            &format!(
                "from agents.desk_hours.agent import run_details\nimport json\nprint(json.dumps(run_details(seed={seed})))"
            ),
        );
        let typescript = execute_generated(
            &model,
            ScorerLang::Typescript,
            "node",
            "check.mts",
            &format!(
                "import {{runDetails}} from './agents/desk_hours/agent.mts'; console.log(JSON.stringify(runDetails(undefined, Math.random, {seed})));"
            ),
        );
        assert_eq!(python["output"], said[0]);
        assert_eq!(typescript["output"], said[0]);
    }
}

#[test]
fn every_piece_of_a_world_agrees_in_data_and_code() {
    // a walk inside a walk, a fact, entities and a relation, a persona, a repeat and a read of the agent's input
    let model = lower(include_str!("fixtures/world.bt")).unwrap();
    let seeds = [1u64, 2, 3, 4, 5, 6];
    let outputs: Vec<Value> = (seeds.iter())
        .map(|seed| {
            let batch = data::generate(
                model.clone(),
                1,
                Duration::from_secs(3600),
                data::Distribution::Even,
                UNIX_EPOCH + Duration::from_secs(7200),
                *seed,
            )
            .unwrap();
            batch.events[0].output.as_ref().unwrap().project(&()).unwrap()
        })
        .collect();
    for output in &outputs {
        // each part of the world is read the same way wherever it is read
        assert!(
            output["policies"]
                .as_str()
                .unwrap()
                .starts_with(output["fee"].as_str().unwrap())
        );
        assert_eq!(output["holds"], json!([output["flight"]]));
        assert_eq!(output["who"], "Maya");
        assert_eq!(output["said"], json!([output["ask"]]));
        assert_eq!(output["ask"], "can i change my flight?");
        assert_eq!(output["reasons"].as_array().unwrap().len(), 3);
        assert_eq!(output["tickets"][1], json!({"seat":"8A", "position":1, "total":2}));
    }
    let distinct = |key: &str| {
        outputs
            .iter()
            .map(|output| output[key].to_string())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    };
    assert!(distinct("fee") > 1 && distinct("fare") > 1 && distinct("flight") > 1 && distinct("reasons") > 1);
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        &format!("from agents.desk.agent import run\nimport json\nprint(json.dumps([run(seed=seed) for seed in {seeds:?}]))"),
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        &format!(
            "import {{run}} from './agents/desk/agent.mts'; console.log(JSON.stringify({seeds:?}.map(seed => run(undefined, Math.random, seed))));"
        ),
    );
    assert_eq!(python, Value::Array(outputs.clone()));
    assert_eq!(typescript, Value::Array(outputs));
    // nothing of the world is deferred, and its helpers print under readable names
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let agent = (assembly.files.iter())
            .find(|file| file.name.contains("/desk/agent.") && !file.name.contains("runtime"))
            .unwrap();
        for told in ["_lazy", "_world"] {
            assert!(!agent.contents.contains(told), "{told} in {}", agent.contents);
        }
    }
}

#[test]
fn a_way_of_talking_that_samples_agrees_in_data_and_code() {
    // typos and a wording that may or may not apply are drawn by the seed, like a split
    let source = r#"+(sloppy:schema)
    -|:on|->(vertex)
    -|:provides{speaker: {type: "object", value: {wording: {style: "text_message", probability: 0.6, typos: {probability: 0.7, max_errors: 2}}}}}|->(context);
+(texter:vertex {said: {type: "array", value: context.steps}, gives: {type: "array", value: self.said}})
    -|:extends|->(walk)
    -|:has|->(sloppy);
(maya:texter)
    -|:control|->(one:sentence)
        -|:control|->(:part{subject: "I", person: "first", modal: "can", form: "question", verb: "change", complement: "my flight because the meeting moved"})
    -|:control|->(two:sentence)
        -|:control|->(:part{subject: "the people", number: "plural", verb: "think", complement: "that the ticket was really expensive"});
(texts:agent {input: "hi", output: t.output});
(texts)-|:control|->(t:task{name: "t"} {input: texts.input, output: maya.said});
"#;
    let model = lower(source).unwrap();
    let seeds: Vec<u64> = (1..=16).collect();
    let said: Vec<Value> = (seeds.iter())
        .map(|seed| {
            let batch = data::generate(
                model.clone(),
                1,
                Duration::from_secs(3600),
                data::Distribution::Even,
                UNIX_EPOCH + Duration::from_secs(7200),
                *seed,
            )
            .unwrap();
            batch.events[0].output.as_ref().unwrap().project(&()).unwrap()
        })
        .collect();
    // the sampling shows: not every seed says it the same way
    let ways: std::collections::BTreeSet<_> = said.iter().map(Value::to_string).collect();
    assert!(ways.len() > 4, "{ways:?}");
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        &format!("from agents.texts.agent import run\nimport json\nprint(json.dumps([run(seed=seed) for seed in {seeds:?}]))"),
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        &format!(
            "import {{run}} from './agents/texts/agent.mts'; console.log(JSON.stringify({seeds:?}.map(seed => run(undefined, Math.random, seed))));"
        ),
    );
    assert_eq!(python, Value::Array(said.clone()));
    assert_eq!(typescript, Value::Array(said));
}

#[test]
fn a_series_agrees_in_data_and_code() {
    // an agent given the seed and a trace is that trace of the run, so it can be any turn of any conversation
    // each conversation runs for two to five turns
    // short conversations are the likeliest
    let source = r#"(chat:series{turns: 2, up_to: 5, weights: [4, 3, 2, 1]});
(mood:sentence{per: chat.number})
    -|:control|->(:part{subject: "I", person: "first"})
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:part{verb: "wait"}),
        -|:control{weight: 1}|->(:part{verb: "leave"}),
        -|:control{weight: 1}|->(:part{verb: "stay"}),
    ];
(desk:agent {input: "hi", output: t.output});
(desk)-|:control|->(t:task{name: "turn"} {
    input: desk.input,
    output: {id: chat.id, turn: chat.turn, length: chat.length, first: chat.first, last: chat.last, mood: mood.text},
    metadata: {conversation_id: chat.id},
});
"#;
    let model = lower(source).unwrap();
    let mut lengths = std::collections::BTreeSet::new();
    let mut later = 0;
    for seed in [1u64, 2, 3, u64::MAX] {
        let batch = data::generate(
            model.clone(),
            12,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            seed,
        )
        .unwrap();
        let traces: Vec<_> = (batch.events.iter())
            .map(|event| event.output.as_ref().unwrap().project(&()).unwrap())
            .collect();
        let identifier = |event: &data::Event| event.metadata.as_ref().unwrap()["conversation_id"].project(&()).unwrap();
        for (event, trace) in batch.events.iter().zip(&traces) {
            assert_eq!(identifier(event), trace["id"]);
            lengths.insert(trace["length"].as_u64().unwrap());
            later += usize::from(trace["turn"] != 0);
        }
        let python = execute_generated(
            &model,
            ScorerLang::Python,
            "python3",
            "check.py",
            &format!(
                "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details(seed={seed}, trace=trace) for trace in range(12)]))"
            ),
        );
        let typescript = execute_generated(
            &model,
            ScorerLang::Typescript,
            "node",
            "check.mts",
            &format!(
                "import {{runDetails}} from './agents/desk/agent.mts'; console.log(JSON.stringify([...Array(12).keys()].map(trace => runDetails(undefined, Math.random, {seed}n, trace))));"
            ),
        );
        for (index, trace) in traces.iter().enumerate() {
            assert_eq!(&python[index]["output"], trace, "python, seed {seed}, trace {index}");
            assert_eq!(&typescript[index]["output"], trace, "typescript, seed {seed}, trace {index}");
            assert_eq!(python[index]["spans"][0]["metadata"]["conversation_id"], trace["id"]);
            assert_eq!(typescript[index]["spans"][0]["metadata"]["conversation_id"], trace["id"]);
        }
    }
    assert!(later > 12, "{later}");
    assert!(lengths.len() > 1, "{lengths:?}");
    // what the conversation computes prints under readable names
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let agent = (assembly.files.iter())
            .find(|file| file.name.contains("/desk/agent.") && !file.name.contains("runtime"))
            .unwrap();
        for told in ["_floor", "_world", "_lazy"] {
            assert!(!agent.contents.contains(told), "{told} in {}", agent.contents);
        }
    }
}

#[test]
fn an_agent_input_that_reads_a_series_agrees_in_data_and_code() {
    // what the caller would say is part of the world, so the authored input reads the turn and a walk drawn for the series
    // the entry reads the series again after its input, which is where the series is sure to be read
    let source = r#"(chat:series{turns: 2, up_to: 4});
(caller:entity{per: chat.number})
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:given{value: {name: "Ada"}}),
        -|:control{weight: 1}|->(:given{value: {name: "Bo"}}),
        -|:control{weight: 1}|->(:given{value: {name: "Cy"}}),
    ];
(desk:agent {input: {name: caller.attributes.name, turn: chat.turn}, output: t.output});
(desk)-|:control|->(t:task{name: "turn"} {
    input: desk.input,
    output: t.input.name,
    metadata: {conversation_id: chat.id, name: caller.attributes.name},
});
"#;
    let model = lower(source).unwrap();
    for seed in [1u64, 2] {
        let batch = data::generate(
            model.clone(),
            8,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            seed,
        )
        .unwrap();
        let python = execute_generated(
            &model,
            ScorerLang::Python,
            "python3",
            "check.py",
            &format!(
                "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details(seed={seed}, trace=trace) for trace in range(8)]))"
            ),
        );
        let typescript = execute_generated(
            &model,
            ScorerLang::Typescript,
            "node",
            "check.mts",
            &format!(
                "import {{runDetails}} from './agents/desk/agent.mts'; console.log(JSON.stringify([...Array(8).keys()].map(trace => runDetails(undefined, Math.random, {seed}, trace))));"
            ),
        );
        for (index, event) in batch.events.iter().enumerate() {
            let input = event.input.as_ref().unwrap().project(&()).unwrap();
            let conversation = event.metadata.as_ref().unwrap()["conversation_id"].project(&()).unwrap();
            for (lang, run) in [("python", &python), ("typescript", &typescript)] {
                assert_eq!(run[index]["spans"][0]["input"], input, "{lang}, seed {seed}, trace {index}");
                assert_eq!(
                    run[index]["spans"][0]["metadata"]["conversation_id"], conversation,
                    "{lang}, seed {seed}, trace {index}"
                );
            }
        }
    }
}

#[test]
fn a_conversation_is_the_messages_up_to_a_turn() {
    // the lists are as long as the series, which is not known until a trace is drawn
    let world = r#"(chat:series{turns: 3});
(customer:persona{per: chat.number})
    -|:control|->(:statement{subject: "I", person: "first", verb: "need", complement: "a refund"})
    -|:control|->(:statement{subject: "the order", verb: "be", complement: "late"})
    -|:control|->(:statement{subject: "that", verb: "work"});
(helper:persona{per: chat.number})
    -|:control|->(:statement{subject: "I", person: "first", modal: "can", verb: "help"})
    -|:control|->(:statement{subject: "I", person: "first", verb: "see", complement: "the order"})
    -|:control|->(:statement{subject: "the refund", verb: "be", complement: "on its way"});
(lookups:list{per: chat.number})
    -|:control|->(:given{value: [{role: "assistant", content: null, tool_calls: [{id: "call_1", name: "find_order"}]}, {role: "tool", tool_call_id: "call_1", content: {status: "late"}}]})
    -|:control|->(:given{value: []})
    -|:control|->(:given{value: []});"#;
    let traces = |read: &str| {
        let source = format!(
            "{world}\n(a:agent {{input: \"hi\", output: t.output}});\n(a)-|:control|->(t:task{{name: \"t\"}} {{input: a.input, output: {read}}});\n"
        );
        let model = lower(&source).unwrap_or_else(|errors| panic!("{errors}"));
        let generated = data::generate(
            model,
            3,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            1,
        );
        generated.map(|batch| {
            (batch.events.iter())
                .map(|event| event.output.as_ref().unwrap().project(&()).unwrap())
                .collect::<Vec<_>>()
        })
    };
    let message = |role: &str, content: &str| json!({"role": role, "content": content});
    let both = r#"conversation({system: "Be brief.", user: customer.said, assistant: helper.said, turn: chat.turn})"#;
    assert_eq!(
        traces(both).unwrap(),
        [
            json!([message("system", "Be brief."), message("user", "I need a refund.")]),
            json!([
                message("system", "Be brief."),
                message("user", "I need a refund."),
                message("assistant", "I can help."),
                message("user", "The order is late."),
            ]),
            json!([
                message("system", "Be brief."),
                message("user", "I need a refund."),
                message("assistant", "I can help."),
                message("user", "The order is late."),
                message("assistant", "I see the order."),
                message("user", "That works."),
            ]),
        ]
    );
    // without the replies it is what the user said, and a null system is left out
    let alone = "conversation({system: null, user: customer.said, turn: chat.turn})";
    assert_eq!(
        traces(alone).unwrap()[2],
        json!([
            message("user", "I need a refund."),
            message("user", "The order is late."),
            message("user", "That works."),
        ])
    );
    // what passed between a message and its reply on an earlier turn sits between them, as written
    let with_calls = "conversation({user: customer.said, assistant: helper.said, between: lookups.items, turn: chat.turn})";
    let called = traces(with_calls).unwrap();
    assert_eq!(called[0], json!([message("user", "I need a refund.")]));
    assert_eq!(
        called[2],
        json!([
            message("user", "I need a refund."),
            {"role": "assistant", "content": null, "tool_calls": [{"id": "call_1", "name": "find_order"}]},
            {"role": "tool", "tool_call_id": "call_1", "content": {"status": "late"}},
            message("assistant", "I can help."),
            message("user", "The order is late."),
            message("assistant", "I see the order."),
            message("user", "That works."),
        ])
    );
    // a read into a message is typed by what the provider declares
    let read = r#"upper(conversation({user: customer.said, turn: chat.turn})[0].content)"#;
    assert_eq!(traces(read).unwrap()[0], json!("I NEED A REFUND."));
    for (call, told) in [
        (
            "conversation({user: customer.said, turn: 3})",
            "turn is a whole number that counts the user's messages from zero",
        ),
        (
            "conversation({user: customer.said, turn: 0.5})",
            "turn is a whole number that counts the user's messages from zero",
        ),
        (
            "conversation({user: customer.said, assistant: helper.said[0:1], turn: 2})",
            "assistant has a reply for every turn before this one",
        ),
        ("conversation({user: [1], turn: 0})", "user is a list of strings"),
        (
            "conversation({user: customer.said, turn: 0, system: 1})",
            "system is a string",
        ),
        (
            "conversation({user: customer.said, between: [[]], turn: 2})",
            "between has an entry for every turn before this one",
        ),
        (
            "conversation({user: customer.said, between: [1, 2, 3], turn: 2})",
            "between has an entry for every turn before this one",
        ),
        ("conversation({user: customer.said})", "takes an object with user and turn"),
        (
            "conversation({user: customer.said, turn: 0, agent: helper.said})",
            "takes an object with user and turn",
        ),
    ] {
        let error = traces(call).unwrap_err().to_string();
        assert!(error.contains(told), "{call}: {error}");
    }
}

#[test]
fn json_text_and_decimal_places_agree_in_data_and_code() {
    let source = r#"(desk:agent {input: "hi", output: answer.output});
(desk)-|:control|->(answer:task{name: "answer"} {
    input: desk.input,
    output: {
        arguments: json({claim_id: "CLM-1", amount: 12.5, whole: 1.0, count: 3, tags: ["a", true, null], nested: {z: 1, a: 2}}),
        text: json("it's plain text"),
        nothing: json(null),
        score: decimal(0.8649, 2),
        half: decimal(7.25, 1),
        kept: decimal(3, 2),
        below: decimal(0.004, 2),
    },
});
"#;
    let model = lower(source).unwrap_or_else(|errors| panic!("{errors}"));
    let batch = data::generate(
        model.clone(),
        1,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        1,
    )
    .unwrap();
    let output = batch.events[0].output.as_ref().unwrap().project(&()).unwrap();
    assert_eq!(
        output,
        json!({
            // compact, with the keys of each object in order
            "arguments": r#"{"amount":12.5,"claim_id":"CLM-1","count":3,"nested":{"a":2,"z":1},"tags":["a",true,null],"whole":1.0}"#,
            "text": r#""it's plain text""#,
            "nothing": "null",
            // halves round up, and the result is a float
            "score": 0.86,
            "half": 7.3,
            "kept": 3.0,
            "below": 0.0,
        })
    );
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        "from agents.desk.agent import run_details\nimport json\nprint(json.dumps(run_details()))",
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        "import {runDetails} from './agents/desk/agent.mts'; console.log(JSON.stringify(runDetails()));",
    );
    for (lang, run) in [("python", &python), ("typescript", &typescript)] {
        for (key, expected) in output.as_object().unwrap() {
            let found = &run["output"][key];
            match expected.as_f64() {
                // a whole float prints without its point in JavaScript, so numbers are compared by value
                Some(number) => assert_eq!(found.as_f64(), Some(number), "{lang} {key}"),
                None => assert_eq!(found, expected, "{lang} {key}"),
            }
        }
    }
}

#[test]
fn a_conversation_agrees_in_data_and_code() {
    // both sides of a chat are in the world, so any turn has the messages before it
    let source = r#"(chat:series{turns: 2, up_to: 4});
(customer:persona{style: "text_message", per: chat.number})
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "I", person: "first", verb: "need"})
        =|:exclusive|=>[
            -|:control{weight: 1}|->(:part{complement: "a refund"}),
            -|:control{weight: 1}|->(:part{complement: "a receipt"}),
        ]
    -|:control|->(:statement{subject: "the order", verb: "be", complement: "late"})
    -|:control|->(:statement{subject: "that", verb: "work"})
    -|:control|->(:statement{subject: "I", person: "first", verb: "like", complement: "it"});
(helper:persona{per: chat.number})
    -|:control|->(:statement{subject: "I", person: "first", modal: "can", verb: "help"})
    -|:control|->(:statement{subject: "I", person: "first", verb: "see", complement: "the order"})
    -|:control|->(:statement{subject: "the refund", verb: "be", complement: "on its way"})
    -|:control|->(:statement{subject: "you", person: "second", verb: "be", complement: "welcome"});
(lookups:list{per: chat.number})
    -|:control|->(:given{value: [{role: "assistant", content: null, tool_calls: [{id: "call_1", name: "find_order"}]}, {role: "tool", tool_call_id: "call_1", content: {status: "late"}}]})
    -|:control|->(:given{value: []})
    -|:control|->(:given{value: []})
    -|:control|->(:given{value: []});
(desk:agent {input: customer.said[chat.turn], output: answer.output});
(desk)-|:control|->(answer:task{name: "answer"} {input: desk.input, output: reply.output.content})
    -|:calls|->(reply:llm{name: "chat_completion"} {
        input: conversation({system: "Be brief.", user: customer.said, assistant: helper.said, between: lookups.items, turn: chat.turn}),
        output: {role: "assistant", content: helper.said[chat.turn]},
    });
"#;
    let model = lower(source).unwrap();
    let mut longest = 0;
    for seed in [1u64, 2] {
        let batch = data::generate(
            model.clone(),
            8,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            seed,
        )
        .unwrap();
        let python = execute_generated(
            &model,
            ScorerLang::Python,
            "python3",
            "check.py",
            &format!(
                "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details(seed={seed}, trace=trace) for trace in range(8)]))"
            ),
        );
        let typescript = execute_generated(
            &model,
            ScorerLang::Typescript,
            "node",
            "check.mts",
            &format!(
                "import {{runDetails}} from './agents/desk/agent.mts'; console.log(JSON.stringify([...Array(8).keys()].map(trace => runDetails(undefined, Math.random, {seed}, trace))));"
            ),
        );
        let steps: Vec<_> = batch.events.iter().filter(|event| event.name == "chat_completion").collect();
        assert_eq!(steps.len(), 8);
        for (index, step) in steps.iter().enumerate() {
            let input = step.input.as_ref().unwrap().project(&()).unwrap();
            let messages = input.as_array().unwrap();
            // a system message, a user message and a reply for each earlier turn, the tool call and its result of the first, and the message of this turn
            assert_eq!(messages.len() % 2, 0, "{input}");
            assert_eq!(messages.last().unwrap()["role"], "user");
            longest = longest.max(messages.len());
            for (lang, run) in [("python", &python), ("typescript", &typescript)] {
                let span = (run[index]["spans"].as_array().unwrap().iter())
                    .find(|span| span["name"] == "chat_completion")
                    .unwrap();
                assert_eq!(span["input"], input, "{lang}, seed {seed}, trace {index}");
            }
        }
    }
    assert!(longest >= 6, "{longest}");
    // the call reads as a library function in the generated agent
    for (lang, name) in [
        (ScorerLang::Python, "chat_messages("),
        (ScorerLang::Typescript, "chatMessages("),
    ] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let agent = (assembly.files.iter())
            .find(|file| file.name.contains("/desk/agent.") && !file.name.contains("runtime"))
            .unwrap();
        assert!(agent.contents.contains(name), "{}", agent.contents);
        assert!(!agent.contents.contains("_world"), "{}", agent.contents);
    }
}

#[test]
fn every_fixture_agent_reads_as_written_by_hand() {
    // no deferred values, no span bookkeeping, and no helper under a private name
    for source in [
        include_str!("fixtures/agent_tool_loop.bt"),
        include_str!("fixtures/computed_fields.bt"),
        include_str!("fixtures/customer_support_agent.bt"),
        include_str!("fixtures/dataset_cases.bt"),
        include_str!("fixtures/error_and_escalation.bt"),
        include_str!("fixtures/experiments.bt"),
        include_str!("fixtures/fanout_parallel_workers.bt"),
        include_str!("fixtures/flight_change.bt"),
        include_str!("fixtures/multi_turn_conversation.bt"),
        include_str!("fixtures/rag_pipeline.bt"),
        include_str!("fixtures/scoring_automations.bt"),
        include_str!("fixtures/supervisor_and_subagents.bt"),
        include_str!("fixtures/topics_automations.bt"),
        include_str!("fixtures/windowed_session.bt"),
    ] {
        let model = lower(source).unwrap();
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
            let agents: Vec<_> = (assembly.files.iter())
                .filter(|file| file.name.contains("/agent.") && !file.name.contains("runtime"))
                .collect();
            assert!(!agents.is_empty());
            for file in agents {
                // the agent's own code follows its imports
                let body = file.contents.split_once("_MISSING = ").unwrap().1;
                for told in [".fields[", ".children[", ".iterations"] {
                    assert!(!body.contains(told), "{told} in {}", file.name);
                }
                let bytes = body.as_bytes();
                for (at, _) in body.match_indices('_') {
                    let starts = at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
                    let name: String = body[at..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    let called = body[at + name.len()..].starts_with('(');
                    assert!(!(starts && called), "private helper {name} in {}", file.name);
                }
            }
        }
    }
}

#[test]
fn an_entry_that_reads_its_sibling_takes_a_name_no_value_has() {
    // an entry that reads its sibling takes a name of its own, and a value here already has that
    // name, so the entry is told apart by a number and the loop still prints in the order it runs
    let source = CYCLE_SOURCE
        .replace(
            "input: ~|:data {retrying.input}|~>, output: finish.output});",
            "input: ~|:data {retrying.input}|~>, output: finish.output, local: {metrics_prompt_tokens: 1}});",
        )
        .replace(
            "earlier: len(context.history.lookup)},\n});",
            "earlier: len(context.history.lookup)},\n    metrics: {prompt_tokens: len(context.history.lookup) + 5, tokens: self.metrics.prompt_tokens + 1},\n});",
        );
    assert_ne!(source, CYCLE_SOURCE);
    let model = lower(&source).unwrap();
    for (lang, name) in [
        (ScorerLang::Python, "metrics_prompt_tokens_2"),
        (ScorerLang::Typescript, "metricsPromptTokens2"),
    ] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let agent = workflow(&assembly, "retrying");
        assert!(agent.contains(name), "{agent}");
        assert!(!agent.contains("_lazy("), "{agent}");
    }
    let names = ["root", "lookup", "check", "lookup", "check", "lookup", "check", "finish"];
    for result in generated_runs(&model, "retrying") {
        assert_eq!(result["output"], json!({"attempt":2,"earlier":2}));
        assert_eq!(
            result["spans"]
                .as_array()
                .unwrap()
                .iter()
                .map(|span| span["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            names
        );
    }
}

#[test]
fn a_step_that_reads_a_later_step_runs_in_the_deferred_form() {
    // the first step reads the one after it, so no order of statements computes each before it is
    // read, and every value is computed when it is first read instead
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task {input: a.input, output: first.input});
(t)-|:calls|->(first:tool {input: second.output, output: 1});
(first)-|:control|->(second:tool {output: 2});
"#;
    let model = lower(source).unwrap();
    let batch = one_trace(source);
    let first = batch.events.iter().find(|event| event.name == "first").unwrap();
    assert_eq!(first.input.as_ref().unwrap().project(&()).unwrap(), json!(2));
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let (agent, _) = agent_module(&model, lang);
        assert!(agent.contains("_lazy("), "{agent}");
    }
    for details in generated_runs(&model, "a") {
        assert_eq!(details["output"], json!(2), "{details}");
        assert_eq!(step(&details, "first")["input"], json!(2), "{details}");
    }
    let rounds = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task {input: a.input, output: "ok"});
(t)=|:each{items: [0,1,2]}|=>[-|:calls|->(first:tool {input: [second.output, second.output], output: context.index})];
(first)-|:control{guard: context.index != 1}|->(second:tool {output: context.index + 7});
"#;
    for (items, expected) in [
        ("[0,1,2]", vec![json!([7, 7]), json!([null, null]), json!([9, 9])]),
        ("[]", vec![]),
    ] {
        let source = rounds.replace("[0,1,2]", items);
        let model = lower(&source).unwrap();
        let batch = one_trace(&source);
        let names: Vec<_> = batch.events.iter().map(|event| event.name.as_str()).collect();
        let inputs: Vec<_> = batch
            .events
            .iter()
            .filter(|e| e.name == "first")
            .map(|e| e.input.as_ref().unwrap().project(&()).unwrap())
            .collect();
        assert_eq!(inputs, expected);
        if expected.is_empty() {
            assert_eq!(names, ["t"]);
        } else {
            assert_eq!(names, ["t", "first", "second", "first", "first", "second"]);
        }
        for details in generated_runs(&model, "a") {
            let spans = details["spans"].as_array().unwrap();
            assert_eq!(spans.iter().map(|s| s["name"].as_str().unwrap()).collect::<Vec<_>>(), names);
            assert_eq!(
                spans
                    .iter()
                    .filter(|s| s["name"] == "first")
                    .map(|s| s["input"].clone())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
    let effect = rounds.replace("context.index + 7", "range(1, 10)");
    let model = lower(&effect).unwrap();
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let error = code::assemble_agents(&model, lang, &CodeTarget::new("local-test"))
            .err()
            .unwrap();
        assert!(error.to_string().contains("effect before control reaches"), "{error}");
    }
}

#[test]
fn a_duration_reaches_the_step_that_logs_it() {
    // one branch of a split draws its duration and the other writes it, as a float or from a local
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {input: a.input, output: "ok", local: {slow: a.input == "hi"}});
(t)-|:calls|->(plan:llm{name: "plan"} {input: t.input, output: "go"});
(plan)
    =|:exclusive|=>[
        -|:control{guard: !t.local.slow}|->(quick:tool{name: "lookup"} {input: t.input, output: {found: true}, duration: range(0.1, 0.2)}),
        -|:control{guard: t.local.slow}|->(slow:tool{name: "lookup"} {input: t.input, output: {found: false}, duration: 3.0}),
    ];
"#;
    for (written, seconds) in [("3.0", 3.0), ("t.local.slow ? 1.5 : 2", 1.5)] {
        let model = lower(&source.replace("duration: 3.0", &format!("duration: {written}"))).unwrap();
        // a written number is handed to the step, in either language, and not kept behind a helper
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
            let agent = workflow(&assembly, "a");
            // one that is computed is a value of the branch that runs the step, and no helper is called for it
            let helper = agent.contains("def slow_duration") || agent.contains("function slowDuration");
            assert!(!helper, "{}", agent);
            let computed = if lang == ScorerLang::Python {
                "duration = 1.5 if turn_slow else 2"
            } else {
                "const duration = turnSlow ? 1.5 : 2"
            };
            assert_eq!(agent.contains(computed), written != "3.0", "{}", agent);
            // a float needs no mark where it is only read as seconds
            assert!(!agent.contains("_float"), "{}", agent);
            // the agent's own value that a step is also called is named for the agent, not numbered
            let own = if lang == ScorerLang::Python { "turn_slow" } else { "turnSlow" };
            assert!(agent.contains(own), "{}", agent);
            for numbered in ["slow2", "slow_2", "duration2", "duration_2"] {
                assert!(!agent.contains(numbered), "{numbered} in {}", agent);
            }
        }
        // a step that reads a name nothing gave it fails when it runs
        for details in generated_runs(&model, "a") {
            let spans = details["spans"].as_array().unwrap();
            let slow = spans.iter().find(|span| span["output"] == json!({"found": false})).unwrap();
            assert_eq!(slow["duration"].as_f64(), Some(seconds), "{details}");
        }
    }
}

#[test]
fn a_result_that_may_be_null_has_one_named_type() {
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {input: a.input, output: "ok", local: {sent: chance(0.5)}})
    -|:calls|->(mail:tool{name: "send_summary"} {
        input: t.input,
        output: t.local.sent ? {delivered: true} : null,
    });
"#;
    let model = lower(source).unwrap();
    for (lang, declared, returned, held) in [
        (
            ScorerLang::Python,
            "class SendSummaryResult(TypedDict):\n    delivered: bool\n",
            ") -> SendSummaryResult | None:",
            "result: SendSummaryResult | None = None",
        ),
        (
            ScorerLang::Typescript,
            "export type SendSummaryResult = {\"delivered\": boolean};",
            "): SendSummaryResult | null {",
            "let result: SendSummaryResult | null = null;",
        ),
    ] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let file = |part: &str| {
            &(assembly.files.iter())
                .find(|file| file.name.contains(part))
                .unwrap()
                .contents
        };
        let types = file("/a/contracts.");
        assert!(types.contains(declared), "{types}");
        // the type is declared once, and nothing declares it again as itself or null
        assert_eq!(types.matches("SendSummaryResult").count(), 1, "{types}");
        let agent = assembly
            .files
            .iter()
            .find(|file| file.name.contains("/tools/") && file.contents.contains(returned))
            .map(|f| &f.contents)
            .unwrap();
        assert!(agent.contains(returned) && agent.contains(held), "{agent}");
        let imports = agent
            .split_once(returned.split_once("SendSummaryResult").unwrap().0)
            .unwrap()
            .0;
        assert_eq!(imports.matches("SendSummaryResult").count(), 1, "{agent}");
    }
}

#[test]
fn types_are_named_for_what_they_are_and_written_as_their_fields_are() {
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {input: a.input, output: second.output.content})
    -|:calls|->(first:llm{name: "draft"} {
        input: [{role: "user", content: t.input}],
        output: {role: "assistant", content: "a draft"},
    })
        -|:control|->(count:tool{name: "count_words"} {
            input: {text: first.output.content},
            output: {words: 2, ratio: 0.5, label: "short"},
        })
        -|:control|->(second:llm{name: "revise"} {
            input: [{role: "user", content: count.output.label}],
            output: {role: "assistant", content: "a revision"},
        });
"#;
    let model = lower(source).unwrap();
    for (lang, message, counted) in [
        (
            ScorerLang::Python,
            "class ChatMessage(TypedDict):\n    role: str\n    content: str\n",
            "class CountWordsResult(TypedDict):\n    words: int\n    ratio: int | float\n    label: str\n",
        ),
        (
            ScorerLang::Typescript,
            "export type ChatMessage = {\"role\": string; \"content\": string};",
            "export type CountWordsResult = {\"words\": number; \"ratio\": number; \"label\": string};",
        ),
    ] {
        let (agent, types) = agent_module(&model, lang);
        // a message is one type whichever step writes it, with its fields in the order they are written
        assert_eq!(types.matches(message).count(), 1, "{types}");
        // a whole number is an integer, and the fields of a result stand as its step writes them
        assert!(types.contains(counted), "{types}");
        // the usage of a model call is one call, and one block brings in what the module reads
        let (usage, blocks) = if lang == ScorerLang::Python {
            (
                "span.log(metrics=token_usage(request, result))",
                agent.matches("from lib.token_count import").count(),
            )
        } else {
            ("span.log({ metrics: tokenUsage(request, result) });", 1)
        };
        assert_eq!(agent.matches(usage).count(), 2, "{agent}");
        assert_eq!(blocks, 1, "{agent}");
        for told in ["count_tokens", "countTokens", "prompt_tokens"] {
            assert!(!agent.contains(told), "{told} in {agent}");
        }
        // neither model step lends the other the name of what it returns
        for borrowed in ["DraftResult", "ReviseResult"] {
            assert!(
                !agent.contains(borrowed) && !types.contains(borrowed),
                "{borrowed} in {agent}\n{types}"
            );
        }
    }
}

fn workflow(assembly: &code::Assembly, name: &str) -> String {
    let dir = format!("src/agents/{name}/");
    assembly
        .files
        .iter()
        .filter(|file| {
            file.name
                .strip_prefix(&dir)
                .is_some_and(|part| part.starts_with("agent.") || part.starts_with("tools/"))
        })
        .map(|file| file.contents.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

// the agent module of an assembly and the types it declares, which is empty when it declares none
fn agent_module(model: &bts_core::mocking::Model, lang: ScorerLang) -> (String, String) {
    let assembly = code::assemble_agents(model, lang, &CodeTarget::new("local-test")).unwrap();
    let file = |part: &str| {
        (assembly.files.iter())
            .find(|file| file.name.contains(part) && !file.name.contains("runtime"))
            .map(|file| file.contents.clone())
            .unwrap_or_default()
    };
    (workflow(&assembly, "a"), file("/a/contracts."))
}

// the text of one function of an agent module

fn function_text<'a>(agent: &'a str, name: &str) -> &'a str {
    let start = (["def ", "function "].iter())
        .find_map(|keyword| agent.find(&format!("{keyword}{name}(")))
        .unwrap_or_else(|| panic!("no function {name} in {agent}"));
    let rest = &agent[start..];
    let end = ([
        "\ndef ",
        "\nfunction ",
        "\nexport function ",
        "\n# Generated by bts",
        "\n// Generated by bts",
    ]
    .iter())
    .filter_map(|keyword| rest[1..].find(keyword))
    .min()
    .map_or(rest.len(), |end| end + 1);
    &rest[..end]
}

// The function that holds what an agent does, in either language.
fn entry_text(agent: &str) -> &str {
    let name = if agent.contains("def run_details(") {
        "run_details"
    } else {
        "runDetails"
    };
    function_text(agent, name)
}

fn step<'a>(details: &'a Value, name: &str) -> &'a Value {
    (details["spans"].as_array().unwrap().iter())
        .find(|span| span["name"] == name)
        .unwrap_or_else(|| panic!("no span {name} in {details}"))
}

#[test]
fn a_format_adds_no_empty_text() {
    // a template that starts or ends with a value has no text before or after it
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {
    input: a.input,
    output: {id: format("msg_{}", hex(12)), cost: format("{} dollars", 5), both: format("{}{}", a.input, 5), only: format("{}", 7)},
});
"#;
    let model = lower(source).unwrap();
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let (agent, _) = agent_module(&model, lang);
        let body = agent.split_once("_MISSING = ").unwrap().1;
        assert!(body.contains("\"msg_\""), "{body}");
        assert!(!body.contains("\"\""), "{body}");
    }
    for details in generated_runs(&model, "a") {
        let output = &details["output"];
        let id = output["id"].as_str().unwrap();
        assert!(id.starts_with("msg_") && id.len() == 16, "{details}");
        assert_eq!(output["cost"], "5 dollars", "{details}");
        assert_eq!(output["both"], "hi5", "{details}");
        assert_eq!(output["only"], "7", "{details}");
    }
}

#[test]
fn an_error_and_a_result_are_set_only_where_they_have_a_value() {
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {input: a.input, output: "ok", local: {sent: a.input == "hi"}})
    -|:calls|->(mail:tool{name: "send_summary"} {
        input: t.input,
        output: t.local.sent ? {delivered: true} : null,
        error: t.local.sent ? null : "550 mailbox unavailable",
    });
"#;
    for (written, output, error) in [
        ("==", json!({"delivered": true}), None),
        ("!=", Value::Null, Some("550 mailbox unavailable")),
    ] {
        let model = lower(&source.replace("a.input ==", &format!("a.input {written}"))).unwrap();
        for (lang, name) in [(ScorerLang::Python, "send_summary"), (ScorerLang::Typescript, "sendSummary")] {
            let (agent, _) = agent_module(&model, lang);
            let mail = function_text(&agent, name);
            // the result starts as null, so no path assigns null to it again
            assert!(!mail.contains("else"), "{mail}");
            // the error is logged once, under the test for it, and never as null
            assert_eq!(mail.matches("550 mailbox unavailable").count(), 1, "{mail}");
            let plain = mail.replace([' ', '"'], "");
            assert!(!plain.contains("error:null") && !plain.contains("error=None"), "{mail}");
            assert_eq!(mail.matches("if ").count(), 2, "{mail}");
        }
        for details in generated_runs(&model, "a") {
            let mail = step(&details, "send_summary");
            assert_eq!(mail["output"], output, "{details}");
            assert_eq!(mail.get("error").and_then(Value::as_str), error, "{details}");
        }
    }
}

#[test]
fn a_step_that_returns_nothing_has_no_result_type() {
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {input: a.input, output: "ok", local: {down: a.input == "hi"}});
(t)-|:calls|->(plan:llm{name: "plan"} {input: t.input, output: "go"});
(plan)
    =|:exclusive|=>[
        -|:control{guard: !t.local.down}|->(found:tool{name: "lookup"} {input: t.input, output: {found: true}}),
        -|:control{guard: t.local.down}|->(failed:tool{name: "lookup"} {input: t.input, output: null, error: "upstream did not respond"}),
    ];
"#;
    let model = lower(source).unwrap();
    for (lang, returned, branch) in [
        (ScorerLang::Python, ") -> None:", "if down:"),
        (ScorerLang::Typescript, "): void {", "if (down) {"),
    ] {
        let (agent, types) = agent_module(&model, lang);
        // nothing is named for a result that is always null, and the branch that runs the step keeps none
        assert!(!types.contains("FailedResult"), "{types}");
        for nothing in ["= null", "= None", ": null", ": None"] {
            assert!(!types.contains(nothing), "{types}");
        }
        assert!(!types.contains("\"failed\"") && !types.contains("failed:"), "{types}");
        let failed = function_text(&agent, "failed");
        assert!(failed.contains(returned), "{failed}");
        assert!(!failed.contains("return"), "{failed}");
        assert!(!failed.contains("result"), "{failed}");
        // the step is called for what it does, on the branch that runs it
        let entry = entry_text(&agent);
        let (_, taken) = entry.split_once(branch).unwrap_or_else(|| panic!("no branch in {entry}"));
        assert!(!entry.contains("= failed(") && taken.contains("failed("), "{entry}");
        assert!(!entry.contains("failed_result") && !entry.contains("failedResult"), "{entry}");
    }
    for details in generated_runs(&model, "a") {
        let spans = details["spans"].as_array().unwrap();
        let failed = spans.iter().find(|span| span["error"] == "upstream did not respond").unwrap();
        assert_eq!(failed["name"], "lookup", "{details}");
        assert_eq!(failed["output"], Value::Null, "{details}");
        assert_eq!(spans.iter().filter(|span| span["name"] == "lookup").count(), 1, "{details}");
    }
}

#[test]
fn a_duration_is_drawn_by_the_step_it_belongs_to() {
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {input: a.input, output: "ok", local: {known: a.input == "hi"}});
(t)-|:calls|->(plan:llm{name: "plan"} {input: t.input, output: "go"});
(plan)
    =|:exclusive|=>[
        -|:control{guard: !t.local.known}|->(greet:tool{name: "greet"} {input: t.input, output: "hello", duration: range(0.5, 0.6)}),
        -|:control{guard: t.local.known}|->(screen:task{name: "screen"} {input: t.input, output: assess.output}),
    ];
(screen)-|:calls|->(history:tool{name: "history"} {input: t.input, output: {prior: 0}, duration: range(0.1, 0.2)})
    -|:control|->(assess:tool{name: "assess"} {input: history.output, output: "low", duration: range(0.3, 0.4)});
"#;
    let model = lower(source).unwrap();
    for (lang, drawn) in [
        (ScorerLang::Python, "duration = sample_range("),
        (ScorerLang::Typescript, "const duration = sampleRange("),
    ] {
        let (agent, _) = agent_module(&model, lang);
        // the step that runs two steps with durations sees neither, since each step draws its own
        let screen = function_text(&agent, "screen");
        assert!(!screen.contains("uration"), "{screen}");
        // a step draws its duration where it runs and calls it that, and no name is numbered
        for name in ["greet", "history", "assess"] {
            assert!(function_text(&agent, name).contains(drawn), "{agent}");
        }
        let body = agent.split_once("_MISSING = ").unwrap().1;
        for (at, _) in body.match_indices("uration") {
            let after = body[at + "uration".len()..].trim_start_matches('_');
            assert!(!after.starts_with(|c: char| c.is_ascii_digit()), "{body}");
        }
    }
    for details in generated_runs(&model, "a") {
        for (name, low, high) in [("history", 0.1, 0.2), ("assess", 0.3, 0.4)] {
            let seconds = step(&details, name)["duration"].as_f64().unwrap();
            assert!((low..=high).contains(&seconds), "{details}");
        }
    }
}

#[test]
fn a_draw_that_cannot_fail_is_a_plain_value() {
    // text around a draw is computed where it is declared, so the steps that read it take a string,
    // and a draw held within bounds is a plain value of the step it belongs to
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {input: a.input, output: "ok", local: {known: a.input == "hi", call_id: format("call_{}", alphanum(24))}});
(t)-|:calls|->(plan:llm{name: "plan"} {input: t.input, output: {id: t.local.call_id}});
(plan)
    =|:exclusive|=>[
        -|:control{guard: !t.local.known}|->(greet:tool{name: "greet"} {input: t.input, output: "hello"}),
        -|:control{guard: t.local.known}|->(screen:task{name: "screen"} {input: {id: t.local.call_id}, output: assess.output}),
    ];
(screen)-|:calls|->(history:tool{name: "history"} {input: t.input, output: {prior: 0}, duration: range(0.1, 0.2)})
    -|:control|->(assess:llm{name: "assess"} {input: history.output, output: "low", duration: clamp(lognormal(0.6, 0.3), 0.3, 2.5)});
"#;
    let model = lower(source).unwrap();
    for (lang, typed) in [
        (ScorerLang::Python, ["call_id: str", "duration = clamp("]),
        (ScorerLang::Typescript, ["callId: string", "const duration = clamp("]),
    ] {
        let (agent, _) = agent_module(&model, lang);
        assert!(!agent.contains("_lazy("), "{agent}");
        for parameter in typed {
            assert!(agent.contains(parameter), "{parameter} in {agent}");
        }
    }
    for details in generated_runs(&model, "a") {
        // the id is drawn once, however many steps read it
        let id = step(&details, "plan")["output"]["id"].as_str().unwrap();
        assert!(id.starts_with("call_") && id.len() == 29, "{details}");
        assert_eq!(step(&details, "screen")["input"]["id"], id, "{details}");
        let seconds = step(&details, "assess")["duration"].as_f64().unwrap();
        assert!((0.3..=2.5).contains(&seconds), "{details}");
    }
}

#[test]
fn a_step_reads_the_steps_inside_an_earlier_turn() {
    // each turn after the first reads the reply of the turn before it, which sits inside that turn,
    // and the last step reads a reply that is only there on one branch
    let source = r#"(desk:agent {input: "hi", output: conv.output});
(desk)-|:control|->(conv:task{name: "conversation"} {
    input: desk.input,
    output: "done",
    local: {kind: weighted(["a", 1], ["b", 1])},
});
(conv)
    =|:exclusive|=>[
        -|:calls{guard: conv.local.kind == "a"}|->(a1:task{name: "turn"} {input: "first a", output: a1_reply.output}),
        -|:calls{guard: conv.local.kind == "b"}|->(b1:task{name: "turn"} {input: "first b", output: "ok"}),
    ];
(a1)-|:calls|->(a1_reply:llm{name: "chat"} {
        input: [{role: "user", content: a1.input}],
        output: {role: "assistant", content: "reply one"},
    });
(a1)-|:control|->(a2:task{name: "turn"} {input: "second a", output: a2_reply.output});
(a2)-|:calls|->(a2_reply:llm{name: "chat"} {
        input: [...a1_reply.input, a1_reply.output, {role: "user", content: a2.input}],
        output: {role: "assistant", content: "reply two"},
    });
(a2)-|:control|->(a3:task{name: "turn"} {input: "third a", output: a3_reply.output});
(a3)-|:calls|->(a3_reply:llm{name: "chat"} {
        input: [...a2_reply.input, a2_reply.output, {role: "user", content: a3.input}],
        output: {role: "assistant", content: "reply three"},
    });
(conv)-|:calls|->(after:task{name: "after"} {input: a1.input, output: a3_reply.output});
"#;
    let model = lower(source).unwrap();
    let second = json!([
        {"role": "user", "content": "first a"},
        {"role": "assistant", "content": "reply one"},
        {"role": "user", "content": "second a"},
    ]);
    let third = json!([
        {"role": "user", "content": "first a"},
        {"role": "assistant", "content": "reply one"},
        {"role": "user", "content": "second a"},
        {"role": "assistant", "content": "reply two"},
        {"role": "user", "content": "third a"},
    ]);
    // the steps of each branch as the data has them
    let batch = data::generate(
        model.clone(),
        16,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        7,
    )
    .unwrap();
    let value = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    let mut branches: Vec<Vec<Value>> = Vec::new();
    for root in batch.events.iter().filter(|event| event.span_parents.is_empty()) {
        let mut steps: Vec<Value> = (batch.events.iter())
            .filter(|event| event.root_span_id == root.root_span_id)
            .map(|event| json!([event.name, value(&event.input), value(&event.output)]))
            .collect();
        steps.sort_by_key(|step| step.to_string());
        if !branches.contains(&steps) {
            branches.push(steps);
        }
    }
    branches.sort_by_key(|steps| steps.len());
    assert_eq!(
        branches.iter().map(|steps| steps.len()).collect::<Vec<_>>(),
        [3, 8],
        "{branches:?}"
    );
    assert!(branches[1].contains(&json!(["chat", second, {"role": "assistant", "content": "reply two"}])));
    assert!(branches[1].contains(&json!(["chat", third, {"role": "assistant", "content": "reply three"}])));
    assert!(branches[0].contains(&json!(["after", null, null])));
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details(random_source=lambda: draw) for draw in [0.99, 0.0]]))",
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        "import {runDetails} from './agents/desk/agent.mts'; console.log(JSON.stringify([0.99, 0].map(draw => runDetails(undefined, () => draw))));",
    );
    for (lang, runs) in [("python", &python), ("typescript", &typescript)] {
        for (run, expected) in runs.as_array().unwrap().iter().zip(&branches) {
            let mut steps: Vec<Value> = (run["spans"].as_array().unwrap().iter())
                .map(|span| json!([span["name"], span["input"], span["output"]]))
                .collect();
            steps.sort_by_key(|step| step.to_string());
            assert_eq!(&steps, expected, "{lang}");
        }
    }
    // the replies reach the later turns as values the earlier turns return
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let agent = (assembly.files.iter())
            .find(|file| file.name.contains("/desk/agent.") && !file.name.contains("runtime"))
            .unwrap();
        for helper in ["_child(", "_at(", ".children"] {
            assert!(!agent.contents.contains(helper), "{helper} in {}", agent.contents);
        }
    }
}

#[test]
fn a_scorer_divides_two_integers_as_the_data_does() {
    use bts_core::mocking::ScorerKind;
    use code::Emitter;
    // 900 characters over 400 is 2, and a hundred short of a thousand over 30 is 3 short with 10 left over
    let source = r#"
(checker:agent {input: "go", output: root.output});
(checker)-|:control|->(root:task {input: checker.input, output: "OUTPUT"});
(root)-|:calls|->(length:scorer {score: clamp(len(context.output) / 400, 0, 5) / 10.0});
(root)-|:calls|->(short:scorer {score: ${${len(context.output) - 1000} / 30 + ${len(context.output) - 1000} % 30} / -100.0});
"#
    .replace("OUTPUT", &"x".repeat(900));
    let model = lower(&source).unwrap();
    let batch = one_trace(&source);
    let expected = [("length", 0.2), ("short", 0.13)];
    for (name, score) in expected {
        let event = batch.events.iter().find(|event| event.name == name).unwrap();
        assert_eq!(event.output.as_ref().unwrap().project(&()).unwrap(), json!({"score": score}));
    }
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        for (name, score) in expected {
            let scorer = model.scorers.iter().find(|scorer| scorer.name == name).unwrap();
            let ScorerKind::Code { score: value, steps } = &scorer.kind else {
                panic!("code scorer")
            };
            let module = code::languages::Languages
                .emit(
                    lang,
                    &[code::Item {
                        vertex: Some(scorer.vertex),
                        name,
                        slug: name,
                        score: value,
                        steps,
                        graph: &model.walked.graph,
                        functions: model.functions,
                    }],
                )
                .unwrap();
            let dir = std::env::temp_dir().join(format!("bts-scorer-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            let function = &module.functions[0];
            let (program, file, call) = match lang {
                ScorerLang::Python => (
                    "python3",
                    "check.py",
                    format!("\nimport json\nprint(json.dumps({function}(output='x' * 900)))\n"),
                ),
                ScorerLang::Typescript => (
                    "node",
                    "check.mts",
                    format!("\nconsole.log(JSON.stringify({function}({{output: 'x'.repeat(900)}})))\n"),
                ),
            };
            let path = dir.join(file);
            fs::write(&path, format!("{}{call}", module.source)).unwrap();
            let output = Command::new(program).arg(path).output().unwrap();
            fs::remove_dir_all(dir).unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            let value: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(value["score"], json!(score), "{name} in {}", module.source);
        }
    }
}

// the parameters of every function of an agent module that the function calls as a function
fn called_parameters(agent: &str) -> Vec<String> {
    let mut found = Vec::new();
    let headers = ["def ", "function "];
    let starts: Vec<usize> = (agent.match_indices('\n'))
        .map(|(at, _)| at + 1)
        .filter(|at| headers.iter().any(|header| agent[*at..].starts_with(header)))
        .collect();
    for (index, start) in starts.iter().enumerate() {
        let text = &agent[*start..starts.get(index + 1).copied().unwrap_or(agent.len())];
        let (header, body) = text.split_once('\n').unwrap_or((text, ""));
        let Some((name, rest)) = header.split_once('(') else {
            continue;
        };
        // a parameter ends at a comma outside the brackets of its type
        let mut depth = 0;
        let mut parameters = vec![String::new()];
        for letter in rest.chars() {
            match letter {
                '(' | '[' | '<' | '{' => depth += 1,
                ')' if depth == 0 => break,
                ')' | ']' | '>' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    parameters.push(String::new());
                    continue;
                }
                _ => {}
            }
            parameters.last_mut().unwrap().push(letter);
        }
        for parameter in parameters {
            let parameter = parameter.trim().trim_start_matches('*');
            let end = parameter.find([':', '=', ' ']).unwrap_or(parameter.len());
            let parameter = &parameter[..end];
            let called = format!("{parameter}()");
            let read = body.match_indices(&called).any(|(at, _)| {
                !body[..at]
                    .chars()
                    .next_back()
                    .is_some_and(|before| before.is_alphanumeric() || before == '_' || before == '.')
            });
            if !parameter.is_empty() && read {
                found.push(format!("{} in {}", parameter, name.trim()));
            }
        }
    }
    found
}

// the name, input and output of every span of each trace, in an order that does not depend on timing
fn span_records(batch: &data::EventBatch) -> Vec<Vec<String>> {
    let mut traces: Vec<(String, Vec<String>)> = Vec::new();
    for event in &batch.events {
        let record = json!([
            event.name,
            event.input.as_ref().map(|value| value.project(&()).unwrap()),
            event.output.as_ref().map(|value| value.project(&()).unwrap()),
        ])
        .to_string();
        match traces.iter_mut().find(|(root, _)| *root == event.root_span_id) {
            Some((_, records)) => records.push(record),
            None => traces.push((event.root_span_id.clone(), vec![record])),
        }
    }
    (traces.into_iter())
        .map(|(_, mut records)| {
            records.sort();
            records
        })
        .collect()
}

fn run_records(details: &Value) -> Vec<String> {
    let mut records: Vec<String> = (details["spans"].as_array().unwrap().iter())
        .map(|span| json!([span["name"], span.get("input"), span.get("output")]).to_string())
        .collect();
    records.sort();
    records
}

#[test]
fn a_world_is_computed_once_as_typed_values() {
    // a series, a fact, an entity and a persona with a split, read by the agent's input and by two steps
    let source = r#"(chat:series{turns: 2, up_to: 4, weights: [3, 2, 1]});
(tone:fact{per: chat.number})
    =|:exclusive|=>[
        -|:control{weight: 2}|->(:given{value: "conversational"}),
        -|:control{weight: 1}|->(:given{value: "professional"}),
    ];
(person:entity{per: chat.number})
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:given{value: {name: "Renee Castillo", customer_id: "cus_48121"}}),
        -|:control{weight: 1}|->(:given{value: {name: "Owen Brandt", customer_id: "cus_50977"}}),
    ];
(customer:persona{style: tone.value, per: chat.number})
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "I", person: "first"})
        =|:exclusive|=>[
            -|:control{weight: 2}|->(:part{verb: "need", complement: "to file a claim"}),
            -|:control{weight: 1}|->(:part{verb: "want", complement: "to open a claim"}),
        ]
    -|:control|->(:sentence {defaults: {form: "question"}})
        -|:control|->(:part{subject: "my deductible", verb: "apply", complement: "to this claim"})
    -|:control|->(:sentence {defaults: {form: "question"}})
        -|:control|->(:part{subject: "I", person: "first", modal: "can", verb: "upload", complement: "the photos"})
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "that", verb: "help", complement: "a lot"});
(desk:agent {input: {message: customer.said[chat.turn], customer_id: person.attributes.customer_id}, output: t.output});
(desk)-|:control|->(t:task{name: "turn"} {
    input: desk.input,
    output: {id: chat.id, turn: chat.turn, tone: tone.value, name: person.attributes.name, reply: reply.output},
});
(t)-|:calls|->(lookup:tool{name: "lookup"} {input: {customer_id: person.attributes.customer_id}, output: {holder: person.attributes.name, tone: tone.value}})
    -|:control|->(reply:llm{name: "reply"} {input: conversation({user: customer.said, turn: chat.turn}), output: format("Thanks {}", person.attributes.name)});
"#;
    let model = lower(source).unwrap();
    for (lang, typed) in [
        (
            ScorerLang::Python,
            [
                "person_attributes: PersonAttributes",
                "tone_value: str",
                "customer_said: list[",
            ],
        ),
        (
            ScorerLang::Typescript,
            [
                "personAttributes: PersonAttributes",
                "toneValue: string",
                "customerSaid: Array<",
            ],
        ),
    ] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let agent = workflow(&assembly, "desk");
        // nothing is deferred, and no step is handed a function to call for a value
        assert!(!agent.contains("_lazy("), "{}", agent);
        assert_eq!(called_parameters(&agent), Vec::<String>::new(), "{}", agent);
        // the steps take what the world gives as values of the types the walks give them
        for parameter in typed {
            assert!(agent.contains(parameter), "{parameter} in {}", agent);
        }
        let any = if lang == ScorerLang::Python { ": Any" } else { ": any" };
        for function in ["lookup", "reply"] {
            assert!(!function_text(&agent, function).contains(any), "{}", agent);
        }
    }
    let mut turns = std::collections::BTreeSet::new();
    for seed in [5u64, 9] {
        let batch = data::generate(
            model.clone(),
            10,
            Duration::from_secs(3600),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            seed,
        )
        .unwrap();
        let expected = span_records(&batch);
        assert_eq!(expected.len(), 10);
        let python = execute_generated(
            &model,
            ScorerLang::Python,
            "python3",
            "check.py",
            &format!(
                "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details(seed={seed}, trace=trace) for trace in range(10)]))"
            ),
        );
        let typescript = execute_generated(
            &model,
            ScorerLang::Typescript,
            "node",
            "check.mts",
            &format!(
                "import {{runDetails}} from './agents/desk/agent.mts'; console.log(JSON.stringify([...Array(10).keys()].map(trace => runDetails(undefined, Math.random, {seed}n, trace))));"
            ),
        );
        for (index, records) in expected.iter().enumerate() {
            assert_eq!(&run_records(&python[index]), records, "python, seed {seed}, trace {index}");
            assert_eq!(
                &run_records(&typescript[index]),
                records,
                "typescript, seed {seed}, trace {index}"
            );
            turns.insert(python[index]["output"]["turn"].as_u64().unwrap());
        }
    }
    assert!(turns.len() > 1, "{turns:?}");
}

#[test]
fn a_value_that_can_fail_is_computed_on_the_branch_that_reads_it() {
    // the history asks for a turn nobody wrote, so computing it raises, and only the step that
    // does not run for this input reads it
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {
    input: a.input,
    output: "ok",
    local: {known: a.input == "hi", history: conversation({user: ["one"], turn: 3})},
});
(t)-|:calls|->(plan:llm{name: "plan"} {input: t.input, output: "go"});
(plan)
    =|:exclusive|=>[
        -|:control{guard: t.local.known}|->(greet:tool{name: "greet"} {input: t.input, output: "hello"}),
        -|:control{guard: !t.local.known}|->(recall:tool{name: "recall"} {input: t.local.history, output: "none"}),
    ];
"#;
    let model = lower(source).unwrap();
    // data generation never reads the history, so it does not raise
    let batch = one_trace(source);
    let names: Vec<&str> = batch.events.iter().map(|event| event.name.as_str()).collect();
    assert!(names.contains(&"greet") && !names.contains(&"recall"), "{names:?}");
    for (lang, call, branch) in [
        (ScorerLang::Python, "chat_messages(", "if runs_recall:"),
        (ScorerLang::Typescript, "chatMessages(", "if (runsRecall) {"),
    ] {
        let (agent, _) = agent_module(&model, lang);
        assert!(!agent.contains("_lazy("), "{agent}");
        assert_eq!(called_parameters(&agent), Vec::<String>::new(), "{agent}");
        // it is computed once, inside the branch that runs the step, and handed to the step as a value
        assert_eq!(agent.matches(call).count(), 1, "{agent}");
        let guarded = entry_text(&agent);
        let (before, inside) = guarded.split_once(branch).unwrap_or_else(|| panic!("no branch in {guarded}"));
        assert!(!before.contains(call) && inside.contains(call), "{guarded}");
    }
    // the agent takes the same path without raising
    for details in generated_runs(&model, "a") {
        let spans: Vec<&str> = (details["spans"].as_array().unwrap().iter())
            .map(|span| span["name"].as_str().unwrap())
            .collect();
        assert_eq!(spans, ["turn", "plan", "greet"], "{details}");
    }
    // and raises on the path that reads the history, where the step that reads it would run
    let failed = |lang: ScorerLang, program: &str, file: &str, runner: &str| {
        let details = execute_generated(&model, lang, program, file, runner);
        assert!(
            details["error"]
                .as_str()
                .unwrap()
                .contains("conversation: turn is a whole number that counts the user's messages from zero"),
            "{details}"
        );
    };
    failed(
        ScorerLang::Python,
        "python3",
        "check.py",
        "from agents.a.agent import run_details\nimport json\ntry:\n    run_details('bye')\n    print(json.dumps({'error': ''}))\nexcept Exception as error:\n    print(json.dumps({'error': str(error)}))",
    );
    failed(
        ScorerLang::Typescript,
        "node",
        "check.mts",
        "import {runDetails} from './agents/a/agent.mts'; let error = ''; try { runDetails('bye'); } catch (raised) { error = String(raised); } console.log(JSON.stringify({error}));",
    );
}

#[test]
fn values_are_named_for_what_owns_them() {
    // two steps keep a value under one name that no local may take, and a walk has two sentences without names
    let source = r#"(customer:persona{style: "text_message"})
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "I", person: "first", verb: "need", complement: "to file a claim"})
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "that", verb: "help", complement: "a lot"});
(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {input: a.input, output: customer.said});
(t)-|:calls|->(first:llm{name: "plan"} {
    local: {arguments: {customer_id: t.input}},
    input: t.input,
    output: {name: "lookup", arguments: self.local.arguments},
})
    -|:control|->(lookup:tool{name: "lookup"} {input: first.local.arguments, output: "found"})
    -|:control|->(second:llm{name: "plan"} {
        local: {arguments: {claim_id: lookup.output}},
        input: lookup.output,
        output: {name: "update", arguments: self.local.arguments},
    })
    -|:control|->(update:tool{name: "update"} {input: second.local.arguments, output: "done"});
"#;
    let model = lower(source).unwrap();
    for (lang, owned) in [
        (
            ScorerLang::Python,
            [
                "first_arguments",
                "second_arguments",
                "customer_sentence_1_text",
                "customer_sentence_2_text",
            ],
        ),
        (
            ScorerLang::Typescript,
            [
                "firstArguments",
                "secondArguments",
                "customerSentence1Text",
                "customerSentence2Text",
            ],
        ),
    ] {
        let (agent, _) = agent_module(&model, lang);
        for name in owned {
            assert!(agent.contains(name), "{name} in {agent}");
        }
        // a number says which sentence of the persona a value is, and never that a name was taken
        for numbered in [
            "arguments2",
            "arguments_2",
            "sentenceText2",
            "sentence_text_2",
            "Text2",
            "text_2",
        ] {
            assert!(!agent.contains(numbered), "{numbered} in {agent}");
        }
    }
    for details in generated_runs(&model, "a") {
        assert_eq!(step(&details, "lookup")["input"], json!({"customer_id": "hi"}), "{details}");
        assert_eq!(step(&details, "update")["input"], json!({"claim_id": "found"}), "{details}");
        assert_eq!(details["output"].as_array().unwrap().len(), 2, "{details}");
    }
}

#[test]
fn a_value_that_can_fail_on_two_branches_is_computed_on_each() {
    // two steps that never run together read a history that raises, a ticket that is drawn,
    // and a note that both draws and may raise for what the agent is given
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task{name: "turn"} {
    input: a.input,
    output: "ok",
    local: {
        history: conversation({user: ["one"], turn: 3}),
        ticket: format("T-{}", range(100, 999)),
        note: paragraph([format("N-{}", range(100, 999)), a.input]),
    },
});
(t)-|:calls|->(plan:llm{name: "plan"} {input: t.input, output: "go"});
(plan)
    =|:exclusive|=>[
        -|:control{guard: t.input == "hi"}|->(greet:tool{name: "greet"} {input: t.input, output: "hello"}),
        -|:control{guard: t.input == "a"}|->(recall:tool{name: "recall"} {input: {history: t.local.history, ticket: t.local.ticket}, output: "none"}),
        -|:control{guard: t.input == "b"}|->(review:tool{name: "review"} {input: {note: t.local.note, ticket: t.local.ticket}, output: "some"}),
        -|:control{guard: t.input == "c"}|->(revise:tool{name: "revise"} {input: {note: t.local.note, ticket: t.local.ticket}, output: "more"}),
    ];
"#;
    let model = lower(source).unwrap();
    for (lang, history, note, draw, branches) in [
        (
            ScorerLang::Python,
            "chat_messages(",
            "join_sentences(",
            "note_draw = ",
            ["if runs_recall:", "if runs_review:", "if runs_revise:"],
        ),
        (
            ScorerLang::Typescript,
            "chatMessages(",
            "joinSentences(",
            "const noteDraw = ",
            ["if (runsRecall) {", "if (runsReview) {", "if (runsRevise) {"],
        ),
    ] {
        let (agent, _) = agent_module(&model, lang);
        assert!(!agent.contains("_lazy("), "{agent}");
        assert_eq!(called_parameters(&agent), Vec::<String>::new(), "{agent}");
        let entry = entry_text(&agent);
        // what can raise is computed on the one branch that reads it, or once on each branch that does
        assert_eq!(agent.matches(history).count(), 1, "{agent}");
        assert_eq!(agent.matches(note).count(), 2, "{agent}");
        let [recall, review, revise] =
            branches.map(|branch| entry.find(branch).unwrap_or_else(|| panic!("no {branch} in {entry}")));
        assert!(
            !entry[..recall].contains(history) && entry[recall..review].contains(history),
            "{entry}"
        );
        assert!(!entry[..review].contains(note), "{entry}");
        assert!(
            entry[review..revise].contains(note) && entry[revise..].contains(note),
            "{entry}"
        );
        // what is drawn is drawn once, where every branch can read it
        assert_eq!(entry.matches("ange(100, 999").count(), 2, "{agent}");
        assert!(entry.contains(draw), "{agent}");
    }
    let run = |input: &str| {
        let python = execute_generated(
            &model,
            ScorerLang::Python,
            "python3",
            "check.py",
            &format!(
                "from agents.a.agent import run_details\nimport json\ntry:\n    print(json.dumps(run_details('{input}')))\nexcept Exception as error:\n    print(json.dumps({{'error': str(error)}}))"
            ),
        );
        let typescript = execute_generated(
            &model,
            ScorerLang::Typescript,
            "node",
            "check.mts",
            &format!(
                "import {{runDetails}} from './agents/a/agent.mts'; let details; try {{ details = runDetails('{input}'); }} catch (raised) {{ details = {{error: String(raised)}}; }} console.log(JSON.stringify(details));"
            ),
        );
        [python, typescript]
    };
    // a path that reads neither does not raise
    for details in run("hi") {
        assert_eq!(step(&details, "greet")["output"], "hello", "{details}");
    }
    // the path that reads the history raises for it
    for details in run("a") {
        assert!(details["error"].as_str().unwrap().contains("conversation: turn"), "{details}");
    }
    // each path that reads the note joins the same draw with what the agent was given
    for input in ["b", "c"] {
        for details in run(input) {
            let name = if input == "b" { "review" } else { "revise" };
            let read = &step(&details, name)["input"];
            let note = read["note"].as_str().unwrap();
            assert!(note.starts_with("N-") && note.ends_with(&format!(". {input}")), "{details}");
            assert!(read["ticket"].as_str().unwrap().starts_with("T-"), "{details}");
        }
    }
}

// the names of the spans one trace of data and one run of each generated agent emit
fn span_names(source: &str, agent: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let model = lower(source).unwrap();
    let data = (one_trace(source).events.iter()).map(|event| event.name.clone()).collect();
    let code = (generated_runs(&model, agent).iter())
        .map(|details| {
            (details["spans"].as_array().unwrap().iter())
                .map(|span| span["name"].as_str().unwrap().to_owned())
                .collect()
        })
        .collect();
    (data, code)
}

// when each span of one run starts and ends, in whole seconds into the run, in data and in each built agent
fn span_times(source: &str, agent: &str) -> Vec<Vec<(String, u64, u64)>> {
    let batch = one_trace(source);
    let opened = batch.events[0].start;
    let seconds = |at: f64| (at + 0.25).floor() as u64;
    let offset = |at: std::time::SystemTime| seconds(at.duration_since(opened).unwrap().as_secs_f64());
    let mut runs = vec![
        (batch.events.iter())
            .map(|event| (event.name.clone(), offset(event.start), offset(event.end)))
            .collect::<Vec<_>>(),
    ];
    for details in generated_runs(&lower(source).unwrap(), agent) {
        runs.push(
            (details["spans"].as_array().unwrap().iter())
                .map(|span| {
                    let start = span["start"].as_f64().unwrap();
                    let name = span["name"].as_str().unwrap().to_owned();
                    (name, seconds(start), seconds(start + span["duration"].as_f64().unwrap()))
                })
                .collect(),
        );
    }
    runs
}

#[test]
fn branches_that_run_at_once_overlap_in_data_and_code() {
    let split = r#"
(racing:agent {input: true, output: "done"});
(racing)-|:control|->(root:task {input: racing.input})
    =|:parallel|=>[
        -|fast_done:calls|->(fast:tool {output: "fast", duration: 2}),
        -|slow_done:calls|->(slow:tool {output: "slow", duration: 5}),
    ]
        [|fast_done|, |slow_done|]=|:synchronize{observe: "result"}|=>(after:tool {duration: 1});
"#;
    let times = |spans: &[(&str, u64, u64)]| -> Vec<(String, u64, u64)> {
        (spans.iter())
            .map(|(name, start, end)| ((*name).to_owned(), *start, *end))
            .collect()
    };
    // the branches begin together, and the step after them waits for the slower one
    let expected = times(&[("root", 0, 6), ("fast", 0, 2), ("slow", 0, 5), ("after", 5, 6)]);
    for run in span_times(split, "racing") {
        assert_eq!(run, expected);
    }
    // a join that takes the first goes on when the faster one is over, and the run lasts through the slower
    let expected = times(&[("root", 0, 5), ("fast", 0, 2), ("slow", 0, 5), ("after", 2, 3)]);
    for run in span_times(&split.replace("synchronize", "discriminator"), "racing") {
        assert_eq!(run, expected);
    }

    let each = r#"
(batch:agent {input: [3, 1, 2, 4], output: "done"});
(batch)-|:control|->(root:task {input: batch.input})
    =|:each{items: source.input}|=>[
        -|checked:calls|->(check:tool {output: {seconds: context.item}, duration: context.item}),
    ]
        [|checked|]=|:reduce{observe: "result", initial: [], combine: [...context.accumulator, context.arrival.value]}|=>(after:tool {duration: 1});
"#;
    // the instances of an each take turns
    let expected = times(&[
        ("root", 0, 11),
        ("check", 0, 3),
        ("check", 3, 4),
        ("check", 4, 6),
        ("check", 6, 10),
        ("after", 10, 11),
    ]);
    for run in span_times(each, "batch") {
        assert_eq!(run, expected);
    }
    // unless the split runs them at once
    let expected = times(&[
        ("root", 0, 5),
        ("check", 0, 3),
        ("check", 0, 1),
        ("check", 0, 2),
        ("check", 0, 4),
        ("after", 4, 5),
    ]);
    let at_once = each.replace("items: source.input", "items: source.input, concurrency: \"all\"");
    for run in span_times(&at_once, "batch") {
        assert_eq!(run, expected);
    }
    // or so many at a time, each beginning when the one that many places before it is over
    let expected = times(&[
        ("root", 0, 6),
        ("check", 0, 3),
        ("check", 0, 1),
        ("check", 3, 5),
        ("check", 1, 5),
        ("after", 5, 6),
    ]);
    let two = each.replace("items: source.input", "items: source.input, concurrency: 2");
    for run in span_times(&two, "batch") {
        assert_eq!(run, expected);
    }
}

#[test]
fn a_step_after_a_join_target_runs_only_when_the_join_went_on() {
    let source = r#"
(waiting:agent {input: true, output: "done"});
(waiting)-|:control|->(root:task {input: waiting.input, local: {on: true}});
(root) =|:inclusive|=>[
    -|a:calls{guard: source.local.on}|->(west:tool {output: 1}),
    -|b:calls{guard: source.local.on}|->(east:tool {output: 2}),
]
    [|a|, |b|]=|:discriminator|=>(finish:task {output: "joined"});
(finish)-|:control|->(after:task {output: "after"});
"#;
    // the join goes on, so its target runs and so does the step after it
    let (data, code) = span_names(source, "waiting");
    assert_eq!(data, ["root", "west", "east", "finish", "after"]);
    for names in code {
        assert_eq!(names, data);
    }
    // nothing arrives, so the join does not go on, and neither its target nor the step after it runs
    let (data, code) = span_names(&source.replace("on: true", "on: false"), "waiting");
    assert_eq!(data, ["root"]);
    for names in code {
        assert_eq!(names, data);
    }
}

#[test]
fn a_join_inside_a_weighted_branch_is_decided_by_the_pick() {
    let source = r#"
(picking:agent {input: true, output: "done"});
(picking)-|:control|->(root:task {input: picking.input});
(root)-|:calls|->(start:tool {output: 0});
(start) =|:exclusive|=>[
    -|:control{weight: 1}|->(plain:tool {output: 1}),
    -|:control{weight: 0}|->(fan:tool {output: 2}),
];
(fan) =|:parallel|=>[
    -|c:control|->(one:tool {output: 1}),
    -|d:control|->(two:tool {output: 2}),
]
    [|c|, |d|]=|:reduce{initial: 0, combine: context.accumulator + 1}|=>(total:task {output: context.accumulator});
"#;
    // the branch with the join is never picked, so the join's target does not run, though a reduce always goes on
    let (data, code) = span_names(source, "picking");
    assert_eq!(data, ["root", "start", "plain"]);
    for names in code {
        assert_eq!(names, data);
    }
    // picked, it folds what arrived
    let (data, code) = span_names(
        &source
            .replace("weight: 1", "weight: 9")
            .replace("weight: 0", "weight: 1")
            .replace("weight: 9", "weight: 0"),
        "picking",
    );
    assert_eq!(data, ["root", "start", "fan", "one", "two", "total"]);
    for names in code {
        assert_eq!(names, data);
    }
}

#[test]
fn structural_edge_sources_can_share_a_module_with_an_agent() {
    let source = r#"
        (test:agent {input: null, output: request.output});
        (test)-|:control|->(request:task {input: test.input, output: "done"});
        (policy:vertex)-|rule:link|->|route:control|->(review:vertex);
        |route|-|:data|->(audit:vertex);
        [(audit)-|ready:control|->]=|gate:multimerge|=>|send:data|->(review);
    "#;
    let (data, code) = span_names(source, "test");
    assert_eq!(data, ["request"]);
    for spans in code {
        assert_eq!(spans, data);
    }
    let message = lower(&source.replace(
        "(test)-|:control|->(request:task ",
        "(test)-|:control|->|entry|; (other:vertex)-|entry:control|->(request:task ",
    ))
    .unwrap_err();
    assert!(message.contains("reach a span directly"), "{message}");
}

#[test]
fn edge_rank_interleaves_a_split_and_its_sibling() {
    let source = r#"
(ordering:agent {input: true, output: "done"});
(ordering)-|:control|->(root:task {input: ordering.input});
(root)=|:parallel|=>[
    -|:calls{rank: 2}|->(last:tool {output: 2}),
    -|:calls{rank: 0}|->(first:tool {output: 0}),
];
(root)-|:calls{rank: 1}|->(middle:tool {output: 1});
"#;
    let weighted = source
        .replace(":parallel", ":exclusive")
        .replace("rank: 2", "rank: 2, weight: 1")
        .replace("rank: 0", "rank: 0, weight: 0");
    for (source, expected) in [
        (source, vec!["root", "first", "middle", "last"]),
        (&weighted, vec!["root", "middle", "last"]),
    ] {
        let (native, generated) = span_names(source, "ordering");
        assert_eq!(native, expected);
        for names in generated {
            assert_eq!(names, native);
        }
    }
}

// a caller and a desk written separately, composed under one task
const COMPOSED: &str = r#"
+(caller_says:edge {role: {type: "string", default: "user"}, content: {type: "string"}})-|:extends|->(action);
+(desk_says:edge {role: {type: "string", default: "assistant"}, content: {type: "string"}})-|:extends|->(action);
+(caller:graph
    -|:entry|->(opening:vertex)
        -|:caller_says {content: "Is the shop open?"}|->(waiting:vertex)
            -|:desk_says|->(heard:vertex {answer: context.actions[1].content})
                -|:caller_says {content: "Thanks."}|->(leaving:vertex)
                    -|:desk_says|->(gone:vertex)
                        -|:exit|->,
)
    -|:emits|->(caller_says)
    -|:accepts|->(desk_says);
+(desk:graph
    -|:entry|->(idle:vertex)
        -|:caller_says|->(hours:tool{name: "opening_hours"} {input: {day: "today"}, output: {open: true, until: "six"}})
            -|:control|->(first:llm{name: "reply"} {
                input: context.actions,
                output: {role: "assistant", content: "Yes, until ${hours.output.until}."},
            })
                -|:desk_says {content: first.output.content}|->(listening:vertex)
                    -|:caller_says|->(second:llm{name: "reply"} {
                        input: context.actions,
                        output: {role: "assistant", content: "Goodbye."},
                    })
                        -|:desk_says {content: second.output.content}|->(closed:vertex)
                            -|:exit|->,
)
    -|:emits|->(desk_says)
    -|:accepts|->(caller_says);
(shop:agent {input: "a call to the shop", output: call.output});
(shop)-|:control|->(call:task{name: "call"} {
    input: shop.input,
    output: {turns: talk.turns, last: talk.last, heard: (talk).(visitor).(heard).answer},
})
    -|:calls|->(talk:composition {turns: len(context.actions), last: context.actions[len(context.actions) - 1].content}
        (visitor:caller),
        (front:desk),
    );
"#;

#[test]
fn a_composition_gives_a_span_for_each_state_of_a_member_that_emits_one() {
    let batch = one_trace(COMPOSED);
    let spans: Vec<_> = (batch.events.iter())
        .map(|event| (event.name.as_str(), event.span_parents.len()))
        .collect();
    // the caller's states are plain vertices and leave no span
    assert_eq!(spans, [("call", 0), ("opening_hours", 1), ("reply", 1), ("reply", 1)]);
    let json = |value: &Option<data::Value>| value.as_ref().unwrap().project(&()).unwrap();
    assert_eq!(
        json(&batch.events[0].output),
        json!({"turns": 4, "last": "Goodbye.", "heard": "Yes, until six."})
    );
    // each reply sees the actions as they stood when its state was reached, and a model call reports
    // them as chat messages, without what each action is called or who took it
    let said = |_kind: &str, _member: &str, role: &str, content: &str| json!({"role": role, "content": content});
    assert_eq!(
        json(&batch.events[2].input),
        json!([said("caller_says", "visitor", "user", "Is the shop open?")])
    );
    assert_eq!(
        json(&batch.events[3].input),
        json!([
            said("caller_says", "visitor", "user", "Is the shop open?"),
            said("desk_says", "front", "assistant", "Yes, until six."),
            said("caller_says", "visitor", "user", "Thanks."),
        ])
    );
    // the spans follow one another in the order the states were reached
    for pair in batch.events[1..].windows(2) {
        assert!(pair[0].end <= pair[1].start);
    }
}

// how long the caller takes to speak: the first thing it says is at once, each later one takes a while
const TYPING: &str = r#"
+(typing:graph
    -|:entry|->(ready:vertex)
        -|:caller_says|->(composing:timer{rate: "2/m"})
            -|:caller_says|->(composing),
    (composing)-|:exit|->,
)
    -|:times|->(caller_says);
"#;

// the caller of the composed shape, timed by a graph beside it on the clock of the composition
fn paced(source: &str) -> String {
    source.replace("(shop:agent {", &format!("{TYPING}(shop:agent {{")).replace(
        "(visitor:caller),",
        "(clock:clock),\n        (visitor:caller),\n        (keys:typing),",
    )
}

#[test]
fn a_graph_that_times_what_a_component_says_gives_it_time_to_move() {
    // the desk's steps take a second and a half each, and the caller takes half a minute or so to speak
    let timed = COMPOSED
        .replace(
            "output: {open: true, until: \"six\"}}",
            "output: {open: true, until: \"six\"}, duration: 1.5}",
        )
        .replace(
            "content: \"Yes, until ${hours.output.until}.\"},",
            "content: \"Yes, until ${hours.output.until}.\"}, duration: 1.5,",
        )
        .replace("content: \"Goodbye.\"},", "content: \"Goodbye.\"}, duration: 1.5,");
    let timed = paced(&timed);
    let batch = one_trace(&timed);
    let seconds = |from: std::time::SystemTime, to: std::time::SystemTime| to.duration_since(from).unwrap().as_secs_f64();
    let [call, hours, first, second] = &batch.events[..] else {
        panic!("four spans")
    };
    // the conversation opens at once, the caller takes time before the next thing it says, and the desk answers at once
    let opening = seconds(call.start, hours.start);
    let thanks = seconds(first.end, second.start);
    assert!(opening < 0.1 && thanks > 0.1, "{opening} {thanks}");
    assert!(seconds(hours.end, first.start) < 0.1);
    // the time is drawn, and is the same in every run of one seed
    let again = one_trace(&timed);
    assert_eq!(seconds(again.events[2].end, again.events[3].start), thanks);
    // the call lasts through the wait
    assert!(seconds(call.start, call.end) > thanks + 4.5);
    for details in generated_runs(&lower(&timed).unwrap(), "shop") {
        let spans = details["spans"].as_array().unwrap();
        let start = |index: usize| spans[index]["start"].as_f64().unwrap();
        let took = |index: usize| spans[index]["duration"].as_f64().unwrap();
        // a duration that is no whole number is reported as written
        assert_eq!([took(1), took(2), took(3)], [1.5, 1.5, 1.5]);
        assert_eq!([start(1), start(2)], [0.0, 1.5]);
        assert!(start(3) > 3.0, "{details}");
        assert!(took(0) >= start(3) + 1.5, "{details}");
    }
    // a timer that states a duration takes exactly that long, in the unit it states
    let exact = timed.replace("rate: \"2/m\"", "duration: {amount: 0.5, unit: \"m\"}");
    let batch = one_trace(&exact);
    let thanks = seconds(batch.events[2].end, batch.events[3].start);
    assert!((30.0..30.1).contains(&thanks), "{thanks}");
    for details in generated_runs(&lower(&exact).unwrap(), "shop") {
        let spans = details["spans"].as_array().unwrap();
        assert_eq!(spans[3]["start"].as_f64(), Some(33.0), "{details}");
    }
    // a rate on a component is a number, a weight that takes no time
    let weighed = timed.replace("(visitor:caller),", "(visitor:caller{rate: 2}),");
    let batch = one_trace(&weighed);
    assert!(seconds(batch.events[0].start, batch.events[1].start) < 0.1);
    // a timer in a composition takes a clock, and what a timer states is checked where it is written
    for (source, message) in [
        (timed.replace("(clock:clock),\n", ""), "write a `(clock:clock)`"),
        (timed.replace("2/m", "2/w"), "rate must end in"),
        (
            timed.replace("rate: \"2/m\"", "rate: \"2/m\", duration: {amount: 3}"),
            "and not both",
        ),
        (
            timed.replace("rate: \"2/m\"", "duration: {amount: 3, unit: \"w\"}"),
            "`unit` is ms, s, m, h or d",
        ),
        // a length is written with its unit, and the flat form says how
        (
            timed.replace("rate: \"2/m\"", "duration: {unit: \"m\"}"),
            "an `amount` with its `unit`",
        ),
        (
            timed.replace("(visitor:caller),", "(visitor:caller{rate: \"2/m\"}),"),
            "stated on a `timer`",
        ),
    ] {
        let errors = compile_module_with_provider(
            Source {
                name: "agent.bt",
                text: &source,
            },
            &SELECTED.schema(),
            false,
        )
        .map(|graph| SELECTED.walked(&graph))
        .unwrap_or_else(|errors| errors);
        assert!(errors.iter().any(|diag| diag.what.contains(message)), "{errors:#?}");
    }
}

#[test]
fn a_clock_tells_the_time_where_the_value_lands() {
    let read = paced(COMPOSED)
        .replace(
            "output: {open: true, until: \"six\"}}",
            "output: {open: true, until: \"six\", at: clock.now, since: clock.elapsed}}",
        )
        .replace(
            "content: \"Goodbye.\"},",
            "content: \"Goodbye.\"}, metadata: {at: clock.now, since: clock.elapsed},",
        )
        // what is outside the composition reads the clock through a field of the composition
        .replace("(talk:composition {", "(talk:composition {took: clock.elapsed, ")
        .replace("output: {turns: talk.turns,", "output: {took: talk.took, turns: talk.turns,");
    let batch = one_trace(&read);
    let [call, hours, _, second] = &batch.events[..] else {
        panic!("four spans")
    };
    let json = |value: &data::Value| value.project(&()).unwrap();
    let opened = json(hours.output.as_ref().unwrap());
    let closed = serde_json::Value::Object(
        (second.metadata.as_ref().unwrap().iter())
            .map(|(key, value)| (key.clone(), json(value)))
            .collect(),
    );
    // the time of day is when the span that holds it starts, to the millisecond
    for (told, span) in [(&opened, hours), (&closed, second)] {
        let at = chrono::DateTime::parse_from_rfc3339(told["at"].as_str().unwrap()).unwrap();
        let start = chrono::DateTime::<chrono::Utc>::from(span.start);
        assert_eq!(at.timestamp_millis(), start.timestamp_millis());
        assert!(told["at"].as_str().unwrap().ends_with('Z'));
    }
    // the composition starts with its first span, and the second reply comes that long after
    let between = second.start.duration_since(hours.start).unwrap().as_secs_f64();
    assert_eq!(opened["since"], json!(0.0));
    assert!(
        (closed["since"].as_f64().unwrap() - between).abs() < 0.002,
        "{closed} {between}"
    );
    assert!(between > 0.1);
    // a span works out what it gives back when what ran inside it is over, so the call tells how long the talk took
    let took = json(call.output.as_ref().unwrap())["took"].as_f64().unwrap();
    let whole = call.end.duration_since(hours.start).unwrap().as_secs_f64();
    assert!(took > between && took <= whole, "{took} {between} {whole}");
    // a generated agent tells the time its run has reached
    for details in generated_runs(&lower(&read).unwrap(), "shop") {
        let spans = details["spans"].as_array().unwrap();
        let (opened, closed) = (&spans[1]["output"], &spans[3]["metadata"]);
        assert_eq!(opened["since"].as_f64(), Some(0.0), "{details}");
        let since = closed["since"].as_f64().unwrap();
        assert!((since - spans[3]["start"].as_f64().unwrap()).abs() < 0.001, "{details}");
        let at = |told: &serde_json::Value| chrono::DateTime::parse_from_rfc3339(told["at"].as_str().unwrap()).unwrap();
        let apart = (at(closed) - at(opened)).num_milliseconds() as f64 / 1000.0;
        assert!((apart - since).abs() < 0.002, "{details}");
        assert!(spans[0]["output"]["took"].as_f64().unwrap() >= since, "{details}");
    }
    // the time is filled in when the spans are laid out, so it stands by itself and nothing is worked out from it
    // and a clock is read inside its composition
    let alone = |written: &str| (read.replace("since: clock.elapsed}}", written), "stands by itself");
    for (source, message) in [
        alone("since: clock.elapsed + 1}}"),
        alone("since: clock.elapsed, late: clock.elapsed > 60}}"),
        alone("since: clock.elapsed, said: \"at ${clock.now}\"}}"),
        alone("since: clock.elapsed, twice: hours.output.since * 2}}"),
        (
            read.replace("took: talk.took,", "took: (talk).(clock).elapsed,"),
            "read inside its composition",
        ),
    ] {
        let errors = compile_module_with_provider(
            Source {
                name: "agent.bt",
                text: &source,
            },
            &SELECTED.schema(),
            false,
        )
        .map(|graph| SELECTED.walked(&graph))
        .unwrap_or_else(|errors| errors);
        assert!(errors.iter().any(|diag| diag.what.contains(message)), "{message} {errors:#?}");
    }
}

#[test]
fn timing_is_layered_and_a_timer_stands_between_two_steps() {
    // the caller with its typing, the desk with its outbox, and the line between the two that times them both
    let layered = COMPOSED
        .replace(
            "(shop:agent {",
            &format!(
                r#"{TYPING}
+(sending:graph
    -|:entry|->(queued:timer{{duration: {{amount: 500, unit: "ms"}}}})
        -|:desk_says|->(queued),
    (queued)-|:exit|->,
)
    -|:times|->(desk_says);
+(line:graph
    -|:entry|->(carrying:timer{{duration: {{amount: 2}}}})
        -|:caller_says|->(carrying),
    (carrying)-|:desk_says|->(carrying),
    (carrying)-|:exit|->,
)
    -|:times|->(caller_says)
    -|:times|->(desk_says);
(shop:agent {{"#
            ),
        )
        .replace(
            "        (visitor:caller),\n        (front:desk),",
            r#"        (clock:clock),
        (caller_side:composition
            (visitor:caller),
            (keys:typing),
        ),
        (desk_side:composition
            (front:desk),
            (outbox:sending),
        ),
        (wire:line),"#,
        )
        .replace(
            "(talk).(visitor).(heard).answer",
            "(talk).(caller_side).(visitor).(heard).answer",
        );
    let seconds = |from: std::time::SystemTime, to: std::time::SystemTime| to.duration_since(from).unwrap().as_secs_f64();
    let batch = one_trace(&layered);
    let [call, hours, first, second] = &batch.events[..] else {
        panic!("four spans")
    };
    // the first thing said takes the two seconds of the line and no typing
    let opening = seconds(call.start, hours.start);
    assert!((2.0..2.1).contains(&opening), "{opening}");
    // the reply takes the line too, which is longer than the outbox, and then the caller types
    assert!(seconds(first.end, second.start) > 2.0);
    let output = call.output.as_ref().unwrap().project(&()).unwrap();
    assert_eq!(output["turns"], json!(4));
    assert_eq!(output["heard"], json!("Yes, until six."));
    for details in generated_runs(&lower(&layered).unwrap(), "shop") {
        let spans = details["spans"].as_array().unwrap();
        assert_eq!(spans[1]["start"].as_f64(), Some(2.0), "{details}");
        assert_eq!(details["output"]["turns"], json!(4), "{details}");
        assert_eq!(details["output"]["heard"], json!("Yes, until six."), "{details}");
    }
    // an action is timed once in each composition
    let twice = layered.replace("        (wire:line),", "        (wire:line),\n        (other:line),");
    let errors = compile_module_with_provider(
        Source {
            name: "agent.bt",
            text: &twice,
        },
        &SELECTED.schema(),
        false,
    )
    .map(|_| Vec::new())
    .unwrap_or_else(|errors| errors);
    assert!(
        errors
            .iter()
            .any(|diag| diag.what.contains("timed by both `wire` and `other`")),
        "{errors:#?}"
    );

    // between two steps of a flow a timer makes the next one start that much later
    let flow = r#"
(desk:agent {input: "a form", output: handle.output});
(desk)-|:control|->(handle:task{name: "handle"} {input: desk.input, output: review.output})
    -|:calls|->(intake:task{name: "intake"} {input: desk.input, output: "read", duration: 1})
        -|:control|->(queue:timer{duration: {amount: 3, unit: "m"}})
        -|:control|->(review:task{name: "review"} {input: intake.output, output: "signed", duration: 1});
"#;
    let batch = one_trace(flow);
    let [handle, intake, review] = &batch.events[..] else {
        panic!("three spans")
    };
    let queued = seconds(intake.end, review.start);
    assert!((180.0..180.1).contains(&queued), "{queued}");
    // the span around them lasts through it
    assert!(seconds(handle.start, handle.end) > 182.0);
    for details in generated_runs(&lower(flow).unwrap(), "desk") {
        let spans = details["spans"].as_array().unwrap();
        assert_eq!(spans[2]["start"].as_f64(), Some(181.0), "{details}");
    }
    // a duration that is computed is in its unit too
    let computed = flow.replace("amount: 3, unit", "amount: 1.5 * 2, unit");
    for details in generated_runs(&lower(&computed).unwrap(), "desk") {
        let spans = details["spans"].as_array().unwrap();
        assert_eq!(spans[2]["start"].as_f64(), Some(181.0), "{details}");
    }

    // a timer that nothing waits on, one that holds two things, and timing with nothing to time are errors
    let paced = paced(COMPOSED);
    let typing = "        -|:caller_says|->(composing:timer{rate: \"2/m\"})\n            -|:caller_says|->(composing),";
    for (source, what) in [
        (
            paced.replace("(waiting:vertex)", "(waiting:timer{duration: {amount: 3}})"),
            "nothing waits on this timer",
        ),
        (
            paced.replace(
                &format!("{typing}\n    (composing)-|:exit|->,"),
                &format!("{typing}\n    (composing)-|:control|->(ready),\n    (ready)-|:exit|->,"),
            ),
            "this timer holds both a step of its component and an action it times",
        ),
    ] {
        assert_ne!(source, paced);
        let errors = compile_module_with_provider(
            Source {
                name: "agent.bt",
                text: &source,
            },
            &SELECTED.schema(),
            false,
        )
        .map(|graph| SELECTED.walked(&graph))
        .unwrap_or_else(|errors| errors);
        assert!(errors.iter().any(|diag| diag.what.contains(what)), "{what}: {errors:#?}");
    }
    let alone = paced.replace("        (visitor:caller),\n        (keys:typing),", "        (keys:typing),");
    assert_ne!(alone, paced);
    let errors = compile_module_with_provider(
        Source {
            name: "agent.bt",
            text: &alone,
        },
        &SELECTED.schema(),
        false,
    )
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|diag| diag.what == "`caller_says` is timed by `keys`, and no member beside it emits it"),
        "{errors:#?}"
    );
}

// a customer and an assistant whose turns depend on who the customer is
const CONVERSED: &str = r#"
+(user_act:edge {role: {type: "string", default: "user"}, content: {type: "string"}})-|:extends|->(action);
+(ask:edge)-|:extends|->(user_act);
+(clarify:edge)-|:extends|->(user_act);
+(accept:edge)-|:extends|->(user_act);
+(escalate:edge)-|:extends|->(user_act);
+(agent_act:edge {role: {type: "string", default: "assistant"}, content: {type: "string"}})-|:extends|->(action);
+(question:edge)-|:extends|->(agent_act);
+(answer:edge)-|:extends|->(agent_act);
+(wrap_up:edge)-|:extends|->(agent_act);
+(handoff:edge)-|:extends|->(agent_act);
(user:entity)
    =|:exclusive|=>[
        -|:control{weight: 4}|->(:given{value: {name: "Priya", patience: 8, gave_order: true}}),
        -|:control{weight: 3}|->(:given{value: {name: "Tom", patience: 2, gave_order: true}}),
        -|:control{weight: 3}|->(:given{value: {name: "Ines", patience: 6, gave_order: false}}),
    ];
+(customer:graph
    -|:entry|->(opening:vertex)
        -|:ask {content: user.attributes.gave_order ? "Where is order 4417?" : "Where is my order?"}|->(awaiting:vertex)
            -|:question|->(asked:vertex)
                -|:clarify {content: "It's order 4417."}|->(awaiting),
    (awaiting)-|:answer|->(deciding:vertex)
        =|:exclusive|=>[
            -|:accept{guard: user.attributes.patience >= 5} {content: "Thursday works."}|->(thanked:vertex),
            -|:escalate{guard: user.attributes.patience < 5} {content: "Get me a person."}|->(wants_human:vertex),
        ],
    (thanked)-|:wrap_up|->(done:vertex)
        -|:exit|->,
    (wants_human)-|:handoff|->(transferred:vertex)
        -|:exit|->,
)
    -|:emits|->(user_act)
    -|:accepts|->(agent_act);
+(reply:vertex{name: {default: "compose_reply"}} {input: {value: context.actions}})-|:extends|->(llm);
+(assistant:graph
    -|:entry|->(idle:vertex)
        -|:ask|->(triage:vertex)
            =|:exclusive|=>[
                -|:control{guard: !user.attributes.gave_order}|->(asking:reply {
                    output: {role: "assistant", content: "What's the order number?"},
                }),
                -|:control{guard: user.attributes.gave_order}|->(lookup:tool{name: "lookup_order"} {
                    input: {order: "4417"},
                    output: {status: "delayed", eta: "Thursday"},
                }),
            ],
    (asking)-|:question {content: asking.output.content}|->(needs_info:vertex)
        -|:clarify|->(informed:vertex)
            -|:control|->(lookup),
    (lookup)-|:control|->(answering:reply {
        output: {role: "assistant", content: "It is ${lookup.output.status} and should arrive ${lookup.output.eta}."},
    })
        -|:answer {content: answering.output.content}|->(answered:vertex)
            -|:accept|->(closing:reply {
                output: {role: "assistant", content: "You're welcome."},
            })
                -|:wrap_up {content: closing.output.content}|->(closed:vertex)
                    -|:exit|->,
    (answered)-|:escalate|->(handing:reply {
        output: {role: "assistant", content: "A colleague will call you."},
    })
        -|:handoff {content: handing.output.content}|->(handed_off:vertex)
            -|:exit|->,
)
    -|:emits|->(agent_act)
    -|:accepts|->(user_act);
(support:agent {input: talk.opened, output: conversation.output});
(support)-|:control|->(conversation:task{name: "conversation"} {
    input: support.input,
    output: {message: talk.closed, turns: talk.turns},
    metadata: {user: user.attributes.name},
})
    -|:calls|->(talk:composition {
        opened: context.actions[0].content,
        closed: context.actions[len(context.actions) - 1].content,
        turns: len(context.actions),
    }
        (shopper:customer),
        (desk:assistant),
    );
"#;

const CALLED: &str = r#"
(desk:agent {input: {sku: "KETTLE"}, output: run.output});
(desk)-|:control|->(run:task{name: "run"} {
    input: desk.input,
    output: answer.output,
})
    -|:calls|->(plan:llm{name: "plan"} {
        local: {route: range(0, 1)},
        input: [
            {role: "system", content: "Answer questions about stock."},
            {role: "user", content: "Is it in stock?"},
        ],
    })
        =|:inclusive|=>[
            -|checked:tool_call|->(stock:tool{name: "check_stock"} {
                input: {sku: run.input.sku, quantity: range(1, 9)},
                output: {in_stock: true},
            }),
            -|priced:tool_call{guard: plan.local.route < 0.5}|->(price:tool{name: "get_price"} {
                input: {sku: run.input.sku, currency: "USD"},
                output: {price: 64.5},
            }),
        ]
            [|checked|, |priced|]=|:discriminator{observe: "result"}|=>(refine:llm{name: "refine"} {
                output: "I will reserve it.",
            })
                -|:tool_call|->(reserve:tool{name: "reserve_item"} {
                    input: {sku: run.input.sku},
                    output: {reserved: true},
                })
                    -|:control|->(answer:llm{name: "answer"} {
                        input: [
                            ...refine.thread,
                            {role: "user", content: "Be brief."},
                        ],
                        output: {role: "assistant", content: "Yes, it is in stock and reserved."},
                    });
"#;

#[test]
fn a_tool_call_agrees_in_data_and_code() {
    let model = lower(CALLED).unwrap();
    let batch = data::generate(
        model.clone(),
        8,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        11,
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    let mut traces: Vec<Vec<Value>> = Vec::new();
    for event in &batch.events {
        if event.span_parents.is_empty() {
            traces.push(Vec::new());
        }
        let span = json!([event.name, json(&event.input), json(&event.output)]);
        traces.last_mut().unwrap().push(span);
    }
    assert_eq!(traces.len(), 8);
    // the model asks for each tool in its reply, the tool is given the arguments, and the next call reads both
    let checked = |trace: &[Value]| {
        let span = |name: &str| trace.iter().find(|span| span[0] == name);
        let plan = span("plan").unwrap();
        let calls = plan[2]["tool_calls"].as_array().unwrap();
        assert_eq!(plan[2]["role"], "assistant");
        assert_eq!(plan[2]["content"], Value::Null);
        assert_eq!(calls[0]["type"], "function");
        assert_eq!(calls[0]["function"]["name"], "check_stock");
        let stock = span("check_stock").unwrap();
        let arguments: Value = serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(arguments, stock[1]);
        let id = calls[0]["id"].as_str().unwrap();
        assert!(id.starts_with("call_") && id.len() == 29, "{id}");
        // a call the model did not make is neither in its reply nor in what the next call reads
        let price = span("get_price");
        assert_eq!(calls.len(), 1 + usize::from(price.is_some()));
        let refine = span("refine").unwrap();
        let read = refine[1].as_array().unwrap();
        assert_eq!(read.len(), 3 + calls.len());
        assert_eq!(read[..2], plan[1].as_array().unwrap()[..]);
        assert_eq!(read[2], plan[2]);
        let said: Value = serde_json::from_str(read[3]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            (&read[3]["role"], &read[3]["tool_call_id"], &said),
            (&json!("tool"), &json!(id), &stock[2])
        );
        if let Some(price) = price {
            assert_eq!(calls[1]["function"]["name"], "get_price");
            assert_eq!(read[4]["tool_call_id"], calls[1]["id"]);
            let said: Value = serde_json::from_str(read[4]["content"].as_str().unwrap()).unwrap();
            assert_eq!(said, price[2]);
            assert_ne!(calls[1]["id"], calls[0]["id"]);
        }
        // what the author wrote as the reply is what the model said beside the call
        assert_eq!(refine[2]["content"], "I will reserve it.");
        assert_eq!(refine[2]["tool_calls"][0]["function"]["name"], "reserve_item");
        // the thread a later step spreads is the same messages, with its own after them
        let answer = span("answer").unwrap();
        let read = answer[1].as_array().unwrap();
        assert_eq!(read.len(), refine[1].as_array().unwrap().len() + 3);
        assert_eq!(read[read.len() - 3], refine[2]);
        assert_eq!(read[read.len() - 2]["role"], "tool");
        assert_eq!(read[read.len() - 1], json!({"role": "user", "content": "Be brief."}));
        price.is_some()
    };
    let priced = traces.iter().filter(|trace| checked(trace)).count();
    assert!(priced > 0 && priced < 8, "{priced}");
    // a generated agent draws for itself, so each of its runs is held to the same account
    let python = "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details() for _ in range(8)]))";
    let typescript = "import {runDetails} from './agents/desk/agent.mts'; console.log(JSON.stringify([...Array(8).keys()].map(() => runDetails())));";
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", python),
        (ScorerLang::Typescript, "node", "check.mts", typescript),
    ] {
        let runs = execute_generated(&model, lang, program, file, runner);
        for run in runs.as_array().unwrap() {
            let spans: Vec<Value> = (run["spans"].as_array().unwrap().iter())
                .map(|span| json!([span["name"], span["input"], span["output"]]))
                .collect();
            checked(&spans);
            assert_eq!(run["output"], spans[0][2]);
        }
    }
    // the generated agent writes the call into the reply of the model and hands the tool its arguments
    let module = |lang: ScorerLang| {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        workflow(&assembly, "desk")
    };
    let (python, typescript) = (module(ScorerLang::Python), module(ScorerLang::Typescript));
    for line in [
        "\"tool_calls\": [",
        "\"arguments\": json_text(stock_arguments)",
        "*price_calls",
        "request = stock_arguments",
    ] {
        assert!(python.contains(line), "{line}\n{python}");
    }
    for line in ["tool_calls: [", "...priceCalls"] {
        assert!(typescript.contains(line), "{line}\n{typescript}");
    }
    for text in [&python, &typescript] {
        assert!(!text.contains("_lazy(") && !text.contains("thread"), "{text}");
    }
}

// what an author gets wrong about a tool call is said where it is written
#[test]
fn a_tool_call_names_what_it_cannot_do() {
    let failed = |source: &str| {
        let source = Source {
            name: "agent.bt",
            text: source,
        };
        let errors = compile_module_with_provider(source, &SELECTED.schema(), false).unwrap_err();
        errors.iter().map(|error| error.what.clone()).collect::<Vec<_>>().join("\n")
    };
    let opening =
        "(desk:agent {input: 1, output: run.output});\n(desk)-|:control|->(run:task {input: desk.input, output: 1})\n";
    let from_a_tool =
        format!("{opening}    -|:calls|->(first:tool {{output: 1}})\n        -|:tool_call|->(second:tool {{output: 2}});");
    assert!(
        failed(&from_a_tool).contains("runs from an `llm` step to the `tool` it calls"),
        "{}",
        failed(&from_a_tool)
    );
    let weighted = format!(
        "{opening}    -|:calls|->(plan:llm {{input: []}})\n        =|:exclusive|=>[\n            -|:tool_call{{weight: 1}}|->(first:tool {{output: 1}}),\n            -|:control{{weight: 1}}|->(second:tool {{output: 2}}),\n        ];"
    );
    assert!(
        failed(&weighted).contains("draw the chance on the step that asks"),
        "{}",
        failed(&weighted)
    );
}

const OUTSIDE: &str = r#"
+(find_prescription:edge {rx: {type: "string"}})
    -|:extends|->(action);
+(request_fill:edge {rx: {type: "string"}})
    -|:extends|->(action);
+(load:graph
    -|:entry|->(steady:vertex {latency: 0.2})
        -|:control|->(backlog:timer{
            after: {amount: 20, unit: "m"},
            duration: {amount: 10, unit: "m"},
        } {latency: 3})
            -|:control|->(steady),
);
+(dispensing:graph
    -|:entry|->(open:vertex)
        -|:find_prescription {reply: prescriptions[find_prescription.rx]}|->(open),
    (open)-|:request_fill{guard: prescriptions[request_fill.rx].refills > 0} {
        prescriptions[request_fill.rx].refills: prescriptions[request_fill.rx].refills - 1,
        filled: filled + 1,
        reply: {drug: prescriptions[request_fill.rx].drug, left: prescriptions[request_fill.rx].refills - 1},
        error: "no refills remain",
    }|->(open),
)
    -|:accepts|->(find_prescription)
    -|:accepts|->(request_fill);
(dispensary:system{name: "dispensary"} {
    prescriptions: {
        RX58120: {drug: "lisinopril", refills: 3},
        RX40377: {drug: "atorvastatin", refills: 0},
    },
    filled: 0,
}
    (clock:clock),
    (health:load),
    (counter:dispensing),
);
(desk:agent {input: {rx: "RX58120"}, output: run.output});
(desk)-|:control|->(run:task{name: "run"} {
    input: desk.input,
    output: answer.output,
})
    -|:calls|->(plan:llm{name: "plan"} {
        input: [{role: "user", content: "Refill it."}],
    })
        -|:tool_call|->(find:tool{name: "find_prescription", system: dispensary, description: "Look up a prescription."} {
            input: {rx: run.input.rx},
            duration: dispensary.health.latency,
        })
            -|:control|->(next:llm{name: "next"} {
                output: "Filling it.",
            })
                -|:tool_call|->(fill:tool{name: "request_fill", system: dispensary} {
                    input: {rx: run.input.rx},
                    duration: dispensary.health.latency,
                })
                    -|:control|->(answer:llm{name: "answer"} {
                        output: {role: "assistant", content: fill.error == null ? "Ready soon." : "No refills left."},
                    });
"#;

fn shared_call() -> String {
    OUTSIDE
        .replace("input: [{role:", "duration: 0.1, input: [{role:")
        .replace(
            "system: dispensary, description:",
            "system: dispensary, guard: clock.elapsed >= {amount: 5} && clock.elapsed <= {amount: 9}, description:",
        )
        .replace(
            ":find_prescription {reply:",
            ":find_prescription{guard: clock.elapsed >= {amount: 8}} {reply:",
        )
}

#[test]
fn a_tool_waits_for_both_sides() {
    let source = shared_call();
    let call = prescription_timing(&source);
    assert_eq!(call(Duration::from_secs(1)).0, Duration::from_secs(7));
    for details in generated_runs(&lower(&source).unwrap(), "desk") {
        let span = details["spans"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "find_prescription")
            .unwrap();
        assert_eq!(span["start"].as_f64(), Some(8.0), "{details}");
    }
}

#[test]
fn a_call_skips_closed_offers_even_without_a_timing_graph() {
    let source = shared_call()
        .replace("(health:load),", "")
        .replace("dispensary.health.latency", "0.2")
        .replace(
            "-|:find_prescription{guard:",
            r#"-|:find_prescription{guard: clock.elapsed < {amount: 2}} {error: "offline"}|->(open),
    (open)-|:find_prescription{guard:"#,
        );
    let call = prescription_timing(&source);
    assert_eq!(call(Duration::from_secs(1)).0, Duration::from_secs(7));
    for details in generated_runs(&lower(&source).unwrap(), "desk") {
        let span = details["spans"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "find_prescription")
            .unwrap();
        assert_eq!(span["start"].as_f64(), Some(8.0));
        assert_eq!(span["output"]["drug"], "lisinopril");
    }
}

#[test]
fn a_reset_during_a_call_wait_changes_the_shared_instant() {
    let source = shared_call()
        .replace("(clock:clock),", "(clock:clock), (retry:clock),")
        .replace("clock.elapsed >= {amount: 8}", "retry.elapsed >= {amount: 8}")
        .replace("<= {amount: 9}", "<= {amount: 15}")
        .replace(":control|->(backlog", ":control{reset: [(retry)]}|->(backlog")
        .replace(r#"20, unit: "m""#, r#"4, unit: "s""#);
    let call = prescription_timing(&source);
    assert_eq!(
        call(Duration::from_secs(1)),
        (Duration::from_secs(11), Duration::from_secs(3))
    );
    for details in generated_runs(&lower(&source).unwrap(), "desk") {
        let span = details["spans"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "find_prescription")
            .unwrap();
        assert_eq!(span["start"].as_f64(), Some(12.0));
        assert_eq!(span["duration"].as_f64(), Some(3.0));
    }
}

#[test]
fn a_shared_action_needs_an_instant_in_common() {
    for source in [
        shared_call().replace("<= {amount: 9}", "< {amount: 8}"),
        shared_conversation().replace("<= {amount: 8}", "< {amount: 8}"),
    ] {
        let result = data::generate(
            lower(&source).unwrap(),
            1,
            Duration::from_secs(1),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            42,
        );
        let error = result.expect_err("the windows do not overlap").to_string();
        assert!(error.contains("no shared") || error.contains("no member can move"), "{error}");
    }
}

#[test]
fn a_later_action_counts_time_spent_answering() {
    let source = shared_conversation()
        .replace("rate: \"2/m\"", "duration: {amount: 1}")
        .replace("output: {open: true", "duration: 2, output: {open: true")
        .replace(
            ":caller_says|->(second",
            ":caller_says{guard: clock.elapsed >= {amount: 20}}|->(second",
        );
    let batch = one_trace(&source);
    let second = batch.events[3]
        .start
        .duration_since(batch.events[0].start)
        .unwrap()
        .as_secs_f64();
    assert!((20.0..20.1).contains(&second), "{second}");
    for details in generated_runs(&lower(&source).unwrap(), "shop") {
        assert_eq!(details["spans"][3]["start"].as_f64(), Some(20.0), "{details}");
    }
}

fn shared_conversation() -> String {
    paced(COMPOSED)
        .replace(
            "(opening:vertex)",
            "(opening:vertex{invariant: clock.elapsed <= {amount: 8}})",
        )
        .replace(
            ":caller_says {content:",
            ":caller_says{guard: clock.elapsed >= {amount: 5}} {content:",
        )
        .replace(
            ":caller_says|->(hours",
            ":caller_says{guard: clock.elapsed >= {amount: 8}}|->(hours",
        )
        .replace(
            ":caller_says|->(composing:timer",
            ":caller_says{guard: clock.elapsed >= {amount: 7}}|->(composing:timer",
        )
}

#[test]
fn a_message_waits_for_both_sides_and_its_timing_graph() {
    let batch = one_trace(&shared_conversation());
    let opening = batch.events[1]
        .start
        .duration_since(batch.events[0].start)
        .unwrap()
        .as_secs_f64();
    assert!((8.0..8.1).contains(&opening), "{opening}");
    for details in generated_runs(&lower(&shared_conversation()).unwrap(), "shop") {
        assert_eq!(details["spans"][1]["start"].as_f64(), Some(8.0), "{details}");
    }
}

#[test]
fn a_system_reads_the_clock_at_each_call() {
    let source = OUTSIDE
        .replace("input: [{role:", "duration: 0.1, input: [{role:")
        .replace(
            "duration: dispensary.health.latency,",
            "duration: dispensary.health.latency, metadata: {latency: dispensary.health.latency},",
        )
        .replace("20, unit: \"m\"", "3601, unit: \"s\"")
        .replace("output: \"Filling it.\"", "duration: 2, output: \"Filling it.\"");
    let batch = one_trace(&source);
    let start = UNIX_EPOCH + Duration::from_secs(7200);
    assert_eq!(batch.events[0].start, start);
    for (name, millis) in [("find_prescription", 200), ("request_fill", 3000)] {
        let call = batch.events.iter().find(|event| event.name == name).unwrap();
        assert_eq!(call.start >= start + Duration::from_secs(1), millis == 3000);
        let latency = call.metadata.as_ref().unwrap()["latency"].project(&()).unwrap();
        assert_eq!(latency.as_f64().unwrap(), millis as f64 / 1000.0);
        assert_eq!(call.end.duration_since(call.start).unwrap(), Duration::from_millis(millis));
    }
}

fn prescription_timing(source: &str) -> impl Fn(Duration) -> (Duration, Duration) {
    let model = lower(source).unwrap();
    let end = UNIX_EPOCH + Duration::from_secs(7200);
    move |window| {
        let batch = data::generate(model.clone(), 1, window, data::Distribution::Even, end, 42).unwrap();
        let find = batch.events.iter().find(|event| event.name == "find_prescription").unwrap();
        (
            find.start.duration_since(end).unwrap(),
            find.end.duration_since(find.start).unwrap(),
        )
    }
}

#[test]
fn a_system_uses_the_state_at_entry_throughout_a_call() {
    let call = prescription_timing(OUTSIDE);
    let offset = call(Duration::from_secs(3600)).0;
    for (at, millis) in [(1199900, 200), (1200000, 3000), (1799900, 3000), (1800000, 200)] {
        let window = Duration::from_millis(at) - offset;
        assert_eq!(call(window), (offset, Duration::from_millis(millis)));
    }
}

fn guarded_desk() -> String {
    let start = OUTSIDE.find("+(load:graph").unwrap();
    let end = OUTSIDE.find("+(dispensing:graph").unwrap();
    let mut source = OUTSIDE.to_owned();
    source.replace_range(
        start..end,
        r#"+(load:graph
    -|:entry|->(healthy:vertex{
        invariant: clock.elapsed <= {amount: 10, unit: "m"},
    } {latency: 0.2})
        -|:control{guard: clock.elapsed >= {amount: 10, unit: "m"}}|->(degraded:vertex{
            invariant: clock.elapsed <= {amount: 15, unit: "m"},
        } {latency: 3})
            -|:control{guard: clock.elapsed >= {amount: 15, unit: "m"}}|->(recovered:vertex {latency: 0.2}),
);
"#,
    );
    source
}

#[test]
fn a_clock_guard_and_invariant_bound_the_same_transition() {
    let source = guarded_desk();
    let graph = compile_module_with_provider(
        Source {
            name: "agent.bt",
            text: &source,
        },
        &SELECTED.schema(),
        false,
    )
    .unwrap();
    let errors = SELECTED.walked(&graph);
    assert!(errors.is_empty(), "{errors:?}");
    let call = prescription_timing(&source);
    let offset = call(Duration::from_secs(1)).0;
    for (at, millis) in [(599999, 200), (600000, 3000), (899999, 3000), (900000, 200)] {
        assert_eq!(call(Duration::from_millis(at) - offset).1, Duration::from_millis(millis));
    }
}

#[test]
fn a_clock_window_can_open_before_the_invariant_expires() {
    let source = guarded_desk().replace(
        "invariant: clock.elapsed <= {amount: 10",
        "invariant: clock.elapsed <= {amount: 12",
    );
    let call = prescription_timing(&source);
    let offset = call(Duration::from_secs(1)).0;
    let at = |seconds| call(Duration::from_secs(seconds) - offset).1;
    assert_eq!(at(599), Duration::from_millis(200));
    assert_eq!(at(720), Duration::from_secs(3));
    assert_eq!(at(660), at(660));
}

#[test]
fn clock_conditions_keep_gaps_and_single_instants() {
    let source = guarded_desk()
        .replace(
            "clock.elapsed >= {amount: 10, unit: \"m\"}",
            "clock.elapsed == {amount: 10, unit: \"m\"} || clock.elapsed > {amount: 20, unit: \"m\"}",
        )
        .replace(
            "clock.elapsed <= {amount: 10, unit: \"m\"}",
            "clock.elapsed < {amount: 10, unit: \"m\"} || clock.elapsed == {amount: 10, unit: \"m\"}",
        )
        .replace(
            "clock.elapsed >= {amount: 15, unit: \"m\"}",
            "clock.elapsed != {amount: 10, unit: \"m\"} && clock.elapsed >= {amount: 15, unit: \"m\"}",
        );
    let call = prescription_timing(&source);
    assert_eq!(call(Duration::from_secs(700)).1, Duration::from_secs(3));
    assert_eq!(call(Duration::from_secs(901)).1, Duration::from_millis(200));
}

#[test]
fn deadlocks_name_the_blocked_state() {
    for (agent, source, state) in [
        (
            "desk",
            guarded_desk().replace("(healthy:vertex{", "(healthy:vertex{urgent: true,"),
            "healthy",
        ),
        ("desk", shared_call().replace("<= {amount: 9}", "< {amount: 8}"), "open"),
        (
            "desk",
            shared_call().replace("(open:vertex)", "(open:vertex{urgent: true})"),
            "open",
        ),
        (
            "shop",
            shared_conversation().replace("(opening:vertex{", "(opening:vertex{urgent: true,"),
            "opening",
        ),
    ] {
        let model = lower(&source).unwrap();
        let error = data::generate(
            lower(&source).unwrap(),
            1,
            Duration::from_secs(1),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(7200),
            42,
        )
        .unwrap_err();
        assert!(error.to_string().contains(state), "{error}");
        generated_failure(&model, agent, state);
    }
}

#[test]
fn an_urgent_state_leaves_immediately_even_with_a_wide_window() {
    let source = guarded_desk()
        .replace("(healthy:vertex{", "(healthy:vertex{urgent: true,")
        .replace("clock.elapsed >= {amount: 10", "clock.elapsed >= {amount: 0");
    assert_eq!(prescription_timing(&source)(Duration::from_secs(1)).1, Duration::from_secs(3));
    check_generated_latencies(&source, [3.0, 3.0, 3.0, 0.2]);
}

#[test]
fn a_single_instant_is_taken_even_between_observations() {
    let source = guarded_desk()
        .replace("clock.elapsed <= {amount: 10", "clock.elapsed <= {amount: 12")
        .replace("clock.elapsed >= {amount: 10", "clock.elapsed == {amount: 10");
    let call = prescription_timing(&source);
    let instant = Duration::from_secs(600) - call(Duration::from_secs(1)).0;
    assert_eq!(call(instant - Duration::from_nanos(1)).1, Duration::from_millis(200));
    assert_eq!(call(instant).1, Duration::from_secs(3));
    assert_eq!(call(instant + Duration::from_nanos(1)).1, Duration::from_secs(3));
    check_generated_clock(&source);
}

#[test]
fn a_clock_guard_cannot_wait_past_the_invariant() {
    let source = guarded_desk().replace("guard: clock.elapsed >= {amount: 10", "guard: clock.elapsed >= {amount: 11");
    let error = data::generate(
        lower(&source).unwrap(),
        1,
        Duration::from_secs(601),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        42,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("healthy") && error.to_string().contains("invariant"),
        "{error}"
    );
}

#[test]
fn clock_conditions_require_elapsed_and_a_fixed_duration() {
    let invalid = |source: String, expected: &str| {
        let errors = compile_module_with_provider(
            Source {
                name: "agent.bt",
                text: &source,
            },
            &SELECTED.schema(),
            false,
        )
        .map(|graph| SELECTED.walked(&graph))
        .unwrap_or_else(|errors| errors);
        assert!(errors.iter().any(|error| error.what.contains(expected)), "{errors:?}");
    };
    invalid(
        guarded_desk().replace("clock.elapsed >= {amount: 10, unit: \"m\"}", "clock.elapsed >= 600"),
        "fixed duration",
    );
    invalid(guarded_desk().replace("clock.elapsed >=", "1 >="), "number operands");
    invalid(guarded_desk().replace("clock.elapsed >=", "clock.now >="), "number operands");
    invalid(
        guarded_desk().replace("clock.elapsed >=", "clock.elapsed + 1 >="),
        "number operands",
    );
    for unsupported in [
        "clock.elapsed - 1",
        "clock.elapsed + clock.elapsed",
        "clock.elapsed - clock.elapsed - clock.elapsed",
    ] {
        invalid(
            guarded_desk().replace("clock.elapsed >=", &format!("{unsupported} >=")),
            "number operands",
        );
    }
    invalid(guarded_desk().replace("unit: \"m\"", "unit: \"fortnight\""), "unit");
}

#[test]
fn generated_agents_observe_both_clock_boundaries() {
    check_generated_clock(&guarded_desk());
}

#[test]
fn a_guard_can_read_two_named_clocks() {
    let source = guarded_desk()
        .replace("(clock:clock),", "(clock:clock), (recovery:clock),")
        .replace(
            "guard: clock.elapsed >= {amount: 15",
            "guard: clock.elapsed > {amount: 10, unit: \"m\"} && recovery.elapsed >= {amount: 15",
        );
    let call = prescription_timing(&source);
    let offset = call(Duration::from_secs(1)).0;
    assert_eq!(
        call(Duration::from_secs(900) - offset - Duration::from_nanos(1)).1,
        Duration::from_secs(3)
    );
    assert_eq!(call(Duration::from_secs(900) - offset).1, Duration::from_millis(200));
    check_generated_clock(&source);
}

fn resetting_desk() -> String {
    guarded_desk()
        .replace("(clock:clock),", "(clock:clock), (recovery:clock), (retry:clock),")
        .replace(
            "guard: clock.elapsed >= {amount: 10, unit: \"m\"}",
            "guard: retry.elapsed >= {amount: 10, unit: \"m\"}, reset: [(recovery), (retry)]",
        )
        .replace(
            "invariant: clock.elapsed <= {amount: 15, unit: \"m\"}",
            "invariant: recovery.elapsed <= {amount: 5, unit: \"m\"} && retry.elapsed <= {amount: 5, unit: \"m\"}",
        )
        .replace(
            "guard: clock.elapsed >= {amount: 15, unit: \"m\"}",
            "guard: clock.elapsed >= {amount: 15, unit: \"m\"} && recovery.elapsed >= {amount: 5, unit: \"m\"}",
        )
}

#[test]
fn reset_uses_the_old_guard_and_the_new_invariant() {
    let source = resetting_desk();
    let graph = compile_module_with_provider(
        Source {
            name: "agent.bt",
            text: &source,
        },
        &SELECTED.schema(),
        false,
    )
    .unwrap();
    let errors = SELECTED.walked(&graph);
    assert!(errors.is_empty(), "{errors:?}");
    let call = prescription_timing(&source);
    let offset = call(Duration::from_secs(1)).0;
    for (at, millis) in [(599999, 200), (600000, 3000), (899999, 3000), (900000, 200)] {
        assert_eq!(call(Duration::from_millis(at) - offset).1, Duration::from_millis(millis));
    }
    check_generated_clock(&source);
}

#[test]
fn clock_differences_use_the_reset_instant() {
    // edge opens at minute 8, destination at 10
    let source = resetting_desk()
        .replace("retry.elapsed >= {amount: 10", "retry.elapsed >= {amount: 8")
        .replace(
            "invariant: recovery.elapsed <=",
            r#"invariant: clock.elapsed - recovery.elapsed == {amount: 10, unit: "m"}
            && recovery.elapsed - retry.elapsed == {amount: 0, unit: "s"}
            && retry.elapsed - clock.elapsed < {amount: 0, unit: "s"}
            && recovery.elapsed <="#,
        )
        .replace(
            "guard: clock.elapsed >= {amount: 15, unit: \"m\"}",
            r#"guard: clock.elapsed - recovery.elapsed >= {amount: 10, unit: "m"}
            && recovery.elapsed - clock.elapsed != {amount: 0, unit: "s"}
            && clock.elapsed - recovery.elapsed > {amount: 9, unit: "m"}
            && clock.elapsed - recovery.elapsed <= {amount: 10, unit: "m"}"#,
        );
    let graph = compile_module_with_provider(
        Source {
            name: "agent.bt",
            text: &source,
        },
        &SELECTED.schema(),
        false,
    )
    .unwrap();
    let errors = SELECTED.walked(&graph);
    assert!(errors.is_empty(), "{errors:?}");
    let call = prescription_timing(&source);
    let offset = call(Duration::from_secs(1)).0;
    for (minute, before, after) in [(10, 200, 3000), (15, 3000, 200)] {
        let at = Duration::from_secs(minute * 60) - offset;
        assert_eq!(call(at - Duration::from_nanos(1)).1, Duration::from_millis(before));
        assert_eq!(call(at).1, Duration::from_millis(after));
    }
    check_generated_clock(&source);
}

#[test]
fn reset_requires_distinct_clocks_of_the_system() {
    let source = resetting_desk();
    for (replacement, expected) in [
        ("[]", "at least one clock"),
        ("[(recovery), (recovery)]", "only once"),
        ("[\"recovery\"]", "clock references"),
        ("[(healthy)]", "must be a clock"),
    ] {
        let text = source.replace("[(recovery), (retry)]", replacement);
        let errors = compile_module_with_provider(
            Source {
                name: "agent.bt",
                text: &text,
            },
            &SELECTED.schema(),
            false,
        )
        .map(|graph| SELECTED.walked(&graph))
        .unwrap_or_else(|errors| errors);
        assert!(
            errors.iter().any(|error| error.what.contains(expected)),
            "{replacement} {errors:?}"
        );
    }
}

#[test]
fn a_clock_can_reset_on_every_visit() {
    let source = resetting_desk()
        .replace(
            "invariant: clock.elapsed <= {amount: 10",
            "invariant: retry.elapsed <= {amount: 10",
        )
        .replace("clock.elapsed >= {amount: 15, unit: \"m\"} && ", "")
        .replace(
            "unit: \"m\"}}|->(recovered:vertex {latency: 0.2})",
            "unit: \"m\"}, reset: [(retry)]}|->(healthy)",
        );
    let call = prescription_timing(&source);
    let offset = call(Duration::from_secs(1)).0;
    for (minute, millis) in [(9, 200), (10, 3000), (15, 200), (24, 200), (25, 3000), (30, 200)] {
        assert_eq!(
            call(Duration::from_secs(minute * 60) - offset).1,
            Duration::from_millis(millis),
            "minute {minute}"
        );
    }
}

fn racing_desk() -> String {
    // flush at minute 4 pushes the slowdown from 6 to 10
    guarded_desk()
        .replace(
            "+(load:graph",
            r#"+(flush:graph
    -|:entry|->(waiting:timer{duration: {amount: 4, unit: "m"}})
        -|:control{reset: [(queue)]}|->(done:vertex),
);
+(load:graph"#,
        )
        .replace("clock.elapsed <= {amount: 10", "queue.elapsed <= {amount: 6")
        .replace("clock.elapsed >= {amount: 10", "queue.elapsed >= {amount: 6")
        .replace("(health:load),", "(queue:clock), (health:load), (maintenance:flush),")
}

#[test]
fn the_earliest_component_can_change_another_components_deadline() {
    let source = racing_desk();
    let graph = compile_module_with_provider(
        Source {
            name: "agent.bt",
            text: &source,
        },
        &SELECTED.schema(),
        false,
    )
    .unwrap();
    let errors = SELECTED.walked(&graph);
    assert!(errors.is_empty(), "{errors:?}");
    for order in [
        source.clone(),
        source.replace("(health:load), (maintenance:flush)", "(maintenance:flush), (health:load)"),
    ] {
        let call = prescription_timing(&order);
        let offset = call(Duration::from_secs(1)).0;
        let at = Duration::from_secs(600) - offset;
        assert_eq!(call(at - Duration::from_nanos(1)).1, Duration::from_millis(200));
        assert_eq!(call(at).1, Duration::from_secs(3));
        check_generated_clock(&order);
    }
}

#[test]
fn simultaneous_components_break_ties_in_declaration_order() {
    let source = racing_desk().replace("amount: 4,", "amount: 6,");
    let reversed = source.replace("(health:load), (maintenance:flush)", "(maintenance:flush), (health:load)");
    for (shape, expected) in [(&source, 3000), (&reversed, 200)] {
        let call = prescription_timing(shape);
        let offset = call(Duration::from_secs(1)).0;
        assert_eq!(call(Duration::from_secs(360) - offset).1, Duration::from_millis(expected));
        assert_eq!(call(Duration::from_secs(720) - offset).1, Duration::from_secs(3));
        check_generated_latencies(
            shape,
            if expected == 3000 {
                [0.2, 3.0, 3.0, 0.2]
            } else {
                [0.2, 0.2, 0.2, 0.2]
            },
        );
    }
}

#[test]
fn a_reset_cannot_break_another_components_invariant() {
    let source = racing_desk().replace(
        "invariant: queue.elapsed",
        r#"invariant: clock.elapsed - queue.elapsed == {amount: 0, unit: "m"} && queue.elapsed"#,
    );
    let call = prescription_timing(&source);
    assert_eq!(call(Duration::from_secs(420)).1, Duration::from_secs(3));
    check_generated_latencies(&source, [0.2, 3.0, 3.0, 0.2]);
}

#[test]
fn an_unrelated_move_preserves_the_sampled_deadline() {
    let source = racing_desk()
        .replace("queue.elapsed", "clock.elapsed")
        .replace("clock.elapsed <= {amount: 6", "clock.elapsed <= {amount: 12");
    let later = source.replace("amount: 4,", "amount: 14,");
    let before = prescription_timing(&later);
    let earlier = source.replace("amount: 4,", "amount: 7,");
    let after = prescription_timing(&earlier);
    for seconds in (360..=720).step_by(10) {
        let window = Duration::from_secs(seconds);
        assert_eq!(before(window), after(window));
    }
}

fn check_generated_clock(source: &str) {
    check_generated_latencies(source, [0.2, 0.2, 3.0, 0.2]);
}

fn check_generated_latencies(source: &str, expected: [f64; 4]) {
    let model = lower(source).unwrap();
    let python = r#"from agents.desk.agent import run_details
import json
print(json.dumps([run_details(now="2026-03-02T08:" + at + ":00Z") for at in ["00", "07", "11", "16"]]))"#;
    let typescript = r#"import {runDetails} from './agents/desk/agent.mts';
console.log(JSON.stringify(["00", "07", "11", "16"].map(at => runDetails(undefined, Math.random, "2026-03-02T08:" + at + ":00Z"))));"#;
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", python),
        (ScorerLang::Typescript, "node", "check.mts", typescript),
    ] {
        let runs = execute_generated(&model, lang, program, file, runner);
        for (index, expected) in expected.into_iter().enumerate() {
            let find = runs[index]["spans"]
                .as_array()
                .unwrap()
                .iter()
                .find(|span| span["name"] == "find_prescription")
                .unwrap();
            assert!((find["duration"].as_f64().unwrap() - expected).abs() < 1e-6);
        }
    }
}

#[test]
fn a_clock_guard_opens_an_incident() {
    let source = OUTSIDE
        .replace(
            "-|:control|->(backlog:timer{",
            "-|:control{guard: clock.elapsed >= {amount: 20, unit: \"m\"}}|->(backlog:timer{",
        )
        .replace("after: {amount: 20, unit: \"m\"},", "");
    let graph = compile_module_with_provider(
        Source {
            name: "agent.bt",
            text: &source,
        },
        &SELECTED.schema(),
        false,
    )
    .unwrap();
    assert_eq!(SELECTED.walked(&graph), vec![]);
    let call = prescription_timing(&source);
    let boundary = Duration::from_secs(1200) - call(Duration::from_secs(1)).0;
    assert_eq!(call(boundary - Duration::from_nanos(1)).1, Duration::from_millis(200));
    assert_eq!(call(boundary).1, Duration::from_secs(3));
}

#[test]
fn adjacent_incidents_share_an_exact_boundary() {
    let source = OUTSIDE
        .replace("input: [{role:", "duration: 0.01, input: [{role:")
        .replace("20, unit: \"m\"", "100, unit: \"ms\"")
        .replace("10, unit: \"m\"", "200, unit: \"ms\"")
        .replace(
            "-|:control|->(steady),",
            r#"-|:control|->(recovering:timer{
            after: {amount: 300, unit: "ms"},
            duration: {amount: 1, unit: "s"},
        } {latency: 1}),
    (recovering)-|:control|->(steady),"#,
        );
    let call = prescription_timing(&source);
    let boundary = Duration::from_millis(300) - call(Duration::from_secs(1)).0;
    assert_eq!(call(boundary - Duration::from_nanos(1)).1, Duration::from_secs(3));
    assert_eq!(call(boundary).1, Duration::from_secs(1));
}

#[test]
fn a_system_call_after_a_partial_join_uses_the_first_arrival() {
    let system = OUTSIDE.split_once("(desk:agent").unwrap().0;
    let source = format!("{system}{}", r#"
(desk:agent {input: true, output: "done"});
(desk)-|:control|->(root:task {input: desk.input})
    =|:parallel|=>[
        -|slow_done:calls|->(slow:tool {output: "slow", duration: 5}),
        -|fast_done:calls|->(fast:tool {output: "fast", duration: 2}),
    ]
        [|slow_done|, |fast_done|]=|:discriminator{observe: "result"}|=>(find:tool{name: "find_prescription", system: dispensary} {
            input: {rx: "RX58120"},
            duration: dispensary.health.latency,
        });
"#).replace("20, unit: \"m\"", "3603, unit: \"s\"");
    for (join, seconds, millis) in [("discriminator", 2, 200), ("synchronize", 5, 3000)] {
        let batch = one_trace(&source.replace("discriminator", join));
        let call = batch.events.iter().find(|event| event.name == "find_prescription").unwrap();
        assert_eq!(call.start.duration_since(batch.events[0].start).unwrap().as_secs(), seconds);
        assert_eq!(call.end.duration_since(call.start).unwrap(), Duration::from_millis(millis));
    }
}

#[test]
fn a_later_branch_can_reach_the_system_first() {
    let system = OUTSIDE.split_once("(desk:agent").unwrap().0;
    let source = format!(
        "{system}{}",
        r#"
(desk:agent {input: true, output: "done"});
(desk)-|:control|->(root:task {input: desk.input})
    =|:parallel|=>[
        -|:calls|->(slow:tool {output: "slow", duration: 5}),
        -|:calls|->(find:tool{name: "find_prescription", system: dispensary} {
            input: {rx: "RX58120"},
        }),
    ];
(slow)-|:control|->(fill:tool{name: "request_fill", system: dispensary} {
                input: {rx: "RX58120"},
            });
"#
    )
    .replace("20, unit: \"m\"", "3603, unit: \"s\"")
    .replace(
        "system{name: \"dispensary\"}",
        "system{name: \"dispensary\", duration: health.latency}",
    )
    .replace("guard: prescriptions", "guard: health.latency < 1 && prescriptions");
    let batch = one_trace(&source);
    let call = |name| batch.events.iter().find(|event| event.name == name).unwrap();
    let fill = call("request_fill");
    let find = call("find_prescription");
    assert!(fill.start > find.end);
    assert!(fill.error.is_some());
    assert_eq!(fill.end.duration_since(fill.start).unwrap(), Duration::from_secs(3));
    assert_eq!(find.end.duration_since(find.start).unwrap(), Duration::from_millis(200));
}

#[test]
fn a_system_clock_agrees_with_rate_arrivals_and_ignores_scorers() {
    let model = lower(&format!("{OUTSIDE}\n(run)-|:calls|->(quality:scorer {{score: 1}});")).unwrap();
    let start = UNIX_EPOCH + Duration::from_secs(3600);
    let run = |filter| {
        data::generate_filtered(
            model.clone(),
            24,
            Duration::from_secs(3600),
            "1".parse().unwrap(),
            start + Duration::from_secs(3600),
            5,
            &filter,
        )
        .unwrap()
    };
    let first = run(Default::default());
    assert_eq!(first, run(Default::default()));
    let calls = |batch: &data::EventBatch| {
        batch
            .events
            .iter()
            .filter(|event| event.name == "find_prescription")
            .map(|event| {
                (
                    event.start.duration_since(start).unwrap(),
                    event.end.duration_since(event.start).unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let times = calls(&first);
    assert_eq!(times.len(), 24);
    assert_eq!(times, calls(&run("part.kind != \"scorer\"".parse().unwrap())));
    assert!(times.iter().any(|(_, took)| took.as_secs() == 3));
    for (at, took) in times {
        let slow = (1200..1800).contains(&at.as_secs());
        assert_eq!(took.as_millis(), if slow { 3000 } else { 200 });
    }
}

fn overlapping_refills(source: &str) -> data::EventBatch {
    let source = source.replace("input: [{role:", "duration: 0.1, input: [{role:").replace(
        "output: \"Filling it.\"",
        "duration: context.trace_index == 0 ? 20 : 0.1, output: \"Filling it.\"",
    );
    data::generate(
        lower(&source).unwrap(),
        2,
        Duration::from_secs(2),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        42,
    )
    .unwrap()
}

#[test]
fn overlapping_traces_share_records_in_call_order() {
    let plain = OUTSIDE
        .replace("(health:load),", "")
        .replace("dispensary.health.latency", "0.2");
    for source in [OUTSIDE, plain.as_str()] {
        let batch = overlapping_refills(source);
        let spans = |name: &str| batch.events.iter().filter(|e| e.name == name).collect::<Vec<_>>();
        let roots = spans("run");
        let finds = spans("find_prescription");
        let fills = spans("request_fill");
        assert_eq!(roots[1].start.duration_since(roots[0].start).unwrap(), Duration::from_secs(2));
        assert_eq!(roots[1].start, UNIX_EPOCH + Duration::from_secs(7200));
        assert!(finds[0].start < finds[1].start && finds[1].start < fills[1].start && fills[1].start < fills[0].start);
        for find in finds {
            assert_eq!(find.output.as_ref().unwrap().project(&()).unwrap()["refills"], 3);
        }
        for (fill, left) in fills.iter().zip([1, 2]) {
            assert_eq!(fill.output.as_ref().unwrap().project(&()).unwrap()["left"], left);
        }
    }
}

#[test]
fn streams_share_one_queue_and_keep_their_output_order() {
    let source = format!(
        r#"{OUTSIDE}
(kiosk:agent {{input: true, output: visit.output}});
(kiosk)-|:control|->(visit:task{{name: "visit"}} {{input: kiosk.input, output: purchase.output}})
    -|:calls|->(purchase:tool{{name: "request_fill", system: dispensary}} {{input: {{rx: "RX58120"}}, duration: 0.1}});
"#
    )
    .replace("input: [{role:", "duration: 5, input: [{role:");
    let model = lower(&source).unwrap();
    let streams = model
        .walked
        .agents
        .iter()
        .map(|a| data::Stream {
            agent: a.vertex,
            count: 1,
            distribution: data::Distribution::Even,
        })
        .collect::<Vec<_>>();
    let run = || {
        data::generate_streams(
            model.clone(),
            &streams,
            Duration::from_secs(60),
            UNIX_EPOCH + Duration::from_secs(7200),
            42,
            &Default::default(),
        )
        .unwrap()
    };
    let batch = run();
    assert_eq!(batch, run());
    let fills = batch.events.iter().filter(|e| e.name == "request_fill").collect::<Vec<_>>();
    assert_eq!(fills.len(), 2);
    assert!(fills[1].start < fills[0].start);
    assert_eq!(fills[1].output.as_ref().unwrap().project(&()).unwrap()["left"], 2);
    assert_eq!(fills[0].output.as_ref().unwrap().project(&()).unwrap()["left"], 1);
}

#[test]
fn another_trace_can_open_a_waiting_calls_window() {
    let source = OUTSIDE
        .replace(r#"output: "Filling it.""#, r#"duration: 0.1, output: "Ready.""#)
        .replace(
            "prescriptions[find_prescription.rx]}|->(open),",
            r#"prescriptions[find_prescription.rx]}|->(checked:vertex),
    (checked)-|:find_prescription {reply: prescriptions[find_prescription.rx]}|->(open),
    (checked)-|:request_fill{guard: clock.elapsed >= {amount: 30}} {error: "expired"}|->(checked),"#,
        );
    let batch = overlapping_refills(&source);
    let second_lookup = batch.events.iter().filter(|e| e.name == "find_prescription").nth(1).unwrap();
    let first_fill = batch.events.iter().find(|e| e.name == "request_fill").unwrap();
    assert_eq!(first_fill.start, second_lookup.start);
    assert_eq!(first_fill.output.as_ref().unwrap().project(&()).unwrap()["left"], 2);
}

#[test]
fn simultaneous_calls_use_trace_index_after_waiting() {
    let source = OUTSIDE.replace(
        "system: dispensary}",
        "system: dispensary, guard: clock.elapsed >= {amount: 30}}",
    );
    let batch = overlapping_refills(&source);
    let fills = batch.events.iter().filter(|e| e.name == "request_fill").collect::<Vec<_>>();
    assert_eq!(fills.len(), 2);
    for (fill, left) in fills.iter().zip([2, 1]) {
        assert_eq!(fill.start, UNIX_EPOCH + Duration::from_secs(7228));
        assert_eq!(fill.output.as_ref().unwrap().project(&()).unwrap()["left"], left);
    }
}

#[test]
fn record_membership_checks_keys_even_when_the_value_is_null() {
    let source = r#"(desk:agent {input: {known: "empty", unknown: "constructor"}, output: check.output});
(desk)-|:control|->(check:task {input: desk.input, output: [
    contains({empty: null}, check.input.known),
    contains({empty: null}, check.input.unknown),
    contains({empty: "word"}, "word"),
]});"#;
    let batch = one_trace(source);
    let expected = json!([true, false, false]);
    assert_eq!(batch.events[0].output.as_ref().unwrap().project(&()).unwrap(), expected);
    for run in generated_runs(&lower(source).unwrap(), "desk") {
        assert_eq!(run["output"], expected);
    }
}

#[test]
fn tracing_a_lookup_keeps_the_decision_made_from_its_reply() {
    let source = include_str!("../../../examples/password_recovery.bt")
        .lines()
        .take_while(|line| !line.starts_with("(recovery_regressions:dataset"))
        .filter(|line| !line.ends_with(":provider);"))
        .collect::<Vec<_>>()
        .join("\n");
    let model = lower(&source).unwrap();
    let request = json!({"email":"ines@northwind.example","message":"I am locked out.","locked":true,"email_verified":true,"mfa_available":true});
    let py = format!(
        "import json\nfrom agents.basic import agent as basic_agent\nfrom agents.recovery import agent as recovery_agent\nrequest = json.loads('{request}')\nprint(json.dumps([m.run(request, seed=42)['action'] for m in [basic_agent, recovery_agent]]))"
    );
    let ts = format!(
        "import * as basic from './agents/basic/agent.mts'; import * as recovery from './agents/recovery/agent.mts'; console.log(JSON.stringify([basic,recovery].map(m=>m.run({request}, Math.random, 42).action)));"
    );
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", py),
        (ScorerLang::Typescript, "node", "check.mts", ts),
    ] {
        assert_eq!(
            execute_generated(&model, lang, program, file, &runner),
            json!(["send_reset", "escalate_locked"])
        );
    }
}

#[test]
fn mock_tools_follow_the_callers_records() {
    for (source, agent, inputs, tool) in [
        (
            include_str!("../../../examples/warehouse_returns.bt"),
            "returns_desk",
            json!([
                {"tracking":"1Z84A20E0391557421","dock":"A"},
                {"tracking":"1Z84A20E0391562203","dock":"B"},
                {"tracking":"1Z84A20E0391560877","dock":"C"},
                {"tracking":"1Z84A20E0391562203","dock":"D"}
            ]),
            "issue_refund",
        ),
        (
            include_str!("../../../examples/code_review.bt"),
            "review_bot",
            json!([{"repo":"payments-api","pull":"2127"}]),
            "submit_review",
        ),
        (
            include_str!("../../../examples/pharmacy_refill.bt"),
            "refill_desk",
            json!([
                {"rx":"RX58120","message":"Please do not refill, just check status."},
                {"rx":"RX40377","message":"Please refill."},
                {"rx":"RX77102","message":"Please refill."},
                {"rx":"RX58120","message":"Please refill."},
                {"rx":"constructor","message":"Please refill."}
            ]),
            "request_fill",
        ),
    ] {
        let source = source
            .lines()
            .filter(|l| !l.ends_with(":provider);"))
            .collect::<Vec<_>>()
            .join("\n");
        let model = lower(&source).unwrap();
        let python = format!(
            "from agents.{agent}.agent import run_details\nimport json\nprint(json.dumps([run_details(i, seed=42) for i in {inputs}]))"
        );
        let typescript = format!(
            "import {{runDetails}} from './agents/{agent}/agent.mts'; console.log(JSON.stringify({inputs}.map(i => runDetails(i, Math.random, 42))));"
        );
        for (lang, program, file, runner) in [
            (ScorerLang::Python, "python3", "check.py", python),
            (ScorerLang::Typescript, "node", "check.mts", typescript),
        ] {
            if agent == "returns_desk" {
                let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
                let (price, condition) = match lang {
                    ScorerLang::Python => (
                        r#"round_currency(authorization["price"] * 0.8)"#,
                        r#"inspection["condition"] == "used""#,
                    ),
                    ScorerLang::Typescript => (
                        "roundCurrency(authorization.price * 0.8)",
                        r#"inspection.condition === "used""#,
                    ),
                };
                let source = workflow(&assembly, "returns_desk");
                let refusal = match lang {
                    ScorerLang::Python => "span.invoke_result(",
                    ScorerLang::Typescript => "span.invokeResult(",
                };
                for expected in [price, condition, "span.invoke(", refusal] {
                    assert!(source.contains(expected), "{expected}");
                }
            }
            if agent == "refill_desk" {
                let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
                let source = workflow(&assembly, "refill_desk");
                let (trim, predicate, unused, join) = match lang {
                    ScorerLang::Python => (
                        "trim_text(",
                        "def matches_message(",
                        "read_request_result =",
                        "if info or order:",
                    ),
                    ScorerLang::Typescript => (
                        "trimText(",
                        "function matchesMessage(",
                        "readRequestResult =",
                        "if (info || order)",
                    ),
                };
                let system = &assembly
                    .files
                    .iter()
                    .find(|f| f.name.contains("dispensary."))
                    .unwrap()
                    .contents;
                let (reply, write) = match lang {
                    ScorerLang::Python => (
                        "FindPrescriptionReply | None",
                        r#"prescription_record["refills"] = result["refills_left"]"#,
                    ),
                    ScorerLang::Typescript => ("FindPrescriptionReply | null", ".refills = result.refills_left"),
                };
                assert!(source.contains(reply) && system.contains(write));
                assert_eq!(source.matches(trim).count(), 1);
                assert!(source.contains(predicate) && source.contains("context.alphanumeric(24)"));
                assert!(!source.contains(unused) && !source.contains(join));
            }
            let runs = execute_generated(&model, lang, program, file, &runner);
            let call = |i: usize| runs[i]["spans"].as_array().unwrap().iter().find(|s| s["name"] == tool);
            match agent {
                "returns_desk" => {
                    assert_eq!(call(0).unwrap()["input"]["rma"], "RMA-20418");
                    assert_eq!(runs[0]["output"]["refunded"].as_f64(), Some(64.0));
                    assert_eq!(runs[1]["output"]["refunded"].as_f64(), Some(96.0));
                    assert_eq!(runs[2]["output"]["refunded"].as_f64(), Some(89.5));
                    assert_eq!(runs[2]["output"]["restocked"], true);
                    let refused = call(3).unwrap();
                    assert_eq!(refused["error"], "this return was already refunded");
                    assert_eq!(refused["metadata"]["dock"], "D");
                    assert!((0.2..=0.6).contains(&refused["duration"].as_f64().unwrap()));
                    let lookup = runs[1]["spans"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|s| s["name"] == "find_authorization")
                        .unwrap();
                    assert_eq!(lookup["metadata"]["dock"], "B");
                    assert_eq!(lookup["output"]["rma"], "RMA-20471");
                    assert!((0.1..=0.3).contains(&lookup["duration"].as_f64().unwrap()));
                }
                "review_bot" => {
                    assert_eq!(call(0).unwrap()["input"]["pull"], "2127");
                    assert_eq!(runs[0]["output"]["verdict"], "APPROVE");
                }
                _ => {
                    assert!(call(0).is_none() && call(1).is_none() && call(4).is_none());
                    assert!(runs[4]["output"]["content"].as_str().unwrap().contains("couldn't find"));
                    assert_eq!(call(2).unwrap()["error"], "out of stock");
                    assert!(runs[2]["output"]["content"].as_str().unwrap().contains("stock"));
                    assert!(runs[3]["output"]["content"].as_str().unwrap().contains("5 refills"));
                }
            }
        }
    }
}

#[test]
fn callers_can_share_or_isolate_live_systems() {
    let model = lower(OUTSIDE).unwrap();
    let python = r#"from agents.desk.agent import run
from services.dispensary import System
import json
a, b = System(), System()
print(json.dumps([run(now=0, systems={"dispensary": s})["content"] for s in [a,a,a,a,b]]))"#;
    let typescript = r#"import {run} from './agents/desk/agent.mts';
import {System} from './services/dispensary.mts';
const a = new System(), b = new System();
console.log(JSON.stringify([a,a,a,a,b].map(dispensary => run(undefined, Math.random, 0, {dispensary}).content)));"#;
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", python),
        (ScorerLang::Typescript, "node", "check.mts", typescript),
    ] {
        assert_eq!(
            execute_generated(&model, lang, program, file, runner),
            json!(["Ready soon.", "Ready soon.", "Ready soon.", "No refills left.", "Ready soon."])
        );
    }
}

#[test]
fn a_live_clock_rejects_earlier_starts_without_filling() {
    let model = lower(OUTSIDE).unwrap();
    let python = r#"from services.dispensary import System
from lib.agent_runtime import ExecutionContext
import json
s = System()
def fill(at):
    try:
        return s.request_fill({"rx":"RX58120"}, ExecutionContext(None, lambda: 0.5, at))["output"]["left"]
    except ValueError as error:
        assert "now precedes" in str(error)
        return "earlier"
print(json.dumps([fill(t) for t in [0, 2, 1, 2]]))"#;
    let typescript = r#"import {System} from './services/dispensary.mts';
import {ExecutionContext} from './lib/agent_runtime.mts';
const s = new System();
function fill(at) {
    try { return s.requestFill({rx:"RX58120"}, new ExecutionContext(null, () => 0.5, at)).output.left; }
    catch (e) { if (!String(e).includes("now precedes")) throw e; return "earlier"; }
}
console.log(JSON.stringify([0, 2000, 1000, 2000].map(fill)));"#;
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", python),
        (ScorerLang::Typescript, "node", "check.mts", typescript),
    ] {
        assert_eq!(
            execute_generated(&model, lang, program, file, runner),
            json!([2, 1, "earlier", 0])
        );
    }
}

#[test]
fn direct_tool_replies_are_independent_of_system_records() {
    // stash a copy before using up a refill
    let source = OUTSIDE.replace(
        "filled: filled + 1,",
        r#"filled: filled + 1,
        prescriptions["RX40377"]: prescriptions[request_fill.rx],"#,
    );
    let model = lower(&source).unwrap();
    let python = r#"from services.dispensary import System
from lib.agent_runtime import ExecutionContext
import json
s = System()
c = ExecutionContext(None, lambda: 0.5, 0)
request = {"rx": "RX58120"}
first = s.find_prescription(request, c)
s.request_fill(request, c)
before = first["refills"]
first["refills"] = 99
saved = s.find_prescription({"rx": "RX40377"}, c)
print(json.dumps([before, s.find_prescription(request, c)["refills"], saved["refills"]]))"#;
    let typescript = r#"import {System} from './services/dispensary.mts';
import {ExecutionContext} from './lib/agent_runtime.mts';
const s = new System();
const c = new ExecutionContext(null, () => 0.5, 0);
const request = {rx: "RX58120"};
const first = s.findPrescription(request, c);
s.requestFill(request, c);
const before = first.refills;
first.refills = 99;
const saved = s.findPrescription({rx:"RX40377"}, c);
console.log(JSON.stringify([before, s.findPrescription(request, c).refills, saved.refills]));"#;
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", python),
        (ScorerLang::Typescript, "node", "check.mts", typescript),
    ] {
        assert_eq!(execute_generated(&model, lang, program, file, runner), json!([3, 2, 3]));
    }
}

#[test]
fn built_systems_keep_their_own_draws_and_records() {
    let source = guarded_desk()
        .replace("latency: 0.2", "latency: 1")
        .replace("clock.elapsed <= {amount: 10", "clock.elapsed <= {amount: 12");
    let rate = OUTSIDE
        .replace("steady:vertex {latency: 0.2}", r#"steady:timer{rate: "1/m"} {latency: 1}"#)
        .replace(r#"after: {amount: 20, unit: "m"},"#, "");
    let python = r#"from services.dispensary import System
from lib.agent_runtime import ExecutionContext
import json
a, b = System(), System()
draws = []
context = ExecutionContext(None, lambda: draws.append(1) or 0.5, 0)
def fill(system):
    return system.request_fill({"rx": "RX58120"}, context)["output"]["left"]
first = fill(a)
count = len(draws)
context.wait(659)
before = a.health(context)["latency"]
context.wait(1)
after = a.health(context)["latency"]
print(json.dumps([first, count, before, after, fill(a), fill(b), len(draws)]))"#;
    let typescript = r#"import {System} from './services/dispensary.mts';
import {ExecutionContext} from './lib/agent_runtime.mts';
const a = new System(), b = new System();
let draws = 0;
const context = new ExecutionContext(null, () => { draws++; return 0.5; }, 0);
const fill = system => system.requestFill({rx: "RX58120"}, context).output.left;
const first = fill(a), count = draws;
context.wait(659);
const before = a.health(context).latency;
context.wait(1);
const after = a.health(context).latency;
console.log(JSON.stringify([first, count, before, after, fill(a), fill(b), draws]));"#;
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", python),
        (ScorerLang::Typescript, "node", "check.mts", typescript),
    ] {
        // 0.5 lands at minute 11 or just past second 41
        for (source, before) in [(&source, "659"), (&rate, "41")] {
            let model = lower(source).unwrap();
            let results = execute_generated(&model, lang, program, file, &runner.replace("659", before));
            assert_eq!(results, json!([2, 1, 1, 3, 1, 2, 2]));
        }
    }
}

#[test]
fn a_system_keeps_what_its_calls_change_in_data_and_code() {
    let model = lower(OUTSIDE).unwrap();
    // twelve hourly traces share one clock and the same records
    let began = UNIX_EPOCH + Duration::from_secs(3600);
    let batch = data::generate(
        model.clone(),
        12,
        Duration::from_secs(3600),
        data::Distribution::Even,
        began + Duration::from_secs(3600),
        5,
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    let mut traces: Vec<Vec<Value>> = Vec::new();
    for event in &batch.events {
        if event.span_parents.is_empty() {
            traces.push(Vec::new());
        }
        let at = event.start.duration_since(began).unwrap().as_secs_f64();
        let took = event.end.duration_since(event.start).unwrap().as_secs_f64();
        let span = json!([
            event.name,
            json(&event.input),
            json(&event.output),
            json(&event.error),
            at,
            took
        ]);
        traces.last_mut().unwrap().push(span);
    }
    traces.sort_by(|left, right| left[0][4].as_f64().unwrap().total_cmp(&right[0][4].as_f64().unwrap()));
    assert_eq!(traces.len(), 12);
    // lookup, fill outcome and latency for one trace
    let checked = |trace: &[Value], refills: i64, slow: bool| {
        let span = |name: &str| trace.iter().find(|span| span[0] == name).unwrap();
        let find = span("find_prescription");
        assert_eq!(find[1], json!({"rx": "RX58120"}));
        assert_eq!(find[2], json!({"drug": "lisinopril", "refills": refills}), "{trace:?}");
        let fill = span("request_fill");
        let told = span("answer")[1].as_array().unwrap().last().unwrap().clone();
        assert_eq!(told["role"], "tool");
        if refills > 0 {
            assert_eq!(
                (&fill[2], &fill[3]),
                (&json!({"drug": "lisinopril", "left": refills - 1}), &Value::Null)
            );
            let said: Value = serde_json::from_str(told["content"].as_str().unwrap()).unwrap();
            assert_eq!(said, fill[2]);
            assert_eq!(span("answer")[2]["content"], "Ready soon.");
        } else {
            assert_eq!((&fill[2], &fill[3]), (&Value::Null, &json!("no refills remain")));
            assert_eq!(told["content"], "no refills remain");
            assert_eq!(span("answer")[2]["content"], "No refills left.");
        }
        // both calls use the backlog latency
        for call in [find, fill] {
            let took = call[5].as_f64().unwrap();
            assert!((took - if slow { 3.0 } else { 0.2 }).abs() < 1e-6, "{slow} {call:?}");
        }
    };
    let mut slowed = 0;
    for (index, trace) in traces.iter().enumerate() {
        // backlog from minute 20 to 30
        let at = trace[0][4].as_f64().unwrap();
        let slow = (1200.0..1800.0).contains(&at);
        slowed += usize::from(slow);
        checked(trace, (3 - index as i64).max(0), slow);
    }
    assert!(slowed > 0 && slowed < 12, "{slowed}");
    // fresh records on each run
    let again = data::generate(
        model.clone(),
        1,
        Duration::from_secs(3600),
        data::Distribution::Even,
        began + Duration::from_secs(3600),
        5,
    )
    .unwrap();
    let found = again.events.iter().find(|event| event.name == "find_prescription").unwrap();
    assert_eq!(json(&found.output), json!({"drug": "lisinopril", "refills": 3}));

    // same live system across calls, caller sets the start time
    let times = ["08:00:00", "08:01:00", "08:25:00", "08:26:00", "08:40:00"];
    let python = format!(
        "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details(now='2026-03-02T' + at + 'Z') for at in {times:?}]))"
    );
    let typescript = format!(
        "import {{runDetails}} from './agents/desk/agent.mts'; console.log(JSON.stringify({times:?}.map((at) => runDetails(undefined, Math.random, '2026-03-02T' + at + 'Z'))));"
    );
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", &python),
        (ScorerLang::Typescript, "node", "check.mts", &typescript),
    ] {
        let runs = execute_generated(&model, lang, program, file, runner);
        let runs = runs.as_array().unwrap();
        assert_eq!(runs.len(), 5);
        for (index, run) in runs.iter().enumerate() {
            let spans: Vec<Value> = (run["spans"].as_array().unwrap().iter())
                .map(|span| {
                    json!([
                        span["name"],
                        span["input"],
                        span["output"],
                        span["error"],
                        0,
                        span["duration"]
                    ])
                })
                .collect();
            checked(&spans, (3 - index as i64).max(0), index == 2 || index == 3);
        }
    }
    // records stay in the system module
    let files = |lang: ScorerLang| {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let read = |stem: &str| {
            (assembly.files.iter())
                .find(|file| std::path::Path::new(&file.name).file_stem().is_some_and(|name| name == stem))
                .map(|file| file.contents.clone())
                .unwrap()
        };
        (workflow(&assembly, "desk"), read("dispensary"))
    };
    let (agent, system) = files(ScorerLang::Python);
    for line in [
        "from services import dispensary\n",
        "context.system(\"dispensary\", dispensary).find_prescription(request, context)",
        "context.system(\"dispensary\", dispensary).request_fill(request, context)",
        "context.system(\"dispensary\", dispensary).health(context)",
        "def run(input=_MISSING, *, random_source=random.random, now=None, systems=None):",
        "context = ExecutionContext(logger, random_source, now)",
    ] {
        assert!(agent.contains(line), "{line}\n{agent}");
    }
    assert!(!agent.contains("lisinopril") && !agent.contains("_lazy("), "{agent}");
    for line in [
        "prescriptions = {",
        "held = {\"filled\": 0}",
        "clock = Clock()",
        "def health(self, context: ExecutionContext):",
        ") -> FindPrescriptionReply:",
        "state = standing(self.timing, self.clock, context, \"dispensary.health\")",
        "    \"\"\"Look up a prescription.\"\"\"\n        standing(self.timing, self.clock, context, \"\")\n        return copy_of(self.prescriptions[",
        "held[\"filled\"] = new_filled",
        "return {\"output\": None, \"error\": \"no refills remain\"}",
    ] {
        assert!(system.contains(line), "{line}\n{system}");
    }
    let (agent, system) = files(ScorerLang::Typescript);
    for line in [
        "import * as dispensary from \"../../../services/dispensary.mts\";",
        "context.system(\"dispensary\", dispensary).findPrescription(request, context)",
        "context.system(\"dispensary\", dispensary).requestFill(request, context)",
        "now: Date | string | number | null = null,",
    ] {
        assert!(agent.contains(line), "{line}\n{agent}");
    }
    assert!(!agent.contains("lisinopril"), "{agent}");
    for line in [
        "prescriptions: Record<string, any> = {",
        "held: Record<string, any> = { filled: 0 };",
        "clock = new Clock();",
        "timing: Parameters<typeof standing>[0]",
        "/** Look up a prescription. */\n    findPrescription(",
        "): RequestFillReply {",
        "held.filled = newFilled;",
    ] {
        assert!(system.contains(line), "{line}\n{system}");
    }
}

#[test]
fn a_call_takes_as_long_as_its_edge_or_its_system_says_and_a_model_lists_its_tools() {
    // default latency on the system, override on the fill edge
    let lines: Vec<&str> = (OUTSIDE.lines())
        .filter(|line| line.trim() != "duration: dispensary.health.latency,")
        .collect();
    let source = (lines.join("\n"))
        .replace(
            "(dispensary:system{name: \"dispensary\"} {",
            "(dispensary:system{name: \"dispensary\", duration: health.latency} {",
        )
        .replace(
            "        error: \"no refills remain\",\n",
            "        error: \"no refills remain\",\n        duration: 7,\n",
        )
        .replace(
            "-|:find_prescription {reply: prescriptions[find_prescription.rx]}|->(open),",
            "-|:find_prescription {\n            prescriptions[find_prescription.rx].asked: true,\n            reply: prescriptions[find_prescription.rx],\n        }|->(open),",
        );
    assert!(source.contains("duration: 7,") && source.contains("asked: true") && !source.contains("dispensary.health"));
    let model = lower(&source).unwrap();
    let began = UNIX_EPOCH + Duration::from_secs(3600);
    let batch = data::generate(
        model.clone(),
        12,
        Duration::from_secs(3600),
        data::Distribution::Even,
        began + Duration::from_secs(3600),
        5,
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    let took = |event: &data::Event| event.end.duration_since(event.start).unwrap().as_secs_f64();
    let mut finds: Vec<&data::Event> = batch
        .events
        .iter()
        .filter(|event| event.name == "find_prescription")
        .collect();
    finds.sort_by_key(|event| event.start);
    assert_eq!(finds.len(), 12);
    // reply before the update
    assert_eq!(json(&finds[0].output), json!({"drug": "lisinopril", "refills": 3}));
    assert_eq!(json(&finds[1].output)["asked"], true);
    let mut slowed = 0;
    for find in &finds {
        let at = find.start.duration_since(began).unwrap().as_secs_f64();
        let slow = (1200.0..1800.0).contains(&at);
        slowed += usize::from(slow);
        assert!(
            (took(find) - if slow { 3.0 } else { 0.2 }).abs() < 1e-6,
            "{at} {}",
            took(find)
        );
    }
    assert!(slowed > 0 && slowed < 12, "{slowed}");
    // same edge latency even on refusal
    let fills: Vec<&data::Event> = batch.events.iter().filter(|event| event.name == "request_fill").collect();
    assert_eq!(fills.len(), 12);
    let refused = fills.iter().filter(|fill| json(&fill.error) != Value::Null).count();
    assert_eq!(refused, 9);
    for fill in &fills {
        assert!((took(fill) - 7.0).abs() < 1e-6, "{}", took(fill));
    }
    // every model step of the thread lists both tools, each with what it is asked with
    let rx = json!({"type": "object", "properties": {"rx": {"type": "string"}}, "required": ["rx"]});
    let listed = json!([
        {"type": "function", "function": {"name": "find_prescription", "description": "Look up a prescription.", "parameters": rx}},
        {"type": "function", "function": {"name": "request_fill", "parameters": rx}},
    ]);
    for name in ["plan", "next", "answer"] {
        let step = batch.events.iter().find(|event| event.name == name).unwrap();
        let tools = step.metadata.as_ref().unwrap()["tools"].project(&()).unwrap();
        assert_eq!(tools, listed, "{name}");
    }

    // a built agent waits inside the system's own function, so its spans take the same time
    let times = ["08:00:00", "08:01:00", "08:25:00"];
    let python = format!(
        "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details(now='2026-03-02T' + at + 'Z') for at in {times:?}]))"
    );
    let typescript = format!(
        "import {{runDetails}} from './agents/desk/agent.mts'; console.log(JSON.stringify({times:?}.map((at) => runDetails(undefined, Math.random, '2026-03-02T' + at + 'Z'))));"
    );
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", &python),
        (ScorerLang::Typescript, "node", "check.mts", &typescript),
    ] {
        let runs = execute_generated(&model, lang, program, file, runner);
        let runs = runs.as_array().unwrap();
        assert_eq!(runs.len(), 3);
        for (index, run) in runs.iter().enumerate() {
            let spans = run["spans"].as_array().unwrap();
            let span = |name: &str| spans.iter().find(|span| span["name"] == name).unwrap();
            let find = span("find_prescription");
            assert_eq!(find["output"]["refills"], 3 - index as i64);
            assert_eq!(find["output"].get("asked").is_some(), index > 0, "{find}");
            let wanted = if index == 2 { 3.0 } else { 0.2 };
            assert!((find["duration"].as_f64().unwrap() - wanted).abs() < 1e-6, "{find}");
            assert!((span("request_fill")["duration"].as_f64().unwrap() - 7.0).abs() < 1e-6);
            assert_eq!(span("plan")["metadata"]["tools"], listed);
        }
    }
    let system = |lang: ScorerLang| {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        (assembly.files.iter())
            .find(|file| {
                std::path::Path::new(&file.name)
                    .file_stem()
                    .is_some_and(|name| name == "dispensary")
            })
            .map(|file| file.contents.clone())
            .unwrap()
    };
    let python = system(ScorerLang::Python);
    for line in [
        "context.wait(self.health(context)[\"latency\"])",
        "prescription_record = self.prescriptions[request[\"rx\"]]",
        "result = copy_of(prescription_record)",
        "        context.wait(7)\n",
        "        context.wait(7)\n        return {\"output\": None, \"error\": \"no refills remain\"}",
    ] {
        assert!(python.contains(line), "{line}\n{python}");
    }
    let typescript = system(ScorerLang::Typescript);
    for line in ["context.wait(7);", "const result = copyOf("] {
        assert!(typescript.contains(line), "{line}\n{typescript}");
    }
}

#[test]
fn a_system_holds_a_field_of_any_name_and_a_read_inside_a_refused_answer_says_so() {
    // what a system holds is named freely, a name the context has a key for included
    let source = OUTSIDE.replace("filled", "history");
    assert!(source.contains("history: history + 1,") && source.contains("history: 0,"));
    let model = lower(&source).unwrap();
    let began = UNIX_EPOCH + Duration::from_secs(3600);
    let run = |source: &str| {
        data::generate(
            lower(source).unwrap(),
            6,
            Duration::from_secs(3600),
            data::Distribution::Even,
            began + Duration::from_secs(3600),
            5,
        )
    };
    assert_eq!(run(&source).unwrap().events.len(), 36);
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let held = match lang {
            ScorerLang::Python => "held[\"history\"] = new_history",
            ScorerLang::Typescript => "held.history = newHistory;",
        };
        assert!(assembly.files.iter().any(|file| file.contents.contains(held)), "{held}");
    }
    // a refused fill has no output, and a step that reads inside it anyway is told what to write
    let source = OUTSIDE.replace(
        "fill.error == null ? \"Ready soon.\" : \"No refills left.\"",
        "fill.output.drug",
    );
    assert!(source.contains("content: fill.output.drug"));
    let failed = run(&source).unwrap_err().to_string();
    assert!(failed.contains("reads inside a value that is null here"), "{failed}");
    assert!(failed.contains("`step.error == null ? step.output.field : ...`"), "{failed}");
}

#[test]
fn a_system_moves_between_states_and_says_what_it_cannot_take() {
    // a graph with more than one state takes a call only where an edge for it leaves the state it is in
    let source = r#"
+(take:edge {count: {type: "number"}})
    -|:extends|->(action);
+(close:edge)
    -|:extends|->(action);
+(shelf:graph
    -|:entry|->(open:vertex)
        -|:take{guard: stock >= take.count} {
            stock: stock - take.count,
            reply: {left: stock - take.count},
            error: "not enough stock",
        }|->(open),
    (open)-|:close {reply: {closed: true}}|->(shut:vertex),
)
    -|:accepts|->(take)
    -|:accepts|->(close);
(store:system{name: "store"} {stock: 5}
    (counter:shelf),
);
(desk:agent {input: {count: 3, close: false}, output: run.output});
(desk)-|:control|->(run:task{name: "run"} {input: desk.input, output: grab.output})
    -|:calls|->(grab:tool{name: "take", system: store} {
        input: {count: run.input.count},
    })
        -|:control{guard: run.input.close}|->(lock:tool{name: "close", system: store} {
            input: {},
        });
"#;
    let model = lower(source).unwrap();
    let python = "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details({'count': count, 'close': close}) for count, close in [(3, False), (3, False), (2, True), (1, False)]]))";
    let typescript = "import {runDetails} from './agents/desk/agent.mts'; console.log(JSON.stringify([[3, false], [3, false], [2, true], [1, false]].map(([count, close]) => runDetails({count, close}))));";
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", python),
        (ScorerLang::Typescript, "node", "check.mts", typescript),
    ] {
        let runs = execute_generated(&model, lang, program, file, runner);
        let took: Vec<Value> = (runs.as_array().unwrap().iter())
            .map(|run| {
                let spans = run["spans"].as_array().unwrap();
                let take = spans.iter().find(|span| span["name"] == "take").unwrap();
                json!([
                    take["output"],
                    take["error"],
                    spans.iter().any(|span| span["name"] == "close")
                ])
            })
            .collect();
        assert_eq!(
            took,
            [
                json!([{"left": 2}, null, false]),
                json!([null, "not enough stock", false]),
                json!([{"left": 0}, null, true]),
                json!([null, "store cannot take this call now", false]),
            ],
            "{lang:?}"
        );
    }

    // what is wrong with a system is said where it is written
    let said = |source: &str| match Bundle.compile_module(source, false) {
        Err(errors) => errors.iter().map(|error| error.what.clone()).collect::<Vec<_>>().join("\n"),
        Ok(_) => lower(source).err().unwrap_or_default(),
    };
    let shape = |edge: &str, held: &str, tool: &str| {
        format!(
            "+(look:edge {{key: {{type: \"string\"}}}})\n    -|:extends|->(action);\n+(desk_graph:graph\n    -|:entry|->(open:vertex)\n        -|:look{edge}|->(open),\n)\n    -|:accepts|->(look);\n(ledger:system {{{held}}}\n    (counter:desk_graph),\n);\n(notes:vars {{held: 1}});\n(desk:agent {{input: {{key: \"a\"}}, output: run.output}});\n(desk)-|:control|->(run:task {{input: desk.input, output: look_up.output}})\n    -|:calls|->(look_up:tool{tool});"
        )
    };
    let reply = " {reply: held[look.key]}";
    let sound = "{name: \"look\", system: ledger} {input: {key: run.input.key}}";
    assert_eq!(said(&shape(reply, "held: {a: 1}", sound)), "");
    for (edge, held, tool, why) in [
        (
            reply,
            "held: {a: 1}",
            "{name: \"look\", system: ledger} {input: {key: run.input.key}, output: 1}",
            "`ledger` answers this step, so it states no `output`",
        ),
        (
            reply,
            "held: {a: 1}",
            "{name: \"find\", system: ledger} {input: {key: run.input.key}}",
            "no graph of `ledger` accepts `find`, so nothing answers this step",
        ),
        (
            reply,
            "held: {a: 1}",
            "{name: \"look\", system: notes} {input: {key: run.input.key}, output: 1}",
            "is a `system` vertex",
        ),
        (
            " {reply: held[look.key], count: 2}",
            "held: {a: 1}",
            sound,
            "states `reply`, `error` and what it changes of what `ledger` holds",
        ),
        (
            " {reply: 1, notes[look.key].seen: true}",
            "held: {a: 1}",
            sound,
            "a change is made to something `ledger` holds",
        ),
        (
            reply,
            "held: {a: range(1, 9)}",
            sound,
            "written out in full, with nothing read or drawn",
        ),
        (
            reply,
            "held: {a: 1}",
            "{name: \"look\", system: ledger} {input: {key: run.input.key}, metadata: {seen: ledger.held}}",
            "a step reads only the state of one of its timing graphs",
        ),
    ] {
        let told = said(&shape(edge, held, tool));
        assert!(told.contains(why), "{why}\n{told}");
    }
    // a change is written on an edge that accepts a call, and nowhere else
    let told = said(
        "(desk:agent {input: {key: \"a\"}, output: run.output});\n(desk)-|:control|->(run:task {input: desk.input, output: 1, desk.input[desk.input.key].seen: true});",
    );
    assert!(
        told.contains("only an edge that accepts a call changes what is held"),
        "{told}"
    );
}

const RETURNED: &str = r#"
+(user_act:edge {role: {type: "string", default: "user"}, content: {type: "string"}})
    -|:extends|->(action);
+(ask:edge)-|:extends|->(user_act);
+(bye:edge)-|:extends|->(user_act);
+(agent_act:edge {role: {type: "string", default: "assistant"}, content: {type: "string"}})
    -|:extends|->(action);
+(answer:edge)-|:extends|->(agent_act);

+(customer:graph
    -|:entry|->(opening:vertex)
        -|:ask {content: "Is the 9:14 running?"}|->(waiting:vertex)
            -|:answer|->(heard:vertex)
                =|:exclusive|=>[
                    -|:ask{weight: 1} {content: "And now?"}|->(waiting),
                    -|:bye{weight: 2} {content: "Thanks."}|->(done:vertex),
                ],
    (done)-|:exit|->,
)
    -|:emits|->(user_act)
    -|:accepts|->(agent_act);

+(assistant:graph
    -|:entry|->(idle:vertex)
        -|:ask|->(look:tool{name: "lookup_departure"} {input: {train: "9:14"}, output: {status: "on time"}})
            -|:answer {content: format("It is {}.", look.output.status)}|->(answered:vertex)
                -|:bye|->(closed:vertex)
                    -|:exit|->,
    (answered)-|:ask|->(look),
)
    -|:emits|->(agent_act)
    -|:accepts|->(user_act);

(bot:agent {input: talk.opened, output: conversation.output});
(bot)-|:control|->(conversation:task{name: "conv"} {input: bot.input, output: talk.closed})
    -|:calls|->(talk:composition {
        opened: context.actions[0].content,
        closed: context.actions[len(context.actions) - 1].content,
    }
        (caller:customer),
        (desk:assistant),
    );
"#;

#[test]
fn a_conversation_that_comes_back_is_a_loop_in_data_and_code() {
    let model = lower(RETURNED).unwrap();
    let batch = data::generate(
        model.clone(),
        16,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        3,
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    let mut traces: Vec<Vec<Value>> = Vec::new();
    for event in &batch.events {
        if event.span_parents.is_empty() {
            traces.push(Vec::new());
        }
        let span = json!([event.name, json(&event.input), json(&event.output)]);
        traces.last_mut().unwrap().push(span);
    }
    // the customer asks once and may ask again, and each ask is looked up before it is answered
    let rounds = |trace: &[Value]| {
        assert_eq!(
            (&trace[0][0], &trace[0][1], &trace[0][2]),
            (&json!("conv"), &json!("Is the 9:14 running?"), &json!("Thanks."))
        );
        assert!(
            trace.len() > 1 && trace[1..].iter().all(|span| span[0] == "lookup_departure"),
            "{trace:?}"
        );
        trace.len() - 1
    };
    let asked: std::collections::BTreeSet<usize> = traces.iter().map(|trace| rounds(trace)).collect();
    assert!(asked.contains(&1) && asked.len() > 1, "{asked:?}");
    // the runs draw from a seeded source, so the rounds they take are the same wherever the test runs
    let python = "from agents.bot.agent import run_details\nimport json, random\ndraw = random.Random(7).random\nprint(json.dumps([run_details(random_source=draw) for _ in range(16)]))";
    let typescript = "import {runDetails} from './agents/bot/agent.mts'; let state = 7; const draw = () => (state = (state * 48271) % 2147483647) / 2147483647; console.log(JSON.stringify([...Array(16).keys()].map(() => runDetails(undefined, draw))));";
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", python),
        (ScorerLang::Typescript, "node", "check.mts", typescript),
    ] {
        let runs = execute_generated(&model, lang, program, file, runner);
        let asked: std::collections::BTreeSet<usize> = (runs.as_array().unwrap().iter())
            .map(|run| {
                let spans: Vec<Value> = (run["spans"].as_array().unwrap().iter())
                    .map(|span| json!([span["name"], span["input"], span["output"]]))
                    .collect();
                assert_eq!(run["output"], "Thanks.");
                rounds(&spans)
            })
            .collect();
        assert!(asked.contains(&1) && asked.len() > 1, "{asked:?}");
        // the members come back to one place, so the agent takes rounds from there and holds no state
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        let agent = (assembly.files.iter())
            .find(|file| file.name.contains("/bot/agent.") && !file.name.contains("types"))
            .map(|file| file.contents.clone())
            .unwrap();
        let round = if lang == ScorerLang::Python {
            "again = True"
        } else {
            "again = true;"
        };
        assert!(agent.contains(round), "{agent}");
        for state in ["\"waiting\"", "\"heard\"", "\"answered\"", "moving"] {
            assert!(!agent.contains(state), "{state}\n{agent}");
        }
    }
}

#[test]
fn a_composition_agrees_in_data_and_code() {
    let model = lower(CONVERSED).unwrap();
    let seed = 7u64;
    let batch = data::generate(
        model.clone(),
        8,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        seed,
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    // each trace as the name, input and output of its spans in order
    let mut traces: Vec<Vec<Value>> = Vec::new();
    for event in &batch.events {
        if event.span_parents.is_empty() {
            traces.push(Vec::new());
        }
        let span = json!([event.name, json(&event.input), json(&event.output)]);
        traces.last_mut().unwrap().push(span);
    }
    assert_eq!(traces.len(), 8);
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        &format!(
            "from agents.support.agent import run_details\nimport json\nprint(json.dumps([run_details(seed={seed}, trace=trace) for trace in range(8)]))"
        ),
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        &format!(
            "import {{runDetails}} from './agents/support/agent.mts'; console.log(JSON.stringify([...Array(8).keys()].map(trace => runDetails(undefined, Math.random, {seed}, trace))));"
        ),
    );
    for (lang, runs) in [("python", &python), ("typescript", &typescript)] {
        for (index, trace) in traces.iter().enumerate() {
            let spans: Vec<Value> = (runs[index]["spans"].as_array().unwrap().iter())
                .map(|span| json!([span["name"], span["input"], span["output"]]))
                .collect();
            assert_eq!(&spans, trace, "{lang}, trace {index}");
            assert_eq!(runs[index]["output"], trace[0][2], "{lang}, trace {index}");
        }
    }
    // the three customers lead to three conversations, and the eight traces meet each
    let shapes: std::collections::BTreeSet<usize> = traces.iter().map(Vec::len).collect();
    let turns: std::collections::BTreeSet<String> = traces.iter().map(|trace| trace[0][2]["message"].to_string()).collect();
    assert!(shapes.len() >= 2 && turns.len() == 2, "{shapes:?} {turns:?}");
    // the members read as the steps they take in the generated agent, and a reply is handed what was looked up
    let module = |lang: ScorerLang| {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        (assembly.files.iter())
            .find(|file| file.name.contains("/support/agent.") && !file.name.contains("runtime"))
            .map(|file| file.contents.clone())
            .unwrap()
    };
    let (python, typescript) = (module(ScorerLang::Python), module(ScorerLang::Typescript));
    for line in [
        "messages = []",
        "lookup_order_result = lookup_order(context)",
        // the context is the first thing every step takes
        "answering_result = answering(context, lookup_order_result, messages)",
    ] {
        assert!(python.contains(line), "{line}\n{python}");
    }
    assert!(typescript.contains("messages.push({"), "{typescript}");
    for agent in [&python, &typescript] {
        // the members never come back to where they stood, so the agent holds no state and runs no loop
        for state in ["\"opening\"", "\"idle\"", "\"triage\"", "while True", "do {", "moving"] {
            assert!(!agent.contains(state), "{state}\n{agent}");
        }
        // a state is read from the name its result is kept under, not from the span
        assert!(!agent.contains("_child("), "{agent}");
        // nothing reads what a message is called or who said it, so a message is its own fields alone
        assert!(!agent.contains("\"component\"") && !agent.contains("\"kind\""), "{agent}");
    }
    // a graph that reads what a message is called keeps that on each message
    let read = CONVERSED.replace(
        "{input: {value: context.actions}}",
        "{input: {value: context.actions}, metadata: {value: {last: context.actions[len(context.actions) - 1].kind}}}",
    );
    assert_ne!(read, CONVERSED);
    let assembly = code::assemble_agents(&lower(&read).unwrap(), ScorerLang::Python, &CodeTarget::new("local-test")).unwrap();
    let kept = (assembly.files.iter())
        .find(|file| file.name.contains("/support/agent.") && !file.name.contains("runtime"))
        .unwrap();
    assert!(kept.contents.contains("\"kind\": \"ask\""), "{}", kept.contents);
    assert!(kept.contents.contains("\"component\": \"shopper\""), "{}", kept.contents);
}

// The customer holds the day it remembers, and the order record is held by the conversation.
// Where the two differ, the customer's second message disputes the day the assistant gave.
#[test]
fn a_belief_and_the_record_disagree_at_the_same_turn_for_the_same_seed() {
    let model = lower(include_str!("fixtures/delivery_date_dispute.bt")).unwrap();
    let seed = 7u64;
    let batch = data::generate(
        model.clone(),
        8,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        seed,
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    let mut traces: Vec<Vec<Value>> = Vec::new();
    for event in &batch.events {
        if event.span_parents.is_empty() {
            traces.push(Vec::new());
        }
        let span = json!([event.name, json(&event.input), json(&event.output)]);
        traces.last_mut().unwrap().push(span);
    }
    // the messages of a conversation: what its last reply was given, without the system message
    let said = |trace: &[Value]| -> Vec<String> {
        let messages = trace.last().unwrap()[1].as_array().unwrap();
        (messages[1..].iter())
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect()
    };
    let disputed: Vec<usize> = (0..traces.len())
        .filter(|&index| {
            said(&traces[index])
                .iter()
                .any(|message| message.starts_with("The confirmation email said"))
        })
        .collect();
    // of the eight traces of this seed, the sixth is the one where the customer remembers the wrong day
    assert_eq!(
        disputed,
        [5],
        "{:#?}",
        traces.iter().map(|trace| said(trace)).collect::<Vec<_>>()
    );
    for (index, trace) in traces.iter().enumerate() {
        let record = &trace[1][2];
        let messages = said(trace);
        if disputed.contains(&index) {
            // the third action is the customer's second message, and it names the day the order ships
            let dispatch = record["dispatch"].as_str().unwrap();
            assert_eq!(
                messages[2],
                format!("The confirmation email said {dispatch}. I booked that day off work.")
            );
            assert_ne!(record["dispatch"], record["delivery"]);
            assert!(messages[3].contains(record["delivery"].as_str().unwrap()), "{messages:?}");
        } else {
            assert_eq!(messages[2], "That matches what I have.");
        }
    }
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        &format!(
            "from agents.support.agent import run_details\nimport json\nprint(json.dumps([run_details(seed={seed}, trace=trace) for trace in range(8)]))"
        ),
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        &format!(
            "import {{runDetails}} from './agents/support/agent.mts'; console.log(JSON.stringify([...Array(8).keys()].map(trace => runDetails(undefined, Math.random, {seed}, trace))));"
        ),
    );
    for (lang, runs) in [("python", &python), ("typescript", &typescript)] {
        for (index, trace) in traces.iter().enumerate() {
            let spans: Vec<Value> = (runs[index]["spans"].as_array().unwrap().iter())
                .map(|span| json!([span["name"], span["input"], span["output"]]))
                .collect();
            assert_eq!(&spans, trace, "{lang}, trace {index}");
        }
    }
}

// a customer whose opening message is said piece by piece: a speaker that emits what it has to say,
// and the message form the world provider ships, which accepts only the orders that make a message
const SPOKEN: &str = r#"
+(user_act:edge {content: {type: "string"}})-|:extends|->(action);
+(ask:edge)-|:extends|->(user_act);
+(agent_act:edge {content: {type: "string"}})-|:extends|->(action);
+(offer:edge)-|:extends|->(agent_act);
(visit:fact)
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:given{value: {leads: "request", symptom: "The rear tire is flat again."}}),
        -|:control{weight: 1}|->(:given{value: {leads: "reason", symptom: "The chain skips uphill."}}),
    ];
(bike:fact)
    -|:control|->(:given{value: {
        id: "bike", label: "my bike",
        pronouns: {subject: "it", object: "it", possessive_determiner: "its", possessive: "its"},
    }});
(wish:sentence {defaults: {subject: "I", person: "first"}})
    -|:control|->(:part{complement: "to book a repair"})
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:part{modal: "would", verb: "like"}),
        -|:control{weight: 1}|->(:part{verb: "want"}),
    ];
+(rider:graph
    -|:entry|->(silent:vertex)
        =|:exclusive|=>[
            -|:request{guard: visit.value.leads == "request"} {text: wish.text}|->(asked:vertex),
            -|:reason{guard: visit.value.leads == "reason"} {text: visit.value.symptom, about: [bike.value]}|->(explained:vertex),
        ],
    (asked)-|:reason {text: visit.value.symptom, about: [bike.value]}|->(told:vertex)
        -|:detail {
            text: format("I left {} outside, is {} safe there?", reference(context.actions, bike.value, "object"), reference(context.actions, bike.value)),
            about: ["drop"],
        }|->(added:vertex)
            -|:exit|->,
    (explained)-|:request {text: format("{} is why {}", reference(context.actions, bike.value), lower(wish.text))}|->(told),
)
    -|:emits|->(say);
+(customer:graph
    -|:entry|->(opening:vertex)
        -|:calls|->(words:composition {
            text: paragraph(context.actions),
            told: format("{} {} {}", mentioned(context.actions, "bike"), mentioned(context.actions, {id: "drop"}), mentioned(context.actions, "price")),
        }
            (facts:rider),
            (form:message),
        ),
    (opening)-|:ask {content: format("{} {}", words.text, words.told)}|->(waiting:vertex)
        -|:offer|->(done:vertex)
            -|:exit|->,
)
    -|:emits|->(user_act)
    -|:accepts|->(agent_act);
+(assistant:graph
    -|:entry|->(idle:vertex)
        -|:ask|->(answering:llm{name: "compose_reply"} {
            input: context.actions,
            output: {role: "assistant", content: "Tuesday at 9 is open."},
        })
            -|:offer {content: answering.output.content}|->(closed:vertex)
                -|:exit|->,
)
    -|:emits|->(agent_act)
    -|:accepts|->(user_act);
(support:agent {input: talk.opened, output: conversation.output});
(support)-|:control|->(conversation:task{name: "conversation"} {input: support.input, output: talk.closed})
    -|:calls|->(talk:composition {
        opened: context.actions[0].content,
        closed: context.actions[len(context.actions) - 1].content,
    }
        (shopper:customer),
        (desk:assistant),
    );
"#;

#[test]
fn a_message_said_piece_by_piece_agrees_in_data_and_code() {
    let model = lower(SPOKEN).unwrap();
    let seed = 7u64;
    let batch = data::generate(
        model.clone(),
        8,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        seed,
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    // the message each trace opens with, which is the input of its root span
    let opened: Vec<Value> = (batch.events.iter())
        .filter(|event| event.span_parents.is_empty())
        .map(|event| json(&event.input))
        .collect();
    assert_eq!(opened.len(), 8);
    // the request leads or the reason does, and both orders are met
    let texts: Vec<&str> = opened.iter().map(|message| message.as_str().unwrap()).collect();
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("I ") && text.contains("The rear tire is flat again. ")),
        "{texts:?}"
    );
    // nothing is about the bike before the request that leads, so it is named there and is `it` after the reason
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("The chain skips uphill. it is why i ")),
        "{texts:?}"
    );
    for text in &texts {
        assert!(
            text.ends_with("I left it outside, is it safe there? true true false"),
            "{text}"
        );
    }
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        &format!(
            "from agents.support.agent import run_details\nimport json\nprint(json.dumps([run_details(seed={seed}, trace=trace) for trace in range(8)]))"
        ),
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        &format!(
            "import {{runDetails}} from './agents/support/agent.mts'; console.log(JSON.stringify([...Array(8).keys()].map(trace => runDetails(undefined, Math.random, {seed}, trace))));"
        ),
    );
    for (lang, runs) in [("python", &python), ("typescript", &typescript)] {
        for (index, message) in opened.iter().enumerate() {
            assert_eq!(&runs[index]["spans"][0]["input"], message, "{lang}, trace {index}");
        }
    }
    // the message is put together where the customer opens, before the conversation goes on
    let module = |lang: ScorerLang| {
        let assembly = code::assemble_agents(&model, lang, &CodeTarget::new("local-test")).unwrap();
        (assembly.files.iter())
            .find(|file| file.name.contains("/support/agent.") && !file.name.contains("runtime"))
            .map(|file| file.contents.clone())
            .unwrap()
    };
    let python = module(ScorerLang::Python);
    assert!(python.contains("text = join_sentences("), "{python}");
    for state in ["\"silent\"", "\"open\"", "while True"] {
        assert!(!python.contains(state), "{state}\n{python}");
    }
    assert!(!python.contains("_lazy(") && !python.contains("text()"), "{python}");
}

#[test]
fn a_piece_the_message_form_has_no_place_for_is_refused() {
    // a speaker that gives a reason and never asks leaves the message unfinished
    let asks = SPOKEN
        .lines()
        .find(|line| line.starts_with("    (explained)-|:request"))
        .unwrap();
    let source = SPOKEN.replace(asks, "    (explained)-|:exit|->,");
    assert_ne!(source, SPOKEN);
    let errors = compile_module_with_provider(
        Source {
            name: "agent.bt",
            text: &source,
        },
        &SELECTED.schema(),
        false,
    )
    .unwrap_err();
    let what: Vec<&str> = errors.iter().map(|diag| diag.what.as_str()).collect();
    assert_eq!(
        what,
        [
            "the composition can stop with `facts` at `explained` and `form` at `grounded`, where no member can move and `form` is not at an exit"
        ]
    );
}

// a graph is a step wherever a vertex is: a check is two steps, a review holds two checks and a
// graph that rules on them, and the agent runs two reviews
const NESTED: &str = r#"
(load:fact)
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:given{value: 6}),
        -|:control{weight: 1}|->(:given{value: 2}),
    ];
+(check:graph
    -|:entry|->(fetch:tool{name: "fetch"} {input: request.input, output: {n: load.value}})
        -|:control|->(judge:llm{name: "judge"} {input: fetch.output, output: {role: "assistant", content: "ok"}})
            -|:exit|->,
);
+(review:graph
    -|:entry|->(work:task{name: "review"} {input: request.input, output: (verdict).(ruling).output})
        -|:calls|->(first:check)
            -|:control|->(second:check)
                -|:control|->(verdict:graph
                    -|:entry|->(weigh:vertex)
                        =|:exclusive|=>[
                            -|hard:control{guard: (first).(fetch).output.n > 4}|->(strict:tool{name: "strict"} {
                                input: (first).(fetch).output.n,
                                output: "strict",
                            }),
                            -|soft:control{guard: (first).(fetch).output.n <= 4}|->(lenient:tool{name: "lenient"} {
                                input: (first).(fetch).output.n,
                                output: "lenient",
                            }),
                        ]
                            [|hard|, |soft|]=|:discriminator{observe: "result"}|=>(ruling:llm{name: "ruling"} {
                                input: (second).(judge).output,
                                output: "ruled",
                            })
                                -|:exit|->,
                ),
    (work)-|:exit|->,
);
(desk:agent {input: "hi", output: request.output});
(desk)-|:control|->(request:task{name: "request"} {input: desk.input, output: closing.output})
    -|:calls|->(early:review)
        -|:control|->(late:review)
            -|:control|->(closing:llm{name: "closing"} {
                input: [(early).(work).output, (late).(work).output],
                output: "closed",
            });
"#;

#[test]
fn a_graph_is_a_step_and_its_steps_run_where_it_stands() {
    let model = lower(NESTED).unwrap();
    let seed = 3u64;
    let batch = data::generate(
        model.clone(),
        4,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        seed,
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    let mut traces: Vec<Vec<Value>> = Vec::new();
    for event in &batch.events {
        if event.span_parents.is_empty() {
            traces.push(Vec::new());
        }
        let span = json!([event.name, json(&event.input), json(&event.output)]);
        traces.last_mut().unwrap().push(span);
    }
    let mut rulings = std::collections::BTreeSet::new();
    for trace in &traces {
        let names: Vec<&str> = trace.iter().map(|span| span[0].as_str().unwrap()).collect();
        let ruled = names[6];
        rulings.insert(ruled.to_owned());
        // no span stands for a graph: each review is its task with two checks and a ruling under it
        let review = ["review", "fetch", "judge", "fetch", "judge", ruled, "ruling"];
        assert_eq!(names, [&["request"][..], &review, &review, &["closing"]].concat());
        // the ruling is given what the second check of its own review judged
        assert_eq!(trace[7][1], json!({"role": "assistant", "content": "ok"}));
        assert_eq!(trace[15][1], json!(["ruled", "ruled"]));
    }
    // both ways through the innermost graph are taken
    assert_eq!(rulings.len(), 2, "{rulings:?}");
    let reviews: Vec<usize> = (batch.events.iter().enumerate())
        .filter(|(_, event)| event.name == "review")
        .map(|(index, _)| index)
        .collect();
    for pair in reviews.chunks(2) {
        // what a review holds is under its task, and the second review follows the first beside it
        assert_eq!(
            &*batch.events[pair[0] + 1].span_parents,
            [batch.events[pair[0]].span_id.clone()]
        );
        assert_eq!(
            &*batch.events[pair[0] + 6].span_parents,
            [batch.events[pair[0]].span_id.clone()]
        );
        assert_eq!(batch.events[pair[1]].span_parents, batch.events[pair[0]].span_parents);
    }
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        &format!(
            "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details(seed={seed}, trace=trace) for trace in range(4)]))"
        ),
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        &format!(
            "import {{runDetails}} from './agents/desk/agent.mts'; console.log(JSON.stringify([...Array(4).keys()].map(trace => runDetails(undefined, Math.random, {seed}, trace))));"
        ),
    );
    for (lang, runs) in [("python", &python), ("typescript", &typescript)] {
        for (index, trace) in traces.iter().enumerate() {
            let spans: Vec<Value> = (runs[index]["spans"].as_array().unwrap().iter())
                .map(|span| json!([span["name"], span["input"], span["output"]]))
                .collect();
            assert_eq!(&spans, trace, "{lang}, trace {index}");
        }
    }
}

// a conversation whose assistant holds its rules, and whose second reply reads a step that ran
// inside the graph an earlier state called
const RECALLED: &str = r#"
+(user_act:edge {role: {type: "string", default: "user"}, content: {type: "string"}})-|:extends|->(action);
+(ask:edge)-|:extends|->(user_act);
+(accept:edge)-|:extends|->(user_act);
+(agent_act:edge {role: {type: "string", default: "assistant"}, content: {type: "string"}})-|:extends|->(action);
+(answer:edge)-|:extends|->(agent_act);
+(wrap_up:edge)-|:extends|->(agent_act);
+(customer:graph
    -|:entry|->(opening:vertex)
        -|:ask {content: "Can I return it?"}|->(waiting:vertex)
            -|:answer|->(heard:vertex)
                -|:accept {content: "Thanks."}|->(leaving:vertex)
                    -|:wrap_up|->(done:vertex)
                        -|:exit|->,
)
    -|:emits|->(user_act)
    -|:accepts|->(agent_act);
+(evidence:graph
    -|:entry|->(history:tool{name: "list_orders"} {input: {order: order.attributes.id}, output: {days: order.attributes.days}})
        -|:control|->(ruling:llm{name: "rule"} {
            input: [{role: "system", content: rules.text}, {role: "user", content: json(history.output)}],
            output: {role: "assistant", content: "It can be returned."},
        })
            -|:exit|->,
);
+(assistant:graph
    (rules:list)
        -|:control|->(:policy{subject: "an order", modal: "can", verb: "be", complement: "returned within 30 days"})
        -|:control|->(:policy{subject: "refunds", number: "plural", verb: "return", complement: "to the original card"}),
    -|:entry|->(idle:vertex)
        -|:ask|->(checking:task{name: "check_return"} {
            input: context.actions[0].content,
            output: (probe).(ruling).output.content,
        })
            -|:calls|->(probe:evidence),
    (checking)-|:answer {content: checking.output}|->(answered:vertex)
        -|:accept|->(closing:llm{name: "close"} {
            input: [{role: "system", content: rules.text}, ...context.actions],
            output: {
                role: "assistant",
                content: format("You bought it {} days ago. {}", (probe).(history).output.days, rules.items[1]),
            },
        })
            -|:wrap_up {content: closing.output.content}|->(closed:vertex)
                -|:exit|->,
)
    -|:emits|->(agent_act)
    -|:accepts|->(user_act);
(returns:agent {input: "hi", output: conversation.output});
(returns)-|:control|->(conversation:task{name: "conversation"} {input: returns.input, output: talk.closed})
    -|:calls|->(talk:composition {closed: context.actions[len(context.actions) - 1].content}
        (order:entity)
            =|:exclusive|=>[
                -|:control{weight: 1}|->(:given{value: {id: "A1", days: 12}}),
                -|:control{weight: 1}|->(:given{value: {id: "B2", days: 25}}),
            ],
        (shopper:customer),
        (desk:assistant),
    );
"#;

#[test]
fn a_state_reads_what_its_member_holds_and_what_ran_inside_an_earlier_state() {
    let model = lower(RECALLED).unwrap();
    let seed = 5u64;
    let batch = data::generate(
        model.clone(),
        4,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        seed,
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    let mut traces: Vec<Vec<Value>> = Vec::new();
    for event in &batch.events {
        if event.span_parents.is_empty() {
            traces.push(Vec::new());
        }
        let span = json!([event.name, json(&event.input), json(&event.output)]);
        traces.last_mut().unwrap().push(span);
    }
    let mut days = std::collections::BTreeSet::new();
    for trace in &traces {
        let names: Vec<&str> = trace.iter().map(|span| span[0].as_str().unwrap()).collect();
        assert_eq!(names, ["conversation", "check_return", "list_orders", "rule", "close"]);
        // the last reply quotes the lookup that ran under the first, and a rule the assistant holds
        let bought = trace[2][2]["days"].as_i64().unwrap();
        days.insert(bought);
        assert_eq!(
            trace[4][2]["content"],
            format!("You bought it {bought} days ago. Refunds return to the original card.")
        );
        // both model calls are given the same rules
        assert_eq!(trace[3][1][0]["content"], trace[4][1][0]["content"]);
    }
    assert_eq!(days.len(), 2, "{days:?}");
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        &format!(
            "from agents.returns.agent import run_details\nimport json\nprint(json.dumps([run_details(seed={seed}, trace=trace) for trace in range(4)]))"
        ),
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        &format!(
            "import {{runDetails}} from './agents/returns/agent.mts'; console.log(JSON.stringify([...Array(4).keys()].map(trace => runDetails(undefined, Math.random, {seed}, trace))));"
        ),
    );
    for (lang, runs) in [("python", &python), ("typescript", &typescript)] {
        for (index, trace) in traces.iter().enumerate() {
            let spans: Vec<Value> = (runs[index]["spans"].as_array().unwrap().iter())
                .map(|span| json!([span["name"], span["input"], span["output"]]))
                .collect();
            assert_eq!(&spans, trace, "{lang}, trace {index}");
        }
    }
}

// the spans of each trace as data generation makes them, checked against what the generated agents emit
fn agrees(source: &str, agent: &str, traces: usize, seed: Option<u64>) -> (Vec<Vec<Value>>, String) {
    let model = lower(source).unwrap();
    let batch = data::generate(
        model.clone(),
        traces,
        Duration::from_secs(3600),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(7200),
        seed.unwrap_or(1),
    )
    .unwrap();
    let json = |value: &Option<data::Value>| value.as_ref().map_or(Value::Null, |value| value.project(&()).unwrap());
    let mut made: Vec<Vec<Value>> = Vec::new();
    for event in &batch.events {
        if event.span_parents.is_empty() {
            made.push(Vec::new());
        }
        let span = json!([event.name, json(&event.input), json(&event.output)]);
        made.last_mut().unwrap().push(span);
    }
    // an agent with nothing drawn beside it takes no seed
    let (python, typescript) = match seed {
        Some(seed) => (
            format!("run_details(seed={seed}, trace=trace)"),
            format!("runDetails(undefined, Math.random, {seed}, trace)"),
        ),
        None => ("run_details()".to_owned(), "runDetails()".to_owned()),
    };
    let python = execute_generated(
        &model,
        ScorerLang::Python,
        "python3",
        "check.py",
        &format!(
            "from agents.{agent}.agent import run_details\nimport json\nprint(json.dumps([{python} for trace in range({traces})]))"
        ),
    );
    let typescript = execute_generated(
        &model,
        ScorerLang::Typescript,
        "node",
        "check.mts",
        &format!(
            "import {{runDetails}} from './agents/{agent}/agent.mts'; console.log(JSON.stringify([...Array({traces}).keys()].map(trace => {typescript})));"
        ),
    );
    for (lang, runs) in [("python", &python), ("typescript", &typescript)] {
        for (index, trace) in made.iter().enumerate() {
            let spans: Vec<Value> = (runs[index]["spans"].as_array().unwrap().iter())
                .map(|span| json!([span["name"], span["input"], span["output"]]))
                .collect();
            assert_eq!(&spans, trace, "{lang}, trace {index}");
        }
    }
    let assembly = code::assemble_agents(&model, ScorerLang::Python, &CodeTarget::new("local-test")).unwrap();
    let written = workflow(&assembly, agent);
    (made, written)
}

fn named_spans(trace: &[Value]) -> Vec<&str> {
    trace.iter().map(|span| span[0].as_str().unwrap()).collect()
}

#[test]
fn an_agent_enters_a_graph_at_its_first_step() {
    let source = r#"
+(reviewer:graph
    -|:entry|->(work:task{name: "review"} {input: bot.input, output: draft.output.content})
        -|:calls|->(draft:llm{name: "draft"} {
            input: [{role: "user", content: "hi"}],
            output: {role: "assistant", content: "fine"},
        }),
    (work)-|:exit|->,
);

(bot:agent {input: "x", output: (pass).(work).output});
(bot)-|:control|->(pass:reviewer);
(drafts:dataset {description: "drafts", cases: [(captured)]});
(captured:case {source: (pass).(draft), tags: ["captured"]});
"#;
    // the graph emits nothing, so its task is the root span, and a case may take a step inside it
    let (traces, written) = agrees(source, "bot", 2, None);
    for trace in &traces {
        assert_eq!(named_spans(trace), ["review", "draft"]);
        assert_eq!(trace[0][2], "fine");
    }
    assert!(written.contains(r#"root = context.trace("review", "task")"#), "{written}");
    // the first step of such a graph is the whole run
    let after = source.replace(
        "(bot)-|:control|->(pass:reviewer);",
        r#"(bot)-|:control|->(pass:reviewer)
    -|:control|->(late:tool{name: "late"} {input: 1, output: 2});"#,
    );
    let error = lower(&after).unwrap_err();
    assert!(error.contains("nothing follows `pass`"), "{error}");
}

#[test]
fn a_graph_holds_values_its_steps_read() {
    let source = r#"
(notes:list)
    -|:control|->(:statement{subject: "the retry", verb: "run", complement: "outside the transaction"});
+(critique:graph
    (brief:vars {lens: "security", note: notes.text, about: draft.output.content}),
    -|:entry|->(draft:llm{name: "draft"} {
        input: [{role: "user", content: brief.note}],
        output: {role: "assistant", content: brief.lens},
    })
        -|:control|->(verify:tool{name: "verify"} {input: {lens: brief.lens, about: brief.about}, output: true})
            -|:exit|->,
);
(bot:agent {input: "x", output: work.output});
(bot)-|:control|->(work:task{name: "work"} {input: bot.input, output: (pass).(brief).lens})
    -|:calls|->(pass:critique);
"#;
    // the brief takes no step: its fields are read by the steps of the graph, and from outside through the instance
    let (traces, _) = agrees(source, "bot", 2, None);
    for trace in &traces {
        assert_eq!(named_spans(trace), ["work", "draft", "verify"]);
        assert_eq!(trace[0][2], "security");
        assert_eq!(trace[1][1][0]["content"], "The retry runs outside the transaction.");
        assert_eq!(trace[2][1], json!({"lens": "security", "about": "security"}));
    }
}

#[test]
fn an_each_split_runs_over_a_list_beside_the_agent() {
    let source = r#"
(knowledge:list)
    -|:control|->(:statement{subject: "an area outage", verb: "clear", complement: "without a visit"})
    -|:control|->(:statement{subject: "a router", modal: "should", verb: "be", complement: "restarted"});

(bot:agent {input: "x", output: work.output});
(bot)-|:control|->(work:task{name: "work"} {input: bot.input, output: summary.output})
    =|:each{items: knowledge.items}|=>[
        -|read:calls|->(look:tool{name: "look"} {input: context.item, output: len(context.item)}),
    ]
        [|read|]=|:reduce{observe: "result", initial: [], combine: [...context.accumulator, context.arrival.value]}|=>(summary:task{name: "sum"} {
            input: context.accumulator,
            output: len(context.accumulator),
        });
"#;
    let (traces, _) = agrees(source, "bot", 2, None);
    for trace in &traces {
        assert_eq!(named_spans(trace), ["work", "look", "look", "sum"]);
        assert_eq!(trace[1][1], "An area outage clears without a visit.");
        assert_eq!(trace[0][2], 2);
    }
}

#[test]
fn steps_follow_a_task_that_holds_rounds_and_a_fold() {
    // what runs inside a task comes before what follows it, wherever the shape writes each
    let source = r#"
(bot:agent {input: "x", output: root.output});
(bot)-|:control|->(root:task{name: "root"} {input: bot.input, output: after.output})
    -|:calls|->(work:task{name: "work"} {input: bot.input, output: summary.output})
        =|:each{items: 0..2}|=>[
            -|read:calls|->(look:tool{name: "look"} {input: context.item, output: context.item}),
        ]
            [|read|]=|:reduce{observe: "result", initial: [], combine: [...context.accumulator, context.arrival.value]}|=>(summary:task{name: "sum"} {
                input: context.accumulator,
                output: len(context.accumulator),
            });
(work)-|:control|->(after:tool{name: "post"} {input: work.output, output: "done"});
"#;
    let (traces, _) = agrees(source, "bot", 1, None);
    assert_eq!(
        named_spans(&traces[0]),
        ["root", "work", "look", "look", "look", "sum", "post"]
    );
    // a second split leaves the step a fold leads to
    let source = r#"
(bot:agent {input: "x", output: root.output});
(bot)-|:control|->(root:task{name: "root"} {input: bot.input, output: summary.output})
    =|:each{items: 0..2}|=>[
        -|read:calls|->(look:tool{name: "look"} {input: context.item, output: context.item}),
    ]
        [|read|]=|:reduce{observe: "result", initial: [], combine: [...context.accumulator, context.arrival.value]}|=>(summary:task{name: "sum"} {
            input: context.accumulator,
            output: len(context.accumulator),
        });
(summary)
    =|:exclusive|=>[
        -|:control{guard: summary.output > 2}|->(many:tool{name: "many"} {input: summary.output, output: "many"}),
        -|:control{guard: summary.output <= 2}|->(few:tool{name: "few"} {input: summary.output, output: "few"}),
    ];
"#;
    let (traces, _) = agrees(source, "bot", 1, None);
    assert_eq!(named_spans(&traces[0]), ["root", "look", "look", "look", "sum", "many"]);
}

#[test]
fn a_state_reads_the_earlier_times_another_state_ran() {
    let source = r#"
+(user_act:edge {role: {type: "string", default: "user"}, content: {type: "string"}})
    -|:extends|->(action);
+(ask:edge)-|:extends|->(user_act);
+(agent_act:edge {role: {type: "string", default: "assistant"}, content: {type: "string"}})
    -|:extends|->(action);
+(answer:edge)-|:extends|->(agent_act);

+(customer:graph
    -|:entry|->(opening:vertex)
        -|:ask {content: "is the 9:14 running"}|->(waiting:vertex)
            -|:answer|->(again:vertex)
                -|:ask {content: "still running?"}|->(waiting2:vertex)
                    -|:answer|->(done:vertex)
                        -|:exit|->,
)
    -|:emits|->(user_act)
    -|:accepts|->(agent_act);

+(lookup:vertex{name: {default: "lookup_departure"}} {
    input: {value: {train: "9:14"}},
    output: {value: {status: len(context.history.notice) == 0 ? "scheduled" : context.history.notice[len(context.history.notice) - 1].output.status}},
})
    -|:extends|->(tool);

+(assistant:graph
    -|:entry|->(idle:vertex)
        -|:ask|->(first:lookup)
            -|:answer {content: format("It is {}.", first.output.status)}|->(answered:vertex)
                -|:ask|->(notice:tool{name: "dispatch_update"} {input: {train: "9:14"}, output: {status: "cancelled"}})
                    -|:control|->(second:lookup)
                        -|:answer {content: format("It is now {}.", second.output.status)}|->(closed:vertex)
                            -|:exit|->,
)
    -|:emits|->(agent_act)
    -|:accepts|->(user_act);

(bot:agent {input: talk.opened, output: conversation.output});
(bot)-|:control|->(conversation:task{name: "conv"} {input: bot.input, output: talk.closed})
    -|:calls|->(talk:composition {
        opened: context.actions[0].content,
        closed: context.actions[len(context.actions) - 1].content,
    }
        (caller:customer),
        (desk:assistant),
    );
"#;
    // the first lookup runs before any update and the second after one, and each reads the updates so far
    let (traces, _) = agrees(source, "bot", 2, None);
    for trace in &traces {
        assert_eq!(
            named_spans(trace),
            ["conv", "lookup_departure", "dispatch_update", "lookup_departure"]
        );
        assert_eq!(trace[1][2], json!({"status": "scheduled"}));
        assert_eq!(trace[3][2], json!({"status": "cancelled"}));
        assert_eq!(trace[0][2], "It is now cancelled.");
    }
}

#[test]
fn a_definition_is_one_function_however_many_instances_run() {
    let source = r#"
(topic:fact)
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:given{value: "billing"}),
        -|:control{weight: 1}|->(:given{value: "outage"}),
    ];

+(critique:graph
    -|:entry|->(draft:llm{name: "draft"} {
        input: [{role: "user", content: brief.lens}],
        output: {role: "assistant", content: format("{} is fine for {}", brief.lens, topic.value)},
    })
        -|:control|->(verify:tool{name: "verify"} {input: draft.output.content, output: len(draft.output.content) > 3})
            -|:exit|->,
);

(bot:agent {input: "x", output: root.output});
(bot)-|:control|->(root:task{name: "root"} {input: bot.input, output: [(a).(pass).(draft).output.content, (b).(pass).(verify).output]})
    -|:calls|->(a:graph
        -|:entry|->(brief:vars {lens: "security"})
            -|:control|->(pass:critique)
                -|:exit|->,
    )
        -|:control|->(b:graph
            -|:entry|->(brief:vars {lens: "style"})
                -|:control|->(pass:critique)
                    -|:exit|->,
        );
"#;
    let (traces, written) = agrees(source, "bot", 3, Some(3));
    for trace in &traces {
        assert_eq!(named_spans(trace), ["root", "draft", "verify", "draft", "verify"]);
    }
    // each step of the definition is written once, and takes the constant its instance reads beside it
    assert_eq!(written.matches("\ndef draft").count(), 1, "{written}");
    assert_eq!(written.matches("\ndef verify").count(), 1, "{written}");
    assert!(written.contains("brief_lens: str"), "{written}");
    assert!(written.contains(r#"draft(context, topic_value, "security")"#), "{written}");
    assert!(written.contains(r#"draft(context, topic_value, "style")"#), "{written}");
}

#[test]
fn a_definition_takes_the_sentence_each_instance_is_handed() {
    let source = r#"
(notes:list)
    -|:control|->(security_note:statement{subject: "the branch", verb: "compare", complement: "signatures"})
    -|:control|->(style_note:statement{subject: "two call sites", number: "plural", verb: "use", complement: "old names"});

+(critique:graph
    -|:entry|->(work:task{name: "review"} {input: brief.lens, output: draft.output.content})
        -|:calls|->(draft:llm{name: "draft"} {
            input: [{role: "user", content: "Review this for ${brief.lens} problems."}],
            output: {role: "assistant", content: brief.note},
        }),
    (work)-|:exit|->,
);

(bot:agent {input: "x", output: root.output});
(bot)-|:control|->(root:task{name: "root"} {input: bot.input, output: [(a).(pass).(work).output, (b).(pass).(work).output]})
    -|:calls|->(a:graph
        -|:entry|->(brief:vars {lens: "security", note: security_note.text})
            -|:control|->(pass:critique)
                -|:exit|->,
    )
        -|:control|->(b:graph
            -|:entry|->(brief:vars {lens: "style", note: style_note.text})
                -|:control|->(pass:critique)
                    -|:exit|->,
        );
"#;
    let (traces, written) = agrees(source, "bot", 2, None);
    for trace in &traces {
        assert_eq!(named_spans(trace), ["root", "review", "draft", "review", "draft"]);
        assert_eq!(
            trace[0][2],
            json!(["The branch compares signatures.", "Two call sites use old names."])
        );
    }
    // the sentence is realized inside the step, so the one function takes what the sentence is made of
    assert_eq!(written.matches("\ndef draft").count(), 1, "{written}");
    assert_eq!(written.matches("\ndef work").count(), 1, "{written}");
    assert!(written.contains("brief_note: dict"), "{written}");
    assert!(
        written.contains(r#"english("realize", [brief_note], context.random)"#),
        "{written}"
    );
    assert!(written.contains(r#"f"Review this for {brief_lens} problems.""#), "{written}");
    // each sentence is written once above the functions, under the name of the vertex that states it
    assert_eq!(written.matches("\nSECURITY_NOTE = {").count(), 1, "{written}");
    assert_eq!(written.matches("\nSTYLE_NOTE = {").count(), 1, "{written}");
    assert!(written.contains(r#""security", SECURITY_NOTE)"#), "{written}");
    assert!(written.contains(r#""style", STYLE_NOTE)"#), "{written}");
    // each result is kept under the name of the graph its instance stands in
    assert!(written.contains("a_work_result = work("), "{written}");
    assert!(written.contains("b_work_result = work("), "{written}");
    assert!(!written.contains("span_2"), "{written}");
}

#[test]
fn a_definition_takes_what_each_instance_sets_as_a_property() {
    let source = r#"
+(critique:graph{lens: {type: "string", required: true}}
    -|:entry|->(draft:llm{name: "draft"} {
        input: [{role: "user", content: "Review this for ${context.lens} problems."}],
        output: {role: "assistant", content: format("{} is fine", context.lens)},
    })
        -|:exit|->,
)
    -|:provides{lens: {type: "string", value: self.props.lens}}|->(context);

(bot:agent {input: "x", output: root.output});
(bot)-|:control|->(root:task{name: "root"} {input: bot.input, output: [(a).(draft).output.content, (b).(draft).output.content]})
    -|:calls|->(a:critique{lens: "security"})
        -|:control|->(b:critique{lens: "style"});
"#;
    let (traces, written) = agrees(source, "bot", 2, None);
    for trace in &traces {
        assert_eq!(named_spans(trace), ["root", "draft", "draft"]);
        assert_eq!(trace[0][2], json!(["security is fine", "style is fine"]));
    }
    // the property is a parameter of the one function, under the key the definition reads it by
    assert_eq!(written.matches("\ndef draft").count(), 1, "{written}");
    assert!(written.contains("lens: str"), "{written}");
    assert!(written.contains(r#"draft(context, "security")"#), "{written}");
    assert!(written.contains(r#"draft(context, "style")"#), "{written}");
}

#[test]
fn a_population_agrees_in_data_and_code() {
    // a member keeps a name, an id and a plan, and whoever draws that member again finds them the same
    let source = r#"(chat:series{turns: 2});
(customer:population{size: 40, skew: 1.2, per: chat.number})
    -|:control|->(:given{value: person()})
    -|:control|->(:given{value: {
        id: format("cus_{}", alphanum(14)),
        token: hex(8),
        key: uuid(),
        seats: range(1, 40),
        spend: decimal(range(10.0, 900.0), 2),
        trial: chance(0.3),
        region: choice("emea", "amer", "apac"),
        tier: weighted(["gold", 1], ["silver", 3]),
        employer: company(),
    }})
    =|:exclusive|=>[
        -|:control{weight: 6}|->(:given{value: {plan: "free"}}),
        -|:control{weight: 3}|->(:given{value: {plan: "pro"}}),
    ];
(history:entity{per: customer.number})
    -|:control|->(:given{value: {orders: range(1, 12)}});
(desk:agent {input: "hi", output: t.output});
(desk)-|:control|->(t:task{name: "turn"} {
    input: desk.input,
    output: {member: customer.number, customer: customer.attributes, history: history.attributes},
});
"#;
    let (traces, _) = agrees(source, "desk", 40, Some(5));
    let outputs: Vec<&Value> = traces.iter().map(|trace| &trace[0][2]).collect();
    let mut members = std::collections::BTreeMap::new();
    for (index, output) in outputs.iter().enumerate() {
        // both turns of a conversation are with one customer
        assert_eq!(output["member"], outputs[index - index % 2]["member"]);
        // a member drawn again is who they were, with the history they had
        let known = members.entry(output["member"].as_u64().unwrap()).or_insert(*output);
        assert_eq!(known, output);
        let customer = &output["customer"];
        let name = customer["name"].as_str().unwrap();
        assert_eq!(
            name,
            format!(
                "{} {}",
                customer["first"].as_str().unwrap(),
                customer["last"].as_str().unwrap()
            )
        );
        let email = customer["email"].as_str().unwrap();
        assert!(email.starts_with(&name.to_lowercase().replace(' ', ".")), "{email}");
        assert!(email.ends_with(".example"), "{email}");
        assert_eq!(customer["id"].as_str().unwrap().len(), 18);
        assert_eq!(customer["key"].as_str().unwrap().len(), 36);
        assert!((1..=40).contains(&customer["seats"].as_i64().unwrap()));
        assert!((1..=12).contains(&output["history"]["orders"].as_i64().unwrap()));
    }
    // some members come back and most of the population is never seen
    assert!((2..20).contains(&members.len()), "{}", members.len());

    // a function that cannot be drawn for the member is reported where it is written
    let errors = SELECTED
        .compile_module(&source.replace("range(1, 12)", "normal(6, 2)"), false)
        .unwrap_err();
    assert!(
        errors[0].what.contains("`normal` samples again on every trace"),
        "{}",
        errors[0].what
    );
}

#[test]
fn a_system_tool_in_a_graph_used_twice_is_one_function_keyed_by_its_request() {
    // the tool is written once in a graph kind, so the system has one function for it, and the place
    // it changes is found by what each call was asked with
    let source = r#"
+(count:edge {key: {type: "string"}})
    -|:extends|->(action);
+(tally:graph
    -|:entry|->(open:vertex)
        -|:count {
            seen[count.key]: seen[count.key] + 1,
            reply: {seen: seen[count.key] + 1},
        }|->(open),
)
    -|:accepts|->(count);
(board:system{name: "board"} {seen: {a: 0, b: 0}}
    (marks:tally),
);
+(marking:graph
    -|:entry|->(mark:tool{name: "count", system: board} {
        input: {key: run.input.key},
    })
        -|:exit|->,
);
(desk:agent {input: {key: "a"}, output: run.output});
(desk)-|:control|->(run:task{name: "run"} {input: desk.input, output: (second).(mark).output})
    -|:calls|->(first:marking)
        -|:control|->(second:marking);
"#;
    let model = lower(source).unwrap();
    let python = "from agents.desk.agent import run_details\nimport json\nprint(json.dumps([run_details({'key': key}) for key in ['a', 'b', 'a']]))";
    let typescript = "import {runDetails} from './agents/desk/agent.mts'; console.log(JSON.stringify(['a', 'b', 'a'].map((key) => runDetails({key}))))";
    for (lang, program, file, runner) in [
        (ScorerLang::Python, "python3", "check.py", python),
        (ScorerLang::Typescript, "node", "check.mts", typescript),
    ] {
        let runs = execute_generated(&model, lang, program, file, runner);
        let seen: Vec<Vec<Value>> = (runs.as_array().unwrap().iter())
            .map(|run| {
                (run["spans"].as_array().unwrap().iter())
                    .filter(|span| span["name"] == "count")
                    .map(|span| span["output"]["seen"].clone())
                    .collect()
            })
            .collect();
        assert_eq!(
            seen,
            [[json!(1), json!(2)], [json!(1), json!(2)], [json!(3), json!(4)]],
            "{lang:?}"
        );
    }
}

#[test]
fn generated_agents_take_parameters_per_call() {
    let model = lower(
        r#"
(app:agent {parameters:{mode:"plain"},choices:{mode:["plain","short"]},input:"question",output:root.output});
(app)-|:control|->(root:task {input:app.input,output:app.parameters.mode});
"#,
    )
    .unwrap();
    for (lang, program, file, runner) in [
        (
            ScorerLang::Python,
            "python3",
            "check.py",
            r#"from agents.app.agent import run
import json
try:
    run(parameters={"mode":"bad"})
    raise AssertionError("bad mode")
except ValueError: pass
print(json.dumps([run(),run(parameters={"mode":"short"}),run()]))"#,
        ),
        (
            ScorerLang::Typescript,
            "node",
            "check.mts",
            r#"import {run} from './agents/app/agent.mts'
import assert from "node:assert/strict"
assert.throws(() => run("question",{mode:"bad"}))
console.log(JSON.stringify([run(),run("question",{mode:"short"}),run()]))"#,
        ),
    ] {
        let values = execute_generated(&model, lang, program, file, runner);
        assert_eq!(values, json!(["plain", "short", "plain"]));
    }
}

#[test]
fn world_keys_select_shared_records_across_agent_streams() {
    let source = r#"
+(cancel_order:edge {id:{type:"string"}})-|:extends|->(action);
+(read_order:edge {id:{type:"string"}})-|:extends|->(action);
+(orders:graph
    -|:entry|->(ready:vertex)
        -|:cancel_order{guard:status[cancel_order.id] == "open"} {
            status[cancel_order.id]:"cancelled",reply:"done",error:"already cancelled"
        }|->(ready),
    (ready)-|:read_order {reply:status[read_order.id]}|->(ready),
)
    -|:accepts|->(cancel_order)
    -|:accepts|->(read_order);
(store:system {status:{north:"open",south:"open"}} (records:orders),);
(order:fact)-|:control|->(:given{value:"north"});
(cancel:agent {input:order.value,output:change.output});
(cancel)-|:control|->(change:task {input:cancel.input,output:update.error == null ? update.output : update.error})
    -|:calls|->(update:tool{name:"cancel_order",system:store} {input:{id:change.input}});
(track:agent {input:order.value,output:lookup.output});
(track)-|:control|->(lookup:task {input:track.input,output:read.output})
    -|:calls|->(read:tool{name:"read_order",system:store} {input:{id:lookup.input}});
"#;
    let run = |source: &str| {
        let model = lower(source).unwrap();
        let streams = model
            .walked
            .agents
            .iter()
            .map(|a| data::Stream {
                agent: a.vertex,
                count: 2,
                distribution: data::Distribution::Even,
            })
            .collect::<Vec<_>>();
        let batch = data::generate_streams(
            model,
            &streams,
            Duration::from_secs(60),
            UNIX_EPOCH + Duration::from_secs(120),
            42,
            &Default::default(),
        )
        .unwrap();
        batch
            .events
            .iter()
            .filter(|e| e.span_parents.is_empty())
            .map(|e| e.output.as_ref().unwrap().project(&()).unwrap())
            .collect::<Vec<_>>()
    };
    let expected = vec![
        json!("done"),
        json!("already cancelled"),
        json!("cancelled"),
        json!("cancelled"),
    ];
    assert_eq!(run(source), expected);
    assert_eq!(run(source), expected);
    assert_eq!(
        run(&source.replace("track:agent {input:order.value", "track:agent {input:\"south\""))[2..],
        [json!("open"), json!("open")]
    );
}

#[test]
fn claim_checks_share_reached_items_without_an_expected_value() {
    let source = r#"
+(claims:vertex{open:true})
    -|:extends|->(vars)
    -|:requires{output:{type:"any"}}|->(context);
(extract:claims {items:context.output});
(checks:list)=|:each{items:extract.items}|=>[
    -|:control|->(inspect:either),
];
(inspect)-|:control{guard: context.item.active}|->(:given{value:context.item.verified});
(checker:agent {input: CLAIMS,output:root.output});
(checker)-|:control|->(root:task {input:checker.input,output:self.input});
(root)-|:calls|->(complete:scorer {evidence:{verified:checks.items},score: len(checks.items) > 0 && !contains(checks.items,false) ? 1 : 0});
(complete)-|:control|->(supported:scorer {score: contains(checks.items,true) ? 1 : 0});
"#;
    for (input, scores) in [
        ("[{active:true,verified:true},{active:true,verified:false}]", [0, 1]),
        ("[]", [0, 0]),
        ("[{active:true,verified:true},{active:false}]", [1, 1]),
    ] {
        let model = lower(&source.replace("CLAIMS", input)).unwrap();
        let batch = data::generate(
            model.clone(),
            1,
            Duration::from_secs(60),
            data::Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(3600),
            42,
        )
        .unwrap();
        for (index, score) in scores.iter().enumerate() {
            assert_eq!(
                batch.events[index + 1].output.as_ref().unwrap().project(&()).unwrap()["score"],
                *score as f64
            );
        }
        for (lang, program, file, runner) in [
            (
                ScorerLang::Python,
                "python3",
                "check.py",
                "from agents.checker.agent import run_details\nimport json\nprint(json.dumps([s['output']['score'] for s in run_details()['spans'][1:]]))",
            ),
            (
                ScorerLang::Typescript,
                "node",
                "check.mts",
                "import {runDetails} from './agents/checker/agent.mts'; console.log(JSON.stringify(runDetails().spans.slice(1).map(s=>s.output.score)))",
            ),
        ] {
            let result = execute_generated(&model, lang, program, file, runner);
            for (index, score) in scores.iter().enumerate() {
                assert_eq!(result[index].as_f64(), Some(*score as f64));
            }
        }
    }
}

#[test]
fn world_reduction_is_shared_by_trace_and_generated_scorer() {
    let source = r#"
+(claims:vertex{open:true})
    -|:extends|->(vars)
    -|:requires{output:{type:"any"}}|->(context);
(extract:claims {items:context.output});
(checks:list)=|:each{items:extract.items}|=>[-|seen:control|->(:given{value:context.item.ok ? 1 : 0})]
 [|seen|]=|:reduce{observe:"result",initial:0,combine:context.accumulator + context.arrival.value}|=>(sum:vertex {gives:context.accumulator});
(checker:agent {input:[{ok:true},{ok:false}],output:root.output});
(checker)-|:control|->(root:task {input:checker.input,output:self.input});
(root)-|:calls|->(ratio:scorer {evidence:{checks:checks.items},score:len(extract.items)==0 ? 0 : 1.0 * checks.items[len(extract.items)] / len(extract.items)});
"#;
    let model = lower(source).unwrap();
    let batch = one_trace(source);
    assert_eq!(batch.events[1].output.as_ref().unwrap().project(&()).unwrap()["score"], 0.5);
    for (lang, program, file, runner) in [
        (
            ScorerLang::Python,
            "python3",
            "ratio.py",
            "from agents.checker.agent import run_details\nimport json\nprint(json.dumps(run_details()['spans'][1]['output']['score']))",
        ),
        (
            ScorerLang::Typescript,
            "node",
            "ratio.mts",
            "import {runDetails} from './agents/checker/agent.mts'; console.log(JSON.stringify(runDetails().spans[1].output.score))",
        ),
    ] {
        assert_eq!(execute_generated(&model, lang, program, file, runner).as_f64(), Some(0.5));
    }
}
