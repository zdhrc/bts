# Configuration

`.bt/config.json` is the shared `bt` project context. Its `project` and `project_id`
select the project for generated scorers and live writes.

`.bt/bts/config.toml` (scaffolded by `bts init`) controls runtime behavior:

```toml
[log]
level = "info"            # run log verbosity: off, error, warn, info, debug, trace, or a tracing filter directive
keep_runs = 20            # run log files kept before the oldest are pruned

[http]
request_timeout = "30s"   # per-request timeout for Braintrust API calls
```

Everything is optional and shown here with its default. The `BTS_LOG` environment variable overrides `log.level` for a single run, `BTS_LOG=debug bts write ...`, and `off` disables the run log entirely.

Next: [Browser (wasm)](../05-browser/01-wasm-api.md)
