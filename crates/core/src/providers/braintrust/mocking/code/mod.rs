//! How Braintrust places generated code: scorer registrations, tracing, evals and manifests.
mod evaluation;
mod manifests;
mod registrations;
mod target;
mod tracing;

pub use manifests::ManifestError;
pub use target::{CodeTarget, Error, resolve_slugs};
