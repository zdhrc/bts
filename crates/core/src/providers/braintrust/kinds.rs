//! The Braintrust kinds that are built in Rust.
//!
//! A kind is built here when it answers a trait, which a definition written in the
//! language cannot do. The definition of the same name in [`super::defs`] gives its schema.
use bts_lang::{KindDef, ext, kinds, traits};
use std::sync::LazyLock;

// what `calls` answers: its target runs inside its source
#[derive(Debug)]
struct Calls;
impl traits::Element for Calls {}
impl traits::Connector for Calls {}
impl traits::Call for Calls {}

/// The `calls` edge: an edge of the control flow graph and of the call graph.
pub fn calls() -> KindDef {
    static CALLS: LazyLock<KindDef> = LazyLock::new(|| ext::edge("calls").extends(kinds::Control).call(Calls).build().into());
    CALLS.clone()
}
