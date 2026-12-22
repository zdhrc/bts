//! The Braintrust demo authoring workflow.

pub const WORKFLOW: &str = r#"## Authoring realistic Braintrust data

Use this workflow for demos and exploratory Braintrust data. Aim for high-fidelity data that is nearly indistinguishable from the company's real workflow. Design backward from a useful investigation, then build forward from plausible interactions. Follow these phases for a real agent, a partly known company, or an invented use case. The evidence available and the decisions within each phase will differ. A throughput benchmark has a different goal and does not need to follow this story.

### 1. Choose the viewer's question

Choose who will inspect the data, such as a product manager, engineer, or domain expert. Decide what they should be able to learn about the agent's behavior, which evidence would let them investigate it, and what action they could take afterward. An executive may care about business risk, an engineer about the failing step, and a product manager about unmet needs. If the request is for one feature, give it one clear payoff instead of turning the demo into a tour. Pick a useful question or behavior family, not the exact answer every trace must produce.

Working result: one investigation goal and the evidence a viewer would need to pursue it.

### 2. Gather and assess context

Use the path that fits the user's request. Each path still follows the remaining phases.

- **A real company and agent:** Read the available customer brief, product documentation, repository, agent prompts, tool contracts, and representative interactions or traces. Learn what the company actually does, what the agent can do, and what it is expected to do. Use public company and industry sources when useful. Do not invent capabilities or policies that conflict with the evidence.
- **A real company with limited agent access:** Ground the product, customers, terminology, and industry constraints in available sources. Treat the unseen agent's architecture and behavior as assumptions. Keep verified facts distinct from plausible assumptions while authoring, and ask for missing details when they determine the core workflow.
- **A concept or “demo like this” request:** Use the supplied example to understand the kind of experience the user wants. Research the relevant industry if its workflows or constraints matter, then invent a coherent company, agent, tools, and customer population. Treat another company's product as inspiration unless the user asked to model it directly. A fictional world still needs specific rules and consistent behavior.

The starting material may be an empty Braintrust project, existing traces, a short discovery brief, or a full codebase. Use the most relevant context already available before asking the user to restate it. Scale research to the time and evidence available. Keep research notes and assumptions out of generated trace tags and metadata unless they are genuine fields of the modeled application.

Working result: the facts, assumptions, and constraints that the world must respect. This can stay in the agent's working context; it need not become a repository file.

### 3. Establish the world and behavior contract

Define the company and its product, the customers and personas who use it, and the agent's responsibilities. Give the agent expected behavior, available tools, and limits. Include the account state, history, policies, and other facts that affect an interaction. Each customer should have a plausible goal and way of speaking. Vary the details while keeping the world's rules consistent.

Give the world a few recurring pressures that make its work interesting, such as deadlines, incomplete records, handoffs, changing customer intent, or tool failures. Choose pressures that fit this company and industry. Show how they affect decisions instead of adding dramatic language to otherwise ordinary requests.

Define what competent behavior looks like for the agent, what counts as a minor quality issue, and what would be a consequential failure. The agent may answer, take actions, hand work to a human, or operate under a strict policy. Its actual authority, responsibilities, and limits should determine these distinctions.

Working result: a consistent company, customer population, agent role, and standard for judging its behavior.

### 4. Design a credible population

Most traces should show ordinary, competent work. Include a smaller share of modest quality problems, such as a missed detail, incomplete answer, or slightly misguided next step. Reserve rare paths for consequential failures, escalations, and unusual situations. Choose proportions that fit the workflow rather than a fixed quota. A broad demo needs everyday traffic to compare problems against; a focused demo may need a specific workflow slice. A rare but costly failure can still deserve attention.

For conversational demos, the center of the population comes from the work people routinely need to do together. A familiar answer may settle a straightforward question in one exchange. Choosing an option can take longer even when everything works. The customer needs to understand what it means for them, the agent needs to know which constraint matters, and both need to know what was agreed. People differ in how much they already know, how readily they decide, and how much confidence they need before acting. Those differences give ordinary conversations different shapes.

Representative customer transcripts, when available, show where exchanges usually begin and end and what tends to prolong them. In a fictional setting, the service and its users provide the basis for that judgment. The shorter and longer conversations should be recognizable relatives of the ordinary ones. Someone who already has the relevant details can move quickly. Someone pursuing the same goal may reconsider after learning a consequence, try something that fails, or return to a question they thought was settled. A focused feature demo can hold the circumstances fixed while varying one such decision.

Working result: a population whose typical interaction feels complete for the task, with understandable reasons for the spread around it.

### 5. Make the behavior observable

Decide which inputs, tool results, agent decisions, and outputs a person must see to understand each outcome. If the customer has an existing tracing scheme, follow its real execution path where possible. Otherwise, create a tree whose nesting reflects responsibility and whose data shows cause and effect. Carry facts forward with vertex references so later decisions agree with earlier evidence. Detailed naming, payload, and metric guidance lives in the separate Braintrust presentation reference.

Working result: a trace tree that lets a person follow the cause of each outcome from input through agent decisions to final output.

### 6. Connect discovery to improvement

Use the same world and agent behavior across traces, facets, datasets, scorers, and experiments. Each resource should help a team investigate or improve something visible in the others.

Plan a short investigation a viewer can follow: notice a behavior among ordinary traffic, inspect the supporting traces, identify a recurring or costly issue, and take a useful next step. That step may be a Topic, a regression dataset, or an experiment, depending on the request. Choose the smallest complete workflow that shows the requested value. Use only capabilities supported by the current bts and Braintrust workflows. Leave enough variation and no-match cases for the finding to feel discovered instead of predetermined.

- **Topics and facets:** Start from a question a team would ask of its traffic. Define the evidence that supports a finding, what is insufficient, how later events can change the interpretation, and what a useful summary should say. Include ordinary no-match traces. Put evidence in the interaction and let Topics surface the pattern instead of announcing it in tags or scripted phrasing.
- **Golden datasets:** Keep one task and one input/output contract per dataset. Include representative routine, boundary, and failure cases with defensible expected behavior. A golden answer should express the behavior to preserve, not merely copy the agent's generated output.
- **Judge calibration datasets:** Include strong, borderline, and poor outputs for the same rubric. Give each case a reasoned target label or score so a reviewer can tell whether the judge separates meaningful quality differences. Keep calibration cases separate from the agent regression dataset when their contracts differ.
- **Regression datasets:** Preserve specific failures a team would want to catch again, alongside enough ordinary cases to detect regressions elsewhere. State expected outcomes in the task's actual schema. Do not mix whole traces, tool calls, and final answers in one dataset unless they truly share an evaluation contract.
- **Scorers and experiments:** Score observable behavior against the dataset contract. Use the same cases for baseline and candidate runs. A useful comparison shows what improved, what stayed the same, and what may have regressed.

Working result: facets, datasets, scorers, and experiments with clear jobs in the same investigation. Add only the resources the requested story needs.

### 7. Inspect and revise the result

Validate the source, then preview a varied sample before writing data. For a live walkthrough, confirm that a viewer can enter through ordinary traffic and explore freely. For a technical proof of value, inspect the input/output contract, scorer behavior, and representative failures. In both cases, read ordinary traces before minor issues and rare failures. Check whether the world stays coherent, whether the trace explains each outcome, and whether a person could discover patterns without being handed the answer. Compare distinct intents, wording, paths, and outcomes across sampled traces. Changes to names or IDs alone do not provide meaningful variation. Read an ordinary conversation through its last reply. What can the customer do now, and what would they still reasonably need to ask? Across the sample, the answers help reveal conversations that stop at the first plausible agent response or continue after the customer already has what they came for. Check that sampled issue frequency fits the intended population. Remove placeholders, repeated scripts, contradictory fields, and labels that make the population look staged.

If the result feels forced, revisit the earliest phase that caused it. Weak context needs better grounding, repetitive traces need broader scenarios, and unconvincing discoveries need better underlying evidence. Revise the shape and inspect another sample before a live write.

"#;

pub const PRESENTATION: &str = r#"## Braintrust trace presentation

Use this reference when the shape should look like a real instrumented agent in Braintrust. It supplements the demo workflow and can also help with trace-focused work that does not need a demo story.

### Names and hierarchy

Name the root for the application's entrypoint. Name child spans for stable operations, such as `turn`, `lookup_account`, and `draft_reply`. Repeated turns can share the name `turn`; their order comes from the trace, not names such as `turn_1` and `turn_2`. Name tools for the functions actually called and LLM spans for their call type. Nest each call under the operation responsible for it. Keep the tree deep enough to explain decisions, but avoid wrapper spans that add no useful input, output, or boundary.

### Inputs, outputs, and causality

Give each span the input it consumed and the output it produced. Carry facts through the workflow with vertex references. A tool result should inform the decision and answer that follow it. Inside a `each` split, select authored turns by `context.index` and include earlier turns in later LLM inputs. If a failure changes the answer, gate its error, retry, and escalation together. A person should be able to follow the cause of the final answer through the tree.

Use chat messages for LLM inputs and an assistant message for the output so the conversation renders usefully. Where the API you are modeling carries JSON as a string, such as the `arguments` of a tool call or the `content` of a tool message, write it with `json`. Round a score or an amount a real system reports to a few places with `decimal`. Put model parameters on LLM spans and arguments and results on tool spans. Keep model and provider consistent within a trace unless the workflow actually changes them.

### Metrics and labels

Use durations and token counts that fit the content. A `duration` is in seconds. An `llm` span computes `prompt_tokens`, `completion_tokens` and `tokens` from its own input and output, so leave them out. It also reports `prompt_cached_tokens`, the share of the prompt that the system messages it opens with take, and `time_to_first_token`, a share of its duration that is larger for a short reply. Braintrust works out cost from the model in `metadata` and these counts. An `llm` span with no `duration` takes between half a second and two and a half seconds. Write `metrics` on an `llm` span only for what it adds or changes, such as a `prompt_cached_tokens` of 0 for a cold cache. The object is merged over the computed values. On other spans derive counts with `tokens()`. Vary leaf durations, keep `time_to_first_token` below its LLM span duration, and make parent timing contain the work it represents. A `wait` is the seconds that pass before a span starts, after the step before it ends, and its parent lasts through it. For the time a person takes to read and reply in a conversation held in one trace, declare the time provider and give that person's component a rate in time, and leave `wait` for a single step that sits idle first. A root span has no step before it and takes no wait. Steps run one after another, except where the shape says they run at once. The branches a `parallel` or `inclusive` split takes begin together. A `synchronize` join goes on when the slowest of its inputs is over, a `discriminator` when the first is, and a `partial` when as many as its `count` are. The span around them lasts through the slowest. The instances of an `each` take turns. Write `concurrency: 3` on the split to run three at a time, or `concurrency: "all"` to start them together. Put meaningful operational tags on the root. Do not add `demo`, `synthetic`, or similar provenance tags or metadata unless the user explicitly requests them.

Inspect the rendered result, not just the source. Check that names, nesting, chat messages, tool payloads, timing, and final output help a viewer understand what happened without a spoken explanation.

"#;

pub const GRAPH: &str = r#"## Braintrust graph definitions

For a read-only monitor, use `(sla:monitor {span:"resolve",window_seconds:3600,score:(accuracy),quality_min:0.9,latency_max:2,cost_max:0.02,review:(triage)})`. Check the mean score, latency in seconds and cost per matching span in a trailing window. Missing measurements are reported separately. Breaches list review candidates without submitting feedback. Schedule repeated checks outside bts. A discovery reuses the window and describes the same span and score in the Patterns instructions. For example `(investigate:discovery {monitor:(sla),interval_seconds:86400,instructions:"Find repeated failed handoffs."});` registers paused. Use enabled:true only when ongoing Loop executions are intended. This supplies instructions, not an enforced row filter.

Define one task and vary its settings. For example, declare `(strict:configuration {parameters:{policy:"check"}});` and pass `configurations:[(strict)]` or a pattern selecting a configuration subtype to both an experiment and a playground. A `remote_source` has a url for a running eval server. A `playground` binds source, eval and configurations. An experiment referencing an eval can also take `datasets:/:all {select:d} (d:slice)/` to cross configurations with dataset subtypes. Give its baseline the same datasets to pair comparisons by name. Sync registers the source and prepares executable columns. Run them separately. Supply session_id to compare existing rows in a preview.

In a dataset flow, use `(sample:case {capture:(lookup)} {key:lookup.input.id,expected:2})` after the reached lookup. Use a stable business key and a replay task accepting that input. For reviewed log cases use `approval:(decision)` on the dataset and an explicit origin per case. Remote selection requires a score of 1 and a matching input and correction. Synthetic feedback can also produce this score. For a read-only dataset use external_id with the existing name and optionally version. Generated evals read these rows remotely.

Write `(braintrust:provider);` at the top of a shape for these kinds, which are resources of a Braintrust project and build on the agent definitions. The statement brings the agent provider with it. A shape needs it to write traces to Braintrust, and an agent built from such a shape logs to Braintrust. Dataset cases refer to graph vertices through source or supply inline input. For related cases, use a graph pattern such as `source: /:all {select: f} (f:failure)/` to generate one row per distinct named, statically reachable match. Define failure as a task subtype. Supply corrected expected values for regressions. Patterns select graph structure and cannot filter historical executions. An eval references a dataset, task and scorer vertices. An experiment can supply `eval: (cargo)` or declare those three fields directly. Use patterns over scorer or facet subtypes to select applicable automation targets. Use `flows: [(root)]` on a dataset to collect case occurrences during graph execution. Each named root runs once with a seed derived from the dataset and root names. Use each, guards and field wires to route evidence from an upstream decision into a case. A repeated case needs a distinct string key, preferably the source record identity. Give the case input and optional expected, metadata, tags and origin (an existing project log row ID). Flow cases can coexist with explicit cases. Preview with `bts sync datasets --from demo.bt --dry-run --local`. Feedback may reference a dataset instead of rows to apply each case's expected value to its explicit origin. This replays the local shape, not the remotely edited dataset.

Configure an agent once and compare settings on the same cases. An eval can override its agent defaults with `parameters: {mode:"brief"}`. An experiment can override them again with `(candidate:experiment {eval:(quality), parameters:{mode:"full"}});`. Generated eval tasks take the final overrides from hooks.parameters. A parameter changes behavior only where the agent reads it.

For a reviewer family, put `assignees:/:all {select:r.uid} (r:reviewer)/` on a review_queue and `tags:/:all {select:r.specialty} (r:reviewer)/` on the corresponding saved view. Emit those specialty tags on the reviewed spans too. Compare independent decisions in a flow and send disagreements to a separate escalation case. Require explicit acceptance on the edge to a regression case.

For synthetic review queues use a review_queue vertex with enabled derived from world facts and assignees containing reviewer IDs. Read its metadata on the affected span, for example `metadata: queue.metadata`. This marks pending rows in the default review list without sending assignment notifications. Use review vertices for human score fields (slider, categorical with named numeric categories, or free-form with destination expected or metadata). A feedback vertex references a review and project log row ids in rows. For dynamic review, put a feedback step on a path from a named root, as in `(decision:feedback{flow:(batch)} {row:check.item.id, review:(approval), category:check.item.ok ? "approve" : "reject"})`. Each reached step supplies one row. Branch on approval before continuing to a case. A dataset using the same root shares the draw, so use at most one dataset for that review flow. Use category for categorical decisions, score for sliders and expected for corrections. Feedback writes append synthetic history and can change expected values. A view saves a project search, a custom_view supplies browser code, and a prompt defines chat messages. Preview feedback before submitting it and check for conflicts before updating existing project resources. Facet and automation vertices are synchronization resources, not emitted spans.

"#;
