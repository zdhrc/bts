# Call tools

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

Next: [Mock the systems tools reach](02-mock-systems.md)
