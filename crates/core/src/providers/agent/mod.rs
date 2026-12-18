//! The agent provider: an agent, the steps it runs and the scorer that scores them.
//!
//! Its [`kinds`] are the agent, the spans its steps emit and the scorer. Its
//! lowering checks that an agent is one the mocking consumers can run and lays
//! it out as a plan for them. It knows nothing of where traces are sent, so a
//! provider that delivers them builds on it through [`On`](super::On).
//!
//! Its [`CodeTarget`] builds an agent as source that runs by itself and takes no
//! logger. A provider that keeps a trace wraps it and adds its own files.

pub mod functions;
pub mod kinds;
pub(crate) mod lowering;
pub mod manifests;
pub mod skill;

pub use lowering::SCHEMA;
pub use manifests::ManifestError;

/// The agent provider: its schema and its lowering for the mocking consumers.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bundle;

impl super::Bundle for Bundle {
    const ID: &'static str = "agent";
}

/// Compiles source with the agent definitions for the mocking consumers.
pub fn compile(source: &str) -> Result<crate::mocking::Model, String> {
    super::Provider::compile(&Bundle, source)
}

impl super::Contributor for Bundle {
    fn schema(&self) -> bts_lang::ProviderSchema<'static> {
        lowering::SCHEMA
    }

    fn functions(&self) -> &'static [crate::mocking::Function] {
        functions::FUNCTIONS
    }

    fn guidance(&self) -> super::Guidance {
        super::Guidance {
            workflow: "",
            presentation: "",
            definitions: skill::GRAPH,
        }
    }

    fn elements(&self, model: &bts_lang::Model) -> Vec<bts_lang::ElementId> {
        lowering::elements(model)
    }
}

impl super::Provider for Bundle {
    type Lowered = crate::mocking::Model;

    /// Lowers the agents and scorers of a graph for the shared mock data and mock code consumers.
    fn lower(
        &self,
        model: &bts_lang::Model,
        functions: &'static [crate::mocking::Function],
    ) -> Result<crate::mocking::Model, bts_lang::Diag> {
        lowering::lower(model, functions, &super::Supplied::default())
    }

    fn lowers(&self, model: &bts_lang::Model) -> bool {
        (model.vertices.iter()).any(|vertex| vertex.def.detail::<kinds::Role>().is_some())
    }

    /// Lowers an agent graph whose steps read what a contributor built beside it.
    fn lower_with(
        &self,
        model: &bts_lang::Model,
        functions: &'static [crate::mocking::Function],
        supplied: &super::Supplied,
    ) -> Result<crate::mocking::Model, bts_lang::Diag> {
        lowering::lower(model, functions, supplied)
    }
}

impl super::CodeProvider for Bundle {
    type CodeConfig = ();
    type Emitter = crate::mocking::code::languages::Languages;
    type Target = CodeTarget;

    fn emitter(&self) -> Self::Emitter {
        crate::mocking::code::languages::Languages
    }

    fn code(&self, (): &()) -> CodeTarget {
        CodeTarget
    }
}

use crate::mocking::ScorerLang;
use crate::mocking::code::{
    AgentTarget, Assembly, CodeGroup, CodebaseContext, CodebaseFile, CodebasePlan, CodebaseRemoval, Judge, Module, SourceFile,
    Target, planning,
};
use std::path::PathBuf;

/// Builds agents and scorers as source that depends on no service.
///
/// An agent built for it takes no logger and its runtime has no span hooks. It
/// writes the manifests that make the source installable, naming only the
/// packages the source imports.
#[derive(Clone, Copy, Debug, Default)]
pub struct CodeTarget;

impl Target for CodeTarget {
    type Error = CodeError;

    fn slug(&self, name: &str) -> Option<String> {
        let words: Vec<String> = name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        (!words.is_empty()).then(|| words.join("-"))
    }

    fn code(&self, group: CodeGroup<'_>, module: Module) -> Result<Vec<SourceFile>, CodeError> {
        let mut contents = module.source;
        if group.lang == ScorerLang::Typescript {
            contents.push_str(&format!("\nexport {{ {} }};\n", module.functions.join(", ")));
        }
        Ok(vec![SourceFile {
            name: planning::callable_name(group.stem, group.lang),
            contents,
            slugs: group.items.iter().map(|item| item.slug.to_owned()).collect(),
            lang: group.lang,
        }])
    }

    fn judge(&self, judge: Judge<'_>) -> Result<SourceFile, CodeError> {
        Err(CodeError::Judge(judge.name.to_owned()))
    }

    fn codebase(&self, assembly: &Assembly, context: &CodebaseContext<'_>) -> Result<CodebasePlan, CodeError> {
        let mut files = manifests::plan(assembly, context, &[], &[]).map_err(CodeError::Manifest)?;
        files.extend(placed(&assembly.files, "src/evals/scorers"));
        Ok(CodebasePlan {
            files,
            removals: Vec::new(),
        })
    }
}

impl AgentTarget for CodeTarget {
    fn tracing(&self, _: ScorerLang) -> Option<&str> {
        None
    }

    fn agent_codebase(
        &self,
        sources: &[SourceFile],
        lang: ScorerLang,
        context: &CodebaseContext<'_>,
    ) -> Result<CodebasePlan, CodeError> {
        let mut files = manifests::plan_agents(sources, lang, context, &[]).map_err(CodeError::Manifest)?;
        files.extend(placed(sources, ""));
        Ok(CodebasePlan {
            files,
            removals: replaced(sources, &["src/agents/"], context).map_err(CodeError::Manifest)?,
        })
    }
}

fn placed(sources: &[SourceFile], folder: &str) -> Vec<CodebaseFile> {
    (sources.iter())
        .map(|source| CodebaseFile {
            path: std::path::Path::new(folder).join(&source.name),
            contents: source.contents.clone(),
            slugs: source.slugs.clone(),
        })
        .collect()
}

/// The generated files an earlier layout left at the root, which the sources in these folders replace.
///
/// A file is removed only where bts wrote it, which its first line says.
pub fn replaced(
    sources: &[SourceFile],
    folders: &[&str],
    context: &CodebaseContext<'_>,
) -> Result<Vec<CodebaseRemoval>, ManifestError> {
    let mut candidates = std::collections::BTreeSet::new();
    for source in sources {
        let Some(name) = folders.iter().find_map(|folder| source.name.strip_prefix(folder)) else {
            continue;
        };
        if let Some((package, "agent.py" | "agent.mts")) = name.split_once('/')
            && source.name.starts_with("src/agents/")
        {
            let extension = name.rsplit_once('.').unwrap().1;
            let old = format!("{package}_agent.{extension}");
            candidates.insert(PathBuf::from(&old));
            candidates.insert(PathBuf::from("src/agents").join(old));
        }
        if name.contains('/') {
            continue;
        }
        candidates.insert(PathBuf::from(name));
        if source.name.starts_with("src/agents/")
            && let Some((stem, extension)) = name.rsplit_once('.')
        {
            candidates.insert(format!("{stem}_agent.{extension}").into());
        }
    }
    let mut removals = Vec::new();
    for path in candidates {
        let read = context.files.read(&path).map_err(|source| ManifestError::Read {
            path: context.root.join(&path),
            source,
        })?;
        if let Some(contents) = read {
            let lowercase = contents.to_ascii_lowercase();
            if lowercase.starts_with("# generated by bts;") || lowercase.starts_with("// generated by bts;") {
                removals.push(CodebaseRemoval {
                    path,
                    expected: contents,
                });
            }
        }
    }
    Ok(removals)
}

/// Why source could not be built or placed.
#[derive(Debug)]
pub enum CodeError {
    /// A judge asks a model, which needs a provider that runs one.
    Judge(String),
    /// A manifest or a file already in the codebase could not be read or merged.
    Manifest(ManifestError),
}

impl std::fmt::Display for CodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Judge(name) => write!(
                formatter,
                "scorer \"{name}\" is a judge, which needs a provider that runs models"
            ),
            Self::Manifest(source) => source.fmt(formatter),
        }
    }
}

impl std::error::Error for CodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Judge(_) => None,
            Self::Manifest(source) => Some(source),
        }
    }
}
