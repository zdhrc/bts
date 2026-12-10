# bts documentation

The pages are numbered in the order to read them the first time. Each folder covers one part of bts, and each page covers one thing you can do with it, so a page or a heading is also a place to link to.

## 01 Intro

What bts is and how to get it running.

1. [What bts is](01-intro/01-what-bts-is.md). The language, the libraries, the providers and how they fit together.
2. [Install](01-intro/02-install.md). Prebuilt binaries, updates and building from source.
3. [Teach your coding agent the language](01-intro/03-teach-your-agent.md). The generated skill and how to ask an agent for a shape.

## 02 Language

The graph language, from [crates/lang](../crates/lang/). Shapes compile into a resolved graph without running anything or connecting to a service.

1. [Read a shape](02-language/01-read-a-shape.md). Vertices, edges, fields and data wires in one small agent.
2. [Branch and reconcile](02-language/02-branch-and-reconcile.md). Splits, joins, loops and graphs as steps.
3. [Extend a kind](02-language/03-extend-a-kind.md). Definitions, computed fields and the kinds of the world provider.
4. [Match, generate and rewrite](02-language/04-match-generate-rewrite.md). Families, patterns and rules.
5. [Compose graphs](02-language/05-compose-graphs.md). Two graphs walked together, the messages between them and their timing.

## 03 Core

Generation and the providers, from [crates/core](../crates/core/). These pages model an agent's tools and the systems behind them, then use the model to generate data, build code and evaluate.

1. [Call tools](03-core/01-call-tools.md). Tool calls a model asks for and the thread they leave.
2. [Mock the systems tools reach](03-core/02-mock-systems.md). Stateful systems, their timing and how long calls take.
3. [Generate traces](03-core/03-generate-traces.md). Previews, live writes, traffic over time and seeds.
4. [Build a mock agent](03-core/04-build-a-mock-agent.md). Callable Python or TypeScript from the same shape.
5. [Add cases and scorers](03-core/05-cases-and-scorers.md). Datasets, scorers, experiments and local evals.
6. [Apply automations](03-core/06-automations.md). Scorer and topics automations.

## 04 CLI

The command line, from [crates/cli](../crates/cli/).

1. [Commands](04-cli/01-commands.md). The commands to keep at hand and how to select resources.
2. [Configuration](04-cli/02-configuration.md). Project context, logging and timeouts.

## 05 Browser

The WebAssembly package, from [crates/wasm](../crates/wasm/).

1. [Browser (wasm)](05-browser/01-wasm-api.md). Validate, generate, build and write from a browser application.
