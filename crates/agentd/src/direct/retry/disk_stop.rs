//! The disk stops of the retry loop: a failed prompt, or a walk over the routes, that the session's disk or its machine explains.

use super::*;

/// Error -32603 while the session disk is short is the disk, not the provider: the checkout mount holds 1 GiB and reports no use, and
/// a full mount made the engine answer -32603 on every turn, which route failover took for a provider fault and cycled every route for. The
/// measurement is fresh (never the reading of the prompt boundary) and comes before any bookkeeping of the routes. An error that names its
/// own cause (a content filter, a full context window, a refused route) is not measured.
///
/// At the first bare -32603 (the text names neither the disk nor a provider) the log gets what the machine reports: which folder
/// refused a test write, space and inodes, the mounts and the kernel's last lines. It costs one look, once per stage: `diagnosed` keeps it.
pub(super) async fn short_disk(
    plan: &PromptPlan,
    check: &DiskCheck,
    err: &AcpError,
    class: RetryClass,
    diagnosed: &mut Option<String>,
) -> Option<disk::DiskFull> {
    let policy = &plan.retry;
    // The engine's own text can name the disk (the managed storage turns read-only once it is full), whatever class the error has; without a
    // text the measurement decides, for the classes a provider fault can have.
    let signal = disk::signal_of_error(err);
    let mut taken_now = None;
    if signal.is_none() && diagnosed.is_none() && local_fault::bare_internal_error(&err.to_string())
    {
        let report = check.probe.diagnose().await;
        policy.log_line(&format!(
            "direct turn engine error -32603 names no cause; the machine reports:\n{report}"
        ));
        *diagnosed = Some(report.clone());
        taken_now = Some(report);
    }
    if signal.is_none() && !matches!(class, RetryClass::Transient | RetryClass::Permanent) {
        return None;
    }
    let full = check.limits.full_with(&check.probe.measure().await, signal);
    // The worker's own write to the storage, beside the measurement. It never decides the stop; when the stop comes and the numbers
    // show room, its words name the refusal and not a full disk.
    let refused = policy.storage_refused().await;
    let mut full = full?;
    full.storage_refused = refused;
    full.engine.clone_from(&plan.engine);
    // Issue 1346: the folders that hold the space, for the question and the notice of the stop.
    full.folders = check.probe.folders().await;
    // Issue 1375: a root volume whose own test write met EIO or EROFS takes no prompt, whatever it shows free.
    root_failing_into(&mut full, check).await;
    // Issue 1428: the machine's report of the stop reaches the bucket without the log group; a report taken for this error is reused.
    disk_stop_report(policy, check, taken_now).await;
    Some(full)
}

/// The stop of a walk that a fault of the machine explains: each route answered its small test request and then refused the switch with
/// the bare error that began the walk. The latest try and the stage name the cause.
pub(super) async fn engine_fault_stop(
    collector: &DirectCollector,
    plan: &PromptPlan,
    attempts: &mut [DirectAttempt],
    record: &mut FailoverRecord,
    detail: &str,
    tally: &Tally,
) {
    let policy = &plan.retry;
    let (limits, reading) = match &policy.disk {
        Some(check) => (check.limits, check.probe.measure().await),
        None => (Limits::default(), Reading::default()),
    };
    let mut full = limits.engine_fault(&reading);
    // As after the first error, the worker's own write is made beside the measurement.
    full.storage_refused = policy.storage_refused().await;
    full.engine.clone_from(&plan.engine);
    if let Some(check) = &policy.disk {
        // Issue 1375: as after the first error, the root volume's own test write is asked; one that met EIO or EROFS names the disk and takes
        // no prompt. It is asked before the folders, because it can make the cause name the disk.
        root_failing_into(&mut full, check).await;
        // Issue 1428: the walk began on the bare error whose report was taken then: that report is reused.
        disk_stop_report(policy, check, record.stage.diagnosed.clone()).await;
        // Issue 1346: a cause that names the disk names the folders that hold the space; the engine's failure alone names none.
        if !full.only_engine() {
            full.folders = check.probe.folders().await;
        }
    }
    if let Some(a) = attempts.last_mut() {
        a.retry_class = Some(full.reason_word().to_string());
        a.detail = Some(scrub_detail(&format!("{detail} ({})", full.line())));
    }
    let line = format!(
        "direct turn local fault: {} routes answered a test request and refused the switch with the engine's bare error; {}; no wait, no second pass",
        tally.routes(),
        full.line()
    );
    disk_stopped(policy, collector, record, full, &line);
}

/// Keeps the cause of a disk stop for the end of the stage, then tells it as an event and a log line.
pub(super) fn disk_stopped(
    policy: &RetryPolicy,
    collector: &DirectCollector,
    record: &mut FailoverRecord,
    full: disk::DiskFull,
    line: &str,
) {
    let full = record.stage.disk_full.insert(full);
    collector.record_notify(full.notice_word(), None, &full.notice());
    policy.log_line(line);
}

/// Issue 1428: at a disk stop the machine's report is taken once (`DiskProbe::diagnose`, or `taken`, the report already taken for the
/// same error), logged, and stored as the audit copy `disk-stop-<n>.txt` (`n` counts the run's disk stops), when the policy has an
/// audit sink, as every session's has ([`RetryPolicy::with_audit`]); a policy without one takes no report at a stop, as before. The
/// log line and the copy carry the same text. A put that fails is logged by the sink and changes nothing in the stop.
async fn disk_stop_report(policy: &RetryPolicy, check: &DiskCheck, taken: Option<String>) {
    let Some(audit) = &policy.audit else {
        return;
    };
    let report = match taken {
        Some(report) => report,
        None => check.probe.diagnose().await,
    };
    let n = audit
        .stops
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        .saturating_add(1);
    policy.log_line(&format!(
        "direct turn disk stop {n}: the machine reports:\n{report}"
    ));
    let file = format!("disk-stop-{n}.txt");
    let _ = tokio::time::timeout(
        DISK_STOP_UPLOAD_LIMIT,
        audit.sink.put(&file, report.into_bytes()),
    )
    .await;
}

/// Issue 1375: the root volume's own test write ([`crate::direct::disk::DiskProbe::root_check`]), asked when a disk stop is built: one
/// refused with EIO or EROFS sets [`disk::DiskFull::root_failing`] and the errno its words name. Any other answer leaves the stop as it
/// was, so its question and words stay.
async fn root_failing_into(full: &mut disk::DiskFull, check: &DiskCheck) {
    let root = check.probe.root_check().await;
    if root.writable == Some(false) && disk::root_failing_errno(root.errno) {
        full.root_failing = true;
        full.root_errno = root.errno;
    }
}
