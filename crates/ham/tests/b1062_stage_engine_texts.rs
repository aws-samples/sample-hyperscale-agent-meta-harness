//! Point 9: the texts that name the engine of the next run while no run is at hand read the stage's own default engine (issue 1065) as a
//! start does: `ham config get default_engine` with the key unset, the line of `ham rules init` for the nudge file and the refusal of a rule file
//! named `AGENTS.md` (`rules_cmd::next_run_engine`). The stage is asked with one `GET /v1/direct/models`, only while `default_engine` is unset and
//! a stage is configured; a stage that cannot be read leaves the texts as they were. The real `ham` binary against the local `/v1` API, and the
//! in-process runner of the message box (`ham::cli::run_captured`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::Api;
use ham::cli::{ExecContext, run_captured};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham_core::config::parse_config;
use harness_protocol::common::Engine;
use home::{Home, ham_env, home, home_with, text};
use std::process::Output;
use std::sync::Arc;
use support::{Fake, REGION, creds};

/// A stage whose operator chose OpenCode as its default engine.
async fn opencode_stage() -> Arc<Fake> {
    let fake = Fake::start_with(true).await;
    let list = control_api::direct_models::stage_list_with(None, Some(Engine::OPENCODE));
    *fake.faults.models_answer.lock().unwrap() = Some(serde_json::to_string(&list).unwrap());
    fake
}

async fn ham(h: &Home, args: &[&str]) -> Output {
    ham_env(h, args, &[]).await
}

/// How many times the stage was asked for its list.
fn model_reads(fake: &Fake) -> usize {
    fake.mem
        .seen()
        .iter()
        .filter(|s| s.method == "GET" && s.path.ends_with("/v1/direct/models"))
        .count()
}

fn add_config(h: &Home, line: &str) {
    let path = h.config.join("ham/config.toml");
    let mut t = std::fs::read_to_string(&path).unwrap();
    t.push_str(line);
    std::fs::write(path, t).unwrap();
}

/// The words of a command line as the parser takes them.
fn words(w: &[&str]) -> Vec<String> {
    w.iter().map(ToString::to_string).collect()
}

const NUDGE_OPENCODE: &str = "continue.md: what OpenCode is told when it stops without saying it is done. Change it with: ham rules edit continue";
const NUDGE_CLINE: &str = "continue.md: what Cline is told when it stops without saying it is done. Change it with: ham rules edit continue";
const RESERVED_OPENCODE: &str = "rule \"AGENTS.md\" cannot be called AGENTS.md: OpenCode would load it as a repository instruction file; rename it";
const STAGE_NOTE: &str =
    "ham: default_engine is not set; the stage's default engine is OpenCode (opencode)";
const PLAIN_NOTE: &str = "ham: default_engine is not set\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_config_get_default_engine_names_the_stages_engine_when_the_key_is_unset() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-get");
    let o = ham(&h, &["config", "get", "default_engine"]).await;
    // The key is still unset: exit 1 and nothing on stdout, as before, so a script that reads the value reads none.
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert_eq!(text(&o.stdout), "");
    assert!(text(&o.stderr).contains(STAGE_NOTE), "{}", text(&o.stderr));
    assert_eq!(model_reads(&fake), 1, "one read of the stage's list");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_config_get_default_engine_reads_no_stage_when_the_key_is_set_or_for_another_key() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-get-set");
    let o = ham(&h, &["config", "get", "default_repo"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    add_config(&h, "default_engine = \"cline\"\n");
    let o = ham(&h, &["config", "get", "default_engine"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(text(&o.stdout), "cline\n");
    assert_eq!(model_reads(&fake), 0, "no stage is asked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_rules_init_names_the_stages_engine_for_the_nudge_file() {
    let fake = opencode_stage().await;
    for args in [
        &["rules", "init"][..],
        &["rules", "init", "--pack", "none"][..],
    ] {
        let h = home(&fake, &format!("b1062-init-{}", args.len()));
        let o = ham(&h, args).await;
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
        let said = text(&o.stdout);
        assert!(
            said.lines().any(|l| l.ends_with(NUDGE_OPENCODE)),
            "{args:?}:\n{said}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_a_rules_file_named_agents_md_is_refused_in_the_words_of_the_stages_engine() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-reserved");
    let rules = h.config.join("ham/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("AGENTS.md"), "# my rules\n").unwrap();
    for args in [&["rules", "show"][..], &["rules", "edit", "AGENTS.md"][..]] {
        let o = ham(&h, args).await;
        assert_ne!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stdout));
        let said = text(&o.stderr);
        assert!(said.contains(RESERVED_OPENCODE), "{args:?}: {said}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_the_users_default_engine_beats_the_stages_and_no_stage_is_asked() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-file");
    add_config(&h, "default_engine = \"cline\"\n");
    let o = ham(&h, &["rules", "init", "--pack", "none"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let said = text(&o.stdout);
    assert!(said.lines().any(|l| l.ends_with(NUDGE_CLINE)), "{said}");
    assert_eq!(model_reads(&fake), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_without_a_stage_or_with_one_that_cannot_be_read_the_texts_stay_as_they_were() {
    // No stage configured: nothing to ask, so the texts name the default engine and the commands need no network.
    let bare = home_with("", "b1062-bare", "ham-test");
    std::fs::write(bare.config.join("ham/config.toml"), "").unwrap();
    // A stage that does not answer: one try, then the default engine.
    let gone = home_with("http://127.0.0.1:9/direct", "b1062-gone", "ham-test");
    for h in [&bare, &gone] {
        let o = ham(h, &["config", "get", "default_engine"]).await;
        assert_eq!(o.status.code(), Some(1));
        assert_eq!(text(&o.stderr), PLAIN_NOTE, "the words of before");
        let o = ham(h, &["rules", "init", "--pack", "none"]).await;
        assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
        let said = text(&o.stdout);
        assert!(said.lines().any(|l| l.ends_with(NUDGE_CLINE)), "{said}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_a_stage_that_names_no_engine_reads_as_before() {
    let fake = Fake::start_with(true).await;
    let h = home(&fake, "b1062-plain");
    let o = ham(&h, &["config", "get", "default_engine"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(text(&o.stderr), PLAIN_NOTE);
    let o = ham(&h, &["rules", "init", "--pack", "none"]).await;
    let said = text(&o.stdout);
    assert!(said.lines().any(|l| l.ends_with(NUDGE_CLINE)), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_the_message_box_names_the_stages_engine_too() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-box");
    let cfg =
        parse_config(&std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()).unwrap();
    let api = Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ));
    let (config, root) = (h.config.display().to_string(), h.root.display().to_string());
    let env = move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(root.clone()),
        _ => None,
    };
    let ctx = ExecContext {
        api: &api,
        cfg: &cfg,
        downloads: &h.downloads,
        chunk: 16 << 20,
        env: &env,
        stdin: None,
    };
    let get = ham_core::command::parse(&words(&["config", "get", "default_engine"])).unwrap();
    let out = run_captured(&get, &ctx).await;
    assert_eq!(out.code, 1);
    assert!(
        out.stderr_text().contains(STAGE_NOTE),
        "{}",
        out.stderr_text()
    );
    let init = ham_core::command::parse(&words(&["rules", "init", "--pack", "none"])).unwrap();
    let out = run_captured(&init, &ctx).await;
    assert_eq!(out.code, 0, "{}", out.stderr_text());
    let said = out.stdout_text();
    assert!(said.lines().any(|l| l.ends_with(NUDGE_OPENCODE)), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_the_message_box_asks_no_stage_when_its_config_names_an_engine() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-box-file");
    add_config(&h, "default_engine = \"cline\"\n");
    let cfg =
        parse_config(&std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()).unwrap();
    let api = Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ));
    let (config, root) = (h.config.display().to_string(), h.root.display().to_string());
    let env = move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(root.clone()),
        _ => None,
    };
    let ctx = ExecContext {
        api: &api,
        cfg: &cfg,
        downloads: &h.downloads,
        chunk: 16 << 20,
        env: &env,
        stdin: None,
    };
    let init = ham_core::command::parse(&words(&["rules", "init", "--pack", "none"])).unwrap();
    let out = run_captured(&init, &ctx).await;
    assert_eq!(out.code, 0, "{}", out.stderr_text());
    let said = out.stdout_text();
    assert!(said.lines().any(|l| l.ends_with(NUDGE_CLINE)), "{said}");
    assert_eq!(
        model_reads(&fake),
        0,
        "the config decides, so the box asks no stage"
    );
}

/// Puts a counter in front of the profile's `credential_process`: each run of it adds a line to the file this returns.
fn count_credential_runs(h: &Home) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let real = h.root.join("creds-real.sh");
    std::fs::rename(h.root.join("creds.sh"), &real).unwrap();
    let calls = h.root.join("creds-calls");
    let wrapper = h.root.join("creds.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho run >> '{}'\nexec '{}'\n",
            calls.display(),
            real.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    calls
}

fn credential_runs(calls: &std::path::Path) -> usize {
    std::fs::read_to_string(calls).map_or(0, |t| t.lines().count())
}

/// The fix round of issue 1161: only the two texts that name the engine of the next run ask the stage, at the point where one is printed. A
/// `ham rules show`, a `ham rules edit` without an error and a `ham rules init` that keeps the nudge file print no such text, so they make no
/// call to the stage and resolve no credentials, as the rules commands always did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_rules_commands_that_name_no_engine_ask_no_stage_and_read_no_credentials() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-quiet");
    // The first `rules init` writes continue.md and names the stage's engine for it: one read, one try.
    let o = ham(&h, &["rules", "init", "--pack", "none"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let said = text(&o.stdout);
    assert!(said.lines().any(|l| l.ends_with(NUDGE_OPENCODE)), "{said}");
    assert_eq!(model_reads(&fake), 1, "the nudge line asks the stage once");
    let calls = count_credential_runs(&h);
    let before = fake.mem.seen().len();
    for args in [
        &["rules", "show"][..],
        &["rules", "show", "--json"][..],
        &["rules", "edit"][..],
        &["rules", "edit", "continue"][..],
        &["rules", "edit", "review"][..],
        // continue.md is there: the line says `kept` and names no engine.
        &["rules", "init", "--pack", "none"][..],
    ] {
        let o = ham_env(&h, args, &[("EDITOR", "true")]).await;
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
        assert_eq!(
            fake.mem.seen().len(),
            before,
            "{args:?}: a rules command that names no engine makes no call"
        );
        assert_eq!(credential_runs(&calls), 0, "{args:?}: no credentials");
    }
    // `rules list` is no command of this ham: a usage error, before anything is read.
    let o = ham(&h, &["rules", "list"]).await;
    assert_eq!(o.status.code(), Some(2), "{}", text(&o.stderr));
    assert_eq!(fake.mem.seen().len(), before);
    assert_eq!(credential_runs(&calls), 0);
}

/// A rule file's problem that is not the name `AGENTS.md` (an empty file) names no engine: `ham rules show` and `ham rules edit` refuse it
/// without asking the stage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_a_rule_error_that_names_no_engine_asks_no_stage() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-empty-rule");
    let rules = h.config.join("ham/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("00-mine.md"), "").unwrap();
    for args in [&["rules", "show"][..], &["rules", "edit", "00-mine.md"][..]] {
        let o = ham_env(&h, args, &[("EDITOR", "true")]).await;
        assert_eq!(o.status.code(), Some(1), "{args:?}: {}", text(&o.stdout));
        assert!(
            text(&o.stderr).contains("rule \"00-mine.md\" is empty"),
            "{args:?}: {}",
            text(&o.stderr)
        );
        assert_eq!(fake.mem.seen().len(), 0, "{args:?}: no call to the stage");
    }
}

/// One command that prints both texts asks the stage once: a `ham rules edit` that creates continue.md (the nudge line) and then finds a rule
/// file named `AGENTS.md` (the refusal) names the stage's engine twice with one read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_a_rules_command_that_prints_both_texts_asks_the_stage_once() {
    use std::os::unix::fs::PermissionsExt;
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-both-texts");
    let rules = h.config.join("ham/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("AGENTS.md"), "# my rules\n").unwrap();
    let editor = h.root.join("editor.sh");
    std::fs::write(&editor, "#!/bin/sh\nprintf '# mine\\n' > \"$1\"\n").unwrap();
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
    let o = ham_env(
        &h,
        &["rules", "edit"],
        &[("EDITOR", editor.to_str().unwrap())],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stdout));
    assert!(
        text(&o.stdout).lines().any(|l| l.ends_with(NUDGE_OPENCODE)),
        "{}",
        text(&o.stdout)
    );
    assert!(
        text(&o.stderr).contains(RESERVED_OPENCODE),
        "{}",
        text(&o.stderr)
    );
    assert_eq!(model_reads(&fake), 1, "both texts, one read");
}

/// A `ham rules show` beside a stage that takes the connection and never answers ends at once: it waits for no stage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_rules_show_waits_for_no_stage() {
    let (port, accepted) = silent_stage(true).await;
    let h = home_with(
        &format!("http://127.0.0.1:{port}/direct"),
        "b1062-show-silent",
        "ham-test",
    );
    let rules = h.config.join("ham/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("00-mine.md"), "# my rules\n").unwrap();
    let started = std::time::Instant::now();
    let o = ham(&h, &["rules", "show"]).await;
    let took = started.elapsed();
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert!(took < ham::cli::STAGE_ENGINE_WAIT, "{took:?}");
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// The message box: a `rules show` asks its connection nothing; a `rules init` that writes continue.md still names the stage's engine.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_the_message_box_asks_the_stage_only_for_a_text_that_names_the_engine() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-box-lazy");
    let rules = h.config.join("ham/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("00-mine.md"), "# my rules\n").unwrap();
    let cfg =
        parse_config(&std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()).unwrap();
    let api = Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ));
    let (config, root) = (h.config.display().to_string(), h.root.display().to_string());
    let env = move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(root.clone()),
        _ => None,
    };
    let ctx = ExecContext {
        api: &api,
        cfg: &cfg,
        downloads: &h.downloads,
        chunk: 16 << 20,
        env: &env,
        stdin: None,
    };
    let show = ham_core::command::parse(&words(&["rules", "show"])).unwrap();
    let out = run_captured(&show, &ctx).await;
    assert_eq!(out.code, 0, "{}", out.stderr_text());
    assert_eq!(model_reads(&fake), 0, "rules show names no engine");
    let init = ham_core::command::parse(&words(&["rules", "init", "--pack", "none"])).unwrap();
    let out = run_captured(&init, &ctx).await;
    assert_eq!(out.code, 0, "{}", out.stderr_text());
    let said = out.stdout_text();
    assert!(said.lines().any(|l| l.ends_with(NUDGE_OPENCODE)), "{said}");
    assert_eq!(model_reads(&fake), 1, "one read for the nudge line");
}

/// The message box: a `config get` of another key and a `config show` ask the box's connection nothing; `config get default_engine` asks once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_the_message_box_asks_the_stage_only_for_config_get_default_engine() {
    let fake = opencode_stage().await;
    let h = home(&fake, "b1062-box-config");
    let cfg =
        parse_config(&std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()).unwrap();
    let api = Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ));
    let (config, root) = (h.config.display().to_string(), h.root.display().to_string());
    let env = move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(root.clone()),
        _ => None,
    };
    let ctx = ExecContext {
        api: &api,
        cfg: &cfg,
        downloads: &h.downloads,
        chunk: 16 << 20,
        env: &env,
        stdin: None,
    };
    for line in [
        &["config", "get", "default_repo"][..],
        &["config", "show"][..],
    ] {
        let inv = ham_core::command::parse(&words(line)).unwrap();
        let _ = run_captured(&inv, &ctx).await;
        assert_eq!(model_reads(&fake), 0, "{line:?}: no call to the stage");
    }
    let get = ham_core::command::parse(&words(&["config", "get", "default_engine"])).unwrap();
    let out = run_captured(&get, &ctx).await;
    assert!(
        out.stderr_text().contains(STAGE_NOTE),
        "{}",
        out.stderr_text()
    );
    assert_eq!(model_reads(&fake), 1);
}

/// The environment the message box reads for the home `h`: its config folder and its HOME.
fn box_env(h: &Home) -> impl Fn(&str) -> Option<String> + Send + Sync + 'static {
    let (config, root) = (h.config.display().to_string(), h.root.display().to_string());
    move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(root.clone()),
        _ => None,
    }
}

/// Issue 1179: `cli::wait_here` asks nothing on a runtime that is not the multi-thread one. On a current-thread runtime `block_in_place` would panic,
/// so the message box on such a runtime makes no stage request, takes no engine from the stage and prints the texts of before: the note of
/// `config get default_engine` without the stage's engine and the nudge line of `rules init` with the default engine.
#[tokio::test(flavor = "current_thread")]
async fn i1179_on_a_current_thread_runtime_the_message_box_asks_no_stage_and_the_texts_stay() {
    let fake = opencode_stage().await;
    let h = home(&fake, "i1179-current-thread");
    let cfg =
        parse_config(&std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()).unwrap();
    let api = Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ));
    let env = box_env(&h);
    let ctx = ExecContext {
        api: &api,
        cfg: &cfg,
        downloads: &h.downloads,
        chunk: 16 << 20,
        env: &env,
        stdin: None,
    };
    let get = ham_core::command::parse(&words(&["config", "get", "default_engine"])).unwrap();
    let out = run_captured(&get, &ctx).await;
    assert_eq!(out.code, 1, "{}", out.stderr_text());
    assert_eq!(out.stderr_text(), PLAIN_NOTE, "the note of before");
    let init = ham_core::command::parse(&words(&["rules", "init", "--pack", "none"])).unwrap();
    let out = run_captured(&init, &ctx).await;
    assert_eq!(out.code, 0, "{}", out.stderr_text());
    let said = out.stdout_text();
    assert!(said.lines().any(|l| l.ends_with(NUDGE_CLINE)), "{said}");
    assert_eq!(model_reads(&fake), 0, "no stage request");
}

/// Issue 1179: `rules_cmd::next_run_engine` itself asks the stage only while the config file names no engine, whatever closure its caller hands it.
#[test]
fn i1179_next_run_engine_asks_the_stage_only_while_the_file_names_no_engine() {
    let h = home_with("", "i1179-next", "ham-test");
    std::fs::write(h.config.join("ham/config.toml"), "").unwrap();
    let env = box_env(&h);
    let asked = std::cell::Cell::new(0);
    let stage = || {
        asked.set(asked.get() + 1);
        Some("opencode".to_string())
    };
    // No `default_engine`: the stage decides, asked once.
    let e = ham::rules_cmd::next_run_engine(&env, &stage);
    assert_eq!((e.id, asked.get()), ("opencode", 1));
    // The file names an engine: it decides and the stage is not asked.
    add_config(&h, "default_engine = \"cline\"\n");
    let e = ham::rules_cmd::next_run_engine(&env, &stage);
    assert_eq!(e.id, "cline");
    assert_eq!(asked.get(), 1, "the file names an engine: no stage call");
}

/// Issue 1179: in the message box `config get default_engine` with the key set prints the key's value and asks the box's connection nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1179_the_message_box_config_get_default_engine_with_the_key_set_asks_no_stage() {
    let fake = opencode_stage().await;
    let h = home(&fake, "i1179-box-get-set");
    add_config(&h, "default_engine = \"cline\"\n");
    let cfg =
        parse_config(&std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()).unwrap();
    let api = Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ));
    let env = box_env(&h);
    let ctx = ExecContext {
        api: &api,
        cfg: &cfg,
        downloads: &h.downloads,
        chunk: 16 << 20,
        env: &env,
        stdin: None,
    };
    let get = ham_core::command::parse(&words(&["config", "get", "default_engine"])).unwrap();
    let out = run_captured(&get, &ctx).await;
    assert_eq!(out.code, 0, "{}", out.stderr_text());
    assert_eq!(out.stdout_text(), "cline\n");
    assert_eq!(
        model_reads(&fake),
        0,
        "the config decides, so the box asks no stage"
    );
}

/// A stage on a port that takes each connection: `hold` keeps it open without an answer, else it is closed at once.
async fn silent_stage(hold: bool) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = crate::support::reachable::reachable_tokio_listener();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = accepted.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let (socket, _) = crate::support::accept::accept_retrying(|| listener.accept()).await;
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if hold {
                held.push(socket);
            }
        }
    });
    (port, accepted)
}

/// A stage that takes the connection and never answers: `ham config get default_engine` gives up after `cli::STAGE_ENGINE_WAIT` and names what
/// it named before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_a_stage_that_never_answers_is_given_up_after_the_wait() {
    let (port, _) = silent_stage(true).await;
    let h = home_with(
        &format!("http://127.0.0.1:{port}/direct"),
        "b1062-silent",
        "ham-test",
    );
    let started = std::time::Instant::now();
    let o = ham(&h, &["config", "get", "default_engine"]).await;
    let took = started.elapsed();
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert_eq!(text(&o.stderr), PLAIN_NOTE);
    assert!(took >= ham::cli::STAGE_ENGINE_WAIT, "{took:?}");
    assert!(took < ham::cli::STAGE_ENGINE_WAIT * 3, "{took:?}");
}

/// A stage whose connection ends before an answer, an error a start would try again: the texts ask once and name what they named before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_a_stage_that_drops_the_connection_is_asked_once() {
    let (port, accepted) = silent_stage(false).await;
    let h = home_with(
        &format!("http://127.0.0.1:{port}/direct"),
        "b1062-drop",
        "ham-test",
    );
    let o = ham(&h, &["config", "get", "default_engine"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert_eq!(text(&o.stderr), PLAIN_NOTE);
    assert_eq!(
        accepted.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "one try"
    );
}
