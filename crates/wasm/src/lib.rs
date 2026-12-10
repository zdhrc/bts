//! The browser interface of bts: checking, generating, writing and building from a shape.
use bts_core::providers::{CodeProvider as _, Contributor as _, Provider as _, With, braintrust, time, world};
use serde::{Serialize, Serializer, ser::SerializeStruct};
use wasm_bindgen::prelude::*;

// the one place this crate names its providers, operations reach them through the provider traits
// braintrust lowers and delivers, world adds its kinds and functions, and time says when traces begin
const PROVIDER: With<With<braintrust::Provider, world::Bundle>, time::Bundle> =
    With(With(braintrust::PROVIDER, world::Bundle), time::Bundle);

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = r#"
export type ModuleSource = string | Record<string, string>;
export interface Diagnostic {
  phase: "lexing" | "parsing" | "validation" | "generation";
  message: string;
  source?: string;
  range: { start: number; end: number };
}
export interface ValidationResult { valid: boolean; diagnostics: Diagnostic[] }
export interface OperationError {
  stage: string;
  message: string;
  diagnostics: Diagnostic[];
  details?: unknown;
}
export type OperationResult<T> = { ok: true; value: T } | { ok: false; error: OperationError };
export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };
export interface GenerateOptions {
  count?: number;
  rate_per_second?: number;
  over_ms?: number;
  offset_ms?: number;
  start_ms?: number;
  until_ms?: number;
  seed: string;
  distribution?: string;
  filter?: string;
  id_prefix?: string;
}
// path is the file an author wrote, and is absent for an attachment that is not a local file
export interface AttachmentDescriptor { path?: string; filename: string; content_type: string; key: string }
export interface GenerateOutput {
  provider: "braintrust";
  seed: string;
  trace_count: number;
  event_count: number;
  payload: { events: { [key: string]: JsonValue }[] };
  attachments: AttachmentDescriptor[];
}
export type GenerateResult = OperationResult<GenerateOutput>;
"#;

#[derive(Serialize)]
struct OperationError {
    stage: &'static str,
    message: String,
    diagnostics: Vec<WebDiagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<serde_json::Value>,
}

impl OperationError {
    fn new(stage: &'static str, message: impl ToString) -> Self {
        Self {
            stage,
            message: message.to_string(),
            diagnostics: Vec::new(),
            details: None,
        }
    }
}

fn serialize(value: &impl Serialize) -> Result<JsValue, JsValue> {
    fn check_numbers(value: &serde_json::Value) -> Result<(), JsValue> {
        match value {
            serde_json::Value::Number(number) => {
                if number.as_u64().is_some_and(|n| n > 9_007_199_254_740_991)
                    || number.as_i64().is_some_and(|n| n < -9_007_199_254_740_991)
                {
                    return Err(JsValue::from_str(
                        "result contains an integer outside JavaScript's safe range",
                    ));
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    check_numbers(value)?;
                }
            }
            serde_json::Value::Object(values) => {
                for value in values.values() {
                    check_numbers(value)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let value = serde_json::to_value(value).map_err(|error| JsValue::from_str(&error.to_string()))?;
    check_numbers(&value)?;
    // parsing JSON preserves authored keys such as __proto__ as own properties
    js_sys::JSON::parse(&value.to_string())
}

fn operation<T: Serialize>(result: Result<T, OperationError>) -> Result<JsValue, JsValue> {
    #[derive(Serialize)]
    struct Success<T> {
        ok: bool,
        value: T,
    }
    #[derive(Serialize)]
    struct Failure {
        ok: bool,
        error: OperationError,
    }
    match result {
        Ok(value) => match serialize(&Success { ok: true, value }) {
            Ok(value) => Ok(value),
            Err(error) => serialize(&Failure {
                ok: false,
                error: OperationError::new(
                    "serialize",
                    error
                        .as_string()
                        .unwrap_or_else(|| "result cannot be represented in JavaScript".to_owned()),
                ),
            }),
        },
        Err(error) => serialize(&Failure { ok: false, error }),
    }
}

fn options<T: serde::de::DeserializeOwned>(value: JsValue) -> Result<T, OperationError> {
    serde_wasm_bindgen::from_value(value).map_err(|error| OperationError::new("options", error))
}

struct Module {
    files: Vec<(String, String)>,
    named: bool,
}

impl Module {
    fn from_js(value: JsValue) -> Result<Self, JsValue> {
        if let Some(text) = value.as_string() {
            return Ok(Self::single(&text));
        }
        if !value.is_object() || js_sys::Array::is_array(&value) {
            return Err(JsValue::from_str(
                "expected source text or an object mapping filenames to source text",
            ));
        }
        let object = js_sys::Object::from(value);
        let mut files = Vec::new();
        for key in js_sys::Object::keys(&object).iter() {
            let name = key.as_string().expect("object keys are strings");
            let text = js_sys::Reflect::get(&object, &key)?
                .as_string()
                .ok_or_else(|| JsValue::from_str(&format!("expected source text for {name}")))?;
            files.push((name, text));
        }
        if files.is_empty() {
            return Err(JsValue::from_str("a module needs at least one source file"));
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(Self { files, named: true })
    }

    fn single(text: &str) -> Self {
        Self {
            files: vec![("input.bt".into(), text.into())],
            named: false,
        }
    }

    fn validate(&self) -> Result<bts_lang::Model, bts_lang::Diags> {
        let files: Vec<_> = self
            .files
            .iter()
            .map(|(name, text)| bts_lang::semantics::Source { name, text })
            .collect();
        PROVIDER.validate_declared(&files, false)
    }

    fn prepare(&self, stage: &'static str) -> Result<bts_core::mocking::Model, OperationError> {
        let model = self.validate().map_err(|errors| self.invalid(errors))?;
        PROVIDER.prepare(&model).map_err(|errors| self.unsupported(stage, errors))
    }

    fn diagnostic(&self, diag: bts_lang::Diag) -> WebDiagnostic {
        let index = diag.r#where.source;
        let file = if let Some((name, _)) = self.files.get(index) {
            self.named.then(|| name.clone())
        } else {
            PROVIDER
                .schema()
                .module_definition(self.files.len(), index)
                .map(|source| source.name.to_owned())
        };
        WebDiagnostic { diag, file }
    }

    fn unsupported(&self, stage: &'static str, diagnostics: bts_lang::Diags) -> OperationError {
        OperationError {
            stage,
            message: format!("this graph is unsupported by {stage}"),
            diagnostics: diagnostics.into_iter().map(|d| self.diagnostic(d)).collect(),
            details: None,
        }
    }

    fn invalid(&self, diagnostics: bts_lang::Diags) -> OperationError {
        OperationError {
            stage: "compile",
            message: "source is invalid".to_owned(),
            diagnostics: diagnostics.into_iter().map(|d| self.diagnostic(d)).collect(),
            details: None,
        }
    }
}

/// Returns the shared language reference, including rules, examples, and versions.
#[wasm_bindgen(unchecked_return_type = "JsonValue")]
pub fn spec() -> Result<JsValue, JsValue> {
    serialize(&*bts_lang::spec::SPEC)
}

/// Returns shared authoring guidance with instructions for this browser interface.
#[wasm_bindgen]
pub fn skill() -> String {
    let mut text = bts_core::skill::render(&bts_lang::spec::SPEC, &PROVIDER);
    text.push_str("\n## Browser workflow\n\n\
The host application provides the agent and maps these JavaScript functions to its tools. \
Use the tool names supplied by that application. Pass source as a string for one file or an object mapping filenames to source strings for a module.\n\n\
1. Use spec() for language rules and examples.\n\
2. Author source from the user's requested population, then call validate(source). Fix diagnostics before continuing.\n\
3. Call generate(source, options) to preview Braintrust trace data. Supply a decimal-string seed, either count or rate_per_second, and either over_ms or start_ms. until_ms defaults to the current time. All time options use milliseconds since the epoch or durations in milliseconds.\n\
4. Inspect the returned events for realistic variation and coherent relationships. Native and browser builds use the same seeded random generator. Floating-point calculations can still differ slightly between platforms. Repeatable payloads also require an explicit time window and id_prefix for row and span IDs.\n\
5. Use build(source, options) to produce scorer files, or set target to agent for callable mock agents and their evals. Supply a project for scorers and evals, optional agent or experiment selectors, and a decimal-string seed for generated dataset snapshots. Existing files are virtual text. The host saves the returned files and applies a removal only when its current contents still match the returned expected contents.\n\
6. Use write(source, generationOptions, writeOptions, transport) only when the user requests delivery. The host supplies the asynchronous HTTP transport and authentication.\n\n\
Execution functions return { ok, value } or { ok, error }. Inspect error.stage, error.message, and error.diagnostics. Diagnostic ranges are UTF-8 byte offsets, not JavaScript string indexes. Generated numeric values must fit JavaScript's safe integer range.\n\n\
Attachment descriptors are returned for the host to resolve. Browser trace delivery currently rejects local attachments before making requests. Dataset, automation, and experiment synchronization are not exposed by this interface yet.\n");
    text
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct GenerateOptions {
    count: Option<u32>,
    rate_per_second: Option<f64>,
    over_ms: Option<f64>,
    offset_ms: Option<f64>,
    start_ms: Option<f64>,
    until_ms: Option<f64>,
    seed: String,
    distribution: Option<String>,
    filter: Option<String>,
    id_prefix: Option<String>,
}

#[derive(Serialize)]
struct Generated {
    provider: &'static str,
    seed: String,
    trace_count: usize,
    event_count: usize,
    payload: bts_core::providers::braintrust::mocking::data::Batch,
    attachments: Vec<BrowserAttachment>,
}

#[derive(Serialize)]
struct BrowserAttachment {
    path: String,
    filename: String,
    content_type: String,
    key: String,
}

fn milliseconds(value: f64, name: &str) -> Result<std::time::Duration, OperationError> {
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > 9_007_199_254_740_991.0 {
        return Err(OperationError::new(
            "options",
            format!("{name} must be a nonnegative safe integer in milliseconds"),
        ));
    }
    Ok(std::time::Duration::from_millis(value as u64))
}

fn generate_batch(source: &Module, options: GenerateOptions) -> Result<Generated, OperationError> {
    use bts_core::mocking::data::request::{Volume, Window};
    use bts_core::mocking::data::{self, Format};
    use bts_core::providers::braintrust::mocking::data::Format as BraintrustFormat;
    use std::time::UNIX_EPOCH;
    let model = source.prepare("generate")?;
    let seed = options
        .seed
        .parse::<u64>()
        .map_err(|_| OperationError::new("options", "seed must be a decimal u64 string"))?;
    let volume = match (options.count, options.rate_per_second) {
        (Some(count), None) => Volume::Count(
            std::num::NonZeroUsize::new(count as usize)
                .ok_or_else(|| OperationError::new("options", "count must be positive"))?,
        ),
        (None, Some(rate)) => Volume::Rate(rate),
        _ => {
            return Err(OperationError::new(
                "options",
                "provide exactly one of count or rate_per_second",
            ));
        }
    };
    let until = UNIX_EPOCH
        .checked_add(milliseconds(options.until_ms.unwrap_or_else(js_sys::Date::now), "until_ms")?)
        .ok_or_else(|| OperationError::new("options", "until_ms is out of range"))?;
    let window = match (options.over_ms, options.start_ms, options.offset_ms) {
        (Some(over), None, offset) => Window::Relative {
            over: milliseconds(over, "over_ms")?,
            offset: milliseconds(offset.unwrap_or(0.0), "offset_ms")?,
        },
        (None, Some(start), None) => Window::Absolute {
            start: UNIX_EPOCH
                .checked_add(milliseconds(start, "start_ms")?)
                .ok_or_else(|| OperationError::new("options", "start_ms is out of range"))?,
            end: until,
        },
        _ => {
            return Err(OperationError::new(
                "options",
                "provide over_ms with optional offset_ms, or start_ms without offset_ms",
            ));
        }
    };
    let (count, over, until) =
        data::request::resolve(window, volume, until).map_err(|error| OperationError::new("options", error))?;
    let distribution = (options.distribution.as_deref().unwrap_or("uniform"))
        .parse::<data::Distribution>()
        .map_err(|error| OperationError::new("options", error))?;
    let filter = match options.filter.as_deref() {
        Some(expression) => expression
            .parse::<bts_core::selection::filter::WriteFilter>()
            .map_err(|error| OperationError::new("filter", error))?,
        None => bts_core::selection::filter::WriteFilter::default(),
    };
    let mut batch = data::generate_filtered(model, count, over, distribution, until, seed, &filter).map_err(|error| {
        let mut result = OperationError::new("generate", &error);
        if let data::Error::Plan(error) = error {
            result.diagnostics.push(source.diagnostic(error.into()));
        }
        result
    })?;
    if let Some(prefix) = options.id_prefix {
        if prefix.is_empty() {
            return Err(OperationError::new("options", "id_prefix must not be empty"));
        }
        batch.assign_stable_ids(&prefix);
    }
    let attachments = batch
        .attachments
        .iter()
        .map(|a| BrowserAttachment {
            path: a.path.clone(),
            filename: a.filename.clone(),
            content_type: a.content_type.clone(),
            key: a.key.clone(),
        })
        .collect();
    let payload = BraintrustFormat
        .encode(&batch)
        .map_err(|error| OperationError::new("format", error))?;
    Ok(Generated {
        provider: PROVIDER.schema().id,
        seed: seed.to_string(),
        trace_count: batch.trace_count,
        event_count: batch.events.len(),
        payload,
        attachments,
    })
}

/// Generates Braintrust trace data with the shared compiler, generator, and provider format.
///
/// Inputs use milliseconds and a decimal-string seed. No files are read and no requests are made.
/// Authored attachment paths are returned for the host to resolve.
pub fn generate(source: &str, value: JsValue) -> Result<JsValue, JsValue> {
    generate_module(&Module::single(source), value)
}

#[wasm_bindgen(js_name = generate, unchecked_return_type = "GenerateResult")]
pub fn generate_files(
    #[wasm_bindgen(unchecked_param_type = "ModuleSource")] source: JsValue,
    #[wasm_bindgen(unchecked_param_type = "GenerateOptions")] value: JsValue,
) -> Result<JsValue, JsValue> {
    generate_module(&Module::from_js(source)?, value)
}

fn generate_module(source: &Module, value: JsValue) -> Result<JsValue, JsValue> {
    operation(options(value).and_then(|options| generate_batch(source, options)))
}

#[derive(Serialize)]
struct ValidationResult {
    valid: bool,
    diagnostics: Vec<WebDiagnostic>,
}

struct WebDiagnostic {
    diag: bts_lang::Diag,
    file: Option<String>,
}

impl Serialize for WebDiagnostic {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut diagnostic = serializer.serialize_struct("Diagnostic", if self.file.is_some() { 4 } else { 3 })?;
        diagnostic.serialize_field("phase", &self.diag.when.to_string())?;
        diagnostic.serialize_field("message", &self.diag.what)?;
        if let Some(name) = &self.file {
            diagnostic.serialize_field("source", name)?;
        }
        diagnostic.serialize_field("range", &WebRange(&self.diag.r#where))?;
        diagnostic.end()
    }
}

struct WebRange<'a>(&'a bts_lang::SrcRange);

impl Serialize for WebRange<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut range = serializer.serialize_struct("Range", 2)?;
        range.serialize_field("start", &self.0.start)?;
        range.serialize_field("end", &self.0.end)?;
        range.end()
    }
}

/// Validates source and returns diagnostics from the first failing phase.
///
/// Invalid source returns data. Only serialization failures throw.
/// Diagnostic ranges use UTF-8 byte offsets into the original source.
pub fn validate(source: &str) -> Result<JsValue, JsValue> {
    validate_module(&Module::single(source))
}

#[wasm_bindgen(js_name = validate, unchecked_return_type = "ValidationResult")]
pub fn validate_files(#[wasm_bindgen(unchecked_param_type = "ModuleSource")] source: JsValue) -> Result<JsValue, JsValue> {
    validate_module(&Module::from_js(source)?)
}

fn validate_module(source: &Module) -> Result<JsValue, JsValue> {
    let diagnostics = source.validate().err().unwrap_or_default();
    serde_wasm_bindgen::to_value(&ValidationResult {
        valid: diagnostics.is_empty(),
        diagnostics: diagnostics.into_iter().map(|diag| source.diagnostic(diag)).collect(),
    })
    .map_err(|error| JsValue::from_str(&error.to_string()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildOptions {
    project: Option<String>,
    #[serde(default)]
    target: BuildTarget,
    lang: Option<BuildLanguage>,
    #[serde(default)]
    select: Vec<String>,
    #[serde(default = "build_default_seed")]
    seed: String,
    #[serde(default = "build_default_root")]
    root: String,
    #[serde(default)]
    files: std::collections::BTreeMap<String, String>,
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum BuildTarget {
    #[default]
    Scorers,
    Agent,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum BuildLanguage {
    Python,
    Typescript,
}

fn build_default_root() -> String {
    "bts-scorers".to_owned()
}

fn build_default_seed() -> String {
    "42".to_owned()
}

fn build_safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

struct BuildExistingFiles(std::collections::BTreeMap<String, String>);

impl bts_core::mocking::code::ExistingFiles for BuildExistingFiles {
    fn read(&self, path: &std::path::Path) -> std::io::Result<Option<String>> {
        let path = path
            .to_str()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "virtual file path is not UTF-8"))?;
        Ok(self.0.get(path).cloned())
    }
}

#[derive(serde::Serialize)]
struct BuildOutput {
    #[serde(serialize_with = "build_serialize_files")]
    files: Vec<bts_core::mocking::code::CodebaseFile>,
    #[serde(serialize_with = "build_serialize_removals")]
    removals: Vec<bts_core::mocking::code::CodebaseRemoval>,
}

fn build_serialize_removals<S: serde::Serializer>(
    removals: &[bts_core::mocking::code::CodebaseRemoval],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(
        removals
            .iter()
            .map(|removal| serde_json::json!({ "path": removal.path.to_string_lossy(), "expected": removal.expected })),
    )
}

fn build_serialize_files<S: serde::Serializer>(
    files: &[bts_core::mocking::code::CodebaseFile],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(files.iter().map(BuildFile))
}

struct BuildFile<'a>(&'a bts_core::mocking::code::CodebaseFile);

impl serde::Serialize for BuildFile<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut file = serde::Serializer::serialize_struct(serializer, "BuildFile", 3)?;
        serde::ser::SerializeStruct::serialize_field(&mut file, "path", &self.0.path.to_string_lossy())?;
        serde::ser::SerializeStruct::serialize_field(&mut file, "contents", &self.0.contents)?;
        serde::ser::SerializeStruct::serialize_field(&mut file, "slugs", &self.0.slugs)?;
        serde::ser::SerializeStruct::end(file)
    }
}

/// Builds scorer files or callable mock agents without filesystem access.
///
/// Scorers and agent evals require a project name. Agent builds default to Python,
/// support agent or experiment selectors, and snapshot datasets using seed 42 unless
/// another decimal-string seed is supplied. Existing files are text keyed by relative
/// path. The root defaults to `bts-scorers` and only supplies the generated package name.
/// Save planned files and remove obsolete files only when their contents match `expected`.
pub fn build(source: &str, build_options: JsValue) -> Result<JsValue, JsValue> {
    build_module(&Module::single(source), build_options)
}

#[wasm_bindgen(js_name = build, unchecked_return_type = "BuildResult")]
pub fn build_files(
    #[wasm_bindgen(unchecked_param_type = "ModuleSource")] source: JsValue,
    #[wasm_bindgen(unchecked_param_type = "BuildOptions")] build_options: JsValue,
) -> Result<JsValue, JsValue> {
    build_module(&Module::from_js(source)?, build_options)
}

fn build_module(source: &Module, build_options: JsValue) -> Result<JsValue, JsValue> {
    use bts_core::mocking::code::{self, AgentTarget};
    operation((|| {
        let parsed = crate::options::<BuildOptions>(build_options.clone())?;
        // serde_wasm_bindgen reads known struct fields without checking other keys
        for key in js_sys::Object::keys(&js_sys::Object::from(build_options)).iter() {
            let key = key.as_string().expect("object keys are strings");
            if !["project", "target", "lang", "select", "seed", "root", "files"].contains(&key.as_str()) {
                return Err(OperationError::new("options", format!("unknown build option `{key}`")));
            }
        }
        let build_options = parsed;
        if build_options
            .project
            .as_ref()
            .is_some_and(|project| project.trim().is_empty())
        {
            return Err(OperationError::new("options", "project must not be empty"));
        }
        if matches!(build_options.target, BuildTarget::Scorers) {
            if build_options.project.is_none() {
                return Err(OperationError::new("options", "project is required for scorer builds"));
            }
            if !build_options.select.is_empty() {
                return Err(OperationError::new("options", "select is only supported for agent builds"));
            }
        }
        if build_options.root.trim().is_empty() {
            return Err(OperationError::new("options", "root must not be empty"));
        }
        let seed = build_options
            .seed
            .parse::<u64>()
            .ok()
            .filter(|_| build_options.seed.bytes().all(|byte| byte.is_ascii_digit()))
            .ok_or_else(|| OperationError::new("options", "seed must be a decimal u64 string"))?;
        for path in build_options.files.keys() {
            if !build_safe_path(path) {
                return Err(OperationError::new(
                    "options",
                    format!("virtual file path `{path}` must be relative to the root"),
                ));
            }
        }
        let model = source.prepare("build")?;
        let language = build_options.lang.map(|language| match language {
            BuildLanguage::Python => bts_core::mocking::ScorerLang::Python,
            BuildLanguage::Typescript => bts_core::mocking::ScorerLang::Typescript,
        });
        let target = PROVIDER
            .code(&build_options.project.clone().unwrap_or_default())
            .with_seed(seed);
        let existing = BuildExistingFiles(build_options.files);
        let context = bts_core::mocking::code::CodebaseContext {
            root: std::path::Path::new(&build_options.root),
            files: &existing,
        };
        // a module that declares braintrust builds for it, and any other builds code that depends on no service
        let plain = bts_core::providers::agent::CodeTarget;
        let instrumented = (model.walked.graph.providers.iter()).any(|provider| provider == "braintrust");
        let plan = match build_options.target {
            BuildTarget::Scorers if !instrumented => {
                if model.scorers.is_empty() {
                    return Err(OperationError::new("build", "the graph declares no scorer vertices"));
                }
                let assembly = code::assemble(&model, &model.scorers, language, &PROVIDER.emitter(), &plain).map_err(
                    |error| match error {
                        code::AssemblyError::Unsupported(diagnostics) => source.unsupported("build", diagnostics),
                        error => OperationError::new("build", error),
                    },
                )?;
                code::plan_codebase(&assembly, &plain, &context).map_err(|error| OperationError::new("build", error))?
            }
            BuildTarget::Agent if !instrumented => {
                let selectors = build_options
                    .select
                    .iter()
                    .map(|value| value.parse::<bts_core::selection::ResourceSelector>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|error| OperationError::new("options", error))?;
                let model =
                    bts_core::selection::agents(&model, &selectors).map_err(|error| OperationError::new("build", error))?;
                let language = language.unwrap_or(bts_core::mocking::ScorerLang::Python);
                let assembly = code::assemble_agents(&model, language, &plain).map_err(|error| match error {
                    code::AgentError::Unsupported(diagnostics) => source.unsupported("build", diagnostics),
                    error => OperationError::new("build", error),
                })?;
                plain
                    .agent_codebase(&assembly.files, language, &context)
                    .map_err(|error| OperationError::new("build", error))?
            }
            BuildTarget::Scorers => {
                if model.scorers.is_empty() {
                    return Err(OperationError::new("build", "the graph declares no scorer vertices"));
                }
                let assembly = code::assemble(&model, &model.scorers, language, &PROVIDER.emitter(), &target).map_err(
                    |error| match error {
                        code::AssemblyError::Unsupported(diagnostics) => source.unsupported("build", diagnostics),
                        error => OperationError::new("build", error),
                    },
                )?;
                code::plan_codebase(&assembly, &target, &context).map_err(|error| OperationError::new("build", error))?
            }
            BuildTarget::Agent => {
                let selectors = build_options
                    .select
                    .iter()
                    .map(|value| value.parse::<bts_core::selection::ResourceSelector>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|error| OperationError::new("options", error))?;
                let model = bts_core::providers::braintrust::mocking::select_agents(&model, &selectors)
                    .map_err(|error| OperationError::new("build", error))?;
                if !bts_core::providers::braintrust::resources(&model).experiments.is_empty() && build_options.project.is_none()
                {
                    return Err(OperationError::new("options", "project is required for agent evals"));
                }
                let language = language.unwrap_or(bts_core::mocking::ScorerLang::Python);
                let assembly = code::assemble_agents(&model, language, &target).map_err(|error| match error {
                    code::AgentError::Unsupported(diagnostics) => source.unsupported("build", diagnostics),
                    error => OperationError::new("build", error),
                })?;
                let assembly = target
                    .agent_assembly(&model, language, assembly)
                    .map_err(|error| OperationError::new("build", error))?;
                target
                    .agent_codebase(&assembly.files, language, &context)
                    .map_err(|error| OperationError::new("build", error))?
            }
        };
        let mut paths = std::collections::BTreeSet::new();
        for path in plan
            .files
            .iter()
            .map(|file| &file.path)
            .chain(plan.removals.iter().map(|removal| &removal.path))
        {
            let path = path.to_string_lossy();
            if !build_safe_path(&path) || !paths.insert(path.to_string()) {
                return Err(OperationError::new(
                    "build",
                    format!("unsafe or duplicate output path `{path}`"),
                ));
            }
        }
        Ok(BuildOutput {
            files: plan.files,
            removals: plan.removals,
        })
    })())
}

#[wasm_bindgen(typescript_custom_section)]
const BUILD_TYPESCRIPT: &str = r#"
export interface BuildOptions {
    /** Required for scorer builds and agent evals. */
    project?: string;
    /** Defaults to scorers. */
    target?: "scorers" | "agent";
    lang?: "python" | "typescript";
    select?: string[];
    /** Dataset snapshot seed for agent evals. Defaults to "42". */
    seed?: string;
    root?: string;
    files?: Record<string, string>;
}

export interface BuildOutput {
    files: Array<{ path: string; contents: string; slugs: string[] }>;
    /** Remove each file only if its current contents still match expected. */
    removals: Array<{ path: string; expected: string }>;
}

export type BuildResult = OperationResult<BuildOutput>;
"#;

#[wasm_bindgen(typescript_custom_section)]
const WRITE_TYPESCRIPT: &str = r#"
export interface WriteOptions {
    project_id: string;
    request_timeout_ms?: number;
    retry_attempts?: number;
    retry_max_elapsed_ms?: number;
}
export interface HttpRequest {
    method: string;
    path: string;
    headers: Record<string, string>;
    body: Uint8Array;
    timeout_ms: number;
    signal: AbortSignal;
}
export interface HttpResponse {
    status: number;
    headers?: Record<string, string>;
    body: string | Uint8Array;
}
/** Send once, honor the abort signal, and consume the response body before resolving. */
export type HttpTransport = (request: HttpRequest) => Promise<HttpResponse>;
export interface WriteOutput {
    provider: "braintrust";
    seed: string;
    trace_count: number;
    event_count: number;
    row_ids: string[];
}
export type WriteResult = OperationResult<WriteOutput>;
"#;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteOptions {
    project_id: String,
    request_timeout_ms: Option<f64>,
    retry_attempts: Option<u32>,
    retry_max_elapsed_ms: Option<f64>,
}

#[derive(Serialize)]
struct WriteOutput {
    provider: &'static str,
    seed: String,
    trace_count: usize,
    event_count: usize,
    row_ids: Vec<String>,
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = performance, js_name = now)]
    fn monotonic_now() -> f64;
    #[wasm_bindgen(js_namespace = globalThis, js_name = setTimeout)]
    fn set_timeout(callback: &js_sys::Function, delay: i32) -> i32;
    #[wasm_bindgen(js_namespace = globalThis, js_name = clearTimeout)]
    fn clear_timeout(timer: i32);
    type AbortController;
    #[wasm_bindgen(constructor)]
    fn new() -> AbortController;
    #[wasm_bindgen(method, getter)]
    fn signal(this: &AbortController) -> JsValue;
    #[wasm_bindgen(method)]
    fn abort(this: &AbortController);
}

struct BrowserTransport(js_sys::Function);

fn transport_error(error: JsValue) -> bts_core::providers::braintrust::mocking::data::traces::TransportError {
    let message = error
        .as_string()
        .or_else(|| {
            js_sys::Reflect::get(&error, &"message".into())
                .ok()
                .and_then(|value| value.as_string())
        })
        .unwrap_or_else(|| "host transport failed".to_owned());
    let retryable = js_sys::Reflect::get(&error, &"retryable".into())
        .ok()
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    bts_core::providers::braintrust::mocking::data::traces::TransportError { message, retryable }
}

impl bts_core::providers::braintrust::mocking::data::traces::Transport for BrowserTransport {
    async fn send(
        &self,
        request: bts_core::providers::braintrust::mocking::data::traces::HttpRequest,
    ) -> Result<
        bts_core::providers::braintrust::mocking::data::traces::HttpResponse,
        bts_core::providers::braintrust::mocking::data::traces::TransportError,
    > {
        use wasm_bindgen_futures::JsFuture;
        let result = async {
            let controller = AbortController::new();
            let headers: std::collections::BTreeMap<_, _> = request.headers.into_iter().collect();
            let input = serialize(&serde_json::json!({
                "method": request.method, "path": request.path, "headers": headers,
                "timeout_ms": request.timeout.as_millis() as u64,
            }))?;
            js_sys::Reflect::set(&input, &"body".into(), &js_sys::Uint8Array::from(request.body.as_slice()))?;
            js_sys::Reflect::set(&input, &"signal".into(), &controller.signal())?;
            let pending = js_sys::Promise::resolve(&self.0.call1(&JsValue::UNDEFINED, &input)?);
            let mut callback = None;
            let mut timer = 0;
            let deadline = js_sys::Promise::new(&mut |_, reject| {
                let on_timeout = Closure::<dyn FnMut()>::new(move || {
                    let error = js_sys::Error::new("host transport request timed out");
                    let _ = js_sys::Reflect::set(&error, &"retryable".into(), &JsValue::TRUE);
                    let _ = reject.call1(&JsValue::UNDEFINED, &error);
                });
                timer = set_timeout(
                    on_timeout.as_ref().unchecked_ref(),
                    request.timeout.as_millis().min(i32::MAX as u128) as i32,
                );
                callback = Some(on_timeout);
            });
            let promises = js_sys::Array::new();
            promises.push(&pending);
            promises.push(&deadline);
            let response = JsFuture::from(js_sys::Promise::race(&promises)).await;
            clear_timeout(timer);
            controller.abort();
            drop(callback);
            let response = response?;
            let status = js_sys::Reflect::get(&response, &"status".into())?
                .as_f64()
                .filter(|status| status.fract() == 0.0 && (100.0..=599.0).contains(status))
                .ok_or_else(|| JsValue::from_str("host response status must be an HTTP status code"))?
                as u16;
            let headers = js_sys::Reflect::get(&response, &"headers".into())?;
            let headers: std::collections::BTreeMap<String, String> = if headers.is_undefined() {
                Default::default()
            } else {
                serde_wasm_bindgen::from_value(headers).map_err(|error| JsValue::from_str(&error.to_string()))?
            };
            let body = js_sys::Reflect::get(&response, &"body".into())?;
            let body = if let Some(text) = body.as_string() {
                text.into_bytes()
            } else if let Some(bytes) = body.dyn_ref::<js_sys::Uint8Array>() {
                bytes.to_vec()
            } else {
                return Err(JsValue::from_str("host response body must be a string or Uint8Array"));
            };
            Ok(bts_core::providers::braintrust::mocking::data::traces::HttpResponse {
                status,
                headers: headers.into_iter().collect(),
                body,
            })
        }
        .await;
        result.map_err(transport_error)
    }

    async fn sleep(&self, delay: std::time::Duration) {
        let promise = js_sys::Promise::new(&mut |resolve, _| {
            set_timeout(&resolve, delay.as_millis().min(i32::MAX as u128) as i32);
        });
        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
    }

    fn now(&self) -> std::time::Duration {
        std::time::Duration::from_secs_f64(monotonic_now() / 1000.0)
    }

    fn wall_time(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(js_sys::Date::now() as u64)
    }
}

/// Generates and delivers traces through a host-supplied asynchronous HTTP transport.
///
/// The host resolves provider paths, adds authentication, honors the abort signal,
/// and returns a fully consumed response body. Core handles retries and chunking.
/// Rejections may set `retryable: true` for connection failures or timeouts.
/// Keep credentials out of error messages. Failures include acknowledged row IDs
/// in `error.details`. Interrupted requests may have written additional rows.
pub async fn write(
    source: &str,
    generation_options: JsValue,
    write_options: JsValue,
    transport: js_sys::Function,
) -> Result<JsValue, JsValue> {
    write_module(&Module::single(source), generation_options, write_options, transport).await
}

#[wasm_bindgen(js_name = write, unchecked_return_type = "WriteResult")]
pub async fn write_files(
    #[wasm_bindgen(unchecked_param_type = "ModuleSource")] source: JsValue,
    #[wasm_bindgen(unchecked_param_type = "GenerateOptions")] generation_options: JsValue,
    #[wasm_bindgen(unchecked_param_type = "WriteOptions")] write_options: JsValue,
    #[wasm_bindgen(unchecked_param_type = "HttpTransport")] transport: js_sys::Function,
) -> Result<JsValue, JsValue> {
    write_module(&Module::from_js(source)?, generation_options, write_options, transport).await
}

async fn write_module(
    source: &Module,
    generation_options: JsValue,
    write_options: JsValue,
    transport: js_sys::Function,
) -> Result<JsValue, JsValue> {
    use bts_core::providers::braintrust::mocking::data::traces;
    let result = async {
        let options: WriteOptions = options(write_options)?;
        let project_id = uuid::Uuid::parse_str(&options.project_id).map_err(|error| OperationError::new("options", error))?;
        let mut limits = traces::WriteOptions::default();
        if let Some(timeout) = options.request_timeout_ms {
            limits.request_timeout = milliseconds(timeout, "request_timeout_ms")?;
            if timeout > i32::MAX as f64 {
                return Err(OperationError::new(
                    "options",
                    "request_timeout_ms exceeds the browser timer limit",
                ));
            }
        }
        if let Some(attempts) = options.retry_attempts {
            limits.retry_attempts = attempts;
        }
        if let Some(elapsed) = options.retry_max_elapsed_ms {
            limits.retry_max_elapsed = milliseconds(elapsed, "retry_max_elapsed_ms")?;
        }
        if limits.request_timeout.is_zero() || limits.retry_attempts == 0 || limits.retry_max_elapsed.is_zero() {
            return Err(OperationError::new(
                "options",
                "write timeouts and retry_attempts must be positive",
            ));
        }
        let generated = generate_batch(source, crate::options(generation_options)?)?;
        let receipt = traces::write_async(&BrowserTransport(transport), project_id, &generated.payload, &limits)
            .await
            .map_err(|error| {
                let mut result = OperationError::new("write", &error);
                result.details = Some(serde_json::json!({
                    "row_ids": error.acknowledged.row_ids(), "row_count": error.acknowledged.row_count(),
                }));
                result
            })?;
        Ok(WriteOutput {
            provider: generated.provider,
            seed: generated.seed,
            trace_count: generated.trace_count,
            event_count: generated.event_count,
            row_ids: receipt.row_ids().to_vec(),
        })
    }
    .await;
    operation(result)
}
