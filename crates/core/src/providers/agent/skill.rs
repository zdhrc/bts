//! What the agent provider tells authors about its kinds.

pub const GRAPH: &str = r#"## Agent graph definitions

Put configurable defaults in agent parameters and allowed values in choices, for example `parameters:{policy:"check"},choices:{policy:["promise","check"]}`. Read `app.parameters.policy` from the task. Eval and experiment parameters override defaults. Put structured scorer diagnostics in evidence, for example `evidence:{observed:context.output}`. Use context in callable scorers so the same checks run without an enclosing trace. Reference constant prompt fields in defaults, for example `parameters:{model:instructions.model,message:instructions.system}`. These snapshot the authored fields during generation. For shared state use a system keyed by the entity id. Calls observe state on entry and apply accepted actions in simulation order. A fresh simulation starts with fresh records.

Before choosing span names, describe the relationship that determines the outcome. Which things have an identity of their own? What can happen more than once? Which observation makes the next action possible? Sketch the smallest case in which changing one relationship changes the result.

Use that sketch to choose what belongs in the graph. A relationship shared across cases can be declared once and queried from several steps. A relationship learned during a run needs evidence from that run. Carry its participants' identities and the observed value to the decision that consumes them. Check whether adding another participant would require editing the decision or just supplying new data. In a dry run, follow one changed relationship all the way to the action and its reported outcome.

A shape declares each provider it is written with in a statement of its own at the top of the file, and gets the kinds and functions of those providers and no others. Write `(agent:provider);` for the following definitions. A shape that declares the agent provider and no provider that keeps a trace builds an agent that runs by itself and logs nowhere. Extend these kinds with new definitions rather than redefining them. Vertex properties configure instances, while vertex bodies hold fields. Properties hug the kind with no space and the body follows a space inside the parentheses, as in (search:tool{name: "search"} {input: request.input}). The same holds on an edge, a split and a join, as in -|:control{guard: source.output.found}|->. A span body takes only the fields its kind declares. Put values that a shape computes for its own expressions under local, for example local: {route: range(0, 1)} read as self.local.route. The local field is never emitted.

An agent describes a behavior graph and does not emit a span. Give it input and output fields and one unconditional control edge to a task or span entry. The entry input references the agent input. Every step the entry leads to belongs to the agent. A calls edge schedules its target like control and goes down a level, so the target is a child span of its source. Steps that follow along control edges stay on that level. The first step after the entry needs a calls edge. To continue beside a nested task, draw control from that task itself, after the steps inside it.

An agent can declare invocation defaults as `parameters: {mode:"full", retry:true, limits:{attempts:3}}` and constrain string options with `choices: {mode:["full","brief"]}`. Read `app.parameters.mode` on the path of agent `app`. Defaults are constant strings, numbers, booleans or objects. Supply all fields of an object when overriding it. Generated agents accept parameters after input.

Control edges schedule steps, data edges supply fields marked <~, splits route branches and joins combine arrivals. Cycles create fresh occurrences with an execution budget and optional max_traversals. Read grouped results through context.arrivals and reductions through context.accumulator.

A repeated turn can carry the session forward through its output. For a task named `turn`, `len(context.history.turn)` counts its completed occurrences. On the first iteration the history is empty. On later iterations, if the task returned a `session` field, the previous state is `context.history.turn[len(context.history.turn) - 1].output.session`. The next decision can use that state alongside facts from the world. The same history holds the input and output of an LLM step. Appending its previous reply to its previous message list retains the transcript and tool evidence even when the number of turns is unknown. A return edge can be guarded on unresolved work, with a separate exit when the interaction is settled.

A model that chooses a tool is written with a `tool_call` edge from the `llm` step to the `tool` it calls. A `control` edge to a tool still means the agent ran it without being asked. Write the arguments as the `input` of the tool and what the tool returns as its `output`, as on any tool. The reply of the `llm` is then an assistant message whose `tool_calls` lists the call with an id, the name of the tool and its arguments as text, and the tool span takes those arguments as its input. Leave `output` off the `llm` when the model says nothing beside the call. What you do write there is the `content` of the message, and a message you write in full keeps its fields and gains the calls. An `llm` that calls several tools at once points at each from a `parallel` split. A call the model may or may not make sits in an `exclusive` or an `inclusive` split with a `guard`, and the guard is decided when the model replies, so draw any chance on the `llm` itself, as in `local: {route: range(0, 1)}` and `guard: plan.local.route < 0.5`. A `weight` cannot choose a `tool_call`.

Every `llm` of a thread lists the tools the thread can call under `metadata.tools`, in the form a chat API takes them: a name, the `description` the tool states, and the parameters. A tool of a system takes its parameters from the fields its action declares, and any other tool from the arguments it is written with. Write a `description` on each tool a model calls so the definition reads whole.

```
(plan:llm{name: "plan_change"} {
    input: [
        {role: "system", content: "Help the traveler."},
        ...context.actions,
    ],
})
    -|:tool_call|->(lookup:tool{name: "lookup_booking"} {
        input: {booking: booking.attributes.id},
        output: booking.attributes,
    })
        -|:control|->(answer:llm{name: "answer"} {
            output: {role: "assistant", content: "Your booking is confirmed."},
        })
```

The messages so far are the `thread` of the `llm` that called: its own input, its reply with the calls, and one `tool` message for each call that was made, carrying the id and the output of the tool as text. An `llm` that follows a called tool and writes no `input` continues that thread, as `answer` does above. Read it by name to add to it, as in `input: [...plan.thread, {role: "user", content: "Be brief."}]`. The thread is read whole, so spread it or use it as the input, and index the list it is spread into. A step that calls tools keeps each call under `local` by the name of its tool, so `plan.local.lookup.arguments` reads what was asked, and that name is taken in `local`.

A tool that stands in front of something the agent does not own names that thing with the `system` property, which refers to a `system` vertex. The system is mocked whole and is written like a composition. Its body is what it holds when a run starts, written out in full, such as a table of records by key. Inside its parentheses are the graphs that say how it behaves, each an instance of a graph kind, and a `clock` when one of them keeps time. Declare each thing a tool can ask as an action, an edge kind that extends `action` with the fields it is asked with, and name the tool after it. The tool states its `input` and a `description`, and no `output` or `error`, because the system answers.

A graph of the system that accepts actions answers the calls. The edges for an action are tried in the order they are written, and an edge is taken when its graph stands in the state the edge leaves and its `guard` holds. The body of the edge is a guarded update. `reply` is what the tool gets back. `error` is what the tool is told when the guard fails, and the model is then told it in place of an output. Every other entry changes something the system holds: a key that is a field gives the field a new value, as in `sold: sold + 1`, and a key that is a place inside a field changes that place, as in `bookings[change_flight.booking].window: "closed"`. An edge that states only `error` refuses the call when it is taken, so write a fault as such an edge ahead of the one that serves. Inside an edge read what the system holds by its bare name and what the tool asked with by the name of the action. Every value is worked out from what the system held before the call. An edge may lead to another state, and a call that no edge takes from the state the graph stands in is refused.

A call the system refused has an `error` and no `output`, so a step that reads the output checks first, as in `fill.error == null ? fill.output.drug : "nothing"`. A read inside the missing output stops generation and says so. Parentheses name a vertex, so a condition inside a condition is grouped with `${ }`.

What a system holds lives for one run. Every run starts from what the body states. Calls from overlapping traces read and update records when their tool spans start. A later trace can reach the system first. Calls at the same instant go in trace index order. Draw what varies between traces on the agent's side, such as which record is asked for.

A graph of the system that accepts nothing and whose states are timers is a timing graph, described with the time provider. It says what holds of the system at each moment of the run, and a step reads it by name, as in `duration: reservations.health.latency`. That is the only read of a system a step makes. A value a state draws, such as `latency: range(0.1, 0.3)`, is drawn where it is read, so two reads are two draws. Read it once where one call should see one number.

How long a call takes is written wherever it reads best. A tool states its own `duration`, as any step does. An edge that answers a call states `duration` beside `reply` or `error`, so one outcome takes its own time, as in `duration: 30` on the edge that times out. The system states `duration` as a property, as in `(reservations:system{name: "reservations", duration: health.latency} ...)`, for every answer no edge times. On an edge and on the system the value is written in the system's terms, so a timing graph is read by its bare name. The tool's own word comes first, then the edge that answered, then the system.

```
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

(plan:llm{name: "plan_change"} {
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
```

Use the world to draw the initial request. A caller can replace it. Take identifiers from the actual task input, then use the lookup reply for the record ID, price and other facts that drive later actions. Try two explicit inputs with the same seed. Check that each lookup, write and final answer belongs to the requested record.

When callers can supply unknown IDs, check `contains(records, request.id)` before indexing. A key with a null value still exists. Model a missing record as a separate outcome.

Give a write a refusal path for missing stock, exhausted allowances or duplicate requests. A read-only request should skip the write. Only promise a side effect after a tool confirms it. Model the time spent on a failed call too. A timeout can take longer than a success.

A generated agent keeps each system as a module of its own, named by the `name` of the system. The module defines a `System` class with one method per tool and the tool's `description` as its comment. The agent calls the module functions, which share one instance. Each call advances the timing graphs to the call time. Records, clock resets and pending draws persist across runs. For an independent simulation, pass `systems={"reservations": reservations.System()}` to Python `run`. Reuse that instance to share state across runs. TypeScript takes the overrides as the last argument, keyed by the imported system name. A reply is a snapshot. Editing it leaves the stored record alone. Its clock starts with the first run, and the caller says when a run begins with `now`. A tool reached by a `control` edge can name a system as well.

A conversation can also be written as two graphs that are walked together. Each side is a graph kind whose states are joined by the messages it emits and accepts, which are edge kinds that extend `action`, and a `composition` holds one instance of each. Reach the composition with a `calls` edge from a task. A state that is a span, such as an `llm` or a `tool`, is emitted under that task each time the conversation reaches it, and a state that is a plain `vertex` emits nothing, so write the agent's side with spans and the other side without. `context.actions` is the conversation so far. `context.history` followed by the name of a state lists a record for each earlier time that state ran, with its `input` and `output`, and is empty before it has run. A step that may come before or after another reads it that way, as in `len(context.history.notice) == 0 ? "scheduled" : context.history.notice[len(context.history.notice) - 1].output.status`. Give each message a `role` and a `content` field and spread the list into an `llm` input after the system message. An `llm` span reports its messages the way a chat API takes them: of each message in its `input` and of its `output`, only `role`, `content`, `name`, `tool_calls` and `tool_call_id` are emitted. What else an action carries, such as its `kind`, its `component` and fields like an order id, stays readable in the graph and is left out of the span. The composition rule of the language reference has the syntax and what compiles. A generated agent needs components that take turns, one accepting edge for an action at a state, and only clock guards on accepted actions. See `time.md` for shared action windows.

A graph is a step wherever a vertex is. Write it inline, as `(triage:graph ...)`, or declare it once with `+(triage:graph ...)` and write an instance wherever it is needed, as `(first:triage)`. Control that arrives starts at its `entry`, and what follows the graph runs once an `exit` is reached. The graph emits no span of its own. Its steps are emitted where it stands, so a graph reached by `calls` puts them under the caller, and a graph that should be one unit in the trace starts with a `task` that calls the rest. A graph may hold instances of other graphs to any depth, and each instance has steps of its own, read from outside through the instance as `(first).(lookup).output`. Inside a definition, a name it does not declare is looked up where the instance stands, so one definition serves every agent that has a `request` or a record of that name. This is how a subagent, a retrieval pipeline or a review that several agents share is written once. A definition takes parameters as properties. It declares each one, provides it to its steps as a context key, and every instance sets it, as `+(critique:graph{lens: {type: "string", required: true}} ...)-|:provides{lens: {type: "string", value: self.props.lens}}|->(context);` with steps that read `context.lens` and instances written `(first:critique{lens: "security"})`. An agent may enter a graph directly, as `(agent)-|:control|->(run:triage)`. The first step of the graph is then the root span, so it is a `task` that calls the rest, and nothing follows the graph. A `vars` written in a graph that its `entry` does not lead to is a state variable of the graph: it takes no action, its fields are worked out once for the trace, and the steps of the graph read it by name, as in `(brief:vars {lens: "security"}),` on a line of its own before the `entry`. A dataset case may take a step inside a graph as its `source`, as in `source: (run).(lookup)`, when the step runs once in every trace. A step that is written once in a definition is one function in a generated agent when its instances differ only in what they are passed.

Scorer vertices supply a score expression or judge object and optional lang and file properties. Callable scorers read context.input, context.output, context.expected and context.metadata. To share deterministic preprocessing, extend `vars` and declare the scorer keys the kind requires from context. Connect its fields to other vars with unconditional field wires. Read the final field in each scorer. Each invocation supplies its own context. Guard reads of expected when scoring live traffic.

For per-claim checks, use the world provider with a `list` walk. Feed its `each` split from a scorer input such as `extract.items` where `extract` requires `output` and reads `context.output`. Guard the edge to a `given` step with `context.item.active` and give `context.item.verified`. Two scorers can now read the same definition. Use `len(checks.items) > 0 && !contains(checks.items, false) ? 1 : 0` for all active claims verified and `contains(checks.items, true) ? 1 : 0` for any verified claim. Both score an empty list as zero.

These are mock behaviors. Tool and llm vertices describe emitted data rather than calling external services. Syntax validation does not guarantee that runtime expressions succeed.

"#;
