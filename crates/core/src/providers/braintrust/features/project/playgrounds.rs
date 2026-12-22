//! Project-scoped registration. Running a remote task is always separate.
use super::{Client, Item, client, matches_fields};
use crate::mocking::data::stable_uuid;
use serde_json::{Value, json};
use uuid::Uuid;

fn send(request: client::Request, context: &str) -> Result<Value, String> {
    client::checked(request.send().map_err(|e| e.to_string())?, context).map_err(|e| e.to_string())
}

fn project(client: &Client) -> Result<Value, String> {
    let id = client.config().project_id;
    let p = send(client.get(format!("/v1/project/{id}")), "read project")?;
    if p["id"] != id.to_string() || !p["name"].is_string() || !p["org_id"].is_string() {
        return Err("unexpected project identity".into());
    }
    Ok(p)
}

fn sources(p: &Value) -> Result<Vec<Value>, String> {
    match &p["settings"]["remote_eval_sources"] {
        Value::Null => Ok(vec![]),
        Value::Array(rows) => Ok(rows.clone()),
        _ => Err("invalid remote eval sources".into()),
    }
}

fn source_change(sources: &mut Vec<Value>, item: &Item) -> Result<&'static str, String> {
    let mut matching = sources
        .iter_mut()
        .filter(|s| s["name"] == item.name || s["url"] == item.body["url"]);
    let Some(row) = matching.next() else {
        sources.push(item.body.clone());
        return Ok("create");
    };
    if matching.next().is_some() || row["name"] != item.name || row["url"] != item.body["url"] {
        return Err(format!("conflicting remote source {:?}", item.name));
    }
    if matches_fields(row, &item.body) {
        return Ok("unchanged");
    }
    super::merge(row, &item.body);
    Ok("update")
}

fn rows(client: &Client, id: Uuid) -> Result<Vec<Value>, String> {
    let query = format!(
        "SELECT id, project_id, prompt_session_id, prompt_session_data, function_data, prompt_data FROM prompt_session('{id}') LIMIT 1000"
    );
    let data = send(
        client
            .post("/btql")
            .json(&json!({"query":query,"brainstore_realtime":true}))
            .retryable(),
        "read playground",
    )?;
    let rows = data["data"].as_array().ok_or("missing playground rows")?;
    if rows.len() >= 1000
        || rows
            .iter()
            .any(|r| r["project_id"] != client.config().project_id.to_string() || r["prompt_session_id"] != id.to_string())
    {
        return Err("incomplete playground snapshot or wrong project".into());
    }
    Ok(rows.clone())
}

fn desired(item: &Item, p: &Value, session: Uuid, dataset: Uuid) -> Vec<Value> {
    let mut result = vec![];
    let id = |kind: &str, key: &str| stable_uuid(&json!([session.to_string(), kind, key]).to_string()).to_string();
    let name = item.body["eval_name"].as_str().map(str::to_owned).unwrap_or_else(|| {
        format!(
            "{} [experiment_name={}]",
            p["name"].as_str().unwrap(),
            item.body["eval"].as_str().unwrap()
        )
    });
    for (index, task) in item.body["tasks"].as_array().unwrap().iter().enumerate() {
        let label = task["name"].as_str().unwrap();
        result.push(json!({"id":id("configuration",label),"prompt_session_id":session.to_string(),"project_id":p["id"],
            "function_data":{"type":"remote_eval","endpoint":item.body["endpoint"],"eval_name":name,"parameters":task["parameters"]},
            "prompt_data":{"options":{"position":format!("a{index:06}"),"name":label}}}));
    }
    result.push(json!({"id":id("settings",""),"project_id":p["id"],"prompt_session_id":session.to_string(),"prompt_session_data":{"dataset_id":dataset.to_string()}}));
    result
}

fn changes(remote: &[Value], wanted: &[Value], update: bool) -> Result<Vec<Value>, String> {
    let mut writes = vec![];
    for row in wanted {
        let old = remote.iter().find(|r| r["id"] == row["id"]);
        if old.is_some_and(|old| matches_fields(old, row)) {
            continue;
        }
        if old.is_some() && !update {
            return Err("playground differs, preview and allow updates explicitly".into());
        }
        if row["prompt_session_data"].is_object()
            && remote
                .iter()
                .any(|r| r["id"] != row["id"] && r["prompt_session_data"].is_object())
        {
            return Err("playground already has unmanaged settings".into());
        }
        let mut patch = row.clone();
        patch["_is_merge"] = json!(old.is_some());
        writes.push(patch);
    }
    Ok(writes)
}

pub(super) fn sync(
    items: &[&Item],
    client: &Client,
    dry: bool,
    update: bool,
    report: &mut impl FnMut(String),
) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    let p = project(client)?;
    let mut endpoints = sources(&p)?;
    let initial = endpoints.clone();
    for item in items.iter().filter(|item| item.kind == "remote_source") {
        let action = source_change(&mut endpoints, item)?;
        report(format!("remote_source {:?} {action}", item.name));
        if action == "update" && !dry && !update {
            return Err("source differs, use --update after preview".into());
        }
    }
    let mut sessions = vec![];
    for item in items.iter().filter(|item| item.kind == "playground") {
        if !endpoints
            .iter()
            .any(|row| row["url"] == item.body["endpoint"] && row["name"] == item.body["source"])
        {
            return Err("sync the referenced remote_source first".into());
        }
        let name = item.body["dataset"].as_str().unwrap();
        let found = client::get_objects(
            client,
            "/v1/dataset",
            &[
                ("project_id", p["id"].as_str().unwrap()),
                ("dataset_name", name),
                ("limit", "2"),
            ],
        )
        .map_err(|e| e.to_string())?;
        let dataset = client::single(found, "dataset", name)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("sync dataset {name:?} before playground"))?;
        if dataset["project_id"] != p["id"]
            || dataset["name"] != name
            || (item.body["external_id"].is_string() && dataset["id"] != item.body["external_id"])
        {
            return Err("wrong playground dataset".into());
        }
        let dataset = Uuid::parse_str(dataset["id"].as_str().ok_or("missing dataset id")?).map_err(|e| e.to_string())?;
        let session = item.body["session_id"]
            .as_str()
            .map(Uuid::parse_str)
            .transpose()
            .map_err(|e| e.to_string())?;
        if dry && session.is_none() {
            report(format!(
                "playground {:?} resolve by name, then compare {} tasks on dataset {name:?}",
                item.name,
                item.body["tasks"].as_array().unwrap().len()
            ));
            continue;
        }
        sessions.push((item, session, dataset));
    }
    if !dry && endpoints != initial {
        let fresh = project(client)?;
        if sources(&fresh)? != initial {
            return Err("remote sources changed during sync".into());
        }
        let mut settings = fresh["settings"].clone();
        settings["remote_eval_sources"] = json!(endpoints);
        send(
            client
                .patch(format!("/v1/project/{}", client.config().project_id))
                .json(&json!({"settings":settings})),
            "register remote sources",
        )?;
        if sources(&project(client)?)? != endpoints {
            return Err("remote source verification failed".into());
        }
    }
    for (item, session, dataset) in sessions {
        let id = if let Some(id) = session {
            id
        } else {
            let orgs = client::get_objects(client, "/v1/organization", &[]).map_err(|e| e.to_string())?;
            let org = orgs
                .iter()
                .find(|o| o["id"] == p["org_id"])
                .and_then(|o| o["name"].as_str())
                .ok_or("missing project organization")?;
            let result = send(
                client
                    .post(format!(
                        "{}/api/prompt_session/register",
                        client.config().app_url.trim_end_matches('/')
                    ))
                    .json(&json!({"org_name":org,"project_name":p["name"],"session_name":item.name})),
                "register playground",
            )?;
            if result["project_id"] != p["id"] || result["name"] != item.name {
                return Err("wrong playground identity".into());
            }
            Uuid::parse_str(result["id"].as_str().ok_or("missing session id")?).map_err(|e| e.to_string())?
        };
        let remote = rows(client, id)?;
        if session.is_some() && remote.is_empty() {
            return Err("cannot verify ownership of an empty external playground".into());
        }
        let wanted = desired(item, &p, id, dataset);
        let writes = changes(&remote, &wanted, dry || update)?;
        if !dry && !writes.is_empty() {
            send(
                client.post("/logs3").json(&json!({"api_version":2,"rows":writes})),
                "populate playground",
            )?;
            let mut visible = false;
            for delay in [0, 100, 300, 700, 1500] {
                std::thread::sleep(std::time::Duration::from_millis(delay));
                if changes(&rows(client, id)?, &wanted, true)?.is_empty() {
                    visible = true;
                    break;
                }
            }
            if !visible {
                return Err(format!("playground {id} did not confirm the requested tasks"));
            }
        }
        report(format!("playground {:?} {id} {} changed rows", item.name, writes.len()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::braintrust::mocking::{compile, resources};

    #[test]
    fn configurations_expand_experiments_and_playground_without_copying_results() {
        let source = r#"
(app:agent {input:"x",parameters:{policy:"plain"},choices:{policy:["plain","safe","fast"]},output:root.output});
(app)-|:control|->(root:task {input:app.input,output:app.parameters.policy});
(sample:case {input:"ticket"});
(tickets:dataset {cases:[(sample)]});
(quality:scorer {score:1});
(compare:eval {task:(app),dataset:(tickets),scorers:[(quality)]});
+(policy:vertex)-|:extends|->(configuration);
(original:policy {parameters:{policy:"plain"}});
(corrected:policy {parameters:{policy:"safe"}});
(trial:experiment {eval:(compare),configurations:/:all {select:c} (c:policy)/});
(server:remote_source {url:"http://localhost:8300"});
(comparison:playground {source:(server),eval:(compare),configurations:/:all {select:c} (c:policy)/});
"#;
        let family=source.replace("(tickets:dataset", "+(slice:vertex)-|:extends|->(dataset); (billing:slice {cases:[(sample)]}); (tickets:slice").replace("(trial:experiment {eval:(compare),","(base:experiment {eval:(compare),datasets:/:all {select:d} (d:slice)/}); (trial:experiment {eval:(compare),baseline:(base),datasets:/:all {select:d} (d:slice)/,");
        let expanded = compile(&family).unwrap();
        let runs = &resources(&expanded).experiments;
        assert_eq!(runs.len(), 6);
        assert!(runs.iter().any(|run| run.name == "trial_corrected_billing"
            && run.baseline.as_deref() == Some("base_billing")
            && run.dataset == "billing"));
        assert!(compile(&family.replace("baseline:(base)", "baseline:(trial)")).is_err());
        assert!(compile(&family.replace("(base:experiment {eval:", "(base:experiment {baseline:(base),eval:")).is_err());
        let session = Uuid::new_v4();
        let dataset = Uuid::new_v4();
        let project = json!({"name":"test","id":Uuid::new_v4().to_string()});
        let build = |source: &str| {
            let model = compile(source).unwrap();
            let resources = resources(&model);
            let item = resources.project.iter().find(|p| p.kind == "playground").unwrap();
            let rows = desired(item, &project, session, dataset);
            assert_eq!(rows.len(), resources.experiments.len() + 1);
            for (column, run) in rows.iter().zip(&resources.experiments) {
                assert_eq!(column["function_data"]["parameters"], run.parameters);
                assert_eq!(column["function_data"]["eval_name"], "test [experiment_name=compare]");
            }
            rows
        };
        let rows = build(source);
        let mut saved = rows.clone();
        saved[2]["prompt_session_data"]["generations"] = json!({"example":"kept"});
        assert!(changes(&saved, &rows, false).unwrap().is_empty());
        let more = build(&format!("{source}\n(fast:policy {{parameters:{{policy:\"fast\"}}}});"));
        assert_eq!(changes(&saved, &more, false).unwrap().len(), 1);
        let interrupted = changes(&saved[1..], &rows, false).unwrap();
        assert_eq!(interrupted.len(), 1);
        assert_eq!(interrupted[0]["id"], rows[0]["id"]);
        saved[0]["function_data"]["parameters"]["policy"] = json!("fast");
        assert!(changes(&saved, &rows, false).is_err());
        assert!(compile(&source.replace("policy:\"safe\"", "policy:\"invalid\"")).is_err());
    }
}
