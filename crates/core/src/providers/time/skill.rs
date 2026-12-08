//! What the time provider tells authors.

pub const WORKFLOW: &str = r#"## Traffic over time

Real traffic is uneven. A support desk is busy on weekday mornings and quiet at night, and a batch job runs when its schedule says. State how often an agent's traces begin, and how that varies, where the agent is written, so the shape carries its own traffic and a run needs no rate of its own.

Declare the provider with `(time:provider);`. Write one `arrivals` vertex for each agent and lead from it to the agent with a `control` edge:

```
(time:provider);

(traffic:arrivals{
    rate: "20/h",
    dist: "business",
})
    -|:control|->(desk);
```

`rate` is a number over a unit, with `ms`, `s`, `m`, `h` or `d`. It is the average over the window a run covers. `dist` says how busy each moment is. Left out it is `uniform`. `daily` rises and falls over a day, `weekly` is quieter at the weekend, and `business` is busiest in weekday working hours. It also takes an expression over `hour`, `weekday`, `day` and `t`, as in `"1 + 0.8 * sin(2 * pi * hour / 24)"`. The clock is UTC.

A run that states its own count or rate uses that for every agent and leaves the shape's arrivals aside. An agent with no arrivals needs the run to state one.

## Time inside a composition

The components of a composition take turns, and by themselves they take no time to do it. Write a `clock` in the composition and give a component a `rate` in time, and that component takes time before each move:

```
(talk:composition
    (clock:clock),
    (caller:customer{rate: "2/m"}),
    (desk:assistant),
);
```

The caller above speaks twice a minute on average, so about half a minute passes before each thing it says. The time is drawn for each move, short more often than long. The desk has no rate in time, so it answers at once and takes only as long as its spans last. The first timed move of a composition takes no time, so a conversation opens when its trace does.

A `rate` that is a number stays a weight: it says which component moves when several can, and takes no time. When several timed components can move, they all run at once and the first to finish moves. A clock also keeps time for the compositions inside its own. A rate in time with no clock around it is an error.

Use this for the time a person takes to read and reply in a conversation held in one trace.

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
        (caller:customer{rate: "2/m"}),
        (desk:assistant),
    );
```
"#;

pub const DEFINITIONS: &str = r#"## Time graph definitions

An `arrivals` vertex is no step of an agent and emits nothing. It leads to one agent, and an agent is started by one of them at most.

A `clock` vertex is written in a composition. It is no component and takes no action. It holds `now` and `elapsed`, which are read by name as `clock.now` and `clock.elapsed`.
"#;
