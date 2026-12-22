//! The `sync` commands, which reconcile named Braintrust resources with a shape.
mod automations;
pub(crate) mod datasets;
mod project;

#[derive(Debug)]
pub enum Error {
    Project(String),
    Automations(automations::Error),
    Datasets(datasets::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Project(message) => f.write_str(message),
            Self::Automations(error) => error.fmt(f),
            Self::Datasets(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Project(_) => None,
            Self::Automations(source) => Some(source),
            Self::Datasets(source) => Some(source),
        }
    }
}

#[derive(Debug, clap::Args)]
#[command(about = "Sync named Braintrust resources from a bts shape.")]
pub struct Args {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, clap::Subcommand)]
enum Cmd {
    /// Sync human review fields, saved views, custom views and prompts.
    Project(project::Args),
    /// Sync scorer or Topics automations.
    Automations(automations::Args),
    /// Create or update datasets and their generated trace sources.
    Datasets(datasets::Args),
}

impl Args {
    pub fn run(self) -> Result<(), Error> {
        match self.command {
            Cmd::Project(args) => args.run().map_err(Error::Project),
            Cmd::Automations(args) => args.run().map_err(Error::Automations),
            Cmd::Datasets(args) => args.run().map_err(Error::Datasets),
        }
    }
}

fn render_state(event: bts_core::providers::braintrust::state::Progress) -> String {
    use bts_core::providers::braintrust::state::{Progress, ResourceKind};
    match event {
        Progress::Kept { name } => format!("kept shared resource {name:?}: another shape still owns it"),
        Progress::Deleted { kind, name, dry_run } => {
            let label = match kind {
                ResourceKind::Dataset => "dataset",
                ResourceKind::Facet => "facet",
                ResourceKind::TopicMap => "topic map",
                _ => "automation",
            };
            let verb = if dry_run { "would delete" } else { "deleted" };
            format!("{verb} {label} {name:?}")
        }
    }
}
