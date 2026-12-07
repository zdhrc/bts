//! The Braintrust provider: its kinds and functions, mocking for its traces and code, and its resources.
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
