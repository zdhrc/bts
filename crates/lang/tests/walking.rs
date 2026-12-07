use bts_lang::semantics::{Source, compile_module_with_provider};
use bts_lang::walking::{Address, Enabling, Instancing, Observe, Part, Plan, Routing, Site, unfold};
use bts_lang::{ElementId, KindDef, Model, ProviderSchema, ext, kinds};
use std::sync::LazyLock;

const PROVIDER: ProviderSchema<'static> = ProviderSchema {
    id: "test",
    name: "Test",
    definitions: &[],
    vertices: &[],
    edges: &[],
    splits: &[],
    joins: &[],
    transitions: &[],
    context: &[],
    functions: &[],
    kinds: &[],
    requires: &[],
    joined: &[],
};

fn compile(text: &str) -> Model {
    compile_module_with_provider(Source { name: "walk.bt", text }, &PROVIDER, false)
        .unwrap_or_else(|errors| panic!("{errors:#?}"))
}

fn plan(text: &str) -> (Model, Plan) {
    let model = compile(text);
    let plan = unfold(&model, model.names["root"]).unwrap_or_else(|errors| panic!("{errors:#?}"));
    (model, plan)
}

fn outline(text: &str) -> String {
    let (model, plan) = plan(text);
    plan.outline(&model)
}

fn refused(text: &str) -> String {
    let model = compile(text);
    let errors = unfold(&model, model.names["root"]).unwrap_err();
    errors[0].what.clone()
}

#[test]
fn an_address_is_a_position_in_the_tree() {
    let root = Address::root();
    let inner = root.child(0).child(2);
    assert_eq!(inner.indexes(), [0, 2]);
    assert_eq!(inner.to_string(), "0.2");
    assert_eq!(root.to_string(), "");
    assert!(inner.within(&root.child(0)));
    assert!(inner.within(&inner));
    assert!(!inner.within(&root.child(1)));

    let (_, plan) = plan(
        r#"
(root:vertex)-|:control|->(a:vertex);
(a)-|:calls|->(b:vertex)-|:control|->(c:vertex);
(a)-|:control|->(d:vertex);
"#,
    );
    let steps = plan.steps();
    let addresses: Vec<_> = steps.iter().map(|step| step.address.to_string()).collect();
    // a, then b and c inside it, then d after it
    assert_eq!(addresses, ["0", "0.0", "0.1", "1"]);
    let Part::Step(a) = &plan.root.parts[0] else { panic!() };
    // the inside of a step has the address of its step
    assert_eq!(a.inside.as_ref().unwrap().address, a.address);
    assert_eq!(plan.root.parts[1].address(), &root.child(1));
}

#[test]
fn control_edges_unfold_in_the_order_written_and_calls_go_inside() {
    assert_eq!(
        outline(
            r#"
(root:vertex)-|:control|->(entry:vertex);
(entry)-|:calls|->(first:vertex)-|:control|->(second:vertex)-|:calls|->(deep:vertex);
(second)-|:control|->(third:vertex);
(entry)-|:control|->(last:vertex);
(first)-|:link|->(aside:vertex);
"#
        ),
        "\
scope root
  step entry
    step first
    step second
      step deep
    step third
  step last
"
    );
}

#[test]
fn a_guard_on_an_edge_is_a_split_that_holds_what_the_edge_leads_to() {
    let (model, plan) = plan(
        r#"
(root:vertex)-|:control|->(a:vertex {ok: true});
(a)-|:control{guard: a.ok}|->(b:vertex)-|:control|->(c:vertex);
(a)-|:control|->(d:vertex);
"#,
    );
    assert_eq!(
        plan.outline(&model),
        "\
scope root
  step a
  split a where
    branch :control
      step b
      step c
  step d
"
    );
    let Part::Split(split) = &plan.root.parts[1] else { panic!() };
    assert_eq!(split.by, model.names["a"]);
    let Routing::Where { conditions, disjoint } = &split.routing else {
        panic!()
    };
    assert!(!disjoint);
    assert_eq!(model.bindings[conditions[0][0].0].path, ["guard"]);
    // a step knows the edge that leads to it
    let Part::Step(b) = &split.branches[0].parts[0] else {
        panic!()
    };
    assert_eq!(b.via, Some(split.branches[0].edges[0]));
}

#[test]
fn each_split_kind_describes_its_routing() {
    let source = |kind: &str, guards: [&str; 2]| {
        format!(
            r#"
(root:vertex)-|:control|->(a:vertex {{n: 1}});
(a) =|:{kind}|=>[
    -|:control{}|->(b:vertex),
    -|:control{}|->(c:vertex),
];
"#,
            guards[0], guards[1]
        )
    };
    let routing = |text: String| {
        let (_, plan) = plan(&text);
        let Part::Split(split) = &plan.root.parts[1] else {
            panic!("{:#?}", plan.root.parts)
        };
        assert!(matches!(split.by, ElementId::Split(_)));
        split.routing.clone()
    };
    assert_eq!(routing(source("parallel", ["", ""])), Routing::All);
    let Routing::Where { conditions, disjoint } = routing(source("inclusive", ["{guard: a.n > 0}", ""])) else {
        panic!()
    };
    assert_eq!((conditions[0].len(), conditions[1].len(), disjoint), (1, 0, false));
    let Routing::Where { conditions, disjoint } = routing(source("exclusive", ["{guard: a.n == 1}", "{guard: a.n == 2}"]))
    else {
        panic!()
    };
    assert_eq!((conditions[0].len(), conditions[1].len(), disjoint), (1, 1, true));
    let Routing::OneOf(weights) = routing(source("exclusive", ["{weight: 1, guard: a.n > 0}", "{weight: 3}"])) else {
        panic!()
    };
    assert_eq!(weights.len(), 2);
    assert_eq!((weights[0].weights.len(), weights[0].guard.len()), (1, 1));
    assert_eq!((weights[1].weights.len(), weights[1].guard.len()), (1, 0));
    // the root split takes every branch whose guards hold
    let Routing::Where { disjoint, .. } = routing(source("split", ["", ""])) else {
        panic!()
    };
    assert!(!disjoint);
}

#[test]
fn a_split_that_takes_its_branches_several_times_starts_instances_of_itself() {
    let (model, plan) = plan(
        r#"
(root:vertex)-|:control|->(a:vertex {files: ["x", "y"]});
(a) =|:each{items: a.files}|=>[
    -|:calls|->(read:vertex),
];
(read)-|:control|->(parse:vertex);
(a) =|:each{items: 0..1}|=>[
    -|:control|->(again:vertex),
];
"#,
    );
    assert_eq!(
        plan.outline(&model),
        "\
scope root
  step a
    instances :each collection
      split :each all
        branch :calls
          step read
          step parse
  instances :each collection
    split :each all
      branch :control
        step again
"
    );
    let Part::Instances(instances) = &plan.root.parts[1] else {
        panic!()
    };
    let Instancing::Collection(items) = &instances.how else {
        panic!()
    };
    assert_eq!(model.bindings[items.0].path, ["items"]);
}

#[test]
fn a_back_edge_marks_a_loop_at_its_header_and_is_not_unrolled() {
    let (model, plan) = plan(
        r#"
(root:vertex)-|:control|->(entry:vertex);
(entry)-|:calls|->(before:vertex)-|:control|->(head:vertex {again: true})-|:control|->(body:vertex);
(body)-|:control{guard: head.again, max_traversals: 3}|->(head);
(body)-|:control|->(after:vertex);
"#,
    );
    assert_eq!(
        plan.outline(&model),
        "\
scope root
  step entry
    step before
    loop head :control
      step head
      step body
      split body where
        branch :control
      step after
"
    );
    let Part::Step(entry) = &plan.root.parts[0] else { panic!() };
    let Part::Loop(looped) = &entry.inside.as_ref().unwrap().parts[1] else {
        panic!()
    };
    assert_eq!(looped.header, model.names["head"]);
    let backs = &looped.back;
    assert_eq!(backs.len(), 1);
    assert_eq!(model.bindings[backs[0].bound.unwrap().0].path, ["max_traversals"]);
    // the branch that loops back names the edge and leads to nothing
    let Part::Split(split) = &looped.parts[2] else { panic!() };
    assert_eq!(split.branches[0].edges, [backs[0].edge]);
    assert!(split.branches[0].parts.is_empty());
}

#[test]
fn a_join_sits_after_its_split_and_holds_its_target() {
    let (model, plan) = plan(
        r#"
(root:vertex)-|:control|->(a:vertex);
(a) =|:parallel|=>[
    -|x:calls|->(b:vertex),
    -|y:calls|->(c:vertex),
]
    [|x|, |y|]=|:synchronize{observe: "result"}|=>(d:vertex)-|:control|->(e:vertex);
"#,
    );
    assert_eq!(
        plan.outline(&model),
        "\
scope root
  step a
    split :parallel all
      branch x
        step b
      branch y
        step c
    join :synchronize every [x@0.0.0, y@0.0.1]
      step d
      step e
"
    );
    let Part::Step(a) = &plan.root.parts[0] else { panic!() };
    let Part::Join(join) = &a.inside.as_ref().unwrap().parts[1] else {
        panic!()
    };
    assert_eq!(join.enabled.rule, Enabling::Every);
    assert_eq!(join.enabled.observe, Observe::Result);
    assert_eq!(join.enabled.correlate, None);
    // it waits on the branches of the split before it, and goes on once
    assert!(
        join.inputs
            .iter()
            .all(|input| input.place.within(a.inside.as_ref().unwrap().parts[0].address()))
    );
    assert!(join.rounds(&plan).is_empty());
    assert!(!join.repeats(&plan));
    // the target of a join is reached by no edge
    let Part::Step(d) = &join.parts[0] else { panic!() };
    assert_eq!(d.via, None);
}

#[test]
fn each_join_kind_describes_when_it_goes_on() {
    let join = |join: &str| {
        let (_, plan) = plan(&format!(
            r#"
(root:vertex)-|:control|->(a:vertex);
(a) =|:each{{items: 0..1}}|=>[
    -|x:control|->(b:vertex),
]
    [|x|]=|:{join}|=>(d:vertex);
"#
        ));
        let Part::Join(join) = &plan.root.parts[2] else {
            panic!("{:#?}", plan.root.parts)
        };
        // the join sits after the instances and its input sits in them
        let rounds = join.rounds(&plan).len();
        (join.enabled.clone(), rounds, join.repeats(&plan))
    };
    let (enabled, rounds, repeats) = join("multimerge");
    assert_eq!((enabled.rule, rounds, repeats), (Enabling::Each, 1, true));
    let (enabled, _, repeats) = join("discriminator");
    assert_eq!((enabled.rule, repeats), (Enabling::First, true));
    let (enabled, _, repeats) = join("synchronize");
    assert_eq!((enabled.rule, repeats), (Enabling::Every, true));
    let (enabled, _, _) = join("partial{count: 1}");
    assert!(matches!(enabled.rule, Enabling::Count(_)));
    // a fold takes every iteration into one value, unless a key groups the iterations
    let (enabled, _, repeats) = join("reduce{initial: 0, combine: context.accumulator + 1}");
    assert!(matches!(enabled.rule, Enabling::Fold { arrival: false, .. }));
    assert!(!repeats);
    let (enabled, _, repeats) =
        join("reduce{initial: 0, combine: context.accumulator + 1, correlate: context.index, order: \"arrival\"}");
    assert!(matches!(enabled.rule, Enabling::Fold { arrival: true, .. }));
    assert!(enabled.correlate.is_some());
    assert!(repeats);
}

#[test]
fn a_data_edge_is_recorded_on_the_step_that_takes_the_value() {
    let (model, plan) = plan(
        r#"
(root:vertex)-|:control|->(a:vertex {out: ~|:data {1}|~>});
(a)-|:control|->(b:vertex {given: <~|out|~});
"#,
    );
    let steps = plan.steps();
    assert!(steps[0].takes.is_empty());
    let [taken] = steps[1].takes.as_slice() else { panic!() };
    assert!(model.kind_of(ElementId::Edge(*taken)).data().is_some());
}

#[test]
fn a_step_reached_by_two_routes_with_no_join_appears_twice() {
    assert_eq!(
        outline(
            r#"
(root:vertex)-|:control|->(a:vertex);
(a)-|:control|->(b:vertex)-|:control|->(d:vertex);
(a)-|:control|->(c:vertex)-|:control|->(d);
"#
        ),
        "\
scope root
  step a
  step b
  step d
  step c
  step d
"
    );
}

#[test]
fn unfold_refuses_what_has_no_finite_plan() {
    assert!(outline("(root:vertex)-|:control|->(a:vertex)-|:control|->(b:vertex)-|:control|->(a);").contains("loop"));
    assert_eq!(
        refused(
            r#"
(root:vertex)-|:control|->(a:vertex);
(a) =|:parallel|=>[
    -|:calls|->(b:vertex),
    -|:control|->(c:vertex),
];
"#
        ),
        "the branches of one split go the same way, all inside their source or all after it"
    );
}

// a split that draws one branch as `weighted` does, a number of times
fn several() -> KindDef {
    static SEVERAL: LazyLock<KindDef> = LazyLock::new(|| {
        ext::split("several")
            .extends(kinds::Exclusive)
            .instances(|site: &Site<'_>| site.property("times").map(Instancing::Cardinality))
            .build()
            .into()
    });
    SEVERAL.clone()
}

// a split that changes the routing of the one above and keeps its iterations
fn all() -> KindDef {
    static ALL: LazyLock<KindDef> = LazyLock::new(|| {
        let several = bts_lang::SplitKind::try_from(several()).unwrap();
        ext::split("all").extends(several).route(|_| Routing::All).build().into()
    });
    ALL.clone()
}

#[test]
fn a_method_a_kind_leaves_out_is_answered_by_the_kind_above_it() {
    let provider = ProviderSchema {
        definitions: &[Source {
            name: "test.bt",
            text: r#"
+(several:split{times: {type: "number"}})-|:extends|->(exclusive);
+(renamed:split)-|:extends|->(several);
+(all:split)-|:extends|->(several);
"#,
        }],
        kinds: &[several, all],
        requires: &[],
        joined: &[],
        ..PROVIDER
    };
    let source = |kind: &str| {
        format!(
            r#"
(root:vertex)-|:control|->(a:vertex);
(a) =|:{kind}{{times: 2}}|=>[
    -|:control{{weight: 1}}|->(b:vertex),
];
"#
        )
    };
    let unfolded = |kind: &str| {
        let text = source(kind);
        let model = compile_module_with_provider(
            Source {
                name: "walk.bt",
                text: &text,
            },
            &provider,
            false,
        )
        .unwrap_or_else(|errors| panic!("{errors:#?}"));
        let plan = unfold(&model, model.names["root"]).unwrap();
        match &plan.root.parts[1] {
            Part::Instances(instances) => {
                let Part::Split(split) = &instances.parts[0] else { panic!() };
                (split.routing.clone(), Some(instances.how.clone()))
            }
            Part::Split(split) => (split.routing.clone(), None),
            other => panic!("{other:#?}"),
        }
    };
    // the kind that states its iterations draws one branch as the kind above it does
    for kind in ["several", "renamed"] {
        let (route, rounds) = unfolded(kind);
        assert!(matches!(route, Routing::OneOf(_)), "{kind}");
        assert!(matches!(rounds, Some(Instancing::Cardinality(_))), "{kind}");
    }
    // the kind that states its routing keeps the iterations of the kind above it
    let (route, rounds) = unfolded("all");
    assert_eq!(route, Routing::All);
    assert!(matches!(rounds, Some(Instancing::Cardinality(_))));
}

#[test]
fn a_built_kind_must_extend_what_its_definition_extends() {
    let provider = ProviderSchema {
        definitions: &[Source {
            name: "test.bt",
            text: "+(several:split)-|:extends|->(parallel);",
        }],
        kinds: &[several],
        requires: &[],
        joined: &[],
        ..PROVIDER
    };
    let errors = compile_module_with_provider(
        Source {
            name: "walk.bt",
            text: "(a:vertex);",
        },
        &provider,
        false,
    )
    .unwrap_err();
    assert_eq!(
        errors[0].what,
        "the kind built as `several` does not extend what this definition extends"
    );
}

#[test]
fn control_traverses_a_referenced_edge() {
    let (model, triggered) = plan(
        "(root:vertex)-|trigger:control|->|handoff|; (a:vertex)-|handoff:control|->(b:vertex); |handoff|-|record:data|->(audit:vertex);",
    );
    let steps = triggered.steps();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].element, model.names["b"]);
    assert_eq!(steps[0].via.map(ElementId::Edge), Some(model.names["handoff"]));
    assert_eq!(model.edges[2].source, model.names["handoff"]);
    assert!(matches!(model.paths[2].origin, bts_lang::PathOrigin::Element(id) if id == model.names["handoff"]));
    let (_, structural) = plan("(root:vertex)-|:link|->|handoff|; (a:vertex)-|handoff:control|->(b:vertex);");
    assert!(structural.steps().is_empty());
}

#[test]
fn edge_endpoint_errors_point_to_the_authored_failure() {
    for (source, message, location) in [
        (
            "(a:vertex)-|e:control|->(b:vertex); (b)-|d:data|->|e|;",
            "does not accept data",
            "d:data",
        ),
        (
            "[(a:vertex)-|ticket:control|->]=|gate:multimerge|=>|out:data|->|ticket|;",
            "does not accept data",
            "out:data",
        ),
        ("(a:vertex)-|e:link|->|a|;", "reference boundary", "|a|"),
        ("(a:vertex)-|e:link|->|missing|;", "unresolved graph name", "missing"),
        (
            "(a:vertex)-|e:link|->|f|; (a)-|f:link|->|e|;",
            "circular static endpoint",
            "|e|",
        ),
    ] {
        let errors = compile_module_with_provider(
            Source {
                name: "test.bt",
                text: source,
            },
            &PROVIDER,
            false,
        )
        .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|d| d.what.contains(message) && &source[d.r#where.start..d.r#where.end] == location),
            "{errors:?}"
        );
    }
}

#[test]
fn inline_series_preserve_topology_and_control_order() {
    let (inline, first) = plan("(root:vertex)-|x:control|->|y:link|->|z:control|->(b:vertex)-|w:control|->(c:vertex);");
    let (named, second) =
        plan("(root:vertex)-|x:control|->|y|; (root)-|y:link|->|z|; (root)-|z:control|->(b:vertex)-|w:control|->(c:vertex);");
    assert_eq!(first.outline(&inline), second.outline(&named));
    for (edge, other) in inline.edges.iter().zip(&named.edges) {
        assert_eq!((edge.source, edge.target), (other.source, other.target));
    }
    let (model, bundled) = plan("(root:vertex)-|enter:control|->|a:link, b:link|->(n:vertex);");
    assert_eq!(bundled.steps().len(), 1);
    assert_eq!(bundled.steps()[0].element, model.names["n"]);
    let (model, _) = plan("(root:vertex)-|whole:link|-|a:control, b:data|->(n:vertex); (root)-|one:link|->|b|;");
    assert_eq!(
        model.edges[0].target,
        ElementId::Connection(bts_lang::EdgeId(1), bts_lang::EdgeId(2))
    );
    assert_eq!(model.edges[3].target, model.names["b"]);
}

#[test]
fn multiple_entry_regions_are_diagnosed_from_the_selected_root() {
    let graph =
        "(root:vertex)-|:control|->(header:vertex); (a:vertex)-|ab:control|->(b:vertex)-|ba:control|->(a); (outside:vertex);";
    let enter_a = "(header)-|via_a:control|->(a);";
    let enter_b = "(header)-|via_b:control|->(b);";
    for incoming in [format!("{enter_a}{enter_b}"), format!("{enter_b}{enter_a}")] {
        for outer in ["", "(b)-|outer:control|->(header);"] {
            let text = format!("{graph}{incoming}{outer}");
            let model = compile(&text);
            let errors = unfold(&model, model.names["root"]).unwrap_err();
            assert_eq!(errors.len(), 2);
            for diag in &errors {
                assert!(
                    diag.what.contains("single loop header") && diag.what.contains("via_a") && diag.what.contains("via_b"),
                    "{diag:?}"
                );
            }
            let mut edges: Vec<_> = errors.iter().map(|d| &text[d.r#where.start..d.r#where.end]).collect();
            edges.sort();
            assert_eq!(edges, ["via_a:control", "via_b:control"]);
            assert!(unfold(&model, model.names["outside"]).is_ok());
        }
    }
}

#[test]
fn multiple_incoming_edges_to_one_header_and_wires_into_the_body_are_reducible() {
    let text = r#"
(root:vertex)-|:control|->(via_one:vertex)-|:control|->(head:vertex);
(root)-|:control|->(via_two:vertex)-|:control|->(head);
(head)-|:control|->(body:vertex {id: <~|wire:data (supply).id|~});
(head)<-|retry:control|-(body);
(head)-|:control|->(exit_a:vertex);
(body)-|:control|->(exit_b:vertex);
(supply:vertex {id: ~|:data {1}|~>});
"#;
    let (model, plan) = plan(text);
    let ElementId::Edge(back) = model.names["retry"] else {
        panic!()
    };
    assert!(plan.is_back(&model, back));
}

#[test]
fn a_walk_rejects_deferred_constraints_on_its_materialization() {
    let source = r#"(root:vertex)-|:control|->(step:vertex); (isolated:vertex);
        (region:subgraph{validate:"materialized", connected:"weak"} (step),(isolated));"#;
    let model = compile(source);
    assert_eq!(model.subgraphs[0].validate, bts_lang::ValidationStage::Materialized);
    let errors = unfold(&model, model.names["root"]).unwrap_err();
    assert!(
        errors[0]
            .what
            .contains("cannot enforce materialized graph constraints for `region`")
    );
    assert_eq!(errors[0].r#where, model.vertices[model.names["region"].vertex_end().0].range);
    let unrelated = compile(&format!("{source} (other:vertex);"));
    unfold(&unrelated, unrelated.names["other"]).unwrap();
}
