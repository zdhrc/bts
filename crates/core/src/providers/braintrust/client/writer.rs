use super::attachments::Error as AttachmentError;
use super::{Client, Response};
pub use crate::providers::braintrust::mocking::data::traces::InsertResponse;
use crate::providers::braintrust::mocking::data::traces::{self, MAX_PAYLOAD_BYTES, PackError, Payload};
use crate::{
    mocking::data::Attachment, providers::braintrust::config::Config as Braintrust,
    providers::braintrust::mocking::data::Batch as EventBatch,
};
use reqwest::StatusCode;
use reqwest::header::CONTENT_TYPE;
use serde::Deserialize;
use std::fs;
use std::io::Read;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::{fmt, thread, time::Duration};

// status reconciliation checks whether an uncertain upload reached storage
const MAX_ATTACHMENT_RECONCILE_ATTEMPTS: u32 = 3;
const BACKOFF_BASE: Duration = Duration::from_millis(500);
const MAX_ATTACHMENT_ERROR_CHARS: usize = 512;
const MAX_ERROR_BODY_CHARS: usize = 2048;

#[derive(Deserialize)]
struct ProjectResponse {
    org_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentResponse {
    signed_url: String,
    headers: std::collections::HashMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentMetadata {
    status: AttachmentStatus,
    content_length: Option<u64>,
    download_url: Option<String>,
}

#[derive(Deserialize)]
struct AttachmentStatus {
    upload_status: String,
    error_message: Option<String>,
}

enum ReconcileError {
    ReportedError(String),
    Unknown {
        detail: String,
        source: Option<AttachmentError>,
    },
}

struct Writer<'config> {
    client: Client,
    config: &'config Braintrust,
    backoff_base: Duration,
}

impl<'config> Writer<'config> {
    #[cfg(test)]
    fn new(config: &'config Braintrust) -> Result<Self, Error> {
        let client = Client::new(config).map_err(|error| Error::new(ErrorKind::BuildClient(error)))?;

        Ok(Self {
            client,
            config,
            backoff_base: BACKOFF_BASE,
        })
    }

    // payloads are independent, so a pool of scoped worker threads sends them concurrently;
    // insert latency dominates a run, so wall time shrinks by roughly the worker count
    fn write(&self, events: &EventBatch) -> Result<InsertResponse, Error> {
        let url = format!(
            "{}/v1/project_logs/{}/insert",
            self.config.api_url.trim_end_matches('/'),
            self.config.project_id,
        );
        let payloads = payloads(events, MAX_PAYLOAD_BYTES)?;
        let attachment_bytes = self.preflight_attachments(&events.attachments)?;
        if !events.attachments.is_empty() {
            self.upload_attachments(&events.attachments, &attachment_bytes)?;
        }
        self.insert_payloads(&url, payloads).map_err(|source| {
            if events.attachments.is_empty() {
                source
            } else {
                let written = source.written;
                Error {
                    kind: ErrorKind::InsertAfterAttachments {
                        uploaded: events.attachments.len(),
                        source: Box::new(Error::new(source.kind)),
                    },
                    written,
                }
            }
        })
    }

    fn insert_payloads(&self, url: &str, payloads: Vec<Payload>) -> Result<InsertResponse, Error> {
        let workers = self.config.write_concurrency.min(payloads.len()).max(1);
        // payloads are indexed so acknowledged row ids reassemble in submission
        // order no matter which worker finishes first
        let mut slots: Vec<Option<Vec<String>>> = Vec::new();
        slots.resize_with(payloads.len(), || None);
        let slots = Mutex::new(slots);
        let total: usize = payloads.iter().map(Payload::event_count).sum();
        let pending = Mutex::new(payloads.into_iter().enumerate().rev().collect::<Vec<_>>());
        let failed = AtomicBool::new(false);
        // the rows Braintrust has acknowledged, which a failure reports
        let written = AtomicUsize::new(0);
        // workers re-enter the caller's span so insert logs keep their place in the tree
        let span = tracing::Span::current();

        let insert_result = thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let _guard = span.enter();
                        self.drain(url, &pending, &slots, &failed, &written)
                    })
                })
                .collect();

            handles
                .into_iter()
                .try_for_each(|handle| handle.join().expect("writer worker panicked"))
        });
        // every worker has stopped, so the count is final
        insert_result.map_err(|error| Error {
            written: Some((written.load(Ordering::Relaxed), total)),
            ..error
        })?;

        let mut row_ids = Vec::new();
        for slot in slots.into_inner().unwrap() {
            row_ids.extend(slot.expect("every payload has a result when no worker failed"));
        }

        Ok(InsertResponse {
            row_ids: row_ids.into_boxed_slice(),
        })
    }

    fn preflight_attachments(&self, attachments: &[Attachment]) -> Result<Vec<Vec<u8>>, Error> {
        if attachments.len() > self.config.max_attachment_uploads {
            return Err(Error::new(ErrorKind::Attachment(
                format!(
                    "{} distinct attachments exceed the configured attachments.max_uploads limit of {}",
                    attachments.len(),
                    self.config.max_attachment_uploads,
                )
                .into(),
            )));
        }

        let mut total = 0_u64;
        for attachment in attachments {
            let size = fs::metadata(&attachment.path)
                .map_err(|source| {
                    Error::new(ErrorKind::Attachment(AttachmentError::Io {
                        context: format!("{}: file metadata failed", attachment.path),
                        source,
                    }))
                })?
                .len();
            self.check_attachment_size(attachment, size, total)?;
            total += size;
        }

        // Capture bounded bytes for every file before sending any request. A missing or
        // growing later file cannot leave earlier attachments uploaded without logs.
        let mut contents = Vec::with_capacity(attachments.len());
        total = 0;
        for attachment in attachments {
            let mut file = fs::File::open(&attachment.path).map_err(|source| {
                Error::new(ErrorKind::Attachment(AttachmentError::Io {
                    context: format!("{}: file open failed", attachment.path),
                    source,
                }))
            })?;
            let remaining = self.config.max_attachment_total_bytes - total;
            let limit = self.config.max_attachment_file_bytes.min(remaining);
            let mut bytes = Vec::new();
            file.by_ref()
                .take(limit.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(|source| {
                    Error::new(ErrorKind::Attachment(AttachmentError::Io {
                        context: format!("{}: file read failed", attachment.path),
                        source,
                    }))
                })?;
            let size = bytes.len() as u64;
            self.check_attachment_size(attachment, size, total)?;
            total += size;
            contents.push(bytes);
        }
        Ok(contents)
    }

    fn check_attachment_size(&self, attachment: &Attachment, size: u64, total: u64) -> Result<(), Error> {
        if size > self.config.max_attachment_file_bytes {
            return Err(Error::new(ErrorKind::Attachment(
                format!(
                    "{}: {size} bytes exceed the configured attachments.max_file_bytes limit of {}",
                    attachment.path, self.config.max_attachment_file_bytes,
                )
                .into(),
            )));
        }
        if size > self.config.max_attachment_total_bytes.saturating_sub(total) {
            return Err(Error::new(ErrorKind::Attachment(
                format!(
                    "attachment uploads exceed the configured attachments.max_total_bytes limit of {} bytes",
                    self.config.max_attachment_total_bytes,
                )
                .into(),
            )));
        }
        Ok(())
    }

    fn upload_attachments(&self, attachments: &[Attachment], contents: &[Vec<u8>]) -> Result<(), Error> {
        let project_url = format!(
            "{}/v1/project/{}",
            self.config.api_url.trim_end_matches('/'),
            self.config.project_id,
        );
        let response = self.client.get(project_url).send().map_err(|source| {
            Error::new(ErrorKind::Attachment(AttachmentError::Request {
                context: "project lookup failed".to_owned(),
                source: source.without_url(),
            }))
        })?;
        let project: ProjectResponse = successful_attachment_response(response)
            .and_then(|response| {
                response.json().map_err(|source| AttachmentError::Body {
                    context: "invalid project response".to_owned(),
                    source: source.without_url(),
                })
            })
            .map_err(|source| Error::new(ErrorKind::Attachment(source.context("project lookup failed"))))?;

        for (index, (attachment, bytes)) in attachments.iter().zip(contents).enumerate() {
            self.upload_attachment(attachment, bytes, &project.org_id).map_err(|source| {
                Error::new(ErrorKind::Attachment(AttachmentError::Upload {
                    index: index + 1,
                    total: attachments.len(),
                    path: attachment.path.clone(),
                    key: attachment.key.clone(),
                    completed: index,
                    source: Box::new(source),
                }))
            })?;
            tracing::info!(
                key = %attachment.key,
                path = %attachment.path,
                uploaded = index + 1,
                total = attachments.len(),
                "attachment uploaded",
            );
        }
        Ok(())
    }

    fn upload_attachment(&self, attachment: &Attachment, bytes: &[u8], org_id: &str) -> Result<(), AttachmentError> {
        let api_url = self.config.api_url.trim_end_matches('/');
        let response = self
            .client
            .post(format!("{api_url}/attachment"))
            .json(&serde_json::json!({
                "key": attachment.key,
                "filename": attachment.filename,
                "content_type": attachment.content_type,
                "org_id": org_id,
            }))
            .send()
            .map_err(|source| AttachmentError::Request {
                context: "initialization outcome unknown; request was not retried".to_owned(),
                source: source.without_url(),
            })?;
        let init: AttachmentResponse = successful_attachment_response(response)
            .and_then(|response| {
                response.json().map_err(|source| AttachmentError::Body {
                    context: "initialization outcome unknown: invalid response".to_owned(),
                    source: source.without_url(),
                })
            })
            .map_err(|source| source.context("initialization failed"))?;

        let mut upload = self.client.signed_put(&init.signed_url);
        for (name, value) in init.headers {
            upload = upload.header(name, value);
        }
        let expected_bytes = bytes.len() as u64;
        match upload.body(bytes.to_vec()).send() {
            Ok(response) if response.status().is_success() => {}
            Ok(response) if is_definite_upload_rejection(response.status()) => {
                let status = response.status();
                let failure = AttachmentError::UploadRejected {
                    status,
                    marked_as_error: false,
                };
                let status_result = self.set_attachment_status(attachment, org_id, "error", Some(&failure.to_string()));
                return Err(match status_result {
                    Ok(()) => AttachmentError::UploadRejected {
                        status,
                        marked_as_error: true,
                    },
                    Err(source) => AttachmentError::StatusUpdate {
                        failure: Box::new(failure),
                        source: Box::new(source),
                    },
                });
            }
            Ok(response) => {
                let failure = AttachmentError::UnexpectedUploadStatus(response.status());
                self.reconcile_attachment(attachment, org_id, expected_bytes)
                    .map_err(|error| describe_reconciliation_error(failure, error))?;
            }
            Err(source) => {
                let failure = AttachmentError::Request {
                    context: "signed upload request failed".to_owned(),
                    source: source.without_url(),
                };
                self.reconcile_attachment(attachment, org_id, expected_bytes)
                    .map_err(|error| describe_reconciliation_error(failure, error))?;
            }
        }

        self.set_attachment_status(attachment, org_id, "done", None)
            .map_err(|source| source.context("file uploaded, but completion status update failed"))?;
        Ok(())
    }

    fn reconcile_attachment(&self, attachment: &Attachment, org_id: &str, expected_bytes: u64) -> Result<(), ReconcileError> {
        let url = format!("{}/attachment", self.config.api_url.trim_end_matches('/'));
        let mut last_result = AttachmentError::from("no attachment metadata received");
        for attempt in 1..=MAX_ATTACHMENT_RECONCILE_ATTEMPTS {
            let response = self
                .client
                .get(&url)
                .query(&[
                    ("key", attachment.key.as_str()),
                    ("filename", attachment.filename.as_str()),
                    ("content_type", attachment.content_type.as_str()),
                    ("org_id", org_id),
                ])
                .send();
            last_result = match response {
                Ok(response) => match successful_attachment_response(response).and_then(|response| {
                    response.json::<AttachmentMetadata>().map_err(|source| AttachmentError::Body {
                        context: "attachment metadata".to_owned(),
                        source: source.without_url(),
                    })
                }) {
                    Ok(metadata) => {
                        if metadata.status.upload_status == "error" {
                            return Err(ReconcileError::ReportedError(safe_attachment_detail(
                                &metadata
                                    .status
                                    .error_message
                                    .unwrap_or_else(|| "no detail provided".to_owned()),
                            )));
                        }
                        if let Some(actual) = metadata.content_length
                            && actual != expected_bytes
                        {
                            return Err(ReconcileError::Unknown {
                                detail: format!(
                                    "GET /attachment reports a stored object of {actual} bytes, expected {expected_bytes}"
                                ),
                                source: None,
                            });
                        }
                        if metadata.content_length == Some(expected_bytes)
                            || metadata.download_url.is_some_and(|url| !url.is_empty())
                        {
                            return Ok(());
                        }
                        AttachmentError::from(format!(
                            "Braintrust reports attachment status {} without verifiable object metadata",
                            metadata.status.upload_status
                        ))
                    }
                    Err(detail) => detail,
                },
                Err(source) => AttachmentError::Request {
                    context: "attachment metadata".to_owned(),
                    source: source.without_url(),
                },
            };
            if attempt < MAX_ATTACHMENT_RECONCILE_ATTEMPTS {
                thread::sleep(self.backoff_base);
            }
        }
        Err(ReconcileError::Unknown {
            detail: format!(
                "GET /attachment did not confirm the uploaded object after {MAX_ATTACHMENT_RECONCILE_ATTEMPTS} attempts"
            ),
            source: Some(last_result),
        })
    }

    fn set_attachment_status(
        &self,
        attachment: &Attachment,
        org_id: &str,
        upload_status: &str,
        error_message: Option<&str>,
    ) -> Result<(), AttachmentError> {
        let url = format!("{}/attachment/status", self.config.api_url.trim_end_matches('/'));
        let status = match error_message {
            Some(message) => serde_json::json!({ "upload_status": upload_status, "error_message": message }),
            None => serde_json::json!({ "upload_status": upload_status }),
        };
        let response = self
            .client
            .post(&url)
            .json(&serde_json::json!({ "key": attachment.key, "org_id": org_id, "status": status }))
            .retryable()
            .retry_base(self.backoff_base)
            .send()
            .map_err(|source| AttachmentError::Request {
                context: "attachment status update".to_owned(),
                source: source.without_url(),
            })?;
        successful_attachment_response(response).map(|_| ())
    }

    // pulls the next unsent payload until the queue drains or any worker fails
    fn drain(
        &self,
        url: &str,
        pending: &Mutex<Vec<(usize, Payload)>>,
        slots: &Mutex<Vec<Option<Vec<String>>>>,
        failed: &AtomicBool,
        written: &AtomicUsize,
    ) -> Result<(), Error> {
        loop {
            // fail fast: leave remaining payloads unsent once any worker errors
            if failed.load(Ordering::Relaxed) {
                return Ok(());
            }
            let Some((index, payload)) = pending.lock().unwrap().pop() else {
                return Ok(());
            };
            match self.write_payload(url, payload, written) {
                Ok(row_ids) => slots.lock().unwrap()[index] = Some(row_ids),
                Err(error) => {
                    failed.store(true, Ordering::Relaxed);
                    return Err(error);
                }
            }
        }
    }

    fn write_payload(&self, url: &str, payload: Payload, written: &AtomicUsize) -> Result<Vec<String>, Error> {
        let mut row_ids = Vec::with_capacity(payload.event_count());
        let mut pending = vec![payload];

        while let Some(payload) = pending.pop() {
            let sent = tracing::info_span!("insert", events = payload.event_count(), bytes = payload.body_len)
                .in_scope(|| self.send_with_retry(url, &payload));
            match sent {
                Ok(inserted) => {
                    written.fetch_add(inserted.row_ids.len(), Ordering::Relaxed);
                    row_ids.extend(inserted.row_ids.into_vec());
                }
                // the server's effective limit can sit below our cap; split and retry until it takes
                Err(error) if error.should_split(payload.event_count()) => {
                    tracing::warn!(
                        events = payload.event_count(),
                        bytes = payload.body_len,
                        "payload rejected as too large, splitting and retrying",
                    );
                    let (left, right) = payload.split();
                    pending.push(right);
                    pending.push(left);
                }
                Err(error) => return Err(error),
            }
        }

        Ok(row_ids)
    }

    fn send_with_retry(&self, url: &str, payload: &Payload) -> Result<InsertResponse, Error> {
        let (attempts, sent) = self.send(url, payload);
        sent.map_err(|error| {
            if error.is_transient() {
                Error::new(ErrorKind::RetriesExhausted {
                    attempts,
                    source: Box::new(error),
                })
            } else {
                error
            }
        })
    }

    // the attempts made, and what came of the last one
    fn send(&self, url: &str, payload: &Payload) -> (u32, Result<InsertResponse, Error>) {
        let (attempts, response) = self
            .client
            .post(url)
            .header(CONTENT_TYPE.as_str(), "application/json")
            .body(payload.body())
            .retryable()
            .retry_base(self.backoff_base)
            .send_counted();
        (attempts, self.acknowledged(response, payload))
    }

    fn acknowledged(&self, response: Result<Response, super::Error>, payload: &Payload) -> Result<InsertResponse, Error> {
        let response = response.map_err(|error| Error::new(ErrorKind::SendRequest(error)))?;
        let status = response.status();

        if !status.is_success() {
            let body = response
                .text()
                .unwrap_or_else(|error| format!("failed to read response body: {error}"));
            // a proxy can answer with a whole page, and the start of it says enough
            let body = match body.char_indices().nth(MAX_ERROR_BODY_CHARS) {
                Some((end, _)) => format!("{}...", &body[..end]),
                None => body,
            };
            return Err(Error::new(ErrorKind::Rejected { status, body }));
        }

        let inserted: InsertResponse = response
            .json()
            .map_err(|error| Error::new(ErrorKind::DecodeResponse(error)))?;

        // partial ack means braintrust dropped events, report failure not a fake success
        traces::check_acknowledgment(&inserted, payload.event_count())
            .map_err(|(expected, actual)| Error::new(ErrorKind::UnexpectedRowCount { expected, actual }))?;

        Ok(inserted)
    }
}

fn successful_attachment_response(response: Response) -> Result<Response, AttachmentError> {
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(attachment_http_error(response))
    }
}

fn describe_reconciliation_error(failure: AttachmentError, error: ReconcileError) -> AttachmentError {
    let outcome = match error {
        ReconcileError::ReportedError(detail) => AttachmentError::ReportedError(detail),
        ReconcileError::Unknown { detail, source } => AttachmentError::OutcomeUnknown {
            detail,
            source: source.map(Box::new),
        },
    };
    AttachmentError::Reconciliation {
        failure: Box::new(failure),
        outcome: Box::new(outcome),
    }
}

fn is_definite_upload_rejection(status: StatusCode) -> bool {
    status.is_client_error()
        && !matches!(
            status,
            StatusCode::REQUEST_TIMEOUT
                | StatusCode::CONFLICT
                | StatusCode::PRECONDITION_FAILED
                | StatusCode::TOO_MANY_REQUESTS
        )
}

fn safe_attachment_detail(detail: &str) -> String {
    if detail.contains("http://") || detail.contains("https://") {
        "response includes a URL; detail omitted".to_owned()
    } else {
        detail.chars().take(MAX_ATTACHMENT_ERROR_CHARS).collect()
    }
}

fn attachment_http_error(response: Response) -> AttachmentError {
    let status = response.status();
    let body = response.text().unwrap_or_default();
    AttachmentError::Rejected {
        context: String::new(),
        status,
        detail: safe_attachment_detail(&body),
    }
}

fn pack_error(error: PackError) -> Error {
    Error::new(match error {
        PackError::Encode(source) => ErrorKind::EncodeEvent(source),
        PackError::EventTooLarge { size, limit } => ErrorKind::EventTooLarge { size, limit },
    })
}

fn payloads(events: &EventBatch, limit: usize) -> Result<Vec<Payload>, Error> {
    let _span = tracing::info_span!("pack").entered();
    traces::pack(&events.events, limit).map_err(pack_error)
}

#[cfg(test)]
pub fn write(config: &Braintrust, events: &EventBatch) -> Result<InsertResponse, Error> {
    Writer::new(config)?.write(events)
}
pub fn write_with_client(client: &Client, events: &EventBatch) -> Result<InsertResponse, Error> {
    Writer {
        client: client.clone(),
        config: client.config(),
        backoff_base: BACKOFF_BASE,
    }
    .write(events)
}
pub fn validate_attachments(client: &Client, attachments: &[Attachment]) -> Result<(), Error> {
    let writer = Writer {
        client: client.clone(),
        config: client.config(),
        backoff_base: BACKOFF_BASE,
    };
    if attachments.len() > client.config().max_attachment_uploads {
        return Err(Error::new(ErrorKind::Attachment(
            format!(
                "{} attachments exceed attachments.max_uploads ({})",
                attachments.len(),
                client.config().max_attachment_uploads
            )
            .into(),
        )));
    }
    let mut total = 0;
    for attachment in attachments {
        let size = fs::metadata(&attachment.path)
            .map_err(|error| {
                Error::new(ErrorKind::Attachment(AttachmentError::Io {
                    context: attachment.path.clone(),
                    source: error,
                }))
            })?
            .len();
        writer.check_attachment_size(attachment, size, total)?;
        total += size;
    }
    Ok(())
}

pub fn upload(client: &Client, attachments: &[Attachment]) -> Result<(), Error> {
    let writer = Writer {
        client: client.clone(),
        config: client.config(),
        backoff_base: BACKOFF_BASE,
    };
    let contents = writer.preflight_attachments(attachments)?;
    if !attachments.is_empty() {
        writer.upload_attachments(attachments, &contents)?;
    }
    Ok(())
}

pub fn insert_events(client: &Client, url: &str, events: &[serde_json::Value]) -> Result<InsertResponse, Error> {
    let writer = Writer {
        client: client.clone(),
        config: client.config(),
        backoff_base: BACKOFF_BASE,
    };
    let payloads = traces::pack(events, MAX_PAYLOAD_BYTES).map_err(pack_error)?;
    writer.insert_payloads(url, payloads)
}

// what a write would send, without sending it
pub struct PackStats {
    pub payload_count: usize,
    pub body_bytes: usize,
}

pub fn pack_stats(events: &EventBatch) -> Result<PackStats, Error> {
    let payloads = payloads(events, MAX_PAYLOAD_BYTES)?;

    Ok(PackStats {
        payload_count: payloads.len(),
        body_bytes: payloads.iter().map(|payload| payload.body_len).sum(),
    })
}

#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    // how many of the rows Braintrust acknowledged before an insert failed
    written: Option<(usize, usize)>,
}

#[derive(Debug)]
pub enum ErrorKind {
    Attachment(AttachmentError),
    InsertAfterAttachments { uploaded: usize, source: Box<Error> },
    BuildClient(super::Error),
    EncodeEvent(serde_json::Error),
    EventTooLarge { size: usize, limit: usize },
    SendRequest(super::Error),
    Rejected { status: StatusCode, body: String },
    DecodeResponse(reqwest::Error),
    UnexpectedRowCount { expected: usize, actual: usize },
    RetriesExhausted { attempts: u32, source: Box<Error> },
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Attachment(source) => source.fmt(formatter),
            Self::InsertAfterAttachments { uploaded, source } => write!(
                formatter,
                "{uploaded} attachment(s) uploaded, but log insertion failed: {source}"
            ),
            Self::BuildClient(source) => write!(formatter, "failed to build HTTP client: {source}"),
            Self::EncodeEvent(source) => write!(formatter, "failed to encode an event as JSON: {source}"),
            Self::EventTooLarge { size, limit } => {
                write!(
                    formatter,
                    "a single event of {size} bytes exceeds the {limit} byte payload limit"
                )
            }
            Self::SendRequest(source) => write!(formatter, "failed to send request: {source}"),
            Self::Rejected { status, body, .. } => {
                write!(formatter, "Braintrust rejected the request with {status}: {body}")
            }
            Self::DecodeResponse(source) => write!(formatter, "failed to decode Braintrust response: {source}"),
            Self::UnexpectedRowCount { expected, actual } => {
                write!(
                    formatter,
                    "Braintrust acknowledged {actual} rows, but {expected} events were submitted"
                )
            }
            Self::RetriesExhausted { attempts: 1, source } => write!(formatter, "insert failed after 1 attempt: {source}"),
            Self::RetriesExhausted { attempts, source } => {
                write!(formatter, "insert failed after {attempts} attempts: {source}")
            }
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind.fmt(formatter)?;
        match self.written {
            Some((written, total)) => write!(formatter, " ({written} of {total} rows were written)"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            ErrorKind::Attachment(source) => Some(source),
            ErrorKind::InsertAfterAttachments { source, .. } | ErrorKind::RetriesExhausted { source, .. } => {
                Some(source.as_ref())
            }
            ErrorKind::BuildClient(source) | ErrorKind::SendRequest(source) => Some(source),
            ErrorKind::EncodeEvent(source) => Some(source),
            ErrorKind::DecodeResponse(source) => Some(source),
            _ => None,
        }
    }
}

impl Error {
    fn new(kind: ErrorKind) -> Self {
        Self { kind, written: None }
    }

    /// How many rows Braintrust acknowledged, and how many were sent, when an insert failed part way.
    pub fn written(&self) -> Option<(usize, usize)> {
        self.written
    }

    fn should_split(&self, event_count: usize) -> bool {
        matches!(&self.kind, ErrorKind::Rejected { status, .. } if traces::should_split(status.as_u16(), event_count))
    }

    // worth retrying: the request never got a verdict, the server was overloaded, or it failed
    // internally; 4xx rejections (including 413, which the split path handles) are final
    fn is_transient(&self) -> bool {
        match &self.kind {
            ErrorKind::SendRequest(source) => source.is_timeout() || source.is_connect(),
            ErrorKind::Rejected { status, .. } => status.is_server_error() || *status == StatusCode::TOO_MANY_REQUESTS,
            _ => false,
        }
    }

    /// Returns the write failure and its associated context.
    pub fn kind(&self) -> &ErrorKind {
        &self.kind
    }
}

pub fn client_error(error: super::Error) -> Error {
    Error::new(ErrorKind::BuildClient(error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mocking::data::{self, Distribution, Format as _};
    use crate::providers::braintrust::mocking::compile;
    use crate::providers::braintrust::mocking::data::{Event, Format, SpanAttributes};
    use serde_json::{Map as JsonMap, Value as JsonValue};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc::{self, Receiver};
    use std::thread;
    use std::time::{Duration, SystemTime};
    use uuid::Uuid;

    #[test]
    fn writes_events_to_braintrust() {
        let project_id = Uuid::new_v4();
        let response = serde_json::json!({ "row_ids": ["1", "2", "3", "4", "5"] }).to_string();
        let (api_url, request) = serve_once(StatusCode::OK, response);
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.request_timeout = Duration::from_secs(1);
        let model = compile(
            r#"(send_root:task{name: "send"} {input: send.input});
(first:task{name: "first"} {});
(second:task{name: "second"} {});
(third:task{name: "third"} {});
(fourth:task{name: "fourth"} {});
(send:agent {input: null, output: null});
(send)-|:control|->(send_root)-|:calls|->(first)-|:control|->(second)-|:control|->(third)-|:control|->(fourth);"#,
        )
        .unwrap();
        let events = data::generate(
            model,
            1,
            Duration::from_secs(3_600),
            Distribution::Even,
            SystemTime::now(),
            0,
            &Format,
        )
        .unwrap();
        let events = Format.encode(&events).unwrap();

        let inserted = write(&config, &events).unwrap();
        let request = request.recv_timeout(Duration::from_secs(1)).unwrap();
        let (headers, body) = split_request(&request);
        let payload: JsonValue = serde_json::from_slice(body).unwrap();

        assert!(headers.starts_with(&format!("POST /v1/project_logs/{project_id}/insert HTTP/1.1\r\n")));
        assert!(headers.to_ascii_lowercase().contains("authorization: bearer secret\r\n"));
        assert_eq!(payload["events"].as_array().unwrap().len(), 5);
        assert_eq!(inserted.row_ids.as_ref(), ["1", "2", "3", "4", "5"]);
    }

    #[test]
    fn preserves_rejected_response_details() {
        let project_id = Uuid::new_v4();
        let (api_url, _request) = serve_once(StatusCode::BAD_REQUEST, r#"{"error":"invalid event"}"#.to_owned());
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.request_timeout = Duration::from_secs(1);
        let model = compile(
            r#"(example_root:task{name: "example"} {input: example.input});
(example:agent {input: null, output: null});
(example)-|:control|->(example_root);"#,
        )
        .unwrap();
        let events = data::generate(
            model,
            1,
            Duration::from_secs(3_600),
            Distribution::Even,
            SystemTime::now(),
            0,
            &Format,
        )
        .unwrap();
        let events = Format.encode(&events).unwrap();

        let error = write(&config, &events).unwrap_err();

        assert!(matches!(
            error.kind(),
            ErrorKind::Rejected { status, body, .. }
                if *status == StatusCode::BAD_REQUEST && body == r#"{"error":"invalid event"}"#
        ));
    }

    #[test]
    fn packs_events_into_payloads_under_the_limit() {
        let limit = 600;
        let events = event_batch(10, 0);

        let payloads = payloads(&events, limit).unwrap();

        assert!(payloads.len() > 1);
        let mut ids = Vec::new();
        for payload in &payloads {
            let body = payload.body();
            assert!(body.len() <= limit);
            let parsed: JsonValue = serde_json::from_slice(&body).unwrap();
            let batch = parsed["events"].as_array().unwrap();
            assert_eq!(batch.len(), payload.event_count());
            ids.extend(batch.iter().map(|event| event["id"].as_str().unwrap().to_owned()));
        }
        let expected: Vec<_> = (0..10).map(|index| format!("event-{index}")).collect();
        assert_eq!(ids, expected);
    }

    #[test]
    fn rejects_events_larger_than_the_payload_limit() {
        let events = event_batch(1, 300);

        let error = payloads(&events, 200).unwrap_err();

        assert!(matches!(error.kind(), ErrorKind::EventTooLarge { size: _, limit: 200 }));
    }

    #[test]
    fn splits_writes_across_payloads() {
        let project_id = Uuid::new_v4();
        let (api_url, requests) = serve(vec![
            (StatusCode::OK, serde_json::json!({ "row_ids": ["1", "2"] }).to_string()),
            (StatusCode::OK, serde_json::json!({ "row_ids": ["3"] }).to_string()),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.request_timeout = Duration::from_secs(5);
        // one worker so the payloads arrive in order; the fake server replies by arrival
        config.write_concurrency = 1;
        // three ~1MiB events: two fit under the 2.5MiB cap, the third spills into a second payload
        let events = event_batch(3, 1024 * 1024);

        let inserted = write(&config, &events).unwrap();

        assert_eq!(inserted.row_ids.as_ref(), ["1", "2", "3"]);
        for expected_count in [2, 1] {
            let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
            let (_, body) = split_request(&request);
            assert!(body.len() <= MAX_PAYLOAD_BYTES);
            let payload: JsonValue = serde_json::from_slice(body).unwrap();
            assert_eq!(payload["events"].as_array().unwrap().len(), expected_count);
        }
    }

    #[test]
    fn writes_payloads_concurrently_and_preserves_event_order() {
        let project_id = Uuid::new_v4();
        // eight ~1MiB events pack into four payloads, written by four workers at once
        let api_url = serve_matching(4);
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.request_timeout = Duration::from_secs(5);
        let events = event_batch(8, 1024 * 1024);

        let inserted = write(&config, &events).unwrap();

        let expected: Vec<_> = (0..8).map(|index| format!("event-{index}")).collect();
        assert_eq!(inserted.row_ids.as_ref(), expected.as_slice());
    }

    #[test]
    fn splits_and_retries_when_the_server_rejects_a_payload_as_too_large() {
        let project_id = Uuid::new_v4();
        let (api_url, requests) = serve(vec![
            (StatusCode::PAYLOAD_TOO_LARGE, r#"{"message": "Request Too Long"}"#.to_owned()),
            (StatusCode::OK, serde_json::json!({ "row_ids": ["1"] }).to_string()),
            (StatusCode::OK, serde_json::json!({ "row_ids": ["2"] }).to_string()),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.request_timeout = Duration::from_secs(5);
        let events = event_batch(2, 64);

        let inserted = write(&config, &events).unwrap();

        assert_eq!(inserted.row_ids.as_ref(), ["1", "2"]);
        // one rejected request for the pair, then one per half in original order
        for expected_ids in [vec!["event-0", "event-1"], vec!["event-0"], vec!["event-1"]] {
            let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
            let (_, body) = split_request(&request);
            let payload: JsonValue = serde_json::from_slice(body).unwrap();
            let ids: Vec<_> = payload["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|event| event["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, expected_ids);
        }
    }

    #[test]
    fn retries_transient_failures_until_success() {
        let project_id = Uuid::new_v4();
        let (api_url, requests) = serve(vec![
            (StatusCode::SERVICE_UNAVAILABLE, "{}".to_owned()),
            (StatusCode::OK, serde_json::json!({ "row_ids": ["1", "2", "3"] }).to_string()),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.request_timeout = Duration::from_secs(5);
        let mut writer = Writer::new(&config).unwrap();
        writer.backoff_base = Duration::from_millis(1);
        let events = event_batch(3, 0);

        let inserted = writer.write(&events).unwrap();

        assert_eq!(inserted.row_ids.as_ref(), ["1", "2", "3"]);
        // the rejected attempt and the successful retry both reached the server
        for _ in 0..2 {
            requests.recv_timeout(Duration::from_secs(5)).unwrap();
        }
    }

    #[test]
    fn gives_up_after_exhausting_retries() {
        let project_id = Uuid::new_v4();
        let (api_url, _requests) = serve(vec![(StatusCode::BAD_GATEWAY, "{}".to_owned()); 4]);
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.retry_attempts = 4;
        config.request_timeout = Duration::from_secs(5);
        let mut writer = Writer::new(&config).unwrap();
        writer.backoff_base = Duration::from_millis(1);
        let events = event_batch(1, 0);

        let error = writer.write(&events).unwrap_err();

        assert!(matches!(error.kind(), ErrorKind::RetriesExhausted { attempts: 4, .. }));
        assert!(error.to_string().contains("after 4 attempts"));
    }

    #[test]
    fn a_failed_write_says_how_many_rows_were_written() {
        let project_id = Uuid::new_v4();
        // the pair is refused as too large and split, the first half is taken and the second is refused
        let (api_url, _requests) = serve(vec![
            (StatusCode::PAYLOAD_TOO_LARGE, "{}".to_owned()),
            (StatusCode::OK, serde_json::json!({ "row_ids": ["1"] }).to_string()),
            (StatusCode::UNPROCESSABLE_ENTITY, "x".repeat(5_000)),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.write_concurrency = 1;
        config.request_timeout = Duration::from_secs(5);
        let events = event_batch(2, 0);

        let error = write(&config, &events).unwrap_err();

        assert_eq!(error.written(), Some((1, 2)));
        assert!(error.to_string().ends_with("(1 of 2 rows were written)"), "{error}");
        // a long answer is cut short
        assert!(matches!(error.kind(), ErrorKind::Rejected { body, .. } if body.len() == MAX_ERROR_BODY_CHARS + 3));
    }

    #[test]
    fn does_not_retry_final_rejections() {
        let project_id = Uuid::new_v4();
        let (api_url, requests) = serve_once(StatusCode::UNPROCESSABLE_ENTITY, "{}".to_owned());
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.request_timeout = Duration::from_secs(5);
        let mut writer = Writer::new(&config).unwrap();
        writer.backoff_base = Duration::from_millis(1);
        let events = event_batch(1, 0);

        let error = writer.write(&events).unwrap_err();

        assert!(matches!(error.kind(), ErrorKind::Rejected { .. }));
        requests.recv_timeout(Duration::from_secs(5)).unwrap();
        // a second request would mean the 4xx was retried
        assert!(requests.recv_timeout(Duration::from_millis(100)).is_err());
    }

    #[test]
    fn surfaces_the_rejection_when_a_single_event_payload_is_too_large() {
        let project_id = Uuid::new_v4();
        let (api_url, _requests) = serve_once(StatusCode::PAYLOAD_TOO_LARGE, r#"{"message": "Request Too Long"}"#.to_owned());
        let mut config = Braintrust::new("secret".to_owned(), project_id);
        config.api_url = api_url;
        config.request_timeout = Duration::from_secs(5);
        let events = event_batch(1, 64);

        let error = write(&config, &events).unwrap_err();

        assert!(matches!(error.kind(), ErrorKind::Rejected { status, .. } if *status == StatusCode::PAYLOAD_TOO_LARGE));
    }

    #[test]
    fn rejected_attachment_upload_reports_error_status_and_skips_insert() {
        let (file, events) = attachment_batch();
        let org_id = Uuid::new_v4();
        let (api_url, requests) = serve(vec![
            (
                StatusCode::OK,
                serde_json::json!({ "org_id": org_id.to_string() }).to_string(),
            ),
            (StatusCode::OK, attachment_init_response()),
            (StatusCode::FORBIDDEN, "signed-url-secret".to_owned()),
            (StatusCode::OK, "{}".to_owned()),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), Uuid::new_v4());
        config.api_url = api_url;

        let error = write(&config, &events).unwrap_err().to_string();
        fs::remove_file(file).unwrap();

        assert!(error.contains("signed upload rejected with HTTP 403"), "{error}");
        assert!(error.contains(&events.attachments[0].path), "{error}");
        assert!(error.contains("no log rows inserted"), "{error}");
        assert!(!error.contains("signed-url-secret"), "{error}");
        for _ in 0..3 {
            requests.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        let (headers, body) = split_request(&request);
        assert!(headers.starts_with("POST /attachment/status HTTP/1.1\r\n"));
        let status: JsonValue = serde_json::from_slice(body).unwrap();
        assert_eq!(status["status"]["upload_status"], "error");
        assert!(status["status"]["error_message"].as_str().unwrap().contains("HTTP 403"));
    }

    #[test]
    fn attachment_initialization_conflict_is_reported_without_retry() {
        let (file, events) = attachment_batch();
        let (api_url, requests) = serve(vec![
            (
                StatusCode::OK,
                serde_json::json!({ "org_id": Uuid::new_v4().to_string() }).to_string(),
            ),
            (StatusCode::CONFLICT, r#"{"error":"key already exists"}"#.to_owned()),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), Uuid::new_v4());
        config.api_url = api_url;

        let error = write(&config, &events).unwrap_err().to_string();
        fs::remove_file(file).unwrap();

        assert!(error.contains("initialization failed: HTTP 409"), "{error}");
        assert!(error.contains("key already exists"), "{error}");
        assert!(error.contains("no log rows inserted"), "{error}");
        requests.recv_timeout(Duration::from_secs(2)).unwrap();
        let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(split_request(&request).0.starts_with("POST /attachment HTTP/1.1\r\n"));
    }

    #[test]
    fn reconciles_an_uncertain_upload_before_inserting_logs() {
        let (file, events) = attachment_batch();
        let bytes = fs::metadata(&file).unwrap().len();
        let org_id = Uuid::new_v4();
        let (api_url, requests) = serve(vec![
            (
                StatusCode::OK,
                serde_json::json!({ "org_id": org_id.to_string() }).to_string(),
            ),
            (StatusCode::OK, attachment_init_response()),
            (StatusCode::SERVICE_UNAVAILABLE, "{}".to_owned()),
            (
                StatusCode::OK,
                serde_json::json!({ "status": { "upload_status": "uploading" }, "contentLength": bytes }).to_string(),
            ),
            (StatusCode::OK, "{}".to_owned()),
            (StatusCode::OK, serde_json::json!({ "row_ids": ["row"] }).to_string()),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), Uuid::new_v4());
        config.api_url = api_url;

        let inserted = write(&config, &events).unwrap();
        fs::remove_file(file).unwrap();

        assert_eq!(inserted.row_count(), 1);
        for _ in 0..3 {
            requests.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        let (headers, _) = split_request(&request);
        assert!(headers.starts_with("GET /attachment?"));
        assert!(headers.contains("key="));
        let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        let (headers, body) = split_request(&request);
        assert!(headers.starts_with("POST /attachment/status HTTP/1.1\r\n"));
        let status: JsonValue = serde_json::from_slice(body).unwrap();
        assert_eq!(status["status"]["upload_status"], "done");
        let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(split_request(&request).0.starts_with("POST /v1/project_logs/"));
    }

    #[test]
    fn retries_transient_attachment_status_failures() {
        let (file, events) = attachment_batch();
        let org_id = Uuid::new_v4();
        let (api_url, requests) = serve(vec![
            (
                StatusCode::OK,
                serde_json::json!({ "org_id": org_id.to_string() }).to_string(),
            ),
            (StatusCode::OK, attachment_init_response()),
            (StatusCode::OK, "{}".to_owned()),
            (StatusCode::SERVICE_UNAVAILABLE, r#"{"error":"try again"}"#.to_owned()),
            (StatusCode::OK, "{}".to_owned()),
            (StatusCode::OK, serde_json::json!({ "row_ids": ["row"] }).to_string()),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), Uuid::new_v4());
        config.api_url = api_url;
        let mut writer = Writer::new(&config).unwrap();
        writer.backoff_base = Duration::from_millis(1);

        let inserted = writer.write(&events).unwrap();
        fs::remove_file(file).unwrap();

        assert_eq!(inserted.row_count(), 1);
        for _ in 0..3 {
            requests.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        for _ in 0..2 {
            let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(split_request(&request).0.starts_with("POST /attachment/status HTTP/1.1\r\n"));
        }
        let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(split_request(&request).0.starts_with("POST /v1/project_logs/"));
    }

    #[test]
    fn completion_status_failure_stops_before_log_insertion() {
        let (file, events) = attachment_batch();
        let (api_url, requests) = serve(vec![
            (
                StatusCode::OK,
                serde_json::json!({ "org_id": Uuid::new_v4().to_string() }).to_string(),
            ),
            (StatusCode::OK, attachment_init_response()),
            (StatusCode::OK, "{}".to_owned()),
            (StatusCode::BAD_REQUEST, r#"{"error":"invalid status"}"#.to_owned()),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), Uuid::new_v4());
        config.api_url = api_url;

        let error = write(&config, &events).unwrap_err().to_string();
        fs::remove_file(file).unwrap();

        assert!(
            error.contains("file uploaded, but completion status update failed"),
            "{error}"
        );
        assert!(error.contains("HTTP 400"), "{error}");
        assert!(error.contains("no log rows inserted"), "{error}");
        for _ in 0..3 {
            requests.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(split_request(&request).0.starts_with("POST /attachment/status HTTP/1.1\r\n"));
    }

    #[test]
    fn unresolved_upload_failure_does_not_mark_status_or_insert_logs() {
        let (file, events) = attachment_batch();
        let (api_url, requests) = serve(vec![
            (
                StatusCode::OK,
                serde_json::json!({ "org_id": Uuid::new_v4().to_string() }).to_string(),
            ),
            (StatusCode::OK, attachment_init_response()),
            (StatusCode::SERVICE_UNAVAILABLE, "{}".to_owned()),
            (StatusCode::NOT_FOUND, "{}".to_owned()),
            (StatusCode::NOT_FOUND, "{}".to_owned()),
            (StatusCode::NOT_FOUND, "{}".to_owned()),
        ]);
        let mut config = Braintrust::new("secret".to_owned(), Uuid::new_v4());
        config.api_url = api_url;
        let mut writer = Writer::new(&config).unwrap();
        writer.backoff_base = Duration::from_millis(1);

        let error = writer.write(&events).unwrap_err().to_string();
        fs::remove_file(file).unwrap();

        assert!(error.contains("upload outcome unknown"), "{error}");
        assert!(error.contains("attachment status was left unchanged"), "{error}");
        assert!(error.contains("no log rows inserted"), "{error}");
        for _ in 0..3 {
            requests.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        for _ in 0..MAX_ATTACHMENT_RECONCILE_ATTEMPTS {
            let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(split_request(&request).0.starts_with("GET /attachment?"));
        }
    }

    #[test]
    fn attachment_limits_fail_before_any_request() {
        let (first, mut events) = attachment_batch();
        let second = std::env::temp_dir().join(format!("bts-attachment-limit-{}", Uuid::new_v4()));
        fs::write(&second, b"sample").unwrap();
        let mut config = Braintrust::new("secret".to_owned(), Uuid::new_v4());
        config.api_url = "http://127.0.0.1:9".to_owned();

        config.max_attachment_file_bytes = 5;
        let error = write(&config, &events).unwrap_err().to_string();
        assert!(error.contains("attachments.max_file_bytes"), "{error}");

        let mut other = events.attachments[0].clone();
        other.path = second.display().to_string();
        other.filename = second.file_name().unwrap().to_string_lossy().into_owned();
        other.key = Uuid::new_v4().to_string();
        events.attachments = vec![events.attachments[0].clone(), other].into_boxed_slice();

        config.max_attachment_file_bytes = 6;
        config.max_attachment_uploads = 1;
        let error = write(&config, &events).unwrap_err().to_string();
        assert!(error.contains("attachments.max_uploads"), "{error}");

        config.max_attachment_uploads = 2;
        config.max_attachment_total_bytes = 10;
        let error = write(&config, &events).unwrap_err().to_string();
        assert!(error.contains("attachments.max_total_bytes"), "{error}");

        fs::remove_file(first).unwrap();
        fs::remove_file(second).unwrap();
    }

    fn attachment_batch() -> (std::path::PathBuf, EventBatch) {
        let file = std::env::temp_dir().join(format!("bts-attachment-failure-{}", Uuid::new_v4()));
        fs::write(&file, b"sample").unwrap();
        let mut events = event_batch(1, 0);
        events.attachments = vec![Attachment {
            path: file.display().to_string(),
            filename: file.file_name().unwrap().to_string_lossy().into_owned(),
            content_type: "application/octet-stream".to_owned(),
            key: Uuid::new_v4().to_string(),
        }]
        .into_boxed_slice();
        (file, events)
    }

    fn attachment_init_response() -> String {
        serde_json::json!({
            "signedUrl": "$API_URL/blob",
            "headers": { "If-None-Match": "*" },
        })
        .to_string()
    }

    fn event_batch(count: usize, input_bytes: usize) -> EventBatch {
        let events = (0..count)
            .map(|index| Event {
                id: format!("event-{index}"),
                span_id: format!("span-{index}"),
                root_span_id: "span-0".to_owned(),
                span_parents: Box::new([]),
                created: "2026-01-01T00:00:00Z".to_owned(),
                span_attributes: SpanAttributes {
                    name: "root".to_owned(),
                    kind: "task".to_owned(),
                    purpose: None,
                },
                input: (input_bytes > 0).then(|| JsonValue::String("x".repeat(input_bytes))),
                output: None,
                expected: None,
                error: None,
                metadata: None,
                scores: None,
                metrics: JsonMap::new(),
                tags: Box::new([]),
            })
            .collect();

        EventBatch {
            attachments: Box::new([]),
            events,
            trace_count: count,
        }
    }

    fn serve_once(status: StatusCode, body: String) -> (String, Receiver<Vec<u8>>) {
        serve(vec![(status, body)])
    }

    fn serve(responses: Vec<(StatusCode, String)>) -> (String, Receiver<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = mpsc::channel();

        thread::spawn(move || {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                sender.send(request).unwrap();

                let body = body.replace("$API_URL", &format!("http://{address}"));
                let reason = status.canonical_reason().unwrap_or("Unknown");
                write!(
                    stream,
                    "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status.as_u16(),
                    reason,
                    body.len(),
                    body,
                )
                .unwrap();
            }
        });

        (format!("http://{address}"), receiver)
    }

    // acknowledges each request with the event ids it carried, so concurrent
    // requests get the right response regardless of arrival order
    fn serve_matching(connections: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();

        thread::spawn(move || {
            for _ in 0..connections {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                let (_, body) = split_request(&request);
                let payload: JsonValue = serde_json::from_slice(body).unwrap();
                let row_ids: Vec<_> = payload["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|event| event["id"].clone())
                    .collect();
                let body = serde_json::json!({ "row_ids": row_ids }).to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body,
                )
                .unwrap();
            }
        });

        format!("http://{address}")
    }

    fn read_request(stream: &mut TcpStream) -> Vec<u8> {
        stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 4096];

        loop {
            let read = stream.read(&mut buffer).unwrap();
            request.extend_from_slice(&buffer[..read]);

            let Some(header_end) = request.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let body_start = header_end + 4;
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(str::trim)
                        .map(str::to_owned)
                })
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or_default();

            if request.len() >= body_start + content_length {
                return request;
            }
        }
    }

    fn split_request(request: &[u8]) -> (&str, &[u8]) {
        let header_end = request.windows(4).position(|window| window == b"\r\n\r\n").unwrap();
        let headers = std::str::from_utf8(&request[..header_end + 4]).unwrap();
        (headers, &request[header_end + 4..])
    }
}
