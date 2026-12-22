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

#[derive(Debug, Clone)]
pub(crate) struct ReviewFlow {
    pub root: String,
    pub vertex: graph::VertexId,
    pub plan: graph::walking::Plan,
    pub seed: u64,
}

/// An explicit feedback action over a set of project log row identities.
#[derive(Debug, Clone)]
pub struct Feedback {
    pub name: String,
    pub review: String,
    pub rows: Vec<String>,
    pub(crate) flow: Option<ReviewFlow>,
    pub dataset: Option<String>,
    pub(crate) category: Option<String>,
    pub(crate) body: Value,
}

impl Feedback {
    /// Preview the decisions made by a review flow without writing feedback.
    pub fn decisions(&self, model: &crate::mocking::Model) -> Result<Vec<Value>, String> {
        use crate::mocking::data;
        let flow = self.flow.as_ref().ok_or("feedback has no flow")?;
        let review = super::resources(model)
            .project
            .iter()
            .find(|item| item.kind == "review" && item.name == self.review)
            .ok_or("missing review")?;
        let mut rows = Vec::new();
        let mut decisions = Vec::new();
        data::generation::capture_steps(
            model,
            &flow.plan,
            flow.seed,
            &["row", "category", "score", "comment", "expected"],
            |id| (id == flow.vertex).then_some(data::generation::Capture::Fields),
            |_, fields, attachments| decisions.push((fields, attachments)),
        )
        .map_err(|e| e.to_string())?;
        for (fields, attachments) in decisions {
            if !attachments.is_empty() {
                return Err("feedback requires inline values".into());
            }
            let values = fields
                .into_iter()
                .map(|(key, value)| value.project(&()).map(|v| (key, v)).map_err(|e| e.to_string()))
                .collect::<Result<serde_json::Map<_, _>, _>>()?;
            let string = |key: &str| {
                values
                    .get(key)
                    .map(|v| {
                        v.as_str()
                            .filter(|s| !s.trim().is_empty())
                            .ok_or_else(|| format!("feedback {} needs a nonempty {key}", self.name))
                    })
                    .transpose()
            };
            let id = string("row")?.ok_or("missing feedback row")?;
            let mut body = self.body.clone();
            body["id"] = json!(id);
            if let Some(comment) = string("comment")? {
                body["comment"] = json!(comment);
            }
            if let Some(expected) = values.get("expected") {
                body["expected"] = expected.clone();
            }
            if let Some(score) = values.get("score") {
                if !score.as_f64().is_some_and(|v| (0.0..=1.0).contains(&v)) {
                    return Err("feedback score must be between zero and one".into());
                }
                body["scores"] = json!({(self.review.clone()):score});
            }
            validate_decision(review, &self.name, string("category")?, false, &mut body)?;
            rows.push(body);
        }
        Ok(rows)
    }
}

fn literal(graph: &graph::Model, value: &graph::Value, depth: usize) -> Result<Value, Error> {
    if depth > 64 {
        return Err("feedback value exceeds nesting limit".into());
    }
    Ok(match resolved(graph, value) {
        graph::Value::Null => Value::Null,
        graph::Value::Str(v) => json!(v),
        graph::Value::Bool(v) => json!(v),
        graph::Value::Num(graph::Number::Int(v)) => json!(v),
        graph::Value::Num(graph::Number::Float(v)) if v.is_finite() => json!(v),
        graph::Value::Object(obj) => {
            let mut result = json!({});
            for f in &obj.elem {
                result[&f.key] = literal(graph, &f.value, depth + 1)?;
            }
            result
        }
        graph::Value::Array(arr) => {
            let mut values = vec![];
            for elem in &arr.elem {
                let graph::ArrayElem::Item(v) = elem else {
                    return Err("feedback needs constant array entries".into());
                };
                values.push(literal(graph, v, depth + 1)?);
            }
            Value::Array(values)
        }
        _ => return Err("feedback needs constant values".into()),
    })
}

pub(super) fn feedback(
    graph: &graph::Model,
    id: graph::VertexId,
    name: String,
    review: String,
    (dataset, rows): (Option<String>, Vec<String>),
    category: Option<String>,
    comment: Option<String>,
) -> Result<Feedback, Error> {
    if (dataset.is_none() && rows.is_empty()) || rows.iter().any(|r| r.trim().is_empty()) {
        return Err("feedback needs project log row ids".into());
    }
    let mut body = json!({"source":"api","metadata":{"synthetic":true,"bts_feedback":name}});
    if let Some(comment) = comment {
        body["comment"] = comment.into();
    }
    if let Some(value) = field(graph, id, "expected") {
        body["expected"] = literal(graph, value, 0)?;
    }
    if let Some(value) = field(graph, id, "score") {
        let score = literal(graph, value, 0)?;
        if !score.as_f64().is_some_and(|v| (0.0..=1.0).contains(&v)) {
            return Err("feedback score must be between zero and one".into());
        }
        body["scores"] = json!({(review.clone()):score});
    }
    Ok(Feedback {
        flow: None,
        name,
        review,
        rows,
        dataset,
        category,
        body,
    })
}

pub(super) fn validate_feedback(graph: &graph::Model, resources: &mut super::Resources) -> Result<(), Error> {
    let mut seen = std::collections::BTreeSet::new();
    for action in &mut resources.feedback {
        let review = resources
            .project
            .iter()
            .find(|r| r.kind == "review" && r.name == action.review)
            .ok_or("missing review")?;
        for row in &action.rows {
            if !seen.insert((row, &action.review)) {
                return Err(format!("duplicate feedback on {row} for {}", action.review).into());
            }
        }
        if let Some(flow) = &mut action.flow {
            let present = |key| field(graph, flow.vertex, key).is_some();
            let matches = match review.body["score_type"].as_str() {
                Some("categorical") => present("category") && !present("score"),
                Some("slider") => !present("category") && present("score"),
                Some("free-form") => {
                    !present("category")
                        && !present("score")
                        && present("expected")
                        && review.body["config"]["destination"] == "expected"
                }
                _ => false,
            };
            if !matches {
                return Err(format!("feedback {:?} does not match review {:?}", action.name, review.name).into());
            }
            let mut datasets = resources
                .datasets
                .iter()
                .filter(|dataset| dataset.flows.iter().any(|f| f.name == flow.root));
            let dataset = datasets.next().map(|d| d.name.as_str());
            if datasets.next().is_some() {
                return Err(format!("review flow {} belongs to multiple datasets with different seeds", flow.root).into());
            }
            flow.seed = super::flow_seed(dataset, &flow.root);
        } else {
            validate_decision(
                review,
                &action.name,
                action.category.as_deref(),
                action.dataset.is_some(),
                &mut action.body,
            )?;
        }
    }
    Ok(())
}

fn validate_decision(review: &Item, name: &str, category: Option<&str>, dataset: bool, body: &mut Value) -> Result<(), String> {
    let score = body.get("scores").is_some();
    match (review.body["score_type"].as_str(), category, score) {
        (Some("categorical"), Some(category), false) => {
            let selected = review.body["categories"]
                .as_array()
                .and_then(|items| items.iter().find(|c| c["name"] == category))
                .ok_or_else(|| format!("unknown category {category:?} for {}", review.name))?;
            body["scores"] = json!({(review.name.clone()):selected["value"]});
        }
        (Some("slider"), None, true) => {}
        (Some("free-form"), None, false)
            if (dataset || body.get("expected").is_some()) && review.body["config"]["destination"] == "expected" => {}
        _ => return Err(format!("feedback {:?} does not match review {:?}", name, review.name)),
    }
    Ok(())
}
