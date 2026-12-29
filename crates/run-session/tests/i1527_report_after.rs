//! Issue 1527: a run is delivered before its clean-checkout test report runs. `next-slice` and `finalize` leave the machine of such a turn up, the
//! tail of the state machine waits for the report, and `add-report` stops the machine first and then takes the report agentd recorded, however
//! the wait ended. The real ops run over the fakes and the real definition.
#![allow(clippy::unwrap_used)]

use crate::support::asl::{Lambdas, Wait, Walked, direct_definition, walk};
use crate::support::fakes::*;
use crate::support::repair;
use harness_protocol::api::v1::StartWhen;
use harness_protocol::direct::{DirectOutcome, TestReport, s3};
use harness_protocol::goal::GoalStatus;
use harness_protocol::orchestration::ExecutionEnd;
use harness_protocol::target::RunTarget;
use run_session::compute::ComputePolicy;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::run_ended::{RunEnd, reap};
use serde_json::{Value, json};

const PR: &str = "https://example.invalid/pr/7";

/// What becomes of the report while the run is delivered and after.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Report {
    /// Stored after the state waits, which is told.
    Stored,
    /// Stored before the state waits.
    StoredBefore,
    /// Stored, and the word to the state was lost: the silence ends the wait.
    WakeUpLost,
    /// Stored at the moment the state's own time ends the wait.
    AtTheLimit,
    /// agentd ended the report and stored none.
    EndedWithNone,
    /// The machine died: no heartbeat for 600 s.
    Silent,
}

fn report() -> Value {
    json!({"schemaVersion": 1, "runId": RUN, "headSha": HEAD, "status": "ran", "durationMs": 900,
        "steps": [{"role": "test", "source": "test_command_file", "command": "python3 -m pytest -q", "exitCode": 0, "timedOut": false,
                   "durationMs": 900, "counts": {"passed": 12, "failed": 0, "skipped": 0}, "countsFrom": "pytest",
                   "outputTail": "", "outputTruncated": false}]})
}

struct World {
    mem: Mem,
    report: Report,
    calls: Vec<(String, Value)>,
    /// The state of the run when the wait for the report began: its status, the stops and whether the credentials were revoked.
    waited: Option<(GoalStatus, usize, bool)>,
    /// The runs that had been started when the wait for the report began.
    started: Vec<String>,
    /// Every call of this op or function fails for good.
    broken: Option<&'static str>,
    /// The owner discards the run while this function works.
    discard_at: Option<&'static str>,
    rt: tokio::runtime::Handle,
}

impl World {
    fn new(mem: &Mem, report: Report) -> Self {
        World {
            mem: mem.clone(),
            report,
            calls: vec![],
            waited: None,
            started: vec![],
            broken: None,
            discard_at: None,
            rt: tokio::runtime::Handle::current(),
        }
    }

    fn called(&self, name: &str) -> Vec<Value> {
        let of = self.calls.iter().filter(|(n, _)| n == name);
        of.map(|(_, v)| v.clone()).collect()
    }

    /// worker-api took the `report-complete` of session 1.
    fn report_complete(&self, stored: bool) {
        let mut turns = self.mem.0.turns.lock().unwrap();
        let turn = turns.get_mut(&("direct".to_string(), 1)).unwrap();
        turn.report_ended_at = Some("2026-12-28T00:05:00Z".into());
        if stored {
            let body = serde_json::to_vec(&report()).unwrap();
            turn.report_pin = Some(self.mem.agentd_writes(&s3::test_report_key_t(RUN, 1), body));
        }
    }
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        let name = match function {
            "run-session" => &payload["op"],
            "repo-gateway" => &payload["operation"],
            other => &json!(other),
        };
        let name = name.as_str().unwrap().to_string();
        self.calls.push((name.clone(), payload.clone()));
        if self.discard_at == Some(name.as_str()) {
            let mut runs = self.mem.0.runs.lock().unwrap();
            runs.get_mut(RUN).unwrap().status = GoalStatus::Cleared;
        }
        if self.broken == Some(name.as_str()) {
            return Err(("Lambda.ServiceException".into(), "down".into()));
        }
        match name.as_str() {
            _ if function == "run-session" => {
                let op: Op = serde_json::from_value(payload)
                    .map_err(|e| ("RunSessionInvalid".into(), e.to_string()))?;
                let deps = self.mem.deps();
                tokio::task::block_in_place(|| self.rt.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()))
            }
            "stage" => Ok(staged()),
            "push-pr" => Ok(json!({"url": PR, "pullRequestId": "7", "headSha": HEAD})),
            "post-report" => Ok(json!({"posted": true})),
            "bundle-validator" => Ok(json!({"pass": true, "violations": []})),
            "packager" => Ok(
                json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096}),
            ),
            other => panic!("{other}"),
        }
    }

    fn event(&mut self, _function: &str, _payload: Value) -> Result<(), (String, String)> {
        Ok(())
    }

    fn wait(&mut self, _function: &str, token: &str) -> Wait {
        let turn = self.mem.turn().unwrap();
        if turn.task_token_ciphertext.contains(token) {
            // agentd ended the turn: worker-api opened its report and told the machine.
            let mut agents = self.mem.0.agents.lock().unwrap();
            agents.get_mut("direct").unwrap().report_open = true;
            drop(agents);
            if self.report == Report::StoredBefore {
                self.report_complete(true);
            }
            return Wait::Success(ended_turn(&self.mem));
        }
        let held = turn.report_token_ciphertext.unwrap_or_default();
        assert!(
            held.contains(token),
            "the Turn item holds {held}, this wait's token is {token}"
        );
        let creds = self.mem.agent().unwrap().creds.unwrap();
        self.waited = Some((self.mem.run().status, self.mem.stops().len(), creds.revoked));
        let starts = self.mem.run_starts();
        // The report takes ten minutes.
        set_clock(clock_ms() + 600_000);
        self.started = starts.into_iter().map(|(id, _)| id).collect();
        self.report_complete_unless_silent();
        match self.report {
            Report::Stored | Report::EndedWithNone => Wait::Success(json!({})),
            Report::AtTheLimit => Wait::Timeout,
            _ => Wait::HeartbeatTimeout,
        }
    }
}

impl World {
    fn report_complete_unless_silent(&self) {
        if self.report != Report::Silent {
            self.report_complete(self.report != Report::EndedWithNone);
        }
    }
}

/// The turn-complete of session 1 with its end-of-run objects stored, whose report follows.
fn ended_turn(mem: &Mem) -> Value {
    let done = summary(DirectOutcome::ReportedDone, Some("Added pct(a, b)."), true);
    let bundle = mem.agentd_writes(&s3::bundle_key(RUN), b"BUNDLE".to_vec());
    let summary = mem.agentd_writes(&s3::summary_key(RUN), serde_json::to_vec(&done).unwrap());
    let mut turn = turn_output(true);
    turn["outputPins"] = json!({"bundle": bundle, "summary": summary});
    turn["reportFollows"] = json!(true);
    turn
}

/// A run whose start asked for the delivery first.
fn asked(target: RunTarget) -> Mem {
    let mem = Mem::default();
    mem.seed(target, "Add percent_change(a, b) with tests", MODEL);
    mem.keep_pins_flag();
    let mut runs = mem.0.runs.lock().unwrap();
    runs.get_mut(RUN).unwrap().report_after = true;
    drop(runs);
    mem
}

fn walked(w: &mut World) -> Walked {
    walk(&direct_definition(), json!({"runId": RUN}), w)
}

fn tail(out: &Walked) -> Vec<&str> {
    let from = out.trace.iter().position(|s| s == "Finalize").unwrap();
    out.trace[from..].iter().map(String::as_str).collect()
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).map_err(|e| RunSessionError::Invalid(e.to_string()))?;
    handle(&mem.deps(), &op).await
}

fn copy(mem: &Mem) -> TestReport {
    serde_json::from_slice(&mem.blob(&s3::evidence_test_report_key(RUN)).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1527_the_run_is_delivered_while_the_machine_works_and_the_report_is_added_after() {
    let mem = asked(repo_target());
    let mut w = World::new(&mem, Report::Stored);
    let out = walked(&mut w);
    assert_eq!(out.failed, None);
    assert_eq!(
        tail(&out),
        [
            "Finalize",
            "ReportFollows",
            "AwaitReport",
            "AddReport",
            "PackageReport",
            "ReportHasPr",
            "PostReport",
            "ReportAdded"
        ]
    );
    // Delivered, no session stopped and no credential revoked when the wait began; both are done once the wait ended.
    assert_eq!(w.waited, Some((GoalStatus::Complete, 0, false)));
    assert_eq!(mem.stops().len(), 1);
    assert!(mem.agent().unwrap().creds.unwrap().revoked);

    // The texts of the delivery name their own moment and give no result.
    let push = &w.called("push-pr")[0];
    let said = push["description"].as_str().unwrap();
    assert!(said.contains("No clean-checkout test report had been added when this pull request was opened. When one is stored, the harness adds its result as a comment."), "{said}");
    assert_eq!(push["comments"], json!([]));
    let packages = w.called("packager");
    assert_eq!(packages.len(), 2);
    let first = &packages[0];
    assert_eq!(first["direct"]["testReport"]["status"], "not_run");
    assert!(
        first["direct"]["testReport"]["reason"]
            .as_str()
            .unwrap()
            .contains(&format!("`ham pull {RUN}`"))
    );
    assert!(first.get("withReport").is_none());

    // The second package is the first one with the report.
    let second = &packages[1];
    assert_eq!(
        (&second["withReport"], &second["prUrl"]),
        (&json!(true), &json!(PR))
    );
    assert_eq!(second["direct"]["testReport"]["counts"]["passed"], 12);
    let mut same = second.clone();
    same.as_object_mut().unwrap().remove("withReport");
    same["direct"]["testReport"] = first["direct"]["testReport"].clone();
    assert_eq!(&same, first);
    assert_eq!(
        copy(&mem).steps.len(),
        1,
        "the running copy of the same head is replaced"
    );
    let post = &w.called("post-report")[0];
    assert_eq!(
        (&post["pullRequestId"], &post["headSha"], &post["target"]),
        (&json!("7"), &json!(HEAD), &push["target"])
    );
    assert!(
        post["comment"]
            .as_str()
            .unwrap()
            .contains("repository tests pass in a clean checkout: 12 of 12.")
    );

    let (kind, last) = mem.events().pop().unwrap();
    assert_eq!(kind, "run.waiting");
    assert_eq!(
        last,
        json!({"kind": "report-added", "report": "added", "packaged": true, "commented": true})
    );
    let ends = mem
        .event_types()
        .iter()
        .filter(|t| *t == "run.completed")
        .count();
    assert_eq!(ends, 1);
}

/// A run started with `--after` this one starts at the delivery, before the report has ended.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_the_run_that_waits_for_this_one_starts_before_the_report_ends() {
    const NEXT: &str = "01K6A0000000000000000000S7";
    let mem = asked(repo_target());
    let mut held = mem.run();
    held.run_id = NEXT.to_string();
    held.start_when = Some(Box::new(StartWhen {
        at: None,
        after_run: Some(RUN.to_string()),
    }));
    let mut goal = mem.goal();
    goal.run_id = NEXT.to_string();
    mem.0.runs.lock().unwrap().insert(NEXT.to_string(), held);
    mem.0.goals.lock().unwrap().insert(NEXT.to_string(), goal);
    let mut w = World::new(&mem, Report::Stored);
    walked(&mut w);
    assert_eq!(w.started, [NEXT]);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1527_however_the_wait_ends_a_stored_report_is_used_and_a_missing_one_is_said() {
    for (report, made) in [
        (Report::StoredBefore, true),
        (Report::WakeUpLost, true),
        (Report::AtTheLimit, true),
        (Report::EndedWithNone, false),
        (Report::Silent, false),
    ] {
        let mem = asked(repo_target());
        let mut w = World::new(&mem, report);
        let out = walked(&mut w);
        assert_eq!(out.failed, None, "{report:?}");
        assert_eq!(*tail(&out).last().unwrap(), "ReportAdded", "{report:?}");
        assert_eq!(
            (mem.run().status, mem.stops().len()),
            (GoalStatus::Complete, 1),
            "{report:?}"
        );
        let said = w.called("post-report")[0]["comment"]
            .as_str()
            .unwrap()
            .to_string();
        let last = mem.events().pop().unwrap().1;
        assert_eq!(said.contains("12 of 12"), made, "{report:?}: {said}");
        assert_eq!(
            last["report"],
            if made { "added" } else { "not-made" },
            "{report:?}"
        );
        if !made {
            assert!(
                said.starts_with(
                    "Clean-checkout test report: The clean-checkout test report was not made: "
                ),
                "{said}"
            );
            assert_eq!(w.called("packager").len(), 2, "the second zip says why");
        }
        // The end that came first is seen at once: nothing waits.
        assert_eq!(
            w.waited.is_none(),
            report == Report::StoredBefore,
            "{report:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_run_without_a_pull_request_gets_the_second_zip_and_no_comment() {
    let mem = asked(RunTarget::S3Only);
    let mut w = World::new(&mem, Report::Stored);
    let out = walked(&mut w);
    assert_eq!(
        tail(&out)[4..],
        ["PackageReport", "ReportHasPr", "ReportAdded"]
    );
    let last = mem.events().pop().unwrap().1;
    assert_eq!(
        last,
        json!({"kind": "report-added", "report": "added", "packaged": true, "commented": false})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_second_package_or_a_comment_that_fails_is_said_and_the_delivery_stands() {
    for (broken, packaged, commented) in [
        ("post-report", true, false),
        ("packager-report", false, true),
    ] {
        let mem = asked(repo_target());
        let mut w = World::new(&mem, Report::Stored);
        w.broken = Some(broken);
        let mut def = direct_definition();
        if broken == "packager-report" {
            def["States"]["PackageReport"]["Parameters"]["FunctionName"] = json!(broken);
        }
        let out = walk(&def, json!({"runId": RUN}), &mut w);
        assert_eq!(out.failed, None, "{broken}");
        assert_eq!(mem.run().status, GoalStatus::Complete);
        let last = mem.events().pop().unwrap().1;
        assert_eq!(
            (&last["packaged"], &last["commented"]),
            (&json!(packaged), &json!(commented)),
            "{broken}"
        );
    }
}

/// The op that stores the token fails for good: nobody waited, so the text blames no session. A report that was stored all the same is used.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_wait_that_never_began_is_not_told_as_a_silent_session() {
    let mem = asked(repo_target());
    let mut w = World::new(&mem, Report::Silent);
    w.broken = Some("await-report");
    let out = walked(&mut w);
    assert_eq!(*tail(&out).last().unwrap(), "ReportAdded");
    assert_eq!((w.waited, mem.stops().len()), (None, 1));
    let said = w.called("post-report")[0]["comment"].to_string();
    assert!(
        said.contains("was not made: ") && !said.contains("stopped answering"),
        "{said}"
    );
}

/// The owner discarded the run before `finalize`: its session is stopped there, so nothing waits for its report, packages it or comments.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_run_that_was_thrown_away_waits_for_no_report() {
    let mem = asked(repo_target());
    let mut w = World::new(&mem, Report::Stored);
    w.discard_at = Some("packager");
    let out = walked(&mut w);
    assert_eq!(out.failed, None);
    assert_eq!(tail(&out), ["Finalize", "ReportFollows", "Delivered"]);
    assert_eq!(
        (mem.run().status, mem.stops().len()),
        (GoalStatus::Cleared, 1)
    );
    assert!(w.called("post-report").is_empty());
}

/// The last word is dated when it is written, not at the delivery; asked for again it stays the first one.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_the_last_word_names_the_time_the_report_was_added() {
    let mem = asked(repo_target());
    let mut w = World::new(&mem, Report::Stored);
    walked(&mut w);
    let told = |mem: &Mem| {
        mem.envelopes()
            .iter()
            .filter(|e| e.event_id == mem.envelopes().last().unwrap().event_id)
            .count()
    };
    let word = mem.envelopes().pop().unwrap();
    let delivered = mem
        .envelopes()
        .into_iter()
        .find(|e| e.event_type.as_str() == "run.completed")
        .unwrap();
    assert!(
        word.ts > delivered.ts,
        "{} is not after {}",
        word.ts,
        delivered.ts
    );
    set_clock(clock_ms() + 60_000);
    call(&mem, w.called("report-added")[0].clone())
        .await
        .unwrap();
    assert_eq!((told(&mem), mem.envelopes().pop().unwrap()), (1, word));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_tail_that_fails_for_good_fails_the_execution_and_the_reaper_stops_the_machine() {
    let mem = asked(repo_target());
    let mut w = World::new(&mem, Report::Stored);
    w.broken = Some("add-report");
    let out = walked(&mut w);
    assert!(out.failed.is_some(), "{:?}", out.trace);
    assert_eq!(
        (mem.run().status, mem.stops().len()),
        (GoalStatus::Complete, 0)
    );
    let before = mem.event_types();
    let end = RunEnd {
        run_id: RUN.into(),
        execution_arn: "e".into(),
        status: ExecutionEnd::Failed,
        error: None,
        cause: None,
        stopped_at_ms: Some(T0),
    };
    reap(&mem.deps(), &end).await.unwrap();
    assert_eq!(
        (mem.run().status, mem.stops().len()),
        (GoalStatus::Complete, 1)
    );
    assert_eq!(mem.event_types(), before, "the delivery is told once");
}

/// The new order needs every part: the start's choice, a definition with the tail, an image that reads the member, a report, and a stage without
/// a cap on its Instances sessions, whose held run would be refused beside the machine that still works.
#[tokio::test]
async fn i1527_a_mix_with_an_older_part_keeps_todays_order() {
    let start = |mem: Mem, machine: bool| async move {
        let mut op = json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged(), "slice": 1});
        if machine {
            op["reportAfter"] = json!(true);
        }
        call(&mem, op).await.unwrap();
        mem.invocations()[0].get("reportAfter").cloned()
    };
    let yes = Some(json!(true));
    assert_eq!(start(asked(RunTarget::S3Only), true).await, yes);
    assert_eq!(
        start(asked(RunTarget::S3Only), false).await,
        None,
        "a definition without the tail"
    );
    let plain = Mem::default();
    plain.seed(RunTarget::S3Only, "p", MODEL);
    assert_eq!(start(plain, true).await, None, "the switch is off");
    let older = asked(RunTarget::S3Only);
    older.image_protocol("7", "1.93.0");
    assert_eq!(start(older, true).await, None, "an older worker image");
    let off = asked(RunTarget::S3Only);
    off.seed_with_members(RunTarget::S3Only, "p", MODEL, json!({"reportTests": false}));
    off.0
        .runs
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .report_after = true;
    assert_eq!(start(off, true).await, None, "no report is asked for");
    for (cap, want) in [(Some(4), None), (None, yes)] {
        let mem = asked(RunTarget::S3Only);
        mem.instances_stage(ComputePolicy::Instances, cap);
        assert_eq!(
            start(mem, true).await,
            want,
            "Instances with the cap {cap:?}"
        );
    }
}

/// A run whose first session ended on `head`, which the secret scan refused, while its report runs.
fn refused(head: &str) -> Mem {
    let mem = repair::aged(head, 60);
    mem.put_pinned_agent();
    let mut agents = mem.0.agents.lock().unwrap();
    let agent = agents.get_mut("direct").unwrap();
    agent.session_generation = Some(1);
    agent.report_open = true;
    drop(agents);
    mem
}

#[tokio::test]
async fn i1527_the_repair_stops_the_refused_session_and_never_the_repair_session() {
    let head = repair::sha('a');
    let mem = refused(&head);
    let op = repair::plan_repair(&head);
    let deps = mem.deps();
    assert_eq!(handle(&deps, &op).await.unwrap()["repair"], true);
    assert_eq!(mem.stops().len(), 1);
    // The answer was lost and the repair session took over the Agent item before the state asked again.
    let second = |a: &mut harness_protocol::store::AgentItem| a.session_generation = Some(2);
    second(mem.0.agents.lock().unwrap().get_mut("direct").unwrap());
    assert_eq!(handle(&deps, &op).await.unwrap()["repair"], true);
    assert_eq!(mem.stops().len(), 1);
    // A machine that cannot be stopped plans no session beside it.
    let mem = refused(&head);
    mem.fail("stop", RunSessionError::Unavailable("down".into()));
    assert!(handle(&mem.deps(), &op).await.is_err());
}

#[tokio::test]
async fn i1527_a_session_that_takes_over_has_no_open_report() {
    let head = repair::sha('a');
    let mem = refused(&head);
    handle(&mem.deps(), &repair::plan_repair(&head))
        .await
        .unwrap();
    call(&mem, json!({"op": "start-session", "runId": RUN, "taskToken": "t2", "staged": staged(), "slice": 2, "reportAfter": true}))
        .await
        .unwrap();
    let agent = mem.agent().unwrap();
    assert_eq!(
        (agent.session_generation, agent.report_open),
        (Some(2), false)
    );
}

#[tokio::test]
async fn i1527_a_run_that_ends_blocked_stops_the_machine_before_anything_else() {
    let mem = refused(&repair::sha('a'));
    mem.fail(
        "set_run_status",
        RunSessionError::Unavailable("down".into()),
    );
    let op = json!({"op": "mark-blocked", "runId": RUN, "state": {"failure": {"Error": "Refused", "Cause": "no"}}});
    assert!(call(&mem, op.clone()).await.is_err());
    assert_eq!(mem.stops().len(), 1);
    call(&mem, op).await.unwrap();
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    assert!(mem.agent().unwrap().creds.unwrap().revoked);
}

/// The payloads of `finalize` and `add-report` of a run whose report was stored, taken from a walk; and the run as it was before each.
async fn payloads() -> (Value, Value) {
    let mut w = World::new(&asked(repo_target()), Report::Stored);
    walked(&mut w);
    (
        w.called("finalize")[0].clone(),
        w.called("add-report")[0].clone(),
    )
}

/// The run up to `finalize`.
fn before_finalize() -> Mem {
    let mem = asked(repo_target());
    let mut w = World::new(&mem, Report::Stored);
    w.broken = Some("finalize");
    let mut def = direct_definition();
    def["States"]["Finalize"]["Catch"][0]["Next"] = json!("RunMachineFailed");
    def["States"]["RunMachineFailed"]["CausePath"] = json!("$.failure.Cause");
    walk(&def, json!({"runId": RUN}), &mut w);
    mem
}

#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_call_that_ends_after_any_write_is_asked_again_and_tells_nothing_twice() {
    let (finalize, add_report) = payloads().await;
    for call_that_fails in ["set_run_status", "close_messages", "run_completed"] {
        let mem = before_finalize();
        mem.fail(call_that_fails, RunSessionError::Unavailable("down".into()));
        assert!(
            call(&mem, finalize.clone()).await.is_err(),
            "{call_that_fails}"
        );
        call(&mem, finalize.clone()).await.unwrap();
        let told = |t: &str| mem.event_types().iter().filter(|e| *e == t).count();
        assert_eq!(
            (told("delivery.ready"), told("run.completed")),
            (1, 1),
            "{call_that_fails}"
        );
        assert_eq!(mem.stops().len(), 0, "{call_that_fails}");
    }
    let mut answers = Vec::new();
    for call_that_fails in ["stop", "release_instances_slot", "end_agent", "put", ""] {
        let mem = before_finalize();
        call(&mem, finalize.clone()).await.unwrap();
        World::new(&mem, Report::Stored).report_complete(true);
        if !call_that_fails.is_empty() {
            mem.fail(call_that_fails, RunSessionError::Unavailable("down".into()));
            assert!(
                call(&mem, add_report.clone()).await.is_err(),
                "{call_that_fails}"
            );
        }
        answers.push(call(&mem, add_report.clone()).await.unwrap());
        // Asked once more, with everything done: the same answer, so the same zip and the same comment.
        answers.push(call(&mem, add_report.clone()).await.unwrap());
        assert_eq!(copy(&mem).steps.len(), 1, "{call_that_fails}");
    }
    assert!(answers.iter().all(|a| a == &answers[0]), "{answers:?}");
}

/// Every way out of the states behind `Finalize` passes `AddReport`, whose first act is the stop, or fails the execution, which the reaper sees.
#[test]
fn i1527_every_path_behind_finalize_stops_the_machine_or_fails_the_execution() {
    let def = direct_definition();
    let st = &def["States"];
    let to = |name: &str| -> Vec<String> {
        let s = &st[name];
        let lists = ["Catch", "Choices"]
            .iter()
            .filter_map(|k| s[*k].as_array())
            .flatten();
        let all = lists.map(|x| &x["Next"]).chain([&s["Next"], &s["Default"]]);
        all.filter_map(|n| n.as_str().map(str::to_string)).collect()
    };
    assert_eq!(
        st["ReportFollows"]["Choices"][0]["Variable"],
        "$.completed.result.reportFollows"
    );
    assert_eq!(to("ReportFollows")[0], "AwaitReport");
    assert_eq!(st["AwaitReport"]["HeartbeatSeconds"], 600);
    assert_eq!(to("AwaitReport"), ["AddReport", "AddReport"]);
    assert_eq!(to("AddReport"), ["RunMachineFailed", "PackageReport"]);
    assert_eq!(st["RunMachineFailed"]["Type"], "Fail");
    assert_eq!(
        st["StartSession"]["Parameters"]["Payload"]["reportAfter"],
        true
    );
}
