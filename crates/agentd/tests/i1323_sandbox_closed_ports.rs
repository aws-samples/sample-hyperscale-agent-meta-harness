//! Issue 1323, through the product's own wiring: in a `landlock` run the engine's policy (`Policy::for_config`, built by the driver) closes
//! agentd's listen port to the engine, and the tool server and the research API read that set through `StartupCtx::closed_ports`. A test makes
//! the listen port P, a free port, and gives P to each server as its fixed port: the server must leave P for a port the engine may connect to.
//! No test set of closed ports is added here (`with_closed_ports` is not called), so only the policy's set can move the server off P.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;
#[allow(unused_imports)]
use crate::research_support;
#[allow(unused_imports)]
use crate::tools_support;

use agentd::config::Config;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::research::settings::Settings as ResearchSettings;
use agentd::direct::research::{Parts, ResearchHook};
use agentd::direct::tools::ToolsHook;
use agentd::direct::tools::settings::Settings as ToolsSettings;
use agentd::sandbox::{Identity, IdentitySetting, Mode, Preflight, SandboxError, Setting};
use direct_support::{CfgEdit, Direct, Opts};
use harness_protocol::research::route as paths;
use harness_protocol::research::{LimitsResponse, ResearchLimits, ResearchProvider, ResearchUsage};
use research_support::{FakeRoute, FakeStore};
use std::sync::Arc;
use std::time::Duration;
use tools_support::echo::Echo;

struct Allow;

impl Preflight for Allow {
    fn check(&self) -> Result<(), SandboxError> {
        Ok(())
    }
}

/// A port that is free now (the listener is dropped at once), from the rig's helper (issue 1322), so it is no port the session closes.
fn free_port() -> u16 {
    common::reachable_listener().local_addr().unwrap().port()
}

/// A `landlock` run whose agentd listens on `listen`: the engine's policy closes that port to the engine.
fn landlock_on(listen: u16, mcp: bool) -> Opts {
    let edit: CfgEdit = Box::new(move |cfg: &mut Config| {
        cfg.engine_sandbox = Setting::Mode(Mode::Landlock);
        cfg.engine_identity = IdentitySetting::Identity(Identity::Agentd);
        cfg.engine_path.push(common::fake_engine_dir());
        cfg.listen = std::net::SocketAddr::from(([0, 0, 0, 0], listen));
    });
    Opts {
        edit_cfg: Some(edit),
        mcp,
        ..Opts::default()
    }
}

async fn run(d: &Direct, hook: Arc<dyn DirectHook>) -> String {
    let deps = Deps {
        preflight: Arc::new(Allow),
        hooks: Some(Hooks::new(vec![hook])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    d.log.lines().join("\n")
}

/// The port after `prefix` in the first log line that holds it.
fn port_after(log: &str, prefix: &str) -> u16 {
    let rest = log
        .lines()
        .find_map(|l| l.split_once(prefix).map(|(_, r)| r.to_string()))
        .unwrap_or_else(|| panic!("no line with {prefix:?}: {log}"));
    rest.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1323_the_tool_server_leaves_a_fixed_port_the_engine_policy_closes() {
    let p = free_port();
    let d = Direct::start(landlock_on(p, true)).await;
    let hook = ToolsHook::with_factory(
        ToolsSettings {
            port: p,
            ..ToolsSettings::default()
        },
        |_, _| vec![Echo::new().0],
    );
    let log = run(&d, Arc::new(hook)).await;
    assert!(
        log.contains("direct turn engine sandbox: landlock"),
        "{log}"
    );
    let got = port_after(&log, "direct tools server on 127.0.0.1:");
    assert_ne!(
        got, p,
        "the tool server took port {p}, agentd's listen port, which the engine's policy closes to the engine"
    );
}

fn limits_answer() -> LimitsResponse {
    LimitsResponse {
        enabled: true,
        provider: Some(ResearchProvider::Fixture),
        limits: ResearchLimits::default(),
        usage: ResearchUsage::default(),
        expires_at: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1323_the_research_server_leaves_a_fixed_port_the_engine_policy_closes() {
    let p = free_port();
    let d = Direct::start(landlock_on(p, false)).await;
    let route = Arc::new(FakeRoute::default());
    route.always(paths::LIMITS, &limits_answer());
    let hook = ResearchHook::with_parts(
        ResearchSettings {
            port: p,
            retry_pause: Duration::from_millis(5),
            ..ResearchSettings::default()
        },
        Parts {
            route,
            store: Arc::new(FakeStore::default()),
        },
    );
    let log = run(&d, Arc::new(hook)).await;
    assert!(
        log.contains("direct turn engine sandbox: landlock"),
        "{log}"
    );
    let got = port_after(&log, "direct research loopback API on 127.0.0.1:");
    assert_ne!(
        got, p,
        "the research API took port {p}, agentd's listen port, which the engine's policy closes to the engine"
    );
}
