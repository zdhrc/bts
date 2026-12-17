# Read a shape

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

`search.output` gives an object through an anonymous `data` wire. The braces after the space are the wire's body, the object it gives. Wire properties would hug the kind, as in `data{key: value}`. On `reply.input`, the header `handoff:data` names the wire and `(search).output` selects the giving field. A take ends in `|~`. A relay, such as `input: <~|output|~>`, takes the upstream field and gives its value onward. See [warehouse returns](../../examples/warehouse_returns.bt), where the tools pass the receiving dock from the original scan through the inspection to the refund.

The first two statements declare the providers the shape is written with. Declaring Braintrust brings the agent provider with it, and writing both says what the shape depends on. A shape with no declaration is checked against the language alone.

The agent provider interprets the `agent` `vertex` and every step its entry leads to as a behavior model. During trace generation, the agent does not emit a span itself. Its entry task becomes the trace root. Here `search` is a child of `request` because a `calls` edge reaches it, and `reply` follows `search` along `control`, so it is a child of `request` too.

`tool`, `llm`, and `task` are Braintrust kinds built on the language's `vertex` construct. In mock generation they describe data and spans, not real tool or model calls. The `reply` reads the lookup's actual article, keeping the response consistent with the evidence in the trace.

Next: [Branch and reconcile](02-branch-and-reconcile.md)
