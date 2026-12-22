//! The guidance the agent skill gives for each command.
pub(crate) struct Spec {
    pub(crate) summary: &'static str,
    pub(crate) commands: &'static [CommandDesc],
}

pub(crate) const PREAMBLE: &str = r#"## Before using bts

Run this preamble at the start of a bts task, before editing or writing a shape.

1. Check `bts --version` and compare it with the latest release at `https://github.com/zdhrc/bts/releases/latest`. If it is behind, suggest `bts update`; do not run an update without the user's authorization. If the release cannot be checked, say the latest version is unverified. `bts update` works for installer-managed binaries and may not work for source builds.
2. Read the current skill and the CLI help for the commands you intend to use. Do not assume a command or language feature from an older bts version works in the installed one.
3. Check whether the selected operation needs a Braintrust project. For live writes, syncs, and builds that require a project, inspect the selected project name and ID in `.bt/config.json`. If selection is missing or wrong, use `bt switch` with the intended project before a live operation. Syntax checks and local trace dry runs do not require a project.
4. For operations requiring Braintrust access, check that `BRAINTRUST_API_KEY` is set without printing or copying its value. Check other runtime or provider credentials only when the selected build or scorer needs them. Do not request credentials for offline checks.
5. If bts was updated, check its new version, regenerate the installed skill for the current agent and scope (for example, `bts setup skill codex --scope local`), and read it again. Recheck the relevant command help, language rules, preview status, and existing shape syntax. Reconcile differences with the new version before proceeding. Explain any required shape or workflow changes before you make them.
6. Check every existing shape with `bts check syntax` before you rely on it. A shape from an older bts no longer parses, and there is no migration command. A shape written as blocks, such as `trace "name" { ... }`, `repeat "rounds" { ... }` or `agent "support" { entrypoint = ... }`, is from bts 0.4.0 or earlier. Rewrite it in the graph syntax of this skill so that it behaves the same. A graph shape is from bts 0.5.0 when it has any of these: no provider line such as `(agent:provider);`, a body after the parentheses as in `(a:task) {input: 1}`, a space before properties as in `-|:next {when: x}|->`, the kinds `node`, `next`, `feeds`, `weighted`, `repeat`, `conditional`, `accumulate`, `first`, `merge` or `quorum`, a join written `>|:kind |a|, |b||>>(target)`, a cycle edge `~|:next|~>`, the field marker `<-`, a pattern `?<...>`, a `trait` definition, a `wait` field, a scorer step with `when`, or a `//` comment.
7. For a 0.5.0 shape, follow the hints `bts check syntax` gives and run it again after each fix, since a parsing error hides the errors after it. Move each body inside the parentheses and hug properties to the kind, as in `(a:task{name: "x"} {input: 1})`. Rename by the hints (`next` to `control`, `when` to `guard`, `node` to `vertex` and so on), write joins as `[|a|, |b|]=|:synchronize|=>(target)`, and add the provider lines the errors name. A `wait` field becomes a `timer` vertex before the step, with `(time:provider);` declared. Two old forms have no hint: `<-` becomes a `<~` port fed by a `~|:data {value}|~>` field, and `~|...|~>` becomes a `control` edge back to the loop header. For either kind of old shape, tell the user which shapes are affected and ask for approval before you change any of them. Once the user approves, rewrite, then run `bts check syntax` and a seeded dry run on the result. Without approval, leave the files as they are.

"#;

pub(crate) struct CommandDesc {
    #[allow(dead_code)]
    pub(crate) tags: &'static [&'static str],
    pub(crate) path: &'static [&'static str],
    pub(crate) guidance: &'static [&'static str],
    pub(crate) examples: &'static [&'static str],
}

pub(crate) static SPEC: Spec = Spec {
    summary: "Use the `bts` CLI to validate shapes, generate traces, build scorer functions and runnable agents, and sync Braintrust resources.",
    commands: &[
        CommandDesc {
            tags: &[],
            path: &["check", "syntax"],
            guidance: &[
                "Validate a shape after changing it. It checks the syntax, the definitions and everything generation would refuse, such as a step with no parent span or a verb with no forms. Pass `-` to read source from stdin.",
            ],
            examples: &["bts check syntax shape.bt"],
        },
        CommandDesc {
            tags: &[],
            path: &["write", "traces"],
            guidance: &[
                "Use one `bts write` per population. Use another run of the same shape with a different `--offset`, `--dist`, or seed only when the populations need separate time windows or volumes.",
                "With `--count` alone, traces are evenly spaced across the window. `--dist` says how busy each moment of the window is, and traces arrive at irregular moments that follow it. It takes `uniform`, `daily`, `weekly`, `business`, or an expression over `hour` (0 up to 24), `weekday` (0 for Monday to 6 for Sunday), `day` (days since the window started) and `t` (0 to 1 across the window), in UTC, such as `1 + 0.8 * sin(2 * pi * hour / 24)` or `weekday < 5 ? 1 : 0.2`. Only the shape of the rate matters, since the number of traces is given.",
                "Row and span ids follow from the seed, the name of each trace's root span and the trace's place in the run. Writing again with the same `--seed` replaces the rows of the earlier run, so a write that failed part way is completed by running it again with the seed it printed. With `--start` and `--end` the timestamps repeat as well, so the same seed and window write identical rows, while a window given with `--over` ends now and moves with the clock. Use a different seed to add traces beside an earlier run.",
                "Choose one volume form (`--count` or `--rate`) and one window form (`--over`, optionally with `--offset`, or `--start` with `--end`).",
                "Use `--dry-run` to inspect the Braintrust event payload before writing. Pass `--seed` to reproduce sampled values. A dry run prints one JSON object on standard output whose `events` array holds every span, the spans of a trace together with its root first, and the traces in order.",
                "`--filter` selects plan parts by `part.kind` or `part.name`. Structural kinds are entry, step, split, join, loop and instances. Emitted spans use their span role. Excluding a part also excludes its descendants. Top-level scorer definitions are never write candidates. Use `--filter 'part.kind != \"scorer\"'` to omit synthetic scorer spans while retaining the shape's scorer definitions.",
                "For a live write, select the Braintrust project with `bt switch` and set `BRAINTRUST_API_KEY`. The selected project name and ID come from `.bt/config.json`.",
            ],
            examples: &[
                "bts write traces --from shape.bt --count 100 --over 1h --dry-run",
                "bts write traces --from shape.bt --count 100 --over 1h --filter 'part.kind != \"scorer\"'",
            ],
        },
        CommandDesc {
            tags: &["preview"],
            path: &["write", "feedback"],
            guidance: &[
                "Record synthetic feedback against existing project log rows. Select feedback.NAME to limit the write. A dry run renders rows locally. Each live invocation submits feedback again and can replace expected values.",
            ],
            examples: &["bts write feedback --from shape.bt --dry-run"],
        },
        CommandDesc {
            tags: &["preview"],
            path: &["sync", "project"],
            guidance: &[
                "Sync review fields, saved views, custom browser renderers and chat prompts. Select by resource kind and name. A dry run reads existing objects. Use --update to apply changes to matching resources. Removed declarations leave remote resources in place.",
            ],
            examples: &["bts sync project --from shape.bt --select review.approval --dry-run"],
        },
        CommandDesc {
            tags: &["preview"],
            path: &["write", "experiments"],
            guidance: &[
                "An experiment selects a dataset, a whole trace or static span subtree, and scorer references. Sync its dataset and build/push its scorers before a live write. Live generation consumes the synced dataset snapshot, including reviewed row changes.",
                "Each row replaces the selected root's input and expected fields. Its metadata overrides matching root keys, and tags are appended. Use self.input or the selected root's input in output expressions. The selected subtree retains its original reference scopes.",
                "--select accepts experiment traversals; repeat it to choose several. Omitting it writes all experiments. Referenced baselines must be selected in the same write and are written first. Every invocation creates new runs with a shared generated name suffix.",
                "Upload summaries retain created experiment IDs on failure. --json includes an error and per-experiment status (complete or incomplete); incomplete uploads may contain some results. Scorer failures identify the experiment, dataset row, and scorer.",
                "--dry-run generates from the synced dataset rows and checks that each scorer is deployed, without invoking scorers or writing. It fails where a write would for a dataset that is not synced or a scorer that is not deployed. Add --local to read the cases in the file instead and contact nothing, which needs no credentials and does not see corrections uploaded to the dataset. A row is drawn by the name of its case, so a local dry run, a dry run and a live write with the same seed sample the same values for a case, and only span ids and what a correction changed differ. Authored synthetic scorer spans are excluded. Live writes invoke deployed scorers, so judge scorers incur model costs. --seed controls generation, not scorer randomness.",
            ],
            examples: &[
                "bts write experiments --from shape.bt --select 'experiment.baseline' --seed 42 --dry-run --local",
                "bts write experiments --from shape.bt --select 'experiment.baseline' --seed 42 --dry-run",
            ],
        },
        CommandDesc {
            tags: &["preview"],
            path: &["build"],
            guidance: &[
                "The optional target is scorers (the default) or agent. Agent builds create runnable python or typescript modules under <out>/src/agents, with eval entrypoints when experiments are present.",
                "Both build targets require uvx for Python formatting or npx for TypeScript formatting. The first uncached build downloads pinned Ruff or Prettier. Generated agents require Python 3.10+ or Node.js 24.2+.",
                "Declare `(support:agent {input: null, output: request.output}); (support)-|:control|->(request:task {input: support.input, output: \"hello\"});`. The agent describes behavior and its entry task emits the trace root. Call the generated run(input) function with an input, or run() for the authored input. run_details and runDetails return an object with `output`, what the agent returned, and `spans`, one entry for each span in the order it started. A span has `name`, `type`, `input`, `output`, `metadata`, `duration` in seconds, and `parent`, the position of its parent in `spans` or null for the root. An llm span also has `metrics` with its token counts. run_traced and runTraced run the same agent and attach its spans to a parent Braintrust span.",
                "To compare an agent with generated data, run `bts write traces --dry-run` with a seed and read the `events` of one trace beside the `spans` of the agent given that seed and that trace.",
                "For Python, run uv sync in the output directory, then uv run python to import agents.<name>.agent. For TypeScript, run npm install, then import the module from a script of your own that ends in .mts, with the extension written out, as `import { runDetails } from \"./src/agents/<name>/agent.mts\";`, and run it with `node script.mts`. Node runs the .mts files as they are. npm run build type-checks them with tsc and is not needed to run them. Agent-only shapes need no project or API key to build or run.",
                "Shapes with experiments require the project selected by bt switch. From the output directory, use `uv run bt eval --runner python src/evals/<experiment>_eval.py --no-send-logs` or `bt eval --runner node src/evals/<experiment>.eval.ts --no-send-logs`. Install bt separately. Omit --no-send-logs to upload with configured credentials, or use --dev for the eval development server.",
                "Generated eval entrypoints register during CLI discovery and execute during a normal import. The *_definition.py and *.definition.ts modules can be imported without starting a run. Import agent or scorer implementation modules for standalone functions. Eval tasks receive only case input, while expected answers stay available to scorers.",
                "Use repeatable --select agent, eval or experiment traversals to choose a build. Agent selection includes matching evals; experiment selection includes its baseline chain and required agents, datasets, and scorers. Omitting --select builds all agents and experiments.",
                "Generated evals snapshot dynamic inline, trace, span, and grouped dataset cases at build time. --seed defaults to 42. Source input becomes case input, source output becomes expected unless overridden, and groups become ordered arrays. References within one case share the same sampled instance. Metadata and tags are preserved.",
                "Generated evals support code and judge scorers. Judges use autoevals locally without a separate deployment. Judge inference requires model credentials and incurs costs even with --no-send-logs. Rebuild agents to refresh local judges after edits; build scorers generates deployment registrations. Eval builds include src/evals/run_evals.py or src/evals/run-evals.mts for ordered execution linked by the returned experiment IDs. The suite accepts --no-send-logs for local execution without uploaded comparisons. Individual bt eval entrypoints resolve baselines by their existing experiment names.",
                "Local attachments remain unsupported in generated agents. Generated agents execute mock behavior without calling LLMs or tools.",
                "Generated agents accept an injectable random source. Values sampled by functions such as choice do not reproduce bts write traces --seed sampling. A world built by walks and series does, when the agent is given the same seed and trace. Authored durations appear in detailed results without delaying execution, a `timer` adds its time to the time the run reports, while traced spans use actual execution time.",
                "Build scorer vertices with score or judge fields into SDK source files. Then change into the emitted `<out>/src/evals/scorers` directory and run the `bt functions push --if-exists replace ...` command printed by `bts build`, passing the generated filenames from that directory.",
                "For Python scorers, the directory used to run `bt functions push` determines the bundle's import path. Passing paths from a parent directory can produce an import that fails remotely when a path component contains a hyphen.",
            ],
            examples: &[
                "bts build --from shape.bt",
                "bts build agent --from shape.bt --lang python --out generated",
            ],
        },
        CommandDesc {
            tags: &["preview"],
            path: &["sync", "automations", "scorers"],
            guidance: &[
                "Push scorer functions before syncing automations that reference them. Use `--dry-run` to review the proposed changes. --select accepts scorer or automation traversals; repeat it to select multiple resources. Matching automations are synced in full.",
            ],
            examples: &["bts sync automations scorers --from shape.bt --select 'scorer.brand' --dry-run"],
        },
        CommandDesc {
            tags: &["preview"],
            path: &["sync", "automations", "topics"],
            guidance: &[
                "Sync referenced facet definitions, their topic maps, and Topics automations. No scorer build or push is required. Use --dry-run to review without writes.",
                "Sync reconciles resources previously managed from the same source path and selected project; locally removed definitions are deleted remotely after successful updates. All sync commands share .bt/bts/state.json, grouped by project ID and shape path. Keep this state for removal and recovery tracking; content comparisons read Braintrust.",
                "Prompt changes apply to future traces by default. Add --regenerate to reprocess the existing Topics lookback window for automations whose referenced facet prompt changed. Interrupted regeneration is resumed on the next sync.",
                "--select accepts facet or automation traversals; repeat it to select multiple resources. Matching automations are synced in full, with all their dependencies. Omitting --select syncs all Topics automations.",
            ],
            examples: &["bts sync automations topics --from shape.bt --select 'facet[\"Churn risk\"]' --dry-run"],
        },
        CommandDesc {
            tags: &["preview"],
            path: &["sync", "datasets"],
            guidance: &[
                "Removing a previously synced dataset deletes its remote dataset on the next sync. .bt/bts/state.json tracks ownership by project ID and shape path. Definitions shared by another shape are retained. An empty shape can remove all datasets previously synced from it; --select can address a previously synced dataset that is now absent locally. Dry runs do not write state.",
                "A dataset accepts cases, flows, or both. Flows reference graph roots and collect reached case steps. Use --dry-run --local to preview rows offline. Cases can capture a vertex with `source: (request)` or supply inline input and expected fields. Sync reconciles all rows, including deleting cases absent locally, and writes changed source traces before their rows. Use `--dry-run` to review changes. --select accepts a dataset traversal, such as dataset.regressions or dataset[\"Regression cases\"]; repeat it to select multiple datasets. Only selected datasets and their required source traces are reconciled.",
            ],
            examples: &["bts sync datasets --from shape.bt --select 'dataset.regressions' --dry-run"],
        },
        CommandDesc {
            tags: &[],
            path: &["check", "monitoring"],
            guidance: &[
                "Read a trailing window of matching spans. Use --at with Unix seconds to repeat the same window. A full page requires a shorter window. Review candidates are read-only.",
            ],
            examples: &["bts check monitoring --from shape.bt --select monitor.sla"],
        },
        CommandDesc {
            tags: &[],
            path: &["check", "perf"],
            guidance: &["Measure local generation and payload size without writing traces."],
            examples: &["bts check perf shape.bt --count 100 --over 1h"],
        },
        CommandDesc {
            tags: &[],
            path: &["check", "logs"],
            guidance: &["List recent run logs, or use `--last` to inspect the newest run."],
            examples: &["bts check logs --last"],
        },
        CommandDesc {
            tags: &[],
            path: &["setup", "skill"],
            guidance: &[
                "Generate and install the combined DSL and CLI skill for an agent. Existing generated skills can be replaced; unmanaged skills are preserved.",
            ],
            examples: &["bts setup skill codex"],
        },
        CommandDesc {
            tags: &[],
            path: &["init"],
            guidance: &["Initialize the local `bts` configuration without replacing an existing one."],
            examples: &["bts init"],
        },
        CommandDesc {
            tags: &[],
            path: &["update"],
            guidance: &["Update the installed `bts` binary to its latest released version."],
            examples: &["bts update"],
        },
    ],
};

#[cfg(test)]
mod tests {
    use super::SPEC;
    use crate::cmd::Cli;
    use clap::{Command, CommandFactory as _};
    use std::collections::HashSet;

    fn leaf_paths(command: &Command, prefix: Vec<String>, found: &mut HashSet<Vec<String>>) {
        if command.get_subcommands().next().is_none() {
            found.insert(prefix);
        } else {
            for child in command.get_subcommands() {
                let mut path = prefix.clone();
                path.push(child.get_name().to_owned());
                leaf_paths(child, path, found);
            }
        }
    }

    #[test]
    fn documents_every_cli_leaf() {
        let mut actual = HashSet::new();
        leaf_paths(&Cli::command(), Vec::new(), &mut actual);
        let documented = SPEC
            .commands
            .iter()
            .map(|command| command.path.iter().map(|part| (*part).to_owned()).collect())
            .collect::<HashSet<Vec<String>>>();
        assert_eq!(documented, actual);
    }
}
