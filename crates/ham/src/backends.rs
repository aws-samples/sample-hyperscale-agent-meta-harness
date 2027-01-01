//! Several backends behind one [`ControlPlane`]. Each backend is one full stage in one AWS account with its own profile; the client
//! asks them itself, no service stands in between and no backend learns about another.
//!
//! - [`Backends::connect`] builds the planes. With ONE backend a failure ends the start as it always did, every call is forwarded as it came
//!   and the set has no view, so no screen shows a banner, a column or a count. With two or more, a backend that cannot be built is a `Down`
//!   entry the others do not wait for.
//! - A call carries its target: [`ControlPlane::call_on`] with an alias goes to that backend and to no other. Without one, a call about a
//!   run goes to the backend the run map names; an id the map does not know is asked of every backend at once ([`ham_core::backends::decide`]),
//!   and "no such run" is said only when every backend answered, naming them (issue 1273); a start without a target goes to `default_backend`
//!   or is refused.
//! - Whatever answers teaches the run map (the list, a start, a retry, a resume), and what a backend answered last is its health: the banners
//!   read it. A login that lapsed pauses the timer reads of that backend; [`ControlPlane::retry_down`] (the manual refresh) lifts the pause.
//! - With two or more backends a call that changes something is refused for a backend below the minimum version, one that reports no version
//!   at all, or one of an unknown major. A start that follows a run (continues it or waits for it) goes to the backend that holds that run, and
//!   a backend named for it is checked against every backend's answer first (issue 1268). The allowlist reads of a `cc:` start are
//!   [`Backends::allow_reads`] (issue 1269); nothing places a run by load. A start that one backend cannot take now (issue 1276) reads the model
//!   lists of the others ([`Backends::model_reads`]) only to name them on standard error; it moves nothing.
//! - The read and the switch of an account's Bedrock data retention mode name their backend ([`ControlPlane::start_backend`] says which one a
//!   start goes to); with several backends a read or a switch that names none is refused, so no account is picked by its place in the file.
//!
//! Nothing here is written to disk: the map, the health and the versions live in memory (root invariant 5).

use crate::api::Api;
use crate::http::{ControlPlane, Response, TransportError};
use crate::version::BackendCell;
use ham_core::backends::{
    AllowRead, Answer, BackendDef, BackendInfo, BackendView, Decision, Follow, Followed, Health,
    Local, Lookup, ModelRead, Probe, Route, RunMap, Support, changes_something, decide, elsewhere,
    judge_answer, judge_named, learns_from, model_read_of, one_owner, route_of, support,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Why a backend's plane could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildFailure {
    /// The words for a person: for a lone backend they are what the client has always printed.
    pub text: String,
    /// True when the failure is about credentials (no profile, no login): the backend is `SignedOut`, not `Down`.
    pub credentials: bool,
}

pub type BoxBuild<P> = Pin<Box<dyn Future<Output = Result<P, BuildFailure>> + Send>>;

/// How a plane is made from the config of one backend (the live one signs with the backend's profile).
pub trait PlaneFactory<P>: Send + Sync + 'static {
    fn build(&self, def: BackendDef) -> BoxBuild<P>;

    /// Whether the `AWS_*` environment credentials sign for `def` in place of the profile it names (issue 1472), and where the `first` that
    /// makes them sign came from: the hint of a lapsed sign-in then names the environment and the way back. A factory that does not sign
    /// says no (`None`).
    fn environment_signs(&self, _def: &BackendDef) -> Option<FirstFrom> {
        None
    }
}

/// Where `aws_env_credentials = "first"` came from (issue 1472): the way back to the profile differs. Unsetting `HAMH_AWS_ENV_CREDENTIALS`
/// undoes the variable, never the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstFrom {
    /// `HAMH_AWS_ENV_CREDENTIALS=first` in the environment of the command.
    Variable,
    /// `aws_env_credentials = "first"` in config.toml.
    File,
}

impl<P, F> PlaneFactory<P> for F
where
    F: Fn(BackendDef) -> BoxBuild<P> + Send + Sync + 'static,
{
    fn build(&self, def: BackendDef) -> BoxBuild<P> {
        self(def)
    }
}

/// How long a backend that failed is left alone by the timer reads and by calls that name no backend.
pub const RETRY_AFTER: Duration = Duration::from_secs(60);

/// How long one backend has to say whether it holds a run.
pub const PROBE_DEADLINE: Duration = Duration::from_secs(5);

struct Entry<P> {
    def: BackendDef,
    plane: Option<Arc<P>>,
    health: Health,
    cell: BackendCell,
    stale: bool,
    failed_at: Option<Instant>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The backends of one client and the routing between them.
pub struct Backends<P: ControlPlane> {
    entries: Arc<Mutex<Vec<Entry<P>>>>,
    default_alias: Option<String>,
    map: Mutex<RunMap>,
    factory: Arc<dyn PlaneFactory<P>>,
    client: String,
    min: String,
}

impl<P: ControlPlane> Backends<P> {
    /// Builds the planes of `defs` (all at once). One backend that cannot be built is an error with the text of before; with several, the
    /// failures are `Down` or `SignedOut` entries.
    pub async fn connect(
        defs: Vec<BackendDef>,
        default_alias: Option<String>,
        factory: impl PlaneFactory<P>,
    ) -> Result<Self, String> {
        let factory: Arc<dyn PlaneFactory<P>> = Arc::new(factory);
        let mut set = tokio::task::JoinSet::new();
        for (i, def) in defs.iter().cloned().enumerate() {
            let built = factory.build(def);
            set.spawn(async move { (i, built.await) });
        }
        let mut results: Vec<Option<Result<P, BuildFailure>>> =
            (0..defs.len()).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            let (i, r) = joined.map_err(|e| format!("building a backend: {e}"))?;
            results[i] = Some(r);
        }
        let single = defs.len() == 1;
        let mut entries = Vec::with_capacity(defs.len());
        for (def, r) in defs.into_iter().zip(results) {
            let (plane, health, failed_at) = match r {
                Some(Ok(p)) => (Some(Arc::new(p)), Health::Up, None),
                Some(Err(f)) if single => return Err(f.text),
                Some(Err(f)) => (
                    None,
                    if f.credentials {
                        Health::SignedOut { fix: f.text }
                    } else {
                        Health::Down(f.text)
                    },
                    Some(Instant::now()),
                ),
                None => return Err("a backend was not built".to_string()),
            };
            entries.push(Entry {
                def,
                plane,
                health,
                cell: BackendCell::new(),
                stale: false,
                failed_at,
            });
        }
        Ok(Self {
            entries: Arc::new(Mutex::new(entries)),
            default_alias,
            map: Mutex::new(RunMap::default()),
            factory,
            client: crate::version::CLIENT.to_string(),
            min: ham_core::backends::MIN_BACKEND.to_string(),
        })
    }

    fn multi(&self) -> bool {
        lock(&self.entries).len() >= 2
    }

    /// The aliases in config order.
    pub fn aliases(&self) -> Vec<String> {
        lock(&self.entries)
            .iter()
            .map(|e| e.def.alias.clone())
            .collect()
    }

    /// The config of one backend.
    pub fn def_of(&self, alias: &str) -> Option<BackendDef> {
        lock(&self.entries)
            .iter()
            .find(|e| e.def.alias == alias)
            .map(|e| e.def.clone())
    }

    /// The alias a command that names a backend (or none) is aimed at: `None` for a client with one backend, which needs no target. With
    /// several, the named alias, else `default_backend`; with neither the start is refused by [`Local::NoBackendChosen`].
    pub fn select(&self, named: Option<&str>) -> Result<Option<String>, Local> {
        let aliases = self.aliases();
        match named {
            Some(a) if aliases.iter().any(|x| x == a) => {
                Ok((aliases.len() >= 2).then(|| a.to_string()))
            }
            Some(a) => Err(Local::UnknownAlias {
                alias: a.to_string(),
                aliases,
            }),
            None if aliases.len() < 2 => Ok(None),
            None => match &self.default_alias {
                Some(d) if aliases.iter().any(|x| x == d) => Ok(Some(d.clone())),
                _ => Err(Local::NoBackendChosen { aliases }),
            },
        }
    }

    /// The reader of the title's version: the one version the backends agree on, `mixed` when they differ. The client installs it once, for
    /// a client with several backends.
    pub fn install_title_version(&self) {
        if !self.multi() {
            return;
        }
        let entries = Arc::clone(&self.entries);
        crate::version::set_backend_override(Some(Arc::new(move || {
            let infos: Vec<BackendInfo> = lock(&entries)
                .iter()
                .map(|e| BackendInfo {
                    alias: e.def.alias.clone(),
                    health: e.health.clone(),
                    version: e.cell.backend(),
                    stale: e.stale,
                    customer_content: e.def.customer_content,
                    profile: e.def.aws_profile.clone(),
                })
                .collect();
            match ham_core::backends::title_version(&infos) {
                ham_core::backends::TitleVersion::One(v) => Some(v),
                ham_core::backends::TitleVersion::Mixed => {
                    Some(ham_core::backends::MIXED_WORD.to_string())
                }
                ham_core::backends::TitleVersion::Unknown => None,
            }
        })));
    }

    fn default_target(&self) -> Option<String> {
        let entries = lock(&self.entries);
        if let Some(d) = &self.default_alias
            && entries.iter().any(|e| &e.def.alias == d)
        {
            return Some(d.clone());
        }
        entries
            .iter()
            .find(|e| e.plane.is_some())
            .or_else(|| entries.first())
            .map(|e| e.def.alias.clone())
    }

    /// The plane of `alias`, built again when it could not be built and the pause is over.
    async fn plane_of(&self, alias: &str) -> Result<Arc<P>, TransportError> {
        let (def, rebuild) = {
            let entries = lock(&self.entries);
            let Some(e) = entries.iter().find(|e| e.def.alias == alias) else {
                return Err(TransportError::Local(Local::UnknownAlias {
                    alias: alias.to_string(),
                    aliases: entries.iter().map(|e| e.def.alias.clone()).collect(),
                }));
            };
            if let Some(p) = &e.plane {
                return Ok(Arc::clone(p));
            }
            let paused = e.failed_at.is_some_and(|t| t.elapsed() < RETRY_AFTER);
            if paused {
                let reason = match &e.health {
                    Health::Down(r) | Health::Refused(r) => r.clone(),
                    Health::SignedOut { fix } => fix.clone(),
                    Health::Slow | Health::Up => "not built".to_string(),
                };
                return Err(TransportError::Local(Local::BackendDown {
                    alias: alias.to_string(),
                    reason,
                }));
            }
            (e.def.clone(), true)
        };
        debug_assert!(rebuild);
        let built = self.factory.build(def).await;
        let mut entries = lock(&self.entries);
        let Some(e) = entries.iter_mut().find(|e| e.def.alias == alias) else {
            return Err(TransportError::Local(Local::UnknownAlias {
                alias: alias.to_string(),
                aliases: Vec::new(),
            }));
        };
        match built {
            Ok(p) => {
                let p = Arc::new(p);
                e.plane = Some(Arc::clone(&p));
                e.health = Health::Up;
                e.failed_at = None;
                Ok(p)
            }
            Err(f) => {
                e.health = if f.credentials {
                    Health::SignedOut {
                        fix: f.text.clone(),
                    }
                } else {
                    Health::Down(f.text.clone())
                };
                e.failed_at = Some(Instant::now());
                Err(TransportError::Local(Local::BackendDown {
                    alias: alias.to_string(),
                    reason: f.text,
                }))
            }
        }
    }

    /// Records what an answer says about the backend: its version, whether it is up, whether its login lapsed.
    fn note(&self, alias: &str, result: &Result<Response, TransportError>) {
        let mut entries = lock(&self.entries);
        let Some(e) = entries.iter_mut().find(|e| e.def.alias == alias) else {
            return;
        };
        match result {
            Ok(r) => {
                e.cell.note_answer(r.status, &r.headers);
                // The last answer is the health: a failure of the gateway or of the service shows as a banner, a plain answer clears it.
                let judged =
                    judge_answer(r.status, crate::version::carries_tag(&r.headers), &r.body);
                e.failed_at = Some(Instant::now());
                match judged {
                    Answer::Fine => {
                        e.health = Health::Up;
                        e.failed_at = None;
                    }
                    Answer::SignInLapsed => {
                        e.health = Health::SignedOut {
                            fix: sign_in_words(
                                e.def.aws_profile.as_deref(),
                                self.factory.environment_signs(&e.def),
                            ),
                        };
                    }
                    Answer::Slow => e.health = Health::Slow,
                    Answer::Refused(why) => e.health = Health::Refused(why),
                    Answer::Failed(why) => e.health = Health::Down(why),
                }
            }
            Err(TransportError::Credentials(m) | TransportError::Sign(m)) => {
                e.health = Health::SignedOut { fix: m.clone() };
                e.failed_at = Some(Instant::now());
            }
            Err(TransportError::Timeout(_)) => {
                e.health = Health::Slow;
                e.failed_at = Some(Instant::now());
            }
            Err(TransportError::Local(_)) => {}
            Err(other) => {
                e.health = Health::Down(other.to_string());
                e.failed_at = Some(Instant::now());
            }
        }
    }

    fn learn_from(&self, alias: &str, route: Route<'_>, method: &str, path: &str, r: &Response) {
        if !(200..300).contains(&r.status) || !learns_from(route, method) {
            return;
        }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&r.body) else {
            return;
        };
        let mut map = lock(&self.map);
        match route {
            Route::List => {
                for row in v
                    .get("runs")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                {
                    if let Some(id) = row.get("runId").and_then(|x| x.as_str()) {
                        map.learn_listed(alias, id);
                    }
                }
                // Issue 1302 after its review: the last page of a read of the whole list (no filter, no next token) has named every run of
                // the backend; until then its ids are the newest part of its list, compared as such (`one_stage_read`).
                if v.get("nextToken").is_none_or(serde_json::Value::is_null) && unfiltered(path) {
                    map.learn_whole(alias);
                }
            }
            Route::Start | Route::Run(_) if method == "POST" => {
                if let Some(id) = v.get("runId").and_then(|x| x.as_str()) {
                    map.learn(alias, id);
                }
            }
            _ => {}
        }
    }

    fn version_of(&self, alias: &str) -> Option<String> {
        lock(&self.entries)
            .iter()
            .find(|e| e.def.alias == alias)
            .and_then(|e| e.cell.backend())
    }

    /// One call to one backend, with the bookkeeping, and nothing else.
    async fn forward(
        &self,
        alias: &str,
        route: Route<'_>,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let plane = self.plane_of(alias).await?;
        let r = plane.call(method, path, headers, body).await;
        self.note(alias, &r);
        if let Ok(resp) = &r {
            self.learn_from(alias, route, method, path, resp);
        }
        r
    }

    /// Refuses a call that changes something on a backend below the minimum version or of an unknown major (with two backends or more). A
    /// version not known yet is learnt with one read first. A backend whose service answers that read without any version header is a stage that
    /// predates the tag, older than the minimum. A read that fails, or that only the gateway answers, tells nothing, and the change goes on.
    async fn gate(&self, alias: &str, method: &str, path: &str) -> Result<(), TransportError> {
        if !changes_something(method, path) {
            return Ok(());
        }
        let mut found = support(&self.client, &self.min, self.version_of(alias).as_deref());
        if found == Support::Unknown {
            let probe = self
                .forward(alias, Route::Other, "GET", "/v1/whoami", &[], Vec::new())
                .await;
            found = support(&self.client, &self.min, self.version_of(alias).as_deref());
            if found == Support::Unknown
                && let Ok(r) = &probe
                && (200..300).contains(&r.status)
                && !crate::version::carries_tag(&r.headers)
            {
                return Err(TransportError::Local(Local::Untagged {
                    alias: alias.to_string(),
                    min: self.min.clone(),
                }));
            }
        }
        match found {
            Support::ReadOnly { version, min } => Err(TransportError::Local(Local::ReadOnly {
                alias: alias.to_string(),
                version,
                min,
            })),
            Support::UnknownMajor { version } => Err(TransportError::Local(Local::UnknownMajor {
                alias: alias.to_string(),
                version,
            })),
            Support::Full | Support::Unknown => Ok(()),
        }
    }

    /// The backend of a run, asking every backend when the map does not know it. `Ok(Err(response))` is the answer of the backend that holds the
    /// run to the `GET /v1/runs/<id>` that found it, or the 404 of the first backend when none holds it.
    async fn locate(&self, run_id: &str) -> Result<Located, TransportError> {
        let order = self.aliases();
        let known = lock(&self.map).lookup_by_stage(run_id, &order);
        match known {
            Lookup::One(a) => return Ok(Located::Alias(a)),
            Lookup::Ambiguous(aliases) => {
                if let Some(a) = self.one_stage_owner(run_id, &aliases).await {
                    return Ok(Located::Alias(a));
                }
                return Err(TransportError::Local(Local::Ambiguous {
                    run_id: run_id.to_string(),
                    aliases,
                }));
            }
            Lookup::Unknown => {}
        }
        let asked = self.probe(run_id).await;
        match decide(&asked.outcomes) {
            Decision::Owner(a) => {
                lock(&self.map).learn(&a, run_id);
                let answer = asked.winner.filter(|(w, _)| *w == a).map(|(_, r)| r);
                Ok(Located::Found(a, answer))
            }
            Decision::Ambiguous(aliases) => {
                {
                    let mut map = lock(&self.map);
                    for a in &aliases {
                        map.learn(a, run_id);
                    }
                }
                // Issue 1302: backends whose run lists show them to be one stage reached under two addresses hold the run as one; it is
                // reached through the first of them in config order.
                if let Some(a) = self.one_stage_owner(run_id, &aliases).await {
                    let answer = asked.winner.filter(|(w, _)| *w == a).map(|(_, r)| r);
                    return Ok(Located::Found(a, answer));
                }
                Err(TransportError::Local(Local::Ambiguous {
                    run_id: run_id.to_string(),
                    aliases,
                }))
            }
            // Issue 1273: the 404 says that every backend was asked and names them; the status and the code stay those of the stages' own
            // answer, so every caller and exit code reads it as before.
            Decision::NotFound => Ok(Located::Missing(Response {
                status: 404,
                body: serde_json::json!({
                    "code": "not-found",
                    "message": ham_core::backends::not_found_message(run_id, &self.aliases()),
                })
                .to_string()
                .into_bytes(),
                ..asked.first_404.unwrap_or_default()
            })),
            Decision::CannotTell {
                checked,
                unresolved,
            } => Err(TransportError::Local(Local::CannotTell {
                run_id: run_id.to_string(),
                checked,
                unresolved,
            })),
        }
    }

    /// Issue 1302: the backend through which a run that the backends `holders` all hold is reached, when their run lists show them to be one
    /// stage ([`ham_core::backends::one_stage_read`]): the first of them in config order. A backend whose list this client has not read yet
    /// gets one read of its newest page ([`PROBE_DEADLINE`], [`Route::List`], which teaches the map); a list that cannot be read tells
    /// nothing, and the run stays ambiguous. The reads are made one after the other: a run that starts between them pushes the oldest row
    /// off the later page only, and a newest page is compared from the oldest id both pages reach, so such a race leaves the stage one.
    async fn one_stage_owner(&self, run_id: &str, holders: &[String]) -> Option<String> {
        for a in holders {
            let listed = lock(&self.map).has_listed(a);
            if listed {
                continue;
            }
            let read = self.forward(a, Route::List, "GET", "/v1/runs", &[], Vec::new());
            if tokio::time::timeout(PROBE_DEADLINE, read).await.is_err() {
                return None;
            }
        }
        let known = lock(&self.map).lookup_by_stage(run_id, &self.aliases());
        match known {
            Lookup::One(a) => Some(a),
            _ => None,
        }
    }

    /// Asks every backend at once whether it holds `run_id` (`GET /v1/runs/<id>`, [`PROBE_DEADLINE`] each), whatever the map says. Each answer is
    /// noted as the backend's health; the map is not taught here.
    async fn probe(&self, run_id: &str) -> Asked {
        let path = format!("/v1/runs/{run_id}");
        let planes: Vec<(String, Option<Arc<P>>, String)> = lock(&self.entries)
            .iter()
            .map(|e| {
                let why = match &e.health {
                    Health::Down(r) => r.clone(),
                    Health::SignedOut { fix } => fix.clone(),
                    _ => "not built".to_string(),
                };
                (e.def.alias.clone(), e.plane.clone(), why)
            })
            .collect();
        let mut set = tokio::task::JoinSet::new();
        for (i, (alias, plane, why)) in planes.iter().cloned().enumerate() {
            let path = path.clone();
            set.spawn(async move {
                let Some(plane) = plane else {
                    return (i, alias, Err(TransportError::Network(why)));
                };
                let r = match tokio::time::timeout(
                    PROBE_DEADLINE,
                    plane.call("GET", &path, &[], Vec::new()),
                )
                .await
                {
                    Ok(r) => r,
                    Err(_) => Err(TransportError::Timeout(path.clone())),
                };
                (i, alias, r)
            });
        }
        let mut answers: Vec<Option<(String, Result<Response, TransportError>)>> =
            (0..planes.len()).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            if let Ok((i, alias, r)) = joined {
                if planes[i].1.is_some() {
                    self.note(&alias, &r);
                }
                answers[i] = Some((alias, r));
            }
        }
        let mut asked = Asked {
            outcomes: Vec::new(),
            winner: None,
            first_404: None,
        };
        for (alias, r) in answers.into_iter().flatten() {
            let probe = match &r {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    if asked.winner.is_none() {
                        asked.winner = Some((alias.clone(), resp.clone()));
                    }
                    Probe::Has
                }
                Ok(resp) if resp.status == 404 => {
                    asked.first_404.get_or_insert_with(|| resp.clone());
                    Probe::NotHere
                }
                Ok(resp) => Probe::CannotTell(format!("HTTP {}", resp.status)),
                Err(TransportError::Credentials(m) | TransportError::Sign(m)) => {
                    Probe::CannotTell(m.clone())
                }
                Err(TransportError::Timeout(_)) => {
                    Probe::CannotTell("did not answer in time".to_string())
                }
                Err(other) => Probe::CannotTell(other.to_string()),
            };
            asked.outcomes.push((alias, probe));
        }
        asked
    }

    /// Issue 1269: what the allowlist of each backend says about `repo` (`GET /v1/repos` of every backend at once, [`PROBE_DEADLINE`] each), in
    /// config order, leaving out the backend `skip`. A read that fails is `NotRead` with its reason; nothing is learnt for the run map.
    pub async fn allow_reads(
        &self,
        repo: &harness_protocol::target::RepoTarget,
        skip: Option<&str>,
    ) -> Vec<(String, AllowRead)> {
        let aliases: Vec<String> = self
            .aliases()
            .into_iter()
            .filter(|a| Some(a.as_str()) != skip)
            .collect();
        let planes: Vec<(String, Option<Arc<P>>, String)> = lock(&self.entries)
            .iter()
            .filter(|e| aliases.contains(&e.def.alias))
            .map(|e| {
                let why = match &e.health {
                    Health::Down(r) => r.clone(),
                    Health::SignedOut { fix } => fix.clone(),
                    _ => "not built".to_string(),
                };
                (e.def.alias.clone(), e.plane.clone(), why)
            })
            .collect();
        let aliases: Vec<String> = planes.iter().map(|(a, _, _)| a.clone()).collect();
        let mut set = tokio::task::JoinSet::new();
        for (i, (_, plane, why)) in planes.iter().cloned().enumerate() {
            set.spawn(async move {
                let Some(plane) = plane else {
                    return (i, Err(TransportError::Network(why)));
                };
                let r = match tokio::time::timeout(
                    PROBE_DEADLINE,
                    plane.call("GET", "/v1/repos", &[], Vec::new()),
                )
                .await
                {
                    Ok(r) => r,
                    Err(_) => Err(TransportError::Timeout("/v1/repos".to_string())),
                };
                (i, r)
            });
        }
        let mut answers: Vec<Option<Result<Response, TransportError>>> =
            (0..aliases.len()).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            if let Ok((i, r)) = joined {
                if planes[i].1.is_some() {
                    self.note(&aliases[i], &r);
                }
                answers[i] = Some(r);
            }
        }
        aliases
            .into_iter()
            .zip(answers)
            .map(|(alias, r)| {
                let read = match r {
                    None => AllowRead::NotRead("no answer".to_string()),
                    Some(Err(TransportError::Timeout(_))) => {
                        AllowRead::NotRead("did not answer in time".to_string())
                    }
                    Some(Err(TransportError::Local(Local::BackendDown { reason, .. }))) => {
                        AllowRead::NotRead(reason)
                    }
                    Some(Err(e)) => AllowRead::NotRead(e.to_string()),
                    Some(Ok(resp)) if !(200..300).contains(&resp.status) => {
                        AllowRead::NotRead(format!("HTTP {}", resp.status))
                    }
                    Some(Ok(resp)) => match serde_json::from_slice::<
                        harness_protocol::api::v1::ListReposResponse,
                    >(&resp.body)
                    {
                        Ok(list) if list.repos.iter().any(|e| e.target == *repo) => {
                            AllowRead::Holds
                        }
                        Ok(_) => AllowRead::Lacks,
                        Err(e) => AllowRead::NotRead(format!("unreadable answer: {e}")),
                    },
                };
                (alias, read)
            })
            .collect()
    }

    /// Issue 1276: what the model list of every backend but `skip` says about `model` on `engine` (`GET /v1/direct/models` of each at once,
    /// [`PROBE_DEADLINE`] each), in config order, judged by [`ham_core::backends::model_read_of`]. A read that fails is `NotRead` with its reason;
    /// nothing is sent but the read and nothing is learnt for the run map. A client with one backend reads nothing.
    pub async fn model_reads(
        &self,
        skip: &str,
        model: &str,
        engine: Option<harness_protocol::common::Engine>,
        region: Option<&str>,
    ) -> Vec<(String, ModelRead)> {
        if !self.multi() {
            return Vec::new();
        }
        let planes: Vec<(String, Option<Arc<P>>, String)> = lock(&self.entries)
            .iter()
            .filter(|e| e.def.alias != skip)
            .map(|e| {
                let why = match &e.health {
                    Health::Down(r) => r.clone(),
                    Health::SignedOut { fix } => fix.clone(),
                    _ => "not built".to_string(),
                };
                (e.def.alias.clone(), e.plane.clone(), why)
            })
            .collect();
        let mut set = tokio::task::JoinSet::new();
        for (i, (_, plane, why)) in planes.iter().cloned().enumerate() {
            set.spawn(async move {
                let Some(plane) = plane else {
                    return (i, Err(TransportError::Network(why)));
                };
                let r = match tokio::time::timeout(
                    PROBE_DEADLINE,
                    plane.call("GET", "/v1/direct/models", &[], Vec::new()),
                )
                .await
                {
                    Ok(r) => r,
                    Err(_) => Err(TransportError::Timeout("/v1/direct/models".to_string())),
                };
                (i, r)
            });
        }
        let mut answers: Vec<Option<Result<Response, TransportError>>> =
            (0..planes.len()).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            if let Ok((i, r)) = joined {
                if planes[i].1.is_some() {
                    self.note(&planes[i].0, &r);
                }
                answers[i] = Some(r);
            }
        }
        planes
            .into_iter()
            .zip(answers)
            .map(|((alias, _, _), r)| {
                let read = match r {
                    None => ModelRead::NotRead("no answer".to_string()),
                    Some(Err(TransportError::Timeout(_))) => {
                        ModelRead::NotRead("did not answer in time".to_string())
                    }
                    Some(Err(e)) => ModelRead::NotRead(e.to_string()),
                    Some(Ok(resp)) if !(200..300).contains(&resp.status) => {
                        ModelRead::NotRead(format!("HTTP {}", resp.status))
                    }
                    Some(Ok(resp)) => {
                        match serde_json::from_slice::<ham_core::models::ModelList>(&resp.body) {
                            Ok(list) => model_read_of(&list, model, engine, region),
                            Err(e) => ModelRead::NotRead(format!("unreadable answer: {e}")),
                        }
                    }
                };
                (alias, read)
            })
            .collect()
    }

    /// Issue 1268: a start that names the backend `named` and follows `run_id` goes there only when `named` holds that run. Every backend is
    /// asked, also when the map knows the run, and [`ham_core::backends::judge_named`] judges the answers; a backend that holds the run teaches the
    /// map. A client with one backend asks nothing.
    pub async fn check_named(
        &self,
        named: &str,
        run_id: &str,
        follow: Follow,
    ) -> Result<(), TransportError> {
        if !self.multi() {
            return Ok(());
        }
        let asked = self.probe(run_id).await;
        {
            let mut map = lock(&self.map);
            for (a, p) in &asked.outcomes {
                if *p == Probe::Has {
                    map.learn(a, run_id);
                }
            }
        }
        judge_named(run_id, named, follow, &asked.outcomes).map_err(TransportError::Local)
    }

    /// The run ids a tag edit names, wherever the body holds a `runId` or a list `runIds`.
    fn ids_in(body: &[u8]) -> Vec<String> {
        fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
            match v {
                serde_json::Value::Object(m) => {
                    for (k, x) in m {
                        match (k.as_str(), x) {
                            ("runId", serde_json::Value::String(s)) => out.push(s.clone()),
                            ("runIds", serde_json::Value::Array(a)) => {
                                out.extend(a.iter().filter_map(|y| y.as_str().map(str::to_string)));
                            }
                            _ => walk(x, out),
                        }
                    }
                }
                serde_json::Value::Array(a) => a.iter().for_each(|y| walk(y, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
            walk(&v, &mut out);
        }
        out.sort();
        out.dedup();
        out
    }

    /// The runs a start follows (issue 1268): `continueFrom.runId` and `startWhen.afterRun` in the body of `POST /v1/direct/runs`. Both `None`
    /// for a body that follows nothing (or that is no JSON, which the backend refuses by itself).
    fn follows(body: &[u8]) -> (Option<String>, Option<String>) {
        #[derive(serde::Deserialize)]
        struct Reference {
            #[serde(rename = "runId")]
            run_id: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct When {
            #[serde(rename = "afterRun")]
            after_run: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct Start {
            #[serde(rename = "continueFrom")]
            continue_from: Option<Reference>,
            #[serde(rename = "startWhen")]
            start_when: Option<When>,
        }
        let Ok(start) = serde_json::from_slice::<Start>(body) else {
            return (None, None);
        };
        let keep = |s: Option<String>| s.filter(|id| !id.is_empty());
        (
            keep(start.continue_from.and_then(|c| c.run_id)),
            keep(start.start_when.and_then(|w| w.after_run)),
        )
    }

    /// The backend a start goes to, with two backends or more: the one `target` names, else the one that holds the runs it follows, else
    /// `default_backend`; with neither the start is refused, no backend is picked for it.
    ///
    /// A follow-up and a held start start where the run they follow is (issue 1268). A backend named for one must be that one: `sure` false checks
    /// it against what the client already knows (the map, which the aim of the command line has taught), as the start itself always did; `sure`
    /// true asks every backend ([`Backends::check_named`]) when the map does not know the run, and refuses a run that no backend holds. The check
    /// of AWS data review asks with `sure`, because it changes an account before the start is sent.
    async fn start_alias(
        &self,
        target: Option<&str>,
        followed: Followed<'_>,
        sure: bool,
    ) -> Result<String, TransportError> {
        let aliases = self.aliases();
        match target {
            Some(t) => {
                for (id, how) in followed.runs() {
                    let known = lock(&self.map).lookup(id);
                    match known {
                        Lookup::One(owner) if owner != t => {
                            return Err(TransportError::Local(elsewhere(id, &owner, t, how)));
                        }
                        Lookup::One(_) => {}
                        _ if sure => self.check_named(t, id, how).await?,
                        _ => {}
                    }
                }
                Ok(t.to_string())
            }
            // A start that follows a run goes to the backend that holds it: the map, else every backend is asked. The answer of the probe is
            // not the answer of the start. A run that no backend holds, or that a backend could not be asked about, starts nothing.
            None if !followed.is_empty() => self.followed_owner(followed).await,
            None => match &self.default_alias {
                Some(d) if aliases.iter().any(|a| a == d) => Ok(d.clone()),
                _ => Err(TransportError::Local(Local::NoBackendChosen { aliases })),
            },
        }
    }

    /// The backend a read or a switch of the account's data retention mode goes to: the one named; with one backend, that one. With several
    /// and none named the call is refused: no account is picked by its place in the file.
    fn retention_alias(&self, target: Option<&str>) -> Result<String, TransportError> {
        let aliases = self.aliases();
        match target {
            Some(t) => Ok(t.to_string()),
            None if aliases.len() >= 2 => {
                Err(TransportError::Local(Local::NoBackendChosen { aliases }))
            }
            None => Ok(aliases.into_iter().next().unwrap_or_default()),
        }
    }

    async fn dispatch(
        &self,
        target: Option<&str>,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let route = route_of(method, path);
        if !self.multi() {
            let only = self.aliases().into_iter().next().unwrap_or_default();
            if let Some(t) = target
                && t != only
            {
                return Err(TransportError::Local(Local::UnknownAlias {
                    alias: t.to_string(),
                    aliases: vec![only],
                }));
            }
            let plane = self.plane_of(&only).await?;
            return plane.call(method, path, headers, body).await;
        }
        let aliases = self.aliases();
        if let Some(t) = target
            && !aliases.iter().any(|a| a == t)
        {
            return Err(TransportError::Local(Local::UnknownAlias {
                alias: t.to_string(),
                aliases,
            }));
        }
        let follows = if route == Route::Start {
            Self::follows(&body)
        } else {
            (None, None)
        };
        let followed = Followed {
            continues: follows.0.as_deref(),
            waits_for: follows.1.as_deref(),
        };
        let alias = match (target, route) {
            (_, Route::Start) => self.start_alias(target, followed, false).await?,
            (Some(t), _) => t.to_string(),
            (None, Route::Run(id)) => match self.locate(id).await? {
                Located::Alias(a) => a,
                Located::Found(a, answer) => {
                    if method == "GET"
                        && !path.contains('?')
                        && path == format!("/v1/runs/{id}")
                        && let Some(r) = answer
                    {
                        return Ok(r);
                    }
                    a
                }
                Located::Missing(r) => return Ok(r),
            },
            // A change that names no run (the index backfill, repository admin) goes to `default_backend` or is refused: no arbitrary backend.
            (None, Route::Other) if changes_something(method, path) => match &self.default_alias {
                Some(d) if aliases.iter().any(|a| a == d) => d.clone(),
                _ => return Err(TransportError::Local(Local::NoBackendChosen { aliases })),
            },
            (None, Route::Tags) => {
                let mut owners: Vec<String> = Vec::new();
                for id in Self::ids_in(&body) {
                    let a = match self.locate(&id).await? {
                        Located::Alias(a) | Located::Found(a, _) => a,
                        Located::Missing(r) => return Ok(r),
                    };
                    if !owners.contains(&a) {
                        owners.push(a);
                    }
                }
                match owners.as_slice() {
                    [one] => one.clone(),
                    [] => self.default_target().unwrap_or_default(),
                    _ => {
                        return Err(TransportError::Local(Local::MixedBackends {
                            aliases: owners,
                        }));
                    }
                }
            }
            (None, _) => self.default_target().unwrap_or_default(),
        };
        self.gate(&alias, method, path).await?;
        self.forward(&alias, route, method, path, headers, body)
            .await
    }
}

/// True for a list path that reads the whole list: no query, or only the token of a later page.
fn unfiltered(path: &str) -> bool {
    path.split_once('?').is_none_or(|(_, q)| {
        q.split('&')
            .all(|kv| kv.is_empty() || kv.starts_with("nextToken="))
    })
}

enum Located {
    /// The map knew the run.
    Alias(String),
    /// Asked and found: the backend, and its answer to `GET /v1/runs/<id>`.
    Found(String, Option<Response>),
    /// Every backend answered and none holds the run: a 404 `not-found` that names every backend asked (issue 1273), with the headers of the first 404.
    Missing(Response),
}

/// What every backend answered about one run id: the probe of each in config order, the first answer that holds the run (with its backend)
/// and the first 404.
struct Asked {
    outcomes: Vec<(String, Probe)>,
    winner: Option<(String, Response)>,
    first_404: Option<Response>,
}

/// The words that tell a person with a lapsed login how to sign in again. When the `AWS_*` environment credentials sign in place of the
/// profile (`environment`, issue 1472), they name the environment and the way back to the profile by where `first` came from, never
/// `aws sso login`: from the variable, unset the `AWS_*` variables or the variable, and, because config.toml may say `first` too (the
/// factory does not read the file), the way past the file as well; from config.toml, set the key (or the variable for one command) to
/// `when_no_profile`.
fn sign_in_words(profile: Option<&str>, environment: Option<FirstFrom>) -> String {
    let var = ham_core::config::AWS_ENV_CREDENTIALS_VAR;
    match (profile.filter(|p| !p.is_empty()), environment) {
        (Some(p), Some(FirstFrom::Variable)) => format!(
            "the sign-in has lapsed; the AWS_* environment variables sign for this backend in place of the profile {p}: export them again, or unset them or {var} to sign with the profile (when config.toml says aws_env_credentials = \"first\" too, set {var}=when_no_profile or run `ham config set aws_env_credentials when_no_profile`)"
        ),
        (Some(p), Some(FirstFrom::File)) => format!(
            "the sign-in has lapsed; the AWS_* environment variables sign for this backend in place of the profile {p} (aws_env_credentials = \"first\" in config.toml): export them again, or run `ham config set aws_env_credentials when_no_profile` (or set {var}=when_no_profile for one command) to sign with the profile"
        ),
        (Some(p), None) => format!("the sign-in has lapsed; run: aws sso login --profile {p}"),
        (None, _) => "the sign-in has lapsed; sign in again".to_string(),
    }
}

impl<P: ControlPlane> ControlPlane for Backends<P> {
    async fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.dispatch(None, method, path, headers, body).await
    }

    async fn call_on(
        &self,
        target: Option<&str>,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.dispatch(target, method, path, headers, body).await
    }

    async fn fetch(
        &self,
        url: &str,
        range: Option<(u64, u64)>,
        if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        // A presigned address needs no identity: any backend's plane fetches it.
        let plane = lock(&self.entries).iter().find_map(|e| e.plane.clone());
        match plane {
            Some(p) => p.fetch(url, range, if_match).await,
            None => Err(TransportError::Local(Local::BackendDown {
                alias: self.aliases().join(", "),
                reason: "no backend is available to fetch from".to_string(),
            })),
        }
    }

    async fn put_file(
        &self,
        url: &str,
        headers: &std::collections::BTreeMap<String, String>,
        path: &std::path::Path,
    ) -> Result<Response, TransportError> {
        // A presigned address needs no identity, as for a fetch: any backend's plane sends it.
        let plane = lock(&self.entries).iter().find_map(|e| e.plane.clone());
        match plane {
            Some(p) => p.put_file(url, headers, path).await,
            None => Err(TransportError::Local(Local::BackendDown {
                alias: self.aliases().join(", "),
                reason: "no backend is available to upload to".to_string(),
            })),
        }
    }

    async fn data_retention(
        &self,
        target: Option<&str>,
    ) -> Option<Result<crate::http::RetentionAnswer, TransportError>> {
        let alias = match self.retention_alias(target) {
            Ok(a) => a,
            Err(e) => return Some(Err(e)),
        };
        match self.plane_of(&alias).await {
            Ok(plane) => plane.data_retention(None).await,
            Err(e) => Some(Err(e)),
        }
    }

    async fn put_data_retention(
        &self,
        target: Option<&str>,
        mode: &str,
    ) -> Option<Result<crate::http::RetentionAnswer, TransportError>> {
        let alias = match self.retention_alias(target) {
            Ok(a) => a,
            Err(e) => return Some(Err(e)),
        };
        match self.plane_of(&alias).await {
            Ok(plane) => plane.put_data_retention(None, mode).await,
            Err(e) => Some(Err(e)),
        }
    }

    async fn codecommit(
        &self,
        target: Option<&str>,
        operation: &str,
        input: &serde_json::Value,
    ) -> Option<Result<Response, TransportError>> {
        let alias = match self.retention_alias(target) {
            Ok(a) => a,
            Err(e) => return Some(Err(e)),
        };
        match self.plane_of(&alias).await {
            Ok(plane) => plane.codecommit(None, operation, input).await,
            Err(e) => Some(Err(e)),
        }
    }

    async fn start_backend(
        &self,
        target: Option<&str>,
        source: Followed<'_>,
    ) -> Result<Option<String>, TransportError> {
        if !self.multi() {
            return Ok(None);
        }
        if let Some(t) = target
            && !self.aliases().iter().any(|a| a == t)
        {
            return Err(TransportError::Local(Local::UnknownAlias {
                alias: t.to_string(),
                aliases: self.aliases(),
            }));
        }
        self.start_alias(target, source, true).await.map(Some)
    }

    fn backend_view(&self) -> Option<BackendView> {
        let entries = lock(&self.entries);
        (entries.len() >= 2).then(|| BackendView {
            backends: entries
                .iter()
                .map(|e| BackendInfo {
                    alias: e.def.alias.clone(),
                    health: e.health.clone(),
                    version: e.cell.backend(),
                    stale: e.stale,
                    customer_content: e.def.customer_content,
                    profile: e.def.aws_profile.clone(),
                })
                .collect(),
        })
    }

    fn declared_safe(&self) -> Vec<(String, bool)> {
        lock(&self.entries)
            .iter()
            .map(|e| (e.def.alias.clone(), e.def.customer_content))
            .collect()
    }

    fn backend_of(&self, run_id: &str) -> Option<String> {
        lock(&self.map).backend_of(run_id).map(str::to_string)
    }

    fn backend_field(&self, run_id: &str) -> Option<String> {
        Backends::backend_field(self, run_id)
    }

    fn retry_down(&self) {
        for e in lock(&self.entries).iter_mut() {
            e.failed_at = None;
        }
    }

    fn paused(&self, alias: &str) -> bool {
        lock(&self.entries).iter().any(|e| {
            e.def.alias == alias
                && matches!(e.health, Health::SignedOut { .. } | Health::Refused(_))
                && e.failed_at.is_some_and(|t| t.elapsed() < RETRY_AFTER)
        })
    }

    fn note_slow(&self, alias: &str) {
        if let Some(e) = lock(&self.entries)
            .iter_mut()
            .find(|e| e.def.alias == alias)
        {
            e.health = Health::Slow;
            e.failed_at = Some(Instant::now());
        }
    }

    fn set_stale(&self, alias: &str, stale: bool) {
        if let Some(e) = lock(&self.entries)
            .iter_mut()
            .find(|e| e.def.alias == alias)
        {
            e.stale = stale;
        }
    }
}

impl<P: ControlPlane> std::fmt::Debug for Backends<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backends")
            .field("aliases", &self.aliases())
            .field("default", &self.default_alias)
            .finish_non_exhaustive()
    }
}

impl<P: ControlPlane> Backends<P> {
    /// Issue 1302 after its review: the backend field of a run in a view of the list (the terminal app's BACKEND column and its open box):
    /// the one backend that holds it, or every alias of one stage reached under several aliases, in config order, joined by `,` (`work,spare`),
    /// from the run map's one grouping of the backends' list reads ([`RunMap::stage_aliases`]). `None` while the client cannot place the
    /// run: an id it has not seen, or one that two different stages hold.
    pub fn backend_field(&self, run_id: &str) -> Option<String> {
        self.run_stage_aliases(run_id)
            .map(|aliases| aliases.join(","))
    }

    /// Issue 1302: every alias of the stage that holds `run_id`, in config order (one alias for a run of one backend, several for a run of
    /// one stage reached under several aliases; [`RunMap::stage_aliases`]). `None` while the client cannot place the run.
    pub fn run_stage_aliases(&self, run_id: &str) -> Option<Vec<String>> {
        let order = self.aliases();
        lock(&self.map).stage_aliases(run_id, &order)
    }

    /// Issue 1302: the backend a call about `run_id` goes to, as the routing of a call chooses it ([`RunMap::lookup_by_stage`]): the one
    /// backend that holds it, or the first alias of one stage reached under several aliases. `None` for an unknown run and for a run id that
    /// two different stages hold.
    pub fn route_alias(&self, run_id: &str) -> Option<String> {
        match lock(&self.map).lookup_by_stage(run_id, &self.aliases()) {
            Lookup::One(alias) => Some(alias),
            _ => None,
        }
    }

    /// The backend that holds a run: from the map, else by asking every backend. Used where a command continues a run and must start the new
    /// run where the old one is.
    pub async fn owner(&self, run_id: &str) -> Result<String, TransportError> {
        match self.locate(run_id).await? {
            Located::Alias(a) | Located::Found(a, _) => Ok(a),
            Located::Missing(_) => Err(TransportError::Local(Local::CannotTell {
                run_id: run_id.to_string(),
                checked: self.aliases(),
                unresolved: Vec::new(),
            })),
        }
    }

    /// Issue 1268: the one backend that holds the runs a start follows ([`Backends::owner`] of each). A start that continues a run of one
    /// backend and waits for a run of another is refused ([`Local::FollowsTwoBackends`]).
    pub async fn followed_owner(&self, followed: Followed<'_>) -> Result<String, TransportError> {
        let mut owners = Vec::new();
        for (id, how) in followed.runs() {
            owners.push((id.to_string(), how, self.owner(id).await?));
        }
        match one_owner(&owners).map_err(TransportError::Local)? {
            Some(owner) => Ok(owner),
            None => Err(TransportError::Local(Local::NoBackendChosen {
                aliases: self.aliases(),
            })),
        }
    }
}

/// What a command does with the backend it is aimed at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aim<'a> {
    /// A new run: it needs a backend chosen by `--backend` or `default_backend`.
    Start,
    /// A new run that continues the run with this id: it starts on the backend that holds that run.
    Continue(&'a str),
    /// Issue 1268: a new run that follows runs (`ham continue`, `--after`, or both): it starts on the backend that holds them.
    Follows(Followed<'a>),
    /// Anything else: a call about a run finds its backend by itself.
    Other,
}

impl<'a> Aim<'a> {
    /// The aim of a start that follows `followed`: a plain start when it follows nothing.
    pub fn of_start(followed: Followed<'a>) -> Self {
        match followed.runs().as_slice() {
            [] => Aim::Start,
            [(id, Follow::Continues)] => Aim::Continue(id),
            _ => Aim::Follows(followed),
        }
    }

    fn followed(self) -> Followed<'a> {
        match self {
            Aim::Continue(id) => Followed::continues(id),
            Aim::Follows(f) => f,
            Aim::Start | Aim::Other => Followed::default(),
        }
    }
}

/// The `api` aimed for one command: the backend `--backend` names, else for a start `default_backend` (a start with two backends and no
/// choice is refused), else for a start that follows a run the backend of that run. A client with one backend is never aimed, so what it sends is
/// what it always sent. A start marked as customer content on a backend not declared safe is refused here, before any call.
///
/// Issue 1268: a start that names `--backend` and follows a run (`ham continue`, `--after`) is checked first: every backend is asked where the run
/// is, and a named backend that does not hold it is refused before anything else is sent for the command.
pub async fn aim<P: ControlPlane>(
    api: &Api<Backends<P>>,
    named: Option<&str>,
    customer_content: bool,
    kind: Aim<'_>,
) -> Result<Api<Backends<P>>, String> {
    let backends = api.plane();
    let mut alias = match named {
        Some(n) => backends
            .select(Some(n))
            .map_err(|local| local.to_string())?,
        None => None,
    };
    if let Some(a) = &alias {
        for (id, how) in kind.followed().runs() {
            backends
                .check_named(a, id, how)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    if alias.is_none() && backends.aliases().len() >= 2 {
        alias = match kind {
            Aim::Start => backends.select(None).map_err(|local| local.to_string())?,
            Aim::Continue(_) | Aim::Follows(_) => Some(
                backends
                    .followed_owner(kind.followed())
                    .await
                    .map_err(|e| e.to_string())?,
            ),
            Aim::Other => None,
        };
    }
    if customer_content {
        if kind == Aim::Other {
            return Err(
                "--customer-content marks a run that you start; it has no meaning for this command"
                    .to_string(),
            );
        }
        let checked = alias
            .clone()
            .or_else(|| backends.aliases().into_iter().next())
            .unwrap_or_default();
        if let Some(def) = backends.def_of(&checked)
            && let Some(refusal) = ham_core::backends::customer_content_refusal(&def, true)
        {
            return Err(refusal.to_string());
        }
    }
    Ok(match alias {
        Some(a) => api.on(&a),
        None => api.clone(),
    })
}

/// The factory of the live client: a plane is a SigV4 signer from the backend's profile and Region, and an HTTPS connection to its endpoint. A
/// failure to sign reads as `credentials`; the text of a failure is what the client has always printed for it. Every signer it builds
/// follows `policy` (`aws_env_credentials`, issue 1472) and takes its credentials from `registry`, so the backends of one client that read
/// the same profile resolve it once, and so does the rebuild of a backend that could not be built.
pub fn https_factory(
    policy: ham_core::config::AwsEnvCredentials,
    registry: crate::sigv4::Registry,
) -> HttpsFactory {
    HttpsFactory { policy, registry }
}

/// The factory [`https_factory`] makes: the policy and the one registry of the client.
#[derive(Debug)]
pub struct HttpsFactory {
    policy: ham_core::config::AwsEnvCredentials,
    registry: crate::sigv4::Registry,
}

impl PlaneFactory<crate::https::HttpsPlane> for HttpsFactory {
    fn build(&self, def: BackendDef) -> BoxBuild<crate::https::HttpsPlane> {
        let (policy, registry) = (self.policy, self.registry.clone());
        Box::pin(async move {
            let endpoint = def.api_endpoint.clone().unwrap_or_default();
            let signer = crate::sigv4::Signer::from_profile_with(
                def.aws_profile.as_deref(),
                def.region.as_deref(),
                policy,
                &registry,
            )
            .await
            .map_err(|e| BuildFailure {
                credentials: matches!(e, TransportError::Credentials(_) | TransportError::Sign(_)),
                text: e.to_string(),
            })?;
            crate::https::HttpsPlane::new(&endpoint, signer).map_err(|e| BuildFailure {
                text: format!("apiEndpoint: {e}"),
                credentials: false,
            })
        })
    }

    fn environment_signs(&self, def: &BackendDef) -> Option<FirstFrom> {
        if !crate::sigv4::environment_wins(def.aws_profile.as_deref(), self.policy) {
            return None;
        }
        // `aws_env_credentials` takes the policy from the variable whenever it is set and not empty (a bad value ended the command), so a
        // `first` with the variable set came from it, and one without it from config.toml.
        let variable =
            std::env::var(ham_core::config::AWS_ENV_CREDENTIALS_VAR).is_ok_and(|v| !v.is_empty());
        Some(if variable {
            FirstFrom::Variable
        } else {
            FirstFrom::File
        })
    }
}
