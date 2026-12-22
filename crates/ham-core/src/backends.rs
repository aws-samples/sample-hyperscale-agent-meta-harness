//! The backends the client talks to: the list a config file names, the rules for an alias, and the pure parts of reading from
//! several of them at once (the run id map, the merge of list pages, the version rule, the title tag and the customer-content check).
//! No terminal, network or AWS code and nothing on disk: the `ham` crate holds the transport that uses these.
//!
//! A config with no `[[backend]]` table has exactly one backend, `default`, made of the three top-level keys, and every function here
//! gives the answer the client gave before backends existed.

use crate::config::Config;

/// The alias of the stage the three top-level keys (`apiEndpoint`, `region`, `awsProfile`) name.
pub const DEFAULT_ALIAS: &str = "default";

/// The longest alias.
pub const ALIAS_MAX: usize = 32;

/// The word the title shows for the backend's version while the backends of a client report different versions.
pub const MIXED_WORD: &str = "mixed";

/// The oldest backend version that a client of this release line may change things on when it holds several backends: the
/// first of release line 5, which opened with the rename of the names a stage carries. A backend of an earlier line, or below this
/// counter, is read-only; a newer counter is allowed.
pub const MIN_BACKEND: &str = "5.00";

/// True for an alias a `[[backend]]` table may take: 1 to [`ALIAS_MAX`] of lower-case ASCII letters, digits, `-` and `_`, starting with a
/// letter or a digit. [`DEFAULT_ALIAS`] has this form too and is reserved for the top-level keys.
pub fn is_alias(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    text.len() <= ALIAS_MAX
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// What the config says about one backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendDef {
    pub alias: String,
    /// The `/v1` address of the stage. `None` only for `default` in a config that sets no `apiEndpoint`: the client then says what it always said.
    pub api_endpoint: Option<String>,
    pub region: Option<String>,
    pub aws_profile: Option<String>,
    /// Whether a run marked as customer content may start here. `default` and an absent key are no.
    pub customer_content: bool,
}

/// The backends of a config, `default` first. With no `[[backend]]` table that is `default` alone, with or without an endpoint; with tables,
/// `default` is listed only when `apiEndpoint` is set, and the tables follow in file order.
pub fn backend_defs(cfg: &Config) -> Vec<BackendDef> {
    let tables = cfg.backend.as_deref().unwrap_or_default();
    let top_level = cfg
        .api_endpoint
        .as_deref()
        .filter(|e| !e.is_empty())
        .is_some();
    let mut out = Vec::new();
    if top_level || tables.is_empty() {
        out.push(BackendDef {
            alias: DEFAULT_ALIAS.to_string(),
            api_endpoint: cfg.api_endpoint.clone(),
            region: cfg.region.clone(),
            aws_profile: cfg.aws_profile.clone(),
            customer_content: cfg.customer_content.unwrap_or(false),
        });
    }
    for t in tables {
        out.push(BackendDef {
            alias: t.alias.clone().unwrap_or_default(),
            api_endpoint: t.api_endpoint.clone(),
            region: t.region.clone(),
            aws_profile: t.aws_profile.clone(),
            customer_content: t.customer_content.unwrap_or(false),
        });
    }
    out
}

/// The aliases a command may name: [`DEFAULT_ALIAS`] first, then each table's alias.
pub fn aliases_of(cfg: &Config) -> Vec<String> {
    let mut out = vec![DEFAULT_ALIAS.to_string()];
    out.extend(cfg.backend.iter().flatten().filter_map(|t| t.alias.clone()));
    out
}

/// An endpoint written one way: no surrounding blanks, no trailing slash, lower case.
fn same_address(a: &str) -> String {
    a.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// Problems of the whole backend list that no single key shows, one plain sentence each: a `default_backend` that names no backend,
/// `default` named while the top-level keys set no stage next to `[[backend]]` tables, and two backends with one address (one stage written
/// twice, which one table names; the sentence says what is refused and how to fix it). A stage reached under two different addresses is
/// supported and told by the runs both list (issue 1302, [`one_stage`]).
pub fn check_backends(cfg: &Config) -> Vec<String> {
    let mut out = Vec::new();
    let all = backend_defs(cfg);
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            if let (Some(x), Some(y)) = (&a.api_endpoint, &b.api_endpoint)
                && !x.trim().is_empty()
                && same_address(x) == same_address(y)
            {
                out.push(format!(
                    "the backends {} and {} have the same apiEndpoint; give each backend its own address",
                    a.alias, b.alias
                ));
            }
        }
    }
    if let Some(wanted) = cfg.default_backend.as_deref() {
        let defs = backend_defs(cfg);
        if !defs.iter().any(|d| d.alias == wanted) {
            let have: Vec<&str> = defs.iter().map(|d| d.alias.as_str()).collect();
            out.push(if wanted == DEFAULT_ALIAS {
                format!(
                    "default_backend is `{DEFAULT_ALIAS}`, but apiEndpoint is not set; the backends are {}",
                    have.join(", ")
                )
            } else {
                format!(
                    "default_backend names `{wanted}`, which is no backend; the backends are {}",
                    have.join(", ")
                )
            });
        }
    }
    out
}

// ---- routes -------------------------------------------------------------------------------------------------------------------------

/// What a `/v1` call is about; the transport that holds several backends decides the target from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route<'a> {
    /// `GET /v1/runs`: the caller's runs, which every backend answers for itself.
    List,
    /// A call about one run (`/v1/runs/<id>` and everything below it): the backend that owns the run answers.
    Run(&'a str),
    /// `POST /v1/direct/runs`: a new run, which needs a backend chosen by the person.
    Start,
    /// `POST /v1/tags/edit`: edits that name run ids in the body.
    Tags,
    /// `GET /v1/tags/synonyms`: the caller's tag synonyms, which every backend keeps for itself in its own owner partition. Like
    /// [`Route::List`], `Api` reads it from every backend (one call aimed at each) and merges the answers; a call that names no backend goes
    /// to the default backend.
    Synonyms,
    /// Everything else (`whoami`, `models`, `repos`, `search`, repository admin): one backend answers.
    Other,
}

/// The segments right below `/v1/runs/` that are routes of their own and no run id (run ids are ULIDs, so none can collide with them).
const NOT_A_RUN: [&str; 1] = ["index"];

/// The route of a call. `path` starts with `/v1/` and may carry a query.
pub fn route_of<'a>(method: &str, path: &'a str) -> Route<'a> {
    let route = path.split('?').next().unwrap_or_default();
    match (method, route) {
        ("GET", "/v1/runs") => Route::List,
        ("POST", "/v1/direct/runs") => Route::Start,
        ("POST", "/v1/tags/edit") => Route::Tags,
        ("GET", "/v1/tags/synonyms") => Route::Synonyms,
        (_, r) => match r.strip_prefix("/v1/runs/") {
            Some(rest) => match rest
                .split('/')
                .next()
                .filter(|id| !id.is_empty() && !NOT_A_RUN.contains(id))
            {
                Some(id) => Route::Run(id),
                None => Route::Other,
            },
            None => Route::Other,
        },
    }
}

/// True when the answer to a call can teach the run map which backend holds a run: the list, and the `POST` of a start or of a call about
/// one run (they answer with a run id). Events, transcript pages and every other read are polled often and teach nothing, so the client does
/// not read their bodies for it.
pub fn learns_from(route: Route<'_>, method: &str) -> bool {
    matches!(route, Route::List)
        || (matches!(route, Route::Start | Route::Run(_)) && method.eq_ignore_ascii_case("POST"))
}

/// True for a call that changes something at a backend: every method but `GET`.
pub fn is_write(method: &str) -> bool {
    !method.eq_ignore_ascii_case("GET")
}

/// True when a call changes something at a backend: every method but `GET` and `HEAD`, except the two `POST` routes that only return an address
/// to download from (`/v1/runs/<id>/artifacts/<artifact>/download-url` and `/v1/runs/<id>/snapshot/download-url`). Any other route, a longer
/// path and an unknown method count as a change, so a new route is gated until it is listed here. The version rule reads this.
pub fn changes_something(method: &str, path: &str) -> bool {
    if method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD") {
        return false;
    }
    if !method.eq_ignore_ascii_case("POST") {
        return true;
    }
    let route = path.split('?').next().unwrap_or_default();
    let segments: Vec<&str> = route.split('/').collect();
    let fetches_an_address = match segments.as_slice() {
        ["", "v1", "runs", id, "artifacts", artifact, "download-url"] => {
            !id.is_empty() && !artifact.is_empty()
        }
        ["", "v1", "runs", id, "snapshot", "download-url"] => !id.is_empty(),
        _ => false,
    };
    !fetches_an_address
}

// ---- the run id map -----------------------------------------------------------------------------------------------------------------

/// What the map knows about a run id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    Unknown,
    One(String),
    /// The id was seen in more than one backend, in the order they were seen: two aliases may name the same stage.
    Ambiguous(Vec<String>),
}

/// The backend of each run the client has seen, learnt from list reads and from the answers to starts. It lives in memory only (invariant 5)
/// and is never written anywhere. A run never moves between backends, so an entry never goes stale. Issue 1302: it also keeps the run ids
/// each backend's list reads named, which tell one stage reached under two addresses ([`one_stage`]).
#[derive(Clone, Debug, Default)]
pub struct RunMap {
    owners: std::collections::HashMap<String, Vec<String>>,
    listed: std::collections::HashMap<String, std::collections::BTreeSet<String>>,
    /// The backends whose list reads have named every run they hold at some moment (a read of the newest page with no page after it, or
    /// a walk to the last page); the others' ids are a newest part only ([`one_stage_read`]).
    whole: std::collections::HashSet<String>,
    /// The deployments of the backends listed so far, in the config order they were asked in, made again after a list read adds an id
    /// or makes a list whole: a lookup for each row of a screen groups the backends once, not once per row.
    groups: std::cell::OnceCell<(Vec<String>, Vec<Vec<String>>)>,
}

/// Issue 1302: whether the run ids that two backends' list reads named show them to be one stage reached under two addresses (two
/// `[[backend]]` tables): they name at least one run id in common, and every id that only one of them names is newer than every id both
/// name, as a run started between the two reads is (a run id is a ULID, which sorts by the time it was made). Two lists with no run in
/// common, or one that lacks an older run of the other, are two stages. Two backends that hold no run yet cannot be told apart. Both lists
/// are whole here; [`one_stage_read`] takes a list that a read cut short.
pub fn one_stage(
    a: &std::collections::BTreeSet<String>,
    b: &std::collections::BTreeSet<String>,
) -> bool {
    one_stage_from(a, b, None)
}

/// The ids of `s` at or above `cut` (every id without one), oldest first.
fn part<'s>(
    s: &'s std::collections::BTreeSet<String>,
    cut: Option<&str>,
) -> std::collections::btree_set::Range<'s, String> {
    use std::ops::Bound;
    let lo = cut.map_or(Bound::Unbounded, Bound::Included);
    s.range::<str, _>((lo, Bound::Unbounded))
}

/// [`one_stage`] over the ids of `a` and `b` at or above `cut`, without a copy of either list: an id of one part that the other list holds
/// is in the other part too, since both parts start at `cut`.
fn one_stage_from(
    a: &std::collections::BTreeSet<String>,
    b: &std::collections::BTreeSet<String>,
    cut: Option<&str>,
) -> bool {
    let Some(newest_shared) = part(a, cut).rev().find(|id| b.contains(*id)) else {
        return false;
    };
    part(a, cut).all(|id| id > newest_shared || b.contains(id))
        && part(b, cut).all(|id| id > newest_shared || a.contains(id))
}

/// [`one_stage`] for two list reads that may each be cut short (`whole` false: a newest page with more pages after it, as a read on the
/// timer or a read of one page makes; issue 1302 after its review). Below the oldest id of a cut list that read says nothing, so only the
/// ids at or above the oldest id of each cut list (the newest of them) are compared. Two newest pages of one stage read one after the
/// other then agree although a run started between them pushed the oldest row off the later page. Two whole lists are compared whole.
/// A cut list that names no run tells nothing (false).
pub fn one_stage_read(
    a: &std::collections::BTreeSet<String>,
    a_whole: bool,
    b: &std::collections::BTreeSet<String>,
    b_whole: bool,
) -> bool {
    let mut cut: Option<&str> = None;
    for (ids, whole) in [(a, a_whole), (b, b_whole)] {
        if whole {
            continue;
        }
        let Some(oldest) = ids.first() else {
            return false;
        };
        cut = cut.max(Some(oldest.as_str()));
    }
    one_stage_from(a, b, cut)
}

/// Issue 1302: the backends of `lists` (alias and the run ids its read named, in config order) as deployments: a backend joins the first
/// deployment whose first backend it is [`one_stage`] with, else it starts one. Each deployment keeps the aliases in config order, and the
/// deployments keep the order of their first alias. Every list is whole; [`deployments_read`] takes lists that a read cut short.
pub fn deployments(lists: &[(String, std::collections::BTreeSet<String>)]) -> Vec<Vec<String>> {
    let lists: Vec<Listed<'_>> = lists
        .iter()
        .map(|(a, ids)| (a.as_str(), ids, true))
        .collect();
    group(&lists)
}

/// [`deployments`] for lists that each say whether their read was whole (alias, run ids, whole), compared by [`one_stage_read`].
pub fn deployments_read(
    lists: &[(String, std::collections::BTreeSet<String>, bool)],
) -> Vec<Vec<String>> {
    let lists: Vec<Listed<'_>> = lists
        .iter()
        .map(|(a, ids, whole)| (a.as_str(), ids, *whole))
        .collect();
    group(&lists)
}

/// One backend's list read: its alias, the run ids it named and whether the read was whole.
type Listed<'a> = (&'a str, &'a std::collections::BTreeSet<String>, bool);

fn group(lists: &[Listed<'_>]) -> Vec<Vec<String>> {
    let mut groups: Vec<(usize, Vec<String>)> = Vec::new();
    for (i, (alias, ids, whole)) in lists.iter().enumerate() {
        match groups.iter_mut().find(|(first, _)| {
            let (_, first_ids, first_whole) = lists[*first];
            one_stage_read(first_ids, first_whole, ids, *whole)
        }) {
            Some((_, aliases)) => aliases.push((*alias).to_string()),
            None => groups.push((i, vec![(*alias).to_string()])),
        }
    }
    groups.into_iter().map(|(_, aliases)| aliases).collect()
}

/// Issue 1302: the backends that list `run_id` in `lists` (alias and the run ids its read named, in config order), when they name it as
/// one deployment: the one backend that lists it, or every backend of one stage reached under several aliases ([`deployments`]), in config
/// order. `None` for a run that no backend lists or that backends of different deployments list (a run id that two stages hold: ambiguous).
pub fn aliases_of_run(
    lists: &[(String, std::collections::BTreeSet<String>)],
    run_id: &str,
) -> Option<Vec<String>> {
    let holders: Vec<String> = lists
        .iter()
        .filter(|(_, ids)| ids.contains(run_id))
        .map(|(a, _)| a.clone())
        .collect();
    match holders.len() {
        0 => None,
        1 => Some(holders),
        _ => deployments(lists)
            .iter()
            .any(|group| holders.iter().all(|h| group.contains(h)))
            .then_some(holders),
    }
}

/// Issue 1302, after its review: the backends that list each run id of `lists` (alias and the run ids its read named, in config order), for
/// every id whose backends are one deployment, as [`aliases_of_run`] gives them, from one grouping ([`deployments`]) for the whole listing:
/// a listing looks each row up here in place of grouping the backends again for every row. An id that backends of different deployments
/// list (two stages that hold one id) has no entry. Every list is whole; [`aliases_by_run_read`] takes lists that a read cut short.
pub fn aliases_by_run(
    lists: &[(String, std::collections::BTreeSet<String>)],
) -> std::collections::HashMap<String, Vec<String>> {
    let lists: Vec<Listed<'_>> = lists
        .iter()
        .map(|(a, ids)| (a.as_str(), ids, true))
        .collect();
    by_run(&lists)
}

/// [`aliases_by_run`] for lists that each say whether their read was whole (alias, run ids, whole), grouped by [`deployments_read`].
pub fn aliases_by_run_read(
    lists: &[(String, std::collections::BTreeSet<String>, bool)],
) -> std::collections::HashMap<String, Vec<String>> {
    let lists: Vec<Listed<'_>> = lists
        .iter()
        .map(|(a, ids, whole)| (a.as_str(), ids, *whole))
        .collect();
    by_run(&lists)
}

fn by_run(lists: &[Listed<'_>]) -> std::collections::HashMap<String, Vec<String>> {
    let mut holders: std::collections::HashMap<&str, Vec<String>> =
        std::collections::HashMap::new();
    for (alias, ids, _) in lists {
        for id in ids.iter() {
            holders
                .entry(id.as_str())
                .or_default()
                .push((*alias).to_string());
        }
    }
    let groups = if holders.values().any(|h| h.len() > 1) {
        group(lists)
    } else {
        Vec::new()
    };
    holders
        .into_iter()
        .filter(|(_, h)| h.len() == 1 || groups.iter().any(|g| h.iter().all(|a| g.contains(a))))
        .map(|(id, h)| (id.to_string(), h))
        .collect()
}

impl RunMap {
    /// Records that `alias` holds `run_id`.
    pub fn learn(&mut self, alias: &str, run_id: &str) {
        let owners = self.owners.entry(run_id.to_string()).or_default();
        if !owners.iter().any(|a| a == alias) {
            owners.push(alias.to_string());
        }
    }

    /// Records that a list read of `alias` named `run_id` ([`RunMap::learn`], and the evidence of [`RunMap::lookup_by_stage`]).
    pub fn learn_listed(&mut self, alias: &str, run_id: &str) {
        self.learn(alias, run_id);
        let added = self
            .listed
            .entry(alias.to_string())
            .or_default()
            .insert(run_id.to_string());
        if added {
            self.groups.take();
        }
    }

    /// Records that the list reads of `alias` have named every run it holds (issue 1302 after its review): the last page of a read, with
    /// no page after it. Until then its ids are the newest part of its list only.
    pub fn learn_whole(&mut self, alias: &str) {
        if self.whole.insert(alias.to_string()) {
            self.groups.take();
        }
    }

    /// The deployments of the backends of `order` whose lists were read ([`deployments_read`]), made once while the evidence stays.
    fn groups_in(&self, order: &[String]) -> std::borrow::Cow<'_, [Vec<String>]> {
        let make = || {
            let lists: Vec<Listed<'_>> = order
                .iter()
                .filter_map(|a| {
                    let ids = self.listed.get(a)?;
                    Some((a.as_str(), ids, self.whole.contains(a)))
                })
                .collect();
            group(&lists)
        };
        let (asked, groups) = self.groups.get_or_init(|| (order.to_vec(), make()));
        if asked.as_slice() == order {
            std::borrow::Cow::Borrowed(groups.as_slice())
        } else {
            std::borrow::Cow::Owned(make())
        }
    }

    /// Issue 1302: the backends that hold `run_id`, when they are one deployment: the one backend that holds it, or every backend of one
    /// stage reached under several aliases whose list reads named it, in `order` (the aliases in config order). `None` for an unknown run
    /// and for a run id that backends of different deployments hold.
    pub fn stage_aliases(&self, run_id: &str, order: &[String]) -> Option<Vec<String>> {
        let mut many = match self.owners.get(run_id).map(Vec::as_slice) {
            None | Some([]) => return None,
            Some([one]) => return Some(vec![one.clone()]),
            Some(many) => many.to_vec(),
        };
        let groups = self.groups_in(order);
        if !groups.iter().any(|g| many.iter().all(|a| g.contains(a))) {
            return None;
        }
        many.sort_by_key(|a| order.iter().position(|x| x == a).unwrap_or(usize::MAX));
        Some(many)
    }

    /// True when a list read of `alias` has named a run.
    pub fn has_listed(&self, alias: &str) -> bool {
        self.listed.get(alias).is_some_and(|ids| !ids.is_empty())
    }

    /// Issue 1302: true when the list reads of every backend of `aliases` show them to be one stage ([`one_stage_read`] with the first; a
    /// list that no read has named whole is compared by its newest part only).
    pub fn one_stage_of(&self, aliases: &[String]) -> bool {
        let empty = std::collections::BTreeSet::new();
        let ids = |a: &String| self.listed.get(a).unwrap_or(&empty);
        let whole = |a: &String| self.whole.contains(a);
        match aliases.split_first() {
            Some((first, rest)) if !rest.is_empty() => rest
                .iter()
                .all(|a| one_stage_read(ids(first), whole(first), ids(a), whole(a))),
            _ => false,
        }
    }

    /// [`RunMap::lookup`] for routing a call (issue 1302): an id that several backends hold whose list reads show them to be one stage is
    /// that stage's run, reached through the first of them in `order` (the aliases in config order, [`RunMap::stage_aliases`]). Every other
    /// answer is `lookup`'s.
    pub fn lookup_by_stage(&self, run_id: &str, order: &[String]) -> Lookup {
        match self.lookup(run_id) {
            Lookup::Ambiguous(many) => match self.stage_aliases(run_id, order) {
                Some(mut aliases) => Lookup::One(aliases.remove(0)),
                None => Lookup::Ambiguous(many),
            },
            other => other,
        }
    }

    pub fn lookup(&self, run_id: &str) -> Lookup {
        match self.owners.get(run_id).map(Vec::as_slice) {
            None | Some([]) => Lookup::Unknown,
            Some([one]) => Lookup::One(one.clone()),
            Some(many) => Lookup::Ambiguous(many.to_vec()),
        }
    }

    /// The one backend of a run; `None` while the id is unknown or in two backends.
    pub fn backend_of(&self, run_id: &str) -> Option<&str> {
        match self.owners.get(run_id).map(Vec::as_slice) {
            Some([one]) => Some(one.as_str()),
            _ => None,
        }
    }

    pub fn len(&self) -> usize {
        self.owners.len()
    }

    pub fn is_empty(&self) -> bool {
        self.owners.is_empty()
    }
}

/// One backend's answer to "do you have this run?".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    Has,
    /// An authoritative 404 from that backend.
    NotHere,
    /// No answer that says anything about the run: a lapsed login, a backend that is down, a timeout, a 5xx, a 403. The reason is for the person.
    CannotTell(String),
}

/// What asking every backend about an unknown run id decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Owner(String),
    Ambiguous(Vec<String>),
    NotFound,
    CannotTell {
        checked: Vec<String>,
        unresolved: Vec<(String, String)>,
    },
}

/// The decision from the answers. One `Has` is the owner even when another backend could not answer (run ids are unique and runs do not
/// move); two are refused; "not found" needs every backend to have answered.
pub fn decide(outcomes: &[(String, Probe)]) -> Decision {
    let has: Vec<String> = outcomes
        .iter()
        .filter(|(_, p)| *p == Probe::Has)
        .map(|(a, _)| a.clone())
        .collect();
    match has.len() {
        1 => return Decision::Owner(has[0].clone()),
        n if n > 1 => return Decision::Ambiguous(has),
        _ => {}
    }
    let unresolved: Vec<(String, String)> = outcomes
        .iter()
        .filter_map(|(a, p)| match p {
            Probe::CannotTell(why) => Some((a.clone(), why.clone())),
            _ => None,
        })
        .collect();
    if unresolved.is_empty() {
        return Decision::NotFound;
    }
    let checked = outcomes
        .iter()
        .filter(|(_, p)| *p == Probe::NotHere)
        .map(|(a, _)| a.clone())
        .collect();
    Decision::CannotTell {
        checked,
        unresolved,
    }
}

/// How a new run follows a run (issue 1268): it continues it (`continueFrom`, `ham continue`) or waits for it to end (`startWhen.afterRun`,
/// `--after`). Either way it starts on the backend that holds that run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follow {
    Continues,
    WaitsFor,
}

/// The runs a new run follows (issue 1268): the one it continues and the one it waits for, each optional. A start that follows none is a plain
/// start, whose backend is `--backend` or `default_backend`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Followed<'a> {
    pub continues: Option<&'a str>,
    pub waits_for: Option<&'a str>,
}

impl<'a> Followed<'a> {
    /// A start that continues `run_id` (a follow-up, a resume, a retry).
    pub fn continues(run_id: &'a str) -> Self {
        Self {
            continues: Some(run_id),
            waits_for: None,
        }
    }

    /// The runs, the continued one first.
    pub fn runs(&self) -> Vec<(&'a str, Follow)> {
        let mut out = Vec::new();
        if let Some(c) = self.continues.filter(|c| !c.is_empty()) {
            out.push((c, Follow::Continues));
        }
        if let Some(w) = self.waits_for.filter(|w| !w.is_empty()) {
            out.push((w, Follow::WaitsFor));
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.runs().is_empty()
    }
}

/// Issue 1268: the one backend a start goes to from the backends of the runs it follows (`(run, how, owner)`), or the refusal of a start that
/// continues a run of one backend and waits for a run of another.
pub fn one_owner(owners: &[(String, Follow, String)]) -> Result<Option<String>, Local> {
    let Some((_, _, first)) = owners.first() else {
        return Ok(None);
    };
    match owners.iter().find(|(_, _, o)| o != first) {
        None => Ok(Some(first.clone())),
        Some(_) => {
            let pick = |want: Follow| {
                owners
                    .iter()
                    .find(|(_, f, _)| *f == want)
                    .map(|(r, _, o)| (r.clone(), o.clone()))
                    .unwrap_or_default()
            };
            Err(Local::FollowsTwoBackends {
                continues: pick(Follow::Continues),
                waits_for: pick(Follow::WaitsFor),
            })
        }
    }
}

/// The refusal of a start aimed at `named` when `owner` holds the run it follows.
pub fn elsewhere(run_id: &str, owner: &str, named: &str, follow: Follow) -> Local {
    let (run_id, owner, named) = (run_id.to_string(), owner.to_string(), named.to_string());
    match follow {
        Follow::Continues => Local::ContinueElsewhere {
            run_id,
            owner,
            named,
        },
        Follow::WaitsFor => Local::HeldElsewhere {
            run_id,
            owner,
            named,
        },
    }
}

// ---- the placement of a repository start (issue 1269) -------------------------------------------------------------------------------

/// What one backend's allowlist read said about the repository of a start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AllowRead {
    /// An entry of the allowlist is the start's repository.
    Holds,
    /// The allowlist was read and holds no entry for it.
    Lacks,
    /// The allowlist could not be read; the reason is for the person.
    NotRead(String),
}

/// Where a repository start that names no backend goes, from the allowlist reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    /// One backend holds the repository: the start goes there.
    One(String),
    /// Several backends hold it: the start is refused, naming them in config order.
    Several(Vec<String>),
    /// None was found: the start goes where it went before (`default_backend`).
    None,
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl Placement {
    /// The line on standard error of a start placed by its repository.
    pub fn chosen_line(&self, repo: &str) -> Option<String> {
        match self {
            Placement::One(alias) => Some(format!(
                "ham: {repo} is on the allowlist of backend {alias}, so the run starts there; --backend <alias> starts it elsewhere"
            )),
            _ => None,
        }
    }

    /// The refusal of a start whose repository several backends hold.
    pub fn refusal(&self, repo: &str) -> Option<String> {
        match self {
            Placement::Several(aliases) => Some(format!(
                "{repo} is on the allowlist of backends {}; name the one to start on with --backend <alias>",
                and_list(aliases)
            )),
            _ => None,
        }
    }
}

/// Issue 1273: the message of the not-found of a run command with several backends, when every backend answered that it does not hold the run.
pub fn not_found_message(run_id: &str, asked: &[String]) -> String {
    format!("no run {run_id} on any backend (asked {})", and_list(asked))
}

/// Issue 1269: the placement of a repository start from each backend's allowlist read (whether it holds the start's repository), in config order.
/// One holder wins even when another backend could not be read; nothing here places a run by load.
pub fn place_by_allowlist(reads: &[(String, AllowRead)]) -> Placement {
    let holders: Vec<String> = reads
        .iter()
        .filter(|(_, r)| *r == AllowRead::Holds)
        .map(|(a, _)| a.clone())
        .collect();
    match holders.len() {
        0 => Placement::None,
        1 => Placement::One(holders[0].clone()),
        _ => Placement::Several(holders),
    }
}

/// One line for each backend whose allowlist could not be read.
pub fn not_read_lines(reads: &[(String, AllowRead)]) -> Vec<String> {
    reads
        .iter()
        .filter_map(|(a, r)| match r {
            AllowRead::NotRead(why) => Some(format!("ham: {a}: allowlist not read: {why}")),
            _ => None,
        })
        .collect()
}

/// The hint on standard error when a stage refused `repo` and the backend `alias` holds it.
pub fn holder_hint(repo: &str, alias: &str) -> String {
    format!(
        "ham: {repo} is on the allowlist of backend {alias}; start the run there with --backend {alias}"
    )
}

// ---- a start one backend cannot take now (issue 1276) -------------------------------------------------------------------------------

/// The code of control-api's 422 for a start whose model has a tokens-per-minute quota of 0 in the stage's account (issue 1212).
pub const MODEL_QUOTA_ZERO: &str = "model-quota-zero";

/// The first sentence of the reason run-session writes for a run whose start found no EC2 capacity (its `CAPACITY_REASON`). The client knows a run's
/// reason only as text; `tests/r4b_capacity_rule.rs` holds this sentence to run-session's constant.
pub const CAPACITY_SENTENCE: &str =
    "EC2 had no free capacity for the machine this --compute instances run asked for.";

/// Whether a blocked run's reason (the event's text, or the summary's `blocked: <reason>`) is the capacity reason of run-session.
pub fn is_capacity_reason(reason: &str) -> bool {
    let reason = reason.trim_start();
    reason
        .strip_prefix("blocked: ")
        .unwrap_or(reason)
        .starts_with(CAPACITY_SENTENCE)
}

/// Why one backend cannot take a run now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unable {
    /// The start was refused with 422 `model-quota-zero`: the tokens-per-minute quota of `model` is 0 in that account.
    QuotaZero { model: String },
    /// The run ended blocked because EC2 had no free capacity for the machine of `--compute instances`.
    Capacity,
}

/// What one other backend can say about taking the run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelRead {
    /// It can take the run, as far as its model list says (or, for the capacity cause, without a read).
    Takes,
    /// Its model list shows the same model's quota as 0.
    QuotaZero,
    /// Its model list offers no selectable row of the model on the run's engine.
    Unlisted,
    /// Its model list could not be read; the reason is for the person.
    NotRead(String),
    /// The capacity case (issue 1276): the health the view holds says the backend is `Down` or `SignedOut`, so it cannot take
    /// the run now; the reason is the health's own text.
    Unreachable(String),
}

/// What one backend's model list says about `model` on `engine` (`None`: the default engine): a selectable row whose quota is 0 is `QuotaZero`, any
/// other selectable row `Takes` (a quota the stage could not read does not refuse a run), and no such row `Unlisted`.
pub fn model_read_of(
    list: &crate::models::ModelList,
    model: &str,
    engine: Option<harness_protocol::common::Engine>,
) -> ModelRead {
    let engine = harness_protocol::common::Engine::or_default(engine);
    let row = list.models.iter().find(|r| {
        r.id == model
            && r.selectable
            && harness_protocol::common::Engine::or_default(r.engine) == engine
    });
    match row {
        None => ModelRead::Unlisted,
        Some(r) => match r.tpm_quota.as_ref().map(|q| q.state) {
            Some(crate::models::QuotaState::Zero) => ModelRead::QuotaZero,
            _ => ModelRead::Takes,
        },
    }
}

/// `a`, `a or b`, `a, b or c`.
fn or_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// Issue 1276: what the capacity case knows of each backend of `view` but `refused`, in config order. It reads no model list (the cause is the
/// account's EC2 capacity, not a model) and makes no call: a backend whose health in the view is `Down` or `SignedOut` is
/// [`ModelRead::Unreachable`] with the health's text (issue 1276), every other one can take the run.
pub fn capacity_reads(view: &BackendView, refused: &str) -> Vec<(String, ModelRead)> {
    view.backends
        .iter()
        .filter(|b| b.alias != refused)
        .map(|b| {
            let read = match &b.health {
                Health::Down(why) => ModelRead::Unreachable(why.clone()),
                Health::SignedOut { fix } => ModelRead::Unreachable(fix.clone()),
                _ => ModelRead::Takes,
            };
            (b.alias.clone(), read)
        })
        .collect()
}

/// Issue 1276: the lines on standard error when the backend `refused` cannot take a run now (`why`), from what each other backend can say (`others`,
/// in config order, without `refused`). The first line names the backends that can take the run and the `--backend` to start there, or says that
/// none can and why; then one line for each backend whose model list was not read. `follows` is a run that follows another (`ham continue`,
/// `--after`): it starts where that run is, so it cannot move, and the line says so. No other backend: no line. Nothing here moves a run.
pub fn cannot_take_lines(
    refused: &str,
    why: &Unable,
    others: &[(String, ModelRead)],
    follows: bool,
) -> Vec<String> {
    if others.is_empty() {
        return Vec::new();
    }
    let cause = match why {
        Unable::QuotaZero { model } => {
            format!("the tokens-per-minute quota of model {model} is 0 in its account")
        }
        Unable::Capacity => {
            "EC2 had no free capacity for the machine of --compute instances".to_string()
        }
    };
    let takers: Vec<String> = others
        .iter()
        .filter(|(_, r)| *r == ModelRead::Takes)
        .map(|(a, _)| a.clone())
        .collect();
    let flag = match takers.as_slice() {
        [one] => format!("--backend {one}"),
        _ => "--backend <alias>".to_string(),
    };
    let way = if takers.is_empty() {
        let why_not: Vec<String> = others
            .iter()
            .map(|(a, r)| {
                let w = match r {
                    ModelRead::QuotaZero => "the quota of the model is 0 there too",
                    ModelRead::Unlisted => "its model list does not offer the model",
                    ModelRead::NotRead(_) => "its model list was not read",
                    ModelRead::Unreachable(_) => "it is not reachable now",
                    ModelRead::Takes => "",
                };
                format!("{a}: {w}")
            })
            .collect();
        format!("no other backend can take it now ({})", why_not.join("; "))
    } else if follows {
        format!(
            "a run that follows another (ham continue, --after) starts where that run is, so this one cannot move; a new start without them can go to {} with {flag}",
            or_list(&takers)
        )
    } else {
        format!("you can start it on {} with {flag}", or_list(&takers))
    };
    let mut lines = vec![format!(
        "ham: backend {refused} cannot take this run now ({cause}); {way}. Nothing moves a run by itself."
    )];
    lines.extend(others.iter().filter_map(|(a, r)| match r {
        ModelRead::NotRead(why) => Some(format!(
            "ham: could not tell whether backend {a} can take this run: its model list was not read ({why})"
        )),
        ModelRead::Unreachable(why) => Some(format!(
            "ham: backend {a} is not reachable now, so it cannot take this run: {why}"
        )),
        _ => None,
    }));
    lines
}

/// Issue 1268: whether a start that names the backend `named` may go there, from every backend's answer about the run it follows. The named
/// backend holding the run settles it, also when another backend answers for the same id (two aliases of one stage). Otherwise the start is
/// refused: with the backend that holds the run, with every backend asked when none holds it, or with what could not be checked.
pub fn judge_named(
    run_id: &str,
    named: &str,
    follow: Follow,
    outcomes: &[(String, Probe)],
) -> Result<(), Local> {
    if outcomes.iter().any(|(a, p)| a == named && *p == Probe::Has) {
        return Ok(());
    }
    Err(match decide(outcomes) {
        Decision::Owner(owner) => elsewhere(run_id, &owner, named, follow),
        Decision::Ambiguous(aliases) => Local::Ambiguous {
            run_id: run_id.to_string(),
            aliases,
        },
        Decision::NotFound => Local::CannotTell {
            run_id: run_id.to_string(),
            checked: outcomes.iter().map(|(a, _)| a.clone()).collect(),
            unresolved: Vec::new(),
        },
        Decision::CannotTell {
            checked,
            unresolved,
        } => Local::CannotTell {
            run_id: run_id.to_string(),
            checked,
            unresolved,
        },
    })
}

// ---- the merge of list pages -----------------------------------------------------------------------------------------------------

/// One backend's page of its run list: `(createdAt, run id, payload)` for each row, newest first as the backend sent them, and whether a
/// next page follows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<T> {
    pub alias: String,
    pub rows: Vec<(String, String, T)>,
    pub more: bool,
}

/// A row of the merged list with the backend it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergedRow<T> {
    pub created_at: String,
    pub run_id: String,
    pub backend: String,
    pub payload: T,
}

/// The merged first page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged<T> {
    /// The rows that are final: newest first, by second and then by run id.
    pub rows: Vec<MergedRow<T>>,
    /// How many fetched rows were left out because a backend's next page may hold rows from the same time or later.
    pub held: usize,
    /// Whether more runs exist than the rows show.
    pub has_more: bool,
    /// The second (`2026-11-04T10:00:05`) up to which rows are held; `None` when nothing is held back on account of a known frontier.
    pub watermark: Option<String>,
}

/// The time of a row to the second: the first 19 characters of an RFC 3339 UTC time. A fraction is ignored, as the Runs list ignores it.
pub fn second_of(created_at: &str) -> &str {
    created_at.get(..19).unwrap_or(created_at)
}

fn merged_rows<T>(pages: Vec<Page<T>>) -> Vec<MergedRow<T>> {
    let mut rows: Vec<MergedRow<T>> = pages
        .into_iter()
        .flat_map(|p| {
            let alias = p.alias;
            p.rows
                .into_iter()
                .map(move |(created_at, run_id, payload)| MergedRow {
                    created_at,
                    run_id,
                    backend: alias.clone(),
                    payload,
                })
        })
        .collect();
    rows.sort_by(|a, b| {
        second_of(&b.created_at)
            .cmp(second_of(&a.created_at))
            .then_with(|| b.run_id.cmp(&a.run_id))
            .then_with(|| a.backend.cmp(&b.backend))
    });
    rows
}

/// Merges the newest pages of several backends so that a short list never looks complete. For each backend with a next page the oldest second
/// it fetched is its frontier: it may hold more rows at or after that second on its next page. The watermark is the newest frontier; only rows
/// newer than it are final, because every backend has shown all of its rows that are newer. Rows at or before the watermark are held back
/// (they are fetched again on the next read), and a backend whose page is empty but has more certifies nothing. A single page is passed
/// through as the backend sent it.
pub fn merge_first<T>(mut pages: Vec<Page<T>>) -> Merged<T> {
    if pages.len() == 1 {
        let p = pages.remove(0);
        let has_more = p.more;
        let alias = p.alias;
        let rows = p
            .rows
            .into_iter()
            .map(|(created_at, run_id, payload)| MergedRow {
                created_at,
                run_id,
                backend: alias.clone(),
                payload,
            })
            .collect();
        return Merged {
            rows,
            held: 0,
            has_more,
            watermark: None,
        };
    }
    let any_more = pages.iter().any(|p| p.more);
    let mut watermark: Option<String> = None;
    let mut unknown = false;
    for p in pages.iter().filter(|p| p.more) {
        match p.rows.iter().map(|(t, _, _)| second_of(t)).min() {
            None => unknown = true,
            Some(frontier) => {
                if watermark.as_deref().is_none_or(|w| frontier > w) {
                    watermark = Some(frontier.to_string());
                }
            }
        }
    }
    let all = merged_rows(pages);
    if !any_more {
        return Merged {
            rows: all,
            held: 0,
            has_more: false,
            watermark: None,
        };
    }
    if unknown {
        let held = all.len();
        return Merged {
            rows: Vec::new(),
            held,
            has_more: true,
            watermark: None,
        };
    }
    let w = watermark.clone().unwrap_or_default();
    let (rows, held): (Vec<_>, Vec<_>) = all
        .into_iter()
        .partition(|r| second_of(&r.created_at) > w.as_str());
    Merged {
        rows,
        held: held.len(),
        has_more: true,
        watermark,
    }
}

/// Merges whole lists (every page of every backend was read): all rows, newest first.
pub fn merge_all<T>(pages: Vec<Page<T>>) -> Vec<MergedRow<T>> {
    merged_rows(pages)
}

// ---- health, banners and the title tag -------------------------------------------------------------------------------------------

/// How a backend answered the last time the client asked it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Up,
    /// It did not answer inside the deadline.
    Slow,
    /// It could not be built or reached: the reason is the transport's.
    Down(String),
    /// Its credentials failed: the login behind its profile has lapsed or is missing, or the profile cannot be used at all (issue 1272: a
    /// profile the AWS files do not define, one without credentials, no Region). `fix` is the failure's own text, or the command that signs in
    /// again; [`credentials_cause`] reads which of the two it is, and the banner says "sign in needed" only for a sign-in matter.
    SignedOut {
        fix: String,
    },
    /// The gateway of the stage answered and refused the caller (HTTP 401 or 403 that the service did not send): a wrong profile or a role
    /// without access. The text is the answer's own, with what to check; signing in again does not help, so it is no `SignedOut`.
    Refused(String),
}

/// What a person does about a credentials failure (issue 1272).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialsCause {
    /// A login that lapsed or is missing, or a credential source that failed: signing in again is the fix.
    SignIn,
    /// The profile cannot be used: the AWS files do not define it, it holds no credentials, or no Region is set. Signing in does not help.
    NotUsable,
}

/// What a banner of a backend whose profile cannot be used tells a person to check.
pub const PROFILE_NOT_USABLE_FIX: &str =
    "check awsProfile and region of this backend in config.toml";

/// The words of the AWS SDK for its credentials errors `CredentialsNotLoaded` ("the credential provider was not enabled": no source of
/// credentials, a profile the files do not define) and `InvalidConfiguration` (a profile it cannot build). The SDK writes them for the error
/// kind, whatever the profile; a test of the `ham` crate holds them to the SDK's own types.
pub const SDK_NOT_USABLE_WORDS: [&str; 2] = [
    "the credential provider was not enabled",
    "the credentials provider was not properly configured",
];

/// The signer's words when no Region is found for a profile: the SDK has no error type for it.
pub const NO_REGION_WORDS: &str = "no Region: ";

/// Whether the text of a credentials failure is a sign-in matter or a profile that cannot be used (issue 1272). The text is the signer's: the
/// SDK error's own words, which are fixed by its kind ([`SDK_NOT_USABLE_WORDS`]), or the signer's [`NO_REGION_WORDS`]. Every other failure,
/// such as an expired login or a credential process that failed, stays a sign-in matter. The profile's name decides nothing.
pub fn credentials_cause(text: &str) -> CredentialsCause {
    if SDK_NOT_USABLE_WORDS.iter().any(|w| text.contains(w)) || text.contains(NO_REGION_WORDS) {
        CredentialsCause::NotUsable
    } else {
        CredentialsCause::SignIn
    }
}

/// Issue 1470: the text of a credentials failure with what to check when the profile cannot be used ([`PROFILE_NOT_USABLE_FIX`]); a
/// sign-in matter keeps its own words.
pub fn with_profile_fix(text: &str) -> String {
    match credentials_cause(text) {
        CredentialsCause::SignIn => text.to_string(),
        CredentialsCause::NotUsable => format!("{text}; {PROFILE_NOT_USABLE_FIX}"),
    }
}

/// What the screens show about one backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendInfo {
    pub alias: String,
    pub health: Health,
    /// The backend's version as its last answer said it (`5.05`); `None` until one valid header arrived.
    pub version: Option<String>,
    /// True while the rows shown for it are the ones of an earlier read, kept in memory because the last read failed.
    pub stale: bool,
    pub customer_content: bool,
    pub profile: Option<String>,
}

/// The backends in config order with their health.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendView {
    pub backends: Vec<BackendInfo>,
}

impl BackendView {
    /// One plain line for each backend that did not answer, in config order, each with the way forward.
    pub fn banners(&self) -> Vec<String> {
        self.backends
            .iter()
            .filter_map(|b| match &b.health {
                Health::Up => None,
                Health::Slow => Some(format!(
                    "{}: did not answer in time; its runs may be out of date",
                    b.alias
                )),
                Health::Down(why) => Some(format!("{}: not reachable: {why}", b.alias)),
                Health::SignedOut { fix } => Some(match credentials_cause(fix) {
                    CredentialsCause::SignIn => format!("{}: sign in needed: {fix}", b.alias),
                    CredentialsCause::NotUsable => {
                        format!("{}: profile not usable: {}", b.alias, with_profile_fix(fix))
                    }
                }),
                Health::Refused(why) => Some(format!("{}: access refused: {why}", b.alias)),
            })
            .collect()
    }

    /// The Runs list shows a BACKEND column only when there are two backends or more.
    pub fn shows_backend_column(&self) -> bool {
        self.backends.len() >= 2
    }

    pub fn info(&self, alias: &str) -> Option<&BackendInfo> {
        self.backends.iter().find(|b| b.alias == alias)
    }
}

/// What an HTTP answer says about the backend that sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The backend is working: a result, a not-found, a conflict, a refusal of a request by the service itself.
    Fine,
    /// The gateway says the sign-in has expired.
    SignInLapsed,
    /// A throttle or a timeout (HTTP 408, 429, 504): the backend did not give its answer in time.
    Slow,
    /// The gateway refused the caller (HTTP 401 or 403 without the service's version header). The text says what to check.
    Refused(String),
    /// A server failure (HTTP 500 or above, other than 504). The text is the answer's own.
    Failed(String),
}

/// The longest message of an answer that a banner carries.
const MESSAGE_MAX: usize = 160;

/// The message of an error body for one banner line: the `message` member (the gateway writes `message` or `Message`), else the body; control
/// characters and line breaks made safe, cut to [`MESSAGE_MAX`] characters.
fn message_of(body: &[u8]) -> String {
    let member = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.get("Message"))
                .and_then(|m| m.as_str().map(str::to_string))
        });
    let text = member.unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());
    let line = crate::sanitize::sanitize_line(text.trim());
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > MESSAGE_MAX {
        let cut: String = line.chars().take(MESSAGE_MAX).collect();
        format!("{cut}...")
    } else {
        line
    }
}

/// What one HTTP answer says about its backend. `from_service` is true when the answer carries a valid version header: only the service
/// (control-api) writes it, so an answer without it, such as a 403, a 429 or a 502, comes from the API gateway in front of the service. The
/// service's own 4xx answers are part of normal work and leave the backend `Fine`; its server failures count. The last answer is the health.
pub fn judge_answer(status: u16, from_service: bool, body: &[u8]) -> Answer {
    let with_message = |head: String| {
        let message = message_of(body);
        if message.is_empty() {
            head
        } else {
            format!("{head}: {message}")
        }
    };
    match status {
        401 | 403 if !from_service => {
            if String::from_utf8_lossy(body)
                .to_ascii_lowercase()
                .contains("expired")
            {
                return Answer::SignInLapsed;
            }
            let text = with_message(format!("HTTP {status}"));
            Answer::Refused(format!(
                "{text}; check the profile and Region of this backend"
            ))
        }
        408 | 429 | 504 => Answer::Slow,
        500.. => Answer::Failed(with_message(format!("HTTP {status}"))),
        _ => Answer::Fine,
    }
}

/// What the title line says about the backends' versions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TitleVersion {
    One(String),
    /// Two backends report different versions.
    Mixed,
    Unknown,
}

impl TitleVersion {
    /// The word the title shows for the case that has no single version.
    pub fn word(&self) -> &str {
        match self {
            TitleVersion::One(v) => v,
            TitleVersion::Mixed => MIXED_WORD,
            TitleVersion::Unknown => "?.??",
        }
    }
}

/// The title's version: the one version every backend that reported one agrees on, `mixed` when they differ.
pub fn title_version(infos: &[BackendInfo]) -> TitleVersion {
    let mut known: Vec<&str> = infos.iter().filter_map(|i| i.version.as_deref()).collect();
    known.sort_unstable();
    known.dedup();
    match known.as_slice() {
        [] => TitleVersion::Unknown,
        [one] => TitleVersion::One((*one).to_string()),
        _ => TitleVersion::Mixed,
    }
}

// ---- the version rule ----------------------------------------------------------------------------------------------------------------

/// What a client may do against a backend of a given version (with two backends or more).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Support {
    Full,
    /// The backend sent no version yet: nothing is refused until it does.
    Unknown,
    /// The version is older than the client's minimum: reads work, changes are refused.
    ReadOnly {
        version: String,
        min: String,
    },
    /// A major version this client does not know, or a header that is no version: changes are refused.
    UnknownMajor {
        version: String,
    },
}

impl Support {
    /// True when a call that changes something is refused.
    pub fn refuses_writes(&self) -> bool {
        matches!(
            self,
            Support::ReadOnly { .. } | Support::UnknownMajor { .. }
        )
    }
}

/// `5.05` as (5, 5); `None` for anything that is not `digits.dd`.
fn parts(version: &str) -> Option<(u64, u64)> {
    let (major, counter) = version.split_once('.')?;
    if major.is_empty()
        || counter.len() != 2
        || !major.bytes().all(|b| b.is_ascii_digit())
        || !counter.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((major.parse().ok()?, counter.parse().ok()?))
}

/// The rule: the same major with a counter at or above `min` (newer counters included) is full; the same major below `min`, or an older major,
/// is read-only; a newer major or a header that is no version refuses changes; no header is unknown.
pub fn support(client: &str, min: &str, backend: Option<&str>) -> Support {
    let Some(version) = backend else {
        return Support::Unknown;
    };
    let (Some(client), Some(min), Some(seen)) = (parts(client), parts(min), parts(version)) else {
        return Support::UnknownMajor {
            version: version.to_string(),
        };
    };
    if seen.0 > client.0 {
        return Support::UnknownMajor {
            version: version.to_string(),
        };
    }
    if seen.0 < client.0 || seen < min {
        return Support::ReadOnly {
            version: version.to_string(),
            min: format!("{}.{:02}", min.0, min.1),
        };
    }
    Support::Full
}

// ---- refusals made on this machine ---------------------------------------------------------------------------------------------------

/// A refusal the client makes itself, before or instead of a call to a backend. Each says what to do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Local {
    NoBackendChosen {
        aliases: Vec<String>,
    },
    UnknownAlias {
        alias: String,
        aliases: Vec<String>,
    },
    Ambiguous {
        run_id: String,
        aliases: Vec<String>,
    },
    CannotTell {
        run_id: String,
        checked: Vec<String>,
        unresolved: Vec<(String, String)>,
    },
    ReadOnly {
        alias: String,
        version: String,
        min: String,
    },
    UnknownMajor {
        alias: String,
        version: String,
    },
    CustomerContent {
        alias: String,
    },
    MixedBackends {
        aliases: Vec<String>,
    },
    /// A backend answered the version probe without any version: a stage that predates the tag, older than `min`.
    Untagged {
        alias: String,
        min: String,
    },
    /// A follow-up was aimed at a backend other than the one that holds the run it continues.
    ContinueElsewhere {
        run_id: String,
        owner: String,
        named: String,
    },
    /// Issue 1268: a held start (`--after`) was aimed at a backend other than the one that holds the run it waits for.
    HeldElsewhere {
        run_id: String,
        owner: String,
        named: String,
    },
    /// Issue 1268: a start continues a run of one backend and waits for a run of another; one run starts on one backend.
    FollowsTwoBackends {
        continues: (String, String),
        waits_for: (String, String),
    },
    /// The backend could not be built or reached and the client is not trying it again yet.
    BackendDown {
        alias: String,
        reason: String,
    },
    /// A read of every backend got nothing from any of them; the reasons are the backends' own, `alias: why` joined by `; `.
    AllFailed {
        reasons: String,
    },
}

impl std::fmt::Display for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Local::NoBackendChosen { aliases } => write!(
                f,
                "there are {} backends ({}) and none is chosen: name one with --backend <alias>, or set default_backend in config.toml",
                aliases.len(),
                aliases.join(", ")
            ),
            Local::UnknownAlias { alias, aliases } => write!(
                f,
                "no backend is named {alias:?}; the backends are {}",
                aliases.join(", ")
            ),
            Local::Ambiguous { run_id, aliases } => write!(
                f,
                "run {run_id} is found in more than one backend ({}); two aliases may name the same stage. Name the one you mean with --backend <alias>",
                aliases.join(", ")
            ),
            Local::CannotTell {
                run_id,
                checked,
                unresolved,
            } => {
                let mut parts = Vec::new();
                if !checked.is_empty() {
                    parts.push(format!("not found on {}", checked.join(", ")));
                }
                for (alias, why) in unresolved {
                    parts.push(format!("could not check {alias}: {why}"));
                }
                write!(f, "run {run_id}: {}", parts.join("; "))
            }
            Local::ReadOnly {
                alias,
                version,
                min,
            } => write!(
                f,
                "backend {alias} is v{version}; this ham needs v{min} or newer to change anything there, so it is read-only"
            ),
            Local::UnknownMajor { alias, version } => write!(
                f,
                "backend {alias} reports v{version}, a version this ham does not know; update ham before you change anything there"
            ),
            Local::Untagged { alias, min } => write!(
                f,
                "backend {alias} reports no version, so it is older than v{min}; this ham needs v{min} or newer to change anything there, so it is read-only"
            ),
            Local::ContinueElsewhere {
                run_id,
                owner,
                named,
            } => write!(
                f,
                "run {run_id} is in backend {owner}; a follow-up starts where its run is, not on {named}. Leave out --backend, or name {owner}"
            ),
            Local::HeldElsewhere {
                run_id,
                owner,
                named,
            } => write!(
                f,
                "run {run_id} is in backend {owner}; a held run starts where the run it waits for is, not on {named}. Leave out --backend, or name {owner}"
            ),
            Local::FollowsTwoBackends {
                continues,
                waits_for,
            } => write!(
                f,
                "this run continues run {}, which is in backend {}, and waits for run {}, which is in backend {}; one run starts on one backend, so start it after a run of the same backend",
                continues.0, continues.1, waits_for.0, waits_for.1
            ),
            Local::CustomerContent { alias } => write!(
                f,
                "backend {alias} is not declared safe for customer content; set customerContent = true in its [[backend]] table, or start on a backend that is"
            ),
            Local::MixedBackends { aliases } => write!(
                f,
                "these runs are in different backends ({}); change them one backend at a time",
                aliases.join(", ")
            ),
            Local::BackendDown { alias, reason } => {
                write!(f, "backend {alias} is not available: {reason}")
            }
            Local::AllFailed { reasons } => write!(f, "no backend answered: {reasons}"),
        }
    }
}

impl std::error::Error for Local {}

/// The refusal of a start that is marked as customer content on a backend not declared safe for it (OD-2): the declaration is the user's
/// word; nothing here can read the backend's data-retention mode.
pub fn customer_content_refusal(def: &BackendDef, marked: bool) -> Option<Local> {
    (marked && !def.customer_content).then(|| Local::CustomerContent {
        alias: def.alias.clone(),
    })
}

// ---- the options outside the command grammar -----------------------------------------------------------------------------------------

/// The options of a client with several backends that stand outside the command grammar (`--json` is another one): which backend a command
/// is aimed at, and whether a start is marked as customer content.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub backend: Option<String>,
    pub customer_content: bool,
}

/// Takes `--backend <alias>` (or `--backend=<alias>`) and `--customer-content` out of `args`, wherever they stand except as the value of the
/// option before them, and returns what is left for the command parser.
pub fn take_flags(args: &[String]) -> Result<(Flags, Vec<String>), String> {
    let is_value = crate::command::value_positions(args);
    let mut flags = Flags::default();
    let mut rest = Vec::with_capacity(args.len());
    let mut i = 0;
    let set = |flags: &mut Flags, value: &str| -> Result<(), String> {
        if value.is_empty() || value.starts_with('-') {
            return Err("--backend takes the alias of a backend".to_string());
        }
        if flags.backend.is_some() {
            return Err("--backend is given once".to_string());
        }
        flags.backend = Some(value.to_string());
        Ok(())
    };
    while i < args.len() {
        let a = args[i].as_str();
        if is_value.get(i).copied().unwrap_or(false) {
            rest.push(args[i].clone());
            i += 1;
        } else if a == "--customer-content" {
            flags.customer_content = true;
            i += 1;
        } else if a == "--backend" {
            let value = args.get(i + 1).map_or("", String::as_str);
            set(&mut flags, value)?;
            i += 2;
        } else if let Some(value) = a.strip_prefix("--backend=") {
            set(&mut flags, value)?;
            i += 1;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    Ok((flags, rest))
}
