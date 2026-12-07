//! How the cli prints what is wrong with a source, and the advice it adds to a provider error.
use bts_core::providers::Contributor as _;
use bts_lang::Diags;
use std::fmt;

// keep the original source and locations until the cli renders the failure
#[derive(Debug)]
pub struct SourceDiags {
    pub module: crate::source::Module,
    pub diags: Diags,
}

impl SourceDiags {
    #[cfg(test)]
    pub fn new(source_name: &str, source: &str, diags: Diags) -> Self {
        Self {
            module: crate::source::Module::single(source_name.to_owned(), source.to_owned()),
            diags,
        }
    }

    pub fn module(module: &crate::source::Module, diags: Diags) -> Self {
        Self {
            module: module.clone(),
            diags,
        }
    }
}

// a source with more wrong than this is read from the top, so the rest are counted
const SHOWN: usize = 20;

impl fmt::Display for SourceDiags {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, diag) in self.diags.iter().take(SHOWN).enumerate() {
            if index > 0 {
                formatter.write_str("\n")?;
            }
            let index = diag.r#where.source;
            let (name, source) = if let Some((name, text)) = self.module.0.get(index) {
                (name.as_str(), text.as_str())
            } else if let Some(file) = crate::providers::SELECTED
                .schema()
                .module_definition(self.module.0.len(), index)
            {
                (file.name, file.text)
            } else {
                ("<source>", "")
            };
            formatter.write_str(&diag.render(name, source))?;
        }
        let rest = self.diags.len().saturating_sub(SHOWN);
        if rest > 0 {
            write!(formatter, "\nand {rest} more, shown once these are fixed")?;
        }
        Ok(())
    }
}

impl std::error::Error for SourceDiags {}

// command suggestions belong to the interface, while core reports the failure
pub fn braintrust_config_error(error: &bts_core::providers::braintrust::config::Error) -> String {
    match error {
        bts_core::providers::braintrust::config::Error::MissingProjectName { .. }
        | bts_core::providers::braintrust::config::Error::MissingProjectId { .. } => {
            format!("{error}; select one with `bt switch`")
        }
        _ => error.to_string(),
    }
}

pub fn build_error(error: &crate::code::Error) -> String {
    match error {
        crate::code::Error::DuplicateSlug { .. } => format!("{error}; rename one"),
        crate::code::Error::DuplicateFile { .. } => format!("{error}; change a code scorer's file stem"),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bts_core::providers::Provider as _;

    #[test]
    fn a_long_list_of_diagnostics_is_cut_and_counted() {
        let source = "(a)-|:missing|->(b);\n".repeat(30);
        let diags = bts_lang::semantics::compile(&source).unwrap_err();
        let total = diags.len();
        assert!(total > SHOWN);
        let report = SourceDiags::new("many.bt", &source, diags).to_string();
        assert_eq!(report.matches("many.bt:").count(), SHOWN);
        assert!(report.ends_with(&format!("and {} more, shown once these are fixed", total - SHOWN)));
    }

    #[test]
    fn preserves_language_diagnostics_until_rendering() {
        let source = "(run:task {\n\toutput: })";
        let diags = bts_lang::semantics::compile(source).unwrap_err();
        let expected = diags
            .iter()
            .map(|diag| diag.render("shape.bt", source))
            .collect::<Vec<_>>()
            .join("\n");
        let report = SourceDiags::new("shape.bt", source, diags.clone());
        assert_eq!(report.diags, diags);
        assert_eq!(report.module.0[0].1, source);
        assert_eq!(report.to_string(), expected);
    }

    #[test]
    fn definition_conflicts_point_to_the_user_declaration() {
        let source = "+(span:vertex);\n+(span:vertex);";
        let errors = crate::providers::SELECTED.compile_module(source, false).unwrap_err();
        let report = SourceDiags::new("shape.bt", source, errors).to_string();
        assert!(report.contains("shape.bt:"));
        assert!(!report.contains("braintrust.bt:"));
        assert!(report.contains("duplicate kind or schema name"));
        assert!(report.contains("+(span:vertex"));
    }

    #[test]
    fn adds_command_guidance_without_changing_the_sdk_error() {
        let error = bts_core::providers::braintrust::config::Error::MissingProjectId {
            path: "context.json".into(),
        };
        assert!(!error.to_string().contains("bt switch"));
        assert!(braintrust_config_error(&error).ends_with("select one with `bt switch`"));
    }
}
