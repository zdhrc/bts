# Teach your coding agent the language

Install the generated skill before asking a language model to write `.bt` files:

```sh
bts setup skill codex --scope local
# or
bts setup skill claude --scope local
```

The skill is a folder. Its entry file maps each construct of the language to the graph theory it comes from and says what a good shape looks like. Beside it are references the agent reads as it needs them, one for the language and one for each provider, each teaching by examples that compile, and a small script for reading a dry run one trace at a time. Regenerate it after updating `bts`.

Start with a concrete request, for example:

> Use the bts skill to model a support agent that looks up an invoice, answers routine questions, and escalates missing records. Keep the lookup and response consistent. Save it as support.bt, validate it, and preview a small seeded batch without writing to Braintrust.

Describe the inputs, expected outcomes, alternative paths, and relationships that matter. Ask the agent to inspect the generated payload as well as validate the source. Compilation checks the graph and its definitions, but sampled data still needs review for coherent conversations, correct parentage, and meaningful variation.

```sh
bts check syntax support.bt
bts write traces --from support.bt --count 5 --over 1h --seed 42 --dry-run
```

Neither command requires a project or API key. Start small, inspect the output, then broaden the scenarios. The [examples](../../examples/) provide complete shapes for conversations, tool loops, parallel work, datasets, and evaluation.

Next: [Read a shape](../02-language/01-read-a-shape.md)
