//! Where the clean-checkout test report is stored (issue 1488). The report is checked, written under the run's data directory and put
//! create-only (`If-None-Match: *`, three tries) at `runs/<run>/agents/direct/turns/<n>/test-report.json`. When the storage refuses that
//! file (a read-only or full root volume, `end_files::refused_by_storage`), its bytes are held in an anonymous memory file instead
//! (`end_files::SummaryFile::write_named`, issue 1406) and every put reads that; the report is then stored as it would be from the disk,
//! and only the log line names the refused path. [`store`] returns one outcome ([`Saved`]) with the conflict beside it:
//!
//! - [`Saved::Whole`]: the report as it was made, cut to its bounds ([`TestReport::bounded`]).
//! - [`Saved::WithoutOutputs`]: the whole report was refused (its bounds, its encoding, the local write, a panic while it was prepared) or
//!   its three puts failed, so the same report with every `outputTail` emptied ([`without_outputs`]) was stored, with the same three tries.
//!   That second report is tried only while the time left before the driver's ceiling for the call is at least the time the whole
//!   report's puts took.
//! - [`Saved::Not`]: nothing was stored; `why` is a short fixed phrase, and the store's own words stay in the log line.
//!
//! A report counts as stored only when S3 accepted it with its SHA-256 checksum and answered with a record that validates ([`OutputPin`]):
//! the record `turn-complete` carries and run-session reads. A key that holds another writer's object is today's one conflict: one
//! `upload-conflict` event, then agentd's own report written over it with its own record. A 412 to the shorter report is told apart by
//! the stored object's checksum: the whole report's (an earlier answer was lost) is [`Saved::Whole`], the shorter one's is
//! [`Saved::WithoutOutputs`], any other is that conflict, and one that cannot be read back is no conflict and is not saved. The bytes are pretty JSON within [`MAX_REPORT_BYTES`], else compact ([`encode`]).

use crate::direct::TEST_REPORT_OBJECT;
use crate::direct::classify::{
    not_replaced_text, upload_conflict_payload, upload_conflict_text, upload_detail,
};
use crate::direct::end_files::SummaryFile;
use crate::direct::hooks::{CatchUnwind, HookEnv};
use crate::s3::{PutNew, S3Objects};
use crate::time::{format_rfc3339, now_unix};
use harness_core::refusal::redact;
use harness_protocol::api::internal::ProcessCredentials;
use harness_protocol::direct::{MAX_REPORT_BYTES, TestReport, TestReportStatus, TestStep, s3};
use harness_protocol::envelope::EventType;
use harness_protocol::output_pins::{OutputPin, sha256_hex};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::time::{Duration, Instant};

/// The report object is written with three tries (the first and two more), whether it is the create-only write or the write over a
/// foreign object.
const REPORT_PUT_RETRIES: u32 = 2;

/// Why a report was not stored whole, or not at all: one short phrase per path, never a store's own words.
pub const WHY_OVER_BOUND: &str = "it was over the 16 MiB bound";
pub const WHY_BROKE_BOUNDS: &str = "it broke its own bounds";
pub const WHY_REFUSED: &str = "the store refused it three times";
pub const WHY_NO_CREDENTIALS: &str = "the run had no credentials for the store";
pub const WHY_NOT_WRITTEN: &str = "it could not be written to the worker's disk";
pub const WHY_NO_TIME: &str = "no time was left to store a shorter report";
/// A panic while the report was encoded, checked or written.
pub const WHY_NOT_PREPARED: &str = "it could not be prepared inside the harness";
/// A put that S3 answered with no record agentd can send in `turn-complete`.
pub const WHY_NO_RECORD: &str = "the store answered with no record of it";

/// The reason of the `not_run` report agentd stores when the report step panicked while it was polled ([`caught`]).
pub const REPORT_STEP_FAILED: &str = "the report step failed inside the harness";

/// What became of the report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    /// The report as it was made, cut to its bounds.
    Whole { pin: OutputPin },
    /// The same report with every output emptied; `why` says why the whole one is not in the store.
    WithoutOutputs { pin: OutputPin, why: &'static str },
    /// Nothing was stored.
    Not { why: &'static str },
}

impl Saved {
    /// The record of the stored object, which the driver sends in `turn-complete`.
    pub fn pin(&self) -> Option<&OutputPin> {
        match self {
            Self::Whole { pin } | Self::WithoutOutputs { pin, .. } => Some(pin),
            Self::Not { .. } => None,
        }
    }
}

/// What [`store`] did: the outcome, and the conflict it signals to the driver (a create-only write that found another writer's object).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub saved: Saved,
    pub conflict: Option<&'static str>,
}

/// The bytes of `report` as they are stored, and the report they encode: pretty JSON when that is within [`MAX_REPORT_BYTES`], else
/// compact JSON, measured again; when the compact bytes are still over the bound (redaction added bytes after [`TestReport::bounded`]),
/// the report is bounded again and encoded once more. The bytes returned are the bytes measured; `Err` names why when even those are over.
pub fn encode(report: TestReport) -> Result<(TestReport, Vec<u8>), &'static str> {
    if let Ok(pretty) = serde_json::to_vec_pretty(&report)
        && pretty.len() <= MAX_REPORT_BYTES
    {
        return Ok((report, pretty));
    }
    if let Ok(compact) = serde_json::to_vec(&report)
        && compact.len() <= MAX_REPORT_BYTES
    {
        return Ok((report, compact));
    }
    let again = report.bounded();
    match serde_json::to_vec(&again) {
        Ok(compact) if compact.len() <= MAX_REPORT_BYTES => Ok((again, compact)),
        _ => Err(WHY_OVER_BOUND),
    }
}

/// `report` with every `outputTail` emptied but for two things agentd wrote itself: the mark of a report that goes on in another session
/// ([`super::part::mark_of`], issue 1339) and what its lines say of a full disk (`run::disk_head`, issue 1346). `outputTruncated` is set on
/// each step that had output. The status, the reason, the steps with their exit codes, counts and limits, and the cut flags already set stay;
/// no tail is copied.
pub fn without_outputs(report: &TestReport) -> TestReport {
    let steps = report
        .steps
        .iter()
        .map(|s| TestStep {
            role: s.role,
            source: s.source,
            command: s.command.clone(),
            exit_code: s.exit_code,
            timed_out: s.timed_out,
            duration_ms: s.duration_ms,
            limit_s: s.limit_s,
            counts: s.counts,
            counts_from: s.counts_from.clone(),
            // What says where the command's result is, or that it has none yet (issue 1339), and what says that the disk was full (issue
            // 1346) is no output and stays. A step carries one of the two at most.
            output_tail: match super::part::mark_of(s) {
                mark if mark.is_empty() => super::run::disk_head(s),
                mark => mark,
            },
            output_truncated: s.output_truncated || !s.output_tail.is_empty(),
            logged: s.logged,
        })
        .collect();
    TestReport {
        schema_version: report.schema_version,
        run_id: report.run_id.clone(),
        head_sha: report.head_sha.clone(),
        status: report.status,
        reason: report.reason.clone(),
        started_at: report.started_at.clone(),
        duration_ms: report.duration_ms,
        steps,
        summary: None,
    }
}

/// The report `made` gives, or, when it panics while it is polled, a `not_run` report about `run_id` at `head` whose reason is
/// [`REPORT_STEP_FAILED`]: that report is stored and said like any other. It runs under the driver's own panic guard of a hook
/// ([`CatchUnwind`]); a process abort and the driver's ceiling are out of its reach.
pub async fn caught<F>(made: F, run_id: &str, head: &str) -> TestReport
where
    F: Future<Output = TestReport>,
{
    let started_at = format_rfc3339(now_unix());
    match CatchUnwind(Box::pin(made)).await {
        Ok(report) => report,
        Err(()) => {
            let mut r = TestReport::without_steps(
                run_id,
                head,
                TestReportStatus::NotRun,
                Some(REPORT_STEP_FAILED.to_string()),
            );
            r.started_at = Some(started_at);
            r
        }
    }
}

/// The compact JSON size of `report`, counted without holding the bytes.
fn compact_len(report: &TestReport) -> usize {
    struct Counted(usize);
    impl std::io::Write for Counted {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(b.len());
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Counted(0);
    let _ = serde_json::to_writer(&mut c, report);
    c.0
}

/// One candidate written to the worker's disk, or held in memory when the disk refused it: its own SHA-256 and what the log says of it.
struct Prepared {
    /// What every put of this candidate reads: the file on the disk, or the memory file that holds the same bytes while `Prepared` lives.
    file: SummaryFile,
    sha256_hex: String,
    sha256_base64: String,
    status: TestReportStatus,
    steps: usize,
    /// The compact size before the cut and the size written, when the report was over the bound and was cut to fit.
    cut: Option<(usize, usize)>,
}

/// Redacts the reason of `report`, cuts it to its bounds, encodes it ([`encode`]), checks it against the run and the head and writes it to `file`.
/// The error is the phrase of [`Saved`]; the log line keeps the full words.
fn prepare(
    env: &HookEnv,
    report: TestReport,
    head: &str,
    file: &Path,
) -> Result<Prepared, &'static str> {
    let before = compact_len(&report);
    // Redacted first, then cut: a redaction can make the reason longer than its bound (review of issue 1488).
    let mut report = report;
    report.reason = report.reason.take().map(|r| redact(&r));
    let report = report.bounded();
    let (report, body) = encode(report).inspect_err(|_| {
        env.log.line("direct report not uploaded: it is too large");
    })?;
    if let Err(why) = report.validate(&env.run_id, head) {
        env.log.line(&format!(
            "direct report not uploaded: it breaks its own bounds ({why})"
        ));
        return Err(WHY_BROKE_BOUNDS);
    }
    // Issue 1488: a write that the storage refuses (a read-only or full root volume) keeps the bytes in memory, read by the same puts
    // (`end_files`, issue 1406); any other error, or a memory file that cannot be made, leaves the report unwritten as before.
    let file = match SummaryFile::write_named(file, "test-report.json", &body) {
        Ok((written, refused)) => {
            if let Some(e) = refused {
                env.log.line(&format!(
                    "direct report not written: {}: {e}; it is stored from memory",
                    file.display()
                ));
            }
            written
        }
        Err(e) => {
            env.log.line(&format!("direct report not written: {e}"));
            return Err(WHY_NOT_WRITTEN);
        }
    };
    Ok(Prepared {
        file,
        sha256_hex: sha256_hex(&body),
        sha256_base64: crate::s3::sha256_base64(&body),
        status: report.status,
        steps: report.steps.len(),
        cut: (before > MAX_REPORT_BYTES).then_some((before, body.len())),
    })
}

/// [`prepare`] with a panic caught: the step is synchronous, so `catch_unwind` holds it.
fn prepared(
    env: &HookEnv,
    report: TestReport,
    head: &str,
    file: &Path,
) -> Result<Prepared, &'static str> {
    catch_unwind(AssertUnwindSafe(|| prepare(env, report, head, file))).unwrap_or_else(|_| {
        env.log
            .line("direct report not uploaded: it could not be prepared (a panic)");
        Err(WHY_NOT_PREPARED)
    })
}

/// Which candidate a put carried.
#[derive(Clone, Copy)]
enum Kind {
    Whole,
    /// The report without the outputs; the phrase says why the whole one is not in the store.
    Short(&'static str),
}

impl Kind {
    fn saved(self, pin: OutputPin) -> Saved {
        match self {
            Self::Whole => Saved::Whole { pin },
            Self::Short(why) => Saved::WithoutOutputs { pin, why },
        }
    }
}

/// Where and how the report object is put.
struct Target {
    objects: S3Objects,
    uri: String,
    pause: Duration,
}

impl Target {
    fn of(env: &HookEnv) -> Self {
        Self {
            objects: S3Objects::new(env.region.clone(), env.s3_endpoint.clone())
                .with_upload_time(env.cfg.direct.upload_time()),
            uri: s3::uri(&env.bucket, &s3::test_report_key_t(&env.run_id, env.turn)),
            pause: env.cfg.direct.upload_retry_pause,
        }
    }
}

/// The run's credentials for the store, or the log line and the phrase of their absence.
async fn creds_of(env: &HookEnv) -> Result<ProcessCredentials, &'static str> {
    env.creds.current().await.map_err(|e| {
        env.log.line(&format!(
            "direct report not uploaded: no credentials ({})",
            upload_detail(&e.to_string())
        ));
        WHY_NO_CREDENTIALS
    })
}

/// A record agentd can send in `turn-complete`, or none.
fn usable(pin: Option<OutputPin>) -> Option<OutputPin> {
    pin.filter(|p| p.validate().is_ok())
}

fn log_stored(env: &HookEnv, p: &Prepared, kind: Kind) {
    match kind {
        Kind::Whole => env.log.line(&format!(
            "direct report uploaded: status={:?} steps={}",
            p.status, p.steps
        )),
        Kind::Short(why) => env.log.line(&format!(
            "direct report uploaded without the commands' output ({why}): status={:?} steps={}",
            p.status, p.steps
        )),
    }
    if let Some((before, after)) = p.cut {
        env.log.line(&format!(
            "direct report cut to fit: {before} bytes, stored {after} bytes"
        ));
    }
}

/// What the shorter report needs from the try of the whole one.
struct Fallback<'a> {
    file: &'a Path,
    /// When the driver's ceiling for the call ends; `None`: not before the session does.
    ends: Option<Instant>,
    /// How long the puts of the whole report took (zero when none was made).
    spent: Duration,
    /// Why the whole report is not in the store.
    why: &'static str,
    /// The whole report as it was written, when it was.
    whole: Option<&'a Prepared>,
}

/// Checks the report, writes it under the run's data directory and stores it ([`Saved`]). `ends` is when the driver's ceiling for this call
/// ends (`None`: it does not end before the session does). A refused create-only write returns the end-object name beside the outcome
/// after recording its single conflict event, so the driver makes it the hard final classification.
pub async fn store(env: &HookEnv, report: TestReport, head: &str, ends: Option<Instant>) -> Stored {
    let short = without_outputs(&report);
    let file = env.agent_data.join("test-report.json");
    let fallback = |why, spent, whole| Fallback {
        file: &file,
        ends,
        spent,
        why,
        whole,
    };
    let whole = match prepared(env, report, head, &file) {
        Ok(p) => p,
        Err(why) => return shorter(env, short, head, fallback(why, Duration::ZERO, None)).await,
    };
    let creds = match creds_of(env).await {
        Ok(c) => c,
        Err(why) => {
            return shorter(
                env,
                short,
                head,
                fallback(why, Duration::ZERO, Some(&whole)),
            )
            .await;
        }
    };
    let t = Target::of(env);
    let began = Instant::now();
    // Create-only (`If-None-Match: *`), three tries. A 412 after a try whose answer was lost is checked against the checksum agentd sent:
    // agentd's own report counts as stored, another object is a conflict (`S3Objects::put_file_new_retrying`).
    let put = t
        .objects
        .put_file_new_retrying_receipt(
            &t.uri,
            &creds,
            whole.file.path(),
            REPORT_PUT_RETRIES,
            t.pause,
        )
        .await;
    let spent = began.elapsed();
    match put {
        Ok((PutNew::Stored, pin)) => match usable(pin) {
            Some(pin) => {
                log_stored(env, &whole, Kind::Whole);
                Stored {
                    saved: Saved::Whole { pin },
                    conflict: None,
                }
            }
            None => {
                env.log
                    .line("direct report not uploaded: the store answered with no usable record");
                shorter(
                    env,
                    short,
                    head,
                    fallback(WHY_NO_RECORD, spent, Some(&whole)),
                )
                .await
            }
        },
        Ok((PutNew::Exists, _)) => taken(env, &t, &creds, &whole, Kind::Whole).await,
        Err(e) => {
            env.log.line(&format!(
                "direct report not uploaded: {}",
                upload_detail(&e)
            ));
            shorter(env, short, head, fallback(WHY_REFUSED, spent, Some(&whole))).await
        }
    }
}

/// Stores the report without the outputs after the whole one was refused or not stored ([`Saved::WithoutOutputs`]), with the same three
/// tries; [`Saved::Not`] when it cannot be stored either, or when the time left before the driver's ceiling is less than the whole report's
/// puts took.
async fn shorter(env: &HookEnv, short: TestReport, head: &str, fb: Fallback<'_>) -> Stored {
    let not = |why: &'static str| Stored {
        saved: Saved::Not { why },
        conflict: None,
    };
    if let Some(end) = fb.ends
        && end.saturating_duration_since(Instant::now()) < fb.spent
    {
        env.log.line(&format!(
            "direct report not uploaded without the commands' output: less time is left before the step's limit than the whole report's puts took ({} ms)",
            fb.spent.as_millis()
        ));
        return not(WHY_NO_TIME);
    }
    let kind = Kind::Short(fb.why);
    let p = match prepared(env, short, head, fb.file) {
        Ok(p) => p,
        Err(why) => return not(why),
    };
    let creds = match creds_of(env).await {
        Ok(c) => c,
        Err(why) => return not(why),
    };
    let t = Target::of(env);
    match t
        .objects
        .put_file_new_retrying_receipt(&t.uri, &creds, p.file.path(), REPORT_PUT_RETRIES, t.pause)
        .await
    {
        Ok((PutNew::Stored, pin)) => match usable(pin) {
            Some(pin) => {
                log_stored(env, &p, kind);
                Stored {
                    saved: kind.saved(pin),
                    conflict: None,
                }
            }
            None => {
                env.log
                    .line("direct report not uploaded: the store answered with no usable record");
                not(WHY_NO_RECORD)
            }
        },
        // The key holds an object: the whole report whose answer was lost, this one, or another writer's.
        Ok((PutNew::Exists, _)) => match t.objects.head_checksum(&t.uri, &creds).await {
            Ok(found) => {
                let at = |sha256_hex: &str, version_id| {
                    usable(Some(OutputPin {
                        sha256: sha256_hex.to_string(),
                        version_id,
                    }))
                };
                let sum = found.sha256.as_deref();
                let saved = match fb.whole {
                    Some(w) if sum == Some(w.sha256_base64.as_str()) => {
                        at(&w.sha256_hex, found.version_id).map(|pin| {
                            log_stored(env, w, Kind::Whole);
                            Saved::Whole { pin }
                        })
                    }
                    _ if sum == Some(p.sha256_base64.as_str()) => {
                        at(&p.sha256_hex, found.version_id).map(|pin| {
                            log_stored(env, &p, kind);
                            kind.saved(pin)
                        })
                    }
                    _ => return taken(env, &t, &creds, &p, kind).await,
                };
                saved.map_or_else(
                    || not(WHY_NO_RECORD),
                    |saved| Stored {
                        saved,
                        conflict: None,
                    },
                )
            }
            // Whose object it is is not known: no conflict is claimed and nothing is written over it (review of issue 1488), as the
            // create-only put does for a 412 it cannot tell from agentd's own.
            Err(e) => {
                env.log.line(&format!(
                    "direct report not uploaded: the object at the key could not be told from agentd's own: {}",
                    upload_detail(&e)
                ));
                not(WHY_NO_RECORD)
            }
        },
        Err(e) => {
            env.log.line(&format!(
                "direct report not uploaded without the commands' output: {}",
                upload_detail(&e)
            ));
            not(WHY_REFUSED)
        }
    }
}

/// The key held another writer's object: the conflict is recorded once and agentd's own report (the candidate `p`) replaces the foreign
/// object (the versioned bucket keeps it as an earlier version), so the report run-session reads is the one agentd made.
async fn taken(
    env: &HookEnv,
    t: &Target,
    creds: &ProcessCredentials,
    p: &Prepared,
    kind: Kind,
) -> Stored {
    env.log.line(&format!(
        "direct report not uploaded: {}",
        upload_conflict_text(TEST_REPORT_OBJECT)
    ));
    env.rec.record(
        EventType::TurnProgress,
        upload_conflict_payload(TEST_REPORT_OBJECT),
    );
    let saved = match t
        .objects
        .put_file_retrying_receipt(&t.uri, creds, p.file.path(), REPORT_PUT_RETRIES, t.pause)
        .await
    {
        Ok(pin) => match usable(Some(pin)) {
            Some(pin) => {
                env.log.line(&format!(
                    "direct report replaced: agentd's own report was written over the object that was there: status={:?} steps={}",
                    p.status, p.steps
                ));
                kind.saved(pin)
            }
            None => Saved::Not { why: WHY_NO_RECORD },
        },
        Err(e) => {
            env.log.line(&format!(
                "direct report not replaced: {}",
                not_replaced_text(&e)
            ));
            Saved::Not { why: WHY_REFUSED }
        }
    };
    Stored {
        saved,
        conflict: Some(TEST_REPORT_OBJECT),
    }
}
