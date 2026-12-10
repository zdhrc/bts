//! The `build` command: scorer files or a callable mock agent, written from a shape.
use crate::config::Settings;
use crate::diag::SourceDiags;
use crate::logging;
use crate::providers::{AgentAdapter, CodeAdapter, Plain, braintrust};
use crate::{code, selection};
use bts_core::providers::CodeProvider;
use bts_core::providers::Provider as _;
use code::AgentTarget as _;
use std::{env, fmt, path::PathBuf};

#[derive(Debug, clap::Args)]
#[command(about = "Build scorer files or a callable mock agent.")]
pub struct Args {
    /// The artifact to generate; defaults to scorers.
    #[arg(value_enum, default_value = "scorers")]
    target: Artifact,

    /// The bts file or module directory to build.
    #[arg(long, value_name = "PATH")]
    from: PathBuf,

    /// The output language; defaults to python for agents.
    #[arg(long, value_name = "LANG", value_enum)]
    lang: Option<Lang>,

    /// The codebase root. Generated files are organized under `src/`.
    #[arg(long, value_name = "DIR", default_value = ".")]
    out: PathBuf,

    /// Select an agent or experiment and its dependencies. Repeat to select more.
    #[arg(long, value_name = "TRAVERSAL", value_parser = crate::cmd::parse_selector)]
    select: Vec<selection::ResourceSelector>,

    /// The seed for generated evaluation cases. Agent builds default to 42.
    #[arg(long)]
    seed: Option<u64>,

    /// Print phase timings to standard error while running.
    #[arg(long)]
    profile: bool,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum Artifact {
    Scorers,
    Agent,
}

// keep command argument parsing out of the language crate
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum Lang {
    Python,
    Typescript,
}

impl Lang {
    fn into_model(self) -> bts_core::mocking::ScorerLang {
        match self {
            Self::Python => bts_core::mocking::ScorerLang::Python,
            Self::Typescript => bts_core::mocking::ScorerLang::Typescript,
        }
    }
}

impl Args {
    pub fn run(self) -> Result<(), Error> {
        let settings = Settings::load().map_err(|error| Error::Braintrust(Box::new(error.into())))?;
        let log_path = logging::init("build", self.profile, &settings);
        tracing::info!(
            version = env!("CARGO_PKG_VERSION"),
            argv = %env::args().skip(1).collect::<Vec<_>>().join(" "),
            "run started",
        );

        // a module that declares braintrust builds for it, and any other builds code that depends on no service
        let options = matches!(self.target, Artifact::Scorers) && (!self.select.is_empty() || self.seed.is_some());
        let result = match self.compile::<braintrust::Adapter>() {
            // options a scorer build does not take are reported before the shape is read
            _ if options => Err(Error::Braintrust(Box::new(BuildError::AgentOptions))),
            Err(error) => Err(Error::Braintrust(Box::new(error))),
            Ok(compiled) => {
                let declared = &compiled.0.walked.graph.providers;
                match (self.target, declared.iter().any(|provider| provider == "braintrust")) {
                    (Artifact::Scorers, true) => self
                        .execute(&braintrust::Adapter, compiled)
                        .map_err(|error| Error::Braintrust(Box::new(error))),
                    (Artifact::Agent, true) => self
                        .execute_agent(&braintrust::Adapter, compiled)
                        .map_err(|error| Error::Braintrust(Box::new(error))),
                    (Artifact::Scorers, false) => self.execute(&Plain, compiled).map_err(|error| Error::Plain(Box::new(error))),
                    (Artifact::Agent, false) => self
                        .execute_agent(&Plain, compiled)
                        .map_err(|error| Error::Plain(Box::new(error))),
                }
            }
        };
        if let Err(error) = &result {
            tracing::error!(%error, "run failed");
            if let Some(path) = &log_path {
                eprintln!("run log: {}", path.display());
            }
        }

        result
    }

    fn execute<A: CodeAdapter>(self, adapter: &A, (model, source): Compiled) -> Result<(), ExecutionError<A>> {
        if !self.select.is_empty() || self.seed.is_some() {
            return Err(BuildError::AgentOptions);
        }
        if model.scorers.is_empty() {
            return Err(BuildError::NoScorers);
        }
        let provider = adapter.provider();
        let config = adapter.config().map_err(BuildError::Adapter)?;
        let lang = self.lang.map(Lang::into_model);
        let target = provider.code(&config);
        let emitter = provider.emitter();
        let assembly = tracing::info_span!("assemble")
            .in_scope(|| code::assemble(&model, &model.scorers, lang, &emitter, &target))
            .map_err(|error| match error {
                code::AssemblyError::Unsupported(diags) => self.invalid(&source, diags),
                error => BuildError::Plan(error),
            })?;
        let files = code::writing::Directory::new(&self.out);
        let context = code::CodebaseContext {
            root: &self.out,
            files: &files,
        };
        let plan = code::plan_codebase(&assembly, &target, &context).map_err(BuildError::Codebase)?;
        self.write(plan, adapter, model.scorers.len())
    }

    fn execute_agent<A: AgentAdapter>(self, adapter: &A, (model, source): Compiled) -> Result<(), ExecutionError<A>>
    where
        <A::Provider as CodeProvider>::Target: code::AgentTarget,
    {
        let model =
            bts_core::providers::braintrust::mocking::select_agents(&model, &self.select).map_err(BuildError::Selection)?;
        let lang = self
            .lang
            .map(Lang::into_model)
            .unwrap_or(bts_core::mocking::ScorerLang::Python);
        let target = adapter
            .agent_target(&model, self.seed.unwrap_or(42))
            .map_err(BuildError::Adapter)?;
        let assembly = tracing::info_span!("assemble")
            .in_scope(|| adapter.assemble_agents(&model, lang, &target))
            .map_err(|error| match error {
                code::AgentError::Unsupported(diags) => self.invalid(&source, diags),
                code::AgentError::Generation(reason) => BuildError::Agent(reason),
            })?;
        let files = code::writing::Directory::new(&self.out);
        let context = code::CodebaseContext {
            root: &self.out,
            files: &files,
        };
        let plan = target
            .agent_codebase(&assembly.files, lang, &context)
            .map_err(BuildError::Codebase)?;
        self.write(plan, adapter, model.scorers.len())
    }

    // the source is returned with the model so a later stage can show a mistake where it was written
    fn compile<A: CodeAdapter>(&self) -> Result<Compiled, ExecutionError<A>> {
        let source = crate::source::Module::read(&self.from).map_err(|source| BuildError::ReadShape {
            path: self.from.clone(),
            source,
        })?;
        let model = tracing::info_span!("compile")
            .in_scope(|| crate::providers::SELECTED.compile_declared(&source.files(), false))
            .map_err(|diags| self.invalid(&source, diags))?;
        Ok((model, source))
    }

    fn invalid<A, E, T>(&self, source: &crate::source::Module, diags: bts_lang::Diags) -> BuildError<A, E, T> {
        BuildError::InvalidShape {
            details: SourceDiags::module(source, diags),
        }
    }

    fn write<A: CodeAdapter>(
        &self,
        mut plan: code::CodebasePlan,
        adapter: &A,
        scorers: usize,
    ) -> Result<(), ExecutionError<A>> {
        code::writing::format_plan(&mut plan).map_err(BuildError::Format)?;
        let built = tracing::info_span!("build")
            .in_scope(|| {
                code::writing::build(&plan, &self.out, |path, diff| {
                    println!("updating {}:\n{diff}", path.display());
                })
            })
            .map_err(BuildError::Build)?;

        for source in &built {
            let verb = match source.action {
                code::writing::Action::Created => "created",
                code::writing::Action::Updated => "updated",
                code::writing::Action::Unchanged => "unchanged",
            };
            if source.slugs.is_empty() {
                println!("{verb} {}", source.path.display());
            } else {
                println!("{verb} {} ({})", source.path.display(), source.slugs.join(", "));
            }
        }
        let written = built
            .iter()
            .filter(|source| source.action != code::writing::Action::Unchanged)
            .count();
        tracing::info!(written, scorers, "build finished");
        if matches!(self.target, Artifact::Scorers) {
            adapter.report_build(&self.out, &built);
        }

        Ok(())
    }
}

type Compiled = (bts_core::mocking::Model, crate::source::Module);

/// Why a build failed, for the provider the module was built with.
#[derive(Debug)]
pub enum Error {
    Braintrust(Box<ExecutionError<braintrust::Adapter>>),
    Plain(Box<ExecutionError<Plain>>),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Braintrust(source) => source.fmt(formatter),
            Self::Plain(source) => source.fmt(formatter),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Braintrust(source) => std::error::Error::source(source),
            Self::Plain(source) => std::error::Error::source(source),
        }
    }
}

type ExecutionError<A> = BuildError<
    <A as CodeAdapter>::Error,
    <<<A as CodeAdapter>::Provider as CodeProvider>::Emitter as code::Emitter>::Error,
    <<<A as CodeAdapter>::Provider as CodeProvider>::Target as code::Target>::Error,
>;

#[derive(Debug)]
pub enum BuildError<A, E, T> {
    ReadShape { path: PathBuf, source: std::io::Error },
    InvalidShape { details: SourceDiags },
    NoScorers,
    AgentOptions,
    Selection(selection::Error),
    Agent(String),
    Format(String),
    Plan(code::AssemblyError<E, T>),
    Codebase(T),
    Config(crate::config::Error),
    Adapter(A),
    Build(code::writing::Error),
}

impl<A: fmt::Display, E: fmt::Display, T: fmt::Display> fmt::Display for BuildError<A, E, T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadShape { path, source } => {
                write!(formatter, "failed to read shape {}: {source}", path.display())
            }
            Self::InvalidShape { details } => write!(formatter, "cannot build this shape:\n{details}"),
            Self::Agent(reason) => write!(formatter, "failed to build agents: {reason}"),
            Self::Format(reason) => write!(formatter, "failed to format generated code: {reason}"),
            Self::NoScorers => formatter.write_str("the shape declares no scorer"),
            Self::AgentOptions => formatter.write_str("--select and --seed require the agent build target"),
            Self::Selection(source) => write!(formatter, "--select: {source}"),
            Self::Plan(source) => {
                let message = match source {
                    code::AssemblyError::Plan(source) => crate::diag::build_error(source),
                    _ => source.to_string(),
                };
                write!(formatter, "failed to build the scorers: {message}")
            }
            Self::Codebase(source) => source.fmt(formatter),
            Self::Config(source) => source.fmt(formatter),
            Self::Adapter(source) => source.fmt(formatter),
            Self::Build(source) => source.fmt(formatter),
        }
    }
}

impl<A, E, T> std::error::Error for BuildError<A, E, T>
where
    A: std::error::Error + 'static,
    E: std::error::Error + 'static,
    T: std::error::Error + 'static,
{
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidShape { details } => Some(details),
            Self::ReadShape { source, .. } => Some(source),
            Self::Plan(source) => Some(source),
            Self::Selection(source) => Some(source),
            Self::Codebase(source) => Some(source),
            Self::Config(source) => Some(source),
            Self::Adapter(source) => Some(source),
            Self::Build(source) => Some(source),
            _ => None,
        }
    }
}

impl<A, E, T> From<crate::config::Error> for BuildError<A, E, T> {
    fn from(source: crate::config::Error) -> Self {
        Self::Config(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;
    use std::fs;

    #[derive(Debug, clap::Parser)]
    struct TestCli {
        #[command(flatten)]
        args: Args,
    }

    #[test]
    fn requires_a_shape() {
        assert!(TestCli::try_parse_from(["build"]).is_err());
    }

    #[test]
    fn parses_lang_and_out() {
        let cli = TestCli::parse_from(["build", "--from", "a.bt", "--lang", "typescript", "--out", "gen"]);
        assert!(matches!(cli.args.lang, Some(Lang::Typescript)));
        assert_eq!(cli.args.out, PathBuf::from("gen"));
    }

    #[test]
    fn parses_agent_target() {
        let cli = TestCli::parse_from(["build", "agent", "--from", "a.bt"]);
        assert!(matches!(cli.args.target, Artifact::Agent));
        let cli = TestCli::parse_from(["build", "--from", "a.bt"]);
        assert!(matches!(cli.args.target, Artifact::Scorers));
    }

    #[test]
    fn parses_agent_selection_and_seed_without_changing_scorer_defaults() {
        let cli = TestCli::parse_from([
            "build",
            "agent",
            "--from",
            "a.bt",
            "--select",
            "agent.support",
            "--select",
            "experiment.baseline",
            "--seed",
            "19",
        ]);
        assert_eq!(cli.args.select.len(), 2);
        assert_eq!(cli.args.select[0].kind, "agent");
        assert_eq!(cli.args.select[1].name, "baseline");
        assert_eq!(cli.args.seed, Some(19));
        let cli = TestCli::parse_from(["build", "agent", "--from", "a.bt"]);
        assert_eq!(cli.args.seed.unwrap_or(42), 42);
        for flags in [["--select", "agent.support"], ["--seed", "42"]] {
            let cli = TestCli::parse_from(["build", "--from", "missing.bt", flags[0], flags[1]]);
            assert!(matches!(
                cli.args.execute(
                    &braintrust::Adapter,
                    (
                        Default::default(),
                        crate::source::Module::single("missing.bt".to_owned(), String::new())
                    )
                ),
                Err(BuildError::AgentOptions)
            ));
        }
    }

    #[test]
    fn agent_selection_precedes_adapter_configuration_and_passes_the_seed() {
        struct SelectedAgent;
        impl CodeAdapter for SelectedAgent {
            type Provider = crate::providers::Selected;
            type Error = std::io::Error;
            fn provider(&self) -> Self::Provider {
                crate::providers::SELECTED
            }
            fn config(&self) -> Result<String, Self::Error> {
                unreachable!()
            }
            fn report_build(&self, _: &std::path::Path, _: &[code::writing::Built]) {
                unreachable!()
            }
        }
        impl AgentAdapter for SelectedAgent {
            fn agent_target(
                &self,
                model: &bts_core::mocking::Model,
                seed: u64,
            ) -> Result<bts_core::providers::braintrust::mocking::code::CodeTarget, Self::Error> {
                assert_eq!(model.agents.len(), 1);
                assert_eq!(model.agents[0].name, "standalone");
                assert!(bts_core::providers::braintrust::resources(model).experiments.is_empty());
                assert_eq!(model.scorers.len(), 1);
                assert_eq!(model.scorers[0].name, "quality");
                Err(std::io::Error::other(format!("selected seed {seed}")))
            }
        }
        let path = std::env::temp_dir().join(format!("bts-agent-selection-{}.bt", uuid::Uuid::new_v4()));
        fs::write(
            &path,
            r#"(braintrust:provider);
(agent_standalone:agent{name: "standalone"} {input: null, output: standalone.output});
(agent_standalone)-|:control|->(standalone);
(standalone:task {
    output: "hello",
    input: agent_standalone.input
});
(agent_unrelated:agent{name: "unrelated"} {input: null, output: unrelated.output});
(agent_unrelated)-|:control|->(unrelated);
(unrelated:task {
    output: "other",
    input: agent_unrelated.input
});
(cases:dataset {
    cases: [(one)]
});
(one:case {
    input: "question"
});
(quality:scorer {
    score: 1
});
(experiment_unrelated:experiment{name: "unrelated"} {
    task: (unrelated),
    dataset: (cases),
    scorers: [(quality)]
});"#,
        )
        .unwrap();
        let cli = TestCli::parse_from([
            "build",
            "agent",
            "--from",
            path.to_str().unwrap(),
            "--select",
            "agent.standalone",
            "--seed",
            "19",
        ]);
        assert!(matches!(
            cli.args.compile::<SelectedAgent>().and_then(|compiled| cli.args.execute_agent(&SelectedAgent, compiled)),
            Err(BuildError::Adapter(error)) if error.to_string() == "selected seed 19"
        ));
        let cli = TestCli::parse_from([
            "build",
            "agent",
            "--from",
            path.to_str().unwrap(),
            "--select",
            "agent.missing",
        ]);
        assert!(matches!(
            cli.args
                .compile::<SelectedAgent>()
                .and_then(|compiled| cli.args.execute_agent(&SelectedAgent, compiled)),
            Err(BuildError::Selection(selection::Error::Unknown { .. }))
        ));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn out_defaults_to_the_current_directory() {
        let cli = TestCli::parse_from(["build", "--from", "a.bt"]);
        assert_eq!(cli.args.out, PathBuf::from("."));
    }
    #[test]
    fn scorer_execution_accepts_an_adapter_without_agent_support() {
        struct ScorerOnly;
        impl CodeAdapter for ScorerOnly {
            type Provider = crate::providers::Selected;
            type Error = std::io::Error;
            fn provider(&self) -> Self::Provider {
                crate::providers::SELECTED
            }
            fn config(&self) -> Result<String, Self::Error> {
                Err(std::io::Error::other("scorer settings"))
            }
            fn report_build(&self, _: &std::path::Path, _: &[code::writing::Built]) {
                unreachable!()
            }
        }
        let path = std::env::temp_dir().join(format!("bts-scorer-adapter-{}.bt", uuid::Uuid::new_v4()));
        fs::write(
            &path,
            r#"(agent:provider);
(quality:scorer {
    score: 1
});"#,
        )
        .unwrap();
        let cli = TestCli::parse_from(["build", "--from", path.to_str().unwrap()]);
        let result = (cli.args.compile::<ScorerOnly>()).and_then(|compiled| cli.args.execute(&ScorerOnly, compiled));
        fs::remove_file(path).unwrap();
        assert!(matches!(result, Err(BuildError::Adapter(error)) if error.to_string() == "scorer settings"));
    }
}
