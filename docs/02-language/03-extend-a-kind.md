# Extend a kind

A definition starts with `+` and is written like a `vertex`: its header holds property descriptors, its body holds field descriptors, and an `extends` `edge` names its base. Kinds can add schemas to built-in kinds or provider definitions. For example, append this to `support.bt`, the shape from [Read a shape](01-read-a-shape.md):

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

The provider's `llm` kind uses this to count tokens. Every `llm` step gets `prompt_tokens`, `completion_tokens` and `tokens` in its `metrics` without writing them. It also gets `prompt_cached_tokens`, the share of the prompt its opening system messages take, and `time_to_first_token`, a share of how long the call took, and Braintrust works out cost from the model and these counts. A step with no `duration` takes between half a second and two and a half seconds. Writing `metrics: {time_to_first_token: 0.2}` replaces that one value and keeps the rest. Chat messages are counted the way a model counts them: the content of each message and the name and arguments of any tool call, and not the JSON around them. See [mortgage prequalification](../../examples/mortgage_prequalification.bt).

The world provider builds the setting an agent works in. A `walk` stands beside the agent, and the steps under it say how one instance is put together. A `sentence` is a walk whose parts add up to one clause, with a split wherever there is more than one way to say it. A `list` has one item for each step, such as the policies an agent works under. The agent reads them by name, a walk emits no spans, and the same seed builds the same world in generated data and in a generated agent. See [subscription billing support](../../examples/subscription_billing_support.bt).

A world holds more than sentences. A `fact` is one value and an `entity` has attributes, so a tool result and the reply that quotes it come from the same place, and a `hyperedge` joins entities that belong together. A walk can be a step of another walk, a `persona` says its sentences its own way, and a world reads the agent's input, so the world a caller meets depends on who is calling. A `population` is an entity that is one of many, such as the customers of a shop: each trace draws a member, a few of them far more often than the rest, and a member has the same name, id and plan whenever they come back. A `series` is several traces in a row that share an identifier, such as the turns of one conversation, of a fixed or a varying number of turns. See [subscription billing support](../../examples/subscription_billing_support.bt) and [invoice extraction](../../examples/invoice_extraction.bt). A generated agent that reads a world takes `seed` and `trace`, and with those of a data run it is that trace.

The provider writes what people say as graph. A `statement` is one sentence written as its grammar, and a `sentence` is built from parts, with a split wherever there is more than one way to say it, so it is worded differently from trace to trace. A `compound` joins sentences, and a `condition` gives one an `if` clause. A message with several pieces, such as a request and the reason for it, is a composition: a speaker graph says each piece as a `say` action and the `message` graph accepts the orders that make a message. None of these emits a span. See [flight change](../../examples/flight_change.bt) and [hotel late arrival](../../examples/hotel_late_arrival.bt).

Next: [Match, generate and rewrite](04-match-generate-rewrite.md)
