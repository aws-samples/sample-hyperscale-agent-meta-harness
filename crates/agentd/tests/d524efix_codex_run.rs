//! The commands the model runs in a Codex session get the run's per-session credentials through `AWS_PROFILE=agent`, as under the other
//! engines, and a failure to put the user's rules into `$CODEX_HOME/AGENTS.md` or to link the skills there refuses the run before the engine
//! starts, as a failed rules placement does for every engine. No AWS call is made: the rig's fake stands in for S3 and the credentials.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::engine::layout::{config_layout, lock_settings};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::runtime::TurnOutcome;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A `codex` profile of the test's own (the engine's profile is another change): the fake engine in place of the adapter, its model reported
/// through `FAKE_ACP_MODEL`.
pub(crate) fn codex_profile() -> String {
    let transcripts = common::repo_root().join("fixtures/engines/fake-acp/transcripts");
    format!(
        "schemaVersion = 1\nname = \"codex\"\nversion = \"2.13.0\"\nhiddenPaths = [\".fake-acp\"]\nenvRemove = [\"AWS_BEARER_TOKEN_BEDROCK\"]\n\n\
         [binary]\npath = \"fake-acp-engine\"\n\n[env]\nFAKE_ACP_LOG = \"{{dataDir}}/fake-acp.log\"\n\n\
         [transports.acp]\nargv = [\"fake-acp-engine\", \"--transcripts\", \"{}\", \"--workspace\", \"{{workspace}}\"]\nstdin = \"pipe\"\n\
         cancel = {{ method = \"acp-cancel\", killAfterS = 5 }}\nmodelEnv = \"FAKE_ACP_MODEL\"\n\n\
         [gate]\nname = \"QG-X\"\n\n[[rows]]\nid = \"K0\"\nclass = \"gating\"\nlocal = true\ncheck = \"a test profile\"\npass = {{ minPass = 1, runs = 1 }}\n",
        transcripts.display()
    )
}

/// `CODEX_HOME` of the rig's run whose data root is `data_root`.
fn codex_home(data_root: &Path) -> PathBuf {
    data_root.join(RUN).join("direct/data/codex")
}

/// A run of the rig on the Codex profile; `before` runs on the run's data root before the worker starts. The goal loop is off: the harness
/// drives a Codex goal loop (`engine::goal`), whose kick after the first round is a prompt the one turn of the transcript does not hold, and
/// these runs are about the launch, not the loop.
async fn codex_run(before: fn(&Path)) -> Direct {
    Direct::start(Opts {
        engine: "codex",
        goal: Some(serde_json::json!({"enabled": false})),
        edit_cfg: Some(Box::new(move |cfg: &mut agentd::config::Config| {
            std::fs::write(cfg.profiles_dir.join("codex.toml"), codex_profile()).unwrap();
            before(&cfg.data_root);
        })),
        ..Opts::default()
    })
    .await
}

/// The environment the engine was started with, from the probe the rig's engine wrapper writes.
fn probe_env(d: &Direct) -> BTreeMap<String, String> {
    d.engine_probe()
        .lines()
        .skip_while(|l| *l != "--- env")
        .skip(1)
        .take_while(|l| !l.starts_with("--- "))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn d524efix_a_codex_session_keeps_aws_profile_agent_so_its_commands_get_the_runs_credentials()
{
    let d = codex_run(|_| {}).await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let env = probe_env(&d);
    // The profile of the file `AWS_CONFIG_FILE` names, whose credential_process is `agentd creds`: the AWS CLI and the SDKs of a command the
    // model runs find the run's credentials, as under the other engines.
    assert_eq!(
        env.get("AWS_PROFILE").map(String::as_str),
        Some("agent"),
        "{env:#?}"
    );
    let config = std::fs::read_to_string(&env["AWS_CONFIG_FILE"]).unwrap();
    assert!(config.starts_with("[profile agent]\n"), "{config}");
    assert!(config.contains(" creds --socket "), "{config}");
    // The three keys stay out of the launch.
    for k in [
        "AWS_BEARER_TOKEN_BEDROCK",
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
    ] {
        assert!(!env.contains_key(k), "{k}");
    }
    // The user's rule reached the file Codex reads.
    let home = codex_home(&d.dir.join("var-lib-agentd"));
    assert_eq!(env.get("CODEX_HOME").map(PathBuf::from), Some(home.clone()));
    assert_eq!(
        std::fs::read_to_string(home.join("AGENTS.md")).unwrap(),
        "Always write the failing test first.\n"
    );
}

/// X4: when the engine starts, `{dataDir}/codex` (CODEX_HOME) is there with the locked `config.toml` agentd wrote: the probe the rig's engine
/// wrapper writes at its first line lists the folder and prints the file, before the engine reads anything.
#[tokio::test(flavor = "multi_thread")]
async fn i524_codex_home_and_its_locked_config_are_made_before_the_engine_starts() {
    let d = codex_run(|_| {}).await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let probe = d.engine_probe();
    let section = |name: &str| -> String {
        probe
            .lines()
            .skip_while(|l| *l != format!("--- {name}"))
            .skip(1)
            .take_while(|l| !l.starts_with("--- "))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let home = codex_home(&d.dir.join("var-lib-agentd"));
    let env = probe_env(&d);
    assert_eq!(env.get("CODEX_HOME").map(PathBuf::from), Some(home));
    let listed = section("codex home");
    for name in ["config.toml", "AGENTS.md", "skills"] {
        assert!(
            listed.lines().any(|l| l == name),
            "{name} is not in CODEX_HOME when the engine starts:\n{probe}"
        );
    }
    let config = section("codex config");
    for line in [
        "model_provider = \"amazon-bedrock\"",
        "check_for_update_on_startup = false",
        "trust_level = \"untrusted\"",
    ] {
        assert!(
            config.lines().any(|l| l == line),
            "{line} is not in the config the engine finds:\n{config}"
        );
    }
}

/// The run ended `stopped_setup_failed`, with an error that holds `word`, and the engine never started.
fn refused(d: &Direct, resp: &harness_protocol::runtime::InvocationResponse, word: &str) {
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedSetupFailed,
        "{s:?} {resp:?}"
    );
    let error = s.error.clone().unwrap_or_default();
    assert!(error.contains(word), "{error}");
    let lines = d.log.lines();
    assert!(
        !lines
            .iter()
            .any(|l| l.starts_with("direct turn engine starting")),
        "{lines:#?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d524efix_a_codex_run_whose_rules_cannot_reach_codex_home_is_refused_before_the_engine_starts()
 {
    // A folder with a file in it at the name of the rules file: no file can be renamed over it, whoever runs the test (root too).
    let d = codex_run(|root| {
        let blocked = codex_home(root).join("AGENTS.md");
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::write(blocked.join("kept"), "x").unwrap();
    })
    .await;
    let (_, resp) = d.invoke().await;
    refused(&d, &resp, "AGENTS.md");
}

#[test]
fn d524efix_a_codex_launch_whose_skills_cannot_be_linked_is_refused() {
    let record = std::env::var_os("HAMH_TEST_SKIP_RECORD").map(PathBuf::from);
    skills_link_case(rustix::process::geteuid().as_raw() == 0, record.as_deref());
}

/// The case of the test above. `as_root` is whether the test runs as root, which can clear any folder, so the blocked state of the case
/// does not hold; `record` is the crate's record of skipped tests (`HAMH_TEST_SKIP_RECORD`).
fn skills_link_case(as_root: bool, record: Option<&Path>) {
    use std::os::unix::fs::PermissionsExt;
    // What the engine kept at the link's name goes to `skills.engine`; one that cannot be cleared there stops the link.
    let dir = common::scratch("d524efix-skills");
    let (config, home) = (dir.join("config"), dir.join("data/codex"));
    let layout = config_layout("codex", &config);
    std::fs::create_dir_all(&layout.rules).unwrap();
    std::fs::write(layout.rules.join("a.md"), "Rule A.\n").unwrap();
    std::fs::create_dir_all(home.join("skills")).unwrap();
    let held = home.join("skills.engine/held");
    std::fs::create_dir_all(&held).unwrap();
    std::fs::write(held.join("f"), "x").unwrap();
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555)).unwrap();
    let mut env = BTreeMap::from([("CODEX_HOME".to_string(), home.display().to_string())]);
    let got = lock_settings("codex", &layout, &[], &mut env);
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755)).unwrap();
    if as_root {
        // X17: the crate's record of skipped tests counts this skip; a run without the record says it on standard error.
        let reason =
            "a folder root cannot clear needs a user other than root, and this test runs as root";
        match record {
            Some(r) => direct_support::record_skip_with(r, reason),
            None => eprintln!("SKIPPED: {reason}"),
        }
        return;
    }
    let err = got.expect_err("a launch without the skills link is refused");
    assert!(err.to_string().contains("skills"), "{err}");
    // The rules were placed before the skills.
    assert_eq!(
        std::fs::read_to_string(home.join("AGENTS.md")).unwrap(),
        "Rule A.\n"
    );
}

#[test]
fn x17_a_root_run_of_the_skills_case_leaves_the_crates_skipped_line() {
    let record = common::scratch("x17-skip-record").join("skips.txt");
    skills_link_case(true, Some(&record));
    let text = std::fs::read_to_string(&record).unwrap_or_default();
    assert!(
        text.lines().any(|l| l.starts_with("SKIPPED: ")
            && l.contains("as root")
            && l.contains("x17_a_root_run_of_the_skills_case_leaves_the_crates_skipped_line")),
        "{text:?}"
    );
}
