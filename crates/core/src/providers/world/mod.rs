//! The world provider: what a shape's agents talk about and who they talk to.
//!
//! It contributes English. A world kind writes a sentence as its grammar or an
//! intent as the ways to say it, and the [`functions`] do the same work inside an
//! expression.
//!
//! It also builds things by walking a graph. A [`walk`] stands beside an agent, and
//! the steps it leads to say how one instance of it is put together. The provider
//! turns each walk into a value and supplies it, so it joins a provider that lowers
//! a model through [`With`](super::With) and has no lowered form of its own.

pub mod english;
pub mod functions;
mod kinds;
pub(crate) mod runtime;
pub mod skill;
pub mod supply;
pub use supply as walk;

/// The world provider: its definitions, its functions and its guidance.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bundle;

impl super::Bundle for Bundle {
    const ID: &'static str = "world";
}

/// What the world provider declares.
pub const SCHEMA: bts_lang::ProviderSchema<'static> = bts_lang::ProviderSchema {
    id: "world",
    name: "World",
    definitions: &[kinds::SPEAKER, kinds::SAYING],
    // a step of a walk is any vertex that gives something, so only the walk is listed beside the series
    // a relation says which walks belong together
    // a subgraph gathers walks under one name
    vertices: &["walk", "series", "hyperedge", "subgraph"],
    edges: &["control", "incidence", "data"],
    // walks gather participating branches in declaration order
    splits: &["exclusive", "each", "parallel", "inclusive"],
    joins: &["synchronize", "reduce"],
    transitions: &[],
    // a walk reads its steps, and may be drawn for something computed from the trace index
    // a series reads its place in the run and its identifier
    // a walk reads its draws and what it is related to
    context: &[
        walk::STEPS,
        "accumulator",
        "arrival",
        "item",
        "index",
        "count",
        "trace_index",
        walk::PLACE,
        walk::IDENTITY,
        walk::DRAWS_KEY,
        walk::RELATED,
        walk::MEMBERS,
    ],
    functions: functions::DESCRIPTORS,
    kinds: kinds::KINDS,
    requires: &[],
    joined: &[],
};

impl super::Contributor for Bundle {
    fn schema(&self) -> bts_lang::ProviderSchema<'static> {
        SCHEMA
    }

    fn functions(&self) -> &'static [crate::mocking::Function] {
        functions::FUNCTIONS
    }

    fn internal(&self) -> &'static [&'static str] {
        &[walk::PICK, walk::TURN, walk::ID, walk::DRAWS, walk::MEMBER, walk::SAMPLE]
    }

    fn elements(&self, model: &bts_lang::Model) -> Vec<bts_lang::ElementId> {
        walk::elements(model)
    }

    /// A walk, its edges and its splits are checked against the schema. A step is checked by what it gives.
    /// A verb written as a word is looked up wherever it is written.
    /// A walk drawn for more than a trace holds no function that samples.
    /// A shape calls no function that belongs to the provider's kinds.
    /// A series states lengths it can run for.
    fn walked(&self, model: &bts_lang::Model) -> bts_lang::Diags {
        let mut diags = model.unsupported(&SCHEMA, &walk::checked(model));
        diags.extend(walk::verbs(model));
        diags.extend(walk::samples(model));
        diags.extend(walk::private(model));
        diags.extend(walk::bounds(model));
        diags
    }

    /// The value of `steps` on every walk.
    fn supply(&self, model: &bts_lang::Model) -> Result<super::Supplied, bts_lang::Diag> {
        walk::supply(model)
    }

    fn guidance(&self) -> super::Guidance {
        super::Guidance {
            workflow: skill::WORKFLOW,
            presentation: "",
            definitions: skill::DEFINITIONS,
        }
    }
}
