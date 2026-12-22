//! The `check` commands: a shape before it is generated from, and runs after they finish.
mod logs;
mod monitoring;
mod perf;
mod syntax;

use std::fmt;

#[derive(Debug, clap::Args)]
#[command(about = "Check a bts shape before generating from it, or inspect past runs.")]
pub struct Args {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, clap::Subcommand)]
enum Cmd {
    Monitoring(monitoring::Args),
    Syntax(syntax::Args),
    Perf(perf::Args),
    Logs(logs::Args),
}

impl Args {
    pub fn run(self) -> Result<(), Error> {
        match self.command {
            Cmd::Monitoring(args) => args.run().map_err(Error::Monitoring)?,
            Cmd::Syntax(args) => args.run()?,
            Cmd::Perf(args) => args.run()?,
            Cmd::Logs(args) => args.run()?,
        }

        Ok(())
    }
}

#[derive(Debug)]
pub enum Error {
    Monitoring(String),
    Syntax(syntax::Error),
    Perf(perf::Error),
    Logs(logs::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Monitoring(message) => formatter.write_str(message),
            Self::Syntax(source) => source.fmt(formatter),
            Self::Perf(source) => source.fmt(formatter),
            Self::Logs(source) => source.fmt(formatter),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Monitoring(_) => None,
            Self::Syntax(source) => Some(source),
            Self::Perf(source) => Some(source),
            Self::Logs(source) => Some(source),
        }
    }
}

impl From<logs::Error> for Error {
    fn from(source: logs::Error) -> Self {
        Self::Logs(source)
    }
}

impl From<syntax::Error> for Error {
    fn from(source: syntax::Error) -> Self {
        Self::Syntax(source)
    }
}

impl From<perf::Error> for Error {
    fn from(source: perf::Error) -> Self {
        Self::Perf(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{Cli, Cmd as RootCmd};
    use clap::Parser as _;

    fn parse_check(argv: &[&str]) -> Result<Args, clap::Error> {
        Cli::try_parse_from(argv).map(|cli| match cli.command {
            RootCmd::Check(args) => args,
            other => panic!("expected a check command, parsed {other:?}"),
        })
    }

    #[test]
    fn parses_the_syntax_subcommand() {
        let args = parse_check(&["bts", "check", "syntax", "shape.bt"]).unwrap();

        assert!(matches!(args.command, Cmd::Syntax(_)));
    }

    #[test]
    fn parses_the_perf_subcommand() {
        let args = parse_check(&["bts", "check", "perf", "shape.bt", "--count", "10", "--over", "1h"]).unwrap();

        assert!(matches!(args.command, Cmd::Perf(_)));
    }

    #[test]
    fn parses_the_logs_subcommand() {
        for argv in [
            &["bts", "check", "logs"][..],
            &["bts", "check", "logs", "--last"],
            &["bts", "check", "logs", "write-20260813T000000Z-1.jsonl"],
        ] {
            let args = parse_check(argv).unwrap();
            assert!(matches!(args.command, Cmd::Logs(_)));
        }
        // a named run and --last are mutually exclusive
        assert!(parse_check(&["bts", "check", "logs", "some-run", "--last"]).is_err());
    }

    #[test]
    fn requires_a_subcommand() {
        assert!(parse_check(&["bts", "check", "shape.bt"]).is_err());
        assert!(parse_check(&["bts", "check", "perf", "shape.bt"]).is_err());
    }
}
