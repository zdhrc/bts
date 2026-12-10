# Match, generate and rewrite

A shape can be written by the graph as well as by hand. A family generates its members, a pattern matches part of the graph, and a rule rewrites what a pattern matches. Append this to `support.bt`, the shape from [Read a shape](01-read-a-shape.md):

```bts
# three indexes, written once and generated for each number
(index[i in 0..2]:tool{name: "search_index"} {
    input: {index: i, query: request.input.question},
    output: {index: i, hits: i + 1},
});
(reply)-|:control|->(index[0]);
(index[i in 0..1])-|:control|->(index[i + 1]);

# a pattern counts the tools in the shape wherever a value is written
(index[2])-|:control|->(tally:task {
    input: {tools: /:all {select: count()} (t:tool)/[0]},
    output: self.input,
});

# a rule matches every tool and adds a field to each one
/:all (t:tool)/ => (t {metadata: {team: "support"}});
```

A name with a bound index, as in `index[i in 0..2]`, is a family: one declaration generates a member for each number, and `i` can be read in its properties, its body and its edges. `(index[0])` names one member, and `(index[i in 0..1])-|:control|->(index[i + 1])` joins each member to the next.

A pattern is written between slashes. `all` matches every path with shared names, `any` matches each alternative and `none` requires that nothing matches. Its body is a query over the matches, with `filter`, `group`, `select`, `having`, `order` and `limit`. Here `count()` gives one number, so the task reads how many tools the shape holds and stays right when a tool is added. Write `.(name)` or `.|name|` after the closing slash to select the matched vertex or edge instead.

A rule is a pattern, `=>`, and what to apply once for each match. It can set properties, as in `(t{system: wms})`, add body fields, add a path between matched vertices, or remove what it matched with `!`. A rule reaches every depth, so one written at the root also matches inside each graph and each instance of a graph definition. A field already present cannot be added again.

See [parallel reviewers](../../examples/code_review.bt), where three lenses are one family and a pattern counts them, [a visit note scribe](../../examples/visit_note_scribe.bt), where a pattern counts the sections, [warehouse returns](../../examples/warehouse_returns.bt), where one rule points every return tool at the warehouse system, and [underwriting triage](../../examples/underwriting_triage.bt), where one rule records the submission on each tool that closes it.

Next: [Compose graphs](05-compose-graphs.md)
