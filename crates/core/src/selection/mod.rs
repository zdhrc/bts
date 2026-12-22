//! Selects the agents of a model by traversal, and names the resources a provider selects the same way.
pub mod filter;

use crate::mocking::{self, Model};
use std::{collections::BTreeSet, str::FromStr};

#[derive(Debug, Clone)]
pub struct ResourceSelector {
    pub kind: String,
    pub name: String,
}

/// A selector that could not be parsed or does not name a supported resource.
#[derive(Debug)]
pub enum ParseError {
    Syntax(mocking::Diags),
    Expected(&'static str),
}
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax(diags) => f.write_str(&diags.iter().map(|d| d.what.as_str()).collect::<Vec<_>>().join("\n")),
            Self::Expected(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for ParseError {}

impl FromStr for ResourceSelector {
    type Err = ParseError;

    fn from_str(source: &str) -> Result<Self, Self::Err> {
        let mut path = mocking::syntax::parse_traversal(source).map_err(ParseError::Syntax)?;
        if path.len() != 2 {
            return Err(ParseError::Expected("a named resource traversal without field access"));
        }
        let name = path.pop().expect("two traversal segments");
        let kind = path.pop().expect("two traversal segments");
        if !matches!(
            kind.as_str(),
            "agent"
                | "scorer"
                | "facet"
                | "automation"
                | "feedback"
                | "review"
                | "view"
                | "custom_view"
                | "discovery"
                | "monitor"
                | "remote_source"
                | "playground"
                | "prompt"
                | "dataset"
                | "eval"
                | "experiment"
        ) || name.is_empty()
        {
            return Err(ParseError::Expected(
                "a named agent, scorer, facet, automation, dataset, eval, experiment, feedback, review, view, custom_view, discovery, monitor, remote_source, playground, or prompt",
            ));
        }
        Ok(Self { kind, name })
    }
}

/// A resource selection that cannot be resolved against the model or saved state.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum Error {
    Incompatible {
        kind: String,
        target: &'static str,
    },
    Unknown {
        kind: String,
        name: String,
    },
    NoAutomations {
        kind: String,
        name: String,
        include_saved: bool,
    },
    NoAgent {
        experiment: String,
    },
    AmbiguousAgents {
        experiment: String,
        agents: Vec<String>,
    },
    ArtifactCollision {
        kind: &'static str,
        first: String,
        second: String,
        stem: String,
    },
}
impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Incompatible { kind, target } => write!(formatter, "{kind} is not compatible with {target}"),
            Self::Unknown { kind, name } => write!(formatter, "unknown {kind} {name:?}"),
            Self::NoAgent { experiment } => {
                write!(
                    formatter,
                    "experiment {experiment:?} does not target an agent's trace entrypoint"
                )
            }
            Self::AmbiguousAgents { experiment, agents } => write!(
                formatter,
                "experiment {experiment:?} matches multiple agents ({}), select one matching agent explicitly",
                agents.join(", ")
            ),
            Self::ArtifactCollision {
                kind,
                first,
                second,
                stem,
            } => write!(formatter, "{kind} {first:?} and {second:?} both generate module {stem:?}"),
            Self::NoAutomations {
                kind,
                name,
                include_saved,
            } => {
                let scope = if *include_saved {
                    "local or previously synced automations"
                } else {
                    "automations"
                };
                write!(formatter, "{kind} {name:?} matches no {scope} of this type")
            }
        }
    }
}
impl std::error::Error for Error {}

/// Selects agents by name, keeping the language model and plans the selected agents were lowered with.
///
/// Empty selectors retain the full model. A provider that adds resources which name agents
/// selects them together with the agents they name.
pub fn agents(model: &Model, selectors: &[ResourceSelector]) -> Result<Model, Error> {
    if selectors.is_empty() {
        return Ok(model.clone());
    }
    let mut selected = BTreeSet::new();
    for selector in selectors {
        if selector.kind != "agent" {
            return Err(Error::Incompatible {
                kind: selector.kind.clone(),
                target: "agent builds",
            });
        }
        let index = (model.agents.iter().position(|agent| agent.name == selector.name)).ok_or_else(|| Error::Unknown {
            kind: selector.kind.clone(),
            name: selector.name.clone(),
        })?;
        selected.insert(index);
    }
    let names = model.agents.iter().map(|agent| agent.name.as_str()).collect::<Vec<_>>();
    collisions("agent", &names, &selected, crate::mocking::code::planning::agent_stem)?;
    let mut chosen = model.clone();
    chosen.agents = selected.into_iter().map(|index| model.agents[index].clone()).collect();
    Ok(chosen)
}

/// Rejects a selected name whose generated module another name of its kind also generates.
pub fn collisions(
    kind: &'static str,
    names: &[&str],
    selected: &BTreeSet<usize>,
    stem: fn(&str) -> Result<String, String>,
) -> Result<(), Error> {
    for &index in selected {
        let Ok(selected_stem) = stem(names[index]) else {
            continue;
        };
        if let Some((_, name)) =
            (names.iter().enumerate()).find(|(other, name)| *other != index && stem(name).as_ref() == Ok(&selected_stem))
        {
            return Err(Error::ArtifactCollision {
                kind,
                first: names[index].into(),
                second: (*name).into(),
                stem: selected_stem,
            });
        }
    }
    Ok(())
}
