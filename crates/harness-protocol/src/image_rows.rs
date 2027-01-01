//! Issue 1247 part B (design (b) of "Design: updating the worker runtime without waiting for active runs" in the architecture document): what each
//! worker image reads, by the protocol version it was built with.
//!
//! A worker image refuses a member of the invocation (`DirectInvocationRequest`, `DirectSlice`) or of the stored request
//! (`StartDirectRunRequest`) that it does not know: the three types are strict. The services stay one per stage, so a run pinned to an older
//! image meets newer services; they answer it with what its image reads. One row per protocol version from [`OLDEST`] on, one per line of
//! the `FROZEN` table of `tests/schemas.rs`; the crate test `schemas::i1247_*` holds each row equal to the reader types of its version's
//! frozen contract files, and the
//! row of this build equal to the fresh export. A member added to one of the three types without a new row fails that test.
//!
//! Pure: no I/O. run-session checks each invocation body ([`unread_invocation`]) and the stored request ([`unread_request`]) against the row
//! of the run's image before it starts a session, and writes the Agent item's controls and features from the row ([`Row::controls`]).

use serde_json::Value;

/// The oldest protocol version of the table: the protocol of release 5.54, the oldest release a test stage stayed on (issue 1247).
pub const OLDEST: &str = "1.76.0";

/// The protocol from which an image takes a zero-byte attachment or upload (issue 1432); an image of an older row refuses such an item, so
/// [`unread_request`] names it.
pub const EMPTY_ITEMS_FROM: &str = "1.91.0";

/// The code of the older-worker words (design (b)): what a run records when a session needs a member its image does not read.
pub const OLDER_WORKER_CODE: &str = "older-worker";

/// What one image reads and takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// The protocol version of the image (`PROTOCOL_VERSION` of the harness-protocol it was built with).
    pub protocol: &'static str,
    /// The members of `DirectInvocationRequest` it reads.
    pub invocation: &'static [&'static str],
    /// The members of `DirectSlice` it reads.
    pub slice: &'static [&'static str],
    /// The members of `StartDirectRunRequest` (the stored request) it reads.
    pub request: &'static [&'static str],
    /// The harness controls its agentd takes (`AgentItem.harnessControls`; message controls since 1.38.0).
    pub controls: &'static [&'static str],
    /// The features its agentd takes (`AgentItem.features`; the transcript since 1.38.0).
    pub features: &'static [&'static str],
    /// Its agentd sends the version records of its end-of-run objects (`creds.outputPinsRequired`, since 1.57.0).
    pub output_pins: bool,
}

const INVOCATION: &[&str] = &[
    "agentId",
    "credentials",
    "delivery",
    "engine",
    "failover",
    "inputWaitS",
    "internalApiUrl",
    "kind",
    "model",
    "nonce",
    "packagesToken",
    "packagesTokenExpiresAt",
    "providerSilenceS",
    "region",
    "repo",
    "request",
    "runId",
    "runtimeSessionId",
    "slice",
    "snapshotEveryS",
    "timeoutS",
    "turn",
];
/// 1.85.0: `contentFilterChain`.
const INVOCATION_1_85: &[&str] = &[
    "agentId",
    "contentFilterChain",
    "credentials",
    "delivery",
    "engine",
    "failover",
    "inputWaitS",
    "internalApiUrl",
    "kind",
    "model",
    "nonce",
    "packagesToken",
    "packagesTokenExpiresAt",
    "providerSilenceS",
    "region",
    "repo",
    "request",
    "runId",
    "runtimeSessionId",
    "slice",
    "snapshotEveryS",
    "timeoutS",
    "turn",
];
const SLICE_1_76: &[&str] = &["baseSha", "brief", "last", "restoreHead", "sessionsBefore"];
const SLICE_1_81: &[&str] = &[
    "baseSha",
    "brief",
    "last",
    "restoreHead",
    "secretFindings",
    "secretFindingsLeftOut",
    "sessionsBefore",
];
/// 1.90.0 (issue 1339): `reportOnly`, the session whose only work is the clean-checkout test report of the head it restores, and
/// `reportSessionOk`, the run has time for such a session after this one.
const SLICE_1_90: &[&str] = &[
    "baseSha",
    "brief",
    "last",
    "reportOnly",
    "reportSessionOk",
    "restoreHead",
    "secretFindings",
    "secretFindingsLeftOut",
    "sessionsBefore",
];
/// The members of the stored request every row reads: those of 1.76.0.
const REQUEST_1_76: &[&str] = &[
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "engine",
    "engineConfig",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "research",
    "review",
    "rules",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
];
/// 1.79.0 (issue 1198): `contentFilterLowerEffort`.
const REQUEST_1_79: &[&str] = &[
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "engine",
    "engineConfig",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "research",
    "review",
    "rules",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
];
/// 1.80.0 (issue 1193): `fetchBranches`.
const REQUEST_1_80: &[&str] = &[
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "engine",
    "engineConfig",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "research",
    "review",
    "rules",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
];
/// 1.81.0: `secretRepair`.
const REQUEST_1_81: &[&str] = &[
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "engine",
    "engineConfig",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "research",
    "review",
    "rules",
    "secretRepair",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
];
/// 1.82.0 (issue 1245): `watchSession`.
const REQUEST_1_82: &[&str] = &[
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "engine",
    "engineConfig",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "research",
    "review",
    "rules",
    "secretRepair",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
    "watchSession",
];
/// 1.84.0: `tags`, `schedule` and `externalRef`.
const REQUEST_1_84: &[&str] = &[
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "engine",
    "engineConfig",
    "externalRef",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "research",
    "review",
    "rules",
    "schedule",
    "secretRepair",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "tags",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
    "watchSession",
];
/// 1.85.0: `contentFilterOtherVendor`.
const REQUEST_1_85: &[&str] = &[
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterOtherVendor",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "engine",
    "engineConfig",
    "externalRef",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "research",
    "review",
    "rules",
    "schedule",
    "secretRepair",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "tags",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
    "watchSession",
];
/// 1.86.0 (issue 1281): `allowedModels`; issue 1319: `deliveryWorkflowFiles`.
const REQUEST_1_86: &[&str] = &[
    "allowedModels",
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterOtherVendor",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "deliveryWorkflowFiles",
    "engine",
    "engineConfig",
    "externalRef",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "research",
    "review",
    "rules",
    "schedule",
    "secretRepair",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "tags",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
    "watchSession",
];
/// 1.88.0 (issue 1355): `providerSilenceS`, a run's own silence limit.
const REQUEST_1_88: &[&str] = &[
    "allowedModels",
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterOtherVendor",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "deliveryWorkflowFiles",
    "engine",
    "engineConfig",
    "externalRef",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "providerSilenceS",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "research",
    "review",
    "rules",
    "schedule",
    "secretRepair",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "tags",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
    "watchSession",
];
/// 1.89.0 (issue 1365): `requiredBaseSha`, the commit a run must start from.
const REQUEST_1_89: &[&str] = &[
    "allowedModels",
    "attachments",
    "baseRef",
    "build",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterOtherVendor",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "deliveryWorkflowFiles",
    "engine",
    "engineConfig",
    "externalRef",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "providerSilenceS",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "requiredBaseSha",
    "research",
    "review",
    "rules",
    "schedule",
    "secretRepair",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "tags",
    "target",
    "testCommand",
    "thirdParty",
    "uploads",
    "watchSession",
];
/// 1.90.0: `commandWindowS`, a run's own command window, `allowAttachedSecrets`, a run that goes on when
/// the scan of its attached files finds a secret shape, `testAccount`, a run's ask for the stage's test-account access, and `checkWaitS`, the
/// most seconds a run waits at its last seal for one check result.
const REQUEST_1_90: &[&str] = &[
    "allowAttachedSecrets",
    "allowedModels",
    "attachments",
    "baseRef",
    "build",
    "checkWaitS",
    "commandWindowS",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterOtherVendor",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "deliveryWorkflowFiles",
    "engine",
    "engineConfig",
    "externalRef",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "providerSilenceS",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "requiredBaseSha",
    "research",
    "review",
    "rules",
    "schedule",
    "secretRepair",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "tags",
    "target",
    "testAccount",
    "testCommand",
    "thirdParty",
    "uploads",
    "watchSession",
];
/// 1.96.0 (issue 1502): `modelRegion`, the inference Region of the run.
const REQUEST_1_96: &[&str] = &[
    "allowAttachedSecrets",
    "allowedModels",
    "attachments",
    "baseRef",
    "build",
    "checkWaitS",
    "commandWindowS",
    "compute",
    "contentFilterLowerEffort",
    "contentFilterOtherVendor",
    "contentFilterSwitch",
    "continueFrom",
    "deliveryNote",
    "deliveryWorkflowFiles",
    "engine",
    "engineConfig",
    "externalRef",
    "fetchBranches",
    "goal",
    "idleTimeoutRetries",
    "inputWaitS",
    "keepUploads",
    "limits",
    "maxRunS",
    "memoryGuard",
    "model",
    "modelRegion",
    "nudge",
    "prIntoBase",
    "prompt",
    "providerSharing",
    "providerSilenceS",
    "readRepos",
    "recoverAfterStop",
    "removeEarlierRecords",
    "reportStepS",
    "reportTests",
    "requiredBaseSha",
    "research",
    "review",
    "rules",
    "schedule",
    "secretRepair",
    "skills",
    "snapshotEveryS",
    "startWhen",
    "tags",
    "target",
    "testAccount",
    "testCommand",
    "thirdParty",
    "uploads",
    "watchSession",
];
/// 1.90.0 (issue 1354): `checkWaitS`, which run-session copies from the stored request.
const INVOCATION_1_90: &[&str] = &[
    "agentId",
    "checkWaitS",
    "contentFilterChain",
    "credentials",
    "delivery",
    "engine",
    "failover",
    "inputWaitS",
    "internalApiUrl",
    "kind",
    "model",
    "nonce",
    "packagesToken",
    "packagesTokenExpiresAt",
    "providerSilenceS",
    "region",
    "repo",
    "request",
    "runId",
    "runtimeSessionId",
    "slice",
    "snapshotEveryS",
    "timeoutS",
    "turn",
];
/// 1.94.0 (issue 1527): `reportAfter`, which run-session writes for a run whose start asked for it.
const INVOCATION_1_94: &[&str] = &[
    "agentId",
    "checkWaitS",
    "contentFilterChain",
    "credentials",
    "delivery",
    "engine",
    "failover",
    "inputWaitS",
    "internalApiUrl",
    "kind",
    "model",
    "nonce",
    "packagesToken",
    "packagesTokenExpiresAt",
    "providerSilenceS",
    "region",
    "repo",
    "reportAfter",
    "request",
    "runId",
    "runtimeSessionId",
    "slice",
    "snapshotEveryS",
    "timeoutS",
    "turn",
];
const CONTROLS: &[&str] = &[
    crate::messages::MESSAGE_NEXT_CONTROL,
    crate::messages::MESSAGE_NOW_CONTROL,
];
/// 1.90.0 (issues 1393 and 1354): agentd takes a message that brings in a branch of the run's own repository (`message.fetch-branch`), and a
/// message that carries a check result as one (`message.check`).
const CONTROLS_1_90: &[&str] = &[
    crate::messages::MESSAGE_NEXT_CONTROL,
    crate::messages::MESSAGE_NOW_CONTROL,
    crate::messages::MESSAGE_FETCH_BRANCH_CONTROL,
    crate::messages::MESSAGE_CHECK_CONTROL,
];
const FEATURES: &[&str] = &[crate::transcript::TRANSCRIPT_FEATURE];

const fn row(
    protocol: &'static str,
    slice: &'static [&'static str],
    request: &'static [&'static str],
) -> Row {
    row_with(protocol, INVOCATION, slice, request)
}

const fn row_with(
    protocol: &'static str,
    invocation: &'static [&'static str],
    slice: &'static [&'static str],
    request: &'static [&'static str],
) -> Row {
    row_controls(protocol, invocation, slice, request, CONTROLS)
}

const fn row_controls(
    protocol: &'static str,
    invocation: &'static [&'static str],
    slice: &'static [&'static str],
    request: &'static [&'static str],
    controls: &'static [&'static str],
) -> Row {
    Row {
        protocol,
        invocation,
        slice,
        request,
        controls,
        features: FEATURES,
        output_pins: true,
    }
}

/// The table, oldest first; the last row is this build's protocol.
pub const ROWS: &[Row] = &[
    row("1.76.0", SLICE_1_76, REQUEST_1_76),
    row("1.77.0", SLICE_1_76, REQUEST_1_76),
    row("1.78.0", SLICE_1_76, REQUEST_1_76),
    row("1.79.0", SLICE_1_76, REQUEST_1_79),
    row("1.80.0", SLICE_1_76, REQUEST_1_80),
    row("1.81.0", SLICE_1_81, REQUEST_1_81),
    row("1.82.0", SLICE_1_81, REQUEST_1_82),
    row("1.83.0", SLICE_1_81, REQUEST_1_82),
    row("1.84.0", SLICE_1_81, REQUEST_1_84),
    row_with("1.85.0", INVOCATION_1_85, SLICE_1_81, REQUEST_1_85),
    // 1.86.0 (issue 1281): the start member `allowedModels`; the message's `model` and the control `switchModel` are no member of the three
    // strict types, so the invocation and the slice are those of 1.85.0.
    row_with("1.86.0", INVOCATION_1_85, SLICE_1_81, REQUEST_1_86),
    // 1.87.0 (issue 1325): the outcome `not-read` of `MessageOutcome` and the description of `MessageView.detail` are no member of the three
    // strict types, so the invocation, the slice and the request list are those of 1.86.0.
    row_with("1.87.0", INVOCATION_1_85, SLICE_1_81, REQUEST_1_86),
    // 1.88.0 (issue 1355): the start member `providerSilenceS`, a run's own silence limit; run-session writes it into the invocation's
    // existing member of the same name, so the invocation and the slice are those of 1.87.0.
    row_with("1.88.0", INVOCATION_1_85, SLICE_1_81, REQUEST_1_88),
    // 1.89.0 (issue 1365): the start member `requiredBaseSha`, the commit a run must start from; the repo-gateway and run-session read it,
    // and no invocation or slice member changes, so the invocation and the slice are those of 1.88.0.
    row_with("1.89.0", INVOCATION_1_85, SLICE_1_81, REQUEST_1_89),
    // 1.90.0 (issues 1336, 1393, 1378, 439, 616, 431 and 54): the start-check rule `base-ref` is no member of a type the image reads, and the invocation and the
    // slice are those of 1.89.0; the request gains the start member `commandWindowS`, and its agentd takes a message that brings in a branch (issue 1393).
    // `startInputs` of the summary and the Run item (issue 1399) is read by no worker; issue 1402 makes a lost session no stop rule, and the pause of issue 1420 is
    // a member of the Run item and the summary only; `actingPrincipalArn` of issue 1396 is a member of the run summary, the Run item, the cancel record and the
    // message view. The slice gains `reportOnly` and `reportSessionOk` (issue 1339, `SLICE_1_90`); the turn-complete member `reportOwed` is read by no image. The
    // request gains `allowAttachedSecrets` (issue 1400), which agentd reads when it scans the attached files before the engine starts. The live token use of an open
    // turn (issue 1335) is a member of the heartbeat, the Turn item, the run summary and the cost row only. A person's decision on a run's risk report is read by no
    // worker. The summary member `progress` of issue 1350 is written by control-api and read by `ham`, no worker. The start member `checkWaitS` of issue 1354 is in
    // `REQUEST_1_90`, and run-session copies it into the invocation's member of the same name (`INVOCATION_1_90`); the control `message.check` is in
    // `CONTROLS_1_90`; the message's `check`, the outcome `check-taken` and the summary's `check` are no member of the strict types. `deliveryProblem` of issue 1413
    // is a member of the Run item, the run summary and `delivery.ready`, no member of the strict types.
    Row {
        controls: CONTROLS_1_90,
        ..row_with("1.90.0", INVOCATION_1_90, SLICE_1_90, REQUEST_1_90)
    },
    // 1.91.0: the four web tools of the tool table (`schemas/tools.schema.json`) and the answer member
    // `EventsBatchResponse.reminted` are no member of the three strict types, so the invocation, the slice, the request list and the controls
    // are those of 1.90.0.
    // Issue 1432 makes a zero-byte attachment valid from this row on ([`EMPTY_ITEMS_FROM`]) and changes no member either.
    Row {
        controls: CONTROLS_1_90,
        ..row_with("1.91.0", INVOCATION_1_90, SLICE_1_90, REQUEST_1_90)
    },
    // 1.92.0 (issue 1490): the member `defaultWithReview` of a row of the model list (`ModelRow`) is written by control-api and read by `ham`, no
    // worker, so the invocation, the slice, the request list and the controls are those of 1.91.0.
    Row {
        controls: CONTROLS_1_90,
        ..row_with("1.92.0", INVOCATION_1_90, SLICE_1_90, REQUEST_1_90)
    },
    // 1.93.0 (issue 1375): the event of an answer the worker took (`answerTaken`) and the question's `reportsTaken` are written by the worker, the
    // event of an answer the service accepted and the summary's `answeredInput` by control-api; none is a member of a type the image reads, so
    // the invocation, the slice, the request list and the controls are those of 1.92.0.
    Row {
        controls: CONTROLS_1_90,
        ..row_with("1.93.0", INVOCATION_1_90, SLICE_1_90, REQUEST_1_90)
    },
    // 1.94.0 (issue 1527): the invocation member `reportAfter` (`INVOCATION_1_94`). The start's choice is a query word and a member of the Run
    // item, so the request list is that of 1.93.0 and no stored request waits for a newer image.
    Row {
        controls: CONTROLS_1_90,
        ..row_with("1.94.0", INVOCATION_1_94, SLICE_1_90, REQUEST_1_90)
    },
    // 1.95.0: `usageByModel` of a heartbeat, of turn-complete and of the Turn item, `lowUsd` of a cost line and
    // `updating` of the limits answer are no member of the strict types, so every list is that of 1.94.0.
    Row {
        controls: CONTROLS_1_90,
        ..row_with("1.95.0", INVOCATION_1_94, SLICE_1_90, REQUEST_1_90)
    },
    // 1.96.0 (issue 1502): the start member `modelRegion` (`REQUEST_1_96`). The worker reads the Region in the invocation's `model.region`, as before.
    Row {
        controls: CONTROLS_1_90,
        ..row_with("1.96.0", INVOCATION_1_94, SLICE_1_90, REQUEST_1_96)
    },
];

/// The row of `protocol`; `None` for a version the table does not hold (older than [`OLDEST`], or newer than this build).
pub fn row_of(protocol: &str) -> Option<&'static Row> {
    ROWS.iter().find(|r| r.protocol == protocol)
}

/// The row of this build's own image.
pub fn this_build() -> &'static Row {
    // The crate test holds the last row equal to PROTOCOL_VERSION.
    ROWS.last().unwrap_or(&ROWS[0])
}

fn unread_members(body: &Value, reads: &[&str], prefix: &str) -> Vec<String> {
    body.as_object()
        .map(|o| {
            o.keys()
                .filter(|k| !reads.contains(&k.as_str()))
                .map(|k| format!("{prefix}{k}"))
                .collect()
        })
        .unwrap_or_default()
}

/// The members of an invocation body (its wire form) that `row`'s image does not read, sorted: a top-level member as its name, a member of
/// the slice as `slice.<name>`. Empty: the image reads the whole body.
pub fn unread_invocation(body: &Value, row: &Row) -> Vec<String> {
    let mut out = unread_members(body, row.invocation, "");
    if let Some(slice) = body.get("slice") {
        out.extend(unread_members(slice, row.slice, "slice."));
    }
    out.sort();
    out
}

/// The members of a stored request (its wire form) that `row`'s image does not read, sorted. Empty: the image reads the request.
///
/// Issue 1432: an image older than [`EMPTY_ITEMS_FROM`] refuses an item of no byte, so for such a row a request with an attachment of
/// `"size": 0` also names `attachments.empty`, and one with an upload of `"size": 0` names `uploads.empty`.
pub fn unread_request(request: &Value, row: &Row) -> Vec<String> {
    let mut out = unread_members(request, row.request, "");
    if older(row.protocol, EMPTY_ITEMS_FROM) {
        for member in ["attachments", "uploads"] {
            if has_empty_item(request, member) {
                out.push(format!("{member}.empty"));
            }
        }
    }
    out.sort();
    out
}

/// Whether the list `member` of `request` holds an item whose `size` is 0.
fn has_empty_item(request: &Value, member: &str) -> bool {
    request
        .get(member)
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .any(|i| i.get("size").and_then(Value::as_u64) == Some(0))
        })
}

/// Whether the protocol `a` is older than the protocol `b` (two versions of the form of [`is_protocol`]).
fn older(a: &str, b: &str) -> bool {
    matches!((parts(a), parts(b)), (Some(x), Some(y)) if x < y)
}

/// The words a run records when a session needs `what` and its image does not read it (design (b), code [`OLDER_WORKER_CODE`]).
pub fn older_worker_sentence(what: &str) -> String {
    format!(
        "This run's worker is older than the stage: it cannot take {what}. The run goes on without it."
    )
}

fn parts(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.split('.').map(|p| {
        (!p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse::<u32>().ok())
            .flatten()
    });
    let out = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(out)
}

/// Whether `v` has the form of a protocol version: three dot-separated numbers.
pub fn is_protocol(v: &str) -> bool {
    parts(v).is_some()
}

/// Whether the protocol `v` is older than [`OLDEST`]: an image the services cannot say what it reads (the guard and run-session refuse it).
pub fn older_than_oldest(v: &str) -> bool {
    matches!((parts(v), parts(OLDEST)), (Some(a), Some(o)) if a < o)
}

/// The row the services answer an image of `protocol` with: its own row; this build's row for an image whose protocol is not recorded (`None`: a
/// runtime version made before the deploy wrote the parameter, or by a plain update), as the services answered every image before the table, and for
/// a protocol newer than every row (an image this build cannot know reads at least what this build sends). The guard of `--allow-active-runs` refuses
/// an update while a run is pinned to a `v<N>` of no recorded protocol, so no such run meets a newer service under it. `None` for a protocol older
/// than [`OLDEST`], or one that is no version or falls between two rows.
pub fn row_for(protocol: Option<&str>) -> Option<&'static Row> {
    let Some(p) = protocol else {
        return Some(this_build());
    };
    if let Some(r) = row_of(p) {
        return Some(r);
    }
    match (parts(p), parts(this_build().protocol)) {
        (Some(a), Some(b)) if a > b => Some(this_build()),
        _ => None,
    }
}
