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

Use durations and token counts that fit the content. A `duration` is in seconds. An `llm` span computes `prompt_tokens`, `completion_tokens` and `tokens` from its own input and output, so leave them out. Write `metrics` on an `llm` span only for what it adds or changes, such as `time_to_first_token` or a `prompt_tokens` of 0 for a cache hit. The object is merged over the computed counts. On other spans derive counts with `tokens()`. Vary leaf durations, keep `time_to_first_token` below its LLM span duration, and make parent timing contain the work it represents. A `wait` is the seconds that pass before a span starts, after the step before it ends, and its parent lasts through it. Write it on each turn of a conversation held in one trace, as `wait: range(8, 90)`, for the time a person takes to read and reply. A root span has no step before it and takes no wait. Put meaningful operational tags on the root. Do not add `demo`, `synthetic`, or similar provenance tags or metadata unless the user explicitly requests them.

Inspect the rendered result, not just the source. Check that names, nesting, chat messages, tool payloads, timing, and final output help a viewer understand what happened without a spoken explanation.

"#;

pub const GRAPH: &str = r#"## Braintrust graph definitions

Before choosing span names, describe the relationship that determines the outcome. Which things have an identity of their own? What can happen more than once? Which observation makes the next action possible? Sketch the smallest case in which changing one relationship changes the result.

Use that sketch to choose what belongs in the graph. A relationship shared across cases can be declared once and queried from several steps. A relationship learned during a run needs evidence from that run. Carry its participants' identities and the observed value to the decision that consumes them. Check whether adding another participant would require editing the decision or just supplying new data. In a dry run, follow one changed relationship all the way to the action and its reported outcome.

The CLI and browser interface compile source with the following provider definitions already supplied. Extend these kinds with new definitions rather than redefining them. Vertex properties configure instances, while vertex bodies hold fields. Properties hug the kind with no space and the body follows a space inside the parentheses, as in (search:tool{name: "search"} {input: request.input}). The same holds on an edge, a split and a join, as in -|:control{guard: source.output.found}|->. A span body takes only the fields its kind declares. Put values that a shape computes for its own expressions under local, for example local: {route: range(0, 1)} read as self.local.route. The local field is never emitted.

An agent describes a behavior graph and does not emit a span. Give it input and output fields and one unconditional control edge to a task or span entry. The entry input references the agent input. Every step the entry leads to belongs to the agent. A calls edge schedules its target like control and goes down a level, so the target is a child span of its source. Steps that follow along control edges stay on that level. The first step after the entry needs a calls edge. To continue beside a nested task, draw control from that task itself, after the steps inside it.

Control edges schedule steps, data edges supply fields marked <~, splits route branches and joins combine arrivals. Cycles create fresh occurrences with an execution budget and optional max_traversals. Read grouped results through context.arrivals and reductions through context.accumulator.

A repeated turn can carry the session forward through its output. For a task named `turn`, `len(context.history.turn)` counts its completed occurrences. On the first iteration the history is empty. On later iterations, if the task returned a `session` field, the previous state is `context.history.turn[len(context.history.turn) - 1].output.session`. The next decision can use that state alongside facts from the world. The same history holds the input and output of an LLM step. Appending its previous reply to its previous message list retains the transcript and tool evidence even when the number of turns is unknown. A return edge can be guarded on unresolved work, with a separate exit when the interaction is settled.

A conversation can also be written as two graphs that are walked together. Each side is a graph kind whose states are joined by the messages it emits and accepts, which are edge kinds that extend `action`, and a `composition` holds one instance of each. Reach the composition with a `calls` edge from a task. A state that is a span, such as an `llm` or a `tool`, is emitted under that task each time the conversation reaches it, and a state that is a plain `vertex` emits nothing, so write the agent's side with spans and the other side without. `context.actions` is the conversation so far. `context.history` followed by the name of a state lists a record for each earlier time that state ran, with its `input` and `output`, and is empty before it has run. A step that may come before or after another reads it that way, as in `len(context.history.notice) == 0 ? "scheduled" : context.history.notice[len(context.history.notice) - 1].output.status`. Give each message a `role` and a `content` field and spread the list into an `llm` input after the system message. The composition rule of the language reference has the syntax and what compiles. A generated agent needs components that take turns, one accepting edge for an action at a state, and no guard on an accepted action.

A graph is a step wherever a vertex is. Write it inline, as `(triage:graph ...)`, or declare it once with `+(triage:graph ...)` and write an instance wherever it is needed, as `(first:triage)`. Control that arrives starts at its `entry`, and what follows the graph runs once an `exit` is reached. The graph emits no span of its own. Its steps are emitted where it stands, so a graph reached by `calls` puts them under the caller, and a graph that should be one unit in the trace starts with a `task` that calls the rest. A graph may hold instances of other graphs to any depth, and each instance has steps of its own, read from outside through the instance as `(first).(lookup).output`. Inside a definition, a name it does not declare is looked up where the instance stands, so one definition serves every agent that has a `request` or a record of that name. This is how a subagent, a retrieval pipeline or a review that several agents share is written once. A definition takes parameters as properties. It declares each one, provides it to its steps as a context key, and every instance sets it, as `+(critique:graph{lens: {type: "string", required: true}} ...)-|:provides{lens: {type: "string", value: self.props.lens}}|->(context);` with steps that read `context.lens` and instances written `(first:critique{lens: "security"})`. An agent may enter a graph directly, as `(agent)-|:control|->(run:triage)`. The first step of the graph is then the root span, so it is a `task` that calls the rest, and nothing follows the graph. A `vars` written in a graph that its `entry` does not lead to is a state variable of the graph: it takes no action, its fields are worked out once for the trace, and the steps of the graph read it by name, as in `(brief:vars {lens: "security"}),` on a line of its own before the `entry`. A dataset case may take a step inside a graph as its `source`, as in `source: (run).(lookup)`, when the step runs once in every trace. A step that is written once in a definition is one function in a generated agent when its instances differ only in what they are passed.

Scorer vertices supply a score expression or judge object and optional lang and file properties. Callable scorers read context.input, context.output, context.expected and context.metadata. Dataset cases refer to graph vertices through source or supply inline input. Experiments reference a dataset, task and scorer vertices. Facet and automation vertices are synchronization resources, not emitted spans.

These are mock behaviors. Tool and llm vertices describe emitted data rather than calling external services. Syntax validation does not guarantee that runtime expressions succeed.

"#;
