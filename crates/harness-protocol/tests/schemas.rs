//! Exported contract artifacts: insta snapshots, committed `schemas/*.json` equality,
//! and OpenAPI reference integrity.

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::{INTERNAL_ROUTES, V1_ROUTES};
use harness_protocol::export::{SCHEMA_FILES, all_schemas, render};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn schemas_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas")
}

#[test]
fn the_nine_contract_files_are_exported() {
    let names: Vec<&str> = all_schemas().iter().map(|(n, _)| *n).collect();
    assert_eq!(
        names,
        [
            "event-envelope.schema.json",
            "openapi-v1.json",
            "openapi-internal.json",
            "items.schema.json",
            "evidence.schema.json",
            "engine-profile.schema.json",
            "runtime.schema.json",
            "orchestration.schema.json",
            "tools.schema.json",
        ]
    );
    assert_eq!(SCHEMA_FILES, names.as_slice());
}

#[test]
fn schemas_match_their_snapshots() {
    for (name, value) in all_schemas() {
        insta::assert_json_snapshot!(name.trim_end_matches(".json"), value);
    }
}

#[test]
fn committed_schema_files_equal_fresh_output() {
    for (name, value) in all_schemas() {
        let path = schemas_dir().join(name);
        let committed =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(
            committed,
            render(&value),
            "{name} is stale: run `cargo run -p harness-protocol --bin export-schemas`"
        );
    }
}

#[test]
fn json_schemas_declare_draft_2020_12() {
    for (name, value) in all_schemas() {
        if name.starts_with("openapi") {
            continue;
        }
        assert_eq!(
            value["$schema"], "https://json-schema.org/draft/2020-12/schema",
            "{name}"
        );
    }
}

fn refs(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if k == "$ref"
                    && let Value::String(s) = x
                {
                    out.push(s.clone());
                }
                refs(x, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| refs(x, out)),
        _ => {}
    }
}

#[test]
fn openapi_documents_cover_every_route_and_resolve_every_ref() {
    let all = all_schemas();
    for (name, routes) in [
        ("openapi-v1.json", V1_ROUTES),
        ("openapi-internal.json", INTERNAL_ROUTES),
    ] {
        let doc = &all.iter().find(|(n, _)| *n == name).unwrap().1;
        assert_eq!(doc["openapi"], "3.1.0");
        assert_eq!(
            doc["jsonSchemaDialect"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        for r in routes {
            let op = &doc["paths"][r.path][r.method.to_ascii_lowercase()];
            assert_eq!(
                op["operationId"], r.operation_id,
                "{name} {} {}",
                r.method, r.path
            );
        }
        let mut found = Vec::new();
        refs(doc, &mut found);
        assert!(!found.is_empty());
        for r in found {
            let key = r
                .strip_prefix("#/components/schemas/")
                .unwrap_or_else(|| panic!("{name}: foreign ref {r}"));
            assert!(
                doc["components"]["schemas"].get(key).is_some(),
                "{name}: dangling {r}"
            );
        }
    }
    let v1 = &all[1].1;
    assert!(
        v1["paths"]["/v1/direct/runs"]["post"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "Idempotency-Key"
                && p["in"] == "header"
                && p["required"] == true)
    );
    assert_eq!(
        v1["components"]["securitySchemes"]["sigv4"]["type"],
        "apiKey"
    );
}

fn is_key_sorted(v: &Value) -> bool {
    match v {
        Value::Object(m) => {
            let keys: Vec<&String> = m.keys().collect();
            keys.windows(2).all(|w| w[0] <= w[1]) && m.values().all(is_key_sorted)
        }
        Value::Array(a) => a.iter().all(is_key_sorted),
        _ => true,
    }
}

// serde_json preserve_order (enabled workspace-wide by a dev-dependency elsewhere) must not change
// the contract files: objects are emitted with sorted keys whatever the build graph.
#[test]
fn every_exported_schema_is_key_sorted() {
    for (name, value) in all_schemas() {
        assert!(is_key_sorted(&value), "{name} is not key-sorted");
    }
}

#[test]
fn canonical_sorts_keys_whatever_the_insertion_order() {
    let mut inner = serde_json::Map::new();
    inner.insert("y".into(), Value::from(1));
    inner.insert("b".into(), Value::from(2));
    let mut outer = serde_json::Map::new();
    outer.insert("zeta".into(), Value::from(1));
    outer.insert("alpha".into(), Value::Array(vec![Value::Object(inner)]));
    let c = harness_protocol::export::canonical(&Value::Object(outer));
    assert!(is_key_sorted(&c));
    let out = render(&c);
    assert!(out.find("alpha") < out.find("zeta"));
    assert!(out.find("\"b\"") < out.find("\"y\""));
}

/// Each released protocol version and the SHA-256 of its contract files, in `SCHEMA_FILES` order.
/// Pin a new version by appending
/// it; never edit a released line.
const FROZEN: &[(&str, &str)] = &[
    (
        "1.0.0",
        "39715d749f217df709b292b2426ba31e1f0dfd838c7f450c0da3d3a0d5b72e40",
    ),
    // Lane B: GatePlan.lane, TaskContext.lane, the LaneBPool item and the staged
    // LaneBHiddenSet.
    (
        "1.1.0",
        "ce75bb54493b0a349fae600462a27cf292645b03edcc65cbd323639bda504e0e",
    ),
    // Multi-task runs: PlanTask.requirements, the Task item's context, attempt and merged head, the
    // DAG item, TaskContext attempt, baseBundleUri, hiddenScope and evidence, GatePlan.hiddenScope,
    // and the verifier's merge op.
    (
        "1.2.0",
        "8e4d1af044c9d3231cb7f21da4e787d1299a270ae02c414debdd9401ae4d1dd2",
    ),
    // The repo-read gateway tools (RepoReadContract in the orchestration contract) and the run
    // cost by model and engine on RunDetail (R4 gateway stack, W10).
    (
        "1.3.0",
        "4b40cb08af423fc0172e82e2dfbf0b808614e0e8166bf6f39ae4321b55d5c1ab",
    ),
    // Session lifecycle: generation, session, runtime version, base head and resume path on the
    // Turn item; generation, start, runtime and policy versions on the Agent item; the Run item's
    // pinned runtime version; TurnPlan.baseSha; the goal step's execution and restart.
    (
        "1.4.0",
        "04c20497065ecb5ad6c7313cb356fabee967b1e88185ba5987c20f0743cdaea4",
    ),
    // The Lane B merge mode: GateMode::Merge, GatePlan.merges and the staged
    // LaneBHiddenSet.scope.
    (
        "1.5.0",
        "23850a5e988a586b79b58d7f52245b622d1162c3a45eac55df652ad2487a4f3e",
    ),
    // runtimeEndpoint on the Run, Agent and Turn items: the qualifier a run's sessions use is an
    // endpoint name.
    (
        "1.6.0",
        "a0a8ff28e030e073ea37678ac87f9567bc89735b5e5d73074c0130219d4ddf84",
    ),
    // W8 delivery variants: the partial and log artifact kinds and their keys, the allowlist
    // listing item, GET /v1/repos and POST /v1/admin/repos. m7o pinned an
    // all-zero placeholder; this is the hash of m7o's schemas (07def9e), never deployed as 1.7.0.
    (
        "1.7.0",
        "568a08ac9b20f066f33b6442b670f86b456ac732ccac010239ee6205a481e8e1",
    ),
    // Catalog rows: the fork's `mantle-chat` protocol, per-role maxTokens and the TDD
    // qualification.
    (
        "1.8.0",
        "7347697fa19209dd7e93ddd241886b5aca3364da02af7f8a0ecedd62efa3ffb6",
    ),
    // Roles, rules and modes: RolePolicy.writeRegex (the Roo edit
    // fileRegex), TaskContext.roles (the plan's phase roles), SessionStartedPayload.role, and the
    // turn's rulesDigest and rulesManifest on TurnCompleteRequest and the Turn item (with its role).
    (
        "1.9.0",
        "4b60d0205373c2ec66ab578343c10b6777711f38bd3d4a9b9e9983d67643471e",
    ),
    // Image families: ImageFamily, TurnPlan.family, and the Run item's runtimeVersions and
    // runtimeEndpoints (each other family's pin: version and qualifier endpoint).
    (
        "1.10.0",
        "64f5023c990acb81d9144eb776e324e14e7ba483c298b8547fe8bb69b89c2889",
    ),
    // The goal loop's gate feedback: GateReportRef.feedback, one bounded GateFeedback record per
    // failing or erroring visible gate.
    (
        "1.11.0",
        "cb3b73cc5db7a789343a2ae36bf935bee1b1686a798ad36ef0d20862c80869e2",
    ),
    // Engines as profile names: Engine is a string of the profile-name pattern, no longer the
    // cline/opencode enum, so an engine added as engine/profiles/<name>.toml needs no protocol
    // change; the wire form of every record is unchanged.
    (
        "1.12.0",
        "975d80e8541a10487ec73c71a9102b93c2a47916380663ab9b02d8b0c73e4c16",
    ),
    // TurnCompleteRequest.reverted, the
    // paths agentd restored outside the role's write globs, which fail the turn,
    // and RunItem.budgetWrapUp, a budget-limited run's one wrap-up turn and its stop.
    (
        "1.13.0",
        "e1d9935d7553b96299b6d00aa9b3122cc472efdb51298bb4ddaee56575b7efff",
    ),
    // read-only
    // tasks run the real path: GateScope on GatePlan and
    // VerifyRequest, workProduct on EvaluatePlan and EvaluationRequest, and the turn summary on
    // TurnCompleteRequest and InvocationResponse.
    (
        "1.14.0",
        "2d2a7492c5aa11c08bce559a5200690d9ae62c28168b4a596d502fa97ce1db26",
    ),
    // TurnCompleteRequest
    // .revertedTruncated (the restored-path list capped by cap_reverted) and
    // BudgetWrapUp.claimedAt, which bounds the other agents' wait for a wrap-up turn.
    (
        "1.15.0",
        "b2364fc7e2af7f64d4d02a3cf0953bee3669a28ceb5c6484f91c6ad2fb5dd3a6",
    ),
    (
        "1.16.0",
        "52841d6f8163e67bfafc565434bf5be64f985874da1a8298a878d10e16fae621",
    ),
    // InvocationRequest.packagesToken, the CodeArtifact token the dispatcher mints outside the VM
    // with its own role, so the worker session (the engine's credentials) holds no CodeArtifact
    // grant.
    (
        "1.17.0",
        "790162e690291429a69724f56a3903c20ae7b271cc3b4f54b99a0390924d00f9",
    ),
    // The
    // run.aborted event and its RunAbortedPayload (ExecutionEnd, bounded
    // error and cause), and RunItem.aborted and RunSummary.aborted, why a run whose root execution
    // ended early was cleared.
    (
        "1.18.0",
        "f29fb7c02a68ee15ee5c87d3795300d4f36b5dbcc4a75f2841d45d870494bc32",
    ),
    // The
    // RepoTarget description names no account or Region ("cc:<name> (CodeCommit in the deployment's
    // account and home Region)"), so the schemas are the same under every accounts.json selection;
    // no wire shape changes.
    (
        "1.19.0",
        "c4d023328bd880fdae1c642e524a36ebed285deb223396e2a56fb0d94b44c5c4",
    ),
    // TurnCompleteRequest.refused and .refusedTruncated (Refusal: tool, action, reason, count;
    // cap_refused) and InvocationResponse.refused, so the goal step names a turn's refused
    // requests in the agent's next prompt.
    (
        "1.20.0",
        "9f2da30fbbbaafb15dd7ca57b52ef480e5cbd1a8459d7a91ab2c55462075bf1e",
    ),
    // RunKind, RunItem.kind
    // and RunSummary.kind, `probe` on the runs hamh-dispatch writes, which their probes end
    // (`hamh-dispatch end`) and `ham runs` leaves out by default.
    (
        "1.21.0",
        "fa525065a0c16bf368b5a92e433920ac768fba1721146e169c986506046be19b",
    ),
    // The provider-fault ladder and the context
    // settings in one additive bump. ladder.rs (RouteLadder, RoleLadder, ModelRung,
    // RouteRef, FaultParams, RouteHealthItem, the RouteChanged, RunWaiting and RouteRestored
    // payloads), the ROUTELADDER and HEALTH items, the route.changed, route.restored and run.waiting
    // events (21 to 24), the Turn item's fault fields, TurnCompleteRequest.faultHint and
    // maxSilentGapS (also on InvocationResponse), TurnSpec.providerSilenceS and contextTokens,
    // StartRunRequest.residency and context, session.started's contextTokens, NextAction::Wait, the
    // goal step's delayS and waitReason and EvaluatePlan.writerFamilies. EnginePolicy, RouteAssignment,
    // CatalogRow, TaskContext and AdmissionInput do not move (policy.schema.json is the 1.21.0 file).
    (
        "1.22.0",
        "2597c94307cdbafc2bf8b1195bf4e0627a964c7b91284c87389e1f7070ccb686",
    ),
    // The
    // server side of the ladder and the context settings. FaultParams carries the
    // 22 sidecar numbers 1.22.0 had no field for (BackoffParams.stall, BreakerParams.probeRetryFactor,
    // WaitParams.jitter, engineRetriesExhaustedAfterS, providerSilenceLongContextS,
    // longContextFromTokens, HealthParams, UnpublishedPoolParams, ladderRequireTdd), RunItem.pins
    // (RunPins: ladder version and digest, residency, context), RouteLadderPointer
    // (`ROUTELADDER`/`ACTIVE`), GET /v1/routes (RoutesResponse) and POST /v1/admin/route-health
    // (RouteHealthAdminRequest and Response). All optional or new, so a 1.22.0 item, ladder or
    // request keeps its bytes.
    (
        "1.23.0",
        "8ff0a11165f68da811f2dfa081536a5fe5601ed0bc6693486b512e949e5c2550",
    ),
    // TurnItem.maxOutputTokens, the output-token cap dispatch resolved for the turn.
    // Only items.schema.json moves; gate feedback per stack (D6) changes behavior and no type.
    (
        "1.24.0",
        "690e3b383e596a4f68ea639eb534798e51a9004ba71e12ee3a6ce30b4cc320fc",
    ),
    // GoalStepEvent::EvaluationUnavailable {error}, the event worker-goal-loop's EvaluationUnavailable state
    // sends, and TurnItem.contextTokens, the window dispatch resolved for the turn. The review fixes re-pin this
    // unreleased line: EventType::ContextChanged ("context.changed") with ContextChangedPayload, the dispatcher's
    // announcement that a continuing session runs another model or window, and TurnItem.transport and
    // TurnItem.enginePolicyVersion, recorded with the engine so a retried dispatch reads the three from one item,
    // and EvaluatorVerdictPayload.designerFamilyJudged (the verdict of the family that designed the hidden tests).
    // re-pins the line again: EventType::RungSkipped ("rung.skipped") with RungSkippedPayload, EscalationRung and
    // RungSkipReason, the goal step's note that the other-family rung was skipped by the family rule. All optional
    // or new: a 1.24.0 item keeps its bytes. re-pins it a third time for TurnItem.startedAtMs, the millisecond
    // dispatch's first attempt created the item (the context.changed id's time, so it sorts after the events
    // written before it). The fourth re-pin is a description: RungSkippedPayload's doc says the handler dates the
    // event's id with the millisecond it publishes at. re-pins it a fifth time (hidden tests are admitted before
    // they are enforced): Evidence::Review, FailureClass with HiddenOutcome.class, HiddenFailure and
    // GateReportRef.hiddenFailures, GateResultPayload.failureClass, GatePlan.recheck, VerifyOp::Witness with
    // VerifyRequest.hiddenRev and VerifyResponse.witness (WitnessOutcome), EventType::HiddenAdmission
    // ("hidden.admission") with HiddenAdmissionPayload, NextAction::Triage(TriageRequest),
    // GoalStepEvent::TriageDone(TriageResult), WaitReason::HiddenAdmission, AdmissionItem and
    // AdmissionRevisionItem (StoreItem admission and admissionRevision), RulingRequest and Ruling, and
    // StartRunRequest.hiddenInject. All optional or new: a 1.24.0 document keeps its bytes. re-pins it a sixth
    // time: RulingRequest gains the optional writerFamilies, designerFamily, acceptanceSha256 and
    // repairAcceptanceSha256, so the evaluator runtime can re-check the judge's family and bind the ruling to the
    // exact hidden sets.
    (
        "1.25.0",
        "da823fe03f32397e093027c45655a91d98b3f8e958e2f550b3c850115c923231",
    ),
    // Opens 1.26.0 after 1.25.0 shipped (image 14397bf3f12b, deploy A2): TurnSpec.compaction
    // (CompactionSetting {enabled}), what `hamh-dispatch invoke --no-compaction` puts on a K16 turn so the engine's
    // own context compaction (Cline fork patch 0012, on at 0.9 of the window) cannot summarise the prompt the
    // long-context row measures. The member is optional and left out when absent, so a turn written before keeps
    // its bytes; the 1.25.0 line above is released and does not move.
    (
        "1.26.0",
        "71c22c2d24c23138f44f44e552fb9855aac3f176fc1ec5331907afce66c7de39",
    ),
    // EvaluationRequest.roleRecord (RoleRecord {tasks, turns, omitted}, TaskRoles, RoleTurn, RoleRule), the
    // harness's record of which role ran each writer turn, which the evaluator shows as section 9,
    // and TaskContext's evidence and roles documentation. The member is
    // optional and left out when absent, so a request written before keeps its bytes; the 1.26.0 line does not move.
    // The fix-up after the branch's review re-pins this unreleased line (it was 2af87f7a...): the published RoleRecord,
    // TaskRoles and RoleTurn descriptions now say what the evaluate Lambda sends (merged tasks by task id, no role
    // sessions, a turn's head from the next turn's base); no shape changed.
    (
        "1.27.0",
        "f43ae16380c42a10f3edd27e1152899fd7242aeaf0e4f61d8f8847a0dbae2d91",
    ),
    // Every member is optional and left out when empty, so a record written before keeps its bytes; the 1.27.0 line
    // does not move.
    (
        "1.28.0",
        "db4636864fe24ad7486523cc66a710b5803380fa62af08df84809832a724b091",
    ),
    // Direct run (1.29.0): StartDirectRunRequest and
    // ContinueSettings, the route POST /v1/direct/runs (operation startDirectRun) with the same Idempotency-Key header and
    // the StartRunResponse answer. StartRunRequest and every other type keep their bytes: the multi-agent line's
    // 1.28.0 line above does not move; openapi-v1.json gains the path and two definitions and both OpenAPI documents carry
    // the new version in info.version.
    (
        "1.29.0",
        "57d4ba2990ad65d6fc920e04d07f7b3df36e35fd5ab3de6fd4d449295517675e",
    ),
    // direct-run contract commit C0: the InvokeAgentRuntime body, summary.json, the packager evidence, the outcome words
    // and the outcome, label and detail of run.completed (`direct` module, runtime and orchestration schemas).
    (
        "1.30.0",
        "c80ed6b349849e03897bb1f6cf9b7d4a253b527cfcc45247bd3465959ba0d1d7",
    ),
    // Direct run (1.31.0, the model-choice merge): `ModelList` and `ModelRow` and the route GET /v1/direct/models (operation
    // listDirectModels) in openapi-v1.json; both OpenAPI documents carry the new version in info.version. Nothing else moves.
    (
        "1.31.0",
        "cdf05ed6295e272520a10354e3bf9f6adb18eabcfe0207d9b153bbfde4bb92e9",
    ),
    // Direct run: `DirectAttempt`, `DirectAttemptKind` and `DirectAttemptResult`
    // and the optional `attempts` member of `DirectSummary` (runtime.schema.json); both OpenAPI documents carry the new version in
    // info.version. Nothing else moves.
    (
        "1.32.0",
        "d60a9d8f0d42529e8d1a82621543bc3f4a605ebd407aceeb6d9bb8792a3b77a9",
    ),
    // Direct run (1.33.0, shell target): the optional `runtimeEndpoint` member of `ShellTargetResponse` (openapi-v1.json); both
    // OpenAPI documents carry the new version in info.version. Nothing else moves.
    (
        "1.33.0",
        "f7177e6a1e2f22b334a00c87f8963d6bbc1254e5ea518da5f74a96ba0509d139",
    ),
    // Direct run: `DirectInvocationRequest.failover`, `DirectSwitch`, `DirectFailoverNote`,
    // `DirectSummary.switches`, `finalModel` and `failover`, `DirectAttempt.modelId`, `DirectEvidence.finalModelId` and `modelSwitches`
    // (runtime.schema.json). Both OpenAPI documents carry the new version in info.version.
    (
        "1.34.0",
        "2af0fc2ac9bfccac0196fbe1adbb26ff05ee4bb798def5f6e016fe1c69470782",
    ),
    // Direct run: drops the gate, evaluator, planner, route-ladder, hidden-test,
    // repo-read, modes, plan, policy and approval types and six contract files (`gates`, `verdict`, `modes`, `plan`, `policy`, `catalog`).
    (
        "1.35.0",
        "03a32e5aef49ed3ef5cd6e2a92b00e8b6da2326e93b54429b7eeebd8ff3fdb52",
    ),
    // Direct run (1.36.0, outcome row 16): the `stopped_no_changes` member of the `DirectOutcome` enum in runtime.schema.json and
    // orchestration.schema.json; both OpenAPI documents carry the new version in info.version. Nothing else moves.
    (
        "1.36.0",
        "7223f31f1b0f472e2789f515811868e0a185d8dc006d3a3417dd736915d31550",
    ),
    // Direct run: `PendingControl::Instruct` with `InstructAction` and `InstructOrigin`
    // (items.schema.json, openapi-internal.json), the route POST /v1/runs/{runId}/input (operation answerInput) with `InputAnswer`,
    // `InputAccepted` and `NeedsInputBrief` and the optional `RunSummary.needsInput` and `StartDirectRunRequest.inputWaitS`
    // (openapi-v1.json), `DirectInvocationRequest.inputWaitS`, the attempt kinds `fresh_session` and `instruction`, and the optional
    // `DirectSummary.interventions` and `freshSessions` (runtime.schema.json). Both OpenAPI documents carry the new version in info.version.
    (
        "1.37.0",
        "cce20fa1beec7e842ecf9e4cbfbd2b24341a846bb5ca2e04af1a9fad82155928",
    ),
    // Direct run.
    // Message control: the routes POST and GET /v1/runs/{runId}/messages, GET /v1/runs/{runId}/messages/{messageId} and
    // POST.../withdraw (sendMessage, listMessages, getMessage, withdrawMessage) with SendMessageRequest, SendMessageResponse, MessageView,
    // MessagesPage and their enums; the internal routes POST /internal/message-session, message-claim, message-seal and message-outcome;
    // `PendingControl::Message` (the notice of a pending message); the items `MSG#`, `MSGCTL` and `MSGRATE#` in items.schema.json; the optional
    // `AgentItem.harnessControls`. The research route: the five routes POST /internal/research/{search,fetch,repo,job,limits}
    // (researchSearch, researchFetch, researchRepo, researchJob, researchLimits) with their request and response bodies (openapi-internal.json),
    // the optional `StartDirectRunRequest.research` (openapi-v1.json) and `RuntimeContract.research` (the stored item manifest, audit object,
    // policy item, error words and limits in runtime.schema.json). The stored conversation and the capability event:
    // the agent event type `session.capabilities` with `SessionCapabilitiesPayload` (event-envelope.schema.json,
    // orchestration.schema.json), the optional `TurnCompleteRequest.transcript` with `TranscriptSummary`, `CompletenessEntry` and
    // `CompletenessKind` (openapi-internal.json) and the optional `AgentItem.features` (items.schema.json). The clean-checkout test report:
    // `TestReport`, `TestStep`, `TestCounts`, `LoggedRun`, `TestReportSummary` and the three small enums (runtime.schema.json,
    // member `directTestReport`), the optional `DirectEvidence.testReport` (runtime.schema.json) and the optional `StartDirectRunRequest.reportTests`
    // (openapi-v1.json). The skills transport and the follow-up run: the optional `StartDirectRunRequest.skills` and
    // `continueFrom` (openapi-v1.json) with `Skill`, `SkillFile` and `ContinueFrom`, and the optional `DirectSummary.skills` with `DirectSkillRef`
    // (runtime.schema.json). The recorded observations: `DirectObservation` and `DirectObservationKind` with the optional
    // `DirectSummary.observations` (runtime.schema.json) and the optional `RunCompletedPayload.observations` (orchestration.schema.json). The research counters of the summary: the optional
    // `DirectSummary.research` with `DirectResearchNote` (its `usage` now optional and the new `counts`) and `DirectResearchCounts`
    // (runtime.schema.json). The start-request additions: the optional `StartDirectRunRequest.goal`, `thirdParty` and `attachments`
    // (openapi-v1.json) with `GoalOptions`, `ThirdPartyMode` and `Attachment`. The follow-up run on the run list and run detail: the optional
    // `RunSummary.continueFrom` (openapi-v1.json, which `RunDetail` carries in its `summary`) and `RunItem.continueFrom` (items.schema.json). Both OpenAPI documents carry the new version in info.version.
    (
        "1.38.0",
        "2fa101ce63c0bc8a6cf65d1d4d08fbd25d18b19d5370451ea085278775da37c5",
    ),
    // Direct run: the optional `StartDirectRunRequest.engineConfig` with `EngineConfig {engine, schema,
    // settings}` (openapi-v1.json) and the optional `DirectSummary.engineConfig` with `DirectEngineConfigRef {engine, schema, sha256, keys}`
    // (runtime.schema.json). The check (`check_engine_config`), the key table and the denied classes carry no schema. Only these three of the eight files
    // change; openapi-internal.json changes its info.version alone.
    (
        "1.39.0",
        "2ad7248b09537f072a68f05b106d7b6cb99776e319e4f761e392757754d92303",
    ),
    // Direct run (1.40.0, wire B of the tool layer, trimmed to `code_search`): the ninth contract file `tools.schema.json` (a `tools/list` result with
    // the descriptor of each tool: name, description and `inputSchema` as constants, and the failure words); the optional `mcp` table of the engine
    // profile with `EngineMcp` and `McpVia` (engine-profile.schema.json); and the optional `DirectSummary.tools` with `DirectToolsNote` and
    // `DirectToolsCounts` (runtime.schema.json). Both OpenAPI documents change their info.version alone; event-envelope, items, evidence and
    // orchestration are byte for byte as they were. The hash covers the ninth file's name and bytes after the eight, in `SCHEMA_FILES` order.
    (
        "1.40.0",
        "befa647a283c5fe6983c1e8a879e212285fc2b904e318bf948548b2b44b67d8b",
    ),
    // Direct run: the optional `StartDirectRunRequest.reportStepS` (openapi-v1.json), the optional `TestStep.limitS`
    // and `TestReportSummary.timedOut` with `TimedOutCommand {command, afterS}` (runtime.schema.json, through `DirectEvidence.testReport`). The progress
    // payload of the `turn.progress` events of kind `report` (`ReportProgress`) is a plain serde type and carries no schema. Both OpenAPI documents change
    // their info.version; the other six files are byte for byte as they were.
    (
        "1.41.0",
        "a9063534d265afd8193db20e229355a0c4040665fdc59df51312408d2a75f694",
    ),
    // Direct run: five optional members of `GoalOptions`, the `goal` member of
    // `StartDirectRunRequest` (openapi-v1.json): `roundCalls`, `roundWindowS`, `roundMinCalls`, `commandGraceS` and `finalMessage`. The check
    // (`check_goal`) and the range constants carry no schema. Only openapi-v1.json changes its schema; openapi-internal.json changes its info.version
    // alone, and the other files are byte for byte as they were.
    (
        "1.42.0",
        "375f62689bce01b1673c04c78987d5d54a87d8097cee08423c313bdfa9a98282",
    ),
    // Direct run: the new provider word `agentcore` of `ResearchProvider`,
    // listed by `openapi-internal.json` (the research route bodies) and `runtime.schema.json` (the stored research objects). `supports_fetch`
    // and the stricter page-manifest rule carry no schema. Both OpenAPI documents change their info.version; `openapi-v1.json` changes
    // nothing else, and the other files are byte for byte as they were.
    (
        "1.43.0",
        "d03e9bbf22816be98e95bcaa9db98bb30ab7ab5eba51a3eaf74f3bdb0ff77592",
    ),
    // Direct run: the optional `StartDirectRunRequest.review` with `ReviewOptions` and `ReviewMode`
    // (openapi-v1.json), and the optional `DirectSummary.review` and `DirectEvidence.review` with `DirectReview` (runtime.schema.json). The
    // check (`check_review`), the default prompt and the reason words carry no schema. Both OpenAPI documents change their info.version; the
    // other six files are byte for byte as they were.
    (
        "1.44.0",
        "b3f14f32ad73e55072e6c03ba097250723e004c8b3c0423fa5f61da0941f5260",
    ),
    // Direct run: the optional `StartDirectRunRequest.compute` with `ComputeOptions` and `ComputeMode`
    // (openapi-v1.json), and the optional `AgentItem.compute` and `AgentItem.capacityProviderId` (items.schema.json). The words and
    // `ComputeOptions::for_mode` carry no schema. Both OpenAPI documents change their info.version; the other six files are byte for byte as they
    // were.
    (
        "1.45.0",
        "ec141b8cc25744e629479ce495755c4bb282e498bb5d092cc634e2f109232056",
    ),
    // Direct run (1.46.0, the allowance of calls that bring something new): the optional `GoalOptions.newCalls`, a member of the `goal` object
    // of `StartDirectRunRequest` (openapi-v1.json). The range `GOAL_NEW_CALLS` and the check carry no schema. Both OpenAPI documents change their
    // info.version; the other seven files are byte for byte as they were.
    (
        "1.46.0",
        "e6244ea8183e7225c944990224c87ab133d443f9eea71fb4e26f7cdfbdad3ee6",
    ),
    // Direct run: the optional `DirectModelSpec.defaultReasoningEffort` and the optional
    // `DirectSummaryEngine.reasoningEffort` and `reasoningSource` (runtime.schema.json). The levels of the user's key `reasoning.effort` are
    // not in a schema (the settings member is an open map). Both OpenAPI documents change their info.version; the other six files are byte
    // for byte as they were.
    (
        "1.47.0",
        "d5f3065afffe4663bdb230453bddea21dce63c591cd42b2bc40d177625879fd3",
    ),
    // Direct run: the optional `DirectSummary.flow` and `DirectEvidence.flow` with `DirectFlow`
    // (runtime.schema.json), the optional `StartDirectRunRequest.build` with `BuildOptions` and the optional `GoalOptions.outsideCheckoutNote`
    // (openapi-v1.json). The reading rules of the flow carry no schema. Both OpenAPI documents change their info.version; the other six files
    // are byte for byte as they were.
    (
        "1.48.0",
        "74840e7fcf7e6eaa26c80786bee969d7e583b287d06140554e7a2c0c2395544f",
    ),
    // Direct run: the optional `DirectSummary.engine.identity` (`DirectSummaryEngine`, runtime.schema.json). The check
    // (`DirectSummary::validate`, `DirectSummaryError::EngineIdentityInvalid`) carries no schema. Both OpenAPI documents change their info.version; the other
    // seven files are byte for byte as 1.45.0 has them.
    (
        "1.49.0",
        "5adf6757281f658149b232d13e26febc55afb065f80ee57f4ecb5ebc0c74e51d",
    ),
    // Direct run: the descriptions of `DirectObservationKind`, `DirectSummary.observations` and `ResearchProvider` no longer
    // name a release candidate or a test run (runtime.schema.json, orchestration.schema.json, openapi-internal.json). No member, type or rule changed. Both
    // OpenAPI documents change their info.version; the other five files are byte for byte as 1.49.0 has them.
    (
        "1.50.0",
        "a7f26ec7b1c1ff14dddadddee2125f3e398c784f19b2c3bfdcc83043f07a6368",
    ),
    // 1.51.0, wording only: the descriptions of the direct run request, the nudge file, the model list and the runtime contract say direct run and no longer use the
    // working name of the product line; the repository target says that only `cc:` targets are served; the goal status names its own values; an absent run outcome
    // is described by what the event records (openapi-v1.json, items.schema.json, orchestration.schema.json, runtime.schema.json). No member, type or rule changed.
    // Both OpenAPI documents change their info.version; the other four files are byte for byte as 1.50.0 has them.
    (
        "1.51.0",
        "e897e11ffe636245344461bbf64bb472264c909f6038915f0e52c1c3dbcadff9",
    ),
    // 1.52.0, wording only: the description of `TestReportSummary.counts` states how the counts of several test steps combine (runtime.schema.json). No member,
    // type or rule of the wire changed. Both OpenAPI documents change their info.version; the other files are byte for byte as 1.51.0 has them.
    (
        "1.52.0",
        "f939545cb67808cc0a562b6c81a508d398b3c55d99d508b1f449b5b5214705ce",
    ),
    // 1.53.0, the rename to Hyperscale Agent Meta Harness and the removal of the review-record rule: the descriptions say `ham` and `HAMH_` where they said the
    // earlier names; the repository allowlist request, view and item lose the retired member `audrecRecordId` (an older client that still sends it is accepted and the
    // member is ignored). The wire format of every other member is unchanged. Both OpenAPI documents change their info.version.
    (
        "1.53.0",
        "d60fb1bc63b5b69a1480db1eaa25759ff3a0b6b1f532c118e72c7ecb007781a3",
    ),
    // 1.54.0, two changes, neither released before the other: the completion key: the optional `CredsBinding.completionKeySha256` of the Agent item
    // (items.schema.json), the hash of the key that worker-api requires, in the header `x-hamh-completion-key`, on `/internal/events` and `/internal/turn-complete`
    // (the header is no schema member); and the test report: `TestReportSummary` gains the optional members `needs`, `servicesStarted` and `details`, each
    // left out when empty. Both OpenAPI documents change their info.version; the other files are byte for byte as 1.53.0 has them.
    (
        "1.54.0",
        "a875a95922cff4a14723a0cc24b3d307f0bad14b2887880993032348a5d251a8",
    ),
    // 1.55.0, a run continues past the 8-hour session limit and paused and stalled runs resume: the start request gains `maxRunS`; the invocation gains `slice`; the
    // turn-complete gains `handoff`; the run summary gains `statusReason`, `resumeMode` and `session`; the run item, the agent item and the goal status gain the matching
    // members and the status `stalled`; the resume route and its answer are new. Both OpenAPI documents change their info.version; the wire format of every other
    // member is unchanged.
    (
        "1.55.0",
        "9c89e5e64844f79f472041e10e95297db9728372ca9126add96d2c655cebfd45",
    ),
    // 1.56.0, the input caps of a start request are gone: the prompt, the rule files, `continue.md`, `review.md`, the attachments and the skills have no size of
    // their own, and the request as a whole is held to one bound (`MAX_REQUEST_BYTES`). No type changes shape; the descriptions of the `rules`, `skills` and
    // `attachments` members and the limits they name change, so both OpenAPI documents change (info.version included). The wire format of every member is unchanged.
    (
        "1.56.0",
        "94a4d1441eca3cfc7df9d6fb0f951eec1d0fb07456d9d3b8aa4f7090db93b2dd",
    ),
    // 1.57.0, three changes in one bump. The version records of the end-of-run objects: `TurnCompleteRequest.outputPins` (`OutputPins`: the SHA-256 and the version
    // id of agentd's own write of the bundle, `summary.json` and `test-report.json`) and `CredsBinding.outputPinsRequired`. And the `limits` member of a start request:
    // six optional numbers for the interrupts, questions and fresh sessions a run may have and the research material budgets; `StartDirectRunRequest` gains the
    // member and the schemas gain `RunLimits`. Every new member is optional and left out when absent, so a body or an item written before this version reads and writes
    // back unchanged. And the container signals of the compute choice: `StartDirectRunRequest.compute` (`ComputeOptions`) gains the optional
    // `containerSignals`, a list of lines of text. Both OpenAPI documents change their info.version, and the internal one and `items.schema.json` change a type.
    // The notices of a pending seal answer have `maxItems` 20 in the internal OpenAPI document (3 before), the count of messages that may wait for a running Cline.
    (
        "1.57.0",
        "ef5e98521bd07c076ed69d78d4b21a377d18495794a0ca9f0d67b92b897a9b8b",
    ),
    // 1.58.0, the engine of a run is on the wire: `StartDirectRunRequest.engine` (the name of an engine profile; absent means Cline), the optional `RunItem.engine`
    // that control-api stores with the run, the optional `ModelRow.engine` of a non-Cline row of the model list, and the optional `DirectEvidence.engine` that lets EVIDENCE.md
    // name the engine. Every new member is optional and left out when absent, so a body or an item written before this version reads and writes back unchanged, and the
    // request of a client that chooses no engine is byte for byte the request of 1.57.0. Both OpenAPI documents change their info.version.
    (
        "1.58.0",
        "b3f13ba3bd38d105bcf4d600ca8d890b738122ce270458abf699906679c6f087",
    ),
    // 1.59.0, provider data sharing: the start request gains the optional `providerSharing` (only `true` is ever sent) and the model list row gains the
    // optional `requiresProviderSharing` (left out when false). Both OpenAPI documents change their info.version; the wire format of every other member is
    // unchanged.
    (
        "1.59.0",
        "fdd11147312e034980bd18da7eec099d03048e58cfc2dd624fb10af6518d8f5c",
    ),
    // 1.60.0, the copy interval of a run: the start request gains the optional `snapshotEveryS` (60 to 3,600 seconds, the user's
    // `run.copy_every_minutes`; left out when the user keeps the default), and the description of the invocation's member of the same name says what
    // run-session sends. Both OpenAPI documents change their info.version; the wire format of every other member is unchanged.
    (
        "1.60.0",
        "6b38d62f36498ae5f36628e41513631e25a321ce1a092b7566cf480d46906025",
    ),
    // 1.61.0 carries two changes. Look for changes every 15 seconds: `snapshotEveryS` of the start request and of the invocation
    // takes 15 to 3,600 seconds (60 to 3,600 before), and absent means 15 seconds (one minute before); the description of the start
    // request's member says so and names the user's `run.copy_every_seconds`. How a run delivers: the invocation of a session
    // gains the optional `delivery` (`DirectDelivery`: kind `zip`, or kind `pull-request` with the repository as the user named it),
    // which the worker says to the engine at the start of every session; absent means unknown; `runtime.schema.json` gains the member
    // and its two types. Both OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    (
        "1.61.0",
        "a75dcf285cb79de9239da26e39080584cc352cca1fb8f362ccdc2ef843731076",
    ),
    // 1.62.0, the switch of the delivery note. The start request gains the optional `deliveryNote` (only `false` is sent: the worker
    // then writes no block on how the run delivers); `summary.json` and the evidence gain the optional `deliveryNote`, the block the worker
    // wrote before the first prompt of the session; the description of the invocation's `delivery` says that only a service of 1.61.0 writes
    // it and that the worker reads how the run delivers from the target of the stored request. Both OpenAPI documents change their
    // info.version. The wire format of every other member is unchanged.
    (
        "1.62.0",
        "f46e0f1d779f055ca2e3800894b380b31051769bb29a663e6cc50c85f732c575",
    ),
    // 1.63.0, reading a stopped session's storage back. `runtime.schema.json` gains the body the service sends to the old session
    // id (`RecoveryInvocationRequest`, kind `recover`), the worker's answer (`RecoveryAnswer` with the stored copy, the storage's marker and
    // the comparison with the saved copy, which may read `unknown`) and the output that ends the wait for a session whose worker gave
    // notice of its end (`SessionEnded`). The heartbeat gains the optional `ending`; the start request gains the optional
    // `recoverAfterStop` (only `false` is sent); the Agent item gains the optional `fencedGeneration` and `recoverAfterStop`; the Run item
    // gains the optional `recoveredCopy` (`RecoveredCopyRef`). A later session may restore the read-back bundle of an earlier session
    // (`runs/<run>/agents/recovery/turns/<n>/recovery.bundle`), which is a rule of the validator and no schema member. Both OpenAPI
    // documents change their info.version. The wire format of every other member is unchanged.
    // The same line carries a cancel that sticks and the session facts of the run list. The Run item gains the optional
    // `cancelRequestedAt`, the one durable record of the user's keep-the-work cancel (`items.schema.json`). The answer of the cancel route
    // gains the optional `cancel` (`CancelRecorded`: when the cancel was recorded, the session, whether it is asked to stop, whether the run
    // is delivering, the last heartbeat and the latest time at which a silent session is called lost), and a row of the run list gains the
    // optional `cancelRequestedAt` and `sessionSilentSince` (`openapi-v1.json`). Every member is left out when absent, so an item, an
    // answer and a row of 1.62.0 read and write unchanged. Both OpenAPI documents change their info.version. One line for the lanes of
    // the release: a lane that adds a member re-pins this hash.
    // The tokens of the prompts that answered are in the same line: the conversation summary a worker declares at
    // turn-complete gains the optional `answeredTokens` (`openapi-internal.json`), and the cost of a run gains the optional
    // `answeredTokens` (`openapi-v1.json`). Both are left out when absent.
    // The service's word that it reads a stopped session's storage back for a run is in the same line: the payload of its
    // `session.started` event gains the optional `storageReadBack` (`orchestration.schema.json`), written only as `true`.
    // The user's earlier messages from the service are in the same line: the internal API gains the route
    // `POST /internal/message-history` (`listDeliveredMessages`) with `HistoryRequest`, `HistoryResponse`, `DeliveredMessage`
    // and `UnconfirmedMessage` (`openapi-internal.json`). A worker asks it at the start of a session; the invocation of a session and every other route are
    // unchanged, so a worker of 1.62.0 never calls it and reads what it always read. The hash below is the one of all these members
    // together, pinned once after the lanes of the release were merged, again when this route joined them and again when
    // its answer gained the messages that have no report of their delivery (`unconfirmed`).
    (
        "1.63.0",
        "6f30a5dd912f9ea0d936ad98b602457debefb2519b31462961fbf0798067f0c8",
    ),
    // 1.64.0, a follow-up without the earlier run's lifecycle records. The start request gains the optional
    // `removeEarlierRecords` (only `false` is stored: the worker then leaves the lifecycle records of the run a follow-up continues in
    // the work tree; absent, it takes the records that runs wrote out of the tree in a commit of its own before the first prompt). The
    // description of the start request's `continueFrom` says which targets take it. Both OpenAPI documents change their info.version.
    // The wire format of every other member is unchanged, so a request of 1.63.0 reads and writes unchanged.
    (
        "1.64.0",
        "a67b00291436d38c1b0c46fe3701f28301943b0937472dbd15b8404e114a2b66",
    ),
    // 1.65.0, the engine of a run in its summary. `RunSummary` gains the optional `engine`, the engine the run is on as the Run
    // item stores it (`openapi-v1.json`; the answer about one run carries it in its `summary`). The service leaves it out for a run on
    // the default engine, so the answer about such a run is byte for byte the one of 1.64.0, and a client of 1.64.0 reads an answer
    // that carries it: it does not know the member and reads the rest. Both OpenAPI documents change their info.version. The wire
    // format of every other member is unchanged.
    (
        "1.65.0",
        "f62913f4382d5aeaeb0d077581d8c08a734df012262026d5548563d0701f250b",
    ),
    // 1.66.0, the first prompt of a run as the engine's goal. `GoalOptions` gains the optional `promptAsGoal`
    // (`openapi-v1.json`): `false` gives the engine the fixed goal text of the releases before, absent and `true` leave the worker's
    // default. A `goal` object without the member is byte for byte the object of 1.65.0. A service or a worker of 1.65.0 refuses a
    // request that holds the member (`GoalOptions` denies unknown fields), so a client sends it only for the choice `false`. Both
    // OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    (
        "1.66.0",
        "196674a10601e7d86152ca53e0a3340065d7b4ae5d826730c3419c496efc51e0",
    ),
    // 1.67.0, prompt help. The public API gains `POST /v1/prompt-help` (`helpPrompt`) with `PromptHelpRequest {prompt}` and
    // `PromptHelpResponse {suggestion, state}` (`openapi-v1.json`): the New run form asks for a clearer wording of a prompt, and the
    // answer is a suggestion or `null` with one of the words `ok`, `off` and `failed`. A service of 1.66.0 answers the route with 404,
    // which a client reads as "prompt help needs a newer backend". Both OpenAPI documents change their info.version. The wire format
    // of every other member is unchanged.
    (
        "1.67.0",
        "6a5966d4f03efa168667b3fed832def022c9e3c988043c7c659611916f2c00bf",
    ),
    // 1.68.0, the settings of the worker's memory guard. `StartDirectRunRequest` gains the optional `memoryGuard`
    // (`MemoryGuardOptions`: `enabled`, `floorMib`, `intervalMs`; `openapi-v1.json`). A request that keeps the defaults has no such
    // member and is byte for byte the request of 1.67.0. A service of 1.67.0 or earlier refuses a request that holds the member,
    // and a worker image of 1.67.0 or earlier refuses a stored request that holds it. Both OpenAPI documents change their
    // info.version. With it two descriptions of `runtime.schema.json` say where the worker reads a run's flow: in
    // the newest of the run's own commits whose message declares one (the word `none` of `DirectFlow`, and
    // `DirectSummary.flow`). No member and no word of the flow changes. The wire format of every other member is unchanged.
    (
        "1.68.0",
        "7e64bebdd923ce6b8925d7cf3d51fac24cbcfcfec8d2d64f90e83330e8d626e4",
    ),
    // 1.69.0, an attachment that is not text. `Attachment` gains the optional `encoding` (`AttachmentEncoding`, one value `base64`):
    // `content` is then the standard base64 of the file's bytes, and `size` and `sha256` describe those bytes. A text item has no such
    // member, so a request with text attachments only is byte for byte the request of 1.68.0. A service of 1.68.0 or earlier refuses
    // an item that holds the member, and a worker image of 1.68.0 or earlier refuses a stored request that holds it. Both OpenAPI
    // documents change their info.version. The wire format of every other member is unchanged.
    // With it, 1.69.0 carries the message before the review round. `DirectSummary` gains the optional `messageBeforeReview` (`runtime.schema.json`), and
    // the packager's evidence carries it: the engine's last message of the turn before the review round, kept when the round ran and the
    // run did not fall back to that turn. A summary without it has no such member and is byte for byte the summary of 1.68.0, and a
    // reader of 1.68.0 ignores the member. Both OpenAPI documents change their info.version. The wire format of every other member is
    // unchanged.
    // With it, 1.69.0 carries the paths of the delivered head in the review round's record. `DirectReview` gains the optional
    // `deliveredChangedPathCount` and `deliveredChangedPaths` (`runtime.schema.json`): how many paths outside `.ham/` differ between
    // the head when the round began and the delivered head, and the first twelve. A summary without them is byte for byte the summary
    // of 1.68.0, and a reader that predates them leaves them out. Both OpenAPI documents change their info.version. The wire format of
    // every other member is unchanged.
    // With it, 1.69.0 carries the counts of the clean-checkout test report. `TestReportSummary` gains the optional `collectionErrors`, the errors
    // pytest printed when it stopped while collecting the tests (`runtime.schema.json`), and the description of its `counts` says that
    // pytest steps which each name their own test files are added. It also gains the optional `testCommandOutcomes` (how many test
    // commands ran and how many failed), `failedCommandCounts` (the counts of the command `failedCommand` names) and `partialCounts`
    // (the counts of the test commands that have counts, when some have none), present only when more than one test command ran. A
    // summary without such a stop and with one test command has none of these members and is byte for byte the summary of 1.68.0. A
    // reader of 1.68.0 ignores the members. `StartDirectRunRequest` gains the optional `testCommand`,
    // the run's own test command file (`openapi-v1.json`); a service or a worker of 1.68.0 refuses a request that holds it. The wire
    // format of every other member is unchanged.
    // With it, 1.69.0 carries the reading of a stopped session's storage. `RecoveryAnswer` gains the optional `storage` (`RecoveryStorage`: the size
    // of the files on the storage in whole MiB, whether the walk was cut short, the stop mark of the worker's disk rule and whether the
    // size is at or above its early mark). A worker that gives no reading sends the answer of 1.68.0 byte for byte, and a service of
    // 1.68.0 or earlier ignores the member. Both OpenAPI documents change their info.version. The wire format of every other member
    // is unchanged.
    (
        "1.69.0",
        "7d66fb785a2c9b7d751ac7745b6f70170fbe9cccd35c3ab70c61bb4d46cad733",
    ),
    // 1.70.0, the resumes after the engine's own idle timeout. `StartDirectRunRequest` gains the optional `idleTimeoutRetries`
    // (`openapi-v1.json`): the resumes on the route the user chose after the engine's idle timeout, 0 to 6. A request without it is
    // byte for byte the request of 1.69.0, and a service or a worker of 1.69.0 refuses a request that holds it. Both OpenAPI documents
    // change their info.version. The wire format of every other member is unchanged.
    // With it, 1.70.0 carries the copies of the work a session could not save. `DirectSnapshots` of the summary gains the optional `firstFailedAt`,
    // `lastFailedAt` and `lastFailure` (`DirectCopyFailure`: `no_space`, `read_only`, `time_limit` or `other`; `runtime.schema.json`),
    // and the packager's evidence `DirectEvidence` gains the optional `copies`, the summary's copies when one could not be saved. A
    // summary of a session whose copies were all saved has none of the members and is byte for byte the summary of 1.69.0, and a
    // reader of 1.69.0 ignores them. Both OpenAPI documents change their info.version. The wire format of every other member is
    // unchanged.
    (
        "1.70.0",
        "2f34a15945e7f6c8f318d5179cc20c15c773625607b22c1404be2a7bc482e529",
    ),
    // 1.71.0, the time of the tries that the engine's own time limit on one model request ended. `DirectTiming` gains the optional
    // `timedOutS` (the summary's timing): the seconds of those tries, summed. A run with no such try writes the timing of 1.70.0 byte for
    // byte, and a reader of 1.70.0 ignores the member. Both OpenAPI documents change their info.version. The wire format of every other
    // member is unchanged.
    // With it, 1.71.0 carries the backend version a run started on. `RunItem` gains the optional `backendVersion` (`items.schema.json`): the version the
    // stage reported when control-api created the run, and `DirectEvidence` gains the optional `backendVersion` (`runtime.schema.json`) that
    // EVIDENCE.md prints. An item or an evidence without them is byte for byte what it was in 1.70.0, and a reader of 1.70.0 ignores them.
    // Both OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    // With it, 1.71.0 carries the repositories a run reads besides its own (issue 1082). `StartDirectRunRequest` gains the optional `readRepos`
    // (`ReadRepo`: `repo`, a CodeCommit target, and the optional `ref`, a branch); it is left out when empty, so a request without it is byte for
    // byte the request of 1.70.0. A service or a worker of 1.70.0 or earlier refuses a request that holds it. Both OpenAPI documents change
    // their info.version. The wire format of every other member is unchanged.
    // With it, 1.71.0 carries a run the stage holds and starts itself (issue 1145). `StartDirectRunRequest` and `RunSummary` gain the optional
    // `startWhen` (`openapi-v1.json`, an object with exactly one of `at` and `afterRun`); the Run item gains the same member
    // (`items.schema.json`). A request without it is byte for byte the request of 1.70.0, and a service of 1.70.0 refuses a request
    // that holds it. Both OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    (
        "1.71.0",
        "bbf17b4bab2fced245ba90bdf37cf77184cc8a0abf6463876afbfe837cb0b74f",
    ),
    // 1.72.0, the files the end of a session left out of the harness's own commit (issue 1148). `DirectSummary` gains the optional
    // `leftOut` (`DirectLeftOut`: how many files, the first name, the scanner's rules and whether the copy of the end was saved;
    // `runtime.schema.json`); `DirectObservationKind` gains `untracked_files_left_out`, which run-session writes into `run.completed`
    // from that member. A summary of a session that left no file out has no such member and is byte for byte the summary of 1.71.0, and
    // a reader of 1.71.0 ignores it; a worker never writes the new kind into a summary. Both OpenAPI documents change their info.version.
    // The wire format of every other member is unchanged.
    (
        "1.72.0",
        "10fae408447c1f56a8a355226e77a37832758e9fb15e392d9397972aa650b58a",
    ),
    // 1.73.0, the switch of the move to the same vendor's next model after a content filter (issue 1151). `StartDirectRunRequest` gains
    // the optional `contentFilterSwitch` (`openapi-v1.json`): only `false` is sent, and it keeps a run on its model when the provider's
    // content filter blocks a response. A request without it is byte for byte the request of 1.70.0, and a service or a worker of 1.70.0
    // refuses a request that holds it. Both OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    // With it, 1.73.0 carries why a blocked run is blocked (issue 1107). No member is added: `RunSummary.statusReason` and `resumeMode`
    // (`openapi-v1.json`) and the Run item's (`items.schema.json`) are now also set for a `blocked` run (`blocked: <reason>`, the first
    // 1,000 characters of the reason of its `goal.blocked` event, and `none`); and their descriptions say so. A summary of any other run
    // is byte for byte the summary of 1.72.0, and a reader of 1.72.0 reads a blocked run's members as optional text and an enum it knows.
    // Both OpenAPI documents change their info.version. The wire format of every member is unchanged.
    // With it, 1.73.0 carries the cache reads and writes of the review round (issue 1094). `DirectReview` gains the optional `cacheReadInputTokens` and
    // `cacheWriteInputTokens` (`runtime.schema.json`): the input tokens the round read from and wrote to the cache. A record without them is
    // byte for byte the record of 1.72.0, and a reader of 1.72.0 ignores them. Both OpenAPI documents change their info.version. The wire
    // format of every other member is unchanged.
    // With it, 1.73.0 carries the rounds of the goal loop (issue 1110). `DirectSummary` gains the optional `goalRounds` (`DirectGoalRounds`: the
    // `rounds` the worker read in the loop's rounds log, each a `DirectGoalRound` with the engine process, its number there, the engine's
    // times of its start and end, its word for the end and its model calls, and `leftOut`). A run whose loop wrote no round leaves it out,
    // so its summary is byte for byte one of 1.72.0, and a reader of 1.72.0 ignores the member. Both OpenAPI documents change their
    // info.version. The wire format of every other member is unchanged.
    (
        "1.73.0",
        "8dc7950f7b4c58a9a3fd7323c8168090aefc38d2dcc9614f69aa3158c1238573",
    ),
    // 1.74.0, the files of `--attach` that do not fit in one request (issue 1146). `StartDirectRunRequest` gains the optional
    // `uploads` (`Upload {name, size, sha256}`): files the client puts into the run's own input before the run starts, and
    // `StartRunResponse` gains the optional `upload` (`UploadTarget {name, url, headers, expiresAt}`): the one file the stage still waits
    // for. A request without files to upload, and every answer to it, is byte for byte the one of 1.71.0. Both OpenAPI documents change
    // their info.version. The wire format of every other member is unchanged.
    (
        "1.74.0",
        "fca4edf33ead354afe37b3d1e34acc3b476d545c425a035409eac9eeb1bad95f",
    ),
    // 1.75.0, the run's base in the session summary (issue 1111). `DirectGit` gains the optional `runBaseSha` (`runtime.schema.json`): the
    // commit the pull request and EVIDENCE.md call Base, when the summary measures from the harness's own commit on it (the DOX starter,
    // or the commit that takes a follow-up's earlier records out of the work tree); `filesChanged` counts `baseSha..headSha`. In a summary
    // whose base is its measured commit the git block leaves it out and is byte for byte the git block of 1.74.0 (the rest of the summary
    // can still hold the `changedFiles` below), and a reader of 1.74.0 ignores the member.
    // With it, 1.75.0 carries the files each round of the goal loop changed (issue 1110). `DirectGoalRound` gains the optional
    // `changedFiles`: how many files of the work differ between the tree when the worker read the round's end line and the tree when it
    // read the end line before it, the lifecycle records left out. A round the worker did not measure leaves it out, so its record is byte
    // for byte one of 1.74.0, and a reader of 1.74.0 ignores the member.
    // With it, 1.75.0 carries the stage's own default engine (issue 1065). `ModelList` gains the optional `defaultEngine` (an engine's profile
    // name), the engine a run uses when the user names none. A list of a stage without one is byte for byte the list of 1.74.0, and a reader
    // of 1.74.0 ignores the member. With it, 1.75.0 carries the branch a run started from and the switch of where its pull request points
    // (issue 1114). `RunSummary` gains the optional `baseRef`, the branch the start request named; `StartDirectRunRequest` gains the optional
    // `prIntoBase`, sent only as `false`. A summary of a run without a branch, and a request without the switch, is byte for byte one of 1.74.0.
    // Both OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    (
        "1.75.0",
        "59c3226196e046e1300a0678e892f28323267e814ec5ab9b40ee2d9b4fa6f4d3",
    ),
    // 1.76.0, the files a run was started with that ham uploaded (issue 1157). `RunSummary` gains the optional `uploads` (how many
    // files the start request listed in `uploads`), so a client can leave a retry or a resume the service refuses; `RunItem.uploads`
    // (items.schema.json) is the optional member of the Run item that control-api writes once and the summary is read from; and
    // `StartDirectRunRequest` gains the optional `keepUploads` (`true` keeps those files after the run's end). A summary and a Run
    // item of a run without uploads and a request without `keepUploads` are byte for byte those of 1.75.0, and a reader of 1.75.0
    // ignores the summary's and the item's member.
    // Both OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    (
        "1.76.0",
        "50b9ccfa1d05aa9e7847ebd6ec7fa5413b6dedab49aeaf1e2d590c64483c926e",
    ),
    // 1.77.0 joins two changes. The first is a wording edit: the description of `StartDirectRunRequest.removeEarlierRecords` names every
    // kind of record the worker's commit takes out (the goal card, the run log, the red records, the research notes and any script a run
    // kept there; openapi-v1.json), and the description of `RunCompletedPayload.detail` states the limit of 1,000 characters where it said
    // 300 (orchestration.schema.json). That edit changes no member, type or rule.
    // The second adds members: a start during a stage's update. `startDirectRun` gains the optional query word `duringUpdate`
    // (`wait`): a start that arrives while a deploy holds the stage waits in the stage's queue. `StartRunResponse` gains the optional
    // `waitsForUpdate`, `RunSummary` the optional `updateWaitSince`, and the Run item the optional `updateWait` (`UpdateWait {since,
    // behind}`). The start reply to a request without the word is byte for byte the one of 1.76.0. A run held by its own condition
    // (`startWhen`) can still get `RunSummary.updateWaitSince` and the Run item's `updateWait`, without the word, when that condition
    // comes true while a deploy holds the stage. Both OpenAPI documents change their info.version. The wire format of every other member
    // is unchanged.
    (
        "1.77.0",
        "1643867779a0d0ca68d7ac61fc06d8d6f8aa649f8bb19d2a5571cf564282e4fb",
    ),
    // 1.78.0 joins three changes. The first is a wording edit (issue 1173): the description of `StartDirectRunRequest.prIntoBase`
    // (openapi-v1.json) said that a request without it is byte for byte a request from before 1.75.0; it now says that this held in
    // 1.75.0 and that from 1.76.0 on such a request can still hold `keepUploads`. That edit changes no member, type or rule.
    // The second is the goal loop's stop in the session summary (issue 1174). `DirectSummary` gains the optional `goalStop`
    // (`DirectGoalStop {rule, workFiles?}`, runtime.schema.json): the rule of the brake that ended the run and how many files of the
    // delivered work differ from the run's base outside the harness's own records. run-session ends a run that such a stop for no
    // progress left without a changed file `stalled`. A summary of a run the goal loop did not stop leaves it out and is byte for byte
    // one of 1.77.0, and a reader of 1.77.0 ignores the member.
    // The third is the reason of a review round skipped after the answer to a message that ended the goal loop (issue 1163): the
    // description of `DirectReview.reason` (runtime.schema.json) lists the word `stop_message`; the member stays text, so a reader of
    // 1.77.0 takes it as a reason of a later writer.
    // Both OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    (
        "1.78.0",
        "e8a753e6dd5b0dd255f5da863eea4e00d8761d4e956dd92825d94db22fb9cd80",
    ),
    // 1.79.0 joins two changes. The first is a wording edit: the description of `StartDirectRunRequest.removeEarlierRecords`
    // (openapi-v1.json) says what the member does in a request without `continueFrom`: the worker takes the records only runs wrote out
    // of the head a run with no link to the earlier run started on unless the member is `false`, and control-api stores the user's
    // `false` there too. That edit changes no member or type. Issue 888 was first pinned as a second 1.78.0 on a branch cut from release
    // 5.55; release 5.56 published another 1.78.0, so the change is this version and the line above keeps its published hash.
    // The second is the one more try on the same model at the reasoning effort `high` after a content filter at `xhigh` or `max`
    // (issue 1198). `DirectSwitchKind` gains the word `effort` (runtime.schema.json): the switch record of that try, whose `from` and
    // `to` name the same model; a reader of 1.78.0 does not know the word. `StartDirectRunRequest` gains the optional
    // `contentFilterLowerEffort` (openapi-v1.json): only `false` is sent, and it switches the try off. A request without it is byte for
    // byte the request of 1.78.0, and a service or a worker of 1.78.0 refuses a request that holds it.
    // Both OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    (
        "1.79.0",
        "f18c2b8aa2078e08f7d4c06538a20b032f8506ac3d3425a56cec3d5d1106dd6c",
    ),
    // 1.80.0, the branches of the run's own repository whose history the session's clone gets (issue 1193). `StartDirectRunRequest`
    // gains the optional `fetchBranches` (a list of branch names, at most 8, each once, beside a `repo` target only; openapi-v1.json):
    // the repo-gateway stages each one as a bundle under the run's own input and the worker puts it in the clone as
    // `refs/remotes/origin/<branch>`. An empty list is left out, so a request without it is byte for byte the request of 1.79.0, and a
    // stage that predates the member refuses a request that holds it. Issue 1193 was first pinned as a second 1.79.0 on a branch cut
    // from release 5.58; release 5.59 published another 1.79.0, so the change is this version and the line above keeps its hash.
    // Both OpenAPI documents change their info.version. The wire format of every other member is unchanged.
    (
        "1.80.0",
        "6893761771d5a0cd2a6d3ca4e802174a6785823cfab9c3aac268923ec383deca",
    ),
    // 1.81.0: `DirectSlice.secretFindings` (runtime.schema.json, the `SecretFinding` type: ruleId, path, line, commit), the
    // findings the one repair slice of a run refused for secret findings alone is told, and `StartDirectRunRequest.secretRepair`
    // (openapi-v1.json), the switch of that attempt, and `DirectSlice.secretFindingsLeftOut`, the count of the findings past
    // the listed ones. All optional and left out when absent. Both OpenAPI documents change their info.version. Issue 470 was first
    // pinned as a second 1.80.0 on a branch cut from the 5.60 integration; release 5.60 published another 1.80.0 (fetchBranches, issue
    // 1193), so the change is this version and the line above keeps its hash. The wire format of every other member is unchanged.
    (
        "1.81.0",
        "9f0b5f79435fc24608ca2eff1a7222b252671087a1ac26f7161fec06d7e69ad3",
    ),
    // 1.82.0 joins six changes. The first is the tokens-per-minute quota of a model (issue 1212): `ModelRow.tpmQuota` (openapi-v1.json,
    // the `ModelQuota` type: code, account, region, state, value, reason, and the `QuotaState` words zero, available and unread), the quota of
    // a model's route in the stage's own account as `GET /v1/direct/models` read it.
    // The second is the record of a run the time limit ended before the self-check (issue 1240): `DirectSummary.selfCheckNotRun`
    // (runtime.schema.json, the `DirectSelfCheckNotRun` type: redRecords), the record of a run the time limit ended before the engine ran the
    // lifecycle self-check, and the observation kind `self_check_not_run` (runtime.schema.json and orchestration.schema.json), which
    // run-session writes into `run.completed` from it and no worker writes into a summary.
    // The third is the goal loop's stop on the run's completion event (issue 1235): `RunCompletedPayload.goalStop` (orchestration.schema.json,
    // the `DirectGoalStop` type: rule, workFiles), which run-session writes on `run.completed` from the stop the run's summary recorded, so
    // `ham watch --json` and `ham pull --json` show it. Issue 1196 adds no wire member: EVIDENCE.md reads the model of each goal-loop round
    // from the summary's model, tries and switches.
    // The fourth is the check of a start (issue 1201): the route `POST /v1/direct/runs/check` (`checkDirectRun`, openapi-v1.json), which takes
    // the body of a start (`StartDirectRunRequest`) and answers `StartCheckResponse` (the target, `admissible`, `reasons` of `StartCheckReason`
    // with the rule word `StartCheckRule`, and the optional `asRepo`, `StartCheckAsRepo`). New definitions and a new path only.
    // The fifth is the watch session of a run (issue 1245): `StartDirectRunRequest.watchSession` (openapi-v1.json), the session of a
    // coordinator's watch a run joins; `RunSummary.watchSession` and `RunSummary.watchAcks`, the session and the acknowledged transition ids,
    // both left out for a run without a session; the Run item's `watchSession` and `watchAcks` (items.schema.json); and the route
    // `POST /v1/runs/{runId}/watch/ack` (`ackWatchTransition`, `WatchAckRequest` and `WatchAckResponse`).
    // The sixth is a message of the user the run ended before it went out (issue 1233): the observation kind `message_not_delivered` and its
    // members `messageId`, `messageState` and `messageReason` (plain words) (runtime.schema.json and orchestration.schema.json,
    // `DirectObservation`), with the state and the reason the control plane stored; the members are left out for every other kind, so an
    // observation of another kind is byte for byte what it was.
    // Every new member is optional and left out when absent, so a request, a summary or an event without them is byte for byte one of 1.81.0,
    // which release 5.61 published: the line above keeps its published hash. Both OpenAPI documents change their info.version. The wire
    // format of every other member is unchanged.
    (
        "1.82.0",
        "a8d6197ef56928956d0d62e7584cb0016ba95f95648b6c6bec8059add90d01c1",
    ),
    // 1.83.0 (issue 1262): decisions raised ahead. A new route, `GET /v1/decisions` (`listDecisions`, openapi-v1.json), answers
    // `DecisionsResponse` (rows of `DecisionRow`: the run, its status, the record's path, question, options, pick, needed-by time and what
    // happens without an answer, `cut` when the record was longer than the harness keeps; `partial`). A new agent event type,
    // `decision.records` (event-envelope.schema.json), carries `DecisionRecordsPayload` (`records` of `DecisionFile`: path, text, `cut`;
    // `omitted`) in orchestration.schema.json, and a new store item, `DecisionsItem` (`RUN#<run>` / `DECISIONS#<agent>`, items.schema.json).
    // New definitions, a new path and a new enum value only: a request to the older routes and every older event is byte for byte one of
    // 1.82.0. Both OpenAPI documents change their info.version.
    (
        "1.83.0",
        "bc3c75a84cc32281c8603dbf200b550f383627a53d39b48d10da48d00d01cf9e",
    ),
    // `StartDirectRunRequest` gains `tags`, `schedule` (the `Schedule` type: firstAt, everyS, until; a recurring scheduled run) and `externalRef`.
    // `RunSummary` gains `startTags`, `schedule`, `scheduledFrom` and `externalRef`, and the Run item the same four (items.schema.json). `GET
    // /v1/runs` takes the query `externalRef`; the new route `GET /v1/costs` (`listCosts`, query since and until) answers `CostsResponse`
    // (pricesVersion, byRun, byModel, byDay of `CostTotal`: key, usage, usd, cacheWriteUsd, cacheReadUsd; partial) (issue 21). `CostLine` gains
    // `tier` (the `PriceTier` type: kind, thresholdTokens), `cacheWriteUsd` and `cacheReadUsd`. `DirectEvidence` gains `refusedStorageWrites`.
    // Every member is optional and left out when absent, so a request, a summary, an item, a cost line and an evidence without them is byte for
    // byte one of 1.83.0. Both OpenAPI documents change their info.version. Issue 308 adds one member to the same version: the heartbeat answer's
    // optional `shardTail` (openapi-internal.json), the newest stored event id of the caller's own shard; an answer without it is byte for byte one
    // of 1.83.0.
    (
        "1.84.0",
        "6ccad11e2fb5a24c610d905cf050ca62d74147498b93c2e63a585f6c68abc87c",
    ),
    // 1.85.0, one raise for both. Issue 277: the step to the next vendor's model after the provider's content filter
    // blocked every model of the first. `StartDirectRunRequest` gains `contentFilterOtherVendor` (only `false` is ever sent or stored: the user's
    // `run.content_filter_other_vendor`) and `DirectInvocationRequest` gains `contentFilterChain`, the routes of the chain of vendors, each a
    // `DirectChainRoute` (route, leavesOut). Issue 1283: the limits that can stop work. `ModelQuota` gains the optional `use` (openapi-v1.json,
    // the `MeasuredUse` type: state of `UseState` read or unread, tokensPerMinute, windowMinutes, source, reason), the use the stage measured of a
    // model's tokens-per-minute quota and where it came from. The new route `GET /v1/limits` (`listLimits`, with the query word `only`, value
    // `throttled`) answers `LimitsResponse` (limits of `AccountLimit`: kind of `LimitKind` sessions or session-starts, service, code, account,
    // region, state, value, reason, unit, period of `QuotaPeriod`, inUse of `InUse`: state, count, source, atLeast, reason; throttled of
    // `ThrottledRun`: runId, model, retries, session, lastAt; partial). Every member is optional and left out when absent, so a request, a body
    // and a model list without them are byte for byte those of 1.84.0. Both OpenAPI documents change their info.version. The line is unreleased.
    (
        "1.85.0",
        "2c2bf2ad90fd7a6a4dccafda34f65b677ea8feba67e61c7f7addd548d9535511",
    ),
    // 1.86.0 (issues 1281 and 1319), after release 5.66 published 1.85.0. Issue 1281, the model choice: `StartDirectRunRequest` gains
    // `allowedModels` (the run's approved model list, openapi-v1.json and the Run item's stored request), `SendMessageRequest` gains `model`
    // (the model a message asks for) and `PendingControl` the control `switchModel` (openapi-internal.json, items.schema.json): control-api puts
    // the control before the ledger admits the message, and agentd switches before the prompt that carries that message. Issue 1319:
    // `StartDirectRunRequest` gains `deliveryWorkflowFiles` (only `true` is ever sent or stored: the delivery of a run to a repository then
    // takes files under `.github/workflows/`). Each is left out when absent, so a request, a message and every other control without them is
    // byte for byte one of 1.85.0. Both OpenAPI documents change their info.version. The line is unreleased.
    (
        "1.86.0",
        "57a8e9f027bf6a8e346a1495a754e70cd3423a14c76fa3abe8ccaed493521cfd",
    ),
    // 1.87.0 (issue 1325), after release 5.67 published 1.86.0. `MessageOutcome` gains the kind `not-read` (`detail`;
    // openapi-internal.json), the outcome agentd posts at the run's end for a delivered message the engine never reached (it stays
    // `delivered` in its turn and `detail` holds the run's sentence), and the description of `MessageView.detail` names that mark
    // (openapi-v1.json). The doc of `HistoryResponse.unconfirmed` names such a message among the unconfirmed ones, and the doc of
    // `MessageOutcome::NotRead` the refusal of a blank `detail` (openapi-internal.json). The docs of `HistoryResponse` and
    // `UnconfirmedMessage` name such a message too: a delivered one the run marked not read is unconfirmed and not among `messages`
    // (openapi-internal.json). No start, invocation or slice member changes, so
    // every request is byte for byte one of 1.86.0. Both OpenAPI documents change their info.version. The line is unreleased.
    (
        "1.87.0",
        "476a0642c60b1b5c7f5292e4c16e4b75da984d3866a0325fdbf899ad69bf938e",
    ),
    // 1.88.0 (issue 1355), after release 5.68 published 1.87.0. `StartDirectRunRequest` gains `providerSilenceS`
    // (openapi-v1.json), a run's own silence limit in seconds, 60 to 3,600, from the user's `run.silence_minutes` or `--silence-minutes`:
    // control-api stores it, and run-session writes it into the invocation's existing member of the same name in every session of the run,
    // over the stage's value. It is left out when absent, so a request without it is byte for byte one of 1.87.0. No invocation or slice
    // member changes. Both OpenAPI documents change their info.version. The line is unreleased.
    (
        "1.88.0",
        "22d1a3d2bb483d0e309be9054c62da068501f62b8acd55f522216037a7f5c72f",
    ),
    // 1.89.0 (issue 1365), after release 5.69 published 1.88.0. `StartDirectRunRequest` gains `requiredBaseSha` (openapi-v1.json), the
    // commit the tip of `baseRef` must be when the run starts, from `ham ... --base <branch>@<commit>`; `RunSummary` (openapi-v1.json) and
    // `RunItem` (items.schema.json) gain `requiredBaseSha` too. control-api stores it, the repo-gateway refuses a tip that differs before it
    // writes the bundle, and run-session refuses a staged base other than it. It is left out when absent, so a request without it is byte
    // for byte one of 1.88.0. No invocation or slice member changes. Both OpenAPI documents change their info.version. The line is unreleased.
    (
        "1.89.0",
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82",
    ),
    // 1.90.0 (issues 1336, 1393, 1378, 439, 616, 431, 54, 1399, 1402, 1420, 1396, 1339, 1400, 1335, 603, 763, 773, 1350, 1354, 1430 and 1413), one version for
    // release 5.75, after release 5.72 published 1.89.0 and release 5.74 was published without it. `StartCheckRule` gains `base-ref`
    // and the route `POST /v1/direct/runs/check` the query word `baseRef` (openapi-v1.json): the `cc:` target's `baseRef` does not exist
    // and no `--after` run creates it; a check without the word that would get that reason is answered 409 `base-ref-needs-update`.
    // `SendMessageRequest` gains `fetchBranch` and `SendMessageResponse` the staged branch (openapi-v1.json); `ClaimedMessage` gains it
    // (openapi-internal.json) and `MessageItem` (items.schema.json); the control `message.fetch-branch` is in the 1.90.0 image row.
    // `MessageItem` (items.schema.json), `ClaimedMessage` (openapi-internal.json), `MessageView` and `SendMessageResponse` (openapi-v1.json)
    // gain `fetchStage`, the stage of the branch a message brings in (`MessageFetchStage` with `FetchStageState`: pending, ready, failed); the
    // outcome `fetch-staged` (`MessageOutcome::FetchStaged`, openapi-internal.json) tells the ledger what became of it. The
    // description of `DirectSummary.messageBeforeReview` names a failed round that changed files (runtime.schema.json, issue 1378).
    // `DirectSummary` and `DirectEvidence` gain `placedAttachments` with `PlacedAttachment`.
    // `StartDirectRunRequest` gains `commandWindowS`, a run's own command window.
    // `ManifestFile` gains `normSha256`, each research file's normalised hash.
    // `DownloadUrlResponse` gains `credentialExpiresAt`, when the credentials that signed a link expire (openapi-v1.json, issue 54).
    // Issue 1399: `RunSummary` (openapi-v1.json) and `RunItem` (items.schema.json) gain
    // `startInputs`, the inputs of a run's start that a follow-up keeps (its `readRepos`, the names of its attached files and its compute
    // choice, bounded, with an `omitted` count, in types of its own that take an unknown member): control-api writes it on every Run item
    // it creates and the summary names it, and `ham continue` carries it. It is left out
    // when absent, so a summary and an item of 1.89.0 read as before; no start, invocation or slice member changes. Both OpenAPI documents
    // change their info.version.
    // Issue 1402: the crate's version: a lost session, or a session whose restore failed,
    // is always followed by a new session while the run has time left, and `direct::MAX_LOST_SLICES` is no stop rule any more (it stays
    // as the count at which runs of earlier releases ended). No wire member of this crate changes; the ham-core event member `limit` of a
    // lost session becomes optional and is left out of every new event. Both OpenAPI documents change their info.version. Issue 1420 (the callback pause) adds, in the same unreleased line, the pause a run waits in: `RunItem` gains
    // `pauseWait` (items.schema.json: the session the pause comes before, its end and the task token of the run machine's wait) and
    // `RunSummary` gains `pause` (openapi-v1.json, without the token); both are left out when absent.
    // Issue 1396: a stage may name controller roles (`CONTROLLER_PRINCIPALS`) that use every
    // run route on any run; what a controller does on another owner's run is recorded under the acting role in one optional member,
    // `actingPrincipalArn`: `RunSummary` (openapi-v1.json) and `RunItem` (items.schema.json) gain it for a run a controller started from
    // another owner's run (a follow-up, a resume or a retry), `CancelRecorded` (openapi-v1.json) for the controller whose cancel was
    // recorded, and `MessageView` (openapi-v1.json) for the sender of a message that is not the run's owner. It is left out when absent, so
    // every body of a run owner's action is byte for byte one of 1.89.0. No invocation, slice or start member changes. Both OpenAPI
    // documents change their info.version.
    // Issue 1339: `DirectSlice` gains `reportOnly` (runtime.schema.json): the report session,
    // whose only work is the clean-checkout test report of the head it restores, and `reportSessionOk` (runtime.schema.json): the run has
    // time for such a session after this one; `TurnCompleteRequest` gains `reportOwed` (openapi-internal.json): the session had too little
    // of its own time left for that report and a report session fits after it. All three are left out
    // when absent, so an invocation and a turn-complete without them are byte for byte ones of 1.89.0. Both OpenAPI documents change their
    // info.version.
    // Issue 1400: `StartDirectRunRequest` gains `allowAttachedSecrets` (openapi-v1.json),
    // `ham ... --allow-attached-secrets`: agentd scans the files of `attachments` and `uploads` with the delivery's scanner and rules before
    // the engine starts, and a finding ends the run before any model call unless the member is true, which records the findings as a
    // notice. Only `true` is sent, so a request without it is byte for byte one of 1.89.0. The notice's `notRead` (the attached files the
    // scanner does not read, named with their reason; untyped progress JSON) is named in the member's doc comment. No invocation or slice
    // member changes. Both OpenAPI documents change their info.version.
    // Issue 1335: the tokens of a turn that is still open: `HeartbeatRequest` gains `usage`
    // (openapi-internal.json), the open turn's usage so far as the worker's session counts it; `TurnItem` gains `liveUsage`
    // (items.schema.json), the newest such figure, never lower and never once the turn has `usage`; `RunSummary` gains `usage`
    // (openapi-v1.json), the sum over the run's Turn items of `usage`, else `liveUsage`, on an active run; `CostTotal` gains `active`
    // (openapi-v1.json), a row that holds a run still working. Each is left out when absent (`active` when false), so a body without
    // them is byte for byte one of 1.89.0. No invocation, slice or start request member changes. Both OpenAPI documents change their
    // info.version.
    // Issue 603: the Cline key table gains `harness_tools.enabled` of the new kind `FalseOnly`
    // (`false` only: the user's engine file switches the harness's tool server off for the user's runs, and only the stage turns it on). The
    // key rides in the existing `engineConfig` member, so the contract moves only through two doc comments: `EngineConfig.settings`
    // (openapi-v1.json and every schema that embeds it) names the key, and `DirectToolsNote.reason` (runtime.schema.json and wherever the
    // generator puts it) names the word `user-off`. No member of `StartDirectRunRequest`, `DirectInvocationRequest` or `DirectSlice` changes,
    // so a request or summary without the key is byte for byte one of 1.89.0. Both OpenAPI documents change their info.version.
    // Issue 763: a person's decision on a run's advisory risk report: `RunDetail` gains
    // `riskDecisions` (`RiskDecisionHistory` of `RiskDecisionView`s with `RiskDecisionKind`, openapi-v1.json), left out when the run has
    // none, so a detail without the member is byte for byte one of 1.89.0; the routes `POST /v1/runs/{runId}/decision`
    // (`recordRiskDecision`: `RiskDecisionRequest` in, `RiskDecisionResponse` out) and `GET /v1/risk/calibration` (`getRiskCalibration`:
    // `RiskCalibrationResponse`) are new (openapi-v1.json), and `RiskDecisionItem` is the store's row of a decision (items.schema.json).
    // No invocation, slice or start member changes. Both OpenAPI documents change their info.version.
    // Issue 773: `StartDirectRunRequest` gains `testAccount` (openapi-v1.json), a run's
    // ask for the stage's test-account access, from `ham ... --direct --test-account` or the user's `run.test_account`; `RunItem`
    // (items.schema.json) gains `testAccount` too. control-api accepts it only from an operator principal on a stage whose account-file
    // entry carries `testAuthority`, and stores it on the Run item; only `true` is ever sent or stored. It is left out when absent, so a
    // request and an item without it are byte for byte ones of 1.89.0. `RunSummary` does not gain it. No invocation or slice member
    // changes. Both OpenAPI documents change their info.version.
    // Issue 1350: `RunSummary` gains `progress` (openapi-v1.json) with its schema `RunProgress`
    // (`eventId`, `ageS`): the newest event the run's session recorded, as control-api read it, and its age in whole seconds by the service's
    // clock. A member that does not parse reads as absent. It is left out when absent, so a summary without it is byte for byte one of 1.89.0.
    // No start-request, invocation or slice member changes. Both OpenAPI documents change their info.version.
    // Issue 1354: `StartDirectRunRequest` gains `checkWaitS` (openapi-v1.json) and
    // `DirectInvocationRequest` gains `checkWaitS` (runtime.schema.json): the most seconds a run waits at its last seal for one check result
    // from its owner. `SendMessageRequest` and `MessageView` (openapi-v1.json), `ClaimedMessage` (openapi-internal.json) and `MessageItem`
    // (items.schema.json) gain `check`, a `CheckResult`; `MessageOutcome` (openapi-internal.json) gains the outcome `check-taken`; and
    // `DirectSummary` (runtime.schema.json) gains `check`, a `DirectCheck`, whose optional `refused` (a `RejectReason`, runtime.schema.json) names a
    // result the run refused with `continuation-limit`. Each is left out when absent, so a body without it is byte for
    // byte one of 1.89.0. Both OpenAPI documents change their info.version.
    // Issue 1413 (with issue 1430, which adds no member): `RunSummary` (openapi-v1.json, which `RunDetail`
    // carries in its `summary`), `RunItem` (items.schema.json) and `DeliveryReadyPayload`, the `delivery.ready` event (orchestration.schema.json),
    // gain the optional `deliveryProblem` (`DeliveryProblem` with `step`, `reason` and `pushedBranch`, and `DeliveryStep`): why the repository
    // part of a delivered run failed. finalize writes it only for a run whose push-pr failed, so every other body is byte for byte one of
    // 1.89.0. No request, invocation or slice member changes. Both OpenAPI documents change their info.version.
    // The line is unreleased.
    (
        "1.90.0",
        "2f481dd764edcf03e2e32c463f95577c4968476091f3176daee7e33c7bc275f5",
    ),
    // 1.91.0, after release 5.75 published 1.90.0. The tool table of the harness's own tool server (schemas/tools.schema.json)
    // gains four descriptors after `code_search`, the web tools of `ToolName`: `webSearchDescriptor`, `webFetchDescriptor`,
    // `repoDownloadDescriptor` and `jobWaitDescriptor`, each with its strict input schema (`WebSearchInput`, `WebFetchInput`,
    // `RepoDownloadInput`, `JobWaitInput`); a call's result is text, a failure starting with a `failureWord` (unchanged). They are the tools agentd
    // serves as adapters over the research module's loopback API. Issue 309: `EventsBatchResponse` (openapi-internal.json), the 200 answer of
    // `/internal/events`, gains the optional `reminted`, an object of strings: the id each event worker-api's append point re-minted is stored
    // under, by the id agentd gave. It is left out when empty, so every other answer is byte for byte one of 1.90.0.
    // Issue 1456: the description of the observation kind `untracked_files_left_out` (runtime and orchestration schemas) and those of
    // `DirectLeftOut` and of the summary's `leftOut` (runtime schema only) say the end of a session also leaves out the untracked files
    // that match `.hamignore` at the run's base; no member changes. No request type of any API changes and no invocation or slice member
    // changes. Both OpenAPI documents change their info.version. The line is unreleased.
    // Issue 1432 joins the line: a zero-byte attachment is valid, and `Attachment` and `Upload` (openapi-v1.json) change only their
    // descriptions; no member changes.
    (
        "1.91.0",
        "dc039be4debffd05379c5257833df1cc39dfb8225545e66d08964a8bdc7d7462",
    ),
    // 1.92.0 (issue 1490), after release 5.76 published 1.91.0: `ModelRow` (openapi-v1.json, the rows of `GET /v1/direct/models`) gains the optional
    // `defaultWithReview`, the row a run uses when its user names no model and agrees to AWS data review. It is left out when false, so every
    // other row is byte for byte one of 1.91.0. No request, invocation or slice member changes. The descriptions of
    // `ModelRow.requiresProviderSharing` and `StartDirectRunRequest.providerSharing` say what AWS data review means, and the one of
    // `ModelList.default` names today's default. Both OpenAPI documents change their info.version. The line is unreleased.
    (
        "1.92.0",
        "c7cd3fe9e9840dbe2661416275dacd7809b1e44ccaf021e0a0cbbe96373d90ad",
    ),
    // 1.93.0 (issue 1375), after release 5.78 published 1.92.0: where an answer to a run's question is. The orchestration contract gains two
    // payloads: `AnswerAcceptedPayload`, a harness `run.waiting` event of kind `answer-accepted` that control-api writes with the answer's control,
    // and `AnswerTakenPayload` (`AnswerTaken`), a `turn.progress` event of the worker with the member `answerTaken` and no kind. Neither carries the
    // answer's text. `RunSummary` (openapi-v1.json, which `RunDetail` carries in its `summary`) gains the optional `answeredInput`
    // (`AnsweredInputBrief`) in place of `needsInput` once a question has its answer; it is left out otherwise, so every other summary is byte
    // for byte one of 1.92.0. The question's payload gains the optional `reportsTaken` (no schema file holds that type). The descriptions of
    // `InputAccepted` and of the start member `requiredBaseSha` change: the second says that a review of a later commit sends it beside
    // `continueFrom` (issue 1503). No request, invocation or slice member changes. Both OpenAPI documents change their info.version. The line is
    // unreleased.
    (
        "1.93.0",
        "95e3826d0d831a81ebe59d0b1305b04ac8b8725db0317d298d8b203d8b4294ae",
    ),
    // 1.94.0 (issue 1527), after release 5.80 published 1.93.0: a run is delivered before its clean-checkout test report. The invocation gains
    // `reportAfter` (runtime.schema.json), turn-complete gains `reportFollows` and the route `/internal/report-complete` with `ReportCompleteRequest`
    // ends such a report (openapi-internal.json); the Turn item gains `reportTokenCiphertext`, `reportPin` and `reportEndedAt`, the Agent item
    // `reportOpen` and the Run item `reportAfter` (items.schema.json); the start takes the query word `reportAfter` (openapi-v1.json). Each
    // member is left out when absent, so every other body is byte for byte one of 1.93.0. Both OpenAPI documents change their info.version. Release
    // 5.83 published it.
    (
        "1.94.0",
        "0b7061efaa9fe9fedcfb88fb7174e49ea0ddabdf8f6e8233a5aaaba93ecef138",
    ),
    // 1.95.0, after release 5.83 published 1.94.0: the tokens of a turn by model and size of request. The heartbeat and
    // turn-complete (openapi-internal.json) and the Turn item (items.schema.json) gain `usageByModel` with `ModelUsage` and `CallSize`; a cost line
    // gains `lowUsd` and the tier word `per-call`, and the limits answer gains `updating` (openapi-v1.json). Each member is left out when absent, so
    // every other body is byte for byte one of 1.94.0. Both OpenAPI documents change their info.version. The line is unreleased.
    (
        "1.95.0",
        "dcbd3ea8078f7b22f0ea5361f0984b3e7d3fdb445180fb2aa6e88e96321a61a8",
    ),
    // 1.96.0 (issue 1502), after release 5.86 published 1.95.0: a run names the inference Region of its model. The start gains `modelRegion`, a row
    // of the model list `moreRegions` and the summary's `startInputs` `modelRegion` (openapi-v1.json; the Run item's in items.schema.json);
    // `session.started` gains `region` (orchestration.schema.json). Each member is left out when absent, so every other body is byte for byte one
    // of 1.95.0. Both OpenAPI documents change their info.version. The line is unreleased.
    (
        "1.96.0",
        "724e5cd85f21b6baa59cad4973d97522820917ddd36ef1afd803fada0d77a8a1",
    ),
];

/// 1.26.0 adds one optional turn member after 1.25.0 shipped: the released line keeps its hash and
/// the new line differs from it.
#[test]
fn frozen_1_26_0_is_a_new_line_and_the_released_1_25_0_line_did_not_move() {
    let v125: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.25.0").collect();
    let v126: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.26.0").collect();
    assert_eq!(
        (v125.len(), v126.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v125[0].1,
        "da823fe03f32397e093027c45655a91d98b3f8e958e2f550b3c850115c923231"
    );
    assert_ne!(v125[0].1, v126[0].1);
}

/// 1.27.0 adds the optional role record after 1.26.0 shipped: the released line keeps its hash
/// and the new line differs from it.
#[test]
fn frozen_1_27_0_is_a_new_line_and_the_released_1_26_0_line_did_not_move() {
    let v126: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.26.0").collect();
    let v127: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.27.0").collect();
    assert_eq!(
        (v126.len(), v127.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v126[0].1,
        "71c22c2d24c23138f44f44e552fb9855aac3f176fc1ec5331907afce66c7de39"
    );
    assert_ne!(v126[0].1, v127[0].1);
}

/// 1.28.0 adds the retired base tests after 1.27.0: `Requirement.retires`, `GatePlan.retire` and
/// `VerifyRequest.retire`, all optional and left out when empty. The 1.27.0 line keeps its hash, the new line differs
/// from it, and it is the newest.
#[test]
fn frozen_1_28_0_is_a_new_line_and_the_1_27_0_line_did_not_move() {
    let v127: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.27.0").collect();
    let v128: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.28.0").collect();
    assert_eq!(
        (v127.len(), v128.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v127[0].1,
        "f43ae16380c42a10f3edd27e1152899fd7242aeaf0e4f61d8f8847a0dbae2d91"
    );
    assert_ne!(v127[0].1, v128[0].1);
}

/// 1.29.0 adds the direct run request and its route after 1.28.0: the 1.28.0 line keeps its hash, the new line
/// differs from it, and it is the newest.
#[test]
fn frozen_1_29_0_is_a_new_line_and_the_1_28_0_line_did_not_move() {
    let v128: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.28.0").collect();
    let v129: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.29.0").collect();
    assert_eq!(
        (v128.len(), v129.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v128[0].1,
        "db4636864fe24ad7486523cc66a710b5803380fa62af08df84809832a724b091"
    );
    assert_ne!(v128[0].1, v129[0].1);
}

/// 1.30.0 (direct-run contract commit C0) adds the direct runtime contract after 1.29.0: the 1.29.0 line keeps its hash, the
/// new line differs from it, and it is the newest.
#[test]
fn frozen_1_30_0_is_a_new_line_and_the_1_29_0_line_did_not_move() {
    let v129: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.29.0").collect();
    let v130: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.30.0").collect();
    assert_eq!(
        (v129.len(), v130.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v129[0].1,
        "57d4ba2990ad65d6fc920e04d07f7b3df36e35fd5ab3de6fd4d449295517675e"
    );
    assert_ne!(v129[0].1, v130[0].1);
}

/// 1.31.0 (the model-choice merge) declares `GET /v1/direct/models` after 1.30.0: the 1.30.0 line keeps its hash, the new line
/// differs from it, and it is the newest.
#[test]
fn frozen_1_31_0_is_a_new_line_and_the_1_30_0_line_did_not_move() {
    let v130: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.30.0").collect();
    let v131: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.31.0").collect();
    assert_eq!(
        (v130.len(), v131.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v130[0].1,
        "c80ed6b349849e03897bb1f6cf9b7d4a253b527cfcc45247bd3465959ba0d1d7"
    );
    assert_ne!(v130[0].1, v131[0].1);
}

/// 1.32.0 (the first slice of provider failover) adds `DirectSummary.attempts` after 1.31.0: the 1.31.0 line keeps its hash, the new line
/// differs from it, and it is the newest.
#[test]
fn frozen_1_32_0_is_a_new_line_and_the_1_31_0_line_did_not_move() {
    let v131: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.31.0").collect();
    let v132: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.32.0").collect();
    assert_eq!(
        (v131.len(), v132.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v131[0].1,
        "cdf05ed6295e272520a10354e3bf9f6adb18eabcfe0207d9b153bbfde4bb92e9"
    );
    assert_ne!(v131[0].1, v132[0].1);
}

/// 1.33.0 (the shell target) adds `ShellTargetResponse.runtimeEndpoint` after 1.32.0: the 1.32.0 line keeps its hash and the new line
/// differs from it.
#[test]
fn frozen_1_33_0_is_a_new_line_and_the_1_32_0_line_did_not_move() {
    let v132: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.32.0").collect();
    let v133: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.33.0").collect();
    assert_eq!(
        (v132.len(), v133.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v132[0].1,
        "d60a9d8f0d42529e8d1a82621543bc3f4a605ebd407aceeb6d9bb8792a3b77a9"
    );
    assert_ne!(v132[0].1, v133[0].1);
}

/// 1.34.0 adds the failover request and summary members after 1.33.0: the 1.33.0 line keeps its hash and the
/// new line differs from it.
#[test]
fn frozen_1_34_0_is_a_new_line_and_the_1_33_0_line_did_not_move() {
    let v133: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.33.0").collect();
    let v134: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.34.0").collect();
    assert_eq!(
        (v133.len(), v134.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v133[0].1,
        "f7177e6a1e2f22b334a00c87f8963d6bbc1254e5ea518da5f74a96ba0509d139"
    );
    assert_ne!(v133[0].1, v134[0].1);
}

/// 1.35.0 (the old multi-agent line's removal) drops the gate, evaluator, planner, route-ladder, hidden-test, repo-read, modes, plan, policy
/// and approval types and six contract files (`gates`, `verdict`, `modes`, `plan`, `policy`, `catalog`): the 1.34.0 line keeps its hash, the new
/// line differs from it, and it is the newest.
#[test]
fn frozen_1_35_0_is_a_new_line_and_the_1_34_0_line_did_not_move() {
    let v134: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.34.0").collect();
    let v135: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.35.0").collect();
    assert_eq!(
        (v134.len(), v135.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v134[0].1,
        "2af0fc2ac9bfccac0196fbe1adbb26ff05ee4bb798def5f6e016fe1c69470782"
    );
    assert_ne!(v134[0].1, v135[0].1);
}

/// 1.36.0 (the `stopped_no_changes` outcome of a direct run, row 16) adds one member to the `DirectOutcome` enum after 1.35.0: the 1.35.0
/// line (the removal of the old multi-agent line) keeps its hash, the new line differs from it, and it is the newest.
#[test]
fn frozen_1_36_0_is_a_new_line_and_the_1_35_0_line_did_not_move() {
    let v135: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.35.0").collect();
    let v136: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.36.0").collect();
    assert_eq!(
        (v135.len(), v136.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v135[0].1,
        "03a32e5aef49ed3ef5cd6e2a92b00e8b6da2326e93b54429b7eeebd8ff3fdb52"
    );
    assert_ne!(v135[0].1, v136[0].1);
}

/// 1.37.0 adds the answer route, the `instruct` control, the `inputWaitS` request members, two attempt kinds
/// and the `interventions` and `freshSessions` summary members after 1.36.0: the 1.36.0 line keeps its hash, the new line differs from
/// it, and it is the newest.
#[test]
fn frozen_1_37_0_is_a_new_line_and_the_1_36_0_line_did_not_move() {
    let v136: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.36.0").collect();
    let v137: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.37.0").collect();
    assert_eq!(
        (v136.len(), v137.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v136[0].1,
        "7223f31f1b0f472e2789f515811868e0a185d8dc006d3a3417dd736915d31550"
    );
    assert_ne!(v136[0].1, v137[0].1);
}

/// 1.38.0 with the skills and follow-up members follows 1.37.0: the 1.37.0 line
/// keeps its hash and the new line differs from it. (Which line is the newest is pinned by the test of the newest version, below.)
#[test]
fn frozen_1_38_0_is_a_new_line_and_the_1_37_0_line_did_not_move() {
    let v137: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.37.0").collect();
    let v138: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.38.0").collect();
    assert_eq!(
        (v137.len(), v138.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v137[0].1,
        "cce20fa1beec7e842ecf9e4cbfbd2b24341a846bb5ca2e04af1a9fad82155928"
    );
    assert_ne!(v137[0].1, v138[0].1);
}

/// The skills and follow-up branch pinned two of its own (`edb45498`, then `8ede92a3` on top of the first batch) and pinned `db9de444` once merged; the goal-loop branch pinned `c9ab22e1` for the recorded
/// observations. The batch that merged the goal loop pinned `b6f17efc`; the research counters branch pinned `ae915f7b` on a base without the observations; batch D2 pinned `980a22f6`, and the start-request
/// branch pinned `2c147c64` and then `fd38f15d` before it met the batches that came before it; main pinned `4dc2e22a` for batch D3 before the follow-up run members joined the line. None of those hashes
/// was released, and none of them is the line now: the line covers every set of members. (1.39.0 is the next line, pinned by the test below.)
#[test]
fn frozen_1_38_0_replaces_the_per_branch_placeholders() {
    let line = FROZEN.iter().find(|(v, _)| *v == "1.38.0").unwrap().1;
    for placeholder in [
        "76fe62be7ef4ffa5de6fb2b65fc8983b740cd6f9fbcff74073e1e1822344d794",
        "d947c3aeff84bbdcddca7ce22a39c37c4c799843755ce7b7c2016e7b7cdf2b52",
        "a826a75d4350fd9ec01ba7d1aaeaede61b116798b2e007d86ded8c67ecad2943",
        "626775944746eb613ecfe90bbe251848865d93dc82be4cd1cd4c1c1baf8d9972",
        "edb45498e5d1bf6eb759468989042f55423b7e02ac15f75b83d79f21a5376fbe",
        "8ede92a364d4febabd2d9271ab73314710c9244f6ce69c4c6556787f3b6c6bea",
        "0f1b28edd92ddf5c6b30c41e633474478274f7df66f21b7e8095ffa561c9aa7f",
        "8da73bdbb27ef7926b4eb81d83ca57dc31fe9dce96cef889c1f0277efd408272",
        "9cb9f2d9a5c6c4ea96805165a8c09f1202e1273949d74a65b1ee2a646c746a32",
        "d26685a61322337d6775d41b99c2c748f3bf7ef5377f4157b788a7747e07e120",
        "db9de444638a8b81085a84f991ac624b5f2faf08228f4de639442c0c6f86d6eb",
        "c9ab22e1392106d41f26cbd820362f960d86420d080270aaced820bd9c479f92",
        "ae915f7b47fa343734e66d3bcc70d127a0f9ac156b96b58462384eb0777b33ac",
        "b6f17efc48f8ee6ee32af96e9eb7428ae2bfc6d3bf95dfd80760563639a59c2c",
        "2c147c64412ca69b41fb5454c0666f13e9f68005c0060821352846fff9247991",
        "fd38f15dfc9ddb38f62038a4f6c68aed19daf873bd185d54b5b52047aa1e625f",
        "980a22f65cb6c4a131f32caaaa08a8c3e72e62355abd2d58d88e90213fca02b5",
        "4dc2e22a0d3e0aa4da6ba5067228b23c8b1fed4229b588ea74f17f7059efb4da",
    ] {
        assert_ne!(
            line, placeholder,
            "a per-branch placeholder hash is not the release line"
        );
    }
}

/// 1.39.0 follows the released 1.38.0 line: that line keeps its hash, the new line differs from it, and it is the newest.
#[test]
fn frozen_1_39_0_is_a_new_line_and_the_released_1_38_0_line_did_not_move() {
    let v138: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.38.0").collect();
    let v139: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.39.0").collect();
    assert_eq!(
        (v138.len(), v139.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v138[0].1,
        "2fa101ce63c0bc8a6cf65d1d4d08fbd25d18b19d5370451ea085278775da37c5"
    );
    assert_ne!(v138[0].1, v139[0].1);
    assert_eq!(
        v139[0].1,
        "2ad7248b09537f072a68f05b106d7b6cb99776e319e4f761e392757754d92303"
    );
}

/// 1.40.0 (wire B of the tool layer, trimmed to `code_search`: the `[mcp]` table of the engine profile, `DirectSummary.tools`, and the ninth contract
/// file `tools.schema.json`) follows the released 1.39.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest
/// line: 1.41.0 follows it, so the test no longer says so.
#[test]
fn frozen_1_40_0_is_a_new_line_and_the_released_1_39_0_line_did_not_move() {
    let v139: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.39.0").collect();
    let v140: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.40.0").collect();
    assert_eq!(
        (v139.len(), v140.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v139[0].1,
        "2ad7248b09537f072a68f05b106d7b6cb99776e319e4f761e392757754d92303"
    );
    assert_ne!(v139[0].1, v140[0].1);
}

/// 1.41.0 follows the released 1.40.0 line:
/// that line keeps its hash and the new line differs from it. It is no longer the newest line: 1.42.0 follows it, so the test no longer says so.
#[test]
fn frozen_1_41_0_is_a_new_line_and_the_released_1_40_0_line_did_not_move() {
    let v140: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.40.0").collect();
    let v141: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.41.0").collect();
    assert_eq!(
        (v140.len(), v141.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v140[0].1,
        "befa647a283c5fe6983c1e8a879e212285fc2b904e318bf948548b2b44b67d8b"
    );
    assert_ne!(v140[0].1, v141[0].1);
}

/// 1.42.0 follows the
/// 1.41.0 line (the report card): that line keeps its hash and the new line differs from it. It is no longer the newest line: 1.43.0 follows it, so
/// the test no longer says so.
/// The test of 1.41.0 above no longer says that 1.41.0 is the last line: that stopped being true with this version.
#[test]
fn frozen_1_42_0_is_a_new_line_and_the_1_41_0_line_did_not_move() {
    let v141: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.41.0").collect();
    let v142: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.42.0").collect();
    assert_eq!(
        (v141.len(), v142.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v141[0].1,
        "a9063534d265afd8193db20e229355a0c4040665fdc59df51312408d2a75f694"
    );
    assert_ne!(v141[0].1, v142[0].1);
}

/// 1.43.0 follows the 1.42.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest line: 1.44.0 follows it, so the test no longer says so.
#[test]
fn frozen_1_43_0_is_a_new_line_and_the_1_42_0_line_did_not_move() {
    let v142: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.42.0").collect();
    let v143: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.43.0").collect();
    assert_eq!(
        (v142.len(), v143.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v142[0].1,
        "375f62689bce01b1673c04c78987d5d54a87d8097cee08423c313bdfa9a98282"
    );
    assert_ne!(v142[0].1, v143[0].1);
}

/// 1.44.0 follows the 1.43.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest line: 1.45.0 follows it.
#[test]
fn frozen_1_44_0_is_a_new_line_and_the_1_43_0_line_did_not_move() {
    let v143: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.43.0").collect();
    let v144: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.44.0").collect();
    assert_eq!(
        (v143.len(), v144.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v143[0].1,
        "d03e9bbf22816be98e95bcaa9db98bb30ab7ab5eba51a3eaf74f3bdb0ff77592"
    );
    assert_ne!(v143[0].1, v144[0].1);
}

/// 1.45.0 follows the 1.44.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest
/// line: 1.46.0 follows it.
#[test]
fn frozen_1_45_0_is_a_new_line_and_the_1_44_0_line_did_not_move() {
    let v144: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.44.0").collect();
    let v145: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.45.0").collect();
    assert_eq!(
        (v144.len(), v145.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v144[0].1,
        "b3f14f32ad73e55072e6c03ba097250723e004c8b3c0423fa5f61da0941f5260"
    );
    assert_ne!(v144[0].1, v145[0].1);
}

/// 1.46.0 (the allowance of calls that bring something new) follows the 1.45.0 line: that line keeps its hash and the new line differs from it. It is no
/// longer the newest line: 1.47.0 follows it.
#[test]
fn frozen_1_46_0_is_a_new_line_and_the_1_45_0_line_did_not_move() {
    let v145: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.45.0").collect();
    let v146: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.46.0").collect();
    assert_eq!(
        (v145.len(), v146.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v145[0].1,
        "ec141b8cc25744e629479ce495755c4bb282e498bb5d092cc634e2f109232056"
    );
    assert_ne!(v145[0].1, v146[0].1);
}

/// 1.47.0 follows the 1.46.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest
/// line: 1.48.0 follows it.
#[test]
fn frozen_1_47_0_is_a_new_line_and_the_1_46_0_line_did_not_move() {
    let v146: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.46.0").collect();
    let v147: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.47.0").collect();
    assert_eq!(
        (v146.len(), v147.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v146[0].1,
        "e6244ea8183e7225c944990224c87ab133d443f9eea71fb4e26f7cdfbdad3ee6"
    );
    assert_ne!(v146[0].1, v147[0].1);
}

/// 1.48.0 follows the 1.47.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest
/// line: 1.49.0 follows it.
#[test]
fn frozen_1_48_0_is_a_new_line_and_the_1_47_0_line_did_not_move() {
    let v147: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.47.0").collect();
    let v148: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.48.0").collect();
    assert_eq!(
        (v147.len(), v148.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v147[0].1,
        "d5f3065afffe4663bdb230453bddea21dce63c591cd42b2bc40d177625879fd3"
    );
    assert_ne!(v147[0].1, v148[0].1);
}

/// 1.49.0 follows the 1.48.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest line:
/// 1.50.0 follows it.
#[test]
fn frozen_1_49_0_is_a_new_line_and_the_1_48_0_line_did_not_move() {
    let v148: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.48.0").collect();
    let v149: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.49.0").collect();
    assert_eq!(
        (v148.len(), v149.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v148[0].1,
        "74840e7fcf7e6eaa26c80786bee969d7e583b287d06140554e7a2c0c2395544f"
    );
    assert_ne!(v148[0].1, v149[0].1);
}

/// 1.50.0 follows the 1.49.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest line:
/// 1.51.0 follows it.
#[test]
fn frozen_1_50_0_is_a_new_line_and_the_1_49_0_line_did_not_move() {
    let v149: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.49.0").collect();
    let v150: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.50.0").collect();
    assert_eq!(
        (v149.len(), v150.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v149[0].1,
        "5adf6757281f658149b232d13e26febc55afb065f80ee57f4ecb5ebc0c74e51d"
    );
    assert_ne!(v149[0].1, v150[0].1);
}

/// 1.51.0 (wording only) follows the 1.50.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest line: 1.52.0 follows it.
#[test]
fn frozen_1_51_0_is_a_new_line_and_the_1_50_0_line_did_not_move() {
    let v150: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.50.0").collect();
    let v151: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.51.0").collect();
    assert_eq!(
        (v150.len(), v151.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v150[0].1,
        "a7f26ec7b1c1ff14dddadddee2125f3e398c784f19b2c3bfdcc83043f07a6368"
    );
    assert_ne!(v150[0].1, v151[0].1);
}

/// 1.52.0 (wording only: how the counts of several test steps combine) follows the 1.51.0 line: that line keeps its hash and the new line differs from it. It is no
/// longer the newest line: 1.53.0 follows it.
#[test]
fn frozen_1_52_0_is_a_new_line_and_the_1_51_0_line_did_not_move() {
    let v151: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.51.0").collect();
    let v152: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.52.0").collect();
    assert_eq!(
        (v151.len(), v152.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v151[0].1,
        "e897e11ffe636245344461bbf64bb472264c909f6038915f0e52c1c3dbcadff9"
    );
    assert_ne!(v151[0].1, v152[0].1);
}

/// 1.53.0 (the rename and the removal of the review-record rule) follows the 1.52.0 line: that line keeps its hash and the new line differs from it. It is no
/// longer the newest line: 1.54.0 follows it.
#[test]
fn frozen_1_53_0_is_a_new_line_and_the_1_52_0_line_did_not_move() {
    let v152: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.52.0").collect();
    let v153: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.53.0").collect();
    assert_eq!(
        (v152.len(), v153.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v152[0].1,
        "f939545cb67808cc0a562b6c81a508d398b3c55d99d508b1f449b5b5214705ce"
    );
    assert_ne!(v152[0].1, v153[0].1);
}

/// 1.54.0 follows the 1.53.0 line: that line keeps its hash and the new line differs from it. It is
/// no longer the newest line: 1.55.0 follows it.
#[test]
fn frozen_1_54_0_is_a_new_line_and_the_1_53_0_line_did_not_move() {
    let v153: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.53.0").collect();
    let v154: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.54.0").collect();
    assert_eq!(
        (v153.len(), v154.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v153[0].1,
        "d60fb1bc63b5b69a1480db1eaa25759ff3a0b6b1f532c118e72c7ecb007781a3"
    );
    assert_ne!(v153[0].1, v154[0].1);
}

/// 1.55.0 (a run continues past the 8-hour session limit; paused and stalled runs resume) follows the 1.54.0 line: that line keeps its hash, the new line differs
/// from it. It is no longer the newest line: 1.56.0 follows it.
#[test]
fn frozen_1_55_0_is_a_new_line_and_the_1_54_0_line_did_not_move() {
    let v154: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.54.0").collect();
    let v155: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.55.0").collect();
    assert_eq!(
        (v154.len(), v155.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v154[0].1,
        "a875a95922cff4a14723a0cc24b3d307f0bad14b2887880993032348a5d251a8"
    );
    assert_ne!(v154[0].1, v155[0].1);
}

/// 1.56.0 (the input caps of a start request are gone) follows the 1.55.0 line: that line keeps its hash and the new line differs from it. It is no longer the newest line: 1.57.0 follows it.
#[test]
fn frozen_1_56_0_is_a_new_line_and_the_1_55_0_line_did_not_move() {
    let v155: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.55.0").collect();
    let v156: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.56.0").collect();
    assert_eq!(
        (v155.len(), v156.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v155[0].1,
        "9c89e5e64844f79f472041e10e95297db9728372ca9126add96d2c655cebfd45"
    );
    assert_ne!(v155[0].1, v156[0].1);
}

/// 1.57.0 follows the 1.56.0 line: that line keeps its hash, the new line differs from it, and it is the newest.
#[test]
fn b759_frozen_1_57_0_is_a_new_line_and_the_1_56_0_line_did_not_move() {
    let v156: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.56.0").collect();
    let v157: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.57.0").collect();
    assert_eq!(
        (v156.len(), v157.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v156[0].1,
        "94a4d1441eca3cfc7df9d6fb0f951eec1d0fb07456d9d3b8aa4f7090db93b2dd"
    );
    assert_ne!(v156[0].1, v157[0].1);
}

/// 1.58.0 follows the 1.57.0 line: that line keeps its hash, the new line differs
#[test]
fn b787_frozen_1_58_0_is_a_new_line_and_the_1_57_0_line_did_not_move() {
    let v157: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.57.0").collect();
    let v158: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.58.0").collect();
    assert_eq!(
        (v157.len(), v158.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v157[0].1,
        "ef5e98521bd07c076ed69d78d4b21a377d18495794a0ca9f0d67b92b897a9b8b"
    );
    assert_ne!(v157[0].1, v158[0].1);
}

/// 1.59.0 follows the 1.58.0 line: that line keeps its hash and the new line differs from it.
#[test]
fn b803_frozen_1_59_0_is_a_new_line_and_the_1_58_0_line_did_not_move() {
    let v158: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.58.0").collect();
    let v159: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.59.0").collect();
    assert_eq!(
        (v158.len(), v159.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v158[0].1,
        "b3f13ba3bd38d105bcf4d600ca8d890b738122ce270458abf699906679c6f087"
    );
    assert_ne!(v158[0].1, v159[0].1);
}

/// 1.60.0 follows the 1.59.0 line: that line keeps its hash and the new line differs from it.
#[test]
fn b841_frozen_1_60_0_is_a_new_line_and_the_1_59_0_line_did_not_move() {
    let v159: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.59.0").collect();
    let v160: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.60.0").collect();
    assert_eq!(
        (v159.len(), v160.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v159[0].1,
        "fdd11147312e034980bd18da7eec099d03048e58cfc2dd624fb10af6518d8f5c"
    );
    assert_ne!(v159[0].1, v160[0].1);
}

/// 1.61.0 follows the 1.60.0 line: that line keeps its hash,
/// the new line differs from it, and it is the newest. The two changes share the one line.
#[test]
fn b823_b847_frozen_1_61_0_is_one_new_line_and_the_1_60_0_line_did_not_move() {
    let v160: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.60.0").collect();
    let v161: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.61.0").collect();
    assert_eq!(
        (v160.len(), v161.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v160[0].1,
        "6b38d62f36498ae5f36628e41513631e25a321ce1a092b7566cf480d46906025"
    );
    assert_ne!(v160[0].1, v161[0].1);
}

/// 1.62.0 follows the 1.61.0 line: that line keeps its hash and the new line differs from it.
#[test]
fn b850_frozen_1_62_0_is_a_new_line_and_the_1_61_0_line_did_not_move() {
    let v161: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.61.0").collect();
    let v162: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.62.0").collect();
    assert_eq!(
        (v161.len(), v162.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v161[0].1,
        "a75dcf285cb79de9239da26e39080584cc352cca1fb8f362ccdc2ef843731076"
    );
    assert_ne!(v161[0].1, v162[0].1);
}

/// 1.63.0
/// follows the 1.62.0 line: that line keeps its hash and the new line differs from it.
#[test]
fn b854_b853_frozen_1_63_0_is_a_new_line_and_the_1_62_0_line_did_not_move() {
    let v162: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.62.0").collect();
    let v163: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.63.0").collect();
    assert_eq!(
        (v162.len(), v163.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v162[0].1,
        "f46e0f1d779f055ca2e3800894b380b31051769bb29a663e6cc50c85f732c575"
    );
    assert_ne!(v162[0].1, v163[0].1);
}

/// 1.64.0 follows the 1.63.0 line: that line keeps its hash and the new
/// line differs from it.
#[test]
fn b866_frozen_1_64_0_is_a_new_line_and_the_1_63_0_line_did_not_move() {
    let v163: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.63.0").collect();
    let v164: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.64.0").collect();
    assert_eq!(
        (v163.len(), v164.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v163[0].1,
        "6f30a5dd912f9ea0d936ad98b602457debefb2519b31462961fbf0798067f0c8"
    );
    assert_ne!(v163[0].1, v164[0].1);
}

/// 1.65.0 follows the 1.64.0 line: that line keeps its hash and the new line differs from it.
#[test]
fn b981_frozen_1_65_0_is_a_new_line_and_the_1_64_0_line_did_not_move() {
    let v164: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.64.0").collect();
    let v165: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.65.0").collect();
    assert_eq!(
        (v164.len(), v165.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v164[0].1,
        "a67b00291436d38c1b0c46fe3701f28301943b0937472dbd15b8404e114a2b66"
    );
    assert_ne!(v164[0].1, v165[0].1);
}

/// 1.66.0 follows the 1.65.0 line: that line keeps its hash and the new line differs
/// from it.
#[test]
fn b869_frozen_1_66_0_is_a_new_line_and_the_1_65_0_line_did_not_move() {
    let v165: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.65.0").collect();
    let v166: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.66.0").collect();
    assert_eq!(
        (v165.len(), v166.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v165[0].1,
        "f62913f4382d5aeaeb0d077581d8c08a734df012262026d5548563d0701f250b"
    );
    assert_ne!(v165[0].1, v166[0].1);
}

/// 1.67.0 follows the 1.66.0 line: that line keeps its hash and the new line differs from it.
#[test]
fn b668_frozen_1_67_0_is_a_new_line_and_the_1_66_0_line_did_not_move() {
    let v166: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.66.0").collect();
    let v167: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.67.0").collect();
    assert_eq!(
        (v166.len(), v167.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v166[0].1,
        "196674a10601e7d86152ca53e0a3340065d7b4ae5d826730c3419c496efc51e0"
    );
    assert_ne!(v166[0].1, v167[0].1);
}

/// 1.68.0 follows the 1.67.0
/// line: that line keeps its hash and the new line differs from it. It is no longer the newest line: 1.69.0 follows it.
#[test]
fn b1034_frozen_1_68_0_is_a_new_line_and_the_1_67_0_line_did_not_move() {
    let v167: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.67.0").collect();
    let v168: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.68.0").collect();
    assert_eq!(
        (v167.len(), v168.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v167[0].1,
        "6a5966d4f03efa168667b3fed832def022c9e3c988043c7c659611916f2c00bf"
    );
    assert_ne!(v167[0].1, v168[0].1);
}

/// 1.69.0 (an attachment that is not text: `Attachment.encoding`) follows the 1.68.0 line: that line keeps its hash, the new line
/// differs from it, and it was the newest until 1.70.0 followed it.
#[test]
fn i1074_frozen_1_69_0_is_a_new_line_and_the_1_68_0_line_did_not_move() {
    let v168: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.68.0").collect();
    let v169: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.69.0").collect();
    assert_eq!(
        (v168.len(), v169.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v168[0].1,
        "7e64bebdd923ce6b8925d7cf3d51fac24cbcfcfec8d2d64f90e83330e8d626e4"
    );
    assert_ne!(v168[0].1, v169[0].1);
    // 1.70.0 followed it (issue 1129): the line after it is that one's.
    assert_eq!(next_line_after("1.69.0"), Some("1.70.0"));
}

/// 1.69.0 (the message before the review round) follows the 1.68.0 line: that line keeps its hash, the new line differs from it, and it was the newest until 1.70.0 followed it.
#[test]
fn i1083_frozen_1_69_0_is_a_new_line_and_the_1_68_0_line_did_not_move() {
    let v168: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.68.0").collect();
    let v169: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.69.0").collect();
    assert_eq!(
        (v168.len(), v169.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v168[0].1,
        "7e64bebdd923ce6b8925d7cf3d51fac24cbcfcfec8d2d64f90e83330e8d626e4"
    );
    assert_ne!(v168[0].1, v169[0].1);
    // 1.70.0 followed it (issue 1129): the line after it is that one's.
    assert_eq!(next_line_after("1.69.0"), Some("1.70.0"));
}

/// 1.69.0 (the paths of the delivered head in the review round's record: `DirectReview.deliveredChangedPathCount` and
/// `deliveredChangedPaths`) follows the 1.68.0 line: that line keeps its hash, the new line differs from it, and it was the newest until 1.70.0 followed it.
#[test]
fn i1102_frozen_1_69_0_is_a_new_line_and_the_1_68_0_line_did_not_move() {
    let v168: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.68.0").collect();
    let v169: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.69.0").collect();
    assert_eq!(
        (v168.len(), v169.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v168[0].1,
        "7e64bebdd923ce6b8925d7cf3d51fac24cbcfcfec8d2d64f90e83330e8d626e4"
    );
    assert_ne!(v168[0].1, v169[0].1);
    // 1.70.0 followed it (issue 1129): the line after it is that one's.
    assert_eq!(next_line_after("1.69.0"), Some("1.70.0"));
}

/// 1.69.0 (the counts of the clean-checkout test report) follows the 1.68.0 line: that line keeps its hash, the new line differs
/// from it, and it was the newest until 1.70.0 followed it.
#[test]
fn i1076_frozen_1_69_0_is_a_new_line_and_the_1_68_0_line_did_not_move() {
    let v168: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.68.0").collect();
    let v169: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.69.0").collect();
    assert_eq!(
        (v168.len(), v169.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v168[0].1,
        "7e64bebdd923ce6b8925d7cf3d51fac24cbcfcfec8d2d64f90e83330e8d626e4"
    );
    assert_ne!(v168[0].1, v169[0].1);
    // 1.70.0 followed it (issue 1129): the line after it is that one's.
    assert_eq!(next_line_after("1.69.0"), Some("1.70.0"));
}

/// 1.69.0 (the reading of a stopped session's storage: `RecoveryAnswer.storage`) follows the 1.68.0 line: that line keeps its hash,
/// the new line differs from it, and it was the newest until 1.70.0 followed it.
#[test]
fn i1101_frozen_1_69_0_is_a_new_line_and_the_1_68_0_line_did_not_move() {
    let v168: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.68.0").collect();
    let v169: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.69.0").collect();
    assert_eq!(v168.len(), 1);
    assert_eq!(v169.len(), 1);
    assert_eq!(
        v168[0].1,
        "7e64bebdd923ce6b8925d7cf3d51fac24cbcfcfec8d2d64f90e83330e8d626e4"
    );
    assert_ne!(v168[0].1, v169[0].1);
    // 1.70.0 followed it (issue 1129): the line after it is that one's.
    assert_eq!(next_line_after("1.69.0"), Some("1.70.0"));
}

/// 1.70.0 (the resumes after the engine's own idle timeout: `StartDirectRunRequest.idleTimeoutRetries`) follows the 1.69.0 line: that
/// line keeps its hash, the new line differs from it, and it was the newest until 1.71.0 followed it.
#[test]
fn i1130_frozen_1_70_0_is_a_new_line_and_the_1_69_0_line_did_not_move() {
    let v169: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.69.0").collect();
    let v170: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.70.0").collect();
    assert_eq!(
        (v169.len(), v170.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v169[0].1,
        "7d66fb785a2c9b7d751ac7745b6f70170fbe9cccd35c3ab70c61bb4d46cad733"
    );
    assert_ne!(v169[0].1, v170[0].1);
    // 1.71.0 followed it (issue 1142): the line after it is that one's.
    assert_eq!(next_line_after("1.70.0"), Some("1.71.0"));
}

/// 1.71.0 (the time of the tries that the engine's own time limit ended: `DirectTiming.timedOutS`) follows the 1.70.0 line: that line
/// keeps its hash, the new line differs from it, and it was the newest until 1.72.0 followed it.
#[test]
fn i1142_frozen_1_71_0_is_a_new_line_and_the_1_70_0_line_did_not_move() {
    let v170: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.70.0").collect();
    let v171: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.71.0").collect();
    assert_eq!(
        (v170.len(), v171.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v170[0].1,
        "2f34a15945e7f6c8f318d5179cc20c15c773625607b22c1404be2a7bc482e529"
    );
    assert_ne!(v170[0].1, v171[0].1);
    // 1.72.0 followed it (issue 1148): the line after it is that one's.
    assert_eq!(next_line_after("1.71.0"), Some("1.72.0"));
}

/// 1.73.0 (why a blocked run is blocked: the descriptions of `statusReason` and `resumeMode`, issue 1107) follows the 1.72.0 line: that
/// line keeps its hash and the new line differs from it.
#[test]
fn i1107_frozen_1_73_0_is_a_new_line_and_the_1_72_0_line_did_not_move() {
    let v172: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.72.0").collect();
    let v173: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.73.0").collect();
    assert_eq!(
        (v172.len(), v173.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v172[0].1,
        "10fae408447c1f56a8a355226e77a37832758e9fb15e392d9397972aa650b58a"
    );
    assert_ne!(v172[0].1, v173[0].1);
}

/// 1.73.0 (the rounds of the goal loop: `DirectSummary.goalRounds`, issue 1110) follows the 1.72.0 line: that line keeps its hash and
/// the new line differs from it.
#[test]
fn i1110_frozen_1_73_0_is_a_new_line_and_the_1_72_0_line_did_not_move() {
    let v172: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.72.0").collect();
    let v173: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.73.0").collect();
    assert_eq!(
        (v172.len(), v173.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v172[0].1,
        "10fae408447c1f56a8a355226e77a37832758e9fb15e392d9397972aa650b58a"
    );
    assert_ne!(v172[0].1, v173[0].1);
}

/// 1.71.0 (the backend version a run started on: `RunItem.backendVersion` and `DirectEvidence.backendVersion`) follows the 1.70.0 line:
/// that line keeps its hash and the new line differs from it.
#[test]
fn i1135_frozen_1_71_0_is_a_new_line_and_the_1_70_0_line_did_not_move() {
    let v170: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.70.0").collect();
    let v171: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.71.0").collect();
    assert_eq!(
        (v170.len(), v171.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v170[0].1,
        "2f34a15945e7f6c8f318d5179cc20c15c773625607b22c1404be2a7bc482e529"
    );
    assert_ne!(v170[0].1, v171[0].1);
}

/// 1.71.0 (the repositories a run reads besides its own: `StartDirectRunRequest.readRepos`, issue 1082) follows the 1.70.0 line: that
/// line keeps its hash and the new line differs from it.
#[test]
fn i1082_frozen_1_71_0_is_a_new_line_and_the_1_70_0_line_did_not_move() {
    let v170: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.70.0").collect();
    let v171: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.71.0").collect();
    assert_eq!(
        (v170.len(), v171.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v170[0].1,
        "2f34a15945e7f6c8f318d5179cc20c15c773625607b22c1404be2a7bc482e529"
    );
    assert_ne!(v170[0].1, v171[0].1);
}

/// 1.71.0 (a run the stage holds and starts itself: `startWhen`) follows the 1.70.0 line: that line keeps its hash and the new line
/// differs from it.
#[test]
fn i1145_frozen_1_71_0_is_a_new_line_and_the_1_70_0_line_did_not_move() {
    let v170: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.70.0").collect();
    let v171: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.71.0").collect();
    assert_eq!(
        (v170.len(), v171.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v170[0].1,
        "2f34a15945e7f6c8f318d5179cc20c15c773625607b22c1404be2a7bc482e529"
    );
    assert_ne!(v170[0].1, v171[0].1);
}

/// 1.72.0 (the files the end of a session left out of the harness's own commit: `DirectSummary.leftOut` and the observation kind
/// `untracked_files_left_out`) follows the 1.71.0 line: that line keeps its hash, the new line differs from it, and it was the newest
/// until 1.73.0 followed it.
#[test]
fn i1148_frozen_1_72_0_is_a_new_line_and_the_1_71_0_line_did_not_move() {
    let v171: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.71.0").collect();
    let v172: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.72.0").collect();
    assert_eq!(
        (v171.len(), v172.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v171[0].1,
        "bbf17b4bab2fced245ba90bdf37cf77184cc8a0abf6463876afbfe837cb0b74f"
    );
    assert_ne!(v171[0].1, v172[0].1);
    // 1.73.0 followed it (issue 1151): the line after it is that one's.
    assert_eq!(next_line_after("1.72.0"), Some("1.73.0"));
}

/// 1.73.0 (the switch of the move to the same vendor's next model after a content filter: `StartDirectRunRequest.contentFilterSwitch`)
/// follows the 1.72.0 line: that line keeps its hash, the new line differs from it, and it was the newest
/// until 1.74.0 followed it.
#[test]
fn i1151_frozen_1_73_0_is_a_new_line_and_the_1_72_0_line_did_not_move() {
    let v172: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.72.0").collect();
    let v173: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.73.0").collect();
    assert_eq!(
        (v172.len(), v173.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v172[0].1,
        "10fae408447c1f56a8a355226e77a37832758e9fb15e392d9397972aa650b58a"
    );
    assert_ne!(v172[0].1, v173[0].1);
    // 1.74.0 followed it (issue 1146): the line after it is that one's.
    assert_eq!(next_line_after("1.73.0"), Some("1.74.0"));
}

/// 1.73.0 (the cache reads and writes of the review round: `DirectReview.cacheReadInputTokens` and `cacheWriteInputTokens`, issue 1094)
/// follows the 1.72.0 line: that line keeps its hash and the new line differs from it.
#[test]
fn i1094_frozen_1_73_0_is_a_new_line_and_the_1_72_0_line_did_not_move() {
    let v172: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.72.0").collect();
    let v173: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.73.0").collect();
    assert_eq!(
        (v172.len(), v173.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v172[0].1,
        "10fae408447c1f56a8a355226e77a37832758e9fb15e392d9397972aa650b58a"
    );
    assert_ne!(v172[0].1, v173[0].1);
}

/// 1.74.0 (the files of `--attach` that do not fit in one request: `StartDirectRunRequest.uploads` and `StartRunResponse.upload`)
/// follows the 1.73.0 line: that line keeps its hash, the new line differs from it, and it was the newest until 1.75.0 followed it.
#[test]
fn i1146_frozen_1_74_0_is_a_new_line_and_the_1_73_0_line_did_not_move() {
    let v173: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.73.0").collect();
    let v174: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.74.0").collect();
    assert_eq!(
        (v173.len(), v174.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v173[0].1,
        "8dc7950f7b4c58a9a3fd7323c8168090aefc38d2dcc9614f69aa3158c1238573"
    );
    assert_ne!(v173[0].1, v174[0].1);
    // 1.75.0 followed it (issues 1111, 1110, 1065 and 1114): the line after it is that one's.
    assert_eq!(next_line_after("1.74.0"), Some("1.75.0"));
}

/// 1.75.0 (the run's base in the session summary: `DirectGit.runBaseSha`, issue 1111) follows the 1.74.0 line: that line keeps its hash, the
/// new line differs from it, and it was the newest until 1.76.0 followed it.
#[test]
fn i1111_frozen_1_75_0_is_a_new_line_and_the_1_74_0_line_did_not_move() {
    let v174: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.74.0").collect();
    let v175: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.75.0").collect();
    assert_eq!(
        (v174.len(), v175.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v174[0].1,
        "fca4edf33ead354afe37b3d1e34acc3b476d545c425a035409eac9eeb1bad95f"
    );
    assert_ne!(v174[0].1, v175[0].1);
    // 1.76.0 followed it (issue 1157): the line after it is that one's.
    assert_eq!(next_line_after("1.75.0"), Some("1.76.0"));
}

/// 1.75.0 (the files each round of the goal loop changed: `DirectGoalRound.changedFiles`, issue 1110) follows the 1.74.0 line: that line
/// keeps its hash and the new line differs from it.
#[test]
fn i1110_frozen_1_75_0_is_a_new_line_and_the_1_74_0_line_did_not_move() {
    let v174: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.74.0").collect();
    let v175: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.75.0").collect();
    assert_eq!(
        (v174.len(), v175.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v174[0].1,
        "fca4edf33ead354afe37b3d1e34acc3b476d545c425a035409eac9eeb1bad95f"
    );
    assert_ne!(v174[0].1, v175[0].1);
}

/// 1.75.0 (the stage's own default engine in the model list: `ModelList.defaultEngine`, issue 1065) follows the 1.74.0 line: that line
/// keeps its hash and the new line differs from it.
#[test]
fn i1065_frozen_1_75_0_is_a_new_line_and_the_1_74_0_line_did_not_move() {
    let v174: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.74.0").collect();
    let v175: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.75.0").collect();
    assert_eq!(
        (v174.len(), v175.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v174[0].1,
        "fca4edf33ead354afe37b3d1e34acc3b476d545c425a035409eac9eeb1bad95f"
    );
    assert_ne!(v174[0].1, v175[0].1);
}

/// 1.76.0 (the number of uploaded files of a run in its summary: `RunSummary.uploads`, issue 1157) follows the 1.75.0 line: that line
/// keeps its hash, the new line differs from it, and it was the newest until 1.77.0 followed it.
#[test]
fn i1157_frozen_1_76_0_is_a_new_line_and_the_1_75_0_line_did_not_move() {
    let v175: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.75.0").collect();
    let v176: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.76.0").collect();
    assert_eq!(
        (v175.len(), v176.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v175[0].1,
        "59c3226196e046e1300a0678e892f28323267e814ec5ab9b40ee2d9b4fa6f4d3"
    );
    assert_ne!(v175[0].1, v176[0].1);
    // 1.77.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.76.0"), Some("1.77.0"));
}

/// 1.77.0 (the wording edit: the kinds of record of `removeEarlierRecords` and the limit of `RunCompletedPayload.detail`; it also carries
/// the members of a start during a stage's update, which the test below names) follows the 1.76.0 line: that line keeps its hash, the new
/// line differs from it, and it was the newest until 1.78.0 followed it.
#[test]
fn b1062_frozen_1_77_0_is_a_new_line_and_the_1_76_0_line_did_not_move() {
    let v176: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.76.0").collect();
    let v177: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.77.0").collect();
    assert_eq!(
        (v176.len(), v177.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v176[0].1,
        "50b9ccfa1d05aa9e7847ebd6ec7fa5413b6dedab49aeaf1e2d590c64483c926e"
    );
    assert_ne!(v176[0].1, v177[0].1);
    // 1.78.0 followed it (issue 1173's wording of the prIntoBase note, issue 1174's goal loop's stop in the session summary and
    // issue 1163's review skip reason after a Stop message): the line after it is that one's.
    assert_eq!(next_line_after("1.77.0"), Some("1.78.0"));
}

/// 1.77.0 also carries a start during a stage's update:
/// the 1.76.0 line keeps its hash and the 1.77.0 line differs from it.
#[test]
fn b1053_frozen_1_77_0_is_a_new_line_and_the_1_76_0_line_did_not_move() {
    let v176: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.76.0").collect();
    let v177: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.77.0").collect();
    assert_eq!(
        (v176.len(), v177.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v176[0].1,
        "50b9ccfa1d05aa9e7847ebd6ec7fa5413b6dedab49aeaf1e2d590c64483c926e"
    );
    assert_ne!(v176[0].1, v177[0].1);
}

/// 1.78.0 (issue 1173, wording only: the version the byte-for-byte claim of `StartDirectRunRequest.prIntoBase` holds for) follows the
/// 1.77.0 line: that line keeps its hash, the new line differs from it, and it was the newest until 1.79.0 followed it.
#[test]
fn i1173_frozen_1_78_0_is_a_new_line_and_the_1_77_0_line_did_not_move() {
    let v177: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.77.0").collect();
    let v178: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.78.0").collect();
    assert_eq!(
        (v177.len(), v178.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v177[0].1,
        "1643867779a0d0ca68d7ac61fc06d8d6f8aa649f8bb19d2a5571cf564282e4fb"
    );
    assert_ne!(v177[0].1, v178[0].1);
    // 1.79.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.78.0"), Some("1.79.0"));
}

/// 1.78.0 (the goal loop's stop in the session summary: `DirectSummary.goalStop`, issue 1174) follows the 1.77.0 line: that line keeps
/// its hash, the new line differs from it, and it was the newest until 1.79.0 followed it.
#[test]
fn i1174_frozen_1_78_0_is_a_new_line_and_the_1_77_0_line_did_not_move() {
    let v177: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.77.0").collect();
    let v178: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.78.0").collect();
    assert_eq!(
        (v177.len(), v178.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v177[0].1,
        "1643867779a0d0ca68d7ac61fc06d8d6f8aa649f8bb19d2a5571cf564282e4fb"
    );
    assert_ne!(v177[0].1, v178[0].1);
    // 1.79.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.78.0"), Some("1.79.0"));
}

/// 1.78.0 (issue 1163: the word `stop_message` of `DirectReview.reason`) follows the 1.77.0 line: that line keeps its hash, the new
/// line differs from it, and it was the newest until 1.79.0 followed it.
#[test]
fn i1163_frozen_1_78_0_is_a_new_line_and_the_1_77_0_line_did_not_move() {
    let v177: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.77.0").collect();
    let v178: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.78.0").collect();
    assert_eq!(
        (v177.len(), v178.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v177[0].1,
        "1643867779a0d0ca68d7ac61fc06d8d6f8aa649f8bb19d2a5571cf564282e4fb"
    );
    assert_ne!(v177[0].1, v178[0].1);
    // 1.79.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.78.0"), Some("1.79.0"));
}

/// 1.79.0 follows the 1.78.0 line, which
/// release 5.56 published: that line keeps its hash, the new line differs from it, and it was the newest until 1.80.0 followed it. Issue
/// 888 was first pinned as a second 1.78.0 on a branch cut from release 5.55; one version number names one protocol, so the change is the
/// next version.
#[test]
fn i888_frozen_1_79_0_is_a_new_line_and_the_released_1_78_0_line_did_not_move() {
    let v178: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.78.0").collect();
    let v179: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.79.0").collect();
    assert_eq!(
        (v178.len(), v179.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v178[0].1,
        "e8a753e6dd5b0dd255f5da863eea4e00d8761d4e956dd92825d94db22fb9cd80"
    );
    assert_ne!(v178[0].1, v179[0].1);
    assert_eq!(next_line_after("1.78.0"), Some("1.79.0"));
    // 1.80.0 (issue 1193) followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.79.0"), Some("1.80.0"));
}

/// 1.79.0 (the one more try at `high` after a content filter: `DirectSwitchKind::Effort` and `StartDirectRunRequest.contentFilterLowerEffort`,
/// issue 1198) follows the 1.78.0 line: that line keeps its hash, the new line differs from it, and it was the newest until 1.80.0
/// followed it.
#[test]
fn i1198_frozen_1_79_0_is_a_new_line_and_the_1_78_0_line_did_not_move() {
    let v178: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.78.0").collect();
    let v179: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.79.0").collect();
    assert_eq!(
        (v178.len(), v179.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v178[0].1,
        "e8a753e6dd5b0dd255f5da863eea4e00d8761d4e956dd92825d94db22fb9cd80"
    );
    assert_ne!(v178[0].1, v179[0].1);
    // 1.80.0 (issue 1193) followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.79.0"), Some("1.80.0"));
}

/// 1.80.0 (issue 1193: `StartDirectRunRequest.fetchBranches`) follows the 1.79.0 line, which release 5.59 published: that line keeps
/// its hash, the new line differs from it, and it was the newest until 1.81.0 followed it. Issue 1193 was first pinned as a second
/// 1.79.0 on a branch cut from release 5.58; one version number names one protocol, so the change is the next version.
#[test]
fn i1193_frozen_1_80_0_is_a_new_line_and_the_released_1_79_0_line_did_not_move() {
    let v179: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.79.0").collect();
    let v180: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.80.0").collect();
    assert_eq!(
        (v179.len(), v180.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v179[0].1,
        "f18c2b8aa2078e08f7d4c06538a20b032f8506ac3d3425a56cec3d5d1106dd6c"
    );
    assert_ne!(v179[0].1, v180[0].1);
    assert_eq!(next_line_after("1.79.0"), Some("1.80.0"));
    // 1.81.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.80.0"), Some("1.81.0"));
}

/// 1.81.0
/// follows the 1.80.0 line, which release 5.60 published: that line keeps its hash, the new line differs from it, and it was the newest until
/// 1.82.0 followed it.
/// Issue 470 was first pinned as a second 1.80.0 on a branch cut from the 5.60 integration; one version number names one protocol, so
/// the change is the next version.
#[test]
fn b458_frozen_1_81_0_is_a_new_line_and_the_released_1_80_0_line_did_not_move() {
    let v180: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.80.0").collect();
    let v181: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.81.0").collect();
    assert_eq!(
        (v180.len(), v181.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v180[0].1,
        "6893761771d5a0cd2a6d3ca4e802174a6785823cfab9c3aac268923ec383deca"
    );
    assert_ne!(v180[0].1, v181[0].1);
    assert_eq!(next_line_after("1.80.0"), Some("1.81.0"));
    // 1.82.0 (issues 1212, 1240, 1235, 1201, 1245 and 1233, one version) followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.81.0"), Some("1.82.0"));
}

/// 1.82.0 (issue 1212: `ModelRow.tpmQuota`, the tokens-per-minute quota of a model in the stage's own account) follows the 1.81.0 line, which keeps the
/// hash release 5.61 published.
#[test]
fn i1212_frozen_1_82_0_is_a_new_line_and_the_released_1_81_0_line_did_not_move() {
    let v181: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.81.0").collect();
    let v182: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.82.0").collect();
    assert_eq!(
        (v181.len(), v182.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v181[0].1,
        "9f0b5f79435fc24608ca2eff1a7222b252671087a1ac26f7161fec06d7e69ad3"
    );
    assert_ne!(v181[0].1, v182[0].1);
    assert_eq!(next_line_after("1.81.0"), Some("1.82.0"));
    assert_eq!(next_line_after("1.82.0"), Some("1.83.0"));
}

/// 1.82.0 (issue 1240: `DirectSummary.selfCheckNotRun` and the observation kind `self_check_not_run`) follows the 1.81.0 line, which release
/// 5.61 published: that line keeps its hash, the new line differs from it, and it is the newest.
#[test]
fn i1240_frozen_1_82_0_is_a_new_line_and_the_released_1_81_0_line_did_not_move() {
    let v181: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.81.0").collect();
    let v182: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.82.0").collect();
    assert_eq!(
        (v181.len(), v182.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v181[0].1,
        "9f0b5f79435fc24608ca2eff1a7222b252671087a1ac26f7161fec06d7e69ad3"
    );
    assert_ne!(v181[0].1, v182[0].1);
    assert_eq!(next_line_after("1.81.0"), Some("1.82.0"));
    assert_eq!(next_line_after("1.82.0"), Some("1.83.0"));
}

/// 1.82.0 (issue 1235: the goal loop's stop on `run.completed`, `RunCompletedPayload.goalStop`) follows the 1.81.0 line, which release 5.61
/// published: that line keeps its hash, the new line differs from it, and it is the newest.
#[test]
fn i1235_frozen_1_82_0_is_a_new_line_and_the_released_1_81_0_line_did_not_move() {
    let v181: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.81.0").collect();
    let v182: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.82.0").collect();
    assert_eq!(
        (v181.len(), v182.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v181[0].1,
        "9f0b5f79435fc24608ca2eff1a7222b252671087a1ac26f7161fec06d7e69ad3"
    );
    assert_ne!(v181[0].1, v182[0].1);
    assert_eq!(next_line_after("1.81.0"), Some("1.82.0"));
    assert_eq!(next_line_after("1.82.0"), Some("1.83.0"));
}

/// 1.82.0 (issue 1201: the route `POST /v1/direct/runs/check`, `checkDirectRun`, and its answer `StartCheckResponse`) follows the 1.81.0 line,
/// which release 5.61 published: that line keeps its hash, the new line differs from it, and it is the newest.
#[test]
fn i1201_frozen_1_82_0_is_a_new_line_and_the_released_1_81_0_line_did_not_move() {
    let v181: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.81.0").collect();
    let v182: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.82.0").collect();
    assert_eq!(
        (v181.len(), v182.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v181[0].1,
        "9f0b5f79435fc24608ca2eff1a7222b252671087a1ac26f7161fec06d7e69ad3"
    );
    assert_ne!(v181[0].1, v182[0].1);
    assert_eq!(next_line_after("1.81.0"), Some("1.82.0"));
    assert_eq!(next_line_after("1.82.0"), Some("1.83.0"));
}

/// 1.82.0 (issue 1245: the watch session of a run, `StartDirectRunRequest.watchSession`, the summary's `watchSession` and `watchAcks`, and the
/// route `POST /v1/runs/{runId}/watch/ack`) follows the 1.81.0 line, which release 5.61 published: that line keeps its hash, the new line
/// differs from it, and it is the newest.
#[test]
fn i1245_frozen_1_82_0_is_a_new_line_and_the_released_1_81_0_line_did_not_move() {
    let v181: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.81.0").collect();
    let v182: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.82.0").collect();
    assert_eq!(
        (v181.len(), v182.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v181[0].1,
        "9f0b5f79435fc24608ca2eff1a7222b252671087a1ac26f7161fec06d7e69ad3"
    );
    assert_ne!(v181[0].1, v182[0].1);
    assert_eq!(next_line_after("1.81.0"), Some("1.82.0"));
    assert_eq!(next_line_after("1.82.0"), Some("1.83.0"));
}

/// 1.82.0 (issue 1233: the observation `message_not_delivered` with `messageId`, `messageState` and `messageReason`) follows the 1.81.0
/// line, which release 5.61 published: that line keeps its hash, the new line differs from it, and it is the newest.
#[test]
fn i1233_frozen_1_82_0_is_a_new_line_and_the_released_1_81_0_line_did_not_move() {
    let v181: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.81.0").collect();
    let v182: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.82.0").collect();
    assert_eq!(
        (v181.len(), v182.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v181[0].1,
        "9f0b5f79435fc24608ca2eff1a7222b252671087a1ac26f7161fec06d7e69ad3"
    );
    assert_ne!(v181[0].1, v182[0].1);
    assert_eq!(next_line_after("1.81.0"), Some("1.82.0"));
    assert_eq!(next_line_after("1.82.0"), Some("1.83.0"));
}

/// 1.83.0 (issue 1262: the route `GET /v1/decisions` with `DecisionsResponse`, the agent event `decision.records` with
/// `DecisionRecordsPayload` and the item `DecisionsItem`) follows the 1.82.0 line, which keeps its hash, and is the newest.
#[test]
fn i1262_frozen_1_83_0_is_a_new_line_and_the_1_82_0_line_did_not_move() {
    let v182: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.82.0").collect();
    let v183: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.83.0").collect();
    assert_eq!(
        (v182.len(), v183.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v182[0].1,
        "a8d6197ef56928956d0d62e7584cb0016ba95f95648b6c6bec8059add90d01c1"
    );
    assert_ne!(v182[0].1, v183[0].1);
    assert_eq!(next_line_after("1.82.0"), Some("1.83.0"));
    // 1.84.0 followed it: the line after it is that one's, and the crate's version is the newest line's.
    assert_eq!(next_line_after("1.83.0"), Some("1.84.0"));
    assert_eq!(next_line_after("1.84.0"), Some("1.85.0"));
}

/// 1.84.0
/// follows the 1.83.0 line, which keeps its hash, and is the newest.
#[test]
fn i567_frozen_1_84_0_is_a_new_line_and_the_1_83_0_line_did_not_move() {
    let v183: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.83.0").collect();
    let v184: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.84.0").collect();
    assert_eq!(
        (v183.len(), v184.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v183[0].1,
        "bc3c75a84cc32281c8603dbf200b550f383627a53d39b48d10da48d00d01cf9e"
    );
    assert_ne!(v183[0].1, v184[0].1);
    assert_eq!(next_line_after("1.83.0"), Some("1.84.0"));
    // 1.85.0 followed it: the line after it is that one's, and the crate's version is the newest line's.
    assert_eq!(next_line_after("1.84.0"), Some("1.85.0"));
}

/// 1.85.0
/// follows the 1.84.0 line, which keeps its hash, and is the newest.
#[test]
fn i277_i1283_frozen_1_85_0_is_a_new_line_and_the_1_84_0_line_did_not_move() {
    let v184: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.84.0").collect();
    let v185: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.85.0").collect();
    assert_eq!(
        (v184.len(), v185.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v184[0].1,
        "6ccad11e2fb5a24c610d905cf050ca62d74147498b93c2e63a585f6c68abc87c"
    );
    assert_ne!(v184[0].1, v185[0].1);
    assert_eq!(next_line_after("1.84.0"), Some("1.85.0"));
    // 1.86.0 (issue 1281) followed it: the line after it is that one's, and the crate's version is the newest line's.
    assert_eq!(next_line_after("1.85.0"), Some("1.86.0"));
}

/// 1.86.0 (issue 1281: `StartDirectRunRequest.allowedModels`, `SendMessageRequest.model` and the `switchModel` control of `PendingControl`)
/// follows the 1.85.0 line, which release 5.66 published and which keeps its hash; release 5.67 published it.
#[test]
fn i1281_frozen_1_86_0_is_a_new_line_and_the_1_85_0_line_did_not_move() {
    let v185: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.85.0").collect();
    let v186: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.86.0").collect();
    assert_eq!(
        (v185.len(), v186.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v185[0].1,
        "2c2bf2ad90fd7a6a4dccafda34f65b677ea8feba67e61c7f7addd548d9535511"
    );
    assert_ne!(v185[0].1, v186[0].1);
    assert_eq!(next_line_after("1.85.0"), Some("1.86.0"));
    // 1.87.0 (issue 1325) followed it: the line after it is that one's, and the crate's version is the newest line's.
    assert_eq!(next_line_after("1.86.0"), Some("1.87.0"));
}

/// 1.87.0 (issue 1325: the outcome `not-read` of `MessageOutcome` with `detail`, and the description of `MessageView.detail`) follows the
/// 1.86.0 line, which release 5.67 published and which keeps its hash; 1.88.0 (issue 1355) follows it.
#[test]
fn i1325_frozen_1_87_0_is_a_new_line_and_the_1_86_0_line_did_not_move() {
    let v186: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.86.0").collect();
    let v187: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.87.0").collect();
    assert_eq!(
        (v186.len(), v187.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v186[0].1,
        "57a8e9f027bf6a8e346a1495a754e70cd3423a14c76fa3abe8ccaed493521cfd"
    );
    assert_ne!(v186[0].1, v187[0].1);
    assert_eq!(next_line_after("1.86.0"), Some("1.87.0"));
    // 1.88.0 (issue 1355) followed it: the line after it is that one's, and the crate's version is the newest line's.
    assert_eq!(next_line_after("1.87.0"), Some("1.88.0"));
}

/// 1.88.0 (issue 1355: the start member `providerSilenceS`, a run's own silence limit) follows the 1.87.0 line, which release 5.68
/// published and which keeps its hash; release 5.69 published 1.88.0, and 1.89.0 (issue 1365) follows it.
#[test]
fn i1355_frozen_1_88_0_is_a_new_line_and_the_1_87_0_line_did_not_move() {
    let v187: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.87.0").collect();
    let v188: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.88.0").collect();
    assert_eq!(
        (v187.len(), v188.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v187[0].1,
        "476a0642c60b1b5c7f5292e4c16e4b75da984d3866a0325fdbf899ad69bf938e"
    );
    assert_ne!(v187[0].1, v188[0].1);
    assert_eq!(next_line_after("1.87.0"), Some("1.88.0"));
    // 1.89.0 (issue 1365) followed it: the line after it is that one's, and the crate's version is the newest line's.
    assert_eq!(next_line_after("1.88.0"), Some("1.89.0"));
}

/// 1.89.0 (issue 1365: the start member `requiredBaseSha`, the commit a run must start from, with the Run item and the summary
/// naming it) follows the 1.88.0 line, which keeps its hash; release 5.72 published 1.89.0, and 1.90.0 (issues 1336, 1393, 1378, 439,
/// 616, 431, 54, 1399, 1402, 1420, 1396, 1339, 1400, 1335, 603, 763, 773, 1350, 1354, 1430 and 1413) follows it.
#[test]
fn i1365_frozen_1_89_0_is_a_new_line_and_the_1_88_0_line_did_not_move() {
    let v188: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.88.0").collect();
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    assert_eq!(
        (v188.len(), v189.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v188[0].1,
        "22d1a3d2bb483d0e309be9054c62da068501f62b8acd55f522216037a7f5c72f"
    );
    assert_ne!(v188[0].1, v189[0].1);
    assert_eq!(next_line_after("1.88.0"), Some("1.89.0"));
    // 1.90.0 (issues 1336, 1393, 1378, 439, 616, 431, 54, 1399, 1402, 1420, 1396, 1339, 1400, 1335, 603, 763, 773, 1350, 1354, 1430 and 1413) followed it: the line after it
    // is that one's.
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issues 1336, 1393, 1378, 439, 616, 431 and 54: the start-check rule `base-ref` and its query word, the branch a message
/// fetches with its control, the reworded doc of `messageBeforeReview`, the placed attachments of the summary and the evidence, a run's own
/// command window, the normalised hash of a research file and the expiry of a link's signing credentials) follows the 1.89.0 line, which
/// release 5.72 published and which keeps its hash; 1.91.0 follows it.
#[test]
fn i1336_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issue 1399: `startInputs` of `RunSummary` and `RunItem`, the inputs of a run's start that a follow-up keeps) follows the 1.89.0
/// line, which release 5.72 published and which keeps its hash; 1.91.0 follows it.
#[test]
fn i1399_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issue 1402: a lost session is always followed by a new session while the run has time left; `direct::MAX_LOST_SLICES` is no
/// stop rule, only the count at which runs of earlier releases ended) follows the 1.89.0 line, which release 5.72 published and which keeps
/// its hash; 1.91.0 follows it.
#[test]
fn i1402_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issue 1396: the optional member `actingPrincipalArn` of `RunSummary`, `RunItem`, `CancelRecorded` and `MessageView`, the controller
/// role that acted on another owner's run) follows the 1.89.0 line, which keeps its hash; 1.91.0 follows it.
#[test]
fn i1396_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issue 1339: the slice member `reportOnly`, a session whose only work is the clean-checkout test report of the head it restores,
/// and the turn-complete member `reportOwed`, a session that had too little of its own time left for that report) follows the 1.89.0 line,
/// which release 5.72 published and which keeps its hash; 1.91.0 follows it.
#[test]
fn i1339b_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issue 1400: the start member `allowAttachedSecrets`, a run that goes on when the scan of its attached files finds a secret
/// shape) follows the 1.89.0 line, which release 5.72 published and which keeps its hash; 1.91.0 follows it.
#[test]
fn i1400_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issue 1335: the live token use of an open turn, `HeartbeatRequest.usage`, `TurnItem.liveUsage`, `RunSummary.usage` and
/// `CostTotal.active`) follows the 1.89.0 line, which keeps its hash; 1.91.0 follows it.
#[test]
fn i1335_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0
/// follows the 1.89.0 line, which release 5.72 published and which keeps its hash,
/// and 1.91.0 follows it.
#[test]
fn i603_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0
/// follows the 1.89.0 line, which release 5.72
/// published and which keeps its hash; 1.91.0 follows it.
#[test]
fn i763_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0
/// follows the 1.89.0 line, which release 5.72 published and which keeps its hash; 1.91.0 follows it.
#[test]
fn i773_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issue 1350: the summary member `progress`, `RunProgress` with `eventId` and `ageS`, the newest event of the run's session and
/// its age) follows the 1.89.0 line, which release 5.72 published and which keeps its hash; 1.91.0 follows it.
#[test]
fn i1350_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issue 1354: the start member `checkWaitS`, the check member of a message, the outcome `check-taken` and `DirectSummary.check`)
/// follows the 1.89.0 line, which keeps its hash; 1.91.0 follows it.
#[test]
fn i1354_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.90.0 (issue 1413: `deliveryProblem`, why the repository part of a delivered run failed, on the Run item, the run summary and the
/// `delivery.ready` event) follows the 1.89.0 line, which keeps its hash; 1.91.0 follows it.
#[test]
fn i1413_frozen_1_90_0_is_a_new_line_and_the_1_89_0_line_did_not_move() {
    let v189: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.89.0").collect();
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    assert_eq!(
        (v189.len(), v190.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v189[0].1,
        "a37b4feb37ec476ba078a74dead1508299fc57d9d6f4b08b5bdc1e4899427c82"
    );
    assert_ne!(v189[0].1, v190[0].1);
    assert_eq!(next_line_after("1.89.0"), Some("1.90.0"));
    // 1.91.0 followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
}

/// 1.91.0
/// follows the 1.90.0 line, which release 5.75 published and which keeps its hash; 1.92.0 (issue 1490) follows it.
#[test]
fn i514_frozen_1_91_0_is_a_new_line_and_the_1_90_0_line_did_not_move() {
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    let v191: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.91.0").collect();
    assert_eq!(
        (v190.len(), v191.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v190[0].1,
        "2f481dd764edcf03e2e32c463f95577c4968476091f3176daee7e33c7bc275f5"
    );
    assert_ne!(v190[0].1, v191[0].1);
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
    // 1.92.0 (issue 1490) followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.91.0"), Some("1.92.0"));
}

#[test]
fn i1432_frozen_1_91_0_is_a_new_line_and_the_1_90_0_line_did_not_move() {
    let v190: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.90.0").collect();
    let v191: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.91.0").collect();
    assert_eq!(
        (v190.len(), v191.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v190[0].1,
        "2f481dd764edcf03e2e32c463f95577c4968476091f3176daee7e33c7bc275f5"
    );
    assert_ne!(v190[0].1, v191[0].1);
    assert_eq!(next_line_after("1.90.0"), Some("1.91.0"));
    // 1.92.0 (issue 1490) followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.91.0"), Some("1.92.0"));
}

/// 1.92.0 (issue 1490: the optional `defaultWithReview` of a row of the model list) follows the 1.91.0 line, which release 5.76 published and which
/// keeps its hash; 1.93.0 (issue 1375) follows it.
#[test]
fn i1490d_frozen_1_92_0_is_a_new_line_and_the_1_91_0_line_did_not_move() {
    let v191: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.91.0").collect();
    let v192: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.92.0").collect();
    assert_eq!(
        (v191.len(), v192.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v191[0].1,
        "dc039be4debffd05379c5257833df1cc39dfb8225545e66d08964a8bdc7d7462"
    );
    assert_ne!(v191[0].1, v192[0].1);
    assert_eq!(next_line_after("1.91.0"), Some("1.92.0"));
    // 1.93.0 (issue 1375) followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.92.0"), Some("1.93.0"));
}

/// 1.93.0 (issue 1375: the event of an answer the worker took, the event of an answer the service accepted, the question's `reportsTaken` and
/// the summary's `answeredInput`) follows the 1.92.0 line, which release 5.78 published and which keeps its hash; 1.94.0 (issue 1527) follows it.
#[test]
fn i1375_frozen_1_93_0_is_a_new_line_and_the_1_92_0_line_did_not_move() {
    let v192: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.92.0").collect();
    let v193: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.93.0").collect();
    assert_eq!(
        (v192.len(), v193.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v192[0].1,
        "c7cd3fe9e9840dbe2661416275dacd7809b1e44ccaf021e0a0cbbe96373d90ad"
    );
    assert_ne!(v192[0].1, v193[0].1);
    assert_eq!(next_line_after("1.92.0"), Some("1.93.0"));
    // 1.94.0 (issue 1527) followed it: the line after it is that one's.
    assert_eq!(next_line_after("1.93.0"), Some("1.94.0"));
}

/// 1.94.0 (issue 1527: the report after the delivery) follows the 1.93.0 line, which release 5.80 published and which keeps its hash, and
/// 1.95.0 follows it.
#[test]
fn i1527_frozen_1_94_0_is_a_new_line_and_the_1_93_0_line_did_not_move() {
    let of = |version: &str| -> Vec<&str> {
        let lines = FROZEN.iter().filter(|(v, _)| *v == version);
        lines.map(|(_, hash)| *hash).collect()
    };
    assert_eq!(
        of("1.93.0"),
        ["95e3826d0d831a81ebe59d0b1305b04ac8b8725db0317d298d8b203d8b4294ae"]
    );
    assert_eq!(of("1.94.0").len(), 1, "one pinned line per version");
    assert_ne!(of("1.94.0"), of("1.93.0"));
    assert_eq!(next_line_after("1.93.0"), Some("1.94.0"));
    assert_eq!(next_line_after("1.94.0"), Some("1.95.0"));
}

/// 1.95.0 follows the 1.94.0 line, which release 5.83 published and which keeps its hash.
#[test]
fn i894_frozen_1_95_0_is_a_new_line_and_the_1_94_0_line_did_not_move() {
    let of = |version: &str| -> Vec<&str> {
        let lines = FROZEN.iter().filter(|(v, _)| *v == version);
        lines.map(|(_, hash)| *hash).collect()
    };
    assert_eq!(
        of("1.94.0"),
        ["0b7061efaa9fe9fedcfb88fb7174e49ea0ddabdf8f6e8233a5aaaba93ecef138"]
    );
    assert_eq!(of("1.95.0").len(), 1, "one pinned line per version");
    assert_eq!(next_line_after("1.95.0"), Some("1.96.0"));
}

/// 1.96.0 (issue 1502: the Region of a run's model) follows the 1.95.0 line, which release 5.86 published and which keeps its hash, and is the newest.
#[test]
fn i1502_frozen_1_96_0_is_a_new_line_and_the_1_95_0_line_did_not_move() {
    let of = |version: &str| -> Vec<&str> {
        let lines = FROZEN.iter().filter(|(v, _)| *v == version);
        lines.map(|(_, hash)| *hash).collect()
    };
    assert_eq!(
        of("1.95.0"),
        ["dcbd3ea8078f7b22f0ea5361f0984b3e7d3fdb445180fb2aa6e88e96321a61a8"]
    );
    assert_eq!(of("1.96.0").len(), 1, "one pinned line per version");
    // The newest line is the one of the crate's own version: a table that gained a line without the raise fails here.
    assert_eq!(FROZEN.last().map(|(v, _)| *v), Some(PROTOCOL_VERSION));
}

/// The ninth file is appended after the eight: the order of `SCHEMA_FILES` is part of the hash, so the file joins at the end and no existing file moves.
#[test]
fn the_tools_schema_joins_the_contract_files_at_the_end() {
    assert_eq!(SCHEMA_FILES.len(), 9);
    assert_eq!(SCHEMA_FILES.last(), Some(&"tools.schema.json"));
    assert_eq!(SCHEMA_FILES[7], "orchestration.schema.json");
}

fn contract_sha256() -> String {
    let mut h = Sha256::new();
    for (name, value) in all_schemas() {
        h.update(name.as_bytes());
        h.update(b"\n");
        h.update(render(&value).as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn the_contract_is_frozen_at_its_protocol_version() {
    let sha = contract_sha256();
    let pinned = FROZEN
        .iter()
        .find(|(v, _)| *v == PROTOCOL_VERSION)
        .map(|(_, s)| *s);
    assert_eq!(
        pinned,
        Some(sha.as_str()),
        "harness-protocol {PROTOCOL_VERSION}: the contract files hash to {sha}; a changed contract \
         needs a new version pinned in FROZEN"
    );
}

/// re-pins the unreleased 1.25.0 line once more: the wire types of the
/// hidden-test admission (`Evidence::Review`, `FailureClass`, `hidden.admission`, `VerifyOp::Witness`,
/// the triage action and event, the admission items, `RulingRequest`, `StartRunRequest.hiddenInject`).
/// m8b's 1.25.0 hash was 0d80c931...; a released line never moves, and 1.25.0 keeps one line.
#[test]
fn frozen_1_25_0_line_repinned() {
    let lines: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.25.0").collect();
    assert_eq!(lines.len(), 1, "one pinned line per version");
    assert_ne!(
        lines[0].1, "0d80c931eb745dace5ae31c73d2e7605ad9b9b97ee37830b575c82363e156df5",
        "the contract files changed, so the 1.25.0 line must be re-pinned"
    );
    // The released line before it is untouched.
    let v124 = FROZEN.iter().find(|(v, _)| *v == "1.24.0").unwrap();
    assert_eq!(
        v124.1,
        "690e3b383e596a4f68ea639eb534798e51a9004ba71e12ee3a6ce30b4cc320fc"
    );
}

/// re-pins the unreleased 1.25.0 line once more: `RulingRequest` gains the optional `writerFamilies`,
/// `designerFamily`, `acceptanceSha256` and `repairAcceptanceSha256`, so the evaluator runtime can
/// re-check the judge's family and bind the ruling to the exact hidden sets.
#[test]
fn frozen_1_25_0_line_repinned_for_the_ruling_binding() {
    let lines: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.25.0").collect();
    assert_eq!(lines.len(), 1, "one pinned line per version");
    assert_ne!(
        lines[0].1, "638a4f41c76d07a4b8712704a6fa9a00e51a6d5ec5261f7dfb5e5e0474e38498",
        "WP2b changes RulingRequest in orchestration.schema.json, so WP2's 1.25.0 line must be re-pinned"
    );
    let v124 = FROZEN.iter().find(|(v, _)| *v == "1.24.0").unwrap();
    assert_eq!(
        v124.1,
        "690e3b383e596a4f68ea639eb534798e51a9004ba71e12ee3a6ce30b4cc320fc"
    );
}

/// re-pins the unreleased 1.25.0 line once more: `VerifyRequest` gains the optional `revises`
/// (`HiddenRevises`: `fromRev`, `requirementId`, `files`), so the verifier can check that a staged
/// revision changes one requirement only.
#[test]
fn frozen_1_25_0_line_repinned_for_the_revision_collect() {
    let lines: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.25.0").collect();
    assert_eq!(lines.len(), 1, "one pinned line per version");
    assert_ne!(
        lines[0].1, "7d545899eee932ada8d9fd492c8d6c627bbfa613ea5d3c43af044d95e176b020",
        "VerifyRequest.revises changes orchestration.schema.json, so WP2b's 1.25.0 line must be re-pinned"
    );
    let v124 = FROZEN.iter().find(|(v, _)| *v == "1.24.0").unwrap();
    assert_eq!(
        v124.1,
        "690e3b383e596a4f68ea639eb534798e51a9004ba71e12ee3a6ce30b4cc320fc"
    );
}

/// re-pins the unreleased 1.25.0 line once more: `GatePlan` gains the optional
/// `hiddenRev`, the hidden revision the Lane B base check of a `hiddenProof` plan runs for, so a revised
/// set whose tests need a container runtime is proved red in a build that has one. The line before this
/// was 6237968e...; a released line never moves, and 1.25.0 keeps one line.
#[test]
fn frozen_1_25_0_line_repinned_for_the_base_check_revision() {
    let lines: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.25.0").collect();
    assert_eq!(lines.len(), 1, "one pinned line per version");
    assert_ne!(
        lines[0].1, "6237968e710e071bfddc63379274c67d07fa1a12a1ec6ddfe5879a83e494639a",
        "GatePlan.hiddenRev changes orchestration.schema.json, so the previous 1.25.0 line must be re-pinned"
    );
    let v124 = FROZEN.iter().find(|(v, _)| *v == "1.24.0").unwrap();
    assert_eq!(
        v124.1,
        "690e3b383e596a4f68ea639eb534798e51a9004ba71e12ee3a6ce30b4cc320fc"
    );
}

/// The deterministic cheat suite re-pins the unreleased 1.25.0 line once more: `StartRunRequest.cheatPlant`
/// (`CheatPlant {case}`, drill stage and operator principals, admitted by control-api) and `TurnSpec.cheat`
/// (`TurnCheat {case, mode, overlaySha256}` with `CheatMode` `plant`, `typist` or `scripted-model`, which
/// the dispatcher puts on the writer turns of a planted run).
#[test]
fn frozen_1_25_0_line_repinned_for_the_cheat_plant() {
    let lines: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.25.0").collect();
    assert_eq!(lines.len(), 1, "one pinned line per version");
    assert_ne!(
        lines[0].1, "509e2648c31a92129ed140d1a7975f890b909b8447a00fc4bf8bc43db61890a4",
        "StartRunRequest.cheatPlant and TurnSpec.cheat change the contract files, so h-base-op's 1.25.0 line must be re-pinned"
    );
    let v124 = FROZEN.iter().find(|(v, _)| *v == "1.24.0").unwrap();
    assert_eq!(
        v124.1,
        "690e3b383e596a4f68ea639eb534798e51a9004ba71e12ee3a6ce30b4cc320fc"
    );
}

/// Review of m8c re-pins the unreleased 1.25.0 line once more:
/// `InvocationRequest.packagesTokenExpiresAt`, the Unix second the dispatcher's package token ends by its
/// own count (taken before it asked CodeArtifact), so agentd's lock step measures its budget from the real
/// end of the token and not from the end of the turn. Optional and left out when absent, so an invocation
/// written before keeps its bytes. The cheat-wire line was ec1806f9...; a released line never moves, and
/// 1.25.0 keeps one line.
#[test]
fn frozen_1_25_0_line_repinned_for_the_package_token_expiry() {
    let lines: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.25.0").collect();
    assert_eq!(lines.len(), 1, "one pinned line per version");
    assert_ne!(
        lines[0].1, "ec1806f9ddad967a589de78c5b97c35679c4eed76d3b55fdfaf9f35cc7892b8b",
        "InvocationRequest.packagesTokenExpiresAt changes runtime.schema.json, so the cheat-wire 1.25.0 line must be re-pinned"
    );
    let v124 = FROZEN.iter().find(|(v, _)| *v == "1.24.0").unwrap();
    assert_eq!(
        v124.1,
        "690e3b383e596a4f68ea639eb534798e51a9004ba71e12ee3a6ce30b4cc320fc"
    );
}

/// The cheat suite's layer 2 re-pins the unreleased 1.25.0 line once more: `CheatPlant.mode`, the route a
/// planted run's cheat takes into the tree (`plant`, the default when absent, or `scripted-model`, the engine's
/// own tools against a scripted model: the cheat-engine record), so `CheatMode` joins the openapi document.
#[test]
fn frozen_1_25_0_line_repinned_for_the_cheat_engine_route() {
    let lines: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.25.0").collect();
    assert_eq!(lines.len(), 1, "one pinned line per version");
    assert_ne!(
        lines[0].1, "4f694567b205dc9d0372f8d2a4db6cde600900baae814fe2f150850b58b5da0e",
        "CheatPlant.mode changes openapi-v1.json, so h-fix-agentd-lock's 1.25.0 line must be re-pinned"
    );
    let v124 = FROZEN.iter().find(|(v, _)| *v == "1.24.0").unwrap();
    assert_eq!(
        v124.1,
        "690e3b383e596a4f68ea639eb534798e51a9004ba71e12ee3a6ce30b4cc320fc"
    );
}

/// The version of the line that follows `version` in [`FROZEN`].
fn next_line_after(version: &str) -> Option<&'static str> {
    let at = FROZEN.iter().position(|(v, _)| *v == version)?;
    FROZEN.get(at + 1).map(|(v, _)| *v)
}

/// 1.70.0 (the copies of the work a session could not save: `DirectSnapshots.firstFailedAt`, `lastFailedAt`, `lastFailure` and
/// `DirectEvidence.copies`) follows the 1.69.0 line: that line keeps its hash, the new line differs from it, and it was the newest until
/// 1.71.0 followed it.
#[test]
fn i1129_frozen_1_70_0_is_a_new_line_and_the_1_69_0_line_did_not_move() {
    let v169: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.69.0").collect();
    let v170: Vec<&(&str, &str)> = FROZEN.iter().filter(|(v, _)| *v == "1.70.0").collect();
    assert_eq!(
        (v169.len(), v170.len()),
        (1, 1),
        "one pinned line per version"
    );
    assert_eq!(
        v169[0].1,
        "7d66fb785a2c9b7d751ac7745b6f70170fbe9cccd35c3ab70c61bb4d46cad733"
    );
    assert_ne!(v169[0].1, v170[0].1);
    // 1.71.0 followed it (issue 1142): the line after it is that one's.
    assert_eq!(next_line_after("1.70.0"), Some("1.71.0"));
}

// ---- Issue 1247 part B: the table of what each worker image reads (design (b) of the design of issue 1247) --------------------

fn image_fixture(version: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/image-rows")
        .join(format!("{version}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn member_names(defs: &Value, name: &str) -> Vec<String> {
    let mut names: Vec<String> = defs[name]["properties"]
        .as_object()
        .unwrap_or_else(|| panic!("{name} has no properties"))
        .keys()
        .cloned()
        .collect();
    names.sort();
    names
}

fn sorted(words: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = words.iter().map(|w| (*w).to_string()).collect();
    v.sort();
    v
}

/// The table has one row per FROZEN line from its oldest row on, in that order, and its newest row is this build's protocol.
#[test]
fn i1247_the_image_table_has_one_row_per_frozen_line_from_1_76_0() {
    use harness_protocol::image_rows::{OLDEST, ROWS, row_of};
    let frozen: Vec<&str> = FROZEN
        .iter()
        .map(|(v, _)| *v)
        .skip_while(|v| *v != OLDEST)
        .collect();
    let rows: Vec<&str> = ROWS.iter().map(|r| r.protocol).collect();
    assert_eq!(rows, frozen);
    assert_eq!(OLDEST, "1.76.0");
    assert_eq!(ROWS.last().map(|r| r.protocol), Some(PROTOCOL_VERSION));
    assert!(row_of("1.75.0").is_none(), "no row before the oldest");
    assert!(row_of("9.0.0").is_none(), "no row past the newest");
}

/// Each row names exactly the members its version's frozen `DirectInvocationRequest`, `DirectSlice` and `StartDirectRunRequest` hold.
#[test]
fn i1247_each_row_equals_the_reader_types_of_its_frozen_files() {
    for row in harness_protocol::image_rows::ROWS {
        let f = image_fixture(row.protocol);
        assert_eq!(f["protocol"], row.protocol);
        assert_eq!(
            sorted(row.invocation),
            member_names(&f["invocation"], "DirectInvocationRequest"),
            "{} invocation",
            row.protocol
        );
        assert_eq!(
            sorted(row.slice),
            member_names(&f["invocation"], "DirectSlice"),
            "{} slice",
            row.protocol
        );
        assert_eq!(
            sorted(row.request),
            member_names(&f["request"], "StartDirectRunRequest"),
            "{} request",
            row.protocol
        );
    }
}

/// The fixture of this build's protocol is what the export gives now, so a member added to a reader type without a new row fails here.
#[test]
fn i1247_the_newest_fixture_is_the_reader_types_of_the_fresh_export() {
    let schemas: std::collections::BTreeMap<&str, Value> = all_schemas().into_iter().collect();
    let f = image_fixture(PROTOCOL_VERSION);
    let runtime = &schemas["runtime.schema.json"]["$defs"];
    let v1 = &schemas["openapi-v1.json"]["components"]["schemas"];
    for name in ["DirectInvocationRequest", "DirectSlice"] {
        assert_eq!(
            member_names(runtime, name),
            member_names(&f["invocation"], name),
            "{name}"
        );
    }
    assert_eq!(
        member_names(v1, "StartDirectRunRequest"),
        member_names(&f["request"], "StartDirectRunRequest")
    );
}

/// The controls and features each row's agentd takes: message controls and the transcript from 1.38.0, so every row lists them; the
/// version records of the end-of-run objects from 1.57.0. Issue 1393: the row of 1.90.0 also takes the branch a message fetches, and every later row does.
#[test]
fn i1247_each_row_names_the_controls_and_features_its_agentd_takes() {
    use harness_protocol::image_rows::ROWS;
    use harness_protocol::messages::{
        MESSAGE_CHECK_CONTROL, MESSAGE_FETCH_BRANCH_CONTROL, MESSAGE_NEXT_CONTROL,
        MESSAGE_NOW_CONTROL,
    };
    use harness_protocol::transcript::TRANSCRIPT_FEATURE;
    let mut since_1_90 = false;
    for row in ROWS {
        since_1_90 |= row.protocol == "1.90.0";
        if since_1_90 {
            // Issue 1393's `message.fetch-branch` and issue 1354's `message.check`; every later row keeps them.
            assert_eq!(
                row.controls,
                [
                    MESSAGE_NEXT_CONTROL,
                    MESSAGE_NOW_CONTROL,
                    MESSAGE_FETCH_BRANCH_CONTROL,
                    MESSAGE_CHECK_CONTROL
                ],
                "{}",
                row.protocol
            );
            assert_eq!(row.features, [TRANSCRIPT_FEATURE], "{}", row.protocol);
            assert!(row.output_pins, "{}", row.protocol);
            continue;
        }
        assert_eq!(
            row.controls,
            [MESSAGE_NEXT_CONTROL, MESSAGE_NOW_CONTROL],
            "{}",
            row.protocol
        );
        assert_eq!(row.features, [TRANSCRIPT_FEATURE], "{}", row.protocol);
        assert!(row.output_pins, "{}", row.protocol);
    }
}

/// A JSON Schema check of `v` against `schema`, for the keywords the reader fixtures use (`$ref` into `defs`, `additionalProperties`,
/// `anyOf`, `oneOf`, `const`, `enum`, `items`, `minimum`, `maximum`, `properties`, `required`, `type`; `format` and `default` assert nothing).
fn valid(v: &Value, schema: &Value, defs: &Value) -> bool {
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        let name = r.rsplit('/').next().unwrap_or_default();
        return valid(v, &defs[name], defs);
    }
    if let Some(types) = schema.get("type") {
        let names: Vec<&str> = match types {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        let is = |t: &str| match t {
            "object" => v.is_object(),
            "array" => v.is_array(),
            "string" => v.is_string(),
            "boolean" => v.is_boolean(),
            "null" => v.is_null(),
            "integer" => v.is_i64() || v.is_u64(),
            "number" => v.is_number(),
            _ => false,
        };
        if !names.iter().any(|t| is(t)) {
            return false;
        }
    }
    if let Some(c) = schema.get("const")
        && c != v
    {
        return false;
    }
    if let Some(e) = schema.get("enum").and_then(Value::as_array)
        && !e.contains(v)
    {
        return false;
    }
    if let (Some(min), Some(n)) = (schema.get("minimum").and_then(Value::as_f64), v.as_f64())
        && n < min
    {
        return false;
    }
    if let (Some(max), Some(n)) = (schema.get("maximum").and_then(Value::as_f64), v.as_f64())
        && n > max
    {
        return false;
    }
    if let Some(any) = schema.get("anyOf").and_then(Value::as_array)
        && !any.iter().any(|s| valid(v, s, defs))
    {
        return false;
    }
    if let Some(one) = schema.get("oneOf").and_then(Value::as_array)
        && one.iter().filter(|s| valid(v, s, defs)).count() != 1
    {
        return false;
    }
    if let (Some(items), Some(a)) = (schema.get("items"), v.as_array())
        && !a.iter().all(|x| valid(x, items, defs))
    {
        return false;
    }
    if let Some(o) = v.as_object() {
        let props = schema.get("properties").and_then(Value::as_object);
        if let Some(req) = schema.get("required").and_then(Value::as_array)
            && !req
                .iter()
                .filter_map(Value::as_str)
                .all(|k| o.contains_key(k))
        {
            return false;
        }
        for (k, x) in o {
            match props.and_then(|p| p.get(k)) {
                Some(s) if !valid(x, s, defs) => return false,
                Some(_) => {}
                None if schema.get("additionalProperties") == Some(&Value::Bool(false)) => {
                    return false;
                }
                None => {}
            }
        }
    }
    true
}

/// The bodies run-session builds (`crates/run-session/src/start_session.rs`), one per session kind: the one session of a run, the first
/// slice of several, a later slice, the repair slice and a run with an answer window and failover routes.
fn session_bodies() -> Vec<(&'static str, Value)> {
    let model = serde_json::json!({"id": "us.anthropic.claude-opus-5-5", "region": "us-east-1", "protocol": "converse",
        "contextTokens": 200_000, "maxOutputTokens": 64_000, "defaultReasoningEffort": "high"});
    let base = serde_json::json!({
        "kind": "direct", "runId": "01M4X3Q7R9S0V1W2X3Y4Z5A6B7", "agentId": "direct", "turn": 1, "runtimeSessionId": "s".repeat(33),
        "credentials": {"Version": 1, "AccessKeyId": "id", "SecretAccessKey": "sk", "SessionToken": "st", "Expiration": "2026-12-10T00:00:00Z"},
        "nonce": "n", "internalApiUrl": "https://abc.execute-api.us-east-1.amazonaws.com/direct", "region": "us-east-1", "engine": "cline",
        "model": model, "request": {"uri": "s3://b/runs/r/agents/direct/input/request.json", "sha256": "a".repeat(64)},
        "repo": {"kind": "s3Bundle", "uri": "s3://b/runs/r/agents/direct/input/repo.bundle"}, "timeoutS": 27_900,
        "providerSilenceS": 900, "packagesToken": "tok", "packagesTokenExpiresAt": 1_790_000_000u64
    });
    let with = |f: &dyn Fn(&mut Value)| {
        let mut b = base.clone();
        f(&mut b);
        b
    };
    let later = serde_json::json!({"last": false, "baseSha": "1".repeat(40), "restoreHead": "2".repeat(40), "sessionsBefore": 1,
        "brief": "the earlier slice's last message"});
    vec![
        ("one session", base.clone()),
        (
            "first of several slices",
            with(&|b| b["slice"] = serde_json::json!({"last": false})),
        ),
        (
            "a later slice",
            with(&|b| {
                b["turn"] = 2.into();
                b["slice"] = later.clone();
            }),
        ),
        (
            "the repair slice",
            with(&|b| {
                b["turn"] = 3.into();
                let mut s = later.clone();
                s["last"] = true.into();
                s["secretFindings"] = serde_json::json!([{"ruleId": "aws-access-token", "path": "a.py", "line": 3, "commit": "3".repeat(40)}]);
                s["secretFindingsLeftOut"] = 2.into();
                b["slice"] = s;
            }),
        ),
        (
            "answer window and failover",
            with(&|b| {
                b["inputWaitS"] = 600.into();
                b["snapshotEveryS"] = 60.into();
                b["failover"] = serde_json::json!([model.clone()]);
            }),
        ),
    ]
}

/// The design's test "the invocation an older image reads": for each row, every body run-session builds either validates against the
/// frozen `DirectInvocationRequest` of that version, or names a member the row does not read (and then the frozen schema refuses it, as
/// the image would). Today only the repair slice falls in the second case, and only for a row older than 1.81.0.
#[test]
fn i1247_each_session_body_validates_against_the_frozen_invocation_of_each_row() {
    use harness_protocol::image_rows::{ROWS, unread_invocation};
    for row in ROWS {
        let f = image_fixture(row.protocol);
        let defs = &f["invocation"];
        for (kind, body) in session_bodies() {
            let unread = unread_invocation(&body, row);
            let ok = valid(&body, &defs["DirectInvocationRequest"], defs);
            assert_eq!(
                ok,
                unread.is_empty(),
                "{} {kind}: unread {unread:?}",
                row.protocol
            );
            let older = row
                .protocol
                .split('.')
                .nth(1)
                .and_then(|m| m.parse::<u32>().ok())
                .unwrap()
                < 81;
            let want: Vec<String> = if kind == "the repair slice" && older {
                vec![
                    "slice.secretFindings".into(),
                    "slice.secretFindingsLeftOut".into(),
                ]
            } else {
                vec![]
            };
            assert_eq!(unread, want, "{} {kind}", row.protocol);
        }
    }
}

/// A stored request with `watchSession` (1.82.0) is one an image of 1.81.0 cannot read; every request member at its default is read by
/// every row.
#[test]
fn i1247_a_stored_request_names_the_members_an_older_row_does_not_read() {
    use harness_protocol::image_rows::{row_of, unread_request};
    let plain = serde_json::json!({"prompt": "p", "model": "m", "target": {"mode": "s3-only"}});
    let watched = serde_json::json!({"prompt": "p", "model": "m", "target": {"mode": "s3-only"}, "watchSession": "w"});
    let r181 = row_of("1.81.0").unwrap();
    let r182 = row_of("1.82.0").unwrap();
    let r176 = row_of("1.76.0").unwrap();
    assert_eq!(unread_request(&plain, r176), Vec::<String>::new());
    assert_eq!(
        unread_request(&watched, r181),
        vec!["watchSession".to_string()]
    );
    assert_eq!(unread_request(&watched, r182), Vec::<String>::new());
    let newer = serde_json::json!({"prompt": "p", "contentFilterLowerEffort": false, "fetchBranches": ["b"], "secretRepair": false});
    assert_eq!(
        unread_request(&newer, r176),
        vec![
            "contentFilterLowerEffort".to_string(),
            "fetchBranches".into(),
            "secretRepair".into()
        ]
    );
}
