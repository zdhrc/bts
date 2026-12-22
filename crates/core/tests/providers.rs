use bts_core::providers::braintrust::mocking::compile;
use bts_core::{
    mocking::{Consumer, Function, Helper, ScorerLang, code, data},
    providers::{Bundle, CodeProvider, Contributor, DataProvider, Guidance, Provider, With, braintrust, conformance, world},
    selection::filter::WriteFilter,
};
use std::{
    cell::RefCell,
    convert::Infallible,
    error::Error as _,
    fmt,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

struct Archive;

impl Bundle for Archive {
    const ID: &'static str = "archive";
}

struct ArchiveConfig {
    capacity: usize,
}

struct ArchiveClient {
    capacity: usize,
    names: RefCell<Vec<String>>,
}

struct ArchiveFormat;
struct ArchiveRows(Vec<String>);

impl data::AttachmentFormat for ArchiveFormat {}

impl data::Format for ArchiveFormat {
    type Output = ArchiveRows;
    type Error = Infallible;

    fn encode(&self, batch: &data::EventBatch) -> Result<ArchiveRows, Infallible> {
        Ok(ArchiveRows(batch.events.iter().map(|event| event.name.clone()).collect()))
    }
}

struct ArchiveSink<'a>(&'a ArchiveClient);

impl data::Sink for ArchiveSink<'_> {
    type Input = ArchiveRows;
    type Receipt = usize;
    type Error = ArchiveError;

    fn send(&self, rows: &ArchiveRows) -> Result<usize, ArchiveError> {
        let mut names = self.0.names.borrow_mut();
        if names.len() + rows.0.len() > self.0.capacity {
            return Err(ArchiveError::Full);
        }
        names.extend(rows.0.iter().cloned());
        Ok(names.len())
    }
}

#[derive(Debug, PartialEq)]
enum ArchiveError {
    InvalidCapacity,
    Full,
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCapacity => formatter.write_str("archive capacity must be positive"),
            Self::Full => formatter.write_str("archive is full"),
        }
    }
}

impl std::error::Error for ArchiveError {}

impl DataProvider for Archive {
    type Config = ArchiveConfig;
    type Client = ArchiveClient;
    type ClientError = ArchiveError;
    type Format = ArchiveFormat;
    type Receipt = usize;
    type SendError = ArchiveError;
    type Sink<'a> = ArchiveSink<'a>;

    fn format(&self) -> ArchiveFormat {
        ArchiveFormat
    }

    fn client(&self, config: &ArchiveConfig) -> Result<ArchiveClient, ArchiveError> {
        if config.capacity == 0 {
            return Err(ArchiveError::InvalidCapacity);
        }
        Ok(ArchiveClient {
            capacity: config.capacity,
            names: RefCell::new(Vec::new()),
        })
    }

    fn sink<'a>(&'a self, client: &'a ArchiveClient) -> ArchiveSink<'a> {
        ArchiveSink(client)
    }
}

type RunResult<B> = data::RunResult<
    <B as DataProvider>::Receipt,
    <<B as DataProvider>::Format as data::Format>::Error,
    <B as DataProvider>::SendError,
>;

fn generate_and_send<B: DataProvider>(bundle: &B, client: &B::Client) -> RunResult<B> {
    let filter = WriteFilter::default();
    let request = data::Request {
        model: compile(
            r#"(flow_root:task{name: "flow"} {output: "ok", input: flow.input});
(flow:agent {input: null, output: flow_root.output});
(flow)-|:control|->(flow_root);"#,
        )
        .unwrap(),
        count: 1,
        over: Duration::from_secs(60),
        distribution: data::Distribution::Even,
        until: UNIX_EPOCH + Duration::from_secs(3600),
        seed: 4,
        filter: &filter,
        source: Path::new("shape.bt"),
        streams: Vec::new(),
    };
    data::run(request, &bundle.format(), &bundle.sink(client))
}

#[test]
fn one_data_workflow_accepts_braintrust_and_a_data_only_bundle() {
    let archive = Archive;
    let client = archive.client(&ArchiveConfig { capacity: 1 }).unwrap();
    assert_eq!(generate_and_send(&archive, &client).unwrap().receipt, 1);
    assert_eq!(&*client.names.borrow(), &["flow"]);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = braintrust::config::Config::new("test-key".to_owned(), uuid::Uuid::nil());
    config.api_url = format!("http://{}", listener.local_addr().unwrap());
    config.request_timeout = Duration::from_secs(3);
    config.retry_attempts = 1;
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut reader = BufReader::new(stream);
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let response = r#"{"row_ids":["row"]}"#;
        write!(
            reader.get_mut(),
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response.len(),
            response,
        )
        .unwrap();
        (request, serde_json::from_slice::<serde_json::Value>(&body).unwrap())
    });

    let bundle = braintrust::PROVIDER;
    let client = bundle.client(&config).unwrap();
    assert_eq!(generate_and_send(&bundle, &client).unwrap().receipt.row_count(), 1);
    let (request, payload) = server.join().unwrap();
    assert!(request.starts_with("POST /v1/project_logs/"));
    assert_eq!(payload["events"][0]["output"], "ok");
    assert_eq!(Archive::ID, "archive");
    assert_eq!(braintrust::Provider::ID, "braintrust");
}

#[test]
fn provider_configuration_and_delivery_errors_keep_their_types() {
    let bundle = Archive;
    assert!(matches!(
        bundle.client(&ArchiveConfig { capacity: 0 }),
        Err(ArchiveError::InvalidCapacity)
    ));
    let client = bundle.client(&ArchiveConfig { capacity: 1 }).unwrap();
    generate_and_send(&bundle, &client).unwrap();
    let error = generate_and_send(&bundle, &client).err().unwrap();
    assert!(matches!(
        error,
        data::RunError::Write(data::WriteError::Send(ArchiveError::Full))
    ));
    assert_eq!(
        error.source().unwrap().source().unwrap().downcast_ref(),
        Some(&ArchiveError::Full)
    );
}

struct LocalCode;

impl Bundle for LocalCode {
    const ID: &'static str = "local-code";
}

impl CodeProvider for LocalCode {
    type CodeConfig = ();
    type Emitter = code::languages::Languages;
    type Target = PlainTarget;

    fn emitter(&self) -> Self::Emitter {
        code::languages::Languages
    }

    fn code(&self, _: &()) -> PlainTarget {
        PlainTarget
    }
}

struct PlainTarget;

impl code::Target for PlainTarget {
    type Error = std::io::Error;

    fn slug(&self, name: &str) -> Option<String> {
        let slug = name.to_ascii_lowercase();
        (!slug.is_empty()
            && slug
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'))
        .then_some(slug)
    }

    fn code(&self, group: code::CodeGroup<'_>, module: code::Module) -> Result<Vec<code::SourceFile>, Self::Error> {
        Ok(vec![code::SourceFile {
            name: format!("{}.py", group.stem),
            contents: module.source,
            slugs: group.items.iter().map(|item| item.slug.to_owned()).collect(),
            lang: group.lang,
        }])
    }

    fn judge(&self, _: code::Judge<'_>) -> Result<code::SourceFile, Self::Error> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "local code does not run judges",
        ))
    }

    fn codebase(&self, assembly: &code::Assembly, _: &code::CodebaseContext<'_>) -> Result<code::CodebasePlan, Self::Error> {
        Ok(code::CodebasePlan {
            removals: Vec::new(),
            files: assembly
                .files
                .iter()
                .map(|source| code::CodebaseFile {
                    path: source.name.clone().into(),
                    contents: source.contents.clone(),
                    slugs: source.slugs.clone(),
                })
                .collect(),
        })
    }
}

fn assemble<B: CodeProvider>(bundle: &B, config: &B::CodeConfig) -> code::Assembly {
    let model = compile(r#"("quality":scorer {score: 0.5});"#).unwrap();
    code::assemble(&model, &model.scorers, None, &bundle.emitter(), &bundle.code(config)).unwrap()
}

#[test]
fn one_code_workflow_accepts_braintrust_and_a_code_only_bundle() {
    let local = assemble(&LocalCode, &());
    assert_eq!(local.files[0].name, "quality.py");
    assert!(local.files[0].contents.contains("\"score\": 0.5"));

    let braintrust = assemble(&braintrust::PROVIDER, &"test-project".to_owned());
    assert!(braintrust.files[1].contents.contains("test-project"));
    assert!(braintrust.files[1].contents.contains("handler=scorer_quality,"));
}

#[test]
fn braintrust_conforms_to_the_provider_contract() {
    assert_eq!(conformance::check(&braintrust::PROVIDER), Vec::<String>::new());
    // it says itself that it is built on the agent provider, and alone it has nothing beneath
    assert_eq!(braintrust::Bundle.schema().requires, ["agent"]);
    let alone = conformance::check(&braintrust::Bundle);
    assert!(
        alone.contains(&"provider `braintrust` requires the provider `agent`, which is not joined beneath it".to_owned()),
        "{alone:?}"
    );
}

#[test]
fn a_shape_states_when_the_traces_of_each_agent_begin() {
    use bts_core::providers::{Provider as _, time};
    let joined = With(With(braintrust::PROVIDER, world::Bundle), time::Bundle);
    assert_eq!(conformance::check(&joined), Vec::<String>::new());
    // a graph starts an agent, so the provider says itself that it is built on the agent provider
    assert_eq!(time::SCHEMA.requires, ["agent"]);
    let agent = r#"
(desk:agent{name: "desk"} {input: "hi", output: root.output})
    -|:control|->(root:task{name: "handle"} {input: desk.input, output: "ok"});
"#;
    let compile = |starting: &str| {
        let text = format!("(time:provider);\n{starting}{agent}");
        let source = bts_lang::semantics::Source {
            name: "shape.bt",
            text: &text,
        };
        joined.compile_declared(&[source], false)
    };
    let stated = r#"+(opening_hours:graph
    -|:entry|->(between:timer{rate: "30/m", dist: "business"})
        -|:start|->(between),
    (between)-|:exit|->,
)
    -|:times|->(start);
(shift:opening_hours)
    -|:control|->(desk);"#;
    let model = compile(stated).unwrap();
    let read = time::starts(&model.walked.graph).unwrap();
    let [starts] = read.as_slice() else { panic!("{read:?}") };
    assert_eq!(starts.agent, model.walked.agents[0].vertex);
    assert_eq!(starts.rate, 0.5);
    assert!(matches!(starts.distribution, data::Distribution::Rate(_)));
    // a graph that starts an agent is no step, so the agent's traces are what they were
    let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let streams = [data::Stream {
        agent: starts.agent,
        count: 4,
        distribution: starts.distribution.clone(),
    }];
    let batch = data::generate_streams(model, &streams, Duration::from_secs(3_600), now, 7, &WriteFilter::default()).unwrap();
    assert_eq!(batch.events.len(), 4);
    assert!(batch.events.iter().all(|event| event.name == "handle"));

    let combined = compile(&format!("{stated}\n(night:opening_hours)\n    -|:control|->(desk);")).unwrap();
    let streams = time::starts(&combined.walked.graph)
        .unwrap()
        .into_iter()
        .map(|start| data::Stream {
            agent: start.agent,
            count: 2,
            distribution: start.distribution,
        })
        .collect::<Vec<_>>();
    assert_eq!(streams.len(), 2);
    let batch = data::generate_streams(combined, &streams, Duration::from_secs(3600), now, 7, &WriteFilter::default()).unwrap();
    assert_eq!(batch.events.len(), 4);
    assert!(batch.events.iter().all(|event| event.name == "handle"));

    let shared = compile(&format!(
        r#"{stated}
(shift)-|:control|->(backup);
(backup:agent {{input: "hi", output: answer.output}})
    -|:control|->(answer:task {{input: backup.input, output: "ready"}});"#
    ))
    .unwrap();
    let targets = time::starts(&shared.walked.graph).unwrap();
    assert_eq!(targets.len(), 2);
    assert_ne!(targets[0].agent, targets[1].agent);
    assert!(targets.iter().all(|start| start.rate == 0.5));

    // a shape that does not declare the provider is told the line to add
    let source = bts_lang::semantics::Source {
        name: "shape.bt",
        text: "(agent:provider);\n(between:timer{rate: \"2/s\"});",
    };
    let errors = joined.compile_declared(&[source], true).unwrap_err();
    assert!(errors[0].what.contains("add `(time:provider);`"), "{errors:?}");
    for (starting, message) in [
        (
            format!("{stated}\n(shift)-|:control|->(desk);"),
            "target each agent only once",
        ),
        (stated.replace("30/m", "fast"), "rate must end in"),
        (stated.replace("30/m", "0/h"), "greater than zero"),
        (stated.replace("business", "busy +"), ""),
        (stated.replace("rate: \"30/m\", ", ""), "states a `rate`"),
        (stated.replace("\n    -|:control|->(desk)", ""), "needs a control edge"),
        (stated.replace("(desk);", "(root);"), "needs a control edge"),
        (
            stated.replace("-|:start|->(between),", "-|:start|->(spent:vertex),"),
            "leads back to itself through `start`",
        ),
    ] {
        let errors = compile(&starting).unwrap_err();
        assert!(
            errors.iter().any(|error| error.what.contains(message)),
            "{starting}: {errors:?}"
        );
    }
}

#[test]
fn world_conforms_to_the_provider_contract() {
    assert_eq!(conformance::check(&world::Bundle), Vec::<String>::new());
    // it walks its own graphs, so it lists the walk, what a walk follows and the keys a walk reads
    // a step is any vertex that gives something, so no step kind is listed
    let schema = world::Bundle.schema();
    assert_eq!(schema.vertices, ["walk", "series", "hyperedge", "subgraph"]);
    assert_eq!(schema.edges, ["control", "incidence", "data"]);
    assert_eq!(schema.splits, ["exclusive", "each", "parallel", "inclusive"]);
    assert_eq!(schema.joins, ["synchronize", "reduce"]);
    assert_eq!(
        schema.context,
        [
            "steps",
            "accumulator",
            "arrival",
            "item",
            "index",
            "count",
            "trace_index",
            "place",
            "identity",
            "draws",
            "related",
            "members"
        ]
    );
    // the three functions its kinds word a sentence with, the three that format, merge, conversation, paragraph, mentioned, reference,
    // person and company are declared, and what a split, a series, a population and a draw in a walk lower to is internal
    assert_eq!(schema.functions.len(), 13);
    assert_eq!(world::Bundle.functions().len(), 19);
    // a shape calls none of the three its kinds compute with
    let private: Vec<_> = (schema.functions.iter())
        .filter(|function| function.doc.tags.contains(&"private"))
        .map(|function| function.doc.name)
        .collect();
    assert_eq!(private, ["realize", "vary", "combine"]);
    let internal = [
        "world.pick",
        "world.turn",
        "world.id",
        "world.draws",
        "world.member",
        "world.sample",
    ];
    assert_eq!(world::Bundle.internal(), internal);
    for function in world::Bundle.functions() {
        assert!(function.runs(Consumer::Data), "{}", function.name);
        assert!(function.runs(Consumer::Agent(ScorerLang::Python)), "{}", function.name);
        assert!(function.runs(Consumer::Agent(ScorerLang::Typescript)), "{}", function.name);
        // the English functions and merge run in scorers too, which read a sentence written out, and what else serves a walk or makes someone up does not
        let walks = ["conversation", "paragraph", "mentioned", "reference", "person", "company"].contains(&function.name)
            || internal.contains(&function.name);
        assert_eq!(function.runs(Consumer::Scorer), !walks, "{}", function.name);
    }
}

#[test]
fn a_provider_joined_by_a_contributor_has_the_kinds_and_functions_of_both() {
    let joined = With(braintrust::PROVIDER, world::Bundle);
    assert_eq!(conformance::check(&joined), Vec::<String>::new());
    // the provider keeps its identity, and its definitions compile first
    let schema = joined.schema();
    assert_eq!((schema.id, schema.name), ("braintrust", "Braintrust"));
    let sources: Vec<_> = schema.definitions.iter().map(|source| source.name).collect();
    assert_eq!(sources, ["world.bt", "saying.bt"]);
    assert_eq!(schema.functions.len(), 18);
    assert_eq!(joined.functions().len(), 24);
    assert_eq!(joined.internal().len(), 6);
    let parts: Vec<_> = joined.parts().iter().map(|part| part.schema.id).collect();
    // braintrust stands on the agent provider, whose definitions compile before its own
    assert_eq!(parts, ["agent", "braintrust", "world"]);

    // a shape uses the kinds of both, and a call finds what runs it whichever declared it
    let source = r#"(a:agent {input: "hi", output: t.output});
(a)-|:control|->(t:task {input: a.input, output: {said: s.text, counted: tokens(s.text)}});
(t)-|:calls|->(s:statement{subject: "the desk", verb: "open"});"#;
    let model = joined.compile(source).unwrap();
    let batch = data::generate(
        model,
        1,
        Duration::from_secs(1),
        data::Distribution::Even,
        UNIX_EPOCH + Duration::from_secs(10),
        1,
    )
    .unwrap();
    let output = batch.events[0].output.as_ref().unwrap().project(&()).unwrap();
    assert_eq!(output["said"], "The desk opens.");
    assert!(output["counted"].as_i64().unwrap() > 0);

    // alone, the provider knows neither the kind nor the function
    let errors = braintrust::PROVIDER.compile_module(source, false).unwrap_err();
    assert!(errors.iter().any(|error| error.what.contains("statement")), "{errors:?}");
    let errors = (braintrust::PROVIDER)
        .compile_module(r#"(v:vars {value: realize({})});"#, false)
        .unwrap_err();
    assert!(errors[0].what.starts_with("unknown function `realize`"), "{errors:?}");
}

#[test]
fn a_function_two_providers_declare_fails_the_conformance_check() {
    // a second contributor that declares a function the provider already has
    struct Clashing;
    impl Bundle for Clashing {
        const ID: &'static str = "clashing";
    }
    impl Contributor for Clashing {
        fn schema(&self) -> bts_lang::ProviderSchema<'static> {
            const DECLARED: &[bts_lang::FunctionDesc] = &[described("tokens", &[])];
            bts_lang::ProviderSchema {
                id: "clashing",
                name: "Clashing",
                definitions: &[],
                vertices: &[],
                edges: &[],
                splits: &[],
                joins: &[],
                transitions: &[],
                context: &[],
                functions: DECLARED,
                kinds: &[],
                requires: &[],
                joined: &[],
            }
        }
        fn functions(&self) -> &'static [Function] {
            static FUNCTIONS: &[Function] = &[Function {
                name: "tokens",
                check: None,
                data: Some(|_, _| Ok(data::Value::Null)),
                python: None,
                typescript: None,
            }];
            FUNCTIONS
        }
        fn guidance(&self) -> Guidance {
            Guidance {
                workflow: "",
                presentation: "",
                definitions: "",
            }
        }
    }
    assert_eq!(conformance::check(&Clashing), Vec::<String>::new());
    let problems = conformance::check(&With(braintrust::PROVIDER, Clashing));
    assert_eq!(
        problems,
        [
            "function `tokens` has more than one implementation",
            "function `tokens` is declared twice",
            "function `tokens` has more than one implementation",
        ]
    );
    // and a call to it is ambiguous, whatever the order
    let errors = With(braintrust::PROVIDER, Clashing)
        .compile_module(r#"(v:vars {value: tokens("a")});"#, false)
        .unwrap_err();
    assert!(
        errors[0].what.starts_with("function `tokens` is defined more than once"),
        "{errors:?}"
    );
}

const fn described(name: &'static str, params: &'static [bts_lang::ParamDesc]) -> bts_lang::FunctionDesc {
    bts_lang::FunctionDesc {
        doc: bts_lang::spec::FuncDesc {
            tags: &[],
            id: bts_lang::spec::Id::new("func.test"),
            name,
            syntax: name,
            summary: "A function declared for the conformance check.",
            examples: &[],
            rules: &[],
        },
        params,
        returns: bts_lang::FieldType::Any,
        shape: None,
    }
}

// declares a function twice, redefines a built-in, leaves a parameter without a type and one function without an implementation
const INCONSISTENT_DESCRIPTORS: &[bts_lang::FunctionDesc] = &[
    described("measure", &[]),
    described("measure", &[]),
    described("upper", &[]),
    described(
        "weigh",
        &[bts_lang::ParamDesc {
            name: "value",
            accepts: &[],
            nullable: false,
            optional: false,
            constant: false,
            bounds: None,
        }],
    ),
];

// implements a function nobody declared, one that runs nowhere, and a helper whose text defines another name
static INCONSISTENT_FUNCTIONS: &[Function] = &[
    Function {
        name: "measure",
        check: None,
        data: None,
        python: Some(Helper {
            name: "_measure",
            reads_as: None,
            random: false,
            seeded: false,
            counts: false,
            texts: false,
            plain: false,
            sure: None,
            returns: None,
            draws: None,
            text: "\ndef _weigh(value):\n    return 0\n",
            operation: None,
            module: None,
            whole: None,
            runtime: None,
            scorer: None,
        }),
        typescript: None,
    },
    Function {
        name: "upper",
        check: None,
        data: None,
        python: None,
        typescript: None,
    },
    Function {
        name: "orphan",
        check: Some(|_| Ok(())),
        data: None,
        python: None,
        typescript: None,
    },
];

// lists kinds it never defines, files one under the wrong construct, and says nothing about its own kind
struct Inconsistent;

impl Bundle for Inconsistent {
    const ID: &'static str = "inconsistent";
}

impl Contributor for Inconsistent {
    fn schema(&self) -> bts_lang::ProviderSchema<'static> {
        bts_lang::ProviderSchema {
            id: "other",
            name: "Inconsistent",
            definitions: &[bts_lang::semantics::Source {
                name: "inconsistent.bt",
                text: "+(widget:vertex);",
            }],
            vertices: &["widget", "gadget", "control"],
            edges: &["control"],
            splits: &[],
            joins: &[],
            transitions: &[],
            context: &[],
            functions: INCONSISTENT_DESCRIPTORS,
            kinds: &[],
            requires: &[],
            joined: &[],
        }
    }

    fn functions(&self) -> &'static [Function] {
        INCONSISTENT_FUNCTIONS
    }

    fn guidance(&self) -> Guidance {
        Guidance {
            workflow: "## Workflow\n\nNothing about the kinds.\n",
            presentation: "",
            definitions: "",
        }
    }
}

impl Provider for Inconsistent {
    type Lowered = ();

    fn lower(&self, _: &bts_lang::Model, _: &'static [Function]) -> Result<(), bts_lang::Diag> {
        Ok(())
    }
}

#[test]
fn the_conformance_check_reports_each_inconsistency() {
    assert_eq!(
        conformance::check(&Inconsistent),
        [
            "schema id `other` is not the bundle id `inconsistent`",
            "vertex kind `gadget` is neither a built-in kind nor defined by the provider",
            "`control` is listed under vertex kinds and belongs to edge kinds",
            "function `measure` is declared twice",
            "function `upper` is a built-in function",
            "function `weigh` accepts no type for `value`",
            "function `weigh` has no implementation",
            "the helper text of `measure` does not define `_measure`",
            "function `upper` runs nowhere",
            "the implementation `orphan` belongs to no declared function",
            "function `orphan` runs nowhere",
            "the guidance does not mention the kind `widget`",
        ]
    );
}

#[test]
fn the_conformance_check_locates_definitions_that_do_not_compile() {
    struct Broken;
    impl Bundle for Broken {
        const ID: &'static str = "broken";
    }
    impl Contributor for Broken {
        fn schema(&self) -> bts_lang::ProviderSchema<'static> {
            bts_lang::ProviderSchema {
                id: "broken",
                name: "Broken",
                definitions: &[bts_lang::semantics::Source {
                    name: "broken.bt",
                    text: "+(widget:missing);",
                }],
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
            }
        }
        fn guidance(&self) -> Guidance {
            Inconsistent.guidance()
        }
    }
    let problems = conformance::check(&Broken);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("broken.bt:"), "{problems:?}");
}

#[test]
fn a_provider_compiles_source_against_its_own_definitions() {
    let errors = Inconsistent.compile_module("(a:span);", false).unwrap_err();
    assert!(errors[0].what.contains("span"), "{errors:?}");
    assert!(Inconsistent.compile_module("(a:widget);", false).is_ok());
    assert!(
        braintrust::PROVIDER
            .schema()
            .definition(2)
            .unwrap()
            .text
            .contains("tokens(self.input)")
    );
    assert!(braintrust::PROVIDER.schema().definition(0).is_none());
}

const TWO_AGENTS: &str = r#"(files:agent {input: null, output: work.output});
(files)-|:control|->(work);
(work:task{name: "work"} {
    input: files.input,
    output: {report: attachment("report.pdf", "application/pdf"), size: tokens("four words of text")},
});
(other:agent {input: null, output: plain.output});
(other)-|:control|->(plain);
(plain:task{name: "plain"} {input: other.input, output: noise(8)});
("length":scorer{lang: "python"} {score: clamp(tokens(context.output) / 400, 0.1, 0.9)});
("fixed":scorer{lang: "python"} {score: 0.5});
"#;

fn located<'a>(source: &'a str, diag: &bts_lang::Diag) -> &'a str {
    &source[diag.r#where.start..diag.r#where.end]
}

#[test]
fn braintrust_declares_and_implements_the_functions_that_left_the_language() {
    let declared: Vec<&str> = (braintrust::PROVIDER.schema().functions.iter())
        .map(|function| function.doc.name)
        .collect();
    assert_eq!(declared, ["tokens", "attachment", "noise", "json", "decimal"]);
    for name in &declared {
        assert!(bts_lang::spec::SPEC.function(name).is_none(), "{name}");
        assert!(bts_lang::semantics::compile(&format!("(v:vars {{value: {name}()}});")).is_err());
    }
    let runs = |name: &str, consumer| {
        let functions = braintrust::PROVIDER.functions();
        functions
            .iter()
            .find(|function| function.name == name)
            .unwrap()
            .runs(consumer)
    };
    let agents = [Consumer::Agent(ScorerLang::Python), Consumer::Agent(ScorerLang::Typescript)];
    for name in ["tokens", "noise"] {
        assert!(
            runs(name, Consumer::Data) && agents.iter().all(|agent| runs(name, *agent)),
            "{name}"
        );
    }
    assert!(runs("attachment", Consumer::Data) && !agents.iter().any(|agent| runs("attachment", *agent)));
    assert!(!declared.iter().any(|name| runs(name, Consumer::Scorer)));

    // data generation runs all three
    let model = compile(TWO_AGENTS).unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let events = data::generate(model, 2, Duration::from_secs(60), data::Distribution::Even, now, 7).unwrap();
    let outputs: Vec<_> = events.events.iter().filter_map(|event| event.output.as_ref()).collect();
    assert!(
        outputs
            .iter()
            .any(|output| matches!(output["report"], data::Value::Attachment(_)))
    );
    assert!(outputs.iter().any(|output| output["size"].as_i64() == Some(4)));
    assert!(
        outputs
            .iter()
            .any(|output| output.as_str().is_some_and(|noise| noise.len() == 8))
    );
}

#[test]
fn a_function_a_consumer_cannot_run_is_reported_where_it_is_called() {
    let model = compile(TWO_AGENTS).unwrap();
    let target = braintrust::mocking::code::CodeTarget::new("local-test");

    // an agent build reports the call in the agent it generates
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let Err(code::AgentError::Unsupported(diags)) = code::assemble_agents(&model, lang, &target) else {
            panic!("expected located diagnostics")
        };
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(
            located(TWO_AGENTS, &diags[0]),
            r#"attachment("report.pdf", "application/pdf")"#
        );
        let language = if lang == ScorerLang::Python { "Python" } else { "TypeScript" };
        assert_eq!(
            diags[0].what,
            format!("function `attachment` is not supported by {language} agent generation")
        );
        // an agent that is not generated does not stop the one that is
        let selected = bts_core::selection::agents(&model, &["agent.other".parse().unwrap()]).unwrap();
        assert!(code::assemble_agents(&selected, lang, &target).is_ok());
    }

    // a scorer build reports the call in the scorer it generates
    let emitter = braintrust::PROVIDER.emitter();
    let target = braintrust::PROVIDER.code(&"local-test".to_owned());
    let Err(code::AssemblyError::Unsupported(diags)) = code::assemble(&model, &model.scorers, None, &emitter, &target) else {
        panic!("expected located diagnostics")
    };
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(located(TWO_AGENTS, &diags[0]), "tokens(context.output)");
    assert_eq!(diags[0].what, "function `tokens` is not supported by scorer generation");
    assert!(code::assemble(&model, &model.scorers[1..], None, &emitter, &target).is_ok());
}

#[test]
fn a_computed_field_a_consumer_cannot_run_is_reported_at_its_call() {
    // the kind states the call once, so the report points into the kind for the agent that uses it
    let source = r#"+(reporting:vertex {output: {value: {report: attachment("report.pdf", "application/pdf")}}})
    -|:extends|->(task);
(files:agent {input: null, output: work.output});
(files)-|:control|->(work:reporting{name: "work"} {input: files.input});
(other:agent {input: null, output: plain.output});
(other)-|:control|->(plain:task{name: "plain"} {input: other.input, output: "plain"});
"#;
    let model = compile(source).unwrap();
    let target = braintrust::mocking::code::CodeTarget::new("local-test");
    for lang in [ScorerLang::Python, ScorerLang::Typescript] {
        let Err(code::AgentError::Unsupported(diags)) = code::assemble_agents(&model, lang, &target) else {
            panic!("expected located diagnostics")
        };
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(located(source, &diags[0]), r#"attachment("report.pdf", "application/pdf")"#);
        assert_eq!(diags[0].r#where.source, 0);
        // an agent that does not use the kind is still generated
        let selected = bts_core::selection::agents(&model, &["agent.other".parse().unwrap()]).unwrap();
        assert!(code::assemble_agents(&selected, lang, &target).is_ok());
    }
}

#[test]
fn an_llm_span_counts_its_own_tokens() {
    use bts_core::providers::agent::functions::count_tokens;
    // no step writes a token count: the llm kind computes them, and an object in metrics is merged over them
    let source = r#"(chat:agent {input: "How do I rotate API keys?", output: full.output});
(chat)-|:control|->(request:task{name: "request"} {input: chat.input, output: full.output});
(request)-|:calls|->(bare:llm{name: "bare"})
    -|:control|->(full:llm{name: "full"} {input: request.input, output: "Under Settings."})
        -|:control|->(timed:llm{name: "timed"} {input: request.input, output: "Under Settings.", metrics: {time_to_first_token: 0.25}})
            -|:control|->(cached:llm{name: "cached"} {input: request.input, output: "Under Settings.", metrics: {prompt_tokens: 0}})
                -|:control|->(chatty:llm{name: "chatty"} {
                    input: [{role: "system", content: "Answer briefly."}, {role: "user", content: request.input}],
                    output: {
                        role: "assistant",
                        content: null,
                        tool_calls: [{id: "call_1", type: "function", function: {name: "rotate_key", arguments: "{\"key\":\"primary\"}"}}],
                    },
                });
"#;
    let model = compile(source).unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let batch = data::generate(model, 1, Duration::from_secs(60), data::Distribution::Even, now, 7).unwrap();
    let metric = |span: &str, key: &str| -> Option<data::Value> {
        let event = batch.events.iter().find(|event| event.name == span).unwrap();
        event.metrics.get(key).cloned()
    };
    let (prompt, completion) = (
        count_tokens("How do I rotate API keys?") as i64,
        count_tokens("Under Settings.") as i64,
    );
    for span in ["full", "timed"] {
        assert_eq!(metric(span, "prompt_tokens"), Some(data::Value::from(prompt)), "{span}");
        assert_eq!(
            metric(span, "completion_tokens"),
            Some(data::Value::from(completion)),
            "{span}"
        );
        assert_eq!(metric(span, "tokens"), Some(data::Value::from(prompt + completion)), "{span}");
    }
    // chat messages count what the model reads of them: the content of each and 3 more, and 3 for the reply,
    // and a reply that calls a tool counts the name and the arguments of the call
    let messages = (count_tokens("Answer briefly.") + 3 + count_tokens("How do I rotate API keys?") + 3 + 3) as i64;
    let call = (count_tokens("rotate_key") + count_tokens(r#"{"key":"primary"}"#)) as i64;
    assert_eq!(metric("chatty", "prompt_tokens"), Some(data::Value::from(messages)));
    assert_eq!(metric("chatty", "completion_tokens"), Some(data::Value::from(call)));
    // what a step adds sits beside the counts, and what it replaces feeds the total
    assert_eq!(metric("timed", "time_to_first_token"), Some(data::Value::from(0.25)));
    // a model call says how long its first token took, a share of how long the call took, and how much
    // of its prompt was read from a cache, which is the share the system messages it opens with take by length
    for span in ["full", "bare", "chatty"] {
        let event = batch.events.iter().find(|event| event.name == span).unwrap();
        let took = event.end.duration_since(event.start).unwrap().as_secs_f64();
        let first = metric(span, "time_to_first_token").and_then(|first| first.as_f64()).unwrap();
        assert!(first > 0.0 && first < took, "{span}: {first} of {took}");
    }
    assert_eq!(metric("full", "prompt_cached_tokens"), Some(data::Value::from(0)));
    assert_eq!(
        metric("chatty", "prompt_cached_tokens"),
        Some(data::Value::from(messages * 15 / 40))
    );
    // a step that writes either one keeps what it wrote
    assert_eq!(metric("timed", "prompt_cached_tokens"), Some(data::Value::from(0)));
    assert_eq!(metric("cached", "prompt_tokens"), Some(data::Value::from(0)));
    assert_eq!(metric("cached", "tokens"), Some(data::Value::from(completion)));
    // a step with no input or output has nothing to count
    for key in ["prompt_tokens", "completion_tokens", "tokens"] {
        assert_eq!(metric("bare", key), Some(data::Value::from(0)), "{key}");
    }
    // a task counts nothing unless it asks
    assert_eq!(metric("request", "tokens"), None);
}

#[test]
fn a_provider_checks_the_arguments_its_descriptor_cannot_declare() {
    for (call, message) in [
        (
            r#"attachment("", "text/plain")"#,
            "function `attachment` path must be a constant file path",
        ),
        (
            r#"attachment("..", "text/plain")"#,
            "function `attachment` path must be a constant file path",
        ),
        (
            r#"attachment("a.txt", "")"#,
            "function `attachment` content_type must be a non-empty constant MIME type",
        ),
    ] {
        let source = format!("(v:vars {{value: {call}}});");
        let errors = braintrust::PROVIDER.compile_module(&source, false).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!((errors[0].what.as_str(), located(&source, &errors[0])), (message, call));
    }
    // what the descriptor declares is checked by the language, at the argument
    let source = "(v:vars {value: noise(8388609)});";
    let errors = braintrust::PROVIDER.compile_module(source, false).unwrap_err();
    assert!(
        errors[0]
            .what
            .starts_with("function `noise` size must be an integer between 0 and 8388608")
    );
    assert_eq!(located(source, &errors[0]), "8388609");
}

#[test]
fn the_skill_lists_the_functions_a_provider_contributes() {
    let skill = bts_core::skill::render(&bts_lang::spec::SPEC, &braintrust::PROVIDER);
    let heading = skill.find("## Agent functions").unwrap();
    assert!(heading > skill.find("## Global rules").unwrap());
    for function in braintrust::PROVIDER.schema().functions {
        let entry = skill[heading..].find(&format!("### `{}`", function.doc.name)).unwrap();
        assert!(skill[heading + entry..].contains(function.doc.summary));
        assert!(skill[heading + entry..].contains(function.doc.syntax));
    }
}

#[test]
fn the_examples_of_a_provider_function_compile_against_the_provider() {
    let settings = r#"(settings:vars {prompt: "hello"});"#;
    for function in braintrust::PROVIDER.schema().functions {
        assert!(!function.doc.examples.is_empty(), "{}", function.doc.name);
        for example in function.doc.examples {
            let text = format!("{settings} (example:vars {{value: {example}}});");
            let source = bts_lang::semantics::Source {
                name: "example.bt",
                text: &text,
            };
            let schema = braintrust::PROVIDER.schema();
            let model = bts_lang::semantics::compile_module_with_provider(source, &schema, false);
            let model = model.unwrap_or_else(|errors| panic!("{example}: {errors:?}"));
            assert_eq!(braintrust::PROVIDER.unsupported(&model), [], "{example}");
        }
    }
}

#[test]
fn eligible_world_items_feed_repeated_case_occurrences() {
    let source = r#"
+(correction:vertex)-|:extends|->(case);
(delayed:list)
    =|:inclusive|=>[
        -|:control{guard: desk.input.days > 0}|->(:given{value: "north"}),
        -|:control{guard: desk.input.days > 1}|->(:given{value: "south"}),
    ];
(desk:agent {input: {days: 2}, output: root.output});
(desk)-|:control|->(root:task {input: desk.input, output: delayed.items});
(root)=|:each{items: root.output}|=>[
    -|:calls|->(check:tool {input: context.item, output: ~|:data {self.input}|~>}),
];
(check)-|:control|->(save:correction {
    key: check.input, input: <~|(check).output|~, expected: desk.input.days,
});
(delays:dataset {flows: [(desk)]});
"#;
    let keys = |days: usize| {
        let joined = With(braintrust::PROVIDER, world::Bundle);
        let model = joined.compile(&source.replace("days: 2", &format!("days: {days}"))).unwrap();
        let dataset = &braintrust::mocking::resources(&model).datasets[0];
        dataset
            .materialize(&model)
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, case)| {
                let bts_core::mocking::CaseSource::Captured(fields, _) = &case.source else {
                    panic!("missing capture")
                };
                assert_eq!(fields["input"].project(&()).unwrap(), ["north", "south"][index]);
                assert_eq!(fields["expected"].project(&()).unwrap(), days);
                case.name.clone()
            })
            .collect::<Vec<_>>()
    };
    assert!(keys(0).is_empty());
    let one = keys(1);
    let both = keys(2);
    assert_eq!(one.len(), 1);
    assert_eq!(both.len(), 2);
    assert_eq!(one[0], both[0]);
    assert_ne!(both[0], both[1]);
}

#[test]
fn timed_arrival_process_delivers_workloads_to_both_agents() {
    use bts_core::providers::time;
    let joined = With(With(braintrust::PROVIDER, world::Bundle), time::Bundle);
    let source = r#"
+(incident:graph
    -|:entry|->(normal:timer{duration:{amount:2}, workload:"normal"})
        -|:start|->(outage:timer{duration:{amount:3},workload:"incident"})
            -|:start|->(normal),
    (normal)-|:exit|->,
)
    -|:times|->(start);
(shift:incident)
    -|:control|->(desk)
    -|:control|->(backup);
(desk:agent {input:"idle", output:handle.output})
    -|:control|->(handle:task {input:desk.input,output:self.input});
(backup:agent {input:"idle", output:answer.output})
    -|:control|->(answer:task {input:backup.input,output:self.input});
"#;
    // A closed state advances the same clock without emitting an invocation.
    let closed = source.replace("-|:start|->(normal)", "-|:control|->(normal)");
    let scheduled = joined.compile(&closed).unwrap();
    let quiet = time::streams(&scheduled.walked.graph, Duration::from_secs(10), 17, None).unwrap();
    for stream in quiet {
        let data::Distribution::Scheduled { events, .. } = stream.distribution else {
            panic!()
        };
        assert_eq!(events.iter().map(|e| e.0.as_secs()).collect::<Vec<_>>(), [2, 7]);
    }
    let sampled = |extra: &str| {
        let text = format!("{extra}{}", source.replace("output:self.input", "output:normal(0,1)"));
        let model = joined.compile(&text).unwrap();
        let window = Duration::from_secs(10);
        let streams = time::streams(&model.walked.graph, window, 17, None).unwrap();
        let result = data::generate_streams(model, &streams, window, UNIX_EPOCH + window, 17, &WriteFilter::default()).unwrap();
        result
            .events
            .iter()
            .filter(|e| e.name == "answer")
            .map(|e| e.output.as_ref().unwrap().project(&()).unwrap())
            .collect::<Vec<_>>()
    };
    let alone = sampled("");
    assert_eq!(alone.len(), 3);
    assert_eq!(alone, sampled("(other:incident)-|:control|->(desk);"));
    let guarded = source
        .replace("(normal)-|:exit", "(elapsed:clock),\n    (normal)-|:exit")
        .replace(
            "-|:start|->(outage",
            "-|:start{guard:elapsed.elapsed >= {amount:3}}|->(outage",
        )
        .replace("-|:start|->(normal)", "-|:start{reset:[(elapsed)]}|->(normal)");
    let timed = joined.compile(&guarded).unwrap();
    let scheduled = time::streams(&timed.walked.graph, Duration::from_secs(10), 17, None).unwrap();
    for stream in scheduled {
        let data::Distribution::Scheduled { events, .. } = stream.distribution else {
            panic!()
        };
        assert_eq!(events.iter().map(|e| e.0.as_secs()).collect::<Vec<_>>(), [3, 6, 9]);
    }
    let model = joined.compile(source).unwrap();
    let over = Duration::from_secs(10);
    let streams = time::streams(&model.walked.graph, over, 17, None).unwrap();
    assert_eq!(streams.len(), 2);
    for stream in &streams {
        assert_eq!(stream.count, 3);
    }
    let batch = data::generate_streams(model, &streams, over, UNIX_EPOCH + over, 17, &WriteFilter::default()).unwrap();
    assert_eq!(batch.events.len(), 6);
    for chunk in batch.events.chunks(3) {
        for (event, (t, cohort)) in chunk.iter().zip([(2, "normal"), (5, "incident"), (7, "normal")]) {
            assert_eq!(event.start, UNIX_EPOCH + Duration::from_secs(t));
            assert_eq!(event.output.as_ref().unwrap().project(&()).unwrap(), cohort);
        }
    }
}
