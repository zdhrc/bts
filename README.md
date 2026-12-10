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

### Match, generate and rewrite

A shape can be written by the graph as well as by hand. A family generates its members, a pattern matches part of the graph, and a rule rewrites what a pattern matches. Append this to `support.bt`:

```bts
# three indexes, written once and generated for each number
(index[i in 0..2]:tool{name: "search_index"} {
    input: {index: i, query: request.input.question},
    output: {index: i, hits: i + 1},
});
(reply)-|:control|->(index[0]);
(index[i in 0..1])-|:control|->(index[i + 1]);

# a pattern counts the tools in the shape wherever a value is written
(index[2])-|:control|->(tally:task {
    input: {tools: /:all {select: count()} (t:tool)/[0]},
    output: self.input,
});

# a rule matches every tool and adds a field to each one
/:all (t:tool)/ => (t {metadata: {team: "support"}});
```

A name with a bound index, as in `index[i in 0..2]`, is a family: one declaration generates a member for each number, and `i` can be read in its properties, its body and its edges. `(index[0])` names one member, and `(index[i in 0..1])-|:control|->(index[i + 1])` joins each member to the next.

A pattern is written between slashes. `all` matches every path with shared names, `any` matches each alternative and `none` requires that nothing matches. Its body is a query over the matches, with `filter`, `group`, `select`, `having`, `order` and `limit`. Here `count()` gives one number, so the task reads how many tools the shape holds and stays right when a tool is added. Write `.(name)` or `.|name|` after the closing slash to select the matched vertex or edge instead.

A rule is a pattern, `=>`, and what to apply once for each match. It can set properties, as in `(t{system: wms})`, add body fields, add a path between matched vertices, or remove what it matched with `!`. A rule reaches every depth, so one written at the root also matches inside each graph and each instance of a graph definition. A field already present cannot be added again.

See [parallel reviewers](examples/code_review.bt), where three lenses are one family and a pattern counts them, [a visit note scribe](examples/visit_note_scribe.bt), where a pattern counts the sections, [warehouse returns](examples/warehouse_returns.bt), where one rule points every return tool at the warehouse system, and [underwriting triage](examples/underwriting_triage.bt), where one rule records the submission on each tool that closes it.

### Call tools

A `control` edge to a `tool` means the agent ran it. A `tool_call` edge from an `llm` step means the model asked for it, and the trace shows what a chat API reports:

```bts
(plan:llm{name: "plan_change"} {
    input: [
        {role: "system", content: "Help the traveler."},
        {role: "user", content: "Can I fly a day later?"},
    ],
})
    -|:tool_call|->(lookup:tool{name: "lookup_booking"} {
        input: {booking: "QX7T2M"},
        output: {flight: "BT 204", window: "open"},
    })
        -|:control|->(answer:llm{name: "answer"} {
            output: {role: "assistant", content: "Yes, your booking can still be changed."},
        });
```

The reply of `plan` is an assistant message whose `tool_calls` lists the call with an id, the name `lookup_booking` and the arguments as text. The `input` of the tool is those arguments. `answer` writes no `input`, so it continues the thread: the two messages `plan` was given, the reply with the call, and a `tool` message that carries the id and what the tool returned. A step that adds to the thread reads it by name, as in `input: [...plan.thread, {role: "user", content: "Be brief."}]`.

What you write as the `output` of the calling `llm` is what the model says beside the call. Several tools called at once sit in a `parallel` split. A call the model may skip sits in an `exclusive` or `inclusive` split with a `guard`, and the guard is decided as the model replies, so a chance is drawn on the `llm`, as in `local: {route: range(0, 1)}` with `guard: plan.local.route < 0.5`. The built agent writes the same calls into the reply of its model step and hands each tool its arguments.

Each model span also lists the tools its thread can call under `metadata.tools`, in the form a chat API takes them, so Braintrust shows what the model was offered. The `description` of a tool goes into its definition, and the parameters come from the fields its action declares, or from the arguments the tool is written with.

### Mock the systems tools reach

A tool usually stands in front of something the agent does not own, such as a booking system or a ledger. A `system` vertex is that system, mocked whole. It is written like a composition. Its body is what it holds when a run starts, and inside its parentheses are a clock and the graphs that say how it behaves. A tool names the system with the `system` property, and the `name` of the tool is the action it asks the system for:

```bts
(agent:provider);
(braintrust:provider);
(time:provider);

+(lookup_booking:edge {booking: {type: "string"}})
    -|:extends|->(action);
+(change_flight:edge {booking: {type: "string"}, flight: {type: "string"}})
    -|:extends|->(action);

+(load:graph
    -|:entry|->(steady:vertex {latency: range(0.1, 0.3)})
        -|:control|->(busy:timer{
            after: {amount: 2, unit: "h"},
            duration: {amount: 15, unit: "m"},
        } {latency: lognormal(1.0, 0.4)})
            -|:control|->(steady),
);

+(booking_desk:graph
    -|:entry|->(open:vertex)
        -|:lookup_booking {reply: bookings[lookup_booking.booking]}|->(open),
    (open)-|:change_flight{guard: bookings[change_flight.booking].window == "open"} {
        bookings[change_flight.booking].flight: change_flight.flight,
        bookings[change_flight.booking].window: "closed",
        reply: {flight: change_flight.flight},
        error: "the change window has closed",
    }|->(open),
)
    -|:accepts|->(lookup_booking)
    -|:accepts|->(change_flight);

(reservations:system{name: "reservations"} {
    bookings: {
        QX7T2M: {flight: "BT 204", window: "open"},
        LM3K9P: {flight: "BT 118", window: "closed"},
    },
}
    (clock:clock),
    (health:load),
    (desk:booking_desk),
);

(support:agent {input: {booking: "QX7T2M"}, output: run.output});
(support)-|:control|->(run:task {input: support.input, output: answer.output})
    -|:calls|->(plan:llm{name: "plan_change"} {
        input: [{role: "user", content: "Can I fly a day later?"}],
    })
        -|:tool_call|->(change:tool{
            name: "change_flight",
            system: reservations,
            description: "Move a booking to another flight.",
        } {
            input: {booking: run.input.booking, flight: "BT 310"},
            duration: reservations.health.latency,
        })
            -|:control|->(answer:llm{name: "answer"} {
                output: {
                    role: "assistant",
                    content: change.error == null
                        ? "Done, you are on the later flight."
                        : "That booking can no longer change.",
                },
            });
```

A tool of a system states its `input` and no `output` or `error`, because the system answers. Each call is an action, and the edges for that action in the graphs of the system are tried in the order they are written. An edge is taken when its graph stands in the state the edge leaves and its `guard` holds. The body of the edge is a guarded update, as on a transition of a state machine that keeps variables. `reply` is what the tool gets back, every other entry changes something the system holds, and `error` is what the tool is told when the guard fails. An entry names a whole field, as in `sold: sold + 1`, or a place inside one, as in `bookings[change_flight.booking].window: "closed"`. An edge that states only `error` refuses the call when it is taken, which is how a fault is written. Inside an edge, what the system holds is read by its bare name and what the tool asked with by the name of the action, as in `change_flight.booking`. Every value on the edge is worked out from what the system held before the call. When no edge takes a call, the tool is told the system cannot take it now, and the model is told the same. A refused call has an `error` and no `output`, so a step that reads the output checks `error` first, as `answer` does above.

What a system holds lives for one run. `bts write traces` starts every run from what the shape states and walks the traces in the order they start, so above the first traveler moves `QX7T2M` and the next one to ask is refused.

How the system keeps up is a graph too. A graph of the system that accepts nothing and whose states are timers is a timing graph. It moves by the clock of the system alone, and each of its states says what holds while the system stands in it. A timer takes `after`, how far into the run it is entered, and `duration`, how long it lasts, each an amount with its unit. A step reads the state the system stands in by the name of the graph, as in `reservations.health.latency`, and every state of that graph states the field. Above, every call is slow from two hours into the run until a quarter of an hour later. The clock starts where the window of the run starts, so `--start` and `--end` put the run at any moment you want. A value a state draws, such as `latency: range(0.1, 0.3)`, is drawn where it is read, so two reads are two draws. Read it once where one call should see one number.

How long a call takes is written wherever it tells the story best. A tool states its own `duration`, as above. An edge of the system states `duration` beside `reply` or `error`, so one outcome takes its own time, as in `duration: 30` on an edge that times out. The system states it once as a property, as in `(reservations:system{name: "reservations", duration: health.latency} ...)`, for every answer no edge times. On an edge and on the system a timing graph is read by its bare name. The tool's own word comes first, then the edge that answered, then the system.

The built agent keeps the system apart from itself. `bts build agent` writes a module named after the system, here `reservations`, with what the system holds, a function for each timing graph, and one function for each tool, named after the tool, which takes the request and returns the answer. The `description` of the tool is the comment on its function. The tool step of the agent logs the request, calls that function and logs what came back, so swapping the module for a client of the real system changes nothing else. The module keeps what calls change for as long as it is loaded, and its clock starts with the first run. Pass `now` to say when a run begins, as in `run(input, now="2026-03-02T10:05:00Z")`, and a later run finds the system that much further on. See [a pharmacy refill desk](examples/pharmacy_refill.bt), where a fill uses up a refill and a backlog makes calls slow and some of them time out. See also [warehouse returns](examples/warehouse_returns.bt), where a parcel scanned twice is refused its second refund, [underwriting triage](examples/underwriting_triage.bt), where a referral queue fills up, [parallel reviewers](examples/code_review.bt), where a pull request takes one review, and [a visit note scribe](examples/visit_note_scribe.bt), where a formulary counts its lookups.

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

An `edge` kind that extends `action` is a message, and its body declares the fields the message carries. A graph kind states which actions it `emits` and which it `accepts`. A `composition` holds one instance of each graph. When one component emits an action the other accepts, both move at once, and `context.actions` lists the messages so far. An `llm` step that takes the list reports each message with its chat fields alone, so what else an action carries stays in the graph. Compilation walks the two together and rejects a state where one component says something the other cannot take, or where both stop short of their exits.

The Braintrust provider emits a span for each state that is one, so the assistant's `lookup` and `reply` appear under the `conversation` task and the customer's states do not.

Where something is written says who knows it. `order` sits in the composition, so both components read it and the lookup returns what the customer is asking about. `recalled` sits inside `customer`, so it is the customer's own, and the assistant cannot read it. One customer in four remembers the day the order ships, asks about that day, and is answered from the record. See [delivery date dispute](examples/delivery_date_dispute.bt), where that customer goes on to dispute the answer.

Timing is a graph too. Declare `(time:provider);`, give the composition a `clock`, and compose a graph that times what the customer says:

```bts
+(typing:graph
    -|:entry|->(ready:vertex)
        -|:user_act|->(composing:timer{rate: "2/m"})
            -|:user_act|->(composing),
    (composing)-|:exit|->,
)
    -|:times|->(user_act);
```

```
        (clock:clock),
        (shopper:customer),
        (keys:typing),
        (helper:assistant),
```

A `timer` is a stretch of time, stated as a `rate` that varies or as an exact `duration`, an amount with its unit. A graph kind states which actions it `times`, and an action that is timed waits for the timer it leaves. Here the first message is at once and each later one takes about half a minute. The same graph can be composed into any conversation, and a composition can be a component of another, so each side and the two together can each have their own timing. `clock.now` and `clock.elapsed` read the time inside the composition. A timer written between two steps of a flow makes the next step start that much later.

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

With `--count` alone, traces are evenly spaced across the window. `--dist` makes them arrive at irregular moments, the way requests do, and says how busy each moment of the window is. It takes `uniform`, `daily`, `weekly`, `business`, or an expression over the clock:

```sh
bts write traces --from support.bt --count 500 --over 14d \
    --dist '1 + 0.8 * sin(2 * pi * hour / 24)'
```

The expression reads `hour` (0 up to 24, with a fraction), `weekday` (0 for Monday to 6 for Sunday), `day` (days since the window started) and `t` (0 to 1 across the window), in UTC. It may use `pi`, arithmetic, comparisons, `? :` and the functions `sin`, `cos`, `abs`, `floor`, `ceil`, `round`, `min`, `max` and `clamp`. Only its shape matters, since the number of traces is given: `weekday < 5 ? 1 : 0.2` makes weekends quiet, and `t` ramps traffic up across the window.

A shape can carry its own traffic. Declare the time provider and write a graph whose timer leads back to itself through `start`, joined to the agent it starts:

```bts
(time:provider);

+(opening_hours:graph
    -|:entry|->(between:timer{
        rate: "20/h",
        dist: "business",
    })
        -|:start|->(between),
    (between)-|:exit|->,
)
    -|:times|->(start);

(shift:opening_hours)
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

An agent that reads the time, from a `clock` or through a `system` that keeps one, also takes `now`, the moment its run begins. Python takes a `datetime`, an ISO 8601 text or seconds since 1970, and TypeScript takes a `Date`, an ISO 8601 text or milliseconds since 1970. Left out, it is the time on the wall.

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
(agent:provider);
(braintrust:provider);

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

## Migrating from 0.5.0

A shape written for 0.5.0 does not parse on 0.6.0. There is no migration command. Run `bts check syntax` on each shape and fix what it reports, then run it again, because a parsing error hides the errors after it. Most old forms fail with a hint that names the new form. The few that do not are marked below.

Work in this order: move bodies inside the parentheses, hug the properties, rename kinds and properties, rewrite joins, add the provider lines, then run a seeded dry run and read the output.

### Shape syntax

#### Properties and bodies

The body of a vertex now goes inside its parentheses. Properties hug the kind with no space, and one brace group after a space is the body. This holds for every element: vertices, edges, splits, joins and definitions.

0.5.0:

```
(support)-|:next|->(request:task {name: "billing-support"}) {
    input: support.input,
    output: reply.output,
};
```

0.6.0:

```
(support)-|:control|->(request:task{name: "billing-support"} {
    input: support.input,
    output: reply.output,
});
```

A vertex with a body and no properties is written `(request:task {input: support.input})`, with the space. On an edge, `-|:next {when: x}|->` becomes `-|:control{guard: x}|->`.

#### Renamed kinds, properties and accessors

| Where | 0.5.0 | 0.6.0 |
| --- | --- | --- |
| Vertex kind | `node` | `vertex` |
| Vertex kind | `network` | `subgraph`, with its members listed inside the parentheses |
| Vertex kind | `relation` | `hyperedge` |
| Edge kind | `next` | `control` |
| Edge kind | `feeds` | `data`, written as ports on fields (see below) |
| Edge kind | `requires` | `depends` |
| Edge property | `when` | `guard` |
| Split kind | `weighted` | `exclusive`, with a `weight` on each branch |
| Split kind | `repeat` | `each` over an integer interval (see below) |
| Split kind | `conditional` | `inclusive` |
| Join kind | `accumulate` | `synchronize` |
| Join kind | `first` | `discriminator` |
| Join kind | `merge` | `multimerge` |
| Join kind | `quorum` | `partial` |
| Split accessor | `.paths` | `.branches` |
| Definition header | `node`, `fork`, `junction`, `trait` | `vertex`, `split`, `join`, `schema` |
| Scorer step key | `when` | `guard` |
| Scorer step key | `repeat` | `instances` |

`calls`, `parallel`, `exclusive`, `each`, `reduce`, `link`, `contains`, `incidence`, `vars`, `weight` and `max_traversals` keep their names. The words fork and junction are now split and join everywhere, and a node is a vertex.

Each row fails with a hint that names the new form.

#### Joins

The inputs of a join are written before the connector, in brackets, and the connector is `=|...|=>`.

0.5.0:

```
(lookup)
    =|:exclusive|=>[
        -|known:next {when: source.output.found}|->(schedule:task) {
            output: "Route to scheduling",
        },
        -|unknown:next {when: !source.output.found}|->(register:task) {
            output: "Route to registration",
        },
    ]
        >|:first {observe: "result"} |known|, |unknown||>>(finish:task) {
            output: context.arrivals[0].value,
        };
```

0.6.0:

```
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

`context.arrivals`, `context.arrival`, `context.accumulator` and `observe` are unchanged.

#### Repeat and weighted splits

A `repeat` split with a `count` becomes an `each` split over the integers from 0 through one less than the count. `context.index` and `context.count` read as before, and `context.item` is the same number as the index.

0.5.0:

```
(request)
    =|:repeat {count: 3}|=>[
        -|:calls|->(attempt:tool) {
            output: context.index,
        },
    ];
```

0.6.0:

```
(request)
    =|:each{items: 0..3 - 1}|=>[
        -|:calls|->(attempt:tool {
            output: context.index,
        }),
    ];
```

A `weighted` split becomes an `exclusive` split. The weights stay on the branches.

0.5.0:

```
(request)
    =|:weighted|=>[
        -|:calls {weight: 3}|->(cached:tool) {
            output: "hit",
        },
        -|:calls {weight: 1}|->(fetched:tool) {
            output: "miss",
        },
    ];
```

0.6.0:

```
(request)
    =|:exclusive|=>[
        -|:calls{weight: 3}|->(cached:tool {
            output: "hit",
        }),
        -|:calls{weight: 1}|->(fetched:tool {
            output: "miss",
        }),
    ];
```

#### Data between fields

A `feeds` edge with `value` and `into`, and the `<-` marker on the receiving field, are gone. A field now gives a value with `~|:data {expression}|~>`, and a field takes one with `<~`. The value moves from the edge to the field that gives it.

0.5.0:

```
(root)-|:calls, :feeds {value: source.input, into: target.input}|->(lookup:tool) {
    input: <-,
    output: {attempt: self.input.attempt},
};
```

0.6.0:

```
(retrying)-|:control|->(root:task {
    input: ~|:data {retrying.input}|~>,
    output: finish.output,
});
(root)-|:calls|->(lookup:tool {
    input: <~,
    output: {attempt: self.input.attempt},
});
```

Bare `<~` takes the field of the same name from the step before. `<~|output|~` takes another field, `<~|(search).output|~` takes from a named vertex, and `<~|output|~>` takes a value and gives it onward. A `feeds` edge reports "use data". The `<-` marker has no hint and reports "expected expression", and it is reported first.

#### Loops

The cycle edge `~|...|~>` is gone. A loop is a `control` edge that returns to a vertex earlier on its own path. `guard` and `max_traversals` stay on that edge. The old form has no hint and reports "expected `;` after a graph statement".

0.5.0:

```
(check)~|again:next {when: source.output.retry, max_traversals: 3}|~>(lookup);
```

0.6.0:

```
(check)-|again:control{guard: source.output.retry, max_traversals: 3}|->(lookup);
```

#### Definitions

A definition header names `vertex`, `edge`, `split`, `join` or `schema`. Property descriptors hug the construct and field descriptors are the body inside the parentheses. A `trait` is a `schema`, and it is `on` `vertex`.

0.5.0:

```
+(retrieval:trait) {considered: {type: "number", required: true}}
    -|:on|->(node);
+(doc_search:node)
    -|:extends|->(tool)
    -|:has|->(retrieval);
```

0.6.0:

```
+(retrieval:schema {considered: {type: "number", required: true}})
    -|:on|->(vertex);
+(doc_search:vertex)
    -|:extends|->(tool)
    -|:has|->(retrieval);
```

#### Scorer steps

0.5.0:

```
(quality:scorer) {
    steps: [
        {when: context.output == null, score: 0},
    ],
    score: 1,
};
```

0.6.0:

```
(quality:scorer {
    steps: [
        {guard: context.output == null, score: 0},
    ],
    score: 1,
});
```

A counted step, `{repeat: n, steps: [...]}`, is written `{instances: n, steps: [...]}`.

#### Patterns

A pattern is written between slashes with a quantifier, and the matched vertex is named and selected after the closing slash. The `?<...>` form and its `@` marker are gone.

0.5.0:

```
(summary:node) {
    size: ?<(a)-|:next|->(@:node)>.size,
};
```

0.6.0:

```
(summary:vertex {
    size: /:all (a)-|:control|->(found:vertex)/.(found).size,
});
```

#### Comments and strings

- `//` no longer starts a comment. Write `#`.
- In a quoted string a backslash is an escape. `\"`, `\\`, `\n`, `\t` and `\r` are accepted and any other backslash is an error, so write `\\` for a backslash. Multi-line strings and heredocs take backslashes as written.
- `format` takes `{{` and `}}` as literal braces.

#### World provider

- `relation` is `hyperedge`. Its `incidence` edges are unchanged.
- The `intent` kind is removed, along with the functions `express`, `expression`, `expression_candidates`, `refer`, `remember` and `unmentioned`. Write what a speaker says as a `statement` or a `sentence` with a split wherever the wording varies. `mentioned` and `reference` are the new functions for what a message is about. These removals have no hint.
- A `setting` lists its walks inside its parentheses, as a `subgraph` does. `(trip:setting {nodes: [(traveler), (booking)], edges: []})` becomes `(trip:setting (traveler), (booking))`.

### Provider lines

Every shapefile now declares the providers it is written with, one root statement each:

```
(agent:provider);
(braintrust:provider);
(world:provider);
(time:provider);
```

- `agent` supplies `agent`, `task`, `tool`, `llm`, `span`, `function` and `scorer`, and the functions `tokens`, `attachment`, `noise`, `json` and `decimal`.
- `braintrust` supplies `dataset`, `case`, `experiment`, `facet` and `automation`. It brings `agent` with it. `bts write traces` needs it.
- `world` supplies walks, sentences, entities, personas, series and the text functions.
- `time` supplies `timer` and `clock`.

A 0.5.0 shape needs `(agent:provider);` and `(braintrust:provider);`, plus `(world:provider);` if it uses world kinds. A kind or function of a provider the shape does not declare is an error that names the line to add. One declaration covers every file of a module. A shape with no declaration is checked against the language alone.

The whole of the 0.5.0 README shape, migrated:

```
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

### Timing

The span field `wait` is removed. A step that used `wait` now has a `timer` written before it in the flow. Declare `(time:provider);` to use one. The old field reports "unknown field `wait`" and says to put a `timer` vertex before the step.

0.5.0:

```
(reconcile)
    -|:next|->(signoff:task {name: "clinician_review"}) {
        input: assemble.output,
        wait: range(30, 240),
    };
```

0.6.0:

```
(reconcile)
    -|:control|->(unread:timer{duration: {amount: range(30, 240)}})
    -|:control|->(signoff:task{name: "clinician_review"} {
        input: assemble.output,
    });
```

A `timer` vertex is a stretch of time. `timer{rate: "2/m"}` varies around that pace. `timer{duration: {amount: 90, unit: "s"}}` is exact. A length of time is an `amount` with its `unit`, the unit is `ms`, `s`, `m`, `h` or `d` and is seconds when left out, and the amount may be an expression such as `range(30, 240)`.

The rest of the time provider is new and nothing in a 0.5.0 shape has to change for it:

- Timing inside a composition is a graph of its own. It states which actions it times with `-|:times|->(action)` and is composed beside a `(clock:clock)`.

```
+(typing:graph
    -|:entry|->(ready:vertex)
        -|:user_act|->(composing:timer{rate: "2/m"})
            -|:user_act|->(composing),
    (composing)-|:exit|->,
)
    -|:times|->(user_act);

(talk:composition
    (clock:clock),
    (shopper:customer),
    (keys:typing),
    (desk:assistant),
);
```

- A `rate` on a component of a composition is a number, a weight. A text rate such as `rate: "2/m"` on a component is an error that points to `timer`.
- `clock.now` and `clock.elapsed` can be read inside a composition that holds a `(clock:clock)`.
- A timer can state `after`, how far into the run it is entered, when it is a state of a timing graph that a `system` holds. See [Mock the systems tools reach](#mock-the-systems-tools-reach).
- A composition can be a component of another composition, in generated agents as well as in data.
- A shape can state how often an agent starts. Write a graph whose timer loops through the `start` action and join it to the agent with a `control` edge:

```
+(opening_hours:graph
    -|:entry|->(between:timer{
        rate: "20/h",
        dist: "business",
    })
        -|:start|->(between),
    (between)-|:exit|->,
)
    -|:times|->(start);

(shift:opening_hours)
    -|:control|->(support);
```

`bts write traces` with neither `--count` nor `--rate` then uses it.

### CLI

| 0.5.0 | 0.6.0 |
| --- | --- |
| `bts sync automation scorers` and `bts sync automation topics` | `bts sync automations scorers` and `bts sync automations topics`. There is no alias. |
| `--dist linear` | Leave `--dist` out. Traces are evenly spaced, as before. |
| `--dist sine` | `--dist 'sin(pi * t)'` gives the same single peak in the middle of the window, with the moments drawn at random. |
| `--filter 'block.kind != "scorer"'` | `--filter 'part.kind != "scorer"'`. `block.name` is `part.name`. |
| `bts write experiments --dry-run` | `bts write experiments --dry-run --local` |

- `--dist` on `write traces` and `check perf` takes `uniform`, `daily`, `weekly`, `business`, or an expression over `hour`, `weekday`, `day` and `t` in UTC, such as `1 + 0.8 * sin(2 * pi * hour / 24)`. With any of these, traces arrive at irregular moments that follow the rate.
- `write traces` no longer requires `--count` or `--rate` when the shape states how often its agents start. A run with neither and no such graph fails and names the agent. `--count` or `--rate` is used for every agent in place of what the shape states, and `--dist` replaces each `dist`.
- `--start` and `--end` cannot be combined with `--over`.
- `write experiments --dry-run` now reads the synced dataset rows and checks that each scorer is deployed. It needs credentials and a synced dataset, and it fails where a write would. `--dry-run --local` is the 0.5.0 behavior: it reads the cases in the file and contacts nothing. The dry run output has `dataset_source`, which is `remote` or `local`, and a remote dry run adds `dataset_id` and `dataset_version` to each experiment.
- `bts build` follows the provider lines. A shape that declares `braintrust` builds the agent that logs to Braintrust, as before. A shape that declares `agent` alone builds plain code with no Braintrust dependency.
- `bts check syntax` also reports what generation would refuse, so a shape can fail here that used to fail only at `write traces`. A long list of diagnostics shows the first 20 and counts the rest.
- `--from` and `check syntax` also take a directory of `.bt` files, read as one module.

### Generated agents

- An agent module no longer carries its own runtime. All agents of a project share `src/agents/agent_runtime` (`.py` or `.mts`), with `english_data` beside it and `token_count` when an agent counts tokens. The per-agent `<name>_agent_runtime` file is no longer written. Delete it from an old output directory if the build does not.
- `run`, `run_details` and `run_traced` (`runDetails` and `runTraced` in TypeScript) keep their names, and existing calls work unchanged.
- `run_details` takes a logger last:

```python
def run_details(input=_MISSING, *, random_source=random.random, logger=None): ...
def run(input=_MISSING, *, random_source=random.random): ...
def run_traced(logger, input=_MISSING, *, random_source=random.random): ...
```

```ts
export function runDetails(input: unknown = _MISSING, randomSource: () => number = Math.random, logger: any = null)
export function run(input: unknown = _MISSING, randomSource: () => number = Math.random): unknown
export function runTraced(logger: any, input: unknown = _MISSING, randomSource: () => number = Math.random): unknown
```

- An agent that reads the time takes `now` as well, a keyword in Python and the argument before the logger in TypeScript. It says when the run begins.
- An agent built from a shape that declares `agent` alone takes no logger and exports no `run_traced`.
- Each row of `spans` in a detailed result has `start`, in seconds from the start of the run, beside `duration`. Branches of a parallel split report the same `start`, and a parent's `duration` is the extent of its children and not their sum. A scorer span starts where the span it scores ends.
- An `llm` span in a detailed result has `prompt_cached_tokens` and `time_to_first_token` in its `metrics`.

### Trace output

The same shape and seed give different values than on 0.5.0 in these places:

- Row and span ids follow from the seed, the name of the root span and the place of the trace in the run. Writing again with the same `--seed` replaces the rows of the earlier run. Use a different seed to add traces beside an earlier run.
- An `llm` span with no `duration` lasts between 0.5 and 2.5 seconds. It was 0.1 seconds.
- Every `llm` span has `prompt_cached_tokens` and `time_to_first_token` in its `metrics`, unless the shape writes them.
- `tokens` counts a chat message by its content and by the name and arguments of each tool call, and not by the JSON around them. A list of chat messages adds 3 for each message and 3 for the reply. `prompt_tokens`, `completion_tokens` and `tokens` on `llm` spans change with it.
- Branches of a `parallel` split start together, and a join starts when the arrivals it waits for are over. Traces with parallel work are shorter than before.
- An expression that reads inside an attachment sees `filename`, `content_type` and `key`. The `type` key is gone, and a token count over an attachment counts those three.
- A step that had a `wait` is placed by its timer.

### Rust and wasm APIs

wasm:

- A source needs its provider lines, like any shape.
- `GenerateOptions.distribution` is a string that takes what `--dist` takes. `"linear"` and `"sine"` are rejected.
- `AttachmentDescriptor.path` is optional.
- A source may be a string or a map of file names to contents, read as one module.
- A build follows the provider lines, as the CLI does.

Rust, `bts_lang`:

- `Node` is `Vertex` throughout, and `Construct` has a `Transition` variant. `Spec.primitives` and `PrimitiveDesc` are `Spec.kinds` and `KindDesc`. The language version is 3.
- `semantics::compile_declared` compiles a module against the providers it declares, and `Model.providers` lists them.
- `ProviderSchema` has `transitions`, `requires` and `joined`, a list of `JoinedProvider`.
- `Environment` has `keeps_time` and `timer`. `Outcome` has a `held` field. `Layout::timers`, `Role::Time`, and `times` on kind descriptions are new.

Rust, `bts_core`:

- The agent kinds and their functions live in `providers::agent`. `providers::braintrust` keeps datasets, experiments, facets and automations and stands on it. Hosts call `validate_declared`, `compile_declared` and `check_declared`.
- `providers::time` exposes `starts`, `Starts`, `timer`, `span`, `after`, `length`, `unit` and `rate`.
- Generation functions such as `generate_filtered` take no format. A format without attachments fails when events are encoded and not during generation.
- `mocking::Model` has no dataset, experiment, facet or automation fields. A provider adds its own with `Model.added`, and Braintrust's are read with `braintrust::resources(&model)`. `DatasetCase` and `DatasetSource` are `Case` and `CaseSource`.
- `data::Request` has `streams`, a list of `Stream`, and `Distribution` is `Even` or `Rate`.
- `experiments::preview` takes a `Request` and an optional client.
- `AgentTarget::tracing` returns an `Option`. `agent::CodeTarget` builds plain agents, and the manifest writer is `providers::agent::manifests`.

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
