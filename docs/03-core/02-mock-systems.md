# Mock the systems tools reach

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

What a system holds lives for one run. `bts write traces` starts each run from the records in the shape. Overlapping traces share those records and the system’s clocks. Each call reads and updates the system when its tool span starts. Ties follow trace index order.

Suppose one traveler starts a conversation at 9:00 and asks to change `QX7T2M` at 9:03. Another starts at 9:01 and makes the change at 9:02. The second traveler gets the booking. The first gets a refusal at 9:03, even if the second conversation is still going.

How the system keeps up is a graph too. A graph of the system that accepts nothing and whose states are timers is a timing graph. It moves by the clock of the system alone, and each of its states says what holds while the system stands in it. A timer takes `after`, how far into the run it is entered, and `duration`, how long it lasts, each an amount with its unit. A step reads the state the system stands in by the name of the graph, as in `reservations.health.latency`, and every state of that graph states the field. Above, every call is slow from two hours into the run until a quarter of an hour later. The clock starts where the window of the run starts, so `--start` and `--end` put the run at any moment you want. A value a state draws, such as `latency: range(0.1, 0.3)`, is drawn where it is read, so two reads are two draws. Read it once where one call should see one number.

How long a call takes is written wherever it tells the story best. A tool states its own `duration`, as above. An edge of the system states `duration` beside `reply` or `error`, so one outcome takes its own time, as in `duration: 30` on an edge that times out. The system states it once as a property, as in `(reservations:system{name: "reservations", duration: health.latency} ...)`, for every answer no edge times. On an edge and on the system a timing graph is read by its bare name. The tool's own word comes first, then the edge that answered, then the system.

The built agent keeps the system apart from itself. `bts build agent` writes a module named after the system, here `reservations`, with a `System` class and a method for each tool. The module functions call one shared instance. Each call advances the timing graphs to the call time, keeping earlier clock resets and pending draws. For independent records and clocks, pass `systems={"reservations": reservations.System()}` to Python `run`. TypeScript takes an optional final argument such as `{ reservations: new reservations.System() }`. Keep the instance to share it across agents. Earlier replies keep their original values. The tool step of the agent logs the request, calls that function and logs what came back, so swapping the module for a client of the real system changes nothing else. The module keeps what calls change for as long as it is loaded, and its clock starts with the first run. Pass `now` to say when a run begins, as in `run(input, now="2026-03-02T10:05:00Z")`, and a later run finds the system that much further on. Explicit starts may overlap or coincide. A start before the last run on that clock raises an error. Pass a fresh instance to replay an earlier time. See [a pharmacy refill desk](../../examples/pharmacy_refill.bt), where a fill uses up a refill and a backlog makes calls slow and some of them time out. See also [warehouse returns](../../examples/warehouse_returns.bt), where a parcel scanned twice is refused its second refund, [underwriting triage](../../examples/underwriting_triage.bt), where a referral queue fills up, [parallel reviewers](../../examples/code_review.bt), where a pull request takes one review, and [a visit note scribe](../../examples/visit_note_scribe.bt), where a formulary counts its lookups.

Next: [Generate traces](03-generate-traces.md)
