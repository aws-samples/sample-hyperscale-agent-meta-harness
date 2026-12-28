//! Issue 1361: the operator's read-only view of every run of the stage. `GET /v1/admin/runs` answers one page of the runs of every owner
//! (one Scan of index GSI1, a page token bound to the caller) and `GET /v1/admin/runs/{runId}` answers the detail `GET /v1/runs/{runId}`
//! gives the run's owner. Both are for `OPERATOR_PRINCIPALS` only: any other caller gets 403 `not-an-operator` before the store is read.
//! Every other route keeps per-caller isolation, operators included: an operator who reads a run here still gets 404 on the owner's
//! routes, its cancel and its resume.
#![allow(clippy::unwrap_used)]

use control_api::handler::{
    Blobs, DeployedAs, Deps, Execution, RunUsage, Store, StoreError, V1Request, handle_logged,
};
use harness_protocol::api::v1::DownloadUrlResponse;
use harness_protocol::envelope::Envelope;
use harness_protocol::store::{ArtifactItem, ControlItem, GoalItem, IdempotencyItem, RunItem};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::Duration;

/// The operator's laptop: a session of the role Admin, which the stage's operator pattern covers.
const OPERATOR: &str = "arn:aws:sts::111122223333:assumed-role/Admin/operator";
/// Another session of the role Admin: an operator too, and the owner of runs of its own.
const OTHER_ADMIN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/someone";
/// The coordinator that starts runs from a verifier machine: owns runs, is no operator.
const VERIFIER: &str = "arn:aws:sts::111122223333:assumed-role/verifier/coordinator";
/// A caller outside every operator pattern.
const NOT_OPERATOR: &str = "arn:aws:sts::111122223333:assumed-role/hamh-live-e2e-other-principal/x";
const PATTERN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/*";
const BUCKET: &str = "hamh-live-harness-111122223333";
/// The fake's page: small, so a list of a few runs takes several pages.
const PAGE: usize = 2;

/// A ULID built from a counter.
fn ulid(n: u64) -> String {
    const C: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut rest = Vec::new();
    let mut v = n;
    for _ in 0..16 {
        rest.push(C[(v % 32) as usize] as char);
        v /= 32;
    }
    rest.reverse();
    format!("01M9NQ263G{}", rest.into_iter().collect::<String>())
}

/// The stage's table as these routes see it, with every store, blob and execution call recorded.
#[derive(Default)]
struct Stage {
    runs: Mutex<BTreeMap<String, RunItem>>,
    goals: Mutex<BTreeMap<String, GoalItem>>,
    controls: Mutex<Vec<ControlItem>>,
    calls: Mutex<Vec<String>>,
}

impl Stage {
    fn log(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    /// A finished run of `owner`, created `n` minutes after the first, with its start tags and its prompt.
    fn add(&self, n: u64, owner: &str, tags: &[&str]) -> String {
        let id = ulid(n);
        let run: RunItem = serde_json::from_value(json!({
            "runId": id, "ownerPrincipalArn": owner, "promptSha256": "cd".repeat(32),
            "target": {"mode": "s3-only"}, "status": "complete", "phase": "green",
            "enginePolicyVersion": 1, "createdAt": format!("2026-12-10T09:{n:02}:00Z"), "version": 3,
            "startTags": tags
        }))
        .unwrap();
        let goal: GoalItem = serde_json::from_value(json!({
            "runId": id, "objective": format!("Prompt of run {n} by {owner}"), "requirements": [],
            "specSha256": "", "acceptanceSha256": "", "status": "complete", "phase": "green", "version": 1
        }))
        .unwrap();
        self.runs.lock().unwrap().insert(id.clone(), run);
        self.goals.lock().unwrap().insert(id.clone(), goal);
        id
    }

    /// One page of every owner's Run items as a Scan of GSI1 hands them out: in the index's own order (by owner, not by time), `PAGE` at a
    /// time, and a token that names the caller it was issued to; a token of another caller is refused.
    fn scan_page(
        &self,
        caller: &str,
        next: Option<&str>,
    ) -> Result<(Vec<RunItem>, Option<String>), StoreError> {
        self.log(format!("scan_runs {}", next.unwrap_or("-")));
        let mut all: Vec<RunItem> = self.runs.lock().unwrap().values().cloned().collect();
        all.sort_by(|a, b| {
            (&a.owner_principal_arn, &a.run_id).cmp(&(&b.owner_principal_arn, &b.run_id))
        });
        let start = match next {
            None => 0,
            Some(t) => {
                let (who, at) = t.rsplit_once('|').ok_or(StoreError::BadCursor)?;
                if who != caller {
                    return Err(StoreError::BadCursor);
                }
                at.parse::<usize>().map_err(|_| StoreError::BadCursor)?
            }
        };
        let page: Vec<RunItem> = all.iter().skip(start).take(PAGE).cloned().collect();
        let end = start + page.len();
        Ok((page, (end < all.len()).then(|| format!("{caller}|{end}"))))
    }
}

impl Store for &Stage {
    async fn decisions_of(
        &self,
        _: &str,
    ) -> Result<Option<harness_protocol::decisions::DecisionsItem>, StoreError> {
        Ok(None)
    }
    async fn claim_idempotency(&self, c: &IdempotencyItem) -> Result<IdempotencyItem, StoreError> {
        self.log("claim_idempotency");
        Ok(c.clone())
    }
    async fn create_run(
        &self,
        _run: &RunItem,
        _goal: &GoalItem,
        _created: &Envelope,
    ) -> Result<(), StoreError> {
        self.log("create_run");
        Err(StoreError::Unavailable(
            "this stage starts no run here".into(),
        ))
    }
    async fn get_run(&self, run_id: &str) -> Result<Option<RunItem>, StoreError> {
        self.log(format!("get_run {run_id}"));
        Ok(self.runs.lock().unwrap().get(run_id).cloned())
    }
    async fn get_root_goal(&self, run_id: &str) -> Result<Option<GoalItem>, StoreError> {
        self.log(format!("get_root_goal {run_id}"));
        Ok(self.goals.lock().unwrap().get(run_id).cloned())
    }
    async fn list_runs(
        &self,
        owner: &str,
        next: Option<&str>,
    ) -> Result<(Vec<RunItem>, Option<String>), StoreError> {
        self.log(format!("list_runs {owner}"));
        assert_eq!(next, None);
        let mut out: Vec<RunItem> = self
            .runs
            .lock()
            .unwrap()
            .values()
            .filter(|r| r.owner_principal_arn == owner)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.run_id.cmp(&a.run_id));
        Ok((out, None))
    }
    async fn scan_runs(
        &self,
        caller: &str,
        next: Option<&str>,
    ) -> Result<(Vec<RunItem>, Option<String>), StoreError> {
        self.scan_page(caller, next)
    }
    async fn events(
        &self,
        run_id: &str,
        _shard: u8,
        _after: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        self.log(format!("events {run_id}"));
        Ok(Vec::new())
    }
    async fn list_artifacts(&self, run_id: &str) -> Result<Vec<ArtifactItem>, StoreError> {
        self.log(format!("list_artifacts {run_id}"));
        Ok(Vec::new())
    }
    async fn get_artifact(
        &self,
        run_id: &str,
        _artifact_id: &str,
    ) -> Result<Option<ArtifactItem>, StoreError> {
        self.log(format!("get_artifact {run_id}"));
        Ok(None)
    }
    async fn put_control(&self, control: &ControlItem) -> Result<(), StoreError> {
        self.log("put_control");
        self.controls.lock().unwrap().push(control.clone());
        Ok(())
    }
    async fn run_usage(&self, run_id: &str) -> Result<RunUsage, StoreError> {
        self.log(format!("run_usage {run_id}"));
        Ok(RunUsage::default())
    }
}

impl Blobs for &Stage {
    async fn put(&self, key: &str, _body: &[u8]) -> Result<String, StoreError> {
        self.log(format!("blob_put {key}"));
        Ok(format!("s3://{BUCKET}/{key}"))
    }
    fn bucket(&self) -> &str {
        BUCKET
    }
    async fn presign_get(
        &self,
        key: &str,
        _ttl: Duration,
    ) -> Result<DownloadUrlResponse, StoreError> {
        self.log(format!("presign_get {key}"));
        Err(StoreError::Unavailable("no download here".into()))
    }
}

impl Execution for &Stage {
    async fn start(&self, name: &str, _input: &Value) -> Result<(), StoreError> {
        self.log(format!("start {name}"));
        Ok(())
    }
    async fn deployment(&self) -> Result<DeployedAs, StoreError> {
        self.log("deployment");
        Ok(DeployedAs::default())
    }
}

fn deps(s: &Stage) -> Deps<&Stage, &Stage, &Stage> {
    Deps {
        store: s,
        blobs: s,
        execution: s,
        account: "111122223333".into(),
        operators: vec![PATTERN.into()],
        controllers: vec![],
        repo_names: Default::default(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    }
}

async fn call(
    s: &Stage,
    caller: &str,
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    headers: &[(&str, &str)],
) -> (u16, String) {
    let (out, _logs) = handle_logged(
        V1Request {
            method: method.into(),
            path: path.into(),
            caller_arn: Some(caller.into()),
            source_ip: None,
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            query: query
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            body: String::new(),
        },
        &deps(s),
    )
    .await;
    (out.status, out.body)
}

fn parsed(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or(Value::Null)
}

/// Five runs of three owners: three of the verifier, one of another Admin session and one of the operator itself.
fn stage() -> (Stage, Vec<String>) {
    let s = Stage::default();
    let ids = vec![
        s.add(1, VERIFIER, &["project:demo"]),
        s.add(2, OTHER_ADMIN, &[]),
        s.add(3, VERIFIER, &["project:demo", "nightly"]),
        s.add(4, OPERATOR, &[]),
        s.add(5, VERIFIER, &[]),
    ];
    (s, ids)
}

/// Every page of `GET /v1/admin/runs` for `caller`, followed until the list ends: the rows and the number of pages.
async fn every_page(s: &Stage, caller: &str) -> (Vec<Value>, usize) {
    let mut rows: Vec<Value> = Vec::new();
    let mut token: Option<String> = None;
    let mut pages = 0;
    loop {
        let query: Vec<(&str, &str)> = token
            .as_deref()
            .map(|t| vec![("nextToken", t)])
            .unwrap_or_default();
        let (status, body) = call(s, caller, "GET", "/v1/admin/runs", &query, &[]).await;
        assert_eq!(status, 200, "TRIGGER PRESENT: page {pages}: {body}");
        let page = parsed(&body);
        pages += 1;
        let runs = page["runs"].as_array().unwrap();
        assert!(runs.len() <= PAGE, "{page}");
        rows.extend(runs.iter().cloned());
        match page["nextToken"].as_str() {
            Some(t) => token = Some(t.to_string()),
            None => return (rows, pages),
        }
        assert!(pages < 10, "the pages never end");
    }
}

#[tokio::test]
async fn i1361_an_operator_lists_the_runs_of_every_owner_over_every_page() {
    let (s, ids) = stage();
    let (rows, pages) = every_page(&s, OPERATOR).await;
    assert!(pages >= 2, "the list took {pages} page(s)");
    let seen: BTreeSet<String> = rows
        .iter()
        .map(|r| r["runId"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(seen, ids.iter().cloned().collect::<BTreeSet<_>>());
    assert_eq!(rows.len(), ids.len(), "each run once: {rows:#?}");
    // Each row names its owner and carries the tags of its start.
    let runs = s.runs.lock().unwrap().clone();
    for r in &rows {
        let stored = &runs[r["runId"].as_str().unwrap()];
        assert_eq!(
            r["ownerPrincipalArn"],
            stored.owner_principal_arn.as_str(),
            "{r}"
        );
        let tags: Vec<String> = r["startTags"]
            .as_array()
            .map(|a| a.iter().map(|t| t.as_str().unwrap().to_string()).collect())
            .unwrap_or_default();
        assert_eq!(tags, stored.start_tags, "{r}");
    }
    let owners: BTreeSet<&str> = rows
        .iter()
        .map(|r| r["ownerPrincipalArn"].as_str().unwrap())
        .collect();
    assert_eq!(owners, BTreeSet::from([OPERATOR, OTHER_ADMIN, VERIFIER]));
    // The operator's own list is still its own: `GET /v1/runs` keeps per-caller isolation.
    let (status, body) = call(&s, OPERATOR, "GET", "/v1/runs", &[], &[]).await;
    assert_eq!(status, 200, "{body}");
    let own: Vec<String> = parsed(&body)["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["runId"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(own, vec![ids[3].clone()]);
}

#[tokio::test]
async fn i1361_an_operator_reads_another_owners_run_by_id_with_the_body_its_owner_gets() {
    let (s, ids) = stage();
    for id in [&ids[0], &ids[1]] {
        let owner = s.runs.lock().unwrap()[id.as_str()]
            .owner_principal_arn
            .clone();
        let (status, theirs) = call(&s, &owner, "GET", &format!("/v1/runs/{id}"), &[], &[]).await;
        assert_eq!(status, 200, "the owner reads the run: {theirs}");
        let (status, mine) = call(
            &s,
            OPERATOR,
            "GET",
            &format!("/v1/admin/runs/{id}"),
            &[],
            &[],
        )
        .await;
        assert_eq!(status, 200, "TRIGGER PRESENT: {mine}");
        assert_eq!(mine, theirs, "the operator reads the body the owner reads");
        let v = parsed(&mine);
        assert_eq!(v["summary"]["runId"], id.as_str());
        assert_eq!(v["summary"]["ownerPrincipalArn"], owner.as_str());
        assert!(
            v["objective"]
                .as_str()
                .unwrap()
                .starts_with("Prompt of run"),
            "{v}"
        );
    }
    // An id of no run and an id that is no ULID are both a 404.
    for id in [ulid(99), "not-a-run".to_string()] {
        let (status, body) = call(
            &s,
            OPERATOR,
            "GET",
            &format!("/v1/admin/runs/{id}"),
            &[],
            &[],
        )
        .await;
        assert_eq!(status, 404, "{id}: {body}");
        let e = parsed(&body);
        assert_eq!(e["code"], "not-found", "{body}");
        assert_eq!(e["message"], format!("no run {id}"), "{body}");
    }
}

#[tokio::test]
async fn i1361_a_non_operator_is_refused_on_both_routes_before_any_store_read() {
    let (s, ids) = stage();
    // The control: an operator's call reads the store, so an empty record below is a real absence.
    let (status, body) = call(&s, OPERATOR, "GET", "/v1/admin/runs", &[], &[]).await;
    assert_eq!(status, 200, "TRIGGER PRESENT: {body}");
    assert!(!s.calls().is_empty());
    s.calls.lock().unwrap().clear();
    let own_token = format!("{VERIFIER}|2");
    for caller in [NOT_OPERATOR, VERIFIER] {
        for (path, query) in [
            ("/v1/admin/runs".to_string(), vec![]),
            (
                "/v1/admin/runs".to_string(),
                vec![("nextToken", own_token.as_str())],
            ),
            (format!("/v1/admin/runs/{}", ids[0]), vec![]),
            (format!("/v1/admin/runs/{}", ulid(99)), vec![]),
        ] {
            let (status, body) = call(&s, caller, "GET", &path, &query, &[]).await;
            assert_eq!(status, 403, "{caller} {path}: {body}");
            let e = parsed(&body);
            assert_eq!(e["code"], "not-an-operator", "{body}");
            assert_eq!(
                e["message"],
                format!(
                    "ham-admin runs needs an operator principal ({PATTERN}); the caller is {caller}"
                ),
                "{body}"
            );
            assert!(!body.contains(&ids[0]), "the refusal names no run: {body}");
        }
    }
    assert_eq!(
        s.calls(),
        Vec::<String>::new(),
        "no store, blob or execution call"
    );
}

#[tokio::test]
async fn i1361_an_operator_who_reads_a_run_still_gets_404_on_its_owner_route_cancel_and_resume() {
    let (s, ids) = stage();
    let id = &ids[0];
    let (status, body) = call(
        &s,
        OPERATOR,
        "GET",
        &format!("/v1/admin/runs/{id}"),
        &[],
        &[],
    )
    .await;
    assert_eq!(
        status, 200,
        "TRIGGER PRESENT: the operator reads the run: {body}"
    );
    let before = s.runs.lock().unwrap()[id.as_str()].clone();
    for (method, path, headers) in [
        ("GET", format!("/v1/runs/{id}"), vec![]),
        ("POST", format!("/v1/runs/{id}/cancel"), vec![]),
        (
            "POST",
            format!("/v1/runs/{id}/resume"),
            vec![("idempotency-key", "k-i1361-resume")],
        ),
    ] {
        let (status, body) = call(&s, OPERATOR, method, &path, &[], &headers).await;
        assert_eq!(status, 404, "{method} {path}: {body}");
        assert_eq!(
            parsed(&body)["message"],
            format!("no run {id} for this caller"),
            "{body}"
        );
    }
    assert_eq!(
        s.runs.lock().unwrap()[id.as_str()],
        before,
        "the run did not change"
    );
    assert!(
        s.controls.lock().unwrap().is_empty(),
        "no control was queued"
    );
    assert!(
        !s.calls()
            .iter()
            .any(|c| c.starts_with("start ") || c == "create_run" || c.starts_with("blob_put")),
        "{:?}",
        s.calls()
    );
}

#[tokio::test]
async fn i1361_a_page_token_issued_to_one_caller_is_refused_for_another() {
    let (s, _) = stage();
    let (status, body) = call(&s, OPERATOR, "GET", "/v1/admin/runs", &[], &[]).await;
    assert_eq!(status, 200, "TRIGGER PRESENT: {body}");
    let token = parsed(&body)["nextToken"].as_str().unwrap().to_string();
    // The token works for the caller it was issued to.
    let (status, body) = call(
        &s,
        OPERATOR,
        "GET",
        "/v1/admin/runs",
        &[("nextToken", &token)],
        &[],
    )
    .await;
    assert_eq!(status, 200, "{body}");
    // Another operator gets the 400 of `GET /v1/runs`.
    let (status, body) = call(
        &s,
        OTHER_ADMIN,
        "GET",
        "/v1/admin/runs",
        &[("nextToken", &token)],
        &[],
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(parsed(&body)["code"], "bad-request", "{body}");
    assert_eq!(parsed(&body)["message"], "nextToken is not valid", "{body}");
}

#[tokio::test]
async fn i1361_other_methods_on_the_admin_run_routes_are_405() {
    let (s, ids) = stage();
    let (status, body) = call(&s, OPERATOR, "GET", "/v1/admin/runs", &[], &[]).await;
    assert_eq!(status, 200, "TRIGGER PRESENT: {body}");
    for method in ["POST", "PUT", "DELETE"] {
        for path in [
            "/v1/admin/runs".to_string(),
            format!("/v1/admin/runs/{}", ids[0]),
        ] {
            let (status, body) = call(&s, OPERATOR, method, &path, &[], &[]).await;
            assert_eq!(status, 405, "{method} {path}: {body}");
            assert_eq!(parsed(&body)["code"], "method-not-allowed", "{body}");
        }
    }
}
