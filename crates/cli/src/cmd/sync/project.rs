//! Sync project resources separately from dataset writes and agent execution.
use crate::{config::Settings, diag::SourceDiags, selection};
use bts_core::providers::{DataProvider, Provider as _, braintrust};
use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub struct Args {
    /// Shape file or module directory.
    #[arg(long)]
    from: PathBuf,
    /// Read the project and show changes without writing.
    #[arg(long)]
    dry_run: bool,
    /// Allow updates to existing resources with matching names and identities.
    #[arg(long)]
    update: bool,
    /// Select review.NAME, view.NAME, custom_view.NAME, prompt.NAME, discovery.NAME, remote_source.NAME or playground.NAME.
    #[arg(long,value_parser=crate::cmd::parse_selector)]
    select: Vec<selection::ResourceSelector>,
}

impl Args {
    pub fn run(self) -> Result<(), String> {
        let source = crate::source::Module::read(&self.from).map_err(|e| e.to_string())?;
        let model = crate::providers::SELECTED
            .compile_declared(&source.files(), true)
            .map_err(|diags| SourceDiags::module(&source, diags).to_string())?;
        let settings = Settings::load().map_err(|e| e.to_string())?;
        let config = crate::providers::braintrust::config(&settings).map_err(|e| e.to_string())?;
        let client = crate::providers::SELECTED.client(&config).map_err(|e| e.to_string())?;
        braintrust::features::project::sync(
            &braintrust::resources(&model).project,
            &self.select,
            &client,
            self.dry_run,
            self.update,
            |line| println!("{line}"),
        )
    }
}
