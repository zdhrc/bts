#[cfg(feature = "native")]
pub mod client;
#[cfg(feature = "native")]
pub mod config;
#[cfg(feature = "native")]
pub mod features;
pub mod functions;
pub mod kinds;
pub mod mocking;
pub(crate) mod naming;
pub mod skill;
#[cfg(feature = "native")]
pub mod state;

use mocking::code;
#[cfg(feature = "native")]
use mocking::data;

/// The Braintrust provider: its schema, its lowering for the mocking consumers, and its delivery and code workflows.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bundle;

impl super::Bundle for Bundle {
    const ID: &'static str = "braintrust";
}

impl super::Contributor for Bundle {
    fn schema(&self) -> bts_lang::ProviderSchema<'static> {
        mocking::SCHEMA
    }

    fn functions(&self) -> &'static [crate::mocking::Function] {
        functions::FUNCTIONS
    }

    fn guidance(&self) -> super::Guidance {
        super::Guidance {
            workflow: skill::WORKFLOW,
            presentation: skill::PRESENTATION,
            definitions: skill::GRAPH,
        }
    }

    fn elements(&self, model: &bts_lang::Model) -> Vec<bts_lang::ElementId> {
        mocking::elements(model)
    }
}

impl super::Provider for Bundle {
    type Lowered = crate::mocking::Model;

    /// Lowers an agent graph for the shared mock data and mock code consumers.
    fn lower(
        &self,
        model: &bts_lang::Model,
        functions: &'static [crate::mocking::Function],
    ) -> Result<crate::mocking::Model, bts_lang::Diag> {
        mocking::lower(model, functions, &super::Supplied::default())
    }

    fn lowers(&self, model: &bts_lang::Model) -> bool {
        model
            .vertices
            .iter()
            .any(|vertex| vertex.def.detail::<kinds::Resource>().is_some())
    }

    /// Lowers an agent graph whose steps read what a contributor built beside it.
    fn lower_with(
        &self,
        model: &bts_lang::Model,
        functions: &'static [crate::mocking::Function],
        supplied: &super::Supplied,
    ) -> Result<crate::mocking::Model, bts_lang::Diag> {
        mocking::lower(model, functions, supplied)
    }
}

#[cfg(feature = "native")]
impl super::DataProvider for Bundle {
    type Config = config::Config;
    type Client = client::Client;
    type ClientError = client::Error;
    type Format = data::Format;
    type Receipt = client::writer::InsertResponse;
    type SendError = client::writer::Error;
    type Sink<'a> = data::TraceSink<'a>;

    fn format(&self) -> data::Format {
        data::Format
    }

    fn client(&self, config: &config::Config) -> Result<client::Client, client::Error> {
        client::Client::new(config)
    }

    fn sink<'a>(&'a self, client: &'a client::Client) -> data::TraceSink<'a> {
        data::TraceSink::new(client)
    }
}

impl super::CodeProvider for Bundle {
    type CodeConfig = String;
    type Emitter = crate::mocking::code::languages::Languages;
    type Target = code::CodeTarget;

    fn emitter(&self) -> Self::Emitter {
        crate::mocking::code::languages::Languages
    }

    fn code(&self, project: &String) -> code::CodeTarget {
        code::CodeTarget::new(project.clone())
    }
}

/// A named topic extraction definition.
#[derive(Debug, Clone)]
pub struct Facet {
    /// The name written in source.
    pub name: String,
    /// The instructions used by the model-based operation.
    pub prompt: String,
    /// Optional descriptive text supplied in source.
    pub description: Option<String>,
    /// An optional pattern identifying responses that contain no matching topic.
    pub no_match_pattern: Option<String>,
}

/// A named rule describing when a scorer or topic extraction should run.
#[derive(Debug, Clone)]
pub struct Automation {
    /// The name written in source.
    pub name: String,
    /// The kind of operation represented by this definition.
    pub kind: AutomationKind,
    /// The fraction of eligible events selected for the automation.
    pub sampling_rate: f64,
    /// Whether the automation is enabled.
    pub enabled: bool,
}

/// The operation requested by an automation definition.
#[derive(Debug, Clone)]
pub enum AutomationKind {
    /// A scorer definition or authored score.
    Scorer {
        /// Names of the scorers bound to this automation.
        scorers: Vec<String>,
        /// Whether the rule targets root spans.
        root: bool,
        /// Names of spans targeted by the rule.
        span_names: Vec<String>,
    },
    /// Topic extraction using named facets.
    Topics {
        /// Names of the facets used by this automation.
        facets: Vec<String>,
    },
}

/// A named collection of cases and their source definitions.
#[derive(Debug, Clone)]
pub struct Dataset {
    /// The name written in source.
    pub name: String,
    /// Optional descriptive text supplied in source.
    pub description: Option<String>,
    /// Dataset cases in declaration order.
    pub cases: Vec<DatasetCase>,
}

/// A dataset evaluation definition linking a task, scorers, and optional baseline.
#[derive(Debug, Clone)]
pub struct Experiment {
    /// The name written in source.
    pub name: String,
    /// Optional descriptive text supplied in source.
    pub description: Option<String>,
    /// The name of the referenced dataset.
    pub dataset: String,
    /// The step that is the experiment's task: an agent's entry, or a span the agent always arrives at.
    pub task: bts_lang::VertexId,
    /// Names of the scorers to invoke for each result.
    pub scorers: Vec<String>,
    /// The name of a baseline experiment, if provided.
    pub baseline: Option<String>,
}

/// One named input case, optionally derived from modeled traces or spans.
///
/// Its input, and what is expected, its metadata and its tags, are the fields of its vertex.
#[derive(Debug, Clone)]
pub struct DatasetCase {
    /// The case vertex in the compiled model.
    pub vertex: bts_lang::VertexId,
    /// The name written in source.
    pub name: String,
    /// The source used to create the case.
    pub source: DatasetSource,
}

/// The authored source from which a consumer creates a dataset case.
#[derive(Debug, Clone)]
pub enum DatasetSource {
    /// Input supplied directly by the case, in the `input` field of its vertex.
    Inline,
    /// An entire trace, named by the step its agent enters.
    Trace(bts_lang::VertexId),
    /// One span an agent always arrives at, with what it holds.
    Span(bts_lang::VertexId),
    /// An ordered group of traces and spans, each named by its step.
    Group(Vec<bts_lang::VertexId>),
}
