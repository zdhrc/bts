//! Generates the results of experiments from synced datasets, scores them with deployed scorers and writes them.
use crate::mocking::Model;
use crate::mocking::data::Format as _;
use crate::mocking::{code, data};
use crate::providers::braintrust::Experiment;
use crate::providers::braintrust::features::datasets;
use crate::providers::braintrust::mocking::data as braintrust_data;
use crate::{
    providers::braintrust::client::{self, Client, writer},
    selection::ResourceSelector,
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    path::Path,
    time::{Instant, SystemTime},
};
use uuid::Uuid;

#[derive(Debug)]
pub enum Error {
    Context { context: String, source: Box<Error> },
    Dataset(datasets::Error),
    Build(code::Error),
    Http(client::Error),
    Response(client::ApiError),
    Write(writer::Error),
    Generate(data::Error),
    Format(braintrust_data::Error),
    Io(std::io::Error),
    Json(serde_json::Error),

    InvalidData(String),
    Selection(String),
    MissingBaseline { experiment: String, baseline: String },
    Dependency { kind: String, name: String, count: usize },
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Context { context, source } => write!(f, "{context}: {source}"),
            Self::Dataset(source) => source.fmt(f),
            Self::Build(source) => source.fmt(f),
            Self::Http(source) => source.fmt(f),
            Self::Response(source) => source.fmt(f),
            Self::Write(source) => source.fmt(f),
            Self::Generate(source) => source.fmt(f),
            Self::Format(source) => source.fmt(f),
            Self::Io(source) => source.fmt(f),
            Self::Json(source) => source.fmt(f),

            Self::InvalidData(message) | Self::Selection(message) => f.write_str(message),
            Self::MissingBaseline { experiment, baseline } => write!(
                f,
                "experiment {experiment:?} requires baseline {baseline:?} in the same write"
            ),
            Self::Dependency { kind, name, count } => write!(f, "expected one synced {kind} {name:?}, found {count}"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Context { source, .. } => Some(source.as_ref()),
            Self::Dataset(source) => Some(source),
            Self::Build(source) => Some(source),
            Self::Http(source) => Some(source),
            Self::Response(source) => Some(source),
            Self::Write(source) => Some(source),
            Self::Generate(source) => Some(source),
            Self::Format(source) => Some(source),
            Self::Io(source) => Some(source),
            Self::Json(source) => Some(source),
            _ => None,
        }
    }
}
fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidData(message.into())
}

struct Snapshot {
    id: String,
    // the project its row ids were made for, which is how a row is traced back to its case
    project: String,
    version: Option<String>,
    rows: Vec<Value>,
}
struct Function {
    id: String,
    version: String,
}
struct Dependencies {
    snapshots: HashMap<String, Snapshot>,
    functions: HashMap<String, Function>,
}
struct ResultTrace {
    row: Value,
    batch: data::EventBatch,
    events: Vec<Value>,
}
struct Plan<'a> {
    definition: &'a Experiment,
    dataset_id: String,
    dataset_version: Option<String>,
    results: Vec<ResultTrace>,
}

/// A compiled model and what a run of its experiments is generated from.
///
/// `path` resolves attachment paths, and `seed` and `now` decide what is generated.
/// Empty selectors include every experiment.
pub struct Request<'a> {
    pub model: &'a Model,
    pub path: &'a Path,
    pub selectors: &'a [ResourceSelector],
    pub seed: u64,
    pub now: SystemTime,
}

/// What a run of experiments reports as it goes.
#[derive(Debug)]
pub enum Progress {
    /// The results are generated and the scorers are about to be invoked.
    Planned { experiments: usize, scorer_calls: usize },
    /// An experiment was created and its results are about to be written.
    Created { name: String, id: String },
}

/// Checks experiment selectors and required baselines without accessing files or services.
/// Empty selectors include every experiment. Returns an error when no experiments
/// exist, a selector is invalid, or a selected experiment's baseline is not selected.
pub fn validate_selection(model: &Model, selectors: &[ResourceSelector]) -> Result<(), Error> {
    select(model, selectors).map(|_| ())
}

/// Generates the results of the selected experiments without invoking scorers or writing anything.
///
/// With a client the rows are those of the synced datasets, and a dataset that is not synced or a
/// scorer that is not deployed is an error, as it is in [`run`]. Without one the rows come from the
/// dataset definitions in the model and nothing is contacted.
/// The returned JSON includes the selected experiments and their generated result events.
/// Returns selection, dependency, generation, attachment, or encoding errors before returning a preview.
pub fn preview(request: Request<'_>, client: Option<&Client>) -> Result<Value, Error> {
    let Request {
        model,
        path,
        selectors,
        seed,
        now,
    } = request;
    let selected = select(model, selectors)?;
    let snapshots = match client {
        Some(client) => dependencies(client, model, &selected)?.snapshots,
        None => {
            let mut snapshots = HashMap::new();
            for experiment in &selected {
                if !snapshots.contains_key(&experiment.dataset) {
                    let dataset = crate::providers::braintrust::resources(model)
                        .datasets
                        .iter()
                        .find(|dataset| dataset.name == experiment.dataset)
                        .unwrap();
                    snapshots.insert(
                        experiment.dataset.clone(),
                        Snapshot {
                            id: experiment.dataset.clone(),
                            project: datasets::PREVIEW_PROJECT.to_owned(),
                            version: None,
                            rows: datasets::preview_rows(dataset, model, path, now).map_err(Error::from)?,
                        },
                    );
                }
            }
            snapshots
        }
    };
    let plans = prepare(model, &selected, &snapshots, path, seed, now)?;
    if let Some(client) = client {
        writer::validate_attachments(client, &attachments(&plans)).map_err(Error::from)?;
    }
    let preview = (plans.iter())
        .map(|plan| {
            let mut experiment = json!({
                "name": plan.definition.name, "description": plan.definition.description,
                "dataset": plan.definition.dataset, "baseline": plan.definition.baseline,
                "scorers": plan.definition.scorers,
                "results": plan.results.iter().map(|result| json!({"case_id": result.row["id"], "events": result.events})).collect::<Vec<_>>(),
            });
            if plan.definition.parameters.as_object().is_some_and(|values|!values.is_empty()) {
                experiment["parameters"]=plan.definition.parameters.clone();
            }
            // a synced dataset is named by the snapshot the rows were read from
            if client.is_some() {
                experiment["dataset_id"] = json!(plan.dataset_id);
                experiment["dataset_version"] = json!(plan.dataset_version);
            }
            experiment
        })
        .collect::<Vec<_>>();
    let source = if client.is_some() { "remote" } else { "local" };
    Ok(json!({"seed":seed, "dataset_source":source, "scorers_executed":false, "experiments":preview}))
}

// Every attachment the results name, once each.
fn attachments(plans: &[Plan<'_>]) -> Vec<data::Attachment> {
    plans
        .iter()
        .flat_map(|plan| &plan.results)
        .flat_map(|result| result.batch.attachments.iter())
        .map(|attachment| (attachment.key.clone(), attachment.clone()))
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .collect()
}

/// The write status of an experiment created during a run.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum Status {
    /// The experiment was created, but its results were not fully acknowledged.
    Incomplete,
    /// The write completed with these acknowledged result and span counts.
    Complete { results: usize, spans: usize },
}

/// The known result of creating and writing one experiment.
#[derive(Debug, serde::Serialize)]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub definition: String,
    #[serde(flatten)]
    pub status: Status,
    pub dataset_id: String,
    pub dataset_version: Option<String>,
}

/// Results retained after experiment creation and result upload have been attempted.
pub struct Outcome {
    /// Experiments with acknowledged IDs, including any whose result upload failed.
    pub summaries: Vec<Summary>,
    /// Whether all selected experiments and their results were written successfully.
    /// A failure does not roll back earlier writes or remove the recorded experiments.
    pub result: Result<(), Error>,
}

/// Generates results from synced dataset rows, invokes deployed scorers, and writes new experiments.
/// Required baselines must be selected and are written before dependent experiments.
/// Reports the planned experiment and scorer call counts before uploading attachments or
/// invoking scorers, and each experiment as it is created.
///
/// Returns an outer error if selection, dependency loading, preparation, attachment upload,
/// or scoring fails. Attachments or scorer calls may already have completed in those cases.
/// Once experiment creation starts, returns an [`Outcome`] containing the known experiment
/// IDs and any creation or result upload error. Callers must inspect [`Outcome::result`].
pub fn run(request: Request<'_>, client: &Client, report: &mut dyn FnMut(Progress)) -> Result<Outcome, Error> {
    let Request {
        model,
        path,
        selectors,
        seed,
        now,
    } = request;
    let selected = select(model, selectors)?;
    let Dependencies { snapshots, functions } = dependencies(client, model, &selected)?;
    let mut plans = prepare(model, &selected, &snapshots, path, seed, now)?;
    let attachments = attachments(&plans);
    writer::validate_attachments(client, &attachments).map_err(Error::from)?;
    let calls: usize = plans
        .iter()
        .map(|plan| plan.results.len() * plan.definition.scorers.len())
        .sum();
    report(Progress::Planned {
        experiments: plans.len(),
        scorer_calls: calls,
    });
    writer::upload(client, &attachments).map_err(Error::from)?;
    score(client, &mut plans, &functions)?;
    let mut summaries = Vec::new();
    let outcome = upload(client, &plans, seed, &mut summaries, report);
    Ok(Outcome {
        summaries,
        result: outcome,
    })
}

fn select<'a>(model: &'a Model, selectors: &[ResourceSelector]) -> Result<Vec<&'a Experiment>, Error> {
    if crate::providers::braintrust::resources(model).experiments.is_empty() {
        return Err(invalid("the shape declares no experiment"));
    }
    let mut names = Vec::new();
    if selectors.is_empty() {
        names.extend(
            crate::providers::braintrust::resources(model)
                .experiments
                .iter()
                .map(|experiment| experiment.name.as_str()),
        );
    } else {
        for selector in selectors {
            if selector.kind != "experiment" {
                return Err(Error::Selection("expected an experiment traversal".to_owned()));
            }
            if !crate::providers::braintrust::resources(model)
                .experiments
                .iter()
                .any(|experiment| experiment.name == selector.name)
            {
                return Err(Error::Selection(format!("unknown experiment {:?}", selector.name)));
            }
            names.push(selector.name.as_str());
        }
    }
    fn visit<'a>(
        name: &str,
        names: &[&str],
        model: &'a Model,
        seen: &mut HashSet<String>,
        selected: &mut Vec<&'a Experiment>,
    ) -> Result<(), Error> {
        if !seen.insert(name.to_owned()) {
            return Ok(());
        }
        let experiment = crate::providers::braintrust::resources(model)
            .experiments
            .iter()
            .find(|experiment| experiment.name == name)
            .unwrap();
        if let Some(baseline) = &experiment.baseline {
            if !names.contains(&baseline.as_str()) {
                return Err(Error::MissingBaseline {
                    experiment: name.to_owned(),
                    baseline: baseline.clone(),
                });
            }
            visit(baseline, names, model, seen, selected)?;
        }
        selected.push(experiment);
        Ok(())
    }
    let mut selected = Vec::new();
    let mut seen = HashSet::new();
    for name in &names {
        visit(name, &names, model, &mut seen, &mut selected)?;
    }
    Ok(selected)
}

fn lookup(client: &Client, kind: &str, name: &str, key: &str, value: &str) -> Result<Value, Error> {
    let project = client.config().project_id.to_string();
    let response = client::checked(
        client
            .get(format!("/v1/{kind}"))
            .query(&[("project_id", project.as_str()), (key, value), ("limit", "2")])
            .send()
            .map_err(Error::from)?,
        "resolve experiment dependency",
    )
    .map_err(Error::from)?;
    let objects = response["objects"]
        .as_array()
        .ok_or_else(|| invalid("dependency lookup returned no objects"))?;
    if objects.len() != 1 {
        return Err(Error::Dependency {
            kind: kind.to_owned(),
            name: name.to_owned(),
            count: objects.len(),
        });
    }
    let object = &objects[0];
    if object["project_id"] != project
        || object[if key.ends_with("_name") { "name" } else { key }] != value
        || object["id"].as_str().is_none_or(str::is_empty)
    {
        return Err(invalid(format!("{kind} lookup returned a different resource for {name:?}")));
    }
    Ok(object.clone())
}

fn dependencies(client: &Client, model: &Model, selected: &[&Experiment]) -> Result<Dependencies, Error> {
    let mut snapshots = HashMap::new();
    let mut functions = HashMap::new();
    let scorers = model
        .scorers
        .iter()
        .filter(|scorer| selected.iter().any(|experiment| experiment.scorers.contains(&scorer.name)))
        .cloned()
        .collect::<Vec<_>>();
    let slugs = crate::providers::braintrust::mocking::code::resolve_slugs(&scorers).map_err(Error::from)?;
    for (scorer, slug) in scorers.iter().zip(slugs) {
        let function = lookup(client, "function", &scorer.name, "slug", &slug)?;
        if function["function_type"] != "scorer" {
            return Err(invalid(format!("function {:?} is not a scorer", scorer.name)));
        }
        functions.insert(
            scorer.name.clone(),
            Function {
                id: function["id"].as_str().unwrap().to_owned(),
                version: function["_xact_id"]
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| invalid(format!("scorer {:?} returned no version", scorer.name)))?
                    .to_owned(),
            },
        );
    }
    for experiment in selected {
        if snapshots.contains_key(&experiment.dataset) {
            continue;
        }
        let dataset = lookup(client, "dataset", &experiment.dataset, "dataset_name", &experiment.dataset)?;
        let id = dataset["id"].as_str().unwrap().to_owned();
        let source = crate::providers::braintrust::resources(model)
            .datasets
            .iter()
            .find(|d| d.name == experiment.dataset)
            .ok_or_else(|| invalid("missing dataset definition"))?;
        if source.external_id.as_ref().is_some_and(|expected| *expected != id) {
            return Err(invalid("external dataset identity mismatch"));
        }
        let (version, rows) = datasets::fetch_version(client, &id, source.version.clone()).map_err(Error::from)?;
        let rows = rows
            .into_values()
            .filter(|row| row["_object_delete"] != true)
            .collect::<Vec<_>>();
        if rows.is_empty() {
            return Err(invalid(format!("dataset {:?} has no rows", experiment.dataset)));
        }
        if let Some(review) = &source.approval {
            let ids = rows
                .iter()
                .map(|row| {
                    row["origin"]["id"]
                        .as_str()
                        .ok_or_else(|| invalid("reviewed case lacks log origin"))
                })
                .collect::<Result<_, _>>()?;
            let observations = super::project::observations(client, &ids).map_err(invalid)?;
            for row in &rows {
                let original = &observations[row["origin"]["id"].as_str().unwrap()];
                if original["scores"][review].as_f64() != Some(1.)
                    || original["expected"].is_null()
                    || original["expected"] != row["expected"]
                    || original["input"] != row["input"]
                {
                    return Err(invalid(
                        "review changed or case no longer approved, reconcile the dataset before running",
                    ));
                }
            }
        }
        if version.is_none() {
            return Err(invalid(format!(
                "dataset {:?} returned no snapshot version",
                experiment.dataset
            )));
        }
        let project = client.config().project_id.to_string();
        snapshots.insert(
            experiment.dataset.clone(),
            Snapshot {
                id,
                project,
                version,
                rows,
            },
        );
    }
    Ok(Dependencies { snapshots, functions })
}

fn prepare<'a>(
    model: &Model,
    selected: &[&'a Experiment],
    snapshots: &HashMap<String, Snapshot>,
    path: &Path,
    seed: u64,
    now: SystemTime,
) -> Result<Vec<Plan<'a>>, Error> {
    let mut uploads: HashMap<(String, String), String> = HashMap::new();
    selected
        .iter()
        .map(|experiment| {
            let snapshot = &snapshots[&experiment.dataset];
            if snapshot.rows.is_empty() {
                return Err(invalid(format!("dataset {:?} has no cases", experiment.dataset)));
            }
            // a row is the case that syncs to its id, and a row no case syncs to was added to the dataset by hand
            let dataset = crate::providers::braintrust::resources(model)
                .datasets
                .iter()
                .find(|dataset| dataset.name == experiment.dataset)
                .ok_or_else(|| invalid(format!("unknown dataset {:?}", experiment.dataset)))?;
            let cases = dataset.materialize(model).map_err(invalid)?;
            let declared = cases
                .iter()
                .enumerate()
                .map(|(position, case)| {
                    let id = datasets::row_id(&snapshot.project, &dataset.name, &case.name);
                    (id, (position, case.name.as_str()))
                })
                .collect::<HashMap<_, _>>();
            // cases come in the order declared and other rows after them by id, so a preview and a write place a row alike
            let mut rows = (snapshot.rows.iter())
                .map(|row| (declared.get(row["id"].as_str().unwrap_or("")).copied(), row))
                .collect::<Vec<_>>();
            rows.sort_by(|(left_case, left), (right_case, right)| {
                let place = |case: &Option<(usize, &str)>| case.map_or((true, 0), |(position, _)| (false, position));
                (place(left_case), left["id"].as_str()).cmp(&(place(right_case), right["id"].as_str()))
            });
            let mut results = Vec::new();
            for (index, (case, row)) in rows.into_iter().enumerate() {
                if row.get("input").is_none() {
                    return Err(invalid(format!("dataset row {} has no input", row["id"])));
                }
                if row
                    .get("metadata")
                    .is_some_and(|metadata| !metadata.is_object() && !metadata.is_null())
                    || row.get("tags").is_some_and(|tags| {
                        !tags.is_null() && tags.as_array().is_none_or(|tags| tags.iter().any(|tag| !tag.is_string()))
                    })
                {
                    return Err(invalid(format!("dataset row {} has invalid metadata or tags", row["id"])));
                }
                // a row is drawn by the name of its case, which a preview and a synced dataset share, and otherwise by its id
                let identity = match case {
                    Some((_, name)) => format!("{}/case/{name}", experiment.dataset),
                    None => format!("{}/{}", experiment.dataset, row["id"].as_str().unwrap_or("")),
                };
                let row_seed = seed ^ u64::from_le_bytes(data::stable_uuid(&identity).as_bytes()[..8].try_into().unwrap());
                let mut batch = data::generation::configured_result(
                    model,
                    experiment.task,
                    row,
                    index,
                    row_seed,
                    now,
                    &experiment.parameters,
                )
                .map_err(|error| Error::Context {
                    context: format!("experiment {:?}, row {}", experiment.name, row["id"]),
                    source: Box::new(error.into()),
                })?;
                batch.resolve_attachment_paths(path).map_err(Error::from)?;
                let mut reuse = HashMap::new();
                for attachment in &batch.attachments {
                    let identity = (attachment.path.clone(), attachment.content_type.clone());
                    if let Some(key) = uploads.get(&identity) {
                        reuse.insert(attachment.key.clone(), key.clone());
                    } else {
                        uploads.insert(identity, attachment.key.clone());
                    }
                }
                batch.reuse_attachments(&reuse);
                let events = serde_json::to_value(braintrust_data::Format.encode(&batch).map_err(Error::Format)?)
                    .map_err(Error::from)?["events"]
                    .as_array()
                    .unwrap()
                    .clone();
                results.push(ResultTrace {
                    row: row.clone(),
                    batch,
                    events,
                });
            }
            Ok(Plan {
                definition: experiment,
                dataset_id: snapshot.id.clone(),
                dataset_version: snapshot.version.clone(),
                results,
            })
        })
        .collect()
}

fn scores(value: &Value, fallback: &str) -> Result<Map<String, Value>, Error> {
    fn add(value: &Value, fallback: &str, scores: &mut Map<String, Value>) -> Result<(), Error> {
        if let Some(values) = value.as_array() {
            if values.is_empty() {
                return Err(invalid("scorer returned no scores"));
            }
            for value in values {
                add(value, fallback, scores)?;
            }
            return Ok(());
        }
        let (name, score) = if value.is_number() {
            (fallback, value)
        } else {
            (value["name"].as_str().unwrap_or(fallback), &value["score"])
        };
        if name.is_empty()
            || score
                .as_f64()
                .is_none_or(|score| !score.is_finite() || !(0.0..=1.0).contains(&score))
        {
            return Err(invalid(format!("scorer {fallback:?} returned an invalid score")));
        }
        if scores.insert(name.to_owned(), score.clone()).is_some() {
            return Err(invalid(format!("duplicate score name {name:?}")));
        }
        Ok(())
    }
    let mut result = Map::new();
    add(value, fallback, &mut result)?;
    Ok(result)
}

fn score(client: &Client, plans: &mut [Plan<'_>], functions: &HashMap<String, Function>) -> Result<(), Error> {
    for plan in plans {
        for result in &mut plan.results {
            let root = result.events[0].clone();
            let input = json!({"input":root["input"],"output":root["output"],"expected":root["expected"],"metadata":root.get("metadata").cloned().unwrap_or_else(|| json!({}))});
            let mut recorded = Map::new();
            for name in &plan.definition.scorers {
                let context = format!(
                    "experiment {:?}, row {}, scorer {name:?}",
                    plan.definition.name, result.row["id"]
                );
                let function = &functions[name];
                let payload = json!({"input":input,"stream":false,"version":function.version});
                let started = Instant::now();
                let response = client::checked(
                    client
                        .post(format!("/v1/function/{}/invoke", function.id))
                        .json(&payload)
                        .send()
                        .map_err(|error| Error::Context {
                            context: context.clone(),
                            source: Box::new(error.into()),
                        })?,
                    &context,
                )
                .map_err(Error::from)?;
                let returned = scores(&response, name).map_err(|error| Error::Context {
                    context: context.clone(),
                    source: Box::new(error),
                })?;
                for (name, value) in &returned {
                    if recorded.insert(name.clone(), value.clone()).is_some() {
                        return Err(invalid(format!("{context}: multiple scorers returned score {name:?}")));
                    }
                }
                let start = result
                    .events
                    .iter()
                    .filter_map(|event| event["metrics"]["end"].as_f64())
                    .fold(f64::NEG_INFINITY, f64::max);
                result.events.push(json!({
                    "id":Uuid::new_v4().to_string(), "span_id":Uuid::new_v4().to_string(), "root_span_id":root["root_span_id"], "span_parents":[root["span_id"]],
                    "span_attributes":{"name":name,"type":"score","purpose":"scorer"},
                    "input":input, "output":response, "scores":returned,
                    "metadata":{"function_id":function.id,"function_version":function.version},
                    "metrics":{"start":start,"end":start + started.elapsed().as_secs_f64()},
                }));
            }
            result.events[0]["scores"] = Value::Object(recorded);
        }
    }
    Ok(())
}

fn upload(
    client: &Client,
    plans: &[Plan<'_>],
    seed: u64,
    summaries: &mut Vec<Summary>,
    report: &mut dyn FnMut(Progress),
) -> Result<(), Error> {
    let run = Uuid::new_v4().to_string();
    let mut ids = HashMap::new();
    for plan in plans {
        let name = format!("{}-{}", plan.definition.name, &run[..8]);
        let context = format!("experiment {:?}, run {name:?}", plan.definition.name);
        let mut payload = json!({"project_id":client.config().project_id.to_string(),"name":name,"dataset_id":plan.dataset_id,"dataset_version":plan.dataset_version,"ensure_new":true,"metadata":{"synthetic":true,"bts_seed":seed,"bts_experiment":plan.definition.name,"bts_run":run}});
        if let Some(name) = &plan.definition.eval {
            payload["metadata"]["bts_eval"] = json!(name);
        }
        if plan
            .definition
            .parameters
            .as_object()
            .is_some_and(|values| !values.is_empty())
        {
            payload["metadata"]["bts_parameters"] = plan.definition.parameters.clone();
        }
        if let Some(description) = &plan.definition.description {
            payload["description"] = json!(description);
        }
        if let Some(baseline) = &plan.definition.baseline {
            payload["base_exp_id"] = json!(ids[baseline]);
        }
        let experiment = client::checked(
            client
                .post("/v1/experiment")
                .json(&payload)
                .send()
                .map_err(|error| Error::Context {
                    context: context.clone(),
                    source: Box::new(error.into()),
                })?,
            &format!("{context}: create experiment"),
        )
        .map_err(Error::from)?;
        let id = experiment["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid(format!("{context}: created experiment has no id")))?;
        ids.insert(plan.definition.name.clone(), id.to_owned());
        report(Progress::Created {
            name: name.clone(),
            id: id.to_owned(),
        });
        summaries.push(Summary {
            id: id.to_owned(),
            name,
            definition: plan.definition.name.clone(),
            status: Status::Incomplete,
            dataset_id: plan.dataset_id.clone(),
            dataset_version: plan.dataset_version.clone(),
        });
        let mut events = Vec::new();
        for result in &plan.results {
            let mut trace = result.events.clone();
            trace[0]["origin"] = json!({"object_type":"dataset","object_id":plan.dataset_id,"id":result.row["id"],"_xact_id":result.row["_xact_id"]});
            events.extend(trace);
        }
        writer::insert_events(
            client,
            &format!("{}/v1/experiment/{id}/insert", client.config().api_url.trim_end_matches('/')),
            &events,
        )
        .map_err(|error| Error::Context {
            context: format!("{context} (experiment {id}): insert results"),
            source: Box::new(error.into()),
        })?;
        let summary = summaries.last_mut().unwrap();
        summary.status = Status::Complete {
            results: plan.results.len(),
            spans: events.len(),
        };
    }
    tracing::info!(experiments = summaries.len(), "experiment write finished");
    Ok(())
}

impl From<datasets::Error> for Error {
    fn from(source: datasets::Error) -> Self {
        Self::Dataset(source)
    }
}
impl From<code::Error> for Error {
    fn from(source: code::Error) -> Self {
        Self::Build(source)
    }
}
impl From<client::Error> for Error {
    fn from(source: client::Error) -> Self {
        Self::Http(source)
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
impl From<serde_json::Error> for Error {
    fn from(source: serde_json::Error) -> Self {
        Self::Json(source)
    }
}
impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::InvalidData(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::braintrust::client::tests::{Reply, serve};

    const SOURCE: &str = r#"(old_root:task{name: "old"} {input: old.input, output: "wrong"});
(old:agent {input: "fallback", output: old_root.output});
(old)-|:control|->(old_root);
(new_root:task{name: "new"} {input: new.input, output: new_root.input});
(new:agent {input: "fallback", output: new_root.output});
(new)-|:control|->(new_root);
(dataset_cases_local:case{name: "local"} {input: "local value"});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_local)]});
("quality":scorer {score: context.input == context.output ? 1 : 0});
(experiment_fixed:experiment{name: "fixed"} {dataset: (dataset_cases), task: (new_root), scorers: [("quality")], baseline: (experiment_baseline)});
(experiment_baseline:experiment{name: "baseline"} {dataset: (dataset_cases), task: (old_root), scorers: [("quality")]});"#;

    fn body(request: &str) -> Value {
        serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    }

    #[test]
    fn selection_is_strict_and_orders_selected_baselines_first() {
        let model = crate::providers::braintrust::mocking::compile(SOURCE).unwrap();
        let selected = select(
            &model,
            &["experiment.fixed".parse().unwrap(), "experiment.baseline".parse().unwrap()],
        )
        .unwrap();
        assert_eq!(
            selected.iter().map(|experiment| experiment.name.as_str()).collect::<Vec<_>>(),
            ["baseline", "fixed"]
        );
        let selected = select(&model, &["experiment.baseline".parse().unwrap()]).unwrap();
        assert_eq!(selected.len(), 1);
        assert!(select(&model, &["experiment.fixed".parse().unwrap()]).is_err());
        assert!(select(&model, &["experiment.missing".parse().unwrap()]).is_err());
        assert!(select(&model, &["dataset.cases".parse().unwrap()]).is_err());
    }

    #[test]
    fn validates_numeric_named_and_multiple_scorer_results() {
        assert_eq!(
            scores(&json!(0.5), "fallback").unwrap(),
            Map::from_iter([("fallback".to_owned(), json!(0.5))])
        );
        assert_eq!(
            scores(
                &json!({"name":"quality","score":1,"metadata":{"reason":"correct"}}),
                "fallback"
            )
            .unwrap()["quality"],
            1
        );
        assert_eq!(
            scores(&json!([{"name":"a","score":0},{"name":"b","score":1}]), "fallback")
                .unwrap()
                .len(),
            2
        );
        for value in [
            json!(null),
            json!([]),
            json!(1.1),
            json!(-0.1),
            json!({"error":"failed"}),
            json!({"score":"1"}),
            json!([{"name":"a","score":0},{"name":"a","score":1}]),
        ] {
            assert!(scores(&value, "fallback").is_err(), "{value}");
        }
    }

    #[test]
    fn reuses_attachment_uploads_across_cases_and_experiments() {
        let source = SOURCE
            .replace("output: \"wrong\"", "output: attachment(\"photo.png\", \"image/png\")")
            .replace("output: new_root.input", "output: attachment(\"photo.png\", \"image/png\")");
        let model = crate::providers::braintrust::mocking::compile(&source).unwrap();
        let selected = select(&model, &[]).unwrap();
        let snapshots = HashMap::from([(
            "cases".to_owned(),
            Snapshot {
                project: "project".to_owned(),
                id: "dataset".to_owned(),
                version: Some("10".to_owned()),
                rows: vec![json!({"id":"one","input":"one"}), json!({"id":"two","input":"two"})],
            },
        )]);
        let plans = prepare(&model, &selected, &snapshots, Path::new("shape.bt"), 42, SystemTime::now()).unwrap();
        let uploads = plans
            .iter()
            .flat_map(|plan| &plan.results)
            .flat_map(|result| result.batch.attachments.iter())
            .collect::<Vec<_>>();
        assert_eq!(uploads.len(), 1);
        for result in plans.iter().flat_map(|plan| &plan.results) {
            assert_eq!(result.events[0]["output"]["key"], uploads[0].key);
        }
    }

    #[test]
    fn scorer_failure_prevents_experiment_creation() {
        let model = crate::providers::braintrust::mocking::compile(SOURCE).unwrap();
        let selected = select(&model, &["experiment.baseline".parse().unwrap()]).unwrap();
        let snapshots = HashMap::from([(
            "cases".to_owned(),
            Snapshot {
                project: "project".to_owned(),
                id: "dataset".to_owned(),
                version: Some("10".to_owned()),
                rows: vec![json!({"id":"one","input":"one"})],
            },
        )]);
        let mut plans = prepare(&model, &selected, &snapshots, Path::new("shape.bt"), 42, SystemTime::now()).unwrap();
        let functions = HashMap::from([(
            "quality".to_owned(),
            Function {
                id: "scorer".to_owned(),
                version: "20".to_owned(),
            },
        )]);
        let (client, requests) = serve(vec![Reply::json(json!({"error":"scorer failed"}))]);
        let error = score(&client, &mut plans, &functions).unwrap_err().to_string();
        assert!(error.contains("experiment \"baseline\""));
        assert!(error.contains("row \"one\""));
        assert!(error.contains("scorer \"quality\""));
        let requests = requests.into_iter().collect::<Vec<_>>();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with("POST /v1/function/scorer/invoke "));
    }

    #[test]
    fn invokes_scorers_and_uploads_linked_baseline_results_from_remote_rows() {
        let model = crate::providers::braintrust::mocking::compile(SOURCE).unwrap();
        let selected = select(
            &model,
            &["experiment.fixed".parse().unwrap(), "experiment.baseline".parse().unwrap()],
        )
        .unwrap();
        let (client, requests) = serve(vec![
            Reply::json(
                json!({"objects":[{"id":"function","project_id":"$PROJECT","slug":"quality","function_type":"scorer","_xact_id":"20"}]}),
            ),
            Reply::json(json!({"objects":[{"id":"dataset","project_id":"$PROJECT","name":"cases"}]})),
            Reply::json(
                json!({"events":[{"id":"reviewed","input":"reviewed input","expected":"reviewed input","metadata":{"reviewed":true},"_xact_id":"10"}]}),
            ),
            Reply::json(json!({"name":"quality","score":0})),
            Reply::json(json!({"name":"quality","score":1,"metadata":{"reason":"matched"}})),
            Reply::json(json!({"id":"baseline-id"})),
            Reply::json(json!({"row_ids":["root","scorer"]})),
            Reply::json(json!({"id":"fixed-id"})),
            Reply::json(json!({"row_ids":["root","scorer"]})),
        ]);
        let Dependencies { snapshots, functions } = dependencies(&client, &model, &selected).unwrap();
        let mut plans = prepare(&model, &selected, &snapshots, Path::new("shape.bt"), 42, SystemTime::now()).unwrap();
        score(&client, &mut plans, &functions).unwrap();
        let mut summaries = Vec::new();
        upload(&client, &plans, 42, &mut summaries, &mut |_| {}).unwrap();
        assert_eq!(summaries.len(), 2);
        let requests = requests.into_iter().collect::<Vec<_>>();
        assert_eq!(requests.len(), 9);
        let baseline_score = body(&requests[3]);
        assert!(requests[3].starts_with("POST /v1/function/function/invoke "));
        assert_eq!(baseline_score["version"], "20");
        assert_eq!(baseline_score["input"]["input"], "reviewed input");
        assert_eq!(baseline_score["input"]["output"], "wrong");
        assert_eq!(body(&requests[4])["input"]["output"], "reviewed input");
        let baseline_create = body(&requests[5]);
        assert_eq!(baseline_create["dataset_id"], "dataset");
        assert_eq!(baseline_create["dataset_version"], "10");
        assert_eq!(baseline_create["metadata"]["synthetic"], true);
        let fixed_create = body(&requests[7]);
        assert_eq!(fixed_create["base_exp_id"], "baseline-id");
        let results = body(&requests[8]);
        assert_eq!(results["events"][0]["scores"]["quality"], 1);
        assert_eq!(results["events"][0]["origin"]["id"], "reviewed");
        assert_eq!(results["events"][0]["origin"]["_xact_id"], "10");
        assert_eq!(results["events"][1]["span_attributes"]["type"], "score");
        assert_eq!(results["events"][1]["span_attributes"]["purpose"], "scorer");
        assert_eq!(results["events"][1]["output"]["metadata"]["reason"], "matched");
        assert_eq!(results["events"][1]["span_parents"], json!([results["events"][0]["span_id"]]));
    }

    #[test]
    fn retry_capture_replays_only_the_reached_input() {
        let source = r#"
(service:agent {input:[{id:"initial",attempt:1},{id:"retry",attempt:2}],output:main.output});
(service)-|:control|->(main:task {input:service.input,output:"done"});
(main)=|:each{items:main.input}|=>[
    -|:calls|->(lookup:tool {input:context.item,output:self.input.attempt}),
];
(lookup)-|:control{guard:lookup.output > 1}|->(save:case{capture:(lookup)} {key:lookup.input.id,expected:2});
(retries:dataset {flows:[(service)]});
(replay:agent {input:{attempt:0},output:answer.output});
(replay)-|:control|->(answer:task {input:replay.input,output:self.input.attempt});
(match_score:scorer {score:context.output == context.expected ? 1:0});
(run_retry:experiment {task:(replay),dataset:(retries),scorers:[(match_score)]});
"#;
        let compile = crate::providers::braintrust::mocking::compile;
        let model = compile(source).unwrap();
        let result = preview(
            Request {
                model: &model,
                path: Path::new("."),
                selectors: &[],
                seed: 1,
                now: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(7200),
            },
            None,
        )
        .unwrap();
        let rows = result["experiments"][0]["results"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        let event = &rows[0]["events"][0];
        assert_eq!(event["input"]["id"], "retry");
        assert_eq!(event["output"], 2);
        assert_eq!(event["metadata"]["bts_occurrence"]["iterations"], json!([1]));
        assert!(compile(&source.replace("task:(replay)", "task:(lookup)")).is_err());
        assert!(compile(&source.replace("key:lookup.input.id,", "")).is_err());
    }

    #[test]
    fn approved_delays_compare_the_same_parcels_after_reordering() {
        let source = r#"
(app:agent {parameters:{policy:"check"},choices:{policy:["promise","check"]},input:{id:"A",days:2},output:root.output});
(app)-|:control|->(root:task {input:app.input,output:app.parameters.policy == "check" && app.input.days > 0 ? "delayed" : "tomorrow"});
(batch:vertex {rows:[{id:"A",days:2,verified:true},{id:"B",days:1,verified:false},{id:"C",days:0,verified:true}]});
(batch)=|:each{items:batch.rows}|=>[-|:control|->(check:vertex {item:context.item})];
(check)-|:control{guard:check.item.days > 0}|->(decision:feedback{flow:(batch)} {
    review:(approval),row:check.item.id,category:check.item.verified ? "approve" : "reject",
    comment:format("verify delay on {}",check.item.id)
});
(approval:review {type:"categorical",categories:{reject:0,approve:1}});
(decision)-|:control{guard:decision.category == "approve"}|->(accepted:case {
    origin:decision.row,key:decision.row,input:check.item,expected:check.item.days > 0 ? "delayed" : "tomorrow"
});
(approved:dataset {flows:[(batch)]});
(checkscore:scorer {score:context.output == context.expected ? 1 : 0});
(compare:eval {task:(app),dataset:(approved),scorers:[(checkscore)],parameters:{policy:"promise"}});
(first:experiment {eval:(compare)});
(second:experiment {eval:(compare),baseline:(first),parameters:{policy:"check"}});
"#;
        let compare = |source: &str| {
            let model = crate::providers::braintrust::mocking::compile(source).unwrap();
            let result = preview(
                Request {
                    model: &model,
                    path: Path::new("."),
                    selectors: &[],
                    seed: 7,
                    now: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(7200),
                },
                None,
            )
            .unwrap();
            let mut ids = std::collections::BTreeMap::new();
            let experiments = &result["experiments"];
            let first = experiments[0]["results"].as_array().unwrap();
            let second = experiments[1]["results"].as_array().unwrap();
            assert_eq!(first.len(), second.len());
            for (a, b) in first.iter().zip(second) {
                assert_eq!(a["case_id"], b["case_id"]);
                let before = &a["events"][0];
                let after = &b["events"][0];
                assert_eq!(before["input"], after["input"]);
                assert_eq!(before["output"], "tomorrow");
                assert_eq!(after["output"], "delayed");
                assert_eq!(after["output"], after["expected"]);
                ids.insert(before["input"]["id"].as_str().unwrap().to_owned(), a["case_id"].clone());
            }
            ids
        };
        let first = compare(source);
        assert_eq!(first.len(), 1);
        let more = source.replace("days:0", "days:3");
        let both = compare(&more);
        assert_eq!(both.len(), 2);
        assert_eq!(first["A"], both["A"]);
        let reordered = more.replace(
            r#"[{id:"A",days:2,verified:true},{id:"B",days:1,verified:false},{id:"C",days:3,verified:true}]"#,
            r#"[{id:"C",days:3,verified:true},{id:"B",days:1,verified:false},{id:"A",days:2,verified:true}]"#,
        );
        assert_ne!(more, reordered);
        assert_eq!(both, compare(&reordered));
        // New customers inherit the same path. No review, case or eval changes.
        let family=source.replace(r#"(batch:vertex {rows:[{id:"A",days:2,verified:true},{id:"B",days:1,verified:false},{id:"C",days:0,verified:true}]});"#,r#"
+(customer:vertex {id:{type:"string"},days:{type:"number"},verified:{type:"boolean"}});
+(member:vertex)-|:extends|->(customer);
(existing:customer {id:"A",days:2,verified:true});
(batch:vertex {rows:/:all {select:{id:c.id,days:c.days,verified:c.verified}} (c:customer)/});"#);
        assert_eq!(compare(&family), first);
        let with_member = compare(&format!(r#"{family} (newcomer:member {{id:"D",days:1,verified:true}});"#));
        assert_eq!(with_member.len(), 2);
        assert_eq!(with_member["A"], first["A"]);
        assert!(with_member.contains_key("D"));
    }

    #[test]
    fn configurations_are_scoped_to_each_experiment() {
        let source = r#"
(app:agent {parameters:{mode:"plain"},choices:{mode:["plain","short","long"]},input:"hello",output:root.output});
(app)-|:control|->(root:task {input:app.input,output:app.parameters.mode});
(example:case {input:"question"});
(samples:dataset {cases:[(example)]});
(check:scorer {score:1});
(compare:eval {task:(app),dataset:(samples),scorers:[(check)],parameters:{mode:"short"}});
(first:experiment {eval:(compare)});
(second:experiment {eval:(compare),parameters:{mode:"long"}});
"#;
        let compile = crate::providers::braintrust::mocking::compile;
        let model = compile(source).unwrap();
        let result = preview(
            Request {
                model: &model,
                path: Path::new("."),
                selectors: &[],
                seed: 1,
                now: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(7200),
            },
            None,
        )
        .unwrap();
        for (index, mode) in ["short", "long"].iter().enumerate() {
            let experiment = &result["experiments"][index];
            assert_eq!(experiment["parameters"]["mode"], *mode);
            assert_eq!(experiment["results"][0]["events"][0]["output"], *mode);
        }
        assert!(compile(&source.replace("mode:\"long\"", "mode:\"invalid\"")).is_err());
    }

    #[test]
    fn a_preview_draws_what_a_write_draws_from_the_synced_rows() {
        // the task samples and reads its place in the run, so a row drawn or placed differently would show
        let source = r#"(root:task{name: "answer"} {input: answer.input, output: {code: hex(8), place: context.trace_index, said: root.input}});
(answer:agent {input: "fallback", output: root.output});
(answer)-|:control|->(root);
(first:case{name: "first"} {input: hex(6)});
(second:case{name: "second"} {input: hex(6)});
(batch:vertex)-|:control|->(third:case {input: hex(6)});
(cases:dataset{name: "cases"} {cases: [(first), (second)],flows:[(batch)]});
("quality":scorer {score: 1});
(run:experiment{name: "run"} {dataset: (cases), task: (root), scorers: [("quality")]});"#;
        let model = crate::providers::braintrust::mocking::compile(source).unwrap();
        let now = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(7200);
        let path = Path::new("shape.bt");
        let preview = preview(
            Request {
                model: &model,
                path,
                selectors: &[],
                seed: 42,
                now,
            },
            None,
        )
        .unwrap();
        let previewed = preview["experiments"][0]["results"].as_array().unwrap();
        // the rows as a project holds them: under its own ids, in the order of those ids, with one added by hand
        let dataset = &crate::providers::braintrust::resources(&model).datasets[0];
        let mut rows = datasets::preview_rows(dataset, &model, path, now).unwrap();
        for (row, case) in rows.iter_mut().zip(dataset.materialize(&model).unwrap().iter()) {
            row["id"] = json!(datasets::row_id("project-1", &dataset.name, &case.name));
        }
        rows.push(json!({"id": "added-by-hand", "input": "typed in"}));
        rows.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
        let snapshot = Snapshot {
            id: "dataset".to_owned(),
            project: "project-1".to_owned(),
            version: Some("10".to_owned()),
            rows,
        };
        let selected = select(&model, &[]).unwrap();
        let snapshots = HashMap::from([("cases".to_owned(), snapshot)]);
        let plans = prepare(&model, &selected, &snapshots, path, 42, now).unwrap();
        let written = &plans[0].results;
        assert_eq!(written.len(), 4);
        // a span id is made new on every run, and everything else is drawn
        let drawn = |events: &Value| {
            let mut events = events.clone();
            for event in events.as_array_mut().unwrap() {
                for key in ["id", "span_id", "root_span_id", "span_parents"] {
                    event.as_object_mut().unwrap().remove(key);
                }
            }
            events
        };
        let mut codes = HashSet::new();
        for (index, (written, previewed)) in written.iter().zip(previewed).enumerate() {
            assert_eq!(drawn(&json!(written.events)), drawn(&previewed["events"]), "row {index}");
            assert_eq!(written.events[0]["output"]["place"], index);
            assert_eq!(written.events[0]["output"]["said"], written.row["input"]);
            codes.insert(written.events[0]["output"]["code"].as_str().unwrap().to_owned());
        }
        assert_eq!(codes.len(), 3);
        // the row no case syncs to comes last and is drawn by its id
        assert_eq!(written[3].row["id"], "added-by-hand");
        assert_eq!(written[3].events[0]["output"]["place"], 3);
    }

    #[test]
    fn missing_deployed_scorer_fails_before_creating_any_experiment() {
        let model = crate::providers::braintrust::mocking::compile(SOURCE).unwrap();
        let selected = select(&model, &[]).unwrap();
        let (client, requests) = serve(vec![Reply::json(json!({"objects":[]}))]);
        assert!(dependencies(&client, &model, &selected).is_err());
        assert!(requests.recv().unwrap().starts_with("GET /v1/function?"));
    }

    #[test]
    fn failed_insert_reports_completed_and_incomplete_experiments() {
        let model = crate::providers::braintrust::mocking::compile(SOURCE).unwrap();
        let selected = select(&model, &[]).unwrap();
        let snapshots = HashMap::from([(
            "cases".to_owned(),
            Snapshot {
                project: "project".to_owned(),
                id: "dataset".to_owned(),
                version: Some("10".to_owned()),
                rows: vec![json!({"id":"one","input":"question","_xact_id":"10"})],
            },
        )]);
        let plans = prepare(&model, &selected, &snapshots, Path::new("shape.bt"), 42, SystemTime::now()).unwrap();
        let (client, requests) = serve(vec![
            Reply::json(json!({"id":"baseline-id"})),
            Reply::json(json!({"row_ids":["root"]})),
            Reply::json(json!({"id":"fixed-id"})),
            Reply {
                status: 400,
                body: "invalid event".to_owned(),
                headers: String::new(),
            },
        ]);
        let mut summaries = Vec::new();
        let error = upload(&client, &plans, 42, &mut summaries, &mut |_| {})
            .unwrap_err()
            .to_string();
        assert!(error.contains("experiment \"fixed\""));
        assert!(error.contains("fixed-id"));
        assert!(error.contains("insert results"));
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].id, "baseline-id");
        assert!(matches!(summaries[0].status, Status::Complete { results: 1, .. }));
        assert_eq!(summaries[1].id, "fixed-id");
        assert_eq!(summaries[1].status, Status::Incomplete);
        let encoded = serde_json::to_value(&summaries).unwrap();
        assert_eq!(encoded[0]["status"], "complete");
        assert_eq!(encoded[0]["results"], 1);
        assert_eq!(encoded[1]["status"], "incomplete");
        assert!(encoded[1].get("results").is_none());
        assert_eq!(requests.into_iter().count(), 4);
    }
}

#[cfg(test)]
mod experiment_tests {
    use crate::mocking::data::Value;
    use crate::mocking::data::{case_data, experiment_result, *};
    use crate::providers::braintrust::resources;
    use serde_json::json;
    use std::time::{Duration, SystemTime};

    fn text(value: &Option<Value>) -> Option<&str> {
        value.as_ref()?.as_str()
    }

    #[test]
    fn materializes_fields_from_a_resolved_case_source() {
        let model = crate::providers::braintrust::mocking::compile(
            r#"+(support_task:vertex {source: {type: "any"}})-|:extends|->(task);
(support_root:support_task{name: "support"} {input: support.input, source: (support_root)});
(lookup:task{name: "lookup"} {output: "answer"});
(support:agent {input: "question", output: null});
(support)-|:control|->(support_root)-|:calls|->(lookup);
(dataset_cases_whole:case{name: "whole"} {source: support_root.source});
(dataset_cases_span:case{name: "span"} {source: (lookup)});
(dataset_cases_fields:case{name: "fields"} {input: support_root.source.input, expected: lookup.output});
(dataset_cases_group:case{name: "group"} {traces: [support_root.source , (support_root)]});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_whole), (dataset_cases_span), (dataset_cases_fields), (dataset_cases_group)]});"#,
        )
        .unwrap();
        let batch = case_data(&model, &resources(&model).datasets[0].cases[2], 3).unwrap();
        assert_eq!(
            batch.events[0].input,
            Some(json!({"input":"question","expected":"answer"}).into())
        );
    }

    #[test]
    fn selected_task_evaluates_only_used_dependencies() {
        let model = crate::providers::braintrust::mocking::compile(
            r#"
(workflow:agent {input: "outer", output: null});
(workflow)-|:control|->(root:task {input: workflow.input});
(root)=|:each{items: 0..1 / range(0, 0)}|=>[-|:calls|->(unused:tool {output: "unused"})];
(root)-|:calls|->(selected:task{name: "answer"} {
 input: "fallback", output: self.input == "use" ? details.output : "no dependency"
})-|:calls|->(first:llm {output: second.output})-|:control|->(second:llm {output: "reply"});
(context_agent:agent {input: null, output: null});
(context_agent)-|:control|->(details:task {input: context_agent.input, output: "support context"});
(details)=|:each{items: 0..1 / range(0, 0)}|=>[-|:calls|->(context_unused:tool {output: "unused"})];

(one:case {input: "question"});
(cases:dataset {cases: [(one)]});
(s:scorer {score: 1});
(e:experiment {dataset: (cases), task: (selected), scorers: [(s)]});
"#,
        )
        .unwrap();
        for (input, expected) in [("use", "support context"), ("skip", "no dependency")] {
            let batch = experiment_result(
                &model,
                resources(&model).experiments[0].task,
                &json!({"input":input}),
                0,
                42,
                SystemTime::now(),
            )
            .unwrap();
            let events = &batch.events;
            assert_eq!(events.len(), 3);
            assert_eq!(text(&events[0].output), Some(expected));
            assert_eq!(events[1].name, "first");
            assert_eq!(events[2].name, "second");
            assert_eq!(events[1].output, events[2].output);
        }
    }

    #[test]
    fn selected_trace_skips_unrelated_errors_but_reports_used_dependency_errors() {
        let source = r#"
(good:agent {input: "fallback", output: selected.output});
(good)-|:control|->(selected:task {input: good.input, output: "ok"});
(bad:agent {input: null, output: bad_root.output});
(bad)-|:control|->(bad_root:task {input: bad.input, output: 1 / range(0, 0)});

(one:case {input: "question"});
(cases:dataset {cases: [(one)]});
(s:scorer {score: 1});
(e:experiment {dataset: (cases), task: (selected), scorers: [(s)]});
"#;
        let model = crate::providers::braintrust::mocking::compile(source).unwrap();
        assert!(
            experiment_result(
                &model,
                resources(&model).experiments[0].task,
                &json!({"input":"question"}),
                0,
                42,
                SystemTime::now(),
            )
            .is_ok()
        );
        let model =
            crate::providers::braintrust::mocking::compile(&source.replace("output: \"ok\"", "output: bad_root.output"))
                .unwrap();
        let error = experiment_result(
            &model,
            resources(&model).experiments[0].task,
            &json!({"input":"question"}),
            0,
            42,
            SystemTime::now(),
        )
        .unwrap_err();
        assert!(matches!(error, Error::Plan(error) if error.kind() == EvaluationErrorKind::DivisionByZero));
    }

    #[test]
    fn a_task_longer_than_a_second_is_an_experiment_result_that_ends_now() {
        let source = r#"
(slow:agent {input: "fallback", output: answer.output});
(slow)-|:control|->(answer:task {input: slow.input, output: "ok", duration: 0.2})
    -|:calls|->(first:tool{name: "first"} {output: 1, duration: 1.5})
        -|:control|->(second:tool{name: "second"} {output: 2, duration: 1.5});

(one:case {input: "question"});
(cases:dataset {cases: [(one)]});
(s:scorer {score: 1});
(e:experiment {dataset: (cases), task: (answer), scorers: [(s)]});
"#;
        let model = crate::providers::braintrust::mocking::compile(source).unwrap();
        let now = SystemTime::now();
        let batch = experiment_result(
            &model,
            resources(&model).experiments[0].task,
            &json!({"input":"question"}),
            0,
            42,
            now,
        )
        .unwrap();
        let root = batch.events.iter().find(|event| event.span_parents.is_empty()).unwrap();
        let length = root.end.duration_since(root.start).unwrap();
        assert!(length > Duration::from_secs(3), "{length:?}");
        assert!(now.duration_since(root.end).unwrap() < Duration::from_millis(200));
    }

    #[test]
    fn dataset_fields_drive_selected_subtree_and_preserve_original_scopes() {
        let model = crate::providers::braintrust::mocking::compile(
            r#"+(text_task:vertex {input: {type: "string"}})-|:extends|->(task);
+(text_tool:vertex {output: {type: "string"}})-|:extends|->(tool);
(workflow_root:task{name: "workflow"} {input: workflow.input, local: {context: "root variable"}});
(context_node:text_tool{name: "context"} {output: workflow_root.local.context});
(answer:text_task{name: "answer"} {input: "task fallback", expected: "task expectation", metadata: {tier: "free", channel: "chat"}, output: "${self.input}/${trim(self.expected)}/${trim(self.metadata.tier)}/${context_node.output}"});
(reply:llm{name: "reply"} {input: answer.input, output: answer.output});
(quality:scorer{name: "quality"} {score: 0});
(workflow:agent {input: "outer fallback", output: null});
(workflow)-|:control|->(workflow_root)-|:calls|->(context_node)-|:control|->(answer)-|:calls|->(reply)-|:control|->(quality);
(dataset_cases_one:case{name: "one"} {input: "dataset input"});
(dataset_cases:dataset{name: "cases"} {cases: [(dataset_cases_one)]});
(quality_function:scorer{name: "quality"} {score: 1});
(experiment_e:experiment{name: "e"} {dataset: (dataset_cases), task: (answer), scorers: [(quality_function)]});"#,
        )
        .unwrap();
        let row = json!({"input":"dataset input", "expected":"dataset expectation", "metadata":{"tier":"enterprise"}, "tags":["regression"]});
        let batch = experiment_result(&model, resources(&model).experiments[0].task, &row, 0, 42, SystemTime::now()).unwrap();
        let events = &batch.events;
        assert_eq!(events.len(), 2);
        assert_eq!(text(&events[0].input), Some("dataset input"));
        assert_eq!(
            text(&events[0].output),
            Some("dataset input/dataset expectation/enterprise/root variable")
        );
        assert_eq!(events[0].metadata.as_ref().unwrap()["channel"].as_str(), Some("chat"));
        assert_eq!(events[0].tags.as_ref(), ["regression"]);
        assert_eq!(text(&events[1].input), Some("dataset input"));
        assert_eq!(events[1].output, events[0].output);
        assert!(events[0].span_parents.is_empty());
        assert_eq!(events[1].span_parents.as_ref(), std::slice::from_ref(&events[0].span_id));
        assert!(events.iter().all(|event| event.scores.is_none()));
    }

    #[test]
    fn whole_trace_generation_uses_dataset_input_and_dynamic_children() {
        let model = crate::providers::braintrust::mocking::compile(
            r#"
(t:agent {input: "fallback", output: selected.output});
(t)-|:control|->(selected:task {input: t.input, output: self.input});
(selected)=|:each{items: 0..1}|=>[-|:calls|->(lookup:tool {input: selected.input, output: context.index})];

(one:case {input: "question"});
(cases:dataset {cases: [(one)]});
(s:scorer {score: 1});
(e:experiment {dataset: (cases), task: (selected), scorers: [(s)]});
"#,
        )
        .unwrap();
        let batch = experiment_result(
            &model,
            resources(&model).experiments[0].task,
            &json!({"input":"question"}),
            0,
            1,
            SystemTime::now(),
        )
        .unwrap();
        assert_eq!(batch.events.len(), 3);
        assert_eq!(text(&batch.events[0].output), Some("question"));
        assert_eq!(text(&batch.events[1].input), Some("question"));
        assert_eq!(text(&batch.events[2].input), Some("question"));
        assert_eq!(batch.events[0].expected, Some(Value::Null));
    }
}
