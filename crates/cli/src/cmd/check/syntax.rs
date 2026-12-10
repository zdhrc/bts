//! The `check syntax` command: checks that a shape compiles and that traces can be generated from it.
use crate::diag::SourceDiags;
use bts_core::providers::Provider;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, clap::Args)]
#[command(about = "Check that bts source is valid and that traces can be generated from it.")]
pub struct Args {
    /// The source file or module directory to check. Use `-` to read standard input.
    #[arg(value_name = "PATH")]
    path: PathBuf,
}

impl Args {
    pub fn run(self) -> Result<(), Error> {
        let (source_name, src) = if self.path == Path::new("-") {
            let src = io::read_to_string(io::stdin()).map_err(Error::ReadStdin)?;
            ("<stdin>".to_owned(), crate::source::Module::single("<stdin>".to_owned(), src))
        } else {
            let src = crate::source::Module::read(&self.path).map_err(|source| Error::Read {
                path: self.path.clone(),
                source,
            })?;
            (self.path.display().to_string(), src)
        };

        match crate::providers::SELECTED.check_declared(&src.files()) {
            Ok(()) => {
                println!("{source_name}: valid");
                Ok(())
            }
            Err(diags) => Err(Error::Invalid {
                details: SourceDiags::module(&src, diags),
            }),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Read { path: PathBuf, source: io::Error },
    ReadStdin(io::Error),
    Invalid { details: SourceDiags },
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => write!(formatter, "could not read {}: {source}", path.display()),
            Self::ReadStdin(source) => write!(formatter, "could not read stdin: {source}"),
            Self::Invalid { details } => write!(formatter, "source is invalid:\n{details}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Invalid { details } => Some(details),
            Self::Read { source, .. } => Some(source),
            Self::ReadStdin(source) => Some(source),
        }
    }
}
