//! Issue 1544: a run whose repository holds the most open pull requests CodeCommit allows says so once, with the way out: the card of
//! `ham watch` and `ham pull` and the line of `ham runs`. `ham doctor` warns before it is full, and `ham pr close` closes old pull requests of
//! ended runs, only with `--yes`.
#![allow(clippy::unwrap_used)]

use crate::home::{ham, home, new_run, text};
use crate::support::{self, Fake};

use ham::api::{Api, Retry};
use ham::backends::{Backends, BoxBuild};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham::output::CmdOutput;
use ham_core::backends::BackendDef;
use ham_core::command::parse;
use ham_core::config::Config;
use ham_core::delivery_problem::line;
use harness_protocol::delivery_problem::of_failure;
use harness_protocol::envelope::EventType;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the delivery says of the run's repository, after the note that the branch was pushed.
fn sentence(run: &str) -> String {
    format!(
        "cc:hamh-e2e-app holds the most open pull requests CodeCommit allows (1,000) and the branch harness/{run} holds the work: close old ones"
    )
}

#[tokio::test]
async fn i1544_ham_pull_says_a_full_repository_once() {
    let fake = Fake::start_with(false).await;
    let run = new_run(&fake, "i1544-pull").await;
    let reason = format!("the branch harness/{run} was pushed; {}", sentence(&run));
    let (id, sha) = fake.mem.deliverable(&run, support::zip_bytes(3000));
    let status = json!({"status": "complete", "phase": "delivering"});
    fake.mem.harness(&run, EventType::GoalStatus, status);
    let problem = of_failure(&run, &reason);
    fake.mem.harness(
        &run,
        EventType::DeliveryReady,
        json!({"artifactId": id, "sha256": sha, "sizeBytes": 3000, "deliveryProblem": problem}),
    );
    fake.mem.harness(
        &run,
        EventType::RunCompleted,
        json!({"status": "complete", "outcome": "reported_done", "label": "Cline reported done",
            "detail": format!("pull request not opened: {reason}")}),
    );
    let o = ham(&home(&fake, "i1544-pull"), &["pull", &run]).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}{}", text(&o.stderr));
    assert_eq!(out.matches(&sentence(&run)).count(), 1, "{out}");
}

#[test]
fn i1544_the_line_of_ham_runs_names_the_branch_once() {
    let run = "01K6A0000000000000000014Q3";
    let reason = format!("the branch harness/{run} was pushed; {}", sentence(run));
    assert_eq!(
        line(&of_failure(run, &reason)),
        format!(
            "Delivered as a zip; the pull request was not opened: {}.",
            sentence(run)
        )
    );
}

// ---- the client's own calls of CodeCommit: `ham doctor` and `ham pr close` --------------------------------------------------------

const DAY: i64 = 86_400;
/// Runs of the caller: ended, still at work; a run of another person; a run this stage does not know.
const ENDED: &str = "01M5A00000000000000000D001";
const WORKS: &str = "01M5A00000000000000000W001";
const OTHERS: &str = "01M5A00000000000000000P001";
const UNKNOWN: &str = "01M5A00000000000000000X001";

/// A stage with the allowlist cc:hamh-e2e-app (or `repo`) and cc:hamh-e2e-gone (a repository someone deleted), and the CodeCommit of its account.
#[derive(Default)]
struct Plane {
    /// The repository in place of cc:hamh-e2e-app, when it is not empty.
    repo: &'static str,
    /// How many calls of CodeCommit fail on the network before one arrives.
    drops: AtomicU32,
    /// Those calls are throttled, in place of a network error.
    busy: bool,
    /// CodeCommit never answers.
    silent: bool,
    /// The pull request that someone closes just before `ham` does.
    raced: &'static str,
    /// The open pull requests of cc:hamh-e2e-app: the id, the source branch and the age in days.
    open: Vec<(String, String, i64)>,
    /// The operation the caller's role may not use.
    denied: Option<&'static str>,
    /// How many pull requests are closed before a close is refused; 0 for no limit.
    closes: usize,
    /// What the list of cc:hamh-e2e-gone is refused with; empty for a repository that is gone.
    second: &'static str,
    operator: bool,
    /// How long CodeCommit takes for an answer.
    takes: Duration,
    /// How long the stage takes for its allowlist.
    lists: Duration,
    /// More repositories of the allowlist, each without an open pull request unless `others_old` says more.
    others: usize,
    /// Each of them holds the old pull request `1` of an ended run.
    others_old: bool,
    closed: Mutex<Vec<String>>,
}

impl Plane {
    fn repo(&self) -> &str {
        if self.repo.is_empty() {
            "hamh-e2e-app"
        } else {
            self.repo
        }
    }
}

fn answer(status: u16, body: Value) -> Response {
    Response {
        status,
        body: body.to_string().into_bytes(),
        ..Response::default()
    }
}

fn now() -> i64 {
    i64::try_from(ham::doctor::unix_now()).unwrap()
}

impl ControlPlane for Plane {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let run = |id: &str, status: &str| {
            let summary = json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
                "createdAt": "2026-10-20T12:41:03Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/r"});
            answer(
                200,
                json!({"summary": summary, "tokensUsed": 0, "costUsd": 0.0}),
            )
        };
        let (admin, id) = match path.strip_prefix("/v1/admin/runs/") {
            Some(id) => (true, id),
            None => (false, path.strip_prefix("/v1/runs/").unwrap_or_default()),
        };
        Ok(match (admin, id) {
            _ if path == "/v1/repos" => {
                tokio::time::sleep(self.lists).await;
                let entry = |t: &str| json!({"target": t, "addedBy": "a", "addedAt": "2026-01-01T00:00:00Z"});
                let mut repos = vec![
                    entry("cc:hamh-e2e-gone"),
                    entry(&format!("cc:{}", self.repo())),
                ];
                repos.extend((0..self.others).map(|i| entry(&format!("cc:hamh-e2e-other-{i}"))));
                answer(200, json!({"repos": repos}))
            }
            (_, ENDED) => run(ENDED, "complete"),
            (_, WORKS) => run(WORKS, "active"),
            (true, OTHERS) if self.operator => run(OTHERS, "blocked"),
            (true, _) if !self.operator => {
                answer(403, json!({"code": "not-an-operator", "message": "no"}))
            }
            _ => answer(404, json!({"code": "not-found", "message": "no run"})),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("no download")
    }

    async fn codecommit(
        &self,
        _target: Option<&str>,
        operation: &str,
        input: &Value,
    ) -> Option<Result<Response, TransportError>> {
        let refused = |code: &str| {
            let said = "User is not authorized to perform this\u{1b}[31m";
            answer(400, json!({"__type": code, "message": said}))
        };
        if self.silent {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(self.takes).await;
        let dropped = |n: u32| n.checked_sub(1);
        let (set, get) = (Ordering::SeqCst, Ordering::SeqCst);
        if self.drops.fetch_update(set, get, dropped).is_ok() {
            let busy = json!({"__type": "ThrottlingException"});
            return Some(match self.busy {
                true => Ok(answer(400, busy)),
                false => Err(TransportError::Network("reset".into())),
            });
        }
        if self.denied == Some(operation) {
            return Some(Ok(refused(
                "com.amazon.coral.service#AccessDeniedException",
            )));
        }
        let id = input["pullRequestId"].as_str().unwrap_or_default();
        Some(Ok(match operation {
            "ListPullRequests" if input["repositoryName"] == "hamh-e2e-gone" => {
                if self.second == "silent" {
                    std::future::pending::<()>().await;
                }
                refused(if self.second.is_empty() {
                    "RepositoryDoesNotExistException"
                } else {
                    self.second
                })
            }
            "ListPullRequests"
                if input["repositoryName"]
                    .as_str()
                    .is_some_and(|n| n.starts_with("hamh-e2e-other-")) =>
            {
                // The later a repository stands in the allowlist, the sooner it answers.
                let name = input["repositoryName"].as_str().unwrap_or_default();
                let place = name.rsplit('-').next().and_then(|n| n.parse().ok());
                let after = self.others.saturating_sub(place.unwrap_or(0));
                tokio::time::sleep(Duration::from_millis(after as u64)).await;
                let ids: &[&str] = if self.others_old { &["1"] } else { &[] };
                answer(200, json!({"pullRequestIds": ids}))
            }
            // A repository of another account is none of this caller's.
            "ListPullRequests" if input["repositoryName"] != self.repo() => {
                refused("AccessDeniedException")
            }
            // Two pages; the second one is asked for with the token of the first.
            "ListPullRequests" => {
                assert_eq!(input["pullRequestStatus"], "OPEN");
                let ids: Vec<&String> = self.open.iter().map(|(id, _, _)| id).collect();
                let (first, second) = ids.split_at(ids.len() / 2);
                match input.get("nextToken").and_then(Value::as_str) {
                    None => answer(200, json!({"pullRequestIds": first, "nextToken": "p2"})),
                    Some(t) => {
                        assert_eq!(t, "p2");
                        answer(200, json!({"pullRequestIds": second}))
                    }
                }
            }
            "GetPullRequest" => {
                let (_, branch, days) = self.open.iter().find(|(i, _, _)| i == id).unwrap();
                let created = now() - days * DAY - 60;
                answer(
                    200,
                    json!({"pullRequest": {"pullRequestId": id, "creationDate": created as f64 + 0.5, "pullRequestStatus": "OPEN",
                        "pullRequestTargets": [{"repositoryName": "hamh-e2e-app", "sourceReference": format!("refs/heads/{branch}")}]}}),
                )
            }
            "UpdatePullRequestStatus" => {
                assert_eq!(
                    *input,
                    json!({"pullRequestId": id, "pullRequestStatus": "CLOSED"})
                );
                if self.raced == id {
                    return Some(Ok(refused("InvalidPullRequestStatusUpdateException")));
                }
                let mut closed = self.closed.lock().unwrap();
                if self.closes > 0 && closed.len() == self.closes {
                    return Some(Ok(refused("EncryptionKeyDisabledException")));
                }
                closed.push(id.to_string());
                answer(200, json!({"pullRequest": {"pullRequestId": id}}))
            }
            other => panic!("no such operation here: {other}"),
        }))
    }
}

async fn run(plane: Plane, args: &[&str]) -> (CmdOutput, Vec<String>) {
    let plane = Arc::new(plane);
    let out = run_on(plane.clone(), args).await;
    let closed = plane.closed.lock().unwrap().clone();
    (out, closed)
}

async fn run_on<P: ControlPlane>(plane: Arc<P>, args: &[&str]) -> CmdOutput {
    let api = Api::new(plane).with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(1),
    });
    let downloads = std::env::temp_dir();
    run_captured(
        &parse(args).unwrap(),
        &ExecContext {
            api: &api,
            cfg: &Config::default(),
            downloads: &downloads,
            chunk: 16 << 20,
            env: &|_: &str| None,
            stdin: None,
        },
    )
    .await
}

fn full(n: usize) -> Plane {
    Plane {
        open: (0..n)
            .map(|i| (i.to_string(), "topic".to_string(), 1))
            .collect(),
        ..Plane::default()
    }
}

#[tokio::test]
async fn i1544_doctor_warns_from_900_open_pull_requests_on() {
    for (n, level) in [(899, "PASS"), (900, "WARN")] {
        let (o, _) = run(full(n), &["doctor"]).await;
        let out = o.stdout_text();
        let line = out
            .lines()
            .find(|l| l.contains(" open-pull-requests "))
            .unwrap_or_else(|| panic!("no line:\n{out}"));
        assert!(line.starts_with(level), "{line}");
        let count = format!("cc:hamh-e2e-app holds {n} of the 1,000");
        assert!(line.contains(&count), "{line}");
        assert_eq!(line.contains("ham pr close"), n == 900, "{line}");
    }
}

#[tokio::test]
async fn i1544_doctor_names_the_permission_it_lacks_and_does_not_fail_for_it() {
    let plane = Plane {
        denied: Some("ListPullRequests"),
        ..full(3)
    };
    let (o, _) = run(plane, &["doctor", "--json"]).await;
    let v: Value = serde_json::from_str(&o.stdout_text()).unwrap();
    let checks = v["checks"].as_array().unwrap();
    let c = checks
        .iter()
        .find(|c| c["name"] == "open-pull-requests")
        .unwrap_or_else(|| panic!("no line: {v}"));
    assert_eq!(c["level"], "pass", "{c}");
    let said = c["detail"].as_str().unwrap();
    assert!(said.contains("codecommit:ListPullRequests"), "{said}");
}

#[tokio::test]
async fn i1544_doctor_warns_of_a_full_repository_beside_one_it_cannot_read() {
    let plane = Plane {
        second: "EncryptionKeyDisabledException",
        ..full(1_000)
    };
    let (o, _) = run(plane, &["doctor"]).await;
    let out = o.stdout_text();
    let want = "WARN open-pull-requests cc:hamh-e2e-app holds 1000 of the 1,000";
    assert!(out.contains(want), "{out}");
}

#[tokio::test(start_paused = true)]
async fn i1544_doctor_warns_of_a_full_repository_beside_one_that_does_not_answer() {
    let plane = Plane {
        second: "silent",
        ..full(900)
    };
    let (o, _) = run(plane, &["doctor"]).await;
    let out = o.stdout_text();
    for want in [
        "WARN open-pull-requests cc:hamh-e2e-app holds 900 of the 1,000",
        "cc:hamh-e2e-gone was not counted: no answer in 20 s",
    ] {
        assert!(out.contains(want), "{want}: {out}");
    }
}

#[tokio::test]
async fn i1544_doctor_says_how_many_repositories_it_could_not_count() {
    let plane = Plane {
        denied: Some("ListPullRequests"),
        ..full(3)
    };
    let (o, _) = run(plane, &["doctor"]).await;
    let out = o.stdout_text();
    assert!(out.contains("; 1 more was not counted"), "{out}");
}

/// Old pull requests of an ended run, a run at work, another person's run, a run the stage does not know and a branch that is no run's, and a
/// young one of the ended run.
fn mixed() -> Plane {
    let harness = |id: &str| format!("harness/{id}");
    Plane {
        open: vec![
            ("1".into(), harness(ENDED), 40),
            ("2".into(), harness(WORKS), 40),
            ("3".into(), harness(OTHERS), 40),
            ("4".into(), harness(UNKNOWN), 40),
            ("5".into(), "feature/x".into(), 40),
            ("6".into(), harness(ENDED), 29),
        ],
        ..Plane::default()
    }
}

#[tokio::test]
async fn i1544_pr_close_without_yes_lists_and_changes_nothing() {
    let (o, closed) = run(mixed(), &["pr", "close", "--older-than", "30"]).await;
    let out = o.stdout_text();
    assert_eq!((o.code, closed), (0, vec![]), "{out}");
    let rows: Vec<&str> = out.lines().filter(|l| l.contains("harness/0")).collect();
    assert_eq!(rows.len(), 1, "{out}");
    for word in ["cc:hamh-e2e-app", " 1 ", ENDED] {
        assert!(rows[0].contains(word), "{word}: {out}");
    }
    assert!(
        out.contains("nothing was closed") && out.contains("--yes"),
        "{out}"
    );
    assert!(
        out.contains("3 more"),
        "the ones left out are counted: {out}"
    );
}

#[tokio::test]
async fn i1544_pr_close_with_yes_closes_the_old_ones_of_ended_runs_only() {
    let args = ["pr", "close", "--older-than", "30", "--yes"];
    let (o, closed) = run(mixed(), &args).await;
    assert_eq!((o.code, closed), (0, vec!["1".to_string()]), "{o:?}");
    // An operator reads every run of the stage, so the pull request of another person's ended run is closed too.
    let plane = Plane {
        operator: true,
        ..mixed()
    };
    let args = [&args[..], &["--repo", "cc:hamh-e2e-app", "--json"]].concat();
    let (o, closed) = run(plane, &args).await;
    assert_eq!(closed, ["1", "3"], "{o:?}");
    let v: Value = serde_json::from_str(&o.stdout_text()).unwrap();
    let rows = v["pullRequests"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{v}");
    assert_eq!(rows[1]["runId"], OTHERS, "{v}");
    assert_eq!(rows[1]["closed"], true, "{v}");
    assert_eq!(v["leftOpen"], 2, "{v}");
}

#[tokio::test]
async fn i1544_pr_close_says_in_one_sentence_what_the_role_lacks() {
    for op in [
        "ListPullRequests",
        "GetPullRequest",
        "UpdatePullRequestStatus",
    ] {
        let plane = Plane {
            denied: Some(op),
            ..mixed()
        };
        let (o, closed) = run(plane, &["pr", "close", "--older-than", "30", "--yes"]).await;
        let err = o.stderr_text();
        assert_eq!((o.code, closed), (1, vec![]), "{op}: {err}");
        assert_eq!(err.lines().count(), 1, "{op}: {err}");
        assert!(err.contains(&format!("codecommit:{op}")), "{op}: {err}");
        // A refused read names its repository; a refused list names whichever repository answered first.
        let named = match op {
            "ListPullRequests" => "ham: cc:hamh-e2e-",
            "GetPullRequest" => "ham: cc:hamh-e2e-app: ",
            _ => "ham: ",
        };
        assert!(err.starts_with(named), "{op}: {err}");
    }
}

#[tokio::test]
async fn i1544_a_close_that_stops_half_way_says_in_json_what_it_closed() {
    let plane = Plane {
        operator: true,
        closes: 1,
        ..mixed()
    };
    let args = ["pr", "close", "--older-than", "30", "--yes", "--json"];
    let (o, closed) = run(plane, &args).await;
    assert_eq!((o.code, closed), (1, vec!["1".to_string()]), "{o:?}");
    let err = o.stderr_text();
    assert!(
        !err.contains('\u{1b}'),
        "cleaned like every API string: {err:?}"
    );
    let out = o.stdout_text();
    let lines: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let rows = lines[0]["pullRequests"]
        .as_array()
        .unwrap_or_else(|| panic!("{out}"));
    assert_eq!(rows[0]["closed"], true, "{out}");
    assert_eq!(rows[1]["closed"], false, "{out}");
    assert!(lines[1]["error"].is_object(), "{out}");
}

/// Someone closed the pull request between the list and the close: it is closed, as asked, and the others are closed too.
#[tokio::test]
async fn i1544_a_pull_request_that_someone_closed_meanwhile_stops_nothing() {
    let plane = Plane {
        operator: true,
        raced: "1",
        ..mixed()
    };
    let (o, closed) = run(plane, &["pr", "close", "--older-than", "30", "--yes"]).await;
    assert_eq!((o.code, closed), (0, vec!["3".to_string()]), "{o:?}");
}

#[tokio::test]
async fn i1544_a_call_of_codecommit_that_drops_is_made_again() {
    for busy in [false, true] {
        let plane = Plane {
            drops: AtomicU32::new(1),
            busy,
            ..mixed()
        };
        let (o, _) = run(plane, &["pr", "close", "--older-than", "30"]).await;
        assert_eq!(o.code, 0, "throttled {busy}: {o:?}");
    }
}

/// A full repository means hundreds of calls, and CodeCommit slows them down for longer than the tries of one call last.
#[tokio::test(start_paused = true)]
async fn i1544_pr_close_goes_on_when_codecommit_slows_it_down_for_a_minute() {
    let plane = Plane {
        drops: AtomicU32::new(60),
        busy: true,
        ..mixed()
    };
    let (o, closed) = run(plane, &["pr", "close", "--older-than", "30", "--yes"]).await;
    let err = o.stderr_text();
    assert_eq!(o.code, 0, "{}{err}", o.stdout_text());
    assert!(!closed.is_empty(), "{}", o.stdout_text());
    assert_eq!(
        err.matches("CodeCommit asks to slow down").count(),
        1,
        "{err}"
    );
}

#[tokio::test]
async fn i1544_a_repository_that_cannot_be_listed_is_named() {
    let plane = Plane {
        second: "EncryptionKeyDisabledException",
        ..mixed()
    };
    let (o, closed) = run(plane, &["pr", "close", "--older-than", "30", "--yes"]).await;
    let err = o.stderr_text();
    assert_eq!((o.code, closed), (1, vec![]), "{err}");
    assert!(err.contains("cc:hamh-e2e-gone"), "{err}");
}

#[tokio::test(start_paused = true)]
async fn i1544_doctor_ends_when_codecommit_does_not_answer() {
    let plane = Plane {
        silent: true,
        ..Plane::default()
    };
    let (o, _) = run(plane, &["doctor"]).await;
    let out = o.stdout_text();
    let line = out.lines().find(|l| l.contains(" open-pull-requests "));
    let line = line.unwrap_or_else(|| panic!("no line: {out}"));
    assert!(line.starts_with("PASS"), "{line}");
    assert!(
        line.contains("was not counted: no answer in 20 s"),
        "{line}"
    );
}

/// The set of backends is what the binary runs on: each backend's own repositories are counted in its own account, and a close that names no
/// backend reaches none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1544_with_several_backends_each_account_counts_its_own_repositories() {
    let spare = Plane {
        repo: "hamh-e2e-spare",
        ..full(3)
    };
    let planes = Mutex::new(vec![("work", full(900)), ("spare", spare)]);
    let factory = move |d: BackendDef| -> BoxBuild<Plane> {
        let mut left = planes.lock().unwrap();
        let i = left.iter().position(|(a, _)| *a == d.alias).unwrap();
        let plane = left.remove(i).1;
        Box::pin(async move { Ok(plane) })
    };
    let defs = ["work", "spare"].map(|alias| BackendDef {
        alias: alias.into(),
        api_endpoint: Some(format!("https://{alias}.example/direct")),
        region: None,
        aws_profile: None,
        customer_content: false,
    });
    let set = Backends::connect(defs.to_vec(), None, factory).await;
    let set = Arc::new(set.unwrap());
    let out = run_on(set.clone(), &["doctor"]).await.stdout_text();
    for want in [
        "WARN open-pull-requests work: cc:hamh-e2e-app holds 900 ",
        "PASS open-pull-requests spare: cc:hamh-e2e-spare holds 3 ",
    ] {
        assert!(out.contains(want), "{want}:\n{out}");
    }
    assert!(!out.contains("was not counted"), "{out}");
    let o = run_on(set, &["pr", "close", "--older-than", "0", "--yes"]).await;
    assert_eq!(o.code, 1, "{o:?}");
    assert!(o.stderr_text().contains("--backend"), "{o:?}");
}

/// Issue 1541: a stage with many repositories keeps the command busy for minutes. It says so on standard error, and reads several at once.
#[tokio::test(start_paused = true)]
async fn i1541_pr_close_says_that_it_works_and_reads_several_repositories_at_once() {
    let plane = Plane {
        takes: Duration::from_secs(6),
        others: 10,
        ..mixed()
    };
    let began = tokio::time::Instant::now();
    let args = ["pr", "close", "--older-than", "30", "--yes", "--json"];
    let (o, closed) = run(plane, &args).await;
    let took = began.elapsed().as_secs();
    let err = o.stderr_text();
    assert_eq!((o.code, closed), (0, vec!["1".to_string()]), "{o:?}");
    assert!(err.contains("ham: still working: "), "no word: {err:?}");
    assert!(err.contains("; repositories left: 1\n"), "{err}");
    assert!(err.lines().count() <= 6, "{err}");
    // 12 lists of 6 s and a second page, and 6 reads of one repository: one after the other that is 114 s.
    assert!(took < 70, "{took} s");
}

/// Issue 1541: until the allowlist is read nobody knows how many repositories are left, so the word names the list and no count.
#[tokio::test(start_paused = true)]
async fn i1541_pr_close_says_that_the_allowlist_is_being_read() {
    let plane = Plane {
        lists: Duration::from_secs(25),
        ..mixed()
    };
    let (o, _) = run(plane, &["pr", "close", "--older-than", "30", "--json"]).await;
    let word = "ham: still working: the list of repositories is being read\n";
    assert_eq!(o.stderr_text(), word.repeat(2));
}

/// Issue 1541: the word goes on while it closes, which takes as long.
#[tokio::test(start_paused = true)]
async fn i1541_pr_close_says_how_many_it_closed_while_it_closes() {
    let plane = Plane {
        takes: Duration::from_secs(11),
        operator: true,
        ..mixed()
    };
    let args = ["pr", "close", "--older-than", "30", "--yes", "--json"];
    let (o, closed) = run(plane, &args).await;
    let err = o.stderr_text();
    assert_eq!(closed.len(), 2, "{err}");
    assert!(err.contains("closed: 1"), "{err}");
}

/// Issue 1541: with more repositories than are counted at once, the next one starts as soon as one ends.
#[tokio::test(start_paused = true)]
async fn i1541_doctor_counts_the_next_repository_as_soon_as_one_ends() {
    let plane = Plane {
        second: "silent",
        takes: Duration::from_millis(10),
        others: 20,
        ..full(3)
    };
    let (o, _) = run(plane, &["doctor"]).await;
    let out = o.stdout_text();
    assert!(
        out.contains("cc:hamh-e2e-gone was not counted: no answer in 20 s"),
        "{out}"
    );
    assert!(!out.contains("more were not counted"), "{out}");
}

/// Pins what stays (issue 1541): read at once, the pull requests are still told in the order of the allowlist.
#[tokio::test(start_paused = true)]
async fn i1541_pr_close_tells_the_pull_requests_in_the_order_of_the_allowlist() {
    let plane = Plane {
        others: 20,
        others_old: true,
        ..mixed()
    };
    let args = ["pr", "close", "--older-than", "30", "--json"];
    let (o, _) = run(plane, &args).await;
    let v: Value = serde_json::from_str(&o.stdout_text()).unwrap();
    let rows = v["pullRequests"].as_array().unwrap().iter();
    let named: Vec<&str> = rows.map(|r| r["repository"].as_str().unwrap()).collect();
    let others = (0..20).map(|i| format!("hamh-e2e-other-{i}"));
    let want: Vec<String> = std::iter::once("hamh-e2e-app".to_string())
        .chain(others)
        .collect();
    assert_eq!(named, want);
    assert_eq!(v["leftOpen"], 3, "{v}");
}
