//! Select generation targets and resolve their names and dependencies.

use crate::mocking::{Model, ScorerLang};
use std::collections::HashSet;

// Normalize names consistently before constructing language identifiers.
pub(crate) fn identifier_stem(name: &str) -> Option<String> {
    let mut slug = String::with_capacity(name.len());
    let mut gap = false;
    for part in name.chars() {
        if part.is_ascii_alphanumeric() {
            if gap && !slug.is_empty() {
                slug.push('_');
            }
            gap = false;
            slug.push(part.to_ascii_lowercase());
        } else {
            gap = true;
        }
    }
    (!slug.is_empty()).then_some(slug)
}

pub(crate) fn source_name(stem: &str, lang: ScorerLang) -> String {
    match lang {
        ScorerLang::Python => {
            let mut normalized = String::new();
            for ch in stem.chars() {
                if ch.is_ascii_alphanumeric() {
                    normalized.push(ch.to_ascii_lowercase());
                } else if !normalized.ends_with('_') && !normalized.is_empty() {
                    normalized.push('_');
                }
            }
            let normalized = normalized.trim_end_matches('_');
            let prefix = if normalized.starts_with(|ch: char| ch.is_ascii_digit()) {
                "_"
            } else {
                ""
            };
            format!("{prefix}{normalized}_scorer.py")
        }
        ScorerLang::Typescript => format!("{stem}.scorer.ts"),
    }
}

pub(crate) fn callable_name(stem: &str, lang: ScorerLang) -> String {
    let registration = source_name(stem, lang);
    match lang {
        ScorerLang::Python => format!("{}_impl.py", registration.strip_suffix("_scorer.py").unwrap()),
        ScorerLang::Typescript => format!("{}.impl.ts", registration.strip_suffix(".scorer.ts").unwrap()),
    }
}

pub(crate) struct Agent<'m> {
    pub name: &'m str,
    pub file: String,
    // the agent as the language unfolds it
    pub walked: &'m crate::mocking::WalkedAgent,
}

pub(crate) fn agents(model: &Model, lang: ScorerLang) -> Result<Vec<Agent<'_>>, String> {
    if model.agents.is_empty() {
        return Err("the shape declares no agent".into());
    }
    let mut names = HashSet::new();
    model
        .agents
        .iter()
        .map(|agent| {
            let stem = agent_stem(&agent.name)?;
            let extension = if lang == ScorerLang::Python { "py" } else { "mts" };
            let file = format!("src/agents/{stem}/agent.{extension}");
            if !names.insert(file.clone()) {
                return Err(format!("multiple agents generate {file}"));
            }
            let entry = agent.entry;
            let walked = (model.walked.agents.iter())
                .find(|walked| walked.entry == entry)
                .ok_or_else(|| format!("agent {:?} has no plan", agent.name))?;
            Ok(Agent {
                name: &agent.name,
                file,
                walked,
            })
        })
        .collect()
}

pub(crate) fn agent_stem(name: &str) -> Result<String, String> {
    let stem = module_stem(name)?;
    let name = stem.strip_suffix("_agent").unwrap_or(&stem);
    Ok(if name.is_empty() || "and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield".split_whitespace().any(|word| word == name) {
        format!("{name}_agent")
    } else {
        name.to_owned()
    })
}
pub(crate) fn module_stem(name: &str) -> Result<String, String> {
    let stem = identifier_stem(name).ok_or_else(|| format!("{name:?} needs an alphanumeric name"))?;
    Ok(if stem.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{stem}")
    } else {
        stem
    })
}

pub(crate) struct Operation {
    pub key: super::lowering::code::Dependency,
    // what else the operation makes, when it makes more than its key
    pub provides: Vec<super::lowering::code::Dependency>,
    pub reads: HashSet<super::lowering::code::Dependency>,
    pub code: Vec<super::lowering::code::Statement>,
}
pub(crate) fn order(mut operations: Vec<Operation>, frame: &str) -> Result<Vec<super::lowering::code::Statement>, String> {
    let mut ordered = Vec::new();
    while !operations.is_empty() {
        let next = operations.iter().position(|op| {
            !operations
                .iter()
                .any(|other| op.reads.contains(&other.key) || other.provides.iter().any(|made| op.reads.contains(made)))
        });
        let Some(index) = next else {
            return Err(format!(
                "scope {frame} requires deferred field dependencies: {:?}",
                operations.iter().map(|op| (&op.key, &op.reads)).collect::<Vec<_>>()
            ));
        };
        ordered.extend(operations.remove(index).code);
    }
    Ok(ordered)
}

pub(in crate::mocking::code) fn mentions(source: &str, symbol: &str) -> bool {
    source.match_indices(symbol).any(|(index, _)| {
        let identifier = |c: char| c.is_ascii_alphanumeric() || c == '_';
        (index == 0 || !source[..index].chars().next_back().is_some_and(identifier))
            && (!source[index + symbol.len()..].chars().next().is_some_and(identifier))
    })
}
