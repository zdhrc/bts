# Build a mock agent

Build the same shape into callable Python or TypeScript:

```sh
bts build agent --from support.bt --lang python --out generated/python
bts build agent --from support.bt --lang typescript --out generated/typescript
```

The providers a shape declares decide what is built. `support.bt` declares Braintrust, so its agent logs to Braintrust and its package depends on the Braintrust SDK. A shape that declares `(agent:provider);` alone builds the same agent as plain code. It takes no logger, exports `run` and its detailed form alone, and installs with no dependency except a tokenizer when the agent counts tokens.

Builds use `uvx` for pinned Ruff formatting or `npx` for pinned Prettier formatting. The first uncached build needs network access. Generated Python requires Python 3.10 or newer, and generated TypeScript requires Node.js 24.2 or newer.

Each agent has its own directory under `src/agents/`. Start with `src/agents/support/agent.py` or `src/agents/support/agent.mts`. Look beside it for `contracts`, static system prompts in `prompts`, and standalone operations in `tools/`. Steps that need private workflow functions stay in the agent. Shared systems live in `src/services/` and runtime helpers live in `src/lib/`.

When upgrading an older build, update imports from `agents.support_agent` to `agents.support.agent`. In TypeScript, import from `./src/agents/support/agent.mts`. Rebuild all agents together in a fresh output directory to leave behind unused files from the old layout.

For Python:

```sh
cd generated/python
uv sync
uv run python -c 'from agents.support.agent import run; print(run({"question": "Where are my invoices?"}))'
```

Call `run(input)` to supply an input, or `run()` for the authored fallback. Python also exports `run_details` and `run_traced`, and TypeScript exports `runDetails` and `runTraced`, to inspect spans or attach a Braintrust parent span. The mock executes authored behavior without contacting LLMs or tools. Agent-only shapes require no project or API key to build or run.

An agent that reads the time, from a `clock` or through a `system` that keeps one, also takes `now`, the moment its run begins. Python takes a `datetime`, an ISO 8601 text or seconds since 1970, and TypeScript takes a `Date`, an ISO 8601 text or milliseconds since 1970. Left out, it is the time on the wall.

Authored durations appear in detailed results without delaying execution. Traced spans use actual execution time. Generated agents accept an injectable random source. Values sampled by functions such as `choice` do not reproduce native `--seed` sampling. A world built by walks and series does, when the agent is given the same seed and trace. Local attachments remain unsupported in generated agents.

Next: [Add cases and scorers](05-cases-and-scorers.md)
