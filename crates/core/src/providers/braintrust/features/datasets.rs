//! Reconciles datasets, their cases and the traces a case is captured from.
use crate::mocking::data::Format as _;
use crate::mocking::data::{self, EventBatch};
use crate::mocking::{self, CaseSource, Model};
use crate::providers::braintrust::Dataset;
use crate::providers::braintrust::config::Config as Braintrust;
use crate::providers::braintrust::mocking::data as braintrust_data;
use crate::selection::filter::WriteFilter;
use crate::{
    providers::braintrust::client::{self, Client, attachments::Comparison, writer},
    providers::braintrust::state::{ResourceKind, SyncState, TrackedResource},
    selection,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt,
    path::Path,
    time::{Duration, SystemTime},
};

/// A dataset change reported during reconciliation.
#[derive(Debug)]
pub enum Progress {
    External {
        name: String,
    },
    Created {
        name: String,
        dry_run: bool,
    },
    DescriptionUpdated {
        name: String,
        dry_run: bool,
    },
    SourceWritten {
        name: String,
        dry_run: bool,
    },
    CasePlanned {
        dataset: String,
        name: String,
        action: CaseAction,
    },
    CaseSynced {
        dataset: String,
        id: String,
    },
    CaseDeleted {
        dataset: String,
        id: String,
        dry_run: bool,
    },
    State(crate::providers::braintrust::state::Progress),
}

/// The planned change to a dataset case.
#[derive(Debug, PartialEq, Eq)]
pub enum CaseAction {
    Unchanged,
    Create,
    Update,
}

/// A compiled model and local state context for dataset reconciliation.
///
/// `path` identifies the source whose ownership is tracked under `root`.
/// The source and root must exist. `dry_run` permits remote reads but prevents
/// remote changes and saved-state writes.
pub struct Request<'a> {
    pub model: &'a Model,
    pub path: &'a Path,
    pub root: &'a Path,
    pub selectors: &'a [selection::ResourceSelector],
    pub dry_run: bool,
    pub now: SystemTime,
}
/// Reconciles selected datasets and their source traces with Braintrust.
///
/// The model must retain its compiler-established references. This operation
/// owns state locking and recovery, reports changes through `report`, and may
/// read attachment files and write remote resources outside a dry run. Errors
/// preserve their causes, but earlier remote changes may already have succeeded.
pub fn sync(request: Request<'_>, client: &Client, report: &mut dyn FnMut(Progress)) -> Result<(), Error> {
    let Request {
        model,
        path,
        root,
        selectors,
        dry_run,
        now,
    } = request;
    let mut state = SyncState::load(root, path, &client.config().project_id.to_string(), dry_run).map_err(Error::from)?;
    let (mut datasets, selected) = state.datasets(model, selectors).map_err(|error| match error {
        crate::providers::braintrust::state::Error::Selection(message) => Error::Selection(message),
        other_error => Error::State(other_error),
    })?;
    let removals = state.removals(model, &ResourceKind::Dataset, &selected, selectors.is_empty());
    if datasets.is_empty() && removals.is_empty() {
        return Err(invalid("the shape declares no dataset"));
    }
    for dataset in &datasets {
        if let Some(id) = &dataset.external_id {
            let row = client::checked(client.get(format!("/v1/dataset/{id}")).send()?, "resolve external dataset")
                .map_err(Error::from)?;
            if row["project_id"] != client.config().project_id.to_string() || row["name"] != dataset.name || row["id"] != *id {
                return Err(invalid("external dataset identity does not match this project"));
            }
            report(Progress::External {
                name: dataset.name.clone(),
            });
        }
    }
    datasets.retain(|d| d.external_id.is_none());
    // prepare every local case before accessing remote state
    let mut prepared = datasets
        .iter()
        .map(|dataset| prepare(dataset, model, client.config(), path, now))
        .collect::<Result<Vec<_>, _>>()?;
    for (dataset, plans) in datasets.iter().zip(&mut prepared) {
        if let Some(review) = &dataset.approval {
            let ids = plans
                .iter()
                .map(|case| {
                    case.row["origin"]["id"]
                        .as_str()
                        .ok_or_else(|| invalid("approval requires a project log origin on every case"))
                })
                .collect::<Result<_, _>>()?;
            let observed = super::project::observations(client, &ids).map_err(invalid)?;
            plans.retain(|case| observed[case.row["origin"]["id"].as_str().unwrap()]["scores"][review].as_f64() == Some(1.));
            for case in plans.iter_mut() {
                let source = &observed[case.row["origin"]["id"].as_str().unwrap()];
                if source["expected"].is_null() || source["input"] != case.row["input"] {
                    return Err(invalid(format!(
                        "case {:?} needs matching input and an approved correction",
                        case.name
                    )));
                }
                case.row["expected"] = source["expected"].clone();
                if !case.row["metadata"]["bts_review"].is_null() {
                    return Err(invalid("metadata.bts_review is reserved"));
                }
                case.row["metadata"]["bts_review"] = json!({"field":review,"score":1,"observed":source["output"],"root_span_id":source["root_span_id"],"span_id":source["span_id"]});
            }
            if plans.is_empty() {
                return Err(invalid(format!(
                    "no approved rows for {:?}, leaving dataset unchanged",
                    dataset.name
                )));
            }
        }
    }
    let mut comparison = Comparison::default();
    for (dataset, plans) in datasets.iter().zip(&mut prepared) {
        reconcile(dataset, plans, client, &mut comparison, dry_run, Some(&mut state), report)?;
    }
    for resource in &removals {
        state
            .delete(client, resource, dry_run, &mut |event| report(Progress::State(event)))
            .map_err(Error::from)?;
    }
    if !dry_run {
        state
            .removed(&removals, model, &ResourceKind::Dataset, &selected)
            .map_err(Error::from)?;
    }
    Ok(())
}
struct Source {
    name: String,
    batch: EventBatch,
    events: Vec<Value>,
    changed: bool,
    stale: Vec<Value>,
    repairs: Vec<Value>,
}
struct Case {
    name: String,
    row: Value,
    data: EventBatch,
    sources: Vec<Source>,
    span_path: Option<Vec<(String, String)>>,
    default_expected: bool,
}
/// The id of the row a case syncs to in a project.
pub(super) fn row_id(project_id: &str, dataset: &str, case: &str) -> String {
    data::stable_uuid(&format!("bts/dataset/{project_id}/{dataset}/{case}/row")).to_string()
}
/// The project a preview makes its row ids for.
pub(super) const PREVIEW_PROJECT: &str = "preview";
fn seed(key: &str) -> u64 {
    u64::from_le_bytes(data::stable_uuid(key).as_bytes()[..8].try_into().unwrap())
}
fn prepare(dataset: &Dataset, model: &Model, config: &Braintrust, path: &Path, now: SystemTime) -> Result<Vec<Case>, Error> {
    let cases = prepare_for_project(dataset, model, &config.project_id.to_string(), path, now)?;
    if dataset.has_flows() && cases.is_empty() {
        return Err(invalid(format!(
            "dataset {:?} produced no rows, refusing to clear it from an empty flow",
            dataset.name
        )));
    }
    Ok(cases)
}
fn prepare_for_project(
    dataset: &Dataset,
    model: &Model,
    project_id: &str,
    path: &Path,
    now: SystemTime,
) -> Result<Vec<Case>, Error> {
    dataset
        .materialize(model)
        .map_err(invalid)?
        .iter()
        .map(|case| {
            let row_id = row_id(project_id, &dataset.name, &case.name);
            // a case is drawn by its name, so its row reads the same in every project and in a preview
            let case_key = format!("bts/dataset/{}/{}", dataset.name, case.name);
            let mut data = data::case_data(model, case, seed(&case_key)).map_err(Error::from)?;
            data.resolve_attachment_paths(path).map_err(Error::from)?;
            let mut row =
                serde_json::to_value(braintrust_data::Format.encode(&data).map_err(Error::Format)?)?["events"][0]["input"]
                    .clone();
            if let Some(origin) = row.get("origin") {
                let id = origin
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| invalid(format!("case {:?} needs a project log row id", case.name)))?;
                row["origin"] = json!({"object_type":"project_logs","object_id":project_id,"id":id});
            }
            row["id"] = json!(row_id);
            if row.get("metadata").is_some_and(|value| !value.is_object()) {
                return Err(invalid(format!("case {:?}: metadata must evaluate to an object", case.name)));
            }
            if row
                .get("tags")
                .is_some_and(|value| value.as_array().is_none_or(|tags| tags.iter().any(|tag| !tag.is_string())))
            {
                return Err(invalid(format!(
                    "case {:?}: tags must evaluate to an array of strings",
                    case.name
                )));
            }
            let steps = match &case.source {
                CaseSource::Inline | CaseSource::Captured(..) => Vec::new(),
                CaseSource::Trace(step) | CaseSource::Span(step) => vec![*step],
                CaseSource::Group(steps) => steps.clone(),
            };
            let graph = &model.walked.graph;
            let mut sources = Vec::new();
            for (index, step) in steps.iter().enumerate() {
                let (agent, _) = located(model, *step).ok_or_else(|| invalid("source trace not found"))?;
                let trace = mocking::data::span_name(graph, agent.entry)
                    .ok()
                    .ok_or_else(|| invalid("source trace not found"))?;
                let (source_key, source_seed) = if matches!(case.source, CaseSource::Group(_)) {
                    (format!("{row_id}/group/{index}"), seed(&format!("{case_key}/group/{index}")))
                } else {
                    (row_id.clone(), seed(&case_key))
                };
                let filter: WriteFilter = format!("part.kind != \"entry\" || part.name == {}", serde_json::to_string(&trace)?)
                    .parse()
                    .map_err(Error::from)?;
                let mut batch = data::generate_filtered(
                    model.clone(),
                    1,
                    Duration::from_secs(3600),
                    data::Distribution::Even,
                    now,
                    source_seed,
                    &filter,
                )
                .map_err(Error::from)?;
                let key = format!("bts/dataset/{project_id}/{source_key}");
                batch.assign_stable_ids(&key);
                batch.resolve_attachment_paths(path).map_err(Error::from)?;
                let events = serde_json::to_value(braintrust_data::Format.encode(&batch).map_err(Error::Format)?)?["events"]
                    .as_array()
                    .cloned()
                    .ok_or_else(|| invalid("generated payload has no events"))?;
                sources.push(Source {
                    name: trace,
                    batch,
                    events,
                    changed: false,
                    stale: Vec::new(),
                    repairs: Vec::new(),
                });
            }
            let span_path = if let CaseSource::Span(step) = case.source {
                Some(span_path(model, step)?)
            } else {
                None
            };
            Ok(Case {
                name: case.name.clone(),
                row,
                data,
                sources,
                span_path,
                default_expected: !(graph.vertices[case.vertex.0].fields.iter())
                    .any(|field| graph.bindings[field.0].path == ["expected"]),
            })
        })
        .collect()
}
// the agent whose plan arrives at a step, and the spans the step runs inside below the entry
fn located(model: &Model, step: bts_lang::VertexId) -> Option<(&mocking::WalkedAgent, Vec<bts_lang::VertexId>)> {
    let graph = &model.walked.graph;
    (model.walked.agents.iter()).find_map(|agent| {
        if agent.entry == step {
            return Some((agent, Vec::new()));
        }
        crate::providers::agent::lowering::fixed(graph, &agent.plan, step).map(|path| (agent, path))
    })
}

// the kind and name of each span from below the entry down to a source span
fn span_path(model: &Model, step: bts_lang::VertexId) -> Result<Vec<(String, String)>, Error> {
    let graph = &model.walked.graph;
    let (_, path) = located(model, step).ok_or_else(|| invalid("span source requires a static span path"))?;
    (path.into_iter())
        .map(|vertex| {
            let kind = crate::providers::braintrust::mocking::data::span_type(
                mocking::data::span_kind(graph, vertex).unwrap_or(mocking::data::EventKind::Task),
            );
            let name = mocking::data::span_name(graph, vertex)
                .ok()
                .ok_or_else(|| invalid("span source requires a static span path"))?;
            Ok((kind.to_owned(), name))
        })
        .collect()
}
fn reconcile(
    dataset: &Dataset,
    plans: &mut [Case],
    client: &Client,
    comparison: &mut Comparison,
    dry_run: bool,
    mut state: Option<&mut SyncState>,
    report: &mut dyn FnMut(Progress),
) -> Result<(), Error> {
    for case in plans.iter() {
        writer::validate_attachments(client, &case.data.attachments).map_err(Error::from)?;
        for source in &case.sources {
            writer::validate_attachments(client, &source.batch.attachments).map_err(Error::from)?;
        }
    }
    let project_id = client.config().project_id.to_string();
    let objects = client::checked(
        client
            .get("/v1/dataset")
            .query(&[
                ("project_id", project_id.as_str()),
                ("dataset_name", dataset.name.as_str()),
                ("limit", "2"),
            ])
            .send()?,
        "list datasets",
    )
    .map_err(Error::from)?;
    let objects = objects["objects"]
        .as_array()
        .ok_or_else(|| invalid("dataset list returned no objects"))?;
    if objects.len() > 1 {
        return Err(invalid(format!("multiple datasets named {:?}", dataset.name)));
    }
    let remote = objects.first();
    if remote.is_some_and(|remote| remote["project_id"] != project_id || remote["name"] != dataset.name) {
        return Err(invalid("dataset lookup returned a different dataset or project"));
    }
    let mut dataset_id = remote
        .map(|remote| {
            remote["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| invalid("dataset has no id"))
        })
        .transpose()?;
    if let Some(state) = state.as_deref_mut() {
        state
            .stage(TrackedResource {
                kind: ResourceKind::Dataset,
                name: dataset.name.clone(),
                slug: None,
                id: dataset_id.clone(),
                dependencies: Vec::new(),
                pending: None,
            })
            .map_err(Error::from)?;
        if !dry_run {
            state.save().map_err(Error::from)?;
        }
    }
    let rows = match &dataset_id {
        Some(id) => fetch_rows(client, id)?,
        None => HashMap::new(),
    };
    let roots: Vec<String> = plans
        .iter()
        .flat_map(|case| &case.sources)
        .map(|source| root(&source.events).map(str::to_owned))
        .collect::<Result<HashSet<_>, _>>()?
        .into_iter()
        .collect();
    let traces = fetch_traces(client, &roots)?;
    for case in plans.iter_mut() {
        for source in &mut case.sources {
            let remote = traces.get(root(&source.events)?).map(Vec::as_slice).unwrap_or(&[]);
            let by_id: HashMap<&str, &Value> = remote
                .iter()
                .filter_map(|event| event["id"].as_str().map(|id| (id, event)))
                .collect();
            let mut replacements = HashMap::new();
            for event in &mut source.events {
                let current = by_id.get(event["id"].as_str().unwrap()).copied().unwrap_or(&Value::Null);
                replacements.extend(
                    comparison
                        .reconcile(client, event, current, &source.batch.attachments)
                        .map_err(Error::from)?,
                );
            }
            source.batch.reuse_attachments(&replacements);
            source.stale = stale(&source.events, remote)?;
            source.repairs = reparent(&source.events, remote, &source.stale)?;
            source.changed = !source.stale.is_empty() || !source.repairs.is_empty();
            for event in &mut source.events {
                let current = by_id.get(event["id"].as_str().unwrap()).copied().unwrap_or(&Value::Null);
                let (changed, patch) = update(event, current)?;
                source.changed |= changed;
                *event = patch;
            }
        }
        finish_row(case, client.config())?;
        let current = rows.get(case.row["id"].as_str().unwrap()).unwrap_or(&Value::Null);
        let keys = comparison
            .reconcile(client, &mut case.row, current, &case.data.attachments)
            .map_err(Error::from)?;
        case.data.reuse_attachments(&keys);
    }
    let desired_ids: HashSet<&str> = plans.iter().map(|case| case.row["id"].as_str().unwrap()).collect();
    let stale: Vec<Value> = rows
        .keys()
        // A guarded flow observes a subset. Absence is not evidence for deletion.
        .filter(|id| !dataset.has_flows() && dataset.approval.is_none() && !desired_ids.contains(id.as_str()))
        .map(|id| json!({"id":id, "_object_delete":true}))
        .collect();
    let description_changed =
        remote.is_some_and(|remote| remote.get("description").unwrap_or(&Value::Null) != &json!(dataset.description));
    if dry_run {
        if remote.is_none() {
            report(Progress::Created {
                name: dataset.name.clone(),
                dry_run: true,
            });
        } else if description_changed {
            report(Progress::DescriptionUpdated {
                name: dataset.name.clone(),
                dry_run: true,
            });
        }
        for case in plans.iter() {
            for source in &case.sources {
                if source.changed {
                    report(Progress::SourceWritten {
                        name: source.name.clone(),
                        dry_run: true,
                    });
                }
            }
            let current = rows.get(case.row["id"].as_str().unwrap());
            report(Progress::CasePlanned {
                dataset: dataset.name.clone(),
                name: case.name.clone(),
                action: if current.is_some_and(|row| row_equal(row, &case.row)) {
                    CaseAction::Unchanged
                } else if current.is_some() {
                    CaseAction::Update
                } else {
                    CaseAction::Create
                },
            });
        }
        for event in &stale {
            report(Progress::CaseDeleted {
                dataset: dataset.name.clone(),
                id: event["id"].as_str().unwrap().to_owned(),
                dry_run: true,
            });
        }
        return Ok(());
    }
    if dataset_id.is_none() {
        let created = client::checked(
            client
                .post("/v1/dataset")
                .json(&json!({"project_id":project_id,"name":dataset.name,"description":dataset.description}))
                .send()?,
            "create dataset",
        )
        .map_err(Error::from)?;
        dataset_id = Some(
            created["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| invalid("created dataset has no id"))?
                .to_owned(),
        );
        report(Progress::Created {
            name: dataset.name.clone(),
            dry_run: false,
        });
        if let Some(state) = state {
            state
                .complete(
                    &ResourceKind::Dataset,
                    &dataset.name,
                    dataset_id.as_deref().expect("created dataset id"),
                )
                .map_err(Error::from)?;
        }
    } else if description_changed {
        client::checked(
            client
                .patch(format!("/v1/dataset/{}", dataset_id.as_deref().unwrap()))
                .json(&json!({"description":dataset.description}))
                .retryable()
                .send()?,
            "update description",
        )
        .map_err(Error::from)?;
        report(Progress::DescriptionUpdated {
            name: dataset.name.clone(),
            dry_run: false,
        });
    }
    let logs_url = format!(
        "{}/v1/project_logs/{}/insert",
        client.config().api_url.trim_end_matches('/'),
        project_id
    );
    let mut writes = Vec::new();
    for case in plans.iter() {
        for source in &case.sources {
            if source.changed {
                writer::upload(client, &source.batch.attachments).map_err(Error::from)?;
                writer::insert_events(client, &logs_url, &source.events).map_err(Error::from)?;
                if !source.repairs.is_empty() {
                    writer::insert_events(client, &logs_url, &source.repairs).map_err(Error::from)?;
                }
                if !source.stale.is_empty() {
                    writer::insert_events(client, &logs_url, &source.stale).map_err(Error::from)?;
                }
                report(Progress::SourceWritten {
                    name: source.name.clone(),
                    dry_run: false,
                });
            }
        }
        let current = rows.get(case.row["id"].as_str().unwrap());
        if current.is_some_and(|row| row_equal(row, &case.row)) {
            report(Progress::CasePlanned {
                dataset: dataset.name.clone(),
                name: case.name.clone(),
                action: CaseAction::Unchanged,
            });
        } else {
            writer::upload(client, &case.data.attachments).map_err(Error::from)?;
            let mut row = case.row.clone();
            row["_is_merge"] = json!(false);
            writes.push(row);
        }
    }
    let dataset_url = format!(
        "{}/v1/dataset/{}/insert",
        client.config().api_url.trim_end_matches('/'),
        dataset_id.as_deref().unwrap()
    );
    writer::insert_events(client, &dataset_url, &writes).map_err(Error::from)?;
    if (dataset.has_flows() || dataset.approval.is_some()) && !writes.is_empty() {
        let mut confirmed = false;
        for delay in [0, 100, 300, 700, 1500, 3000, 5000] {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            let visible = fetch_rows(client, dataset_id.as_deref().unwrap())?;
            if writes.iter().all(|row| {
                visible
                    .get(row["id"].as_str().unwrap())
                    .is_some_and(|current| row_equal(current, row))
            }) {
                confirmed = true;
                break;
            }
        }
        if !confirmed {
            return Err(invalid(format!(
                "dataset {:?} did not confirm all rows, inspect --dry-run before retrying",
                dataset.name
            )));
        }
    }
    for row in &writes {
        report(Progress::CaseSynced {
            dataset: dataset.name.clone(),
            id: row["id"].as_str().unwrap().to_owned(),
        });
    }
    // deletion is last: no failed comparison or partial upsert can prune cases
    writer::insert_events(client, &dataset_url, &stale).map_err(Error::from)?;
    for event in &stale {
        report(Progress::CaseDeleted {
            dataset: dataset.name.clone(),
            id: event["id"].as_str().unwrap().to_owned(),
            dry_run: false,
        });
    }
    Ok(())
}
fn finish_row(case: &mut Case, config: &Braintrust) -> Result<(), Error> {
    finish_row_for_project(case, &config.project_id.to_string())
}
fn finish_row_for_project(case: &mut Case, project_id: &str) -> Result<(), Error> {
    if let Some(path) = &case.span_path {
        let selected = select_span(&case.sources[0].events, path);
        if selected.len() != 1 {
            return Err(invalid(format!(
                "case {:?} selects {} generated spans",
                case.name,
                selected.len()
            )));
        }
        case.row["input"] = selected[0].get("input").cloned().unwrap_or(Value::Null);
        if case.default_expected
            && let Some(output) = selected[0].get("output")
        {
            case.row["expected"] = output.clone();
        }
        case.row["origin"] = json!({"object_type":"project_logs","object_id":project_id,"id":selected[0]["id"]});
    } else if !case.sources.is_empty() {
        let refs = case.sources.iter().map(|source| Ok(json!({"trace_ref":{"object_type":"project_logs","object_id":project_id,"root_span_id":root(&source.events)?}}))).collect::<Result<Vec<_>, Error>>()?;
        case.row["input"] = if refs.len() == 1 {
            refs.into_iter().next().unwrap()
        } else {
            json!(refs)
        };
    }
    Ok(())
}
fn select_span<'a>(events: &'a [Value], path: &[(String, String)]) -> Vec<&'a Value> {
    let Some(root) = events.first() else { return Vec::new() };
    let mut parents = vec![root];
    for (kind, name) in path {
        parents = events
            .iter()
            .filter(|event| {
                event["span_attributes"]["type"] == *kind
                    && event["span_attributes"]["name"] == *name
                    && parents.iter().any(|parent| {
                        event["span_parents"]
                            .as_array()
                            .is_some_and(|ids| ids.contains(&parent["span_id"]))
                    })
            })
            .collect();
    }
    parents
}
fn root(events: &[Value]) -> Result<&str, Error> {
    events
        .first()
        .and_then(|event| event["root_span_id"].as_str())
        .ok_or_else(|| invalid("generated trace has no root_span_id"))
}
fn fetch_traces(client: &Client, roots: &[String]) -> Result<HashMap<String, Vec<Value>>, Error> {
    let mut traces: HashMap<String, Vec<Value>> = HashMap::new();
    for chunk in roots.chunks(64) {
        let ids = chunk
            .iter()
            .map(|id| format!("'{}'", id.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(",");
        let query = format!(
            "SELECT id, span_id, root_span_id, span_parents, span_attributes, input, output, expected, error, metadata, tags, metrics, scores FROM project_logs('{}') WHERE root_span_id IN ({ids}) LIMIT 1000",
            client.config().project_id
        );
        let mut cursor = None;
        let mut seen = HashSet::new();
        loop {
            let sql = cursor.as_ref().map_or_else(
                || query.clone(),
                |cursor: &String| format!("{query} OFFSET '{}'", cursor.replace('\'', "''")),
            );
            let response = client
                .post("/btql")
                .json(&json!({"query":sql,"brainstore_realtime":true}))
                .retryable()
                .send()?;
            let header = response
                .headers()
                .get("x-bt-cursor")
                .or_else(|| response.headers().get("x-amz-meta-bt_cursor"))
                .and_then(|value| value.to_str().ok())
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            let page = client::checked(response, "fetch source traces").map_err(Error::from)?;
            for event in page["data"]
                .as_array()
                .ok_or_else(|| invalid("trace query returned no data"))?
            {
                let root = event["root_span_id"]
                    .as_str()
                    .ok_or_else(|| invalid("remote span has no root_span_id"))?;
                traces.entry(root.to_owned()).or_default().push(event.clone());
            }
            cursor = header.or_else(|| page["cursor"].as_str().filter(|value| !value.is_empty()).map(str::to_owned));
            let Some(token) = &cursor else { break };
            if !seen.insert(token.clone()) {
                return Err(invalid("trace query repeated its pagination cursor"));
            }
        }
    }
    Ok(traces)
}
fn row_equal(current: &Value, desired: &Value) -> bool {
    ["input", "expected", "metadata", "tags", "origin"]
        .iter()
        .all(|key| current.get(*key).unwrap_or(&Value::Null) == desired.get(*key).unwrap_or(&Value::Null))
}
/// Reads a dataset snapshot and returns its rows keyed by row ID.
pub fn fetch_rows(client: &Client, id: &str) -> Result<HashMap<String, Value>, Error> {
    fetch_snapshot(client, id).map(|(_, rows)| rows)
}
/// Reads paginated dataset rows, pinning subsequent requests to the discovered version.
pub fn fetch_snapshot(client: &Client, id: &str) -> Result<(Option<String>, HashMap<String, Value>), Error> {
    fetch_version(client, id, None)
}
pub(super) fn fetch_version(
    client: &Client,
    id: &str,
    mut version: Option<String>,
) -> Result<(Option<String>, HashMap<String, Value>), Error> {
    let mut rows = HashMap::new();
    let mut cursor: Option<String> = None;
    let mut seen = HashSet::new();
    loop {
        let mut query = vec![("limit", "1000")];
        if let Some(cursor) = &cursor {
            query.push(("cursor", cursor));
        }
        if let Some(version) = &version {
            query.push(("version", version));
        }
        let page = client::checked(
            client.get(format!("/v1/dataset/{id}/fetch")).query(&query).send()?,
            "fetch dataset rows",
        )
        .map_err(Error::from)?;
        let events = page["events"]
            .as_array()
            .ok_or_else(|| invalid("dataset fetch returned no events"))?;
        if version.is_none() {
            version = events
                .iter()
                .filter_map(|event| event["_xact_id"].as_str())
                .max_by(|left, right| left.len().cmp(&right.len()).then_with(|| left.cmp(right)))
                .map(str::to_owned);
        }
        for row in events {
            let id = row["id"].as_str().ok_or_else(|| invalid("dataset row has no id"))?;
            // fetch walks newest to oldest, including earlier versions of rows
            rows.entry(id.to_owned()).or_insert_with(|| row.clone());
        }
        cursor = page["cursor"].as_str().filter(|value| !value.is_empty()).map(str::to_owned);
        let Some(token) = &cursor else { break };
        if !seen.insert(token.clone()) {
            return Err(invalid("dataset fetch repeated its pagination cursor"));
        }
    }
    Ok((version, rows))
}

/// Generates local dataset rows without reading remote state or uploading attachments.
///
/// `dataset` must belong to the compiled `model`. Relative attachment paths are
/// resolved against `path`, and source traces use the supplied clock value.
pub fn preview_rows(dataset: &Dataset, model: &Model, path: &Path, now: SystemTime) -> Result<Vec<Value>, Error> {
    if dataset.external_id.is_some() {
        return Err(invalid("external datasets have no local rows"));
    }
    if dataset.approval.is_some() {
        return Err(invalid(
            "approval requires remote review, use sync datasets --dry-run without --local",
        ));
    }
    let mut cases = prepare_for_project(dataset, model, PREVIEW_PROJECT, path, now)?;
    for case in &mut cases {
        finish_row_for_project(case, PREVIEW_PROJECT)?;
    }
    Ok(cases.into_iter().map(|case| case.row).collect())
}

// only authored origins can identify existing rows for feedback
pub(super) fn correction_rows(dataset: &Dataset, model: &Model, path: &Path) -> Result<Vec<Value>, Error> {
    if dataset.external_id.is_some() {
        return Err(invalid("external datasets have no local rows"));
    }
    if dataset.approval.is_some() {
        return Err(invalid("a reviewed dataset cannot supply synthetic feedback"));
    }
    let cases = prepare_for_project(dataset, model, PREVIEW_PROJECT, path, SystemTime::now())?;
    if cases
        .iter()
        .any(|case| !case.sources.is_empty() || !case.data.attachments.is_empty())
    {
        return Err(invalid("feedback requires explicit log origins and inline values"));
    }
    Ok(cases.into_iter().map(|c| c.row).collect())
}

fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidData(message.into())
}
#[derive(Debug)]
pub enum Error {
    Ownership(serde_json::Error),
    Attachment(client::attachments::Error),
    State(crate::providers::braintrust::state::Error),
    Generate(data::Error),
    Format(braintrust_data::Error),
    Io(std::io::Error),
    Response(client::ApiError),
    Write(writer::Error),
    Filter(crate::selection::filter::ParseError),

    Selection(crate::selection::Error),
    Http(client::Error),
    Json(serde_json::Error),
    InvalidData(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ownership(source) => write!(f, "source ownership: {source}"),
            Self::Attachment(source) => source.fmt(f),
            Self::State(source) => source.fmt(f),
            Self::Generate(source) => source.fmt(f),
            Self::Format(source) => source.fmt(f),
            Self::Io(source) => source.fmt(f),
            Self::Response(source) => source.fmt(f),
            Self::Write(source) => source.fmt(f),
            Self::Filter(source) => source.fmt(f),

            Self::Http(error) => error.fmt(f),
            Self::Json(error) => error.fmt(f),
            Self::Selection(source) => source.fmt(f),
            Self::InvalidData(error) => f.write_str(error),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::State(source) => Some(source),
            Self::Ownership(source) => Some(source),
            Self::Attachment(source) => Some(source),
            Self::Selection(source) => Some(source),
            Self::Generate(source) => Some(source),
            Self::Format(source) => Some(source),
            Self::Io(source) => Some(source),
            Self::Response(source) => Some(source),
            Self::Write(source) => Some(source),
            Self::Filter(source) => Some(source),
            Self::Http(source) => Some(source),
            Self::Json(source) => Some(source),
            _ => None,
        }
    }
}
impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error.into())
    }
}
impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<client::Error> for Error {
    fn from(error: client::Error) -> Self {
        Self::Http(error.without_url())
    }
}

const OWNER: &str = "_bts_dataset_source";

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Ownership {
    version: u8,
    root_span_id: String,
    fields: BTreeSet<Vec<String>>,
    tags: BTreeSet<String>,
}

fn ownership(event: &Value) -> Result<Option<Ownership>, Error> {
    let Some(value) = event["metadata"].get(OWNER) else {
        return Ok(None);
    };
    let owner: Ownership = serde_json::from_value(value.clone()).map_err(Error::Ownership)?;
    if owner.version != 1
        || event["root_span_id"] != owner.root_span_id
        || owner.fields.iter().any(|path| {
            path.is_empty()
                || !matches!(
                    path[0].as_str(),
                    "span_id"
                        | "root_span_id"
                        | "span_parents"
                        | "input"
                        | "output"
                        | "expected"
                        | "error"
                        | "metadata"
                        | "metrics"
                        | "scores"
                        | "span_attributes"
                )
                || (matches!(path[0].as_str(), "metadata" | "metrics" | "scores" | "span_attributes") && path.len() < 2)
                || (path[0] == "metadata" && path[1] == OWNER)
        })
    {
        return Err("source ownership does not match its span".into());
    }
    Ok(Some(owner))
}

fn fields(value: &Value, path: Vec<String>, paths: &mut BTreeSet<Vec<String>>) {
    if let Some(object) = value.as_object() {
        for (key, value) in object {
            let mut path = path.clone();
            path.push(key.clone());
            fields(value, path, paths);
        }
    } else {
        paths.insert(path);
    }
}

fn read<'a>(event: &'a Value, path: &[String]) -> &'a Value {
    path.iter().fold(event, |value, key| &value[key])
}

fn set(event: &mut Value, path: &[String], value: Value) {
    let mut at = event;
    for key in &path[..path.len() - 1] {
        if !at.is_object() {
            *at = json!({});
        }
        at = &mut at[key];
    }
    if !at.is_object() {
        *at = json!({});
    }
    at[&path[path.len() - 1]] = value;
}

// own the module's fields; leave server additions out of the update entirely
fn update(local: &Value, remote: &Value) -> Result<(bool, Value), Error> {
    if local["metadata"].get(OWNER).is_some() {
        return Err(invalid(format!("metadata.{OWNER} is reserved for dataset source ownership")));
    }
    let mut paths = BTreeSet::new();
    for key in [
        "span_id",
        "root_span_id",
        "span_parents",
        "input",
        "output",
        "expected",
        "error",
    ] {
        if local.get(key).is_some() {
            paths.insert(vec![key.to_owned()]);
        }
    }
    for key in ["metadata", "metrics", "scores", "span_attributes"] {
        if let Some(object) = local[key].as_object() {
            for (name, value) in object {
                if key == "metrics" && matches!(name.as_str(), "start" | "end" | "duration") {
                    continue;
                }
                fields(value, vec![key.to_owned(), name.clone()], &mut paths);
            }
        }
    }
    let tags: BTreeSet<String> = local["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tag| tag.as_str().map(str::to_owned))
        .collect();
    let desired = Ownership {
        version: 1,
        root_span_id: local["root_span_id"].as_str().ok_or("source has no root_span_id")?.to_owned(),
        fields: paths,
        tags,
    };
    let previous = ownership(remote)?;
    let mut changed = previous.as_ref() != Some(&desired);
    let mut patch = local.clone();
    let mut merge_paths = desired.fields.clone();
    for path in &desired.fields {
        let left = read(local, path);
        let right = read(remote, path);
        let empty_parents = path == &["span_parents"] && left.as_array().is_some_and(Vec::is_empty) && right.is_null();
        changed |= !empty_parents && left != right;
    }
    let mut deleted_tags = BTreeSet::new();
    if let Some(previous) = previous {
        for path in previous.fields.difference(&desired.fields) {
            // a new ancestor replaces this field; a new descendant is written
            // below after clearing the old value
            changed |= !read(remote, path).is_null();
            set(&mut patch, path, Value::Null);
            merge_paths.insert(path.clone());
        }
        deleted_tags = previous.tags.difference(&desired.tags).cloned().collect();
    }
    for path in &desired.fields {
        set(&mut patch, path, read(local, path).clone());
    }
    let remote_tags: BTreeSet<String> = remote["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tag| tag.as_str().map(str::to_owned))
        .collect();
    changed |= !desired.tags.is_subset(&remote_tags) || !deleted_tags.is_disjoint(&remote_tags);
    if !deleted_tags.is_empty() {
        patch["_array_delete"] = json!([{"path":["tags"],"delete":deleted_tags}]);
    }
    if !remote.is_null() {
        patch.as_object_mut().unwrap().remove("created");
        if let Some(metrics) = patch["metrics"].as_object_mut() {
            for key in ["start", "end", "duration"] {
                metrics.remove(key);
            }
        }
    }
    set(&mut patch, &["metadata".to_owned(), OWNER.to_owned()], json!(desired));
    merge_paths.insert(vec!["metadata".to_owned(), OWNER.to_owned()]);
    patch["_is_merge"] = json!(true);
    patch["_merge_paths"] = json!(merge_paths);
    Ok((changed, patch))
}

fn stale(local: &[Value], remote: &[Value]) -> Result<Vec<Value>, Error> {
    let ids: BTreeSet<&str> = local.iter().filter_map(|event| event["id"].as_str()).collect();
    let root = local
        .first()
        .and_then(|event| event["root_span_id"].as_str())
        .ok_or("source has no root")?;
    let mut stale = Vec::new();
    for event in remote {
        let id = event["id"].as_str().ok_or("remote span has no id")?;
        if !ids.contains(id) && ownership(event)?.is_some_and(|owner| owner.root_span_id == root) {
            stale.push(json!({"id":id,"_object_delete":true}));
        }
    }
    Ok(stale)
}

// an enrichment span can outlive an authored parent; reconnect it before
// deleting that parent so the trace still has a complete tree
fn reparent(local: &[Value], remote: &[Value], deleted: &[Value]) -> Result<Vec<Value>, Error> {
    let root = local
        .first()
        .and_then(|event| event["root_span_id"].as_str())
        .ok_or("source has no root")?;
    let deleted_ids: BTreeSet<&str> = deleted.iter().filter_map(|event| event["id"].as_str()).collect();
    let removed: std::collections::HashMap<&str, &Value> = remote
        .iter()
        .filter(|event| event["id"].as_str().is_some_and(|id| deleted_ids.contains(id)))
        .map(|event| Ok((event["span_id"].as_str().ok_or("removed source span has no span_id")?, event)))
        .collect::<Result<_, Error>>()?;
    fn ancestors<'a>(
        parent: &'a str,
        removed: &std::collections::HashMap<&str, &'a Value>,
        visiting: &mut BTreeSet<&'a str>,
        root: &'a str,
        out: &mut BTreeSet<&'a str>,
    ) -> Result<(), Error> {
        let Some(event) = removed.get(parent) else {
            out.insert(parent);
            return Ok(());
        };
        if !visiting.insert(parent) {
            return Err(invalid("removed source spans have cyclic parent links"));
        }
        if let Some(parents) = event["span_parents"].as_array().filter(|parents| !parents.is_empty()) {
            for parent in parents {
                ancestors(
                    parent.as_str().ok_or("source parent is not a span id")?,
                    removed,
                    visiting,
                    root,
                    out,
                )?;
            }
        } else {
            out.insert(root);
        }
        visiting.remove(parent);
        Ok(())
    }
    let mut updates = Vec::new();
    for event in remote {
        if ownership(event)?.is_some() {
            continue;
        }
        let Some(parents) = event["span_parents"].as_array() else {
            continue;
        };
        if !parents
            .iter()
            .any(|parent| parent.as_str().is_some_and(|id| removed.contains_key(id)))
        {
            continue;
        }
        let mut surviving = BTreeSet::new();
        for parent in parents {
            ancestors(
                parent.as_str().ok_or("enrichment parent is not a span id")?,
                &removed,
                &mut BTreeSet::new(),
                root,
                &mut surviving,
            )?;
        }
        updates.push(json!({"id":event["id"],"span_parents":surviving,"_is_merge":true,"_merge_paths":[["span_parents"]]}));
    }
    Ok(updates)
}

impl From<crate::providers::braintrust::state::Error> for Error {
    fn from(source: crate::providers::braintrust::state::Error) -> Self {
        Self::State(source)
    }
}
impl From<data::Error> for Error {
    fn from(source: data::Error) -> Self {
        Self::Generate(source)
    }
}
impl From<std::io::Error> for Error {
    fn from(source: std::io::Error) -> Self {
        Self::Io(source)
    }
}
impl From<client::ApiError> for Error {
    fn from(source: client::ApiError) -> Self {
        Self::Response(source)
    }
}
impl From<writer::Error> for Error {
    fn from(source: writer::Error) -> Self {
        Self::Write(source)
    }
}
impl From<crate::selection::filter::ParseError> for Error {
    fn from(source: crate::selection::filter::ParseError) -> Self {
        Self::Filter(source)
    }
}
impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::InvalidData(message.to_owned())
    }
}
impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::InvalidData(message)
    }
}
impl From<client::attachments::Error> for Error {
    fn from(source: client::attachments::Error) -> Self {
        Self::Attachment(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::braintrust::client::tests::{Reply, serve};
    #[test]
    fn batches_trace_reads_and_follows_header_cursors_past_one_thousand_spans() {
        let first = (0..1000)
            .map(|index| json!({"id":index.to_string(),"root_span_id":"one"}))
            .collect::<Vec<_>>();
        let (client, requests) = serve(vec![
            Reply {
                status: 200,
                body: json!({"data":first}).to_string(),
                headers: "x-bt-cursor: next-page\r\n".to_owned(),
            },
            Reply::json(json!({"data":[{"id":"last","root_span_id":"one"},{"id":"other","root_span_id":"two"}]})),
        ]);
        let traces = fetch_traces(&client, &["one".to_owned(), "two".to_owned()]).unwrap();
        assert_eq!(traces["one"].len(), 1001);
        assert_eq!(traces["two"].len(), 1);
        assert!(requests.recv().unwrap().contains("root_span_id IN ('one','two')"));
        assert!(requests.recv().unwrap().contains("OFFSET 'next-page'"));
    }

    #[test]
    fn dataset_pagination_keeps_the_newest_row_and_pins_its_snapshot() {
        let (client, requests) = serve(vec![
            Reply::json(json!({"events":[{"id":"one","input":"new","_xact_id":"100"}],"cursor":"next"})),
            Reply::json(
                json!({"events":[{"id":"one","input":"old","_xact_id":"90"},{"id":"two","input":"other","_xact_id":"80"}]}),
            ),
        ]);
        let rows = fetch_rows(&client, "dataset").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows["one"]["input"], "new");
        assert!(!requests.recv().unwrap().contains("version="));
        let second = requests.recv().unwrap();
        assert!(second.contains("cursor=next"));
        assert!(second.contains("version=100"));
    }

    #[test]
    fn grouped_sources_keep_order_and_have_distinct_native_trace_references() {
        let config = Braintrust::new("test".to_owned(), uuid::Uuid::nil());
        let model = crate::providers::braintrust::mocking::compile(
            r#"(one_root:task{name: "one"} {input: one.input});
(one:agent {input: "question", output: null});
(one)-|:control|->(one_root);
(dataset_cases_group:case{name: "group"} {traces: [(one_root) , (one_root)]});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_group)]});"#,
        )
        .unwrap();
        let mut plans = prepare(
            &crate::providers::braintrust::resources(&model).datasets[0],
            &model,
            &config,
            Path::new("/tmp/cases.bt"),
            SystemTime::now(),
        )
        .unwrap();
        let case = &mut plans[0];
        finish_row(case, &config).unwrap();
        let refs = case.row["input"].as_array().unwrap();
        assert_eq!(refs.len(), 2);
        for (reference, source) in refs.iter().zip(&case.sources) {
            assert_eq!(reference["trace_ref"]["object_type"], "project_logs");
            assert_eq!(reference["trace_ref"]["object_id"], config.project_id.to_string());
            assert_eq!(reference["trace_ref"]["root_span_id"], root(&source.events).unwrap());
        }
        assert_ne!(refs[0]["trace_ref"]["root_span_id"], refs[1]["trace_ref"]["root_span_id"]);
    }
    fn inline_plan(client: &Client) -> (Dataset, Vec<Case>) {
        let model = crate::providers::braintrust::mocking::compile(
            r#"(dataset_cases_one:case{name: "one"} {input: "new"});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_one)]});"#,
        )
        .unwrap();
        let plans = prepare(
            &crate::providers::braintrust::resources(&model).datasets[0],
            &model,
            client.config(),
            Path::new("/tmp/cases.bt"),
            SystemTime::now(),
        )
        .unwrap();
        (crate::providers::braintrust::resources(&model).datasets[0].clone(), plans)
    }
    #[test]
    fn replaces_surviving_rows_then_deletes_absent_cases() {
        let (client, requests) = serve(vec![
            Reply::json(json!({"objects":[{"id":"dataset","project_id":"$PROJECT","name":"cases"}]})),
            Reply::json(json!({"events":[{"id":"old-case","input":"old"}]})),
            Reply::json(json!({"row_ids":["new"]})),
            Reply::json(json!({"row_ids":["old-case"]})),
        ]);

        let (dataset, mut plans) = inline_plan(&client);
        let mut progress = Vec::new();
        reconcile(
            &dataset,
            &mut plans,
            &client,
            &mut Comparison::default(),
            false,
            None,
            &mut |event| progress.push(event),
        )
        .unwrap();
        assert!(
            matches!(&progress[0], Progress::CaseSynced { dataset, id } if dataset == "cases" && id == plans[0].row["id"].as_str().unwrap())
        );
        assert!(
            matches!(&progress[1], Progress::CaseDeleted { dataset, id, dry_run: false } if dataset == "cases" && id == "old-case")
        );
        assert!(requests.recv().unwrap().starts_with("GET /v1/dataset?"));
        assert!(requests.recv().unwrap().starts_with("GET /v1/dataset/dataset/fetch?"));
        let upsert = requests.recv().unwrap();
        assert!(upsert.contains("\"_is_merge\":false"));
        assert!(upsert.contains("\"input\":\"new\""));
        let deletion = requests.recv().unwrap();
        assert!(deletion.contains("\"_object_delete\":true"));
        assert!(deletion.contains("old-case"));
    }
    #[test]
    fn failed_upserts_do_not_delete_cases() {
        let (client, requests) = serve(vec![
            Reply::json(json!({"objects":[{"id":"dataset","project_id":"$PROJECT","name":"cases"}]})),
            Reply::json(json!({"events":[{"id":"old-case","input":"old"}]})),
            Reply {
                status: 500,
                body: "{}".to_owned(),
                headers: String::new(),
            },
        ]);
        let mut config = client.config().clone();
        config.retry_attempts = 1;
        let client = Client::new(&config).unwrap();
        let (dataset, mut plans) = inline_plan(&client);
        assert!(
            reconcile(
                &dataset,
                &mut plans,
                &client,
                &mut Comparison::default(),
                false,
                None,
                &mut |_| {}
            )
            .is_err()
        );
        for _ in 0..3 {
            assert!(!requests.recv().unwrap().contains("_object_delete"));
        }
        assert!(requests.recv_timeout(Duration::from_millis(20)).is_err());
    }

    #[test]
    fn failed_enrichment_repairs_do_not_delete_their_authored_parents() {
        let model = crate::providers::braintrust::mocking::compile(
            r#"(one_root:task{name: "one"} {input: one.input});
(one:agent {input: null, output: null});
(one)-|:control|->(one_root);
(dataset_cases_one:case{name: "one"} {source: (one_root)});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_one)]});"#,
        )
        .unwrap();
        let config = Braintrust::new("test".to_owned(), uuid::Uuid::nil());
        let mut plans = prepare(
            &crate::providers::braintrust::resources(&model).datasets[0],
            &model,
            &config,
            Path::new("/tmp/cases.bt"),
            SystemTime::now(),
        )
        .unwrap();
        let local = &plans[0].sources[0].events[0];
        let (_, current) = update(local, &Value::Null).unwrap();
        let (_, old) = update(
            &json!({"id":"old-source","span_id":"old-span","root_span_id":local["root_span_id"],"span_parents":[local["span_id"]]}),
            &Value::Null,
        )
        .unwrap();
        let enrichment = json!({"id":"enrichment","root_span_id":local["root_span_id"],"span_parents":["old-span"]});
        let (client, requests) = serve(vec![
            Reply::json(json!({"objects":[{"id":"dataset","project_id":"$PROJECT","name":"cases"}]})),
            Reply::json(json!({"events":[]})),
            Reply::json(json!({"data":[current,old,enrichment]})),
            Reply::json(json!({"row_ids":[local["id"]]})),
            Reply {
                status: 500,
                body: "{}".to_owned(),
                headers: String::new(),
            },
        ]);
        let mut config = client.config().clone();
        config.retry_attempts = 1;
        let client = Client::new(&config).unwrap();
        assert!(
            reconcile(
                &crate::providers::braintrust::resources(&model).datasets[0],
                &mut plans,
                &client,
                &mut Comparison::default(),
                false,
                None,
                &mut |_| {},
            )
            .is_err()
        );
        for _ in 0..5 {
            assert!(!requests.recv().unwrap().contains("_object_delete"));
        }
        assert!(requests.recv_timeout(Duration::from_millis(20)).is_err());
    }
    #[test]
    fn span_path_uses_parentage_when_names_repeat() {
        let events = vec![
            json!({"id":"root","span_id":"root"}),
            json!({"id":"first","span_id":"first","span_parents":["root"],"span_attributes":{"type":"task","name":"first"}}),
            json!({"id":"second","span_id":"second","span_parents":["root"],"span_attributes":{"type":"task","name":"second"}}),
            json!({"id":"wrong","span_id":"wrong","span_parents":["second"],"span_attributes":{"type":"tool","name":"lookup"}}),
            json!({"id":"right","span_id":"right","span_parents":["first"],"span_attributes":{"type":"tool","name":"lookup"}}),
        ];
        let path = [
            ("task".to_owned(), "first".to_owned()),
            ("tool".to_owned(), "lookup".to_owned()),
        ];
        assert_eq!(select_span(&events, &path)[0]["id"], "right");
    }

    fn saved(local: &Value) -> Value {
        let (_, mut event) = update(local, &Value::Null).unwrap();
        event.as_object_mut().unwrap().remove("_is_merge");
        event.as_object_mut().unwrap().remove("_merge_paths");
        event
    }

    #[test]
    fn clears_removed_scores_and_preserves_online_scores() {
        let before = json!({"id":"row","root_span_id":"root","scores":{"local":0.7}});
        let mut remote = saved(&before);
        remote["scores"]["online"] = json!(0.9);
        let local = json!({"id":"row","root_span_id":"root"});
        let (changed, patch) = update(&local, &remote).unwrap();
        assert!(changed);
        assert_eq!(patch["scores"]["local"], Value::Null);
        assert!(patch["scores"].get("online").is_none());
        assert_eq!(patch["_is_merge"], true);
        assert!(!patch["_merge_paths"].as_array().unwrap().contains(&json!(["scores"])));
        remote["scores"]["local"] = Value::Null;
        remote["metadata"][OWNER] = patch["metadata"][OWNER].clone();
        assert!(!update(&local, &remote).unwrap().0);
    }

    #[test]
    fn ignores_enrichment_and_only_clears_previously_owned_fields() {
        let local = json!({"id":"row","root_span_id":"root","metadata":{"nested":{"authored":1}},"metrics":{"tokens":4},"tags":["local"],"span_attributes":{"name":"run","type":"task"}});
        let mut remote = saved(&local);
        remote["metadata"]["nested"]["topics"] = json!(["billing"]);
        remote["metadata"]["patterns"] = json!(["pattern"]);
        remote["metrics"]["enrichment_cost"] = json!(0.01);
        remote["tags"] = json!(["local", "server"]);
        remote["span_attributes"]["enrichment"] = json!(true);
        assert!(!update(&local, &remote).unwrap().0);
        let after = json!({"id":"row","root_span_id":"root","output":"new","span_attributes":{"name":"run","type":"task"}});
        let (_, patch) = update(&after, &remote).unwrap();
        assert_eq!(patch["metadata"]["nested"]["authored"], Value::Null);
        assert!(patch["metadata"]["nested"].get("topics").is_none());
        assert!(patch["metadata"].get("patterns").is_none());
        assert!(patch["metrics"].get("enrichment_cost").is_none());
        assert!(patch["span_attributes"].get("enrichment").is_none());
        assert_eq!(patch["_array_delete"], json!([{"path":["tags"],"delete":["local"]}]));
    }

    #[test]
    fn deletes_only_marked_source_rows_regardless_of_uuid_version() {
        let current = saved(&json!({"id":"current","root_span_id":"root"}));
        let removed = saved(&json!({"id":"old","root_span_id":"root"}));
        let enrichment = json!({"id":crate::mocking::data::stable_uuid("enrichment").to_string(),"root_span_id":"root"});
        let remote = vec![current.clone(), removed, enrichment];
        assert_eq!(
            stale(std::slice::from_ref(&current), &remote).unwrap(),
            vec![json!({"id":"old","_object_delete":true})]
        );
    }

    #[test]
    fn legacy_sources_are_adopted_without_claiming_unknown_scores() {
        let local = json!({"id":"row","root_span_id":"root","scores":{"local":0.5}});
        let mut remote = local.clone();
        remote["scores"]["online"] = json!(0.9);
        let (changed, patch) = update(&local, &remote).unwrap();
        assert!(changed);
        assert_eq!(
            patch["metadata"][OWNER]["fields"],
            json!([["root_span_id"], ["scores", "local"]])
        );
        assert!(patch["scores"].get("online").is_none());
    }

    #[test]
    fn rejects_reserved_or_invalid_ownership_before_writing() {
        let local = json!({"id":"row","root_span_id":"root"});
        let mut remote = saved(&local);
        remote["metadata"][OWNER]["fields"] = json!([["metadata"]]);
        assert!(update(&local, &remote).is_err());
        assert!(update(&remote, &Value::Null).is_err());
    }

    #[test]
    fn accepts_null_root_parents_returned_by_braintrust() {
        let local = json!({"id":"root","root_span_id":"root","span_parents":[]});
        let mut remote = saved(&local);
        remote["span_parents"] = Value::Null;
        assert!(!update(&local, &remote).unwrap().0);
    }

    #[test]
    fn empty_authored_objects_leave_room_for_enrichment() {
        let local = json!({"id":"row","root_span_id":"root","metadata":{"nested":{}}});
        let mut remote = saved(&local);
        remote["metadata"]["nested"]["topics"] = json!(["billing"]);
        assert!(!update(&local, &remote).unwrap().0);
        let (_, patch) = update(&local, &remote).unwrap();
        assert!(
            !patch["_merge_paths"]
                .as_array()
                .unwrap()
                .contains(&json!(["metadata", "nested"]))
        );
    }

    #[test]
    fn reconnects_enrichment_to_the_nearest_surviving_ancestor() {
        let root = saved(&json!({"id":"root-row","span_id":"root","root_span_id":"root"}));
        let parent = saved(&json!({"id":"parent-row","span_id":"parent","root_span_id":"root","span_parents":["root"]}));
        let child = saved(&json!({"id":"child-row","span_id":"child","root_span_id":"root","span_parents":["parent"]}));
        let enrichment = json!({"id":"enrichment","span_id":"enrichment","root_span_id":"root","span_parents":["child","other"],"metadata":{"topics":["billing"]}});
        let remote = vec![root.clone(), parent, child, enrichment];
        let local = std::slice::from_ref(&root);
        let deleted = stale(local, &remote).unwrap();
        let updates = reparent(local, &remote, &deleted).unwrap();
        assert_eq!(
            updates,
            vec![json!({"id":"enrichment","span_parents":["other","root"],"_is_merge":true,"_merge_paths":[["span_parents"]]})]
        );
        assert!(updates[0].get("metadata").is_none());
    }
}

#[cfg(test)]
mod snapshot_tests {
    use crate::mocking::Model;
    use crate::mocking::data::{UnsupportedAttachment, Value};
    use crate::mocking::data::{case_snapshot, *};
    use crate::providers::braintrust::mocking::compile;
    use crate::providers::braintrust::resources;
    use serde_json::{Value as JsonValue, json};

    fn snapshot(model: &Model, case: usize, seed: u64) -> JsonValue {
        case_snapshot(model, &resources(model).datasets[0].cases[case], seed)
            .unwrap()
            .project(&())
            .unwrap()
    }

    #[test]
    fn inline_references_share_samples_and_respect_the_seed() {
        let model = compile(
            r#"(sample_root:task{name: "sample"} {input: sample.input, output: self.input.first + self.input.second});
(sample:agent {input: {first: range (1 , 1000000000), second: range (1 , 1000000000)}, output: sample_root.output});
(sample)-|:control|->(sample_root);
(dataset_cases_inline:case{name: "inline"} {input: (sample_root).input, expected: (sample_root).output, metadata: {first: (sample_root).input.first}, tags: ["sample-${(sample_root).input.second}"]});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_inline)]});"#,
        )
        .unwrap();
        let row = snapshot(&model, 0, 42);
        let first = row["input"]["first"].as_i64().unwrap();
        let second = row["input"]["second"].as_i64().unwrap();
        assert_eq!(row["expected"], first + second);
        assert_eq!(row["metadata"]["first"], first);
        assert_eq!(row["tags"], json!([format!("sample-{second}")]));
        assert_eq!(row, snapshot(&model, 0, 42));
        assert_ne!(row["input"], snapshot(&model, 0, 43)["input"]);
    }

    #[test]
    fn trace_and_nested_span_sources_default_to_output_and_allow_expected_overrides() {
        let model = compile(
            r#"(support_root:task{name: "support"} {input: support.input, output: reply.output});
(answer:task{name: "answer"} {input: support_root.input.request});
(reply:tool{name: "reply"} {input: {query: answer.input}, output: {answer: "answer", request: self.input.query}});
(support:agent {input: {request: "question"}, output: support_root.output});
(support)-|:control|->(support_root)-|:calls|->(answer)-|:calls|->(reply);
(deferred_root:task{name: "deferred"} {input: deferred.input, output: 1 / range (0 , 0)});
(deferred:agent {input: "question", output: deferred_root.output});
(deferred)-|:control|->(deferred_root);
(dataset_cases_trace:case{name: "trace"} {source: (support_root)});
(dataset_cases_span:case{name: "span"} {source: (reply)});
(dataset_cases_trace_override:case{name: "trace-override"} {source: (support_root), expected: "reviewed trace"});
(dataset_cases_span_override:case{name: "span-override"} {source: (reply), expected: null});
(dataset_cases_unused_output:case{name: "unused-output"} {source: (deferred_root), expected: "reviewed"});
(dataset_cases_invalid_default:case{name: "invalid-default"} {source: (deferred_root)});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_trace), (dataset_cases_span), (dataset_cases_trace_override), (dataset_cases_span_override), (dataset_cases_unused_output), (dataset_cases_invalid_default)]});"#,
        )
        .unwrap();
        let expected = json!({"answer": "answer", "request": "question"});
        assert_eq!(
            snapshot(&model, 0, 42),
            json!({"input": {"request": "question"}, "expected": expected})
        );
        assert_eq!(
            snapshot(&model, 1, 42),
            json!({"input": {"query": "question"}, "expected": expected})
        );
        assert_eq!(snapshot(&model, 2, 42)["expected"], "reviewed trace");
        assert_eq!(
            snapshot(&model, 3, 42),
            json!({"input": {"query": "question"}, "expected": null})
        );
        assert_eq!(snapshot(&model, 4, 42), json!({"input": "question", "expected": "reviewed"}));
        let error = case_snapshot(&model, &resources(&model).datasets[0].cases[5], 42).unwrap_err();
        assert!(matches!(error, Error::Plan(error) if error.kind() == EvaluationErrorKind::DivisionByZero));
    }

    #[test]
    fn grouped_sources_preserve_order_and_reuse_repeated_trace_values() {
        let model = compile(
            r#"(first_root:task{name: "first"} {input: first.input, output: self.input.number * 2});
(first:agent {input: {label: "first", number: range (1 , 1000000)}, output: first_root.output});
(first)-|:control|->(first_root);
(second_root:task{name: "second"} {input: second.input, output: self.input.number * 2});
(second:agent {input: {label: "second", number: range (1 , 1000000)}, output: second_root.output});
(second)-|:control|->(second_root);
(dataset_cases_group:case{name: "group"} {traces: [(second_root) , (first_root) , (second_root)]});
(dataset_cases_override:case{name: "override"} {traces: [(second_root) , (first_root)], expected: "reviewed group"});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_group), (dataset_cases_override)]});"#,
        )
        .unwrap();
        let row = snapshot(&model, 0, 17);
        let inputs = row["input"].as_array().unwrap();
        let expected = row["expected"].as_array().unwrap();
        assert_eq!(
            inputs
                .iter()
                .map(|value| value["label"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["second", "first", "second"]
        );
        assert_eq!(inputs[0], inputs[2]);
        assert_eq!(expected[0], expected[2]);
        for (input, output) in inputs.iter().zip(expected) {
            assert_eq!(*output, input["number"].as_i64().unwrap() * 2);
        }
        assert_eq!(snapshot(&model, 1, 17)["expected"], "reviewed group");
    }

    #[test]
    fn missing_source_fields_preserve_null_input_and_absent_expected() {
        let model = compile(
            r#"(empty_root:task{name: "empty"} {input: empty.input});
(empty_1:task{name: "empty"} {});
(empty:agent {input: null, output: null});
(empty)-|:control|->(empty_root)-|:calls|->(empty_1);
(answer_root:task{name: "answer"} {output: "answer", input: answer.input});
(answer:agent {input: null, output: answer_root.output});
(answer)-|:control|->(answer_root);
(dataset_cases_trace:case{name: "trace"} {source: (empty_root)});
(dataset_cases_span:case{name: "span"} {source: (empty_1)});
(dataset_cases_answer:case{name: "answer"} {source: (answer_root)});
(dataset_cases_group:case{name: "group"} {traces: [(empty_root) , (answer_root)]});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_trace), (dataset_cases_span), (dataset_cases_answer), (dataset_cases_group)]});"#,
        )
        .unwrap();
        assert_eq!(snapshot(&model, 0, 42), json!({"input": null}));
        assert_eq!(snapshot(&model, 1, 42), json!({"input": null}));
        assert_eq!(snapshot(&model, 2, 42), json!({"input": null, "expected": "answer"}));
        assert_eq!(
            snapshot(&model, 3, 42),
            json!({"input": [null, null], "expected": [null, "answer"]})
        );
    }

    #[test]
    fn attachments_stay_typed_and_are_read_without_a_format() {
        let model = compile(
            r#"(document_root:task{name: "document"} {input: document.input});
(document:agent {input: attachment ("report.txt" , "text/plain"), output: null});
(document)-|:control|->(document_root);
(dataset_cases_inline:case{name: "inline"} {input: {files: [attachment ("report.txt" , "text/plain")]}});
(dataset_cases_trace:case{name: "trace"} {source: (document_root)});
(dataset_cases_projected:case{name: "projected"} {input: (document_root).input.filename});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_inline), (dataset_cases_trace), (dataset_cases_projected)]});"#,
        )
        .unwrap();
        let inline = case_snapshot(&model, &resources(&model).datasets[0].cases[0], 42).unwrap();
        assert!(matches!(inline["input"]["files"][0], Value::Attachment(_)));
        assert_eq!(inline.project(&()).unwrap_err(), UnsupportedAttachment);
        let trace = case_snapshot(&model, &resources(&model).datasets[0].cases[1], 42).unwrap();
        assert!(matches!(trace["input"], Value::Attachment(_)));
        assert_eq!(trace.project(&()).unwrap_err(), UnsupportedAttachment);
        let projected = case_snapshot(&model, &resources(&model).datasets[0].cases[2], 42).unwrap();
        assert_eq!(projected["input"], Value::from(serde_json::json!("report.txt")));
    }
}
