//! `ham review <runId> [--spec FILE]` and `ham review <runId> --findings [--spec FILE]` (issue 1349): the calls of a review group. The pure
//! side (the spec, the group, the keys, the prompts, membership, the records, the states and the text) is `ham_core::review_group`.
//!
//! The start form reads the reviewed run's head route (`R`, its base `B` and delivered head `P`, as `ham continue <runId> --review` reads
//! them), reads the settings, the rules, the skills and the spec once, builds every due slot's request from that one read as `ham continue
//! --review` builds its start (the zip-only target, the review round off, `continueFrom.headSha` `P` for a lane and the lane's delivered head
//! for a skeptic), runs the sharing preflight once and sends each start with its slot's key, one after another, following no run. A slot has
//! a run when a run of the caller's list continues the right run and its stored prompt names this group, this lane and this role
//! (`GET /v1/runs/{id}` of each candidate); a run a start of this invocation returned counts even before the list shows it. A lane slot with
//! no run is started; the skeptic of a lane whose run delivered is started; a slot with two runs is ambiguous and nothing is started for it.
//! A 422 `idempotency-key-reused` stops the command: the group was started with other inputs.
//!
//! The findings form starts nothing and runs no preflight: it reads the roster the same way, downloads each delivered slot's zip (else its
//! partial zip) and the reviewed run's zip, and prints one list of the findings with their quotations and verdicts, or INCOMPLETE with every
//! reason. No tag is written or read, and the spec is read and never copied (root invariant 5).

use crate::api::{Api, ApiError};
use crate::http::ControlPlane;
use crate::output::Output;
use crate::pull::Pulled;
use ham_core::command::{DirectArgs, TargetArg};
use ham_core::exit::{ERROR, USAGE};
use ham_core::head::{ChangeBase, Changes};
use ham_core::review;
use ham_core::review_group::{
    self as rg, Delivered, Gap, Group, Role, Slot, SlotName, SlotState, Spec, Want,
};
use harness_protocol::api::v1::{RunDetail, RunSummary, StartDirectRunRequest};
use std::collections::BTreeMap;
use std::path::Path;

/// The spec of a review: the file `--spec` names, read and checked, else the built-in one. `Err` is the sentence of the usage error.
pub fn read_spec(path: Option<&str>) -> Result<Spec, String> {
    match path {
        None => Ok(rg::builtin_spec()),
        Some(p) => {
            let bytes = std::fs::read(p).map_err(|e| format!("--spec {p}: {e}"))?;
            rg::parse_spec(&bytes).map_err(|e| format!("--spec {p}: {e}"))
        }
    }
}

/// The base and the delivered head of `run_id`'s change, from its head route, or the sentence that says why there are none.
pub async fn commits<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
) -> Result<(String, String), String> {
    let head = api.delivered_head(run_id).await.map_err(|e| {
        format!(
            "GET /v1/runs/{run_id}/head: {e}. A review group starts only from a run that delivered its work; nothing was started."
        )
    })?;
    match &head.changes {
        Changes::Recorded(list) => {
            let base = match &list.base {
                ChangeBase::Commit { sha } => sha.clone(),
                ChangeBase::EmptyTree => review::empty_tree_for(&head.head_sha).to_string(),
            };
            Ok((base, head.head_sha))
        }
        Changes::Unavailable => Err(format!(
            "run {run_id} has no change record of its delivery, so the base of the change cannot be named and the review cannot be bound to it; nothing was started"
        )),
    }
}

/// One run that fills a slot.
#[derive(Clone, Debug)]
struct Member {
    run_id: String,
    status: harness_protocol::goal::GoalStatus,
    held: bool,
}

/// The runs that fill each slot of the group, by (lane, role).
#[derive(Debug, Default)]
struct Roster {
    members: BTreeMap<(String, Role), Vec<Member>>,
}

impl Roster {
    fn of(&self, lane: &str, role: Role) -> &[Member] {
        self.members
            .get(&(lane.to_string(), role))
            .map_or(&[], Vec::as_slice)
    }
    fn one(&self, lane: &str, role: Role) -> Option<&Member> {
        match self.of(lane, role) {
            [m] => Some(m),
            _ => None,
        }
    }
    fn add(&mut self, lane: &str, role: Role, m: Member) {
        let list = self.members.entry((lane.to_string(), role)).or_default();
        if !list.iter().any(|x| x.run_id == m.run_id) {
            list.push(m);
        }
    }
}

fn member_of(d: &RunDetail) -> Member {
    Member {
        run_id: d.summary.run_id.clone(),
        status: d.summary.status,
        held: d.summary.start_when.is_some(),
    }
}

/// The roster of `group` for `spec`: the caller's runs (every page) whose `continueFrom` is `R` are the candidate lanes, and the runs that
/// continue a lane run of this group are the candidate skeptics; each candidate's stored prompt decides. `started` are runs a start of this
/// invocation returned, by slot: they count even while the list does not show them. A run that cannot be read is an error.
async fn roster<P: ControlPlane>(
    api: &Api<P>,
    group: &Group,
    spec: &Spec,
    started: &[(String, Role, String)],
) -> Result<Roster, String> {
    let runs = api
        .list_runs()
        .await
        .map_err(|e| format!("GET /v1/runs: {e}"))?;
    let mut roster = Roster::default();
    let mut details: BTreeMap<String, RunDetail> = BTreeMap::new();
    let read = |id: String| async move {
        api.get_run(&id)
            .await
            .map_err(|e| format!("GET /v1/runs/{id}: {e}; the group's runs cannot all be read, so nothing was started"))
    };
    let from = |s: &RunSummary, id: &str| s.continue_from.as_deref() == Some(id);
    // The lanes: runs that continue R, then the starts of this invocation the list leaves out.
    let mut lane_ids: Vec<String> = runs
        .iter()
        .filter(|s| from(s, &group.run_id))
        .map(|s| s.run_id.clone())
        .collect();
    for (_, role, id) in started {
        if *role == Role::Lane && !lane_ids.contains(id) {
            lane_ids.push(id.clone());
        }
    }
    for id in lane_ids {
        let d = read(id.clone()).await?;
        let prompt = d.objective.clone().unwrap_or_default();
        for lane in &spec.lanes {
            let want = Want {
                from: &group.run_id,
                group: &group.digest,
                lane: &lane.name,
                role: Role::Lane,
            };
            if rg::is_member(&prompt, d.summary.continue_from.as_deref(), &want) {
                roster.add(&lane.name, Role::Lane, member_of(&d));
            }
        }
        details.insert(id, d);
    }
    // The skeptics: runs that continue one of the lane runs, then the starts of this invocation the list leaves out.
    let lane_runs: Vec<(String, String)> = spec
        .lanes
        .iter()
        .flat_map(|l| {
            roster
                .of(&l.name, Role::Lane)
                .iter()
                .map(|m| (l.name.clone(), m.run_id.clone()))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut skeptic_ids: Vec<String> = runs
        .iter()
        .filter(|s| lane_runs.iter().any(|(_, id)| from(s, id)))
        .map(|s| s.run_id.clone())
        .collect();
    for (_, role, id) in started {
        if *role == Role::Skeptic && !skeptic_ids.contains(id) {
            skeptic_ids.push(id.clone());
        }
    }
    for id in skeptic_ids {
        let d = match details.remove(&id) {
            Some(d) => d,
            None => read(id.clone()).await?,
        };
        let prompt = d.objective.clone().unwrap_or_default();
        for (lane, lane_run) in &lane_runs {
            let want = Want {
                from: lane_run,
                group: &group.digest,
                lane,
                role: Role::Skeptic,
            };
            if rg::is_member(&prompt, d.summary.continue_from.as_deref(), &want) {
                roster.add(lane, Role::Skeptic, member_of(&d));
            }
        }
    }
    Ok(roster)
}

/// The slots of the spec's roster, in order: each lane, then its skeptic.
fn slots(spec: &Spec, roster: &Roster) -> Vec<Slot> {
    let mut out = Vec::new();
    for lane in &spec.lanes {
        let lane_slot = slot_of(&lane.name, Role::Lane, roster, None);
        let skeptic = slot_of(&lane.name, Role::Skeptic, roster, Some(&lane_slot.state));
        out.push(lane_slot);
        out.push(skeptic);
    }
    out
}

/// One slot: its run and state. A skeptic slot with no run is due once its lane delivered (`lane_state`, the state of the lane's slot), is not
/// due when the lane ended without delivering or is ambiguous (its skeptic can never start), and waits otherwise.
fn slot_of(lane: &str, role: Role, roster: &Roster, lane_state: Option<&SlotState>) -> Slot {
    let name = SlotName {
        role,
        lane: lane.to_string(),
    };
    match roster.of(lane, role) {
        [] => Slot {
            name,
            run_id: None,
            state: match lane_state {
                None | Some(SlotState::Delivered) => SlotState::NotStarted,
                Some(SlotState::Ended(_)) => SlotState::NotDue { ambiguous: false },
                Some(SlotState::Ambiguous(_)) => SlotState::NotDue { ambiguous: true },
                Some(_) => SlotState::Waiting,
            },
        },
        [m] => Slot {
            name,
            run_id: Some(m.run_id.clone()),
            state: rg::state_of(m.status, m.held),
        },
        many => Slot {
            name,
            run_id: None,
            state: SlotState::Ambiguous(many.iter().map(|m| m.run_id.clone()).collect()),
        },
    }
}

/// What the start form needs from the client's start path: the settings resolved and the inputs read once, a request built for each slot
/// from them, and the start of one request with its key.
struct Starter<'a, P: ControlPlane> {
    api: &'a Api<P>,
    resolved: &'a ham_core::request::ResolvedRun,
    inputs: &'a ham_core::request::DirectInputs,
}

/// One start of a slot that the command sends.
#[derive(Clone, Debug)]
struct Due {
    lane: String,
    role: Role,
    key: String,
    request: StartDirectRunRequest,
    files: Vec<ham_core::attachments::LocalUpload>,
}

/// The request of a slot: the resolved settings with the slot's prompt, the run it continues and the head it is bound to.
fn slot_request<P: ControlPlane>(
    s: &Starter<'_, P>,
    from: &str,
    head: &str,
    prompt: String,
) -> Result<
    (
        StartDirectRunRequest,
        Vec<ham_core::attachments::LocalUpload>,
    ),
    crate::cli::RequestStop,
> {
    let mut resolved = s.resolved.clone();
    resolved.args.prompt = prompt;
    resolved.args.continue_from = Some(from.to_string());
    resolved.args.target = TargetArg::S3Only;
    resolved.args.review = true;
    crate::cli::finish_request(&resolved, s.inputs.clone(), Some(head), None)
}

/// The arguments the start form resolves its settings with: a zip-only review follow-up of `run_id`, detached.
pub fn start_args(run_id: &str) -> DirectArgs {
    let mut args = match ham_core::command::parse(&["continue", run_id, "--review", "--no-follow"])
        .map(|i| i.command)
    {
        Ok(ham_core::command::Command::Continue(a, _)) => a,
        // The line above is a fixed form of the parser; it parses to a follow-up.
        other => panic!("the review start's arguments: {other:?}"),
    };
    args.target = TargetArg::S3Only;
    args
}

/// How a start of a slot ended.
enum Sent {
    Started(String),
    /// 409 `run-active`: the lane's run has not ended yet.
    Waiting,
    /// 409 `no-delivered-head`: the lane's run ended without delivering.
    NoHead,
    /// 422 `idempotency-key-reused`.
    Reused,
    Failed(String),
}

async fn send<P: ControlPlane>(s: &Starter<'_, P>, d: &Due) -> Sent {
    match s
        .api
        .start_direct_run_with_files(&d.request, &d.key, s.resolved.copy_interval_key(), &d.files)
        .await
    {
        Ok(r) => Sent::Started(r.run_id),
        Err(ApiError::Http { status: 422, error }) if error.code == "idempotency-key-reused" => {
            Sent::Reused
        }
        Err(ApiError::Http { status: 409, error }) if error.code == "run-active" => Sent::Waiting,
        Err(ApiError::Http { status: 409, error }) if error.code == "no-delivered-head" => {
            Sent::NoHead
        }
        Err(e) => Sent::Failed(crate::api::start_failure_for(&e, &d.request)),
    }
}

/// The starts due in a round of `role`: each lane slot with no run, or the skeptic of each lane whose one run delivered and whose skeptic slot has
/// no run. `Err` is the exit code of a request that cannot be built.
async fn due_of<P: ControlPlane>(
    starter: &Starter<'_, P>,
    group: &Group,
    spec: &Spec,
    roster: &Roster,
    role: Role,
    out: &Output,
    code: &mut i32,
) -> Result<Vec<Due>, i32> {
    let mut due: Vec<Due> = Vec::new();
    for lane in &spec.lanes {
        if !roster.of(&lane.name, role).is_empty() {
            continue;
        }
        let built = match role {
            Role::Lane => {
                slot_request(starter, &group.run_id, &group.head, group.lane_prompt(lane))
            }
            Role::Skeptic => {
                let Some(m) = roster
                    .one(&lane.name, Role::Lane)
                    .filter(|m| m.status.is_delivered())
                else {
                    continue;
                };
                let (lane_base, lane_head) = match commits(starter.api, &m.run_id).await {
                    Ok(pair) => pair,
                    Err(why) => {
                        out.err_line(format!("ham: skeptic of lane {}: {why}", lane.name));
                        *code = ERROR;
                        continue;
                    }
                };
                let prompt = group.skeptic_prompt(
                    &lane.name,
                    &m.run_id,
                    &lane_base,
                    &lane_head,
                    spec.skeptic.as_deref(),
                );
                slot_request(starter, &m.run_id, &lane_head, prompt)
            }
        };
        match built {
            Ok((request, files)) => due.push(Due {
                lane: lane.name.clone(),
                role,
                key: group.key(&lane.name, role),
                request,
                files,
            }),
            Err(crate::cli::RequestStop::Fail(e)) => return Err(fail(out, e)),
            Err(crate::cli::RequestStop::Usage(e)) => return Err(usage(out, e)),
        }
    }
    Ok(due)
}

/// Sends `due`, one after another, each with its key, following no run; the runs it starts join `started`. `Err` is the exit code of a 422
/// `idempotency-key-reused`, after which nothing more is sent.
async fn send_all<P: ControlPlane>(
    starter: &Starter<'_, P>,
    due: &[Due],
    started: &mut Vec<(String, Role, String)>,
    json: bool,
    out: &Output,
    code: &mut i32,
) -> Result<(), i32> {
    for d in due {
        let slot = SlotName {
            role: d.role,
            lane: d.lane.clone(),
        }
        .words();
        match send(starter, d).await {
            Sent::Started(id) => {
                if !json {
                    out.err_line(format!("ham: started run {id} for the {slot}"));
                }
                started.push((d.lane.clone(), d.role, id));
            }
            Sent::Waiting => out.err_line(format!(
                "ham: the {slot} waits: its lane's run has not ended yet"
            )),
            Sent::NoHead => out.err_line(format!(
                "ham: the {slot} cannot start: its lane's run ended without delivering"
            )),
            Sent::Reused => {
                let sent: Vec<&str> = started.iter().map(|(_, _, id)| id.as_str()).collect();
                let already = if sent.is_empty() {
                    "this command started no run".to_string()
                } else {
                    format!("this command started {}", sent.join(", "))
                };
                return Err(fail(out, format!("{}: {already}", rg::KEY_REUSED)));
            }
            Sent::Failed(why) => {
                out.err_line(format!("ham: the start of the {slot} failed: {why}"));
                *code = ERROR;
            }
        }
    }
    Ok(())
}

fn fail(out: &Output, why: impl std::fmt::Display) -> i32 {
    out.err_line(format!("ham: {why}"));
    crate::json_error::write(out, &crate::json_error::JsonError::error(&why));
    ERROR
}

fn usage(out: &Output, why: impl std::fmt::Display) -> i32 {
    out.err_line(format!("usage: {why}"));
    crate::json_error::write(out, &crate::json_error::JsonError::usage(&why));
    USAGE
}

/// What [`start`] is given by the client's start path: the settings resolved and the inputs read once, or the exit code of the reason.
pub type Prepared = Result<
    (
        ham_core::request::ResolvedRun,
        ham_core::request::DirectInputs,
    ),
    i32,
>;

/// `ham review <runId> [--spec FILE]`: see the module doc. `prepared` is what the client's start path read (settings, rules, skills, the
/// engine file); it is read after the reviewed run's head route, so a run without a change record stops the command before any file is read.
pub async fn start<P, F>(
    api: &Api<P>,
    run_id: &str,
    spec: &Spec,
    json: bool,
    out: &Output,
    prepare: F,
) -> i32
where
    P: ControlPlane,
    F: std::future::Future<Output = Prepared>,
{
    let (base, head) = match commits(api, run_id).await {
        Ok(pair) => pair,
        Err(why) => return fail(out, why),
    };
    let group = Group::new(run_id, &base, &head, spec);
    let (resolved, inputs) = match prepare.await {
        Ok(read) => read,
        Err(code) => return code,
    };
    let probe = Starter {
        api,
        resolved: &resolved,
        inputs: &inputs,
    };
    // The sharing preflight once, on the request of the first lane: every slot has the same model and engine, and every one follows a run of
    // the backend that holds the reviewed run. Every start goes through the client it aimed.
    let first = match slot_request(&probe, run_id, &head, group.lane_prompt(&spec.lanes[0])) {
        Ok((request, _)) => request,
        Err(crate::cli::RequestStop::Fail(e)) => return fail(out, e),
        Err(crate::cli::RequestStop::Usage(e)) => return usage(out, e),
    };
    let cleared =
        match crate::sharing::preflight(api, &first, &resolved, ham_core::sharing::BY_VARIABLE)
            .await
        {
            Ok(c) => c,
            Err(stop) => return fail(out, stop),
        };
    if let Some(line) = &cleared.note {
        out.err_line(line);
    }
    let starter = Starter {
        api: &cleared.api,
        ..probe
    };
    let mut started: Vec<(String, Role, String)> = Vec::new();
    let mut code = 0;
    // The lanes with no run, then the skeptics of the lanes that delivered: the roster is read before each round.
    for role in [Role::Lane, Role::Skeptic] {
        let roster = match roster(starter.api, &group, spec, &started).await {
            Ok(r) => r,
            Err(why) => return fail(out, why),
        };
        let due = match due_of(&starter, &group, spec, &roster, role, out, &mut code).await {
            Ok(d) => d,
            Err(code) => return code,
        };
        if let Err(code) = send_all(&starter, &due, &mut started, json, out, &mut code).await {
            return code;
        }
    }
    let roster = match roster(starter.api, &group, spec, &started).await {
        Ok(r) => r,
        Err(why) => return fail(out, why),
    };
    let slots = slots(spec, &roster);
    if json {
        out.out_line(rg::start_json(&group, &slots));
    } else {
        out.out_line(format!(
            "review group {} of run {run_id} (spec {}): base {base}, proposed head {head}",
            group.digest, group.spec_digest
        ));
        for s in &slots {
            out.out_line(s.line());
        }
    }
    code
}

// ---- the findings form -------------------------------------------------------------------------------------------------------------------

/// The report of a delivered slot run and the reasons its delivery gives: its change record (paths outside the report and the records, a
/// partial or missing record), its zip, the report and its headings.
async fn report_of<P: ControlPlane>(
    api: &Api<P>,
    name: &SlotName,
    run_id: &str,
    dir: &Path,
    chunk: u64,
    gaps: &mut Vec<Gap>,
) -> Option<String> {
    match api.delivered_head(run_id).await {
        Ok(h) => match &h.changes {
            Changes::Recorded(list) => {
                if list.omitted > 0 {
                    gaps.push(Gap::NoChanges(
                        name.clone(),
                        run_id.to_string(),
                        format!(
                            "it leaves out {} of {} changed paths",
                            list.omitted, list.total
                        ),
                    ));
                }
                let mut outside: Vec<String> = list
                    .files
                    .iter()
                    .map(|f| f.path.clone())
                    .filter(|p| !review::is_review_path(p))
                    .collect();
                outside.sort();
                if !outside.is_empty() {
                    gaps.push(Gap::Outside(name.clone(), run_id.to_string(), outside));
                }
            }
            Changes::Unavailable => gaps.push(Gap::NoChanges(
                name.clone(),
                run_id.to_string(),
                "the delivery has none".into(),
            )),
        },
        Err(e) => gaps.push(Gap::NoChanges(
            name.clone(),
            run_id.to_string(),
            format!("GET /v1/runs/{run_id}/head: {e}"),
        )),
    }
    let zip = match crate::findings::pull_zip(api, run_id, dir, chunk).await {
        Ok(z) => z,
        Err(e) => {
            gaps.push(Gap::NoZip(run_id.to_string(), e.to_string()));
            return None;
        }
    };
    let rel = format!("src/{}", review::FINDINGS_PATH);
    match crate::findings::zip_entry_or_why(&zip.path, &rel, crate::findings::MAX_FINDINGS_BYTES) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let (_, missing) = rg::headings_in(&text);
            if !missing.is_empty() {
                gaps.push(Gap::Headings(name.clone(), run_id.to_string(), missing));
            }
            Some(text)
        }
        Err(_) => {
            gaps.push(Gap::NoReport(name.clone(), run_id.to_string()));
            None
        }
    }
}

/// The reviewed source: `src/<path>` of the reviewed run's delivered zip (`PullArtifact::Zip` selects the delivered zip only), or why a path
/// cannot be compared.
fn source_of(zip: &Result<Pulled, String>, path: &str) -> Result<String, String> {
    let z = zip
        .as_ref()
        .map_err(|why| format!("the reviewed run's zip cannot be read: {why}"))?;
    crate::findings::zip_entry_or_why(
        &z.path,
        &format!("src/{path}"),
        crate::findings::MAX_FINDINGS_BYTES,
    )
    .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// `ham review <runId> --findings [--spec FILE]`: see the module doc. Exit 0 when every slot delivered a readable report and every finding has
/// one verdict; 1 with INCOMPLETE and every reason otherwise, or when a read fails.
pub async fn findings<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    spec: &Spec,
    json: bool,
    dir: &Path,
    chunk: u64,
    out: &Output,
) -> i32 {
    let (base, head) = match commits(api, run_id).await {
        Ok(pair) => pair,
        Err(why) => return fail(out, why.replace("; nothing was started", "")),
    };
    let group = Group::new(run_id, &base, &head, spec);
    let roster = match roster(api, &group, spec, &[]).await {
        Ok(r) => r,
        Err(why) => {
            return fail(
                out,
                why.replace("so nothing was started", "so no list can be made"),
            );
        }
    };
    let slots = slots(spec, &roster);
    let mut gaps: Vec<Gap> = Vec::new();
    let mut delivered: Vec<Delivered> = Vec::new();
    for s in &slots {
        match (&s.state, &s.run_id) {
            (SlotState::Delivered, Some(id)) => {
                if let Some(report) = report_of(api, &s.name, id, dir, chunk, &mut gaps).await {
                    delivered.push(Delivered {
                        name: s.name.clone(),
                        run_id: id.clone(),
                        report,
                    });
                }
            }
            // The skeptic of a lane that ended or is ambiguous: the lane's own reason names the cause.
            (SlotState::NotDue { .. }, _) => {}
            (state, _) => gaps.push(Gap::Slot(s.name.clone(), state.clone())),
        }
    }
    let reviewed: Result<Pulled, String> = crate::pull::pull_with(
        api,
        run_id,
        &ham_core::command::PullArtifact::Zip,
        dir,
        chunk,
    )
    .await
    .map_err(|e| {
        let why = e.to_string();
        gaps.push(Gap::NoZip(run_id.to_string(), why.clone()));
        why
    });
    let lanes: Vec<String> = spec.lanes.iter().map(|l| l.name.clone()).collect();
    let (rows, more) = rg::assemble(&group, &lanes, &delivered, &|p| source_of(&reviewed, p));
    gaps.extend(more);
    if json {
        out.out_line(rg::findings_json(&group, &slots, &rows, &gaps));
    } else {
        for line in rg::findings_text(&group, lanes.len(), &slots, &rows, &gaps) {
            out.out_line(line);
        }
    }
    if gaps.is_empty() { 0 } else { ERROR }
}
