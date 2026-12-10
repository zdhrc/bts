//! A request to generate traces, and how its window and volume resolve to a count and a span of time.
use super::Distribution;
use crate::mocking::Model;
use crate::selection::filter::WriteFilter;
use std::{
    fmt,
    num::NonZeroUsize,
    time::{Duration, SystemTime},
};

/// Inputs for generating traces and resolving their attachments.
pub struct Request<'a> {
    pub model: Model,
    pub count: usize,
    pub over: Duration,
    pub distribution: Distribution,
    pub until: SystemTime,
    pub seed: u64,
    pub filter: &'a WriteFilter,
    pub source: &'a std::path::Path,
    /// The traces of each agent, when agents arrive on their own. With any, `count` and `distribution` are left aside.
    pub streams: Vec<Stream>,
}

/// The traces of one agent across the window.
#[derive(Debug, Clone)]
pub struct Stream {
    /// The agent vertex.
    pub agent: bts_lang::VertexId,
    /// How many traces it has.
    pub count: usize,
    /// How they are placed across the window.
    pub distribution: Distribution,
}

pub enum Window {
    Relative { over: Duration, offset: Duration },
    Absolute { start: SystemTime, end: SystemTime },
}

pub enum Volume {
    Count(NonZeroUsize),
    Rate(f64),
}

#[derive(Debug)]
pub enum Error {
    EmptyWindow,
    OffsetOutOfRange,
    NoTracesAtRate,
    InvalidRate,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmptyWindow => "window end must be after its start",
            Self::OffsetOutOfRange => "offset reaches further back than timestamps can represent",
            Self::NoTracesAtRate => "rate over this window rounds to zero traces",
            Self::InvalidRate => "rate must be finite, positive, and produce a representable trace count",
        })
    }
}
impl std::error::Error for Error {}

pub fn resolve(window: Window, volume: Volume, now: SystemTime) -> Result<(usize, Duration, SystemTime), Error> {
    let (over, until) = span(window, now)?;
    let count = match volume {
        Volume::Count(count) => count.get(),
        Volume::Rate(rate) => match count(rate, over)? {
            0 => return Err(Error::NoTracesAtRate),
            count => count,
        },
    };
    Ok((count, over, until))
}

/// How long a window is and when it ends.
pub fn span(window: Window, now: SystemTime) -> Result<(Duration, SystemTime), Error> {
    let (over, until) = match window {
        Window::Relative { over, offset } => (over, now.checked_sub(offset).ok_or(Error::OffsetOutOfRange)?),
        Window::Absolute { start, end } => (end.duration_since(start).map_err(|_| Error::EmptyWindow)?, end),
    };
    if over.is_zero() {
        return Err(Error::EmptyWindow);
    }
    Ok((over, until))
}

/// How many traces a rate in traces a second comes to over a window, which may be none.
pub fn count(rate: f64, over: Duration) -> Result<usize, Error> {
    let count = (rate * over.as_secs_f64()).round();
    if !rate.is_finite() || rate <= 0.0 || !count.is_finite() || count >= usize::MAX as f64 {
        return Err(Error::InvalidRate);
    }
    Ok(count as usize)
}
