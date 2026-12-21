//! Reconcile project review fields, searches, prompts and custom renderers.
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
        if item.kind == "review" {
            query.push(("project_score_name", item.name.as_str()));
        } else {
            query.push(("slug", item.body["slug"].as_str().unwrap()));
        }
    }
    let path = match item.kind {
        "review" => "/v1/project_score",
        "view" => "/v1/view",
        "custom_view" => "/v1/function",
        "prompt" => "/v1/prompt",
        _ => return Err("unknown project resource".into()),
    };
    let rows = client::get_objects(client, path, &query).map_err(|e| e.to_string())?;
    let Some(remote) = client::single(rows, item.kind, &item.name).map_err(|e| e.to_string())? else {
        return Ok(Plan {
            item,
            path: path.into(),
            body,
            action: "create",
        });
    };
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
    let plans = items
        .iter()
        .filter(|item| selectors.is_empty() || selectors.iter().any(|s| matches(item, s)))
        .map(|item| plan(item, client))
        .collect::<Result<Vec<_>, _>>()?;
    if !dry_run && !update && plans.iter().any(|p| p.action == "update") {
        return Err("existing resources differ, inspect --dry-run and select the resources to change with --update".into());
    }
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
    if rows.is_empty() {
        return Err("no feedback selected".into());
    }
    Ok(rows)
}

pub fn write_feedback(client: &Client, rows: &[Value]) -> Result<(), String> {
    let path = format!("/v1/project_logs/{}/feedback", client.config().project_id);
    let response = client
        .post(path)
        .json(&json!({"feedback":rows}))
        .send()
        .map_err(|e| e.to_string())?;
    client::checked(response, "write feedback").map_err(|e| e.to_string())?;
    Ok(())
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
        let (client, requests) = serve(vec![Reply::json(json!({"status":"success"}))]);
        write_feedback(&client, &rows).unwrap();
        let request = requests.recv().unwrap();
        assert!(request.starts_with("POST /v1/project_logs/00000000-0000-0000-0000-000000000000/feedback "));
        assert!(request.contains("observed"));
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
}
