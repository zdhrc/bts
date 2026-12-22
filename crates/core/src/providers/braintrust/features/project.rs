//! Reconcile project review fields, searches, prompts and custom renderers.
mod playgrounds;
use super::super::{
    client::{self, Client},
    mocking::project::Item,
};
use crate::selection::ResourceSelector;
use serde_json::{Value, json};

fn matches_fields(remote: &Value, desired: &Value) -> bool {
    match desired {
        Value::Object(fields) => fields.iter().all(|(k, v)| matches_fields(&remote[k], v)),
        Value::Number(n) => remote.as_f64() == n.as_f64(),
        Value::Array(items) => remote
            .as_array()
            .is_some_and(|rows| rows.len() == items.len() && rows.iter().zip(items).all(|(r, d)| matches_fields(r, d))),
        _ => remote == desired,
    }
}

fn merge(remote: &mut Value, desired: &Value) {
    if let Some(fields) = desired.as_object() {
        if !remote.is_object() {
            *remote = json!({});
        }
        for (key, value) in fields {
            merge(&mut remote[key], value);
        }
    } else {
        *remote = desired.clone();
    }
}

struct Plan<'a> {
    item: &'a Item,
    path: String,
    body: Value,
    action: &'static str,
}

fn plan<'a>(item: &'a Item, client: &Client) -> Result<Plan<'a>, String> {
    let project = client.config().project_id.to_string();
    let mut body = item.body.clone();
    let mut query = vec![];
    if item.kind == "view" {
        body["object_id"] = json!(project);
        body["object_type"] = json!("project");
        query.extend([
            ("object_id", project.as_str()),
            ("object_type", "project"),
            ("view_name", item.name.as_str()),
        ]);
    } else {
        body["project_id"] = json!(project);
        query.push(("project_id", project.as_str()));
        if item.kind == "discovery" {
            query.push(("limit", "100"));
        } else if item.kind == "review" {
            query.push(("project_score_name", item.name.as_str()));
        } else {
            query.push(("slug", item.body["slug"].as_str().unwrap()));
        }
    }
    let path = match item.kind {
        "discovery" => "/v1/project_automation",
        "review" => "/v1/project_score",
        "view" => "/v1/view",
        "custom_view" => "/v1/function",
        "prompt" => "/v1/prompt",
        _ => return Err("unknown project resource".into()),
    };
    let mut rows = client::get_objects(client, path, &query).map_err(|e| e.to_string())?;
    if item.kind == "discovery" {
        // The server accepts project_id but rejects the SDK's name filter.
        if rows.len() >= 100 {
            return Err("incomplete project automation list, cannot verify uniqueness".into());
        }
        rows.retain(|r| r["name"] == item.name);
    }
    let Some(remote) = client::single(rows, item.kind, &item.name).map_err(|e| e.to_string())? else {
        return Ok(Plan {
            item,
            path: path.into(),
            body,
            action: "create",
        });
    };
    if item.kind == "discovery"
        && (remote["config"]["product_origin"] != "patterns" || remote["config"]["event_type"] != "windowed")
    {
        return Err("name belongs to another automation".into());
    }
    for key in [
        "project_id",
        "object_id",
        "object_type",
        "name",
        "slug",
        "function_type",
        "view_type",
        "score_type",
    ] {
        if body.get(key).is_some() && remote[key] != body[key] {
            return Err(format!("{} {:?} conflicts with existing {key}", item.kind, item.name));
        }
    }
    if matches_fields(&remote, &body) {
        return Ok(Plan {
            item,
            path: path.into(),
            body,
            action: "unchanged",
        });
    }
    let id = remote["id"]
        .as_str()
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
        .ok_or("missing resource id")?;
    let mut patch = json!({});
    for (key, value) in body.as_object().unwrap() {
        if !matches_fields(&remote[key], value) {
            patch[key] = remote[key].clone();
            merge(&mut patch[key], value);
        }
    }
    Ok(Plan {
        item,
        path: format!("{path}/{id}"),
        body: patch,
        action: "update",
    })
}

pub fn sync(
    items: &[Item],
    selectors: &[ResourceSelector],
    client: &Client,
    dry_run: bool,
    update: bool,
    mut report: impl FnMut(String),
) -> Result<(), String> {
    let matches = |item: &Item, s: &ResourceSelector| item.kind == s.kind && item.name == s.name;
    for selector in selectors {
        if !items.iter().any(|item| matches(item, selector)) {
            return Err(format!("unknown project resource {}.{}", selector.kind, selector.name));
        }
    }
    let (interactive, ordinary): (Vec<_>, Vec<_>) = items
        .iter()
        .filter(|item| selectors.is_empty() || selectors.iter().any(|s| matches(item, s)))
        .partition(|item| matches!(item.kind, "remote_source" | "playground"));
    let plans = ordinary
        .into_iter()
        .map(|item| plan(item, client))
        .collect::<Result<Vec<_>, _>>()?;
    if !dry_run && !update && plans.iter().any(|p| p.action == "update") {
        return Err("existing resources differ, inspect --dry-run and select the resources to change with --update".into());
    }
    playgrounds::sync(&interactive, client, dry_run, update, &mut report)?;
    for p in plans {
        let label = format!("{} {:?} {}", p.item.kind, p.item.name, p.action);
        if !dry_run && p.action != "unchanged" {
            let request = if p.action == "create" {
                client.post(&p.path)
            } else {
                client.patch(&p.path)
            };
            let result = client::checked(request.json(&p.body).send().map_err(|e| format!("{label}: {e}"))?, &label)
                .map_err(|e| e.to_string())?;
            if !matches_fields(&result, &p.body) {
                return Err(format!("{label}: returned resource differs from requested fields"));
            }
        }
        report(label);
    }
    Ok(())
}

pub fn feedback_rows(
    model: &crate::mocking::Model,
    path: &std::path::Path,
    selectors: &[ResourceSelector],
) -> Result<Vec<Value>, String> {
    let resources = super::super::resources(model);
    let mut seen = std::collections::BTreeSet::new();
    let mut rows = vec![];
    for s in selectors {
        if s.kind != "feedback" || !resources.feedback.iter().any(|action| action.name == s.name) {
            return Err(format!("unknown feedback {:?}", s.name));
        }
    }
    for action in &resources.feedback {
        if !selectors.is_empty() && !selectors.iter().any(|s| s.name == action.name) {
            continue;
        }
        if action.flow.is_some() {
            for row in action.decisions(model)? {
                let id = row["id"].as_str().ok_or("missing feedback row")?;
                if !seen.insert((id.to_owned(), &action.review)) {
                    return Err(format!("duplicate feedback for {id} and {}", action.review));
                }
                rows.push(row);
            }
            continue;
        }
        let mut add = |id: &str, expected: Option<&Value>| -> Result<(), String> {
            if !seen.insert((id.to_owned(), &action.review)) {
                return Err(format!("duplicate feedback for {id} and {}", action.review));
            }
            let mut row = action.body.clone();
            row["id"] = json!(id);
            if let Some(value) = expected {
                row["expected"] = value.clone();
            }
            rows.push(row);
            Ok(())
        };
        if let Some(name) = &action.dataset {
            let dataset = resources
                .datasets
                .iter()
                .find(|d| &d.name == name)
                .ok_or_else(|| format!("unknown dataset {name}"))?;
            let cases = super::datasets::correction_rows(dataset, model, path).map_err(|e| e.to_string())?;
            for case in cases {
                let id = case["origin"]["id"]
                    .as_str()
                    .ok_or_else(|| format!("feedback from {name} requires a log origin on every case"))?;
                let expected = case
                    .get("expected")
                    .filter(|v| !v.is_null())
                    .ok_or_else(|| format!("missing correction for {id}"))?;
                add(id, Some(expected))?;
            }
        } else {
            for id in &action.rows {
                add(id, None)?;
            }
        }
    }
    if resources.feedback.is_empty() {
        return Err("no feedback selected".into());
    }
    Ok(rows)
}

/// Read only the current fields of explicitly selected log rows. A score
/// alone cannot establish who supplied it.
pub(super) fn observations(
    client: &Client,
    ids: &std::collections::BTreeSet<&str>,
) -> Result<std::collections::HashMap<String, Value>, String> {
    if ids
        .iter()
        .any(|id| id.is_empty() || id.chars().any(|c| c.is_control() || matches!(c, '\\' | '\'')))
    {
        return Err("invalid feedback row identifier".into());
    }
    let mut found = std::collections::HashMap::new();
    for chunk in ids.iter().copied().collect::<Vec<_>>().chunks(64) {
        let keys = chunk.iter().map(|id| format!("'{id}'")).collect::<Vec<_>>().join(",");
        let query = format!(
            "SELECT id, input, output, expected, scores, root_span_id, span_id FROM project_logs('{}') WHERE id IN ({keys}) LIMIT 65",
            client.config().project_id
        );
        let page = client::checked(
            client
                .post("/btql")
                .json(&json!({"query":query,"brainstore_realtime":true}))
                .retryable()
                .send()
                .map_err(|e| e.to_string())?,
            "read feedback targets",
        )
        .map_err(|e| e.to_string())?;
        for row in page["data"].as_array().ok_or("missing feedback targets")? {
            let id = row["id"].as_str().ok_or("missing target id")?;
            if !chunk.contains(&id) || found.insert(id.to_owned(), row.clone()).is_some() {
                return Err("ambiguous feedback target".into());
            }
        }
    }
    if let Some(id) = ids.iter().find(|id| !found.contains_key(**id)) {
        return Err(format!("project log row {id:?} is missing"));
    }
    Ok(found)
}

pub fn write_feedback(client: &Client, rows: &[Value]) -> Result<usize, String> {
    if rows.is_empty() {
        return Ok(0);
    }
    let ids = rows
        .iter()
        .map(|r| r["id"].as_str().ok_or("feedback needs a row"))
        .collect::<Result<_, _>>()?;
    let current = observations(client, &ids)?;
    let mut pending = vec![];
    let mut corrections = std::collections::HashMap::new();
    for row in rows {
        let id = row["id"].as_str().unwrap();
        let saved = &current[id];
        let mut patch = row.clone();
        if let Some(expected) = row.get("expected") {
            if corrections.insert(id, expected).is_some_and(|prior| prior != expected) {
                return Err(format!("conflicting corrections for {id}"));
            }
            if !saved["expected"].is_null() {
                if saved["expected"] != *expected {
                    return Err(format!("preserving existing correction on {id}"));
                }
                patch.as_object_mut().unwrap().remove("expected");
            }
        }
        if let Some(scores) = row["scores"].as_object() {
            for (key, value) in scores {
                if let Some(old) = saved["scores"].get(key).filter(|v| !v.is_null()) {
                    if !matches_fields(old, value) {
                        return Err(format!("preserving existing review {key:?} on {id}"));
                    }
                    patch["scores"].as_object_mut().unwrap().remove(key);
                }
            }
        }
        if patch.get("expected").is_some() || patch["scores"].as_object().is_some_and(|s| !s.is_empty()) {
            pending.push(patch);
        }
    }
    if pending.is_empty() {
        return Ok(0);
    }
    let path = format!("/v1/project_logs/{}/feedback", client.config().project_id);
    let response = client
        .post(path)
        .json(&json!({"feedback":pending}))
        .send()
        .map_err(|e| e.to_string())?;
    client::checked(response, "write feedback").map_err(|e| e.to_string())?;
    Ok(pending.len())
}

fn summarize(m: &super::super::mocking::Monitor, rows: &[Value]) -> Value {
    let mut measures = json!({});
    let mut breaches = vec![];
    let mut candidates = std::collections::BTreeSet::new();
    let mut incomplete = false;
    for (metric, limit) in [("quality", m.quality_min), ("latency", m.latency_max), ("cost", m.cost_max)] {
        let Some(limit) = limit else { continue };
        let below = metric == "quality";
        let violates = |x: f64| if below { x < limit } else { x > limit };
        let mut values = Vec::new();
        for row in rows {
            let value = match metric {
                "quality" => row["scores"][m.score.as_deref().unwrap()].as_f64(),
                "cost" => row["metrics"]["cost"].as_f64(),
                _ => row["metrics"]["end"]
                    .as_f64()
                    .zip(row["metrics"]["start"].as_f64())
                    .map(|(end, start)| end - start),
            };
            if let Some(v) = value.filter(|v| *v >= 0.0) {
                values.push((row, v));
            }
        }
        let mean = (!values.is_empty()).then(|| values.iter().map(|(_, v)| v).sum::<f64>() / values.len() as f64);
        incomplete |= values.is_empty() || values.len() != rows.len();
        if mean.is_some_and(violates) {
            breaches.push(metric);
            candidates.extend(
                values
                    .iter()
                    .filter(|(_, v)| violates(*v))
                    .filter_map(|(r, _)| r["id"].as_str()),
            );
        }
        measures[metric] = json!({"mean":mean,"limit":limit,"measured":values.len(),"missing":rows.len()-values.len()});
    }
    json!({"name":m.name,"span":m.span,"rows":rows.len(),"incomplete":incomplete,"measures":measures,"breaches":breaches,"review":m.review,"candidates":candidates})
}

/// Read one half-open monitoring window, leaving review and notification writes explicit.
pub fn monitoring(
    client: &Client,
    model: &crate::mocking::Model,
    selectors: &[ResourceSelector],
    at: i64,
) -> Result<Vec<Value>, String> {
    let monitors = &super::super::resources(model).monitors;
    for s in selectors {
        if s.kind != "monitor" || !monitors.iter().any(|m| m.name == s.name) {
            return Err(format!("unknown monitor {}", s.name));
        }
    }
    let timestamp = |t| {
        chrono::DateTime::from_timestamp(t, 0)
            .map(|v| v.to_rfc3339())
            .ok_or("invalid window")
    };
    let end = timestamp(at)?;
    let mut reports = vec![];
    for m in monitors
        .iter()
        .filter(|m| selectors.is_empty() || selectors.iter().any(|s| s.name == m.name))
    {
        let start = timestamp(at.checked_sub(m.window).ok_or("invalid window")?)?;
        let query = format!(
            "SELECT id, scores, metrics FROM project_logs('{}') WHERE span_attributes.name = '{}' AND created >= '{}' AND created < '{}' LIMIT 1000",
            client.config().project_id,
            m.span,
            start,
            end
        );
        let page = client::checked(
            client
                .post("/btql")
                .json(&json!({"query":query,"brainstore_realtime":true}))
                .retryable()
                .send()
                .map_err(|e| e.to_string())?,
            "read monitor window",
        )
        .map_err(|e| e.to_string())?;
        let rows = page["data"].as_array().ok_or("missing monitor rows")?;
        if rows.len() > 999 {
            return Err("monitor exceeds 999 spans, narrow the window".into());
        }
        let mut report = summarize(m, rows);
        report["start"] = json!(start);
        report["end"] = json!(end);
        reports.push(report);
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::braintrust::{
        client::tests::{Reply, serve},
        mocking::{compile, resources},
    };

    #[test]
    fn routed_corrections_keep_their_input_identity_across_order_changes() {
        let source = r#"
(batch:vertex {tickets:[
    {id:"A",request:"Reverse duplicate charge",predicted:"sales",verified:"billing"},
    {id:"B",request:"Change card",predicted:"billing",verified:"billing"},
    {id:"C",request:"Account locked",predicted:"billing",verified:"access"}
]});
(batch)=|:each{items:batch.tickets}|=>[
    -|:control|->(inspect:vertex {ticket: ~|:data {context.item}|~>}),
];
(inspect)-|:control{guard:inspect.ticket.predicted != inspect.ticket.verified}|->(correct:vertex {
        ticket: <~|:data ticket|~>,
        label: ~|:data {self.ticket.verified}|~>,
});
+(ticket_case:vertex {ticket:{type:"object"}})-|:extends|->(case);
(correct)-|:control|->(example:ticket_case {
    ticket: <~,
    key: self.ticket.id,
    origin: self.ticket.id,
    input: self.ticket.request,
    expected: <~|label|~,
    metadata: {observed:self.ticket.predicted},
});
(regressions:dataset {flows:[(batch)]});
(approval:review {type:"categorical",categories:{approved:1,rejected:0}});
(corrections:feedback {review:(approval),category:"approved",dataset:(regressions)});
"#;
        let preview = |source: &str| {
            let model = compile(source).unwrap();
            let dataset = &resources(&model).datasets[0];
            let path = std::path::Path::new(".");
            let cases = super::super::datasets::preview_rows(dataset, &model, path, std::time::SystemTime::now()).unwrap();
            let feedback = feedback_rows(&model, path, &[]).unwrap();
            (cases, feedback)
        };
        let (cases, feedback) = preview(source);
        assert_eq!(cases.len(), 2);
        assert_eq!(feedback.len(), 2);
        assert_eq!(feedback[0]["id"], "A");
        assert_eq!(feedback[1]["id"], "C");
        assert_eq!(cases[1]["origin"]["id"], "C");
        assert_eq!(cases[1]["metadata"]["observed"], "billing");
        assert_eq!(feedback[1]["expected"], "access");
        let (more, labels) = preview(&source.replace("Change card", "New ticket").replace(
            "predicted:\"billing\",verified:\"billing\"",
            "predicted:\"sales\",verified:\"billing\"",
        ));
        assert_eq!(more.len(), 3);
        assert_eq!(labels[1]["id"], "B");
        assert_eq!(more[2]["id"], cases[1]["id"]);
        let duplicate = compile(&source.replace("id:\"C\"", "id:\"A\"")).unwrap();
        assert!(
            resources(&duplicate).datasets[0]
                .materialize(&duplicate)
                .unwrap_err()
                .contains("distinct key")
        );
    }

    #[test]
    fn review_decisions_follow_reached_rows() {
        let source = r#"
(batch:vertex {rows:[{id:"a",ok:true},{id:"b",ok:false},{id:"skip",ok:false}]});
(batch)=|:each{items:batch.rows}|=>[-|:control|->(check:vertex {item:context.item})];
(check)-|:control{guard:check.item.id != "skip"}|->(decision:feedback{flow:(batch)} {
    review:(approval),row:check.item.id,category:check.item.ok ? "approve" : "reject",
    comment:format("review {}",check.item.id)
});
(approval:review {type:"categorical",categories:{reject:0,approve:1}});
(decision)-|:control{guard:decision.category == "approve"}|->(accepted:case {
    origin:decision.row,input:check.item.id,expected:decision.comment
});
(approved:dataset {flows:[(batch)]});
"#;
        let model = compile(source).unwrap();
        let cases = super::super::datasets::preview_rows(
            &resources(&model).datasets[0],
            &model,
            std::path::Path::new("."),
            std::time::SystemTime::now(),
        )
        .unwrap();
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0]["origin"]["id"], "a");
        assert_eq!(cases[0]["expected"], "review a");
        let preview = |source: &str| feedback_rows(&compile(source).unwrap(), std::path::Path::new("."), &[]);
        let rows = preview(source).unwrap();
        assert!(
            preview(&source.replace("check.item.id != \"skip\"", "false"))
                .unwrap()
                .is_empty()
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["scores"]["approval"], 1.0);
        assert_eq!(rows[1]["scores"]["approval"], 0.0);
        assert_eq!(rows[1]["comment"], "review b");
        assert!(
            preview(&source.replace("reject:0", "deny:0"))
                .unwrap_err()
                .contains("unknown category")
        );
    }

    #[test]
    fn feedback_resolves_categories_and_corrections_without_syncing_them() {
        let source = r#"
(incident:vars {id:"observed",correct:{box:"short",fits:false}});
(decision:feedback {rows:[incident.id],review:(approval),category:"approve",expected:incident.correct});
(approval:review {type:"categorical",categories:{reject:0,approve:1}});
"#;
        let model = compile(source).unwrap();
        let resources = resources(&model);
        assert_eq!(resources.project.len(), 1);
        let rows = feedback_rows(&model, std::path::Path::new("."), &["feedback.decision".parse().unwrap()]).unwrap();
        assert_eq!(rows[0]["id"], "observed");
        assert_eq!(rows[0]["scores"]["approval"], 1.0);
        assert_eq!(rows[0]["expected"]["fits"], false);
        assert_eq!(rows[0]["metadata"]["synthetic"], true);
        assert!(compile(&source.replace("approve:1", "accept:1")).is_err());
        let (client, requests) = serve(vec![
            Reply::json(json!({"data":[{"id":"observed"}]})),
            Reply::json(json!({"status":"success"})),
        ]);
        write_feedback(&client, &rows).unwrap();
        assert!(requests.recv().unwrap().starts_with("POST /btql"));
        let request = requests.recv().unwrap();
        assert!(request.starts_with("POST /v1/project_logs/00000000-0000-0000-0000-000000000000/feedback "));
        assert!(request.contains("observed"));
    }

    #[test]
    fn retry_never_overwrites_a_review() {
        for saved in [0, 1] {
            let (client, requests) = serve(vec![Reply::json(
                json!({"data":[{"id":"a","scores":{"approval":saved},"expected":"fixed"}]}),
            )]);
            let result = write_feedback(&client, &[json!({"id":"a","scores":{"approval":1},"expected":"fixed"})]);
            if saved == 0 {
                assert!(result.unwrap_err().contains("preserving existing review"))
            } else {
                assert_eq!(result.unwrap(), 0)
            }
            assert_eq!(requests.into_iter().count(), 1);
        }
    }

    #[test]
    fn discovery_defaults_to_paused_and_preserves_other_automations() {
        let model = compile(
            r#"
(sla:monitor {span:"booking",window_seconds:3600,latency_max:2});
(trends:discovery {monitor:(sla),interval_seconds:7200,instructions:"Check cancellations."});
"#,
        )
        .unwrap();
        let item = &resources(&model).project[0];
        assert_eq!(item.body["config"]["status"], "paused");
        assert_eq!(item.body["config"]["window"]["window_seconds"], 3600);
        let (client, requests) = serve(vec![Reply::json(
            json!({"objects":[{"name":"trends","project_id":"$PROJECT","config":{"event_type":"logs"}}]}),
        )]);
        assert!(plan(item, &client).err().unwrap().contains("another automation"));
        assert_eq!(requests.into_iter().count(), 1);
    }

    #[test]
    fn reviewer_disagreement_routes_to_escalation() {
        let source = r#"
(review:review {type:"categorical",categories:{accept:1,escalate:0}});
+(panel:vertex {id:{type:"string"},primary:{type:"string"},second:{type:"string"}});
(first:panel {id:"a",primary:"yes",second:"no"});
(second:panel {id:"b",primary:"yes",second:"yes"});
(batch:vertex {votes:/:all {select:{id:v.id,left:v.primary,right:v.second}} (v:panel)/});
(batch)=|:each{items:batch.votes}|=>[-|:control|->(vote:vertex {ticket:context.item})];
(vote)-|:control|->(outcome:feedback{flow:(batch)} {review:(review),row:vote.ticket.id,category:vote.ticket.left==vote.ticket.right ? "accept" : "escalate"});
(outcome)-|:control{guard:outcome.category=="escalate"}|->(pending:case {key:outcome.row,origin:outcome.row,input:vote.ticket});
(queue:dataset {flows:[(batch)]});
"#;
        for (text, count) in [
            (source.to_owned(), 1),
            (format!(r#"{source} (third:panel {{id:"c",primary:"no",second:"yes"}});"#), 2),
        ] {
            let model = compile(&text).unwrap();
            let r = resources(&model);
            assert_eq!(r.datasets[0].materialize(&model).unwrap().len(), count);
        }
    }

    #[test]
    fn rejects_wrong_project_even_with_update() {
        let model = compile(SOURCE).unwrap();
        let (client, requests) = serve(vec![Reply::json(
            json!({"objects":[{"project_id":"other","name":"approval"}]}),
        )]);
        let result = sync(&resources(&model).project, &[], &client, false, true, |_| {});
        assert!(result.unwrap_err().contains("project_id"));
        assert_eq!(requests.into_iter().count(), 1);
    }

    const SOURCE: &str = r#"
+(decision:vertex)-|:extends|->(review);
(approval:decision {type:"categorical",categories:{reject:0,approve:1}});
(correction:review {type:"free-form",destination:"expected"});
(failures:view {type:"logs",filter:"scores.approval = 0"});
(card:custom_view {code:"export default function Card() { return null }"});
(helper:prompt {model:"example",system:"Review",user:"{{input}}"});
"#;

    #[test]
    fn creates_project_resources_and_repeats_without_writes() {
        let model = compile(SOURCE).unwrap();
        let items = &resources(&model).project;
        assert_eq!(items.len(), 5);
        assert_eq!(items[0].body["categories"][1]["name"], "approve");
        assert_eq!(items[1].body["config"]["destination"], "expected");
        assert_eq!(items[2].body["view_data"]["search"]["filter"][0]["originType"], "btql");
        assert_eq!(
            items[3].body["function_data"]["data"]["runtime_context"]["runtime"],
            "browser"
        );
        assert_eq!(items[4].body["prompt_data"]["prompt"]["messages"][1]["content"], "{{input}}");
        let mut rows = vec![];
        for item in items {
            let mut row = item.body.clone();
            if item.kind == "view" {
                row["object_id"] = json!("$PROJECT");
                row["object_type"] = json!("project");
            } else {
                row["project_id"] = json!("$PROJECT");
            }
            rows.push(row);
        }
        let mut replies = vec![];
        for _ in items {
            replies.push(Reply::json(json!({"objects":[]})));
        }
        for row in &rows {
            replies.push(Reply::json(row.clone()));
        }
        for row in rows {
            replies.push(Reply::json(json!({"objects":[row]})));
        }
        let (client, requests) = serve(replies);
        sync(items, &[], &client, false, false, |_| {}).unwrap();
        sync(items, &[], &client, false, false, |line| assert!(line.ends_with("unchanged"))).unwrap();
        let requests = requests.into_iter().collect::<Vec<_>>();
        assert_eq!(requests.iter().filter(|r| r.starts_with("POST ")).count(), 5);
        assert!(requests[0].starts_with("GET /v1/project_score?"));
        assert!(requests[2].starts_with("GET /v1/view?"));
        assert!(requests[3].starts_with("GET /v1/function?"));
    }

    #[test]
    fn preserves_unmanaged_view_settings_and_requires_explicit_updates() {
        let model = compile(SOURCE).unwrap();
        let items = &resources(&model).project;
        let selectors = ["view.failures".parse().unwrap()];
        let mut row = json!({"id":"00000000-0000-0000-0000-000000000001","name":"failures","view_type":"logs","object_id":"$PROJECT","object_type":"project","view_data":{"search":{"tag":["manual"]}}});
        let read = || Reply::json(json!({"objects":[row.clone()]}));
        let mut replies = vec![read(), read(), read()];
        merge(&mut row, &items[2].body);
        replies.push(Reply::json(row));
        let (client, requests) = serve(replies);
        sync(items, &selectors, &client, true, false, |_| {}).unwrap();
        assert!(sync(items, &selectors, &client, false, false, |_| {}).is_err());
        sync(items, &selectors, &client, false, true, |_| {}).unwrap();
        let requests = requests.into_iter().collect::<Vec<_>>();
        assert!(requests[3].starts_with("PATCH /v1/view/"));
        assert!(requests[3].contains("manual"));
    }
    #[test]
    fn rejects_invalid_project_fields() {
        for bad in [
            SOURCE.replace("approve:1", "approve:2"),
            SOURCE.replace("free-form", "slider"),
            SOURCE.replace("logs", "anything"),
            SOURCE.replace("helper:prompt", "helper:prompt{ name: \"card\" }"),
        ] {
            assert!(compile(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn monitor_identifies_slow_spans_without_imputing_missing_cost() {
        let model = compile(r#"(sla:monitor {span:"booking",window_seconds:60,latency_max:2,cost_max:0.1});"#).unwrap();
        let report = summarize(
            &resources(&model).monitors[0],
            &[
                json!({"id":"slow","metrics":{"start":1,"end":5}}),
                json!({"id":"fast","metrics":{"start":0,"end":1,"cost":0.02}}),
            ],
        );
        assert_eq!(report["breaches"], json!(["latency"]));
        assert_eq!(report["candidates"], json!(["slow"]));
        assert_eq!(report["measures"]["cost"]["mean"], 0.02);
        assert_eq!(report["incomplete"], true);
        assert!(compile(r#"(sla:monitor {span:"booking",window_seconds:0,quality_min:0.2});"#).is_err());
    }
}
