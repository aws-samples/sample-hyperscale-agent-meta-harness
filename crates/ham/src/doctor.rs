//! `ham doctor`: one `PASS|FAIL <check> <detail>`
//! line per check, with one indented line per repository allowlist entry under the `allowlist` line; with `--json`
//! `{"checks": [{"name","pass","level","detail"}], "allowlist": [RepoAllowView]}` (`level` is `pass`, `warn` or `fail`; a warning
//! has `pass` true). Exit 0 when no check failed, else 1; a `WARN` line is advice and never changes the exit code.
//!
//! - `config`: only when `config.toml` has something to report: one line for each finding of the reader, a FAIL for an error and a WARN for
//!   a warning, and a FAIL when a newer file blocks run starts ([`config_checks`]). A healthy file adds no line. They come first.
//! - `identity`: `GET /v1/whoami` signed with the configured profile: the principal and account.
//! - `api`: the `/v1` endpoint answered (any HTTP answer); a call that never left, or never got an
//!   answer, fails.
//! - `catalog`: `GET /v1/models` has selectable rows (none: FAIL "no selectable model") and a `smokedAt` (none: FAIL). The detail states the
//!   age of the newest `smokedAt` and the check passes whatever it is: the list is compiled into the build, so its records are as old as
//!   the build and nobody can refresh them from here (root invariant 6 asks for a passing record, not a recent one). With a limit,
//!   `ham doctor --catalog-max-age <hours>`, a newest record older than the limit is a WARN, "catalog smoke records are N hours old
//!   (refresh them)"; the models are selectable and the stage works, so the exit code stays 0.
//! - `versions`: `ham v4.01 | backend v4.01`: this client's version and the backend's, as the `x-hamh-backend-version` header of the doctor's
//!   own signed calls reported it. A backend that differs, or reports none (one that predates the tag), is a WARN that says which way
//!   ("backend older than this ham"); it never changes the exit code.
//! - `git-host`: the credential mode per target scheme. With several backends (issue 1272), a backend whose checks stopped at one cause (it
//!   cannot sign in, cannot be reached, or ran out of time before this line) gets a WARN `not checked: <cause>` here in place of the modes, never a PASS.
//! - `allowlist`: `GET /v1/repos` answered; the detail is the entry count.
//! - `model-quotas` (issue 1212): from `GET /v1/direct/models`, the tokens-per-minute quota the stage read for each model in its own account (`tpmQuota`,
//!   protocol 1.82.0; [`quota_check`]): a WARN that names each model whose quota is 0 with its code, account and Region and says a run on it is refused,
//!   and each model whose quota was not read with the reason; PASS when every row was read and none is 0; a WARN with the error when the list cannot be read;
//!   no line when no row carries the member (a backend before 1.82.0, a stage that reads no quota). Advice: it never fails and never changes the exit code.
//! - `quota-use`, `session-limits` and `throttled-runs` (issue 1283, protocol 1.85.0; [`limits_checks`], the words of `ham_core::limits`): after
//!   `model-quotas`. `quota-use` names each model's tokens-per-minute quota with the use the stage measured (the busiest minute of the last 15 of
//!   CloudWatch `EstimatedTPMQuotaUsage`), its share of the quota (information, never a warning) and the source of both, from `tpmQuota.use` of `GET /v1/direct/models`;
//!   `session-limits` names the AgentCore session quotas of the stage's account (sessions at once, which caps runs at once; the rate of new
//!   runtime sessions, with the period Service Quotas answers for it) with the sessions in use (AgentCore `ActiveSessionCount`) and both sources; `throttled-runs` names the caller's active runs whose
//!   current session holds a throttled retry, with the model and the count, from `GET /v1/limits`. An unread value is named with its reason. A
//!   stage before the member or the route gives none of these lines. Advice: PASS or WARN, never a failure, never the exit code.
//! - `stage-updating`: a WARN before `session-limits` while `GET /v1/limits` says that a deploy holds the stage; `--json` then has
//!   `"updating": true` beside `checks`. A stage that does not say so gives no line and no member.
//! - `default-model` (issue 1490; [`default_model_check`]): the model of a run that names none on this stage and the layer it comes from, as a
//!   start chooses it, and a WARN with the refusal when a start refuses that model; no line for a backend whose model list was not read. Advice,
//!   and it makes no call of its own.
//! - `provider-data-sharing`: whether `run.provider_sharing` is on and which Bedrock data retention mode the account has in the stage's Region,
//!   read with the user's own credentials (`GET /data-retention`). It is advice and never a failure: it warns when the setting is on and the mode does not
//!   let such a model run (a mode other than `aws_review` and the legacy mode `provider_data_share`), says that ham switches it when such a run starts for `default` and `inherit` and
//!   leaves it as it is for any other mode, names the AWS command the account owner runs, and says `unknown` when the read is denied or does not answer. With several backends, a backend whose checks stopped
//!   at one cause is not read and its line is a WARN that says the mode was not read and names the cause ([`sharing_not_checked`], issue 1272). The doctor itself never changes the mode; the start of
//!   a run does.
//! - `open-pull-requests` (issue 1544): the fullest repository of the allowlist, or a WARN with each one that holds 900 of the 1,000 open pull
//!   requests CodeCommit allows or more ([`open_pull_requests_check`]). Advice, read with the person's own credentials.

use crate::api::{Api, ApiError, Retry};
use crate::http::{ControlPlane, Response, TransportError};
use crate::output::Output;
use crate::pull_requests;
use crate::version;
use ham_core::sanitize::sanitize_line;
use ham_core::settings::Severity;
use harness_protocol::api::v1::RepoAllowView;
use serde_json::json;
use std::cmp::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The git-host credential modes per scheme. Only `cc:` is served: repo-gateway refuses `gh:` and `gl:` at the run's first state, because
/// GitHub and GitLab delivery are not supported. The line says so and the check still passes: it shows how the one served scheme is
/// reached.
pub const GIT_HOST_MODES: &str = "cc: iam (repo-gateway role credentials; no git secret) | gh: not supported | gl: not supported";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    /// False only for a failure; a warning passes.
    pub pass: bool,
    /// A passing check with advice for the operator (`WARN` line, `level` `warn`).
    pub warn: bool,
    pub detail: String,
}

impl Check {
    /// `pass`, `warn` or `fail`.
    pub fn level(&self) -> &'static str {
        match (self.pass, self.warn) {
            (false, _) => "fail",
            (true, true) => "warn",
            (true, false) => "pass",
        }
    }
}

/// The checks, and the allowlist entries the `allowlist` check read (empty when it failed).
#[derive(Clone, Debug, Default)]
pub struct Doctor {
    pub checks: Vec<Check>,
    pub allowlist: Vec<RepoAllowView>,
    /// Issue 1490: the model list of each backend that answered it, with the backend's alias (`None` for one backend), for the `default-model` line,
    /// which needs the user's settings ([`default_model_check`]).
    pub lists: Vec<(Option<String>, ham_core::models::ModelList)>,
}

fn check(name: &'static str, pass: bool, detail: impl Into<String>) -> Check {
    Check {
        name,
        pass,
        warn: false,
        detail: sanitize_line(&detail.into()),
    }
}

fn warning(name: &'static str, detail: impl Into<String>) -> Check {
    Check {
        warn: true,
        ..check(name, true, detail)
    }
}

/// The versions check from this client's version and the backend's (`None`: it reported none). Equal versions pass; any difference, and an
/// unknown backend, is advice (a WARN, exit code 0).
pub fn versions_check(client: &str, backend: Option<&str>) -> Check {
    versions_check_for(client, backend, version::Generation::Current)
}

/// [`versions_check`] for the generation of the header the backend's last answer carried. A stage that answers with the header of the earlier
/// names only still works with this `ham`; the line says so, says which `--new-repo` names it takes and what the delivery card of a run on it
/// shows (the default rules put the records under `.ham/`, which that backend does not read), and it is advice, exit code 0.
// COMPAT-CAH: this ends with the window of the earlier names (VERSION 6.00).
pub fn versions_check_for(
    client: &str,
    backend: Option<&str>,
    generation: version::Generation,
) -> Check {
    let check = versions_check_of(client, backend);
    if generation == version::Generation::Current || backend.is_none() {
        return check;
    }
    warning(
        "versions",
        format!(
            "{}; this stage was deployed under the old names. It still works with this ham, and `--new-repo` takes names that start with {}. Until the stage is torn down and redeployed under the new names, the delivery card of a run on it shows \"No test command was found\"; the code and the tests of the run are unaffected.",
            check.detail,
            version::new_repo_prefix(generation)
        ),
    )
}

fn versions_check_of(client: &str, backend: Option<&str>) -> Check {
    let head = format!("ham v{client} | backend v{}", backend.unwrap_or("?.??"));
    let Some(backend) = backend else {
        return warning(
            "versions",
            format!(
                "{head}; the backend reports no version (an older backend, or no answer from it)"
            ),
        );
    };
    match version::compare(client, backend) {
        Some(Ordering::Equal) => check("versions", true, head),
        Some(Ordering::Greater) => {
            warning("versions", format!("{head}; backend older than this ham"))
        }
        Some(Ordering::Less) => warning("versions", format!("{head}; backend newer than this ham")),
        None => warning("versions", format!("{head}; backend differs from this ham")),
    }
}

/// Issue 1332: the `smokedAt` of each selectable row of `GET /v1/models` whose engine a person can choose (`engines::is_available`): the rows of another
/// engine are listed by the stage but are no model of a run this ham starts, so the catalog check neither counts them nor reads
/// their records.
fn offered_smokes(m: &harness_protocol::api::v1::ModelsResponse) -> Vec<&str> {
    m.rows
        .iter()
        .filter(|r| ham_core::engines::is_available(r.engine.as_str()))
        .map(|r| r.smoked_at.as_str())
        .collect()
}

/// The catalog check with no age limit, which is what `ham doctor` runs by default: the age of the newest record is in the detail and is
/// never a warning. See [`catalog_check_limited`].
pub fn catalog_check(rows: usize, smoked_at: &[&str], now: u64) -> Check {
    catalog_check_limited(rows, smoked_at, now, None)
}

/// The catalog check from the number of selectable rows and the `smokedAt` of each (`now` in Unix seconds). With `max_age_s`, a newest
/// record older than that many seconds warns (an age equal to the limit passes); without it the check never warns about age, because the
/// age of the records says nothing about whether the models can be used. No selectable row and no usable `smokedAt` fail either way.
pub fn catalog_check_limited(
    rows: usize,
    smoked_at: &[&str],
    now: u64,
    max_age_s: Option<u64>,
) -> Check {
    if rows == 0 {
        return check("catalog", false, "no selectable model");
    }
    let Some((t, at)) = smoked_at
        .iter()
        .filter_map(|s| parse_utc(s).map(|t| (t, *s)))
        .max()
    else {
        return check("catalog", false, "no row has a smokedAt time");
    };
    let age = now.saturating_sub(t);
    let detail = format!(
        "{rows} selectable rows, newest smoke {at} ({:.1} h old)",
        age as f64 / 3600.0
    );
    match max_age_s {
        Some(limit) if age > limit => warning(
            "catalog",
            format!(
                "{detail}; catalog smoke records are {} hours old (refresh them)",
                age / 3600
            ),
        ),
        _ => check("catalog", true, detail),
    }
}

/// Unix seconds of `YYYY-MM-DDTHH:MM:SS[.frac]Z`.
pub fn parse_utc(ts: &str) -> Option<u64> {
    let b = ts.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || !ts.ends_with('Z') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| ts.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss).ok()
}

/// The current time in Unix seconds (0 when the clock is before 1970).
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The Bedrock data retention mode in which a model that needs AWS data review can run.
pub const SHARING_MODE: &str = ham_core::sharing::SWITCH_TO;

/// The `provider-data-sharing` line from one read of the account's mode. `region` is the Region that was asked, `setting_on` is `run.provider_sharing`,
/// and `read` is the answer or the transport failure. It is never a failure: a read that was denied or did not answer says `unknown`, and only the setting
/// on with a mode in which such a model does not run (`ham_core::sharing::mode_runs`) is a warning, with the command the account owner runs. The warning says that `ham`
/// switches the mode only for a mode it switches from (`ham_core::sharing::SWITCH_FROM`); for another it says that `ham` leaves it.
pub fn sharing_check_of(
    region: &str,
    setting_on: bool,
    read: Result<&Response, &TransportError>,
) -> Check {
    const NAME: &str = "provider-data-sharing";
    let state = if setting_on { "on" } else { "off" };
    let unknown = |why: String| {
        check(
            NAME,
            true,
            format!(
                "run.provider_sharing is {state}; the Bedrock data retention mode in {region} is unknown ({why})"
            ),
        )
    };
    let response = match read {
        Ok(r) => r,
        Err(e) => return unknown(e.to_string()),
    };
    if response.status == 403 {
        return unknown(
            "your credentials were denied; they need bedrock:GetAccountDataRetention".into(),
        );
    }
    if !(200..300).contains(&response.status) {
        return unknown(ham_core::sharing::summary(response.status, b""));
    }
    let mode = serde_json::from_slice::<serde_json::Value>(&response.body)
        .ok()
        .and_then(|v| v.get("mode").and_then(|m| m.as_str()).map(str::to_string));
    let Some(mode) = mode else {
        return unknown("the answer holds no mode".into());
    };
    let head = format!(
        "run.provider_sharing is {state}; the Bedrock data retention mode in {region} is {mode}"
    );
    match (ham_core::sharing::mode_runs(&mode), setting_on) {
        (true, true) => check(
            NAME,
            true,
            format!("{head}; a model that needs AWS data review can run"),
        ),
        (true, false) => check(
            NAME,
            true,
            format!(
                "{head}; a run on a model that needs it asks first in the terminal app, or needs the setting on"
            ),
        ),
        // `ham` switches from `default` and `inherit` alone (`ham_core::sharing::plan`), so only those two get the promise.
        (false, true) if !ham_core::sharing::SWITCH_FROM.contains(&mode.as_str()) => warning(
            NAME,
            format!(
                "{head}, in which a model that needs AWS data review does not run; ham leaves it as it is. The account owner can run: {}",
                ham_core::sharing::owner_command(region, SHARING_MODE)
            ),
        ),
        (false, true) => warning(
            NAME,
            format!(
                "{head}; ham switches it to {SHARING_MODE} when a run on a model that needs AWS data review starts, if your credentials allow bedrock:PutAccountDataRetention. The account owner can also run: aws bedrock put-account-data-retention --region {region} --mode {SHARING_MODE}"
            ),
        ),
        (false, false) => check(NAME, true, head),
    }
}

/// The `default-model` line (issue 1490): the engine and the model of a run that names none on the stage that serves `list`, with the layer it comes
/// from, by the same function as a start (`config_cmd::stage_choice`). A choice a start would refuse is a WARN with the refusal. It is advice: no
/// call is made for it and nothing is switched.
pub fn default_model_check(
    list: &ham_core::models::ModelList,
    env: &dyn Fn(&str) -> Option<String>,
    cfg: &ham_core::config::Config,
) -> Check {
    const NAME: &str = "default-model";
    let (engine, choice) = crate::config_cmd::stage_choice(list, env, cfg);
    let choice = choice.and_then(|r| {
        ham_core::request::check_choice(
            &r,
            crate::config_cmd::sharing_agreed(cfg),
            &ham_core::config::allowed_models(cfg),
        )?;
        let region = cfg.run.as_ref().and_then(|t| t.model_region.as_deref());
        ham_core::models::row_on(engine, r.model)
            .region_for(region)
            .map_err(ham_core::models::ModelError::Region)?;
        Ok(r)
    });
    match choice {
        Ok(r) => check(
            NAME,
            true,
            format!(
                "a run on {} that names no model uses {} ({}), from {}",
                engine.display_name(),
                r.model.name,
                r.model.id,
                r.source.label()
            ),
        ),
        Err(e) => warning(NAME, e.to_string()),
    }
}

/// The `provider-data-sharing` line for the backend `api` talks to, or `None` for a plane with no credentials of its own.
pub async fn sharing_check<P: ControlPlane>(api: &Api<P>, setting_on: bool) -> Option<Check> {
    let answer = api.data_retention().await?;
    Some(match &answer {
        Ok(a) => sharing_check_of(&a.region, setting_on, Ok(&a.response)),
        Err(e) => sharing_check_of("the stage's Region", setting_on, Err(e)),
    })
}

/// From this many open pull requests on, a repository is a warning; CodeCommit allows 1,000.
const MANY_OPEN: usize = 900;

/// Issue 1544: the `open-pull-requests` line from the repositories the stage may deliver to, counted with the person's own credentials. A
/// repository that was not counted is told and is no warning. `None` for no repository, and for a stand-in with no AWS account behind it.
async fn open_pull_requests_check<P: ControlPlane>(
    api: &Api<P>,
    names: &[String],
) -> Option<Check> {
    const NAME: &str = "open-pull-requests";
    let mut counts: Vec<(usize, String)> = Vec::new();
    let (mut unread, mut more) = (None, 0);
    let deadline = tokio::time::Instant::now() + DOCTOR_DEADLINE;
    let turns = std::sync::Arc::new(tokio::sync::Semaphore::new(pull_requests::AT_ONCE));
    let mut set = tokio::task::JoinSet::new();
    for name in names.iter().cloned() {
        let (api, turns) = (api.clone(), turns.clone());
        set.spawn(async move {
            let ids = async {
                let _turn = turns.acquire().await;
                pull_requests::open_ids(&api, &name, None).await
            };
            (tokio::time::timeout_at(deadline, ids).await, name)
        });
    }
    while let Some(Ok((ids, name))) = set.join_next().await {
        let why = match ids {
            Ok(Ok(ids)) => {
                counts.push((ids.len(), name));
                continue;
            }
            Ok(Err(e)) if e.code == pull_requests::GONE => continue,
            Ok(Err(e)) if e.code == pull_requests::NO_ACCOUNT => return None,
            Ok(Err(e)) => e.said,
            Err(_) => format!("no answer in {}", within(DOCTOR_DEADLINE)),
        };
        more += usize::from(unread.is_some());
        unread.get_or_insert(format!("cc:{name} was not counted: {why}"));
    }
    counts.sort_unstable_by(|a, b| b.cmp(a));
    let full = counts.partition_point(|c| c.0 >= MANY_OPEN);
    let mut parts: Vec<String> = counts[..full.max(1).min(counts.len())]
        .iter()
        .map(|(n, name)| {
            format!("cc:{name} holds {n} of the 1,000 open pull requests CodeCommit allows")
        })
        .collect();
    parts.extend(unread);
    if more > 0 {
        let were = if more == 1 { "was" } else { "were" };
        parts.push(format!("{more} more {were} not counted"));
    }
    if full > 0 {
        parts.push("a run opens none in a full repository: close old ones with `ham pr close --older-than <days>`".into());
        return Some(warning(NAME, parts.join("; ")));
    }
    (!parts.is_empty()).then(|| check(NAME, true, parts.join("; ")))
}

/// The lines read with the person's own credentials, for each backend: AWS data review and the open pull requests (issue 1544).
/// `owners` holds the backend of each allowlist entry. A backend whose checks stopped at one cause gets that cause and no call (issue 1272).
pub async fn account_checks<P: ControlPlane>(
    api: &Api<P>,
    d: &mut Doctor,
    owners: Option<&[String]>,
    sharing_on: bool,
) {
    let aliases = match (api.plane().backend_view(), api.target()) {
        (Some(view), None) => view.backends.into_iter().map(|b| Some(b.alias)).collect(),
        _ => vec![None],
    };
    for alias in aliases {
        let stopped = alias.as_deref().and_then(|a| stopped_cause(d, a));
        let lines = if let Some(cause) = stopped {
            [Some(sharing_not_checked(sharing_on, &cause)), None]
        } else {
            let api = alias.as_deref().map_or_else(|| api.clone(), |a| api.on(a));
            let own = |i: usize| owners.is_none_or(|o| o.get(i) == alias.as_ref());
            let entries = d.allowlist.iter().enumerate();
            let names: Vec<String> = entries
                .filter(|(i, _)| own(*i))
                .filter_map(|(_, r)| pull_requests::name_of(r.target.clone()))
                .collect();
            [
                sharing_check(&api, sharing_on).await,
                open_pull_requests_check(&api, &names).await,
            ]
        };
        for mut c in lines.into_iter().flatten() {
            if let Some(alias) = &alias {
                c.detail = format!("{alias}: {}", c.detail);
            }
            d.checks.push(c);
        }
    }
}

/// The `model-quotas` line (issue 1212) from the stage's model list (`GET /v1/direct/models`), or `None` when no row carries `tpmQuota` (a backend before
/// protocol 1.82.0, a stage that reads no quota): a WARN that names each model whose tokens-per-minute quota is 0 with its code, account and Region and says a
/// run on it is refused, and each model whose quota was not read with the reason; PASS when every row that carries the member was read above 0; a WARN with
/// the error when the list cannot be read. It is advice and never a failure. Each model is named once, whatever the engines that list it.
pub fn quota_check(
    list: Result<&ham_core::models::ModelList, &dyn std::fmt::Display>,
) -> Option<Check> {
    use ham_core::models::QuotaState;
    const NAME: &str = "model-quotas";
    let list = match list {
        Ok(l) => l,
        Err(e) => return Some(warning(NAME, format!("GET /v1/direct/models: {e}"))),
    };
    let rows: Vec<_> = list
        .models
        .iter()
        .flat_map(|m| m.quotas().map(move |q| (m, q)))
        .collect();
    if rows.is_empty() {
        return None;
    }
    let mut zero: Vec<String> = Vec::new();
    let mut unread: Vec<String> = Vec::new();
    let mut accounts: Vec<&str> = Vec::new();
    for (m, q) in &rows {
        if !accounts.contains(&q.account.as_str()) {
            accounts.push(&q.account);
        }
        let named = format!(
            "{} ({}) quota {} in account {} ({})",
            m.name, m.id, q.code, q.account, q.region
        );
        let list = match q.state {
            QuotaState::Zero => &mut zero,
            QuotaState::Unread => &mut unread,
            QuotaState::Available => continue,
        };
        let line = match q.state {
            QuotaState::Unread => format!(
                "{named}: {}",
                q.reason.as_deref().unwrap_or("no reason given")
            ),
            _ => named,
        };
        if !list.contains(&line) {
            list.push(line);
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if !zero.is_empty() {
        parts.push(format!(
            "tokens-per-minute quota 0, so a run on it is refused: {}",
            zero.join("; ")
        ));
    }
    if !unread.is_empty() {
        parts.push(format!("quota not read: {}", unread.join("; ")));
    }
    Some(if parts.is_empty() {
        check(
            NAME,
            true,
            format!(
                "every tokens-per-minute quota the stage read is above 0 (account {})",
                accounts.join(", ")
            ),
        )
    } else {
        warning(NAME, parts.join(" | "))
    })
}

/// Issue 1283: the lines of the limits that can stop work, after `model-quotas`: `quota-use` from the stage's model list (each quota with the use the
/// stage measured and both sources; no line when no quota carries a use, as from a stage before protocol 1.85.0), then `session-limits` and
/// `throttled-runs` from `GET /v1/limits` (the session quotas of the account with the sessions in use, and the caller's runs a throttled retry
/// holds back; no line from a stage that answers 404, before the route). Every line is advice: a WARN or a PASS, never a failure, so the exit
/// code stays what the other checks make it. Another failure of the read is one WARN `session-limits` line with the error.
pub fn limits_checks(
    list: Option<&ham_core::models::ModelList>,
    limits: Result<&harness_protocol::limits::LimitsResponse, &ApiError>,
) -> Vec<Check> {
    let advice = |l: ham_core::limits::DoctorLine| {
        if l.warn {
            warning(l.name, l.detail)
        } else {
            check(l.name, true, l.detail)
        }
    };
    let mut out: Vec<Check> = list
        .and_then(ham_core::limits::quota_use_line)
        .into_iter()
        .map(advice)
        .collect();
    match limits {
        Ok(a) => out.extend(ham_core::limits::limits_lines(a).into_iter().map(advice)),
        Err(ApiError::Http { status: 404, .. }) => {}
        Err(e) => out.push(warning(
            ham_core::limits::SESSION_LIMITS_CHECK,
            format!("GET /v1/limits: {e}"),
        )),
    }
    out
}

/// The checks against `api` (`profile` names the credentials in the failure text), with no catalog age limit.
pub async fn checks<P: ControlPlane>(api: &Api<P>, endpoint: &str, profile: &str) -> Doctor {
    checks_at(api, endpoint, profile, None, unix_now()).await
}

/// [`checks`] with the catalog age limit of `ham doctor --catalog-max-age <hours>` and the clock (`now`, Unix seconds) given. The hours
/// become seconds with a saturating product, so the largest value means "no record is old enough" and never overflows.
pub async fn checks_at<P: ControlPlane>(
    api: &Api<P>,
    endpoint: &str,
    profile: &str,
    catalog_max_age_hours: Option<u64>,
    now: u64,
) -> Doctor {
    let max_age_s = catalog_max_age_hours.map(|h| h.saturating_mul(3600));
    let mut out = Vec::new();
    // Issue 1271: the identity call makes one attempt for a failure of the transport, as each of several backends does, so a
    // refused connection is reported at once; an answer the retry policy names (HTTP 429, 5xx) is asked again with it.
    let once = api.clone().with_retry(Retry {
        attempts: 1,
        ..api.retry()
    });
    let mut who = once.whoami().await;
    if matches!(&who, Err(e @ ApiError::Http { .. }) if e.is_retryable()) {
        who = api.whoami().await;
    }
    // Why the version was not read, when the identity call got no answer of the backend: the versions line names it (issue 1272).
    let mut unread: Option<String> = None;
    match who {
        Ok(w) => {
            out.push(check("identity", true, identity_detail(&w, profile)));
            out.push(check("api", true, format!("{endpoint} answered")));
        }
        Err(e) => {
            // Issue 1470: a credentials failure of a profile that cannot be used names what to check, as the banner of `ham runs` does.
            let cause = match &e {
                ApiError::Transport(TransportError::Credentials(_) | TransportError::Sign(_)) => {
                    ham_core::backends::with_profile_fix(&e.to_string())
                }
                _ => e.to_string(),
            };
            out.push(check(
                "identity",
                false,
                format!("profile {profile}: {cause}"),
            ));
            out.push(match &e {
                ApiError::Http { status, .. } => {
                    check("api", true, format!("{endpoint} answered HTTP {status}"))
                }
                _ => check("api", false, format!("{endpoint} not reached: {e}")),
            });
            if let ApiError::Transport(te) = &e {
                unread = Some(match te {
                    TransportError::Credentials(_) | TransportError::Sign(_) => cause,
                    _ => format!("not reachable: {endpoint}: {e}"),
                });
            }
        }
    }
    // A backend the identity call could not reach is asked once for each later call too: its lines stay those of one backend, without the
    // retries of a refused connection.
    let api = if unread.is_some() { &once } else { api };
    // The versions line sits after identity and api; it is written once every call has answered, so it holds the newest header seen.
    let versions_at = out.len();
    out.push(match api.models().await {
        Ok(m) => {
            let smoked = offered_smokes(&m);
            catalog_check_limited(smoked.len(), &smoked, now, max_age_s)
        }
        Err(e) => check("catalog", false, format!("GET /v1/models: {e}")),
    });
    out.push(check("git-host", true, GIT_HOST_MODES));
    let allowlist = match api.list_repos().await {
        Ok(r) => {
            out.push(check("allowlist", true, format!("{} entries", r.len())));
            r
        }
        Err(e) => {
            out.push(check("allowlist", false, e.to_string()));
            Vec::new()
        }
    };
    // Issue 1212: the tokens-per-minute quotas the stage read for its models, after the allowlist; no line when its list carries none.
    let models = api.direct_models().await;
    if let Some(c) = quota_check(models.as_ref().map_err(|e| e as &dyn std::fmt::Display)) {
        out.push(c);
    }
    // Issue 1283: the measured use of each quota, the account's session limits and the runs a throttled retry holds back.
    out.extend(limits_checks(
        models.as_ref().ok(),
        api.limits().await.as_ref(),
    ));
    let seen = version::backend();
    out.insert(
        versions_at,
        match (&unread, seen.as_deref()) {
            (Some(cause), None) => versions_not_read(version::CLIENT, cause),
            (_, seen) => versions_check_for(version::CLIENT, seen, version::generation()),
        },
    );
    Doctor {
        checks: out,
        allowlist,
        lists: models.ok().map(|l| (None, l)).into_iter().collect(),
    }
}

/// How long one backend has for all of its checks when `ham doctor` holds several backends.
pub const DOCTOR_DEADLINE: Duration = Duration::from_secs(20);

/// The words of the source that signs when the `AWS_*` environment variables win over the profile `profile` names (issue 1472).
fn environment_source(profile: &str) -> String {
    format!("signed with the AWS_* environment variables; the profile {profile} is not read")
}

/// The profile label of `ham doctor` for a backend that names `profile` (`default` when it names none): the name, and under
/// `aws_env_credentials = "first"` with a complete pair in the environment, the name with the source in parentheses (issue 1472).
pub fn profile_label(profile: Option<&str>, policy: ham_core::config::AwsEnvCredentials) -> String {
    match profile.filter(|p| !p.is_empty()) {
        Some(p) if crate::sigv4::environment_wins(Some(p), policy) => {
            format!("{p} ({})", environment_source(p))
        }
        Some(p) => p.to_string(),
        None => "default".to_string(),
    }
}

/// The detail of a passing identity line: the principal and the account, and the source when the label of [`profile_label`] names the
/// environment.
fn identity_detail(w: &harness_protocol::api::v1::WhoAmIResponse, profile: &str) -> String {
    let id = format!("{} account {}", w.principal_arn, w.account);
    match profile
        .split_once(" (")
        .filter(|(p, rest)| *rest == format!("{})", environment_source(p)))
    {
        Some((p, _)) => format!("{id}; {}", environment_source(p)),
        None => id,
    }
}

/// One backend `ham doctor` checks: its alias, its address and the profile that signs for it (the last two for the words of a failure).
#[derive(Clone, Debug)]
pub struct DoctorTarget {
    pub alias: String,
    pub endpoint: String,
    pub profile: String,
}

fn within(deadline: Duration) -> String {
    if deadline.as_millis() < 1000 {
        format!("{} ms", deadline.as_millis())
    } else {
        format!("{} s", deadline.as_secs())
    }
}

/// The versions line of a backend whose version was not read, because its calls were not made or got no answer (issue 1272): it names the
/// cause, never "the backend reports no version". Advice, as every versions line.
pub fn versions_not_read(client: &str, cause: &str) -> Check {
    warning(
        "versions",
        format!("ham v{client} | backend v?.??; the version was not read: {cause}"),
    )
}

/// What one backend's checks hold so far (issue 1272): the lines, the allowlist entries, the check and the call still waiting, and the cause
/// that ended its calls early. A backend that runs out of time keeps the lines it has, and the next lines name what was still waiting.
#[derive(Default)]
struct Partial {
    checks: Vec<Check>,
    allowlist: Vec<RepoAllowView>,
    list: Option<ham_core::models::ModelList>,
    waiting: (&'static str, &'static str),
    unread: Option<String>,
}

fn partial(p: &std::sync::Mutex<Partial>) -> std::sync::MutexGuard<'_, Partial> {
    p.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Why the other calls of a backend are not made after a failed identity call (issue 1272).
enum Skip {
    /// Its credentials cannot sign: the identity line names the profile and the cause.
    Profile(String),
    /// Its endpoint cannot be reached: the lines name the endpoint and the transport's reason, and no profile.
    Unreachable(String),
}

/// The [`Skip`] of a failed identity call, or `None` for an answer of the backend (an HTTP status, a body that does not decode): the checks
/// then go on as before.
fn skipped<P: ControlPlane>(api: &Api<P>, t: &DoctorTarget, e: &ApiError) -> Option<Skip> {
    let ApiError::Transport(te) = e else {
        return None;
    };
    // A plane that could not be built is a `Local` refusal; the health says whether its build failed for its credentials.
    let signed_out = || {
        api.plane()
            .backend_view()
            .and_then(|v| v.info(&t.alias).map(|i| i.health.clone()))
            .is_some_and(|h| matches!(h, ham_core::backends::Health::SignedOut { .. }))
    };
    // Issue 1470: the cause of a credentials failure names what to check when the profile cannot be used.
    let fixed = || ham_core::backends::with_profile_fix(&e.to_string());
    Some(match te {
        TransportError::Credentials(_) | TransportError::Sign(_) => Skip::Profile(fixed()),
        TransportError::Local(_) if signed_out() => Skip::Profile(fixed()),
        _ => Skip::Unreachable(format!("not reachable: {}: {e}", t.endpoint)),
    })
}

/// The checks of one of several backends, written into `p` as they come (issue 1272). The identity call makes one attempt for a failure of
/// the transport, so a refused connection is reported at once and not after the retries; an answer the retry policy names (HTTP 429, 5xx) is
/// asked again with it. A backend whose credentials cannot sign, or whose endpoint cannot be reached, gets that one cause on every line, and
/// its other calls are not made.
async fn backend_checks<P: ControlPlane>(
    api: &Api<P>,
    t: &DoctorTarget,
    max_age_s: Option<u64>,
    now: u64,
    p: &std::sync::Mutex<Partial>,
) {
    let push = |c: Check| partial(p).checks.push(c);
    let wait = |name: &'static str, route: &'static str| partial(p).waiting = (name, route);
    wait("identity", "GET /v1/whoami");
    let once = api.clone().with_retry(Retry {
        attempts: 1,
        ..api.retry()
    });
    let mut who = once.whoami().await;
    if matches!(&who, Err(e @ ApiError::Http { .. }) if e.is_retryable()) {
        who = api.whoami().await;
    }
    let e = match who {
        Ok(w) => {
            let id = identity_detail(&w, &t.profile);
            push(check("identity", true, id));
            push(check("api", true, format!("{} answered", t.endpoint)));
            None
        }
        Err(e) => Some(e),
    };
    if let Some(e) = e {
        let Some(skip) = skipped(api, t, &e) else {
            push(check(
                "identity",
                false,
                format!("profile {}: {e}", t.profile),
            ));
            push(match &e {
                ApiError::Http { status, .. } => check(
                    "api",
                    true,
                    format!("{} answered HTTP {status}", t.endpoint),
                ),
                _ => check("api", false, format!("{} not reached: {e}", t.endpoint)),
            });
            return later_checks(api, max_age_s, now, p).await;
        };
        let cause = match skip {
            Skip::Profile(cause) => {
                push(check(
                    "identity",
                    false,
                    format!("profile {}: {cause}", t.profile),
                ));
                let api_line = format!("not checked: {} was not called: {cause}", t.endpoint);
                push(check("api", false, api_line));
                cause
            }
            Skip::Unreachable(cause) => {
                push(check("identity", false, format!("not checked: {cause}")));
                push(check("api", false, cause.clone()));
                cause
            }
        };
        let not_checked = format!("not checked: {cause}");
        push(check("catalog", false, not_checked.clone()));
        push(warning("git-host", not_checked.clone()));
        push(check("allowlist", false, not_checked.clone()));
        push(warning("model-quotas", not_checked));
        partial(p).unread = Some(cause);
        return;
    }
    later_checks(api, max_age_s, now, p).await;
}

/// The checks after identity and api of one of several backends: catalog, git-host, allowlist and model-quotas, as one backend has them.
async fn later_checks<P: ControlPlane>(
    api: &Api<P>,
    max_age_s: Option<u64>,
    now: u64,
    p: &std::sync::Mutex<Partial>,
) {
    let push = |c: Check| partial(p).checks.push(c);
    let wait = |name: &'static str, route: &'static str| partial(p).waiting = (name, route);
    wait("catalog", "GET /v1/models");
    push(match api.models().await {
        Ok(m) => {
            let smoked = offered_smokes(&m);
            catalog_check_limited(smoked.len(), &smoked, now, max_age_s)
        }
        Err(e) => check("catalog", false, format!("GET /v1/models: {e}")),
    });
    push(check("git-host", true, GIT_HOST_MODES));
    wait("allowlist", "GET /v1/repos");
    match api.list_repos().await {
        Ok(r) => {
            push(check("allowlist", true, format!("{} entries", r.len())));
            partial(p).allowlist = r;
        }
        Err(e) => push(check("allowlist", false, e.to_string())),
    }
    wait("model-quotas", "GET /v1/direct/models");
    let quotas = api.direct_models().await;
    if let Some(c) = quota_check(quotas.as_ref().map_err(|e| e as &dyn std::fmt::Display)) {
        push(c);
    }
    // Issue 1283: the limit lines of this backend, from what it answered. A backend that runs out of time before this read gets none of them
    // (`timed_out` names only the checks of before), so a slow backend's lines are what they were.
    wait("session-limits", "GET /v1/limits");
    let limits = api.limits().await;
    for c in limits_checks(quotas.as_ref().ok(), limits.as_ref()) {
        push(c);
    }
    partial(p).list = quotas.ok();
    partial(p).waiting = ("", "");
}

/// The lines of a backend that ran out of time (issue 1272): the lines its calls gave, then the one still waiting, which names its call and the
/// deadline, then a line for each check that was not reached. No line blames the profile: the calls were made and did not end in time.
fn timed_out(t: &DoctorTarget, mut p: Partial, deadline: Duration) -> Partial {
    let (name, route) = p.waiting;
    let why = format!(
        "no answer in {}: {} did not answer {route}",
        within(deadline),
        t.endpoint
    );
    let have = |p: &Partial, n: &str| p.checks.iter().any(|c| c.name == n);
    for n in [
        "identity",
        "api",
        "catalog",
        "git-host",
        "allowlist",
        "model-quotas",
    ] {
        if have(&p, n) {
            continue;
        }
        let line = if n == "git-host" {
            warning(n, format!("not checked: {why}"))
        } else if n == name || (n == "api" && name == "identity") {
            check(n, false, why.clone())
        } else if n == "model-quotas" {
            warning(n, format!("not checked: {why}"))
        } else {
            check(n, false, format!("not checked: {why}"))
        };
        p.checks.push(line);
    }
    // Issue 1283: the limits read was the one still waiting: its line says so, as advice.
    if name == ham_core::limits::SESSION_LIMITS_CHECK && !have(&p, name) {
        p.checks.push(warning(
            ham_core::limits::SESSION_LIMITS_CHECK,
            format!("not checked: {why}"),
        ));
    }
    p.unread.get_or_insert(why);
    p
}

/// The checks of several backends: every backend is checked at once, each with its own `deadline` for all of its checks, so
/// one backend that does not answer costs one deadline and no more. The result holds the checks of each backend in the order of `targets`,
/// every detail led by the alias, a versions line of each from what its own answers reported, and the allowlist entries of every backend, each
/// with its alias. A backend that cannot sign or cannot be reached has one cause on every line (`backend_checks`); one that ran out of time
/// keeps the lines it has, the others name the call that was still waiting, and it is marked slow for the banners.
pub async fn checks_many<P: ControlPlane>(
    api: &Api<P>,
    targets: &[DoctorTarget],
    catalog_max_age_hours: Option<u64>,
    now: u64,
    deadline: Duration,
) -> Doctor {
    checks_each(api, targets, catalog_max_age_hours, now, deadline)
        .await
        .doctor
}

/// The report of several backends and the backend of each allowlist entry (issue 1271, point 4).
#[derive(Clone, Debug, Default)]
pub struct Owned {
    pub doctor: Doctor,
    /// The alias of the backend of each entry of `doctor.allowlist`, in the same order.
    pub backends: Vec<String>,
}

/// [`checks_many`] with the backend of each allowlist entry, for [`report_of`].
pub async fn checks_each<P: ControlPlane>(
    api: &Api<P>,
    targets: &[DoctorTarget],
    catalog_max_age_hours: Option<u64>,
    now: u64,
    deadline: Duration,
) -> Owned {
    let max_age_s = catalog_max_age_hours.map(|h| h.saturating_mul(3600));
    let mut set = tokio::task::JoinSet::new();
    for (i, t) in targets.iter().cloned().enumerate() {
        let one = api.on(&t.alias);
        set.spawn(async move {
            let p = std::sync::Mutex::new(Partial::default());
            let r =
                tokio::time::timeout(deadline, backend_checks(&one, &t, max_age_s, now, &p)).await;
            let p = p
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (i, p, r.is_ok())
        });
    }
    let mut results: Vec<Option<(Partial, bool)>> = (0..targets.len()).map(|_| None).collect();
    while let Some(joined) = set.join_next().await {
        if let Ok((i, p, done)) = joined {
            results[i] = Some((p, done));
        }
    }
    let mut all = Doctor::default();
    let mut owners: Vec<String> = Vec::new();
    for (t, result) in targets.iter().zip(results) {
        let mut p = match result {
            Some((p, true)) => p,
            Some((p, false)) => {
                api.plane().note_slow(&t.alias);
                timed_out(t, p, deadline)
            }
            None => {
                api.plane().note_slow(&t.alias);
                timed_out(t, Partial::default(), deadline)
            }
        };
        let seen = api
            .plane()
            .backend_view()
            .and_then(|v| v.info(&t.alias).and_then(|i| i.version.clone()));
        let versions = match (&p.unread, seen) {
            (_, Some(v)) => versions_check(version::CLIENT, Some(&v)),
            (Some(cause), None) => versions_not_read(version::CLIENT, cause),
            (None, None) => versions_check(version::CLIENT, None),
        };
        // The versions line keeps its place of before for several backends: the last line of the backend.
        p.checks.push(versions);
        for c in &mut p.checks {
            c.detail = format!("{}: {}", t.alias, c.detail);
        }
        all.checks.append(&mut p.checks);
        owners.extend(std::iter::repeat_n(t.alias.clone(), p.allowlist.len()));
        all.allowlist.append(&mut p.allowlist);
        all.lists
            .extend(p.list.take().map(|l| (Some(t.alias.clone()), l)));
    }
    Owned {
        doctor: all,
        backends: owners,
    }
}

/// The lines `ham doctor` adds for the config file: one for each finding (a warning passes), one more when a newer file blocks run starts.
/// A file that is absent or has nothing to report adds none, so the output of a healthy machine is what it always was.
pub fn config_checks(env: &dyn Fn(&str) -> Option<String>) -> Vec<Check> {
    let line = |pass: bool, warn: bool, detail: String| Check {
        name: "config",
        pass,
        warn,
        detail: sanitize_line(&detail),
    };
    let loaded = match crate::config_cmd::load_file(env) {
        Ok(l) => l,
        Err(e) => return vec![line(false, false, e)],
    };
    let mut checks: Vec<Check> = loaded
        .read
        .findings
        .iter()
        .map(|f| {
            let warning = f.severity == Severity::Warning;
            line(warning, warning, f.render())
        })
        .collect();
    if let Some(why) = crate::config_cmd::blocks_runs(&loaded) {
        checks.push(line(false, false, why));
    }
    checks
}

/// One allowlist entry as `ham doctor` prints it, indented under the line of the allowlist.
pub fn entry_line(e: &RepoAllowView) -> String {
    format!(
        "  {} added by {} at {}",
        e.target,
        sanitize_line(&e.added_by),
        sanitize_line(&e.added_at)
    )
}

/// The index of the check line the allowlist entries are printed under: the passing `allowlist` line whose count is the number
/// of entries held, else the last `allowlist` line. With several backends each has its own line, led by its alias, and the entries
/// held are those of the first backend that has any. `None` for a report without such a line: the entries are then printed last.
fn entries_under(checks: &[Check], entries: usize) -> Option<usize> {
    let counted = format!("{entries} entries");
    let own = |c: &Check| c.name == "allowlist";
    checks
        .iter()
        .position(|c| own(c) && c.pass && c.detail.rsplit(": ").next() == Some(counted.as_str()))
        .or_else(|| checks.iter().rposition(own))
}

/// Issue 864: `answer` with the member `updating` while the stage updates; as it was otherwise.
pub(crate) fn with_updating(mut answer: serde_json::Value, updating: bool) -> serde_json::Value {
    if updating {
        answer["updating"] = json!(true);
    }
    answer
}

fn says_updating(d: &Doctor) -> bool {
    d.checks
        .iter()
        .any(|c| c.name == ham_core::update::STAGE_UPDATING)
}

/// Writes the checks and the allowlist; the exit code. The entries of the allowlist follow the line of the allowlist
/// ([`entries_under`]): they stood after the last check, under the line of whatever check came last.
pub fn report(d: &Doctor, json: bool, out: &Output) -> i32 {
    let checks = &d.checks;
    if json {
        let c: Vec<serde_json::Value> = checks
            .iter()
            .map(
                |c| json!({"name": c.name, "pass": c.pass, "level": c.level(), "detail": c.detail}),
            )
            .collect();
        let v = json!({ "checks": c, "allowlist": d.allowlist });
        out.out_line(with_updating(v, says_updating(d)));
    } else {
        let under = entries_under(checks, d.allowlist.len());
        for (i, c) in checks.iter().enumerate() {
            out.out_line(format!(
                "{} {} {}",
                c.level().to_uppercase(),
                c.name,
                c.detail
            ));
            if under == Some(i) {
                for e in &d.allowlist {
                    out.out_line(entry_line(e));
                }
            }
        }
        if under.is_none() {
            for e in &d.allowlist {
                out.out_line(entry_line(e));
            }
        }
    }
    if checks.iter().all(|c| c.pass) {
        0
    } else {
        ham_core::exit::ERROR
    }
}

/// [`report`] for several backends (issue 1271, point 4): each backend's allowlist entries are printed under that backend's own `allowlist`
/// line (the line whose detail is led by its alias), and with `--json` each entry of `allowlist` carries a `backend` member with its alias. A
/// backend whose allowlist could not be read has its FAIL line and no entries. The exit code is [`report`]'s.
pub fn report_of(owned: &Owned, json: bool, out: &Output) -> i32 {
    let d = &owned.doctor;
    let owner = |i: usize| owned.backends.get(i).map_or("", String::as_str);
    if json {
        let c: Vec<serde_json::Value> = d
            .checks
            .iter()
            .map(
                |c| json!({"name": c.name, "pass": c.pass, "level": c.level(), "detail": c.detail}),
            )
            .collect();
        let entries: Vec<serde_json::Value> = d
            .allowlist
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut v = serde_json::to_value(e).unwrap_or_default();
                if let Some(m) = v.as_object_mut() {
                    m.insert("backend".to_string(), json!(owner(i)));
                }
                v
            })
            .collect();
        let v = json!({ "checks": c, "allowlist": entries });
        out.out_line(with_updating(v, says_updating(d)));
    } else {
        let mut printed = vec![false; d.allowlist.len()];
        for c in &d.checks {
            out.out_line(format!(
                "{} {} {}",
                c.level().to_uppercase(),
                c.name,
                c.detail
            ));
            if c.name != "allowlist" {
                continue;
            }
            for (i, e) in d.allowlist.iter().enumerate() {
                if !printed[i] && c.detail.starts_with(&format!("{}: ", owner(i))) {
                    printed[i] = true;
                    out.out_line(entry_line(e));
                }
            }
        }
        for (i, e) in d.allowlist.iter().enumerate() {
            if !printed[i] {
                out.out_line(entry_line(e));
            }
        }
    }
    if d.checks.iter().all(|c| c.pass) {
        0
    } else {
        ham_core::exit::ERROR
    }
}

/// The cause that ended the checks of the backend `alias` early (issue 1272): the text after `not checked: ` of its catalog line, which
/// [`checks_each`] writes for a backend that cannot sign, cannot be reached or ran out of time. `None` when its checks ran.
pub fn stopped_cause(d: &Doctor, alias: &str) -> Option<String> {
    let lead = format!("{alias}: not checked: ");
    d.checks
        .iter()
        .find(|c| c.name == "catalog" && c.detail.starts_with(&lead))
        .and_then(|c| c.detail.get(lead.len()..))
        .map(str::to_string)
}

/// The `provider-data-sharing` line of a backend whose checks stopped at `cause` (issue 1272): the setting, and the mode not read for that
/// cause. A WARN: the mode was not checked, and it is advice, never a failure, as every line of this check.
pub fn sharing_not_checked(setting_on: bool, cause: &str) -> Check {
    let state = if setting_on { "on" } else { "off" };
    warning(
        "provider-data-sharing",
        format!(
            "run.provider_sharing is {state}; the Bedrock data retention mode was not read: {cause}"
        ),
    )
}
