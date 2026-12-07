use bts_lang::SrcRange;
use bts_lang::semantics::{Source, compile_module_with_definitions, compile_module_with_provider, compile_with_definitions};
use bts_lang::spec::{FuncDesc, Id};
use bts_lang::syntax::{
    BinOp, Expr, ExprKind, GraphOrigin, GraphReferenceKind, GraphStep, GraphVertex, GraphVertexDecl, ObjectItem, TemplatePart,
    parse,
};
use bts_lang::{DiagPhase, Value, kinds, semantics::compile, syntax::parse_traversal};
use bts_lang::{FieldType, FunctionDesc, ParamDesc, ProviderSchema, ResultShape};

const COMPILATION_SOURCE: &str = include_str!("fixtures/compilation.bt");

// use the same kinds the provider registers
#[path = "../../core/src/providers/braintrust/kinds.rs"]
mod braintrust_kinds;
// the kinds say what a step emits in a type of the crate they are written in
mod mocking {
    pub mod data {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum EventKind {
            Task,
            Llm,
            Tool,
            Function,
            Scorer,
        }
    }
}
const BRAINTRUST_FIXTURE: &str = include_str!("../../core/tests/fixtures/braintrust.bt");

fn compile_braintrust(source: &str) -> Result<bts_lang::Model, bts_lang::Diags> {
    // the provider's kinds call its functions, so they compile with a provider that declares them
    let provider = ProviderSchema {
        definitions: &[],
        kinds: braintrust_kinds::KINDS,
        joined: &[],
        ..PROVIDER
    };
    let source = Source {
        name: "user.bt",
        text: source,
    };
    compile_module_with_provider(source, &provider, false)
}

#[test]
fn braintrust_provider_schemas_compile_inherited_spans_and_propagation() {
    let model = compile_braintrust(BRAINTRUST_FIXTURE).unwrap_or_else(|errors| panic!("{errors:#?}"));
    let agent = &model.kinds[model.kind_names["agent"].0].def;
    assert_eq!(agent.detail::<braintrust_kinds::Resource>().unwrap().name(), "agent");
    let task = &model.kinds[model.kind_names["task"].0].def;
    assert!(task.detail::<braintrust_kinds::Entry>().unwrap().accepts(task));
    assert_eq!(model.sources, ["user.bt", "<provider expression>"]);
    for name in ["tool", "task", "llm", "function", "scorer"] {
        let kind = model.kinds.iter().find(|kind| kind.name == name).unwrap();
        assert_eq!(kind.base, "span");
        assert!(kind.def.derives(kinds::Vertex));
        assert!(braintrust_kinds::KINDS.iter().any(|make| make() == kind.def));
        assert!(
            kind.fields
                .iter()
                .any(|field| field.name == "input" && field.role.as_deref() == Some("input"))
        );
        assert!(
            kind.fields
                .iter()
                .any(|field| field.name == "output" && field.role.as_deref() == Some("output"))
        );
    }
    let local = model.kinds.iter().find(|kind| kind.name == "patient_lookup").unwrap();
    assert_eq!(local.base, "tool");
    assert!(
        local
            .props
            .iter()
            .any(|field| field.name == "resource" && field.default.is_some())
    );
    assert!(model.edges.iter().any(|edge| edge.kind == "data"));
    assert!(
        model
            .vertices
            .iter()
            .any(|vertex| vertex.name.is_none() && vertex.kind == "task")
    );
}

#[test]
fn braintrust_agent_keeps_entry_and_dataflow_separate() {
    compile_braintrust(include_str!("../../core/tests/fixtures/agent.bt")).unwrap();
    let model = compile_braintrust(BRAINTRUST_FIXTURE).unwrap();
    let agent = model.kinds.iter().find(|kind| kind.name == "agent").unwrap();
    assert_eq!(agent.base, "vertex");
    assert!(!agent.fields.iter().any(|field| field.name == "duration"));
    let vertex = |name: &str| {
        model
            .vertices
            .iter()
            .position(|vertex| vertex.name.as_deref() == Some(name))
            .unwrap()
    };
    let intake = vertex("intake");
    // the entry edge is the agent's only edge, membership is not authored
    assert_eq!(
        model.edges.iter().filter(|edge| edge.source.vertex_end().0 == intake).count(),
        1
    );
    let entries: Vec<_> = model
        .edges
        .iter()
        .filter(|edge| edge.source.vertex_end().0 == intake && edge.kind == "control")
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].target.vertex_end().0, vertex("request"));
    for kind in ["calls", "data"] {
        assert!(model.edges.iter().any(|edge| edge.source.vertex_end().0 == vertex("request")
            && edge.target.vertex_end().0 == vertex("lookup")
            && edge.kind == kind));
    }
    compile_braintrust("+(special_agent:vertex)-|:extends|->(agent); (a:special_agent {input: 1, output: self.input});")
        .unwrap();
}

#[test]
fn braintrust_calls_supplies_parents_and_keeps_its_direction() {
    assert_eq!(braintrust_kinds::calls(), kinds::Calls.into());
    let model = compile_braintrust(BRAINTRUST_FIXTURE).unwrap();
    // each step's parent is the source of the calls edge that supplies its parent key
    let parent = |child: &str| -> Vec<&str> {
        let bts_lang::ElementId::Vertex(id) = model.names[child] else {
            panic!("{child}")
        };
        (model.context[id.0].iter())
            .filter(|supply| supply.key == "parent")
            .flat_map(|supply| &supply.suppliers)
            .map(|supplier| match supplier {
                bts_lang::ElementId::Edge(edge) => {
                    assert_eq!(model.edges[edge.0].kind, "calls");
                    model.vertices[model.edges[edge.0].source.vertex_end().0]
                        .name
                        .as_deref()
                        .unwrap()
                }
                other => panic!("{other:?}"),
            })
            .collect()
    };
    assert!(parent("request").is_empty());
    for (child, expected) in [
        ("lookup", "request"),
        ("route", "request"),
        ("reply", "route"),
        ("format_reply", "request"),
        ("grade", "request"),
    ] {
        assert_eq!(parent(child), [expected], "{child}");
    }
    let declarations = "+(nested:edge)-|:extends|->(calls); (parent:task); (child:tool);";
    compile_braintrust(&format!("{declarations} (parent)-|:nested|->(child);")).unwrap();
    for edge in ["(parent)-|:calls|-(child);", "(parent)-|:nested|-(child);"] {
        assert!(compile_braintrust(&format!("{declarations} {edge}")).is_err());
    }
    assert!(compile_braintrust("+(nested:edge{direction: \"either\"})-|:extends|->(calls); (a:task);").is_err());
}

#[test]
fn braintrust_provider_schemas_reject_invalid_known_fields_and_properties() {
    for source in [
        "(a:agent{name: 42});",
        "(a:agent{description: false});",
        "(a:agent{entrypoint: \"request\"});",
        "(a:agent {metadata: false});",
        "(a:tool{typo: true});",
        "(a:span{name: 42});",
        "(a:task {metadata: false});",
        "(a:llm {metrics: 1});",
        "(a:function {tags: \"tag\"});",
        "(a:tool {duration: \"slow\"});",
        "(a:span {scores: false});",
        "(a:scorer {score: \"good\"});",
        "(a:scorer {score: 1, reason: false});",
    ] {
        let errors = compile_braintrust(source).expect_err(source);
        assert!(errors.iter().all(|error| error.r#where.source == 0), "{errors:#?}");
    }
    assert!(compile_braintrust("(a:tool {custom: {anything: true}});").is_err());
    compile_braintrust("(a:tool {local: {anything: true}});").unwrap();
    compile_braintrust(
        "+(custom_tool:vertex {custom: {type: \"string\", required: true}})-|:extends|->(tool); (a:custom_tool {custom: \"value\"});",
    )
    .unwrap();
    // an author's kind takes the name, and the provider's kind is reached with its provider
    compile_braintrust("+(tool:vertex); (a:tool);").unwrap();
    assert!(compile_braintrust("+(tool:vertex); +(tool:vertex); (a:tool);").is_err());
}

// illustrative provider definitions, not the final Braintrust schema
const PROVIDER_SOURCE: &str = r#"
+(span:vertex{name: {type: "string", required: true}} {
    patient_id: {type: "string"},
    patient: {type: "object"},
    description: {type: "string"},
    output: {type: "object", role: "output"},
    metadata: {type: "object", default: {}},
})
    -|:requires{patient_id: {type: "string"}}|->(context);

+(tool_span:vertex)-|:extends|->(span);

# the fixture's working kinds take any content field
+(step:vertex{open: true, name: {type: "string"}});
+(task:vertex{open: true, accumulate: {type: "any"}})-|:extends|->(step);
+(tool:vertex{open: true})-|:extends|->(step);
+(llm:vertex{open: true, model: {type: "string"}})-|:extends|->(step);
+(function:vertex{open: true})-|:extends|->(step);
+(agent:vertex{open: true, label: {type: "string"}, scope: {type: "any"}});
+(scorer:vertex{open: true, lang: {type: "string"}})
    -|:requires{output: {type: "any"}, expected: {type: "any"}}|->(context);
+(dataset:vertex{open: true});
+(case:vertex{open: true});
+(experiment:vertex{open: true});
"#;

// the functions a provider contributes, with every check a descriptor can ask for
const PROVIDER_FUNCTIONS: &[FunctionDesc] = &[
    FunctionDesc {
        doc: function_doc("tokens", "tokens(value)"),
        params: &[ParamDesc {
            name: "value",
            accepts: &[FieldType::String, FieldType::Array, FieldType::Object],
            nullable: true,
            optional: false,
            constant: false,
            bounds: None,
        }],
        returns: FieldType::Number,
        shape: None,
    },
    FunctionDesc {
        doc: function_doc("noise", "noise(size)"),
        params: &[ParamDesc {
            name: "size",
            accepts: &[FieldType::Number],
            nullable: false,
            optional: false,
            constant: false,
            bounds: Some((0, 16)),
        }],
        returns: FieldType::String,
        shape: None,
    },
    FunctionDesc {
        doc: function_doc("attachment", "attachment(path, content_type)"),
        params: &[
            ParamDesc {
                name: "path",
                accepts: &[FieldType::String],
                nullable: false,
                optional: false,
                constant: true,
                bounds: None,
            },
            ParamDesc {
                name: "content_type",
                accepts: &[FieldType::String],
                nullable: false,
                optional: false,
                constant: true,
                bounds: None,
            },
        ],
        returns: FieldType::Object,
        shape: None,
    },
    FunctionDesc {
        doc: function_doc("stamp", "stamp()"),
        params: &[],
        returns: FieldType::Any,
        shape: None,
    },
    // a trailing parameter a call may leave out
    FunctionDesc {
        doc: function_doc("label", "label(value[, options])"),
        params: &[
            ParamDesc {
                name: "value",
                accepts: &[FieldType::String, FieldType::Object],
                nullable: false,
                optional: false,
                constant: false,
                bounds: None,
            },
            ParamDesc {
                name: "options",
                accepts: &[FieldType::Object],
                nullable: false,
                optional: true,
                constant: false,
                bounds: None,
            },
        ],
        returns: FieldType::String,
        shape: None,
    },
    // a result whose fields are known before evaluation
    FunctionDesc {
        doc: function_doc("survey", "survey(value)"),
        params: &[ParamDesc {
            name: "value",
            accepts: &[FieldType::Any],
            nullable: false,
            optional: false,
            constant: false,
            bounds: None,
        }],
        returns: FieldType::Object,
        shape: Some(ResultShape::Object(&[
            ("title", ResultShape::Scalar(FieldType::String)),
            ("size", ResultShape::Scalar(FieldType::Number)),
            (
                "parts",
                ResultShape::Array(&ResultShape::Object(&[("name", ResultShape::Scalar(FieldType::String))])),
            ),
        ])),
    },
];

const fn function_doc(name: &'static str, syntax: &'static str) -> FuncDesc {
    FuncDesc {
        tags: &[],
        id: Id::new("func.provided"),
        name,
        syntax,
        summary: "A function the test provider contributes.",
        examples: &[],
        rules: &[],
    }
}

const PROVIDER: ProviderSchema<'static> = ProviderSchema {
    id: "test",
    name: "Test provider",
    definitions: &[Source {
        name: "braintrust.bt",
        text: PROVIDER_SOURCE,
    }],
    vertices: &[],
    edges: &[],
    splits: &[],
    joins: &[],
    transitions: &[],
    context: &[],
    functions: PROVIDER_FUNCTIONS,
    kinds: &[],
    joined: &[],
};

fn compile_provided(source: &str) -> Result<bts_lang::Model, bts_lang::Diags> {
    let source = Source {
        name: "compilation.bt",
        text: source,
    };
    compile_module_with_provider(source, &PROVIDER, false)
}

fn compile_fixture() -> bts_lang::Model {
    compile_provided(COMPILATION_SOURCE).unwrap_or_else(|errors| panic!("{errors:#?}"))
}

fn provided(expression: &str) -> Result<Value, String> {
    let model = compile_provided(&format!("(values:vars {{settings: context.history, value: {expression}}});"))
        .map_err(|errors| errors.into_iter().map(|error| error.what).collect::<Vec<_>>().join("\n"))?;
    Ok(binding(&model, "values", "value").value.clone())
}

#[test]
fn provider_functions_are_checked_from_their_descriptors_and_never_folded() {
    // constant arguments stay in the call, the language has no meaning to fold with
    let Value::Func {
        func: bts_lang::Func::Call {
            function, args, returns, ..
        },
        ..
    } = provided(r#"tokens("hello")"#).unwrap()
    else {
        panic!()
    };
    assert_eq!((function.as_str(), returns), ("tokens", FieldType::Number));
    assert!(matches!(args.as_slice(), [Value::Str(text)] if text == "hello"));
    for valid in [
        "tokens([1, 2])",
        "tokens({a: 1})",
        // an argument fed by context settles its type on evaluation
        "tokens(self.settings)",
        "noise(0)",
        "noise(16)",
        "noise(round(range(1, 9)))",
        r#"attachment("report.pdf", "application/pdf")"#,
        "stamp()",
        // the declared result type takes part in the surrounding checks
        "tokens(\"a\") + 1",
        "upper(noise(4))",
        "len(noise(4))",
    ] {
        provided(valid).unwrap_or_else(|error| panic!("{valid}: {error}"));
    }
    for (invalid, message) in [
        ("tokens()", "function `tokens` expects exactly one argument (value)"),
        ("tokens(1, 2)", "function `tokens` expects exactly one argument (value)"),
        ("stamp(1)", "function `stamp` expects no arguments"),
        (
            "attachment(\"a\")",
            "function `attachment` expects exactly two arguments (path, content_type)",
        ),
        (
            "tokens(1)",
            "function `tokens` expects a string, array, object, or null argument, but found number",
        ),
        ("noise(\"x\")", "function `noise` expects a number argument, but found string"),
        ("noise(-1)", "function `noise` size must be an integer between 0 and 16"),
        ("noise(17)", "function `noise` size must be an integer between 0 and 16"),
        ("noise(1.5)", "function `noise` size must be an integer between 0 and 16"),
        (
            "attachment(upper(\"a\"), \"text/plain\")",
            "function `attachment` path must be a constant string",
        ),
        (
            "attachment(\"a\", self.settings)",
            "function `attachment` content_type must be a constant string",
        ),
        (
            "upper(tokens(\"a\"))",
            "function `upper` expects a string argument, but found number",
        ),
        ("tokens(\"a\") + noise(1)", "number"),
    ] {
        let error = provided(invalid).expect_err(invalid);
        assert!(error.contains(message), "{invalid}: {error}");
    }
}

#[test]
fn provider_functions_take_optional_arguments_and_describe_their_results() {
    for valid in [
        r#"label("a")"#,
        r#"label("a", {style: "short"})"#,
        "label({a: 1}, {})",
        // every alternative has an accepted type
        r#"label(choice("a", {a: 1}))"#,
        r#"label(self.flag ? "a" : {a: 1})"#,
        // a read into a described result has the type of its field
        r#"upper(survey(1).title)"#,
        "survey(1).size + 1",
        r#"upper(survey(1).parts[0].name)"#,
        "len(survey(1).parts)",
        r#"upper(survey(1)["title"])"#,
    ] {
        let source = format!("(values:vars {{flag: context.history, value: {valid}}});");
        compile_provided(&source).unwrap_or_else(|errors| panic!("{valid}: {errors:?}"));
    }
    for (invalid, message) in [
        ("label()", "function `label` expects one or two arguments (value, options)"),
        (
            r#"label("a", {}, {})"#,
            "function `label` expects one or two arguments (value, options)",
        ),
        (
            "label(1)",
            "function `label` expects a string or object argument, but found number",
        ),
        (
            r#"label("a", "b")"#,
            "function `label` expects a object argument, but found string",
        ),
        (
            r#"label(choice("a", 1))"#,
            "function `label` expects a string or object argument",
        ),
        (
            "upper(survey(1).size)",
            "function `upper` expects a string argument, but found number",
        ),
        ("survey(1).title + 1", "number"),
        (
            "upper(survey(1).parts)",
            "function `upper` expects a string argument, but found array",
        ),
        ("survey(1).parts[0].name + 1", "number"),
    ] {
        let error = provided(invalid).expect_err(invalid);
        assert!(error.contains(message), "{invalid}: {error}");
    }
}

#[test]
fn unknown_and_ambiguous_function_names_are_located_at_the_call() {
    let source = "(values:vars {value: tokns(\"a\")});";
    let errors = compile_provided(source).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].what.starts_with("unknown function `tokns`, did you mean `tokens`?"));
    assert_eq!(&source[errors[0].r#where.start..errors[0].r#where.end], "tokns(\"a\")");
    // a built-in is suggested the same way, and a distant name gets no suggestion
    let errors = compile("(values:vars {value: uper(\"a\")});").unwrap_err();
    assert!(errors[0].what.starts_with("unknown function `uper`, did you mean `upper`?"));
    let errors = compile("(values:vars {value: unrelated_name(1)});").unwrap_err();
    assert_eq!(errors[0].what, "unknown function `unrelated_name`");
    // a parameter that takes null says so, and the others still reject it
    assert!(provided("tokens(null)").is_ok());
    assert!(provided("tokens(1)").unwrap_err().contains("string, array, object, or null"));
    assert!(provided("noise(null)").is_err());
    // without the provider its functions are unknown
    assert!(compile("(values:vars {value: tokens(\"a\")});").is_err());

    // a provider cannot redefine a built-in or define one name twice
    let clashing = [
        PROVIDER_FUNCTIONS[0],
        PROVIDER_FUNCTIONS[0],
        FunctionDesc {
            doc: function_doc("upper", "upper(text)"),
            ..PROVIDER_FUNCTIONS[0]
        },
    ];
    let provider = ProviderSchema {
        functions: &clashing,
        kinds: &[],
        joined: &[],
        ..PROVIDER
    };
    for call in ["tokens(\"a\")", "upper(\"a\")"] {
        let source = format!("(values:vars {{value: {call}}});");
        let source = Source {
            name: "user.bt",
            text: &source,
        };
        let errors = compile_module_with_provider(source, &provider, false).unwrap_err();
        assert!(errors[0].what.contains("is defined more than once"), "{call}");
        assert_eq!(&source.text[errors[0].r#where.start..errors[0].r#where.end], call);
    }
}

#[test]
fn a_kind_is_named_with_its_provider_where_a_bare_name_means_another() {
    let desk = Source {
        name: "desk.bt",
        text: r#"+(ticket:vertex{queue: {type: "string", default: "desk"}})
    -|:extends|->(vars);
+(urgent:vertex{queue: {default: "urgent"}})
    -|:extends|->(ticket);
+(note:vertex{by: {type: "string", default: "desk"}})
    -|:extends|->(vars);"#,
    };
    let post = Source {
        name: "post.bt",
        text: r#"+(note:vertex{by: {type: "string", default: "post"}})
    -|:extends|->(vars);
+(parcel:vertex)
    -|:extends|->(vars);"#,
    };
    let provider = ProviderSchema {
        definitions: &[desk, post],
        functions: &[],
        joined: &[("desk", 1, 0), ("post", 1, 0)],
        ..PROVIDER
    };
    let compile = |text: &str| {
        let source = Source { name: "user.bt", text };
        compile_module_with_provider(source, &provider, false)
    };
    let kind = |model: &bts_lang::Model, name: &str| {
        let bts_lang::ElementId::Vertex(id) = model.names[name] else {
            panic!("{name} is not a vertex")
        };
        (model.vertices[id.0].kind.clone(),)
    };

    // a provider's kind answers to its bare name and to its qualified name
    let model = compile("(a:ticket);\n(b:desk.ticket);\n(c:parcel);\n(d:post.parcel);").unwrap();
    assert_eq!(kind(&model, "a").0, "ticket");
    assert_eq!(kind(&model, "b").0, "ticket");
    assert_eq!(kind(&model, "d").0, "parcel");

    // the author's kind takes the bare name, and the provider's keeps its own and what extends it
    let model = compile(
        r#"+(ticket:vertex{seat: {type: "string", default: "12A"}})
    -|:extends|->(vars);
(mine:ticket);
(theirs:desk.ticket);
(pressing:urgent);"#,
    )
    .unwrap();
    assert_eq!(kind(&model, "mine").0, "ticket");
    assert_eq!(kind(&model, "theirs").0, "desk.ticket");
    let pressing = &model.kinds[model.kind_names["urgent"].0];
    assert_eq!(pressing.base, "desk.ticket");
    assert!(pressing.props.iter().any(|prop| prop.name == "queue"), "{pressing:?}");
    assert!(pressing.props.iter().all(|prop| prop.name != "seat"), "{pressing:?}");

    // a name two providers define needs its provider, and the message says how to write it
    let errors = compile("(n:note);").unwrap_err();
    assert_eq!(
        errors[0].what,
        "`note` is a kind of more than one provider, write `desk.note` or `post.note`"
    );
    let model = compile("(first:desk.note);\n(second:post.note);").unwrap();
    assert_eq!(kind(&model, "first").0, "desk.note");
    assert_eq!(kind(&model, "second").0, "post.note");
    // unless the author defines it too
    let model = compile("+(note:vertex)\n    -|:extends|->(vars);\n(n:note);\n(theirs:post.note);").unwrap();
    assert_eq!(kind(&model, "n").0, "note");

    // a provider that has no such kind leaves the name unknown
    let errors = compile("(a:desk.parcel);").unwrap_err();
    assert!(errors[0].what.contains("desk.parcel"), "{errors:?}");
    // the author still defines a name once
    let errors = compile("+(twice:vertex);\n+(twice:vertex);").unwrap_err();
    assert!(errors[0].what.contains("duplicate kind or schema name"), "{errors:?}");
}

#[test]
fn a_required_key_with_a_default_is_read_as_it_where_nothing_supplies_the_key() {
    fn greeting() -> bts_lang::KindDef {
        bts_lang::ext::vertex("greeting")
            .extends(bts_lang::kinds::Vars)
            .field("text", FieldType::String)
            .value(r#"context.tone == null ? "hello" : context.tone"#)
            .requires_schema(bts_lang::FieldSchema {
                name: "tone".to_owned(),
                ty: FieldType::Any,
                required: false,
                default: Some(Value::Null),
                role: None,
                value: None,
                range: bts_lang::SrcRange::new(0, 0),
            })
            .build()
            .into()
    }
    let provider = ProviderSchema {
        definitions: &[],
        functions: &[],
        kinds: &[greeting],
        ..PROVIDER
    };
    let source = Source {
        name: "user.bt",
        text: r#"+(mood:vertex)
    -|:extends|->(vars)
    -|:provides{tone: {type: "string", value: "hey"}}|->(context);
(alone:greeting);
(m:mood)
    -|:control|->(led:greeting);"#,
    };
    let model = compile_module_with_provider(source, &provider, false).unwrap_or_else(|errors| panic!("{errors:#?}"));
    let reads = |name: &str| {
        let owner = model.names[name];
        model.context_reads.iter().filter(|read| read.owner == owner).count()
    };
    // an author writes the same default on a kind of their own
    let authored = compiled(
        r#"+(greeting:vertex {text: {value: context.tone == null ? "hello" : context.tone}})
    -|:extends|->(vars)
    -|:requires{tone: {type: "any", default: null}}|->(context);
(alone:greeting);"#,
    );
    assert!(authored.context_reads.is_empty(), "{:?}", authored.context_reads);
    // nothing leads to the first with a tone, so it reads none and says the default arm
    assert_eq!(reads("alone"), 0);
    assert!(reads("led") > 0);
    let text = |name: &str| {
        let bts_lang::ElementId::Vertex(id) = model.names[name] else {
            panic!("{name} is not a vertex")
        };
        let field = (model.vertices[id.0].fields.iter())
            .map(|binding| &model.bindings[binding.0])
            .find(|binding| binding.path == ["text"])
            .unwrap();
        format!("{:?}", field.value)
    };
    assert_eq!(text("alone"), r#"Str("hello")"#);
    assert!(text("led").contains("Context"), "{}", text("led"));
}

#[test]
fn a_model_lists_its_provider_calls_with_their_owners() {
    let model = compile_provided(
        r#"(a:vars {size: tokens("a"), nested: {inner: [noise(tokens("b"))]}});
        (b:vars {text: "${noise(1)}", plain: upper("x")});"#,
    )
    .unwrap();
    let calls: Vec<(bts_lang::ElementId, &str)> = model.calls().iter().map(|call| (call.owner, call.function)).collect();
    let (a, b) = (model.names["a"], model.names["b"]);
    assert_eq!(calls, [(a, "tokens"), (a, "noise"), (a, "tokens"), (b, "noise")]);
    assert!(compiled("(a:vars {plain: upper(\"x\")});").calls().is_empty());
}

fn named_fixture_vertex<'a>(ast: &'a bts_lang::syntax::Ast, name: &str) -> &'a GraphVertexDecl {
    ast.paths
        .iter()
        .find_map(|path| match &path.start {
            GraphOrigin::Vertex(GraphVertex::Declaration(vertex)) if vertex.header.name.as_deref() == Some(name) => {
                Some(vertex)
            }
            _ => None,
        })
        .expect("fixture node must exist")
}

#[test]
fn parses_agent_fields_references_and_source_ranges() {
    let ast = parse(COMPILATION_SOURCE).unwrap();
    let settings = named_fixture_vertex(&ast, "settings");
    assert_eq!(settings.header.kind, "vars");
    assert_eq!(settings.header.props.as_ref().unwrap()[0].key, "evaluate");
    assert!(matches!(field(settings, "request_id").kind, ExprKind::Func { .. }));
    let intake = named_fixture_vertex(&ast, "intake");
    assert_eq!(intake.header.kind, "agent");
    assert!(matches!(field(intake, "input").kind, ExprKind::Object(_)));
    let references = named_fixture_vertex(&ast, "graph_references");
    assert!(matches!(
        field(references, "node").kind,
        ExprKind::GraphRef {
            kind: GraphReferenceKind::Vertex,
            ..
        }
    ));
    assert!(matches!(
        field(references, "edge").kind,
        ExprKind::GraphRef {
            kind: GraphReferenceKind::Edge,
            ..
        }
    ));
    let qualified = field(references, "qualified_edge");
    assert!(matches!(qualified.kind, ExprKind::GraphMember { .. }));
    assert_eq!(
        &COMPILATION_SOURCE[qualified.range.start..qualified.range.end],
        "|patient_checks|.|coverage|"
    );
    let patterns = named_fixture_vertex(&ast, "pattern_references");
    assert!(matches!(field(patterns, "tool_node").kind, ExprKind::PatternRef(_)));
    assert!(matches!(&field(patterns, "next_edge").kind,
        ExprKind::GraphRef { kind: GraphReferenceKind::Edge, target } if matches!(target.kind, ExprKind::PatternRef(_))
    ));
}

#[test]
fn separates_graph_syntax_from_semantic_resolution() {
    for source in [
        "(run:agent {output: missing.output});",
        "(run:agent {metadata: true});",
        "(block:unknown);",
    ] {
        assert!(bts_lang::syntax::parse(source).is_ok(), "{source}");
    }
    let errors = bts_lang::syntax::parse("(run:agent {input: });").unwrap_err();
    assert!(errors.iter().any(|error| error.when == DiagPhase::Parsing));
    assert!(bts_lang::syntax::parse("").unwrap().paths.is_empty());
    assert!(compile("").is_err());
    assert!(bts_lang::semantics::compile_module("", true).unwrap().vertices.is_empty());
}

#[test]
fn parses_nested_splits_and_joins_in_the_fixture() {
    let ast = parse(COMPILATION_SOURCE).unwrap();
    let intake = &ast.paths[2];
    assert_eq!(
        vertex_declaration(&edge(&intake.steps[0]).target).header.name.as_deref(),
        Some("collect")
    );
    assert_eq!(
        vertex_declaration(&edge(&intake.steps[1]).target).header.name.as_deref(),
        Some("lookup")
    );
    let route = split(&intake.steps[2]);
    assert_eq!(route.header.kind, "exclusive");
    assert_eq!(route.entries.len(), 2);
    let review = split(&route.continuations[0].steps[0]);
    assert_eq!(review.header.kind, "exclusive");
    let checks = split(&review.continuations[0].steps[0]);
    assert_eq!(checks.header.kind, "parallel");
    assert_eq!(checks.header.name.as_deref(), Some("patient_checks"));
    assert_eq!(checks.entries.len(), 2);
    assert_eq!(checks.continuations.len(), 1);
    let GraphOrigin::Join(join) = &checks.continuations[0].start else {
        panic!("expected join")
    };
    assert_eq!(join.inputs.len(), 2);
    assert!(matches!(
        &join.target,
        bts_lang::syntax::GraphJoinTarget::Endpoint(vertex) if matches!(vertex.as_ref(), GraphVertex::Reference(_))
    ));
    assert!(checks.continuations[0].steps.is_empty());
}

#[test]
fn parses_companion_definitions_from_the_fixture() {
    let ast = parse(COMPILATION_SOURCE).unwrap();
    let scorer = named_fixture_vertex(&ast, "routing_correct");
    assert_eq!(scorer.header.kind, "scorer");
    assert!(matches!(&scorer.header.props.as_ref().unwrap()[0].value.kind, ExprKind::Str(lang) if lang == "python"));
    assert!(matches!(field(scorer, "score").kind, ExprKind::Cond { .. }));
    let dataset = named_fixture_vertex(&ast, "intake_cases");
    assert_eq!(dataset.header.kind, "dataset");
    let ExprKind::Array(cases) = &field(dataset, "cases").kind else {
        panic!("expected cases")
    };
    assert_eq!(cases.len(), 1);
    assert!(matches!(cases[0].kind, ExprKind::GraphRef { .. }));
    let case = named_fixture_vertex(&ast, "appointment_case");
    assert_eq!(case.header.kind, "case");
    assert!(matches!(field(case, "expected").kind, ExprKind::Object(_)));
    let experiment = named_fixture_vertex(&ast, "routing_check");
    assert_eq!(experiment.header.kind, "experiment");
    for name in ["dataset", "task"] {
        assert!(matches!(field(experiment, name).kind, ExprKind::GraphRef { .. }));
    }
    let ExprKind::Array(scorers) = &field(experiment, "scorers").kind else {
        panic!("expected scorers")
    };
    assert!(matches!(
        scorers.as_slice(),
        [Expr {
            kind: ExprKind::GraphRef { .. },
            ..
        }]
    ));
}

#[test]
fn parses_public_traversal_paths() {
    assert_eq!(
        parse_traversal("trace[\"run\"].task[\"answer\"].output").unwrap(),
        ["trace", "run", "task", "answer", "output"]
    );
    assert!(parse_traversal("trace[0].output").is_err());
}

fn origin_vertex(origin: &GraphOrigin) -> &GraphVertex {
    let GraphOrigin::Vertex(vertex) = origin else {
        panic!("expected node origin")
    };
    vertex
}

fn edge(step: &GraphStep) -> &bts_lang::syntax::GraphEdgeStep {
    let GraphStep::Edge(edge) = step else {
        panic!("expected edge")
    };
    edge
}

fn declaration(origin: &GraphOrigin) -> &GraphVertexDecl {
    vertex_declaration(origin_vertex(origin))
}

fn vertex_declaration(vertex: &GraphVertex) -> &GraphVertexDecl {
    let GraphVertex::Declaration(vertex) = vertex else {
        panic!("expected a declaration")
    };
    vertex
}

fn field<'a>(vertex: &'a GraphVertexDecl, key: &str) -> &'a Expr {
    &vertex
        .body
        .as_ref()
        .unwrap()
        .iter()
        .find(|field| field.key == key)
        .unwrap()
        .value
}

#[test]
fn separates_declarations_references_properties_and_bodies() {
    let source = r#"(lookup:vertex{name: "patient_lookup"} {output: {found: true}});
        (:vertex); ("patient lookup":vertex {}); ("patient lookup"); (lookup);"#;
    let graph = parse(source).unwrap();
    assert_eq!(graph.paths.len(), 5);
    let lookup = declaration(&graph.paths[0].start);
    assert_eq!(lookup.header.name.as_deref(), Some("lookup"));
    assert_eq!(lookup.header.kind, "vertex");
    assert_eq!(lookup.header.name_range, Some(SrcRange::new(1, 7)));
    assert_eq!(lookup.header.props.as_ref().unwrap()[0].key, "name");
    assert_eq!(lookup.body.as_ref().unwrap()[0].key, "output");
    assert!(declaration(&graph.paths[1].start).header.name.is_none());
    assert!(declaration(&graph.paths[1].start).body.is_none());
    assert_eq!(declaration(&graph.paths[2].start).body, Some(vec![]));
    let GraphVertex::Reference(reference) = origin_vertex(&graph.paths[3].start) else {
        panic!("expected reference")
    };
    let ExprKind::GraphRef { kind, target } = &reference.kind else {
        panic!("expected graph reference")
    };
    assert_eq!(*kind, GraphReferenceKind::Vertex);
    assert!(matches!(&target.kind, ExprKind::Ref { path } if path == &["patient lookup"]));
}

#[test]
fn preserves_edge_lists_cycles_and_complete_source_ranges() {
    let source = "(a:vertex)-|advance:control{guard: source.ready}, :data|->(b:vertex)-|retry:control|->(a);";
    let graph = parse(source).unwrap();
    let path = &graph.paths[0];
    assert_eq!(path.range, SrcRange::new(0, source.len()));
    assert_eq!(path.steps.len(), 2);
    assert_eq!(edge(&path.steps[0]).edges.len(), 2);
    assert_eq!(edge(&path.steps[0]).edges[0].name.as_deref(), Some("advance"));
    assert_eq!(edge(&path.steps[0]).edges[1].kind, "data");
    assert_eq!(
        vertex_declaration(&edge(&path.steps[0]).target).header.name.as_deref(),
        Some("b")
    );
    let range = edge(&path.steps[1]).range;
    assert_eq!(&source[range.start..range.end], "-|retry:control|->(a)");
}

#[test]
fn keeps_graph_qualification_distinct_from_value_indexing() {
    let graph = parse("(refs:vars {node: (lookup), edge: |found|, selected: |checks|.|coverage|, indexed: |checks|.branches[0][0]}); (|checks|.|coverage|.target)-|:control|->(done);").unwrap();
    let vertex = declaration(&graph.paths[0].start);
    assert!(matches!(
        field(vertex, "node").kind,
        ExprKind::GraphRef {
            kind: GraphReferenceKind::Vertex,
            ..
        }
    ));
    assert!(matches!(
        field(vertex, "edge").kind,
        ExprKind::GraphRef {
            kind: GraphReferenceKind::Edge,
            ..
        }
    ));
    assert!(matches!(&field(vertex, "selected").kind, ExprKind::GraphMember { name, .. } if name == "coverage"));
    assert!(matches!(field(vertex, "indexed").kind, ExprKind::Index { .. }));
    let GraphVertex::Reference(reference) = origin_vertex(&graph.paths[1].start) else {
        panic!("expected reference")
    };
    let ExprKind::GraphRef { target, .. } = &reference.kind else {
        panic!("expected graph reference")
    };
    let ExprKind::Index { target, index } = &target.kind else {
        panic!("expected target accessor")
    };
    assert!(matches!(target.kind, ExprKind::GraphMember { .. }));
    assert!(matches!(&index.kind, ExprKind::Str(name) if name == "target"));
}

#[test]
fn reuses_precedence_with_explicit_expression_grouping() {
    let graph = parse("(values:vars {grouped: ${1 + 2} * 3, plain: 1 + 2 * 3, reference: (x), empty: uuid()});").unwrap();
    let vertex = declaration(&graph.paths[0].start);
    let ExprKind::Binary { op: BinOp::Mul, lhs, .. } = &field(vertex, "grouped").kind else {
        panic!("expected multiply")
    };
    assert!(matches!(lhs.kind, ExprKind::Binary { op: BinOp::Add, .. }));
    let ExprKind::Binary { op: BinOp::Add, rhs, .. } = &field(vertex, "plain").kind else {
        panic!("expected add")
    };
    assert!(matches!(rhs.kind, ExprKind::Binary { op: BinOp::Mul, .. }));
    assert!(matches!(field(vertex, "reference").kind, ExprKind::GraphRef { .. }));
    assert!(matches!(&field(vertex, "empty").kind, ExprKind::Func { args, .. } if args.is_empty()));
}

#[test]
fn parses_arrays_comprehensions_spreads_and_full_expression_interpolation() {
    let source = r#"(values:vars {
        empty: [], one: [1], refs: [|found|, (lookup),],
        spread: [1, ...settings.values],
        list: [for x in settings.values: x + 1 if x > 0],
        map: {for i, x in settings.values: x => i},
        object: {...settings, enabled: true},
        slice: settings.values[1:],
        text: "Mode ${ready ? "yes" : hex(8)}",
    });"#;
    let graph = parse(source).unwrap();
    let vertex = declaration(&graph.paths[0].start);
    assert!(matches!(&field(vertex, "empty").kind, ExprKind::Array(items) if items.is_empty()));
    assert!(matches!(&field(vertex, "one").kind, ExprKind::Array(items) if items.len() == 1));
    assert!(matches!(
        field(vertex, "list").kind,
        ExprKind::For {
            cond: Some(_),
            key: None,
            ..
        }
    ));
    assert!(matches!(field(vertex, "map").kind, ExprKind::For { key: Some(_), .. }));
    let ExprKind::Object(items) = &field(vertex, "object").kind else {
        panic!("expected object")
    };
    assert!(matches!(items[0], ObjectItem::Spread(_)));
    let ExprKind::Template(parts) = &field(vertex, "text").kind else {
        panic!("expected template")
    };
    assert!(matches!(&parts[1], TemplatePart::Ref { expr, .. } if matches!(expr.kind, ExprKind::Cond { .. })));
}

#[test]
fn rejects_declarations_in_values_and_content_on_references() {
    for source in [
        "(a) {output: true};",
        "(a {guard: true});",
        "(a:vertex {(b:vertex)});",
        "(a:vertex{value: (b:vertex)});",
        "(a:vertex{value: {nested: [(:vertex)]}});",
        "(a:vertex {value: (:vertex)});",
        "(a:vertex {value: [edge:control]});",
        "(a:vertex {value: |checks|.[edge:control]});",
        "(a:vertex {value: (b)-|:control|->(c)});",
        "(a:vertex)-|:control|->();",
    ] {
        assert!(parse(source).is_err(), "unexpectedly accepted {source}");
    }
}

#[test]
fn requires_separators_and_typed_connections() {
    for source in [
        "(a:vertex)",
        "(a:vertex),",
        "(a:vertex) (b:vertex);",
        "(a:vertex {one: 1 two: 2});",
        "(a:vertex {one: 1\ntwo: 2});",
        "(a:vertex {nested: {one: 1\ntwo: 2}});",
        "(a:vertex{one: 1\ntwo: 2});",
        "(a:vertex {one = 1});",
        "(a:vertex {items: [1 2]});",
        "(a)-|next|->(b);",
        "(a)-|:control|~>(b);",
        "(a)~|:control|->(b);",
    ] {
        let errors = parse(source).expect_err(source);
        assert!(errors.iter().all(|error| error.when == DiagPhase::Parsing));
    }
}

#[test]
fn leaves_resolution_and_kind_contracts_for_semantic_validation() {
    let graph = parse("(unknown)-|:custom|->(:custom{anything: 1}); (same:vertex); (same:vertex);").unwrap();
    assert_eq!(graph.paths.len(), 3);
}

#[test]
fn points_missing_commas_at_the_next_field() {
    let source = "(a:vars {one: 1\n two: 2});";
    let errors = parse(source).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].what, "expected `,` between fields");
    let range = errors[0].r#where;
    assert_eq!(&source[range.start..range.end], "two");
}

#[test]
fn handles_truncated_graph_input_without_panicking() {
    let source = r#"(a:vertex{name: "lookup"} {text: "Value ${hex(8)}", items: [for x in xs: x]})-|next:control|->(b);"#;
    for (end, _) in source.char_indices() {
        let _ = parse(&source[..end]);
    }
    assert!(parse(source).is_ok());
}

fn split(step: &GraphStep) -> &bts_lang::syntax::GraphSplit {
    let GraphStep::Split(split) = step else {
        panic!("expected split")
    };
    split
}

#[test]
fn attaches_nested_selectors_to_their_indentation_level() {
    let source = "(a)\n    =|outer:parallel|=>[\n        -|to_b:control|->(b),\n        -|to_d:control|->(d),\n    ]\n        ->(b)\n            =|inner:parallel|=>[-|to_c:control|->(c)]\n                ->(c)-|:control|->(e)\n        ->(|outer|.|to_d|.target)-|:control|->(f);";
    let graph = parse(source).unwrap();
    let outer = split(&graph.paths[0].steps[0]);
    assert_eq!(outer.continuations.len(), 2);
    let inner = split(&outer.continuations[0].steps[0]);
    assert_eq!(inner.continuations.len(), 1);
    assert!(matches!(outer.continuations[1].start, GraphOrigin::Selector(_)));
    assert_eq!(outer.continuations[1].steps.len(), 1);
    let deeper = source.replace("\n        ->(|outer|", "\n                ->(|outer|");
    let graph = parse(&deeper).unwrap();
    let outer = split(&graph.paths[0].steps[0]);
    assert_eq!(outer.continuations.len(), 1);
    let inner = split(&outer.continuations[0].steps[0]);
    assert_eq!(inner.continuations.len(), 2);
}

#[test]
fn attaches_overlapping_joins_as_siblings() {
    let source = "(a)=|:parallel|=>[\n    -|to_b:control|->(b),\n    -|to_c:control|->(c),\n    -|to_d:control|->(d),\n]\n    [|to_b|, |to_c|]=|:synchronize|=>(e)\n    [|to_c|, |to_d|]=|:synchronize|=>(f);";
    let graph = parse(source).unwrap();
    let split = split(&graph.paths[0].steps[0]);
    assert_eq!(split.entries.len(), 3);
    assert_eq!(split.continuations.len(), 2);
    for path in &split.continuations {
        let GraphOrigin::Join(join) = &path.start else {
            panic!("expected join")
        };
        assert_eq!(join.inputs.len(), 2);
        assert!(path.steps.is_empty());
    }
}

#[test]
fn parses_root_joins_with_qualified_inputs_and_following_edges() {
    let source =
        "[|checks|.|coverage|, |records|,]=|:synchronize|=>(ready:vertex {input: |records|.scope})\n    -|:control|->(finish);";
    let graph = parse(source).unwrap();
    let GraphOrigin::Join(join) = &graph.paths[0].start else {
        panic!("expected join")
    };
    assert_eq!(join.inputs.len(), 2);
    assert!(
        matches!(&join.inputs[0], bts_lang::syntax::GraphJoinInput::Reference(expr) if matches!(expr.kind, ExprKind::GraphMember { .. }))
    );
    assert_eq!(
        vertex_declaration(match &join.target {
            bts_lang::syntax::GraphJoinTarget::Endpoint(vertex) => vertex,
            _ => panic!("expected an endpoint"),
        })
        .header
        .name
        .as_deref(),
        Some("ready")
    );
    assert_eq!(graph.paths[0].steps.len(), 1);
}

#[test]
fn preserves_mixed_sibling_continuations_and_cycle_selection() {
    let source = "(a)\n  =|checks:parallel|=>[-|lookup:control|->(:vertex), -|note:control|->(b)]\n    ->(|lookup|.target)-|:again|->(a)\n    [|lookup|, |note|]=|:synchronize|=>(done);";
    let graph = parse(source).unwrap();
    let split = split(&graph.paths[0].steps[0]);
    assert_eq!(split.continuations.len(), 2);
    assert_eq!(edge(&split.continuations[0].steps[0]).edges[0].kind, "again");
    assert!(matches!(split.continuations[1].start, GraphOrigin::Join(_)));
    assert!(matches!(split.entries[0].target, GraphVertex::Declaration(_)));
}

#[test]
fn allows_one_inline_selector_or_join() {
    for source in [
        "(a)=|:parallel|=>[-|work:control|->(b)] ->(b)-|:control|->(c);",
        "(a)=|:parallel|=>[-|work:control|->(b)] [|work|]=|:synchronize|=>(c);",
        "(a)=|:parallel|=>[-|work:control|->(b)] ->(b)-|:again|->(a);",
        "(a)=|:parallel|=>[-|work:control|->(b)] ->(b)=|:parallel|=>[-|:control|->(c)] ->(c)-|:control|->(d);",
    ] {
        assert!(parse(source).is_ok(), "{source}");
    }
}

#[test]
fn anchors_graph_layout_to_declarations_not_body_contents() {
    let source = "(a:vertex {\n    text: \"\"\"\n        ->(not_a_selector)\n    \"\"\",\n})\n  =|:parallel|=>[\n    -|to_b:control|->(b:vertex {\n        nested: {items: [1, 2]},\n    }),\n  ]\n    # this comment does not affect attachment\n    ->(b)-|:control|->(done);";
    let graph = parse(source).unwrap();
    let split = split(&graph.paths[0].steps[0]);
    assert_eq!(split.continuations.len(), 1);
    assert_eq!(split.entries.len(), 1);
}

#[test]
fn rejects_ambiguous_or_unattached_graph_continuations() {
    for source in [
        "(a)->(b);",
        "(a)=|:parallel|=>[-|:control|->(b)] ->(b) ->(b);",
        "(a)=|:parallel|=>[-|work:control|->(b)] ->(b) [|work|]=|:synchronize|=>(c);",
        "(a)=|:parallel|=>[-|work:control|->(b)] [|work|]=|:synchronize|=>(c) ->(b);",
        "(a)\n    =|:parallel|=>[-|:control|->(b)]\n    ->(b);",
        "(a)\n    =|:parallel|=>[-|:control|->(b)]\n        ->(b)\n      ->(b);",
        "(a)\n    =|:parallel|=>[-|:control|->(b)]\n        ->(b)\n          ->(b);",
        "(a)\n\t=|:parallel|=>[-|:control|->(b)];",
        "(a)=|:parallel|=>[-|:control|->(b)] ->(new:vertex);",
    ] {
        assert!(parse(source).is_err(), "unexpectedly accepted {source}");
    }
}

// every edge as its source and target vertex names, in declaration order
fn endpoints(source: &str) -> Vec<(String, String)> {
    let model = compiled(source);
    let name = |id: bts_lang::VertexId| model.vertices[id.0].name.clone().unwrap();
    model
        .edges
        .iter()
        .map(|edge| (name(edge.source.vertex_end()), name(edge.target.vertex_end())))
        .collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(source, target)| (source.to_string(), target.to_string()))
        .collect()
}

#[test]
fn aligned_continuation_lines_share_an_origin() {
    let source = "(a:vertex)\n    -|:control|->(b:vertex)\n    -|:control|->(c:vertex)\n    -|:control|->(d:vertex);";
    let graph = parse(source).unwrap();
    assert_eq!(graph.paths[0].steps.len(), 1);
    let GraphStep::Arms(arms) = &graph.paths[0].steps[0] else {
        panic!("expected arms")
    };
    assert_eq!(arms.len(), 3);
    assert!(arms.iter().all(|arm| arm.len() == 1));
    assert_eq!(endpoints(source), pairs(&[("a", "b"), ("a", "c"), ("a", "d")]));
}

#[test]
fn deeper_continuation_lines_chain() {
    let source =
        "(a:vertex)\n    -|:control|->(b:vertex)\n        -|:control|->(c:vertex)\n            -|:control|->(d:vertex);";
    let graph = parse(source).unwrap();
    assert_eq!(graph.paths[0].steps.len(), 3);
    assert!(graph.paths[0].steps.iter().all(|step| matches!(step, GraphStep::Edge(_))));
    assert_eq!(endpoints(source), pairs(&[("a", "b"), ("b", "c"), ("c", "d")]));
}

#[test]
fn a_single_continuation_line_attaches_to_the_last_vertex_above() {
    assert_eq!(endpoints("(a:vertex)\n    -|:control|->(b:vertex);"), pairs(&[("a", "b")]));
    assert_eq!(
        endpoints("(a:vertex)-|:control|->(b:vertex)\n    -|:control|->(c:vertex);"),
        pairs(&[("a", "b"), ("b", "c")])
    );
    let graph = parse("(a:vertex)-|:control|->(b:vertex)\n    -|:control|->(c:vertex);").unwrap();
    assert_eq!(graph.paths[0].steps.len(), 2);
}

#[test]
fn mixes_fan_out_chains_bodies_and_loop_backs() {
    let source = "(a:vertex)\n    -|:control|->(b:vertex)-|:control|->(c:vertex)\n        -|:control|->(d:vertex)\n        -|:control|->(a)\n    -|:control|->(e:vertex {\n        note: 1,\n    })\n    -|:control|->(f:vertex);";
    assert_eq!(
        endpoints(source),
        pairs(&[("a", "b"), ("b", "c"), ("c", "d"), ("c", "a"), ("a", "e"), ("a", "f")])
    );
    // a step after a body on its closing line chains, and the body sets no level
    let source =
        "(a:vertex {\n        n: 1,\n})-|:control|->(b:vertex)\n    -|:control|->(c:vertex)\n    -|:control|->(d:vertex);";
    assert_eq!(endpoints(source), pairs(&[("a", "b"), ("b", "c"), ("b", "d")]));
}

#[test]
fn fans_out_under_selectors_and_joins() {
    let source = "(a:vertex)=|f:parallel|=>[-|p:control|->(b:vertex), -|q:control|->(c:vertex)]\n    ->(b)\n        -|:control|->(d:vertex)\n        -|:control|->(e:vertex)\n    [|p|, |q|]=|:synchronize|=>(g:vertex)\n        -|:control|->(h:vertex)\n        -|:control|->(i:vertex);";
    assert_eq!(
        endpoints(source),
        pairs(&[("a", "b"), ("a", "c"), ("b", "d"), ("b", "e"), ("g", "h"), ("g", "i")])
    );
}

#[test]
fn a_split_is_an_arm_beside_aligned_edges() {
    let source = "(a:vertex)\n    -|:link|->(b:vertex)\n    =|f:parallel|=>[-|p:control|->(c:vertex), -|q:control|->(d:vertex)]\n        ->(c)-|:control|->(e:vertex)\n    -|:link|->(g:vertex);";
    let graph = parse(source).unwrap();
    let GraphStep::Arms(arms) = &graph.paths[0].steps[0] else {
        panic!("expected arms")
    };
    assert_eq!(arms.len(), 3);
    assert_eq!(split(&arms[1][0]).continuations.len(), 1);
    let model = compiled(source);
    assert_eq!(
        model.vertices[model.splits[0].source.vertex_end().0].name.as_deref(),
        Some("a")
    );
    assert_eq!(
        endpoints(source),
        pairs(&[("a", "b"), ("a", "c"), ("a", "d"), ("c", "e"), ("a", "g")])
    );
}

#[test]
fn rejects_inconsistent_continuation_indentation() {
    let indentation = "graph continuations require spaces and aligned sibling indentation";
    let selection = "select a split target or add a join before continuing the path";
    for (source, message) in [
        // a dedent to a level no earlier line established
        (
            "(a:vertex)\n        -|:control|->(b:vertex)\n    -|:control|->(c:vertex);",
            indentation,
        ),
        (
            "(a:vertex)\n    -|:control|->(b:vertex)\n        -|:control|->(d:vertex)\n      -|:control|->(c:vertex);",
            indentation,
        ),
        // a continuation line is deeper than the line it attaches to
        ("(a:vertex)\n-|:control|->(b:vertex);", indentation),
        (
            "  (a:vertex)\n    -|:control|->(b:vertex)\n-|:control|->(c:vertex);",
            indentation,
        ),
        // edge lines do not align with a split's selectors and joins
        (
            "(a:vertex)=|:parallel|=>[-|:control|->(b:vertex)]\n    ->(b)\n    -|:control|->(c:vertex);",
            selection,
        ),
        (
            "(a:vertex)\n    =|:parallel|=>[-|:control|->(b:vertex)]\n        ->(b)\n        -|:control|->(c:vertex);",
            selection,
        ),
        (
            "(a:vertex)\n    =|:parallel|=>[-|:control|->(b:vertex)]-|:control|->(c:vertex);",
            selection,
        ),
    ] {
        let errors = parse(source).expect_err(source);
        assert_eq!(errors[0].what, message, "{source}");
        // the diagnostic points at the offending line's first token
        assert_eq!(errors[0].r#where.start, source.rfind("-|").unwrap(), "{source}");
    }
}

#[test]
fn requires_single_steps_and_typed_splits_and_exact_join_inputs() {
    for source in [
        "(a)=|parallel|=>[-|:control|->(b)];",
        "(a)=|:parallel|=>[-|:control|->(b)-|:control|->(c)];",
        "(a)=|:parallel|=>[-|:control|->(b) -|:control|->(c)];",
        "(a)=|:parallel|=>[-|:control|->(b)=|:parallel|=>[-|:control|->(c)]];",
        "(a)=|:parallel|=>[-|:control|->(b)]-|:control|->(c);",
        ">|:synchronize (a), (b)|>>(c);",
        ">|:synchronize [a:control], |b||>>(c);",
        "[|a|.target, |b|]=|:synchronize|=>(c);",
        ">|:synchronize |a|, |b|];",
    ] {
        assert!(parse(source).is_err(), "unexpectedly accepted {source}");
    }
}

#[test]
fn preserves_split_contracts_without_enforcing_runtime_policies() {
    for kind in ["parallel", "inclusive", "exclusive", "custom"] {
        let source =
            format!("(a)=|choice:{kind}{{policy: true}}|=>[-|one:control{{guard: ready}}|->(b), -|two:control|->(c)];");
        let graph = parse(&source).unwrap();
        let split = split(&graph.paths[0].steps[0]);
        assert_eq!(split.header.kind, kind);
        assert_eq!(split.header.name.as_deref(), Some("choice"));
        assert_eq!(split.header.props.as_ref().unwrap().len(), 1);
        assert!(split.continuations.is_empty());
    }
}

#[test]
fn parses_compilation_fixture() {
    let graph = parse(COMPILATION_SOURCE).unwrap();
    assert_eq!(graph.paths.len(), 82);
    let intake = &graph.paths[2];
    assert_eq!(intake.steps.len(), 3);
    let outer = split(&intake.steps[2]);
    assert_eq!(outer.header.kind, "exclusive");
    assert_eq!(outer.continuations.len(), 1);
}

#[test]
fn public_expressions_use_the_same_syntax_as_vertex_fields() {
    for source in [
        "[1, 2]",
        "{key: 1}",
        "${1 + 2} * 3",
        "|checks|.|coverage|",
        "(lookup)",
        "\"Result ${hex(8)}\"",
    ] {
        let expression = bts_lang::syntax::parse_expression(source).unwrap();
        let graph = parse(&format!("(values:vars {{value: {source}}});")).unwrap();
        assert_eq!(
            std::mem::discriminant(&expression.kind),
            std::mem::discriminant(&field(declaration(&graph.paths[0].start), "value").kind),
        );
    }
    assert!(bts_lang::syntax::parse_expression("[1 2]").is_err());
    assert!(bts_lang::syntax::parse_expression("{key = 1}").is_err());
    // a key that is no identifier is a quoted string, in an object and not in a field list
    let quoted = bts_lang::syntax::parse_expression(r#"{"content-type": "application/json", accept: "*/*"}"#).unwrap();
    let ExprKind::Object(items) = &quoted.kind else {
        panic!("expected an object")
    };
    let keys: Vec<_> = (items.iter())
        .map(|item| match item {
            ObjectItem::Attr(attr) => attr.key.as_str(),
            ObjectItem::Spread(_) => "...",
        })
        .collect();
    assert_eq!(keys, ["content-type", "accept"]);
    assert!(parse(r#"(a:vertex {"content-type": 1});"#).is_err());
}

#[test]
fn accepts_comments_blank_lines_and_crlf_between_sibling_selectors() {
    let source = "(a)\r\n  =|:parallel|=>[-|:control|->(b), -|:control|->(c)]\r\n    ->(b)-|:control|->(d)\r\n\r\n # comment\r\n    ->(c)-|:control|->(e);";
    let graph = parse(source).unwrap();
    assert_eq!(split(&graph.paths[0].steps[0]).continuations.len(), 2);
}

#[test]
fn handles_truncated_splits_and_joins_without_panicking() {
    let source = "(a)=|work:parallel|=>[-|one:control|->(b), -|two:control|->(c)]\n    ->(b)-|:control|->(d)\n    [|one|, |two|]=|:synchronize|=>(finish);";
    for (end, _) in source.char_indices() {
        let _ = parse(&source[..end]);
    }
    assert!(parse(source).is_ok());
}

fn pattern_step(pattern: &bts_lang::syntax::GraphPattern, index: usize) -> &bts_lang::syntax::GraphPatternStep {
    let bts_lang::syntax::PatternPart::Step(step) = &pattern.paths[0].parts[index] else {
        panic!("expected connection")
    };
    step
}

#[test]
fn pattern_references_select_vertices_or_edges_without_declarations() {
    use bts_lang::syntax::GraphPatternVertex;
    let source = "(refs:vars {node: /:all (collect)-|:control|->(matched:vertex)/.(matched), edge: /:all (collect)-|matched:control|->(lookup)/.|matched|});";
    let graph = parse(source).unwrap();
    let refs = declaration(&graph.paths[0].start);
    let ExprKind::PatternRef(vertex) = &field(refs, "node").kind else {
        panic!("expected pattern")
    };
    assert!(matches!(vertex.paths[0].start, Some(GraphPatternVertex::Reference(_))));
    let GraphPatternVertex::Constraint(target) = &pattern_step(vertex, 0).target else {
        panic!("expected node constraint")
    };
    assert_eq!(target.name.as_deref(), Some("matched"));
    assert_eq!(target.kind, "vertex");
    assert!(pattern_step(vertex, 0).edges[0].name.is_none());
    let ExprKind::PatternRef(edge) = &field(refs, "edge").kind else {
        panic!("expected pattern")
    };
    assert_eq!(pattern_step(edge, 0).edges[0].name.as_deref(), Some("matched"));
    assert_eq!(pattern_step(edge, 0).edges[0].kind, "control");
    assert!(matches!(pattern_step(edge, 0).target, GraphPatternVertex::Reference(_)));
    assert_eq!(
        &source[vertex.range.start..vertex.range.end],
        "/:all (collect)-|:control|->(matched:vertex)/.(matched)"
    );
}

#[test]
fn patterns_preserve_constraints_chains_edge_lists_and_cycles() {
    use bts_lang::syntax::GraphPatternVertex;
    let source = "/:all (matched:vertex{name: \"start\"})-|:control{guard: score > 1}, :data|->(:vertex{tags: [\"a\"]})-|:data|->(start)/.(matched)";
    let expr = bts_lang::syntax::parse_expression(source).unwrap();
    let ExprKind::PatternRef(pattern) = expr.kind else {
        panic!("expected pattern")
    };
    let Some(GraphPatternVertex::Constraint(start)) = &pattern.paths[0].start else {
        panic!("expected constraint")
    };
    assert_eq!(start.name.as_deref(), Some("matched"));
    assert_eq!(start.props.as_ref().unwrap()[0].key, "name");
    assert_eq!(pattern.paths[0].parts.len(), 2);
    assert_eq!(pattern_step(&pattern, 0).edges.len(), 2);
}

#[test]
fn pattern_references_work_in_endpoints_joins_and_accessors() {
    let source = "(a)-|:control|->(/:all (b)-|:control|->(matched:vertex)/.(matched)); [/:all (a)-|matched:control|->(b)/.|matched|, |other|]=|:synchronize|=>(done); (values:vars {name: /:all (a)-|:control|->(matched:vertex)/.(matched).props.name, text: \"Found ${/:all (matched:vertex)/.(matched).props.name}\"});";
    let graph = parse(source).unwrap();
    let GraphVertex::Reference(expr) = &edge(&graph.paths[0].steps[0]).target else {
        panic!("expected reference")
    };
    let ExprKind::GraphRef { target, .. } = &expr.kind else {
        panic!("expected node reference")
    };
    assert!(matches!(target.kind, ExprKind::PatternRef(_)));
    let GraphOrigin::Join(join) = &graph.paths[1].start else {
        panic!("expected join")
    };
    assert!(
        matches!(&join.inputs[0], bts_lang::syntax::GraphJoinInput::Reference(expr) if matches!(expr.kind, ExprKind::PatternRef(_)))
    );
    assert!(matches!(
        field(declaration(&graph.paths[2].start), "name").kind,
        ExprKind::Index { .. }
    ));
}

#[test]
fn separates_pattern_closers_from_adjacent_expression_operators() {
    for (operator, op) in [("==", BinOp::Eq), ("!=", BinOp::Ne), (">", BinOp::Gt), (">=", BinOp::Ge)] {
        let source = format!("/:all (matched:vertex)/.(matched){operator}(lookup)");
        let expression = bts_lang::syntax::parse_expression(&source).unwrap();
        let ExprKind::Binary { op: actual, lhs, .. } = expression.kind else {
            panic!("expected binary expression")
        };
        assert_eq!(actual, op);
        assert!(matches!(lhs.kind, ExprKind::PatternRef(_)));
    }
    assert!(
        bts_lang::syntax::parse_expression(
            "/:all (matched:vertex{text: \"> -> ~>\", nested: [{ready: score >= 2}]})/.(matched)"
        )
        .is_ok()
    );
}

#[test]
fn rejects_unknown_or_wrong_kind_pattern_access() {
    for source in [
        "/:all (a)-|:control|->(task:vertex)/.(missing)",
        "/:all (a)-|:control|->(task:vertex)/.|task|",
        "/:all (a)-|wire:control|->(task:vertex)/.(wire)",
    ] {
        assert!(bts_lang::syntax::parse_expression(source).is_err(), "{source}");
    }
}

#[test]
fn rejects_malformed_pattern_steps_and_the_old_spelling() {
    for source in [
        "?<(a)-|:control|->(@:vertex)>",
        "/:all (a) {output: true}/",
        "/:all (:vertex{value: (created:vertex)})/",
        "/:all (a)-|@control|->(b)/",
        "/:all (a)-|:control|~>(b)/",
        "/:all (a)~|:control|->(b)/",
        "/:all /",
    ] {
        assert!(bts_lang::syntax::parse_expression(source).is_err(), "{source}");
    }
}

#[test]
fn handles_truncated_pattern_references_without_panicking() {
    let source = "/:all (matched:vertex{values: [1, 2], text: \"${hex(8)}\"})-|:control|->(done)/.(matched)";
    for (end, _) in source.char_indices() {
        let _ = bts_lang::syntax::parse_expression(&source[..end]);
    }
    assert!(bts_lang::syntax::parse_expression(source).is_ok());
}

#[test]
fn lowers_the_compilation_fixture_to_a_domain_neutral_graph() {
    let model = compile_fixture();
    assert_eq!(model.paths.len(), 84);
    // the fixture's handoff edge supplies its key to both steps downstream
    let supplied = |vertex: &str| {
        let bts_lang::ElementId::Vertex(id) = model.names[vertex] else {
            panic!("{vertex}")
        };
        (model.context[id.0].iter())
            .find(|supply| supply.key == "assigned_by")
            .map(|supply| supply.suppliers.clone())
    };
    assert!(supplied("triage").is_none());
    assert!(matches!(supplied("assess").as_deref(), Some([bts_lang::ElementId::Edge(_)])));
    assert_eq!(supplied("assess"), supplied("discharge"));
    assert!(model.vertices.len() > 30);
    assert!(model.edges.len() > 30);
    assert!(model.splits.len() > 5);
    assert!(model.joins.len() > 2);
    let traits = |kind: &str| -> Vec<&str> {
        model.kinds[model.kind_names[kind].0]
            .schemas
            .iter()
            .map(|id| model.schemas[id.0].name.as_str())
            .collect()
    };
    assert_eq!(traits("patient_export"), ["consented", "audited", "retained"]);
    assert_eq!(traits("audited_data"), ["audited"]);
}

// a vertex kind for tests that need a value only a consumer can supply
// it reads these keys itself and passes them to its edges, splits and joins
const SUPPLIED: &str = r#"
+(supplied:vertex{open: true})
    -|:requires{member: {}, route: {}, flag: {}, decision: {}}|->(context)
    -|:provides{request_id: {}, route: {}, count: {}, weight: {}, items: {}, limit: {}, records: {}}|->(context);
"#;

fn compiled(source: &str) -> bts_lang::Model {
    compile(source).unwrap_or_else(|errors| panic!("{source}\n{errors:#?}"))
}

fn binding<'a>(model: &'a bts_lang::Model, vertex: &str, field: &str) -> &'a bts_lang::Binding {
    let owner = model.names[vertex];
    model
        .bindings
        .iter()
        .find(|binding| binding.owner == owner && !binding.property && binding.path == [field])
        .unwrap()
}

fn expression(source: &str) -> Value {
    let model = compiled(&format!("(values:vars {{value: {source}}});"));
    binding(&model, "values", "value").value.clone()
}

#[test]
fn lowers_open_kinds_forward_references_and_identity_aliases() {
    let model =
        compiled("(a:vertex{custom: true} {destination: (b)}) -|advance:link|->(a.destination); (b:vertex {value: 42});");
    let bts_lang::ElementId::Vertex(a) = model.names["a"] else {
        panic!()
    };
    let bts_lang::ElementId::Vertex(b) = model.names["b"] else {
        panic!()
    };
    assert_eq!(model.edges[0].source.vertex_end(), a);
    assert_eq!(model.edges[0].target.vertex_end(), b);
    let Value::GraphRef { ref_id, .. } = binding(&model, "a", "destination").value else {
        panic!()
    };
    assert_eq!(model.refs[ref_id.0].target, model.names["b"]);
}

#[test]
fn reports_semantic_errors_at_valid_source_ranges() {
    for (source, message) in [
        ("(a:vertex); (a:vertex);", "duplicate graph name"),
        ("(a:vertex)-|a:control|->(:vertex);", "duplicate graph name"),
        ("(a:vertex {value: 1, value: 2});", "duplicate field"),
        ("(a:vertex {props: 1});", "reserved"),
        ("(missing);", "unresolved"),
        ("(a:vertex)-|e:control|->(:vertex); (e);", "boundary"),
        ("(a:vertex {value: |a|});", "boundary"),
        ("(a:vertex {value: self.missing});", "unknown field"),
        ("(a:vertex {value: self.value});", "circular field dependency"),
        (
            "(a:vertex {value: b.value}); (b:vertex {value: a.value});",
            "circular field dependency",
        ),
        ("(a:vertex {value: source.value});", "endpoint"),
        ("(a:vars{evaluate: \"sometimes\"});", "evaluate"),
        ("(a:vertex)-|:control{guard: 1}|->(:vertex);", "boolean"),
        ("(a:vertex); (b:vertex {value: a.output});", "unknown field"),
    ] {
        let errors = compile(source).expect_err(source);
        assert!(
            errors.iter().any(|error| error.what.contains(message)),
            "{source}\n{errors:#?}"
        );
        assert!(
            errors.iter().all(|error| error.when == DiagPhase::Validation
                && error.r#where.start <= error.r#where.end
                && error.r#where.end <= source.len()),
            "{errors:#?}"
        );
    }
    let source = "(first:vertex);\n(first:vertex);";
    let errors = compile(source).unwrap_err();
    assert_eq!(errors.len(), 2);
    assert!(
        errors
            .iter()
            .all(|error| &source[error.r#where.start..error.r#where.end] == "first")
    );
}

#[test]
fn retains_explicit_cycles_and_independent_field_dependencies() {
    let model =
        compiled("(a:vertex {metrics: {base: 3, total: self.metrics.base + 2}}) -|:control|->(b:vertex) -|:control|->(a);");
    assert_eq!(model.edges[1].target, model.edges[0].source);
    let Value::Object(object) = &binding(&model, "a", "metrics").value else {
        panic!()
    };
    assert!(matches!(object.elem[1].value, Value::Num(bts_lang::Number::Int(5))));
}

#[test]
fn preserves_dynamic_binding_identity_through_aliases() {
    let model =
        compiled("(v:vars {draw: range(1, 9), alias: self.draw, result: self.alias + 1, text: \"draw ${self.alias}\"});");
    let draw = model.bindings.iter().position(|item| item.path == ["draw"]).unwrap();
    assert!(matches!(binding(&model,"v","alias").value, Value::BindingRef(id, _) if id.0 == draw));
    assert!(matches!(binding(&model, "v", "result").value, Value::Binary { .. }));
    assert!(matches!(binding(&model, "v", "text").value, Value::Template(_)));
    compiled(
        "(v:vars {draws: [range(1,9), range(2,5)], alias: self.draws, result: [for x in self.alias: x + 1], selected: self.alias[0] + 1});",
    );
}

#[test]
fn resolves_edge_context_against_explicit_endpoints() {
    let model = compiled(
        &[
            "+(summed:edge{sum: {type: \"number\"}})-|:extends|->(control); (:vertex {value: 2}) -|e:summed{sum: source.value + target.value}|->(:vertex {value: 3}); (v:supplied {scope: |e|.scope.member, external: context.member});",
            SUPPLIED,
        ]
        .concat(),
    );
    let property = &model.bindings[model.edges[0].props[0].0].value;
    assert!(matches!(property, Value::Num(bts_lang::Number::Int(5))));
    assert!(matches!(
        binding(&model, "v", "scope").value,
        Value::Context {
            owner: bts_lang::ElementId::Edge(_),
            ..
        }
    ));
    assert!(matches!(
        binding(&model, "v", "external").value,
        Value::Context {
            owner: bts_lang::ElementId::Vertex(_),
            ..
        }
    ));
}

#[test]
fn lowers_overlapping_joins_without_implicit_connections() {
    let model = compiled(
        "(a:vertex)\n    =|f:parallel|=>[-|eb:control|->(b:vertex), -|ec:control|->(c:vertex), -|ed:control|->(d:vertex)]\n        [|eb|, |ec|]=|:synchronize|=>(e:vertex)\n        [|ec|, |ed|]=|:synchronize|=>(g:vertex);",
    );
    assert_eq!(model.edges.len(), 3);
    assert_eq!(model.joins.len(), 2);
    assert_eq!(model.joins[0].inputs[1], model.joins[1].inputs[0]);
    assert_ne!(model.joins[0].target, model.joins[1].target);
    assert_eq!(model.splits[0].continuations.len(), 2);
}

#[test]
fn named_joins_resolve_their_own_input_edges() {
    let source = r#"
        (a:vertex)-|input:control|->(b:vertex);
        [|input|,]=|gate:synchronize|=>(c:vertex);
        (refs:vars {gate: |gate|, input: |gate|.|input|});
    "#;
    let model = compiled(source);
    assert_eq!(model.joins[0].name.as_deref(), Some("gate"));
    assert_eq!(model.names["gate"], bts_lang::ElementId::Join(bts_lang::JoinId(0)));
    assert_eq!(model.joins[0].inputs, [bts_lang::EdgeId(0)]);
    let other = format!(
        "(x:vertex)-|other:control|->(y:vertex); {}",
        source.replace(".|input|", ".|other|")
    );
    assert!(
        compile(&other)
            .unwrap_err()
            .iter()
            .any(|error| error.what.contains("not an input"))
    );
    let data = compile("[(a:vertex)-|wire:data|->]=|:synchronize|=>(b:vertex);").unwrap_err();
    assert!(
        data.iter()
            .any(|error| error.what.contains("cannot receive a data edge directly"))
    );
    let old = compile("(a:vertex)-|input:control|->(b:vertex); >|:synchronize |input||>>(c:vertex);").unwrap_err();
    assert!(
        old.iter()
            .any(|error| error.what.contains("write join inputs before the connector"))
    );
}

#[test]
fn enforces_split_membership() {
    for source in [
        "(a:vertex) =|f:parallel|=>[-|eb:control|->(b:vertex)] ->(c); (c:vertex);",
        "(a:vertex) =|f:parallel|=>[-|eb:control|->(b:vertex)] [|ec|]=|:synchronize|=>(d:vertex); (c:vertex)-|ec:control|->(b);",
        "(a:vertex) =|f:parallel|=>[-|eb:control|->(b:vertex)]; (c:vertex)-|ec:control|->(b); (v:vars {value: |f|.|ec|});",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
    compiled("(a:vertex) =|f:parallel|=>[-|eb:control|->(b:vertex)] ->(|f|.|eb|.target)-|:control|->(c:vertex);");
}

#[test]
fn validates_graph_primitives_without_demanding_defaults() {
    for (kind, guards, valid) in [
        ("parallel", "-|:control|->(:vertex), -|:control|->(:vertex)", true),
        ("parallel", "-|:control{guard: true}|->(:vertex)", false),
        (
            "inclusive",
            "-|:control{guard: true}|->(:vertex), -|:control{guard: true}|->(:vertex)",
            true,
        ),
        (
            "exclusive",
            "-|:control{guard: false}|->(:vertex), -|:control{guard: false}|->(:vertex)",
            true,
        ),
        ("exclusive", "-|:control|->(:vertex), -|:control|->(:vertex)", false),
        (
            "exclusive",
            "-|:control{guard: source.flag}|->(:vertex), -|:control{guard: !source.flag}|->(:vertex)",
            true,
        ),
        (
            "exclusive",
            "-|:control{guard: chance(0.5)}|->(:vertex), -|:control{guard: !chance(0.5)}|->(:vertex)",
            false,
        ),
    ] {
        let source = format!("(a:vertex {{flag: chance(0.5)}}) =|:{kind}|=>[{guards}];");
        assert_eq!(compile(&source).is_ok(), valid, "{source}\n{:?}", compile(&source));
    }
}

#[test]
fn patterns_collect_in_spreads_subgraphs_and_join_inputs() {
    let source = r#"
        (a:vertex)-|one:control|->(b:vertex);
        (a)-|two:control|->(c:vertex);
        (refs:vars {
            nodes: [.../:all (a)-|:control|->(t:vertex)/.(t)],
            none: [.../:all (b)-|:control|->(t:vertex)/.(t)],
            whole: [(a), .../:all (a)-|r:control|->(:vertex)/.|r|, ...self.nodes],
            single: /:all (a)-|chosen:control|->(b)/.|chosen|,
            ratio: 12 / 3 / 2,
        });
        (region:subgraph (a), /:all (a)-|:control|->(t:vertex)/.(t), /:all {select: r} (a)-|r:control|->(:vertex)/);
        [/:all (a)-|wire:control|->(:vertex)/.|wire|]=|gate:synchronize|=>(finished:vertex);
    "#;
    let model = compiled(source);
    let closed = compiled(
        "(a:vertex)-|e:control|->(a); (v:vars {same: /:all (n:vertex)-|:control|->(n)/.(n), different: [.../:all (n:vertex)-|:control|->(m:vertex)/.(m)]});",
    );
    assert!(matches!(&binding(&closed, "v", "same").value, Value::GraphRef { .. }));
    assert!(matches!(&binding(&closed, "v", "different").value, Value::Array(a) if a.elem.is_empty()));
    for (key, size) in [("nodes", 2), ("none", 0), ("whole", 5)] {
        let Value::Array(value) = &binding(&model, "refs", key).value else {
            panic!("expected an array")
        };
        assert_eq!(value.elem.len(), size);
    }
    assert!(matches!(binding(&model, "refs", "single").value, Value::GraphRef { .. }));
    assert_eq!(model.subgraphs[0].vertices.len(), 3);
    assert_eq!(model.subgraphs[0].edges, model.joins[0].inputs);
    assert_eq!(model.joins[0].inputs.len(), 2);
}

#[test]
fn resolves_patterns_by_distinct_identity() {
    let model = compiled(
        "+(marked:edge{selected: {type: \"boolean\"}})-|:extends|->(control); (a:vertex)-|e:marked{selected: true}|->(b:vertex{selected: true}); (a)-|:control|->(b); (v:vars {node: /:all (a)-|:control|->(matched:vertex{selected: true})/.(matched), edge: /:all (a)-|matched:marked{selected: true}|->(b)/.|matched|});",
    );
    let Value::GraphRef { ref_id, .. } = binding(&model, "v", "node").value else {
        panic!()
    };
    assert_eq!(model.refs[ref_id.0].target, model.names["b"]);
    for source in [
        "(a:vertex); (v:vars {value: /:all (a)-|:control|->(matched:vertex)/.(matched)});",
        "(a:vertex)-|:control|->(b:vertex); (a)-|:control|->(c:vertex); (v:vars {value: /:all (a)-|:control|->(matched:vertex)/.(matched)});",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
}

#[test]
fn folds_arithmetic_collections_and_interpolation() {
    for (source, expected) in [
        ("1 + 2 * 3", 7),
        ("${1 + 2} * 3", 9),
        ("true ? 7 : 9", 7),
        ("[2, 7, 9][1]", 7),
        ("{x: 7}[\"x\"]", 7),
    ] {
        assert!(
            matches!(expression(source), Value::Num(bts_lang::Number::Int(value)) if value == expected),
            "{source}"
        );
    }
    assert!(matches!(expression("\"answer ${1 + 2}\""), Value::Str(value) if value == "answer 3"));
    for source in [
        "[1, ...[2, 3]]",
        "{...{a: 1}, b: 2}",
        "[for x in [1, 2]: x * 2]",
        "{for k, v in {a: 1}: k => v + 1}",
        "[1, 2, 3][1:3]",
    ] {
        expression(source);
    }
}

#[test]
fn retains_expression_validation_and_checked_arithmetic() {
    for source in [
        "9223372036854775807 + 1",
        "1 / 0",
        "1 % 0",
        "1e309",
        "[1][2]",
        "[1][-1]",
        "{x: 1}[\"missing\"]",
        "[...1]",
        "{...1}",
        "[for x in 2: x]",
        "{x: 1, x: 2}",
        "unknown_function()",
        "range(2, 1)",
        "chance(2)",
        "hex(-1)",
        "split(\"x\", \"\")",
        "clamp(3, 5, 1)",
        "1 + true",
        "\"${[1]}\"",
    ] {
        let module = format!("(v:vars {{value: {source}}});");
        assert!(compile(&module).is_err(), "{source}");
    }
}

#[test]
fn compiles_spec_examples_and_parses_function_examples() {
    for example in bts_lang::spec::SPEC.examples {
        assert_eq!(compile(example.source).is_ok(), example.valid, "{}", example.id.as_str());
    }
    let settings = r#"(settings:vars {
        model: "example", path: "a/b", tags: ["prod"], models: ["example"],
        prompt: "hello", temperature: 0.5, score: 0.5, limit: 10,
        intent: {}, speaker: {}, previous: {context: {}}, arrival: {},
        availability: {}, guest: {}, context: {},
    });"#;
    for function in bts_lang::spec::SPEC.functions {
        for example in function.examples {
            assert!(
                bts_lang::syntax::parse_expression(example).is_ok(),
                "{}: {example}",
                function.name
            );
            compiled(&format!("{settings} (example:vars {{value: {example}}});"));
        }
    }
}

#[test]
fn shares_nested_dynamic_fields_without_resampling() {
    let model = compiled("(v:vars {metrics: {base: range(1, 9), total: self.metrics.base + 2}, alias: self.metrics});");
    let calls = model
        .bindings
        .iter()
        .filter(|binding| matches!(binding.value, Value::Func { .. }))
        .count();
    assert_eq!(calls, 1);
    let Value::Object(object) = &binding(&model, "v", "metrics").value else {
        panic!()
    };
    assert!(matches!(object.elem[0].value, Value::BindingRef(_, _)));
}

#[test]
fn checks_known_dynamic_collection_indices_without_inlining_draws() {
    compiled(r#"(v:vars {mixed: [range(1,9), "text"], value: self.mixed[0] + 1});"#);
    for index in ["3", "-1", "0.5"] {
        let source = format!("(v:vars {{items: [range(1,9)], selected: self.items[{index}]}});");
        assert!(compile(&source).is_err(), "{source}");
    }
}

#[test]
fn preserves_function_result_types_and_argument_checks() {
    // a described result keeps its field types through bindings and aliases
    compile_provided(
        r#"(v:vars {
        result: survey({}), alias: self.result,
        text: upper(self.alias.title), count: len(self.alias.parts),
        selected: upper(self.alias.parts[0].name),
    });"#,
    )
    .unwrap_or_else(|errors| panic!("{errors:#?}"));
    for function in bts_lang::spec::SPEC.functions {
        if function.name != "uuid" {
            assert!(
                compile(&format!("(v:vars {{value: {}()}});", function.name)).is_err(),
                "{}",
                function.name
            );
        }
    }
    for value in [
        "upper(1)",
        "range(true, false)",
        "weighted([1, -2])",
        "normal(0, -1)",
        "beta(0, 1)",
        "poisson(-1)",
        r#"format("{} {}", 1)"#,
        r#"format("{{}}", 1)"#,
        "uuid(1)",
    ] {
        assert!(compile(&format!("(v:vars {{value: {value}}});")).is_err(), "{value}");
    }
}

#[test]
fn resolves_pattern_endpoints_without_unrelated_dependency_cycles() {
    let model =
        compiled("(a:vertex)-|:control|->(b:vertex); (c:vertex)-|:link|->(/:all (a)-|:control|->(matched:vertex)/.(matched));");
    assert_eq!(model.edges[0].target, model.edges[1].target);
}

#[test]
fn proves_complementary_comparisons_without_conflating_calls() {
    compiled(
        "(a:vertex {n: range(1, 9)}) =|:exclusive|=>[-|:control{guard: source.n > 5}|->(:vertex), -|:control{guard: !${source.n > 5}}|->(:vertex)];",
    );
}

#[test]
fn preserves_generic_compilation_policy_and_rule_inventory() {
    assert!(compile(r#"trace "old" {}"#).is_err());
    assert!(
        bts_lang::semantics::compile_module("# empty module", true)
            .unwrap()
            .vertices
            .is_empty()
    );
    assert!(bts_lang::semantics::compile_module("(missing);", true).is_err());
    let spec = &bts_lang::spec::SPEC;
    let mut ids = std::collections::HashSet::new();
    for rule in spec.rules {
        assert!(ids.insert(rule.id), "{}", rule.id.as_str());
        assert_eq!(spec.rule(rule.id), Some(rule));
    }
    for function in spec.functions {
        assert_eq!(spec.function(function.name), Some(function));
        for rule in function.rules {
            assert!(spec.rule(rule.id).is_some(), "{}", rule.id.as_str());
        }
    }
}

#[test]
fn retains_dependencies_of_dynamic_indices_and_slice_bounds() {
    compiled(
        "(v:vars {items: [10, 20, 30], index: range(0, 1), selected: self.items[self.index] + 1, slice: self.items[self.index:2]});",
    );
    assert!(compile(r#"(v:vars {items: [1, 2], index: choice("a", "b"), selected: self.items[self.index]});"#).is_err());
}

#[test]
fn reserves_contextual_names_without_reserving_field_keys() {
    for name in ["self", "source", "target", "context", "true", "false", "null"] {
        for source in [
            format!("({name}:task);"),
            format!("(\"{name}\":vertex);"),
            format!("(:vertex)-|{name}:control|->(:vertex);"),
            format!("(:vertex)=|{name}:parallel|=>[-|:control|->(:vertex)];"),
        ] {
            let errors = compile(&source).expect_err(&source);
            assert!(errors.iter().any(|error| error.what.contains("reserved graph name")));
        }
    }
    // the error says what the name already reads
    let errors = compile("(target:task);").unwrap_err();
    assert!(
        (errors.iter()).any(|error| error.what
            == "reserved graph name `target`, which reads the vertex a directed edge enters, so give this another name"),
        "{errors:?}"
    );
    // a value whose type is not known until it is computed may be interpolated, and one known to be no scalar may not
    let table = r#"(table:vars {rows: {a: "one", b: "two"}, key: choice("a", "b")});"#;
    assert!(compile(&format!("{table}\n(v:vars {{said: \"it is ${{table.rows[table.key]}}\"}});")).is_ok());
    let errors = compile(&format!("{table}\n(v:vars {{said: \"it is ${{table.rows}}\"}});")).unwrap_err();
    assert!(
        errors.iter().any(|error| error.what.contains("cannot interpolate")),
        "{errors:?}"
    );
    for name in ["self", "source", "target", "context"] {
        assert!(compile(&format!("(a:vars {{values: [for {name} in [1]: {name}]}});")).is_err());
    }
    compiled("(a:vertex {source: 1, target: 2, context: 3, self: 4});");
}

#[test]
fn resolves_graph_identities_through_collections_and_static_expressions() {
    let model = compiled(
        r#"(a:vertex {value: 7}); (b:vertex);
        (refs:vars {
            nodes: [(a), (b)],
            alias: self.nodes,
            mixed: [(a), range(1, 9)],
            nested: [[(a), range(1, 9)]],
            selected: self.alias[0].value,
            nested_value: self.nested[0][0].value,
        });
        (refs.alias[0])-|:control|->(refs.mixed[0]);
        (true ? refs.nodes[0] : refs.nodes[1])-|:control|->([(b)][0]);"#,
    );
    let a = model.names["a"];
    assert_eq!(model.edges[0].source, a);
    assert_eq!(model.edges[0].target, a);
    assert_eq!(model.edges[1].source, a);
    assert_eq!(model.edges[1].target, model.names["b"]);
    assert!(matches!(
        binding(&model, "refs", "selected").value,
        Value::Num(bts_lang::Number::Int(7))
    ));
    assert!(matches!(
        binding(&model, "refs", "nested_value").value,
        Value::Num(bts_lang::Number::Int(7))
    ));
    assert!(compile("(a:vertex); (v:vars {nodes: [(a)], index: range(0, 1)}); (v.nodes[v.index]);").is_err());
}

#[test]
fn resolves_edge_expressions_and_stored_split_paths() {
    let model = compiled(
        r#"+(limited:edge{limit: {type: "number"}})-|:extends|->(control);
        (a:vertex) =|split:parallel|=>[-|input_left:limited{limit: 3}|->(:vertex), -|input_right:control|->(:vertex)];
        (refs:vars {paths: |split|.branches, edges: [|input_left|, |input_right|], alias: self.edges[0]});
        (refs.paths[0][0].target)-|follow:limited{limit: |refs.alias|.props.limit}|->(b:vertex);
        [|refs.alias|, |refs.edges[1]|]=|:synchronize|=>(b);"#,
    );
    assert_eq!(model.edges[2].source, model.edges[0].target);
    assert_eq!(model.joins[0].inputs, [bts_lang::EdgeId(0), bts_lang::EdgeId(1)]);
    assert!(matches!(
        model.bindings[model.edges[2].props[0].0].value,
        Value::Num(bts_lang::Number::Int(3))
    ));
    for source in [
        "(a:vertex); (v:vars {node: (a), wrong: |self.node|});",
        "(a:vertex)-|edge:control|->(b:vertex); (v:vars {edge: |edge|}); (v.edge);",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
}

#[test]
fn keeps_join_properties_separate_from_destination_properties() {
    let source = &[
        r#"(config:vars {policy: "all"});
        (a:supplied) =|f:parallel|=>[-|input_left:control|->(b:vertex), -|input_right:control|->(c:vertex)]
            [|input_left|, |input_right|]=|:gathered{mode: config.policy, correlate: context.request_id}|=>(d:vertex{accumulate: "each"});
        [|input_left|]=|:custom{custom: |input_right|.target}|=>(d);
        +(gathered:join{mode: {type: "string"}})-|:extends|->(synchronize);
        +(custom:join{custom: {type: "any"}});"#,
        SUPPLIED,
    ]
    .concat();
    let ast = parse(source).unwrap();
    let GraphOrigin::Join(join) = &split(&ast.paths[1].steps[0]).continuations[0].start else {
        panic!()
    };
    assert_eq!(join.props.as_ref().unwrap().len(), 2);
    let range = join.props.as_ref().unwrap()[0].range;
    assert_eq!(&source[range.start..range.end], "mode: config.policy");
    let model = compiled(source);
    let props = &model.joins[0].props;
    assert_eq!(props.len(), 2);
    assert_eq!(
        model.bindings[props[0].0].owner,
        bts_lang::ElementId::Join(bts_lang::JoinId(0))
    );
    assert!(matches!(&model.bindings[props[0].0].value, Value::Str(value) if value == "all"));
    assert!(
        matches!(&model.bindings[props[1].0].value, Value::Context {owner: bts_lang::ElementId::Join(id), path} if id.0 == 0 && path == &["request_id"])
    );
    let target = &model.vertices[model.joins[0].target.vertex_end().0];
    assert!(matches!(&model.bindings[target.props[0].0].value, Value::Str(value) if value == "each"));
    assert_eq!(model.joins[1].props.len(), 1);
    for props in [
        "{limit: 1, limit: 2}",
        "{limit: config.missing}",
        "{limit: upper(2)}",
        "{limit: (bad:vertex)}",
    ] {
        let source = format!("(a:vertex)-|edge:control|->(b:vertex); [|edge|]=|:synchronize{props}|=>(c:vertex);");
        assert!(compile(&source).is_err(), "{source}");
    }
}

#[test]
fn cycle_edges_keep_independent_kinds_properties_and_references() {
    let model = compiled(
        r#"+(attempted:edge{max_attempts: {type: "number"}})-|:extends|->(control);
        (settings:vars {limit: 3});
        (a:vertex)-|advance:control|->(b:vertex)
            -|retry:attempted{max_attempts: settings.limit}, feedback:data|->(a);
        (refs:vars {retry_edge: |retry|, limit: |retry|.props.max_attempts});"#,
    );
    assert_eq!(model.edges.len(), 3);
    assert_eq!(model.edges[1].kind, "attempted");
    assert_eq!(model.edges[2].kind, "data");
    assert_ne!(model.edges[1].props, model.edges[2].props);
    assert!(matches!(
        binding(&model, "refs", "limit").value,
        Value::Num(bts_lang::Number::Int(3))
    ));
}

#[test]
fn matches_parallel_edges_without_enumerating_permutations() {
    let headers = (0..16).map(|i| format!("edge_{i}:link")).collect::<Vec<_>>().join(",");
    let constraints = vec![":link"; 16].join(",");
    let source = format!(
        "(a:vertex)-|{headers}|->(b:vertex); (refs:vars {{selected: /:all (a)-|{constraints}|->(matched:vertex)/.(matched)}});"
    );
    let model = compiled(&source);
    let Value::GraphRef { ref_id, .. } = binding(&model, "refs", "selected").value else {
        panic!()
    };
    assert_eq!(model.refs[ref_id.0].target, model.names["b"]);

    compiled(
        "+(tagged:edge{special: {type: \"boolean\"}})-|:extends|->(link); (a:vertex)-|one:tagged{special: true}, two:link|->(b:vertex); (v:vars {selected: /:all (a)-|:link, matched:tagged{special: true}|->(b)/.|matched|});",
    );
    for source in [
        "(a:vertex)-|one:link, two:link|->(b:vertex); (v:vars {selected: /:all (a)-|matched:link, :link|->(b)/.|matched|});",
        "(a:vertex)-|one:link|->(b:vertex); (v:vars {selected: /:all (a)-|:link, :link|->(matched:vertex)/.(matched)});",
        "(a:vertex)-|one:link{p: true}, two:link, three:link|->(b:vertex); (v:vars {selected: /:all (a)-|:link{p: true}, :link{p: true}, :link|->(matched:vertex)/.(matched)});",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
}

#[test]
fn proves_common_exclusive_conditions_and_preserves_independent_draws() {
    for (left, right, valid) in [
        ("source.flag", "!source.alias", true),
        ("source.route == \"billing\"", "source.route == \"appointments\"", true),
        ("\"billing\" == source.route", "source.route != \"billing\"", true),
        ("source.n < 5", "source.n >= 5", true),
        ("source.n > 5", "source.n <= 5", true),
        ("source.n == 1", "source.n == 2", true),
        (
            "source.flag && source.route == \"billing\"",
            "source.alias && source.route == \"appointments\"",
            true,
        ),
        ("source.n <= 5", "source.n >= 5", false),
        ("source.route != \"billing\"", "source.route != \"appointments\"", false),
        ("source.flag", "source.alias", false),
        ("chance(0.5)", "!chance(0.5)", false),
        ("source.draw == 1", "source.other_draw == 2", false),
        ("context.route == \"billing\"", "context.route == \"appointments\"", false),
    ] {
        let source = format!(
            r#"(a:supplied {{flag: chance(0.5), alias: self.flag, route: context.route, n: range(0, 10), draw: range(1, 2), other_draw: range(1, 2)}})
            =|:exclusive|=>[-|:control{{guard: {left}}}|->(:vertex), -|:control{{guard: {right}}}|->(:vertex)];
            {SUPPLIED}"#
        );
        assert_eq!(compile(&source).is_ok(), valid, "{source}\n{:?}", compile(&source));
    }
}

#[test]
fn requires_typed_joins_with_enclosed_properties() {
    for source in [
        ">[[input_left], [input_right]|>>(target);",
        ">[[input_left], [input_right]] {mode: \"all\"}->(target);",
        ">|:synchronize |input_left|, |input_right|] {mode: \"all\"}->(target);",
        ">|:synchronize{}|>>(target);",
    ] {
        assert!(parse(source).is_err(), "{source}");
    }
    let model = compiled(
        "+(custom:join{policy: {type: \"number\"}}); (a:vertex)-|edge:link|->(b:vertex); [|edge|]=|:custom{policy: 1}|=>(b);",
    );
    assert_eq!(model.joins[0].kind, "custom");
    assert_eq!(model.joins[0].props.len(), 1);
}

#[test]
fn registers_edge_primitives_and_requires_defined_consumer_kinds() {
    for kind in ["link", "control", "depends", "contains", "data"] {
        let primitive = bts_lang::spec::SPEC.kind("edge", kind).unwrap();
        assert_eq!(primitive.name, kind);
        let model = compiled(&format!("(a:vertex)-|:{kind}|->(b:vertex);"));
        assert_eq!(model.edges[0].kind, kind);
    }
    assert!(bts_lang::spec::SPEC.kind("edge", "parallel").is_none());
    let consumer = "(a:vertex)-|:consumer_kind{custom: 1}|->(b:vertex);";
    assert!(compile(consumer).is_err());
    compiled(&format!("+(consumer_kind:edge{{custom: {{type: \"number\"}}}}); {consumer}"));
}

#[test]
fn validates_builtin_join_configuration() {
    let definitions = "(a:vertex)-|input_left:link|->(b:vertex); (a)-|input_right:link|->(c:vertex);";
    for kind in ["synchronize", "multimerge", "discriminator", "partial"] {
        assert!(bts_lang::spec::SPEC.kind("join", kind).is_some());
        let props = if kind == "partial" { "{count: 2}" } else { "{}" };
        let model = compiled(&format!(
            "{definitions} [|input_left|, |input_right|]=|:{kind}{props}|=>(d:vertex);"
        ));
        assert_eq!(model.joins[0].kind, kind);
        assert!(
            compile(&format!(
                "{definitions} [|input_left|, |input_left|]=|:{kind}{props}|=>(d:vertex);"
            ))
            .is_err()
        );
    }
    for props in [
        "{}",
        "{count: 0}",
        "{count: 3}",
        "{count: 1.5}",
        "{count: context.count}",
        "{count: range(1, 2)}",
    ] {
        assert!(
            compile(&format!(
                "{definitions} [|input_left|, |input_right|]=|:partial{props}|=>(d:vertex);"
            ))
            .is_err()
        );
    }
    compiled(&format!(
        "{definitions} (config:vars {{count: 1 + 1}}); [|input_left|, |input_right|]=|:partial{{count: config.count}}|=>(d:vertex);"
    ));
}

#[test]
fn fixture_lowers_kind_schemas_upstream_inputs_and_destinations() {
    use bts_lang::{ElementId, FieldType};
    let ast = parse(COMPILATION_SOURCE).unwrap();
    assert_eq!(ast.definitions.len(), 24);
    assert_eq!(ast.definitions[0].head.header.kind, "schema");
    assert_eq!(ast.definitions[3].head.header.kind, "vertex");
    assert_eq!(ast.definitions[4].head.header.kind, "edge");
    assert_eq!(ast.definitions[5].head.header.kind, "split");
    assert_eq!(ast.definitions[6].head.header.kind, "join");
    let marker = field(vertex_declaration(&edge(&ast.paths[37].steps[0]).target), "patient_id");
    assert!(matches!(&marker.kind, ExprKind::Port(port) if matches!(port.direction, bts_lang::syntax::PortDirection::Take(_))));
    assert_eq!(
        &COMPILATION_SOURCE[marker.range.start..marker.range.end],
        "<~|(patient_request).patient_id|~"
    );
    let model = compile_fixture();
    assert_eq!(binding(&model, "patient_request", "patient_id").ty, FieldType::String);
    assert!(matches!(
        binding(&model, "patient_request", "description").value,
        Value::Template(_)
    ));
    let span = model.kind_names["tool_span"];
    let lookup = &model.kinds[model.kind_names["patient_lookup"].0];
    assert_eq!(lookup.base_kind, Some(span));
    assert!(
        lookup
            .fields
            .iter()
            .any(|field| field.name == "patient_id" && field.required && field.ty == FieldType::String)
    );
    assert!(matches!(
        binding(&model, "patient_step", "patient_id").value,
        Value::Input {
            ty: FieldType::String,
            ..
        }
    ));
    assert!(matches!(binding(&model, "patient_step", "metadata").value, Value::Object(_)));
    assert!(matches!(binding(&model, "patient_step", "note").value, Value::Str(_)));
    let ElementId::Edge(delivery) = model.names["patient_delivery"] else {
        panic!()
    };
    let input = model.edges[delivery.0].wire.as_ref().unwrap().take;
    assert_eq!(model.bindings[input.0].owner, model.names["patient_step"]);
    assert_eq!(model.bindings[input.0].path, ["patient_id"]);
    assert!(
        model
            .kinds
            .iter()
            .any(|kind| kind.name == "patient_data" && kind.def.data().is_some())
    );
    assert!(model.joins.iter().any(|join| join.kind == "patient_join"));
}

#[test]
fn resolves_forward_kind_bases_and_validates_specialization() {
    let model = compiled(
        r#"+(child:vertex {value: {required: true}})-|:extends|->(base);
        +(base:vertex{name: {type: "string", default: "example"}} {value: {type: "number"}});
        (a:child {value: 2});"#,
    );
    assert_eq!(model.kinds[0].base_kind, Some(model.kind_names["base"]));
    assert!(
        bts_lang::semantics::compile_module("+(only:vertex);", true)
            .unwrap()
            .kinds
            .len()
            == 1
    );
    for source in [
        "+(a:vertex)-|:extends|->(b); +(b:vertex)-|:extends|->(a);",
        "+(a:vertex)-|:extends|->(missing);",
        "+(a:vertex); +(a:vertex);",
        "+(vertex:vertex);",
        "+(self:vertex);",
        "+(a:vertex)-|:extends|->(data);",
        "+(a:edge)-|:extends|->(vertex);",
        "+(base:vertex); (:base)-|:base|->(:vertex);",
        "+(base:vertex {v: {type: \"string\", required: true}}); +(child:vertex {v: {required: false}})-|:extends|->(base);",
        "+(base:vertex {v: {type: \"string\"}}); +(child:vertex {v: {type: \"number\"}})-|:extends|->(base);",
        "+(base:vertex {v: {type: \"any\", default: \"text\"}}); +(child:vertex {v: {type: \"number\"}})-|:extends|->(base);",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
}

#[test]
fn keeps_properties_strict_and_fields_open_with_typed_defaults() {
    let schema = r#"+(record:vertex{open: true, name: {type: "string", required: true}, enabled: {type: "boolean", default: true}} {value: {type: "number", required: true}, fallback: {type: "object", default: {}}});"#;
    compiled(&format!(
        "{schema} (a:record{{name: \"a\"}} {{value: 2, arbitrary: [1, 2]}});"
    ));
    for instance in [
        "(a:record {value: 2});",
        "(a:record{name: 2} {value: 2});",
        "(a:record{name: \"a\", typo: true} {value: 2});",
        "(a:record{name: \"a\"});",
        "(a:record{name: \"a\"} {value: \"wrong\"});",
        "(a:record{name: \"a\"} {value: choice(\"wrong\")});",
    ] {
        assert!(compile(&format!("{schema} {instance}")).is_err(), "{instance}");
    }
    for schema in [
        "+(bad:vertex{v: {type: \"imaginary\"}});",
        "+(bad:vertex{v: {type: \"number\", default: \"wrong\"}});",
        "+(bad:vertex {v: {default: range(1, 2)}});",
        "+(bad:vertex {props: {}});",
        "+(bad:vertex {v: {typo: true}});",
    ] {
        assert!(compile(schema).is_err(), "{schema}");
    }
}

#[test]
fn feeds_references_input_destinations_without_reading_them() {
    let schema = "+(receiver:vertex {id: {type: \"string\", required: true}, upper: {type: \"string\"}});";
    let model = compiled(&format!(
        "{schema} (a:vertex {{id: ~|:data {{\"p-1\"}}|~>}}) -|:control|->(b:receiver {{id: <~, upper: upper(self.id)}});"
    ));
    assert!(matches!(binding(&model, "b", "upper").value, Value::Func { .. }));
    for path in [
        "(a:vertex)-|:data{value: 1, into: target.id}|->(b:receiver {id: <~});",
        "(a:vertex)-|:data{value: \"p-1\", into: target.id}|->(b:receiver {id: \"fixed\"});",
        "(a:vertex)-|:data{value: \"p-1\", into: target.missing}|->(b:receiver {id: <~});",
        "(a:vertex {id: <~}) -|:data{value: \"p-1\", into: source.id}|->(b:receiver {id: <~});",
        "(a:vertex)-|:data{into: target.id}|->(b:receiver {id: <~});",
        "(a:vertex)-|:data{value: \"p-1\", into: \"id\"}|->(b:receiver {id: <~});",
        "(b:receiver {id: <~, wrong: self.id + 1});",
        "(a:vertex{config: <~});",
        "(a:vertex {nested: {input: <~}});",
    ] {
        assert!(compile(&format!("{schema} {path}")).is_err(), "{path}");
    }
    assert!(bts_lang::syntax::parse_expression("<~").is_err());
}

#[test]
fn each_wire_connects_one_pair_of_ports() {
    let source = r#"
(a:vertex {id: ~|:data {7}|~>, total: ~|:data {42}|~>})
    -|:control, handoff:data|->(b:vertex {total: <~, id: <~|inputs: [{from: (a).id, wire: |handoff|}]|~});
(refs:vars {wire: |handoff|});
"#;
    let model = compiled(source);
    let wires: Vec<_> = model
        .edges
        .iter()
        .filter_map(|edge| Some((edge.name.as_deref(), edge.wire.as_ref()?)))
        .collect();
    assert_eq!(wires.len(), 2);
    for (name, wire) in wires {
        let field = if name == Some("handoff") { "id" } else { "total" };
        assert_eq!(model.bindings[wire.give.0].path, [field]);
        assert_eq!(model.bindings[wire.take.0].path, [field]);
    }
    assert!(compile(&source.replace("<~|inputs: [{from: (a).id, wire: |handoff|}]|~", "<~")).is_err());
    let single = compiled("(a:vertex {id: ~|:data {1}|~>}) -|:control, handoff:data|->(b:vertex {id: <~});");
    assert_eq!(single.edges.len(), 2);
    assert!(single.edges[1].wire.is_some());
}

#[test]
fn specialized_primitives_keep_their_builtin_validation() {
    for source in [
        "+(choice:split)-|:extends|->(exclusive); (:vertex)=|:choice|=>[-|:control|->(:vertex), -|:control|->(:vertex)];",
        "+(all:split)-|:extends|->(parallel); (:vertex)=|:all|=>[-|:control{guard: true}|->(:vertex)];",
        "+(some:join)-|:extends|->(partial); (:vertex)-|e:link|->(:vertex); [|e|]=|:some{count: 2}|=>(:vertex);",
        "+(values:vertex)-|:extends|->(vars); (:values{evaluate: \"sometimes\"});",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
    compiled("+(joined:join)-|:extends|->(synchronize); (:vertex)-|e:link|->(:vertex); [|e|]=|:joined|=>(:vertex);");
}

#[test]
fn rejects_invalid_kind_placements_and_handles_truncated_declarations() {
    let sources = [
        "+(span:vertex {input: {type: \"string\"}});",
        "+(payload:edge{label: {type: \"string\"}})-|:extends|->(data);",
        "+(dispatch:split)-|:extends|->(parallel);",
        "+(joined:join)-|:extends|->(synchronize);",
        "(a:vertex {id: <~});",
    ];
    for source in sources {
        for end in source.char_indices().map(|(index, _)| index) {
            let prefix = &source[..end];
            assert!(std::panic::catch_unwind(|| parse(prefix)).is_ok(), "{prefix}");
        }
    }
    for source in [
        "(a:vertex {kind: +(span:vertex)});",
        "+(span:vertex); (a:span{name: <~});",
        "+(span:vertex {input: {default: <~}});",
        "+(span: :vertex {});",
        "+(span:vertex {extra: 1});",
        "+(span:vertex); (a:span {values: [<~]});",
        "+(span:vertex); (a:span {input: <~ + 1});",
        ">>|:synchronize |e||->(a);",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
}

#[test]
fn upstream_requirements_suppress_defaults_and_allow_alternative_suppliers() {
    let model = compiled(
        r#"+(receiver:vertex{open: true} {id: {type: "string", default: "fallback"}});
        (b:receiver {id: <~, text: "Patient ${self.id}"});
        (a:vertex {id: ~|:data {"first"}|~>})-|:control|->(b);
        (c:vertex {id: ~|:data {"second"}|~>})-|:control|->(b);
        (d:receiver);"#,
    );
    assert!(matches!(&binding(&model, "d", "id").value, Value::Str(value) if value == "fallback"));
    assert!(matches!(binding(&model, "b", "id").value, Value::Input { .. }));
    let destinations: Vec<_> = model
        .edges
        .iter()
        .filter_map(|edge| edge.wire.as_ref().map(|wire| wire.take))
        .collect();
    assert_eq!(destinations.len(), 2);
    assert_eq!(destinations[0], destinations[1]);
    assert!(matches!(binding(&model, "b", "text").value, Value::Template(_)));
}

#[test]
fn preserves_schema_types_through_context_and_aliases() {
    let schema = r#"+(record:vertex{open: true, label: {type: "string"}} {id: {type: "string"}})-|:requires{label: {}, id: {}, flag: {}}|->(context);"#;
    let model = compiled(&format!(
        r#"{schema} (a:record{{label: context.label}} {{id: context.id, alias: self.id, text: "${{self.alias}} ${{self.props.label}}"}});"#
    ));
    assert_eq!(binding(&model, "a", "id").ty, bts_lang::FieldType::String);
    assert!(matches!(binding(&model, "a", "id").value, Value::Context { .. }));
    for expression in ["self.id + 1", "self.alias + 1", "self.props.label + 1"] {
        let source =
            format!("{schema} (a:record{{label: context.label}} {{id: context.id, alias: self.id, bad: {expression}}});");
        let errors = compile(&source).unwrap_err();
        assert!(
            errors.iter().any(|error| error.what.contains("number operands")),
            "{errors:?}"
        );
    }
    let source = format!(
        r#"{schema} +(receiver:vertex {{id: {{type: "number"}}}});
        (a:record {{id: ~|:data {{context.id}}|~>}}) -|:control|->(b:receiver {{id: <~}});"#
    );
    assert!(
        compile(&source)
            .unwrap_err()
            .iter()
            .any(|error| error.what.contains("number operands"))
    );
}

#[test]
fn checks_every_possible_conditional_type() {
    let schema = r#"+(record:vertex {id: {type: "string"}})-|:requires{flag: {}, value: {}, other: {}, id: {}}|->(context);"#;
    for value in [
        "context.flag ? \"yes\" : 42",
        "context.flag ? 42 : \"yes\"",
        "context.flag ? context.value : 42",
        "context.flag ? \"yes\" : context.other ? \"no\" : 42",
    ] {
        let errors = compile(&format!("{schema} (a:record {{id: {value}}});")).unwrap_err();
        assert!(
            errors.iter().any(|error| error.what.contains("string operands")),
            "{errors:?}"
        );
    }
    for guard in ["context.flag ? true : 1", "source.guard"] {
        let source = format!(
            "(a:supplied {{guard: context.flag ? true : 1}}) =|:inclusive|=>[-|:control{{guard: {guard}}}|->(b:vertex)]; {SUPPLIED}"
        );
        assert!(
            compile(&source)
                .unwrap_err()
                .iter()
                .any(|error| error.what.contains("boolean operands"))
        );
    }
    compiled(&format!("{schema} (a:record {{id: context.flag ? \"yes\" : context.id}});"));
    compiled(&format!("{schema} (a:record {{id: true ? \"yes\" : 42}});"));
}

#[test]
fn requires_identifier_kind_names_for_every_construct() {
    for construct in ["vertex", "edge", "split", "join", "schema -|:on|->(vertex)"] {
        let (construct, relationship) = construct.split_once(' ').unwrap_or((construct, ""));
        compiled(&format!("+(patient_kind:{construct}){relationship};"));
        for name in ["\"patient span\"", "\"patient_kind\""] {
            let errors = parse(&format!("+({name}:{construct}){relationship};")).unwrap_err();
            assert!(errors.iter().all(|error| error.when == DiagPhase::Parsing));
        }
    }
    for source in [
        "+(span);",
        "+(:vertex);",
        "+[|e|]=|:synchronize|=>(a:vertex);",
        "+-|a:link]-;",
        "+(a::vertex {});",
    ] {
        let errors = parse(source).unwrap_err();
        assert!(errors.iter().all(|error| error.when == DiagPhase::Parsing), "{source}");
    }
}

#[test]
fn undirected_edges_match_in_reverse_without_changing_endpoint_identity() {
    use bts_lang::{Direction, ElementId};
    let source = r#"
        (a:vertex {value: 2}); (b:vertex {value: 3});
        (a)-|ab:summed{sum: left.value + right.value}|-(b);
        +(summed:edge{sum: {type: "number"}})-|:extends|->(link);
        (refs:vertex {edge: /:all (b)-|matched:summed|-(a)/.|matched|, l: |ab|.left, r: |ab|.right});
    "#;
    let ast = parse(source).unwrap();
    assert_eq!(edge(&ast.paths[2].steps[0]).direction, Direction::Undirected);
    let model = compiled(source);
    assert_eq!(model.edges[0].direction, Direction::Undirected);
    let Value::GraphRef { ref_id, .. } = binding(&model, "refs", "edge").value else {
        panic!()
    };
    assert_eq!(model.refs[ref_id.0].target, model.names["ab"]);
    for (field, endpoint) in [("l", "a"), ("r", "b")] {
        let Value::GraphRef { ref_id, .. } = binding(&model, "refs", field).value else {
            panic!()
        };
        assert_eq!(model.refs[ref_id.0].target, model.names[endpoint]);
    }
    assert_eq!(model.names["ab"], ElementId::Edge(bts_lang::EdgeId(0)));
    for wrong in ["[ab].source", "[ab].target"] {
        assert!(compile(&format!("{source} (bad:vertex {{value: {wrong}}});")).is_err());
    }
    assert!(
        compile(&format!(
            "{source} (bad:vertex {{value: /:all (a)-|matched:link|->(b)/.|matched|}});"
        ))
        .is_err()
    );
    compiled("(a:vertex)-|:link|-(a); (a)-|:link|->(a);");
    assert!(parse("(a:vertex)-|:link]~(a);").is_err());
    assert!(compile("(a:vertex)-|:link{value: source} |-(b:vertex);").is_err());
    assert!(compile("(a:vertex)-|:link{value: left} |->(b:vertex);").is_err());
}

#[test]
fn inherits_and_narrows_edge_direction_allowances() {
    use bts_lang::Directions;
    let model = compiled(
        r#"
        +(friendship:edge{direction: "undirected"})-|:extends|->(link);
        +(close_friend:edge)-|:extends|->(friendship);
        (a:vertex)-|:close_friend|-(b:vertex);
        (a)-|:link|-(b); (a)-|:link|->(b);
    "#,
    );
    assert_eq!(
        model.kinds[model.kind_names["close_friend"].0].direction,
        Some(Directions::Undirected)
    );
    for source in [
        "+(bad:edge{direction: \"either\"})-|:extends|->(control);",
        "+(base:edge{direction: \"undirected\"})-|:extends|->(link); +(bad:edge{direction: \"directed\"})-|:extends|->(base);",
        "+(bad:vertex{direction: \"either\"});",
        "+(bad:edge{direction: \"sideways\"})-|:extends|->(link);",
        "(a:vertex)-|:control|-(b:vertex);",
        "(a:vertex)-|:data|-(b:vertex);",
        "+(friendship:edge{direction: \"undirected\"})-|:extends|->(link); (a:vertex)-|:friendship|->(a);",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
    compiled("(a:vertex) =|:parallel|=>[-|ab:link|-(b:vertex)] ->(b)-|:control|->(c:vertex);");
    compiled("(a:vertex) =|:parallel|=>[-|ab:link|-(b:vertex)] [|ab|]=|:synchronize|=>(c:vertex);");
}

#[test]
fn validates_explicit_subgraph_membership_and_preserves_runtime_obligations() {
    use bts_lang::ValidationStage;
    let definitions = "(a:vertex)-|ab:link|->(b:vertex); (c:vertex);";
    for contents in [
        " (a), |ab|",
        " (a), (b), (a), |ab|",
        " (a), (b), |ab|, |ab|",
        " (ab)",
        " |a|",
        " (missing)",
        " (a:vertex)",
        " (a) (b)",
        " (a); (b)",
        "{nodes: [(a)], edges: []}",
        "{connected: \"maybe\"} (a)",
        "{incoming: {max: 1}} (a)",
        "{outgoing: {min: 0}} (a)",
        "{indegree: {max: -1}} (a)",
        "{degree: {min: 2, max: 1}} (a)",
        "{outdegree: {limit: 1}} (a)",
        "{validate: \"later\"} (a)",
        "{self_loops: 1} (a)",
        "{max_parallel: 1.5} (a)",
        "{unknown: true} (a)",
    ] {
        let source = format!("{definitions} (g:subgraph{contents});");
        assert!(compile(&source).is_err(), "{source}");
    }
    for (stage, valid) in [("definition", false), ("both", false), ("materialized", true)] {
        let source = format!("{definitions} (g:subgraph{{connected: \"weak\", validate: \"{stage}\"}} (a), |ab|, (b), (c),);");
        let result = compile(&source);
        assert_eq!(result.is_ok(), valid, "{result:?}");
        if let Ok(model) = result {
            assert_eq!(model.subgraphs[0].validate, ValidationStage::Materialized);
        }
    }
    let model = compiled(&format!("(g:subgraph (a), (b), (c), |ab|); {definitions}"));
    let old = compile("(g:network{nodes: [], edges: []});").unwrap_err();
    assert!(old.iter().any(|error| error.what.contains("use subgraph")));
    assert_eq!(model.subgraphs[0].vertices.len(), 3);
    assert_eq!(model.subgraphs[0].edges.len(), 1);
}

#[test]
fn checks_subgraph_cycles_connectivity_and_multigraph_counts() {
    for (edges, rule, valid) in [
        (
            "(a)-|ab:link|->(b); (b)-|bc:link|->(c);",
            "acyclic: \"directed\", connected: \"weak\", indegree: {max: 1}",
            true,
        ),
        ("(a)-|ab:link|->(b); (b)-|bc:link|->(c);", "connected: \"strong\"", false),
        (
            "(a)-|ab:link|-(b); (b)-|bc:link|-(c);",
            "acyclic: \"underlying\", connected: \"strong\", degree: {min: 1, max: 2}",
            true,
        ),
        ("(a)-|ab:link|-(b); (b)-|bc:link|-(c);", "acyclic: \"directed\"", false),
        ("(a)-|ab:link|->(b); (b)-|bc:link|->(a);", "acyclic: \"directed\"", false),
        ("(a)-|ab:link|->(b); (a)-|bc:link|->(b);", "acyclic: \"directed\"", true),
        ("(a)-|ab:link|->(b); (a)-|bc:link|->(b);", "acyclic: \"underlying\"", false),
        ("(a)-|ab:link|-(b); (b)-|bc:link|-(a);", "max_parallel: 1", false),
        ("(a)-|ab:link|->(b); (b)-|bc:link|->(a);", "max_parallel: 1", true),
        ("(a)-|ab:link|->(b); (a)-|bc:link|-(b);", "max_parallel: 1", true),
        ("(a)-|ab:link|->(c); (b)-|bc:link|->(c);", "indegree: {max: 1}", false),
        ("(a)-|ab:link|->(b); (a)-|bc:link|->(c);", "outdegree: {max: 1}", false),
        ("(a)-|ab:link|-(a); (b)-|bc:link|-(c);", "self_loops: false", false),
        ("(a)-|ab:link|-(a); (b)-|bc:link|-(c);", "degree: {max: 1}", false),
        ("(a)-|ab:link|-(a); (b)-|bc:link|-(c);", "degree: {max: 2}", true),
        (
            "(a)-|ab:link|->(a); (b)-|bc:link|->(c);",
            "indegree: {max: 1}, outdegree: {max: 1}",
            true,
        ),
    ] {
        let source = format!("(a:vertex); (b:vertex); (c:vertex); {edges} (g:subgraph{{{rule}}} (a), (b), (c), |ab|, |bc|);");
        assert_eq!(compile(&source).is_ok(), valid, "{source}");
    }
    for connected in ["weak", "strong"] {
        assert!(compile(&format!("(g:subgraph{{connected: \"{connected}\"}});")).is_err());
        compiled(&format!("(a:vertex); (g:subgraph{{connected: \"{connected}\"}} (a));"));
    }
    compiled("(a:vertex)-|ab:contains|->(b:vertex)-|:control|->(a); (g:subgraph{acyclic: \"directed\"} (a), (b), |ab|);");
}

#[test]
fn relation_incidence_roles_preserve_hyperedge_identity() {
    compiled(
        r#"
        +(conversion:vertex{label: {type: "string"}})-|:extends|->(hyperedge);
        +(participant:edge)-|:extends|->(incidence);
        (r:conversion{label: "convert", inputs: {min: 2}, outputs: {min: 1}, participants: {max: 3}});
        (a:vertex)-|:participant{role: "input"}|-(r);
        (r)-|:participant{role: "input"}|-(b:vertex);
        (r)-|:participant{role: "output"}|-(c:vertex);
    "#,
    );
    compiled("(r:hyperedge); (r)-|:incidence|-(a:vertex); (s:hyperedge); (s)-|:incidence|-(a);");
    for source in [
        "(a:vertex)-|:incidence|-(b:vertex);",
        "(a:hyperedge)-|:incidence|-(b:hyperedge);",
        "(r:hyperedge)-|:incidence|->(a:vertex);",
        "(r:hyperedge)-|:incidence{role: \"input\"}|-(a:vertex);",
        "(r:hyperedge)-|:incidence{role: \"bad\"}|-(a:vertex);",
        "(r:hyperedge)-|:incidence|-(a:vertex); (r)-|:incidence|-(a);",
        "(r:hyperedge{participants: {min: 1}});",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
    compiled("(r:hyperedge{unique: false})-|:incidence|-(a:vertex); (r)-|:incidence|-(a);");
}

#[test]
fn weighted_each_and_reduce_validate_configuration_without_executing() {
    for (props, weights, valid) in [
        ("", "3", true),
        ("count: 1", "3", false),
        ("count: 2", "3", false),
        ("", "-1", false),
        ("", "0", true),
        ("", "\"heavy\"", false),
        ("", "context.weight", true),
    ] {
        let source = format!(
            "(a:supplied) =|:exclusive{{{props}}}|=>[-|:control{{weight: {weights}}}|->(b:vertex), -|:control{{weight: 1}}|->(c:vertex)]; {SUPPLIED}"
        );
        assert_eq!(compile(&source).is_ok(), valid, "{source}");
    }
    compiled("(a:vertex) =|:exclusive|=>[-|:link{weight: 2}, :link{weight: 2}|-(b:vertex)];");
    compiled("(a:vertex) =|:exclusive|=>[-|:control{weight: 0, guard: false}|->(b:vertex)];");
    compiled(&format!(
        "(a:supplied) =|:each{{items: context.items, concurrency: context.limit}}|=>[-|:control|->(b:vertex)]; {SUPPLIED}"
    ));
    assert!(compile("(a:vertex) =|:exclusive|=>[-|:control{weight: 1}|->(b:vertex), -|:control|->(c:vertex)];").is_err());
    assert!(
        compile("(a:vertex) =|:weighted|=>[-|:control|->(b:vertex)];")
            .unwrap_err()
            .iter()
            .any(|d| d.what.contains("exclusive split with branch weights"))
    );
    assert!(compile("(a:vertex) =|:exclusive|=>[-|:link{weight: 1}, :link{weight: 2}|-(b:vertex)];").is_err());
    for props in ["", "{items: 1}", "{items: [], concurrency: 0}"] {
        assert!(compile(&format!("(a:vertex) =|:each{props}|=>[-|:control|->(b:vertex)];")).is_err());
    }
    let source = &[
        r#"
        +(batch:split)-|:extends|->(each); +(sum:join)-|:extends|->(reduce);
        (a:supplied) =|work:batch{items: context.records}|=>[-|done:control|->(b:vertex {item: context.item, index: context.index})]
            [|done|]=|:sum{observe: "result", initial: 0, combine: context.accumulator + context.arrival.value, on_failure: "skip"}|=>(c:vertex);
    "#,
        SUPPLIED,
    ]
    .concat();
    let model = compiled(source);
    assert_eq!(model.vertices.len(), 3);
    assert_eq!(model.splits[0].kind, "batch");
    assert_eq!(model.joins[0].kind, "sum");
    for props in [
        "initial: 0",
        "combine: context.value",
        "initial: 0, combine: 1, observe: \"node\"",
        "initial: 0, combine: 1, on_failure: \"ignore\"",
        "initial: 0, combine: 1, order: \"random\"",
    ] {
        let source = format!("(a:vertex)-|ab:control|->(b:vertex); [|ab|]=|:reduce{{{props}}}|=>(c:vertex);");
        assert!(compile(&source).is_err(), "{source}");
    }
}

#[test]
fn fixture_covers_subgraphs_hyperedges_and_runtime_kind_contracts() {
    let model = compile_fixture();
    assert_eq!(model.subgraphs.len(), 4);
    assert!(
        model
            .subgraphs
            .iter()
            .any(|g| g.partition == ["partition_place", "partition_action"])
    );
    assert_eq!(model.subgraphs[0].acyclic, bts_lang::Acyclic::Underlying);
    assert_eq!(model.subgraphs[1].validate, bts_lang::ValidationStage::Materialized);
    assert!(
        model
            .edges
            .iter()
            .any(|edge| edge.direction == bts_lang::Direction::Undirected)
    );
    for kind in ["exclusive", "each"] {
        assert!(model.splits.iter().any(|split| split.kind == kind));
    }
    assert!(model.joins.iter().any(|join| join.kind == "reduce"));
    assert_eq!(model.edges.iter().filter(|edge| edge.kind == "incidence").count(), 3);
}

#[test]
fn provider_definitions_extend_and_preserve_source_identity() {
    let model = compile_fixture();
    assert_eq!(model.sources, ["compilation.bt", "braintrust.bt"]);
    let span = &model.kinds[model.kind_names["span"].0];
    let tool = &model.kinds[model.kind_names["tool_span"].0];
    let local = &model.kinds[model.kind_names["patient_lookup"].0];
    assert_eq!(tool.base_kind, Some(model.kind_names["span"]));
    assert_eq!(local.base_kind, Some(model.kind_names["tool_span"]));
    assert_eq!(span.range.source, 1);
    assert_eq!(tool.range.source, 1);
    assert_eq!(local.range.source, 0);
    assert!(PROVIDER_SOURCE[span.range.start..span.range.end].starts_with("+(span:vertex"));
    assert!(COMPILATION_SOURCE[local.range.start..local.range.end].starts_with("+(patient_lookup:vertex"));
    let metadata = local.fields.iter().find(|field| field.name == "metadata").unwrap();
    assert_eq!(metadata.range.source, 1);
}

#[test]
fn supplied_kinds_cover_every_construct_and_cross_source_forward_inheritance() {
    let definitions = [
        Source {
            name: "derived.bt",
            text: "+(tool_span:vertex)-|:extends|->(span); +(delivery:edge)-|:extends|->(data); +(dispatch:split)-|:extends|->(parallel); +(gather:join)-|:extends|->(synchronize);",
        },
        Source {
            name: "base.bt",
            text: "+(span:vertex {id: {type: \"string\"}});",
        },
    ];
    let source = Source {
        name: "user.bt",
        text: r#"
        +(special:vertex)-|:extends|->(tool_span);
        (a:special {id: ~|:delivery {"p-1"}|~>})
            =|branches:dispatch|=>[
                -|one:delivery|->(b:tool_span {id: <~|(a).id|~}),
                -|two:control|->(c:span)
            ]
                [|one|, |two|]=|:gather|=>(d:span);
    "#,
    };
    let model = compile_with_definitions(source, &definitions).unwrap();
    assert!(model.kind_of(model.names["a"]).derives(kinds::Vertex));
    assert!(model.kind_of(model.names["one"]).data().is_some());
    assert!(model.kind_of(model.names["two"]).control().is_some());
    assert!(model.kind_of(model.names["branches"]).derives(kinds::Parallel));
    assert!(
        model
            .kind_of(bts_lang::ElementId::Join(bts_lang::JoinId(0)))
            .derives(kinds::Synchronize)
    );
    assert_eq!(model.kinds[model.kind_names["span"].0].range.source, 2);
}

#[test]
fn provider_conflicts_and_inheritance_errors_use_the_existing_rules() {
    for (user, first, second, message, source_index) in [
        ("+(span:vertex);", "+(span:vertex);", "", "duplicate kind", 0),
        ("(a:vertex);", "+(span:vertex);", "+(span:vertex);", "duplicate kind", 2),
        ("(a:vertex);", "+(vertex:vertex);", "", "reserved", 1),
        ("(a:vertex);", "+(span:vertex)-|:extends|->(missing);", "", "unknown base", 1),
        (
            "(a:vertex);",
            "+(span:vertex)-|:extends|->(tool_span);",
            "+(tool_span:vertex)-|:extends|->(span);",
            "circular",
            1,
        ),
        (
            "(a:vertex);",
            "+(span:vertex)-|:extends|->(delivery);",
            "+(delivery:edge)-|:extends|->(link);",
            "crosses",
            1,
        ),
        (
            "+(local:vertex{name: {required: false}})-|:extends|->(span);",
            "+(span:vertex{name: {type: \"string\", required: true}});",
            "",
            "required",
            0,
        ),
    ] {
        let errors = compile_with_definitions(
            Source {
                name: "user.bt",
                text: user,
            },
            &[
                Source {
                    name: "first.bt",
                    text: first,
                },
                Source {
                    name: "second.bt",
                    text: second,
                },
            ],
        )
        .unwrap_err();
        assert!(errors[0].what.contains(message), "{errors:?}");
        assert_eq!(errors[0].r#where.source, source_index, "{errors:?}");
    }
}

#[test]
fn supplied_sources_report_local_ranges_in_every_phase() {
    for (text, phase) in [
        ("# é\n`", DiagPhase::Lexing),
        ("# é\n+(span:vertex {", DiagPhase::Parsing),
        ("# é\n+(span:vertex {id: {type: \"unknown\"}});", DiagPhase::Validation),
        ("# é\n(a:vertex);", DiagPhase::Validation),
    ] {
        let error = compile_with_definitions(
            Source {
                name: "user.bt",
                text: "(a:vertex);",
            },
            &[Source {
                name: "provider.bt",
                text,
            }],
        )
        .unwrap_err()
        .remove(0);
        assert_eq!(error.when, phase);
        assert_eq!(error.r#where.source, 1);
        assert!(error.r#where.end <= text.len());
        assert!(error.render("provider.bt", text).starts_with("provider.bt:2:"));
    }
    for text in ["(a:span);", "(a:span{name: 1});", "(a:span{name: \"ok\", extra: true});"] {
        let error = compile_with_definitions(
            Source { name: "user.bt", text },
            &[Source {
                name: "provider.bt",
                text: PROVIDER_SOURCE,
            }],
        )
        .unwrap_err()
        .remove(0);
        assert_eq!(error.r#where.source, 0);
        assert!(error.r#where.end <= text.len());
        assert_eq!(error.when, DiagPhase::Validation);
    }
}

#[test]
fn empty_user_modules_do_not_bypass_provider_validation() {
    let source = Source {
        name: "empty.bt",
        text: "# empty",
    };
    let definitions = [Source {
        name: "provider.bt",
        text: PROVIDER_SOURCE,
    }];
    assert!(compile_with_definitions(source, &definitions).is_err());
    let model = compile_module_with_definitions(source, &definitions, true).unwrap();
    assert!(model.vertices.is_empty());
    assert_eq!(model.kinds.len(), 12);
    assert!(
        compile_module_with_definitions(
            source,
            &[Source {
                name: "invalid.bt",
                text: "+(span:vertex)-|:extends|->(missing);",
            }],
            true
        )
        .is_err()
    );
    let model = compile_module_with_definitions(source, &[], true).unwrap();
    assert_eq!(model.sources, ["empty.bt"]);
    assert!(model.kinds.is_empty());
    let model = compile_with_definitions(
        Source {
            name: "user.bt",
            text: "(a:vertex);",
        },
        &[],
    )
    .unwrap();
    assert_eq!(model.sources, ["user.bt"]);
    assert_eq!(model.vertices[0].range.source, 0);
}

#[test]
fn input_roles_preserve_fallbacks_without_folding_caller_reads() {
    let model = compile_fixture();
    let binding = |field: &str| {
        model
            .bindings
            .iter()
            .find(|binding| {
                let bts_lang::ElementId::Vertex(vertex) = binding.owner else {
                    return false;
                };
                model.vertices[vertex.0].name.as_deref() == Some("caller_values") && binding.path == [field]
            })
            .unwrap()
    };
    assert!(matches!(binding("payload").value, Value::Object(_)));
    assert!(matches!(binding("observed").value, Value::BindingRef(_, _)));
    assert!(matches!(binding("selected").value, Value::Cond { .. }));

    let source = r#"
+(payload:vertex{open: true} {input: {type: "number", role: "input"}});
(a:payload {input: 1, first: a.input, second: a.input});
"#;
    let model = bts_lang::semantics::compile(source).unwrap();
    let reads: Vec<_> = model
        .bindings
        .iter()
        .filter_map(|binding| {
            if matches!(binding.path.first().map(String::as_str), Some("first" | "second"))
                && let Value::BindingRef(id, range) = binding.value
            {
                return Some((id, range));
            }
            None
        })
        .collect();
    assert_eq!(reads.len(), 2);
    assert_eq!(reads[0].0, reads[1].0);
    assert_ne!(reads[0].1, reads[1].1);
    for (_, range) in reads {
        assert_eq!(&source[range.start..range.end], "a.input");
    }

    let source = r#"
+(flags:vertex {first: {type: "boolean", role: "input"}, second: {type: "boolean", role: "input"}});
(a:flags {first: true, second: false})
    =|:exclusive|=>[
        -|:control{guard: a.first}|->(b:vertex),
        -|:control{guard: a.second}|->(c:vertex),
    ];
"#;
    assert!(compile(source).is_err(), "fallbacks cannot prove caller inputs disjoint");
}

#[test]
fn each_intervals_require_integer_endpoints() {
    for source in [
        "(a:vertex)=|:each{items: 0..-1}|=>[-|:control|->(b:vertex)];",
        "(a:supplied)=|:each{items: 0..context.count - 1}|=>[-|:control|->(b:vertex)];",
    ] {
        compiled(&[source, SUPPLIED].concat());
    }
    for source in [
        "(a:vertex)=|:repeat|=>[-|:control|->(b:vertex)];",
        "(a:vertex)=|:each{items: 0..1.5 - 1}|=>[-|:control|->(b:vertex)];",
        "(a:vertex)=|:each{items: 0..true - 1}|=>[-|:control|->(b:vertex)];",
        "(a:vertex)=|:each{items: 0..1}|=>[-|:control{guard: true}|->(b:vertex)];",
    ] {
        assert!(bts_lang::semantics::compile(source).is_err(), "{source}");
    }
}

#[test]
fn cycle_traversal_limits_belong_to_cycle_edges() {
    for limit in ["0", "3", "context.limit"] {
        compiled(&format!(
            "(a:supplied)-|:control{{max_traversals: {limit}}}|->(a); {SUPPLIED}"
        ));
    }
    for limit in ["-1", "1.5", "true", "\"three\""] {
        assert!(compile(&format!("(a:vertex)-|:control{{max_traversals: {limit}}}|->(a);")).is_err());
    }
    let model = compiled("(a:vertex)-|:control{max_traversals: 3}|->(b:vertex);");
    assert!(bts_lang::walking::unfold(&model, model.names["a"]).is_err());
}

#[test]
fn split_branches_preserve_cycle_identity_and_bundle_configuration() {
    let model = compiled(
        &[
            r#"
(a:supplied {input: ~|:data {self.output.value}|~>, output: context.decision});
(b:vertex {input: <~});
(a) =|:exclusive|=>[
    -|retry:control{guard: source.output.retry, max_traversals: 3},
      carried:data{guard: source.output.retry}|->(b),
    -|done:control{guard: !source.output.retry}|->(finish:vertex),
];
"#,
            SUPPLIED,
        ]
        .concat(),
    );
    let split = &model.splits[0];
    assert_eq!(split.branches[0].len(), 2);
    assert_eq!(
        model.edges[split.branches[0][0].0].target,
        model.edges[split.branches[0][1].0].target
    );
}

#[test]
fn reports_every_independent_mistake_at_its_own_location_without_cascades() {
    let source = r#"
(start:vertex {value: 1});
(start:vertex {value: 2});
(start)-|:control|->(a:vertex {seen: missing.value, again: self.seen});
(a)-|:control{guard: 5}|->(b:vertex);
(b)-|:control|->(nowhere)-|:control|->(c:vertex);
(c)=|:parallel|=>[-|one:control|->(d:vertex), -|two:control|->(e:vertex)]
    [|one|, |ghost|]=|:partial{count: 9}|=>(f:vertex);
"#;
    let errors = compile(source).unwrap_err();
    let reported: Vec<_> = errors
        .iter()
        .map(|error| (&source[error.r#where.start..error.r#where.end], error.what.as_str()))
        .collect();
    let expected = [
        // a duplicate name, with a note on the first declaration
        ("start", "duplicate graph name `start`"),
        ("start", "previous declaration of `start`"),
        // an unresolved endpoint, reported once for the two edges that share it
        ("nowhere", "unresolved graph name `nowhere`"),
        // a bad join input, without a partial join count error for the unresolved join
        ("ghost", "unresolved graph name `ghost`"),
        // an unresolved field reference, reported once although `again` reads the same field
        ("missing.value", "unresolved graph name `missing`"),
        // a guard with the wrong type
        ("guard: 5", "expects boolean operands"),
    ];
    assert_eq!(reported.len(), expected.len(), "{reported:#?}");
    for ((text, what), (expected_text, expected_what)) in reported.iter().zip(expected) {
        assert_eq!(*text, expected_text, "{reported:#?}");
        assert!(what.contains(expected_what), "{reported:#?}");
    }
    assert!(errors.iter().all(|error| error.when == DiagPhase::Validation));
}

#[test]
fn reports_every_broken_kind_declaration_without_checking_its_instances() {
    let source = r#"
+(orphan:vertex)-|:extends|->(nothing);
+(typo:vertex{a: {type: "strin"}, b: {required: 1}});
+(derived:vertex)-|:extends|->(orphan);
(x:derived{anything: 1});
(y:typo{anything: 1});
"#;
    let errors = compile(source).unwrap_err();
    let reported: Vec<_> = errors.iter().map(|error| error.what.as_str()).collect();
    assert_eq!(
        reported,
        [
            "unknown base kind `nothing`",
            "unknown schema value type `strin`, did you mean `string`?",
            "required must be a literal boolean",
        ]
    );
}

fn located(source: &str) -> Vec<(String, String)> {
    compile(source)
        .unwrap_err()
        .into_iter()
        .map(|diag| (diag.what, source[diag.r#where.start..diag.r#where.end].to_owned()))
        .collect()
}

#[test]
fn a_kind_has_its_traits_and_those_of_its_base() {
    use bts_lang::{Construct, FieldType};
    let model = compiled(
        r#"
        +(metered:schema{unit: {type: "string", default: "ms"}} {metrics: {type: "object"}})
            -|:on|->(vertex);
        +(audited:schema{auditor: {type: "string"}})
            -|:on|->(vertex)
            -|:on|->(edge);
        +(span:vertex {input: {type: "any"}})
            -|:has|->(metered);
        +(tool:vertex{service: {type: "string"}} {metrics: {required: true}, shown: {type: "string"}})
            -|:extends|->(span)
            -|:has|->(audited)
            -|:has|->(metered);
        +(reviewed:edge)
            -|:extends|->(link)
            -|:has|->(audited);
        (a:tool{service: "billing", auditor: "ops"} {metrics: {tokens: 3}, shown: self.props.unit})
            -|:reviewed{auditor: "ops"}|->(b:span);
        "#,
    );
    let names = |kind: &str| -> Vec<&str> {
        model.kinds[model.kind_names[kind].0]
            .schemas
            .iter()
            .map(|id| model.schemas[id.0].name.as_str())
            .collect()
    };
    assert_eq!(names("span"), ["metered"]);
    assert_eq!(names("tool"), ["metered", "audited"]);
    assert_eq!(names("reviewed"), ["audited"]);
    let audited = &model.schemas[model.schema_names["audited"].0];
    assert_eq!(audited.on, [Construct::Vertex, Construct::Edge]);
    assert!(!model.kind_names.contains_key("metered"));
    let tool = &model.kinds[model.kind_names["tool"].0];
    let metrics = tool.fields.iter().find(|field| field.name == "metrics").unwrap();
    assert_eq!(metrics.ty, FieldType::Object);
    assert!(metrics.required);
    assert!(tool.props.iter().any(|field| field.name == "unit"));
    assert!(matches!(&binding(&model, "a", "shown").value, Value::Str(unit) if unit == "ms"));
    // trait properties are strict like any declared property, and trait fields are typed
    for source in [
        "+(m:schema{unit: {type: \"string\"}})-|:on|->(vertex); +(k:vertex)-|:has|->(m); (a:k{typo: 1});",
        "+(m:schema {metrics: {type: \"object\"}})-|:on|->(vertex); +(k:vertex)-|:has|->(m); (a:k {metrics: 1});",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
}

#[test]
fn a_trait_extends_one_trait_and_narrows_where_it_applies() {
    use bts_lang::Construct;
    let model = compiled(
        r#"
        +(metered:schema{unit: {type: "string"}})
            -|:on|->(vertex)
            -|:on|->(edge);
        +(billed:schema{unit: {required: true}} {cost: {type: "number"}})
            -|:extends|->(metered)
            -|:on|->(vertex);
        +(timed:schema)-|:extends|->(metered);
        +(base:vertex)-|:has|->(metered);
        +(priced:vertex)
            -|:extends|->(base)
            -|:has|->(billed);
        (a:priced{unit: "usd"} {cost: 2});
        "#,
    );
    let billed = &model.schemas[model.schema_names["billed"].0];
    assert_eq!(billed.base, Some(model.schema_names["metered"]));
    assert_eq!(billed.on, [Construct::Vertex]);
    assert_eq!(
        model.schemas[model.schema_names["timed"].0].on,
        [Construct::Vertex, Construct::Edge]
    );
    let priced = &model.kinds[model.kind_names["priced"].0];
    assert_eq!(priced.schemas, [model.schema_names["metered"], model.schema_names["billed"]]);
    assert!(priced.props.iter().any(|field| field.name == "unit" && field.required));
    assert_eq!(priced.props.iter().filter(|field| field.name == "unit").count(), 1);
    for (source, message, at) in [
        (
            "+(m:schema)-|:on|->(vertex); +(b:schema)\n -|:extends|->(m)\n -|:on|->(split);",
            "schema `m` is not on split",
            "-|:on|->(split)",
        ),
        (
            "+(m:schema)-|:on|->(vertex); +(b:schema)\n -|:on|->(vertex)\n -|:has|->(m);",
            "cannot have schemas",
            "-|:has|->(m)",
        ),
        (
            "+(k:vertex); +(b:schema)-|:extends|->(k);",
            "can only extend a schema",
            "-|:extends|->(k)",
        ),
        (
            "+(b:schema)-|:extends|->(missing);",
            "unknown schema `missing`",
            "-|:extends|->(missing)",
        ),
        (
            "+(a:schema)-|:extends|->(b); +(b:schema)-|:extends|->(a);",
            "circular schema extension",
            "+(a:schema)-|:extends|->(b);",
        ),
        (
            "+(m:schema)-|:on|->(vertex); +(n:schema)-|:on|->(vertex); +(b:schema)\n -|:extends|->(m)\n -|:extends|->(n);",
            "at most one schema",
            "-|:extends|->(n)",
        ),
        (
            "+(m:schema{unit: {type: \"string\"}});",
            "at least one `on`",
            "+(m:schema{unit: {type: \"string\"}});",
        ),
        ("+(m:schema)-|:on|->(span);", "`on` targets a construct", "-|:on|->(span)"),
        (
            "+(m:schema {metrics: {type: \"object\"}})\n -|:on|->(vertex)\n -|:on|->(edge);",
            "only vertices have content fields",
            "+(m:schema {metrics: {type: \"object\"}})\n -|:on|->(vertex)\n -|:on|->(edge);",
        ),
        ("+(m:schema)-|:on|->(vertex); (a:m);", "`m` is a schema, not a kind", "m"),
        (
            "+(m:schema)-|:on|->(vertex); +(m:vertex);",
            "duplicate kind or schema name",
            "m",
        ),
        ("+(schema:vertex);", "reserved", "schema"),
    ] {
        let errors = located(source);
        assert!(
            errors.iter().any(|(what, text)| what.contains(message) && text == at),
            "{source}\n{errors:#?}"
        );
    }
}

#[test]
fn locates_definition_relationship_errors() {
    let traits =
        "+(m:schema {metrics: {type: \"object\"}})-|:on|->(vertex); +(n:schema {metrics: {type: \"object\"}})-|:on|->(vertex);";
    for (source, message, at) in [
        ("+(k:vertex)-|:extends|->(missing);".to_owned(), "unknown base kind `missing`", "-|:extends|->(missing)"),
        ("+(k:vertex)-|:has|->(missing);".to_owned(), "unknown schema `missing`", "-|:has|->(missing)"),
        ("+(b:vertex); +(k:vertex)-|:has|->(b);".to_owned(), "`b` is a kind, not a schema", "-|:has|->(b)"),
        ("+(k:vertex)-|:has|->(vars);".to_owned(), "`vars` is a kind, not a schema", "-|:has|->(vars)"),
        (
            "+(a:vertex); +(b:vertex); +(k:vertex)\n -|:extends|->(a)\n -|:extends|->(b);".to_owned(),
            "a kind extends one base",
            "-|:extends|->(b)",
        ),
        ("+(k:vertex)-|:extends|->(data);".to_owned(), "crosses graph construct categories", "-|:extends|->(data)"),
        (
            "+(e:edge); +(k:vertex)-|:extends|->(e);".to_owned(),
            "crosses graph construct categories",
            "-|:extends|->(e)",
        ),
        (
            format!("{traits} +(k:vertex)\n -|:has|->(m)\n -|:has|->(n);"),
            "field `metrics` is declared by both schema `m` and schema `n`",
            "-|:has|->(n)",
        ),
        (
            "+(m:schema {input: {type: \"any\"}})-|:on|->(vertex); +(b:vertex {input: {type: \"any\"}}); +(k:vertex)\n -|:extends|->(b)\n -|:has|->(m);"
                .to_owned(),
            "schema `m` declares field `input`, which `k` already has from its base",
            "-|:has|->(m)",
        ),
        (
            "+(m:schema{guard: {type: \"boolean\"}})-|:on|->(edge); +(k:edge)-|:has|->(m);".to_owned(),
            "schema `m` declares property `guard`",
            "-|:has|->(m)",
        ),
        (
            "+(m:schema)-|:on|->(vertex); +(k:edge)-|:has|->(m);".to_owned(),
            "schema `m` is not on edge",
            "-|:has|->(m)",
        ),
        (
            "+(a:vertex)-|:extends|->(b); +(b:vertex)-|:extends|->(a);".to_owned(),
            "circular kind extension",
            "+(a:vertex)-|:extends|->(b);",
        ),
        ("+(m:schema)-|:on|->(vertex); +(k:vertex)-|:extends|->(m);".to_owned(), "a kind cannot extend a schema", "-|:extends|->(m)"),
        ("+(k:vertex)-|:on|->(vertex);".to_owned(), "`on` belongs to a schema definition", "-|:on|->(vertex)"),
        ("+(tool:span);".to_owned(), "a definition header names its construct", "tool:span"),
        ("+(k:vertex)-|:calls|->(vertex);".to_owned(), "unknown relationship `calls`", ":calls"),
        ("+(b:vertex); +(k:vertex)-|:extends, :has|->(b);".to_owned(), "states one relationship", "-|:extends, :has|->(b)"),
        ("+(k:vertex)-|:extends|->(b:vertex);".to_owned(), "references a definition by name", "-|:extends|->(b:vertex)"),
        ("+(b:vertex); +(k:vertex)-|e:extends|->(b);".to_owned(), "no name and no properties", "e:extends"),
        ("+(b:vertex); +(k:vertex)-|:extends|-(b);".to_owned(), "is written -|:kind|->", "-|:extends|-(b)"),
        (
            "+(m:schema)-|:on|->(vertex); +(b:vertex); +(k:vertex)-|:extends|->(b)-|:has|->(m);".to_owned(),
            "starts at the definition header",
            "-|:has|->(m)",
        ),
        (
            "+(m:schema)-|:on|->(vertex); +(b:vertex); +(k:vertex)-|:extends|->(b)\n -|:has|->(m);".to_owned(),
            "starts at the definition header",
            "-|:has|->(m)",
        ),
        (
            "+(k:vertex)=|:parallel|=>[-|:control|->(:vertex)];".to_owned(),
            "relationship edges only",
            "=|:parallel|=>[-|:control|->(:vertex)]",
        ),
        ("+(k:split {label: {type: \"string\"}});".to_owned(), "only vertex kinds and action kinds have body fields", "label: {type: \"string\"}"),
        ("+(k:vertex{direction: \"directed\"});".to_owned(), "schema descriptors must be objects", "\"directed\""),
    ] {
        let errors = located(&source);
        assert!(
            errors.iter().any(|(what, text)| what.contains(message) && text == at),
            "{source}\n{errors:#?}"
        );
    }
    // a kind that fails is reported once, and kinds built on it stay quiet
    let errors = located("+(k:vertex)-|:has|->(missing); +(d:vertex)-|:extends|->(k); (a:d{anything: 1});");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn closed_roots_unknown_kinds_and_strict_properties_are_located_errors() {
    use bts_lang::FieldType;
    let model = compiled(
        r#"
        +(record:vertex {value: {type: "number"}, payload: {type: "object"}, anything: {type: "any"}});
        +(notes:vertex{open: true} {title: {type: "string"}});
        +(sealed:vertex{open: false})-|:extends|->(notes);
        +(settings:vertex{open: true})-|:extends|->(vars);
        (a:record {value: 1, payload: {free: {form: true}}, anything: [1, "two"]});
        (b:notes {title: "t", extra: 1});
        (c:sealed {title: "t"});
        (d:settings {limit: 3});
        (e:vertex{any: "property"} {any: "field"});
        (f:vars {free: 1});
        "#,
    );
    let kind = |name: &str| &model.kinds[model.kind_names[name].0];
    assert!(!kind("record").open && kind("notes").open && !kind("sealed").open && kind("settings").open);
    assert_eq!(binding(&model, "b", "title").ty, FieldType::String);
    assert!(!kind("notes").props.iter().any(|field| field.name == "open"));
    let record = "+(record:vertex{name: {type: \"string\"}} {output: {type: \"any\"}});";
    for (source, message, at) in [
        (
            format!("{record} (a:record {{outptu: 1}});"),
            "unknown field `outptu` for kind `record`, did you mean `output`?",
            "outptu",
        ),
        (
            format!("{record} (a:record {{unrelated: 1}});"),
            "unknown field `unrelated` for kind `record`",
            "unrelated",
        ),
        (
            format!("{record} (a:record{{nmae: \"x\"}});"),
            "unknown property `nmae` for kind `record`, did you mean `name`?",
            "nmae",
        ),
        (
            format!("{record} (a:recrod);"),
            "unknown vertex kind `recrod`, did you mean `record`?",
            "recrod",
        ),
        ("(q:tol);".to_owned(), "unknown vertex kind `tol`", "tol"),
        (
            "(a:vertex)-|:contorl|->(b:vertex);".to_owned(),
            "unknown edge kind `contorl`, did you mean `control`?",
            "contorl",
        ),
        (
            "(a:vertex)=|:exclusiv|=>[-|:control|->(b:vertex)];".to_owned(),
            "unknown split kind `exclusiv`, did you mean `exclusive`?",
            "exclusiv",
        ),
        (
            "(a:vertex)-|e:link|->(b:vertex); [|e|]=|:synchonize|=>(c:vertex);".to_owned(),
            "unknown join kind `synchonize`, did you mean `synchronize`?",
            "synchonize",
        ),
        (
            "(a:vertex)-|:control{gaurd: true}|->(b:vertex);".to_owned(),
            "unknown property `gaurd` for built-in kind `control`, did you mean `guard`?",
            "gaurd",
        ),
        // a base kind, a pattern kind and a schema type are suggested the same way
        (
            "+(k:vertex)-|:extends|->(vertx);".to_owned(),
            "unknown base kind `vertx`, did you mean `vertex`?",
            "-|:extends|->(vertx)",
        ),
        (
            "+(k:edge)-|:extends|->(next);".to_owned(),
            "unknown base kind `next`, use control",
            "-|:extends|->(next)",
        ),
        (
            "(a:vertex)-|:control|->(b:vertex); (v:vars {n: len(/:all (a)-|:contrl|->(x:vertex)/.(x))});".to_owned(),
            "unknown pattern kind `contrl` for this boundary, did you mean `control`?",
            "contrl",
        ),
        (
            "+(k:vertex {n: {type: \"integer\"}});".to_owned(),
            "unknown schema value type `integer`, did you mean `number`?",
            "\"integer\"",
        ),
        // a name that is right in the wrong place says where it belongs
        (
            "(a:vertex{label: \"x\"}); (b:vertex {y: a.label});".to_owned(),
            "unknown field `label`, `label` is a property, read it as `props.label`",
            "a.label",
        ),
        (
            "(g:graph -|:entry|->(a:vertex {v: 1})-|:exit|->); (q:vertex {x: g.a.v});".to_owned(),
            "unknown field `a`, `a` is inside the graph, read it as `.(a)`",
            "g.a.v",
        ),
        (
            "(a:vertex {x: (1 + 2) * 3});".to_owned(),
            "parentheses name a vertex, group an expression with `${ }`",
            "(1 + 2)",
        ),
        // a property the language renamed names what took its place
        (
            "(a:vertex)-|:control{when: true}|->(b:vertex);".to_owned(),
            "unknown property `when` for built-in kind `control`, use `guard`",
            "when",
        ),
        (
            "+(k:edge)-|:extends|->(control); (a:vertex)-|:k{when: true}|->(b:vertex);".to_owned(),
            "unknown property `when` for kind `k`, use `guard`",
            "when",
        ),
        (
            "(a:vertex)-|:control{order: 1}|->(b:vertex);".to_owned(),
            "unknown property `order` for built-in kind `control`, use `rank`",
            "order",
        ),
        (
            "(a:vertex)-|:requires|->(b:vertex);".to_owned(),
            "unknown edge kind `requires`, use depends",
            "requires",
        ),
        (
            "+(say:edge {message: {type: \"string\"}})-|:extends|->(action); +(talker:graph -|:entry|->(a:vertex)-|:say {message: \"hi\"}|->(b:vertex)-|:exit|->,)-|:emits|->(say); +(hearer:graph -|:entry|->(c:vertex)-|:say|->(d:vertex {from: context.actions[0].member})-|:exit|->,)-|:accepts|->(say); (talk:composition (t:talker), (h:hearer));".to_owned(),
            "an action has no `member`, use `component`",
            "context.actions[0].member",
        ),
        (
            "(a:vertex)-|:link{label: 1}|->(b:vertex);".to_owned(),
            "unknown property `label` for built-in kind `link`",
            "label",
        ),
        (
            "(a:vars{evalaute: \"once\"});".to_owned(),
            "unknown property `evalaute` for built-in kind `vars`, did you mean `evaluate`?",
            "evalaute",
        ),
        (
            "+(base:vertex); +(k:vertex{open: true})-|:extends|->(base);".to_owned(),
            "a kind cannot reopen the closed root of its base",
            "open: true",
        ),
        (
            "+(k:vertex{open: \"yes\"});".to_owned(),
            "open must be a literal boolean",
            "open: \"yes\"",
        ),
        (
            "+(k:vertex{open: true, open: false});".to_owned(),
            "duplicate schema key",
            "open: false",
        ),
        (
            "+(k:edge{open: true});".to_owned(),
            "schema descriptors must be objects",
            "true",
        ),
    ] {
        let errors = located(&source);
        assert!(
            errors.iter().any(|(what, text)| what == message && text == at),
            "{source}\n{errors:#?}"
        );
    }
    // an instance of a definition that failed is not also reported as an unknown kind
    let errors = located("+(k:vertex)-|:has|->(missing); (a:k {anything: 1});");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn context_reads_name_declared_keys_that_reach_them() {
    use bts_lang::FieldType;
    let keys = |keys: &[bts_lang::FieldSchema]| -> Vec<(String, FieldType)> {
        keys.iter().map(|key| (key.name.clone(), key.ty)).collect()
    };
    let key = |name: &str, ty| (name.to_owned(), ty);
    let model = compiled(
        r#"
        +(tenant_scoped:schema)
            -|:on|->(vertex)
            -|:provides{tenant: {type: "string"}}|->(context)
            -|:requires{caller: {}}|->(context);
        +(regional:schema)
            -|:extends|->(tenant_scoped)
            -|:provides{region: {type: "string"}}|->(context);
        +(intake_kind:vertex{name: {type: "any"}})
            -|:has|->(regional)
            -|:provides{request_id: {type: "string"}}|->(context);
        +(batch:split)-|:extends|->(each);
        +(sum:join)
            -|:extends|->(reduce)
            -|:provides{accumulator: {type: "number"}}|->(context);
        +(handoff:edge)-|:extends|->(control);

        # a kind reads what it requires, its edges, splits and joins read what it provides
        (a:intake_kind{name: context.caller})
            -|first:handoff{guard: context.tenant == "acme"}|->(b:vertex {tenant: context.tenant, region: context.region})
                -|:control|->(c:vertex {records: [1, 2], id: context.request_id, earlier: context.history.b});
        # split keys reach branch destinations and what follows them along control edges
        (c)
            =|work:batch{items: source.records, concurrency: len(context.request_id)}|=>[
                -|done:control|->(d:vertex {item: context.item, index: context.index}),
            ]
                ->(d)-|:control|->(e:vertex {item: context.item})
                [|done|]=|:sum{initial: 0, combine: context.accumulator + context.arrival.value + context.index}|=>(f:vertex {
                    total: context.accumulator,
                    seen: context.arrivals,
                });
        # a back edge carries context, and a vertex reached by several paths reads what any of them carries
        (g:vertex {tenant: context.tenant});
        (b)-|:control|->(g);
        (g)-|:control|->(g);
        (plain:vertex)-|:control|->(g);
        "#,
    );
    let kind = |name: &str| &model.kinds[model.kind_names[name].0];
    let regional = &model.schemas[model.schema_names["regional"].0];
    assert_eq!(
        keys(&regional.provides),
        [key("tenant", FieldType::String), key("region", FieldType::String)]
    );
    assert_eq!(keys(&regional.requires), [key("caller", FieldType::Any)]);
    assert_eq!(
        keys(&kind("intake_kind").provides),
        [
            key("tenant", FieldType::String),
            key("region", FieldType::String),
            key("request_id", FieldType::String)
        ]
    );
    assert_eq!(keys(&kind("intake_kind").requires), [key("caller", FieldType::Any)]);
    // built-in kinds declare their context in the language reference and derived kinds inherit it
    assert_eq!(
        keys(&kind("batch").provides),
        [
            key("item", FieldType::Any),
            key("count", FieldType::Number),
            key("index", FieldType::Number)
        ]
    );
    assert_eq!(
        keys(&kind("sum").provides),
        [key("accumulator", FieldType::Number), key("arrivals", FieldType::Array)]
    );
    assert_eq!(
        keys(&kind("sum").requires),
        [key("accumulator", FieldType::Any), key("arrival", FieldType::Object)]
    );
    assert!(matches!(binding(&model, "f", "total").value, Value::Context { .. }));

    let scoped = r#"+(scoped:vertex{open: true})-|:provides{tenant: {type: "string"}}|->(context);"#;
    for (source, message, at) in [
        (
            "(a:vertex)=|:parallel|=>[-|one:control|->(b:vertex), -|two:control|->(c:vertex)] [|one|, |two|]=|:synchronize|=>(d:vertex {seen: context.arivals});".to_owned(),
            "context key `arivals` is not available here, did you mean `arrivals`? (available: arrivals, history)",
            "context.arivals",
        ),
        (
            "(a:vertex)-|:control|->(b:vertex {value: context.item});".to_owned(),
            "context key `item` is not available here (available: history)",
            "context.item",
        ),
        // a kind does not read the keys it provides
        (
            format!("{scoped} (a:scoped {{tenant: context.tenant}});"),
            "context key `tenant` is not available here (available: history)",
            "context.tenant",
        ),
        // only control edges carry context
        (
            format!("{scoped} (a:scoped)-|:link|->(b:vertex {{tenant: context.tenant}});"),
            "context key `tenant` is not available here (available: history)",
            "context.tenant",
        ),
        (
            format!("{scoped} (a:scoped)-|:contains|->(b:vertex {{tenant: context.tenant}});"),
            "context key `tenant` is not available here (available: history)",
            "context.tenant",
        ),
        // an edge reads what its source carries, not what its target receives
        (
            "(a:vertex)-|e:link|->(b:vertex); [|e|]=|:multimerge|=>(c:vertex)-|:control{guard: context.arrivals == 1}|->(d:vertex); (x:vertex)-|:control{guard: context.arrivals == 1}|->(c);".to_owned(),
            "context key `arrivals` is not available here (none are available)",
            "context.arrivals",
        ),
        // the reduce target does not read the single arrival its combine property requires
        (
            "(a:vertex)-|e:control|->(b:vertex); [|e|]=|:reduce{initial: 0, combine: context.arrival.value}|=>(c:vertex {last: context.arrival});".to_owned(),
            "context key `arrival` is not available here, did you mean `arrivals`? (available: accumulator, arrivals, history)",
            "context.arrival",
        ),
        (
            "(a:vertex)=|:each{items: 0..context.count - 1}|=>[-|:control|->(b:vertex)];".to_owned(),
            "context key `count` is not available here (none are available)",
            "context.count",
        ),
        (
            "(lookup:vertex {earlier: context.history.lokup});".to_owned(),
            "unknown history vertex `lokup`, did you mean `lookup`?",
            "context.history.lokup",
        ),
        (
            "(a:vertex)-|e:control{guard: len(context.history.a) > 1}|->(b:vertex);".to_owned(),
            "context key `history` is not available here (none are available)",
            "context.history.a",
        ),
    ] {
        let errors = compile(&source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}\n{errors:#?}");
        assert_eq!(errors[0].what, message, "{source}");
        let range = errors[0].r#where;
        assert_eq!(&source[range.start..range.end], at, "{source}");
    }

    for (source, message, at) in [
        (
            "+(a:vertex)-|:provides|->(context);",
            "`provides` lists context keys and targets context, written -|:provides{key: {type: \"any\"}}|->(context)",
            "-|:provides|->(context)",
        ),
        (
            "+(a:vertex)-|:requires{tenant: {}}|->(vertex);",
            "`requires` lists context keys and targets context, written -|:requires{key: {type: \"any\"}}|->(context)",
            "-|:requires{tenant: {}}|->(vertex)",
        ),
        (
            "+(a:vertex)-|keys:provides{tenant: {}}|->(context);",
            "a relationship edge has no name",
            "keys:provides{tenant: {}}",
        ),
        (
            "+(a:vertex)-|:extends{tenant: {}}|->(vars);",
            "a relationship edge has no name and no properties",
            ":extends{tenant: {}}",
        ),
        (
            "+(a:vertex)-|:supplies{tenant: {}}|->(context);",
            "unknown relationship `supplies`, expected extends, has, on, provides, requires, emits or accepts",
            ":supplies{tenant: {}}",
        ),
        (
            "+(a:vertex)-|:provides{tenant: {type: \"string\", required: true}}|->(context);",
            "unknown context descriptor `required`, a provided context key takes type and value",
            "required: true",
        ),
        (
            "+(a:vertex)-|:requires{tenant: {type: \"string\", required: true}}|->(context);",
            "unknown context descriptor `required`, a required context key takes type and default",
            "required: true",
        ),
        (
            "+(a:vertex)-|:requires{tenant: {type: \"string\", value: \"acme\"}}|->(context);",
            "a required context key is supplied from outside the graph and takes no value",
            "value: \"acme\"",
        ),
        (
            "+(a:vertex)-|:provides{tenant: {type: \"text\"}}|->(context);",
            "unknown schema value type `text`, write any, string, number, boolean, array or object",
            "\"text\"",
        ),
        (
            "+(a:vertex)-|:provides{tenant: {}, tenant: {}}|->(context);",
            "duplicate context key",
            "tenant",
        ),
        (
            "+(a:vertex)-|:requires{history: {}}|->(context);",
            "context.history is defined by the language",
            "history",
        ),
        (
            "+(a:join)\n    -|:extends|->(synchronize)\n    -|:provides{arrivals: {type: \"string\"}}|->(context);",
            "a context key cannot change its inherited type",
            "arrivals: {type: \"string\"}",
        ),
        (
            "+(t:schema)\n    -|:on|->(vertex)\n    -|:provides{tenant: {}}|->(context);\n+(u:schema)\n    -|:on|->(vertex)\n    -|:provides{tenant: {}}|->(context);\n+(a:vertex)\n    -|:has|->(t)\n    -|:has|->(u);",
            "provided context key `tenant` is declared by both schema `t` and schema `u`",
            "-|:has|->(u)",
        ),
        (
            "+(t:schema)\n    -|:on|->(join)\n    -|:provides{arrivals: {}}|->(context);\n+(a:join)\n    -|:extends|->(multimerge)\n    -|:has|->(t);",
            "schema `t` declares provided context key `arrivals`, which `a` already has from its base",
            "-|:has|->(t)",
        ),
    ] {
        let errors = compile(source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}\n{errors:#?}");
        assert_eq!(errors[0].what, message, "{source}");
        let range = errors[0].r#where;
        let found = &source[range.start..range.end];
        assert!(found.starts_with(at), "{source}\n{found}");
    }
}

#[test]
fn edge_kinds_provide_context_and_models_record_suppliers() {
    let definitions = r#"
        +(delegated:edge{direction: "directed", note: {type: "any"}})
            -|:extends|->(control)
            -|:provides{owner: {type: "string"}}|->(context);
        +(gated:edge{direction: "directed"})
            -|:extends|->(depends)
            -|:provides{owner: {type: "string"}}|->(context);
        +(owning:vertex{open: true})-|:provides{owner: {type: "string"}}|->(context);
        +(counted:edge{direction: "directed"})
            -|:extends|->(control)
            -|:provides{index: {type: "number"}}|->(context);
        +(claimed:join)
            -|:extends|->(multimerge)
            -|:provides{owner: {type: "string"}}|->(context);
    "#;
    let model = compiled(&format!(
        r#"{definitions}
        (a:vertex)-|e1:delegated|->(b:vertex {{by: context.owner}});
        (b)-|:control|->(c:vertex {{by: context.owner}});
        (c)-|e2:delegated|->(d:vertex {{by: context.owner}});
        (d)-|:control|->(d);
        (a)-|e3:gated|->(g:vertex {{by: context.owner}});
        (c)-|:depends|->(h:vertex);
        (n:owning)-|:control|->(p:vertex {{by: context.owner}});
        (n)-|e4:delegated|->(q:vertex {{by: context.owner}});
        (b)-|e5:delegated|->(q);
        (r:vertex)=|f:each{{items: 0..1}}|=>[-|e6:counted|->(s:vertex {{at: context.index}}), -|e7:control|->(t:vertex {{at: context.index}})];
        (u:vertex)=|:parallel|=>[-|e8:delegated|->(v:vertex), -|e9:delegated|->(w:vertex)]
            [|e8|, |e9|]=|:multimerge|=>(x:vertex {{by: context.owner}});
        (u2:vertex)=|:parallel|=>[-|e10:delegated|->(v2:vertex), -|e11:control|->(w2:vertex)]
            [|e10|, |e11|]=|:claimed|=>(x2:vertex {{by: context.owner}});
        "#
    ));
    let suppliers = |vertex: &str, key: &str| -> Vec<bts_lang::ElementId> {
        let bts_lang::ElementId::Vertex(id) = model.names[vertex] else {
            panic!("{vertex}")
        };
        (model.context[id.0].iter())
            .find(|supply| supply.key == key)
            .map(|supply| supply.suppliers.clone())
            .unwrap_or_default()
    };
    let named = |names: &[&str]| -> Vec<bts_lang::ElementId> {
        let mut ids: Vec<_> = names.iter().map(|name| model.names[*name]).collect();
        ids.sort();
        ids
    };
    assert_eq!(model.context.len(), model.vertices.len());
    // the key reaches the edge's target and continues along next
    assert_eq!(suppliers("a", "owner"), []);
    assert_eq!(suppliers("b", "owner"), named(&["e1"]));
    assert_eq!(suppliers("c", "owner"), named(&["e1"]));
    // the nearest provider on a path supplies the key, also around a back edge
    assert_eq!(suppliers("d", "owner"), named(&["e2"]));
    // an edge kind provides its own keys whatever its primitive, and carries nothing else across
    assert_eq!(suppliers("g", "owner"), named(&["e3"]));
    assert_eq!(suppliers("h", "owner"), []);
    // a vertex kind supplies along next, and an edge kind is nearer than its source vertex
    assert_eq!(suppliers("p", "owner"), named(&["n"]));
    // two paths give two suppliers
    assert_eq!(suppliers("q", "owner"), named(&["e4", "e5"]));
    // an edge kind is nearer than its split
    assert_eq!(suppliers("s", "index"), named(&["e6"]));
    assert_eq!(suppliers("t", "index"), named(&["f"]));
    // a join target receives what its input edges carry
    assert_eq!(suppliers("x", "owner"), named(&["e8", "e9"]));
    // a join kind is nearer than its input edges
    assert_eq!(suppliers("x2", "owner"), [bts_lang::ElementId::Join(bts_lang::JoinId(1))]);

    for (source, at) in [
        // the key does not reach the edge's source
        (
            "(a:vertex {by: context.owner}); (a)-|:delegated|->(b:vertex);",
            "context.owner",
        ),
        // an edge does not read the keys its own kind provides
        ("(a:vertex)-|:delegated{note: context.owner}|->(b:vertex);", "context.owner"),
        // an edge of another primitive carries no keys from its source
        (
            "(n:owning)-|:gated|->(g:vertex); (n)-|:depends|->(h:vertex {by: context.owner});",
            "context.owner",
        ),
    ] {
        let source = format!("{definitions}{source}");
        let errors = compile(&source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}\n{errors:#?}");
        assert!(
            errors[0].what.starts_with("context key `owner` is not available here"),
            "{}",
            errors[0].what
        );
        let range = errors[0].r#where;
        assert!(source[range.start..range.end].starts_with(at), "{source}");
    }
}

#[test]
fn computed_fields_are_lowered_for_each_instance_that_omits_them() {
    use bts_lang::Number::Int;
    // the fixture's kind computes one instance and is replaced on the other
    let model = compile_fixture();
    assert!(matches!(
        binding(&model, "standard_course", "daily_mg").value,
        Value::Num(Int(750))
    ));
    assert!(matches!(
        binding(&model, "tapered_course", "daily_mg").value,
        Value::Num(Int(500))
    ));
    let kind = &model.kinds[model.kind_names["prescription"].0];
    assert!(
        kind.fields
            .iter()
            .any(|field| field.name == "daily_mg" && field.value.is_some())
    );

    let definitions = r#"
        +(order:vertex {
            price: {type: "number", required: true},
            quantity: {type: "number", default: 1},
            total: {type: "number", required: true, value: self.price * self.quantity},
        });
        # an extension keeps the value, restates it, or puts a default in its place
        +(kept:vertex)-|:extends|->(order);
        +(doubled:vertex {total: {value: self.price * self.quantity * 2}})
            -|:extends|->(order);
        +(flat:vertex {total: {default: 9}})
            -|:extends|->(order);
        +(counted:vertex {quantity: {value: self.price + 1}})
            -|:extends|->(order);
        # a trait computes a field for every kind that has it
        +(labelled:schema {label: {type: "string", value: "order ${self.props.code}"}})
            -|:on|->(vertex);
        +(coded:vertex{code: {type: "string", required: true}})
            -|:extends|->(order)
            -|:has|->(labelled);
        # a value reads the context that reaches the instance, samples and calls functions
        +(tenant_scoped:schema{tenant: {type: "string", required: true}})
            -|:on|->(vertex)
            -|:provides{tenant: {type: "string", value: self.props.tenant}}|->(context);
        +(intake_kind:vertex)-|:has|->(tenant_scoped);
        +(billed:vertex {
            account: {type: "string", value: context.tenant},
            jitter: {type: "number", value: range(0, 1)},
            shout: {type: "string", value: upper(self.account)},
            parts: {type: "object", value: {first: self.jitter, second: self.parts.first}},
        });
    "#;
    let model = compiled(&format!(
        r#"{definitions}
        (a:order {{price: 4, quantity: 3}});
        (b:order {{price: 4}});
        (c:order {{price: 4, total: 10}});
        (s:vertex {{total: ~|:data {{4}}|~>}}) -|:control|->(d:order {{price: 4, total: <~}});
        (e:kept {{price: 2, quantity: 5}});
        (f:doubled {{price: 2, quantity: 5}});
        (g:flat {{price: 2, quantity: 5}});
        (h:counted {{price: 2}});
        (i:coded{{code: "A1"}} {{price: 1}});
        (start:intake_kind{{tenant: "acme"}})-|:control|->(j:billed);
        (other:intake_kind{{tenant: "globex"}})-|:control|->(k:billed);
        "#
    ));
    let total = |vertex: &str| binding(&model, vertex, "total").value.clone();
    assert!(matches!(total("a"), Value::Num(Int(12))));
    // a value reads the default of a sibling the instance omitted, and satisfies required
    assert!(matches!(total("b"), Value::Num(Int(4))));
    // what the instance writes replaces the value, and so does a declared input
    assert!(matches!(total("c"), Value::Num(Int(10))));
    assert!(matches!(total("d"), Value::Input { .. }));
    assert!(matches!(total("e"), Value::Num(Int(10))));
    assert!(matches!(total("f"), Value::Num(Int(20))));
    assert!(matches!(total("g"), Value::Num(Int(9))));
    // a value put in place of an inherited default feeds the inherited value
    assert!(matches!(total("h"), Value::Num(Int(6))));
    assert!(matches!(&binding(&model, "i", "label").value, Value::Str(text) if text == "order A1"));
    // each instance reads its own context, and the read is recorded for it
    for vertex in ["j", "k"] {
        let owner = model.names[vertex];
        assert!(
            matches!(&binding(&model, vertex, "account").value, Value::Context { owner: read, path } if *read == owner && path == &["tenant"])
        );
        assert!(
            model
                .context_reads
                .iter()
                .any(|read| read.owner == owner && read.path == ["tenant"])
        );
        // a sampled value is left for a consumer, once for each instance
        assert!(matches!(binding(&model, vertex, "jitter").value, Value::Func { .. }));
        // a computed field is one of its instance's fields, in the kind's order after what was written
        let bts_lang::ElementId::Vertex(id) = owner else { panic!() };
        let fields: Vec<_> = (model.vertices[id.0].fields.iter())
            .map(|binding| model.bindings[binding.0].path.join("."))
            .collect();
        assert_eq!(fields, ["account", "jitter", "shout", "parts"]);
    }

    // an object written over a computed object is merged with it, one level deep
    let model = compiled(
        r#"
        +(sized:vertex {
            scale: {type: "number", default: 2},
            size: {type: "object", value: {width: self.scale, height: self.size.width * 3, area: {unit: "m"}}},
            label: {type: "any", value: {text: "kind"}},
        });
        (other:vertex {depth: 7});
        (a:sized {size: {depth: other.depth, width: 5, area: {scale: 1}}});
        (b:sized {size: {...{depth: 1}}, label: "written"});
        (c:sized {size: {}});
        "#,
    );
    let keys = |vertex: &str| -> Vec<String> {
        let Value::Object(object) = &binding(&model, vertex, "size").value else {
            panic!("{vertex}")
        };
        object.elem.iter().map(|entry| entry.key.clone()).collect()
    };
    let entry = |vertex: &str, key: &str| -> Value {
        let owner = model.names[vertex];
        (model.bindings.iter())
            .find(|binding| binding.owner == owner && binding.path == ["size", key])
            .unwrap_or_else(|| panic!("{vertex}.{key}"))
            .value
            .clone()
    };
    // the kind's keys keep their order, the instance's own keys follow
    assert_eq!(keys("a"), ["width", "height", "area", "depth"]);
    // a key the instance writes replaces the kind's, and the kind's other keys read it
    assert!(matches!(entry("a", "width"), Value::Num(Int(5))));
    assert!(matches!(entry("a", "height"), Value::Num(Int(15))));
    // what the instance writes may name other vertices, and a nested object is replaced, not merged
    assert!(matches!(entry("a", "depth"), Value::Num(Int(7))));
    let Value::Object(area) = entry("a", "area") else { panic!() };
    assert_eq!(area.elem.len(), 1);
    assert_eq!(area.elem[0].key, "scale");
    // an object with a spread and a value that is no object replace the kind's whole
    assert_eq!(keys("b"), ["depth"]);
    assert!(matches!(&binding(&model, "b", "label").value, Value::Str(text) if text == "written"));
    // an empty object keeps everything the kind computes
    assert_eq!(keys("c"), ["width", "height", "area"]);
    assert!(matches!(entry("c", "height"), Value::Num(Int(6))));

    // an object an extension states is merged over the object it inherits, level by level of extension
    let model = compiled(
        r#"
        +(sized:vertex {
            scale: {type: "number", default: 2},
            size: {type: "object", value: {width: self.scale, height: self.size.width * 3, area: {unit: "m"}}},
            label: {type: "any", value: {text: "kind"}},
            note: {type: "any", value: "plain"},
        });
        +(wide:vertex {size: {value: {depth: 1, width: 5, area: {scale: 1}}}, label: {value: "stated"}, note: {value: {text: "object"}}})
            -|:extends|->(sized);
        +(deep:vertex {size: {value: {depth: 9}}})
            -|:extends|->(wide);
        +(spread:vertex {size: {value: {...{depth: 1}}}})
            -|:extends|->(sized);
        +(fixed:vertex {size: {default: {depth: 1}}})
            -|:extends|->(sized);
        (a:wide);
        (b:deep);
        (c:deep {size: {height: 4, extra: true}});
        (d:spread);
        (e:fixed);
        (f:sized);
        "#,
    );
    let keys = |vertex: &str| -> Vec<String> {
        let Value::Object(object) = &binding(&model, vertex, "size").value else {
            panic!("{vertex}")
        };
        object.elem.iter().map(|entry| entry.key.clone()).collect()
    };
    let entry = |vertex: &str, key: &str| -> Value {
        let owner = model.names[vertex];
        (model.bindings.iter())
            .find(|binding| binding.owner == owner && binding.path == ["size", key])
            .unwrap_or_else(|| panic!("{vertex}.{key}"))
            .value
            .clone()
    };
    // the inherited keys keep their place, a stated key replaces the inherited one, and new keys follow
    assert_eq!(keys("a"), ["width", "height", "area", "depth"]);
    assert!(matches!(entry("a", "width"), Value::Num(Int(5))));
    // an inherited key reads the stated one, and a nested object is replaced, not merged
    assert!(matches!(entry("a", "height"), Value::Num(Int(15))));
    let Value::Object(area) = entry("a", "area") else { panic!() };
    assert_eq!(area.elem[0].key, "scale");
    // a value that is no object replaces the inherited one whole, in either direction
    assert!(matches!(&binding(&model, "a", "label").value, Value::Str(text) if text == "stated"));
    assert!(matches!(&binding(&model, "a", "note").value, Value::Object(object) if object.elem.len() == 1));
    // an extension of an extension is merged over what that one made
    assert_eq!(keys("b"), ["width", "height", "area", "depth"]);
    assert!(matches!(entry("b", "depth"), Value::Num(Int(9))));
    assert!(matches!(entry("b", "width"), Value::Num(Int(5))));
    // an instance writes over the merged object in the same way
    assert_eq!(keys("c"), ["width", "height", "area", "depth", "extra"]);
    assert!(matches!(entry("c", "height"), Value::Num(Int(4))));
    assert!(matches!(entry("c", "depth"), Value::Num(Int(9))));
    // an object with a spread replaces the inherited value whole, and so does a default
    assert_eq!(keys("d"), ["depth"]);
    assert_eq!(keys("e"), ["depth"]);
    // the base is what it was
    assert_eq!(keys("f"), ["width", "height", "area"]);
    assert!(matches!(entry("f", "width"), Value::Num(Int(2))));

    // a kind that comes from a provider's definitions computes the same way, with the provider's functions
    let provider = ProviderSchema {
        definitions: &[Source {
            name: "provider.bt",
            text: r#"+(counted_text:vertex {text: {type: "string"}, size: {type: "number", value: tokens(self.text)}});"#,
        }],
        ..PROVIDER
    };
    let source = Source {
        name: "user.bt",
        text: r#"(a:counted_text {text: "hello"}); (b:counted_text {text: "hello", size: 1});"#,
    };
    let model = compile_module_with_provider(source, &provider, false).unwrap_or_else(|errors| panic!("{errors:#?}"));
    let Value::Func {
        func: bts_lang::Func::Call { function, .. },
        range,
    } = &binding(&model, "a", "size").value
    else {
        panic!()
    };
    // the call keeps its place in the provider's source
    assert_eq!((function.as_str(), range.source), ("tokens", 1));
    assert!(matches!(binding(&model, "b", "size").value, Value::Num(Int(1))));
}

#[test]
fn computed_fields_are_restricted_and_report_at_the_instance() {
    // what a descriptor may not say is reported at the descriptor
    for (source, message, at) in [
        (
            r#"+(k:vertex{code: {type: "string", value: "a"}});"#,
            "a property descriptor takes no value, only a content field is computed",
            r#"value: "a""#,
        ),
        (
            r#"+(k:vertex {total: {default: 1, value: 2}});"#,
            "a field takes a default or a value, not both",
            "value: 2",
        ),
        (
            r#"+(k:edge{direction: "directed", weight: {value: 1}});"#,
            "a property descriptor takes no value, only a content field is computed",
            "value: 1",
        ),
    ] {
        let errors = compile(source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}\n{errors:#?}");
        assert_eq!(errors[0].what, message, "{source}");
        assert_eq!(&source[errors[0].r#where.start..errors[0].r#where.end], at, "{source}");
    }
    // what goes wrong while computing is reported at the instance, naming the kind and the field
    for (source, message, at) in [
        (
            r#"+(copy:vertex {held: {value: a.held}}); (a:vertex {held: 1}); (b:copy);"#,
            "computed field `held` of kind `copy`: a computed field reads self and context, `a` is not available to a kind",
            "(b:copy)",
        ),
        (
            r#"+(copy:vertex {held: {value: {inner: a.held}}}); (a:vertex {held: 1}); (b:copy);"#,
            "computed field `held` of kind `copy`: a computed field reads self and context, `a` is not available to a kind",
            "(b:copy)",
        ),
        (
            r#"+(copy:vertex {held: {value: /:all (matched:vertex)/.(matched).held}}); (a:vertex {held: 1}); (b:copy);"#,
            "computed field `held` of kind `copy`: a computed field reads self and context, a graph pattern is not available to a kind",
            "(b:copy)",
        ),
        (
            r#"+(base:vertex {held: {type: "number", value: self.text}, text: {type: "any"}}); +(copy:vertex)-|:extends|->(base); (b:copy {text: "a"});"#,
            "computed field `held` of kind `copy`: operator `schema` expects number operands, but found string",
            r#"(b:copy {text: "a"})"#,
        ),
        (
            r#"+(copy:vertex {held: {value: self.missing}}); (b:copy);"#,
            "computed field `held` of kind `copy`: ",
            "(b:copy)",
        ),
        (
            r#"+(copy:vertex {held: {value: context.absent}}); (b:copy);"#,
            "context key `absent` is not available here",
            "context.absent",
        ),
    ] {
        let errors = compile(source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}\n{errors:#?}");
        assert!(errors[0].what.starts_with(message), "{source}\n{}", errors[0].what);
        assert_eq!(&source[errors[0].r#where.start..errors[0].r#where.end], at, "{source}");
    }
    // in a merged object the kind's keys are still the kind's, reported at the instance
    let source = r#"+(copy:vertex {held: {value: {mine: a.held}}}); (a:vertex {held: 1}); (b:copy {held: {yours: a.held}});"#;
    let errors = compile(source).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0]
            .what
            .starts_with("computed field `held` of kind `copy`: a computed field reads self and context")
    );
    assert_eq!(
        &source[errors[0].r#where.start..errors[0].r#where.end],
        "(b:copy {held: {yours: a.held}})"
    );
    // the name is rejected for the value alone, the fields it reads may name other vertices
    let model = compiled(
        r#"+(copy:vertex {from: {type: "any"}, held: {value: self.from}}); (a:vertex {held: 1}); (b:copy {from: a.held});"#,
    );
    assert!(matches!(
        binding(&model, "b", "held").value,
        Value::Num(bts_lang::Number::Int(1))
    ));
    // two computed fields that read each other are circular for the instance
    let errors = compile(r#"+(k:vertex {a: {value: self.b}, b: {value: self.a}}); (n:k);"#).unwrap_err();
    assert!(
        errors.iter().all(|error| error.what.contains("circular field dependency")),
        "{errors:#?}"
    );
}

#[test]
fn provided_context_keys_carry_values_lowered_for_each_element() {
    let definitions = r#"
        +(tenant_scoped:schema{tenant: {type: "string", required: true}})
            -|:on|->(vertex)
            -|:provides{tenant: {type: "string", value: self.props.tenant}}|->(context);
        +(intake_kind:vertex{open: true})-|:has|->(tenant_scoped);
        +(stamped:edge{direction: "directed"})
            -|:extends|->(control)
            -|:provides{stamp: {type: "object", value: {from: source.label}}}|->(context);
        +(narrowed:vertex{open: true})
            -|:extends|->(intake_kind)
            -|:provides{tenant: {type: "string"}}|->(context);
    "#;
    let model = compiled(&format!(
        r#"{definitions}
        (a:intake_kind{{tenant: "acme"}} {{label: "first"}});
        (a)-|e:stamped|->(b:vertex {{tenant: context.tenant, stamp: context.stamp}});
        (c:narrowed{{tenant: "globex"}})-|:control|->(d:vertex {{tenant: context.tenant}});
        "#
    ));
    let supplied = |owner: &str, key: &str| -> &bts_lang::Binding {
        let owner = model.names[owner];
        let value = (model.context_values.iter())
            .find(|value| value.owner == owner && value.key == key)
            .unwrap_or_else(|| panic!("{key}"));
        &model.bindings[value.binding.0]
    };
    // one value for each element of a providing kind, and none for the kinds that only read
    assert_eq!(model.context_values.len(), 3);
    assert!(matches!(&supplied("a", "tenant").value, bts_lang::Value::Str(text) if text == "acme"));
    // a derived kind keeps the value when it repeats the key without one
    assert!(matches!(&supplied("c", "tenant").value, bts_lang::Value::Str(text) if text == "globex"));
    // an edge supplies a value that reads its endpoints
    assert_eq!(supplied("e", "stamp").owner, model.names["e"]);
    // a supplied value is not one of its element's fields or properties
    let bts_lang::ElementId::Vertex(a) = model.names["a"] else {
        panic!()
    };
    assert_eq!(model.vertices[a.0].fields.len(), 1);
    assert_eq!(model.vertices[a.0].props.len(), 1);

    for (source, message, at) in [
        (
            // the value must match the declared type
            r#"+(t:schema)-|:on|->(vertex)-|:provides{tenant: {type: "string", value: 7}}|->(context);
            +(k:vertex)-|:has|->(t); (a:k);"#,
            "",
            "value: 7",
        ),
        (
            // the value reads only what the supplying element has
            r#"+(k:vertex)-|:provides{tenant: {type: "string", value: self.props.missing}}|->(context); (a:k);"#,
            "unknown property `missing`",
            "self.props.missing",
        ),
    ] {
        let errors = compile(source).unwrap_err();
        assert!(
            errors.iter().any(|error| {
                let text = &source[error.r#where.start..error.r#where.end];
                error.what.contains(message) && (text.contains(at) || at.contains(text))
            }),
            "{source}\n{errors:#?}"
        );
    }
}

#[test]
fn primitives_match_the_language_reference() {
    let descriptions: Vec<_> = kinds::all().into_iter().filter(|kind| kind.base().is_some()).collect();
    assert_eq!(descriptions.len() + 1, bts_lang::spec::SPEC.kinds.len());
    assert!(bts_lang::spec::SPEC.kind("transition", "transition").is_some());
    for kind in descriptions {
        let construct = kind.description().construct;
        assert!(bts_lang::spec::SPEC.kind(construct.name(), kind.name()).is_some());
    }
}

#[test]
fn graph_members_resolve_in_their_lexical_scope() {
    let source = r#"
        (prep:vertex {name: "outer"});
        (kitchen:graph {plated: (cook).name}
            (prep)-|route:link|->(cook:vertex {name: prep.name}),
            (prep:vertex {name: "local"}),
        );
        (other:graph (prep:vertex {name: "sibling"}));
        (kitchen).(cook)-|cross:link|->(other).(prep);
        (policy:vertex)-|rule:link|->(kitchen).|route|;
    "#;
    let model = compiled(source);
    let kitchen = &model.graphs[&model.names["kitchen"].vertex_end()];
    let other = &model.graphs[&model.names["other"].vertex_end()];
    assert_ne!(kitchen.names["prep"], other.names["prep"]);
    assert_ne!(kitchen.names["prep"], model.names["prep"]);
    assert!(!model.names.contains_key("cook"));
    let bts_lang::ElementId::Edge(cross) = model.names["cross"] else {
        panic!()
    };
    assert_eq!(model.edges[cross.0].source, kitchen.names["cook"]);
    assert_eq!(model.edges[cross.0].target, other.names["prep"]);
    assert_eq!(kitchen.paths.len(), 2);
    for invalid in [
        "(outside:vertex)-|:control|->(g:graph (inner:vertex));",
        "(g:graph (inner:vertex))-|:control|->(outside:vertex);",
        "(g:graph{self_loops: false} (n:vertex)-|:link|->(n));",
        "(outside:vertex); (g:graph (inner:vertex)-|:link|->(outside));",
        "(g:graph (local:vertex)); (local);",
        "(g:graph (local:vertex), (local:vertex));",
        "(g:graph (local:vertex)); (g).|local|;",
    ] {
        assert!(compile(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn short_hyperedges_keep_one_identity_and_their_vertex_sets() {
    let model = compiled(
        r#"
        (flour:vertex);
        (:set (flour), (eggs:vertex))-|bake:control|->(:set (cake:vertex), (smell:vertex));
        (:set (flour), (eggs))-|pair:link|-(:set (eggs), (cake));
        (record:vars {tail: |bake|.tail, head: |bake|.head, vertices: |pair|.vertices});
    "#,
    );
    let both = compiled(
        "(:set (a:vertex))-|h:link|-(:set (b:vertex)); (long:hyperedge); (view:vars {found: [.../:all (item:hyperedge)/.(item)]});",
    );
    let hits = &both.vertices[both.names["view"].vertex_end().0].fields;
    let bts_lang::Value::Array(hits) = &both.bindings[hits[0].0].value else {
        panic!()
    };
    assert_eq!(hits.elem.len(), 1);
    assert_eq!(model.edges.len(), 2);
    let record = &model.vertices[model.names["record"].vertex_end().0];
    for (id, wanted) in record
        .fields
        .iter()
        .zip([vec!["flour", "eggs"], vec!["cake", "smell"], vec!["flour", "eggs", "cake"]])
    {
        let bts_lang::Value::Array(list) = &model.bindings[id.0].value else {
            panic!()
        };
        let actual: Vec<_> = list
            .elem
            .iter()
            .map(|item| {
                let bts_lang::ArrayElem::Item(bts_lang::Value::GraphRef { ref_id, .. }) = item else {
                    panic!()
                };
                model.refs[ref_id.0].target
            })
            .collect();
        assert_eq!(actual, wanted.iter().map(|name| model.names[*name]).collect::<Vec<_>>());
    }
    for source in [
        "(:set);",
        "(a:vertex); (:set (a), (a));",
        "(a:vertex)-|:data|->(:set (b:vertex));",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
}

#[test]
fn files_share_names_and_keep_file_local_ranges() {
    use bts_lang::semantics::{Source, compile_files};
    let provider = ProviderSchema {
        definitions: &[],
        kinds: braintrust_kinds::KINDS,
        joined: &[],
        ..PROVIDER
    };
    let agent = Source {
        name: "agent.bt",
        text: include_str!("fixtures/module/agent.bt"),
    };
    let request = Source {
        name: "request.bt",
        text: include_str!("fixtures/module/request.bt"),
    };
    for files in [[agent, request], [request, agent]] {
        let model = compile_files(&files, &provider, false).unwrap();
        assert_eq!(model.user_sources, 2);
        assert_eq!(model.edges[0].target, model.names["request"]);
        assert_eq!(
            model.sources[model.vertices[model.names["request"].vertex_end().0].range.source],
            "request.bt"
        );
    }
    let duplicate = Source {
        name: "duplicate.bt",
        text: "\n(request:vertex);",
    };
    let errors = compile_files(&[agent, request, duplicate], &provider, false).unwrap_err();
    assert!(errors.iter().any(|d| d.r#where.source == 2
        && &duplicate.text[d.r#where.start..d.r#where.end] == "request"
        && d.what.contains("duplicate graph name")));
}

#[test]
fn vertex_families_generate_and_resolve_in_scope() {
    use bts_lang::semantics::{Source, compile_files};
    let paths = Source {
        name: "paths.bt",
        text: "(step[i in 0..2])-|:control|->(step[i + 1]);",
    };
    let declarations = Source {
        name: "steps.bt",
        text: r#"(step[i in 0..3]:vertex{tier: i} {label: "Worker ${i}"});
        (g:graph (step[i in 0..1]:vertex), (step[0])-|local:link|->(step[1]));"#,
    };
    let model = compile_files(&[paths, declarations], &PROVIDER, false).unwrap();
    for i in 0..4 {
        let step = &model.vertices[i];
        assert_eq!(step.name, Some(format!("step[{i}]")));
        assert!(
            matches!(&model.bindings[step.props[0].0].value, bts_lang::Value::Num(bts_lang::Number::Int(n)) if *n == i as i64)
        );
        assert!(matches!(&model.bindings[step.fields[0].0].value, bts_lang::Value::Str(s) if s == &format!("Worker {i}")));
    }
    assert_eq!(
        model
            .edges
            .iter()
            .map(|e| (e.source.vertex_end().0, e.target.vertex_end().0))
            .collect::<Vec<_>>(),
        [(0, 1), (1, 2), (2, 3), (5, 6)]
    );
    for (text, at, message) in [
        ("(step[4]);", "step[4]", "unknown member"),
        ("(step:vertex);", "step", "duplicate graph name"),
    ] {
        let bad = Source { name: "bad.bt", text };
        let errors = compile_files(&[declarations, bad], &PROVIDER, false).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|d| d.r#where.source == 1 && &text[d.r#where.start..d.r#where.end] == at && d.what.contains(message)),
            "{errors:?}"
        );
    }
}

#[test]
fn indexed_edges_and_grids_keep_their_identities() {
    use bts_lang::{ArrayElem, ElementId, Value};
    let model = compiled(
        r#"
        (worker[i in 0..2]:vertex);
        (hub:vertex)-|spoke[i in 0..2]:link|->(worker[i]);
        (cell[r in 0..2][c in 0..2]:vertex);
        (cell[r in 0..2][c in 0..1])-|:link|-(cell[r][c + 1]);
        (hub)-|:link|->|outer[i in 0..2]:link, :link|->|spoke[i]|;
        (catalog:vertex {spokes: |spoke|.members, cells: (cell).members, workers: (worker), item: [7,8][1]});
    "#,
    );
    let fields = &model.vertices[model.names["catalog"].vertex_end().0].fields;
    let members = |field: usize| {
        let Value::Array(list) = &model.bindings[fields[field].0].value else {
            panic!()
        };
        list.elem
            .iter()
            .map(|item| {
                let ArrayElem::Item(Value::GraphRef { ref_id, .. }) = item else {
                    panic!()
                };
                model.refs[ref_id.0].target
            })
            .collect::<Vec<_>>()
    };
    let spokes = members(0);
    let cells = members(1);
    let workers = members(2);
    assert_eq!((spokes.len(), cells.len(), workers.len()), (3, 9, 3));
    assert_eq!(model.vertices.len(), 14);
    assert_eq!(model.edges.len(), 18);
    for (i, id) in spokes.iter().enumerate() {
        let ElementId::Edge(id) = id else { panic!() };
        let edge = &model.edges[id.0];
        assert_eq!(edge.name, Some(format!("spoke[{i}]")));
        assert_eq!((edge.source, edge.target), (model.names["hub"], workers[i]));
        let outer = &model.edges[9 + 3 * i];
        assert!(
            matches!(outer.target,ElementId::Connection(a,b) if b.0==a.0+1 && model.edges[a.0].target==spokes[i] && model.edges[b.0].target==spokes[i])
        );
    }
    for (i, cell) in cells.iter().enumerate() {
        assert_eq!(
            model.vertices[cell.vertex_end().0].name,
            Some(format!("cell[{}][{}]", i / 3, i % 3))
        );
    }
    let pairs: Vec<_> = model.edges[3..9].iter().map(|e| (e.source, e.target)).collect();
    assert_eq!(pairs, [0, 1, 3, 4, 6, 7].map(|i| (cells[i], cells[i + 1])));
    assert!(matches!(
        model.bindings[fields[3].0].value,
        Value::Num(bts_lang::Number::Int(8))
    ));
}

#[test]
fn partition_checks_each_graph_instance_and_inherited_members() {
    let source = r#"+(place:vertex); +(initial:vertex)-|:extends|->(place); +(work:vertex);
        +(flow:graph (start:initial)-|:control|->(step:work),);
        (first:flow{class:["bipartite"], partition:["place","work"]}); (second:flow{class:["bipartite"], partition:["place","work"]});"#;
    compiled(source);
    assert!(compile(&source.replace("step:work", "step:place")).is_err());
    assert!(
        compile(&source.replace(
            r#"second:flow{class:["bipartite"], partition:["place","work"]}"#,
            r#"second:flow{class:["bipartite"], partition:["initial","place","work"]}"#
        ))
        .is_err()
    );
    assert!(compile("(a:vertex)-|:control{rank:0.5}|->(b:vertex);").is_err());
}

#[test]
fn rules_over_sets_match_each_unordered_pair_once() {
    let cities = r#"+(city:vertex{region: {type:"string"}})-|:extends|->(vertex);
        (oslo:city{region:"north"}); (bergen:city{region:"north"}); (rome:city{region:"south"});"#;
    let model = compiled(&format!(
        "{cities} /:all (:set (a:city), (b:city))/ => (a)-|:link{{guard: a.props.region == b.props.region}}|-(b);"
    ));
    assert_eq!(model.edges.len(), 3);
    let mut pairs = std::collections::BTreeSet::new();
    let mut active = 0;
    for edge in &model.edges {
        assert_ne!(edge.source, edge.target);
        assert!(pairs.insert((edge.source.min(edge.target), edge.source.max(edge.target))));
        let guard = edge
            .props
            .iter()
            .map(|id| &model.bindings[id.0])
            .find(|b| b.path == ["guard"])
            .unwrap();
        if matches!(guard.value, Value::Bool(true)) {
            active += 1
        }
    }
    assert_eq!(active, 1);
    let model = compiled(&format!("{cities} /:all (a:city), (b:city)/ => (a)-|:link|->(b);"));
    assert_eq!(model.edges.len(), 6);
}

#[test]
fn removal_rules_cascade_and_keep_surviving_join_inputs() {
    let graph = "(a:vertex{obsolete:true})-|ab:control|->(b:vertex); (c:vertex)-|cb:control|->(b);
        [|ab|,|cb|]=|both:synchronize|=>(d:vertex); [|ab|]=|just_a:synchronize|=>(d);
        (d)-|audit:link|->|ab|; (e:vertex)-|audit_again:link|->|audit|;
        /:all (n:vertex{obsolete:true})/ => !(n);";
    let model = compiled(graph);
    assert_eq!(model.vertices.len(), 4);
    assert_eq!(model.edges.len(), 1);
    assert_eq!(model.joins.len(), 1);
    assert_eq!(model.joins[0].inputs, [bts_lang::EdgeId(0)]);
    assert_eq!(model.edges[0].source, model.names["c"]);
    assert_eq!(model.edges[0].target, model.names["b"]);
    assert_eq!(model.joins[0].target, model.names["d"]);
    for name in ["ab", "audit", "audit_again", "just_a", "a"] {
        assert!(!model.names.contains_key(name));
    }
    let model = compiled("(a:vertex)-|one:link,two:link|->(b:vertex); /:all (a)-|old:link|->(b)/ => !|old|;");
    assert!(model.edges.is_empty());
    assert_eq!(model.vertices.len(), 2);
    let model = compiled(
        "(a:vertex)-|:link|->(b:vertex)-|:link|->(c:vertex); (alone:vertex);
        /:all (a) /route:all[2] -|:link|->(:vertex)/ / => !/route/;",
    );
    assert_eq!(model.vertices.len(), 1);
    assert!(model.names.contains_key("alone"));
    let model = compiled(
        "(a:vertex {id: ~|:data {1}|~>})-|:control|->(b:vertex {value: <~|id|~});
        /:all (a)-|wire:data|->(b)/ => !|wire|;",
    );
    assert_eq!(model.edges.len(), 1);
    assert!(model.vertices[1].fields.is_empty());
    assert_eq!(model.vertices[0].fields.len(), 1);
    assert!(compile("(a:vertex); /:all (a)/ => !|missing|;").is_err());
}

#[test]
fn rewrite_patterns_share_one_snapshot_across_files() {
    use bts_lang::semantics::{Source, compile_files};
    let vertices = Source {
        name: "nodes.bt",
        text: "(a:vertex);",
    };
    let mark = Source {
        name: "mark.bt",
        text: "/:all (n:vertex)/ => (n{marked:true});",
    };
    let read = Source {
        name: "read.bt",
        text: "/:all (n:vertex{marked:true})/ => (n {extra:1});",
    };
    for files in [[vertices, mark, read], [vertices, read, mark]] {
        let model = compile_files(&files, &PROVIDER, false).unwrap();
        let vertex = &model.vertices[model.names["a"].vertex_end().0];
        assert!(vertex.fields.is_empty());
        assert!(vertex.props.iter().any(|id| model.bindings[id.0].path == ["marked"]));
    }
    let conflicting = Source {
        name: "other.bt",
        text: "/:all (n:vertex)/ => (n{marked:false});",
    };
    for files in [[vertices, mark, conflicting], [vertices, conflicting, mark]] {
        let errors = compile_files(&files, &PROVIDER, false).unwrap_err();
        assert!(errors.iter().any(|e| e.what.contains("multiple rewrite assignments")));
    }
}

#[test]
fn additive_rules_apply_each_match_with_its_own_bindings() {
    let model = compiled(
        r#"
        (one:vertex{origin:true} {out: ~|:data {"first"}|~>})-|:control|->(:vertex);
        (two:vertex{origin:true} {out: ~|:data {"second"}|~>})-|:control|->(:vertex);
        /:all (a:vertex)-|:control|->(b:vertex)/ => (b {input: <~|(a).out|~});
        /:all (a:vertex)-|:control|->(b:vertex)/ => (a)-|:link|->(b);
        /:all (a:vertex{origin:true})/ => (a{marked:true});
        /:all (a:vertex{origin:true})/ => (a {result: a.props.origin});
    "#,
    );
    assert_eq!(model.edges.iter().filter(|e| e.wire.is_some()).count(), 2);
    for edge in model.edges.iter().filter(|e| e.wire.is_some()) {
        let wire = edge.wire.as_ref().unwrap();
        assert_eq!(model.bindings[wire.give.0].owner, edge.source);
        assert_eq!(model.bindings[wire.take.0].owner, edge.target);
    }
    assert_eq!(model.edges.iter().filter(|e| e.kind == "link").count(), 2);
    assert!(matches!(binding(&model, "one", "result").value, Value::Bool(true)));
    let error = compile("(a:vertex {held:1}); /:all (t:vertex)/ => (t {held:2});").unwrap_err();
    assert!(error.iter().any(|d| d.what.contains("cannot overwrite field")));
    let files = [
        bts_lang::semantics::Source {
            name: "rules.bt",
            text: "/:all (t:vertex)/ => (t {added:true});",
        },
        bts_lang::semantics::Source {
            name: "nodes.bt",
            text: "(a:vertex);",
        },
    ];
    let model = bts_lang::semantics::compile_files(&files, &PROVIDER, false).unwrap();
    assert!(matches!(binding(&model, "a", "added").value, Value::Bool(true)));
}

#[test]
fn shortest_pattern_keeps_all_ties_and_checks_every_matched_cost() {
    let graph = r#"+(road:edge{minutes: {type:"number"}})-|:extends|->(link);
        (a:vertex)-|first:road{minutes:1}|->(b:vertex)-|last:road{minutes:2}|->(c:vertex);
        (a)-|direct:road{minutes:5}, other:road{minutes:5}|->(c);"#;
    for (measure, expected) in [("true", vec!["direct", "other"]), (r#""minutes""#, vec!["first", "last"])] {
        let model = compiled(&format!(
            "{graph} (v:vars {{found: [.../:all{{shortest: {measure}}} (a)-|e:road[1..]|->(c)/.|e|]}});"
        ));
        let Value::Array(a) = &binding(&model, "v", "found").value else {
            panic!()
        };
        let ids = a
            .elem
            .iter()
            .map(|v| match v {
                bts_lang::ArrayElem::Item(Value::GraphRef { ref_id, .. }) => model.refs[ref_id.0].target,
                _ => panic!(),
            })
            .collect::<Vec<_>>();
        assert_eq!(ids, expected.iter().map(|n| model.names[*n]).collect::<Vec<_>>());
    }
    for property in ["missing", "dynamic", "text"] {
        let source = format!(
            r#"(a:vertex)-|:link{{dynamic: range(1,5), text:"slow"}}|->(b:vertex); (v:vars {{x: [.../:all{{shortest:"{property}"}} (a)-|e:link|->(b)/.|e|]}});"#
        );
        assert!(compile(&source).is_err());
    }
}

#[test]
fn pattern_shapes_match_shared_vertices_and_backward_trails() {
    let model = compiled(
        "(a:vertex)-|ab:link|->(b:vertex)-|bc:link|->(c:vertex); (a)-|ac:control|->(c);
        (v:vars {
            first: /:all (c)<-|:link[2]|-(n:vertex)/.(n),
            incoming: /:all (c)<-|e:control|-(a)/.|e|,
            shared: /:all (x:vertex)-|:link|->(y:vertex), (y)-|:link|->(z:vertex), (x)-|:control|->(z)/.(y),
            reuse: [.../:all (x:vertex)-|:link|->(y:vertex), (y)<-|:link|-(x)/.(x)],
        });",
    );
    for (key, expected) in [("first", "a"), ("shared", "b"), ("incoming", "ac")] {
        assert!(
            matches!(binding(&model,"v",key).value, Value::GraphRef { ref_id, .. } if model.refs[ref_id.0].target == model.names[expected])
        );
    }
    assert!(matches!(&binding(&model,"v","reuse").value, Value::Array(a) if a.elem.is_empty()));
    let model = compiled("(a:vertex)<-|toward_a:link|-(b:vertex);");
    assert_eq!(model.edges[0].source, model.names["b"]);
    assert_eq!(model.edges[0].target, model.names["a"]);
}

#[test]
fn pattern_union_and_absence_share_the_outer_bindings() {
    let graph = "(a:vertex)-|ab:control|->(b:vertex)-|bc:link|->(c:vertex);";
    let model = compiled(&format!(
        "{graph} (v:vars {{
        leaves: [.../:all (n:=vertex), /:none (n)-|:control|->(:vertex)/ /.(n)],
        union: [.../:any (a)-|:control|->(n:vertex), (b)-|:link|->(n:vertex), /.(n)],
        route: [.../:all (a) /:any[2] -|e:control|->(:vertex), -|e:link|->(:vertex), / /.|e|],
        absent: [.../:all (n:vertex)-|:control|->(m:vertex), /:none (n)-|:control|->(m)/ /.(n)],
    }});"
    ));
    for (key, count) in [("leaves", 2), ("union", 2), ("route", 2), ("absent", 0)] {
        assert!(
            matches!(&binding(&model, "v", key).value, Value::Array(a) if a.elem.len() == count),
            "{key}"
        );
    }
}

#[test]
fn none_groups_bind_local_names_for_their_filter() {
    let model = compiled(
        r#"+(road:edge{toll: {type: "number"}})-|:extends|->(link);
        +(town:vertex);
        (a:town)-|:road{toll: 5}|->(b:town);
        (b)-|:road{toll: 9}|->(c:town);
        (a)-|:road{toll: 9}|->(c);
        (v:vertex {
            dearest: [.../:all (:town)-|r:road|->(:town), /:none {filter: s.props.toll > r.props.toll} (:town)-|s:road|->(:town)/ /.|r|],
            calm: [.../:all (t:town), /:none {filter: s.props.toll > 5} (t)-|s:road|->(:town)/ /.(t)],
            ends: [.../:all (t:town), /:none (t)-|:road|->(next:town)/ /.(t)],
            nested: [.../:all (t:town), /:none {filter: s.props.toll == 9} /:all (t)-|s:road|->(:town)/ / /.(t)],
        });"#,
    );
    for (key, count) in [("dearest", 2), ("calm", 1), ("ends", 1), ("nested", 1)] {
        assert!(
            matches!(&binding(&model, "v", key).value, Value::Array(a) if a.elem.len() == count),
            "{key}"
        );
    }
    // a local name stays inside its group
    let errors = compile(
        "(a:vertex)-|:link|->(b:vertex); (v:vertex {found: /:all {select: n} (t:vertex), /:none (t)-|:link|->(n:vertex)/ /});",
    )
    .unwrap_err();
    assert!(errors.iter().any(|e| e.what.contains("capture `n`")), "{errors:#?}");
}

#[test]
fn elements_report_their_kind_by_definition_identity() {
    let model = compiled(
        r#"+(step:edge)-|:extends|->(link);
        +(ask:edge)-|:extends|->(step);
        +(town:vertex);
        +(route:split)-|:extends|->(exclusive);
        (a:town)-|first:ask|->(b:town);
        (c:vertex)-|second:ask|->(d:vertex);
        (b)-|third:step|->(a);
        (s:vertex)=|pick:route|=>[-|:control{guard: true}|->(t:vertex)];
        (s)=|plain:exclusive|=>[-|:control{guard: false}|->(t)];
        [(t)-|done:control|->]=|merge:multimerge|=>(u:vertex);
        (v:vertex {
            vertex: a.kind == b.kind,
            other_vertex: a.kind != c.kind,
            edge: |first|.kind == |second|.kind,
            derived: |first|.kind == |third|.kind,
            split: |pick|.kind == |plain|.kind,
            join: |merge|.kind == |merge|.kind,
            pairs: len(/:all {filter: e.kind == f.kind} (:vertex)-|e:step|->(:vertex), (:vertex)-|f:step|->(:vertex)/),
            property: {kind: "free"},
        });"#,
    );
    for (key, expected) in [
        ("vertex", true),
        ("other_vertex", true),
        ("edge", true),
        ("derived", false),
        ("split", false),
        ("join", true),
    ] {
        assert!(
            matches!(binding(&model, "v", key).value, Value::Bool(found) if found == expected),
            "{key}"
        );
    }
    for (source, what) in [
        ("(v:vertex {kind: 1});", "`kind` is reserved"),
        ("+(thing:vertex {kind: {type: \"string\"}});", "kind is reserved"),
        ("(a:vertex); (v:vertex {same: a.kind == \"vertex\"});", "operator `==`"),
    ] {
        let errors = compile(source).unwrap_err();
        assert!(errors.iter().any(|d| d.what.contains(what)), "{source}\n{errors:#?}");
    }
}

#[test]
fn pattern_trails_count_edges_and_constrain_each_group_repetition() {
    assert!(bts_lang::syntax::parse_expression("/:all (a) /:all[2] -|:link|->(:vertex)//").is_err());
    assert!(bts_lang::syntax::parse_expression("/:all (a) /:all[2] -|:link|->(:vertex)/ /").is_ok());
    let graph = "(a:vertex)-|ab:link, other:link|->(b:vars)-|ba:link|->(a);";
    for (pattern, edges) in [
        ("(a)-|e:link[2]|->(a)", vec![0, 2, 1]),
        ("(a)-|e:link[0]|->(a)", vec![]),
        ("(a)-|e:link[2..3]|->(b)", vec![0, 2, 1]),
        ("(a)-|e:link[4..]|->(a)", vec![]),
        ("(a)-|e:link[..1]|->(b)", vec![0, 1]),
        ("(a) /:all[2] -|e:link|->(:=vertex)/", vec![]),
        ("(a) /:all[2] -|e:link|->(:vars)-|:link|->(:vertex)/", vec![]),
        ("(a) /:all[1] -|e:link|->(:vars)-|:link|->(:vertex)/", vec![0, 1]),
        ("(a)-|e:link|->(b)-|:link|->(a)-|:link|->(b)-|:link|->(a)", vec![]),
    ] {
        let model = compiled(&format!("{graph} (v:vars {{found: [.../:all {pattern} /.|e|]}});"));
        let Value::Array(array) = &binding(&model, "v", "found").value else {
            panic!()
        };
        let found: Vec<_> = array
            .elem
            .iter()
            .map(|item| {
                let bts_lang::ArrayElem::Item(Value::GraphRef { ref_id, .. }) = item else {
                    panic!()
                };
                let bts_lang::ElementId::Edge(edge) = model.refs[ref_id.0].target else {
                    panic!()
                };
                edge.0
            })
            .collect();
        assert_eq!(found, edges, "{pattern}");
    }
    let model = compiled(
        "(a:vertex)-|:link|->(b:vertex)-|:link|->(c:vertex); (v:vars {found: [.../:all (a) /route:all[2] -|:link|->(n:vertex)/ /.(n)]});",
    );
    assert!(matches!(&binding(&model, "v", "found").value, Value::Array(a) if a.elem.len() == 2));
    compiled("(a:vertex); (v:vars {found: /:all[1000000000000] (n:=vertex)/.(n)});");
    let model = compiled("(a:vertex); (v:vars {found: /:all (a)-|:link[0..]|->(n:vertex)/.(n)});");
    assert!(
        matches!(&binding(&model, "v", "found").value, Value::GraphRef {ref_id, ..} if model.refs[ref_id.0].target == model.names["a"])
    );
}

#[test]
fn exact_two_edge_pattern_returns_both_edges_in_traversal_order() {
    let model = compiled(
        "(b:vertex)-|second:control|->(c:vertex); (a:vertex)-|first:control|->(b); (route:subgraph (a), (b), (c), /:all (a)-|e:control[2]|->(c)/.|e|);",
    );
    assert_eq!(model.subgraphs[0].edges, [bts_lang::EdgeId(1), bts_lang::EdgeId(0)]);
}

#[test]
fn counts_on_kinds_are_reserved_for_matching() {
    for (count, min, max) in [
        ("2..4", 2, Some(4)),
        ("1..", 1, None),
        ("0..", 0, None),
        ("..3", 0, Some(3)),
        ("3", 3, Some(3)),
    ] {
        let pattern = format!("/:all (n)-|:control[{count}]|->(next:vertex)/.(next)");
        let ExprKind::PatternRef(parsed) = bts_lang::syntax::parse_expression(&pattern).unwrap().kind else {
            panic!()
        };
        let bounds = pattern_step(&parsed, 0).edges[0].count.unwrap();
        assert_eq!((bounds.min, bounds.max), (min, max));
        let source = format!("(n:vertex {{held: [...{pattern}]}});");
        compiled(&source);
    }
    for count in ["", "..", "4..2", "-1", "0.5"] {
        assert!(bts_lang::syntax::parse_expression(&format!("/:all[{count}] (:vertex)/")).is_err());
    }
}

#[test]
fn graph_definitions_copy_their_local_paths_into_each_instance() {
    use bts_lang::semantics::{Source, compile_files};
    let instances = Source {
        name: "audit.bt",
        text: r#"
        (intake:vertex)-|:control|->(legal:review_flow)-|:control|->(finance:review_flow);
        (auditor:vertex)-|cross:link|->(legal).(check);
        (auditor)-|evidence:link|->(finance).|approved|;
        (auditor)-|copy:link|->(finance).(copy[1]);
    "#,
    };
    let definition = Source {
        name: "flows.bt",
        text: r#"+(review_flow:graph
        -|:entry|->(draft:vertex)-|:control|->(check:vertex)-|approved:control|->(approve:vertex)-|:exit|->,
        (copy[i in 0..1]:vertex),
    );"#,
    };
    for files in [[instances, definition], [definition, instances]] {
        let model = compile_files(&files, &PROVIDER, false).unwrap();
        let graph = |name: &str| &model.graphs[&model.names[name].vertex_end()];
        let legal = graph("legal");
        let finance = graph("finance");
        for name in ["draft", "check", "approve", "approved"] {
            assert_ne!(legal.names[name], finance.names[name]);
            assert!(!model.names.contains_key(name));
        }
        let edge = |name: &str| match model.names[name] {
            bts_lang::ElementId::Edge(e) => &model.edges[e.0],
            _ => panic!(),
        };
        assert_eq!(edge("cross").target, legal.names["check"]);
        assert_eq!(edge("evidence").target, finance.names["approved"]);
        assert_eq!(model.containers[&edge("copy").target], model.names["finance"].vertex_end());
        assert_eq!(model.vertices.len(), 14);
        assert_eq!(model.edges.len(), 13);
    }
    for source in [
        "+(a:graph (b:b)); +(b:graph (a:a)); (use:a);",
        "+(a:graph (inner:vertex)); (use:a); (inner);",
        "+(a:graph (inner:vertex)); (input:vertex)-|:control|->(use:a);",
    ] {
        assert!(compile(source).is_err(), "{source}");
    }
}

#[test]
fn subgraph_definitions_select_members_at_each_instance() {
    let source = r#"
        +(review:subgraph{team: {type: "string", required: true}} {label: {type: "string", value: self.props.team}});
        (a:vertex)-|e:link|->(b:vertex); (c:vertex);
        (legal:review{team: "legal"} (a), (b), |e|);
        (finance:review{team: "finance"} (c));
    "#;
    let model = compiled(source);
    assert_eq!(model.subgraphs.len(), 2);
    assert_eq!(
        model.subgraphs[0].vertices,
        [model.names["a"].vertex_end(), model.names["b"].vertex_end()]
    );
    assert_eq!(model.subgraphs[0].edges.len(), 1);
    assert_eq!(model.subgraphs[1].vertices, [model.names["c"].vertex_end()]);
    assert!(model.subgraphs[1].edges.is_empty());
    for name in ["legal", "finance"] {
        let vertex = &model.vertices[model.names[name].vertex_end().0];
        assert!(matches!(&model.bindings[vertex.fields[0].0].value,Value::Str(text) if text==name));
    }
    for bad in [
        "+(view:subgraph (a)); (a:vertex);",
        "+(view:subgraph); (a:vertex)-|e:link|->(b:vertex); (v:view (a), |e|);",
        "+(view:subgraph); (a:vertex); (v:view (a),(a));",
    ] {
        assert!(compile(bad).is_err(), "{bad}");
    }
}

#[test]
fn family_bounds_and_vertex_sets() {
    assert!(compiled("(empty[i in 3..2]:vertex);").vertices.is_empty());
    let model = compiled(
        r#"("team lead"[i in -1..1]:vertex); (staff:set ("team lead")); ("team lead"[-1])-|:link|->("team lead"[1]);"#,
    );
    assert_eq!(model.vertices[3].members.vertices.len(), 3);
    assert_eq!(model.edges[0].source.vertex_end().0, 0);
    assert_eq!(model.edges[0].target.vertex_end().0, 2);
    let edges = compiled("(root:vertex)-|wire[i in 0..2]:link|->(:vertex); |wire[i in 1..2]|-|:link|->(root);");
    assert_eq!(edges.edges.len(), 5);
    assert_eq!(edges.edges[3].source, bts_lang::ElementId::Edge(bts_lang::EdgeId(1)));
    assert_eq!(edges.edges[4].source, bts_lang::ElementId::Edge(bts_lang::EdgeId(2)));
    for source in [
        "(n[i in 0..999999999999999999]:vertex);",
        "(n[i in 0..500][j in 0..500]:vertex);",
    ] {
        assert!(
            compile(source)
                .unwrap_err()
                .iter()
                .any(|d| d.what.contains("index iterations"))
        );
    }
}

#[test]
fn index_bounds_are_constant_integer_expressions() {
    let model = compiled(r#"(lot[i in -1..len(["a", "b", "c"]) - 1]:vertex{zone: i});"#);
    assert_eq!(model.vertices.len(), 4);
    let names: Vec<_> = model.vertices.iter().filter_map(|vertex| vertex.name.as_deref()).collect();
    assert_eq!(names, ["lot[-1]", "lot[0]", "lot[1]", "lot[2]"]);
    // a later bracket reads the variable of an earlier one
    let triangle = compiled("(cell[i in 0..3][j in 0..i]:vertex); (cell[3][3])-|:link|->(cell[0][0]);");
    assert_eq!(triangle.vertices.len(), 10);
    let shifted = compiled("(cell[i in 0..max(1, 2)][j in i..i + 1]:vertex); (cell[2][3])-|:link|->(cell[0][0]);");
    assert_eq!(shifted.vertices.len(), 6);
    assert_eq!(
        compiled("(cell[i in 0..1][j in 0..${i == 0 ? 1 : 0} * 2]:vertex);")
            .vertices
            .len(),
        4
    );
    for (source, what) in [
        (
            "(lot[i in 0..range(1, 5)]:vertex);",
            "an index bound must be a constant integer",
        ),
        ("(lot[i in 0..2.5]:vertex);", "an index bound must be a constant integer"),
        (
            "(size:vertex {n: 3}); (lot[i in 0..size.n]:vertex);",
            "an index bound reads constants and earlier index variables",
        ),
        (
            "(cell[i in 0..j][j in 0..2]:vertex);",
            "an index bound reads constants and earlier index variables",
        ),
        (
            "(cell[i in 0..3][j in 0..i]:vertex); (cell[1][2])-|:link|->(cell[0][0]);",
            "unknown member of family",
        ),
    ] {
        let errors = compile(source).unwrap_err();
        assert!(errors.iter().any(|d| d.what.contains(what)), "{source}\n{errors:#?}");
    }
}

#[test]
fn graph_classes_constrain_the_selected_members_together() {
    let source = r#"+(flow:graph (a:vertex)-|:control|->(b:vertex),);
        (pipeline:flow{class:["tree","forest","dag","simple",{kind:"complete",on:"underlying-simple"}]});"#;
    let model = compiled(source);
    use bts_lang::GraphClass::*;
    assert_eq!(model.subgraphs[0].classes, [Tree, Forest, Dag, Simple, UnderlyingComplete]);
    for (change, failure) in [
        ("(c:vertex),", "complete graph"),
        ("(b)-|:control|->(a),", "cycle"),
        ("(a)-|:control|->(a),", "self-loops"),
        ("(a)-|:control|->(b),", "max_parallel"),
    ] {
        let invalid = source.replace("(b:vertex),", &format!("(b:vertex), {change}"));
        assert!(
            compile(&invalid).unwrap_err().iter().any(|d| d.what.contains(failure)),
            "{invalid}"
        );
    }
    assert!(compile(&source.replace("forest", "regular")).is_err());
    let deferred =
        compiled(r#"(a:vertex); (b:vertex); (selection:subgraph{class:["tree"], validate:"materialized"} (a),(b));"#);
    assert_eq!(deferred.subgraphs[0].classes, [Tree]);
    assert_eq!(deferred.subgraphs[0].validate, bts_lang::ValidationStage::Materialized);
}

#[test]
fn timed_control_edges_check_their_event_and_delay() {
    let source = r#"(start:vertex)-|:control{event:"paid", after:1.5, guard:true}|->(finish:vertex);"#;
    compiled(source);
    for invalid in [
        source.replace("1.5", "-1"),
        source.replace("1.5", "\"5s\""),
        source.replace("\"paid\"", "3"),
    ] {
        assert!(compile(&invalid).is_err(), "{invalid}");
    }
}

#[test]
fn a_call_cannot_wait_for_its_parent_to_finish() {
    let prefix = "+(nested:edge)-|:extends|->(calls);";
    for kind in ["calls", "nested"] {
        let source = format!("{prefix} (parent:vertex)-|:{kind}{{after:0}}|->(child:vertex);");
        let errors = compile(&source).unwrap_err();
        assert!(
            errors.iter().any(|e| e.what.contains("a call runs inside its source")),
            "{errors:?}"
        );
    }
}

#[test]
fn a_graph_definition_nothing_instantiates_has_its_body_checked() {
    let good = r#"+(ask:edge {content: {type: "string"}})-|:extends|->(action);
+(customer:graph
    -|:entry|->(opening:vertex)
        -|:ask {content: "hi"}|->(waiting:vertex)
            -|:exit|->,
)
    -|:emits|->(ask);"#;
    compiled(good);
    for (change, message) in [
        (r#"{content: "hi"}"#.replace("content", "wrong"), "unknown field `wrong`"),
        ("(waiting:vertex)".replace("vertex", "nokind"), "unknown vertex kind `nokind`"),
    ] {
        let from = if message.contains("field") {
            r#"{content: "hi"}"#
        } else {
            "(waiting:vertex)"
        };
        let errors = compile(&good.replace(from, &change)).unwrap_err();
        assert!(errors.iter().any(|error| error.what.contains(message)), "{errors:#?}");
        // each mistake is located in the definition and reported once
        assert_eq!(errors.len(), 1, "{errors:#?}");
    }
}

#[test]
fn a_named_transition_exposes_its_policies_and_requires_both_sides() {
    let source = r#"[(a:vertex)-|:control|->]=|gate:transition{join:"partial",count:1,split:"parallel"}|=>[-|:control|->(done:vertex)];
        (settings:vars {policy: |gate|.props.join});"#;
    let model = compiled(source);
    assert!(matches!(binding(&model,"settings","policy").value,Value::Str(ref p) if p == "partial"));
    let gate = &model.transitions[0];
    assert_eq!((gate.kind.as_str(), gate.name.as_deref()), ("transition", Some("gate")));
    assert_eq!(model.joins[gate.join.0].kind, "partial");
    assert_eq!(model.splits[gate.split.0].kind, "parallel");
    // transition is a construct, so its name is reserved and a definition can extend it
    assert!(compile("+(transition:vertex);").is_err());
    let declared = compiled(
        r#"+(vote:transition{join: {type: "string", default: "multimerge"}});
        [(a:vertex)-|:control|->]=|:vote|=>[-|:control|->(done:vertex)];"#,
    );
    let vote = &declared.transitions[0];
    assert!(vote.def.derives(kinds::Transition));
    assert_eq!(declared.joins[vote.join.0].kind, "multimerge");
    assert_eq!(declared.splits[vote.split.0].kind, "parallel");
    for bad in [
        source.replace("gate:transition", "gate:partial"),
        source.replace("[-|:control|->(done:vertex)]", "(done:vertex)"),
        source.replace("split:\"parallel\"", "split:\"partial\""),
        source.replace("join:\"partial\"", "join:\"exclusive\""),
    ] {
        assert!(compile(&bad).is_err(), "{bad}");
    }
}

#[test]
fn wire_connectors_bind_ports_and_keep_their_header() {
    let source = r#"
+(shipment:edge{batch: {type: "number"}})-|:extends|->(data);
(a:vertex {id: ~|:shipment {17}|~>}) -|:control|->(b:vertex {id: <~|receipt:shipment{batch: 3} (a).id|~});
(refs:vars {batch: |receipt|.props.batch, selected: /:all (a)-|w:shipment|->(b)/.|w|});
"#;
    let model = compiled(source);
    let bts_lang::ElementId::Edge(id) = model.names["receipt"] else {
        panic!()
    };
    let edge = &model.edges[id.0];
    assert_eq!(edge.kind, "shipment");
    let wire = edge.wire.as_ref().unwrap();
    assert_eq!(model.bindings[wire.give.0].owner, model.names["a"]);
    assert_eq!(model.bindings[wire.take.0].owner, model.names["b"]);
    let relay = r#"
(a:vertex {id: ~|"first hop":data {answer: 17}|~>})
    -|:control|->(b:vertex {ticket: <~|"first hop":data id|~>})
        -|:control|->(c:vertex {ticket: <~|second:data|~});
"#;
    let model = compiled(relay);
    for (name, giver, taker) in [("first hop", "a", "b"), ("second", "b", "c")] {
        let bts_lang::ElementId::Edge(id) = model.names[name] else {
            panic!()
        };
        let wire = model.edges[id.0].wire.as_ref().unwrap();
        assert_eq!(model.bindings[wire.give.0].owner, model.names[giver]);
        assert_eq!(model.bindings[wire.take.0].owner, model.names[taker]);
    }
    assert!(compile(&relay.replace(r#"<~|"first hop":data id"#, "<~|other:data id")).is_err());
    assert!(compile(&relay.replace("second:data", "second:control")).is_err());
    compiled("(a:vertex {id: ~|:data {true || false}|~>})-|:control|->(b:vertex {id: <~});");
    assert!(parse(r#"(a:vertex {id: ~|handoff:data|~> "outside"});"#).is_err());
    assert!(parse("(a:vertex {id: -{17}->});").is_err());
    assert!(parse("(a:vertex {id: <-{id}->});").is_err());
    assert!(compile("(a:vertex)~|:data|~>(b:vertex);").is_err());
    assert!(compile("(a:vertex)~|:control|~>(b:vertex);").is_err());
}

#[test]
fn wire_inputs_resolve_edge_identity_and_check_the_selected_ports() {
    for (decl, reference) in [
        ("handoff", "|handoff|"),
        ("handoff[i in 2..2]", "|handoff[2]|"),
        ("handoff", "(checkout).|handoff|"),
    ] {
        let source = format!(
            "(checkout:graph
            (giver:vertex {{quantity: ~|:data {{17}}|~>}})
                -|advance:control, {decl}:data, spare:data|->(receiver:vertex {{quantity: <~|inputs: [{{wire: {reference}, from: (giver).quantity}}]|~}})
        );"
        );
        let model = compiled(&source);
        let wire = model.edges.iter().find(|edge| edge.wire.is_some()).unwrap();
        let name = if decl == "handoff" { "handoff" } else { "handoff[2]" };
        assert_eq!(wire.name.as_deref(), Some(name));
        assert_eq!(model.bindings[wire.wire.as_ref().unwrap().take.0].path, ["quantity"]);
        for bad in [
            "(checkout).|missing|",
            "(checkout).(giver)",
            "|giver|",
            "(checkout).|advance|",
        ] {
            let invalid = source.replace(reference, bad);
            let errors = compile(&invalid).unwrap_err();
            assert!(
                errors
                    .iter()
                    .any(|error| &invalid[error.r#where.start..error.r#where.end] == bad),
                "{errors:?}"
            );
        }
    }
}

#[test]
fn a_scoped_wire_must_connect_the_selected_ports() {
    let source = "(checkout:graph
        (a:vertex {v: ~|:data {17}|~>})
            -|:control, handoff:data|->(b:vertex {v: <~|inputs: [{from: (a).v, wire: (checkout).|handoff|}]|~})
    );
    (returns:graph (a:vertex)-|handoff:data|->(b:vertex));";
    let model = compiled(source);
    let wired = model.edges.iter().position(|edge| edge.wire.is_some()).unwrap();
    assert_eq!(
        model.containers[&bts_lang::ElementId::Edge(bts_lang::EdgeId(wired))],
        model.names["checkout"].vertex_end()
    );
    let invalid = source.replace("(checkout).|handoff|", "(returns).|handoff|");
    let errors = compile(&invalid).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| &invalid[error.r#where.start..error.r#where.end] == "(returns).|handoff|")
    );
}

#[test]
fn obsolete_ports_fail_at_the_offending_token() {
    for (port, token) in [
        ("<-", "<-"),
        ("<~||~", "|~"),
        ("~|17|~>", "17"),
        ("~|:data 17|~>", "17"),
        ("~|:data {} {17}|~>", "{"),
        ("~|:data{batch: 3}{17}|~>", "{"),
    ] {
        let source = format!("(v:vertex {{id: {port}}});");
        let errors = parse(&source).unwrap_err();
        assert_eq!(&source[errors[0].r#where.start..errors[0].r#where.end], token);
    }
    assert!(compile("(a:node);").is_err());
    assert!(compile("+(town:node);").is_err());
}

#[test]
fn headers_place_properties_before_contents_in_each_wrapper() {
    for source in [
        "+(town:vertex{region: {type: \"string\"}} {name: {type: \"string\"}});",
        "(lot[i in 0..2]:vertex{tier: i} {label: i});",
        "(map:graph{title: \"map\"} -|enter:entry{}|->(a:vertex)-|leave:exit{}|->);",
        "(stops:set{} (a:vertex), (b:vertex));",
        "(route:subgraph{} (a), (b), |road|);",
        "(b)<-|road:link{}, lane:link{}|-(a);",
        "(a)=|branch:parallel{}|=>[-|move:control{}|->(b)];",
        "[|move|]=|finish:synchronize{}|=>(c);",
        "[|move|]=|advance:transition{join: \"synchronize\", split: \"parallel\"}|=>[-|:control|->(c)];",
        "(v:vars {routes: /route:all {} (a)-|r:link[2]{}|->(b)/});",
        "(v:vertex {box: ~|receipt:data {id: 17}|~>});",
    ] {
        parse(source).unwrap_or_else(|errors| panic!("{source}: {errors:?}"));
    }
}

#[test]
fn properties_hug_and_one_spaced_brace_group_is_the_body() {
    let hug = "properties hug the kind with no space, as in `kind{key: value}`, and one spaced brace group is the body";
    let spacing = "a body is separated from the properties by a space, as in `kind{key: value} {field: value}`";
    let inside = "a vertex body goes inside the parentheses, as in `(name:kind {field: value})`";
    let search =
        "`from` and `shortest` are properties of the quantifier, write them hugging it, as in `/:all{shortest: true} ...`";
    let query = "the query goes in the body after a space, as in `/:all {filter: ...} ...`, and only `from` and `shortest` hug the quantifier";
    let kinds = r#"+(tool:vertex{retries: {type: "number"}} {input: {type: "any"}});"#;
    for (source, message, at) in [
        // the form before this rule is refused where it is written
        ("(a:vertex {zone: 1} {label: 2});", hug, "{"),
        ("(a:vertex {label: 2}) {more: 3};", inside, "{"),
        ("(a:vertex) {label: 2};", inside, "{"),
        ("(a:vertex{zone: 1}{label: 2});", spacing, "{"),
        ("(a:vertex)-|:control {guard: true} {x: 1}|->(b:vertex);", hug, "{"),
        ("(a:vertex {id: ~|:data {} {17}|~>});", hug, "{"),
        ("(a:vertex {id: ~|:data{batch: 3}{17}|~>});", spacing, "{"),
        (
            "(a:vertex)-|:control|->(b:vertex {id: <~|:data {batch: 3} (a).id|~});",
            hug,
            "{",
        ),
        ("/:all (n:vertex)/ => (n) {extra: 1};", inside, "{"),
        ("(v:vars {found: /:all (n:vertex {marked: true})/});", hug, "{"),
        // a pattern keeps how it searches apart from what it asks
        (
            "(v:vars {found: /:all {shortest: true} (a:vertex)-|:link|->(b:vertex)/});",
            search,
            "shortest",
        ),
        (
            "(v:vars {found: /:all{select: a} (a:vertex)-|:link|->(b:vertex)/});",
            query,
            "select",
        ),
        // a name its kind declares elsewhere is told where it goes
        (
            "(a:vertex)-|:control {guard: true}|->(b:vertex);",
            "`guard` is a property of `control`, write `control{guard: ...}`",
            "guard",
        ),
        (
            "(a:vertex) =|:each {items: [1]}|=>[-|:control|->(b:vertex)];",
            "`items` is a property of `each`, write `each{items: ...}`",
            "items",
        ),
        (
            "(a:vertex)-|e:control|->(b:vertex); [|e|]=|:partial {count: 1}|=>(c:vertex);",
            "`count` is a property of `partial`, write `partial{count: ...}`",
            "count",
        ),
        (
            "(a:vertex); (g:subgraph {connected: \"weak\"} (a));",
            "`connected` is a property of `subgraph`, write `subgraph{connected: ...}`",
            "connected",
        ),
        (
            "(a:vertex)-|:control {note: 1}|->(b:vertex);",
            "only a vertex and an action have body fields",
            "note",
        ),
    ] {
        let found = located(source);
        assert_eq!(found, [(message.to_owned(), at.to_owned())], "{source}");
    }
    for (instance, message, at) in [
        (
            "(a:tool {retries: 2})",
            "`retries` is a property of `tool`, write `tool{retries: ...}`",
            "retries",
        ),
        (
            "(a:tool{input: 1})",
            "`input` is a field of `tool`, write it in the body, as in `tool {input: ...}`",
            "input",
        ),
    ] {
        let found = located(&format!("{kinds} {instance};"));
        assert_eq!(found, [(message.to_owned(), at.to_owned())], "{instance}");
    }
    // a kind cannot give one name both places, whether it writes both or inherits one of them
    for source in [
        r#"+(tool:vertex{name: {type: "string"}} {name: {type: "string"}});"#,
        r#"+(tool:vertex{name: {type: "string"}}); +(search:vertex {name: {type: "string"}})-|:extends|->(tool);"#,
        r#"+(named:schema{name: {type: "string"}})-|:on|->(vertex); +(tool:vertex {name: {type: "any"}})-|:has|->(named);"#,
        r#"+(named:schema{name: {type: "string"}} {name: {type: "string"}})-|:on|->(vertex);"#,
    ] {
        let found = located(source);
        assert_eq!(
            found,
            [(
                "`name` is declared as both a property and a field".to_owned(),
                "name".to_owned()
            )],
            "{source}"
        );
    }
    // every part is optional and the order is kind, bracket, properties, body
    let model = compiled(
        r#"
        +(tool:vertex{retries: {type: "number"}} {input: {type: "any"}});
        +(shipment:edge{batch: {type: "number"}})-|:extends|->(data);
        (bare:tool);
        (configured:tool{retries: 2});
        (filled:tool {input: 1});
        (both:tool{retries: 2} {input: 1})
            -|:control{guard: true}|->(sent:vertex {id: ~|wire:shipment{batch: 3} {17}|~>, none: ~|:data|~>})
                -|:control|->(got:vertex {id: <~|(sent).id|~, none: <~});
        (v:vars {
            hops: /:all{shortest: true} {select: r} (both)-|r:control[1..2]{guard: true}|->(:vertex)/,
        });
        "#,
    );
    assert_eq!(model.vertices[model.names["both"].vertex().unwrap().0].props.len(), 1);
    assert_eq!(model.vertices[model.names["both"].vertex().unwrap().0].fields.len(), 1);
    assert_eq!(model.vertices[model.names["filled"].vertex().unwrap().0].props.len(), 0);
}

#[test]
fn query_captures_an_edge_endpoint_by_identity() {
    let model = compiled(
        r#"
        (a:vertex)-|road:link|->(b:vertex);
        (policy:vertex)-|governs:link|->|road|;
        (q:vars {
            rows: /:all (policy)-|:link|->|r:link|/,
            from_row: q.rows[0].r,
            retrieved: /:all (policy)-|:link|->|r:link|/.|r|,
            known: /:all (policy)-|g:link|->|road|/.|g|,
        });
    "#,
    );
    let Value::Array(rows) = &binding(&model, "q", "rows").value else {
        panic!()
    };
    let [bts_lang::ArrayElem::Item(Value::Object(row))] = rows.elem.as_slice() else {
        panic!()
    };
    assert_eq!(row.elem.len(), 1);
    assert_eq!(row.elem[0].key, "r");
    for (value, name) in [
        (&row.elem[0].value, "road"),
        (&binding(&model, "q", "from_row").value, "road"),
        (&binding(&model, "q", "retrieved").value, "road"),
        (&binding(&model, "q", "known").value, "governs"),
    ] {
        let Value::GraphRef { ref_id, .. } = value else { panic!() };
        assert_eq!(model.refs[ref_id.0].target, model.names[name]);
    }
}

#[test]
fn endpoint_rows_preserve_each_matching_connection() {
    let model = compiled(
        r#"
        (a:vertex)-|north:link, south:link|->(b:vertex);
        (policy:vertex)-|:link|->|north|;
        (policy)-|:link|->|south|;
        (q:vars {
            rows: /:all (policy)-|:link|->|r:link|/,
            first: q.rows[0].r,
            second: q.rows[1].r,
            none: /:all (b)-|:link|->|r:link|/,
        });
    "#,
    );
    assert!(matches!(&binding(&model,"q","rows").value, Value::Array(rows) if rows.elem.len() == 2));
    assert!(matches!(&binding(&model,"q","none").value, Value::Array(rows) if rows.elem.is_empty()));
    for (field, name) in [("first", "north"), ("second", "south")] {
        assert!(
            matches!(binding(&model,"q",field).value, Value::GraphRef {ref_id,..} if model.refs[ref_id.0].target == model.names[name])
        );
    }
}

fn selected_instances(model: &bts_lang::Model, field: &str) -> Vec<bts_lang::ElementId> {
    let Value::Array(array) = &binding(model, "q", field).value else {
        panic!("expected array for {field}")
    };
    array
        .elem
        .iter()
        .map(|item| {
            let bts_lang::ArrayElem::Item(Value::GraphRef { ref_id, .. }) = item else {
                panic!("expected graph reference")
            };
            model.refs[ref_id.0].target
        })
        .collect()
}

#[test]
fn definition_patterns_use_declared_relationships_without_instances() {
    let source = r#"
        +(road:edge);
        +(toll_road:edge)-|:extends|->(road);
        (road:vertex);
        (q:vars {
            instances: /:all {select: r} |r:road|/,
            derived: /:all{from: "definitions"} {select: k} (k:edge)-|:extends|->(road)/,
            kinds: /:all{from: "definitions"} {select: k} (k:edge)/,
        });
    "#;
    let model = compiled(source);
    assert!(selected_instances(&model, "instances").is_empty());
    for (field, expected) in [("derived", vec!["toll_road"]), ("kinds", vec!["road", "toll_road"])] {
        let Value::Array(array) = &binding(&model, "q", field).value else {
            panic!()
        };
        let ids: Vec<_> = array
            .elem
            .iter()
            .map(|item| {
                let bts_lang::ArrayElem::Item(Value::DefinitionRef { target, .. }) = item else {
                    panic!()
                };
                let bts_lang::DefinitionElement::Kind(id) = model.definitions[target.0] else {
                    panic!()
                };
                id
            })
            .collect();
        assert_eq!(ids, expected.iter().map(|name| model.kind_names[*name]).collect::<Vec<_>>());
    }
    for query in [
        "/:all |r:raod|/",
        "/:all |r:road|-|:raod|->(:vertex)/",
        "/:all |r:road| /:any -|:link|->(:raod)/ /",
    ] {
        let bad = format!("{source} (bad:vars {{matches: {query}}});");
        let errors = compile(&bad).unwrap_err();
        assert!(
            errors.iter().any(|e| &bad[e.r#where.start..e.r#where.end] == "raod"),
            "{errors:?}"
        );
    }
}

#[test]
fn kind_constraints_include_descendants_and_exact_repetitions() {
    let model = compiled(
        r#"
        +(town:vertex);
        +(city:vertex)-|:extends|->(town);
        +(road:edge)-|:extends|->(link);
        +(toll_road:edge)-|:extends|->(road);
        (a:town)-|one:road|->(b:city)-|two:road|->(c:vertex);
        (b)-|toll:toll_road|->(c);
        (q:vars {
            towns: /:all {select:t} (t:town)/,
            exact_towns: /:all {select:t} (t:=town)/,
            roads: /:all {select:r} |r:road|/,
            exact_roads: /:all {select:r} |r:=road|/,
            pairs: [.../:all (a)-|r:=road[2]|->(c)/.|r|],
            ends: /:all {select:t} (a)-|r:road[2]|->(t:vertex)/,
        });
    "#,
    );
    for (field, names) in [
        ("towns", vec!["a", "b"]),
        ("exact_towns", vec!["a"]),
        ("roads", vec!["one", "two", "toll"]),
        ("exact_roads", vec!["one", "two"]),
        ("pairs", vec!["one", "two"]),
        ("ends", vec!["c", "c"]),
    ] {
        assert_eq!(
            selected_instances(&model, field),
            names.iter().map(|name| model.names[*name]).collect::<Vec<_>>(),
            "{field}"
        );
    }
    assert!(compile("(a:=vertex);").is_err());
}

#[test]
fn endpoint_patterns_keep_junctions_scoped_members_and_indexed_edges() {
    let model = compiled(
        r#"
        (a:vertex)=|fork:parallel|=>[-|first:control|->(b:vertex)];
        [|first|]=|gate:synchronize|=>(ready:vertex);
        (policy:vertex)-|controls:link|->|gate|;
        (policy)-|allows:link|->|fork|;
        (g:graph (a:vertex), (b:vertex), (a)-|road[i in 0..1]:link|->(b),
            (q:vars {local: /:all {select:r} |r:link|/}));
        (policy)-|scoped:link|->(g).|road[1]|;
        (q:vars {
            join: /:all (policy)-|:link|->|j:synchronize|/.|j|,
            join_edge: /:all (policy)-|g:link|->|gate|/.|g|,
            split: /:all |s:split|<-|:link|-(policy)/.|s|,
            member: /:all (policy)-|r:link|->(g).|road[1]|/.|r|,
            indexed: /:all {select:r} (g).|road[1]|<-|r:link|-(policy)/,
            targets: /:all {select:r} (policy)-|:link|->|r:link|/,
            local_roads: /:all {select:r} (map:graph), (map).(a)-|r:link|->(map).(b)/,
            captured_member: /:all {select:r} (map:graph), (map).|road[1]|<-|r:link|-(policy)/,
            visible: /:all {select:r} |r:link|/,
        });
        /:all (policy)-|:link|->|j:synchronize|/ => (ready)-|copy:link|->|j|;
    "#,
    );
    for (field, name) in [
        ("join", "gate"),
        ("join_edge", "controls"),
        ("split", "fork"),
        ("member", "scoped"),
    ] {
        assert!(
            matches!(binding(&model,"q",field).value, Value::GraphRef {ref_id,..} if model.refs[ref_id.0].target == model.names[name])
        );
    }
    assert_eq!(selected_instances(&model, "indexed"), [model.names["scoped"]]);
    let roads = &model.vertices[model.names["g"].vertex_end().0].members.edges;
    let roads: Vec<_> = roads.iter().copied().map(bts_lang::ElementId::Edge).collect();
    assert_eq!(selected_instances(&model, "targets"), [roads[1]]);
    assert_eq!(selected_instances(&model, "local_roads"), roads);
    assert_eq!(selected_instances(&model, "captured_member"), [model.names["scoped"]]);
    assert_eq!(
        selected_instances(&model, "visible"),
        [
            model.names["controls"],
            model.names["allows"],
            model.names["scoped"],
            model.names["copy"]
        ]
    );
    let bts_lang::ElementId::Edge(id) = model.names["copy"] else {
        panic!()
    };
    assert_eq!(model.edges[id.0].target, model.names["gate"]);
}

#[test]
fn hyperedge_filter_selects_edge_identity_and_preserves_declared_kinds() {
    let model = compiled(
        r#"
        (s:set (a:vertex), (b:vertex))-|send:control|->(t:set (c:vertex));
        (s)-|pair:link|-(t);
        (s)-|explicit:hyperedge|->(t);
        (h:hyperedge)-|:incidence|-(a);
        (h)-|:incidence|-(b);
        (a)-|ordinary:control|->(b);
        (q:vars {
            reps: /:all {select:h} (h:hyperedge)/,
            controls: /:all {filter: e.hyperedge, select: e} |e:control|/,
            edges: /:all {filter: e.hyperedge, select: e} |e:edge|/,
            typed: /:all {select:e} |e:hyperedge|/,
            set_ends: /:all {select:s} (s:set)-|:control|->(t)/,
            ordinary: |ordinary|.hyperedge,
        });
    "#,
    );
    for (field, names) in [
        ("reps", vec!["h"]),
        ("controls", vec!["send"]),
        ("edges", vec!["send", "pair", "explicit"]),
        ("typed", vec!["explicit"]),
        ("set_ends", vec!["s"]),
    ] {
        assert_eq!(
            selected_instances(&model, field),
            names.iter().map(|name| model.names[*name]).collect::<Vec<_>>()
        );
    }
    assert!(matches!(binding(&model, "q", "ordinary").value, Value::Bool(false)));
    assert_eq!((model.vertices.len(), model.edges.len()), (7, 6));
    assert_eq!(model.edges[0].kind, "control");
    assert_eq!(model.edges[1].kind, "link");
    assert_eq!(model.edges[0].direction, bts_lang::Direction::Directed);
    assert_eq!(model.edges[1].direction, bts_lang::Direction::Undirected);
}

#[test]
fn complete_predicates_on_a_directed_triangle_preserve_the_authored_cycle() {
    let graph = r#"(g:graph{class:[CLASS]} (a:vertex)-|ab:link|->(b:vertex)-|bc:link|->(c:vertex)-|ca:link|->(a),);"#;
    for name in ["complete", "complete-digraph"] {
        let source = graph.replace("CLASS", &format!(r#""{name}""#));
        assert!(compile(&source).unwrap_err().iter().any(|d| d.what.contains(name)));
    }
    let projection = r#"{kind:"complete",on:"underlying-simple"}"#;
    let model = compiled(&graph.replace("CLASS", projection));
    let edges: Vec<_> = model
        .edges
        .iter()
        .map(|e| {
            assert_eq!(e.direction, bts_lang::Direction::Directed);
            (
                e.name.as_deref().unwrap(),
                model.vertices[e.source.vertex_end().0].name.as_deref().unwrap(),
                model.vertices[e.target.vertex_end().0].name.as_deref().unwrap(),
            )
        })
        .collect();
    assert_eq!(edges, [("ab", "a", "b"), ("bc", "b", "c"), ("ca", "c", "a")]);
    assert!(
        compile(&graph.replace("CLASS", &format!(r#"{projection},"dag""#)))
            .unwrap_err()
            .iter()
            .any(|d| d.what.contains("cycle"))
    );
}

#[test]
fn complete_classes_check_orientation_loops_multiplicity_and_coverage() {
    let directed = "(a)-|:link|->(b), (b)-|:link|->(c), (c)-|:link|->(a),";
    let reverse = "(b)-|:link|->(a), (c)-|:link|->(b), (a)-|:link|->(c),";
    let triangle = directed.replace("->", "-");
    let digraph = format!("{directed}{reverse}");
    for (edges, complete, arcs, projected) in [
        (triangle.clone(), true, false, true),
        (digraph.clone(), false, true, true),
        (triangle.replace("(c)-|:link|-(a),", ""), false, false, false),
        (digraph.replace("(b)-|:link|->(a),", ""), false, false, true),
        (format!("{triangle}(a)-|:link|-(a),"), false, false, true),
        (format!("{digraph}(c)-|:link|->(c),"), false, false, true),
        (format!("{triangle}(b)-|:link|-(a),"), false, false, true),
        (format!("{digraph}(a)-|:link|->(b),"), false, false, true),
        (format!("{triangle}(a)-|:link|->(b),"), false, false, true),
        (format!("{digraph}(a)-|:link|-(b),"), false, false, true),
    ] {
        for (predicate, valid) in [
            (r#""complete""#, complete),
            (r#""complete-digraph""#, arcs),
            (r#"{kind:"complete",on:"underlying-simple"}"#, projected),
        ] {
            let source = format!("(g:graph{{class:[{predicate}]}} (a:vertex),(b:vertex),(c:vertex),{edges});");
            let result = compile(&source);
            assert_eq!(result.is_ok(), valid, "{source} {:?}", result.err());
        }
    }
}

#[test]
fn supplied_parts_assign_kinds_and_only_coloring_requires_independence() {
    let source = r#"+(place:vertex); +(leaf:vertex)-|:extends|->(place); +(activity:vertex);
        (g:graph{partition:["place","activity"]} (a:leaf)<-|:link|-(b:place), (c:activity),);"#;
    compiled(source);
    compiled(&source.replace(r#"partition:["place","activity"]"#, r#"class:["bipartite"]"#));
    for class in [r#""bipartite""#, r#""multipartite""#, r#"{kind:"multipartite", k:2}"#] {
        let with_class = source.replace("partition:", &format!("class:[{class}], partition:"));
        assert!(
            compile(&with_class)
                .unwrap_err()
                .iter()
                .any(|d| d.what.contains("different groups"))
        );
        compiled(&with_class.replace("b:place", "b:activity"));
    }
    for parts in [r#"["leaf","place","activity"]"#, r#"["place"]"#] {
        let invalid = source.replace(r#"["place","activity"]"#, parts);
        assert!(compile(&invalid).unwrap_err().iter().any(|d| d.what.contains("exactly one")));
    }
    for (property, message) in [
        (
            r#"class:[{kind:"multipartite", k:3}], partition:["place","activity"]"#,
            "agree",
        ),
        (r#"class:["multipartite"]"#, "requires k"),
        (r#"class:["bipartite"], partition:["place"]"#, "two supplied parts"),
    ] {
        assert!(
            compile(&source.replace(r#"partition:["place","activity"]"#, property))
                .unwrap_err()
                .iter()
                .any(|d| d.what.contains(message))
        );
    }
    for k in ["0", "-1", "1.5", r#""3""#, "true"] {
        let invalid = source.replace(
            r#"partition:["place","activity"]"#,
            &format!(r#"class:[{{kind:"multipartite", k:{k}}}]"#),
        );
        assert!(
            compile(&invalid)
                .unwrap_err()
                .iter()
                .any(|d| d.what.contains("positive integer"))
        );
    }
}

#[test]
fn coloring_checks_each_component_and_backtracks_when_three_colors_suffice() {
    let path = "(a)-|:link|->(b),(c)-|:link|->(b),";
    let triangle = format!("{path}(a)-|:link|-(c),");
    let backtracking = "(a)-|:link|-(c),(a)-|:link|-(e),(a)-|:link|-(f),(b)-|:link|-(c),(b)-|:link|-(d),
        (b)-|:link|-(g),(c)-|:link|-(e),(d)-|:link|-(f),(e)-|:link|-(g),(f)-|:link|-(g),";
    let vertices = "(a:vertex),(b:vertex),(c:vertex),(d:vertex),(e:vertex),(f:vertex),(g:vertex),";
    for (edges, two, three) in [
        (format!("{path}(e)-|:link|-(d),(a)-|:link|->(b),"), true, true),
        (triangle.clone(), false, true),
        (
            format!("{triangle}(d)-|:link|-(a),(d)-|:link|-(b),(d)-|:link|-(c),"),
            false,
            false,
        ),
        (format!("{path}(e)-|:link|->(e),"), false, false),
        (format!("{path}(e)-|:link|-(e),"), false, false),
        // First-fit in descending degree order needs a fourth color here.
        (backtracking.to_owned(), false, true),
    ] {
        for (class, valid) in [
            (r#""bipartite""#, two),
            (r#"{kind:"multipartite",k:2}"#, two),
            (r#"{kind:"multipartite",k:3}"#, three),
        ] {
            let source = format!("(net:graph{{class:[{class}]}} {vertices}{edges});");
            assert_eq!(compile(&source).is_ok(), valid, "{source}");
        }
    }
}

#[test]
fn mixed_degree_bounds_count_all_incident_ends() {
    let graph = "(g:graph{BOUNDS} (a:vertex),(b:vertex),(a)-|:link|->(a),(b)-|:link|-(b),(b)-|:link|->(a),(b)-|:link|->(a),(a)-|:link|-(b),);";
    // a has (3, 1, 5) and b has (0, 2, 5).
    for (name, min, max) in [("indegree", 0, 3), ("outdegree", 1, 2), ("degree", 5, 5)] {
        compiled(&graph.replace("BOUNDS", &format!("{name}:{{min:{min},max:{max}}}")));
        for bound in [format!("min:{}", min + 1), format!("max:{}", max - 1)] {
            assert!(
                compile(&graph.replace("BOUNDS", &format!("{name}:{{{bound}}}")))
                    .unwrap_err()
                    .iter()
                    .any(|d| d.what.contains(name))
            );
        }
    }
}

#[test]
fn ordinary_predicates_identify_the_higher_order_edge() {
    for (definitions, members) in [
        ("(s:set (a:vertex))-|special:link|->(b:vertex);", "(s),(b),|special|"),
        (
            "(a:vertex)-|road:link|->(b:vertex); (b)-|special:link|->|road|;",
            "(a),(b),|road|,|special|",
        ),
    ] {
        for (property, predicate) in [
            (r#"class:["complete"]"#, "complete"),
            (r#"connected:"weak""#, "connected"),
            ("degree:{min:0}", "degree"),
        ] {
            let source = format!("{definitions} (selected:subgraph{{{property}}} {members});");
            let errors = compile(&source).unwrap_err();
            assert!(
                errors.iter().any(|d| d.what.contains(predicate)
                    && d.what.contains("special")
                    && source[d.r#where.start..d.r#where.end].contains("special")),
                "{errors:?}"
            );
        }
    }
    compiled(
        r#"(r:hyperedge); (a:vertex)-|one:incidence|-(r)-|two:incidence|-(b:vertex);
        (selection:subgraph{class:["tree","bipartite"]} (a),(r),(b),|one|,|two|);"#,
    );
}

#[test]
fn graph_and_subgraph_publish_the_same_structural_obligations() {
    for stage in ["definition", "materialized", "both"] {
        for property in [r#"connected:"weak""#, "degree:{min:1,max:1}"] {
            let source = format!(
                r#"(g:graph{{validate:"{stage}",{property}}} (a:vertex)-|ab:link|->(b:vertex),);
                (s:subgraph{{validate:"{stage}",{property}}} (g).(a),(g).(b),(g).|ab|);"#
            );
            let model = compiled(&source);
            let [graph, selection] = model.subgraphs.as_slice() else {
                panic!("missing selections")
            };
            assert_eq!(graph.validate, selection.validate);
            assert_eq!(graph.connected, selection.connected);
            assert_eq!(graph.degree, selection.degree);
            assert_eq!(graph.vertices, selection.vertices);
            assert_eq!(graph.edges, selection.edges);
        }
    }
}

fn query_items(value: &Value) -> Vec<&Value> {
    let Value::Array(a) = value else {
        panic!("expected array, got {value:?}")
    };
    a.elem
        .iter()
        .map(|v| match v {
            bts_lang::ArrayElem::Item(v) => v,
            _ => panic!("expected an item"),
        })
        .collect()
}

fn query_field<'a>(row: &'a Value, key: &str) -> &'a Value {
    let Value::Object(o) = row else {
        panic!("expected record, got {row:?}")
    };
    &o.elem.iter().find(|f| f.key == key).unwrap().value
}

fn query_target(model: &bts_lang::Model, value: &Value) -> bts_lang::ElementId {
    let Value::GraphRef { ref_id, .. } = value else {
        panic!("expected reference, got {value:?}")
    };
    model.refs[ref_id.0].target
}

#[test]
fn parallel_road_query_preserves_match_records() {
    let model = compiled(
        r#"
        +(town:vertex);
        (origin:vertex)-|north:link, south:link|->(b:town);
        (q:vars {
            rows: /:all (origin)-|road:link|->(town:town)/,
            towns: /:all {select: town} (origin)-|road:link|->(town:town)/,
            unique: /:all {select: town, distinct: true} (origin)-|road:link|->(town:town)/,
            grouped: /:all {group: town} (origin)-|road:link|->(town:town)/
        });
    "#,
    );
    let items = |name| query_items(&binding(&model, "q", name).value);
    let check_rows = |rows: Vec<&Value>| {
        assert_eq!(rows.len(), 2);
        for (row, road) in rows.into_iter().zip(["north", "south"]) {
            assert_eq!(query_target(&model, query_field(row, "town")), model.names["b"]);
            assert_eq!(query_target(&model, query_field(row, "road")), model.names[road]);
        }
    };
    check_rows(items("rows"));
    for (name, count) in [("towns", 2), ("unique", 1)] {
        assert_eq!(
            items(name).iter().map(|v| query_target(&model, v)).collect::<Vec<_>>(),
            vec![model.names["b"]; count]
        );
    }
    let grouped = items("grouped");
    assert_eq!(grouped.len(), 1);
    assert_eq!(query_target(&model, query_field(grouped[0], "town")), model.names["b"]);
    check_rows(query_items(query_field(grouped[0], "members")));
}

#[test]
fn busiest_destinations_group_by_identity_and_order_selected_fields() {
    let model = compiled(
        r#"
        +(town:vertex {name:{type:"string"}});
        +(road:edge{minutes:{type:"number"}});
        (origin:vertex)-|a1:road{minutes:20}, a2:road{minutes:8}, a3:road{minutes:1}|->(a:town {name:"West"});
        (origin)-|b1:road{minutes:2}, b2:road{minutes:1}, b3:road{minutes:7}|->(b:town {name:"East"});
        (origin)-|c1:road{minutes:1}, c2:road{minutes:2}, c3:road{minutes:22}|->(c:town {name:"East"});
        (origin)-|d1:road{minutes:11}, d2:road{minutes:12}, d3:road{minutes:13}, d4:road{minutes:14}|->(d:town {name:"South"});
        (report:vars {
            busiest: /:all {
                limit:5, having: routes >= 3, order:[{desc:routes},{asc:destination.name}],
                select:{destination:town, routes:count(), roads:collect(road)},
                group:town, filter:road.props.minutes <= 20
            } (origin)-|road:road|->(town:town)/,
            by_name: /:all {group:town.name, select:{city:name,routes:count()}, order:[{desc:routes}],
                filter:road.props.minutes <= 20} (origin)-|road:road|->(town:town)/,
            composite: /:all {group:{city:town.name,cost:road.props.minutes},select:{city:city,cost:cost,n:count()},
                having:n>1} (origin)-|road:road|->(town:town)/,
            first: report.busiest[:1][0].destination,
            tied: /:all {select:town,limit:2,distinct:true,order:[{asc:0}]} (origin)-|road:road|->(town:town)/,
            first_cost: /:all {select:town, distinct:true, order:[{asc:road.props.minutes}]} (origin)-|road:road|->(town:town)/,
            empty: /:all {limit:0} (town:town)/
        });
    "#,
    );
    let items = |name| query_items(&binding(&model, "report", name).value);
    let rows = items("busiest");
    assert_eq!(rows.len(), 3);
    for (row, (town, roads)) in rows.iter().zip([
        ("d", &["d1", "d2", "d3", "d4"][..]),
        ("b", &["b1", "b2", "b3"][..]),
        ("a", &["a1", "a2", "a3"][..]),
    ]) {
        assert_eq!(query_target(&model, query_field(row, "destination")), model.names[town]);
        assert!(matches!(query_field(row, "routes"), Value::Num(bts_lang::Number::Int(n)) if *n == roads.len() as i64));
        assert_eq!(
            query_items(query_field(row, "roads"))
                .into_iter()
                .map(|v| query_target(&model, v))
                .collect::<Vec<_>>(),
            roads.iter().map(|r| model.names[*r]).collect::<Vec<_>>()
        );
    }
    assert_eq!(
        query_target(&model, &binding(&model, "report", "first").value),
        model.names["d"]
    );
    let names = items("by_name");
    assert_eq!(names.len(), 3);
    assert!(matches!(query_field(names[0],"city"),Value::Str(s) if s=="East"));
    assert!(matches!(
        query_field(names[0], "routes"),
        Value::Num(bts_lang::Number::Int(5))
    ));
    let groups = items("composite");
    assert_eq!(groups.len(), 2);
    for row in groups {
        assert!(matches!(query_field(row,"city"),Value::Str(s) if s=="East"));
        assert!(matches!(query_field(row, "n"), Value::Num(bts_lang::Number::Int(2))));
    }
    assert_eq!(
        items("tied").into_iter().map(|v| query_target(&model, v)).collect::<Vec<_>>(),
        [model.names["a"], model.names["b"]]
    );
    assert_eq!(
        items("first_cost")
            .into_iter()
            .map(|v| query_target(&model, v))
            .collect::<Vec<_>>(),
        ["c", "b", "d", "a"].map(|name| model.names[name])
    );
    assert!(items("empty").is_empty());
}

#[test]
fn query_empty_aggregates_and_invalid_projections() {
    let model = compiled(
        r#"
        +(road:edge);
        (q:vars {
            n: /:all {select:count()} |road:road|/,
            roads: /:all {select:collect(road)} |road:road|/,
            grouped: /:all {group:road,select:count()} |road:road|/
        });
    "#,
    );
    let items = |name| query_items(&binding(&model, "q", name).value);
    assert!(matches!(items("n")[..], [Value::Num(bts_lang::Number::Int(0))]));
    assert_eq!(items("roads").len(), 1);
    assert!(query_items(items("roads")[0]).is_empty());
    assert!(items("grouped").is_empty());
    for (query, diagnostic) in [
        ("/:all {select:{road:r,n:count()}} |r:link|/", "requires aggregation"),
        ("/:all {group:t, select:r} (a)-|r:link|->(t:vertex)/", "requires aggregation"),
        ("/:all {group:{members:r}} |r:link|/", "collides"),
        ("/:any {select:r} |r:data|, |s:control|/", "may be absent"),
        ("/:all {limit:-1} |r:data|/", "nonnegative integer"),
        ("/:all {limit:1.5} |r:data|/", "nonnegative integer"),
    ] {
        let source = format!("(a:vertex)-|x:link|->(b:vertex); (q:vars {{v:{query}}});");
        assert!(
            compile(&source).unwrap_err().iter().any(|e| e.what.contains(diagnostic)),
            "{query}"
        );
    }
    for prop in ["group:t", "select:t", "having:true", "distinct:true", "order:[]", "limit:0"] {
        let source = format!("(q:vars {{v:/:all (a:vertex) /:all {{{prop}}} -|:link|->(t:vertex)/ /}});");
        assert!(
            compile(&source).unwrap_err().iter().any(|e| e.what.contains("outer pattern")),
            "{prop}"
        );
    }
}

#[test]
fn filtered_diamond_preserves_both_ordered_routes_and_branch_bindings() {
    let model = compiled(
        r#"
        +(road:edge{open:{type:"boolean",default:true}});
        (west_fork:vertex)-|finish_l:road|->(town:vertex);
        (east_fork:vertex)-|finish_r:road|->(town);
        (origin:vertex{start:true})-|closed:road{open:false}|->(town);
        (origin)-|first_l:road{open:true}|->(west_fork);
        (origin)-|first_r:road{open:true}|->(east_fork);
        (q:vars {
            paths: /route:all{shortest:true} {filter: road[0].props.open} (origin)-|road:road[1..]|->(town)/,
            branches: /:all (origin) /west:all -|:road|->(west_fork)-|:road|->(town)/,
                (origin) /east:all -|:road|->(east_fork)-|:road|->(town)/ /,
            nested: /:all (o:vertex{start:true}) /p:all{shortest:true} {filter:o.props.start && road[0].props.open}
                -|road:road[1..]|->(town)/ /
        });

    "#,
    );
    let paths = |name| query_items(&binding(&model, "q", name).value);
    let targets = |row, key| {
        query_items(query_field(row, key))
            .into_iter()
            .map(|v| query_target(&model, v))
            .collect::<Vec<_>>()
    };
    let expected = [
        ["origin", "first_l", "west_fork", "finish_l", "town"],
        ["origin", "first_r", "east_fork", "finish_r", "town"],
    ];
    for (name, key) in [("paths", "route"), ("nested", "p")] {
        let rows = paths(name);
        assert_eq!(rows.len(), 2);
        for (row, path) in rows.into_iter().zip(expected) {
            assert_eq!(targets(row, key), path.map(|n| model.names[n]));
            assert_eq!(targets(row, "road"), [model.names[path[1]], model.names[path[3]]]);
        }
    }
    let branches = paths("branches");
    assert_eq!(branches.len(), 1);
    for (key, path) in ["west", "east"].into_iter().zip(expected) {
        assert_eq!(targets(branches[0], key), path.map(|n| model.names[n]));
    }
}

#[test]
fn query_selectors_check_element_category_membership_and_cardinality() {
    let graph = "(a:vertex)-|x:control, y:control|->(b:vertex);";
    let model = compiled(&format!(
        "{graph}
        (view:subgraph (a), /:all {{select:r.target}} (a)-|r:control|->(b)/, /:all (a)-|r:control|->(b)/.|r|);
        [/:all {{select:r}} (a)-|r:control|->(b)/]=|gate:synchronize|=>(done:vertex);
        (done)-|last:link|->(/:all {{select:r.target}} (a)-|r:control|->(b)/);"
    ));
    assert_eq!(model.subgraphs[0].edges, model.joins[0].inputs);
    assert_eq!(model.joins[0].inputs.len(), 2);
    for use_site in [
        "(v:subgraph /:all (t:vertex)/);",
        "(v:subgraph /:all {select:r} |r:control|/);",
        "[/:all {select:r.target} |r:control|/]=|gate:synchronize|=>(done:vertex);",
        "(a)-|:link|->(/:all {select:t} (t:vertex)/);",
        "(a)-|:link|->(/:all {select:r} |r:control|/);",
    ] {
        assert!(compile(&format!("{graph} {use_site}")).is_err(), "{use_site}");
    }
}

#[test]
fn a_rule_leaves_one_binding_for_each_field() {
    // a rule lowers fields before and after it applies, and a port's wire must name the binding its field has
    let model =
        compiled("(a:vertex {id: ~|:data {1}|~>})-|:control|->(b:vertex {id: <~}); /:all (t:vertex)/ => (t {note: 1});");
    let mut seen = std::collections::HashSet::new();
    for binding in &model.bindings {
        assert!(
            seen.insert((binding.owner, binding.property, binding.path.clone())),
            "{binding:?}"
        );
    }
    let wire = model.edges.iter().find_map(|edge| edge.wire.as_ref()).unwrap();
    let taker = model.names["b"].vertex().unwrap();
    assert!(model.vertices[taker.0].fields.contains(&wire.take));
}
