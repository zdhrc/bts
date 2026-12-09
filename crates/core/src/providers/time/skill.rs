//! What the time provider tells authors.

pub const WORKFLOW: &str = r#"## Timers

Declare the provider with `(time:provider);`. A `timer` vertex is a stretch of time. It states how long it takes in one of two ways:

- `rate` is a number over a unit, as in `rate: "2/m"`, with `ms`, `s`, `m`, `h` or `d`. The time varies around that pace and is drawn on each visit, short more often than long.
- `duration` is an exact length, an `amount` with a `unit` of `ms`, `s`, `m`, `h` or `d` that is seconds when left out, as in `duration: {amount: 90, unit: "s"}`. The amount may be an expression, as in `duration: {amount: range(30, 240)}`.

Between two steps of a flow, a timer makes the next step start that much later:

```
(intake)
    -|:control|->(queue:timer{
        duration: {amount: range(2, 10), unit: "m"},
    })
    -|:control|->(review);
```

## Timing a composition

The components of a composition take turns, and by themselves they take no time to do it. Timing is a graph of its own. Its states are timers, its edges are the actions of the other components, and its definition says which actions it times with `-|:times|->`:

```
+(typing:graph
    -|:entry|->(ready:vertex)
        -|:customer_says|->(composing:timer{rate: "2/m"})
            -|:customer_says|->(composing),
    (composing)-|:exit|->,
)
    -|:times|->(customer_says);
```

Compose it with the components it times, beside a `clock`:

```
(talk:composition
    (clock:clock),
    (caller:customer),
    (desk:assistant),
    (keys:typing),
);
```

An action that is timed happens when the component that emits it, the one that accepts it and the timing graph are all ready. The timing graph is ready where it has an edge for the action, and the action waits until the timer that edge leaves has run out. Above, `ready` is a plain vertex, so the first thing the customer says is at once. Each later one leaves `composing` and takes about half a minute. The desk is timed by nothing, so it answers at once and takes only as long as its spans last.

A timing graph is defined once and composed wherever that timing applies, so two conversations that hold a `typing` share one profile. It times any action kind derived from the one it names. It takes no part in the action: the action is still seen by the composition, and a component that times an action neither emits nor accepts it. It needs no exit of its own to let the composition finish. It is composed beside the component that emits the action, in the same composition, and timing an action that no component beside it emits is an error.

When several timed actions can happen, their timers run at once and the first to finish goes. The others keep the time they have left while their action stays possible, and give it up when it does not. A step that waits on no timer goes first and takes no time. A `rate` on a component is a number, a weight that says which component moves when several can.

A timer may also be a state of a component itself. A step of the component that leaves that state waits until its time is up, which is an action it emits or a `control` edge. An action the component accepts and an exit take no time, so a timer left only by those is an error. A timer holds either a step of its component or an action it times, and not both.

A timer in a composition measures against a `clock` in that composition or in one around it. Without one it is an error.

## Timing a system

A `system` of the agent provider is mocked whole, and how it keeps up over a run is a timing graph it holds. The graph accepts nothing and times nothing. Its states are timers and plain vertices joined by `control` edges, it moves by the clock of the system alone, and the body of each state says what holds while the system stands in it:

```
+(load:graph
    -|:entry|->(steady:vertex {latency: range(0.1, 0.3), failing: false})
        -|:control|->(backlog:timer{
            after: {amount: 2, unit: "h"},
            duration: {amount: 15, unit: "m"},
        } {latency: lognormal(1.0, 0.4), failing: chance(0.3)})
            -|:control|->(steady),
);

(reservations:system{name: "reservations"} {bookings: {}}
    (clock:clock),
    (health:load),
);
```

A timer state takes two lengths of time. `after` is how far into the run the state is entered, measured from the start of the clock, and it is entered once. `duration` is how long the state lasts before the graph moves on. So a fault that starts two hours in and lasts a quarter of an hour is one timer with both. A timer with a `rate` and no `duration` lasts a time that varies around that pace. A plain vertex lasts until the state after it is entered. The lengths are fixed, so the amount is a number.

Read the state the system stands in by the name of the graph and a field, as in `reservations.health.latency` on a step or `health.failing` in the guard of an edge that accepts a call. The field is worked out again at each read, so a `chance` or a `lognormal` there is drawn for each call. Every state of the graph states each field that is read.

The clock of a system starts where the window of a run starts. Generated data takes that from `--start` or from the end of the window less `--over`. A generated agent starts the clock with its first run and takes when each run begins from `now`.

## Layering

A composition can be a component of another, so timing can be given at each level: one timing graph for each side, and another for the two together.

```
(talk:composition
    (clock:clock),
    (caller_side:composition
        (caller:customer),
        (keys:typing),
    ),
    (desk_side:composition
        (desk:assistant),
        (outbox:sending),
    ),
    (wire:line),
);
```

An action is timed once in each composition. An action timed at two levels waits for both.

## Starting an agent

Real traffic is uneven. A support desk is busy on weekday mornings and quiet at night. State how often an agent starts where the agent is written, so the shape carries its own traffic and a run needs no rate of its own. A graph whose timer leads back to itself through `start` starts the agent it leads to, once each time round:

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
    -|:control|->(desk);
```

`rate` is the average over the window a run covers. `dist` says how busy each moment is. Left out it is `uniform`. `daily` rises and falls over a day, `weekly` is quieter at the weekend, and `business` is busiest in weekday working hours. It also takes an expression over `hour`, `weekday`, `day` and `t`, as in `"1 + 0.8 * sin(2 * pi * hour / 24)"`. The clock is UTC.

A run that states its own count or rate uses that for every agent and leaves what the shape states aside. An agent that nothing starts needs the run to state one.

## Reading the clock

A clock tells the time. `clock.now` is the time of day in UTC, as text such as `2026-03-04T09:15:02.118Z`. `clock.elapsed` is the number of seconds since the composition started. Read them in a state of a component:

```
-|:caller_says|->(lookup:tool{name: "opening_hours"} {
    input: {
        day: "today",
        asked_at: clock.now,
        waited: clock.elapsed,
    },
    output: {open: true},
})
```

Each read tells the time where its span has got to. That is the start of the span for its input and metadata. For its output it is the moment the steps inside the span are over, which for a span with nothing inside is its start. The same read in two spans gives two times. Generated data takes the times from the trace it writes, and a generated agent takes them from the time its run reports.

Write a read as the whole of a field, or as an entry of an object or a list in one. It cannot be compared, added to or put inside text. A field that only hands a read on, such as `started: lookup.input.asked_at`, is fine.

Read a clock inside its composition. For how long the whole composition took, read the clock in the composition's own body and read that field from outside:

```
(call:task{name: "call"} {
    output: {
        took: talk.took,
    },
})
    -|:calls|->(talk:composition {took: clock.elapsed}
        (clock:clock),
        (caller:customer),
        (desk:assistant),
        (keys:typing),
    );
```
"#;

pub const DEFINITIONS: &str = r#"## Time graph definitions

A `timer` vertex states a `rate` or a `duration`, and not both. It emits no span. A length of time is an object of an `amount` and a `unit`. A timer that is a state of a timing graph a `system` holds may also state `after`, a length of time from the start of the clock, and a body of fields that hold while the system stands in it.

A graph that times actions states each with `-|:times|->`. The `start` action is the time provider's own. A graph whose timer loops through `start` is no step of an agent. It leads to one agent with one `control` edge, and an agent is started by one such graph at most.

A `clock` vertex is written in a composition. It is no component and takes no action. It holds `now` and `elapsed`, which are read by name as `clock.now` and `clock.elapsed`.
"#;
