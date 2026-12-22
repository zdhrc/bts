//! The eval entrypoints of a built agent, for declared evals and experiments.
use super::{CodeTarget, Error, registrations};
use crate::mocking::code::{
    self, Assembly, CodeGroup, CodebaseContext, CodebasePlan, Judge, Module, SourceFile, Target, languages::Languages,
    lowering, planning,
};
use crate::mocking::{Model, Scorer, ScorerKind, ScorerLang};
use crate::providers::braintrust::naming::slugify;
use crate::providers::braintrust::{Dataset, Experiment, resources};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashSet},
};

struct Evaluation<'m> {
    pub experiment: &'m Experiment,
    pub dataset: &'m Dataset,
    pub agent: String,
    pub module: String,
    pub scorers: Vec<&'m Scorer>,
}

fn evals(model: &Model) -> Result<Vec<Evaluation<'_>>, String> {
    let mut plans = Vec::new();
    let mut names = HashSet::new();
    let resources = resources(model);
    for experiment in resources.experiments.iter().chain(&resources.evals) {
        let matches = (model.agents.iter())
            .filter(|agent| agent.entry == experiment.task)
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            return Err(format!(
                "experiment {:?} must target exactly one agent's trace entrypoint",
                experiment.name
            ));
        }
        let stem = planning::agent_stem(&matches[0].name)?;
        let eval_stem = planning::module_stem(&experiment.name)?;
        if !names.insert(eval_stem.clone()) {
            return Err(format!("multiple experiments generate {eval_stem}"));
        }
        let dataset = resources
            .datasets
            .iter()
            .find(|d| d.name == experiment.dataset)
            .expect("validated dataset");
        let scorers = experiment
            .scorers
            .iter()
            .map(|name| model.scorers.iter().find(|s| &s.name == name).expect("validated scorer"))
            .collect();
        plans.push(Evaluation {
            experiment,
            dataset,
            agent: stem,
            module: eval_stem,
            scorers,
        });
    }
    let mut ordered = Vec::with_capacity(plans.len());
    let mut completed = HashSet::new();
    while !plans.is_empty() {
        let next = plans.iter().position(|plan| {
            plan.experiment
                .baseline
                .as_ref()
                .is_none_or(|baseline| completed.contains(baseline.as_str()))
        });
        let Some(index) = next else {
            return Err("generated eval baselines must be present and have no dependency cycles".into());
        };
        let plan = plans.remove(index);
        completed.insert(plan.experiment.name.as_str());
        ordered.push(plan);
    }
    Ok(ordered)
}

pub(super) fn assemble(model: &Model, lang: ScorerLang, project: &str, seed: u64) -> Result<Vec<SourceFile>, Error> {
    let plans = evals(model).map_err(Error::Agent)?;
    if plans.is_empty() {
        return Ok(Vec::new());
    }
    let target = EvaluationTarget {
        target: CodeTarget::new(project),
        exports: RefCell::default(),
    };
    let names = plans
        .iter()
        .flat_map(|plan| plan.scorers.iter().map(|scorer| &scorer.name))
        .collect::<BTreeSet<_>>();
    let group = |scorer: &crate::mocking::Scorer| {
        matches!(scorer.kind, ScorerKind::Code { .. })
            .then(|| scorer.file.clone().or_else(|| target.slug(&scorer.name)))
            .flatten()
    };
    let groups = model
        .scorers
        .iter()
        .filter(|scorer| names.contains(&scorer.name))
        .filter_map(group)
        .collect::<BTreeSet<_>>();
    let scorers = model
        .scorers
        .iter()
        .filter(|scorer| names.contains(&scorer.name) || group(scorer).is_some_and(|group| groups.contains(&group)))
        .cloned()
        .collect::<Vec<_>>();
    let selected_names = scorers.iter().map(|scorer| &scorer.name).collect::<BTreeSet<_>>();
    for selected in &scorers {
        let files = scorer_files(selected, lang);
        for other in model.scorers.iter().filter(|scorer| !selected_names.contains(&scorer.name)) {
            if let Some(file) = scorer_files(other, lang).into_iter().find(|file| files.contains(file)) {
                return Err(Error::Agent(format!(
                    "scorers {:?} and {:?} both generate {file:?}",
                    selected.name, other.name
                )));
            }
        }
    }
    let scorers =
        code::assemble(model, &scorers, Some(lang), &Languages, &target).map_err(|error| Error::Agent(error.to_string()))?;
    let exports = target.exports.into_inner();
    let mut files = Vec::new();
    for plan in &plans {
        if plan.dataset.approval.is_some() {
            return Err(Error::Agent(
                "cannot embed an unverified review selection, use a synced dataset".into(),
            ));
        }
        let rows = if plan.dataset.external_id.is_some() {
            Vec::new()
        } else {
            let cases = plan.dataset.materialize(model).map_err(Error::Agent)?;
            lowering::cases(model, &plan.dataset.name, &cases, seed, lang).map_err(Error::Agent)?
        };
        files.extend(evaluation(plan, &rows, lang, project, &exports));
    }
    // keep the eval entrypoint but skip a second run of its defaults
    let bound = resources(model)
        .experiments
        .iter()
        .filter_map(|plan| plan.eval.as_deref())
        .collect::<HashSet<_>>();
    let mut plans = plans;
    plans.retain(|plan| !bound.contains(plan.experiment.name.as_str()));
    files.push(runner(&plans, lang, project));
    files.extend(scorers.files.into_iter().map(|mut file| {
        file.name = format!("src/evals/scorers/{}", file.name);
        file
    }));
    Ok(files)
}

fn scorer_files(scorer: &Scorer, lang: ScorerLang) -> Vec<String> {
    match &scorer.kind {
        ScorerKind::Code { .. } => scorer
            .file
            .clone()
            .or_else(|| slugify(&scorer.name))
            .map_or_else(Vec::new, |stem| {
                vec![planning::callable_name(&stem, lang), planning::source_name(&stem, lang)]
            }),
        ScorerKind::Judge { .. } => slugify(&scorer.name)
            .and_then(|slug| judge_file(&slug, lang).ok())
            .into_iter()
            .collect(),
    }
}

fn judge_file(slug: &str, lang: ScorerLang) -> Result<String, String> {
    Ok(match lang {
        ScorerLang::Python => format!("{}_judge.py", planning::module_stem(slug)?),
        ScorerLang::Typescript => format!("{slug}.judge.ts"),
    })
}

struct Callable {
    file: String,
    function: String,
}

struct EvaluationTarget {
    target: CodeTarget,
    exports: RefCell<BTreeMap<String, Callable>>,
}
impl Target for EvaluationTarget {
    type Error = Error;
    fn slug(&self, name: &str) -> Option<String> {
        slugify(name)
    }
    fn code(&self, group: CodeGroup<'_>, module: Module) -> Result<Vec<SourceFile>, Error> {
        let file = planning::callable_name(group.stem, group.lang);
        for (item, function) in group.items.iter().zip(&module.functions) {
            self.exports.borrow_mut().insert(
                item.name.to_owned(),
                Callable {
                    file: file.clone(),
                    function: function.clone(),
                },
            );
        }
        self.target.code(group, module)
    }

    fn judge(&self, judge: Judge<'_>) -> Result<SourceFile, Error> {
        let stem = planning::module_stem(judge.slug).map_err(Error::Agent)?;
        let function = format!("judge_{stem}");
        let file = judge_file(judge.slug, judge.lang).map_err(Error::Agent)?;
        self.exports.borrow_mut().insert(
            judge.name.to_owned(),
            Callable {
                file: file.clone(),
                function: function.clone(),
            },
        );
        Ok(SourceFile {
            name: file,
            contents: registrations::local_judge(&judge, &function),
            lang: judge.lang,
            slugs: Vec::new(),
        })
    }
    fn codebase(&self, assembly: &Assembly, context: &CodebaseContext<'_>) -> Result<CodebasePlan, Error> {
        self.target.codebase(assembly, context)
    }
}

// The SDKs expose one schema per parameter. Python unwraps a model with a single value field.
fn parameter_source(experiment: &Experiment, lang: ScorerLang) -> String {
    use serde_json::Value;
    let python = lang == ScorerLang::Python;
    fn schema(value: &Value, python: bool) -> String {
        match value {
            Value::Object(fields) => {
                let entries = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", serde_json::to_string(k).unwrap(), schema(v, python)))
                    .collect::<Vec<_>>()
                    .join(", ");
                if python {
                    format!("TypedDict(\"Options\", {{{entries}}})")
                } else {
                    format!("z.object({{{entries}}}).strict()")
                }
            }
            Value::Bool(_) => if python { "StrictBool" } else { "z.boolean()" }.into(),
            Value::String(_) => if python { "StrictStr" } else { "z.string()" }.into(),
            Value::Number(_) => if python { "StrictFloat" } else { "z.number().finite()" }.into(),
            _ => unreachable!("checked agent parameter"),
        }
    }
    let mut entries = Vec::new();
    for (index, (name, value)) in experiment.parameters.as_object().unwrap().iter().enumerate() {
        let key = serde_json::to_string(name).unwrap();
        let ty = if let Some(options) = experiment.choices.get(name) {
            if python {
                format!(
                    "Literal[{}]",
                    options
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(Value::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            } else {
                format!("z.enum({options})")
            }
        } else {
            schema(value, python)
        };
        entries.push(if python {
            format!("    {key}: create_model(\"Parameter{index}\", value=({ty}, DEFAULTS[{key}])),")
        } else {
            format!("    {key}: {ty}.default({value}),")
        });
    }
    let fields = entries.join("\n");
    if python {
        let defaults = experiment.parameters.to_string();
        format!(
            "from typing import Literal\nfrom typing_extensions import TypedDict\nfrom pydantic import StrictBool, StrictFloat, StrictStr, create_model\n\nDEFAULTS = json.loads({defaults:?})\nPARAMETERS = {{\n{fields}\n}}\n"
        )
    } else {
        format!(
            "import {{ z }} from \"zod/v3\";\nexport const parameters = {{\n{fields}\n}};\nconst options = z.object(parameters).strict();\n"
        )
    }
}

fn evaluation(
    plan: &Evaluation<'_>,
    rows: &[serde_json::Value],
    lang: ScorerLang,
    project: &str,
    exports: &BTreeMap<String, Callable>,
) -> Vec<SourceFile> {
    let experiment = plan.experiment;
    let stem = &plan.agent;
    let eval_stem = &plan.module;
    let mut functions = Vec::new();
    let mut imports = String::new();
    for scorer in &plan.scorers {
        let callable = exports.get(&scorer.name).expect("selected scorers were assembled");
        let function = &callable.function;
        let file = &callable.file;
        imports.push_str(&match lang {
            ScorerLang::Python => format!("from evals.scorers.{} import {function}\n", file.trim_end_matches(".py")),
            ScorerLang::Typescript => format!("import {{{function}}} from \"./scorers/{}\";\n", file),
        });
        functions.push(function.as_str());
    }
    let data = serde_json::to_string_pretty(&rows).unwrap();
    let project = serde_json::to_string(project).unwrap();
    let experiment_name = serde_json::to_string(&experiment.name).unwrap();
    let description = serde_json::to_string(&experiment.description).unwrap();
    let baseline = serde_json::to_string(&experiment.baseline).unwrap();
    let scores = functions.join(", ");
    let ts_description = experiment
        .description
        .as_ref()
        .map(|v| serde_json::to_string(v).unwrap())
        .unwrap_or_else(|| "undefined".into());
    let ts_baseline = experiment
        .baseline
        .as_ref()
        .map(|value| serde_json::to_string(value).unwrap())
        .unwrap_or_else(|| "undefined".into());
    let configured = experiment.parameters.as_object().is_some_and(|v| !v.is_empty());
    let (schema, arguments, registration_params, hook_type) = if configured {
        let schema = parameter_source(experiment, lang);
        match lang {
            ScorerLang::Python => (
                schema,
                ", parameters={**DEFAULTS, **(getattr(hooks, 'parameters', None) or {})}",
                " parameters=PARAMETERS,",
                "",
            ),
            ScorerLang::Typescript => (
                schema,
                ", options.parse(hooks.parameters ?? {})",
                " parameters,",
                ", parameters?: Record<string, unknown>",
            ),
        }
    } else {
        (String::new(), "", "", "")
    };
    let (entrypoint, definition, contents, registration) = match lang {
        ScorerLang::Python => (
            format!("src/evals/{eval_stem}_eval.py"),
            format!("src/evals/{eval_stem}_definition.py"),
            format!(
                "# generated by bts; edits will be overwritten.\nimport json\nfrom agents.{stem}.agent import run_traced\n{imports}\n\nfrom evals.datasets.{eval_stem}_cases import CASES\nSCORERS = [{scores}]\n{schema}\ndef task(input, hooks):\n    return run_traced(hooks.span, input{arguments})\n\ndef evaluate(project={project}, *, no_send_logs=False, base_experiment_id=None):\n    from braintrust import Eval\n    return Eval(project, experiment_name={experiment_name}, description=json.loads({description:?}), data=CASES, task=task, scores=SCORERS,{registration_params} no_send_logs=no_send_logs, base_experiment_name=None if no_send_logs or base_experiment_id else json.loads({baseline:?}), base_experiment_id=None if no_send_logs else base_experiment_id)\n"
            ),
            "\n# the SDK defers execution while the CLI discovers evals\nevaluate()\n",
        ),
        ScorerLang::Typescript => (
            format!("src/evals/{eval_stem}.eval.ts"),
            format!("src/evals/{eval_stem}.definition.ts"),
            format!(
                "// generated by bts; edits will be overwritten.\nimport {{Eval}} from \"braintrust\";\nimport {{runTraced}} from \"../agents/{stem}/agent.mts\";\n{imports}\n\nimport {{cases}} from \"./datasets/{eval_stem}.cases.ts\";\nexport {{cases}};\nexport const scorers = [{scores}];\n{schema}export function task(input: unknown, hooks: {{span: Parameters<typeof runTraced>[0]{hook_type}}}): any {{\n    return runTraced(hooks.span, input{arguments});\n}}\nexport function evaluate(project={project}, noSendLogs=false, baseExperimentId?: string) {{\n    return Eval(project, {{experimentName: {experiment_name}, description: {ts_description}, data: cases, task, scores: scorers,{registration_params} baseExperimentName: noSendLogs || baseExperimentId ? undefined : {ts_baseline}, baseExperimentId: noSendLogs ? undefined : baseExperimentId}} , {{noSendLogs}});\n}}\n"
            ),
            "\n// the SDK defers execution while the CLI discovers evals\nevaluate();\n",
        ),
    };
    let entry_contents = match lang {
        ScorerLang::Python => format!(
            "# generated by bts; edits will be overwritten.\nfrom evals.{eval_stem}_definition import CASES, SCORERS, task, evaluate\n{registration}"
        ),
        ScorerLang::Typescript => format!(
            "// generated by bts; edits will be overwritten.\nexport {{cases, scorers, task, evaluate}} from \"./{eval_stem}.definition.ts\";\nimport {{evaluate}} from \"./{eval_stem}.definition.ts\";\n{registration}"
        ),
    };
    let (dataset, snapshot) = match lang {
        ScorerLang::Python => (
            format!("src/evals/datasets/{eval_stem}_cases.py"),
            format!("# generated by bts; edits will be overwritten.\nimport json\n\nCASES = json.loads({data:?})\n"),
        ),
        ScorerLang::Typescript => (
            format!("src/evals/datasets/{eval_stem}.cases.ts"),
            format!("// generated by bts; edits will be overwritten.\nexport const cases = {data};\n"),
        ),
    };
    let snapshot = if let Some(id) = &plan.dataset.external_id {
        let version = plan.dataset.version.as_deref();
        match lang {
            ScorerLang::Python => {
                let pin = version.map_or(String::new(), |v| format!(", version={v:?}"));
                format!(
                    "from braintrust import init_dataset\n\ndef CASES():\n    return init_dataset(dataset_id={id:?}{pin})\n"
                )
            }
            ScorerLang::Typescript => {
                let pin = version.map_or(String::new(), |v| format!(", version: {v:?}"));
                format!(
                    "import {{initDataset}} from \"braintrust\";\nexport const cases = initDataset({{datasetId:{id:?}{pin}}});\n"
                )
            }
        }
    } else {
        snapshot
    };
    vec![
        SourceFile {
            name: dataset,
            contents: snapshot,
            lang,
            slugs: Vec::new(),
        },
        SourceFile {
            name: definition,
            contents,
            lang,
            slugs: Vec::new(),
        },
        SourceFile {
            name: entrypoint,
            contents: entry_contents,
            lang,
            slugs: Vec::new(),
        },
    ]
}

fn runner(plans: &[Evaluation<'_>], lang: ScorerLang, project: &str) -> SourceFile {
    let project = serde_json::to_string(project).unwrap();
    let mut imports = String::new();
    let mut steps = Vec::new();
    for (index, plan) in plans.iter().enumerate() {
        let name = serde_json::to_string(&plan.experiment.name).unwrap();
        let baseline = plan
            .experiment
            .baseline
            .as_ref()
            .map(|name| serde_json::to_string(name).unwrap());
        match lang {
            ScorerLang::Python => {
                imports.push_str(&format!(
                    "from evals.{}_definition import evaluate as evaluate_{index}\n",
                    plan.module
                ));
                steps.push(format!(
                    "({name}, {}, evaluate_{index})",
                    baseline.unwrap_or_else(|| "None".into())
                ));
            }
            ScorerLang::Typescript => {
                imports.push_str(&format!(
                    "import {{evaluate as evaluate{index}}} from \"./{}.definition.ts\";\n",
                    plan.module
                ));
                steps.push(format!(
                    "{{name: {name}, baseline: {}, evaluate: evaluate{index}}}",
                    baseline.unwrap_or_else(|| "undefined".into())
                ));
            }
        }
    }
    let steps = steps.join(",\n    ");
    let (name, contents) = match lang {
        ScorerLang::Python => (
            "src/evals/run_evals.py",
            format!(
                r#"# generated by bts; edits will be overwritten.
import argparse
import sys
{imports}

EVALUATIONS = [
    {steps}
]

def run(project={project}, *, no_send_logs=False):
    if no_send_logs:
        print("Local run: experiment comparisons are unavailable without uploads.", file=sys.stderr)
    results = {{}}
    for name, baseline, evaluate in EVALUATIONS:
        baseline_id = None
        if baseline is not None and not no_send_logs:
            baseline_id = results[baseline].summary.experiment_id
            if not baseline_id:
                raise RuntimeError(f"baseline {{baseline!r}} did not return an experiment ID")
        results[name] = evaluate(project, no_send_logs=no_send_logs, base_experiment_id=baseline_id)
    return results

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Run generated evaluations in baseline order.")
    parser.add_argument("--project", default={project})
    parser.add_argument("--no-send-logs", action="store_true")
    args = parser.parse_args()
    run(args.project, no_send_logs=args.no_send_logs)
"#
            ),
        ),
        ScorerLang::Typescript => (
            "src/evals/run-evals.mts",
            format!(
                r#"// generated by bts; edits will be overwritten.
import {{parseArgs}} from "node:util";
import type {{EvalResultWithSummary}} from "braintrust";
{imports}

const evaluations = [
    {steps}
];

export async function run(project={project}, noSendLogs=false) {{
    if (noSendLogs) console.error("Local run: experiment comparisons are unavailable without uploads.");
    const results = new Map<string, EvalResultWithSummary<any, any, any>>();
    for (const {{name, baseline, evaluate}} of evaluations) {{
        let baselineId: string | undefined;
        if (baseline !== undefined && !noSendLogs) {{
            baselineId = results.get(baseline)?.summary.experimentId;
            if (!baselineId) throw new Error("baseline " + baseline + " did not return an experiment ID");
        }}
        results.set(name, await evaluate(project, noSendLogs, baselineId));
    }}
    return results;
}}

if (import.meta.main) {{
    const {{values}} = parseArgs({{options: {{project: {{type: "string"}}, "no-send-logs": {{type: "boolean", default: false}}}}}});
    await run(values.project, values["no-send-logs"]);
}}
"#
            ),
        ),
    };
    SourceFile {
        name: name.into(),
        contents,
        lang,
        slugs: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bts_lang::{Number, Value};
    use code::Item;

    #[test]
    fn shared_prompt_fields_and_external_dataset_reach_both_sdks() {
        let model = crate::providers::braintrust::mocking::compile(
            r#"
(instructions:prompt {model:"model-a",system:"be specific",user:"{{question}}"});
(app:agent {parameters:{engine:instructions.model,message:{text:instructions.system}},input:"hello",output:root.output});
(app)-|:control|->(root:task {input:app.input,output:app.parameters.message.text});
(remote:dataset {external_id:"aa7831a8-0e76-4907-b6d2-9b31884d295f"});
(check:scorer {score:1});
(compare:eval {task:(app),dataset:(remote),scorers:[(check)]});
"#,
        )
        .unwrap();
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let files = assemble(&model, lang, "test", 42).unwrap();
            let source = files.iter().map(|f| f.contents.as_str()).collect::<String>();
            assert!(source.contains("model-a") && source.contains("be specific"));
            assert!(source.contains("aa7831a8-0e76-4907-b6d2-9b31884d295f"));
        }
    }

    #[test]
    fn generated_eval_schemas_use_experiment_defaults_and_invocation_hooks() {
        let model=crate::providers::braintrust::mocking::compile(r#"
(app:agent {parameters:{mode:"plain",detail:{limit:12},flag:true},choices:{mode:["plain","short","long"]},input:"hello",output:root.output});
(app)-|:control|->(root:task {input:app.input,output:app.parameters.mode});
(example:case {input:"question"});
(samples:dataset {cases:[(example)]});
(check:scorer {score:1});
(compare:eval {task:(app),dataset:(samples),scorers:[(check)],parameters:{mode:"short"}});
(candidate:experiment {eval:(compare),parameters:{mode:"long"}});
"#).unwrap();
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let files = assemble(&model, lang, "test", 42).unwrap();
            let source = &files
                .iter()
                .find(|f| f.name.contains("candidate") && f.name.contains("definition"))
                .unwrap()
                .contents;
            if lang == ScorerLang::Python {
                assert!(source.contains("parameters=PARAMETERS") && source.contains("getattr(hooks, 'parameters'"));
                assert!(source.contains("Literal[") && source.contains("TypedDict("));
            } else {
                assert!(source.contains("options.parse(hooks.parameters") && source.contains("z.enum("));
                assert!(source.contains(r#".default("long")"#));
            }
        }
    }

    #[test]
    fn conditional_cases_read_an_agent_occurrence() {
        let source = r#"
(router:agent {input: {text:"Lost my password",label:"access"},output:predict.output});
(router)-|:control|->(predict:task {input:router.input,output:"billing"});
(predict)-|:calls{guard:predict.output != predict.input.label}|->(capture:case {
    input:predict.input.text,expected:predict.input.label,metadata:{observed:predict.output},
});
(misroutes:dataset {flows:[(router)]});
(quality:scorer {score: 1});
(routing:eval {task:(router),dataset:(misroutes),scorers:[(quality)]});
"#;
        let model = crate::providers::braintrust::mocking::compile(source).unwrap();
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let files = assemble(&model, lang, "test", 42).unwrap();
            let cases = &files.iter().find(|f| f.name.contains("datasets/routing")).unwrap().contents;
            assert!(cases.contains("Lost my password") && cases.contains("access") && cases.contains("billing"));
        }
        let fixed =
            crate::providers::braintrust::mocking::compile(&source.replace("output:\"billing\"", "output:\"access\"")).unwrap();
        assert!(resources(&fixed).datasets[0].materialize(&fixed).unwrap().is_empty());
    }

    #[test]
    fn standalone_evals_embed_each_matching_source_in_both_languages() {
        let model = crate::providers::braintrust::mocking::compile(
            r#"
+(incident:vertex)-|:extends|->(task);
(app:agent {input: "test", output: root.output});
(app)-|:control|->(root:task {input: app.input, output: self.input});
(root)-|:calls|->(first:incident {input: "short-bed", output: "bad"});
(first)-|:control|->(second:incident {input: "long-bed", output: "bad"});
(errors:case {source: /:all {select: f} (f:incident)/, expected: "fixed"});
(regression:dataset {cases: [(errors)]});
(correct:scorer {score: 1});
(cargo:eval {task: (app), dataset: (regression), scorers: [(correct)]});
"#,
        )
        .unwrap();
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let files = assemble(&model, lang, "test", 42).unwrap();
            let rows = &files
                .iter()
                .find(|file| file.name.contains("datasets/cargo"))
                .unwrap()
                .contents;
            assert!(rows.contains("short-bed") && rows.contains("long-bed"), "{rows}");
            assert_eq!(rows.matches("fixed").count(), 2);
        }
    }

    #[test]
    fn selected_scorers_reject_output_collisions_with_unselected_definitions() {
        let model = crate::providers::braintrust::mocking::compile(
            r#"(task_root:task{name: "task"} {input: task.input, output: self.input});
(task:agent {input: "hello", output: task_root.output});
(task)-|:control|->(task_root);
(dataset_cases_one:case{name: "one"} {input: "hello"});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_one)]});
("first":scorer{file: "a-b"} {score: 1});
("second":scorer{file: "a_b"} {score: 0.5});
("judge-a":scorer {judge: {model: "gpt-4o-mini", prompt: "Check ${context.output}", options: {yes: 1, no: 0}}});
("judge_a":scorer {judge: {model: "gpt-4o-mini", prompt: "Check ${context.output}", options: {yes: 1, no: 0}}});
("safe":scorer {score: 1});
(experiment_code:experiment{name: "code"} {task: (task_root), dataset: (dataset_cases), scorers: [("first")]});
(experiment_judge:experiment{name: "judge"} {task: (task_root), dataset: (dataset_cases), scorers: [("judge-a")]});
(experiment_safe:experiment{name: "safe"} {task: (task_root), dataset: (dataset_cases), scorers: [("safe")]});"#,
        )
        .unwrap();
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let select = |name| {
                crate::providers::braintrust::mocking::select_agents(&model, &[format!("experiment.{name}").parse().unwrap()])
                    .unwrap()
            };
            let error = assemble(&select("judge"), lang, "test", 42).err().unwrap();
            assert!(error.to_string().contains("both generate"));
            assert!(error.to_string().contains("judge-a"));
            assert!(error.to_string().contains("judge_a"));
            assert!(assemble(&select("safe"), lang, "test", 42).is_ok());
            let code = assemble(&select("code"), lang, "test", 42);
            if lang == ScorerLang::Python {
                assert!(code.err().unwrap().to_string().contains("a_b_impl.py"));
            } else {
                assert!(code.is_ok());
            }
        }
    }

    #[test]
    fn selected_evaluations_preserve_complete_packed_scorer_modules() {
        let model = crate::providers::braintrust::mocking::compile(
            r#"(task_root:task{name: "task"} {input: task.input, output: self.input});
(task:agent {input: "hello", output: task_root.output});
(task)-|:control|->(task_root);
(dataset_cases_one:case{name: "one"} {input: "hello"});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_one)]});
("quality":scorer {score: 1});
("coverage":scorer{file: "quality"} {score: 0.5});
("length":scorer{file: "quality"} {score: 0.75});
("unrelated":scorer {score: 0});
(experiment_first:experiment{name: "first"} {task: (task_root), dataset: (dataset_cases), scorers: [("quality")]});
(experiment_second:experiment{name: "second"} {task: (task_root), dataset: (dataset_cases), scorers: [("coverage")]});"#,
        )
        .unwrap();
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let callable = format!("src/evals/scorers/{}", planning::callable_name("quality", lang));
            let mut existing = BTreeMap::new();
            let mut previous = None;
            for name in ["first", "second"] {
                let selected = crate::providers::braintrust::mocking::select_agents(
                    &model,
                    &[format!("experiment.{name}").parse().unwrap()],
                )
                .unwrap();
                let built = assemble(&selected, lang, "test", 42).unwrap();
                assert!(built.iter().all(|file| !file.name.contains("unrelated")));
                let source = &built.iter().find(|file| file.name == callable).unwrap().contents;
                for function in ["scorer_quality", "scorer_coverage", "scorer_length"] {
                    assert!(source.contains(function), "missing {function}");
                }
                if let Some(previous) = &previous {
                    assert_eq!(source, previous);
                }
                previous = Some(source.clone());
                existing.extend(built.into_iter().map(|file| (file.name, file.contents)));
            }
            let definition = if lang == ScorerLang::Python {
                "_definition.py"
            } else {
                ".definition.ts"
            };
            assert!(existing.contains_key(&format!("src/evals/first{definition}")));
            assert!(existing.contains_key(&format!("src/evals/second{definition}")));
            assert_eq!(existing[&callable], previous.unwrap());
        }
    }

    #[test]
    fn callable_module_exports_the_emitters_declared_function() {
        let target = EvaluationTarget {
            target: CodeTarget::new("test"),
            exports: RefCell::default(),
        };
        let score = Value::Num(Number::Int(1));
        let graph = bts_lang::Model::default();
        let items = [Item {
            vertex: None,
            name: "quality",
            slug: "quality",
            score: &score,
            steps: &[],
            graph: &graph,
            functions: &[],
        }];
        let source = target
            .code(
                CodeGroup {
                    lang: ScorerLang::Typescript,
                    stem: "checks",
                    items: &items,
                },
                Module {
                    source: "function assess(output: unknown) { return 1; }\n".into(),
                    functions: vec!["assess".into()],
                },
            )
            .unwrap();
        assert!(source[0].contents.contains("export { assess };"));
        assert!(source[1].contents.contains("import {assess} from \"./checks.impl.js\";"));
        assert!(!source[1].contents.contains("function assess"));
        let exports = target.exports.into_inner();
        assert_eq!(exports["quality"].function, "assess");
        assert_eq!(exports["quality"].file, "checks.impl.ts");
    }

    #[cfg(feature = "native")]
    #[test]
    fn generated_suites_order_baselines_and_pass_completed_experiment_ids() {
        use std::{fs, process::Command};

        let model = crate::providers::braintrust::mocking::compile(
            r#"(baseline_root:task{name: "baseline"} {input: baseline.input, output: "baseline"});
(baseline:agent {input: "question", output: baseline_root.output});
(baseline)-|:control|->(baseline_root);
(candidate_root:task{name: "candidate"} {input: candidate.input, output: "candidate"});
(candidate:agent {input: "question", output: candidate_root.output});
(candidate)-|:control|->(candidate_root);
(dataset_cases_one:case{name: "one"} {input: "question", expected: "answer"});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_one)]});
("helpful":scorer {judge: {model: "gpt-4o-mini", prompt: "Check ${context.output} for ${context.input}", options: {yes: 1, no: 0}}});
(experiment_candidate:experiment{name: "candidate"} {dataset: (dataset_cases), task: (candidate_root), scorers: [("helpful")], baseline: (experiment_baseline)});
(experiment_baseline:experiment{name: "baseline"} {dataset: (dataset_cases), task: (baseline_root), scorers: [("helpful")]});"#,
        )
        .unwrap();
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let root = std::env::temp_dir().join(format!("bts-eval-order-{}", uuid::Uuid::new_v4()));
            let files = assemble(&model, lang, "test-project", 42).unwrap();
            for file in files {
                let path = root.join(file.name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, file.contents).unwrap();
            }
            let agents = root.join("src/agents");
            fs::create_dir_all(&agents).unwrap();
            let (program, script) = match lang {
                ScorerLang::Python => {
                    for package in ["agents", "evals", "evals/scorers"] {
                        fs::write(root.join("src").join(package).join("__init__.py"), "").unwrap();
                    }
                    for agent in ["baseline", "candidate"] {
                        fs::create_dir_all(agents.join(agent)).unwrap();
                        fs::write(
                            agents.join(format!("{agent}/agent.py")),
                            "def run_traced(span, input):\n    return input\n",
                        )
                        .unwrap();
                    }
                    fs::write(
                        root.join("src/autoevals.py"),
                        "class LLMClassifier:\n    def __init__(self, **config):\n        self.config = config\n",
                    )
                    .unwrap();
                    fs::write(
                        root.join("src/braintrust.py"),
                        r#"from types import SimpleNamespace
calls = []
missing_id = False
fail = False
def Eval(project, **definition):
    calls.append(definition)
    if fail:
        raise ValueError("baseline failed")
    id = None if missing_id or definition['no_send_logs'] else f"run-{len(calls)}"
    return SimpleNamespace(summary=SimpleNamespace(experiment_id=id))
"#,
                    )
                    .unwrap();
                    (
                        "python3",
                        r#"
import braintrust
from evals.run_evals import run
from evals.scorers.helpful_judge import judge_helpful

assert braintrust.calls == []
assert judge_helpful.config['model'] == 'gpt-4o-mini'
assert judge_helpful.config['prompt_template'] == 'Check {{output}} for {{input}}'
assert judge_helpful.config['choice_scores'] == {'yes': 1, 'no': 0}
assert judge_helpful.config['use_cot'] is True
run()
assert [call['experiment_name'] for call in braintrust.calls] == ['baseline', 'candidate']
assert braintrust.calls[1]['base_experiment_id'] == 'run-1'
assert braintrust.calls[1]['base_experiment_name'] is None
braintrust.calls.clear()
run(no_send_logs=True)
assert len(braintrust.calls) == 2
assert all(call['base_experiment_id'] is None and call['base_experiment_name'] is None for call in braintrust.calls)
braintrust.calls.clear()
braintrust.missing_id = True
try:
    run()
    raise AssertionError('missing baseline ID was accepted')
except RuntimeError as error:
    assert 'experiment ID' in str(error)
assert len(braintrust.calls) == 1
braintrust.calls.clear()
braintrust.fail = True
try:
    run()
    raise AssertionError('baseline failure was ignored')
except ValueError:
    pass
assert len(braintrust.calls) == 1
braintrust.fail = False
braintrust.missing_id = False
braintrust.calls.clear()
import evals.candidate_eval
assert len(braintrust.calls) == 1
assert braintrust.calls[0]['base_experiment_name'] == 'baseline'
"#,
                    )
                }
                ScorerLang::Typescript => {
                    fs::write(root.join("package.json"), r#"{"type":"module"}"#).unwrap();
                    for agent in ["baseline", "candidate"] {
                        fs::create_dir_all(agents.join(agent)).unwrap();
                        fs::write(
                            agents.join(format!("{agent}/agent.mts")),
                            "export function runTraced(span: any, input: any) { return input; }\n",
                        )
                        .unwrap();
                    }
                    for package in ["braintrust", "autoevals"] {
                        let path = root.join("node_modules").join(package);
                        fs::create_dir_all(&path).unwrap();
                        fs::write(path.join("package.json"), r#"{"type":"module","exports":"./index.mjs"}"#).unwrap();
                    }
                    fs::write(
                        root.join("node_modules/autoevals/index.mjs"),
                        "export function LLMClassifierFromTemplate(config) { return {config}; }\n",
                    )
                    .unwrap();
                    fs::write(
                        root.join("node_modules/braintrust/index.mjs"),
                        r#"export const calls = [];
export const state = {missingId: false, fail: false};
export async function Eval(project, definition, options) {
    calls.push({...definition, ...options});
    if (state.fail) throw new Error("baseline failed");
    await new Promise(resolve => setTimeout(resolve, 2));
    return {summary: {experimentId: state.missingId || options.noSendLogs ? undefined : "run-" + calls.length}};
}
"#,
                    )
                    .unwrap();
                    (
                        "node",
                        r#"
import assert from 'node:assert/strict';
import {calls, state} from 'braintrust';
import {run} from './evals/run-evals.mts';
import {judge_helpful} from './evals/scorers/helpful.judge.ts';

assert.deepEqual(calls, []);
assert.equal(judge_helpful.config.model, 'gpt-4o-mini');
assert.equal(judge_helpful.config.promptTemplate, 'Check {{output}} for {{input}}');
assert.deepEqual(judge_helpful.config.choiceScores, {yes: 1, no: 0});
assert.equal(judge_helpful.config.useCoT, true);
await run();
assert.deepEqual(calls.map(call => call.experimentName), ['baseline', 'candidate']);
assert.equal(calls[1].baseExperimentId, 'run-1');
assert.equal(calls[1].baseExperimentName, undefined);
calls.length = 0;
await run(undefined, true);
assert.equal(calls.length, 2);
assert.ok(calls.every(call => call.baseExperimentId === undefined && call.baseExperimentName === undefined));
calls.length = 0;
state.missingId = true;
await assert.rejects(run(), /experiment ID/);
assert.equal(calls.length, 1);
calls.length = 0;
state.fail = true;
await assert.rejects(run(), /baseline failed/);
assert.equal(calls.length, 1);
state.fail = false;
state.missingId = false;
calls.length = 0;
await import('./evals/candidate.eval.ts');
assert.equal(calls.length, 1);
assert.equal(calls[0].baseExperimentName, 'baseline');
"#,
                    )
                }
            };
            let mut command = Command::new(program);
            if lang == ScorerLang::Python {
                command.arg("-c");
            } else {
                command.args(["--input-type=module", "-e"]);
            }
            let output = command.arg(script).current_dir(root.join("src")).output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            fs::remove_dir_all(root).unwrap();
        }
    }
}
