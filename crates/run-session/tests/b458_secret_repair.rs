//! Issue 470 (design record 0280): a run that the delivery gate refused only for secret findings gets one repair attempt. The real
//! `statemachines/direct.asl.json` is walked over in-process fakes: the validator refuses the first head for a finding of `secret` alone
//! and passes the export of the second; the harness starts one more session of the same run whose first prompt names each finding by rule
//! id, path, start line and commit (the slice member `secretFindings`), and then asks the validator for the flattened export.
//!
//! The matched value of a finding is never in the answer of the validator, so none can reach the prompt, the events or the delivery
//! record; the stand-in puts a marker where a careless copy would read it (the words of the violation), and every output is searched.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use delivery::packager::PackageRequest;
use delivery::validator::ValidateRequest;
use harness_protocol::direct::{DirectOutcome, s3};
use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use std::collections::VecDeque;
use support::asl::{Lambdas, Wait, Walked, direct_definition, walk};
use support::fakes::*;

/// A marker a careless copy of the scanner's words would carry. Built at run time.
fn marker() -> String {
    ["MATCHED", "VALUE", "x9"].join("-")
}

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

/// The answer of a validator that refused the head for one `generic-api-key` finding alone. The words of the violation carry the
/// marker; the typed finding is what the harness may name.
fn refused_for_secret(head: &str) -> Value {
    json!({"pass": false, "runId": RUN, "baseSha": BASE, "headSha": head, "changedFiles": 1,
        "violations": [{"rule": "secret", "path": "docs/lifecycle/GOAL.md",
            "detail": format!("gitleaks rule generic-api-key at docs/lifecycle/GOAL.md line 3 in commit {} {}", &head[..12], marker())}],
        "secretFindings": [{"ruleId": "generic-api-key", "path": "docs/lifecycle/GOAL.md", "line": 3, "commit": head}]})
}

fn passed(head: &str) -> Value {
    json!({"pass": true, "runId": RUN, "baseSha": BASE, "headSha": head, "changedFiles": 1, "violations": [],
        "export": {"kind": "flattened", "baseSha": BASE, "sourceHeadSha": head, "headSha": sha('f'), "bundleSha256": "cd".repeat(32)}})
}

struct RepairWorld {
    mem: Mem,
    /// The validator's answers, in order; the last one repeats.
    answers: VecDeque<Value>,
    /// The commit each session ends on, in order.
    heads: VecDeque<String>,
    calls: Vec<(String, Value)>,
    builder: tokio::runtime::Handle,
}

impl RepairWorld {
    fn new(mem: &Mem, answers: Vec<Value>, heads: Vec<String>) -> Self {
        RepairWorld {
            mem: mem.clone(),
            answers: answers.into(),
            heads: heads.into(),
            calls: vec![],
            builder: tokio::runtime::Handle::current(),
        }
    }
    fn called(&self, function: &str) -> Vec<&Value> {
        self.calls
            .iter()
            .filter(|(f, _)| f == function)
            .map(|(_, v)| v)
            .collect()
    }
}

impl Lambdas for RepairWorld {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let op: Op = serde_json::from_value(payload.clone())
                    .map_err(|e| ("RunSessionInvalid".into(), e.to_string()))?;
                let deps = self.mem.deps();
                let h = self.builder.clone();
                tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()))
            }
            "repo-gateway" => {
                let req: GatewayRequest = serde_json::from_value(payload.clone()).unwrap();
                self.calls.push((function.into(), payload));
                match req {
                    GatewayRequest::Stage(_) => Ok(staged()),
                    GatewayRequest::NewRepo(_) => Ok(json!({"repo": "hamh-e2e-new-20261208"})),
                    GatewayRequest::PushPr(_) => Ok(json!({"url": "https://example.invalid/pr/1"})),
                    // Issues 1336 and 1393: control-api invokes these three; the run machine never does.
                    GatewayRequest::BaseExists(_)
                    | GatewayRequest::FetchBranch(_)
                    | GatewayRequest::StageMessageBranch(_)
                    | GatewayRequest::PostReport(_) => {
                        panic!("the run machine invokes no base-exists or fetch-branch")
                    }
                    // Issue 1471: the pull request check machine asks pr-check; the run machine never does.
                    GatewayRequest::PrCheck(_) => panic!("the run machine invokes no pr-check"),
                }
            }
            "bundle-validator" => {
                serde_json::from_value::<ValidateRequest>(payload.clone()).unwrap();
                self.calls.push((function.into(), payload));
                Ok(if self.answers.len() > 1 {
                    self.answers.pop_front().unwrap()
                } else {
                    self.answers.front().unwrap().clone()
                })
            }
            "packager" => {
                let req: PackageRequest = serde_json::from_value(payload.clone()).unwrap();
                self.calls.push((function.into(), payload));
                Ok(
                    json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": req.pr_url}),
                )
            }
            other => panic!("unknown function {other}"),
        }
    }

    fn event(&mut self, _function: &str, payload: Value) -> Result<(), (String, String)> {
        let op: Op = serde_json::from_value(payload).unwrap();
        let deps = self.mem.deps();
        let h = self.builder.clone();
        let _ = tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)));
        Ok(())
    }

    fn wait(&mut self, _function: &str, _token: &str) -> Wait {
        let body = self.mem.invocations().last().cloned().unwrap();
        let n = u32::try_from(body["turn"].as_u64().unwrap()).unwrap();
        let head = self.heads.pop_front().expect("a head for every session");
        self.mem.put_bundle_t(n);
        let mut s = serde_json::to_value(summary(DirectOutcome::ReportedDone, Some("Done."), true))
            .unwrap();
        s["turn"] = json!(n);
        s["git"]["headSha"] = json!(head);
        s["git"]["bundleUri"] = json!(format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)));
        self.mem
            .put_summary_t(n, &serde_json::from_value(s).unwrap());
        Wait::Success(json!({
            "summary": "Done.", "runId": RUN, "agentId": "direct", "turn": n,
            "finishReason": "end_turn", "outcome": "completed",
            "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)), "lastCommitSha": head,
        }))
    }
}

fn seeded(target: RunTarget, extra: Value) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed_with_members(target, "Add percent_change(a, b) with tests", MODEL, extra);
    mem
}

fn count(out: &Walked, state: &str) -> usize {
    out.trace.iter().filter(|s| s.as_str() == state).count()
}

/// Every text the run left for a person or a machine to read: the events, the invocations, the stored records.
fn everything(mem: &Mem) -> String {
    let mut all = serde_json::to_string(&mem.events()).unwrap();
    all.push_str(&serde_json::to_string(&mem.invocations()).unwrap());
    let keys: Vec<String> = mem.0.blobs.lock().unwrap().keys().cloned().collect();
    for key in keys {
        if let Some(b) = mem.blob(&key) {
            all.push_str(&String::from_utf8_lossy(&b));
        }
    }
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn b458_a_false_positive_in_a_pack_file_recovers_as_a_pull_request_after_one_repair_session()
{
    let (a, b) = (sha('a'), sha('b'));
    let mem = seeded(repo_target(), json!({}));
    let mut w = RepairWorld::new(
        &mem,
        vec![refused_for_secret(&a), passed(&b)],
        vec![a.clone(), b.clone()],
    );
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(
        count(&out, "StartSession"),
        2,
        "one repair session: {:?}",
        out.trace
    );
    assert_eq!(count(&out, "Repair"), 1, "{:?}", out.trace);
    assert_eq!(count(&out, "Finalize"), 1, "{:?}", out.trace);
    assert_eq!(count(&out, "Blocked"), 0, "{:?}", out.trace);
    assert_eq!(mem.run().status, GoalStatus::Complete);
    // The repair session restores the refused head and is told each finding, by rule id, path, start line and full commit.
    let bodies = mem.invocations();
    assert_eq!(bodies.len(), 2);
    let slice = &bodies[1]["slice"];
    assert_eq!(slice["restoreHead"], json!(a), "{slice}");
    assert_eq!(slice["last"], json!(true), "one attempt: {slice}");
    assert_eq!(
        slice["secretFindings"],
        json!([{"ruleId": "generic-api-key", "path": "docs/lifecycle/GOAL.md", "line": 3, "commit": a}]),
        "{slice}"
    );
    // The second validation is of the repaired head and asks for the flattened export; the first asked for none.
    let v = w.called("bundle-validator");
    assert_eq!(v.len(), 2);
    assert!(v[0].get("flatten").is_none(), "{}", v[0]);
    assert_eq!(v[1]["headSha"], json!(b));
    assert_eq!(v[1]["flatten"], json!(true), "{}", v[1]);
    // One pull request, after the attempt.
    let prs: Vec<_> = w
        .called("repo-gateway")
        .into_iter()
        .filter(|c| c["operation"] == "push-pr")
        .collect();
    assert_eq!(prs.len(), 1);
    // The run says that the repair ran and that the history was flattened, with the base and the export commit and digest.
    let completed = mem
        .events()
        .into_iter()
        .rev()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let detail = completed["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("flattened"), "{completed}");
    assert!(
        detail.contains(BASE) && detail.contains(&sha('f')),
        "{completed}"
    );
    assert!(detail.contains(&"cd".repeat(32)), "{completed}");
    let waiting: Vec<_> = mem
        .events()
        .into_iter()
        .filter(|(t, v)| t == "run.waiting" && v["kind"] == "secret-repair")
        .collect();
    assert_eq!(waiting.len(), 1, "{:?}", mem.event_types());
    assert_eq!(
        waiting[0].1["findings"][0]["path"],
        "docs/lifecycle/GOAL.md"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn b458_no_matched_value_reaches_the_prompt_the_record_or_the_events_leak() {
    let (a, b) = (sha('a'), sha('b'));
    let mem = seeded(RunTarget::S3Only, json!({}));
    let mut w = RepairWorld::new(&mem, vec![refused_for_secret(&a), passed(&b)], vec![a, b]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(mem.run().status, GoalStatus::Complete);
    let all = everything(&mem);
    assert!(
        !all.contains(&marker()),
        "a matched value left the validator: {all}"
    );
    let states = serde_json::to_string(&out.entered).unwrap();
    let repair_inputs: Vec<_> = out
        .entered
        .iter()
        .filter(|(n, _)| n == "StartSession")
        .collect();
    assert_eq!(repair_inputs.len(), 2, "{states:.200}");
}

#[tokio::test(flavor = "multi_thread")]
async fn b458_a_credential_still_in_the_final_tree_keeps_the_block_after_the_one_attempt() {
    let (a, b) = (sha('a'), sha('b'));
    let mem = seeded(repo_target(), json!({}));
    let mut w = RepairWorld::new(
        &mem,
        vec![refused_for_secret(&a), refused_for_secret(&b)],
        vec![a, b],
    );
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(
        count(&out, "StartSession"),
        2,
        "one attempt, never two: {:?}",
        out.trace
    );
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    assert!(w.called("packager").is_empty(), "nothing is delivered");
    let reason = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "goal.blocked")
        .unwrap()
        .1["reason"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(reason.contains("repair attempt"), "{reason}");
    assert!(
        reason.contains(&format!("ham pull {RUN} --snapshot")) || reason.contains("snapshot"),
        "{reason}"
    );
    assert!(!reason.contains("Start a new run instead"), "{reason}");
}

#[tokio::test(flavor = "multi_thread")]
async fn b458_the_setting_switches_the_repair_off_and_another_violation_gets_none() {
    let a = sha('a');
    // Off: the run ends blocked at once, as before.
    let mem = seeded(repo_target(), json!({"secretRepair": false}));
    let mut w = RepairWorld::new(&mem, vec![refused_for_secret(&a)], vec![a.clone()]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert_eq!(count(&out, "StartSession"), 1, "{:?}", out.trace);
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    // A secret beside another violation: no attempt.
    let mem = seeded(repo_target(), json!({}));
    let mut both = refused_for_secret(&a);
    both["violations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"rule": "workflow-file", "path": ".github/workflows/ci.yml", "detail": "x"}));
    let mut w = RepairWorld::new(&mem, vec![both], vec![a]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert_eq!(count(&out, "StartSession"), 1, "{:?}", out.trace);
    assert_eq!(mem.run().status, GoalStatus::Blocked);
}

fn report_of(head: &str, passed: u32) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "schemaVersion": 1, "runId": RUN, "headSha": head, "status": "ran", "durationMs": 1200,
        "steps": [{"role": "test", "source": "test_command_file", "command": "python3 -m pytest -q", "exitCode": 0,
            "timedOut": false, "durationMs": 900, "counts": {"passed": passed, "failed": 0, "skipped": 0},
            "countsFrom": "pytest", "outputTail": "ok\n", "outputTruncated": false}],
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn b458_review_after_a_repair_the_detail_names_the_repair_session_and_the_report_is_the_repaired_heads()
 {
    let (a, b) = (sha('a'), sha('b'));
    let mem = seeded(RunTarget::S3Only, json!({}));
    mem.put_blob(&s3::test_report_key_t(RUN, 1), report_of(&a, 3));
    mem.put_blob(&s3::test_report_key_t(RUN, 2), report_of(&b, 4));
    let mut w = RepairWorld::new(
        &mem,
        vec![refused_for_secret(&a), passed(&b)],
        vec![a.clone(), b.clone()],
    );
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(mem.run().status, GoalStatus::Complete);
    let completed = mem
        .events()
        .into_iter()
        .rev()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let detail = completed["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("The outcome is the repair session's"),
        "the detail says whose outcome the label is: {completed}"
    );
    // The packager zips every object under evidence/: the report there is the repaired head's.
    let keys: Vec<String> = mem.0.blobs.lock().unwrap().keys().cloned().collect();
    let reports: Vec<Value> = keys
        .iter()
        .filter(|k| {
            k.starts_with(&format!("runs/{RUN}/evidence/")) && k.ends_with("test-report.json")
        })
        .map(|k| serde_json::from_slice(&mem.blob(k).unwrap()).unwrap())
        .collect();
    assert_eq!(
        reports.len(),
        1,
        "one checked report in the evidence: {keys:?}"
    );
    assert_eq!(
        reports[0]["headSha"],
        json!(b),
        "the repaired head's report"
    );
    let package = w.called("packager");
    assert_eq!(package.len(), 1);
    assert_eq!(
        package[0]["direct"]["testReport"]["passed"]
            .as_u64()
            .or_else(|| package[0]["direct"]["testReport"]["counts"]["passed"].as_u64()),
        Some(4),
        "{}",
        package[0]["direct"]
    );
}

/// It no longer tells the user to start a new run.
#[tokio::test(flavor = "multi_thread")]
async fn b458_review_a_secret_beside_another_violation_names_what_a_follow_up_gets() {
    let a = sha('a');
    let mem = seeded(repo_target(), json!({}));
    let mut both = refused_for_secret(&a);
    both["violations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"rule": "engine-config", "path": ".clinerules/hooks/x", "detail": "x"}));
    let mut w = RepairWorld::new(&mem, vec![both], vec![a]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    let reason = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "goal.blocked")
        .unwrap()
        .1["reason"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!reason.contains("Start a new run instead"), "{reason}");
    assert!(
        reason.contains("A follow-up of this run is refused again while its work holds the other refusal. Once only the secret is left, the follow-up gets its own repair attempt and is delivered as one new commit of its final tree, scanned again."),
        "{reason}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn b458_review_the_repair_invocation_carries_the_count_left_out() {
    let (a, b) = (sha('a'), sha('b'));
    let mem = seeded(RunTarget::S3Only, json!({}));
    let mut many = refused_for_secret(&a);
    let findings: Vec<Value> = (1..=57)
        .map(|i| json!({"ruleId": "generic-api-key", "path": format!("docs/f{i}.md"), "line": i, "commit": a}))
        .collect();
    many["secretFindings"] = json!(findings);
    let mut w = RepairWorld::new(&mem, vec![many, passed(&b)], vec![a, b]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    let bodies = mem.invocations();
    assert_eq!(bodies.len(), 2);
    let slice = &bodies[1]["slice"];
    assert_eq!(
        slice["secretFindings"].as_array().map(Vec::len),
        Some(50),
        "{slice}"
    );
    assert_eq!(slice["secretFindingsLeftOut"], json!(7), "{slice}");
}
