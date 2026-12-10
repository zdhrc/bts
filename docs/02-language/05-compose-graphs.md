# Compose graphs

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

Where something is written says who knows it. `order` sits in the composition, so both components read it and the lookup returns what the customer is asking about. `recalled` sits inside `customer`, so it is the customer's own, and the assistant cannot read it. One customer in four remembers the day the order ships, asks about that day, and is answered from the record. See [delivery date dispute](../../examples/delivery_date_dispute.bt), where that customer goes on to dispute the answer.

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

Next: [Call tools](../03-core/01-call-tools.md)
