//! The agent provider: an agent, the steps it runs and the scorer that scores them.
//!
//! Its [`kinds`] are the agent, the spans its steps emit and the scorer. Its
//! lowering checks that an agent is one the mocking consumers can run and lays
//! it out as a plan for them. It knows nothing of where traces are sent, so a
//! provider that delivers them builds on it through [`On`](super::On).

pub mod functions;
pub mod kinds;
pub(crate) mod lowering;
pub mod skill;

pub use lowering::SCHEMA;

/// The agent provider: its schema and its lowering for the mocking consumers.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bundle;

impl super::Bundle for Bundle {
    const ID: &'static str = "agent";
}

/// Compiles source with the agent definitions for the mocking consumers.
pub fn compile(source: &str) -> Result<crate::mocking::Model, String> {
    super::Provider::compile(&Bundle, source)
}

impl super::Contributor for Bundle {
    fn schema(&self) -> bts_lang::ProviderSchema<'static> {
        lowering::SCHEMA
    }

    fn functions(&self) -> &'static [crate::mocking::Function] {
        functions::FUNCTIONS
    }

    fn guidance(&self) -> super::Guidance {
        super::Guidance {
            workflow: "",
            presentation: "",
            definitions: skill::GRAPH,
        }
    }

    fn elements(&self, model: &bts_lang::Model) -> Vec<bts_lang::ElementId> {
        lowering::elements(model)
    }
}

impl super::Provider for Bundle {
    type Lowered = crate::mocking::Model;

    /// Lowers the agents and scorers of a graph for the shared mock data and mock code consumers.
    fn lower(
        &self,
        model: &bts_lang::Model,
        functions: &'static [crate::mocking::Function],
    ) -> Result<crate::mocking::Model, bts_lang::Diag> {
        lowering::lower(model, functions, &super::Supplied::default())
    }

    fn lowers(&self, model: &bts_lang::Model) -> bool {
        (model.vertices.iter()).any(|vertex| vertex.def.detail::<kinds::Role>().is_some())
    }

    /// Lowers an agent graph whose steps read what a contributor built beside it.
    fn lower_with(
        &self,
        model: &bts_lang::Model,
        functions: &'static [crate::mocking::Function],
        supplied: &super::Supplied,
    ) -> Result<crate::mocking::Model, bts_lang::Diag> {
        lowering::lower(model, functions, supplied)
    }
}
