# bts

A framework for turning graph definitions into behavior models.

Define a graph in a `.bt` shape file using `vertices`, `edges`, `splits`, and `joins`. Kinds and properties give those elements meaning, while fields and expressions describe their data. Together, they can model relationships, data flow, alternative paths, repeated steps, and how results come together.

The language compiles these definitions into a resolved graph. Consumers interpret that graph as a behavior model using the kinds and capabilities they support. A model can describe a single expected path or many possible behaviors, with different consumers producing different results from the same definition.

Use the CLI for authoring and generation workflows, embed the Rust libraries in your own tools, or use the WebAssembly API in a browser application. The language, generation APIs, and provider integrations can work together or be used separately for the parts you need.

## How it fits together

| Surface | What it provides |
| --- | --- |
| [Language](crates/lang/) | Graph syntax, expressions, references, kind definitions, and validation. Compile shapes into a resolved graph model without running them or connecting to a service. |
| [Core APIs](crates/core/) | Mock data generation and code generation, with separate steps for evaluating behavior, formatting results, planning files, and delivering output. |
| [Providers](crates/core/src/providers/) | Bundles of kind definitions and supported capabilities that connect graphs to a particular system's data, code, and workflows. |
| [CLI](crates/cli/) | Commands to validate shapes, preview data, build code, synchronize resources, and generate authoring skills. |
| [WebAssembly API](#browser-wasm) | Validation, generation, code builds, and trace delivery for applications that supply their own UI, storage, and transport. |

Providers bundle the definitions and capabilities needed for a particular use. Their kind definitions participate in compilation, and their integration code interprets the resulting graph for supported workflows. The agent provider supplies kinds such as `agent`, `span`, `tool`, `llm`, and `scorer`, and builds an agent as plain code that runs by itself. The Braintrust provider stands on it and adds datasets, experiments, and automations, along with trace formatting, generated code that logs to Braintrust, and the workflows that manage those resources. These build on the language's constructs, keeping domain-specific contracts and behavior in the provider. A shape declares each provider it is written with, as in `(agent:provider);`, and gets the kinds and functions of those providers and no others.

With these providers, an agent's behavior model can produce synthetic traces or callable mock code. Dataset and scorer definitions can stand on their own or join an agent in an evaluation workflow. You can validate the graph, preview generated data locally, build code, or deliver results as separate operations. The examples below use this provider to show how these pieces fit together.

## Install

Prebuilt binaries for macOS and Linux (arm64 and x86_64) install to `~/.local/bin`:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/zdhrc/bts/releases/latest/download/bts-installer.sh | sh
```

Verify with `bts --version`. Later, `bts update` fetches and installs the latest release in place. To build from source, run `cargo install --path crates/cli` from the repository root. Installer-managed updates are not available for source builds.

## Teach your coding agent the language

Install the generated skill before asking a language model to write `.bt` files:

```sh
bts setup skill codex --scope local
# or
bts setup skill claude --scope local
```

The skill combines the language reference, Braintrust kind definitions, authoring guidance, and CLI usage. It gives your coding agent the syntax and rules for the installed version, instead of relying on guesses from similar languages. Regenerate it after updating `bts`.

Start with a concrete request, for example:

> Use the bts skill to model a support agent that looks up an invoice, answers routine questions, and escalates missing records. Keep the lookup and response consistent. Save it as support.bt, validate it, and preview a small seeded batch without writing to Braintrust.

Describe the inputs, expected outcomes, alternative paths, and relationships that matter. Ask the agent to inspect the generated payload as well as validate the source. Compilation checks the graph and its definitions, but sampled data still needs review for coherent conversations, correct parentage, and meaningful variation.

```sh
bts check syntax support.bt
bts write traces --from support.bt --count 5 --over 1h --seed 42 --dry-run
```

Neither command requires a project or API key. Start small, inspect the output, then broaden the scenarios. The [examples](examples/) provide complete shapes for conversations, tool loops, parallel work, datasets, and evaluation.

## Read a shape

This graph models a support agent that looks up an article and uses it in a response. Braintrust kinds describe the agent and its steps, while `edges` define progression, span nesting, and data flow. Save it as `support.bt`:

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

`(search:tool)` declares a named `vertex`. `(search)` refers to it. The body holds fields, which can contain literals, expressions, and references to other `vertices`. Arrays use `[...]`. Commas separate fields and array items, and semicolons end root statements.

`Edges` state different relationships explicitly:

| Relationship | Purpose in this shape |
| --- | --- |
| `control` | Enters the first step, or advances to a step on the same level |
| `calls` | Advances like `control` and goes down a level, so the target is a child span of its source |
| `data` | Connects the giving field `search.output` to the receiving field `reply.input` |

`search.output` gives an object through an anonymous `data` wire. The braces after the space are the wire's body, the object it gives. Wire properties would hug the kind, as in `data{key: value}`. On `reply.input`, the header `handoff:data` names the wire and `(search).output` selects the giving field. A take ends in `|~`. A relay, such as `input: <~|output|~>`, takes the upstream field and gives its value onward. See [warehouse returns](examples/warehouse_returns.bt), where a lookup gives an authorization number that later tools take and relay.

The first two statements declare the providers the shape is written with. Declaring Braintrust brings the agent provider with it, and writing both says what the shape depends on. A shape with no declaration is checked against the language alone.

The agent provider interprets the `agent` `vertex` and every step its entry leads to as a behavior model. During trace generation, the agent does not emit a span itself. Its entry task becomes the trace root. Here `search` is a child of `request` because a `calls` edge reaches it, and `reply` follows `search` along `control`, so it is a child of `request` too.

`tool`, `llm`, and `task` are Braintrust kinds built on the language's `vertex` construct. In mock generation they describe data and spans, not real tool or model calls. The `reply` reads the lookup's actual article, keeping the response consistent with the evidence in the trace.

### Branch and reconcile

`Splits` make possible paths visible in the graph. This standalone shape models alternative routes. When evaluated, it chooses one route and collects its result:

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

`exclusive` chooses a qualifying branch. `discriminator` observes a selected branch's result and supplies it to `finish`. The join selects its input edges by reference, using `|known|` and `|unknown|`. Indentation attaches continuations to the correct `split`.

A `parallel` split activates every branch. An `exclusive` split with branch weights samples one alternative. An `each` split creates one instance per item, and `0..2` supplies three items. Joins such as `synchronize` and `reduce` combine results. A control edge returning to a dominating loop header can carry a guard and a traversal limit. Write it as `(body)-|retry:control|->(head)` or `(head)<-|retry:control|-(body)`.

A graph is a step wherever a vertex is, so a subagent or a retrieval pipeline is declared once and stands between two edges as an instance, to any depth. See [parallel reviewers](examples/code_review.bt), [tool loops and escalation](examples/incident_response.bt), [a conversation with a subagent](examples/parcel_pickup.bt), and [supervisor delegation](examples/market_research_brief.bt). The generated skill documents the available kinds, their properties, and runtime constraints.

### Extend a kind

A definition starts with `+` and is written like a `vertex`: its header holds property descriptors, its body holds field descriptors, and an `extends` `edge` names its base. Kinds can add schemas to built-in kinds or provider definitions. For example, append this to `support.bt`:

```bts
+(billing_lookup:vertex{service: {type: "string", required: true}})-|:extends|->(tool);
```

Then change `(search:tool)` to `(search:billing_lookup{service: "billing"})`. Properties hug the kind with no space. They configure that instance and are checked against the inherited schema. The braces after a space are the body, which remains its data and expressions. This extension adds a contract, not a service implementation.

A field descriptor can also carry `value`, an expression that computes the field for every instance that omits it:

```bts
+(clean_query:vertex {output: {type: "string", value: lower(trim(self.input))}})
    -|:extends|->(tool);
```

The expression reads `self` and `context` only, so the kind works in any shape. An instance that writes the field replaces the computed value. When both are objects they are merged by key, and the instance's keys win.

The provider's `llm` kind uses this to count tokens. Every `llm` step gets `prompt_tokens`, `completion_tokens` and `tokens` in its `metrics` without writing them. It also gets `prompt_cached_tokens`, the share of the prompt its opening system messages take, and `time_to_first_token`, a share of how long the call took, and Braintrust works out cost from the model and these counts. A step with no `duration` takes between half a second and two and a half seconds. Writing `metrics: {time_to_first_token: 0.2}` replaces that one value and keeps the rest. Chat messages are counted the way a model counts them: the content of each message and the name and arguments of any tool call, and not the JSON around them. See [mortgage prequalification](examples/mortgage_prequalification.bt).

The world provider builds the setting an agent works in. A `walk` stands beside the agent, and the steps under it say how one instance is put together. A `sentence` is a walk whose parts add up to one clause, with a split wherever there is more than one way to say it. A `list` has one item for each step, such as the policies an agent works under. The agent reads them by name, a walk emits no spans, and the same seed builds the same world in generated data and in a generated agent. See [subscription billing support](examples/subscription_billing_support.bt).

A world holds more than sentences. A `fact` is one value and an `entity` has attributes, so a tool result and the reply that quotes it come from the same place, and a `hyperedge` joins entities that belong together. A walk can be a step of another walk, a `persona` says its sentences its own way, and a world reads the agent's input, so the world a caller meets depends on who is calling. A `population` is an entity that is one of many, such as the customers of a shop: each trace draws a member, a few of them far more often than the rest, and a member has the same name, id and plan whenever they come back. A `series` is several traces in a row that share an identifier, such as the turns of one conversation, of a fixed or a varying number of turns. See [subscription billing support](examples/subscription_billing_support.bt) and [invoice extraction](examples/invoice_extraction.bt). A generated agent that reads a world takes `seed` and `trace`, and with those of a data run it is that trace.

The provider writes what people say as graph. A `statement` is one sentence written as its grammar, and a `sentence` is built from parts, with a split wherever there is more than one way to say it, so it is worded differently from trace to trace. A `compound` joins sentences, and a `condition` gives one an `if` clause. A message with several pieces, such as a request and the reason for it, is a composition: a speaker graph says each piece as a `say` action and the `message` graph accepts the orders that make a message. None of these emits a span. See [flight change](examples/flight_change.bt) and [hotel late arrival](examples/hotel_late_arrival.bt).

### Compose graphs

Two graphs can be walked together as one component. Each is written on its own and shares only the messages it exchanges with the other, as interface automata do. This standalone shape is a customer and a support assistant:

```bts
(agent:provider);
(braintrust:provider);
(world:provider);

+(user_act:edge {role: {type: "string", default: "user"}, content: {type: "string"}})
    -|:extends|->(action);
+(ask:edge)-|:extends|->(user_act);
+(agent_act:edge {role: {type: "string", default: "assistant"}, content: {type: "string"}})
    -|:extends|->(action);
+(answer:edge)-|:extends|->(agent_act);

+(customer:graph
    (recalled:fact)
        =|:exclusive|=>[
            -|:control{weight: 3}|->(:given{value: order.attributes.delivery}),
            -|:control{weight: 1}|->(:given{value: order.attributes.dispatch}),
        ],
    -|:entry|->(opening:vertex)
        -|:ask {content: format("Is order {} still coming on {}?", order.attributes.id, recalled.value)}|->(waiting:vertex)
            -|:answer|->(done:vertex)
                -|:exit|->,
)
    -|:emits|->(user_act)
    -|:accepts|->(agent_act);

+(assistant:graph
    -|:entry|->(idle:vertex)
        -|:ask|->(lookup:tool{name: "lookup_order"} {
            input: {order: order.attributes.id},
            output: order.attributes,
        })
            -|:control|->(reply:llm{name: "compose_reply"} {
                input: context.actions,
                output: {role: "assistant", content: "Order ${lookup.output.id} arrives on ${lookup.output.delivery}."},
            })
                -|:answer {content: reply.output.content}|->(closed:vertex)
                    -|:exit|->,
)
    -|:emits|->(agent_act)
    -|:accepts|->(user_act);

(desk:agent {input: talk.opened, output: conversation.output});
(desk)-|:control|->(conversation:task {
    input: desk.input,
    output: talk.closed,
})
    -|:calls|->(talk:composition {
        opened: context.actions[0].content,
        closed: context.actions[len(context.actions) - 1].content,
    }
        (order:entity)
            -|:control|->(:given{value: {id: "4417", dispatch: "Tuesday", delivery: "Thursday"}}),
        (shopper:customer),
        (helper:assistant),
    );
```

An `edge` kind that extends `action` is a message, and its body declares the fields the message carries. A graph kind states which actions it `emits` and which it `accepts`. A `composition` holds one instance of each graph. When one component emits an action the other accepts, both move at once, and `context.actions` lists the messages so far. Compilation walks the two together and rejects a state where one component says something the other cannot take, or where both stop short of their exits.

The Braintrust provider emits a span for each state that is one, so the assistant's `lookup` and `reply` appear under the `conversation` task and the customer's states do not.

Where something is written says who knows it. `order` sits in the composition, so both components read it and the lookup returns what the customer is asking about. `recalled` sits inside `customer`, so it is the customer's own, and the assistant cannot read it. One customer in four remembers the day the order ships, asks about that day, and is answered from the record. See [delivery date dispute](examples/delivery_date_dispute.bt), where that customer goes on to dispute the answer.

## Use the model

The following workflows consume the support graph through the Braintrust provider. Generate data from its possible behaviors, build a mock implementation, or add definitions for evaluation and resource management.

### Generate traces

Preview locally before writing a population:

```sh
bts write traces --from support.bt --count 20 --over 1h --seed 42 --dry-run
```

For live writes, install the Braintrust `bt` CLI separately, select a project with `bt switch`, and set `BRAINTRUST_API_KEY`. The selected project is read from `.bt/config.json`. `BRAINTRUST_API_URL` can override the default API endpoint.

```sh
bts write traces --from support.bt --count 200 --over 24h
```

Use `--rate 20/h` instead of `--count` for a traffic rate, or `--offset 1d` to move the window into the past. `--seed` reproduces sampled values, and `--json` makes the run summary machine-readable.

Traces arrive at irregular moments, the way requests do. `--dist` says how busy each moment of the window is. It takes `uniform` (the default), `daily`, `weekly`, `business`, or an expression over the clock:

```sh
bts write traces --from support.bt --count 500 --over 14d \
    --dist '1 + 0.8 * sin(2 * pi * hour / 24)'
```

The expression reads `hour` (0 up to 24, with a fraction), `weekday` (0 for Monday to 6 for Sunday), `day` (days since the window started) and `t` (0 to 1 across the window), in UTC. It may use `pi`, arithmetic, comparisons, `? :` and the functions `sin`, `cos`, `abs`, `floor`, `ceil`, `round`, `min`, `max` and `clamp`. Only its shape matters, since the number of traces is given: `weekday < 5 ? 1 : 0.2` makes weekends quiet, and `t` ramps traffic up across the window.

A shape can carry its own traffic. Declare the time provider and lead from an `arrivals` vertex to each agent:

```bts
(time:provider);

(traffic:arrivals{
    rate: "20/h",
    dist: "business",
})
    -|:control|->(support);
```

A run with neither `--count` nor `--rate` then writes each agent's traces at its own rate, placed by its own `dist`:

```sh
bts write traces --from support.bt --over 7d
```

`--count` or `--rate` on the command line is used for every agent in place of what the shape states, and `--dist` replaces each `dist`.

Row and span ids follow from the seed, so writing a shape again with the same `--seed` replaces the rows of the earlier run and adds none. A write that fails part way says how many rows were written, and running it again with the same seed completes it.

### Build a mock agent

Build the same shape into callable Python or TypeScript:

```sh
bts build agent --from support.bt --lang python --out generated/python
bts build agent --from support.bt --lang typescript --out generated/typescript
```

The providers a shape declares decide what is built. `support.bt` declares Braintrust, so its agent logs to Braintrust and its package depends on the Braintrust SDK. A shape that declares `(agent:provider);` alone builds the same agent as plain code. It takes no logger, exports `run` and its detailed form alone, and installs with no dependency except a tokenizer when the agent counts tokens.

Builds use `uvx` for pinned Ruff formatting or `npx` for pinned Prettier formatting. The first uncached build needs network access. Generated Python requires Python 3.10 or newer, and generated TypeScript requires Node.js 24.2 or newer.

For Python:

```sh
cd generated/python
uv sync
uv run python -c 'from agents.support_agent import run; print(run({"question": "Where are my invoices?"}))'
```

Call `run(input)` to supply an input, or `run()` for the authored fallback. Python also exports `run_details` and `run_traced`, and TypeScript exports `runDetails` and `runTraced`, to inspect spans or attach a Braintrust parent span. The mock executes authored behavior without contacting LLMs or tools. Agent-only shapes require no project or API key to build or run.

Authored durations appear in detailed results without delaying execution. Traced spans use actual execution time. Generated agents accept an injectable random source. Values sampled by functions such as `choice` do not reproduce native `--seed` sampling. A world built by walks and series does, when the agent is given the same seed and trace. Local attachments remain unsupported in generated agents.

### Add cases and scorers

Append these definitions to `support.bt`:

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

The experiment supplies each case's input to the task and scores its result. Scorers read `context.input`, `context.output`, `context.expected`, and `context.metadata`. A scorer can also define a `judge` object with a model, prompt, and scored options, as shown in [password_recovery.bt](examples/password_recovery.bt).

Cases can use inline values or capture a graph `vertex` through `source: (search)`. [password_recovery.bt](examples/password_recovery.bt) has a dataset of inline cases and one captured from a trace, and compares basic and improved account recovery against the same cases, linking the improved experiment with `baseline: (recovery_baseline)`.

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

`--no-send-logs` prevents uploading results. Code scorers run locally, while judge scorers still call models and incur inference costs. Eval datasets are sampled at build time with `--seed` (default `42`). Rebuild after changing cases or scorers. The [password recovery example](examples/password_recovery.bt) shows two agents with datasets, several scorers and both automations.

### Apply automations

Scorer automations select spans for deployed scoring functions. Topics automations connect facet prompts to conversation analysis. Both are graph `vertex` definitions managed by the Braintrust provider.

```sh
bts sync automations scorers --from examples/password_recovery.bt --dry-run
bts sync automations topics --from examples/password_recovery.bt --dry-run
```

These previews require Braintrust access to compare against existing resources. Omit `--dry-run` to apply the changes. Deploy scorer functions before syncing scorer automations, and sync Topics automations before generating their trace population.

## Handy commands

```sh
bts check syntax support.bt
bts check perf support.bt --count 100 --over 1h
bts check logs --last
bts setup skill codex --scope local
bts update
```

CLI resource selectors, such as `--select 'agent.support'`, use command-line traversal syntax. Within a shape file, use graph references such as `(support)`.

## Browser (wasm)

The browser package validates shapes, generates Braintrust trace payloads, builds scorer and agent codebases, and writes traces through a host-supplied transport. Download `bts-wasm-web.tar.gz` from the [release assets](https://github.com/zdhrc/bts/releases), or build locally with `wasm-pack` 0.15.0 installed:

```sh
rustup target add wasm32-unknown-unknown
wasm-pack build crates/wasm --target web --out-dir ../../target/wasm-pkg -- --locked
```

The package includes JavaScript, wasm, and TypeScript declarations. Keep the JavaScript and `.wasm` files together and serve them over HTTP. This TypeScript example places the package in `bts-wasm/` beside the application module and initializes it once before calling its exports:

```ts
import init, { generate, validate, type GenerateOptions } from "./bts-wasm/bts_wasm.js";

await init();

const source = `
(support:agent {input: "Help with billing", output: request.output});
(support)-|:control|->(request:task {
    input: support.input,
    output: choice("resolved", "escalated"),
});
`;
const validation = validate(source);
if (!validation.valid) throw new Error(JSON.stringify(validation.diagnostics));

const generationOptions: GenerateOptions = {
    count: 5,
    over_ms: 60_000,
    until_ms: 1_735_689_600_000,
    seed: "42",
    id_prefix: "support-batch-1",
};
const preview = generate(source, generationOptions);
if (!preview.ok) throw new Error(`${preview.error.stage}: ${preview.error.message}`);
console.log(preview.value.payload.events);
```

Supply the seed as a decimal `u64` string, either `count` or `rate_per_second`, and either `over_ms` or `start_ms`. Time options are integer milliseconds: `start_ms` and `until_ms` are epoch timestamps, while `over_ms` and optional `offset_ms` are durations. `until_ms` defaults to the current time. Repeating a payload requires an explicit time window and `id_prefix` as well as the seed. Use a fresh prefix for each independent write, and reuse it only when intentionally retrying the same batch.

Diagnostic ranges are UTF-8 byte offsets, not JavaScript string indexes. A diagnostic with a `source` name refers to that provider definition source rather than the user shape. Generation and build failures return `{ ok: false, error }` with a stage, message, and diagnostics. Generated JavaScript numeric values must fit the safe integer range. `spec()` returns the language reference, and `skill()` returns authoring guidance for an agent hosted by your application. For shapes containing scorers, `build(source, { project: "My Project", lang: "typescript", files: {} })` returns planned files for the host to save. Generate an agent codebase with:

```ts
import { build } from "./bts-wasm/bts_wasm.js";

const result = build(source, {
  target: "agent",
  lang: "typescript",
  project: "My Project",
  select: ["agent.support"],
  seed: "42",
  files: {},
});
```

The browser uses the same agent selection and dataset snapshots as the CLI. `project` is optional when the selected agents have no evals. The optional `files` map contains existing file contents keyed by relative path. A successful plan returns `files` and `removals`. Apply a removal only if the current file content still equals its `expected` value. Generated Python and TypeScript run in their respective runtimes. Browser generation does not invoke native formatters or execute agents.

For delivery, the host owns authentication and supplies an asynchronous transport. This example assumes your application implements `/api/braintrust/*`: the backend authenticates the caller, authorizes the project, adds server-side Braintrust credentials, and forwards the response status, headers, and body. API keys stay out of static browser assets.

```ts
import { write, type HttpTransport } from "./bts-wasm/bts_wasm.js";

const transport: HttpTransport = async request => {
    try {
        const response = await fetch(`/api/braintrust${request.path}`, {
            method: request.method,
            headers: request.headers,
            body: new Uint8Array(request.body),
            signal: request.signal,
        });
        return {
            status: response.status,
            headers: Object.fromEntries(response.headers.entries()),
            body: new Uint8Array(await response.arrayBuffer()),
        };
    } catch (error) {
        throw {
            message: "Braintrust transport failed",
            retryable: error instanceof TypeError
                || (error instanceof DOMException && error.name === "AbortError"),
        };
    }
};

const result = await write(source, generationOptions, { project_id: "YOUR_PROJECT_UUID" }, transport);
if (!result.ok) {
    console.error(result.error.stage, result.error.message, result.error.details);
} else {
    console.log(result.value.row_ids);
}
```

Send the supplied `Uint8Array` body once, honor the abort signal, and consume the response body before resolving. Core handles chunking and retries, including `Retry-After`. A transport rejection can set `retryable: true` for a connection failure or timeout. Write failures report acknowledged row IDs in `error.details`, and interrupted requests may have written additional rows. Browser writes currently reject attachments before sending requests. Generation still returns attachment descriptors for the host to resolve. Dataset, automation, and experiment synchronization are not exposed by the browser package.

## Configuration

`.bt/config.json` is the shared `bt` project context. Its `project` and `project_id`
select the project for generated scorers and live writes.

`.bt/bts/config.toml` (scaffolded by `bts init`) controls runtime behavior:

```toml
[log]
level = "info"            # run log verbosity: off, error, warn, info, debug, trace, or a tracing filter directive
keep_runs = 20            # run log files kept before the oldest are pruned

[http]
request_timeout = "30s"   # per-request timeout for Braintrust API calls
```

Everything is optional and shown here with its default. The `BTS_LOG` environment variable overrides `log.level` for a single run, `BTS_LOG=debug bts write ...`, and `off` disables the run log entirely.

## License

[GNU AGPL-3.0](LICENSE). Free to use, modify, and share, but any software built on it, including software offered as a network service, must be released under the AGPL as well.
