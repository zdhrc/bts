//! Feedback is an explicit write, separate from review schema sync.
use crate::{config::Settings, diag::SourceDiags, selection};
use bts_core::providers::{DataProvider, Provider as _, braintrust};
use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub struct Args {
    /// Shape file or module directory.
    #[arg(long)]
    from: PathBuf,
    /// Print the feedback rows locally without logging them.
    #[arg(long)]
    dry_run: bool,
    /// Select feedback.NAME. Repeat for multiple decisions.
    #[arg(long,value_parser=crate::cmd::parse_selector)]
    select: Vec<selection::ResourceSelector>,
}

impl Args {
    pub fn run(self) -> Result<(), String> {
        let source = crate::source::Module::read(&self.from).map_err(|e| e.to_string())?;
        let model = crate::providers::SELECTED
            .compile_declared(&source.files(), true)
            .map_err(|diags| SourceDiags::module(&source, diags).to_string())?;
        let rows = braintrust::features::project::feedback_rows(&model, &self.from, &self.select)?;
        if self.dry_run {
            println!("{}", serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?);
            return Ok(());
        }
        if rows.is_empty() {
            println!("no feedback rows reached");
            return Ok(());
        }
        let settings = Settings::load().map_err(|e| e.to_string())?;
        let config = crate::providers::braintrust::config(&settings).map_err(|e| e.to_string())?;
        let client = crate::providers::SELECTED.client(&config).map_err(|e| e.to_string())?;
        let sent = braintrust::features::project::write_feedback(&client, &rows)?;
        println!("submitted {sent} feedback rows");
        Ok(())
    }
}
