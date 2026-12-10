use bts_lang::semantics::{Source, compile_module_with_provider};
use bts_lang::spec::{FuncDesc, Id};
use bts_lang::walking::{
    Answer, Datum, Draw, Environment, FailureKind, Foreign, Occurred, Outcome, Position, Resolved, resolve, run, unfold,
};
use bts_lang::{ElementId, FieldType, FunctionDesc, Model, ParamDesc, ProviderSchema, Value};
// a function the environment runs
const FUNCTIONS: &[FunctionDesc] = &[FunctionDesc {
    doc: FuncDesc {
        tags: &[],
        id: Id::new("func.provided"),
        name: "double",
        syntax: "double(value)",
        summary: "Twice an integer.",
        examples: &[],
        rules: &[],
    },
    params: &[ParamDesc {
        name: "value",
        accepts: &[FieldType::Number, FieldType::String],
        nullable: false,
        optional: false,
        constant: false,
        bounds: None,
    }],
    returns: FieldType::Number,
    shape: None,
}];

// a step with an input and an output, as a provider would define one
const PROVIDER: ProviderSchema<'static> = ProviderSchema {
    id: "test",
    name: "Test",
    definitions: &[Source {
        name: "test.bt",
        text: r#"
+(task:vertex{open: true} {
    input: {type: "any", role: "input"},
    output: {type: "any", role: "output"},
})
    -|:requires{run: {type: "number"}, twice: {type: "number"}, missing: {type: "any"}}|->(context);
+(labelled:vertex{open: true})-|:provides{label: {type: "string", value: "from the definition"}}|->(context);
"#,
    }],
    vertices: &[],
    edges: &[],
    splits: &[],
    joins: &[],
    transitions: &[],
    context: &[],
    functions: FUNCTIONS,
    kinds: &[],
    requires: &[],
    joined: &[],
};

// the element a supplied expression reads its context on, which no key here depends on
fn model_root() -> ElementId {
    ElementId::Vertex(bts_lang::VertexId(0))
}

// An environment whose draws are a plain function of what is asked and where.
struct Fixed<F>(F);

impl<F: Fn(&Position, Draw<'_>) -> Datum> Environment for Fixed<F> {
    fn draw(&self, at: &Position, draw: Draw<'_>) -> Result<Datum, String> {
        Ok((self.0)(at, draw))
    }

    fn call(&self, _: &Position, function: &str, args: &[Datum]) -> Result<Datum, String> {
        match function {
            "double" => match args {
                [Datum::Int(value)] => Ok(Datum::Int(value * 2)),
                _ => Err("double takes one integer".to_owned()),
            },
            _ => Err(format!("function `{function}` has no implementation")),
        }
    }

    fn context(&self, at: &Position, _: ElementId, key: &str) -> Option<Answer> {
        match key {
            "run" => Some(Answer::Is(Datum::Int(at.run as i64))),
            // an expression, computed where the key is read
            "twice" => Some(Answer::Reads(Value::Binary {
                op: bts_lang::BinOp::Mul,
                lhs: Box::new(Value::Context {
                    owner: model_root(),
                    path: vec!["run".to_owned()],
                }),
                rhs: Box::new(Value::from(2)),
                range: bts_lang::SrcRange::new(0, 0),
            })),
            _ => None,
        }
    }
}

// the first alternative, the first weight above zero, the low bound
fn first(_: &Position, draw: Draw<'_>) -> Datum {
    match draw {
        Draw::Choice(_) => Datum::Int(0),
        Draw::Weighted(weights) => Datum::Int(weights.iter().position(|weight| *weight > 0.0).unwrap() as i64),
        Draw::Range(bts_lang::Range::Int { min, .. }) => Datum::Int(min),
        Draw::Range(bts_lang::Range::Float { min, .. }) => Datum::Float(min),
        Draw::Chance { probability } => Datum::Bool(probability >= 0.5),
        Draw::Sample { count, .. } => Datum::Array((0..count as i64).map(Datum::Int).collect()),
        Draw::Uuid => Datum::Str("00000000-0000-4000-8000-000000000000".to_owned()),
        _ => Datum::Float(0.0),
    }
}

fn compile(text: &str) -> Model {
    compile_module_with_provider(Source { name: "run.bt", text }, &PROVIDER, false)
        .unwrap_or_else(|errors| panic!("{errors:#?}"))
}

fn ran_with(text: &str, environment: &dyn Environment, index: usize) -> (Model, Outcome) {
    let model = compile(text);
    let plan = unfold(&model, model.names["root"]).unwrap_or_else(|errors| panic!("{errors:#?}"));
    let outcome = run(&model, &plan, environment, index);
    (model, outcome)
}

fn ran(text: &str) -> (Model, Outcome) {
    ran_with(text, &Fixed(first), 0)
}

// each step that occurred, by name, with the value of one of its fields
fn yields(model: &Model, outcome: &Outcome, field: &str) -> Vec<(String, Datum)> {
    (outcome.steps())
        .map(|(index, occurrence)| {
            let Occurred::Step {
                element: ElementId::Vertex(vertex),
                ..
            } = occurrence.what
            else {
                panic!()
            };
            let name = model.vertices[vertex.0].name.clone().unwrap_or_default();
            (name, outcome.yielded(index, field).cloned().unwrap_or(Datum::Null))
        })
        .collect()
}

fn names(model: &Model, outcome: &Outcome) -> Vec<String> {
    (yields(model, outcome, "").into_iter()).map(|(name, _)| name).collect()
}

fn outputs(text: &str) -> Vec<(String, Datum)> {
    let (model, outcome) = ran(text);
    assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
    yields(&model, &outcome, "output")
}

fn failed(text: &str) -> Vec<FailureKind> {
    let (_, outcome) = ran(text);
    outcome.failures.iter().map(|failure| failure.kind).collect()
}

fn int(value: i64) -> Datum {
    Datum::Int(value)
}

fn text(value: &str) -> Datum {
    Datum::Str(value.to_owned())
}

fn pairs(found: &[(String, Datum)]) -> Vec<(&str, Datum)> {
    found.iter().map(|(name, value)| (name.as_str(), value.clone())).collect()
}

#[test]
fn a_step_yields_its_fields_and_reads_the_steps_around_it() {
    let (model, outcome) = ran(r#"
(root:task {input: {n: 2}});
(root)-|:control|->(entry:task {input: root.input.n, output: last.output});
(entry)-|:calls|->(first:task {output: entry.input + 1, n: 3, note: "${self.n} of ${len([1, 2, ...[3]])}"});
(first)-|:control|->(last:task {output: first.output * 10});
"#);
    assert_eq!(outcome.failures, []);
    // a field reads the root, the step it sits inside, itself, and a step that comes later
    assert_eq!(
        pairs(&yields(&model, &outcome, "output")),
        [("entry", int(30)), ("first", int(3)), ("last", int(30))]
    );
    assert_eq!(yields(&model, &outcome, "note")[1].1, text("3 of 3"));
    // each occurrence knows the step it sits inside
    let steps: Vec<_> = outcome.steps().map(|(index, _)| index).collect();
    assert_eq!(outcome.holder(steps[0]), None);
    assert_eq!(outcome.holder(steps[1]), Some(steps[0]));
    assert_eq!(outcome.holder(steps[2]), Some(steps[0]));
    // the root is entered and is not a step
    assert!(matches!(outcome.occurrences[0].what, Occurred::Scope { .. }));
}

#[test]
fn a_data_edge_feeds_the_field_that_takes_it() {
    let source = |value: &str| {
        format!(
            r#"
+(fed:vertex {{given: {{type: "number"}}, output: {{type: "any", role: "output"}}}});
(root:task);
(root)-|:control|->(a:task {{output: ~|:data {{{value}}}|~>}});
(a)-|:control|->(b:fed {{given: <~|output|~, output: self.given + 1}});
"#
        )
    };
    assert_eq!(pairs(&outputs(&source("4"))), [("a", int(4)), ("b", int(5))]);
    // a field of another type refuses the value, and the step still occurred
    let (model, outcome) = ran(&source("\"four\""));
    assert_eq!(names(&model, &outcome), ["a", "b"]);
    assert_eq!(outcome.failures.len(), 1);
    assert_eq!(outcome.failures[0].kind, FailureKind::TypeMismatch);
    assert_eq!(outcome.failures[0].to_string(), "upstream field requires number");
}

#[test]
fn a_choice_takes_the_branches_its_routing_describes() {
    let source = |kind: &str, n: i64| {
        format!(
            r#"
(root:task);
(root)-|:control|->(a:task {{output: {n}}});
(a) =|:{kind}|=>[
    -|:control{{guard: a.output > 0}}|->(b:task),
    -|:control{{guard: a.output > 1}}|->(c:task {{output: 1}}),
];
(a)-|:control{{guard: a.output == 0}}|->(d:task);
"#
        )
    };
    let taken = |kind: &str, n: i64| names(&ran(&source(kind, n)).0, &ran(&source(kind, n)).1).join(" ");
    assert_eq!(taken("inclusive", 2), "a b c");
    assert_eq!(taken("inclusive", 1), "a b");
    assert_eq!(taken("inclusive", 0), "a d");
    // a branch not taken reads as null
    let (model, outcome) = ran(&source("inclusive", 1).replace("(b:task)", "(b:task {output: c.output == null})"));
    assert_eq!(yields(&model, &outcome, "output")[1], ("b".to_owned(), Datum::Bool(true)));
}

#[test]
fn a_weighted_split_takes_the_branch_its_environment_draws() {
    let source = r#"
(root:task {on: false});
(root)-|:control|->(a:task {output: 5});
(a) =|:exclusive|=>[
    -|:control{weight: 1, guard: root.on}|->(b:task),
    -|:control{weight: 0}|->(c:task),
    -|:control{weight: 2}|->(d:task),
    -|:control{weight: a.output}|->(e:task),
];
"#;
    // the guard and the zero weight leave the last two to draw between
    let weights = std::sync::Mutex::new(Vec::new());
    let last = Fixed(|at: &Position, draw: Draw<'_>| match draw {
        Draw::Weighted(found) => {
            weights
                .lock()
                .unwrap()
                .push((at.address.to_string(), at.binding, found.to_vec()));
            Datum::Int(found.len() as i64 - 1)
        }
        other => first(at, other),
    });
    let (model, outcome) = ran_with(source, &last, 0);
    assert_eq!(outcome.failures, []);
    assert_eq!(names(&model, &outcome), ["a", "e"]);
    // the draw is addressed by the split, not by a value
    assert_eq!(*weights.lock().unwrap(), [("1".to_owned(), None, vec![0.0, 0.0, 2.0, 5.0])]);
    assert_eq!(names(&ran(source).0, &ran(source).1), ["a", "d"]);
    // no weight above zero takes no branch
    let none = source.replace("weight: 2", "weight: 0").replace("output: 5", "output: 0");
    assert_eq!(names(&ran(&none).0, &ran(&none).1), ["a"]);
    // a weight that is not a number from zero up is a failure, and no branch is taken
    assert_eq!(
        failed(&source.replace("output: 5", "output: range(0, 0) - 1")),
        [FailureKind::InvalidWeight]
    );
}

#[test]
fn the_same_run_gives_the_same_result_and_a_draw_is_fixed_by_its_position() {
    let source = r#"
(root:task);
(root)-|:control|->(a:task);
(a) =|:each{items: 0..2}|=>[
    -|:calls|->(b:task {output: [choice("x", "y", "z"), range(1, 9), choice("p", "q")], again: self.output}),
];
"#;
    // a draw that is a function of the run, the iteration and its place among the draws of the field
    let by_position = Fixed(|at: &Position, draw: Draw<'_>| match draw {
        Draw::Choice(count) => Datum::Int(((at.run + at.rounds[0] + at.draw) % count) as i64),
        Draw::Range(_) => Datum::Int((at.rounds[0] * 10 + at.draw) as i64),
        other => first(at, other),
    });
    let (model, outcome) = ran_with(source, &by_position, 0);
    let round = |x: &str, n: i64, p: &str| Datum::Array(vec![text(x), int(n), text(p)]);
    assert_eq!(
        yields(&model, &outcome, "output")[1..],
        [
            ("b".to_owned(), round("x", 1, "p")),
            ("b".to_owned(), round("y", 11, "q")),
            ("b".to_owned(), round("z", 21, "p")),
        ]
    );
    // a value is computed once where it is, so a second read draws nothing new
    assert_eq!(yields(&model, &outcome, "again"), yields(&model, &outcome, "output"));
    assert_eq!(ran_with(source, &by_position, 0).1, outcome);
    assert_ne!(ran_with(source, &by_position, 1).1, outcome);
}

#[test]
fn instances_go_their_rounds_and_each_round_knows_where_it_is() {
    assert_eq!(
        pairs(&outputs(
            r#"
(root:task {items: ["x", "y"]});
(root)-|:control|->(a:task);
(a) =|:each{items: root.items}|=>[
    -|:calls|->(b:task {output: "${context.item} ${context.index}"}),
];
(b)-|:control|->(c:task {output: b.output});
"#
        )),
        [
            ("a", Datum::Null),
            ("b", text("x 0")),
            ("c", text("x 0")),
            ("b", text("y 1")),
            ("c", text("y 1")),
        ]
    );
    // no iterations, and a count that is not one
    let counted = |count: &str| {
        format!(
            r#"
(root:task);
(root)-|:control|->(a:task {{n: {count}}});
(a) =|:each{{items: 0..a.n - 1}}|=>[-|:calls|->(b:task {{output: context.count - context.index}})];
"#
        )
    };
    assert_eq!(names(&ran(&counted("0")).0, &ran(&counted("0")).1), ["a"]);
    assert_eq!(pairs(&outputs(&counted("2")))[1..], [("b", int(2)), ("b", int(1))]);
    // a count known only when it is drawn
    assert!(failed(&counted("range(0, 0) - 1")).is_empty());
    assert_eq!(failed(&counted("range(0.0, 0.0) + 1.5")), [FailureKind::Shape]);
}

#[test]
fn a_step_outside_instances_cannot_read_one_of_them() {
    let (model, outcome) = ran(r#"
(root:task);
(root)-|:control|->(a:task);
(a) =|:each{items: 0..1}|=>[-|:calls|->(b:task {output: context.index})];
(a)-|:control|->(c:task {output: b.output});
"#);
    assert_eq!(names(&model, &outcome), ["a", "b", "b", "c"]);
    assert_eq!(outcome.failures.len(), 1);
    assert_eq!(outcome.failures[0].kind, FailureKind::Ambiguous);
}

const LOOP: &str = r#"
+(fed:vertex {input: {type: "any", role: "input"}, output: {type: "any", role: "output"}});
(root:task {input: {attempt: 0}});
(root)-|:control|->(entry:task {input: ~|:data {root.input}|~>});
(entry)-|:calls|->(lookup:fed {
    input: <~,
    output: {attempt: self.input.attempt, earlier: len(context.history.lookup)},
});
(lookup)-|:control|->(check:task {input: ~|:data {self.output.next}|~>, output: {retry: lookup.output.attempt < 2, next: {attempt: lookup.output.attempt + 1}}});
(check) =|:exclusive|=>[
    -|:control{guard: source.output.retry, max_traversals: 3}, :data{guard: source.output.retry}|->(lookup),
    -|:control{guard: !source.output.retry}|->(finish:task {output: lookup.output.attempt}),
];
(entry)-|:control|->(after:task {output: lookup.output.attempt, seen: check.output.retry});
"#;

#[test]
fn a_loop_goes_round_while_its_edge_loops_back_and_carries_a_value() {
    let (model, outcome) = ran(LOOP);
    assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
    let attempt = |n: i64| Datum::Object(vec![("attempt".to_owned(), int(n)), ("earlier".to_owned(), int(n))]);
    let found = yields(&model, &outcome, "output");
    assert_eq!(
        pairs(&found)
            .iter()
            .filter(|(name, _)| *name == "lookup")
            .cloned()
            .collect::<Vec<_>>(),
        [("lookup", attempt(0)), ("lookup", attempt(1)), ("lookup", attempt(2))]
    );
    assert_eq!(
        names(&model, &outcome).join(" "),
        "entry lookup check lookup check lookup check finish after"
    );
    // a step after the loop reads the iteration the loop ended on
    assert_eq!(found.last().unwrap(), &("after".to_owned(), int(2)));
    assert_eq!(yields(&model, &outcome, "seen").last().unwrap().1, Datum::Bool(false));
    // three iterations, each numbered
    let rounds: Vec<_> = (outcome.occurrences.iter())
        .filter_map(|occurrence| match occurrence.what {
            Occurred::Round { index, count } => Some((index, count)),
            _ => None,
        })
        .collect();
    assert_eq!(rounds, [(0, 1), (1, 2), (2, 3)]);
}

#[test]
fn each_return_has_its_own_traversal_count() {
    let (model, outcome) = ran(r#"
(root:task)-|:control|->(visit:task {output: len(context.history.visit)});
(visit)-|first:control{guard: source.output == 0, max_traversals: 1}|->(visit);
(visit)-|second:control{guard: source.output == 1, max_traversals: 1}|->(visit);
(visit)-|:control{guard: source.output == 2}|->(done:task {output: visit.output});
"#);
    assert_eq!(outcome.failures, []);
    assert_eq!(
        pairs(&yields(&model, &outcome, "output")),
        [("visit", int(0)), ("visit", int(1)), ("visit", int(2)), ("done", int(2))]
    );
}

#[test]
fn a_loop_stops_at_its_limit_with_a_failure_that_does_not_abort() {
    let (model, outcome) = ran(&LOOP.replace("max_traversals: 3", "max_traversals: 1"));
    assert_eq!(outcome.failures.len(), 1);
    assert_eq!(outcome.failures[0].kind, FailureKind::LoopLimit);
    // the loop stopped after the iteration that went over, and what follows it still ran
    assert_eq!(names(&model, &outcome).join(" "), "entry lookup check lookup check after");
    assert_eq!(yields(&model, &outcome, "output").last().unwrap().1, int(1));
}

#[test]
fn history_is_the_earlier_rounds_of_the_loop_or_instances_a_step_shares() {
    let found = outputs(
        r#"
(root:task);
(root)-|:control|->(a:task);
(a) =|:each{items: 0..2}|=>[
    -|:calls|->(turn:task {input: context.index * 2, output: context.history.turn}),
];
"#,
    );
    let record =
        |input: i64, output: Datum| Datum::Object(vec![("input".to_owned(), int(input)), ("output".to_owned(), output)]);
    let none = Datum::Array(vec![]);
    let one = Datum::Array(vec![record(0, none.clone())]);
    assert_eq!(found[1].1, none);
    assert_eq!(found[2].1, one);
    assert_eq!(found[3].1, Datum::Array(vec![record(0, none), record(2, one)]));
}

const JOIN: &str = r#"
(root:task {on: true});
(root)-|:control|->(a:task);
(a) =|:inclusive|=>[
    -|x:calls{guard: root.on}|->(b:task {output: 1}),
    -|y:calls|->(c:task {output: 2}),
]
    [|y|, |x|]=|:synchronize{observe: "result"}|=>(d:task {output: context.arrivals});
(d)-|:control|->(e:task {output: len(context.arrivals)});
"#;

fn arrival(edge: &str, value: Datum) -> Datum {
    Datum::Object(vec![("edge".to_owned(), text(edge)), ("value".to_owned(), value)])
}

#[test]
fn guarded_inline_arcs_and_named_edge_references_observe_the_same_arrival() {
    let source = r#"
        (root:task {on: true});
        (root)-|:control|->(a:task);
        [(a)-|ticket:control{guard: root.on}|->]=|gate:multimerge|=>(b:task {output: context.arrivals});
        [|gate|.|ticket|]=|:multimerge|=>(c:task {output: context.arrivals});
    "#;
    let (model, outcome) = ran(source);
    assert_eq!(model.edges[1].target, model.names["gate"]);
    assert_eq!(model.joins[0].inputs, model.joins[1].inputs);
    let record = Datum::Array(vec![arrival("ticket", Datum::Null)]);
    assert_eq!(
        pairs(&yields(&model, &outcome, "output")),
        [("a", Datum::Null), ("b", record.clone()), ("c", record)]
    );
    let (model, outcome) = ran(&source.replace("on: true", "on: false"));
    assert_eq!(names(&model, &outcome), ["a"]);
}

#[test]
fn a_gate_goes_on_when_its_rule_says_and_hands_its_target_the_arrivals() {
    let (model, outcome) = ran(JOIN);
    assert_eq!(outcome.failures, []);
    // every input arrived once, and the arrivals are in the order the join lists them
    assert_eq!(
        pairs(&yields(&model, &outcome, "output"))[3..],
        [
            ("d", Datum::Array(vec![arrival("y", int(2)), arrival("x", int(1))])),
            ("e", int(2)),
        ]
    );
    // an input that never arrives is a failure, and the target does not run
    let (model, outcome) = ran(&JOIN.replace("on: true", "on: false"));
    assert_eq!(names(&model, &outcome), ["a", "c"]);
    assert_eq!(
        outcome.failures.iter().map(|failure| failure.kind).collect::<Vec<_>>(),
        [FailureKind::MissingArrival]
    );
    // the first arrival is enough for a join that takes the first
    let first = JOIN
        .replace(":synchronize", ":discriminator")
        .replace("on: true", "on: false");
    let (model, outcome) = ran(&first);
    assert_eq!(outcome.failures, []);
    assert_eq!(
        pairs(&yields(&model, &outcome, "output"))[2..],
        [("d", Datum::Array(vec![arrival("y", int(2))])), ("e", int(1))]
    );
    // a join that needs two of its inputs, with one
    let partial = JOIN.replace(":synchronize{", ":partial{count: 2, ");
    assert_eq!(names(&ran(&partial).0, &ran(&partial).1), ["a", "b", "c", "d", "e"]);
    assert_eq!(failed(&partial.replace("on: true", "on: false")), [FailureKind::PartialUnmet]);
}

const ROUNDS: &str = r#"
(root:task);
(root)-|:control|->(a:task);
(a) =|:each{items: 0..2}|=>[
    -|x:calls|->(b:task {output: context.index + 1}),
    -|y:calls|->(c:task {output: context.index + 10}),
]
    [|x|, |y|]=|:JOIN|=>(d:task {output: context.arrivals, sum: SUM});
"#;

fn rounds(join: &str, sum: &str) -> (Model, Outcome) {
    ran(&ROUNDS.replace("JOIN", join).replace("SUM", sum))
}

#[test]
fn a_join_after_instances_gathers_the_arrivals_of_every_round() {
    // each arrival goes on by itself, in the order they happened
    let (model, outcome) = rounds(r#"multimerge{observe: "result"}"#, "null");
    assert_eq!(outcome.failures, []);
    let merged: Vec<_> = (yields(&model, &outcome, "output").into_iter())
        .filter(|(name, _)| name == "d")
        .map(|(_, arrivals)| arrivals)
        .collect();
    assert_eq!(merged.len(), 6);
    assert_eq!(merged[0], Datum::Array(vec![arrival("x", int(1))]));
    assert_eq!(merged[1], Datum::Array(vec![arrival("y", int(10))]));
    assert_eq!(merged[5], Datum::Array(vec![arrival("y", int(12))]));

    // one of each input, as often as there is one of each
    let (model, outcome) = rounds(r#"synchronize{observe: "result"}"#, "null");
    let paired: Vec<_> = (yields(&model, &outcome, "output").into_iter())
        .filter(|(name, _)| name == "d")
        .collect();
    assert_eq!(paired.len(), 3);
    assert_eq!(paired[2].1, Datum::Array(vec![arrival("x", int(3)), arrival("y", int(12))]));

    // a fold takes every arrival into one value, once, in the order of the inputs
    let fold = r#"reduce{observe: "result", initial: 0, combine: context.accumulator + context.arrival.value}"#;
    let (model, outcome) = rounds(fold, "context.accumulator");
    assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
    let folded = yields(&model, &outcome, "sum");
    assert_eq!(folded.iter().filter(|(name, _)| name == "d").count(), 1);
    assert_eq!(folded.last().unwrap().1, int(1 + 2 + 3 + 10 + 11 + 12));
    let Datum::Array(arrivals) = yields(&model, &outcome, "output").last().unwrap().1.clone() else {
        panic!()
    };
    assert_eq!(
        arrivals[..3],
        [arrival("x", int(1)), arrival("x", int(2)), arrival("x", int(3))]
    );

    // a key groups the iterations, and each group folds by itself in the order its key first arrived
    let keyed = fold.replace("initial: 0", "initial: 0, correlate: context.index == 1");
    let (model, outcome) = rounds(&keyed, "context.accumulator");
    assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
    let sums: Vec<_> = (yields(&model, &outcome, "sum").into_iter())
        .filter(|(name, _)| name == "d")
        .map(|(_, sum)| sum)
        .collect();
    assert_eq!(sums, [int(1 + 3 + 10 + 12), int(2 + 11)]);

    // a fold over nothing hands its target the value it starts from
    let (model, outcome) = ran(&ROUNDS
        .replace("items: 0..2", "items: 0..-1")
        .replace("JOIN", fold)
        .replace("SUM", "context.accumulator"));
    assert_eq!(pairs(&yields(&model, &outcome, "sum")), [("a", Datum::Null), ("d", int(0))]);
}

#[test]
fn a_context_key_comes_from_a_definition_the_environment_or_nothing() {
    let (model, outcome) = ran_with(
        r#"
(root:labelled);
(root)-|:control|->(a:task {output: [context.label, context.run, double(4), context.twice]});
(a)-|:control|->(b:task {output: context.missing});
(a)-|:control|->(c:task {output: double("one")});
"#,
        &Fixed(first),
        7,
    );
    assert_eq!(
        yields(&model, &outcome, "output")[0].1,
        Datum::Array(vec![text("from the definition"), int(7), int(8), int(14)])
    );
    // what nothing supplies is a failure of that field alone
    assert_eq!(names(&model, &outcome), ["a", "b", "c"]);
    assert_eq!(
        outcome.failures.iter().map(|failure| failure.kind).collect::<Vec<_>>(),
        [FailureKind::Unsupplied, FailureKind::Environment]
    );
    assert_eq!(outcome.failures[1].to_string(), "double takes one integer");
}

#[test]
fn expressions_follow_the_rules_of_the_language() {
    let value = |expression: &str| {
        let (model, outcome) = ran(&format!(
            "(root:task {{input: {{list: [1, 2, 3], word: \"Hello\", none: null}}}});\n(root)-|:control|->(a:task {{output: {expression}}});"
        ));
        match outcome.failures.first() {
            Some(failure) => Err(failure.kind),
            None => Ok(yields(&model, &outcome, "output")[0].1.clone()),
        }
    };
    assert_eq!(value("1 + 2 * 3"), Ok(int(7)));
    assert_eq!(value("7 / 2"), Ok(int(3)));
    assert_eq!(value("7 / 2.0"), Ok(Datum::Float(3.5)));
    assert_eq!(
        value("root.input.list[0] / ${root.input.list[1] - 2}"),
        Err(FailureKind::DivisionByZero)
    );
    assert_eq!(
        value("root.input.list[1] > 5 && root.input.list[9] > 0"),
        Ok(Datum::Bool(false))
    );
    assert_eq!(value("root.input.list[3]"), Err(FailureKind::IndexOutOfBounds));
    assert_eq!(value("root.input.list[1:9]"), Ok(Datum::Array(vec![int(2), int(3)])));
    assert_eq!(value("root.input.none == null"), Ok(Datum::Bool(true)));
    assert_eq!(value("root.input.list == null"), Ok(Datum::Bool(false)));
    assert_eq!(value("1 == 1.0"), Ok(Datum::Bool(true)));
    assert_eq!(value("root.input.word == root.input.list[0]"), Err(FailureKind::Shape));
    assert_eq!(
        value("root.input.list[0] == 1 ? upper(root.input.word) : root.input.list[9]"),
        Ok(text("HELLO"))
    );
    assert_eq!(value(r#"join(split("a,b", ","), "-")"#), Ok(text("a-b")));
    assert_eq!(
        value(r#"format("{} and {}", root.input.list[0], 1.5)"#),
        Ok(text("1 and 1.5"))
    );
    // doubled braces are literal, so a template can spell out an object or an empty pair
    assert_eq!(
        value(r#"format("{{\"n\": {}}} {{}} {x}", root.input.list[0])"#),
        Ok(text(r#"{"n": 1} {} {x}"#))
    );
    assert_eq!(
        value(r#"render("{who} is {n}", {who: root.input.word, n: 2})"#),
        Ok(text("Hello is 2"))
    );
    assert_eq!(
        value(r#"compose([root.input.word, root.input.none, ""], " ")"#),
        Ok(text("Hello"))
    );
    assert_eq!(value("contains(root.input.list, 2.0)"), Ok(Datum::Bool(true)));
    assert_eq!(value("len(root.input.word) + len(root.input.list)"), Ok(int(8)));
    assert_eq!(value("clamp(root.input.list[2], 0, 2)"), Ok(int(2)));
    assert_eq!(
        value("round(2.5) + floor(2.5) + ceil(2.5) + abs(0 - 2)"),
        Ok(int(3 + 2 + 3 + 2))
    );
    assert_eq!(value("min(root.input.list[0], 0.5)"), Ok(Datum::Float(0.5)));
    assert_eq!(value("sample(root.input.list, 2)"), Ok(Datum::Array(vec![int(1), int(2)])));
    assert_eq!(value("sample(root.input.list, 4)"), Err(FailureKind::InvalidSample));
    assert_eq!(value(r#"weighted(["a", 0], ["b", 2])"#), Ok(text("b")));
}

// how each read of one named value resolves, by the name of the step that reads
fn resolved(text: &str, read: &str, field: &str) -> Vec<(String, Resolved, bool)> {
    let model = compile(text);
    let plan = unfold(&model, model.names["root"]).unwrap_or_else(|errors| panic!("{errors:#?}"));
    let steps = plan.steps();
    let mut found: Vec<_> = (resolve(&model, &plan).into_iter())
        .filter(|resolved| {
            let binding = &model.bindings[resolved.binding.0];
            binding.owner == model.names[read] && binding.path.first().is_some_and(|first| first == field)
        })
        .filter_map(|resolved| {
            let reader = steps.iter().find(|step| step.address == resolved.reader)?;
            let ElementId::Vertex(vertex) = reader.element else {
                return None;
            };
            Some((
                model.vertices[vertex.0].name.clone().unwrap_or_default(),
                resolved.reach.how,
                resolved.reach.optional,
            ))
        })
        .collect();
    found.sort_by(|left, right| left.0.cmp(&right.0));
    found.dedup();
    found
}

#[test]
fn the_plan_says_where_every_read_resolves_before_anything_runs() {
    let how = |text: &str, read: &str, field: &str| -> Vec<(String, Resolved, bool)> { resolved(text, read, field) };
    let named = |found: &[(String, Resolved, bool)], name: &str| -> (Resolved, bool) {
        let (_, how, optional) = found
            .iter()
            .find(|(reader, ..)| reader == name)
            .unwrap_or_else(|| panic!("{name}"));
        (*how, *optional)
    };

    // the reader, a step it sits inside, a step before it and a step on a branch
    let found = how(
        r#"
(root:task {input: 1});
(root)-|:control|->(a:task {input: 2, output: self.input + root.input});
(a)-|:calls|->(b:task {output: a.input});
(a)-|:control{guard: a.input > 1}|->(c:task {output: 3});
(c)-|:control|->(d:task {output: a.input});
(a)-|:control|->(e:task {output: c.output});
"#,
        "a",
        "input",
    );
    assert_eq!(named(&found, "a"), (Resolved::Same, false));
    assert_eq!(named(&found, "b"), (Resolved::Same, false));
    assert_eq!(named(&found, "d"), (Resolved::Round, false));

    // a step behind a condition may not be there
    let found = how(
        r#"
(root:task);
(root)-|:control|->(a:task {input: 2});
(a)-|:control{guard: a.input > 1}|->(c:task {output: 3});
(a)-|:control|->(e:task {output: c.output});
"#,
        "c",
        "output",
    );
    assert_eq!(named(&found, "e"), (Resolved::Round, true));

    // the other branch of a split that takes one is never there
    let found = how(
        r#"
(root:task);
(root)-|:control|->(a:task {input: 2});
(a) =|:exclusive|=>[
    -|:control{guard: a.input > 1}|->(c:task {output: 3}),
    -|:control{guard: a.input <= 1}|->(d:task {output: c.output}),
];
"#,
        "c",
        "output",
    );
    assert_eq!(named(&found, "d"), (Resolved::Nothing, true));

    // a iteration reads its own iteration, and a step after the iterations cannot say which it means
    let found = how(
        r#"
(root:task);
(root)-|:control|->(a:task);
(a) =|:each{items: 0..2}|=>[
    -|:control|->(turn:task {output: context.index}),
];
(turn)-|:control|->(same:task {output: turn.output});
(a)-|:control|->(after:task {output: turn.output});
"#,
        "turn",
        "output",
    );
    assert_eq!(named(&found, "same"), (Resolved::Round, false));
    assert_eq!(named(&found, "after"), (Resolved::Ambiguous, true));

    // a loop: its own iteration inside, the iteration before for a carried value, the last iteration after
    let found = how(LOOP, "lookup", "output");
    assert_eq!(named(&found, "check"), (Resolved::Round, false));
    assert_eq!(named(&found, "after"), (Resolved::Last, false));
    assert!(
        found
            .iter()
            .any(|(reader, how, _)| reader == "lookup" && *how == Resolved::History)
    );
    // the value the back edge carries is read in the iteration before, where the loop's head is
    let model = compile(LOOP);
    let plan = unfold(&model, model.names["root"]).unwrap();
    let lookup = (plan.steps().into_iter())
        .find(|step| step.element == model.names["lookup"])
        .unwrap();
    let carried: Vec<_> = (resolve(&model, &plan).into_iter())
        .filter(|read| read.reach.how == Resolved::Previous)
        .collect();
    assert_eq!(carried.len(), 1);
    assert_eq!(carried[0].reader, lookup.address);
    assert_eq!(model.bindings[carried[0].binding.0].path, ["input"]);

    // the same run fails where the pass said it would
    let ambiguous = failed(
        r#"
(root:task);
(root)-|:control|->(a:task);
(a) =|:each{items: 0..2}|=>[
    -|:control|->(turn:task {output: context.index}),
];
(a)-|:control|->(after:task {output: turn.output});
"#,
    );
    assert_eq!(ambiguous, [FailureKind::Ambiguous]);
}

// an environment with a value of its own, and one field it supplies in place of what is written
struct Supplying {
    instead: bts_lang::BindingId,
    collection: bool,
}

impl Environment for Supplying {
    fn draw(&self, at: &Position, draw: Draw<'_>) -> Result<Datum, String> {
        Ok(first(at, draw))
    }

    fn call(&self, _: &Position, _: &str, args: &[Datum]) -> Result<Datum, String> {
        // the provider's value holds twice the argument, which only the provider can say
        match args {
            [Datum::Int(value)] => Ok(Datum::Foreign(Foreign::new(*value))),
            _ => Err("double takes one integer".to_owned()),
        }
    }

    fn instead(&self, run: usize, binding: bts_lang::BindingId) -> Option<Answer> {
        (binding == self.instead).then(|| {
            Answer::Is(if self.collection {
                Datum::Array((0..100).map(Datum::Int).collect())
            } else {
                Datum::Int(100 + run as i64)
            })
        })
    }

    fn open(&self, value: &Foreign) -> Result<Datum, String> {
        let held = value.get::<i64>().ok_or("not one of mine")?;
        Ok(Datum::Array(vec![Datum::Int(*held), Datum::Int(held * 2)]))
    }
}

#[test]
fn the_environment_supplies_a_field_in_place_of_what_is_written_and_opens_its_own_values() {
    let model = compile(
        r#"
(root:task);
(root)-|:control|->(a:task {input: 1, output: self.input + 1});
(a)-|:control|->(b:task {input: double(7), output: self.input[1], all: [0, ...self.input], part: self.input[0:1]});
(b)-|:control|->(c:task {input: b.input, output: self.input + 1});
"#,
    );
    let plan = unfold(&model, model.names["root"]).unwrap();
    let ElementId::Vertex(a) = model.names["a"] else { panic!() };
    let instead = (model.vertices[a.0].fields.iter().copied())
        .find(|id| model.bindings[id.0].path == ["input"])
        .unwrap();
    let outcome = run(
        &model,
        &plan,
        &Supplying {
            instead,
            collection: false,
        },
        3,
    );
    // the supplied value stands for the written one wherever it is read
    assert_eq!(pairs(&yields(&model, &outcome, "input"))[0], ("a", int(103)));
    assert_eq!(pairs(&yields(&model, &outcome, "output"))[0], ("a", int(104)));
    // the provider's value is carried whole, and opened when an expression looks inside
    let inputs = yields(&model, &outcome, "input");
    let Datum::Foreign(carried) = &inputs[1].1 else {
        panic!("{:?}", inputs[1])
    };
    assert_eq!(carried.get::<i64>(), Some(&7));
    assert_eq!(inputs[2].1, inputs[1].1);
    assert_eq!(pairs(&yields(&model, &outcome, "output"))[1], ("b", int(14)));
    assert_eq!(
        yields(&model, &outcome, "all")[1].1,
        Datum::Array(vec![int(0), int(7), int(14)])
    );
    assert_eq!(yields(&model, &outcome, "part")[1].1, Datum::Array(vec![int(7)]));
    // anything else done to it is the wrong shape
    assert_eq!(
        outcome.failures.iter().map(|failure| failure.kind).collect::<Vec<_>>(),
        [FailureKind::Shape]
    );
}

#[test]
fn unrolling_preserves_occurrences_with_written_and_replaced_counts() {
    let model = compile(
        r#"
(root:task)-|:control|->(a:task);
(a) =|:each{items: 0..1}|=>[-|:calls|->(b:task {output: context.index, prior: context.history.b})];
"#,
    );
    let plan = unfold(&model, model.names["root"]).unwrap();
    let expanded = bts_lang::walking::unroll(&model, plan.clone(), 2);
    assert_ne!(plan, expanded);
    assert_eq!(bts_lang::walking::unroll(&model, expanded.clone(), 1), plan);
    let original = run(&model, &plan, &Fixed(first), 0);
    assert!(original.failures.is_empty());
    assert_eq!(run(&model, &expanded, &Fixed(first), 0), original);
    let env = Supplying {
        instead: model.splits[0].props[0],
        collection: true,
    };
    let changed = run(&model, &plan, &env, 0);
    assert_eq!(
        changed
            .occurrences
            .iter()
            .filter(|o| matches!(o.what, Occurred::Round { .. }))
            .count(),
        100
    );
    assert_eq!(run(&model, &expanded, &env, 0), changed);
}

#[test]
fn control_arriving_at_an_edge_obeys_its_guard() {
    let source = r#"
        (root:task {ready: true}) -|trigger:control|->|handoff|;
        (draft:task)-|handoff:control{guard: root.ready}|->(review:task {output: "done"});
    "#;
    let (model, outcome) = ran(source);
    assert_eq!(outcome.failures, []);
    assert_eq!(
        pairs(&yields(&model, &outcome, "output")),
        [("review", Datum::Str("done".into()))]
    );
    let (model, outcome) = ran(&source.replace("ready: true", "ready: false"));
    assert_eq!(outcome.failures, []);
    assert!(names(&model, &outcome).is_empty());
}

#[test]
fn an_edge_sourced_data_connection_has_no_port_value() {
    let source = r#"
        (root:task)-|:control|->(draft:task {id: ~|:data {42}|~>})
            -|handoff:control|->(review:task)-|:control|->(audit:task {
                output: <~|(draft).id|~,
            });
        |handoff|-|record:data|->(audit);
    "#;
    let (model, outcome) = ran(source);
    let ElementId::Edge(record) = model.names["record"] else {
        panic!()
    };
    assert!(model.edges[record.0].wire.is_none());
    let plan = unfold(&model, model.names["root"]).unwrap();
    let audit = plan
        .steps()
        .into_iter()
        .find(|step| step.element == model.names["audit"])
        .unwrap();
    let [wire] = audit.takes.as_slice() else {
        panic!("audit takes one wire")
    };
    assert_eq!(model.edges[wire.0].source, model.names["draft"]);
    assert!(model.edges[wire.0].wire.is_some());
    assert!(outcome.failures.is_empty());
    assert_eq!(yields(&model, &outcome, "output").last().unwrap().1, int(42));

    let wrong_wire = source.replace("<~|(draft).id|~", "<~|inputs: [{from: (draft).id, wire: |record|}]|~");
    let errors = compile_module_with_provider(
        Source {
            name: "wire.bt",
            text: &wrong_wire,
        },
        &PROVIDER,
        false,
    )
    .unwrap_err();
    assert!(errors.iter().any(|error| error.what.contains("different pair of endpoints")));
}

#[test]
fn a_join_delivers_through_an_edge() {
    for delivery in ["|out:data|->(report:task {output: context.arrivals})", "|out|"] {
        let mut source = format!("(root:task)-|:control|->(a:task); [(a)-|ticket:control|->]=|gate:multimerge|=>{delivery};");
        if delivery == "|out|" {
            source.push_str("(other:task)-|out:link|->(report:task {output: context.arrivals});");
        }
        source.push_str("[|out|]=|:multimerge|=>(receipt:task);");
        let (model, outcome) = ran(&source);
        assert_eq!(names(&model, &outcome), ["a", "report", "receipt"]);
        assert_eq!(model.joins[0].target, model.names["out"]);
        assert_eq!(
            pairs(&yields(&model, &outcome, "output")),
            [
                ("a", Datum::Null),
                ("report", Datum::Array(vec![arrival("ticket", Datum::Null)])),
                ("receipt", Datum::Null)
            ]
        );
        if delivery != "|out|" {
            let ElementId::Edge(out) = model.names["out"] else { panic!() };
            assert_eq!(model.edges[out.0].source, model.names["gate"]);
        }
    }
}

#[test]
fn graph_scope_runs_its_entries_and_waits_for_an_exit() {
    let source = r#"
        (root:task {on: true});
        (root)-|:control|->(kitchen:graph {dish: (cook).output}
            -|:entry|->(prep:task {output: 1})-|:exit{guard: root.on}|->,
            -|:entry|->(cook:task {output: 2})-|:exit{guard: root.on}|->,
        )-|:control|->(serve:task {output: kitchen.dish});
    "#;
    for (on, wanted) in [
        (true, vec!["kitchen", "prep", "cook", "serve"]),
        (false, vec!["kitchen", "prep", "cook"]),
    ] {
        let (model, outcome) = ran(&source.replace("on: true", &format!("on: {on}")));
        assert_eq!(outcome.failures, []);
        assert_eq!(names(&model, &outcome), wanted);
        let graph = outcome.steps().next().unwrap().0;
        assert_eq!(outcome.occurrences[graph].gathered, Some(Datum::Array(vec![int(1), int(2)])));
        if on {
            assert_eq!(yields(&model, &outcome, "output").last().unwrap().1, int(2));
        }
    }
}

#[test]
fn a_control_arrival_at_a_set_runs_each_vertex() {
    let (model, outcome) = ran("(root:task)-|deliver:control|->(:set (cake:task), (smell:task));");
    assert_eq!(outcome.failures, []);
    assert_eq!(names(&model, &outcome), ["cake", "smell"]);
}

#[test]
fn control_visits_each_graph_instances_own_steps() {
    let (model, outcome) = ran(r#"
        +(review:graph -|:entry|->(draft:task)-|:control|->(approve:task)-|:exit|->);
        (root:task)-|:control|->(legal:review)-|:control|->(finance:review)-|:control|->(done:task);
    "#);
    assert_eq!(outcome.failures, []);
    assert_eq!(
        names(&model, &outcome),
        ["legal", "draft", "approve", "finance", "draft", "approve", "done"]
    );
    assert_ne!(
        model.graphs[&model.names["legal"].vertex_end()].names["draft"],
        model.graphs[&model.names["finance"].vertex_end()].names["draft"]
    );
}

#[test]
fn explicit_edge_rank_is_preserved_in_each_split_instance() {
    let (model, outcome) =
        ran("(root:task)=|:each{items: [0,1]}|=>[-|:control{rank: 2}|->(late:task), -|:control{rank: 0}|->(early:task)];");
    assert_eq!(outcome.failures, []);
    assert_eq!(names(&model, &outcome), ["early", "late", "early", "late"]);
}

#[test]
fn ranked_siblings_interleave_with_parallel_branches() {
    let (model, outcome) = ran(
        "(root:task)=|:parallel|=>[-|:control{rank: 2}|->(last:task), -|:control{rank: 0}|->(first:task)]; (root)-|:control{rank: 1}|->(middle:task);",
    );
    assert_eq!(outcome.failures, []);
    assert_eq!(names(&model, &outcome), ["first", "middle", "last"]);
    let branches: Vec<_> = outcome
        .occurrences
        .iter()
        .filter(|o| matches!(o.what, Occurred::Branch { .. }))
        .collect();
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[0].parent, branches[1].parent);
    let middle = outcome
        .steps()
        .find(|(_, o)| matches!(o.what, Occurred::Step {element, ..} if element == model.names["middle"]))
        .unwrap()
        .1;
    assert_ne!(middle.parent, branches[0].parent);
}

#[test]
fn timed_edges_run_when_ready_in_each_occurrence() {
    use std::time::Duration;
    struct Clock;
    impl Environment for Clock {
        fn draw(&self, at: &Position, draw: Draw<'_>) -> Result<Datum, String> {
            Ok(first(at, draw))
        }
        fn event(&self, at: &Position, name: &str, earliest: Duration) -> Option<Duration> {
            assert_eq!(at.run, 4);
            match (name, at.rounds.as_slice()) {
                ("paid", [0]) => Some(earliest + Duration::from_secs(1)),
                ("paid", [1]) => None,
                other => panic!("{other:?}"),
            }
        }
    }
    let (model, outcome) = ran_with(
        r#"
        (root:task)=|:each{items:[1,2]}|=>[-|:control|->(start:task)];
        (start)-|:control{after:10}|->(late:task);
        (start)-|:control{after:2,event:"paid"}|->(paid:task);
        (start)-|:control|->(immediate:task);
    "#,
        &Clock,
        4,
    );
    assert_eq!(outcome.failures, []);
    assert_eq!(
        names(&model, &outcome),
        ["start", "immediate", "paid", "late", "start", "immediate", "late"]
    );
}

#[test]
fn cancellation_preserves_completed_work_and_other_instances() {
    let (model, out) = ran(r#"(root:task)=|:each{items:[0,1]}|=>[-|:control|->(begin:task)];
        (begin)-|:control|->(done:task);
        (begin)-|slow:control{after:10}|->(work:task);
        (begin)-|:control{after:2, guard:context.index == 0}|->(stop:task)-|:cancels|->|slow|;
    "#);
    assert_eq!(out.failures, []);
    assert_eq!(names(&model, &out), ["begin", "done", "stop", "begin", "done", "work"]);
}

#[test]
fn cancelling_joins_stop_the_inputs_that_are_still_waiting() {
    for (kind, winners) in [
        ("discriminator{cancel_remaining:true}", vec!["one", "finish"]),
        ("partial{count:2,cancel_remaining:true}", vec!["one", "two", "finish"]),
    ] {
        let (model, out) = ran(&format!(
            r#"(root:task)=|:parallel|=>[
            -|c:control{{after:3}}|->(three:task), -|b:control{{after:2}}|->(two:task), -|a:control{{after:1}}|->(one:task)];
            [|a|,|b|,|c|]=|:{kind}|=>(finish:task);"#
        ));
        assert_eq!(out.failures, []);
        assert_eq!(names(&model, &out), winners);
    }
}

#[test]
fn runs_the_walks_in_the_language_reference() {
    for (example, entry, expected) in [
        (
            "example.transition",
            "(root:vertex)=|:parallel|=>[-|:control|->(legal),-|:control|->(finance)];",
            &["legal", "finance", "publish", "archive"][..],
        ),
        (
            "example.cancellation",
            "(root:vertex)-|:control|->(start);",
            &["start", "timeout"],
        ),
        (
            "example.calls",
            "(root:vertex)-|:control|->(request);",
            &["request", "lookup"],
        ),
        (
            "example.graph-boundary",
            "(root:vertex)-|:control|->(order);",
            &["order", "kitchen", "prep", "serve"],
        ),
        ("example.join-delivery", "(root:vertex)-|:control|->(a);", &["a", "report"]),
    ] {
        let example = bts_lang::spec::SPEC
            .examples
            .iter()
            .find(|e| e.id.as_str() == example)
            .unwrap();
        let (model, outcome) = ran(&format!("{}\n{entry}", example.source));
        assert_eq!(outcome.failures, [], "{}", example.id.as_str());
        assert_eq!(names(&model, &outcome), expected, "{}", example.id.as_str());
    }
}

#[test]
fn transition_composes_a_join_and_split_for_each_firing() {
    let source = r#"
        (root:task)=|:parallel|=>[-|a:control|->(one:task),-|b:control|->(two:task)];
        [|a|,|b|]=|gate:transition|=>[-|:control|->(publish:task),-|:control|->(archive:task)];
    "#;
    let (model, outcome) = ran(source);
    assert_eq!(outcome.failures, []);
    assert_eq!(names(&model, &outcome), ["one", "two", "publish", "archive"]);
    let chosen = source
        .replace(
            "gate:transition",
            r#"gate:transition{join:"partial",count:2,split:"exclusive"}"#,
        )
        .replace(":control|->(publish", ":control{weight:0}|->(publish")
        .replace(":control|->(archive", ":control{weight:1}|->(archive");
    let (model, outcome) = ran(&chosen);
    assert_eq!(outcome.failures, []);
    assert_eq!(names(&model, &outcome), ["one", "two", "archive"]);
    let (model, outcome) = ran(&source.replace("gate:transition", r#"gate:transition{join:"multimerge"}"#));
    assert_eq!(outcome.failures, []);
    assert_eq!(
        names(&model, &outcome),
        ["one", "two", "publish", "archive", "publish", "archive"]
    );
}

#[test]
fn a_timeout_cancels_only_the_selected_graph_instance() {
    let (model, out) = ran(r#"
        +(process:graph -|:entry|->(begin:task)-|:control{after:10}|->(end:task)-|:exit|->);
        (root:task)-|:control|->(west:process)-|:control|->(closed:task);
        (root)-|:control|->(east:process)-|:control|->(delivered:task);
        (root)-|:control{after:2}|->(timeout:task)-|:cancels|->(west);
    "#);
    assert_eq!(out.failures, []);
    let completed: Vec<_> = out
        .steps()
        .filter_map(|(_, o)| match o.what {
            Occurred::Step { element, .. } => Some(element),
            _ => None,
        })
        .collect();
    for expected in [
        model.names["delivered"],
        model.graphs[&model.names["east"].vertex_end()].names["end"],
    ] {
        assert!(completed.contains(&expected))
    }
    for cancelled in [
        model.names["closed"],
        model.graphs[&model.names["west"].vertex_end()].names["end"],
    ] {
        assert!(!completed.contains(&cancelled))
    }
}

#[test]
fn discriminator_continues_before_a_later_timer_finishes() {
    let (model, out) = ran(r#"
        (root:task)=|:parallel|=>[-|a:control{after:1}|->(one:task), -|b:control{after:5}|->(two:task)];
        [|a|,|b|]=|:discriminator|=>(finish:task);
    "#);
    assert_eq!(out.failures, []);
    assert_eq!(names(&model, &out), ["one", "finish", "two"]);
}

#[test]
fn a_relay_delivers_each_payload_value() {
    let object = |key: &str, value| Datum::Object(vec![(key.to_owned(), value)]);
    for (payload, expected) in [
        ("", Datum::Null),
        ("{}", Datum::Null),
        ("{{}}", Datum::Object(vec![])),
        ("{17}", int(17)),
        ("{config.n}", int(4)),
        ("{double(config.n)}", int(8)),
        ("{config.n > 3 ? 5 : 2}", int(5)),
        ("{id: {nested: 17}}", object("id", object("nested", int(17)))),
    ] {
        let source = format!(
            "(config:vars {{n: 4}});
(root:task)-|:control|->(a:task {{output: ~|:data {payload}|~>}})
    -|:control|->(b:task {{ticket: <~|receipt:data output|~>}})
        -|:control|->(c:task {{ticket: <~, output: [self.ticket]}});"
        );
        let (model, outcome) = ran(&source);
        assert!(outcome.failures.is_empty(), "{payload}: {:?}", outcome.failures);
        assert_eq!(
            yields(&model, &outcome, "output").last().unwrap().1,
            Datum::Array(vec![expected]),
            "{payload}"
        );
    }
}

// ---- composition ----

mod composition {
    use super::*;
    use bts_lang::semantics::compile_module;

    // an environment that takes the first alternative, or the one a test names by the position of its move
    struct Draws<F>(F);

    impl<F: Fn(&Position, &[f64]) -> usize> Environment for Draws<F> {
        fn draw(&self, at: &Position, draw: Draw<'_>) -> Result<Datum, String> {
            match draw {
                Draw::Weighted(weights) => Ok(Datum::Int((self.0)(at, weights) as i64)),
                _ => Err("only weighted draws are expected".to_owned()),
            }
        }
    }

    fn first(_: &Position, weights: &[f64]) -> usize {
        weights.iter().position(|weight| *weight > 0.0).unwrap()
    }

    // order support: a customer and an assistant
    const ORDER: &str = r#"
+(user_act:edge {message: {type: "string"}})-|:extends|->(action);
+(agent_act:edge {message: {type: "string"}})-|:extends|->(action);
+(ask:edge)-|:extends|->(user_act);
+(thank:edge)-|:extends|->(user_act);
+(answer:edge)-|:extends|->(agent_act);
+(farewell:edge)-|:extends|->(agent_act);

+(customer:graph
    -|:entry|->(opening:vertex)
        -|:ask {message: "Where is my order A-1041?"}|->(awaiting:vertex)
            -|:answer|->(satisfied:vertex {heard: context.actions[1].message})
                -|:thank {message: "Thanks, that is all."}|->(leaving:vertex)
                    -|:farewell|->(done:vertex)
                        -|:exit|->,
)
    -|:emits|->(user_act)
    -|:accepts|->(agent_act);

+(assistant:graph
    -|:entry|->(listening:vertex)
        -|:ask|->(looking:vertex {order: "A-1041"})
            -|:control|->(found:vertex {status: "ships Thursday"})
                -|:answer {message: "Your order ${found.status}."}|->(waiting:vertex)
                    -|:thank|->(closing:vertex)
                        -|:farewell {message: "Goodbye."}|->(finished:vertex)
                            -|:exit|->,
)
    -|:emits|->(agent_act)
    -|:accepts|->(user_act);

(conversation:composition {turns: len(context.actions), status: (agent).(found).status}
    (user:customer),
    (agent:assistant),
);
"#;

    fn compile(text: &str) -> Model {
        compile_module(text, false).unwrap_or_else(|errors| panic!("{errors:#?}"))
    }

    fn errors(text: &str) -> Vec<String> {
        match compile_module(text, false) {
            Ok(_) => Vec::new(),
            Err(errors) => errors.into_iter().map(|error| error.what).collect(),
        }
    }

    fn ran_with(text: &str, root: &str, environment: &dyn Environment) -> (Model, Outcome) {
        let model = compile(text);
        let plan = unfold(&model, model.names[root]).unwrap_or_else(|errors| panic!("{errors:#?}"));
        let outcome = run(&model, &plan, environment, 0);
        (model, outcome)
    }

    fn ran(text: &str, root: &str) -> (Model, Outcome) {
        ran_with(text, root, &Draws(first))
    }

    // each state arrived at, in order, as `member.state`
    fn states(model: &Model, outcome: &Outcome) -> Vec<String> {
        let name = |element: ElementId| match element {
            ElementId::Vertex(vertex) => model.vertices[vertex.0].name.clone().unwrap_or_default(),
            _ => String::new(),
        };
        (outcome.occurrences.iter())
            .filter_map(|occurrence| {
                let Occurred::Step { element, .. } = occurrence.what else {
                    return None;
                };
                let moved = &outcome.occurrences[occurrence.parent?];
                let Occurred::Move { .. } = moved.what else { return None };
                let Occurred::Step { element: member, .. } = outcome.occurrences[moved.parent?].what else {
                    return None;
                };
                Some(format!("{}.{}", name(member), name(element)))
            })
            .collect()
    }

    // each action taken, in order, as `member kind: message`
    fn exchange(outcome: &Outcome) -> Vec<String> {
        let mut seen = Vec::new();
        let mut lines = Vec::new();
        for occurrence in &outcome.occurrences {
            let Occurred::Move {
                index,
                action: Some(action),
                ..
            } = &occurrence.what
            else {
                continue;
            };
            if seen.contains(index) {
                continue;
            }
            seen.push(*index);
            let text = |key: &str| match action.get(key) {
                Some(Datum::Str(text)) => text.clone(),
                _ => String::new(),
            };
            lines.push(format!("{} {}: {}", text("component"), text("kind"), text("message")));
        }
        lines
    }

    #[test]
    fn two_members_walk_to_a_readable_exchange() {
        let (model, outcome) = ran(ORDER, "conversation");
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        assert_eq!(
            exchange(&outcome),
            [
                "user ask: Where is my order A-1041?",
                "agent answer: Your order ships Thursday.",
                "user thank: Thanks, that is all.",
                "agent farewell: Goodbye.",
            ]
        );
        assert_eq!(
            states(&model, &outcome),
            [
                "user.opening",
                "agent.listening",
                "user.awaiting",
                "agent.looking",
                "agent.found",
                "agent.waiting",
                "user.satisfied",
                "user.leaving",
                "agent.closing",
                "agent.finished",
                "user.done",
            ]
        );
    }

    fn yielded(model: &Model, outcome: &Outcome, name: &str, field: &str) -> Vec<Datum> {
        (outcome.occurrences.iter().enumerate())
            .filter(|(_, occurrence)| {
                matches!(occurrence.what, Occurred::Step { element: ElementId::Vertex(vertex), .. }
                    | Occurred::Scope { holder: ElementId::Vertex(vertex), .. }
                    if model.vertices[vertex.0].name.as_deref() == Some(name))
            })
            .filter_map(|(index, _)| outcome.yielded(index, field).cloned())
            .collect()
    }

    #[test]
    fn a_state_reads_the_actions_as_they_stood_when_it_was_reached() {
        let (model, outcome) = ran(ORDER, "conversation");
        assert_eq!(
            yielded(&model, &outcome, "satisfied", "heard"),
            [text("Your order ships Thursday.")]
        );
        // the composition itself sees every action
        assert_eq!(yielded(&model, &outcome, "conversation", "turns"), [Datum::Int(4)]);
        assert_eq!(yielded(&model, &outcome, "conversation", "status"), [text("ships Thursday")]);
    }

    #[test]
    fn a_state_reads_each_earlier_time_a_state_was_reached() {
        // `found` has not been reached when `looking` runs, and has been reached once when `closing` does
        let source = ORDER
            .replace(
                r#"(looking:vertex {order: "A-1041"})"#,
                r#"(looking:vertex {order: "A-1041", earlier: len(context.history.found)})"#,
            )
            .replace(
                "(closing:vertex)",
                "(closing:vertex {earlier: len(context.history.found), own: len(context.history.closing)})",
            );
        let (model, outcome) = ran(&source, "conversation");
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        assert_eq!(yielded(&model, &outcome, "looking", "earlier"), [Datum::Int(0)]);
        assert_eq!(yielded(&model, &outcome, "closing", "earlier"), [Datum::Int(1)]);
        // a state is not among its own earlier times
        assert_eq!(yielded(&model, &outcome, "closing", "own"), [Datum::Int(0)]);
    }

    #[test]
    fn an_illegal_state_names_the_states_and_the_action() {
        let source = ORDER.replace("-|:thank|->(closing:vertex)", "-|:ask|->(closing:vertex)");
        assert_eq!(
            errors(&source),
            ["`user` at `satisfied` emits `thank`, which `agent` at `waiting` cannot accept"]
        );
    }

    #[test]
    fn members_that_stop_short_of_their_exits_are_a_deadlock() {
        let source = ORDER.replace(
            "-|:farewell {message: \"Goodbye.\"}|->(finished:vertex)\n                            -|:exit|->,",
            "-|:exit|->,",
        );
        assert_eq!(
            errors(&source),
            [
                "the composition can stop with `user` at `leaving` and `agent` at `closing`, where no member can move and `user` is not at an exit"
            ]
        );
    }

    const ACTS: &str = r#"
+(say:edge {message: {type: "string"}})-|:extends|->(action);
+(ping:edge)-|:extends|->(say);
+(pong:edge)-|:extends|->(say);
+(stop:edge)-|:extends|->(say);
"#;

    #[test]
    fn members_must_compose() {
        let both = format!(
            r#"{ACTS}
+(mover:graph
    -|:entry|->(a:vertex)
        -|:ping {{message: "x"}}|->(b:vertex)
            -|:exit|->,
)
    -|:emits|->(ping);
(pair:composition
    (one:mover),
    (two:mover),
);
"#
        );
        assert_eq!(
            errors(&both),
            ["`ping` is emitted by both `one` and `two`, one member emits an action"]
        );
        let undeclared = format!(
            r#"{ACTS}
+(mover:graph
    -|:entry|->(a:vertex)
        -|:ping {{message: "x"}}|->(b:vertex)
            -|:exit|->,
);
(pair:composition
    (one:mover),
);
"#
        );
        assert_eq!(
            errors(&undeclared),
            [
                "`ping` is an action `one` neither emits, accepts nor times, state it on the kind with -|:emits|->(ping), -|:accepts|->(ping) or -|:times|->(ping)"
            ]
        );
        let parallel = format!(
            r#"{ACTS}
+(mover:graph
    -|:entry|->(a:vertex)
        -|:control|->(b:vertex)
            -|:exit|->,
    (a)-|:control|->(c:vertex)
        -|:exit|->,
);
(pair:composition
    (one:mover),
);
"#
        );
        assert_eq!(
            errors(&parallel),
            ["`a` has more than one step of its own to take, choose among them with an exclusive split"]
        );
        let vertex = "(pair:composition\n    (one:vertex),\n);\n";
        assert_eq!(errors(vertex), ["a composition needs a member, and a member is a graph"]);
        let unknown =
            "+(mover:graph -|:entry|->(a:vertex)-|:exit|->,)-|:emits|->(control);\n(pair:composition\n    (one:mover),\n);\n";
        assert_eq!(
            errors(unknown),
            ["`mover` emits `control`, which is not an action kind, an action kind is an edge kind that extends action"]
        );
    }

    // a rally: the server chooses by weight to go on or to stop, and the receiver answers each ping
    fn rally(rate: &str) -> String {
        format!(
            r#"{ACTS}
+(server:graph
    -|:entry|->(serving:vertex {{round: len(context.actions)}})
        =|:exclusive|=>[
            -|:ping{{weight: 3}} {{message: "ping ${{serving.round}}"}}|->(waiting:vertex),
            -|:stop{{weight: 1}} {{message: "enough"}}|->(done:vertex),
        ],
    (waiting)-|:pong|->(serving),
    (done)-|:exit|->,
)
    -|:emits|->(ping)
    -|:emits|->(stop)
    -|:accepts|->(pong);
+(receiver:graph
    -|:entry|->(ready:vertex)
        -|:ping|->(thinking:vertex)
            -|:control|->(replying:vertex)
                -|:pong {{message: "pong"}}|->(ready),
    (ready)-|:stop|->(resting:vertex)
        -|:exit|->,
)
    -|:emits|->(pong)
    -|:accepts|->(ping)
    -|:accepts|->(stop);
(game:composition
    (a:server{rate}),
    (b:receiver),
);
"#
        )
    }

    #[test]
    fn a_member_chooses_its_own_step_by_weight_and_a_cycle_goes_round() {
        // the second weight on the third time the server chooses, the first before
        let environment =
            Draws(|at: &Position, weights: &[f64]| usize::from(weights == [3.0, 1.0] && at.rounds.last() >= Some(&7)));
        let (model, outcome) = ran_with(&rally(""), "game", &environment);
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        assert_eq!(
            exchange(&outcome),
            [
                "a ping: ping 0",
                "b pong: pong",
                "a ping: ping 2",
                "b pong: pong",
                "a stop: enough"
            ]
        );
        // a state arrived at again is a new occurrence with its own values
        assert_eq!(
            yielded(&model, &outcome, "serving", "round"),
            [Datum::Int(0), Datum::Int(2), Datum::Int(4)]
        );
    }

    #[test]
    fn the_member_that_moves_is_drawn_by_rate() {
        // two members that never meet, each with one step of its own
        let source = r#"
+(walker:graph
    -|:entry|->(here:vertex)
        -|:control|->(there:vertex)
            -|:exit|->,
);
(race:composition
    (slow:walker),
    (fast:walker{rate: 3}),
);
"#;
        let seen = std::sync::Mutex::new(Vec::new());
        let environment = Draws(|_: &Position, weights: &[f64]| {
            seen.lock().unwrap().push(weights.to_vec());
            weights.len() - 1
        });
        let (model, outcome) = ran_with(source, "race", &environment);
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        assert_eq!(*seen.lock().unwrap(), [vec![1.0, 3.0]]);
        assert_eq!(
            states(&model, &outcome),
            ["slow.here", "fast.here", "fast.there", "slow.there"]
        );
    }

    #[test]
    fn a_member_that_times_an_action_says_when_it_happens_and_the_first_to_finish_goes() {
        // two members that never meet, each with two actions of its own, and a member that times each
        let source = r#"
+(hold:vertex{seconds: {type: "number"}});
+(ping:edge)-|:extends|->(action);
+(pong:edge)-|:extends|->(action);
+(pinger:graph
    -|:entry|->(first:vertex)
        -|:ping|->(second:vertex)
            -|:ping|->(last:vertex)
                -|:exit|->,
)
    -|:emits|->(ping);
+(ponger:graph
    -|:entry|->(first:vertex)
        -|:pong|->(second:vertex)
            -|:pong|->(last:vertex)
                -|:exit|->,
)
    -|:emits|->(pong);
+(slowly:graph
    -|:entry|->(holding:hold{seconds: 5})
        -|:ping|->(holding),
    (holding)-|:exit|->,
)
    -|:times|->(ping);
+(quickly:graph
    -|:entry|->(holding:hold{seconds: 2})
        -|:pong|->(holding),
    (holding)-|:exit|->,
)
    -|:times|->(pong);
(race:composition
    (slow:pinger),
    (fast:ponger),
    (five:slowly),
    (two:quickly),
);
"#;
        // a provider that keeps time: a state takes the seconds it states, and no time when it states none
        struct Steady;
        impl Environment for Steady {
            fn keeps_time(&self, _: bts_lang::VertexId) -> bool {
                true
            }
            fn timer(&self, _: &Position, _: bts_lang::VertexId, stated: &[(String, Datum)]) -> Result<f64, String> {
                Ok(match stated.iter().find(|(key, _)| key == "seconds") {
                    Some((_, Datum::Int(seconds))) => *seconds as f64,
                    _ => 0.0,
                })
            }
            fn draw(&self, _: &Position, _: Draw<'_>) -> Result<Datum, String> {
                Err("nothing is drawn".to_owned())
            }
        }
        let (model, outcome) = ran_with(source, "race", &Steady);
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        let acted: Vec<String> = (states(&model, &outcome).into_iter())
            .filter(|state| !state.ends_with(".holding") && !state.ends_with(".first"))
            .collect();
        assert_eq!(acted, ["fast.second", "fast.last", "slow.second", "slow.last"]);
        let mut waited: Vec<(usize, f64)> = Vec::new();
        for occurrence in &outcome.occurrences {
            if let Occurred::Move { index, waited: took, .. } = &occurrence.what
                && *index > 0
                && !took.is_zero()
            {
                waited.push((*index, took.as_secs_f64()));
            }
        }
        waited.sort_by_key(|(index, _)| *index);
        // The timers run at once. The fast member acts after two seconds and after two more. The slow
        // one has had five to go since the start, so it acts a second later, and then takes five more.
        assert_eq!(waited, [(1, 2.0), (2, 2.0), (3, 1.0), (4, 5.0)]);
        // with no provider that keeps time, the same members move and nothing takes any
        let (_, outcome) = ran(source, "race");
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        // an action waits where the member that times it has no edge for it, and one that never comes is reported
        let once = source.replace(
            "        -|:ping|->(holding),\n    (holding)-|:exit|->,",
            "        -|:ping|->(spent:vertex)\n            -|:exit|->,",
        );
        let errors = errors(&once);
        assert!(errors[0].contains("`slow` is not at an exit"), "{errors:?}");
        // a member times what the others do
        let both = source.replace("    -|:times|->(ping);", "    -|:times|->(ping)\n    -|:emits|->(ping);");
        let errors = self::errors(&both);
        assert!(errors.iter().any(|error| error.contains("takes part in it")), "{errors:?}");
    }

    #[test]
    fn a_condition_that_leaves_an_action_unaccepted_is_an_illegal_state_of_the_run() {
        let source = ORDER.replace(
            "-|:thank|->(closing:vertex)",
            "-|:thank{guard: found.status == \"lost\"}|->(closing:vertex)",
        );
        let (_, outcome) = ran(&source, "conversation");
        let failures: Vec<_> = (outcome.failures.iter())
            .map(|failure| (failure.kind, failure.to_string()))
            .collect();
        assert_eq!(
            failures,
            [(
                FailureKind::IllegalState,
                "`user` at `satisfied` emits `thank`, which `agent` at `waiting` cannot accept".to_owned()
            )]
        );
    }

    #[test]
    fn a_composition_is_a_member_and_hides_what_it_exchanges() {
        let source = format!(
            r#"{ACTS}
+(report:edge {{message: {{type: "string"}}}})-|:extends|->(action);
+(asker:graph
    -|:entry|->(asking:vertex)
        -|:ping {{message: "ready?"}}|->(hearing:vertex)
            -|:pong|->(telling:vertex)
                -|:report {{message: "they are ready"}}|->(told:vertex {{seen: len(context.actions)}})
                    -|:exit|->,
)
    -|:emits|->(ping)
    -|:emits|->(report)
    -|:accepts|->(pong);
+(answerer:graph
    -|:entry|->(idle:vertex)
        -|:ping|->(answering:vertex)
            -|:pong {{message: "yes"}}|->(answered:vertex)
                -|:exit|->,
)
    -|:emits|->(pong)
    -|:accepts|->(ping);
+(listener:graph
    -|:entry|->(open:vertex)
        -|:report|->(informed:vertex {{seen: len(context.actions), from: context.actions[0].component}})
            -|:exit|->,
)
    -|:accepts|->(report);
(outer:composition {{seen: len(context.actions)}}
    (pair:composition
        (p:asker),
        (q:answerer),
    ),
    (r:listener),
);
"#
        );
        let (model, outcome) = ran(&source, "outer");
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        // the pair sees its own exchange and its report, the outer composition sees the report only
        assert_eq!(yielded(&model, &outcome, "told", "seen"), [Datum::Int(3)]);
        assert_eq!(yielded(&model, &outcome, "informed", "seen"), [Datum::Int(1)]);
        assert_eq!(yielded(&model, &outcome, "informed", "from"), [text("pair")]);
        assert_eq!(yielded(&model, &outcome, "outer", "seen"), [Datum::Int(1)]);
        // an action exchanged inside the pair is the pair's own
        let leaked = source.replace(
            "    -|:accepts|->(report);",
            "    -|:accepts|->(report)\n    -|:accepts|->(pong);",
        );
        assert_eq!(
            errors(&leaked),
            ["`pong` is exchanged inside `pair`, so `r` cannot emit, accept or time it"]
        );
    }

    #[test]
    fn control_goes_on_after_a_composition_and_a_state_runs_what_it_calls() {
        let source = r#"
+(worker:graph
    -|:entry|->(start:vertex)
        -|:calls|->(inner:vertex {note: "inside"}),
    (start)-|:control|->(end:vertex {saw: inner.note})
        -|:exit|->,
);
(root:vertex)
    -|:control|->(both:composition
        (w:worker),
    )
        -|:control|->(after:vertex {saw: (both).(w).(end).saw});
"#;
        let (model, outcome) = ran(source, "root");
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        assert_eq!(yielded(&model, &outcome, "end", "saw"), [text("inside")]);
        assert_eq!(yielded(&model, &outcome, "after", "saw"), [text("inside")]);
    }

    #[test]
    fn a_state_calls_a_composition_and_says_what_it_came_to() {
        let source = r#"
+(say:edge {text: {type: "string"}})-|:extends|->(action);
+(request:edge)-|:extends|->(say);
+(reason:edge)-|:extends|->(say);
+(tell:edge {content: {type: "string"}})-|:extends|->(action);
+(rider:graph
    -|:entry|->(silent:vertex)
        -|:request {text: "Can I book a repair?"}|->(asked:vertex)
            -|:reason {text: "The tire is flat."}|->(told:vertex)
                -|:exit|->,
)
    -|:emits|->(say);
+(message:graph
    -|:entry|->(open:vertex)
        -|:request|->(requested:vertex)
            -|:reason|->(closed:vertex)
                -|:exit|->,
)
    -|:accepts|->(say);
+(customer:graph
    -|:entry|->(opening:vertex)
        -|:calls|->(words:composition {said: len(context.actions), first: context.actions[0].text}
            (facts:rider),
            (form:message),
        ),
    (opening)-|:tell {content: words.first}|->(done:vertex {heard: words.said})
        -|:exit|->,
)
    -|:emits|->(tell);
+(listener:graph
    -|:entry|->(idle:vertex)
        -|:tell|->(heard:vertex)
            -|:exit|->,
)
    -|:accepts|->(tell);
(root:vertex)
    -|:control|->(talk:composition {told: context.actions[0].content}
        (user:customer),
        (desk:listener),
    );
"#;
        let (model, outcome) = ran(source, "root");
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        assert_eq!(
            states(&model, &outcome),
            [
                "user.opening",
                "facts.silent",
                "form.open",
                "facts.asked",
                "form.requested",
                "facts.told",
                "form.closed",
                "desk.idle",
                "user.done",
                "desk.heard"
            ]
        );
        assert_eq!(yielded(&model, &outcome, "words", "said"), [Datum::Int(2)]);
        assert_eq!(yielded(&model, &outcome, "done", "heard"), [Datum::Int(2)]);
        assert_eq!(yielded(&model, &outcome, "talk", "told"), [text("Can I book a repair?")]);
    }

    // what a member holds is its own, and what the composition holds is shared by its members
    const PLACED: &str = r#"
+(user_act:edge {message: {type: "string"}})-|:extends|->(action);
+(ask:edge)-|:extends|->(user_act);
+(customer:graph
    (belief:vertex {day: "Tuesday"})
        -|:link|->(origin:vertex {from: "an email"}),
    -|:entry|->(opening:vertex)
        -|:ask {message: "It was due ${belief.day}, not ${record.day}."}|->(done:vertex)
            -|:exit|->,
)
    -|:emits|->(user_act);
+(assistant:graph
    -|:entry|->(listening:vertex)
        -|:ask|->(heard:vertex {truth: READ})
            -|:exit|->,
)
    -|:accepts|->(user_act);
(conversation:composition {believed: (user).(belief).day}
    (record:vertex {day: "Thursday"})
        -|:link|->(shipment:vertex {day: "Tuesday"}),
    (user:customer),
    (agent:assistant),
);
"#;

    #[test]
    fn a_member_holds_what_is_its_own_and_a_composition_holds_what_its_members_share() {
        let (model, outcome) = ran(&PLACED.replace("READ", "record.day"), "conversation");
        assert_eq!(outcome.failures, [], "{:#?}", outcome.failures);
        assert_eq!(exchange(&outcome), ["user ask: It was due Tuesday, not Thursday."]);
        // what is held takes no step: the states are the vertices each entry leads to
        assert_eq!(
            states(&model, &outcome),
            ["user.opening", "agent.listening", "user.done", "agent.heard"]
        );
        assert_eq!(yielded(&model, &outcome, "heard", "truth"), [text("Thursday")]);
        // from outside, what a member holds is read through the member
        assert_eq!(yielded(&model, &outcome, "conversation", "believed"), [text("Tuesday")]);
        // another member cannot read it
        assert_eq!(
            errors(&PLACED.replace("READ", "belief.day")),
            ["unresolved graph name `belief`"]
        );
        // what is shared is joined to no member
        let joined = PLACED.replace("(shipment:vertex {day: \"Tuesday\"})", "(user)");
        assert_eq!(
            errors(&joined.replace("READ", "record.day")),
            ["the members of a composition are not joined by edges, they meet through the actions they emit and accept"]
        );
    }
}
