# Commands

```sh
bts check syntax support.bt
bts check perf support.bt --count 100 --over 1h
bts check logs --last
bts setup skill codex --scope local
bts update
```

CLI resource selectors, such as `--select 'agent.support'`, use command-line traversal syntax. Within a shape file, use graph references such as `(support)`.

Next: [Configuration](02-configuration.md)
