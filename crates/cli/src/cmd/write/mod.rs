//! The `write` commands, which generate data from a shape and send it to Braintrust.
mod experiments;
mod feedback;
mod traces;

use std::fmt;

#[derive(Debug, clap::Args)]
#[command(about = "Generate and write synthetic Braintrust data.")]
pub struct Args {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, clap::Subcommand)]
enum Cmd {
    /// Record synthetic feedback on existing Braintrust project log rows.
    Feedback(feedback::Args),
    /// Generate production traces over a time window.
    Traces(traces::Args),
    /// Generate dataset results and evaluate them with deployed scorers.
    Experiments(experiments::Args),
}

impl Args {
    pub fn run(self) -> Result<(), Error> {
        match self.command {
            Cmd::Feedback(args) => args.run().map_err(Error::Feedback)?,
            Cmd::Traces(args) => args.run()?,
            Cmd::Experiments(args) => args.run()?,
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum Error {
    Feedback(String),
    Traces(traces::Error),
    Experiments(experiments::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Feedback(message) => formatter.write_str(message),
            Self::Traces(source) => source.fmt(formatter),
            Self::Experiments(source) => source.fmt(formatter),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Feedback(_) => None,
            Self::Traces(source) => Some(source),
            Self::Experiments(source) => Some(source),
        }
    }
}

impl From<traces::Error> for Error {
    fn from(source: traces::Error) -> Self {
        Self::Traces(source)
    }
}

impl From<experiments::Error> for Error {
    fn from(source: experiments::Error) -> Self {
        Self::Experiments(source)
    }
}
