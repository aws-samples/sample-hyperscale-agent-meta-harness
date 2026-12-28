//! The audit object: one immutable record per call under `runs/<run>/agents/direct/research/audit/`. S3 cannot append, so each call writes
//! its own. The record holds the exact query and URLs (and the provider and counts), never a header, a key or fetched text.

use crate::ports::{Blobs, Fail};
use harness_protocol::research::{
    AUDIT_SCHEMA, AuditInput, AuditObject, AuditStatus, ResearchErrorCode, ResearchOp,
    ResearchProvider, s3,
};

/// What an operation knows for its audit object; the handler adds who, when and how it ended.
#[derive(Clone, Debug)]
pub struct AuditDraft {
    pub op: ResearchOp,
    pub input: AuditInput,
    pub credits: Option<u32>,
    pub items: Vec<String>,
    pub seen_before: Option<bool>,
    pub upstream_request_id: Option<String>,
    pub job_id: Option<String>,
}

impl AuditDraft {
    pub fn new(op: ResearchOp) -> Self {
        Self {
            op,
            input: AuditInput::default(),
            credits: None,
            items: Vec::new(),
            seen_before: None,
            upstream_request_id: None,
            job_id: None,
        }
    }
}

/// `2026-10-16T15:00:00Z`
pub fn rfc3339(ms: u64) -> String {
    harness_protocol::common::rfc3339_of_unix(i64::try_from(ms / 1000).unwrap_or(i64::MAX))
}

/// A request id made safe for a key: letters, digits, `.`, `_`, `-`, at most 64 characters.
pub fn safe_id(id: &str) -> String {
    let s: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if s.is_empty() { "unknown".into() } else { s }
}

/// How a call ended, as the audit object records it: policy refusals and limits are `refused`, mistakes and upstream failures `error`.
pub fn status_of(code: Option<ResearchErrorCode>) -> AuditStatus {
    use ResearchErrorCode as C;
    match code {
        None => AuditStatus::Ok,
        Some(
            C::Disabled
            | C::RefusedSecret
            | C::RefusedUrl
            | C::RefusedUnseenUrl
            | C::RefusedHost
            | C::LimitCalls
            | C::LimitBytes
            | C::LimitRate,
        ) => AuditStatus::Refused,
        Some(_) => AuditStatus::Error,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build(
    run: &str,
    agent: &str,
    provider: ResearchProvider,
    request_id: &str,
    now_ms: u64,
    ms: u64,
    code: Option<ResearchErrorCode>,
    d: AuditDraft,
) -> AuditObject {
    AuditObject {
        schema: AUDIT_SCHEMA.to_string(),
        run: run.to_string(),
        agent: agent.to_string(),
        op: d.op,
        provider,
        at: rfc3339(now_ms),
        request_id: request_id.to_string(),
        status: status_of(code),
        code,
        ms,
        input: d.input,
        credits: d.credits,
        items: d.items,
        seen_before: d.seen_before,
        upstream_request_id: d.upstream_request_id,
        job_id: d.job_id,
    }
}

/// Writes the object (create-only). A key that exists is not overwritten and is an error: request ids are unique.
pub async fn write<B: Blobs>(blobs: &B, a: &AuditObject) -> Result<(), Fail> {
    let key = s3::audit_key(&a.run, &stamp_of(a), &safe_id(&a.request_id));
    let body = serde_json::to_vec(a).map_err(|e| Fail::internal(format!("audit object: {e}")))?;
    match blobs.put_new(&key, body, "application/json").await? {
        crate::ports::PutOutcome::Created => Ok(()),
        crate::ports::PutOutcome::Exists => {
            Err(Fail::internal("an audit object with this key exists"))
        }
    }
}

fn stamp_of(a: &AuditObject) -> String {
    // `at` is RFC 3339 UTC written by `rfc3339`; the key part drops the separators.
    a.at.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}
