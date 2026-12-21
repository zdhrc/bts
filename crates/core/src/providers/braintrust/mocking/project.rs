//! Project resources with no execution or trace side effects.
use crate::providers::agent::lowering::{Error, Named, field, resolved};
use crate::providers::braintrust::{kinds::Resource, naming::slugify};
use bts_lang as graph;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub kind: &'static str,
    pub(crate) body: Value,
}

impl Item {
    pub(super) fn conflicts(&self, other: &Self) -> bool {
        (self.kind == other.kind && self.name == other.name)
            || (self.body["slug"].is_string() && self.body["slug"] == other.body["slug"])
    }
}

pub(super) fn lower(
    graph: &graph::Model,
    id: graph::VertexId,
    kind: &Resource,
    name: String,
    string: impl Fn(&str) -> Result<Option<String>, Error>,
    strings: impl Fn(&str) -> Result<Vec<String>, Error>,
) -> Result<Item, Error> {
    let required = |key: &str| {
        string(key)?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Error::from(format!("{name} needs {key}")))
    };
    let slug = || {
        let value = string("slug")?.or_else(|| slugify(&name)).unwrap_or_default();
        if slugify(&value).as_ref() != Some(&value) {
            return Err(Error::from(format!("invalid slug for {name}")));
        }
        Ok(value)
    };
    let mut body = json!({"name":name});
    match kind {
        Resource::Review => {
            let ty = required("type")?;
            let categories = field(graph, id, "categories").map(|v| resolved(graph, v));
            if ty == "categorical" {
                let Some(graph::Value::Object(obj)) = categories else {
                    return Err("categorical review needs categories".into());
                };
                let mut values = Vec::new();
                for category in &obj.elem {
                    let value = match resolved(graph, &category.value) {
                        graph::Value::Num(graph::Number::Int(n)) => *n as f64,
                        graph::Value::Num(graph::Number::Float(n)) => *n,
                        _ => return Err("review category needs a constant number".into()),
                    };
                    if !(0.0..=1.0).contains(&value) || values.iter().any(|v: &Value| v["value"].as_f64() == Some(value)) {
                        return Err("review categories need distinct scores between zero and one".into());
                    }
                    values.push(json!({"name":category.key,"value":value}));
                }
                if values.is_empty() {
                    return Err("empty review categories".into());
                }
                body["categories"] = Value::Array(values);
            } else if categories.is_some() || !matches!(ty.as_str(), "free-form" | "slider") {
                return Err("review needs slider, free-form or categorical with categories".into());
            }
            if let Some(dest) = string("destination")? {
                if ty != "free-form" || !matches!(dest.as_str(), "expected" | "metadata") {
                    return Err("only free-form reviews can write to expected or metadata".into());
                }
                body["config"] = json!({"destination":dest});
            }
            if let Some(description) = string("description")? {
                body["description"] = description.into();
            }
            body["score_type"] = ty.into();
        }
        Resource::View => {
            let ty = required("type")?;
            if !matches!(
                ty.as_str(),
                "logs"
                    | "experiments"
                    | "datasets"
                    | "prompts"
                    | "playgrounds"
                    | "for_review_project_log"
                    | "for_review_datasets"
                    | "for_review_experiments"
            ) {
                return Err(format!("unsupported project view {ty}").into());
            }
            body["view_type"] = ty.into();
            let mut search = json!({});
            for key in ["filter", "match", "sort"] {
                if let Some(text) = string(key)? {
                    search[key] = if key == "filter" {
                        json!([{"text":text,"originType":"btql"}])
                    } else {
                        json!([text])
                    };
                }
            }
            if field(graph, id, "tags").is_some() {
                search["tag"] = json!(strings("tags")?);
            }
            if search.as_object().unwrap().is_empty() {
                return Err("view needs a search or sort".into());
            }
            body["view_data"] = json!({"search":search});
        }
        Resource::CustomView => {
            body["slug"] = slug()?.into();
            body["function_type"] = json!("custom_view");
            body["function_data"] = json!({"type":"code","data":{"type":"inline","runtime_context":{"runtime":"browser","version":"latest"},"code":required("code")?}});
        }
        Resource::Prompt => {
            body["slug"] = slug()?.into();
            let mut messages = vec![];
            if let Some(system) = string("system")? {
                messages.push(json!({"role":"system","content":system}));
            }
            messages.push(json!({"role":"user","content":required("user")?}));
            body["prompt_data"] = json!({"prompt":{"type":"chat","messages":messages},"options":{"model":required("model")?}});
        }
        _ => unreachable!(),
    }
    Ok(Item {
        name,
        kind: kind.name(),
        body,
    })
}
