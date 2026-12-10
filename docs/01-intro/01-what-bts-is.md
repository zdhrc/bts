# What bts is

A framework for turning graph definitions into behavior models.

Define a graph in a `.bt` shape file using `vertices`, `edges`, `splits`, and `joins`. Kinds and properties give those elements meaning, while fields and expressions describe their data. Together, they can model relationships, data flow, alternative paths, repeated steps, and how results come together.

The language compiles these definitions into a resolved graph. Consumers interpret that graph as a behavior model using the kinds and capabilities they support. A model can describe a single expected path or many possible behaviors, with different consumers producing different results from the same definition.

Use the CLI for authoring and generation workflows, embed the Rust libraries in your own tools, or use the WebAssembly API in a browser application. The language, generation APIs, and provider integrations can work together or be used separately for the parts you need.

## How it fits together

| Surface | What it provides |
| --- | --- |
| [Language](../../crates/lang/) | Graph syntax, expressions, references, kind definitions, and validation. Compile shapes into a resolved graph model without running them or connecting to a service. |
| [Core APIs](../../crates/core/) | Mock data generation and code generation, with separate steps for evaluating behavior, formatting results, planning files, and delivering output. |
| [Providers](../../crates/core/src/providers/) | Bundles of kind definitions and supported capabilities that connect graphs to a particular system's data, code, and workflows. |
| [CLI](../../crates/cli/) | Commands to validate shapes, preview data, build code, synchronize resources, and generate authoring skills. |
| [WebAssembly API](../05-browser/01-wasm-api.md) | Validation, generation, code builds, and trace delivery for applications that supply their own UI, storage, and transport. |

Providers bundle the definitions and capabilities needed for a particular use. Their kind definitions participate in compilation, and their integration code interprets the resulting graph for supported workflows. The agent provider supplies kinds such as `agent`, `span`, `tool`, `llm`, and `scorer`, and builds an agent as plain code that runs by itself. The Braintrust provider stands on it and adds datasets, experiments, and automations, along with trace formatting, generated code that logs to Braintrust, and the workflows that manage those resources. These build on the language's constructs, keeping domain-specific contracts and behavior in the provider. A shape declares each provider it is written with, as in `(agent:provider);`, and gets the kinds and functions of those providers and no others.

With these providers, an agent's behavior model can produce synthetic traces or callable mock code. Dataset and scorer definitions can stand on their own or join an agent in an evaluation workflow. You can validate the graph, preview generated data locally, build code, or deliver results as separate operations. The pages that follow use these providers to show how the pieces fit together.

Next: [Install](02-install.md)
