//! Generated events as Braintrust reads them, and their delivery.
mod format;
#[cfg(feature = "native")]
mod sink;
pub mod traces;

#[cfg(feature = "native")]
pub(crate) use format::span_type;
pub use format::{Batch, Error, Event, Format, SpanAttributes};
#[cfg(feature = "native")]
pub use sink::TraceSink;
