//! Renders the agent skill from the language spec and what a provider contributes.
use crate::providers::Contributor;
use bts_lang::spec::{FuncDesc, RuleDesc, Spec as DslSpec};
use std::fmt::Write as _;
/// A selectable section of a generated skill.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Part {
    /// The provider's authoring workflow.
    Workflow,
    /// How the provider presents what a shape produces.
    Presentation,
    /// The language reference, followed by the provider's kinds.
    Language,
}

pub const FULL: &[Part] = &[Part::Workflow, Part::Presentation, Part::Language];

/// Generates a standalone skill for one provider without interface commands or file access.
pub fn render<P: Contributor>(spec: &DslSpec, provider: &P) -> String {
    format!(
        "---\nname: bts\ndescription: Write, review, explain, and debug bts language source.\n---\n\n{}",
        assemble(spec, provider, FULL, None, None)
    )
}

/// Assembles a provider's guidance, the language reference, and optional interface instructions.
pub fn assemble<P: Contributor>(
    spec: &DslSpec,
    provider: &P,
    parts: &[Part],
    interface_preamble: Option<&str>,
    interface_reference: Option<&str>,
) -> String {
    // a provider joined by contributors has a section for each, in the order their definitions compile
    let contributors = provider.parts();
    let mut output = String::new();
    if let Some(interface_preamble) = interface_preamble {
        output.push_str(interface_preamble);
    }
    for part in parts {
        match part {
            Part::Workflow => contributors
                .iter()
                .for_each(|contributor| output.push_str(contributor.guidance.workflow)),
            Part::Presentation => contributors
                .iter()
                .for_each(|contributor| output.push_str(contributor.guidance.presentation)),
            Part::Language => {
                output.push_str(&reference(spec));
                for contributor in &contributors {
                    let schema = contributor.schema;
                    output.push_str(contributor.guidance.definitions);
                    for build in schema.kinds {
                        render_kind(&mut output, &build());
                    }
                    for definition in schema.definitions {
                        output.push_str(&fenced_code("bts", definition.text.trim()));
                    }
                    // a function the provider's own kinds compute with is not one an author calls
                    let callable = |function: &&bts_lang::FunctionDesc| !function.doc.tags.contains(&"private");
                    if schema.functions.iter().any(|function| callable(&function)) {
                        writeln!(output, "\n## {} functions\n", schema.name).unwrap();
                        writeln!(
                            output,
                            "The provider contributes these functions. Call them like the functions of the language.\n"
                        )
                        .unwrap();
                        for function in schema.functions.iter().filter(callable) {
                            render_function(&mut output, &function.doc);
                        }
                    }
                }
            }
        }
    }
    if let Some(interface_reference) = interface_reference {
        output.push_str(interface_reference);
    }
    output
}

/// Renders the language guidance for inclusion in an interface's own skill.
pub fn reference(spec: &DslSpec) -> String {
    let mut output = String::new();
    writeln!(output, "# `{}` language\n", spec.name).unwrap();
    writeln!(output, "{}\n", spec.summary).unwrap();
    writeln!(
        output,
        "Treat this generated reference as authoritative for `bts` language version {} (specification schema version {}).\n",
        spec.language_version, spec.schema_version
    )
    .unwrap();

    writeln!(output, "## Surface grammar\n").unwrap();
    writeln!(output, "Notation: {}\n", spec.surface.notation).unwrap();
    writeln!(output, "{}", fenced_code("ebnf", spec.surface.grammar.trim())).unwrap();

    if !spec.surface.notes.is_empty() {
        writeln!(output, "### Syntax notes\n").unwrap();
        for note in spec.surface.notes {
            writeln!(output, "- {note}").unwrap();
        }
        writeln!(output).unwrap();
    }

    writeln!(output, "## Concept-to-bts table\n").unwrap();
    writeln!(output, "| Concept | Legal spelling | Identity or value | Constraint |").unwrap();
    writeln!(output, "| --- | --- | --- | --- |").unwrap();
    for concept in spec.surface.concepts {
        writeln!(
            output,
            "| {} | {} | {} | {} |",
            concept.name,
            inline_code(concept.spelling).replace('|', "\\|"),
            concept.result,
            concept.constraint.replace('|', "\\|"),
        )
        .unwrap();
    }
    writeln!(output).unwrap();

    writeln!(output, "## Expression forms\n").unwrap();
    for expression in spec.expressions {
        writeln!(output, "### {}\n", inline_code(expression.id.as_str())).unwrap();
        writeln!(output, "{}\n", expression.summary).unwrap();
        writeln!(output, "Syntax: {}\n", inline_code(expression.syntax)).unwrap();
        if !expression.examples.is_empty() {
            writeln!(output, "Examples:").unwrap();
            for example in expression.examples {
                writeln!(output, "- {}", inline_code(example)).unwrap();
            }
            writeln!(output).unwrap();
        }
        render_rules(&mut output, expression.rules);
    }

    if !spec.functions.is_empty() {
        writeln!(output, "## Functions\n").unwrap();
        for function in spec.functions {
            render_function(&mut output, function);
        }
    }

    writeln!(output, "## Built-in kinds\n").unwrap();
    for builtin in spec.kinds {
        writeln!(output, "### {} ({})\n", inline_code(builtin.name), builtin.construct).unwrap();
        writeln!(output, "{}\n", builtin.summary).unwrap();
        for (label, keys) in [("Provides", builtin.provides), ("Requires", builtin.requires)] {
            if !keys.is_empty() {
                let listed: Vec<_> = keys
                    .iter()
                    .map(|key| format!("{} ({})", inline_code(&format!("context.{}", key.name)), key.ty))
                    .collect();
                writeln!(output, "{label} context: {}\n", listed.join(", ")).unwrap();
            }
        }
    }

    writeln!(output, "## Global rules\n").unwrap();
    if spec.rules.is_empty() {
        writeln!(output, "No additional global validation rules are defined.\n").unwrap();
    } else {
        render_rules(&mut output, spec.rules);
    }

    if !spec.examples.is_empty() {
        writeln!(output, "## Complete examples\n").unwrap();
        for example in spec.examples {
            let validity = if example.valid { "Valid" } else { "Invalid" };
            writeln!(output, "### {}: {}\n", validity, example.summary).unwrap();
            if !example.note.is_empty() {
                writeln!(output, "{}\n", example.note).unwrap();
            }
            writeln!(output, "{}", fenced_code("bts", example.source.trim())).unwrap();
        }
    }

    output
}

// The entries a kind adds or changes. Its base and attached schemas describe the rest.
fn render_kind(output: &mut String, kind: &bts_lang::KindDef) {
    use bts_lang::{ArrayElem, Number, Value};
    fn constant(value: &Value) -> Option<serde_json::Value> {
        Some(match value {
            Value::Null => serde_json::Value::Null,
            Value::Bool(value) => (*value).into(),
            Value::Str(value) => value.clone().into(),
            Value::Num(Number::Int(value)) => (*value).into(),
            Value::Num(Number::Float(value)) => (*value).into(),
            Value::Array(array) => array
                .elem
                .iter()
                .map(|entry| match entry {
                    ArrayElem::Item(value) => constant(value),
                    ArrayElem::Spread(_) => None,
                })
                .collect::<Option<Vec<_>>>()?
                .into(),
            Value::Object(object) => object
                .elem
                .iter()
                .map(|field| Some((field.key.clone(), constant(&field.value)?)))
                .collect::<Option<serde_json::Map<_, _>>>()?
                .into(),
            _ => return None,
        })
    }
    fn contract(field: &bts_lang::FieldSchema, expr: Option<&str>) -> String {
        let mut terms = vec![field.ty.name().to_owned()];
        if field.required {
            terms.push("required".to_owned());
        }
        if let Some(role) = &field.role {
            terms.push(format!("{role} role"));
        }
        if let Some(value) = &field.default {
            terms.push(constant(value).map_or_else(
                || "has a default".to_owned(),
                |value| format!("defaults to {}", inline_code(&value.to_string())),
            ));
        }
        if let Some(expr) = expr {
            terms.push(format!("computed from {}", inline_code(expr)));
        }
        terms.join(", ")
    }
    let desc = kind.description();
    let base = kind.base();
    writeln!(output, "\n### {} ({})\n", inline_code(kind.name()), desc.construct.name()).unwrap();
    if let Some(base) = base {
        writeln!(output, "Extends {}.\n", inline_code(base.name())).unwrap();
    }
    for name in kind.attachments() {
        if !base.is_some_and(|base| base.attachments().contains(name)) {
            writeln!(output, "Attaches {}.\n", inline_code(name)).unwrap();
        }
    }
    if !desc.summary.is_empty() {
        writeln!(output, "{}\n", desc.summary).unwrap();
    }
    let inherited = base.map(|base| base.description());
    if desc.construct == bts_lang::Construct::Vertex && inherited.is_none_or(|base| base.open != desc.open) {
        let fields = if desc.open {
            "Additional content fields are allowed"
        } else {
            "Content fields must be declared"
        };
        writeln!(output, "{fields}.\n").unwrap();
    }
    if let Some(direction) = desc.direction
        && inherited.is_none_or(|base| base.direction != desc.direction)
    {
        let direction = match direction {
            bts_lang::Directions::Directed => "directed",
            bts_lang::Directions::Undirected => "undirected",
            bts_lang::Directions::Either => "directed or undirected",
        };
        writeln!(output, "Edges are {direction}.\n").unwrap();
    }
    for (label, entries, inherited, computed, provided) in [
        ("Property", &desc.properties, inherited.map(|d| &d.properties), false, false),
        ("Field", &desc.fields, inherited.map(|d| &d.fields), true, false),
        ("Provides", &desc.provides, inherited.map(|d| &d.provides), true, true),
        ("Requires", &desc.requires, inherited.map(|d| &d.requires), false, false),
    ] {
        for field in entries {
            let expr = |kind: &bts_lang::KindDef| computed.then(|| kind.expression(&field.name, provided)).flatten();
            let text = contract(field, expr(kind));
            if let Some(inherited) = inherited.and_then(|entries| entries.iter().find(|entry| entry.name == field.name))
                && contract(inherited, base.and_then(expr)) == text
            {
                continue;
            }
            let name = if matches!(label, "Provides" | "Requires") {
                format!("context.{}", field.name)
            } else {
                field.name.clone()
            };
            writeln!(output, "- {label} {} ({text})", inline_code(&name)).unwrap();
        }
    }
    output.push('\n');
}

fn render_function(output: &mut String, function: &FuncDesc) {
    writeln!(output, "### {}\n", inline_code(function.name)).unwrap();
    writeln!(output, "{}\n", function.summary).unwrap();
    writeln!(output, "Syntax: {}\n", inline_code(function.syntax)).unwrap();
    if !function.examples.is_empty() {
        writeln!(output, "Examples:").unwrap();
        for example in function.examples {
            writeln!(output, "- {}", inline_code(example)).unwrap();
        }
        writeln!(output).unwrap();
    }
    render_rules(output, function.rules);
}

fn render_rules(output: &mut String, rules: &[RuleDesc]) {
    if rules.is_empty() {
        return;
    }

    writeln!(output, "Rules:").unwrap();
    for rule in rules {
        writeln!(output, "- {}: {}", inline_code(rule.id.as_str()), rule.summary).unwrap();
    }
    writeln!(output).unwrap();
}

fn inline_code(value: &str) -> String {
    let longest_run = value
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest_run + 1);

    format!("{fence}{value}{fence}")
}

fn fenced_code(language: &str, value: &str) -> String {
    let longest_run = value
        .lines()
        .flat_map(|line| line.split(|character| character != '`'))
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat((longest_run + 1).max(3));

    format!("{fence}{language}\n{value}\n{fence}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::braintrust::PROVIDER as Braintrust;
    use bts_lang::spec::SPEC as DSL_SPEC;
    #[test]
    fn renders_the_language_spec_without_interface_dependencies() {
        let skill = render(&DSL_SPEC, &Braintrust);

        assert!(skill.starts_with("---\nname: bts\ndescription:"));
        assert!(skill.contains(DSL_SPEC.summary));
        assert!(skill.contains(DSL_SPEC.surface.grammar.trim()));
        for expression in DSL_SPEC.expressions {
            assert!(skill.contains(expression.id.as_str()));
            assert!(skill.contains(expression.syntax));
            assert!(skill.contains(expression.summary));
        }
        for function in DSL_SPEC.functions {
            assert!(skill.contains(function.name));
            assert!(skill.contains(function.syntax));
            assert!(skill.contains(function.summary));
        }
        for builtin in DSL_SPEC.kinds {
            assert!(skill.contains(builtin.name));
            assert!(skill.contains(builtin.summary));
        }
        assert!(skill.contains(crate::providers::braintrust::skill::WORKFLOW));
        assert!(skill.contains(crate::providers::braintrust::skill::PRESENTATION));
        assert!(!reference(&DSL_SPEC).contains("## Authoring realistic Braintrust data"));
        assert!(skill.contains("### `llm` (vertex)"));
        assert!(skill.contains("computed from `{"));
        assert!(skill.contains("Field `cases` (array)"));
        assert!(skill.contains("Field `flows` (array)"));
        for concept in DSL_SPEC.surface.concepts {
            assert!(skill.contains(&inline_code(concept.spelling).replace('|', "\\|")));
            assert!(skill.contains(concept.result));
        }
        for example in DSL_SPEC.examples {
            assert!(skill.contains(example.summary));
            assert!(skill.contains(example.note));
            assert!(skill.contains(example.source.trim()));
        }
        for rule in DSL_SPEC.rules {
            assert!(skill.contains(rule.id.as_str()));
            assert!(skill.contains(rule.summary));
        }
        assert!(!skill.contains("## CLI commands"));
        assert!(!skill.contains("bts check syntax"));
        assert!(!skill.contains("--offset"));
    }

    #[test]
    fn skill_parts_can_be_selected_independently() {
        let workflow = assemble(&DSL_SPEC, &Braintrust, &[Part::Workflow], None, None);
        assert!(workflow.contains("### 1. Choose the viewer's question"));
        assert!(!workflow.contains("## Braintrust trace presentation"));
        assert!(!workflow.contains("## Surface grammar"));

        let presentation = assemble(&DSL_SPEC, &Braintrust, &[Part::Presentation], None, None);
        assert!(presentation.contains("## Braintrust trace presentation"));
        assert!(!presentation.contains("## Authoring realistic Braintrust data"));

        let language = assemble(&DSL_SPEC, &Braintrust, &[Part::Language], None, None);
        assert!(language.contains("## Surface grammar"));
        assert!(!language.contains("## Authoring realistic Braintrust data"));
        assert!(!language.contains("## Braintrust trace presentation"));
    }
}
