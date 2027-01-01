//! Issue 135: the routes of the models a stage serves, as a person reads them. `ham models --server` shows a Routes block under its table
//! and `--json` the same as `routes` and `routesGap`; the run screen names the Region of the route a run is on after a switch.
//!
//! The stage's answer (`GET /v1/direct/models`, [`ModelList`]) holds each model's own route: its id, its Region and whether it has a passing smoke
//! record (`selectable`). It does not hold the model's other profiles, which a run may switch to; this module shows what the answer has and
//! names that gap ([`ROUTES_GAP`]). The profile kind is read from the id. Pure: no I/O.

use crate::models::{GEO_PREFIXES, ModelList, ModelRow, builtin_catalog};
use harness_protocol::common::Engine;
use serde_json::{Value, json};

/// What the stage's list of models does not hold, said under the Routes block and in `routesGap`.
pub const ROUTES_GAP: &str = "The stage's list holds each model's own route only: the other profiles a run may switch to when that route fails are not in it.";

/// The kind of route an id names: `us. profile` (a geo inference profile), `global. profile, may serve from any Region`, `Mantle route`
/// or `in-Region model id`.
pub fn profile_kind(id: &str) -> String {
    if id.starts_with("aws-mantle/") {
        return "Mantle route".to_string();
    }
    match id.split_once('.') {
        Some(("global", _)) => "global. profile, may serve from any Region".to_string(),
        Some((p, _)) if GEO_PREFIXES.contains(&p) => format!("{p}. profile"),
        _ => "in-Region model id".to_string(),
    }
}

fn smoke_words(selectable: bool) -> &'static str {
    if selectable {
        "smoke record"
    } else {
        "no smoke record"
    }
}

/// The block under the table of `ham models --server`: one row per route in the stage's order (the file order a run's failover list is built from),
/// with the engine, the route id, its Region, its profile kind and whether it has a smoke record, then [`ROUTES_GAP`].
pub fn routes_block(list: &ModelList) -> String {
    let id_w = list
        .models
        .iter()
        .map(|m| m.id.chars().count())
        .max()
        .unwrap_or(0);
    let region_w = list
        .models
        .iter()
        .flat_map(ModelRow::regions)
        .map(|(region, _)| region.len())
        .max()
        .unwrap_or(0);
    let engine_w = list
        .models
        .iter()
        .map(|m| Engine::or_default(m.engine).display_name().chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::from(
        "\nRoutes (the stage's order, from which each run's failover list is built):\n",
    );
    for m in &list.models {
        for (region, smoked) in m.regions() {
            out.push_str(&format!(
                "  {:<engine_w$} {:<id_w$} {region:<region_w$} {}; {}\n",
                Engine::or_default(m.engine).display_name(),
                m.id,
                profile_kind(&m.id),
                smoke_words(smoked)
            ));
        }
    }
    out.push_str(&format!("\n{ROUTES_GAP}\n"));
    out
}

/// The `routes` member of `ham models --server --json`: one object per route of [`routes_block`].
pub fn routes_json(list: &ModelList) -> Value {
    Value::Array(
        list.models
            .iter()
            .flat_map(|m| m.regions().map(move |r| (m, r)))
            .map(|(m, (region, smoked))| {
                json!({
                    "engine": Engine::or_default(m.engine).as_str(),
                    "id": m.id,
                    "region": region,
                    "profile": profile_kind(&m.id),
                    "smokeRecord": smoked,
                })
            })
            .collect(),
    )
}

/// The Region of a route id as this ham's compiled list holds it (the row's own route or one of its other profiles), in any engine's list.
pub fn region_of(id: &str) -> Option<String> {
    let catalog = builtin_catalog();
    catalog.engines().into_iter().find_map(|e| {
        let m = catalog.for_engine(e)?.find_route(id)?;
        if m.id == id {
            return Some(m.region.clone());
        }
        m.alternate_routes
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.region.clone())
    })
}

/// The text of the run screen's `Region` row for the route id a run is on: `us-east-1 (us. profile)`, or, for an id this ham does not list,
/// `not in this ham's model list (us. profile)`.
pub fn region_line(id: &str) -> String {
    let kind = profile_kind(id);
    match region_of(id) {
        Some(region) => format!("{region} ({kind})"),
        None => format!("not in this ham's model list ({kind})"),
    }
}
