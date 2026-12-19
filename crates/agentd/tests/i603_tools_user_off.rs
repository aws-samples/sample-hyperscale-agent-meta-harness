//! Issue 603: the engine file's `harness_tools.enabled = false` leaves the harness's tool server out of the run. The branch is taken only when
//! the stage switch has the module on, the engine's profile has an `[mcp]` table that takes a server, and the request's `engineConfig` sets
//! the key: then no port is bound, no registration file is written, `HAMH_TOOLS_URL` never reaches the engine, the summary's `tools` is
//! `{enabled: false, reason: "user-off"}` and the run shows one `turn.progress` notice of reason `tools_off`. Without the key, with the stage
//! switch off, or with a profile that has no table, the run is the run of the base.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;
#[allow(unused_imports)]
use crate::hook_support;
#[allow(unused_imports)]
use crate::tools_support;

use agentd::direct::Deps;
use agentd::direct::engine_config::EngineConfigHook;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::tools::settings::Settings;
use agentd::direct::tools::{self, ToolsHook};
use direct_support::{Direct, Opts, RUN, sha};
use harness_protocol::direct::{DirectOutcome, s3 as keys};
use harness_protocol::runtime::TurnOutcome;
use hook_support::{FILE, exists};
use serde_json::{Value, json};
use std::sync::Arc;
use tools_support::echo::Echo;

const DETAIL: &str = "Harness tools off: your engine file switched them off for this run.";

/// Lays `engineConfig` into the stored request and hashes it again, as control-api would have stored it.
fn with_engine_config(d: &mut Direct, settings: Value) {
    let mut v: Value = serde_json::from_slice(&d.request_json).unwrap();
    v["engineConfig"] = json!({"engine": "cline", "schema": 1, "settings": settings});
    let bytes = serde_json::to_vec(&v).unwrap();
    d.aws.put(&keys::request_key(RUN), bytes.clone());
    d.req.request.sha256 = sha(&bytes);
    d.request_json = bytes;
}

fn off_key() -> Value {
    json!({"harness_tools": {"enabled": false}})
}

/// The module with the stage switch on (the settings given as a value, as `Hooks::standard_with_tools` takes them) and the echo backend.
fn on_hook() -> Arc<ToolsHook> {
    Arc::new(ToolsHook::with_factory(
        Settings {
            port: 0,
            ..Settings::default()
        },
        |_, _| vec![Echo::new().0],
    ))
}

async fn run(
    d: &Direct,
    hooks: Vec<Arc<dyn DirectHook>>,
) -> harness_protocol::runtime::InvocationResponse {
    let deps = Deps {
        hooks: Some(Hooks::new(hooks)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

/// The `turn.progress` notices of reason `tools_off`.
fn tools_off_events(d: &Direct) -> Vec<Value> {
    d.aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == "tools_off")
        .collect()
}

fn says_tools(d: &Direct) -> bool {
    d.log.lines().iter().any(|l| l.contains("direct tools"))
}

#[tokio::test(flavor = "multi_thread")]
async fn i603_false_with_the_stage_on_starts_no_server_and_says_so_once() {
    let mut d = Direct::start(Opts {
        mcp: true,
        ..Opts::default()
    })
    .await;
    with_engine_config(&mut d, off_key());
    let h = on_hook();
    let resp = run(&d, vec![h.clone() as Arc<dyn DirectHook>]).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    assert_ne!(d.summary().outcome, DirectOutcome::StoppedSetupFailed);

    // No server bound, no registration file, no variable in the engine's environment.
    assert_eq!(h.port(), None, "no port is bound");
    assert!(!exists(&d.agent_data().join("data/settings").join(FILE)));
    assert!(
        !d.engine_probe().contains("HAMH_TOOLS_URL"),
        "{}",
        d.engine_probe()
    );
    // The summary records why.
    let note = d.summary().tools.expect("summary.tools");
    assert!(!note.enabled, "{note:?}");
    assert_eq!(note.reason.as_deref(), Some("user-off"));
    assert!(note.port.is_none() && note.list.is_empty() && note.counts.is_none());
    assert!(note.is_valid(), "{note:?}");
    // The log says it once, in the module's words.
    let said = d
        .log
        .lines()
        .iter()
        .filter(|l| l.contains("direct tools not started: user-off"))
        .count();
    assert_eq!(said, 1, "{:?}", d.log.lines());
    // Exactly one notice, in the worker's own sentence, which holds no path and no value of the user's file.
    let events = tools_off_events(&d);
    assert_eq!(events.len(), 1, "{events:?}");
    let e = &events[0];
    assert_eq!(e["kind"], "notify");
    assert_eq!(e["outageMinutes"], Value::Null);
    assert_eq!(e["detail"], DETAIL);
    let detail = e["detail"].as_str().unwrap();
    assert!(!detail.contains('/') && !detail.contains("false") && !detail.contains("enabled"));
}

#[tokio::test(flavor = "multi_thread")]
async fn i603_without_the_key_the_tools_start_as_on_the_base() {
    let mut d = Direct::start(Opts {
        mcp: true,
        ..Opts::default()
    })
    .await;
    // Another key of the file, without the switch: the layer stays on under the stage's mode.
    with_engine_config(&mut d, json!({"reasoning": {"effort": "high"}}));
    let h = on_hook();
    let resp = run(&d, vec![h.clone() as Arc<dyn DirectHook>]).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let port = h.port().expect("the module bound a port");
    assert!(
        d.engine_probe()
            .contains(&format!("HAMH_TOOLS_URL=http://127.0.0.1:{port}/mcp")),
        "{}",
        d.engine_probe()
    );
    let note = d.summary().tools.expect("summary.tools");
    assert!(note.enabled && note.reason.is_none(), "{note:?}");
    assert_eq!(note.list, ["code_search"]);
    assert!(tools_off_events(&d).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn i603_with_the_stage_switch_off_the_key_changes_nothing() {
    let off = Settings::from_lookup(&|k| (k == "AGENTD_TOOLS_MODE").then(|| "off".to_string()));
    // The switch off builds no module at all, whatever the request holds.
    assert!(tools::hook_with(off).is_none());
    let mut d = Direct::start(Opts {
        mcp: true,
        ..Opts::default()
    })
    .await;
    with_engine_config(&mut d, off_key());
    let resp = run(&d, Vec::new()).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(d.summary().tools.is_none(), "{:?}", d.summary().tools);
    assert!(tools_off_events(&d).is_empty());
    assert!(!says_tools(&d));
}

#[tokio::test(flavor = "multi_thread")]
async fn i603_with_a_profile_without_an_mcp_table_the_key_is_accepted_and_nothing_is_said() {
    let mut d = Direct::start(Opts::default()).await;
    with_engine_config(&mut d, off_key());
    let h = on_hook();
    let resp = run(&d, vec![h.clone() as Arc<dyn DirectHook>]).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(h.note().is_none(), "the module decided nothing");
    assert!(d.summary().tools.is_none());
    assert!(tools_off_events(&d).is_empty());
    assert!(!says_tools(&d));
    assert!(!d.engine_probe().contains("HAMH_TOOLS_URL"));
}

#[tokio::test(flavor = "multi_thread")]
async fn i603_the_engine_config_card_lists_the_key_with_false() {
    let mut d = Direct::start(Opts {
        mcp: true,
        ..Opts::default()
    })
    .await;
    with_engine_config(&mut d, off_key());
    let module: Arc<dyn DirectHook> = Arc::new(EngineConfigHook::new());
    let resp = run(&d, vec![on_hook() as Arc<dyn DirectHook>, module]).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let events = d.aws.progress("engine-config");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].1["readBack"], "ok");
    assert_eq!(
        events[0].1["settings"],
        json!([{"key": "harness_tools.enabled", "value": "false"}])
    );
    assert_eq!(events[0].1["keys"], 1);
}
