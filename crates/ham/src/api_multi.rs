//! The reads of the Runs list when the client holds several backends: every backend is asked at once, each with its own deadline, the
//! answers are merged newest first in memory with a watermark ([`ham_core::backends::merge_first`]), a backend that fails or is slow leaves the
//! others on screen, and the rows of a backend that failed stay (marked stale) from its last good read. Nothing is written to disk.

use crate::api::{Api, ApiError, Retry};
use crate::http::{ControlPlane, TransportError};
use ham_core::backends::{Local, MergedRow, Page, merge_all, merge_first, second_of};
use ham_core::run_index::{RunFilter, RunRow};
use ham_core::runfilter::FIRST_PAGE;
use std::time::Duration;

/// How long one backend has for one page of a read on the timer.
pub const TIMER_DEADLINE: Duration = Duration::from_secs(5);

/// How long one backend has for one page of a read the person asked for (`r`, `ham runs`).
pub const MANUAL_DEADLINE: Duration = Duration::from_secs(15);

/// `read` within [`MANUAL_DEADLINE`], or why it gave nothing.
pub(crate) async fn within_deadline<T>(
    read: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, String> {
    match tokio::time::timeout(MANUAL_DEADLINE, read).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err(format!("no answer in {} s", MANUAL_DEADLINE.as_secs())),
    }
}

/// The rows kept for a backend after a read of its newest page that says more follow: the page, then the rows of the earlier read that are
/// not in the page and are not newer than the page's oldest row (to the second, as the list orders them). Rows of the earlier read inside the
/// range the page covers are replaced by the page; the older ones stay until a read of every page replaces them. One row for each run id,
/// newest first.
fn keep_older(fresh: &[RunRow], old: &[RunRow]) -> Vec<RunRow> {
    let Some(oldest) = fresh.iter().map(|r| second_of(&r.summary.created_at)).min() else {
        return old.to_vec();
    };
    let ids: std::collections::HashSet<&str> =
        fresh.iter().map(|r| r.summary.run_id.as_str()).collect();
    let mut kept: Vec<RunRow> = fresh.to_vec();
    kept.extend(
        old.iter()
            .filter(|r| {
                !ids.contains(r.summary.run_id.as_str())
                    && second_of(&r.summary.created_at) <= oldest
            })
            .cloned(),
    );
    kept.sort_by(|a, b| {
        second_of(&b.summary.created_at)
            .cmp(second_of(&a.summary.created_at))
            .then_with(|| b.summary.run_id.cmp(&a.summary.run_id))
    });
    kept
}

/// What one backend gave: its rows and whether more follow, or why it gave none.
type BackendRead = Result<(Vec<RunRow>, bool), ApiError>;

/// Issue 1299: the rows of a filtered read of the run list ([`Api::every_backend_rows_matching`]).
#[derive(Clone, Debug, Default)]
pub struct MatchingRows {
    /// The rows of every backend that answered, newest first.
    pub rows: Vec<RunRow>,
    /// Each backend whose read failed, with why, in config order. Empty with one backend, whose failure fails the read.
    pub failed: Vec<(String, String)>,
    /// The run ids each backend that answered listed, in config order: the backend field of a line is judged from them. Empty with one
    /// backend.
    pub listed: Vec<(String, std::collections::BTreeSet<String>)>,
}

/// A repeated token or this many pages end a walk of one backend.
const MAX_PAGES: usize = 2000;

impl<P: ControlPlane> Api<P> {
    /// The reads of this Api go to the backend `alias` only (and its start, and every call about a run it makes).
    #[must_use]
    pub fn on(&self, alias: &str) -> Self {
        let mut a = self.clone();
        a.target = Some(std::sync::Arc::from(alias));
        a
    }

    /// This Api aimed at no backend: a read of the list goes to every backend, and a call about a run to the backend that holds it (issue
    /// 757: the runs of a ticket, read for a start that `backends::aim` aimed at one backend).
    #[must_use]
    pub fn unaimed(&self) -> Self {
        let mut a = self.clone();
        a.target = None;
        a
    }

    /// The backend this Api is aimed at, if it is aimed at one.
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    /// The deadlines of one page of a read on the timer and of a read the person asked for.
    #[must_use]
    pub fn with_list_deadlines(mut self, timer: Duration, manual: Duration) -> Self {
        self.list_deadlines = (timer, manual);
        self
    }

    /// The aliases to read when this Api names no backend and the plane holds two or more.
    pub(crate) fn multi_aliases(&self) -> Option<Vec<String>> {
        if self.target.is_some() {
            return None;
        }
        self.plane
            .backend_view()
            .map(|v| v.backends.into_iter().map(|b| b.alias).collect())
    }

    /// This Api aimed at the backend that holds `run_id`, when the plane knows it (a read of `GET /v1/runs?q=<run id>` is a list route).
    pub(crate) fn owner_of(&self, run_id: &str) -> Self {
        match (self.target.as_deref(), self.plane.backend_of(run_id)) {
            (None, Some(alias)) => self.on(&alias),
            _ => self.clone(),
        }
    }

    /// One backend's rows under `filter`: its newest page (`all` false) or every page. A page that runs past `deadline` is a timeout.
    async fn backend_rows(
        &self,
        alias: &str,
        all: bool,
        deadline: Duration,
        filter: &RunFilter,
    ) -> Result<(Vec<RunRow>, bool), ApiError> {
        let api = self.on(alias).with_retry(Retry {
            attempts: 2,
            base: Duration::from_millis(200),
        });
        let mut rows: Vec<RunRow> = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page = match tokio::time::timeout(deadline, api.run_rows(filter, token.as_deref()))
                .await
            {
                Ok(r) => r?,
                Err(_) => {
                    self.plane.note_slow(alias);
                    return Err(ApiError::Transport(TransportError::Timeout(format!(
                        "{alias}: no answer in {} s",
                        deadline.as_secs().max(1)
                    ))));
                }
            };
            rows.extend(page.runs);
            match page.next_token {
                Some(t) if all && token.as_deref() != Some(t.as_str()) => token = Some(t),
                Some(_) => return Ok((rows, !all)),
                None => return Ok((rows, false)),
            }
        }
        Ok((rows, false))
    }

    /// The search of the open box over every backend (issue 1271): `GET /v1/search` of each backend at once, each with the deadline of a read the
    /// person asked for, and each backend's answer or the words of its failure, in the order of the backends. `None` when this Api names a backend
    /// or the plane holds one: the caller sends the one search of before ([`Api::search_runs`]).
    pub(crate) async fn search_each_backend(
        &self,
        query: &ham_core::runsearch::SearchQuery,
    ) -> Option<Vec<crate::tui::search_merge::BackendAnswer>> {
        let aliases = self.multi_aliases()?;
        let deadline = self.list_deadlines.1;
        let mut set = tokio::task::JoinSet::new();
        for (i, alias) in aliases.iter().cloned().enumerate() {
            let api = self.on(&alias).with_retry(Retry {
                attempts: 2,
                base: Duration::from_millis(200),
            });
            let query = query.clone();
            set.spawn(async move {
                let r = match tokio::time::timeout(deadline, api.search_runs(&query)).await {
                    Ok(r) => r.map_err(|e| e.to_string()),
                    Err(_) => {
                        api.plane.note_slow(&alias);
                        Err(format!("no answer in {} s", deadline.as_secs().max(1)))
                    }
                };
                (i, r)
            });
        }
        let mut results: Vec<Option<Result<_, String>>> =
            (0..aliases.len()).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            if let Ok((i, r)) = joined {
                results[i] = Some(r);
            }
        }
        Some(
            aliases
                .into_iter()
                .zip(results)
                .map(|(alias, r)| {
                    (
                        alias,
                        r.unwrap_or_else(|| {
                            Err("the search stopped before it answered".to_string())
                        }),
                    )
                })
                .collect(),
        )
    }

    /// The merged rows of every backend and whether more exist than they show. `all` reads every page of every backend; otherwise the newest
    /// page of each is merged with the watermark. A backend that fails, is slow or is paused (its login lapsed, on a timer read) contributes
    /// the rows of its last good read, marked stale, or none; the read fails only when no backend gave anything and some failed.
    pub(crate) async fn multi_rows(
        &self,
        aliases: Vec<String>,
        all: bool,
        timer: bool,
    ) -> Result<(Vec<RunRow>, bool), ApiError> {
        self.multi_rows_noting(aliases, all, timer)
            .await
            .map(|(rows, more, _)| (rows, more))
    }

    /// Issue 757: [`Api::multi_rows`] of every page, with each backend whose own read failed and why, in config order: its rows are none or
    /// the ones of an earlier read. A failure the backend's health does not show (a 4xx of the service, a body that does not parse) is
    /// named too, so the same-ticket check never takes such a list for a whole one.
    pub async fn every_backend_rows(
        &self,
    ) -> Result<(Vec<RunRow>, Vec<(String, String)>), ApiError> {
        match self.multi_aliases() {
            Some(aliases) => self
                .multi_rows_noting(aliases, true, false)
                .await
                .map(|(rows, _, failed)| (rows, failed)),
            None => self.list_run_rows().await.map(|rows| (rows, Vec::new())),
        }
    }

    /// Issue 1299: every page of the run list under `filter` (the server filter, `q` for `ham runs --q`), from every backend at once with
    /// the deadline of a read the person asked for, merged newest first, one row of each run that one stage holds under several aliases.
    /// With one backend (or an Api aimed at one) it is [`Api::run_rows_all`] of that backend. A backend whose read failed gives no rows and
    /// is named with why in `failed`; the read fails only when no backend answered. A filtered read never replaces the rows a backend's
    /// last read of its whole list left (the Runs screen keeps them), so a search typed in the terminal app changes no list on screen.
    pub async fn every_backend_rows_matching(
        &self,
        filter: &RunFilter,
    ) -> Result<MatchingRows, ApiError> {
        let Some(aliases) = self.multi_aliases() else {
            return self.run_rows_all(filter).await.map(|rows| MatchingRows {
                rows,
                ..MatchingRows::default()
            });
        };
        self.plane.retry_down();
        let deadline = self.list_deadlines.1;
        let mut set = tokio::task::JoinSet::new();
        for (i, alias) in aliases.iter().cloned().enumerate() {
            let api = self.clone();
            let filter = filter.clone();
            set.spawn(async move { (i, api.backend_rows(&alias, true, deadline, &filter).await) });
        }
        let mut results: Vec<Option<BackendRead>> = (0..aliases.len()).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            if let Ok((i, r)) = joined {
                results[i] = Some(r);
            }
        }
        let mut pages: Vec<Page<RunRow>> = Vec::new();
        let mut out = MatchingRows::default();
        for (alias, result) in aliases.iter().zip(results) {
            match result {
                Some(Ok((rows, _))) => {
                    out.listed.push((
                        alias.clone(),
                        rows.iter().map(|r| r.summary.run_id.clone()).collect(),
                    ));
                    pages.push(Page {
                        alias: alias.clone(),
                        rows: rows
                            .into_iter()
                            .map(|r| (r.summary.created_at.clone(), r.summary.run_id.clone(), r))
                            .collect(),
                        more: false,
                    });
                }
                Some(Err(e)) => out.failed.push((alias.clone(), e.to_string())),
                None => out
                    .failed
                    .push((alias.clone(), "the read stopped before it answered".into())),
            }
        }
        if pages.is_empty() && !out.failed.is_empty() {
            let reasons = out
                .failed
                .iter()
                .map(|(a, why)| format!("{a}: {why}"))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(ApiError::Transport(TransportError::Local(
                Local::AllFailed { reasons },
            )));
        }
        let stages = stage_aliases_of(&pages);
        out.rows = once_per_stage(merge_all(pages).into_iter().map(|m| m.payload), &stages);
        Ok(out)
    }

    async fn multi_rows_noting(
        &self,
        aliases: Vec<String>,
        all: bool,
        timer: bool,
    ) -> Result<(Vec<RunRow>, bool, Vec<(String, String)>), ApiError> {
        if !timer {
            self.plane.retry_down();
        }
        let deadline = if timer {
            self.list_deadlines.0
        } else {
            self.list_deadlines.1
        };
        let mut set = tokio::task::JoinSet::new();
        let mut results: Vec<Option<BackendRead>> = (0..aliases.len()).map(|_| None).collect();
        for (i, alias) in aliases.iter().cloned().enumerate() {
            if timer && self.plane.paused(&alias) {
                let reason = paused_reason(self.plane.backend_view().as_ref(), &alias);
                results[i] = Some(Err(ApiError::Transport(TransportError::Local(
                    Local::BackendDown {
                        alias: alias.clone(),
                        reason,
                    },
                ))));
                continue;
            }
            let api = self.clone();
            set.spawn(async move {
                let r = api
                    .backend_rows(&alias, all, deadline, &RunFilter::default())
                    .await;
                (i, r)
            });
        }
        while let Some(joined) = set.join_next().await {
            if let Ok((i, r)) = joined {
                results[i] = Some(r);
            }
        }
        let mut pages: Vec<Page<RunRow>> = Vec::new();
        let mut failures: Vec<(String, String)> = Vec::new();
        for (alias, result) in aliases.iter().zip(results) {
            let (rows, more) = match result {
                Some(Ok((rows, more))) => {
                    {
                        // A read of every page, or a page with nothing after it, is the whole list. A first page that says more follow
                        // keeps the rows older than itself, so a later failure shows what the last full read showed.
                        let mut seen = crate::api::lock_seen(&self.seen);
                        let kept = match seen.get(alias) {
                            Some(old) if !all && more => keep_older(&rows, old),
                            _ => rows.clone(),
                        };
                        seen.insert(alias.clone(), kept);
                    }
                    self.plane.set_stale(alias, false);
                    (rows, more)
                }
                other => {
                    if let Some(Err(e)) = other {
                        failures.push((alias.clone(), e.to_string()));
                    }
                    let kept = crate::api::lock_seen(&self.seen).get(alias).cloned();
                    match kept {
                        Some(rows) => {
                            self.plane.set_stale(alias, true);
                            let more = !all && rows.len() > FIRST_PAGE;
                            let rows = if all {
                                rows
                            } else {
                                rows.into_iter().take(FIRST_PAGE).collect()
                            };
                            (rows, more)
                        }
                        None => continue,
                    }
                }
            };
            pages.push(Page {
                alias: alias.clone(),
                rows: rows
                    .into_iter()
                    .map(|r| (r.summary.created_at.clone(), r.summary.run_id.clone(), r))
                    .collect(),
                more,
            });
        }
        if pages.is_empty() && !failures.is_empty() {
            let reasons = failures
                .iter()
                .map(|(a, why)| format!("{a}: {why}"))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(ApiError::Transport(TransportError::Local(
                Local::AllFailed { reasons },
            )));
        }
        let stages = stage_aliases_of(&pages);
        if all {
            let rows: Vec<MergedRow<RunRow>> = merge_all(pages);
            return Ok((
                once_per_stage(rows.into_iter().map(|m| m.payload), &stages),
                false,
                failures,
            ));
        }
        let merged = merge_first(pages);
        Ok((
            once_per_stage(merged.rows.into_iter().map(|m| m.payload), &stages),
            merged.has_more,
            failures,
        ))
    }
}

/// Issue 1302 after its review: the backends of each run id the pages of one read name, for the ids whose backends are one stage reached
/// under several aliases ([`ham_core::backends::aliases_by_run_read`], one grouping for the whole read; a page with more after it is the
/// newest part of its list). With one page, none.
fn stage_aliases_of(pages: &[Page<RunRow>]) -> std::collections::HashMap<String, Vec<String>> {
    if pages.len() < 2 {
        return std::collections::HashMap::new();
    }
    let lists: Vec<(String, std::collections::BTreeSet<String>, bool)> = pages
        .iter()
        .map(|p| {
            let ids = p.rows.iter().map(|(_, id, _)| id.clone()).collect();
            (p.alias.clone(), ids, !p.more)
        })
        .collect();
    let mut by_run = ham_core::backends::aliases_by_run_read(&lists);
    by_run.retain(|_, aliases| aliases.len() > 1);
    by_run
}

/// The merged rows with one row of each run that one stage holds under several aliases (the first, newest first as merged, issue 1302): the
/// Runs screen, `ham resume --all` and every other reader of the merged list see such a run once. Both rows of a run id that two different
/// stages hold stay.
fn once_per_stage(
    rows: impl Iterator<Item = RunRow>,
    stages: &std::collections::HashMap<String, Vec<String>>,
) -> Vec<RunRow> {
    let mut shown = std::collections::HashSet::new();
    rows.filter(|r| {
        !stages.contains_key(&r.summary.run_id) || shown.insert(r.summary.run_id.clone())
    })
    .collect()
}

/// Why a timer read leaves `alias` alone (issue 1271), from the health the view holds: a backend whose credentials failed is
/// worded by [`ham_core::backends::credentials_cause`], so a profile that cannot be used (issue 1272) is never called a lapsed sign-in; a
/// backend the gateway refused says so.
fn paused_reason(view: Option<&ham_core::backends::BackendView>, alias: &str) -> String {
    use ham_core::backends::{CredentialsCause, Health, credentials_cause};
    match view.and_then(|v| v.info(alias)).map(|i| &i.health) {
        Some(Health::SignedOut { fix })
            if credentials_cause(fix) == CredentialsCause::NotUsable =>
        {
            "its profile cannot be used; this read leaves it alone".to_string()
        }
        Some(Health::Refused(_)) => {
            "the stage refused its caller; this read leaves it alone".to_string()
        }
        _ => "its sign-in has lapsed; this read leaves it alone".to_string(),
    }
}
