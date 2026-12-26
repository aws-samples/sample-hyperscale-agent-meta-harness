//! The second slice of provider failover: after the resumes of the first slice on the model the user chose, agentd
//! switches the SAME engine session to the next route, then to the next model, and when every route has failed it waits and begins
//! again at the preferred one, instead of failing the run. This file holds the decisions only ([`Ladder`]): no engine, no clock, no
//! network, so every rule is a plain unit test. The loop that carries them out is [`crate::direct::retry::prompt_with_retry`].
//!
//! * The preferred route keeps the first slice's budget (3 resumes for a transient failure, 1 for a permanent one). A fallback route
//!   gets 1 resume for a transient failure and none for a permanent one: the switch itself was the new try.
//! * The engine's own idle timeout (error -32603 `The operation timed out.`) on the preferred route gets fewer resumes
//!   ([`LadderPolicy::idle_timeout_retries`], default 1, never more than the transient budget): in the run records that hold it, a
//!   third and a fourth try on the same route never answered, while the other profile of the same model did (issues 1130, 1138).
//!   A run with one route keeps the transient budget: it has nowhere to switch to.
//! * A route the provider refuses (model not found, access denied for the route) is left at once and never visited again in the
//!   session. So is a route whose very first submission after a switch ends in a permanent error: the history or the settings do not
//!   suit it.
//! * The next route is the next one in the request's order that this pass has not used. The preferred route is tried once more per pass
//!   (a return trial: one submission, no resumes) when it failed at least the dwell ago; the pass then goes on where it was.
//! * Issue 1512: an answer of the model ([`crate::direct::retry::model_answered`]) gives the route its resumes back ([`Ladder::answered`]).
//!   Issue 1517: only while no other route is usable. Beside a usable one every resume on the route counts, over short work between them, until
//!   the engine moves or a pass begins, so a route that fails soon after each call is left at the number above that its failure has. A try in
//!   which the model worked as long as the longest wait shows a healthy route and sets the count to 0 ([`Ladder::worked_well`]), so single
//!   errors hours apart keep it. On the preferred route the resumes after the idle timeout are a count of their own.
//! * A switch takes effect only between two prompts (the engine applies `session/set_config_option` to the next prompt, not the one in
//!   flight), so every switch and every return happens at a failure.
//! * When every usable route has been used in a pass, [`Next::AllDown`] says how long to wait; the loop then probes the routes and
//!   [`Ladder::begin_pass`] starts the next pass on a healthy one (or on the preferred route when it cannot probe).
//! * A failure the work causes (context window, output limit) stops the ladder: another route is no answer to it.
//! * A response the provider's content filter blocked (`RetryClass::ContentFilter`, issue 1151) gets no resume. Every route of the blocked
//!   model is out for the session (the history holds the blocked turn), and the session moves to the first usable route, in the request's
//!   order, of another model of the same vendor ([`vendor_of`]): Claude Opus 5.5 to Claude Sonnet 5.5. A target that is refused or does not
//!   answer is replaced by the next such route, never by another vendor's. The ladder stops, as it did before, when the request switched
//!   this off ([`LadderPolicy::content_filter_switch`]), on hold, with one route, or when no such route remains. The block outlives the
//!   prompt: the loop keeps the model in [`FailoverRecord::blocked_models`], the session's later prompts carry it
//!   ([`FailoverPlan::blocking`]), and a fresh session starts without it. No later prompt goes to a blocked model: when the engine is
//!   still on one (every move after the block was refused or unanswered, or no model of the vendor was left), the loop first moves the
//!   session by the same rule ([`Ladder::leave_blocked`]) and, when no route takes it, sends nothing and ends the call with the
//!   provider's answer that blocked the model ([`FailoverRecord::block_error`]).
//! * Issue 1198: a content filter at the reasoning effort `xhigh` or `max` ([`EFFORT_STEP_FROM`]) first gets one more try on the SAME
//!   model at [`EFFORT_STEP_TO`] (`high`, the default level), before the move to the vendor's next model above: [`Next::Effort`]. The
//!   bridge between the blocked prompt and the next is the session's own effort option, an option of the category `thought_level`
//!   ([`SessionEffort`]); an engine whose level is fixed at its launch (an engine release without that option) offers none and gets no step. With one route too. Not on hold, not when the request switched it off ([`LadderPolicy::lower_effort`], the
//!   user's `run.content_filter_lower_effort`), not at `high` or lower, and not when the session has no way to change its level: then the
//!   block is answered as issue 1151 says. A step the engine refuses ([`Ladder::effort_refused`]) is answered the same way. After the
//!   step the session is at `high`, so a second block gets the move to the vendor's next model.
//! * A stop the engine chose itself never reaches the ladder's decisions: it switches nothing,
//!   excludes nothing and counts toward nothing ([`Ladder::engine_stopped`] only clears the mark of a fresh route).
//! * The bound on prompts that achieve nothing: [`FRUITLESS_PROMPTS_MAX`] provider-failed prompts in a row
//!   with no completed tool call (any duration: a 6-minute timeout counts like a quick refusal; agentd counts prompts, not the engine's own
//!   requests) put the ladder on hold too.
//! * On hold a failure gets no resume: the route is asked once per healthy probe, so a provider whose probes pass while its prompts fail
//!   is not fed the whole history over and over.
//! * The sanity bound on switching: a switch is fruitless when the first attempt after it fails within [`FRUITLESS_WITHIN`] with no
//!   completed tool call. As many fruitless switches as there are usable routes (at most [`FRUITLESS_MAX`]) put the ladder on hold:
//!   it stops switching, waits and probes the route the user chose, and switches only to a route that answers. A completed tool call
//!   ends the hold. The hold is not a stop: the run waits until its deadline or the user's cancel.
//! * Issue 135: a session on a route of a vendor whose encrypted reasoning is bound to the Region that wrote it
//!   ([`LadderPolicy::region_bound_vendors`], from the rows of `region_bound.json`, [`region_rules`]: openai today) never takes a switch of a pair kind
//!   ([`pair_kinds`]: `global.` on either side, another `region`, to or from Mantle) that its row holds Region-bound
//!   ([`RegionRule::refuses`]). Before the ladder picks a target, every such route is out for the rest of the ladder, and the next switch
//!   record says which and why ([`Ladder::take_region_note`]); when no route is left, the loop says it at the stop
//!   ([`Ladder::take_region_note`] read by `retry::region_stop`). The route a ladder starts on is never screened, so a fresh session may
//!   start on any route. A vendor with no row switches as before.

use crate::acp::AcpError;
use crate::direct::engine_stop::StageFacts;
use crate::direct::retry::{RetryClass, RetryPolicy, route_spent};
use harness_protocol::direct::{
    DirectFailoverNote, DirectModelSpec, DirectSwitch, DirectSwitchKind,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A switch is fruitless when the first attempt after it fails within this long with no completed tool call.
pub const FRUITLESS_WITHIN: Duration = Duration::from_secs(60);
/// The most fruitless switches that put the ladder on hold, however many routes there are.
pub const FRUITLESS_MAX: usize = 9;
/// Provider-failed prompts in a row with no completed tool call that put the ladder on hold (the recovery ladder's run-wide bound).
pub const FRUITLESS_PROMPTS_MAX: u32 = 12;
/// After this many seconds with every route down the run raises its outage notice once and goes on waiting (the recovery ladder's R5).
pub const OUTAGE_NOTICE_AFTER_S: u64 = 1_800;
/// Issue 1198: the reasoning levels at which a content filter first gets one more try on the same model at [`EFFORT_STEP_TO`].
pub const EFFORT_STEP_FROM: [&str; 2] = ["xhigh", "max"];
/// Issue 1198: the level of that try, the default level of the models whose blocks the issue measured.
pub const EFFORT_STEP_TO: &str = "high";
/// Issue 295: resumes on a route the engine already spent (its own chain sent the request 2 or more times, [`crate::direct::retry::route_spent`])
/// while another route is usable: none, the switch is the new try ([`LadderPolicy::spent_retries`], `AGENTD_DIRECT_SPENT_RETRIES`).
pub const DEFAULT_SPENT_RETRIES: u32 = 0;

/// Issue 1198: whether a content filter at `level` gets the one more try at [`EFFORT_STEP_TO`].
pub fn effort_steps_down(level: &str) -> bool {
    EFFORT_STEP_FROM.contains(&level)
}

/// Issue 1198: the session's reasoning level and the session option that changes it between two prompts (an option of the category
/// `thought_level`, set with `session/set_config_option` and this `configId`). `None` in the record: the session offers no such option.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEffort {
    pub level: String,
    pub config_id: String,
}

/// Prefixes of cross-Region inference profile ids (`dispatcher::policy::GEO_PREFIXES`).
const GEO_PREFIXES: [&str; 8] = ["us", "us-gov", "eu", "apac", "jp", "au", "ca", "global"];

/// One route the engine can run on: a model id (an inference profile) in a Region, and the limits the model has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub id: String,
    pub region: String,
    pub context_tokens: u32,
    pub max_output_tokens: u32,
}

impl From<&DirectModelSpec> for Route {
    fn from(m: &DirectModelSpec) -> Self {
        Self {
            id: m.id.clone(),
            region: m.region.clone(),
            context_tokens: m.context_tokens,
            max_output_tokens: m.max_output_tokens,
        }
    }
}

/// Issue 277: one route of the chain of vendors of a run (the invocation's `contentFilterChain`): a route of the next vendor's model that the
/// session moves to when the content filter blocked every model of the vendor it was on, and the ids of the routes the session leaves out
/// once it is on that route's model (their model and this one were not measured as a pair).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainRoute {
    pub route: Route,
    pub leaves_out: Vec<String>,
}

/// The model an id names without its profile type (`us.`, `global.`, ...) or Mantle prefix.
fn base_model(id: &str) -> &str {
    let id = id.strip_prefix("aws-mantle/").unwrap_or(id);
    match id.split_once('.') {
        Some((p, rest)) if GEO_PREFIXES.contains(&p) => rest,
        _ => id,
    }
}

/// The vendor an id names (issue 1151): the provider word of a Bedrock model id after its profile type, `anthropic` in
/// `us.anthropic.claude-opus-5-5` and `openai` in `aws-mantle/openai.gpt-6.2-sol`; the word the catalog's `vendor` holds for every shipped
/// row. `None` for an id without such a word: that route is never the target of a switch after a content filter.
pub fn vendor_of(id: &str) -> Option<&str> {
    let (vendor, model) = base_model(id).split_once('.')?;
    let word = !vendor.is_empty()
        && vendor
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    (word && !model.is_empty()).then_some(vendor)
}

/// Issue 135: what a record says of one kind of switch for one vendor: whether the conversation's encrypted reasoning survives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The switch breaks the conversation, or no record says it does not: the session never takes it mid-session.
    Bound,
    /// A record shows the conversation survives the switch.
    Safe,
}

/// A switch can be of several kinds at once ([`pair_kinds`]); its `control` kind (the same profile asked again) is
/// [`RegionRule::control`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairKind {
    /// The probe's `cross-profile`: one side is a `global.` profile, which may serve from any Region.
    CrossProfile,
    /// The probe's `cross-region`: the routes name different Regions.
    CrossRegion,
    /// The probe's `mantle-to-runtime`: from a Mantle route (`aws-mantle/...`) to a Bedrock runtime route.
    MantleToRuntime,
    /// The probe's `runtime-to-mantle`: from a Bedrock runtime route to a Mantle route.
    RuntimeToMantle,
}

impl PairKind {
    pub const ALL: [PairKind; 4] = [
        PairKind::CrossProfile,
        PairKind::CrossRegion,
        PairKind::MantleToRuntime,
        PairKind::RuntimeToMantle,
    ];
}

/// Issue 135: one row of the Region-bound list ([`region_rules`], from `region_bound.json`): the verdict of each pair kind for one vendor ([`vendor_of`]), and where it comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionRule {
    pub vendor: &'static str,
    /// The probe's `control`: whether a geo profile such as `us.` is one Region. `Safe` is the assumption that it is (a switch between
    /// two `us.` profiles in one Region stays in it); `Bound` is the probe's `control-refused-region` (the profile moved Region on its
    /// own), and then every switch between two geo profiles counts as crossing.
    pub control: Verdict,
    pub cross_profile: Verdict,
    pub cross_region: Verdict,
    pub mantle_to_runtime: Verdict,
    pub runtime_to_mantle: Verdict,
    /// The record the row stands on.
    pub source: &'static str,
}

impl RegionRule {
    /// A vendor with no record: every switch kind is Region-bound, and a `us.` profile is taken as one Region.
    pub const fn unmeasured(vendor: &'static str) -> Self {
        Self {
            vendor,
            control: Verdict::Safe,
            cross_profile: Verdict::Bound,
            cross_region: Verdict::Bound,
            mantle_to_runtime: Verdict::Bound,
            runtime_to_mantle: Verdict::Bound,
            source: "no record",
        }
    }

    pub fn verdict(&self, kind: PairKind) -> Verdict {
        match kind {
            PairKind::CrossProfile => self.cross_profile,
            PairKind::CrossRegion => self.cross_region,
            PairKind::MantleToRuntime => self.mantle_to_runtime,
            PairKind::RuntimeToMantle => self.runtime_to_mantle,
        }
    }

    /// True when a row binds the vendor to its Region in some way: some kind is `Bound`, or a geo profile is not one Region.
    pub fn binds(&self) -> bool {
        self.control == Verdict::Bound
            || PairKind::ALL
                .iter()
                .any(|k| self.verdict(*k) == Verdict::Bound)
    }

    /// Whether this row keeps a session on `from` off `to`: a kind of the switch is `Bound`, or (with `control` `Bound`) both are geo
    /// profiles and the ids differ.
    pub fn refuses(&self, from: &Route, to: &Route) -> bool {
        if from.id == to.id && from.region == to.region {
            return false;
        }
        if self.control == Verdict::Bound && is_geo(&from.id) && is_geo(&to.id) {
            return true;
        }
        pair_kinds(from, to)
            .into_iter()
            .any(|k| self.verdict(k) == Verdict::Bound)
    }
}

/// Issue 135: the Region-bound list, the one data file `crates/agentd/src/direct/region_bound.json`, compiled in. A later measurement
/// edits that file only; the ladder's code does not change ([`region_rules`] parses it once).
///
/// The file lists the vendors whose encrypted reasoning a provider may bind to the Region that wrote it, so that a conversation moved to a
/// route that serves from another Region breaks. Each row names the pair kinds a record shows as safe (`safe`: `cross-profile`,
/// `cross-region`, `mantle-to-runtime`, `runtime-to-mantle`); every kind it does not name is Region-bound. Two assumptions stand until a
/// record says more: a `us.` profile is taken as one Region (`controlRefusedRegion` false), and a `global.` profile on either side crosses
/// Regions ([`PairKind::CrossProfile`]). The file's `comment` says the same.
///
/// openai is listed on an earlier measurement outside this product, in which a mid-conversation switch of a GPT model's route between
/// Regions failed with the provider's error "Encrypted content cannot be used in a different region from the one that created it."; it
/// was not measured again for this product, so no kind of its row is safe. A vendor with no row switches as it always did.
pub const REGION_BOUND_JSON: &str = include_str!("region_bound.json");

/// The words of a pair kind in `region_bound.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
enum KindWord {
    CrossProfile,
    CrossRegion,
    MantleToRuntime,
    RuntimeToMantle,
}

impl From<KindWord> for PairKind {
    fn from(w: KindWord) -> Self {
        match w {
            KindWord::CrossProfile => PairKind::CrossProfile,
            KindWord::CrossRegion => PairKind::CrossRegion,
            KindWord::MantleToRuntime => PairKind::MantleToRuntime,
            KindWord::RuntimeToMantle => PairKind::RuntimeToMantle,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RegionBoundRow {
    vendor: String,
    #[serde(default)]
    safe: Vec<KindWord>,
    #[serde(default)]
    control_refused_region: bool,
    #[serde(default)]
    source: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RegionBoundFile {
    /// Required, so the file always says what fills it; agentd does not read it further.
    #[serde(rename = "comment")]
    _comment: String,
    vendors: Vec<RegionBoundRow>,
}

/// Issue 135: the rows of a Region-bound file in the shape of `region_bound.json`; an error names what is wrong (an unknown member or
/// pair kind, a missing `comment`, a blank or repeated vendor). The words of each row are kept for the life of the process, so that a row
/// is a plain `Copy` value: the shipped file is parsed once ([`region_rules`]).
pub fn parse_region_bound(text: &str) -> Result<Vec<RegionRule>, String> {
    let file: RegionBoundFile =
        serde_json::from_str(text).map_err(|e| format!("region_bound.json: {e}"))?;
    let mut rules: Vec<RegionRule> = Vec::with_capacity(file.vendors.len());
    for row in file.vendors {
        if row.vendor.trim().is_empty() || rules.iter().any(|r| r.vendor == row.vendor) {
            return Err(format!(
                "region_bound.json: a blank or repeated vendor {:?}",
                row.vendor
            ));
        }
        let mut rule = RegionRule::unmeasured(Box::leak(row.vendor.into_boxed_str()));
        for kind in row.safe {
            match PairKind::from(kind) {
                PairKind::CrossProfile => rule.cross_profile = Verdict::Safe,
                PairKind::CrossRegion => rule.cross_region = Verdict::Safe,
                PairKind::MantleToRuntime => rule.mantle_to_runtime = Verdict::Safe,
                PairKind::RuntimeToMantle => rule.runtime_to_mantle = Verdict::Safe,
            }
        }
        if row.control_refused_region {
            rule.control = Verdict::Bound;
        }
        if let Some(source) = row.source {
            rule.source = Box::leak(source.into_boxed_str());
        }
        rules.push(rule);
    }
    Ok(rules)
}

/// Issue 135: the rows of [`REGION_BOUND_JSON`], parsed on first use. The file is compiled in and the test
/// `d135fix_the_region_bound_file_is_what_the_ladder_reads_and_names_the_probe` parses it, so a file that does not parse
/// never ships.
pub fn region_rules() -> &'static [RegionRule] {
    static RULES: std::sync::OnceLock<Vec<RegionRule>> = std::sync::OnceLock::new();
    RULES.get_or_init(|| {
        parse_region_bound(REGION_BOUND_JSON).expect("the compiled-in region_bound.json parses")
    })
}

/// Issue 135: the vendors of `rules` that a row binds to their Region ([`RegionRule::binds`]).
pub fn region_bound_vendors_of(rules: &[RegionRule]) -> Vec<String> {
    rules
        .iter()
        .filter(|r| r.binds())
        .map(|r| r.vendor.to_string())
        .collect()
}

/// Issue 135: the vendors `region_bound.json` binds to their Region: what a run's ladder screens for when no test sets other words.
pub fn region_bound_vendors() -> Vec<String> {
    region_bound_vendors_of(region_rules())
}

/// Strips the Mantle prefix of an id.
fn runtime_id(id: &str) -> &str {
    id.strip_prefix("aws-mantle/").unwrap_or(id)
}

fn is_mantle(id: &str) -> bool {
    id.starts_with("aws-mantle/")
}

/// Whether an id is a `global.` inference profile, which may serve from any Region.
fn is_global(id: &str) -> bool {
    runtime_id(id).starts_with("global.")
}

/// Whether an id is a geo inference profile (`us.`, `eu.`, ...), not `global.`.
fn is_geo(id: &str) -> bool {
    runtime_id(id)
        .split_once('.')
        .is_some_and(|(p, _)| p != "global" && GEO_PREFIXES.contains(&p))
}

/// Issue 135: the pair kinds a switch from `from` to `to` is of: [`PairKind::CrossProfile`] when either side is a `global.` profile and
/// the ids differ, [`PairKind::CrossRegion`] when the routes name different Regions, and the Mantle kinds when one side is a Mantle route
/// and the other is not. A switch between two `us.` profiles in one Region is of no kind: a `us.` profile is taken as one Region (see
/// [`REGION_BOUND_JSON`]).
pub fn pair_kinds(from: &Route, to: &Route) -> Vec<PairKind> {
    let mut kinds = Vec::new();
    if from.id != to.id && (is_global(&from.id) || is_global(&to.id)) {
        kinds.push(PairKind::CrossProfile);
    }
    if from.region != to.region {
        kinds.push(PairKind::CrossRegion);
    }
    match (is_mantle(&from.id), is_mantle(&to.id)) {
        (true, false) => kinds.push(PairKind::MantleToRuntime),
        (false, true) => kinds.push(PairKind::RuntimeToMantle),
        _ => {}
    }
    kinds
}

/// Issue 135: whether a switch from `from` to `to` may move the conversation to another Region: the routes name other Regions, or either
/// is a `global.` profile ([`PairKind::CrossProfile`], [`PairKind::CrossRegion`]). A `us.` profile is taken as one Region.
pub fn crosses_region(from: &Route, to: &Route) -> bool {
    pair_kinds(from, to)
        .iter()
        .any(|k| matches!(k, PairKind::CrossProfile | PairKind::CrossRegion))
}

pub fn off_list_note(from: &str, model: &str, allowed: &[String]) -> String {
    format!(
        "The content filter blocked the response and no model of {from} was left; the other vendor's model {model} is not on this run's approved model list ({}), so the run did not move to it.",
        allowed.join(", ")
    )
}

/// Issue 135: the detail of a switch record with the reason routes were left out: the failure first, then `; ` and the note, the failure cut
/// so that the whole holds at most [`harness_protocol::direct::MAX_DIRECT_DETAIL_CHARS`] characters.
pub fn detail_with_note(detail: &str, note: &str) -> String {
    let max = harness_protocol::direct::MAX_DIRECT_DETAIL_CHARS;
    let note: String = note.chars().take(max).collect();
    if detail.is_empty() {
        return note;
    }
    let room = max.saturating_sub(note.chars().count() + 2);
    let head: String = detail.chars().take(room).collect();
    if head.is_empty() {
        return note;
    }
    format!("{head}; {note}")
}

/// True when both ids are the same model (only the profile type differs).
pub fn same_model(a: &str, b: &str) -> bool {
    base_model(a) == base_model(b)
}

/// The smallest output limit and the smallest window of the routes: what the engine's provider settings carry for the whole run, so no
/// switch sends a limit a route does not allow. The provider settings are one pair for the run; the engine does not change them on a
/// switch (measured 2026-10-15).
pub fn effective_limits(routes: &[Route]) -> (u32, u32) {
    let out = routes
        .iter()
        .map(|r| r.max_output_tokens)
        .min()
        .unwrap_or(0);
    let ctx = routes.iter().map(|r| r.context_tokens).min().unwrap_or(0);
    (out, ctx)
}

/// The numbers of the ladder. The waits follow the signed route ladder of the old line (its `v3.json`: wait base 30 s, factor 1.5, cap
/// 300 s; `returnMinDwellS` 120). That file is not in this repository: these numbers are its record, and one changes only with a
/// measurement behind it.
#[derive(Clone, Debug)]
pub struct LadderPolicy {
    /// Resumes and waits on the preferred route: the first slice's policy.
    pub preferred: RetryPolicy,
    /// Resumes on a fallback route after a transient failure.
    pub fallback_transient_retries: u32,
    /// Resumes on a fallback route after a permanent failure.
    pub fallback_permanent_retries: u32,
    /// How long after the preferred route failed it may be tried again.
    pub return_dwell: Duration,
    pub wait_base: Duration,
    pub wait_factor: f64,
    pub wait_cap: Duration,
    /// Resumes on the preferred route after the engine's own idle timeout, at most the transient budget of `preferred`
    /// ([`harness_protocol::direct::DEFAULT_IDLE_TIMEOUT_RETRIES`]). A run with one route does not use it.
    pub idle_timeout_retries: u32,
    /// Issue 295: the most resumes, counted over every resume on the route, a route gets after a transient failure whose engine spent the
    /// route itself ([`crate::direct::retry::route_spent`]) while another route is neither excluded nor closed nor left out by the Region
    /// rule; the route's own budget bounds it ([`DEFAULT_SPENT_RETRIES`], 0). A run with one route does not use it.
    pub spent_retries: u32,
    /// Issue 1151: a response the provider's content filter blocked moves the session to another model of the same vendor. `false` (the
    /// request's `contentFilterSwitch: false`, the user's `run.content_filter_switch`) stops the ladder on it, as before.
    pub content_filter_switch: bool,
    /// Issue 277: when no model of the blocked vendor is left, the session moves to the next vendor's model of the chain. `false` (the request's
    /// `contentFilterOtherVendor: false`, the user's `run.content_filter_other_vendor`) keeps today's stop there.
    pub other_vendor: bool,
    /// The step to another vendor never opens a model the list leaves out ([`Ladder::take_off_list_note`]).
    pub allowed_models: Vec<String>,
    /// Issue 1198: a content filter at `xhigh` or `max` first gets one more try on the same model at `high`. `false` (the request's
    /// `contentFilterLowerEffort: false`, the user's `run.content_filter_lower_effort`) answers it as issue 1151 says at once.
    pub lower_effort: bool,
    /// Issue 135: the vendors whose session never takes a switch of a kind their row of `region_rules` holds `Bound`
    /// ([`region_bound_vendors`]: the vendors `region_bound.json` binds).
    pub region_bound_vendors: Vec<String>,
    /// Issue 135: the verdict per vendor and pair kind ([`region_rules`], from `region_bound.json`). A vendor of `region_bound_vendors` without a row here has
    /// every kind `Bound` ([`RegionRule::unmeasured`]).
    pub region_rules: Vec<RegionRule>,
}

impl LadderPolicy {
    pub fn new(preferred: RetryPolicy) -> Self {
        let lower_effort = preferred.lower_effort();
        Self {
            preferred,
            fallback_transient_retries: 1,
            fallback_permanent_retries: 0,
            return_dwell: Duration::from_secs(120),
            wait_base: Duration::from_secs(30),
            wait_factor: 1.5,
            wait_cap: Duration::from_secs(300),
            idle_timeout_retries: harness_protocol::direct::DEFAULT_IDLE_TIMEOUT_RETRIES,
            spent_retries: DEFAULT_SPENT_RETRIES,
            content_filter_switch: true,
            other_vendor: true,
            allowed_models: Vec::new(),
            lower_effort,
            region_bound_vendors: region_bound_vendors(),
            region_rules: region_rules().to_vec(),
        }
    }
}

/// Whether `err` is the engine's own idle timeout: error -32603 with the text [`crate::engine::faults::is_idle_timeout`] reads.
pub fn is_idle_timeout(err: &AcpError) -> bool {
    matches!(err, AcpError::Rpc { code: -32603, message, .. } if crate::engine::faults::is_idle_timeout(message))
}

/// Why the ladder gives up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopWhy {
    /// Another route is no answer to this failure (the work or the context causes it).
    Never,
    /// A run with one route has spent its resumes.
    Exhausted,
    /// Every route was refused or excluded.
    NoRouteRemains,
}

/// What to do after a failed submission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// Send the resume sentence on the same route after `wait`.
    Retry {
        wait: Duration,
    },
    /// Switch the engine to route `to`, then send the resume sentence. The loop confirms with [`Ladder::switched`] or reports
    /// [`Ladder::refused`].
    Switch {
        to: usize,
        kind: DirectSwitchKind,
    },
    /// Every usable route has been used in this pass: wait `wait`, probe, then [`Ladder::begin_pass`]. `pass` counts the waits so far.
    AllDown {
        wait: Duration,
        pass: u32,
    },
    /// Issue 1198: set the session's reasoning level to `level` on the same model, then send the resume sentence. The loop confirms
    /// with [`Ladder::effort_lowered`] or reports [`Ladder::effort_refused`].
    Effort {
        level: &'static str,
    },
    Stop(StopWhy),
}

#[derive(Debug)]
struct Slot {
    route: Route,
    /// Refused or unsuitable: never visited again in this session.
    excluded: bool,
    /// Used in the current pass.
    visited: bool,
    last_failed: Option<Instant>,
    /// Issue 277: a route of the chain that no failover route stands for: it is out of every walk until the step to another vendor opens its
    /// model (and out for good once the provider refused it or the model was blocked).
    closed: bool,
    /// Issue 277: the place of this route in the chain of vendors; `None` for a route that is no chain member.
    chain_pos: Option<usize>,
    /// Issue 277: the ids of the routes the session leaves out once it is on this one ([`ChainRoute::leaves_out`]).
    leaves_out: Vec<String>,
}

#[derive(Debug)]
pub struct Ladder {
    slots: Vec<Slot>,
    policy: LadderPolicy,
    /// The route the engine is on.
    cur: usize,
    /// Resumes sent on `cur` since the engine moved to it.
    retries_used: u32,
    /// Issue 1517: the resumes sent on `cur` since the engine moved to it, a pass began or the model last worked well there
    /// ([`Ladder::worked_well`]), without those of `idle_used`. Shorter work does not give them back ([`Ladder::answered`]), and they decide
    /// while another route is usable ([`Ladder::used`]).
    route_used: u32,
    /// Issue 1517: the same count of the resumes that followed the engine's idle timeout on the preferred route, whose number is its own
    /// ([`LadderPolicy::idle_timeout_retries`]).
    idle_used: u32,
    /// The latest failure was such an idle timeout, so `idle_used` is the count that decides.
    last_idle: bool,
    /// No submission has failed on `cur` since the engine moved to it.
    fresh: bool,
    /// `cur` is the preferred route again after a fallback: one submission, no resumes.
    return_trial: bool,
    /// Issue 1493: `cur` became the preferred route while the ladder used it as a fallback: it keeps the resumes of a fallback until the
    /// engine moves or a pass begins.
    as_fallback: bool,
    /// The preferred route has had its return trial in this pass.
    pref_reentered: bool,
    /// Resumes the latest failure's class allowed on the route (for the "try 2 of 4" words).
    last_allowed: u32,
    /// Issue 295: the latest [`Ladder::failed`] gave the route fewer resumes because the engine had spent it ([`Ladder::spent_lowered`]).
    spent_lowered: bool,
    /// Waits with every route down so far.
    passes: u32,
    /// Index into the wait schedule of the next [`Ladder::next_wait`].
    wait_k: u32,
    last_class: &'static str,
    /// Fruitless switches since a tool call last completed.
    fruitless: u32,
    /// Provider-failed prompts since a tool call last completed.
    fruitless_prompts: u32,
    /// The attempt that ends next is the first since the engine moved to its route.
    awaiting_first: bool,
    /// Switching is on hold: the fruitless bound was reached.
    hold: bool,
    /// Issue 1151: a content filter is being answered: the vendor whose next model the switch looks for, until the engine is on it.
    filter_vendor: Option<String>,
    /// The routes of that search that did not answer their small test request.
    filter_skip: Vec<usize>,
    /// Issue 1151: the models the content filter blocked in this engine session, one route id of each ([`Ladder::blocked`]).
    blocked: Vec<String>,
    /// Issue 1198: the session's reasoning level when it can be changed ([`Ladder::set_effort`]); `None`: no step at a content filter.
    effort: Option<String>,
    /// Issue 135: why routes were left out for a Region-bound vendor, until the next switch record takes it ([`Ladder::take_region_note`]).
    region_note: Option<String>,
    /// Issue 277: how many slots are failover routes (the first ones); the slots after them are chain routes no failover route stands for.
    base_len: usize,
    /// Issue 277: the model the step to another vendor moved to, until the engine is on it: its other routes are the first targets if the
    /// first is refused or does not answer.
    filter_prefer: Option<String>,
    /// Issue 277: the words of the step to another vendor, until the next switch record takes them ([`Ladder::take_chain_note`]).
    chain_note: Option<String>,
    /// Issue 277: the vendors the step to another vendor already went to in this ladder.
    chain_vendors_tried: Vec<String>,
    off_list_note: Option<String>,
}

fn class_word(c: RetryClass) -> &'static str {
    match c {
        RetryClass::EngineStop => "engine_stop",
        RetryClass::HistoryUnusable => "history_unusable",
        RetryClass::Transient | RetryClass::Never => "transient",
        RetryClass::ContentFilter => "content_filter",
        RetryClass::Permanent => "permanent",
        RetryClass::Unavailable => "unavailable",
    }
}

impl Ladder {
    /// A ladder that starts on route `current`: where the engine really is when a stage begins after earlier switches.
    /// The route counts as used in the pass, it is not "fresh" (the engine has been there), and `routes[0]`, the
    /// user's choice, is an ordinary candidate that has not failed in this ladder. `0` and an index out of range mean [`Ladder::new`].
    pub fn new_at(routes: Vec<Route>, policy: LadderPolicy, current: usize) -> Self {
        let mut l = Self::new(routes, policy);
        if current != 0 && current < l.slots.len() {
            l.slots[0].visited = false;
            l.slots[current].visited = true;
            l.cur = current;
        }
        l
    }

    /// Issue 277: the ladder with the chain of vendors. The slots after the first `base_len` are the chain routes no failover route stands for
    /// ([`FailoverPlan::ladder`] appends them): they are closed. Every slot of a chain route, appended or not, learns its place in the chain and
    /// the routes it leaves out. A ladder that starts on one of them has its model open and the routes of that model's pair left out.
    pub fn with_chain(mut self, base_len: usize, chain: &[ChainRoute]) -> Self {
        self.base_len = base_len.min(self.slots.len());
        for (pos, c) in chain.iter().enumerate() {
            if let Some(s) = self.slots.iter_mut().find(|s| s.route.id == c.route.id) {
                s.chain_pos = Some(pos);
                s.leaves_out = c.leaves_out.clone();
            }
        }
        for i in self.base_len..self.slots.len() {
            self.slots[i].closed = true;
            self.slots[i].excluded = true;
        }
        let cur = self.cur;
        if self.slots[cur].closed {
            self.open_model(cur);
        }
        self.leave_out_after(cur);
        self
    }

    /// Issue 277: every closed slot of the model slot `i` is a route of, is open.
    fn open_model(&mut self, i: usize) {
        let id = self.slots[i].route.id.clone();
        for s in &mut self.slots {
            if s.closed && same_model(&s.route.id, &id) {
                s.closed = false;
                s.excluded = false;
            }
        }
    }

    /// Issue 277: the routes the slot `i` leaves out are out for the rest of the session: the engine is on its model, and their model and
    /// this one were not measured as a pair.
    fn leave_out_after(&mut self, i: usize) {
        let ids = self.slots[i].leaves_out.clone();
        if ids.is_empty() {
            return;
        }
        for s in &mut self.slots {
            if ids.contains(&s.route.id) {
                s.excluded = true;
            }
        }
    }

    /// `routes[0]` is the route the user chose and the engine starts on.
    pub fn new(routes: Vec<Route>, policy: LadderPolicy) -> Self {
        let mut slots: Vec<Slot> = routes
            .into_iter()
            .map(|route| Slot {
                route,
                excluded: false,
                visited: false,
                last_failed: None,
                closed: false,
                chain_pos: None,
                leaves_out: Vec::new(),
            })
            .collect();
        let base_len = slots.len();
        if let Some(first) = slots.first_mut() {
            first.visited = true;
        }
        Self {
            slots,
            policy,
            cur: 0,
            retries_used: 0,
            route_used: 0,
            idle_used: 0,
            last_idle: false,
            fresh: false,
            return_trial: false,
            as_fallback: false,
            pref_reentered: false,
            last_allowed: 0,
            spent_lowered: false,
            passes: 0,
            wait_k: 0,
            last_class: "transient",
            fruitless: 0,
            fruitless_prompts: 0,
            awaiting_first: false,
            hold: false,
            filter_vendor: None,
            filter_skip: Vec::new(),
            blocked: Vec::new(),
            effort: None,
            region_note: None,
            base_len,
            filter_prefer: None,
            chain_note: None,
            chain_vendors_tried: Vec::new(),
            off_list_note: None,
        }
    }

    /// Issue 1493: this ladder, made for the prompt that goes on with the chain of `before` ([`HandedOver`]): `before` with everything it
    /// counted, on the route the engine is on now. A message can ask for a model, which makes that route the preferred one, so the routes
    /// take this ladder's order. The route in use keeps the resumes it had left; another one gets its own, or one try and no resume when
    /// the pass has used it already. The person chose that move, so it counts as no switch of the ladder.
    pub fn going_on(self, mut before: Self) -> Self {
        let was = before.route(before.cur).id.clone();
        let first = before.cur == 0;
        let place = |s: &Slot| self.slots.iter().position(|o| o.route.id == s.route.id);
        before.slots.sort_by_key(|s| place(s).unwrap_or(usize::MAX));
        let cur = self.cur;
        before.cur = cur;
        if before.route(cur).id == was {
            before.as_fallback |= !first && cur == 0;
            return before;
        }
        before.retries_used = 0;
        before.worked_well();
        before.fresh = false;
        before.awaiting_first = false;
        before.as_fallback = false;
        before.return_trial = before.slots[cur].visited;
        before.slots[cur].visited = true;
        if before.slots[cur].closed {
            before.open_model(cur);
        }
        before.leave_out_after(cur);
        before
    }

    /// Issue 1512: `n` resumes on the current route were spent by the chain of an earlier session that this ladder goes on with.
    pub fn count_resumes(&mut self, n: u32) {
        self.retries_used = self.retries_used.saturating_add(n);
        self.route_used = self.route_used.saturating_add(n);
    }

    /// Issue 1517: the counts of the current route as the chain of an earlier session left them: `idle` resumes after the engine's idle timeout and
    /// `other` ones, those before its last answer too.
    pub fn count_route_resumes(&mut self, other: u32, idle: u32) {
        self.route_used = other;
        self.idle_used = idle;
    }

    /// Issue 1517: the resumes that count against the number of the latest failure: those since the model last answered, and while another
    /// route is usable no fewer than the route's count for that kind of failure.
    fn used(&self) -> u32 {
        let on_route = if !self.has_other_route() {
            0
        } else if self.last_idle {
            self.idle_used
        } else {
            self.route_used
        };
        self.retries_used.max(on_route)
    }

    /// Issue 1517: the counts of the route start at 0. The loop asks for it after a try that failed although the model had
    /// answered in it and that ran at least [`LadderPolicy::wait_cap`], unless the engine's idle limit ended it: the route works, and that
    /// failure is the first of a new count. A move and a new pass do the same.
    pub fn worked_well(&mut self) {
        self.route_used = 0;
        self.idle_used = 0;
    }

    /// Issue 1512: the model answered on the current route ([`crate::direct::retry::model_answered`]), so the outage is over: the route has all
    /// its resumes again, whoever spent them (an earlier session too), the wait schedule starts over, and the preferred route may have a return
    /// trial again after its dwell. A route the pass used stays used until the next pass, a route that is out stays out, and the bounds on
    /// fruitless prompts and switches keep their own rule ([`Ladder::attempt_ended`]). Issue 1517: the counts of the route stay, and they
    /// decide while another route is usable: a route that works for a short time and then fails each time is left for the next one, after an
    /// idle timeout (issue 1139) as after any other failure. Long work ends them too ([`Ladder::worked_well`]).
    pub fn answered(&mut self) {
        self.retries_used = 0;
        self.wait_k = 0;
        self.fresh = false;
        self.return_trial = false;
        self.as_fallback = false;
        self.pref_reentered = false;
    }

    /// Issue 135: the words of the routes this ladder left out for a Region-bound vendor since the last call, for the detail of the next
    /// switch record ([`detail_with_note`]); `None` when it left none out.
    pub fn take_region_note(&mut self) -> Option<String> {
        self.region_note.take()
    }

    /// Issue 135: the note [`Ladder::take_region_note`] would give, left in place: the detail of a wait with every usable route down names
    /// the routes the Region rule left out, and the next switch record or the stop still takes the note.
    pub fn region_note(&self) -> Option<&str> {
        self.region_note.as_deref()
    }

    /// Issue 135: the route the session is on, its vendor and that vendor's row, when the vendor is one of
    /// [`LadderPolicy::region_bound_vendors`] (a vendor of the list without a row has [`RegionRule::unmeasured`]); `None` for any other vendor.
    fn region_rule_here(&self) -> Option<(Route, String, RegionRule)> {
        let here = self.slots[self.cur].route.clone();
        let vendor = vendor_of(&here.id)
            .filter(|v| {
                self.policy
                    .region_bound_vendors
                    .iter()
                    .any(|b| b.as_str() == *v)
            })?
            .to_string();
        let rule = self
            .policy
            .region_rules
            .iter()
            .find(|r| r.vendor == vendor)
            .copied()
            .unwrap_or(RegionRule::unmeasured(""));
        Some((here, vendor, rule))
    }

    /// Issue 135: when the session is on a route of a vendor of [`LadderPolicy::region_bound_vendors`], every usable route its row of
    /// [`LadderPolicy::region_rules`] refuses ([`RegionRule::refuses`]) is out for the rest of this ladder, and the note says which.
    /// Nothing for any other vendor.
    fn screen_regions(&mut self) {
        let Some((here, vendor, rule)) = self.region_rule_here() else {
            return;
        };
        let mut left: Vec<String> = Vec::new();
        for s in &mut self.slots {
            if !s.excluded && rule.refuses(&here, &s.route) {
                s.excluded = true;
                left.push(s.route.id.clone());
            }
        }
        if left.is_empty() {
            return;
        }
        let words = format!(
            "left out for this session: {}, which may serve from another Region than {} ({}); the encrypted reasoning of {vendor} is bound to the Region that wrote it",
            left.join(", "),
            here.id,
            here.region
        );
        self.region_note = Some(match self.region_note.take() {
            Some(before) => format!("{before}; {words}"),
            None => words,
        });
    }

    pub fn current(&self) -> usize {
        self.cur
    }

    pub fn route(&self, i: usize) -> &Route {
        &self.slots[i].route
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn excluded(&self, i: usize) -> bool {
        self.slots.get(i).is_none_or(|s| s.excluded)
    }

    /// Issue 1151: the models the content filter blocked in this engine session, one route id of each: the ones the plan carried in
    /// ([`FailoverPlan::blocking`]) and the ones this ladder left. The loop keeps them in [`FailoverRecord::blocked_models`].
    pub fn blocked(&self) -> &[String] {
        &self.blocked
    }

    /// Issue 1151: the models of `ids` are out from the start: every route of each is excluded.
    fn carry_blocked(&mut self, ids: &[String]) {
        for id in ids {
            for s in &mut self.slots {
                if same_model(&s.route.id, id) {
                    s.excluded = true;
                }
            }
            if !self.blocked.iter().any(|b| same_model(b, id)) {
                self.blocked.push(id.clone());
            }
        }
    }

    /// Waits with every route down so far.
    pub fn pass(&self) -> u32 {
        self.passes
    }

    /// The resumes of the current route that count so far ([`Ladder::used`]) and the most its latest failure's class allows: after a
    /// [`Next::Retry`], the numbers of "try 2 of 4".
    pub fn retry_progress(&self) -> (u32, u32) {
        (self.used(), self.last_allowed)
    }

    /// The class of the latest failure: `transient`, `permanent` or `unavailable`.
    pub fn last_class(&self) -> &'static str {
        self.last_class
    }

    /// Routes that can still be used: not excluded.
    pub fn usable(&self) -> Vec<usize> {
        (0..self.slots.len())
            .filter(|i| !self.slots[*i].excluded)
            .collect()
    }

    /// Issue 295: the latest [`Ladder::failed`] gave the route fewer resumes than its budget because the engine had spent the route itself
    /// ([`LadderPolicy::spent_retries`]); every call of `failed` sets it afresh.
    pub fn spent_lowered(&self) -> bool {
        self.spent_lowered
    }

    fn has_other_route(&self) -> bool {
        let region = self.region_rule_here();
        self.slots.iter().enumerate().any(|(i, s)| {
            i != self.cur
                && !s.excluded
                && !s.closed
                && !region
                    .as_ref()
                    .is_some_and(|(here, _, rule)| rule.refuses(here, &s.route))
        })
    }

    /// The seconds to wait before the next probe round: 30 s, then half again as much each time, at most 300 s. The schedule itself is
    /// deterministic; the spread of the wait is applied once, where it is waited. The value is capped before it becomes a
    /// [`Duration`], so a schedule whose growth overflows (a long outage) stays at the cap; a cap too large for a `Duration` made from an
    /// `f64` (`AGENTD_DIRECT_FAILOVER_WAIT_CAP_S` near u64::MAX) is the cap itself, never a panic.
    pub fn next_wait(&mut self) -> Duration {
        let k = i32::try_from(self.wait_k).unwrap_or(i32::MAX);
        self.wait_k = self.wait_k.saturating_add(1);
        let wait_cap = self.policy.wait_cap;
        let cap = wait_cap.as_secs_f64();
        let secs = self.policy.wait_base.as_secs_f64() * self.policy.wait_factor.powi(k);
        if secs.is_finite() && secs >= 0.0 {
            Duration::try_from_secs_f64(secs.min(cap)).map_or(wait_cap, |d| d.min(wait_cap))
        } else {
            wait_cap
        }
    }

    /// A submission ran for `d` before it failed. A route that worked for as long as the longest wait is healthy again: the next outage
    /// starts the wait schedule over.
    pub fn healthy_for(&mut self, d: Duration) {
        if d >= self.policy.wait_cap {
            self.wait_k = 0;
        }
    }

    /// Fruitless switches since a tool call last completed.
    pub fn fruitless(&self) -> u32 {
        self.fruitless
    }

    /// Provider-failed prompts since a tool call last completed.
    pub fn fruitless_prompts(&self) -> u32 {
        self.fruitless_prompts
    }

    /// Switching is on hold (see the module notes): the ladder waits and probes instead of switching.
    pub fn holding(&self) -> bool {
        self.hold
    }

    /// Puts switching on hold at once: the run has made as many switches as the summary can list.
    pub fn force_hold(&mut self) {
        self.hold = true;
    }

    /// The routes a probe round asks: on hold only the route the user chose (when it is usable), else every usable route.
    pub fn probe_targets(&self) -> Vec<usize> {
        if self.hold && self.slots.first().is_some_and(|s| !s.excluded) {
            vec![0]
        } else {
            self.usable()
        }
    }

    /// The engine ended the prompt itself (`RetryClass::EngineStop`). The route answered, so it is not "fresh" any more (a later
    /// refusal is not the first submission's), and the stop is not a switch's first attempt: nothing else moves.
    pub fn engine_stopped(&mut self) {
        self.fresh = false;
        self.awaiting_first = false;
    }

    /// A submission ended in a provider failure after `ran`, having completed `completed_calls` tool calls. A completed call ends the
    /// counts and the hold; with none, the prompt counts toward [`FRUITLESS_PROMPTS_MAX`], and the first attempt after a switch that fails
    /// within [`FRUITLESS_WITHIN`] counts one fruitless switch.
    pub fn attempt_ended(&mut self, completed_calls: u64, ran: Duration) {
        let first = std::mem::take(&mut self.awaiting_first);
        if completed_calls > 0 {
            self.fruitless = 0;
            self.fruitless_prompts = 0;
            self.hold = false;
            return;
        }
        self.fruitless_prompts = self.fruitless_prompts.saturating_add(1);
        if self.fruitless_prompts >= FRUITLESS_PROMPTS_MAX {
            self.hold = true;
        }
        if first && ran <= FRUITLESS_WITHIN {
            self.fruitless = self.fruitless.saturating_add(1);
            let limit = self.usable().len().clamp(1, FRUITLESS_MAX);
            if usize::try_from(self.fruitless).unwrap_or(usize::MAX) >= limit {
                self.hold = true;
            }
        }
    }

    /// A submission on the current route ended in a failure of `class`.
    pub fn failed(&mut self, class: RetryClass, err: &AcpError, now: Instant) -> Next {
        self.last_class = class_word(class);
        self.spent_lowered = false;
        if class == RetryClass::ContentFilter {
            if let Some(level) = self.effort_step(now) {
                return Next::Effort { level };
            }
            return self.after_content_filter(now);
        }
        // An engine stop and an unusable history are no failure of the route: nothing to retry here, nothing to switch to.
        if matches!(
            class,
            RetryClass::Never | RetryClass::EngineStop | RetryClass::HistoryUnusable
        ) {
            return Next::Stop(StopWhy::Never);
        }
        let fresh = std::mem::replace(&mut self.fresh, false);
        let cur = self.cur;
        self.slots[cur].last_failed = Some(now);
        if self.slots.len() == 1 {
            let allowed = self.policy.preferred.allowed(class);
            self.last_allowed = allowed;
            if self.retries_used < allowed {
                self.retries_used += 1;
                return Next::Retry {
                    wait: self.policy.preferred.pause_before(self.retries_used, err),
                };
            }
            return Next::Stop(StopWhy::Exhausted);
        }
        // A refused route, and a route whose first submission after a switch is refused as invalid, are left for good.
        if class == RetryClass::Unavailable || (class == RetryClass::Permanent && fresh) {
            self.slots[cur].excluded = true;
        }
        let preferred = cur == 0 && !self.as_fallback;
        self.last_idle = preferred && is_idle_timeout(err);
        let allowed = if self.slots[cur].excluded || self.return_trial || self.hold {
            0
        } else if self.last_idle {
            self.policy
                .preferred
                .allowed(class)
                .min(self.policy.idle_timeout_retries)
        } else if preferred {
            self.policy.preferred.allowed(class)
        } else if class == RetryClass::Permanent {
            self.policy.fallback_permanent_retries
        } else {
            self.policy.fallback_transient_retries
        };
        // Issue 295: the engine's own chain already sent the request on this route more than once; while another route is usable the
        // route gets at most `spent_retries` resumes in all. The rule only lowers: with no other route the count stays.
        let allowed =
            if class == RetryClass::Transient && route_spent(err) && self.has_other_route() {
                let lowered = allowed.min(self.policy.spent_retries);
                self.spent_lowered = lowered < allowed;
                lowered
            } else {
                allowed
            };
        self.last_allowed = allowed;
        if self.used() < allowed {
            self.retries_used += 1;
            if self.last_idle {
                self.idle_used += 1;
            } else {
                self.route_used += 1;
            }
            return Next::Retry {
                wait: self.policy.preferred.pause_before(self.retries_used, err),
            };
        }
        self.pick_next(now)
    }

    /// Issue 1198: the session's reasoning level, when it can be changed between two prompts; `None` when it cannot or is not known.
    pub fn set_effort(&mut self, level: Option<&str>) {
        self.effort = level.map(str::to_string);
    }

    /// Issue 1198: the one more try at [`EFFORT_STEP_TO`] after a content filter at [`EFFORT_STEP_FROM`], when it is due (see the module notes).
    fn effort_step(&mut self, now: Instant) -> Option<&'static str> {
        let due = self.policy.lower_effort
            && !self.hold
            && self.effort.as_deref().is_some_and(effort_steps_down);
        if !due {
            return None;
        }
        self.slots[self.cur].last_failed = Some(now);
        self.fresh = false;
        Some(EFFORT_STEP_TO)
    }

    /// Issue 1198: the session runs at `level` now. The next try is the step's first attempt (the fruitless bound counts it like a
    /// switch's), with the resumes of the route as they were.
    pub fn effort_lowered(&mut self, level: &str) {
        self.effort = Some(level.to_string());
        self.awaiting_first = true;
    }

    /// Issue 1198: the session could not change its level: no step again in this ladder, and the block is answered as issue 1151 says.
    pub fn effort_refused(&mut self, now: Instant) -> Next {
        self.effort = None;
        self.after_content_filter(now)
    }

    /// Issue 1151: the provider's content filter blocked the response on the current route (see the module notes).
    fn after_content_filter(&mut self, now: Instant) -> Next {
        let cur = self.cur;
        self.slots[cur].last_failed = Some(now);
        self.fresh = false;
        let vendor = vendor_of(&self.slots[cur].route.id).map(str::to_string);
        let Some(vendor) = vendor
            .filter(|_| self.policy.content_filter_switch && !self.hold && self.slots.len() > 1)
        else {
            return Next::Stop(StopWhy::Never);
        };
        let blocked = self.slots[cur].route.id.clone();
        for s in &mut self.slots {
            if same_model(&s.route.id, &blocked) {
                s.excluded = true;
            }
        }
        if !self.blocked.iter().any(|b| same_model(b, &blocked)) {
            self.blocked.push(blocked);
        }
        self.filter_vendor = Some(vendor);
        self.filter_skip.clear();
        self.next_of_vendor()
    }

    /// The first usable route, in the request's order, of the vendor a content filter is being answered for. None: the step to another vendor
    /// when the run has a chain, else the ladder stops.
    fn next_of_vendor(&mut self) -> Next {
        self.screen_regions();
        loop {
            let vendor = self.filter_vendor.clone().unwrap_or_default();
            if let Some(to) = self.target_of(&vendor) {
                return Next::Switch {
                    to,
                    kind: self.kind_to(to),
                };
            }
            if !self.open_next_vendor(&vendor) {
                self.filter_vendor = None;
                self.filter_prefer = None;
                self.chain_note = None;
                return Next::Stop(StopWhy::Never);
            }
            // The routes of the model just opened are screened by the Region rule like every other route.
            self.screen_regions();
        }
    }

    /// The first usable route of `vendor` in the request's order, that of the model the step to another vendor chose first ([`Ladder::filter_prefer`]).
    fn target_of(&self, vendor: &str) -> Option<usize> {
        let fits = |i: &usize| {
            !self.slots[*i].excluded
                && !self.filter_skip.contains(i)
                && vendor_of(&self.slots[*i].route.id) == Some(vendor)
        };
        if let Some(prefer) = &self.filter_prefer
            && let Some(i) = (0..self.slots.len())
                .filter(fits)
                .find(|i| same_model(&self.slots[*i].route.id, prefer))
        {
            return Some(i);
        }
        (0..self.slots.len()).find(fits)
    }

    /// The vendors of the models the content filter blocked in this session.
    fn blocked_vendors(&self) -> Vec<&str> {
        self.blocked.iter().filter_map(|b| vendor_of(b)).collect()
    }

    /// Issue 277: no model of `from` is left, so the session moves to the next vendor's model of the chain: the first member, in the chain's order,
    /// whose vendor no block touched and no earlier step went to. Its routes are opened, and the same-vendor rule then applies to the new vendor
    /// (`filter_vendor`), the chain's model first (`filter_prefer`). `false`: the step is off, the run has no chain, or no such member is left.
    fn open_next_vendor(&mut self, from: &str) -> bool {
        if !self.policy.other_vendor {
            return false;
        }
        let blocked = self.blocked_vendors();
        let mut members: Vec<(usize, usize)> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.chain_pos.map(|p| (p, i)))
            .collect();
        members.sort_unstable();
        let open: Vec<usize> = members
            .iter()
            .map(|(_, i)| *i)
            .filter(|i| {
                vendor_of(&self.slots[*i].route.id).is_some_and(|v| {
                    !blocked.contains(&v) && !self.chain_vendors_tried.iter().any(|t| t == v)
                })
            })
            .collect();
        // Issue 1281: a model the run's approved list leaves out is never opened; when no member of the chain is on the list, the stop says
        // which model the step would have taken.
        let allowed = &self.policy.allowed_models;
        let Some(at) = open
            .iter()
            .copied()
            .find(|i| harness_protocol::model_choice::allows(allowed, &self.slots[*i].route.id))
        else {
            if let Some(first) = open.first() {
                self.off_list_note =
                    Some(off_list_note(from, &self.slots[*first].route.id, allowed));
            }
            return false;
        };
        let id = self.slots[at].route.id.clone();
        let Some(vendor) = vendor_of(&id).map(str::to_string) else {
            return false;
        };
        self.open_model(at);
        self.chain_vendors_tried.push(vendor.clone());
        self.filter_vendor = Some(vendor.clone());
        self.filter_prefer = Some(id);
        self.filter_skip.clear();
        self.chain_note = Some(format!(
            "the content filter blocked the response and no model of {from} was left, so the run moved to another vendor's model ({vendor})"
        ));
        true
    }

    pub fn take_off_list_note(&mut self) -> Option<String> {
        self.off_list_note.take()
    }

    /// Issue 277: the words of the step to another vendor since the last call, for the detail of the next switch record ([`detail_with_note`]);
    /// `None` when the switch is no such step.
    pub fn take_chain_note(&mut self) -> Option<String> {
        self.chain_note.take()
    }

    /// Issue 1151: a later prompt of the session would go to `model`, which the content filter blocked earlier in the session (the plan
    /// carried the block, [`FailoverPlan::blocking`]): the session moves first, by the rule of the block itself, to the first usable
    /// route, in the request's order, of another model of the same vendor; [`Ladder::unanswered`] and [`Ladder::refused`] go on to the
    /// next. `Stop` when none remains, when the request switched this off, on hold, or with one route: then no prompt is sent.
    pub fn leave_blocked(&mut self, model: &str) -> Next {
        self.last_class = class_word(RetryClass::ContentFilter);
        let vendor = vendor_of(model).map(str::to_string);
        let Some(vendor) = vendor.filter(|_| self.policy.content_filter_switch && !self.hold)
        else {
            return Next::Stop(StopWhy::Never);
        };
        self.filter_vendor = Some(vendor);
        self.filter_skip.clear();
        self.next_of_vendor()
    }

    /// The engine is on route `to` now.
    pub fn switched(&mut self, to: usize) {
        self.filter_vendor = None;
        self.filter_prefer = None;
        self.filter_skip.clear();
        let returning = to == 0 && self.cur != 0;
        self.cur = to;
        self.slots[to].visited = true;
        self.retries_used = 0;
        self.worked_well();
        self.fresh = true;
        self.awaiting_first = true;
        self.return_trial = returning;
        self.as_fallback = false;
        // Issue 277: on a route of the chain, the routes whose pair with this model was not measured are out for the session.
        self.leave_out_after(to);
    }

    /// The engine refused route `route` (or it cannot be selected): it is out for the session, and the next one is chosen.
    pub fn refused(&mut self, route: usize, now: Instant) -> Next {
        self.slots[route].excluded = true;
        if self.filter_vendor.is_some() {
            return self.next_of_vendor();
        }
        self.pick_next(now)
    }

    /// The small test request of route `route`, the target of a switch, was not answered: the switch is not made and no prompt is sent.
    /// The route is used up for this pass (not excluded) and the next target is chosen. Returns that decision.
    pub fn unanswered(&mut self, route: usize, now: Instant) -> Next {
        self.slots[route].visited = true;
        self.slots[route].last_failed = Some(now);
        if self.filter_vendor.is_some() {
            self.filter_skip.push(route);
            return self.next_of_vendor();
        }
        self.pick_next(now)
    }

    /// A route is out for the session (a probe found it refused).
    pub fn exclude(&mut self, route: usize) {
        if let Some(s) = self.slots.get_mut(route) {
            s.excluded = true;
        }
    }

    /// A new pass begins on `start` (a route that answered a probe, or the preferred one): every route is unused again and the budgets
    /// are fresh. Returns the switch the engine needs when it is not on `start`.
    pub fn begin_pass(&mut self, start: usize, _now: Instant) -> Option<(usize, DirectSwitchKind)> {
        for s in &mut self.slots {
            s.visited = false;
        }
        self.slots[start].visited = true;
        self.pref_reentered = false;
        self.retries_used = 0;
        self.worked_well();
        self.return_trial = false;
        self.as_fallback = false;
        if start == self.cur {
            self.fresh = false;
            None
        } else {
            Some((start, self.kind_to(start)))
        }
    }

    fn kind_to(&self, to: usize) -> DirectSwitchKind {
        if to == 0 && self.cur != 0 {
            DirectSwitchKind::Return
        } else if same_model(&self.slots[self.cur].route.id, &self.slots[to].route.id) {
            DirectSwitchKind::Route
        } else {
            DirectSwitchKind::Model
        }
    }

    fn pick_next(&mut self, now: Instant) -> Next {
        let cur = self.cur;
        self.slots[cur].visited = true;
        // Issue 135: a Region-bound vendor's session stays in its Region; a target that may serve from another is out first.
        self.screen_regions();
        if self.slots.iter().all(|s| s.excluded) {
            return Next::Stop(StopWhy::NoRouteRemains);
        }
        if self.hold {
            // The bound on fruitless switches was reached: no route is switched to; the run waits and probes.
            self.passes += 1;
            let wait = self.next_wait();
            return Next::AllDown {
                wait,
                pass: self.passes,
            };
        }
        // The preferred route once more per pass, when it failed at least the dwell ago.
        if cur != 0
            && !self.pref_reentered
            && !self.slots[0].excluded
            && self.slots[0]
                .last_failed
                .is_some_and(|t| now.saturating_duration_since(t) >= self.policy.return_dwell)
        {
            self.pref_reentered = true;
            self.slots[0].visited = true;
            return Next::Switch {
                to: 0,
                kind: DirectSwitchKind::Return,
            };
        }
        let n = self.slots.len();
        for step in 1..n {
            let i = (cur + step) % n;
            if !self.slots[i].excluded && !self.slots[i].visited {
                return Next::Switch {
                    to: i,
                    kind: self.kind_to(i),
                };
            }
        }
        self.passes += 1;
        let wait = self.next_wait();
        Next::AllDown {
            wait,
            pass: self.passes,
        }
    }
}

// ---- what the loop is given and what it hands back -------------------------------------------------------------------------

/// The answer of a small test request to one route while every route is down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeAnswer {
    /// The route answered: it is worth a real resume.
    Healthy,
    /// The route did not answer (throttled, unavailable, timed out): try again after the next wait.
    Down(String),
    /// The provider refuses the route itself (model not found, access denied): it is out for the session.
    Refused(String),
}

/// A cheap test request to a route (a one-message Converse call with a few output tokens): what agentd sends while every route is down,
/// instead of a resume that carries the whole conversation. A success proves only that the route answers a small request.
pub trait RouteProbe: Send + Sync + std::fmt::Debug {
    fn probe<'a>(
        &'a self,
        route: &'a Route,
    ) -> Pin<Box<dyn Future<Output = ProbeAnswer> + Send + 'a>>;
}

/// The routes of a run and the settings of the ladder over them.
#[derive(Clone, Debug)]
pub struct FailoverPlan {
    /// `routes[0]` is the route the user chose; the engine starts on it.
    pub routes: Vec<Route>,
    /// Resumes on a fallback route after a transient failure.
    pub fallback_retries: u32,
    /// Resumes on the preferred route after the engine's own idle timeout ([`LadderPolicy::idle_timeout_retries`]).
    pub idle_timeout_retries: u32,
    /// Issue 295: resumes on a route the engine spent itself while another is usable ([`LadderPolicy::spent_retries`]).
    pub spent_retries: u32,
    pub return_dwell: Duration,
    pub wait_base: Duration,
    pub wait_cap: Duration,
    /// How long the engine gets to confirm a switch.
    pub switch_timeout: Duration,
    /// The longest a wait is slept in one piece; agentd marks the engine's silence clock between pieces.
    pub wait_slice: Duration,
    /// After this long with every route down the run raises its outage notice once and goes on waiting
    /// ([`crate::direct::collector::DirectCollector::record_outage_notice`]).
    pub notice_after: Duration,
    /// The route the engine is on when this plan's first prompt is sent; `None` means `routes[0]`, the user's choice.
    pub start: Option<usize>,
    /// Issue 277: the id of the route the plan starts on, when it is one of the chain's ([`FailoverPlan::starting_on`]): the ladder finds its slot.
    pub start_id: Option<String>,
    /// End the call at the cap of [`FRUITLESS_PROMPTS_MAX`] fruitless prompts instead of holding and waiting for the deadline: set for a
    /// run that can ask its user what to do. Off, the ladder holds as it always did.
    pub stop_at_cap: bool,
    /// Issue 1151: a content filter moves the session to another model of the same vendor ([`LadderPolicy::content_filter_switch`]);
    /// `false` from the request's `contentFilterSwitch: false`.
    pub content_filter_switch: bool,
    /// Issue 277: the chain of vendors ([`ChainRoute`], from the invocation's `contentFilterChain`); empty: no step to another vendor.
    pub chain: Vec<ChainRoute>,
    /// Issue 277: `false` from the request's `contentFilterOtherVendor: false`: the chain is not used ([`LadderPolicy::other_vendor`]).
    pub other_vendor: bool,
    /// Issue 135: the vendors whose session never moves mid-session to a route that may serve from another Region
    /// ([`LadderPolicy::region_bound_vendors`]); [`region_bound_vendors`] unless a test sets other words.
    pub region_bound_vendors: Vec<String>,
    /// Issue 135: the verdicts per vendor and pair kind ([`LadderPolicy::region_rules`]); [`region_rules`] unless a test sets other rows.
    pub region_rules: Vec<RegionRule>,
    /// Issue 1151: the models the content filter blocked earlier in the engine session ([`FailoverRecord::blocked_models`]); every route
    /// of each is out from this plan's first prompt on.
    pub blocked: Vec<String>,
    /// Issue 1281: the run's approved model list (`StartDirectRunRequest.allowedModels`); empty approves every model. The routes are
    /// already the approved ones; the list is kept for the words of a refused request ([`harness_protocol::model_choice`]).
    pub allowed_models: Vec<String>,
    pub probe: Option<Arc<dyn RouteProbe>>,
}

impl FailoverPlan {
    pub fn new(routes: Vec<Route>) -> Self {
        Self {
            routes,
            fallback_retries: 1,
            idle_timeout_retries: harness_protocol::direct::DEFAULT_IDLE_TIMEOUT_RETRIES,
            spent_retries: DEFAULT_SPENT_RETRIES,
            return_dwell: Duration::from_secs(120),
            wait_base: Duration::from_secs(30),
            wait_cap: Duration::from_secs(300),
            switch_timeout: Duration::from_secs(30),
            wait_slice: Duration::from_secs(30),
            notice_after: Duration::from_secs(OUTAGE_NOTICE_AFTER_S),
            start: None,
            start_id: None,
            stop_at_cap: false,
            content_filter_switch: true,
            chain: Vec::new(),
            other_vendor: true,
            region_bound_vendors: region_bound_vendors(),
            region_rules: region_rules().to_vec(),
            blocked: Vec::new(),
            allowed_models: Vec::new(),
            probe: None,
        }
    }

    pub fn with_probe(mut self, probe: Arc<dyn RouteProbe>) -> Self {
        self.probe = Some(probe);
        self
    }

    /// The plan with its start seeded from the model the engine is on (`FailoverRecord.final_model`): the route with that id, else
    /// `None` (the user's choice).
    pub fn starting_on(mut self, model_id: Option<&str>) -> Self {
        self.start = model_id.and_then(|m| self.routes.iter().position(|r| r.id == m));
        // Issue 277: a route of the chain that no failover route stands for has a slot after the failover routes.
        self.start_id = model_id
            .filter(|m| self.start.is_none() && self.chain.iter().any(|c| c.route.id == *m))
            .map(str::to_string);
        self
    }

    /// Issue 277: the plan with the chain of vendors ([`ChainRoute`]): the routes of the next vendor's model the session moves to when the
    /// content filter blocked every model of the vendor it was on. The ladder gives each route no failover route stands for a slot of its own.
    pub fn with_chain(mut self, chain: Vec<ChainRoute>) -> Self {
        self.chain = chain;
        self
    }

    /// Issue 1281: the plan with the route `model_id` first, the run's preferred route from then on: the model the user asked for with a
    /// message. `None`, or an id that is no route of the plan, leaves the order as it is.
    pub fn preferring(mut self, model_id: Option<&str>) -> Self {
        if let Some(i) = model_id.and_then(|m| self.routes.iter().position(|r| r.id == m))
            && i > 0
        {
            let r = self.routes.remove(i);
            self.routes.insert(0, r);
        }
        self
    }

    /// The plan with the models the content filter blocked earlier in the engine session (issue 1151).
    pub fn blocking(mut self, ids: &[String]) -> Self {
        self.blocked = ids.to_vec();
        self
    }

    /// Issue 1281: whether this plan's Region rule keeps a session on `from` off `to`, the screen the
    /// ladder applies: `from` is a route of a vendor of [`FailoverPlan::region_bound_vendors`]
    /// and that vendor's row of [`FailoverPlan::region_rules`] refuses the move ([`RegionRule::refuses`]). A requested switch is held to it.
    pub fn region_refuses(&self, from: &Route, to: &Route) -> bool {
        let Some(vendor) = vendor_of(&from.id)
            .filter(|v| self.region_bound_vendors.iter().any(|b| b.as_str() == *v))
        else {
            return false;
        };
        self.region_rules
            .iter()
            .find(|r| r.vendor == vendor)
            .copied()
            .unwrap_or(RegionRule::unmeasured(""))
            .refuses(from, to)
    }

    /// The ladder over these routes, with the user's resume policy on the preferred one.
    pub fn ladder(&self, preferred: RetryPolicy) -> Ladder {
        let mut policy = LadderPolicy::new(preferred);
        policy.fallback_transient_retries = self.fallback_retries;
        policy.idle_timeout_retries = self.idle_timeout_retries;
        policy.spent_retries = self.spent_retries;
        policy.content_filter_switch = self.content_filter_switch;
        policy.other_vendor = self.other_vendor;
        policy.allowed_models = self.allowed_models.clone();
        policy.region_bound_vendors = self.region_bound_vendors.clone();
        policy.region_rules = self.region_rules.clone();
        policy.return_dwell = self.return_dwell;
        policy.wait_base = self.wait_base;
        policy.wait_cap = self.wait_cap;
        // Issue 277: the chain routes no failover route stands for have a slot each, after the failover routes; with no chain the ladder is the
        // one it always was.
        let mut routes = self.routes.clone();
        let base_len = routes.len();
        for c in &self.chain {
            if !routes.iter().any(|r| r.id == c.route.id) {
                routes.push(c.route.clone());
            }
        }
        let start = self
            .start
            .or_else(|| {
                self.start_id
                    .as_ref()
                    .and_then(|id| routes.iter().position(|r| r.id == *id))
            })
            .unwrap_or(0);
        let mut l = Ladder::new_at(routes, policy, start);
        if !self.chain.is_empty() {
            l = l.with_chain(base_len, &self.chain);
        }
        l.carry_blocked(&self.blocked);
        l
    }

    /// The smallest limits of every route the session may be on, the chain's too: no step sends a limit a route does not allow.
    pub fn effective_limits(&self) -> (u32, u32) {
        let all: Vec<Route> = self
            .routes
            .iter()
            .cloned()
            .chain(self.chain.iter().map(|c| c.route.clone()))
            .collect();
        effective_limits(&all)
    }
}

/// Issue 1493: a user's message interrupted the prompt and the engine answered with a provider failure in place of `cancelled` (issue 1512: or with
/// `cancelled` before the model answered, which ends no chain). The loop took its
/// ordinary step after the failure and ends where it would send its resume: the next prompt, the message's, stands in the place
/// of that resume and goes on with this chain, so no budget is refilled.
#[derive(Debug)]
pub struct HandedOver {
    pub ladder: Ladder,
    /// The resumes sent for a stop the engine chose itself.
    pub engine_stops: u32,
    pub outage: Outage,
    /// Issue 1512: the words of the chain's latest failure; `None` when no try of it has failed yet.
    pub failure: Option<String>,
}

/// An outage in one retry chain: how long the run has waited with every route down, across passes that failed again at once, whether it
/// has said so, and the request id of its notice while that is open (a prompt that succeeds again closes it `recovered`).
#[derive(Debug, Default)]
pub struct Outage {
    pub waited: Duration,
    pub alarmed: bool,
    pub noticed: bool,
    pub notice_id: Option<String>,
}

/// What the loop learned: handed to the summary.
#[derive(Debug, Default)]
pub struct FailoverRecord {
    pub switches: Vec<DirectSwitch>,
    /// Issue 1142: the whole length of the tries that the engine's own time limit on one model request ended, summed; `None` while none did.
    pub timed_out: Option<Duration>,
    /// The model the engine ended on, once it switched.
    pub final_model: Option<String>,
    /// Issue 1151: the models the provider's content filter blocked in the current engine session, one route id of each
    /// ([`Ladder::blocked`]). The session's later prompts carry them ([`FailoverPlan::blocking`]), the models a question offers leave
    /// them out, and a fresh session starts without them.
    pub blocked_models: Vec<String>,
    /// Issue 1151: the provider's answer that blocked the latest of them. A later prompt that cannot leave a blocked model is not sent
    /// and its call ends with this answer, as the block ended. It is read only while a block is kept; the next block replaces it.
    pub block_error: Option<AcpError>,
    /// Issue 1198: the engine session's reasoning level and how it can be changed; `None` when it is not known or cannot change. The
    /// driver sets it when a session starts; a step to `high` updates its level, and a step the engine refused clears it.
    pub effort: Option<SessionEffort>,
    pub passes: u32,
    pub probes: u32,
    pub waited_s: u64,
    /// When the current stretch with every route down began; `None` while a pass is running.
    pub outage_since: Option<tokio::time::Instant>,
    /// Issue 1281: the model the user asked for with a message, once the engine took it: the run's preferred route from then on
    /// ([`FailoverPlan::preferring`]). A fresh session starts on the run's first model and moves back to it before its first prompt.
    pub preferred: Option<String>,
    /// Issue 1281: a model to move the session to before the next prompt without a new request: the preferred model after a fresh session.
    pub reapply: Option<String>,
    /// Issue 1512: the number of the latest failed or stopped try in which the model had answered, for the next session's count
    /// ([`crate::direct::retry::note_answer`]).
    pub answered_in: Option<u32>,
    /// Issue 1517: the number of the latest such try that set the counts of its route to 0 ([`Ladder::worked_well`]).
    pub worked_well_in: Option<u32>,
    /// What the stage in progress learned; the caller starts a stage with [`FailoverRecord::begin_stage`].
    pub stage: StageFacts,
    /// Issue 1493: the retry chain of a prompt that a module interrupted and the provider failed ([`HandedOver`]). Issue 1512: also of one
    /// whose interrupt the engine acknowledged with `cancelled` before the model answered. The next prompt of the session goes on with it,
    /// whichever it is; a session that ends before that prompt leaves the next one what its summary lists
    /// ([`crate::direct::slice::resumes_counted`]).
    pub handed: Option<HandedOver>,
    /// Which early warnings of the session's disks are on: one notice per crossing, for the whole run.
    pub disk: crate::direct::disk::DiskWatch,
    /// Whether the session's first reading of its disks was taken: the note about a large workspace folder is said with it,
    /// once for the worker's session.
    pub folder_note: crate::direct::disk::FolderNote,
}

impl FailoverRecord {
    /// A new stage begins: its facts start over (the switches, the passes and the other totals of the run go on).
    pub fn begin_stage(&mut self) {
        self.stage = StageFacts::default();
    }

    /// Keeps the models a ladder blocked (issue 1151), each once, in the order they were blocked.
    pub fn keep_blocked(&mut self, ids: &[String]) {
        for id in ids {
            if !self.blocked_models.iter().any(|b| same_model(b, id)) {
                self.blocked_models.push(id.clone());
            }
        }
    }

    /// True when `id` is a route of a model the content filter blocked in this engine session (issue 1151).
    pub fn blocks(&self, id: &str) -> bool {
        self.blocked_models.iter().any(|b| same_model(b, id))
    }

    /// Seconds the run has been in a stretch with every route down, when it ended in one.
    pub fn outage_s(&self) -> Option<u64> {
        self.outage_since.map(|t| t.elapsed().as_secs())
    }

    /// The note of `summary.json` for a run that had these routes.
    pub fn note(&self, plan: &FailoverPlan) -> DirectFailoverNote {
        let (out, ctx) = plan.effective_limits();
        DirectFailoverNote {
            routes: u32::try_from(plan.routes.len()).unwrap_or(u32::MAX),
            effective_max_output_tokens: out,
            effective_context_tokens: ctx,
            passes: self.passes,
            probes: self.probes,
            waited_s: self.waited_s,
        }
    }
}

#[cfg(test)]
mod going_on {
    use super::*;

    /// The bounds of the whole chain go on when a message asks for another model: the hold on switches, the count of prompts that achieved
    /// nothing and a route the provider refused.
    #[test]
    fn i1493_the_bounds_of_the_chain_go_on_on_another_model() {
        let routes: Vec<Route> = ["anthropic.a", "anthropic.b", "anthropic.c"]
            .iter()
            .map(|id| Route {
                id: (*id).to_string(),
                region: "us-east-1".into(),
                context_tokens: 1_000_000,
                max_output_tokens: 128_000,
            })
            .collect();
        let policy = || LadderPolicy::new(RetryPolicy::new(3, Duration::from_millis(10)));
        let mut before = Ladder::new(routes.clone(), policy());
        before.exclude(1);
        before.attempt_ended(0, Duration::from_secs(1));
        before.force_hold();
        let after = Ladder::new_at(routes, policy(), 2).going_on(before);
        assert_eq!(after.route(after.current()).id, "anthropic.c");
        assert_eq!(
            (after.fruitless_prompts(), after.holding(), after.usable()),
            (1, true, vec![0, 2])
        );
    }
}
