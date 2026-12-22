//! Assembles the modules of the scorers and agents of a model, ready for a target to place.
use super::contracts::{Assembly, CodeGroup, Emitter, Item, Judge, Target};
use crate::mocking::{Model, Scorer, ScorerKind, ScorerLang};
use std::collections::{HashMap, HashSet};
use std::fmt;

pub fn resolve_slugs(scorers: &[Scorer], target: &(impl Target + ?Sized)) -> Result<Vec<String>, Error> {
    let mut slugs = Vec::with_capacity(scorers.len());
    let mut first_by_slug: HashMap<String, String> = HashMap::new();
    for scorer in scorers {
        let slug = target.slug(&scorer.name).ok_or_else(|| Error::UnsluggableName {
            name: scorer.name.clone(),
        })?;
        if let Some(first) = first_by_slug.insert(slug.clone(), scorer.name.clone()) {
            return Err(Error::DuplicateSlug {
                slug,
                first,
                second: scorer.name.clone(),
            });
        }
        slugs.push(slug);
    }
    Ok(slugs)
}

fn resolve_lang(scorer: &Scorer, lang: Option<ScorerLang>) -> ScorerLang {
    lang.or(scorer.lang).unwrap_or(ScorerLang::Python)
}

/// Assembles scorer source using the supplied emitter and integration target.
///
/// The scorers are those of the model, or some of them. Their expressions are
/// read in the model they were written in.
///
/// Checks export counts, blank names, and duplicate names before passing each
/// module to the target. The emitter is responsible for valid source and for
/// returning function identifiers in the same order as the input items.
pub fn assemble<E: Emitter + ?Sized, T: Target + ?Sized>(
    model: &Model,
    scorers: &[Scorer],
    lang: Option<ScorerLang>,
    emitter: &E,
    target: &T,
) -> Result<Assembly, AssemblyError<E::Error, T::Error>> {
    let slugs = resolve_slugs(scorers, target).map_err(AssemblyError::Plan)?;
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (index, (scorer, slug)) in scorers.iter().zip(&slugs).enumerate() {
        if matches!(scorer.kind, ScorerKind::Judge { .. }) {
            continue;
        }
        let stem = scorer.file.clone().unwrap_or_else(|| slug.clone());
        match groups.iter_mut().find(|(existing, _)| *existing == stem) {
            Some((_, members)) => members.push(index),
            None => groups.push((stem, vec![index])),
        }
    }

    let mut files = Vec::new();
    for (stem, members) in groups {
        let file_lang = resolve_lang(&scorers[members[0]], lang);
        if let Some(&conflict) = members
            .iter()
            .find(|&&member| resolve_lang(&scorers[member], lang) != file_lang)
        {
            return Err(AssemblyError::Plan(Error::PackedLangConflict {
                file: stem,
                first: scorers[members[0]].name.clone(),
                second: scorers[conflict].name.clone(),
            }));
        }
        let items: Vec<Item> = members
            .iter()
            .map(|&member| {
                let ScorerKind::Code { score, steps } = &scorers[member].kind else {
                    unreachable!("judges were filtered out")
                };
                Item {
                    vertex: Some(scorers[member].vertex),
                    name: &scorers[member].name,
                    slug: &slugs[member],
                    score,
                    steps,
                    graph: &model.walked.graph,
                    functions: model.functions,
                }
            })
            .collect();
        let unsupported: bts_lang::Diags = (items.iter()).flat_map(lowering::scoring::unsupported).collect();
        if !unsupported.is_empty() {
            return Err(AssemblyError::Unsupported(unsupported));
        }
        let module = emitter.emit(file_lang, &items).map_err(AssemblyError::Emit)?;
        if module.functions.len() != items.len() {
            return Err(AssemblyError::Plan(Error::ExportCount {
                expected: items.len(),
                actual: module.functions.len(),
            }));
        }
        let mut exports = HashSet::with_capacity(module.functions.len());
        for (index, function) in module.functions.iter().enumerate() {
            if function.trim().is_empty() {
                return Err(AssemblyError::Plan(Error::EmptyExport { index }));
            }
            if !exports.insert(function) {
                return Err(AssemblyError::Plan(Error::DuplicateExport {
                    function: function.clone(),
                }));
            }
        }
        files.extend(
            target
                .code(
                    CodeGroup {
                        lang: file_lang,
                        stem: &stem,
                        items: &items,
                    },
                    module,
                )
                .map_err(AssemblyError::Target)?,
        );
    }

    for (scorer, slug) in scorers.iter().zip(&slugs) {
        if let ScorerKind::Judge {
            model: name,
            prompt,
            options,
        } = &scorer.kind
        {
            files.push(
                target
                    .judge(Judge {
                        lang: lang.unwrap_or(ScorerLang::Python),
                        name: &scorer.name,
                        slug,
                        model: name,
                        prompt,
                        options,
                        graph: &model.walked.graph,
                    })
                    .map_err(AssemblyError::Target)?,
            );
        }
    }
    let mut seen = HashSet::new();
    for file in &files {
        if !seen.insert(&file.name) {
            return Err(AssemblyError::Plan(Error::DuplicateFile { file: file.name.clone() }));
        }
    }
    Ok(Assembly { files })
}

#[derive(Debug)]
pub enum AssemblyError<E, T> {
    Plan(Error),
    /// Calls to provider functions that scorer code cannot run, each at its location.
    Unsupported(bts_lang::Diags),
    Emit(E),
    Target(T),
}

/// Why agents could not be generated.
#[derive(Debug)]
pub enum AgentError {
    /// Calls to provider functions that an agent in the requested language cannot run, each at its location.
    Unsupported(bts_lang::Diags),
    /// Any other failure, described.
    Generation(String),
}

impl fmt::Display for AgentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(diags) => write_diags(formatter, diags),
            Self::Generation(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for AgentError {}

impl From<String> for AgentError {
    fn from(reason: String) -> Self {
        Self::Generation(reason)
    }
}

fn write_diags(formatter: &mut fmt::Formatter<'_>, diags: &[bts_lang::Diag]) -> fmt::Result {
    let reasons: Vec<&str> = diags.iter().map(|diag| diag.what.as_str()).collect();
    formatter.write_str(&reasons.join(", "))
}

impl<E: fmt::Display, T: fmt::Display> fmt::Display for AssemblyError<E, T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plan(source) => source.fmt(formatter),
            Self::Unsupported(diags) => write_diags(formatter, diags),
            Self::Emit(source) => source.fmt(formatter),
            Self::Target(source) => source.fmt(formatter),
        }
    }
}

impl<E: std::error::Error + 'static, T: std::error::Error + 'static> std::error::Error for AssemblyError<E, T> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Plan(source) => Some(source),
            Self::Unsupported(_) => None,
            Self::Emit(source) => Some(source),
            Self::Target(source) => Some(source),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    UnsluggableName { name: String },
    DuplicateSlug { slug: String, first: String, second: String },
    PackedLangConflict { file: String, first: String, second: String },
    DuplicateFile { file: String },
    ExportCount { expected: usize, actual: usize },
    EmptyExport { index: usize },
    DuplicateExport { function: String },
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsluggableName { name } => {
                write!(formatter, "scorer name \"{name}\" has no alphanumeric characters to slug")
            }
            Self::DuplicateSlug { slug, first, second } => {
                write!(formatter, "scorers \"{first}\" and \"{second}\" both use slug `{slug}`")
            }
            Self::PackedLangConflict { file, first, second } => write!(
                formatter,
                "scorers \"{first}\" and \"{second}\" pack into file `{file}` but resolve to different languages"
            ),
            Self::DuplicateFile { file } => write!(formatter, "multiple scorers would build into `{file}`"),
            Self::ExportCount { expected, actual } => {
                write!(formatter, "emitter exported {actual} functions for {expected} scorers")
            }
            Self::EmptyExport { index } => write!(formatter, "emitter returned a blank function identifier at index {index}"),
            Self::DuplicateExport { function } => {
                write!(formatter, "emitter returned duplicate function identifier `{function}`")
            }
        }
    }
}

impl std::error::Error for Error {}

use super::{lowering, planning};

// keep tools that need private steps or constants in the workflow
fn separate_tools(agent: &mut lowering::Agent) -> Vec<(String, lowering::code::Function)> {
    use lowering::code::{Expr, Statement, Variable};
    let mut local: HashSet<_> = agent.functions.iter().map(|f| f.name.clone()).collect();
    local.extend(agent.constants.iter().map(|(n, _)| n.clone()));
    let mut tools = Vec::new();
    let mut paths = HashSet::new();
    let mut kept = Vec::new();
    for mut step in std::mem::take(&mut agent.functions) {
        let tool = step.body.iter().find_map(|stmt| {
            if let Statement::Variable(Variable::Declare {
                value: Expr::Call { function, args, .. },
                ..
            }) = stmt
                && matches!(&**function, Expr::Member(_, name) if name == "trace")
                && let [Expr::String(label), Expr::String(kind), ..] = args.as_slice()
                && kind == "tool"
            {
                return planning::module_stem(label).ok();
            }
            None
        });
        if let Some(mut stem) = tool
            && !step.exported
            && !lowering::code::references(&step.body)
                .iter()
                .any(|r| matches!(r, lowering::code::Dependency::Variable(n) if local.contains(n)))
        {
            if lowering::reserved().contains(&stem) {
                stem.push_str("_tool");
            }
            let base = stem.clone();
            let mut suffix = 2;
            while !paths.insert(stem.clone()) {
                stem = format!("{base}_{suffix}");
                suffix += 1;
            }
            step.exported = true;
            tools.push((stem, step));
        } else {
            kept.push(step);
        }
    }
    agent.functions = kept;
    tools
}

fn prompts(agent: &mut lowering::Agent, lang: ScorerLang) -> (String, Vec<String>) {
    use lowering::code::Expr;
    let mut text = String::new();
    let mut names = Vec::new();
    let mut used: HashSet<_> = agent.constants.iter().map(|(n, _)| n.clone()).collect();
    for step in &mut agent.functions {
        let mut base = String::new();
        for ch in step.name.chars() {
            if ch.is_ascii_uppercase() && !base.is_empty() {
                base.push('_');
            }
            base.push(ch.to_ascii_uppercase());
        }
        base.push_str("_PROMPT");
        lowering::code::rewrite(&mut step.body, &mut |expr| {
            let Expr::Object(fields) = expr else { return };
            if !fields
                .iter()
                .any(|(k, v)| k == "role" && matches!(v, Expr::String(role) if role=="system"))
            {
                return;
            }
            if let Some((_, value @ Expr::String(_))) = fields.iter_mut().find(|(k, _)| k == "content") {
                let mut name = base.clone();
                let mut i = 2;
                while !used.insert(name.clone()) {
                    name = format!("{base}_{i}");
                    i += 1;
                }
                let literal = super::languages::rendering::expression(value, lang);
                match lang {
                    ScorerLang::Python => text.push_str(&format!("{name} = {literal}\n\n")),
                    ScorerLang::Typescript => text.push_str(&format!("export const {name} = {literal};\n\n")),
                }
                *value = Expr::Name(name.clone());
                names.push(name);
            }
        });
    }
    (text, names)
}

pub fn assemble_agents(
    model: &crate::mocking::Model,
    lang: ScorerLang,
    target: &(impl super::AgentTarget + ?Sized),
) -> Result<Assembly, AgentError> {
    let mut sources = Vec::new();
    let mut types = Vec::new();
    // every agent is lowered before a call it cannot run stops the build, so all of them are reported
    let unsupported = lowering::Unsupported::default();
    let mut lowered = Vec::new();
    let tracing = target.tracing(lang);
    for agent in planning::agents(model, lang)? {
        let function = lowering::agent(model, agent.walked, lang, tracing.is_some(), &unsupported);
        lowered.push((function.map_err(|e| format!("agent {:?}: {e}", agent.name)), agent.file));
    }
    let mut unsupported = unsupported.into_inner();
    if !unsupported.is_empty() {
        unsupported.sort_by_key(|diag| (diag.r#where.source, diag.r#where.start));
        return Err(AgentError::Unsupported(unsupported));
    }
    // the helpers of every function the providers have, each once
    let mut helpers: Vec<crate::mocking::Helper> = Vec::new();
    for helper in model.functions.iter().filter_map(|function| function.helper(lang)) {
        if !(helpers.iter()).any(|known| known.name == helper.name && known.text == helper.text) {
            helpers.push(*helper);
        }
    }
    let runtime = super::languages::rendering::runtime(lang, tracing, &helpers);
    // what a module defines, which another imports by name where it reads it
    fn defined(text: &str) -> Vec<&str> {
        (text.lines())
            .filter_map(|line| {
                let named = (["def ", "function ", "class ", "const "].iter()).find_map(|prefix| line.strip_prefix(prefix));
                // Python also hands on a module it imported under a name of its own
                named.or_else(|| line.strip_prefix("import ")?.split_once(" as ").map(|(_, name)| name))
            })
            .filter_map(|tail| tail.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next())
            .collect()
    }
    // the names of one module that a text reads, in order and each once
    let read = |names: &[&str], text: &str| -> Vec<String> {
        let mut read: Vec<String> = (names.iter())
            .filter(|name| planning::mentions(text, name))
            .map(|name| name.to_string())
            .collect();
        read.sort_unstable();
        read.dedup();
        read
    };
    let bring = |module: &str, names: &[String]| {
        let names = names.join(", ");
        match lang {
            ScorerLang::Python => {
                format!("if __package__:\n    from .{module} import {names}\nelse:\n    from {module} import {names}\n")
            }
            ScorerLang::Typescript => format!("import {{{names}}} from \"./{module}.mts\";\n"),
        }
    };
    let header = match lang {
        ScorerLang::Python => "# Generated by bts; edits will be overwritten.\n",
        ScorerLang::Typescript => "// Generated by bts; edits will be overwritten.\n",
    };
    // TypeScript hands on what a module defines only where the module says so
    let exported = |text: &str| -> String {
        (text.lines())
            .map(|line| {
                let exported = lang == ScorerLang::Typescript
                    && ["function ", "class ", "const "]
                        .iter()
                        .any(|prefix| line.starts_with(prefix));
                format!("{}{line}\n", if exported { "export " } else { "" })
            })
            .collect()
    };
    let shared = defined(&runtime);
    // a helper that needs a package stands in a module of its own, written when an agent reads it
    let mut modules: Vec<(&str, String, bool)> = Vec::new();
    for name in helpers.iter().filter_map(|helper| helper.module) {
        if !modules.iter().any(|(known, ..)| *known == name) {
            modules.push((name, super::languages::rendering::module(lang, name, &helpers), false));
        }
    }
    // a system outside the agents is one module, whichever of them reach it
    struct Reached {
        module: String,
        defined: Vec<String>,
        fields: String,
        methods: Vec<String>,
        // what each agent's tools ask of it, with the types module they are declared in
        parts: Vec<(String, Vec<String>, String)>,
    }
    let mut reached: Vec<Reached> = Vec::new();
    let mut beside = None;
    for (function, file) in lowered {
        let mut function = function?;
        let path = std::path::Path::new(&file);
        let extension = path.extension().unwrap().to_string_lossy().into_owned();
        let dir = path.parent().unwrap();
        let package = dir.file_name().unwrap().to_str().unwrap();
        let module = format!("agents/{package}/contracts");
        let orders = super::languages::rendering::written_orders(&function);
        let tools = separate_tools(&mut function);
        let (prompt_text, prompt_names) = prompts(&mut function, lang);
        if !prompt_names.is_empty() {
            sources.push(super::SourceFile {
                slugs: vec![],
                lang,
                name: format!("src/agents/{package}/prompts.{extension}"),
                contents: format!("{header}{prompt_text}"),
            });
        }
        let (body, definitions, named) = super::languages::rendering::agent(&function, lang, &orders);
        if let Some(contents) = definitions {
            types.push(super::SourceFile {
                slugs: vec![],
                lang,
                name: format!("src/{module}.{extension}"),
                contents,
            });
        }
        for system in &function.systems {
            let position = match reached.iter().position(|known| known.module == system.module) {
                Some(position) => position,
                None => {
                    reached.push(Reached {
                        module: system.module.clone(),
                        defined: Vec::new(),
                        fields: String::new(),
                        methods: Vec::new(),
                        parts: Vec::new(),
                    });
                    reached.len() - 1
                }
            };
            let known = &mut reached[position];
            let mut asked = system.clone();
            asked.functions.retain(|function| !known.defined.contains(&function.name));
            asked.constants.retain(|(name, _)| !known.defined.contains(name));
            known
                .defined
                .extend(asked.functions.iter().map(|function| function.name.clone()));
            known.defined.extend(asked.constants.iter().map(|(name, _)| name.clone()));
            if !asked.functions.is_empty() {
                known.methods.extend(asked.functions.iter().map(|f| f.name.clone()));
                let (text, named) =
                    super::languages::rendering::outside(&asked, &function, lang, &known.defined, &mut known.fields);
                known.parts.push((module.clone(), named, text));
            }
        }
        let mut local = Vec::new();
        if !prompt_names.is_empty() {
            local.push(("prompts".to_string(), prompt_names));
        }
        let mut parts = Vec::new();
        for (stem, tool) in tools {
            local.push((format!("tools/{stem}"), vec![tool.name.clone()]));
            let part = lowering::Agent {
                functions: vec![tool],
                constants: vec![],
                helpers: function.helpers.clone(),
                contracts: function.contracts.clone(),
                systems: vec![],
            };
            let (text, _, names) = super::languages::rendering::written(&part, lang, &orders);
            parts.push((format!("tools/{stem}"), text, names));
        }
        parts.push(("agent".into(), body, named));
        for (part, body, named) in parts {
            let entry = part == "agent";
            let up = if entry { "../.." } else { "../../.." };
            let sibling = if entry { "." } else { ".." };
            let mut imports = header.to_owned();
            if lang == ScorerLang::Python {
                if entry {
                    imports.push_str("import random\n\nif __name__ == \"__main__\" and not __package__:\n    import sys\n    from pathlib import Path\n    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))\n");
                }
                if planning::mentions(&body, "Any") {
                    imports.push_str("from typing import Any\n");
                }
            }
            let mut imported = |name: &str, names: Vec<String>, types: bool, shared: bool| {
                if names.is_empty() {
                    return;
                }
                let names = names.join(", ");
                match lang {
                    ScorerLang::Python => {
                        let prefix = if shared { String::new() } else { format!("agents.{package}.") };
                        let name = name.replace('/', ".");
                        imports.push_str(&format!("from {prefix}{name} import {names}\n"));
                    }
                    ScorerLang::Typescript => {
                        let prefix = if shared { up } else { sibling };
                        let kind = if types { "import type" } else { "import" };
                        imports.push_str(&format!("{kind} {{{names}}} from \"{prefix}/{name}.mts\";\n"));
                    }
                }
            };
            imported("lib/agent_runtime", read(&shared, &body), false, true);
            for (name, text, used) in &mut modules {
                let public: Vec<_> = defined(text).into_iter().filter(|n| !n.starts_with('_')).collect();
                let names = read(&public, &body);
                *used |= !names.is_empty();
                imported(&format!("lib/{name}"), names, false, true);
            }
            imported("contracts", named, true, false);
            if entry {
                for (name, names) in &local {
                    imported(name, names.clone(), false, false);
                }
            }
            for system in &function.systems {
                if !planning::mentions(&body, &system.name) {
                    continue;
                }
                let name = &system.name;
                let service = &system.module;
                match lang {
                    ScorerLang::Python => imports.push_str(&format!("from services import {service}\n")),
                    ScorerLang::Typescript => {
                        imports.push_str(&format!("import * as {name} from \"{up}/services/{service}.mts\";\n"))
                    }
                }
            }
            if entry {
                imports.push_str(match lang {
                    ScorerLang::Python => "\n_MISSING = object()\n",
                    ScorerLang::Typescript => "\nconst _MISSING = Symbol(\"omitted input\");\n",
                });
            }
            sources.push(super::SourceFile {
                slugs: vec![],
                lang,
                name: if entry {
                    file.clone()
                } else {
                    format!("src/agents/{package}/{part}.{extension}")
                },
                contents: format!("{imports}\n{body}"),
            });
        }
        beside.get_or_insert(extension);
    }
    // one runtime stands beside the agents, the same whichever of them are built
    if let Some(extension) = beside {
        let file = |module: &str, contents: String| super::SourceFile {
            slugs: Vec::new(),
            lang,
            name: format!("src/lib/{module}.{extension}"),
            contents,
        };
        for system in &reached {
            let text: String = (system.parts.iter())
                .map(|(.., text)| text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let text = super::languages::rendering::system_class(lang, &system.fields, &text, &system.methods);
            let mut brought = vec![(RUNTIME.to_string(), read(&shared, &text), false)];
            for (module, library, used) in &mut modules {
                let public: Vec<_> = defined(library).into_iter().filter(|name| !name.starts_with('_')).collect();
                let names = read(&public, &text);
                if !names.is_empty() {
                    brought.push((module.to_string(), names, false));
                    *used = true;
                }
            }
            for (types, named, _) in &system.parts {
                match brought.iter_mut().find(|(module, ..)| module == types) {
                    Some((_, names, _)) => {
                        names.extend(named.iter().filter(|name| !names.contains(name)).cloned().collect::<Vec<_>>())
                    }
                    None => brought.push((types.clone(), named.clone(), true)),
                }
            }
            brought.retain(|(_, names, _)| !names.is_empty());
            let imports: String = match lang {
                ScorerLang::Python => {
                    let mut imports = String::from("from __future__ import annotations\n");
                    if planning::mentions(&text, "Any") {
                        imports.push_str("from typing import Any\n");
                    }
                    for (module, names, _) in brought.iter().filter(|(_, _, ty)| !ty) {
                        imports.push_str(&format!("from lib.{module} import {}\n", names.join(", ")));
                    }
                    if brought.iter().any(|(_, _, ty)| *ty) {
                        imports.push_str("from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n");
                        for (module, names, _) in brought.iter().filter(|(_, _, ty)| *ty) {
                            imports.push_str(&format!(
                                "    from {} import {}\n",
                                module.replace('/', "."),
                                names.join(", ")
                            ));
                        }
                    }
                    imports
                }
                ScorerLang::Typescript => brought
                    .iter()
                    .map(|(module, names, types)| {
                        let (kind, folder) = if *types { ("import type", "") } else { ("import", "lib/") };
                        format!("{kind} {{{}}} from \"../{folder}{module}.mts\";\n", names.join(", "))
                    })
                    .collect(),
            };
            sources.push(super::SourceFile {
                slugs: vec![],
                lang,
                name: format!("src/services/{}.{extension}", system.module),
                contents: format!("{header}{imports}\n{}", exported(&text)),
            });
        }
        // provider data goes with its reader
        let mut data_imports = |owner: Option<&str>| {
            let mut imports = String::new();
            let mut held = Vec::new();
            for runtime in helpers.iter().filter(|h| h.module == owner).filter_map(|h| h.runtime) {
                let Some(data) = runtime.data else { continue };
                if held.contains(&runtime.name) {
                    continue;
                }
                held.push(runtime.name);
                let (name, contents) = data(lang);
                let module = format!("{}_data", runtime.name);
                imports.push_str(&bring(&module, &[name.to_string()]));
                sources.push(file(&module, format!("{header}{contents}")));
            }
            imports
        };
        let imports = data_imports(None);
        let mut built = Vec::new();
        for (module, text, _) in modules.iter().filter(|(.., used)| *used) {
            let needed = read(&shared, text);
            let data = data_imports(Some(module));
            built.push(file(
                module,
                format!("{header}{data}{}{}", bring(RUNTIME, &needed), exported(text)),
            ));
        }
        sources.extend(built);
        sources.push(file(RUNTIME, format!("{header}{imports}{}", exported(&runtime))));
    }
    sources.extend(types);
    Ok(Assembly { files: sources })
}

/// The module every agent of a project imports its runtime from.
const RUNTIME: &str = "agent_runtime";

#[cfg(test)]
mod agent_tests {
    use super::*;
    use crate::mocking::code::AgentTarget as _;
    use crate::mocking::code::codebase::{CodebaseContext, ExistingFiles};
    use crate::providers::agent::{CodeTarget, compile};

    #[test]
    fn agents_share_one_runtime_whichever_of_them_are_built() {
        let model = compile(
            r#"(count_root:task{name: "count"} {output: tokens("hello"), input: count.input});
(count:agent {input: null, output: count_root.output});
(count)-|:control|->(count_root);
(plain_root:task{name: "plain"} {output: "hello", input: plain.input});
(plain:agent {input: null, output: plain_root.output});
(plain)-|:control|->(plain_root);"#,
        )
        .unwrap();
        let target = CodeTarget;
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let extension = if lang == ScorerLang::Python { "py" } else { "mts" };
            let mut combined = std::collections::BTreeMap::new();
            for name in ["count", "plain"] {
                let selected = crate::selection::agents(&model, &[format!("agent.{name}").parse().unwrap()]).unwrap();
                let built = assemble_agents(&selected, lang, &target).unwrap();
                let named = |file: &str| {
                    built
                        .files
                        .iter()
                        .find(|built| built.name == format!("src/{file}.{extension}"))
                };
                // the runtime is whole and holds no tokenizer, which stands in a module only its caller gets
                let runtime = named("lib/agent_runtime").unwrap();
                assert!(!runtime.contents.contains("tiktoken"), "{name}");
                assert_eq!(named("lib/token_count").is_some(), name == "count");
                let source = named(&format!("agents/{name}/agent")).unwrap();
                assert!(source.contents.contains("agent_runtime"));
                assert_eq!(source.contents.contains("token_count"), name == "count");
                for file in &built.files {
                    // a target that keeps no trace builds agents that take no logger
                    assert!(!file.contents.contains("logger"), "{}", file.name);
                    assert!(!file.contents.to_lowercase().contains("traced"), "{}", file.name);
                    assert!(!file.contents.contains(".close"), "{}", file.name);
                }
                for file in built.files {
                    // what both builds write is the same text, so neither build undoes the other
                    if let Some(known) = combined.insert(file.name.clone(), file.contents.clone()) {
                        assert_eq!(known, file.contents, "{}", file.name);
                    }
                }
            }
            let together = assemble_agents(&model, lang, &target).unwrap();
            // the build installs as it stands, and asks for no package but the tokenizer its source imports
            struct Empty;
            impl ExistingFiles for Empty {
                fn read(&self, _: &std::path::Path) -> std::io::Result<Option<String>> {
                    Ok(None)
                }
            }
            let context = CodebaseContext {
                root: std::path::Path::new("/virtual/support desk"),
                files: &Empty,
            };
            let plan = target.agent_codebase(&together.files, lang, &context).unwrap();
            let (manifest, tokenizer) = match lang {
                ScorerLang::Python => ("pyproject.toml", "dependencies = [\"tiktoken>=0.9,<1\"]"),
                ScorerLang::Typescript => ("package.json", "\"dependencies\": {\n    \"js-tiktoken\": \"1.0.21\"\n  }"),
            };
            let manifest = &(plan.files.iter())
                .find(|file| file.path == std::path::Path::new(manifest))
                .unwrap()
                .contents;
            assert!(manifest.contains("support-desk"), "{manifest}");
            assert!(manifest.contains(tokenizer), "{manifest}");
            assert!(!manifest.contains("braintrust"), "{manifest}");
            assert_eq!(
                combined,
                together.files.into_iter().map(|file| (file.name, file.contents)).collect()
            );
        }
    }

    #[test]
    fn validates_agent_names_and_language_integer_limits() {
        let target = CodeTarget;
        for source in [
            r#"(first:agent{name: "a-b"} {input: null, output: "ok"});
(first)-|:control|->(first_root:task {input: first.input});
(second:agent{name: "a_b"} {input: null, output: "ok"});
(second)-|:control|->(second_root:task {input: second.input});"#,
            "(quality:scorer {score: 1});",
        ] {
            for lang in [ScorerLang::Python, ScorerLang::Typescript] {
                assert!(assemble_agents(&compile(source).unwrap(), lang, &target).is_err());
            }
        }
        let model = compile(
            r#"(t_root:task{name: "t"} {output: 9007199254740993, input: a.input});
(a:agent {input: null, output: t_root.output});
(a)-|:control|->(t_root);"#,
        )
        .unwrap();
        assert!(assemble_agents(&model, ScorerLang::Python, &target).is_ok());
        assert!(
            assemble_agents(&model, ScorerLang::Typescript, &target)
                .err()
                .unwrap()
                .to_string()
                .contains("safe integer")
        );
    }
}
