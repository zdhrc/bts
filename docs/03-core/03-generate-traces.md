# Generate traces

These workflows use `support.bt`, the shape from [Read a shape](../02-language/01-read-a-shape.md). Preview locally before writing a population:

```sh
bts write traces --from support.bt --count 20 --over 1h --seed 42 --dry-run
```

For live writes, install the Braintrust `bt` CLI separately, select a project with `bt switch`, and set `BRAINTRUST_API_KEY`. The selected project is read from `.bt/config.json`. `BRAINTRUST_API_URL` can override the default API endpoint.

```sh
bts write traces --from support.bt --count 200 --over 24h
```

Use `--rate 20/h` instead of `--count` for a traffic rate, or `--offset 1d` to move the window into the past. `--seed` reproduces sampled values, and `--json` makes the run summary machine-readable.

When a shape has a system, the window controls when traces start, even if the system has no timing graph. Calls from overlapping traces share the same records and clocks. Each tool reads the system at the start of its own span. A lookup can finish before a slowdown and a later call in the same trace can hit it. With even spacing the last trace starts at the window end, including when you request one trace. Its spans can extend into the future if the window ends now. Use `--offset` to leave room for them.

With `--count` alone, traces are evenly spaced across the window. `--dist` makes them arrive at irregular moments, the way requests do, and says how busy each moment of the window is. It takes `uniform`, `daily`, `weekly`, `business`, or an expression over the clock:

```sh
bts write traces --from support.bt --count 500 --over 14d \
    --dist '1 + 0.8 * sin(2 * pi * hour / 24)'
```

The expression reads `hour` (0 up to 24, with a fraction), `weekday` (0 for Monday to 6 for Sunday), `day` (days since the window started) and `t` (0 to 1 across the window), in UTC. It may use `pi`, arithmetic, comparisons, `? :` and the functions `sin`, `cos`, `abs`, `floor`, `ceil`, `round`, `min`, `max` and `clamp`. Only its shape matters, since the number of traces is given: `weekday < 5 ? 1 : 0.2` makes weekends quiet, and `t` ramps traffic up across the window.

A shape can carry its own traffic. Declare the time provider and write a graph whose timer leads back to itself through `start`, joined to the agent it starts:

```bts
(time:provider);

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
    -|:control|->(support);
```

A run with neither `--count` nor `--rate` then writes each agent's traces at its own rate, placed by its own `dist`:

```sh
bts write traces --from support.bt --over 7d
```

`--count` or `--rate` on the command line is used for every agent in place of what the shape states, and `--dist` replaces each `dist`.

Row and span ids follow from the seed, so writing a shape again with the same `--seed` replaces the rows of the earlier run and adds none. Give the window as `--start` and `--end` as well and the timestamps are the same too, so the two runs are identical. A window given with `--over` ends now, so it moves with the clock. A write that fails part way says how many rows were written, and running it again with the same seed completes it.

Next: [Build a mock agent](04-build-a-mock-agent.md)
