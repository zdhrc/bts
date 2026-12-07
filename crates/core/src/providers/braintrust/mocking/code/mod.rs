//! How Braintrust places generated code: scorer registrations, tracing, evals and manifests.
mod evaluation;
mod registrations;
mod target;
mod tracing;

pub use crate::providers::agent::ManifestError;
pub use target::{CodeTarget, Error, resolve_slugs};
