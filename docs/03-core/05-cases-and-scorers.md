# Add cases and scorers

Append these definitions to `support.bt`, the shape from [Read a shape](../02-language/01-read-a-shape.md):

```bts
(invoice_case:case {
    input: {question: "Where can I download my invoices?"},
    expected: "Download invoices from Billing > Invoices.",
    tags: ["billing"],
});

(regressions:dataset {cases: [(invoice_case)]});
(correctness:scorer {score: context.output == context.expected ? 1 : 0});

(support_check:experiment {
    dataset: (regressions),
    task: (request),
    scorers: [(correctness)],
});
```

The experiment supplies each case's input to the task and scores its result. Scorers read `context.input`, `context.output`, `context.expected`, and `context.metadata`. A scorer can also define a `judge` object with a model, prompt, and scored options, as shown in [password_recovery.bt](../../examples/password_recovery.bt).

Cases can use inline values or capture a graph `vertex` through `source: (search)`. [password_recovery.bt](../../examples/password_recovery.bt) has a dataset of inline cases and one captured from a trace, and compares basic and improved account recovery against the same cases, linking the improved experiment with `baseline: (recovery_baseline)`.

```sh
bts write experiments --from support.bt --dry-run --local
bts sync datasets --from support.bt
bts build scorers --from support.bt --lang python
```

Dataset sync reconciles rows, including removing cases no longer defined locally. Scorer builds print the `bt functions push` command and directory to run it from. `--dry-run --local` previews the results from the cases in the file and contacts nothing. After syncing the dataset and deploying scorers, `bts write experiments --from support.bt --dry-run` generates from the synced rows and checks that each scorer is deployed, without invoking scorers or writing. Omit `--dry-run` to evaluate generated results with the deployed functions.

Agent builds also emit local eval entrypoints when experiments are present. Select a project with `bt switch` before building them. From the generated Python directory, run:

```sh
uv run bt eval --runner python src/evals/support_check_eval.py --no-send-logs
```

`--no-send-logs` prevents uploading results. Code scorers run locally, while judge scorers still call models and incur inference costs. Eval definitions import snapshots from `src/evals/datasets/` and scoring functions from `src/evals/scorers/`. Eval datasets are sampled at build time with `--seed` (default `42`). Rebuild after changing cases or scorers. The [password recovery example](../../examples/password_recovery.bt) shows two agents with datasets, several scorers and both automations.

Next: [Apply automations](06-automations.md)
