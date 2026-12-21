//! The list of tools the server offers. Each tool package adds exactly one line to the list in [`all`] and nothing else, so a
//! conflict between two packages is resolved by keeping every line.

use crate::direct::hooks::{HookEnv, StartupCtx};
use crate::direct::tools::backend::ToolBackend;
use crate::direct::tools::settings::Settings;
use std::collections::{BTreeMap, BTreeSet};

// Each tool's backend is a file of this directory that the package declares here, so that `mod.rs` is not touched by it. The
// declaration may move to `mod.rs` once the packages are merged; the path `agentd::direct::tools::backends::rg` is then `tools::rg`.
/// `code_search` and its path confinement.
#[path = "rg.rs"]
pub mod rg;
/// `web_search`, `web_fetch`, `repo_download` and `job_wait`: adapters over the research module's loopback API.
#[path = "web.rs"]
pub mod web;

/// The backends of this run: one per tool of the table, minus the tools `AGENTD_TOOLS_DISABLE` names. A backend that cannot work in this run
/// (a search with its route absent) is left out by its own line; the server lists only what it is given.
pub fn all(_env: &HookEnv, startup: &StartupCtx<'_>) -> Vec<Box<dyn ToolBackend>> {
    for_run(&Settings::from_env(), startup.engine_env)
}

/// The backends of a run whose engine gets `engine_env`. The research module runs before the tools and puts its loopback address there
/// (`HAMH_RESEARCH_URL`); a run without it (research off by the stage, by the user's `research.enabled = false`, or a route that refused)
/// has no web tool, and `code_search` stays.
pub fn for_run(
    settings: &Settings,
    engine_env: &BTreeMap<String, String>,
) -> Vec<Box<dyn ToolBackend>> {
    let research = engine_env
        .get(web::ENV_RESEARCH_URL)
        .and_then(|u| web::Loopback::parse(u));
    let list: Vec<Box<dyn ToolBackend>> = [
        // one line per tool, in the order of the table (`harness_protocol::tools::TOOLS`)
        Some(Box::new(rg::CodeSearch::new().with_limits(rg::Limits {
            wall: settings.search_wall,
            ..rg::Limits::default()
        })) as Box<dyn ToolBackend>),
        web::WebSearch::boxed(research),
        web::WebFetch::boxed(research),
        web::RepoDownload::boxed(research),
        web::JobWait::boxed(research),
    ]
    .into_iter()
    .flatten()
    .collect();
    retain_enabled(list, settings)
}

/// `list` without the tools the settings disable and without a second backend for a tool that already has one (the first stays).
pub fn retain_enabled(
    list: Vec<Box<dyn ToolBackend>>,
    settings: &Settings,
) -> Vec<Box<dyn ToolBackend>> {
    let mut seen = BTreeSet::new();
    list.into_iter()
        .filter(|b| settings.allows(b.name().as_str()) && seen.insert(b.name()))
        .collect()
}
