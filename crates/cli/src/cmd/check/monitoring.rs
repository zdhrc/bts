//! Read-only checks over trailing windows.
use crate::{config::Settings, diag::SourceDiags, selection};
use bts_core::providers::{DataProvider, Provider as _, braintrust};
use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub struct Args {
    /// Shape file or module directory.
    #[arg(long)]
    from: PathBuf,
    /// Exclusive end of the window, in Unix seconds. Defaults to now.
    #[arg(long)]
    at: Option<i64>,
    /// Select monitor.NAME. Repeat for multiple decisions.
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
        let at = self.at.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64
        });
        let report = braintrust::features::project::monitoring(&client, &model, &self.select, at)?;
        println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
        Ok(())
    }
}
