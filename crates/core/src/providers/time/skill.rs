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
"#;

pub const DEFINITIONS: &str = r#"## Time graph definitions

An `arrivals` vertex is no step of an agent and emits nothing. It leads to one agent, and an agent is started by one of them at most.
"#;
