# Branch and reconcile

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

A graph is a step wherever a vertex is, so a subagent or a retrieval pipeline is declared once and stands between two edges as an instance, to any depth. See [parallel reviewers](../../examples/code_review.bt), [tool loops and escalation](../../examples/incident_response.bt), [a conversation with a subagent](../../examples/parcel_pickup.bt), and [supervisor delegation](../../examples/market_research_brief.bt). The generated skill documents the available kinds, their properties, and runtime constraints.

Next: [Extend a kind](03-extend-a-kind.md)
