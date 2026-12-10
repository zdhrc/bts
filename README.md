# bts

A framework for turning graph definitions into behavior models.

Define a graph in a `.bt` shape file using `vertices`, `edges`, `splits`, and `joins`. Kinds and properties give those elements meaning, while fields and expressions describe their data. Together, they can model relationships, data flow, alternative paths, repeated steps, and how results come together.

The language compiles these definitions into a resolved graph. Consumers interpret that graph as a behavior model using the kinds and capabilities they support. A model can describe a single expected path or many possible behaviors, with different consumers producing different results from the same definition.

Use the CLI for authoring and generation workflows, embed the Rust libraries in your own tools, or use the WebAssembly API in a browser application. The full [documentation](docs/README.md) covers each part in order.

## Install

Prebuilt binaries for macOS and Linux (arm64 and x86_64) install to `~/.local/bin`:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/zdhrc/bts/releases/latest/download/bts-installer.sh | sh
```

Verify with `bts --version`. See [Install](docs/01-intro/02-install.md) for updates and building from source.

## How the language works

This graph models a support agent that looks up an article and uses it in a response. Save it as `support.bt`:

```bts
(agent:provider);
(braintrust:provider);

(support:agent {
    input: {question: "Where can I download my invoices?"},
    output: reply.output,
});

(support)-|:control|->(request:task {
    input: support.input,
    output: reply.output,
    tags: ["billing"],
});

(request)-|:calls|->(search:tool {
    input: {query: request.input.question},
    output: ~|:data {question: request.input.question, article: "Download invoices from Billing > Invoices."}|~>,
})
    -|:control|->(reply:llm {
        input: <~|handoff:data (search).output|~,
        output: self.input.article,
        duration: range(0.4, 0.8),
    });
```

`(search:tool)` declares a named `vertex` and `(search)` refers to it. The body holds fields, which can contain literals, expressions, and references to other `vertices`. The first two statements declare the providers the shape is written with, and `agent`, `task`, `tool`, and `llm` are kinds those providers supply.

`Edges` state each relationship explicitly:

| Relationship | Purpose in this shape |
| --- | --- |
| `control` | Enters the first step, or advances to a step on the same level |
| `calls` | Advances like `control` and goes down a level, so the target is a child span of its source |
| `data` | Connects the giving field `search.output` to the receiving field `reply.input` |

The `reply` reads the lookup's actual article, so the response stays consistent with the evidence in the trace. [Read a shape](docs/02-language/01-read-a-shape.md) walks through every part.

`Splits` and `joins` make the possible paths visible in the graph. This shape chooses one of two routes and collects its result:

```bts
(agent:provider);
(braintrust:provider);

(intake:agent {input: "Find my patient record", output: finish.output});
(intake)-|:control|->(intake_request:task {
    input: intake.input,
    output: finish.output,
});
(intake_request)-|:calls|->(lookup:tool {
    input: intake_request.input,
    output: {found: chance(0.8)},
});

(lookup)
    =|:exclusive|=>[
        -|known:control{guard: source.output.found}|->(schedule:task {
            output: "Route to scheduling",
        }),
        -|unknown:control{guard: !source.output.found}|->(register:task {
            output: "Route to registration",
        }),
    ]
        [|known|, |unknown|]=|:discriminator{observe: "result"}|=>(finish:task {
            output: context.arrivals[0].value,
        });
```

The same constructs go further:

- [Branch and reconcile](docs/02-language/02-branch-and-reconcile.md) with parallel work, loops, and graphs used as steps.
- [Extend a kind](docs/02-language/03-extend-a-kind.md) with your own properties and computed fields.
- [Match, generate and rewrite](docs/02-language/04-match-generate-rewrite.md) parts of a graph with families, patterns, and rules.
- [Compose graphs](docs/02-language/05-compose-graphs.md) such as a customer and an assistant that exchange messages.
- [Call tools](docs/03-core/01-call-tools.md) the way a chat model asks for them, and [mock the systems](docs/03-core/02-mock-systems.md) those tools reach.

The [examples](examples/) are complete shapes for conversations, tool loops, parallel work, datasets, and evaluation.

## Ways to use it

### Generate synthetic traces

Preview a population of traces locally, then write it to Braintrust:

```sh
bts check syntax support.bt
bts write traces --from support.bt --count 20 --over 1h --seed 42 --dry-run
```

Neither command needs a project or an API key. See [Generate traces](docs/03-core/03-generate-traces.md) for live writes, traffic over time, and seeds.

### Build a mock agent

Build the same shape into callable Python or TypeScript that runs the authored behavior without contacting a model or a tool:

```sh
bts build agent --from support.bt --lang python --out generated/python
```

See [Build a mock agent](docs/03-core/04-build-a-mock-agent.md).

### Evaluate with datasets and scorers

Add cases, scorers, and experiments to a shape, preview the results locally, then sync datasets and deploy scorers:

```sh
bts write experiments --from support.bt --dry-run --local
```

See [Add cases and scorers](docs/03-core/05-cases-and-scorers.md) and [Apply automations](docs/03-core/06-automations.md).

### Have a coding agent write shapes

Install the generated skill so your coding agent has the syntax and rules for the installed version:

```sh
bts setup skill claude --scope local
```

See [Teach your coding agent the language](docs/01-intro/03-teach-your-agent.md).

### Run it in a browser

The WebAssembly package validates shapes, generates trace payloads, and builds code inside your own application. See [Browser (wasm)](docs/05-browser/01-wasm-api.md).

## Documentation

| Part | What it covers |
| --- | --- |
| [Intro](docs/README.md#01-intro) | What bts is, installing it, and teaching a coding agent the language |
| [Language](docs/README.md#02-language) | Graph syntax, branching, kinds, patterns, and composition |
| [Core](docs/README.md#03-core) | Tools, mocked systems, trace generation, mock agents, and evaluation |
| [CLI](docs/README.md#04-cli) | Commands and configuration |
| [Browser](docs/README.md#05-browser) | The WebAssembly API |

## License

[GNU AGPL-3.0](LICENSE). Free to use, modify, and share, but any software built on it, including software offered as a network service, must be released under the AGPL as well.
