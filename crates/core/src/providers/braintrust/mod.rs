//! The Braintrust provider: the kinds of its resources, mocking for its traces and code, and its sync workflows.
#[cfg(feature = "native")]
pub mod client;
#[cfg(feature = "native")]
pub mod config;
#[cfg(feature = "native")]
pub mod features;
pub mod kinds;
pub mod mocking;
pub(crate) mod naming;
pub mod skill;
#[cfg(feature = "native")]
pub mod state;

pub use mocking::{Automation, AutomationKind, Dataset, Experiment, Facet, Resources, resources};

use mocking::code;
#[cfg(feature = "native")]
use mocking::data;

/// The Braintrust provider: the kinds of its resources, their lowering, and its delivery and code workflows.
///
/// It builds on the agent provider, so a host compiles with [`PROVIDER`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Bundle;

/// Braintrust on the agent provider: what lowers a graph and delivers what it produces.
pub type Provider = super::On<Bundle, super::agent::Bundle>;

/// Braintrust on the agent provider.
pub const PROVIDER: Provider = super::On(Bundle, super::agent::Bundle);

impl super::Bundle for Bundle {
    const ID: &'static str = "braintrust";
}

impl super::Contributor for Bundle {
    fn schema(&self) -> bts_lang::ProviderSchema<'static> {
        mocking::SCHEMA
    }

    fn guidance(&self) -> super::Guidance {
        super::Guidance {
            workflow: skill::WORKFLOW,
            presentation: skill::PRESENTATION,
            definitions: skill::GRAPH,
        }
    }
}

impl super::Extends<crate::mocking::Model> for Bundle {
    /// Adds the datasets, experiments, facets and automations of a graph.
    fn extend(
        &self,
        _model: &bts_lang::Model,
        functions: &'static [crate::mocking::Function],
        lowered: &mut crate::mocking::Model,
    ) -> Result<(), bts_lang::Diag> {
        mocking::extend(functions, lowered)
    }

    fn adds(&self, model: &bts_lang::Model) -> bool {
        (model.vertices.iter()).any(|vertex| vertex.def.detail::<kinds::Resource>().is_some())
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
